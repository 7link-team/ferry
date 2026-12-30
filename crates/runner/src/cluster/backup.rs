//! Host side of the server's one-shot backup and restore commands.

use super::{
    container, database,
    host::{Docker, Host, docker, docker_input, inspect},
    journal::{self, Journal, Stage, Volume},
    node::{self, Arguments, Node, Store},
    recovery,
};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::{Phase, members::Issued};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    net::IpAddr,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const STATE: &str = "backup.json";
const CREDENTIALS: &str = "backup-s3.json";
const RESTORE: &str = "restore.json";
const ISOLATING: &str = "restore-isolating";
const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
const DAY: u64 = 24 * 60 * 60;
const WEEK: u64 = 7 * DAY;
const QUICK: Duration = Duration::from_secs(30);
const LONG: Duration = Duration::from_secs(24 * 3600);
pub(super) const ADMIN: &str = "ferry-cluster-backup-admin";
const DUMP: &str = "ferry-cluster-backup-dump";
const RESTORE_DB: &str = "ferry-cluster-restore-postgres";
const DRILL_DB: &str = "ferry-cluster-drill-postgres";
const UPGRADE_DB: &str = "ferry-cluster-upgrade-postgres";
pub(super) const SOCKET: &str = "/run/ferry-db";

#[path = "backup/disaster.rs"]
pub(super) mod disaster;

#[derive(Clone, Deserialize, Eq, PartialEq)]
struct Manifest {
    id: String,
    version: String,
    cluster_id: String,
    database_bytes: u64,
    database_disk_bytes: u64,
    objects_bytes: u64,
}

#[derive(Deserialize)]
struct Snapshot {
    snapshot: String,
    dump_bytes: u64,
    objects_bytes: u64,
}

#[derive(Deserialize, Serialize)]
struct State {
    target: String,
    interval_seconds: u64,
    last_backup: Option<u64>,
    last_id: Option<String>,
    last_test_restore: Option<u64>,
    outside_machine: bool,
}

impl State {
    fn load(dir: &Path) -> anyhow::Result<Self> {
        Ok(read(dir.join(STATE))?.unwrap_or_else(|| Self {
            target: dir.join("backups").display().to_string(),
            interval_seconds: DAY,
            last_backup: None,
            last_id: None,
            last_test_restore: None,
            outside_machine: false,
        }))
    }

    fn save(&self, dir: &Path) -> anyhow::Result<()> {
        journal::write(dir, STATE, &serde_json::to_vec(self)?)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn due(last: Option<u64>, period: u64, time: u64) -> bool {
    last.is_none_or(|last| time.saturating_sub(last) >= period)
}

pub(super) fn status(dir: &Path) -> anyhow::Result<serde_json::Value> {
    let state = State::load(dir)?;
    let mut status = serde_json::to_value(&state)?;
    status["test_restore_overdue"] = due(state.last_test_restore, WEEK, now()).into();
    if state.last_backup.is_some()
        && let Some(id) = &state.last_id
    {
        status["last_backup_location"] =
            format!("{}/{id}", state.target.trim_end_matches('/')).into();
    }
    Ok(status)
}

pub(super) fn member_status(
    store: &Store,
) -> Option<ferry_protocol::cluster::members::BackupStatus> {
    if !store.is_primary(false) {
        return None;
    }
    let dir = store.directory();
    let mut status = status(dir).ok()?;
    status["configured_s3"] = serde_json::Value::Bool(credentials(&dir.join(CREDENTIALS)).is_ok());
    serde_json::from_value(status).ok()
}

pub(super) async fn web_requests(
    dir: PathBuf,
    store: Arc<Store>,
    server: Arc<super::entry::Upstream>,
) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ferry_protocol::cluster::members::{
        BackupAction, BackupCompletion, BackupResult, BackupWork,
    };
    let mut completion: Option<BackupCompletion> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let node = store.get();
        if node.id.is_empty() || node.removed {
            continue;
        }
        if completion.is_none() && (!store.is_primary(false) || isolating(&dir).unwrap_or(true)) {
            continue;
        }
        let answer: anyhow::Result<Option<BackupWork>> =
            server.call_as(&node, "/backup-work", &completion).await;
        let Ok(answer) = answer else {
            continue;
        };
        completion = None;
        let Some(work) = answer else {
            continue;
        };
        let valid = || web_authority(&store, &work.generation);
        let result = if !valid() {
            BackupResult::PrimaryChanged
        } else {
            let result = async {
                match work.action {
                    BackupAction::Run => {
                        backup_with_authority(&dir, None, None, valid).await?;
                        Ok(BackupResult::Succeeded)
                    }
                    BackupAction::Target {
                        target,
                        credentials,
                    } => {
                        let _maintenance = super::upgrade::ordinary_action(&dir).await?;
                        web_target(
                            &dir,
                            &target,
                            credentials.as_ref().map(|secret| secret.0.as_bytes()),
                            valid,
                        )?;
                        Ok(BackupResult::Succeeded)
                    }
                    BackupAction::Recovery { passphrase } => {
                        let _maintenance = super::upgrade::ordinary_action(&dir).await?;
                        ensure!(valid(), "Database primary changed");
                        let dir = dir.clone();
                        let bytes = tokio::task::spawn_blocking(move || {
                            let passphrase = zeroize::Zeroizing::new(passphrase.0);
                            super::recovery::encrypted_file(&dir, passphrase.as_bytes())
                        })
                        .await??;
                        Ok(BackupResult::Recovery {
                            encrypted: ferry_protocol::cluster::Secret(STANDARD.encode(bytes)),
                        })
                    }
                }
            }
            .await;
            if valid() {
                result.unwrap_or(BackupResult::Failed)
            } else {
                BackupResult::PrimaryChanged
            }
        };
        completion = Some(BackupCompletion {
            id: work.id,
            result,
        });
    }
}

fn web_authority(store: &Store, generation: &str) -> bool {
    store.is_primary(false)
        && super::failover::route::ready(store).is_ok()
        && store.route.borrow().admits(Some(generation))
}

pub(super) fn configure(dir: &Path, target: &str, supplied: Option<&Path>) -> anyhow::Result<()> {
    let _maintenance = super::upgrade::ordinary(dir)?;
    let store = Store::load(dir)?.context("此主机不是集群节点")?;
    ensure!(store.is_primary(false), "请在数据库所在机器上设置备份");
    let supplied = supplied
        .map(credentials)
        .transpose()?
        .map(zeroize::Zeroizing::new);
    web_target(
        dir,
        target,
        supplied.as_ref().map(|bytes| bytes.as_slice()),
        || store.is_primary(false),
    )
}

fn web_target(
    dir: &Path,
    target: &str,
    supplied: Option<&[u8]>,
    authorized: impl Fn() -> bool + Sync,
) -> anyhow::Result<()> {
    let _lock = acquire(dir)?;
    ensure!(authorized(), "Database primary changed");
    let mut state = State::load(dir)?;
    let repository = Repository::target(target)?;
    if repository.remote {
        if let Some(bytes) = supplied {
            private_file(dir, CREDENTIALS, bytes)?;
        } else {
            credentials(&dir.join(CREDENTIALS))?;
        }
    } else {
        ensure!(supplied.is_none(), "只有 S3 备份需要凭据文件");
    }
    let target = repository.location();
    if state.target != target {
        state.last_backup = None;
        state.last_id = None;
        state.last_test_restore = None;
        state.outside_machine = false;
    }
    state.target = target;
    state.save(dir)
}

pub(super) fn local_target(dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    Ok(Repository::target(&State::load(dir)?.target)?.host)
}

fn read<T: DeserializeOwned>(path: impl AsRef<Path>) -> anyhow::Result<Option<T>> {
    match fs::read(path.as_ref()) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn isolating(dir: &Path) -> anyhow::Result<bool> {
    dir.join(ISOLATING).try_exists().map_err(Into::into)
}

pub(super) fn finish_isolation(dir: &Path) -> anyhow::Result<()> {
    fs::remove_file(dir.join(ISOLATING))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn pending_restore(dir: &Path) -> anyhow::Result<bool> {
    dir.join(RESTORE).try_exists().map_err(Into::into)
}

struct Repository {
    remote: bool,
    host: Option<PathBuf>,
    path: String,
}

impl Repository {
    fn target(given: &str) -> anyhow::Result<Self> {
        if given.starts_with("s3://") {
            return Self::remote(given);
        }
        let host = local_path(given)?;
        Ok(Self {
            remote: false,
            host: Some(host),
            path: "/repo".into(),
        })
    }

    fn source(given: &str) -> anyhow::Result<Self> {
        if given.starts_with("s3://") {
            return Self::remote(given);
        }
        let absolute = local_path(given)?
            .canonicalize()
            .context("备份目录不存在")?;
        let id = absolute
            .file_name()
            .and_then(|part| part.to_str())
            .context("备份目录名无效")?;
        let host = absolute.parent().context("备份目录无效")?.to_owned();
        Ok(Self {
            remote: false,
            host: Some(host),
            path: format!("/repo/{id}"),
        })
    }

    fn remote(given: &str) -> anyhow::Result<Self> {
        let url = reqwest::Url::parse(given)?;
        ensure!(
            url.scheme() == "s3"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "S3 地址无效；请用凭据文件提供密钥"
        );
        Ok(Self {
            remote: true,
            host: None,
            path: given.trim_end_matches('/').into(),
        })
    }

    fn location(&self) -> String {
        self.host
            .as_ref()
            .map_or_else(|| self.path.clone(), |path| path.display().to_string())
    }

    fn attach(&self, args: &mut Vec<String>, readonly: bool) -> anyhow::Result<()> {
        if let Some(host) = &self.host {
            bind(args, host, "/repo", readonly)?;
        }
        Ok(())
    }

    fn outside_machine(&self, credentials: Option<&[u8]>, node: &Node) -> bool {
        credentials.is_some_and(|bytes| remote_s3(bytes, node))
            || self.host.as_deref().is_some_and(|host| {
                existing_ancestor(host)
                    .and_then(disk)
                    .is_ok_and(|disk| disk.remote)
            })
    }
}

fn local_path(given: &str) -> anyhow::Result<PathBuf> {
    let path = std::path::absolute(given)?;
    ensure!(
        path.to_str()
            .is_some_and(|text| !text.contains([',', '"', '\n', '\r'])),
        "备份路径含 Docker 不支持的字符"
    );
    Ok(path)
}

pub(super) fn bind(
    args: &mut Vec<String>,
    source: &Path,
    target: &str,
    readonly: bool,
) -> anyhow::Result<()> {
    let source = source.to_str().context("容器挂载路径无效")?;
    ensure!(
        !source.contains([',', '"', '\n', '\r']),
        "容器挂载路径含无效字符"
    );
    args.extend([
        "--mount".into(),
        format!(
            "type=bind,src={source},dst={target}{}",
            if readonly { ",readonly" } else { "" }
        ),
    ]);
    Ok(())
}

pub(super) fn volume(args: &mut Vec<String>, name: &str, target: &str, readonly: bool) {
    args.extend([
        "--mount".into(),
        format!(
            "type=volume,src={name},dst={target}{}",
            if readonly { ",readonly" } else { "" }
        ),
    ]);
}

fn credentials(path: &Path) -> anyhow::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.mode() & 0o777 == 0o600 && metadata.len() <= 64 * 1024,
        "S3 凭据文件必须是权限为 0600 的普通文件"
    );
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn remote_s3(credentials: &[u8], node: &Node) -> bool {
    let config = serde_json::from_slice::<serde_json::Value>(credentials);
    let Ok(config) = config else { return false };
    if config["endpoint"].is_null() {
        return true;
    }
    let endpoint = config["endpoint"]
        .as_str()
        .and_then(|url| reqwest::Url::parse(url).ok());
    endpoint
        .and_then(|url| {
            url.host_str()?
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .ok()
        })
        .is_some_and(|ip| {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !node.arguments.addresses().any(|address| address == ip)
                && node::interfaces().is_ok_and(|local| !local.contains(&ip))
        })
}

fn private_file(dir: &Path, name: &str, data: &[u8]) -> anyhow::Result<()> {
    journal::write(dir, name, data)
}

fn command(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).into()).collect()
}

pub(super) fn one_shot(name: &str, network: &str) -> Vec<String> {
    command(&[
        "run",
        "--pull",
        "never",
        "--rm",
        "--name",
        name,
        "--network",
        network,
        "--user",
        "0:0",
        "--security-opt",
        "no-new-privileges:true",
        "--no-healthcheck",
    ])
}

fn restricted(args: &mut Vec<String>, memory: &str) {
    args.extend(command(&[
        "--cpus",
        "1",
        "--memory",
        memory,
        "--memory-swap",
        memory,
    ]));
}

pub(super) fn admin_env(
    control: &Path,
    keys: Option<(&str, &[String])>,
    password: Option<&str>,
) -> anyhow::Result<()> {
    let mut scripts = String::new();
    if let Some((current, previous)) = keys {
        let valid = |key: &str| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit());
        ensure!(
            valid(current) && previous.iter().all(|key| valid(key)),
            "主密钥格式无效"
        );
        private_file(control, "master.key", current.as_bytes())?;
        private_file(control, "master.previous", previous.join(",").as_bytes())?;
        scripts.push_str("export FERRY_MASTER_KEY_FILE=/control/master.key\n");
        scripts.push_str("export FERRY_MASTER_KEY_PREVIOUS_FILE=/control/master.previous\n");
    }
    if let Some(password) = password {
        ensure!(
            password.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "数据库密码格式无效"
        );
        scripts.push_str(&format!(
            "export FERRY_DATABASE_URL='postgres://ferry:{password}@localhost/ferry?host={SOCKET}'\n"
        ));
        scripts.push_str(&format!("export PGPASSWORD={password}\n"));
    }
    private_file(control, "env", scripts.as_bytes())
}

pub(super) async fn one_shot_admin(
    dir: &Path,
    image: &str,
    keys: (&str, &[String]),
    database_password: &str,
    operation: &[&str],
    input: &[u8],
    rotation: bool,
) -> anyhow::Result<String> {
    let suffix = if rotation {
        "rotate-secrets"
    } else {
        "recover-admin"
    };
    let name = format!("ferry-cluster-{suffix}");
    let valid = |secret: &str| secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit());
    ensure!(
        valid(keys.0) && keys.1.iter().all(|key| valid(key)) && valid(database_password),
        recovery::message("runner.rotationIdentity")
    );
    let mut stdin = zeroize::Zeroizing::new(
        format!("{}\n{}\n{database_password}\n", keys.0, keys.1.join(",")).into_bytes(),
    );
    stdin.extend_from_slice(input);
    let primary = container::name(database::ROLE);
    let host = Docker::new(dir, &dir.join("sockets"))?;
    let cluster = Store::load(dir)?
        .context(recovery::message("runner.recoveryNode"))?
        .get();
    ensure!(
        host.container(&primary).await?.is_some_and(|container| {
            container.running
                && container.cluster_id.as_deref() == Some(cluster.cluster_id.as_str())
        }),
        recovery::message("runner.recoverAdminDatabaseHost")
    );
    let address = host.address(&primary).await?;
    if rotation && let Some(found) = host.container(&name).await? {
        ensure!(
            found.cluster_id.as_deref() == Some(cluster.cluster_id.as_str()),
            recovery::message("runner.rotationIdentity")
        );
        remove(&host, &name).await?;
    }
    let mut args = one_shot(&name, &format!("container:{primary}"));
    let script = r#"
umask 077
IFS= read -r master
IFS= read -r previous
IFS= read -r password
printf '%s' "$master" >/data/master.key
printf '%s' "$previous" >/data/master.previous
export FERRY_MASTER_KEY_FILE=/data/master.key
export FERRY_MASTER_KEY_PREVIOUS_FILE=/data/master.previous
export FERRY_DATABASE_URL="postgres://ferry:$password@$1/ferry"
shift
exec /usr/local/bin/ferry-server admin "$@"
"#;
    args.extend(command(&[
        "-i",
        "--label",
        &format!("{}={}", container::LABEL_CLUSTER, cluster.cluster_id),
        "--tmpfs",
        "/data:rw,size=8m",
        "--entrypoint",
        "/bin/sh",
        image,
        "-ec",
        script,
        "admin",
        &address.to_string(),
    ]));
    args.extend(command(operation));
    let result = docker_input(
        &args,
        if rotation { LONG } else { QUICK },
        Some(stdin.as_slice()),
    )
    .await;
    if rotation
        && result.is_err()
        && host.container(&name).await.is_ok_and(|found| {
            found.is_some_and(|found| {
                found.cluster_id.as_deref() == Some(cluster.cluster_id.as_str())
            })
        })
    {
        if let Err(error) = remove(&host, &name).await {
            tracing::warn!(%error, "failed to remove the one-shot admin container");
        }
    }
    result
}

pub(super) async fn recover_admin(
    dir: &Path,
    email: &str,
    password: &[u8],
) -> anyhow::Result<String> {
    ensure!(
        !super::rotation::pending(dir),
        recovery::message("runner.rotationPending")
    );
    let store = Store::load(dir)?.context(recovery::message("runner.recoverAdminDatabaseHost"))?;
    let node = store.get();
    ensure!(
        node.role == ferry_protocol::cluster::members::MemberRole::Database && !node.removed,
        recovery::message("runner.recoverAdminDatabaseHost")
    );
    one_shot_admin(
        dir,
        &store.image()?.pinned,
        (&node.master_key, &node.previous_master_keys),
        &node.database_password,
        &[
            "recover-administrator",
            "--machine-name",
            &node.host_name,
            "--",
            email,
        ],
        password,
        false,
    )
    .await
}

fn admin(
    image: &str,
    control: &Path,
    repository: &Repository,
    operation: &str,
    sockets: Option<&Path>,
    data: Option<(&str, bool)>,
    limit: bool,
) -> anyhow::Result<Vec<String>> {
    let network = if repository.remote { "bridge" } else { "none" };
    let mut args = one_shot(ADMIN, network);
    if limit {
        restricted(&mut args, "256m");
    }
    bind(&mut args, control, "/control", false)?;
    for file in ["master.key", "master.previous"] {
        let path = control.join(file);
        if path.is_file() {
            bind(&mut args, &path, &format!("/control/{file}"), true)?;
        }
    }
    let writes_repository = matches!(operation, "backup" | "backup-record");
    repository.attach(&mut args, !writes_repository)?;
    if let Some(sockets) = sockets {
        bind(&mut args, sockets, SOCKET, true)?;
    }
    if let Some((files, readonly)) = data {
        volume(&mut args, files, "/data", readonly);
    } else {
        args.extend(command(&["--tmpfs", "/data:rw,size=8m"]));
    }
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        image,
        "-ec",
        ". /control/env; exec /usr/local/bin/ferry-server admin \"$@\"",
        "admin",
        operation,
        if writes_repository {
            "--target"
        } else {
            "--source"
        },
        &repository.path,
    ]));
    if repository.remote {
        args.extend(command(&["--s3-credentials", "/control/credentials.json"]));
    }
    Ok(args)
}

fn pg_client(
    control: &Path,
    sockets: &Path,
    tool: &str,
    limited: bool,
) -> anyhow::Result<Vec<String>> {
    let mut args = one_shot(DUMP, "none");
    if limited {
        restricted(&mut args, "256m");
    }
    bind(&mut args, control, "/control", false)?;
    bind(&mut args, sockets, SOCKET, true)?;
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        database::IMAGE,
        "-ec",
        ". /control/env; exec \"$@\"",
        "postgres",
        tool,
        "--host",
        SOCKET,
        "--username",
        "ferry",
        "--dbname",
        "ferry",
        "--no-password",
    ]));
    Ok(args)
}

async fn remove(host: &Docker, name: &str) -> anyhow::Result<()> {
    if host.container(name).await?.is_some() {
        docker(&["rm", "-f", "-v", name], QUICK).await?;
    }
    Ok(())
}

fn acquire(dir: &Path) -> anyhow::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("backup.lock"))?;
    lock.try_lock().context("另一个备份或试恢复正在运行")?;
    Ok(lock)
}

#[derive(Clone, Copy)]
struct Disk {
    device: u64,
    free: u64,
    remote: bool,
}

fn disk(path: &Path) -> anyhow::Result<Disk> {
    let metadata = path.metadata()?;
    let stats = disk_stats(path)?;
    Ok(Disk {
        device: metadata.dev(),
        free: space(stats).available,
        // NFS, CIFS and SMB2 are remote even when shown as a directory.
        remote: matches!(stats.f_type as u64, 0x6969 | 0xff534d42 | 0xfe534d42),
    })
}

fn disk_stats(path: &Path) -> anyhow::Result<libc::statfs> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // The call initializes the structure only when it succeeds.
    if unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { stats.assume_init() })
}

fn space(stats: libc::statfs) -> ferry_protocol::cluster::members::Space {
    let bytes = stats.f_bsize as u64;
    ferry_protocol::cluster::members::Space {
        available: (stats.f_bavail as u64).saturating_mul(bytes),
        total: (stats.f_blocks as u64).saturating_mul(bytes),
    }
}

pub(super) fn filesystem_space(
    path: &Path,
) -> anyhow::Result<ferry_protocol::cluster::members::Space> {
    Ok(space(disk_stats(path)?))
}

fn available(disks: &[(Disk, u64)]) -> bool {
    let mut totals = BTreeMap::<u64, (u64, u64)>::new();
    for (disk, need) in disks {
        let (free, total) = totals.entry(disk.device).or_insert((disk.free, GIB));
        *free = (*free).min(disk.free);
        *total = total.saturating_add(*need);
    }
    totals.values().all(|(free, total)| free >= total)
}

fn require_free(disks: &[(Disk, u64)]) -> anyhow::Result<()> {
    ensure!(
        available(disks),
        "{}",
        recovery::message("runner.backupDiskSpace")
    );
    Ok(())
}

pub(super) async fn verify_upgrade_space(
    state: &Path,
    artifact: u64,
    offline: bool,
) -> anyhow::Result<()> {
    // Online staging briefly keeps both the downloaded and installed binary.
    let staged = artifact.saturating_mul(if offline { 1 } else { 2 });
    require_free(&[(disk(state)?, staged), (docker_disk().await?, 0)])
}

fn existing_ancestor(mut path: &Path) -> anyhow::Result<&Path> {
    while !path.try_exists()? {
        path = path.parent().context("备份路径没有可用的父目录")?;
    }
    Ok(path)
}

async fn docker_disk() -> anyhow::Result<Disk> {
    let root = docker(&["info", "--format", "{{.DockerRootDir}}"], QUICK).await?;
    let mut args = command(&["run", "--pull", "never", "--rm", "--network", "none"]);
    bind(&mut args, Path::new(root.trim()), "/storage", true)?;
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        database::IMAGE,
        "-ec",
        "stat -c %d /storage; stat -f -c '%a %S' /storage",
    ]));
    let output = docker(&args, QUICK).await?;
    let values = output
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<u64>, _>>()?;
    let [device, blocks, size] = values.as_slice() else {
        bail!("无法检查 Docker 磁盘空间");
    };
    Ok(Disk {
        device: *device,
        free: blocks.saturating_mul(*size),
        remote: false,
    })
}

pub(super) async fn backup(
    dir: &Path,
    to: Option<&str>,
    supplied: Option<&Path>,
) -> anyhow::Result<String> {
    backup_with_authority(dir, to, supplied, || true).await
}

async fn backup_with_authority(
    dir: &Path,
    to: Option<&str>,
    supplied: Option<&Path>,
    authorized: impl Fn() -> bool + Sync,
) -> anyhow::Result<String> {
    let store = Store::load(dir)?.context("此主机不是集群节点")?;
    // The lock of the backup keeps an upgrade from starting; plans, copies and
    // members must not wait until a long backup is done.
    let _lock = {
        let _maintenance = super::upgrade::ordinary_action(dir).await?;
        acquire(dir)?
    };
    ensure!(authorized(), "Database primary changed");
    let mut state = State::load(dir)?;
    let repository = Repository::target(to.unwrap_or(&state.target))?;
    let replacement = supplied.map(credentials).transpose()?;
    let saved = dir.join(CREDENTIALS);
    let creds = if repository.remote {
        Some(match &replacement {
            Some(bytes) => bytes.clone(),
            None => credentials(&saved)?,
        })
    } else {
        ensure!(supplied.is_none(), "只有 S3 备份需要凭据文件");
        None
    };
    let files = store.get().data_volume().to_owned();
    let manifest = make_backup(
        dir,
        &store,
        &repository,
        creds.as_deref(),
        &files,
        None,
        &authorized,
    )
    .await?;
    if let Some(bytes) = replacement {
        private_file(dir, CREDENTIALS, &bytes)?;
    }
    let target = repository.location();
    if target != state.target {
        state.last_test_restore = None;
    }
    state.target = target;
    state.last_backup = Some(now());
    state.last_id = Some(manifest.id.clone());
    state.outside_machine = repository.outside_machine(creds.as_deref(), &store.get());
    state.save(dir)?;
    Ok(format!(
        "{}/{}",
        state.target.trim_end_matches('/'),
        manifest.id
    ))
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct UpgradeBackup {
    id: String,
    target: String,
    cluster_id: String,
    image: String,
    confirm_local: bool,
}

impl UpgradeBackup {
    pub(super) fn location(&self) -> String {
        format!("{}/{}", self.target.trim_end_matches('/'), self.id)
    }

    fn verify(&self, manifest: &Manifest) -> anyhow::Result<()> {
        ensure!(
            manifest.id == self.id && manifest.cluster_id == self.cluster_id,
            recovery::message("runner.upgradeBackupIdentity")
        );
        Ok(())
    }
}

fn saved_credentials(dir: &Path, repository: &Repository) -> anyhow::Result<Option<Vec<u8>>> {
    repository
        .remote
        .then(|| credentials(&dir.join(CREDENTIALS)))
        .transpose()
}

pub(super) async fn prepare_upgrade(
    dir: &Path,
    operation_id: &str,
    confirm_local: bool,
) -> anyhow::Result<UpgradeBackup> {
    let store = Store::load(dir)?.context(recovery::message("runner.recoveryNode"))?;
    let _lock = acquire(dir)?;
    let node = store.get();
    let repository = Repository::target(&State::load(dir)?.target)?;
    let creds = saved_credentials(dir, &repository)?;
    ensure!(
        repository.outside_machine(creds.as_deref(), &node) || confirm_local,
        recovery::message("runner.upgradeBackupLocal")
    );
    if let Some(target) = &repository.host {
        let ancestor = existing_ancestor(target)?;
        let resolved = ancestor
            .canonicalize()?
            .join(target.strip_prefix(ancestor)?);
        ensure!(
            !resolved.starts_with(dir.canonicalize()?.join("backup-work")),
            recovery::message("runner.upgradeBackupTarget")
        );
        fs::create_dir_all(target)?;
    }
    let id = uuid::Uuid::parse_str(operation_id)?.simple().to_string();
    let backup = UpgradeBackup {
        id,
        target: repository.location(),
        cluster_id: node.cluster_id,
        image: store.image()?.pinned,
        confirm_local,
    };
    let host = Docker::new(dir, &dir.join("sockets"))?;
    let size = backup_database_size(&host).await?;
    let mut checks = vec![(disk(dir)?, size), (docker_disk().await?, 0)];
    if let Some(target) = &repository.host {
        checks.push((disk(target)?, size));
    }
    require_free(&checks)?;
    Ok(backup)
}

pub(super) async fn publish_upgrade_record(
    dir: &Path,
    backup: &UpgradeBackup,
    record: &[u8],
) -> anyhow::Result<()> {
    let _lock = acquire(dir)?;
    let repository = Repository::target(&backup.target)?;
    let creds = saved_credentials(dir, &repository)?;
    let host = Docker::new(dir, &dir.join("sockets"))?;
    remove(&host, ADMIN).await?;
    let scratch = workspace(dir)?;
    let control = scratch.path();
    admin_env(control, None, None)?;
    if let Some(creds) = creds {
        private_file(control, "credentials.json", &creds)?;
    }
    private_file(control, "record.json", record)?;
    let mut args = admin(
        &backup.image,
        control,
        &repository,
        "backup-record",
        None,
        None,
        false,
    )?;
    args.extend(command(&[
        "--id",
        &backup.id,
        "--record",
        "/control/record.json",
    ]));
    docker(&args, QUICK).await?;
    Ok(())
}

pub(super) async fn make_upgrade(dir: &Path, backup: &UpgradeBackup) -> anyhow::Result<()> {
    let store = Store::load(dir)?.context(recovery::message("runner.recoveryNode"))?;
    let _lock = acquire(dir)?;
    let repository = Repository::target(&backup.target)?;
    let creds = saved_credentials(dir, &repository)?;
    let node = store.get();
    let outside_machine = repository.outside_machine(creds.as_deref(), &node);
    ensure!(
        outside_machine || backup.confirm_local,
        recovery::message("runner.upgradeBackupLocal")
    );
    let manifest = make_backup(
        dir,
        &store,
        &repository,
        creds.as_deref(),
        node.data_volume(),
        Some(backup),
        &|| true,
    )
    .await?;
    backup.verify(&manifest)?;
    let scratch = workspace(dir)?;
    let control = scratch.path();
    admin_env(
        control,
        Some((&node.master_key, &node.previous_master_keys)),
        None,
    )?;
    if let Some(creds) = creds {
        private_file(control, "credentials.json", &creds)?;
    }
    let source = Repository::source(&backup.location())?;
    let verified = verify(
        &backup.image,
        control,
        &source,
        &["--check-keys"],
        None,
        false,
    )
    .await?;
    ensure!(
        verified == manifest,
        recovery::message("runner.upgradeBackupIdentity")
    );
    let mut state = State::load(dir)?;
    state.last_backup = Some(now());
    state.last_id = Some(manifest.id);
    state.outside_machine = outside_machine;
    state.target = backup.target.clone();
    state.save(dir)?;
    Ok(())
}

async fn backup_database_size(host: &Docker) -> anyhow::Result<u64> {
    Ok(host
        .primary_sql("SELECT pg_database_size('ferry');")
        .await?
        .trim()
        .parse()?)
}

async fn make_backup(
    dir: &Path,
    store: &Store,
    repository: &Repository,
    credentials: Option<&[u8]>,
    files: &str,
    upgrade: Option<&UpgradeBackup>,
    authorized: &(impl Fn() -> bool + Sync),
) -> anyhow::Result<Manifest> {
    let node = store.get();
    ensure!(store.is_primary(false), "请在数据库主机上运行备份");
    let record = store.record();
    let protected_primary = record.protected
        && record
            .active_copy()
            .is_some_and(|copy| node.id.parse() == Ok(copy.member_id));
    ensure!(!isolating(dir)?, "恢复隔离期间不能备份");
    let sockets = dir.join("sockets");
    let host = Docker::new(dir, &sockets)?;
    // The admin socket cannot forward a new connection to another machine.
    let sockets = sockets.join(super::upgrade::ADMIN_SOCKET);
    ensure!(
        host.volume(files).await?.flatten().as_deref() == Some(node.cluster_id.as_str()),
        "缺少本集群的文件卷"
    );
    let size = backup_database_size(&host).await?;
    let mut checks = vec![(disk(dir)?, size)];
    if let Some(target) = &repository.host {
        let ancestor = existing_ancestor(target)?;
        let resolved = ancestor
            .canonicalize()?
            .join(target.strip_prefix(ancestor)?);
        ensure!(
            !resolved.starts_with(dir.canonicalize()?.join("backup-work")),
            "备份目标不能是临时工作目录"
        );
        checks.push((disk(ancestor)?, size));
    }
    require_free(&checks)?;
    if let Some(target) = &repository.host {
        fs::create_dir_all(target)?;
    }
    remove(&host, ADMIN).await?;
    remove(&host, DUMP).await?;
    let scratch = workspace(dir)?;
    let control = scratch.path();
    admin_env(
        control,
        Some((&node.master_key, &node.previous_master_keys)),
        Some(&node.database_password),
    )?;
    if let Some(credentials) = credentials {
        private_file(control, "credentials.json", credentials)?;
    }
    let image = match upgrade {
        Some(upgrade) => upgrade.image.clone(),
        None => store.image()?.pinned,
    };
    let mut args = admin(
        &image,
        control,
        repository,
        "backup",
        Some(&sockets),
        Some((files, true)),
        false,
    )?;
    if protected_primary {
        args.splice(
            1..1,
            ["--env".into(), format!("FERRY_CLUSTER_MEMBER={}", node.id)],
        );
    }
    args.extend(command(&["--control", "/control"]));
    if let Some(upgrade) = upgrade {
        args.extend(command(&["--id", &upgrade.id]));
    }
    let result = async {
        ensure!(authorized(), "Database primary changed");
        let mut server = std::pin::pin!(docker(&args, LONG));
        let snapshot = loop {
            if let Some(snapshot) = read::<Snapshot>(control.join("snapshot.json"))? {
                break snapshot;
            }
            tokio::select! {
                result = &mut server => {
                    let output = result?;
                    if upgrade.is_some() {
                        return serde_json::from_str(&output).context("backup did not return a manifest");
                    }
                    bail!("备份未提供数据库快照");
                }
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
        };
        let mut checks = vec![(disk(dir)?, snapshot.dump_bytes)];
        if let Some(target) = &repository.host {
            checks.push((
                disk(target)?,
                snapshot.dump_bytes.saturating_add(snapshot.objects_bytes),
            ));
        }
        require_free(&checks)?;
        let mut dump = pg_client(control, &sockets, "pg_dump", false)?;
        dump.extend(command(&[
            "--format=custom",
            "--file=/control/database.dump",
            "--snapshot",
            &snapshot.snapshot,
        ]));
        tokio::select! {
            result = docker(&dump, LONG) => { result?; }
            result = &mut server => {
                result?;
                bail!("备份快照已关闭");
            }
        }
        File::open(control.join("database.dump"))?.sync_all()?;
        private_file(control, "dump.done", b"")?;
        while !control.join("payloads.done").try_exists()? {
            tokio::select! {
                result = &mut server => {
                    result?;
                    bail!("备份未确认数据已写入");
                }
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
        }
        ensure!(authorized(), "Database primary changed");
        private_file(control, "publish.ready", b"")?;
        let output = server.await?;
        serde_json::from_str(&output).context("备份没有返回清单")
    }
    .await;
    if result.is_err() {
        remove(&host, DUMP).await?;
        remove(&host, ADMIN).await?;
    }
    result
}

fn workspace(dir: &Path) -> anyhow::Result<tempfile::TempDir> {
    let path = dir.join("backup-work");
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    // The operation lock excludes every other use, including manual backup.
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry.file_name().to_string_lossy().starts_with("transfer-")
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(tempfile::Builder::new()
        .prefix("transfer-")
        .tempdir_in(path)?)
}

async fn verify(
    image: &str,
    control: &Path,
    repository: &Repository,
    flags: &[&str],
    sockets: Option<&Path>,
    limited: bool,
) -> anyhow::Result<Manifest> {
    let mut args = admin(
        image,
        control,
        repository,
        "verify-backup",
        sockets,
        None,
        limited,
    )?;
    args.extend(command(flags));
    let output = docker(&args, LONG).await?;
    let manifest: Manifest = serde_json::from_str(&output).context("无法读取备份清单")?;
    ensure!(
        !manifest.id.is_empty()
            && manifest
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "备份编号无效"
    );
    semver::Version::parse(&manifest.version).context("备份版本无效")?;
    Ok(manifest)
}

async fn stage(
    image: &str,
    control: &Path,
    source: Repository,
    manifest: &Manifest,
) -> anyhow::Result<Repository> {
    let mut flags = vec!["--check-keys", "--control", "/control"];
    if source.remote {
        flags.push("--stage-objects");
    }
    let checked = verify(image, control, &source, &flags, None, false).await?;
    ensure!(checked == *manifest, "备份清单在恢复期间改变");
    if source.remote {
        return Ok(Repository {
            host: Some(control.join("backup")),
            path: format!("/repo/{}", manifest.id),
            remote: false,
        });
    }
    Ok(source)
}

enum PostgresStorage<'a> {
    Temporary(u64),
    Volume(&'a str),
}

async fn postgres(
    control: &Path,
    name: &str,
    node: &Node,
    storage: PostgresStorage<'_>,
) -> anyhow::Result<PathBuf> {
    let sockets = control.join("pg-socket");
    fs::create_dir(&sockets)?;
    fs::set_permissions(&sockets, fs::Permissions::from_mode(0o777))?;
    // A promoted replica can restore into a fresh volume without the initial
    // primary's bootstrap password.
    let password = if node.superuser_password.is_empty() {
        super::certificates::secret()?
    } else {
        node.superuser_password.clone()
    };
    private_file(control, "pg-password", password.as_bytes())?;
    private_file(
        control,
        "pg-init",
        include_bytes!("../../../../scripts/postgres-init.sh"),
    )?;
    fs::set_permissions(control.join("pg-init"), fs::Permissions::from_mode(0o555))?;
    private_file(control, "app-password", node.database_password.as_bytes())?;
    let mut args = command(&[
        "run",
        "--pull",
        "never",
        "-d",
        "--name",
        name,
        "--network",
        "none",
        "--label",
        &format!("{}={}", container::LABEL_CLUSTER, node.cluster_id),
        "--stop-timeout",
        "120",
        "--security-opt",
        "no-new-privileges:true",
    ]);
    match storage {
        PostgresStorage::Temporary(bytes) => {
            restricted(&mut args, "1g");
            args.extend([
                "--tmpfs".into(),
                format!("/var/lib/postgresql/data:rw,size={bytes}"),
            ]);
        }
        PostgresStorage::Volume(name) => {
            volume(&mut args, name, "/var/lib/postgresql/data", false);
        }
    }
    bind(&mut args, &sockets, SOCKET, false)?;
    bind(
        &mut args,
        &control.join("pg-password"),
        "/run/ferry-pg-password",
        true,
    )?;
    bind(
        &mut args,
        &control.join("app-password"),
        "/run/ferry-app-password",
        true,
    )?;
    bind(
        &mut args,
        &control.join("pg-init"),
        "/docker-entrypoint-initdb.d/10-ferry.sh",
        true,
    )?;
    args.extend(command(&[
        "-e", "POSTGRES_DB=ferry",
        "-e", "POSTGRES_USER=postgres",
        "-e", "POSTGRES_PASSWORD_FILE=/run/ferry-pg-password",
        "-e", "POSTGRES_INITDB_ARGS=--data-checksums --encoding=UTF8 --locale-provider=builtin --locale=C --builtin-locale=C.UTF-8",
        "--entrypoint", "/bin/sh", database::IMAGE, "-ec",
        // The image entrypoint uses the default socket to initialize a new database.
        "export DATABASE_PASSWORD=\"$(cat /run/ferry-app-password)\"; exec docker-entrypoint.sh postgres -c listen_addresses= -c unix_socket_directories=/var/run/postgresql,/run/ferry-db",
    ]));
    docker(&args, QUICK).await?;
    wait_postgres(name).await?;
    Ok(sockets)
}

pub(super) async fn wait_postgres(name: &str) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        let probe = [
            "exec",
            name,
            "/bin/sh",
            "-ec",
            "test \"$(cat /proc/1/comm)\" = postgres; pg_isready -h /run/ferry-db -U ferry -d ferry",
        ];
        let error = match docker(&probe, QUICK).await {
            Ok(_) => return Ok(()),
            Err(error) => error,
        };
        if let Ok(Some(container)) = inspect("container", name).await {
            let state = &container["State"];
            if matches!(state["Status"].as_str(), Some("exited" | "dead")) {
                return Err(error).context(format!(
                    "试恢复数据库未就绪 (exit code {})",
                    state["ExitCode"]
                ));
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(error).context("试恢复数据库未就绪");
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn load_dump(control: &Path, sockets: &Path, limited: bool) -> anyhow::Result<()> {
    restore_dump(control, sockets, limited, None).await
}

pub(super) async fn restore_dump(
    control: &Path,
    sockets: &Path,
    limited: bool,
    cluster: Option<&str>,
) -> anyhow::Result<()> {
    let mut args = pg_client(control, sockets, "pg_restore", limited)?;
    if let Some(cluster) = cluster {
        args.splice(
            1..1,
            [
                "--label".into(),
                format!("{}={cluster}", container::LABEL_CLUSTER),
            ],
        );
        args.extend(command(&["--no-owner", "--no-privileges"]));
    }
    args.extend(command(&[
        "--exit-on-error",
        "--single-transaction",
        "/control/database.dump",
    ]));
    docker(&args, LONG).await?;
    Ok(())
}

pub(super) async fn import_postgres(
    control: &Path,
    name: &str,
    node: &Node,
) -> anyhow::Result<PathBuf> {
    postgres(
        control,
        name,
        node,
        PostgresStorage::Volume(node.database_volume()),
    )
    .await
}

pub(super) async fn import_space(dir: &Path, database: u64, files: u64) -> anyhow::Result<()> {
    require_free(&[
        (disk(existing_ancestor(dir)?)?, database),
        (
            docker_disk().await?,
            database_budget(database).saturating_add(files),
        ),
    ])
}

pub(super) async fn inspect_import_space(
    dir: &Path,
    server: &str,
    database: u64,
    files: u64,
) -> anyhow::Result<()> {
    let state = disk(existing_ancestor(dir)?)?;
    let root = docker(&["info", "--format", "{{.DockerRootDir}}"], QUICK).await?;
    let target = database_budget(database).saturating_add(files);
    if let Ok(storage) = disk(Path::new(root.trim())) {
        return require_free(&[(state, database), (storage, target)]);
    }
    // The container installer cannot stat Docker's host root. The running
    // Compose server's root filesystem is backed by the same Docker storage.
    // Budget both allocations on each filesystem when their identity is unknown.
    let output = docker(&["exec", server, "stat", "-f", "-c", "%a %S", "/"], QUICK).await?;
    let values = output
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<u64>, _>>()?;
    let [blocks, size] = values.as_slice() else {
        bail!("无法检查 Docker 磁盘空间");
    };
    let total = database.saturating_add(target);
    require_free(&[(state, total)])?;
    ensure!(
        blocks.saturating_mul(*size) >= total.saturating_add(GIB),
        "磁盘空间不足"
    );
    Ok(())
}

fn database_budget(size: u64) -> u64 {
    size.saturating_mul(2).saturating_add(128 * MIB)
}

pub(super) async fn restore_upgrade(
    dir: &Path,
    backup: &UpgradeBackup,
) -> anyhow::Result<super::upgrade::Volumes> {
    let _lock = acquire(dir)?;
    let store = Store::load(dir)?.context(recovery::message("runner.recoveryNode"))?;
    let node = store.get();
    ensure!(
        node.cluster_id == backup.cluster_id,
        recovery::message("runner.upgradeBackupIdentity")
    );
    let host = Docker::new(dir, &dir.join("sockets"))?;
    let volumes = super::upgrade::Volumes {
        database: format!("{}-{}", database::VOLUME, backup.id),
        files: format!("{}-{}", node::DATA_VOLUME, backup.id),
    };
    let names = [&volumes.database, &volumes.files];
    let mut existing = Vec::new();
    for name in names {
        if let Some(label) = host.volume(name).await? {
            ensure!(
                label.as_deref() == Some(&node.cluster_id),
                recovery::message("runner.upgradeBackupIdentity")
            );
            existing.push(name);
        }
    }
    remove(&host, ADMIN).await?;
    remove(&host, DUMP).await?;
    remove(&host, UPGRADE_DB).await?;
    if existing.len() == names.len() && upgrade_restore_marker(backup, &volumes, false).await? {
        return Ok(volumes);
    }
    let active = super::upgrade::volumes(dir)?;
    ensure!(
        volumes.database != active.database && volumes.files != active.files,
        recovery::message("runner.upgradeBackupIdentity")
    );

    let source = Repository::source(&backup.location())?;
    let creds = saved_credentials(dir, &source)?;
    let scratch = workspace(dir)?;
    let control = scratch.path();
    admin_env(
        control,
        Some((&node.master_key, &node.previous_master_keys)),
        Some(&node.database_password),
    )?;
    if let Some(creds) = creds {
        private_file(control, "credentials.json", &creds)?;
    }
    let manifest = verify(
        &backup.image,
        control,
        &source,
        &["--check-keys"],
        None,
        false,
    )
    .await?;
    backup.verify(&manifest)?;
    let staging = manifest.database_bytes.saturating_add(if source.remote {
        manifest.objects_bytes
    } else {
        0
    });
    let materialized =
        database_budget(manifest.database_disk_bytes).saturating_add(manifest.objects_bytes);
    require_free(&[(disk(dir)?, staging), (docker_disk().await?, materialized)])?;
    let source = stage(&backup.image, control, source, &manifest).await?;
    for name in existing {
        host.remove_volume(name).await?;
    }
    for name in names {
        host.create_volume(name, &node.cluster_id).await?;
        ensure!(
            host.volume(name).await?.flatten().as_deref() == Some(&node.cluster_id),
            recovery::message("runner.upgradeBackupIdentity")
        );
    }
    ensure!(
        host.volume(node.data_volume()).await?.flatten().as_deref() == Some(&node.cluster_id),
        recovery::message("runner.upgradeBackupIdentity")
    );
    let result = async {
        let sockets = postgres(
            control,
            UPGRADE_DB,
            &node,
            PostgresStorage::Volume(&volumes.database),
        )
        .await?;
        load_dump(control, &sockets, false).await?;
        let mut args = admin(
            &backup.image,
            control,
            &source,
            "restore",
            Some(&sockets),
            Some((&volumes.files, false)),
            false,
        )?;
        let image = args
            .iter()
            .position(|arg| arg == "--entrypoint")
            .context("backup entrypoint")?;
        let mut old_files = Vec::new();
        volume(&mut old_files, node.data_volume(), "/old-data", true);
        args.splice(image..image, old_files);
        args.extend(command(&["--preserve-cluster", "--node-id", &node.id]));
        let restored: Manifest = serde_json::from_str(&docker(&args, LONG).await?)?;
        ensure!(
            restored == manifest,
            recovery::message("runner.upgradeBackupIdentity")
        );
        docker(&["stop", UPGRADE_DB], Duration::from_secs(150)).await?;
        ensure!(
            upgrade_restore_marker(backup, &volumes, true).await?,
            recovery::message("runner.upgradeBackupIdentity")
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    for name in [UPGRADE_DB, DUMP, ADMIN] {
        remove(&host, name).await?;
    }
    result?;
    Ok(volumes)
}

async fn upgrade_restore_marker(
    backup: &UpgradeBackup,
    volumes: &super::upgrade::Volumes,
    publish: bool,
) -> anyhow::Result<bool> {
    let mut args = one_shot(ADMIN, "none");
    volume(&mut args, &volumes.database, "/database", !publish);
    volume(&mut args, &volumes.files, "/data", !publish);
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        &backup.image,
        "-ec",
        r#"
if [ "$1" = write ]; then
  chown -R 10001:10001 /data
  sync -f /data
  printf '%s\n' "$2" > /data/.ferry-upgrade
  sync -f /data
  printf '%s\n' "$2" > /database/.ferry-upgrade
  sync -f /database
fi
if [ -f /database/PG_VERSION ] &&
   [ "$(cat /data/.ferry-upgrade 2>/dev/null)" = "$2" ] &&
   [ "$(cat /database/.ferry-upgrade 2>/dev/null)" = "$2" ]; then
  printf 'restored'
fi
"#,
        "upgrade-restore",
        if publish { "write" } else { "check" },
        &backup.id,
    ]));
    Ok(docker(&args, LONG).await? == "restored")
}

async fn drill(dir: &Path, store: &Store) -> anyhow::Result<()> {
    if super::upgrade::ensure_open(dir).is_err() {
        return Ok(());
    }
    let _lock = acquire(dir)?;
    let mut state = State::load(dir)?;
    if !store.is_primary(false)
        || super::failover::route::ready(store).is_err()
        || !due(state.last_test_restore, WEEK, now())
        || isolating(dir)?
    {
        return Ok(());
    }
    let Some(id) = state.last_id.as_deref() else {
        return Ok(());
    };
    let source = Repository::source(&format!("{}/{id}", state.target.trim_end_matches('/')))?;
    let host = Docker::new(dir, &dir.join("sockets"))?;
    for name in [DRILL_DB, ADMIN, DUMP] {
        remove(&host, name).await?;
    }
    let scratch = workspace(dir)?;
    let control = scratch.path();
    if source.remote {
        private_file(
            control,
            "credentials.json",
            &credentials(&dir.join(CREDENTIALS))?,
        )?;
    }
    let node = store.get();
    let image = store.image()?;
    admin_env(
        control,
        Some((&node.master_key, &node.previous_master_keys)),
        Some(&node.database_password),
    )?;
    let manifest = verify(&image.pinned, control, &source, &[], None, false).await?;
    ensure!(manifest.cluster_id == node.cluster_id, "备份属于另一个集群");
    let pg_space = database_budget(manifest.database_disk_bytes);
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    ensure!(
        pg_space <= 640 * MIB && system.available_memory() >= 1280 * MIB,
        "{}",
        recovery::message("runner.backupDrillResources")
    );
    let staging = manifest.database_bytes.saturating_add(if source.remote {
        manifest.objects_bytes
    } else {
        0
    });
    require_free(&[(disk(dir)?, staging), (docker_disk().await?, 64 * MIB)])?;
    let result = async {
        let source = stage(&image.pinned, control, source, &manifest).await?;
        let sockets = postgres(
            control,
            DRILL_DB,
            &node,
            PostgresStorage::Temporary(pg_space),
        )
        .await?;
        load_dump(control, &sockets, true).await?;
        verify(
            &image.pinned,
            control,
            &source,
            &["--check-database"],
            Some(&sockets),
            true,
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    for name in [DRILL_DB, DUMP, ADMIN] {
        remove(&host, name).await?;
    }
    result?;
    state.last_test_restore = Some(now());
    state.save(dir)
}

pub(super) async fn schedule(dir: PathBuf, store: Arc<Store>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        if super::upgrade::locked(&dir)
            || !store
                .clock()
                .is_some_and(|clock| clock.within_limit(super::members::now()))
        {
            continue;
        }
        let daily = async {
            if store.get().id.is_empty()
                || !store.is_primary(false)
                || super::failover::route::ready(&store).is_err()
                || isolating(&dir)?
            {
                return Ok::<_, anyhow::Error>(());
            }
            let state = State::load(&dir)?;
            if due(state.last_backup, state.interval_seconds, now()) {
                backup(&dir, None, None).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = daily {
            tracing::warn!(%error, "定期备份失败");
        }
        if let Err(error) = drill(&dir, &store).await {
            tracing::warn!(%error, "定期试恢复失败");
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Restore {
    cluster_id: String,
    backup_id: String,
}

async fn discard_interrupted(host: &Docker, dir: &Path, pending: &Restore) -> anyhow::Result<()> {
    let journal = Journal::load(dir)?;
    if let Some(journal) = &journal {
        ensure!(
            journal.current.plan.cluster_id == pending.cluster_id
                && journal.phase == Phase::Applying
                && journal.committed.is_none()
                && host
                    .container(&container::name(node::SERVER))
                    .await?
                    .is_none(),
            "已有部署记录；不会删除恢复卷"
        );
    }
    for name in [node::DATA_VOLUME, database::VOLUME] {
        if let Some(owner) = host.volume(name).await? {
            ensure!(
                owner.as_deref() == Some(&pending.cluster_id),
                "数据卷 {name} 已在使用"
            );
        }
    }
    if let Some(found) = host.container(RESTORE_DB).await? {
        ensure!(
            found.cluster_id.as_deref() == Some(&pending.cluster_id),
            "恢复容器属于另一个集群"
        );
        remove(host, RESTORE_DB).await?;
    }
    for name in [node::DATA_VOLUME, database::VOLUME] {
        if host.volume(name).await?.is_some() {
            host.remove_volume(name).await?;
        }
    }
    if journal.is_some() {
        fs::remove_file(dir.join(journal::FILE))?;
    }
    Ok(())
}

pub(super) struct RestoreInput<'a> {
    pub source: &'a str,
    pub recovery: &'a Path,
    pub passphrase_file: Option<&'a Path>,
    pub s3_credentials: Option<&'a Path>,
}

pub(super) async fn restore(
    dir: &Path,
    arguments: &Arguments,
    image: Option<&str>,
    interfaces: &[IpAddr],
    input: RestoreInput<'_>,
) -> anyhow::Result<Arc<Store>> {
    let _lock = acquire(dir)?;
    let pending: Option<Restore> = read(dir.join(RESTORE))?;
    ensure!(
        Store::load(dir)?.is_none(),
        "{}",
        recovery::message("runner.backupRestoreExisting")
    );

    let source = Repository::source(input.source)?;
    let recovery = recovery::read(input.recovery, input.passphrase_file)?;
    let sockets = dir.join("sockets");
    let host = Docker::new(dir, &sockets)?;
    remove(&host, ADMIN).await?;
    remove(&host, DUMP).await?;
    let scratch = workspace(dir)?;
    let control = scratch.path();
    if source.remote {
        let path = input
            .s3_credentials
            .context("S3 恢复需要 --s3-credentials")?;
        private_file(control, "credentials.json", &credentials(path)?)?;
    }
    admin_env(
        control,
        Some((&recovery.master_key, &recovery.previous_master_keys)),
        None,
    )?;
    let reader = node::server_image(image, env!("CARGO_PKG_VERSION"));
    let reader = host.pin(&reader).await?;
    let manifest = verify(&reader, control, &source, &[], None, false).await?;
    ensure!(
        manifest.cluster_id == recovery.cluster_id,
        "恢复文件与备份的集群编号不同"
    );
    let asked = node::server_image(image, &manifest.version);
    let pinned = host.pin(&asked).await?;
    let verified = verify(&pinned, control, &source, &["--check-keys"], None, false).await?;
    ensure!(verified == manifest, "备份清单在恢复期间改变");
    let version = docker(
        &[
            "run",
            "--pull",
            "never",
            "--rm",
            "--network",
            "none",
            &pinned,
            "--version",
        ],
        QUICK,
    )
    .await?;
    ensure!(
        version.split_whitespace().last() == Some(manifest.version.as_str()),
        "服务端版本与备份不同"
    );
    if let Some(pending) = pending {
        ensure!(
            pending.backup_id == manifest.id,
            "请使用原来的备份重试中断的恢复"
        );
        discard_interrupted(&host, dir, &pending).await?;
    }
    node::refuse_leftovers(&host, dir).await?;
    ensure!(
        host.container(RESTORE_DB).await?.is_none(),
        "主机上已有恢复容器"
    );
    host.pull(database::IMAGE).await?;
    let staging = manifest.database_bytes.saturating_add(if source.remote {
        manifest.objects_bytes
    } else {
        0
    });
    let materialized =
        database_budget(manifest.database_disk_bytes).saturating_add(manifest.objects_bytes);
    require_free(&[(disk(dir)?, staging), (docker_disk().await?, materialized)])?;
    let source = stage(&pinned, control, source, &manifest).await?;

    let cluster_id = uuid::Uuid::new_v4().simple().to_string();
    let pending = Restore {
        cluster_id: cluster_id.clone(),
        backup_id: manifest.id,
    };
    private_file(dir, RESTORE, &serde_json::to_vec(&pending)?)?;
    let mut node = node::new_node(arguments, interfaces, asked, pinned, cluster_id)?;
    node.master_key = recovery.master_key;
    node.previous_master_keys = recovery.previous_master_keys;
    // An ID distinct from restored snowflakes and stable throughout this attempt.
    node.id = ((uuid::Uuid::new_v4().as_u128() & ((1u128 << 62) - 1)) + 1).to_string();
    let ca_key = node
        .certificates
        .ca_key
        .clone()
        .context("缺少新集群 CA 私钥")?;
    node.certificates
        .renew_with(&node.cluster_id, &ca_key, Some(&node.id), arguments.names())?;
    let issued = Issued {
        certificate: node.certificates.node.clone(),
        serial: node.certificates.serial.clone(),
        valid_until: node.certificates.valid_until,
    };
    let identity = serde_json::json!({
        "cluster_id": node.cluster_id,
        "ca_certificate": node.certificates.ca,
        "ca_key": ca_key,
        "applicant": arguments.applicant(node.certificates.public_key()?, &node.host_token),
        "issued": issued,
    });
    private_file(control, "identity.json", &serde_json::to_vec(&identity)?)?;
    admin_env(
        control,
        Some((&node.master_key, &node.previous_master_keys)),
        Some(&node.database_password),
    )?;
    for name in [database::VOLUME, node::DATA_VOLUME] {
        host.create_volume(name, &node.cluster_id).await?;
        ensure!(
            host.volume(name).await?.flatten().as_deref() == Some(&node.cluster_id),
            "新卷归属不符"
        );
    }
    let result = async {
        let sockets = postgres(
            control,
            RESTORE_DB,
            &node,
            PostgresStorage::Volume(database::VOLUME),
        )
        .await?;
        load_dump(control, &sockets, false).await?;
        let mut args = admin(
            &node.pinned,
            control,
            &source,
            "restore",
            Some(&sockets),
            Some((node::DATA_VOLUME, false)),
            false,
        )?;
        args.extend(command(&[
            "--node-id",
            &node.id,
            "--identity-file",
            "/control/identity.json",
        ]));
        docker(&args, LONG).await?;
        let mut owner = one_shot(ADMIN, "none");
        volume(&mut owner, node::DATA_VOLUME, "/data", false);
        owner.extend(command(&[
            "--entrypoint",
            "/bin/sh",
            &node.pinned,
            "-ec",
            "chown -R 10001:10001 /data; sync -f /data",
        ]));
        docker(&owner, LONG).await?;
        docker(&["stop", RESTORE_DB], Duration::from_secs(150)).await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    for name in [RESTORE_DB, DUMP, ADMIN] {
        remove(&host, name).await?;
    }
    result?;
    node.database = Some(Volume::Established);
    let gateway = host.role_gateway(container::RESTORE_NETWORK).await?;
    let plan = node.isolation_plan(gateway, &node.original_image(), 1);
    plan.validate()?;
    Journal {
        names: [node::SERVER.to_owned()].into_iter().collect(),
        current: Stage::after(plan, None),
        committed: None,
        phase: Phase::Applying,
        error: None,
        volumes: [(node::DATA_VOLUME.to_owned(), Volume::Established)]
            .into_iter()
            .collect(),
    }
    .store(dir)?;
    private_file(dir, ISOLATING, b"1\n")?;
    let store = Arc::new(Store::create(dir, node)?);
    fs::remove_file(dir.join(RESTORE))?;
    File::open(dir)?.sync_all()?;
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_and_target_share_the_space_budget_on_one_filesystem() {
        let a = Disk {
            device: 1,
            free: GIB + 100,
            remote: false,
        };
        let b = Disk { device: 2, ..a };
        assert!(!available(&[(a, 51), (a, 50)]));
        assert!(available(&[(a, 51), (a, 49)]));
        assert!(available(&[(a, 51), (b, 50)]));
    }

    #[test]
    fn successful_drill_has_its_own_due_date() {
        assert!(due(None, WEEK, WEEK - 1));
        assert!(!due(Some(1), WEEK, WEEK));
        assert!(due(Some(1), WEEK, WEEK + 1));
    }

    #[test]
    fn repository_rejects_embedded_credentials() {
        assert!(Repository::target("s3://key:secret@bucket/prefix").is_err());
        assert!(Repository::target("s3://bucket/prefix?secret=x").is_err());
        assert!(Repository::target("s3://bucket/prefix").unwrap().remote);
    }

    #[test]
    fn postgres_drill_client_has_no_network_and_has_memory_limit() {
        let args = pg_client(
            Path::new("/tmp/control"),
            Path::new("/tmp/socket"),
            "pg_restore",
            true,
        )
        .unwrap();
        assert!(args.windows(2).any(|pair| pair == ["--network", "none"]));
        assert!(args.windows(2).any(|pair| pair == ["--memory", "256m"]));
        assert!(args.iter().any(|arg| arg == database::IMAGE));
    }

    #[test]
    fn repository_credentials_are_private_and_only_the_mount_is_in_docker_args() {
        let dir = tempfile::tempdir().unwrap();
        let credentials_file = dir.path().join("credentials.json");
        let content = br#"{"access_key":"test-access","secret_key":"test-secret"}"#;
        private_file(dir.path(), "credentials.json", content).unwrap();
        assert_eq!(credentials(&credentials_file).unwrap(), content);
        let repository = Repository::target("s3://backup-bucket").unwrap();
        let args = admin(
            "test-image",
            dir.path(),
            &repository,
            "backup",
            None,
            None,
            false,
        )
        .unwrap();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--s3-credentials", "/control/credentials.json"])
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("test-access") || arg.contains("test-secret"))
        );
        fs::set_permissions(&credentials_file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(credentials(&credentials_file).is_err());
    }

    #[test]
    fn missing_backup_state_defaults_to_daily_and_local() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::load(dir.path()).unwrap();
        assert_eq!(state.interval_seconds, DAY);
        assert_eq!(Path::new(&state.target), dir.path().join("backups"));
        assert!(!state.outside_machine);
        assert!(state.last_test_restore.is_none());
    }

    #[test]
    fn upgrade_backup_reconciliation_checks_the_operation_and_cluster() {
        let backup = UpgradeBackup {
            id: "c755ed769ce24d329c6c2fef9e9d445f".into(),
            target: "s3://backup-bucket/".into(),
            cluster_id: "abc".into(),
            image: "test-image".into(),
            confirm_local: false,
        };
        let mut manifest = Manifest {
            id: backup.id.clone(),
            cluster_id: backup.cluster_id.clone(),
            version: "0.0.1".into(),
            database_bytes: 1,
            database_disk_bytes: 1,
            objects_bytes: 0,
        };
        assert_eq!(
            backup.location(),
            format!("s3://backup-bucket/{}", backup.id)
        );
        assert!(backup.verify(&manifest).is_ok());
        manifest.id = "wrong".into();
        assert!(backup.verify(&manifest).is_err());
        manifest.id.clone_from(&backup.id);
        manifest.cluster_id = "wrong".into();
        assert!(backup.verify(&manifest).is_err());
    }
}
