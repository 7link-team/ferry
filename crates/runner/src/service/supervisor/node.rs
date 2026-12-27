use super::{Installed, Outcome, monitor, record_failure};
use crate::cluster::local;
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    process::Command,
    signal::unix::{SignalKind, signal},
    sync::watch,
};

const JOURNAL: &str = "cluster-versions.json";
const INITIAL: &str = "cluster-initial";
const FORMAT: u32 = ferry_protocol::release::CLUSTER_STATE_FORMAT;
const DRAIN: Duration = Duration::from_secs(90);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Versions {
    format: u32,
    initial: String,
    current: Option<Installed>,
    previous: Option<Installed>,
    pending: Option<Installed>,
    failed_version: Option<String>,
    #[serde(default)]
    attempting: bool,
}

impl Versions {
    fn load(root: &Path) -> anyhow::Result<Option<Self>> {
        let path = root.join(JOURNAL);
        if !super::super::regular_file(&path)? {
            return Ok(None);
        }
        let versions: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        ensure!(versions.format == FORMAT, "启动器不支持此版本记录格式");
        Ok(Some(versions))
    }

    fn save(&self, root: &Path) -> anyhow::Result<()> {
        local::write_state(root, JOURNAL, &serde_json::to_vec(self)?)
    }

    fn current(&self) -> &str {
        self.current.as_ref().map_or(&self.initial, |v| &v.version)
    }

    fn select(&self, root: &Path) -> anyhow::Result<PathBuf> {
        match self.pending.as_ref().or(self.current.as_ref()) {
            Some(version) => crate::update::staged_cluster_binary(root, version),
            None => {
                let path = root.join(INITIAL);
                ensure!(super::super::regular_file(&path)?, "缺少首次安装的节点程序");
                Ok(path)
            }
        }
    }

    fn fail(&mut self, root: &Path, reason: &str) -> anyhow::Result<()> {
        if let Some(pending) = self.pending.take() {
            record_failure(root, &pending.version, reason);
            self.failed_version = Some(pending.version);
        }
        self.attempting = false;
        self.save(root)
    }
}

pub(crate) fn check(root: &Path) -> anyhow::Result<()> {
    Versions::load(root).map(drop)
}

pub(crate) fn show_version(root: &Path) -> anyhow::Result<()> {
    let versions = Versions::load(root)?.context("本机尚未安装集群")?;
    println!("{}", versions.current());
    Ok(())
}

pub(crate) fn upgrade_snapshot(root: &Path) -> anyhow::Result<(String, Vec<u8>)> {
    let versions = Versions::load(root)?.context("missing cluster launcher state")?;
    ensure!(
        versions.pending.is_none() && !versions.attempting,
        "cluster launcher trial is in progress"
    );
    versions.select(root)?;
    Ok((
        versions.current().to_owned(),
        serde_json::to_vec(&versions)?,
    ))
}

pub(crate) fn stage_upgrade(root: &Path, installed: &Installed) -> anyhow::Result<()> {
    let mut versions = Versions::load(root)?.context("missing cluster launcher state")?;
    if versions.current() == installed.version
        || versions
            .pending
            .as_ref()
            .is_some_and(|p| p.digest == installed.digest)
    {
        return Ok(());
    }
    ensure!(
        versions.pending.is_none() && !versions.attempting,
        "cluster launcher trial is in progress"
    );
    ensure!(
        versions.failed_version.as_deref() != Some(&installed.version),
        "cluster launcher trial failed"
    );
    crate::update::staged_cluster_binary(root, installed)?;
    versions.pending = Some(installed.clone());
    versions.save(root)
}

pub(crate) fn upgrade_committed(root: &Path, installed: &Installed) -> anyhow::Result<bool> {
    let versions = Versions::load(root)?.context("missing cluster launcher state")?;
    Ok(!versions.attempting
        && versions.pending.is_none()
        && versions.current.as_ref().is_some_and(|current| {
            current.version == installed.version && current.digest == installed.digest
        }))
}

pub(crate) fn upgrade_failed(root: &Path, installed: &Installed) -> anyhow::Result<bool> {
    let versions = Versions::load(root)?.context("missing cluster launcher state")?;
    Ok(versions.failed_version.as_deref() == Some(&installed.version))
}

pub(crate) fn return_upgrade(root: &Path, snapshot: &[u8]) -> anyhow::Result<()> {
    let before: Versions = serde_json::from_slice(snapshot)?;
    ensure!(
        before.format == FORMAT && before.pending.is_none() && !before.attempting,
        "invalid launcher rollback state"
    );
    before.select(root)?;
    let versions = Versions::load(root)?.context("missing cluster launcher state")?;
    ensure!(
        !versions.attempting,
        "cluster launcher trial is in progress"
    );
    if serde_json::to_vec(&versions)? != snapshot {
        before.save(root)?;
    }
    Ok(())
}

pub(crate) fn install(root: &Path) -> anyhow::Result<()> {
    if let Some(versions) = Versions::load(root)? {
        eprintln!(
            "{}",
            crate::cluster::i18n::text("clusterPinned").replace("{version}", versions.current())
        );
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    std::io::copy(
        &mut std::fs::File::open(std::env::current_exe()?)?,
        &mut file,
    )?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    file.flush()?;
    file.as_file().sync_all()?;
    crate::update::durable_rename(&file.into_temp_path(), &root.join(INITIAL), true)?;
    std::fs::File::open(root)?.sync_all()?;
    Versions {
        format: FORMAT,
        initial: env!("CARGO_PKG_VERSION").into(),
        current: None,
        previous: None,
        pending: None,
        failed_version: None,
        attempting: false,
    }
    .save(root)
}

pub(crate) fn foreground(root: &Path) -> anyhow::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut term = signal(SignalKind::terminate())?;
            let mut interrupt = signal(SignalKind::interrupt())?;
            let (stop, stopped) = watch::channel(false);
            tokio::spawn(async move {
                tokio::select! { _ = term.recv() => {}, _ = interrupt.recv() => {} }
                stop.send_replace(true);
            });
            run(root, None, stopped).await
        })
}

pub(super) async fn run(
    root: &Path,
    service: Option<&str>,
    mut stopped: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let launcher = local::lock(root, "launcher.lock")?;
    launcher.try_lock().context("此目录已有启动器运行")?;
    if !local::launcher_owns(root, service)? {
        return Ok(());
    }
    let mut versions = Versions::load(root)?.context("缺少集群版本记录")?;
    local::check_node_state(root)?;
    if versions.attempting {
        versions.fail(root, "interrupted")?;
    }
    loop {
        let mut ticks = tokio::time::interval(Duration::from_millis(250));
        while !local::active(root)? {
            tokio::select! {
                _ = stopped.wait_for(|value| *value) => return Ok(()),
                _ = ticks.tick() => reap(None),
            }
        }
        if *stopped.borrow() {
            return Ok(());
        }
        versions = Versions::load(root)?.context("缺少集群版本记录")?;
        let checking = versions.pending.is_some();
        if checking {
            versions.attempting = true;
            versions.save(root)?;
        }
        let expected = versions
            .pending
            .as_ref()
            .map_or(versions.current(), |v| &v.version)
            .to_owned();
        let child = versions.select(root).and_then(|binary| {
            Ok(Command::new(binary)
                .arg("node-worker")
                .arg(root)
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .kill_on_drop(true)
                .spawn()?)
        });
        let mut child = match child {
            Ok(child) => child,
            Err(error) if checking => {
                versions.fail(root, &format!("spawn:{error:#}"))?;
                continue;
            }
            Err(error) => return Err(error),
        };
        let pid = child.id();
        let (stop, mut worker_stop) = watch::channel(false);
        let outcome = {
            let mut monitor = std::pin::pin!(monitor(
                &mut child,
                &expected,
                true,
                Duration::from_secs(60),
                Some(DRAIN),
                &mut worker_stop,
                || {
                    if checking {
                        versions.previous = versions.current.take();
                        versions.current = versions.pending.take();
                        versions.failed_version = None;
                        versions.attempting = false;
                        versions.save(root)?;
                    }
                    Ok(())
                },
            ));
            loop {
                tokio::select! {
                    outcome = &mut monitor => break outcome,
                    _ = ticks.tick() => {
                        reap(pid);
                        let changed = Versions::load(root).ok().flatten().is_some_and(|disk| {
                            disk.pending.as_ref().map_or_else(|| disk.current(), |pending| &pending.version) != expected
                        });
                        if *stopped.borrow() || !local::active(root).unwrap_or(false) || changed {
                            if !*stop.borrow() {
                                if let Some(pid) = pid {
                                    unsafe { libc::kill(pid as i32, libc::SIGTERM); }
                                }
                                stop.send_replace(true);
                            }
                        }
                    }
                }
            }
        };
        if outcome.is_err() {
            let _ = child.kill().await;
        }
        if let Some(pid) = pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        reap(None);
        match outcome {
            Ok(Outcome::Stopped) if *stopped.borrow() => return Ok(()),
            Ok(Outcome::Stopped) => {
                if versions.attempting {
                    versions.fail(root, "interrupted")?;
                }
            }
            outcome if versions.attempting => {
                let reason = match outcome {
                    Ok(Outcome::Failed(reason)) => reason,
                    Err(error) => format!("error:{error:#}"),
                    _ => "invalid_event".into(),
                };
                versions.fail(root, &reason)?;
            }
            Ok(Outcome::Failed(reason)) => anyhow::bail!("节点程序退出（{reason}）"),
            Err(error) => return Err(error),
            _ => anyhow::bail!("节点程序发出了无效消息"),
        }
    }
}

// Only the node supervisor spawns a known child in this loop. Tokio must
// retain its wait status, while PID 1 also has to reap adopted descendants.
fn reap(worker: Option<u32>) {
    if std::process::id() != 1 {
        return;
    }
    if let Ok(children) = std::fs::read_to_string("/proc/self/task/1/children") {
        for pid in children
            .split_whitespace()
            .filter_map(|pid| pid.parse::<u32>().ok())
        {
            if Some(pid) != worker {
                unsafe {
                    libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_does_not_reselect_a_version_and_failed_trial_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        Versions {
            format: FORMAT,
            initial: "1.0.0".into(),
            current: None,
            previous: None,
            pending: Some(Installed {
                version: "2.0.0".into(),
                digest: "a".repeat(64),
            }),
            failed_version: None,
            attempting: true,
        }
        .save(root)
        .unwrap();
        install(root).unwrap();
        let mut state = Versions::load(root).unwrap().unwrap();
        assert_eq!(state.current(), "1.0.0");
        assert!(state.pending.is_some());
        state.fail(root, "interrupted").unwrap();
        let state = Versions::load(root).unwrap().unwrap();
        assert_eq!(state.current(), "1.0.0");
        assert_eq!(state.failed_version.as_deref(), Some("2.0.0"));
        assert!(state.pending.is_none());
    }

    #[test]
    fn unknown_version_format_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = br#"{"format":2,"initial":"1.0.0","attempting":false}"#;
        std::fs::write(dir.path().join(JOURNAL), bytes).unwrap();
        assert!(install(dir.path()).is_err());
        assert_eq!(std::fs::read(dir.path().join(JOURNAL)).unwrap(), bytes);
    }
}
