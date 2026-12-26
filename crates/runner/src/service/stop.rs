//! Bounded stop of the service being replaced by an installation.
//!
//! Installed systemd units allow unlimited time to stop, and on macOS the
//! service is asked to exit before launchd is told to remove it, because a
//! stopping Runner waits for its sessions. A
//! session whose connection vanished without closing never ends, so the
//! installer keeps its own, visible deadline instead of the unit's.

use super::{Identity, progress::Progress};
use std::{
    io::Write,
    path::Path,
    time::{Duration, Instant},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

/// What the native service manager says right now.
pub(super) struct ServiceState {
    pub(super) stopped: bool,
    pub(super) running: bool,
    pub(super) text: String,
    pub(super) pid: Option<u32>,
}

/// One process of the service, identified by start time too: a pid alone may
/// be reused by an unrelated process while the installer waits.
#[derive(Clone)]
pub(super) struct Owned {
    pub(super) pid: Pid,
    started: u64,
    name: String,
    /// Started by the worker for a command, terminal or agent.
    job: bool,
}

pub(super) struct Limits {
    /// Total wait while commands, terminals or agents are still running.
    pub(super) busy: Duration,
    /// Wait once only the Runner's own processes are left.
    pub(super) idle: Duration,
    pub(super) forced: Duration,
    pub(super) poll: Duration,
    /// Levels of the process tree below the main process that are the Runner
    /// itself; anything deeper was started for a command, terminal or agent.
    pub(super) own_levels: usize,
}

impl Limits {
    pub(super) fn new(seconds: Option<u64>, busy: u64, idle: u64) -> Self {
        Self {
            busy: Duration::from_secs(seconds.unwrap_or(busy)),
            idle: Duration::from_secs(seconds.unwrap_or(idle)),
            forced: Duration::from_secs(20),
            poll: Duration::from_millis(500),
            own_levels: 1,
        }
    }
}

/// How long to wait before telling the operator how to skip the wait.
const HINT_AFTER: Duration = Duration::from_secs(10);

/// The processes that belong to the service: its main process and descendants.
struct Tree {
    system: System,
    main: Option<(Pid, u64)>,
    /// The Runner's own processes seen so far, with their level: they still
    /// count after the main process is gone and they have a new parent.
    own: Vec<(Owned, usize)>,
}

impl Tree {
    fn new() -> Self {
        Self {
            system: System::new(),
            main: None,
            own: Vec::new(),
        }
    }

    fn observe(&mut self, pid: Option<u32>, own_levels: usize) -> Vec<Owned> {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        // Keep the first main process: service managers forget the pid slightly
        // before the process has released its program file.
        if self.main.is_none() {
            self.main = pid.map(Pid::from_u32).and_then(|pid| {
                let process = self.system.process(pid)?;
                Some((pid, process.start_time()))
            });
        }
        let mut found: Vec<Owned> = Vec::new();
        let mut levels = Vec::new();
        let current = |pid: Pid, started: u64| {
            self.system
                .process(pid)
                .filter(|process| process.start_time() == started && alive(process))
        };
        if let Some(process) = self.main.and_then(|(pid, started)| current(pid, started)) {
            found.push(owned(process, false));
            levels.push(0);
        }
        for (known, level) in &self.own {
            if current(known.pid, known.started).is_some()
                && !found.iter().any(|process| process.pid == known.pid)
            {
                found.push(known.clone());
                levels.push(*level);
            }
        }
        let mut next = 0;
        while next < found.len() {
            let (parent, since) = (found[next].pid, found[next].started);
            for child in self.system.processes().values() {
                if child.parent() == Some(parent)
                    && child.start_time() >= since
                    && child.thread_kind().is_none()
                    && alive(child)
                    && !found.iter().any(|known| known.pid == child.pid())
                {
                    let level = levels[next] + 1;
                    let job = level > own_levels && child.name() != "conhost.exe";
                    found.push(owned(child, job));
                    levels.push(level);
                }
            }
            next += 1;
        }
        self.own = found
            .iter()
            .cloned()
            .zip(levels)
            .filter(|(process, _)| !process.job)
            .collect();
        found
    }
}

fn alive(process: &sysinfo::Process) -> bool {
    !matches!(
        process.status(),
        ProcessStatus::Zombie | ProcessStatus::Dead
    )
}

fn owned(process: &sysinfo::Process, job: bool) -> Owned {
    Owned {
        pid: process.pid(),
        started: process.start_time(),
        name: process
            .name()
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .collect(),
        job,
    }
}

/// Kills exactly these processes, parents first; a reused pid is left alone.
#[cfg(any(target_os = "macos", windows, test))]
pub(super) fn kill(processes: &[Owned]) {
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    for target in processes {
        if let Some(process) = system.process(target.pid)
            && process.start_time() == target.started
        {
            process.kill();
        }
    }
}

/// The service's main process, for managers that do not report its pid: the
/// one running `program service run`. A program belongs to one service only.
fn main_process(program: &Path) -> Option<u32> {
    let program = std::fs::canonicalize(program).ok()?;
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    system
        .processes()
        .values()
        .find(|process| {
            process.thread_kind().is_none()
                && matches!(process.cmd(), [_, service, run, ..] if service == "service" && run == "run")
                && process
                    .exe()
                    .and_then(|exe| std::fs::canonicalize(exe).ok())
                    .is_some_and(|exe| exe == program)
        })
        .map(|process| process.pid().as_u32())
}

fn describe(processes: &[Owned]) -> String {
    if processes.is_empty() {
        return "无".into();
    }
    processes
        .iter()
        .map(|process| format!("{}({})", process.pid, process.name))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Waits for an already requested stop, then forces it. Returns whether force
/// was needed; an error means the service is still there and nothing changed.
fn wait<W: Write>(
    progress: &mut Progress<W>,
    mut tree: Tree,
    limits: &Limits,
    mut state: impl FnMut() -> anyhow::Result<ServiceState>,
    force: impl FnOnce(&[Owned]) -> anyhow::Result<()>,
    force_hint: Option<&str>,
    inspect: &str,
) -> anyhow::Result<bool> {
    let mut hint = force_hint;
    let mut last_job = Duration::ZERO;
    let started = Instant::now();
    let remaining = loop {
        let service = state()?;
        let processes = tree.observe(service.pid, limits.own_levels);
        if service.stopped && processes.is_empty() {
            return Ok(false);
        }
        let elapsed = started.elapsed();
        let busy = processes.iter().any(|process| process.job);
        if busy {
            last_job = elapsed;
        }
        let limit = if busy {
            limits.busy
        } else {
            (last_job + limits.idle).min(limits.busy)
        };
        if elapsed >= limit {
            break processes;
        }
        if elapsed >= HINT_AFTER
            && let Some(command) = hint.take()
        {
            progress.note(&format!(
                "等待最多 {}s，之后只强制结束该服务自己的进程；如需立即结束，可在另一终端执行：{command}",
                limit.as_secs()
            ));
        }
        progress.update(
            if busy {
                "等待在途任务结束"
            } else {
                "等待进程退出"
            },
            &format!(
                "{}s/{}s，状态 {}，剩余进程 {}",
                elapsed.as_secs(),
                limit.as_secs(),
                service.text,
                describe(&processes)
            ),
        );
        std::thread::sleep(limits.poll.min(limit - elapsed));
    };
    progress.note(&format!(
        "已等待 {}s，旧服务仍未退出；现在强制结束该服务自己的进程：{}",
        started.elapsed().as_secs(),
        describe(&remaining)
    ));
    force(&remaining)?;
    let forced = Instant::now();
    loop {
        let service = state()?;
        let processes = tree.observe(service.pid, limits.own_levels);
        if service.stopped && processes.is_empty() {
            return Ok(true);
        }
        let elapsed = forced.elapsed();
        anyhow::ensure!(
            elapsed < limits.forced,
            "旧 Runner 服务强制停止后仍未退出（状态 {}，剩余进程 {}），未替换程序。请检查：{inspect}",
            service.text,
            describe(&processes)
        );
        progress.update(
            "等待强制停止生效",
            &format!(
                "{}s/{}s，状态 {}，剩余进程 {}",
                elapsed.as_secs(),
                limits.forced.as_secs(),
                service.text,
                describe(&processes)
            ),
        );
        std::thread::sleep(limits.poll);
    }
}

impl Identity {
    /// Stops the service before its program is replaced. When `required` is
    /// false a refused stop request is reported and the replacement continues,
    /// but a service that was asked to stop and did not is always an error.
    pub(super) fn stop_old<W: Write>(
        &self,
        progress: &mut Progress<W>,
        timeout: Option<u64>,
        required: bool,
        program: &Path,
    ) -> anyhow::Result<()> {
        let limits = self.stop_limits(timeout);
        // Look before asking: a service manager may forget the service while
        // its processes are still running.
        let mut tree = Tree::new();
        if let Ok(state) = self.service_state() {
            tree.observe(
                state.pid.or_else(|| main_process(program)),
                limits.own_levels,
            );
        }
        match self.request_stop() {
            Ok(true) => {
                let mut main = None;
                let forced = wait(
                    progress,
                    tree,
                    &limits,
                    || {
                        let mut state = self.service_state()?;
                        if !state.stopped && state.pid.is_none() {
                            main = main.or_else(|| main_process(program));
                            state.pid = main;
                        }
                        Ok(state)
                    },
                    |processes| self.force_stop(processes),
                    self.force_command().as_deref(),
                    &self.inspect_command(),
                )?;
                #[cfg(target_os = "macos")]
                self.unload()?;
                progress.finish(if forced {
                    "已强制停止"
                } else {
                    "已停止"
                });
            }
            Ok(false) => progress.finish("服务未在运行"),
            Err(error) if !required => {
                progress.finish("未停止，继续替换");
                eprintln!("停止旧 Runner 服务未成功，继续替换：{error:#}");
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Starts the service while showing elapsed time, then waits briefly for the
    /// service manager to report it running. A slow start is only a warning.
    pub(super) fn start_new<W: Write>(&self, progress: &mut Progress<W>) -> anyhow::Result<()> {
        const LIMIT: Duration = Duration::from_secs(15);
        std::thread::scope(|scope| {
            let start = scope.spawn(|| self.control("start"));
            while !start.is_finished() {
                progress.update(
                    "等待服务管理器",
                    &format!("{}s", progress.elapsed().as_secs()),
                );
                std::thread::sleep(Duration::from_millis(200));
            }
            start
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("启动 Runner 服务时出错")))
        })?;
        let requested = Instant::now();
        loop {
            let state = self.service_state()?;
            if state.running {
                progress.finish(&format!("已启动，状态 {}", state.text));
                return Ok(());
            }
            let elapsed = requested.elapsed();
            if elapsed >= LIMIT {
                progress.finish(&format!("已请求启动，尚未运行，状态 {}", state.text));
                eprintln!("Runner 服务尚未运行，请检查：{}", self.inspect_command());
                return Ok(());
            }
            progress.update(
                "等待服务运行",
                &format!(
                    "{}s/{}s，状态 {}",
                    elapsed.as_secs(),
                    LIMIT.as_secs(),
                    state.text
                ),
            );
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

/// Output of a service-manager query, or its own error text.
#[cfg(unix)]
fn output(command: &mut std::process::Command) -> anyhow::Result<String> {
    use anyhow::Context;
    let output = command.output().context("无法调用系统服务管理器")?;
    anyhow::ensure!(
        output.status.success(),
        "系统服务命令执行失败：{}，{}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(unix)]
const BUSY_SECONDS: u64 = 600;
#[cfg(unix)]
const IDLE_SECONDS: u64 = 60;

#[cfg(target_os = "linux")]
impl Identity {
    fn unit(&self) -> String {
        format!("{}.service", self.name)
    }
    fn scope(&self) -> &'static str {
        if self.user { " --user" } else { "" }
    }
    fn stop_limits(&self, timeout: Option<u64>) -> Limits {
        Limits::new(timeout, BUSY_SECONDS, IDLE_SECONDS)
    }
    fn service_state(&self) -> anyhow::Result<ServiceState> {
        Ok(systemd_state(&output(self.systemctl().args([
            "show",
            &self.unit(),
            "--property=ActiveState",
            "--property=SubState",
            "--property=MainPID",
        ]))?))
    }
    fn request_stop(&self) -> anyhow::Result<bool> {
        if self.service_state()?.stopped {
            return Ok(false);
        }
        // Without --no-block systemctl waits as long as the unit allows: forever.
        output(self.systemctl().args(["stop", "--no-block", &self.unit()]))?;
        Ok(true)
    }
    fn force_stop(&self, _: &[Owned]) -> anyhow::Result<()> {
        // Reaches exactly the unit's control group. The pending stop job keeps
        // Restart=on-failure from starting it again.
        output(
            self.systemctl()
                .args(["kill", "--signal=SIGKILL", &self.unit()]),
        )?;
        Ok(())
    }
    fn force_command(&self) -> Option<String> {
        Some(format!(
            "systemctl{} kill --signal=SIGKILL {}",
            self.scope(),
            self.unit()
        ))
    }
    fn inspect_command(&self) -> String {
        format!(
            "systemctl{scope} status {unit}；journalctl{scope} -u {unit} -n 50 --no-pager",
            scope = self.scope(),
            unit = self.unit()
        )
    }
}

#[cfg(any(target_os = "linux", test))]
fn systemd_state(text: &str) -> ServiceState {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or("unknown")
    };
    let (active, sub) = (field("ActiveState"), field("SubState"));
    ServiceState {
        stopped: matches!(active, "inactive" | "failed"),
        running: active == "active",
        text: format!("{active}/{sub}"),
        pid: field("MainPID").parse().ok().filter(|pid| *pid != 0),
    }
}

#[cfg(target_os = "macos")]
impl Identity {
    fn target(&self) -> String {
        format!("{}/{}", self.domain(), self.name)
    }
    fn stop_limits(&self, timeout: Option<u64>) -> Limits {
        Limits::new(timeout, BUSY_SECONDS, IDLE_SECONDS)
    }
    fn service_state(&self) -> anyhow::Result<ServiceState> {
        use anyhow::Context;
        let output = std::process::Command::new("launchctl")
            .args(["print", &self.target()])
            .output()
            .context("无法调用系统服务管理器")?;
        Ok(launchd_state(output.status.success().then_some(
            String::from_utf8_lossy(&output.stdout).as_ref(),
        )))
    }
    fn signal(&self, name: &str) -> anyhow::Result<bool> {
        use anyhow::Context;
        Ok(std::process::Command::new("launchctl")
            .args(["kill", name, &self.target()])
            .output()
            .context("无法调用系统服务管理器")?
            .status
            .success())
    }
    /// Asks the Runner to finish its sessions and exit. Not with `bootout`:
    /// launchd then kills everything at once, whatever `ExitTimeOut=0` in the
    /// plist of installed services is documented to mean. A clean exit is not
    /// restarted (`KeepAlive.SuccessfulExit=false`).
    fn request_stop(&self) -> anyhow::Result<bool> {
        if self.service_state()?.stopped {
            self.unload()?;
            return Ok(false);
        }
        anyhow::ensure!(
            self.signal("SIGTERM")? || self.service_state()?.stopped,
            "无法通知旧 Runner 服务停止"
        );
        Ok(true)
    }
    /// Removes the service from launchd, which also ends what is left of it.
    fn unload(&self) -> anyhow::Result<()> {
        let loaded = || {
            std::process::Command::new("launchctl")
                .args(["print", &self.target()])
                .output()
                .map(|output| output.status.success())
        };
        if !loaded()? {
            return Ok(());
        }
        let result = std::process::Command::new("launchctl")
            .args(["bootout", &self.target()])
            .output()?;
        // 36 (EINPROGRESS) means accepted, so the outcome is what counts.
        let end = Instant::now() + Duration::from_secs(30);
        while loaded()? {
            anyhow::ensure!(
                Instant::now() < end,
                "系统服务命令执行失败：{}，{}",
                result.status,
                String::from_utf8_lossy(&result.stderr).trim()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }
    /// Stops the service for good, however long its sessions still take.
    pub(super) fn stop_and_unload(&self) -> anyhow::Result<()> {
        let running = self.service_state()?.pid;
        if self.request_stop()? {
            while running.is_some() && self.service_state()?.pid == running {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        self.unload()
    }
    fn force_stop(&self, processes: &[Owned]) -> anyhow::Result<()> {
        // Unload first, or launchd would restart the killed service.
        let mut bootout = std::process::Command::new("launchctl")
            .args(["bootout", &self.target()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        std::thread::sleep(Duration::from_millis(500));
        // launchd signals only the main process; its descendants are ours to end.
        kill(processes);
        let _ = bootout.wait();
        Ok(())
    }
    fn force_command(&self) -> Option<String> {
        Some(format!("launchctl bootout {}", self.target()))
    }
    fn inspect_command(&self) -> String {
        format!("launchctl print {}", self.target())
    }
}

/// `launchctl print` output, or `None` when the service is not loaded.
#[cfg(any(target_os = "macos", test))]
fn launchd_state(text: Option<&str>) -> ServiceState {
    let field = |name: &str| {
        text.unwrap_or_default()
            .lines()
            .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(" = "))
    };
    let state = field("state").unwrap_or(if text.is_some() {
        "unknown"
    } else {
        "未加载"
    });
    let pid = field("pid").and_then(|pid| pid.parse().ok());
    ServiceState {
        // Without a process it is stopped, although launchd may still list it.
        stopped: pid.is_none() && state != "running",
        running: state == "running",
        text: state.to_owned(),
        pid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    #[test]
    fn native_states_are_read_from_service_manager_output() {
        let state = systemd_state("MainPID=812\nActiveState=deactivating\nSubState=stop-sigterm\n");
        assert!(!state.stopped && !state.running);
        assert_eq!(
            (state.pid, state.text.as_str()),
            (Some(812), "deactivating/stop-sigterm")
        );
        // Waiting to be restarted is not stopped: a stop must cancel it.
        assert!(
            !systemd_state("MainPID=0\nActiveState=activating\nSubState=auto-restart\n").stopped
        );
        for ended in ["inactive", "failed"] {
            let state = systemd_state(&format!("ActiveState={ended}\nSubState=dead\nMainPID=0\n"));
            assert!(state.stopped && state.pid.is_none());
        }
        assert!(systemd_state("ActiveState=active\nSubState=running\nMainPID=9\n").running);
        let state = launchd_state(Some("system/x = {\n\tstate = running\n\n\tpid = 42\n}"));
        assert!(state.running && !state.stopped && state.pid == Some(42));
        assert!(!state.stopped);
        assert!(launchd_state(None).stopped);
        assert!(launchd_state(Some("system/x = {\n\tstate = not running\n}")).stopped);
    }

    /// A process that ignores the stop request, optionally with a child job.
    fn stubborn(depth: usize) -> Child {
        let mut command = Command::new(if cfg!(windows) { "python" } else { "python3" });
        command
            .args([
                "-c",
                "import subprocess, sys, time\n\
                 depth = int(sys.argv[1])\n\
                 if depth: subprocess.Popen([sys.executable, '-c', sys.argv[2], str(depth - 1), sys.argv[2]])\n\
                 print('ready', flush=True)\n\
                 time.sleep(60)",
                &depth.to_string(),
                "import subprocess, sys, time\n\
                 depth = int(sys.argv[1])\n\
                 if depth: subprocess.Popen([sys.executable, '-c', sys.argv[2], str(depth - 1), sys.argv[2]])\n\
                 time.sleep(60)",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().unwrap();
        let mut ready = [0; 5];
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut ready).unwrap();
        child
    }

    fn limits(busy: u64, idle: u64, forced: u64) -> Limits {
        Limits {
            busy: Duration::from_millis(busy),
            idle: Duration::from_millis(idle),
            forced: Duration::from_millis(forced),
            poll: Duration::from_millis(50),
            own_levels: 1,
        }
    }

    fn state(child: &mut Child) -> anyhow::Result<ServiceState> {
        let stopped = child.try_wait()?.is_some();
        Ok(ServiceState {
            stopped,
            running: !stopped,
            text: if stopped { "stopped" } else { "stopping" }.into(),
            pid: (!stopped).then(|| child.id()),
        })
    }

    /// Runs one wait against a real process tree; `depth` 2 includes a job.
    fn run(
        depth: usize,
        limits: &Limits,
        force: impl FnOnce(&[Owned]) -> anyhow::Result<()>,
    ) -> (anyhow::Result<bool>, Duration, String) {
        let mut service = stubborn(depth);
        let mut tree = Tree::new();
        let end = Instant::now() + Duration::from_secs(10);
        while tree
            .observe(Some(service.id()), 1)
            .iter()
            .filter(|p| p.name != "conhost.exe")
            .count()
            <= depth
        {
            assert!(Instant::now() < end, "fixture processes did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut out = Vec::new();
        let started = Instant::now();
        let result = wait(
            &mut Progress::new(&mut out, None, 3),
            Tree::new(),
            limits,
            || state(&mut service),
            force,
            None,
            "inspect-this",
        );
        let elapsed = started.elapsed();
        kill(&tree.observe(None, 1));
        let _ = service.wait();
        (result, elapsed, String::from_utf8(out).unwrap())
    }

    #[test]
    fn an_unresponsive_service_is_forced_at_the_deadline_and_nothing_else_is_killed() {
        let mut unrelated = stubborn(0);
        let (result, elapsed, output) = run(1, &limits(20_000, 600, 10_000), |processes| {
            kill(processes);
            Ok(())
        });
        assert!(result.unwrap(), "force must be reported");
        assert!(elapsed >= Duration::from_millis(600) && elapsed < Duration::from_secs(10));
        assert!(
            output.contains("等待进程退出") && output.contains("强制结束"),
            "{output}"
        );
        assert!(
            unrelated.try_wait().unwrap().is_none(),
            "unrelated process was killed"
        );
        unrelated.kill().unwrap();
        unrelated.wait().unwrap();
    }

    #[test]
    fn running_jobs_keep_the_longer_window() {
        let (result, elapsed, output) = run(2, &limits(2_000, 200, 10_000), |processes| {
            assert!(processes.iter().any(|process| process.job));
            kill(processes);
            Ok(())
        });
        assert!(result.unwrap());
        assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");
        assert!(output.contains("等待在途任务结束"), "{output}");
    }

    #[test]
    fn a_service_that_survives_force_is_a_clear_error() {
        let (result, elapsed, _) = run(0, &limits(200, 200, 400), |_| Ok(()));
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("inspect-this") && error.contains("未替换程序"),
            "{error}"
        );
        assert!(elapsed < Duration::from_secs(10));
    }

    /// launchd reports a service as gone right after `bootout`.
    #[test]
    fn a_service_reported_gone_is_not_stopped_while_its_processes_live() {
        for main_dies in [false, true] {
            let mut service = stubborn(1);
            let mut tree = Tree::new();
            let end = Instant::now() + Duration::from_secs(10);
            while tree
                .observe(Some(service.id()), 1)
                .iter()
                .filter(|p| p.name != "conhost.exe")
                .count()
                < 2
            {
                assert!(Instant::now() < end, "fixture processes did not start");
                std::thread::sleep(Duration::from_millis(50));
            }
            if main_dies {
                service.kill().unwrap();
                service.wait().unwrap();
            }
            let mut out = Vec::new();
            let forced = wait(
                &mut Progress::new(&mut out, None, 3),
                tree,
                &limits(20_000, 300, 10_000),
                || Ok(launchd_state(None)),
                |processes| {
                    kill(processes);
                    Ok(())
                },
                None,
                "",
            );
            let _ = service.kill();
            let _ = service.wait();
            assert!(forced.unwrap(), "main_dies={main_dies}");
        }
    }

    #[test]
    fn a_service_that_exits_in_time_is_not_forced() {
        let mut calls = 0;
        let mut out = Vec::new();
        let forced = wait(
            &mut Progress::new(&mut out, None, 0),
            Tree::new(),
            &limits(5_000, 5_000, 0),
            || {
                calls += 1;
                Ok(systemd_state(if calls < 3 {
                    "ActiveState=deactivating\nSubState=stop-sigterm\nMainPID=0\n"
                } else {
                    "ActiveState=inactive\nSubState=dead\nMainPID=0\n"
                }))
            },
            |_| panic!("must not force"),
            None,
            "",
        )
        .unwrap();
        assert!(!forced);
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 1);
    }
}
