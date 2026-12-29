use super::super::{
    host::{Docker, Host, docker},
    node, preflight,
};
use super::{Action, Arguments, Store, Token, ask, directory, follow, join, journal, runtime};
use crate::{cluster::i18n::text, service::supervisor::node as launcher};
use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufRead, Read},
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::watch,
};

const STATE: &str = "installation.json";
const CREDENTIAL: &str = "join-token";
const REJOIN: &str = "rejoin.json";
const NODE_CONTAINER: &str = "ferry-node";
const WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Owner {
    Service(String),
    Container,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    Active,
    Paused,
    Left,
}

#[derive(Serialize, Deserialize)]
struct Installation {
    owner: Owner,
    mode: Mode,
    used_token: Option<String>,
}

impl Installation {
    fn load(root: &Path) -> anyhow::Result<Option<Self>> {
        match fs::read(root.join(STATE)) {
            Ok(bytes) => journal::decode(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, root: &Path) -> anyhow::Result<()> {
        journal::write_versioned(root, STATE, self)
    }

    fn claim(&mut self, owner: Owner, takeover: bool) -> anyhow::Result<()> {
        if self.owner != owner {
            ensure!(takeover, "{}", text("clusterOwner"));
            self.owner = owner;
        }
        Ok(())
    }
}

pub(crate) fn write_state(root: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
    journal::write(root, name, bytes)
}

pub(crate) fn lock(root: &Path, name: &str) -> anyhow::Result<File> {
    Ok(fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(root.join(name))?)
}

pub(crate) fn active(root: &Path) -> anyhow::Result<bool> {
    Ok(Installation::load(root)?.is_some_and(|state| state.mode == Mode::Active))
}

pub(super) fn log_command(root: &Path, lines: &str) -> anyhow::Result<tokio::process::Command> {
    let state = Installation::load(root)?.context(text("clusterDiagnosticsNodeMissing"))?;
    Ok(match state.owner {
        Owner::Service(name) => {
            let mut command = tokio::process::Command::new("journalctl");
            command.args([
                "--unit",
                &format!("{name}.service"),
                "--lines",
                lines,
                "--no-pager",
            ]);
            command
        }
        Owner::Container => {
            let mut command = tokio::process::Command::new("docker");
            command.args(["logs", "--tail", lines, NODE_CONTAINER]);
            command
        }
    })
}

pub(crate) fn service_owner(root: &Path, name: &str) -> anyhow::Result<Option<bool>> {
    Ok(Installation::load(root)?.map(|state| state.owner == Owner::Service(name.to_owned())))
}

pub(in crate::cluster) fn installation_kind(root: &Path) -> Option<String> {
    let state = Installation::load(root).ok()??;
    match state.owner {
        Owner::Service(_) => Some("service".into()),
        Owner::Container => std::env::var("FERRY_CLUSTER_INSTALLATION")
            .ok()
            .filter(|kind| matches!(kind.as_str(), "docker" | "compose" | "stack"))
            .or_else(|| Some("container".into())),
    }
}

pub(crate) fn launcher_owns(root: &Path, service: Option<&str>) -> anyhow::Result<bool> {
    let expected = service.map_or(Owner::Container, |name| Owner::Service(name.to_owned()));
    Ok(Installation::load(root)?.is_some_and(|state| state.owner == expected))
}

pub(crate) fn check_node_state(root: &Path) -> anyhow::Result<()> {
    let dir = directory(root);
    rejoin_intent(&dir)?;
    rejoin_intent(&root.join("joining"))?;
    journal::Journal::load(&dir)?;
    if let Some(store) = Store::load(&dir)? {
        store.image()?;
        journal::retained_volumes(&dir, &store.get().cluster_id)?;
    }
    Ok(())
}

fn read_token(path: &Path) -> anyhow::Result<Token> {
    let input: Box<dyn Read> = if path == Path::new("-") {
        Box::new(std::io::stdin())
    } else {
        Box::new(File::open(path).context("无法读取加入令牌文件")?)
    };
    let mut text = String::new();
    input.take(1025).read_to_string(&mut text)?;
    ensure!(text.len() <= 1024, "加入令牌文件过长");
    Token::parse(&text)
}

#[derive(Serialize, Deserialize)]
struct Rejoin {
    token_hash: String,
}

fn rejoin_intent(dir: &Path) -> anyhow::Result<Option<Rejoin>> {
    match fs::read(dir.join(REJOIN)) {
        Ok(bytes) => Ok(Some(journal::decode(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn token_hash(token: &Token) -> String {
    format!("{:x}", Sha256::digest(token.text().as_bytes()))
}

fn secure_dir(path: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(path)?;
    ensure!(
        fs::symlink_metadata(path)?.is_dir(),
        "状态目录不能是符号链接"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn bootstrap<T>(
    rt: &tokio::runtime::Runtime,
    container: bool,
    work: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    rt.block_on(async {
        if !container {
            return work.await;
        }
        let mut term = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        tokio::select! {
            result = work => result,
            _ = term.recv() => bail!("节点安装已停止"),
            _ = interrupt.recv() => bail!("节点安装已停止"),
        }
    })
}

fn remove_file(path: &Path) -> anyhow::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

pub(super) fn start(
    name: &str,
    root: PathBuf,
    mut arguments: Arguments,
    image: Option<String>,
    join: Vec<SocketAddr>,
    credential: Option<PathBuf>,
    container: bool,
    takeover: bool,
    restore: Option<super::Restore>,
    replacement: Option<String>,
    from_compose: Option<(&Path, bool)>,
) -> anyhow::Result<()> {
    ensure!(unsafe { libc::geteuid() } == 0, "请以 root 运行");
    ensure!(root.is_absolute(), "--state-dir 必须是绝对路径");
    check_node_state(&root)?;
    launcher::check(&root)?;
    Installation::load(&root)?;
    let dir = directory(&root);
    let rt = runtime()?;
    let prepared = if let Some((source, yes)) = from_compose {
        if !container {
            crate::service::preflight_system(name, &root)?;
        }
        bootstrap(
            &rt,
            container,
            super::super::import::prepare(&dir, source, arguments.clone(), image.as_deref(), yes),
        )?
    } else {
        ensure!(
            !super::super::import::pending(&dir)?,
            "{}",
            text("importRetry")
        );
        None
    };
    let owner = if container {
        Owner::Container
    } else {
        Owner::Service(name.into())
    };
    secure_dir(&root)?;
    let operation = lock(&root, "operation.lock")?;
    operation.try_lock().context("已有安装操作正在进行")?;
    if from_compose.is_none() {
        ensure!(
            !super::super::import::pending(&dir)?,
            "{}",
            text("importRetry")
        );
    }
    let existing = Installation::load(&root)?;
    launcher::check(&root)?;
    check_node_state(&root)?;
    let was_installed = existing.is_some();
    if !container {
        crate::service::preflight_system(name, &root)?;
    }
    let mut state = existing.unwrap_or(Installation {
        owner: owner.clone(),
        mode: Mode::Active,
        used_token: None,
    });
    let replacing_owner = state.owner != owner;
    state.claim(owner, takeover)?;
    let gate = lock(&root, "launcher.lock")?;
    let store = Store::load(&dir)?;
    ensure!(
        restore.is_none() || store.is_none(),
        "{}",
        super::super::recovery::message("runner.backupRestoreExisting")
    );
    let previous = store.as_ref().map(Store::get);
    if let Some(old) = &replacement {
        ensure!(
            previous
                .as_ref()
                .is_none_or(|node| node.joined_to_replace.as_ref() == Some(old))
                || state.mode == Mode::Left,
            "{}",
            text("clusterReplacementNeedsNew"),
        );
    }
    if replacing_owner || state.mode == Mode::Left || store.is_none() {
        gate.try_lock().context("请先停止原有启动器")?;
    }
    if state.mode == Mode::Paused {
        eprintln!("{}", text("clusterPaused"));
        if replacing_owner {
            state.save(&root)?;
            if !container {
                let node = store.context("本机没有集群身份")?.get();
                crate::service::install_system(
                    name,
                    node.arguments.local_url(),
                    node.host_token,
                    root.clone(),
                )?;
            }
        }
        drop(gate);
        drop(operation);
        return if container {
            launcher::foreground(&root)
        } else {
            Ok(())
        };
    }
    let credential_file = root.join(CREDENTIAL);
    let token = match (state.mode, store.as_ref(), credential.as_deref()) {
        (Mode::Left, _, None) => {
            eprintln!("{}", text("clusterLeft"));
            return Ok(());
        }
        (Mode::Left, _, Some(path)) => match read_token(path) {
            Ok(token) if state.used_token.as_deref() != Some(token_hash(&token).as_str()) => {
                Some(token)
            }
            Ok(_) => {
                eprintln!("{}", text("clusterLeft"));
                return Ok(());
            }
            Err(_) if explicit_missing(path) => {
                eprintln!("{}", text("clusterLeft"));
                return Ok(());
            }
            Err(error) => return Err(error),
        },
        (_, Some(_), _) => None,
        (_, None, Some(path)) => Some(read_token(path)?),
        (_, None, None) => None,
    };
    if let Some(token) = &token {
        if state.mode == Mode::Left
            && let Some(previous) = &previous
        {
            ensure!(
                previous.certificates.ca_fingerprint()? == token.authority,
                "本机仍保留原集群的数据，请使用原集群的令牌"
            );
        }
        journal::write(&root, CREDENTIAL, token.text().as_bytes())?;
    }
    bootstrap(&rt, container, preflight::check_docker())?;
    let credential_hash = token.as_ref().map(token_hash);
    let resumed = state.mode == Mode::Left
        && rejoin_intent(&dir)?
            .is_some_and(|intent| credential_hash.as_ref() == Some(&intent.token_hash));
    let store = if let Some((source, _)) = from_compose {
        secure_dir(&dir)?;
        bootstrap(
            &rt,
            container,
            super::super::import::run(&dir, source, prepared),
        )?
    } else if resumed {
        remove_file(&crate::enrollment::Enrolment::path(&root))?;
        std::sync::Arc::new(store.context("缺少已加入的节点")?)
    } else if let Some(store) = store.filter(|_| state.mode != Mode::Left) {
        if arguments.addresses().next().is_none() {
            let saved = store.get();
            arguments.private_ip = saved.arguments.private_ip;
            arguments.public_ip = saved.arguments.public_ip;
        }
        ensure!(
            store.get().arguments == arguments,
            "{}",
            text("clusterAddressStartMismatch")
        );
        if image.is_some_and(|image| store.image().is_ok_and(|saved| saved.asked != image)) {
            eprintln!("保留已安装的服务端镜像。要更改版本，请用 cluster upgrade。");
        }
        std::sync::Arc::new(store)
    } else {
        let rejoining = state.mode == Mode::Left;
        let preparing = if rejoining {
            root.join("joining")
        } else {
            dir.clone()
        };
        secure_dir(&preparing)?;
        let interfaces = node::interfaces()?;
        preflight::detect_addresses(&mut arguments)?;
        arguments.validate()?;
        let host = Docker::new(&preparing, &preparing.join("sockets"))?;
        bootstrap(
            &rt,
            container,
            node::check_host(&host, &preparing, &arguments, &interfaces),
        )?;
        eprintln!(
            "节点地址：{}",
            arguments
                .addresses()
                .map(|ip| ip.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        if rejoining && Store::load(&preparing)?.is_none() {
            let token_hash = credential_hash.clone().context("重新加入需要新令牌")?;
            journal::write_versioned(&preparing, REJOIN, &Rejoin { token_hash })?;
        }
        let store = match token.as_ref() {
            Some(_) if rejoining && Store::load(&preparing)?.is_some() => {
                let saved = rejoin_intent(&preparing)?.context("缺少重新加入记录")?;
                ensure!(
                    credential_hash.as_ref() == Some(&saved.token_hash),
                    "请用上次的令牌完成加入"
                );
                std::sync::Arc::new(Store::load(&preparing)?.context("缺少加入记录")?)
            }
            Some(token) => bootstrap(
                &rt,
                container,
                join::join(
                    &preparing,
                    &arguments,
                    arguments.binds(&interfaces),
                    &join,
                    token,
                    Duration::from_secs(2),
                    replacement,
                ),
            )?,
            None if !rejoining && restore.is_some() => {
                let from = restore.as_ref().context("缺少备份")?;
                bootstrap(
                    &rt,
                    container,
                    crate::cluster::backup::restore(
                        &preparing,
                        &arguments,
                        image.as_deref(),
                        &interfaces,
                        crate::cluster::backup::RestoreInput {
                            source: &from.source,
                            recovery: &from.recovery,
                            passphrase_file: from.passphrase_file.as_deref(),
                            s3_credentials: from.s3_credentials.as_deref(),
                        },
                    ),
                )?
            }
            None if crate::cluster::backup::pending_restore(&preparing)? => {
                bail!("恢复未完成；请重新运行带 --restore 的命令")
            }
            None => bootstrap(
                &rt,
                container,
                node::prepare(&host, &preparing, &arguments, image.as_deref(), &interfaces),
            )?,
        };
        if rejoining {
            if let Some(old) = journal::Journal::load(&dir)? {
                ensure!(
                    old.current.plan.cluster_id == store.get().cluster_id,
                    "保留的数据卷属于另一个集群"
                );
                journal::save_retained_volumes(&preparing, &old)?;
            }
            if dir.exists() {
                let archive = tempfile::Builder::new()
                    .prefix("departed-")
                    .tempdir_in(&root)?
                    .keep();
                fs::rename(&dir, archive.join("cluster"))?;
                fs::File::open(&root)?.sync_all()?;
            }
            fs::rename(&preparing, &dir)?;
            fs::File::open(&root)?.sync_all()?;
            remove_file(&crate::enrollment::Enrolment::path(&root))?;
            std::sync::Arc::new(Store::load(&dir)?.context("找不到已加入的节点")?)
        } else {
            store
        }
    };
    launcher::install(&root)?;
    state.mode = Mode::Active;
    if let Some(token) = &token {
        state.used_token = Some(token_hash(token));
    }
    state.save(&root)?;
    remove_file(&credential_file)?;
    if credential.as_deref() == Some(root.join("swarm-join-token").as_path()) {
        remove_file(&root.join("swarm-join-token"))?;
    }
    let configured = store.get();
    drop(gate);
    if container {
        drop(operation);
        let operating = dir.clone();
        std::thread::spawn(move || {
            if let Err(error) =
                runtime().and_then(|rt| rt.block_on(follow(&operating, &store, true)))
            {
                eprintln!("{error:#}");
            }
        });
        return launcher::foreground(&root);
    }
    if was_installed && !replacing_owner && root.join("service.json").exists() {
        crate::service::control_system(name, "start")?;
    } else {
        crate::service::install_system(
            name,
            configured.arguments.local_url(),
            configured.host_token,
            root,
        )?;
    }
    drop(operation);
    rt.block_on(follow(&dir, &store, false))
}

fn explicit_missing(path: &Path) -> bool {
    path != Path::new("-")
        && matches!(fs::metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn worker() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::args_os().nth(2).context("缺少状态目录")?);
    let gate = lock(&root, "worker.lock")?;
    gate.try_lock().context("已有节点程序运行")?;
    check_node_state(&root)?;
    ensure!(active(&root)?, "集群节点未启用");
    let dir = directory(&root);
    let node = Store::load(&dir)?.context("本机没有集群身份")?.get();
    ensure!(
        !node.removed
            && !node.cluster_id.is_empty()
            && (node.role == ferry_protocol::cluster::members::MemberRole::Database
                || !node.id.is_empty()),
        "本机没有有效的集群身份"
    );
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let mut term = signal(SignalKind::terminate())?;
            let (stop, mut stopped) = watch::channel(false);
            let (confirm, mut confirmed) = watch::channel(false);
            let pipe = stop.clone();
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    if !matches!(line.as_deref(), Ok("confirm")) {
                        break;
                    }
                    confirm.send_replace(true);
                }
                pipe.send_replace(true);
            });
            tokio::spawn(async move {
                term.recv().await;
                stop.send_replace(true);
            });
            let cluster = crate::cluster::Cluster::start(&root);
            loop {
                if ask(&dir, &Action::Probe).await.is_ok() {
                    break;
                }
                tokio::select! {
                    _ = stopped.wait_for(|value| *value) => return Ok(()),
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                }
            }
            use crate::service::supervisor::{Event, emit};
            emit(&Event::Ready {
                version: env!("CARGO_PKG_VERSION").into(),
            })?;
            tokio::select! {
                _ = stopped.wait_for(|value| *value) => return Ok(()),
                result = confirmed.wait_for(|value| *value) => { result?; }
            }
            crate::runtime::run_with_cluster(
                crate::cli::Config {
                    server: node.arguments.local_url(),
                    token: Some(node.host_token),
                    state_dir: root,
                    terminal_conversations: false,
                    managed: false,
                    installation_scope: None,
                    confirmation: None,
                    failed_version: None,
                    failed_reason: None,
                },
                stopped,
                cluster,
            )
            .await
        })
}

pub(super) fn recover(root: &Path, requested: Option<&str>) -> anyhow::Result<()> {
    use crate::cluster::{backup::disaster, container, database};
    let operation = lock(root, "operation.lock")?;
    operation.try_lock()?;
    let mut state = Installation::load(root)?.context("Cluster installation is missing")?;
    ensure!(
        state.mode != Mode::Left,
        "{}",
        super::recovery::message("runner.recoverUnavailable")
    );
    let dir = directory(root);
    let _maintenance = runtime()?.block_on(crate::cluster::upgrade::ordinary_installation(&dir))?;
    let stage = root.join("recovering");
    let saved = root.join("recovering-original");
    let cutover = root.join("recover-cutover");
    if !cutover.try_exists()? {
        let store =
            Store::load(&dir)?.context(super::recovery::message("runner.recoverUnavailable"))?;
        let node = store.get();
        ensure!(
            !node.removed,
            "{}",
            super::recovery::message("runner.recoverUnavailable")
        );
        let rt = runtime()?;
        let copy = rt.block_on(disaster::show_and_select(&dir, &store, requested))?;
        let copy_id = copy.id.clone();
        eprintln!("{}", super::recovery::message("runner.recoverLoss"));
        eprintln!("{}", super::recovery::message("runner.recoverPower"));
        eprintln!("{}", super::recovery::message("runner.recoverConfirm"));
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        disaster::confirm(&answer)?;

        state.mode = Mode::Paused;
        state.save(root)?;
        let worker = lock(root, "worker.lock")?;
        let then = std::time::Instant::now();
        while worker.try_lock().is_err() {
            ensure!(then.elapsed() < WAIT, "Cluster worker did not stop");
            std::thread::sleep(Duration::from_millis(100));
        }
        let store =
            Store::load(&dir)?.context(super::recovery::message("runner.recoverUnavailable"))?;
        secure_dir(&stage)?;
        rt.block_on(async {
            let filter = format!("label={}={}", container::LABEL_CLUSTER, node.cluster_id);
            let running = docker(&["ps", "-q", "--filter", &filter], WAIT).await?;
            for id in running.lines() {
                docker(&["stop", "--timeout", "5", id], WAIT).await?;
            }
            disaster::prepare(&stage, &store, copy).await
        })?;
        journal::write(root, "recover-cutover", copy_id.as_bytes())?;
    } else if let Some(requested) = requested {
        ensure!(
            fs::read_to_string(&cutover)? == requested,
            "{}",
            super::recovery::message("runner.recoverSelect")
        );
    }
    if stage.exists() {
        ensure!(
            state.mode == Mode::Paused && Store::load(&stage)?.is_some(),
            "Prepared recovery is missing or the old installation is running"
        );
        let retired = disaster::retired(&stage)?.context("Missing retired cluster record")?;
        runtime()?.block_on(async {
            let host = Docker::new(&stage, &stage.join("sockets"))?;
            for name in [
                container::name(node::SERVER),
                container::name(database::ROLE),
            ] {
                if let Some(found) = host.container(&name).await? {
                    ensure!(
                        found.cluster_id.as_deref() == Some(&retired.cluster_id) && !found.running,
                        "Existing container is running or has unexpected ownership"
                    );
                    host.remove(&name).await?;
                }
            }
            anyhow::Ok(())
        })?;
        if !saved.exists() {
            crate::update::durable_rename(&dir, &saved, false)?;
            File::open(root)?.sync_all()?;
        }
        crate::update::durable_rename(&stage, &dir, false)?;
        File::open(root)?.sync_all()?;
    }
    let retired = disaster::retired(&dir)?.context("Missing retired cluster record")?;
    let archive = root.join(format!("departed-{}", retired.cluster_id));
    if saved.exists() {
        crate::update::durable_rename(&saved, &archive, false)?;
    }
    state.mode = Mode::Active;
    state.save(root)?;
    if let Owner::Service(name) = state.owner {
        crate::service::control_system(&name, "start")?;
    }
    remove_file(&cutover)?;
    File::open(root)?.sync_all()?;
    disaster::report(&dir)
}

pub(super) fn change(
    root: &Path,
    mode: Mode,
    delete_data: bool,
    uninstall: bool,
) -> anyhow::Result<()> {
    check_node_state(root)?;
    launcher::check(root)?;
    let operation = lock(root, "operation.lock")?;
    operation.try_lock().context("已有安装操作正在进行")?;
    let mut state = Installation::load(root)?.context("本机尚未安装集群")?;
    let dir = directory(root);
    ensure!(
        !super::super::import::pending(&dir)?,
        "{}",
        text("importRetry")
    );
    ensure!(
        state.mode != Mode::Left || mode == Mode::Left,
        "节点已离开，请使用新令牌重新加入"
    );
    if mode == Mode::Active {
        state.mode = mode;
        state.save(root)?;
        if let Owner::Service(name) = state.owner {
            crate::service::control_system(&name, "start")?;
        }
        return Ok(());
    }
    let _maintenance = runtime()?.block_on(crate::cluster::upgrade::ordinary_installation(&dir))?;
    let node = Store::load(&dir)?.map(|store| store.get());
    if mode == Mode::Left
        && let Some(node) = &node
    {
        ensure!(
            node.removed
                || (!node.protection_intent
                    && node
                        .protected_record
                        .as_ref()
                        .is_none_or(|record| !record.protected)),
            "{}",
            text("clusterRemoveBeforeLeave")
        );
    }
    state.mode = mode;
    state.save(root)?;
    remove_file(&root.join(CREDENTIAL))?;
    if let Owner::Service(name) = &state.owner {
        if root.join("service.json").exists() {
            crate::service::control_system(name, "stop")?;
        }
    }
    let worker = lock(root, "worker.lock")?;
    let then = std::time::Instant::now();
    while worker.try_lock().is_err() {
        ensure!(then.elapsed() < WAIT, "节点程序未能停止");
        std::thread::sleep(Duration::from_millis(100));
    }
    runtime()?.block_on(async {
        if let Some(node) = node {
            let filter = format!(
                "label={}={}",
                super::super::container::LABEL_CLUSTER,
                node.cluster_id
            );
            let containers = docker(&["ps", "-aq", "--filter", &filter], WAIT).await?;
            for id in containers.lines() {
                docker(&["stop", "--timeout", "90", id], WAIT).await?;
                if mode == Mode::Left {
                    docker(&["rm", id], WAIT).await?;
                }
            }
            if delete_data {
                let volumes = docker(&["volume", "ls", "-q", "--filter", &filter], WAIT).await?;
                for volume in volumes.lines() {
                    docker(&["volume", "rm", volume], WAIT).await?;
                }
            }
        }
        anyhow::Ok(())
    })?;
    if uninstall && let Owner::Service(name) = &state.owner {
        crate::service::uninstall_system(name)?;
        remove_file(&root.join("service.json"))?;
    }
    if delete_data {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "cluster"
                || name == "joining"
                || name.to_string_lossy().starts_with("departed-")
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
        remove_file(&crate::enrollment::Enrolment::path(root))?;
        remove_file(&root.join(super::LINK_FILE))?;
    }
    if mode == Mode::Left && state.owner == Owner::Container {
        // Last: this command may itself run in the container it removes.
        runtime()?.block_on(async {
            let mounted = format!("volume={}", root.display());
            let containers = docker(&["ps", "-aq", "--filter", &mounted], WAIT).await?;
            for id in containers.lines() {
                let args = docker(&["inspect", "--format", "{{json .Args}}", id], WAIT).await?;
                let args: Vec<String> = serde_json::from_str(&args)?;
                if args.starts_with(&["node-container".into(), "cluster".into(), "start".into()]) {
                    docker(&["rm", "-f", id], WAIT).await?;
                }
            }
            anyhow::Ok(())
        })?;
    }
    Ok(())
}

fn stack_value(value: &str) -> anyhow::Result<String> {
    ensure!(
        !value.is_empty() && !value.chars().any(|ch| ch.is_control() || ch == '$'),
        "Stack 参数无效"
    );
    Ok(serde_json::to_string(value)?)
}

pub(super) fn swarm_stack(
    root: &Path,
    image: &str,
    join: &str,
    first: &str,
    secret: &str,
    replace: Option<u64>,
) -> anyhow::Result<()> {
    for address in join.split(',') {
        join::address(address).map_err(anyhow::Error::msg)?;
    }
    let root_text = root.to_str().context("状态目录不是 UTF-8")?;
    let parent = root
        .parent()
        .and_then(Path::to_str)
        .context("缺少状态目录的上级目录")?;
    ensure!(
        root.is_absolute() && parent != "/" && !root_text.contains(':'),
        "Stack 状态目录必须是普通绝对路径"
    );
    let image = stack_value(image)?;
    let join = stack_value(join)?;
    let first = stack_value(first)?;
    let secret = stack_value(secret)?;
    let root = stack_value(root_text)?;
    let mount = stack_value(&format!("{parent}:{parent}"))?;
    let replace = replace.map_or_else(String::new, |id| format!(", \"--replace\", \"{id}\""));
    println!(
        r#"version: "3.8"
services:
  installer:
    image: {image}
    command: ["cluster", "swarm-install", "--state-dir", {root}, "--image", {image}, "--join", {join}, "--first", {first}{replace}]
    environment:
      SWARM_NODE_HOSTNAME: "{{{{.Node.Hostname}}}}"
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock
      - {mount}
    secrets:
      - source: tokens
        target: ferry-node-tokens
    deploy:
      mode: global
      placement:
        constraints: [node.platform.os == linux]
      restart_policy:
        condition: on-failure
        delay: 30s
secrets:
  tokens:
    external: true
    name: {secret}"#
    );
    Ok(())
}

pub(super) fn swarm_install(
    root: &Path,
    image: &str,
    join: &str,
    first: &str,
    replace: Option<u64>,
) -> anyhow::Result<()> {
    let hostname = std::env::var("SWARM_NODE_HOSTNAME").context("缺少 Swarm 主机名")?;
    if hostname == first {
        return Ok(());
    }
    let secrets = fs::read_to_string("/run/secrets/ferry-node-tokens")?;
    let Some(credential) = secrets.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next()? == hostname)
            .then(|| fields.next())
            .flatten()
    }) else {
        return Ok(());
    };
    let credential = Token::parse(credential)?;
    runtime()?.block_on(async {
        let mut stopped = signal(SignalKind::terminate())?;
        loop {
            // A new task can be placed even while the standalone node is running.
            // Check both Docker and the durable mark each time.
            tokio::select! {
                _ = stopped.recv() => return Ok(()),
                result = ensure_swarm_node(root, image, join, &credential, replace) => { result?; }
            }
            tokio::select! {
                _ = stopped.recv() => return Ok(()),
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
        }
    })
}

async fn ensure_swarm_node(
    root: &Path,
    image: &str,
    join: &str,
    credential: &Token,
    replace: Option<u64>,
) -> anyhow::Result<()> {
    if let Some(state) = Installation::load(root)? {
        if state.mode != Mode::Active || state.owner != Owner::Container {
            return Ok(());
        }
    }
    launcher::check(root)?;
    check_node_state(root)?;
    preflight::check_docker().await?;
    let names = docker(&["ps", "-a", "--format", "{{.Names}}"], WAIT).await?;
    if names.lines().any(|name| name == NODE_CONTAINER) {
        return Ok(());
    }
    secure_dir(root)?;
    let gate = lock(root, "operation.lock")?;
    gate.try_lock().context("已有安装操作正在进行")?;
    if let Some(state) = Installation::load(root)? {
        if state.mode != Mode::Active || state.owner != Owner::Container {
            return Ok(());
        }
    }
    let credential_path = root.join("swarm-join-token");
    let address = if Store::load(&directory(root))?.is_none() {
        let address = docker(&["info", "--format", "{{.Swarm.NodeAddr}}"], WAIT).await?;
        let address: std::net::IpAddr = address.trim().parse().context("Swarm 没有给出主机地址")?;
        journal::write(root, "swarm-join-token", credential.text().as_bytes())?;
        Some(address.to_string())
    } else {
        None
    };
    let root = root.to_str().context("状态目录不是 UTF-8")?;
    let credential_path = credential_path.to_str().context("令牌路径不是 UTF-8")?;
    let mount = format!("{root}:{root}");
    let mut args = vec![
        "create",
        "--name",
        NODE_CONTAINER,
        "--network",
        "host",
        "--restart",
        "unless-stopped",
        "--stop-timeout",
        "120",
        "--log-driver",
        "json-file",
        "--log-opt",
        "max-size=10m",
        "--log-opt",
        "max-file=3",
        "--volume",
        "/var/run/docker.sock:/var/run/docker.sock",
        "--volume",
        &mount,
        "--env",
        "FERRY_CLUSTER_INSTALLATION=stack",
        image,
        "cluster",
    ];
    let old = replace.map(|id| id.to_string());
    if let Some(old) = old.as_deref() {
        args.extend(["replace", old]);
    } else {
        args.push("start");
    }
    args.extend([
        "--state-dir",
        root,
        "--join",
        join,
        "--token",
        credential_path,
    ]);
    if let Some(address) = &address {
        args.extend(["--private-ip", address.as_str()]);
    }
    docker(&args, WAIT).await?;
    drop(gate);
    docker(&["start", NODE_CONTAINER], WAIT).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_installation_uses_its_local_log_source() {
        let root = tempfile::tempdir().unwrap();
        let mut installed = Installation {
            owner: Owner::Service("local-node".into()),
            mode: Mode::Paused,
            used_token: None,
        };
        installed.save(root.path()).unwrap();
        let command = log_command(root.path(), "25").unwrap();
        assert_eq!(command.as_std().get_program(), "journalctl");
        assert!(command.as_std().get_args().eq([
            "--unit",
            "local-node.service",
            "--lines",
            "25",
            "--no-pager",
        ]));

        installed.owner = Owner::Container;
        installed.save(root.path()).unwrap();
        let command = log_command(root.path(), "25").unwrap();
        assert_eq!(command.as_std().get_program(), "docker");
        assert!(
            command
                .as_std()
                .get_args()
                .eq(["logs", "--tail", "25", NODE_CONTAINER])
        );
    }

    #[test]
    fn ownership_requires_an_explicit_handover_and_pause_survives_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = Installation {
            owner: Owner::Service("ferry-cluster".into()),
            mode: Mode::Paused,
            used_token: None,
        };
        state.save(dir.path()).unwrap();
        let mut state = Installation::load(dir.path()).unwrap().unwrap();
        assert!(state.claim(Owner::Container, false).is_err());
        assert_eq!(
            service_owner(dir.path(), "ferry-cluster").unwrap(),
            Some(true)
        );
        state.claim(Owner::Container, true).unwrap();
        state.save(dir.path()).unwrap();
        assert_eq!(
            service_owner(dir.path(), "ferry-cluster").unwrap(),
            Some(false)
        );
        assert!(!active(dir.path()).unwrap());
    }

    #[test]
    fn token_is_read_as_a_path_and_persisted_privately() {
        let dir = tempfile::tempdir().unwrap();
        let token = format!("{}.{}", "a".repeat(64), "b".repeat(64));
        assert!(read_token(Path::new(&token)).is_err());
        journal::write(dir.path(), CREDENTIAL, token.as_bytes()).unwrap();
        let path = dir.path().join(CREDENTIAL);
        assert_eq!(read_token(&path).unwrap().text(), token);
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
