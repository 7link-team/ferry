//! Bounded, cancellable command streaming for long-running pipeline workers.

use anyhow::Context;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, watch},
};

pub type Chunk = (String, Vec<u8>);

#[cfg(unix)]
pub(crate) struct ProcessGroup(pub(crate) u32);
#[cfg(unix)]
impl ProcessGroup {
    pub(crate) fn signal(&self, force: bool) {
        #[cfg(unix)]
        unsafe {
            libc::kill(
                -(self.0 as i32),
                if force { libc::SIGKILL } else { libc::SIGTERM },
            );
        }
    }
}
#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.signal(true);
    }
}

/// Output stays as bytes until the server's per-stream decoder/redactor consumes it.
/// Closing the consumer/cancellation channel terminates the owned process group.
#[cfg(test)]
pub async fn run(
    command: &str,
    seconds: u64,
    output: mpsc::Sender<Chunk>,
    cancel: watch::Receiver<bool>,
) -> anyhow::Result<i32> {
    run_with_timezone(command, seconds, output, cancel, None, None).await
}

pub(crate) async fn run_with_timezone(
    command: &str,
    seconds: u64,
    output: mpsc::Sender<Chunk>,
    mut cancel: watch::Receiver<bool>,
    timezone: Option<&str>,
    execution: Option<&str>,
) -> anyhow::Result<i32> {
    if let Some(zone) = timezone {
        anyhow::ensure!(crate::timezone::valid(zone), "invalid process timezone");
    }
    let mut process = crate::session::shell_command_with_timezone(command, timezone);
    if let Some(execution) = execution {
        process.env("FERRY_RUNNER_EXECUTION", execution);
    }
    process
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    process.process_group(0);
    let mut child = process.spawn().context("无法启动流水线命令")?;
    // A root PID can exit before taskkill visits its descendants. The job owns
    // those descendants independently, including when the Agent itself exits.
    #[cfg(windows)]
    let job = crate::process_job::ProcessJob::attach(&child)?;
    #[cfg(unix)]
    let group = ProcessGroup(child.id().context("命令没有进程标识")?);
    let (mut stdout, mut stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (mut outbuf, mut errbuf) = ([0u8; 8192], [0u8; 8192]);
    let (mut out_open, mut err_open) = (true, true);
    let deadline = crate::transport::deadline((seconds != 0).then_some(seconds));
    tokio::pin!(deadline);
    let mut status = None;
    let stopped = loop {
        if *cancel.borrow() {
            break -130;
        }
        if !out_open
            && !err_open
            && let Some(code) = status
        {
            return Ok(code);
        }
        let chunk = tokio::select! {
            value = child.wait(), if status.is_none() => { status = Some(value?.code().unwrap_or(-1)); continue; }
            _ = cancel.changed() => { break -130; }
            _ = &mut deadline => { break -124; }
            value = stdout.read(&mut outbuf), if out_open => {
                let size = value?; if size == 0 { out_open = false; continue; }
                ("stdout".to_owned(), outbuf[..size].to_vec())
            }
            value = stderr.read(&mut errbuf), if err_open => {
                let size = value?; if size == 0 { err_open = false; continue; }
                ("stderr".to_owned(), errbuf[..size].to_vec())
            }
        };
        tokio::select! {
            result = output.send(chunk) => { if result.is_err() { break -130; } }
            _ = cancel.changed() => { break -130; }
            _ = &mut deadline => { break -124; }
        }
    };
    #[cfg(unix)]
    group.signal(false);
    #[cfg(windows)]
    job.terminate()?;
    if status.is_none()
        && tokio::time::timeout(Duration::from_secs(70), child.wait())
            .await
            .is_err()
    {
        #[cfg(unix)]
        group.signal(true);
        #[cfg(windows)]
        job.terminate()?;
        let _ = child.wait().await;
    }
    Ok(stopped)
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::io::Read;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use tokio::{io::AsyncWriteExt, net::TcpListener, task::JoinHandle};
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    const GATE_PORT: &str = "FERRY_TEST_EXEC_STREAM_GATE_PORT";
    const LAUNCHER: &str = "exec_stream::windows_tests::launcher_fixture";
    const DESCENDANT: &str = "exec_stream::windows_tests::descendant_fixture";

    #[test]
    #[ignore = "spawned by the exec stream Job tests"]
    fn launcher_fixture() {
        let port = std::env::var(GATE_PORT).unwrap().parse::<u16>().unwrap();
        let mut gate = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        gate.set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        println!("\nlauncher={}", std::process::id());
        // The parent releases this gate after the Runner can read the launcher
        // output. By then the command is assigned to the Job.
        gate.read_exact(&mut [0]).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", DESCENDANT])
            .spawn()
            .unwrap();
        println!("\ndescendant={}", child.id());
        // The descendant keeps the inherited output pipes open after this exits.
    }

    #[test]
    #[ignore = "spawned by the exec stream launcher fixture"]
    fn descendant_fixture() {
        std::thread::sleep(Duration::from_secs(120));
    }

    async fn fixture_pid(
        chunks: &mut mpsc::Receiver<Chunk>,
        task: &mut JoinHandle<anyhow::Result<i32>>,
        label: &str,
    ) -> u32 {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let pid = tokio::time::timeout(Duration::from_secs(60), async {
            while let Some((kind, bytes)) = chunks.recv().await {
                if kind == "stderr" {
                    stderr.extend(bytes);
                    continue;
                }
                stdout.extend(bytes);
                if let Some(pid) = String::from_utf8_lossy(&stdout)
                    .split_inclusive('\n')
                    .find_map(|line| {
                        line.strip_suffix('\n')?
                            .strip_prefix(label)?
                            .trim()
                            .parse()
                            .ok()
                    })
                {
                    return Some(pid);
                }
            }
            None
        })
        .await;
        let stdout = String::from_utf8_lossy(&stdout);
        let stderr = String::from_utf8_lossy(&stderr);
        match pid {
            Ok(Some(pid)) => pid,
            Ok(None) => panic!(
                "fixture exited before {label}: {:?}; stdout={stdout:?}; stderr={stderr:?}",
                task.await
            ),
            Err(_) => {
                panic!("fixture did not report {label}; stdout={stdout:?}; stderr={stderr:?}")
            }
        }
    }

    fn process_handle(pid: u32) -> OwnedHandle {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!handle.is_null(), "fixture process {pid} must be alive");
        unsafe { OwnedHandle::from_raw_handle(handle) }
    }

    async fn descendants_stop(cancel_early: bool) {
        let (output, mut chunks) = mpsc::channel(8);
        let (stop, cancelled) = watch::channel(false);
        let gate = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = gate.local_addr().unwrap().port();
        let executable = std::env::current_exe().unwrap();
        let command = format!(
            r#"set "{GATE_PORT}={port}" && "{}" --ignored --exact {LAUNCHER} --nocapture"#,
            executable.display()
        );
        let mut task = tokio::spawn(async move {
            run(
                &command,
                if cancel_early { 120 } else { 15 },
                output,
                cancelled,
            )
            .await
        });
        let launcher = process_handle(fixture_pid(&mut chunks, &mut task, "launcher=").await);
        let (mut release, _) = tokio::time::timeout(Duration::from_secs(5), gate.accept())
            .await
            .unwrap()
            .unwrap();
        release.write_all(&[1]).await.unwrap();
        let descendant = process_handle(fixture_pid(&mut chunks, &mut task, "descendant=").await);
        let launcher_ended = tokio::task::spawn_blocking(move || unsafe {
            WaitForSingleObject(launcher.as_raw_handle(), 5000)
        })
        .await
        .unwrap();
        assert_eq!(
            launcher_ended, WAIT_OBJECT_0,
            "launcher must exit before termination"
        );
        assert_eq!(
            unsafe { WaitForSingleObject(descendant.as_raw_handle(), 0) },
            WAIT_TIMEOUT,
            "descendant must outlive the launcher"
        );
        if cancel_early {
            stop.send(true).unwrap();
        }
        let code = tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ended = unsafe { WaitForSingleObject(descendant.as_raw_handle(), 5000) };
        assert_eq!(code, if cancel_early { -130 } else { -124 });
        assert_eq!(
            ended, WAIT_OBJECT_0,
            "command must not report termination while its descendant is alive"
        );
    }

    #[tokio::test]
    async fn cancellation_stops_windows_descendants_even_after_root_exit() {
        descendants_stop(true).await;
    }

    #[tokio::test]
    async fn timeout_stops_windows_descendants_even_after_root_exit() {
        descendants_stop(false).await;
    }

    #[tokio::test]
    async fn successful_windows_commands_keep_exit_code_and_both_streams() {
        let (output, mut chunks) = mpsc::channel(8);
        let (_stop, cancelled) = watch::channel(false);
        let code = run(
            "echo stdout & echo stderr 1>&2 & exit /b 7",
            10,
            output,
            cancelled,
        )
        .await
        .unwrap();
        assert_eq!(code, 7);
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        while let Some((kind, bytes)) = chunks.recv().await {
            if kind == "stdout" {
                stdout.extend(bytes);
            } else {
                stderr.extend(bytes);
            }
        }
        assert_eq!(String::from_utf8(stdout).unwrap().trim(), "stdout");
        assert_eq!(String::from_utf8(stderr).unwrap().trim(), "stderr");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::{mpsc, watch};

    #[tokio::test]
    async fn cancellation_allows_worker_cleanup_before_forced_exit() {
        let marker = std::env::temp_dir().join(format!(
            "stream-cleanup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let command = format!(
            "exec sh -c 'trap \"sleep 6; touch {} ; exit 0\" TERM; echo ready; while :; do sleep 1; done'",
            marker.display()
        );
        let (output, mut chunks) = mpsc::channel(8);
        let (stop, cancelled) = watch::channel(false);
        let task = tokio::spawn(async move { run(&command, 30, output, cancelled).await });
        chunks.recv().await.expect("worker ready");
        stop.send(true).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(12), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            -130
        );
        let cleaned = marker.exists();
        let _ = std::fs::remove_file(marker);
        assert!(
            cleaned,
            "worker must finish its graceful cleanup before forced termination"
        );
    }

    #[tokio::test]
    async fn output_arrives_before_exit_and_cancel_stops_descendants() {
        let (output, mut chunks) = mpsc::channel(4);
        let (stop, cancelled) = watch::channel(false);
        let task = tokio::spawn(run(
            "sleep 120 & printf '%s\\n' \"$!\"; wait",
            30,
            output,
            cancelled,
        ));
        let (stream, bytes) = tokio::time::timeout(Duration::from_secs(2), chunks.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stream, "stdout");
        let pid = String::from_utf8(bytes).unwrap().trim().to_owned();
        assert!(
            !task.is_finished(),
            "output must arrive while command is alive"
        );
        stop.send(true).unwrap();
        assert_ne!(
            tokio::time::timeout(Duration::from_secs(12), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            0
        );
        for _ in 0..30 {
            let alive = tokio::process::Command::new("/bin/kill")
                .args(["-0", &pid])
                .output()
                .await
                .unwrap()
                .status
                .success();
            if !alive {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("cancelled command left its descendant alive");
    }

    #[tokio::test]
    async fn exit_code_and_both_streams_are_preserved() {
        let (output, mut chunks) = mpsc::channel(8);
        let (_stop, cancelled) = watch::channel(false);
        let code = run(
            "printf 'hello'; printf 'error' >&2; exit 7",
            10,
            output,
            cancelled,
        )
        .await
        .unwrap();
        assert_eq!(code, 7);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        while let Some((stream, bytes)) = chunks.recv().await {
            if stream == "stdout" {
                out.extend(bytes);
            } else {
                err.extend(bytes);
            }
        }
        assert_eq!(out, b"hello");
        assert_eq!(err, b"error");
    }

    #[tokio::test]
    async fn timeout_terminates_command_instead_of_only_stopping_wait() {
        let (output, _chunks) = mpsc::channel(4);
        let (_stop, cancelled) = watch::channel(false);
        let code = tokio::time::timeout(
            Duration::from_secs(12),
            run("sleep 120", 1, output, cancelled),
        )
        .await
        .unwrap()
        .unwrap();
        assert_ne!(code, 0);
    }
}
