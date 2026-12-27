//! Import a running Compose installation. The old server is fenced before
//! copying, and only a durable cut-over permits activation of the new server.

use super::{
    backup, container, database,
    host::{Docker, Host, docker, inspect},
    i18n::text,
    journal::{self, Journal, Stage, Volume},
    node::{self, Arguments, ComposeSettings, Node, Store},
    preflight,
};
use anyhow::{Context, Result, bail, ensure};
use ferry_protocol::cluster::{Phase, Secret, members::Issued};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    net::{IpAddr, SocketAddr},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const JOURNAL: &str = "compose-import.json";
const POSTGRES: &str = "ferry-cluster-import-postgres";
const SOURCE: &str = "ferry-cluster-import-source";
const PROJECT: &str = "com.docker.compose.project";
const SERVICE: &str = "com.docker.compose.service";
const WORKDIR: &str = "com.docker.compose.project.working_dir";
const CONFIG: &str = "com.docker.compose.project.config_files";
const ENV_FILE: &str = "com.docker.compose.project.environment_file";
const QUICK: Duration = Duration::from_secs(120);
const LONG: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Serialize, Deserialize)]
struct Old {
    directory: PathBuf,
    project: String,
    server: String,
    restart: String,
    auxiliary: Vec<String>,
}

enum Data {
    Bind(PathBuf),
    Volume(String),
}

pub(super) struct Prepared {
    old: Old,
    node: Node,
    source_env: BTreeMap<String, String>,
    database_network: String,
    service: String,
    database_tls: BTreeMap<String, String>,
    data: Data,
    _lock: File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Create,
    Fence,
    Transfer,
    Files,
    Verify,
    Release,
    Finish,
    Done,
}

#[derive(Serialize, Deserialize)]
struct Operation<T = Node> {
    old: Old,
    node: T,
    step: Step,
    cutover: Option<i64>,
}

impl Operation {
    fn save(&self, dir: &Path) -> Result<()> {
        journal::write_versioned(
            dir,
            JOURNAL,
            &Operation {
                old: self.old.clone(),
                node: (self.step != Step::Done).then_some(&self.node),
                step: self.step,
                cutover: self.cutover,
            },
        )
    }

    async fn run(&mut self, dir: &Path, host: &mut impl ImportHost) -> Result<()> {
        while self.step != Step::Done {
            let step = self.step;
            if let Err(error) = host.apply(self, step).await {
                if self.cutover.is_none() {
                    host.rollback(self).await?;
                    remove_record(dir)?;
                }
                return Err(error);
            }
            self.step = match step {
                Step::Create => Step::Fence,
                Step::Fence => Step::Transfer,
                Step::Transfer => Step::Files,
                Step::Files => Step::Verify,
                Step::Verify => {
                    self.cutover = Some(i64::try_from(
                        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
                    )?);
                    Step::Release
                }
                Step::Release => Step::Finish,
                Step::Finish => Step::Done,
                Step::Done => unreachable!(),
            };
            // Leave both installations fenced when persisting the outcome is
            // ambiguous. The next invocation reads the file before acting.
            if let Err(error) = self.save(dir) {
                if self.cutover.is_none() {
                    host.rollback(self).await?;
                    remove_record(dir)?;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    async fn resume(&mut self, dir: &Path, host: &mut impl ImportHost) -> Result<()> {
        if self.cutover.is_none() {
            host.rollback(self).await?;
            remove_record(dir)?;
            bail!("{}", text("importRetry"));
        }
        self.run(dir, host).await
    }
}

trait ImportHost {
    async fn apply(&mut self, operation: &Operation, step: Step) -> Result<()>;
    async fn rollback(&mut self, operation: &Operation) -> Result<()>;
}

fn read_record(dir: &Path) -> Result<Option<Operation<Option<Node>>>> {
    match fs::read(dir.join(JOURNAL)) {
        Ok(bytes) => {
            let operation: Operation<Option<Node>> = journal::decode(&bytes)?;
            ensure!(
                operation.cutover.is_some()
                    == matches!(operation.step, Step::Release | Step::Finish | Step::Done),
                "{}",
                text("importJournal")
            );
            ensure!(
                operation.step == Step::Done || operation.node.is_some(),
                "{}",
                text("importJournal")
            );
            Ok(Some(operation))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read(dir: &Path) -> Result<Option<Operation>> {
    let Some(operation) = read_record(dir)? else {
        return Ok(None);
    };
    let node = match operation.node {
        Some(node) => node,
        None => Store::load(dir)?.context(text("importJournal"))?.get(),
    };
    Ok(Some(Operation {
        old: operation.old,
        node,
        step: operation.step,
        cutover: operation.cutover,
    }))
}

fn remove_record(dir: &Path) -> Result<()> {
    fs::remove_file(dir.join(JOURNAL))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn pending(dir: &Path) -> Result<bool> {
    Ok(read_record(dir)?.is_some_and(|operation| operation.step != Step::Done))
}

fn lock_source(dir: &Path) -> Result<File> {
    let lock = File::open(dir.join("compose.production.yaml"))
        .map_err(|_| anyhow::anyhow!("{}", text("importConfig")))?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("{}", text("importBusy")))?;
    Ok(lock)
}

fn error(key: &str) -> anyhow::Error {
    anyhow::anyhow!("{}", text(key))
}

async fn call(args: &[impl AsRef<std::ffi::OsStr>], limit: Duration, key: &str) -> Result<String> {
    docker(args, limit).await.map_err(|_| error(key))
}

fn field<'a>(value: &'a Value, field: &str, key: &str) -> Result<&'a str> {
    value
        .pointer(field)
        .and_then(Value::as_str)
        .ok_or_else(|| error(key))
}

fn labels(value: &Value) -> &Value {
    &value["Config"]["Labels"]
}

async fn by_label(filter: &str, all: bool) -> Result<Vec<Value>> {
    let ids = call(
        &["ps", if all { "-aq" } else { "-q" }, "--filter", filter],
        QUICK,
        "importContainers",
    )
    .await?;
    let mut result = Vec::new();
    for id in ids.lines() {
        if let Some(container) = inspect("container", id)
            .await
            .map_err(|_| error("importContainers"))?
        {
            result.push(container);
        }
    }
    Ok(result)
}

async fn unused(dir: &Path) -> Result<()> {
    ensure!(
        Store::load(dir)?.is_none() && !dir.join(journal::FILE).exists(),
        "{}",
        text("importExisting")
    );
    for name in [
        container::name(node::SERVER),
        container::previous(node::SERVER),
        container::name(database::ROLE),
        container::previous(database::ROLE),
        POSTGRES.into(),
        SOURCE.into(),
    ] {
        ensure!(
            inspect("container", &name)
                .await
                .map_err(|_| error("importExisting"))?
                .is_none(),
            "{}",
            text("importExisting")
        );
    }
    for name in [database::VOLUME, node::DATA_VOLUME] {
        ensure!(
            inspect("volume", name)
                .await
                .map_err(|_| error("importExisting"))?
                .is_none(),
            "{}",
            text("importExisting")
        );
    }
    Ok(())
}

async fn compose_config(directory: &Path, project: &str, server: &Value) -> Result<Value> {
    let files = labels(server)[CONFIG]
        .as_str()
        .ok_or_else(|| error("importConfig"))?;
    ensure!(
        files
            .split(',')
            .any(|file| directory.join(file) == directory.join("compose.production.yaml")),
        "{}",
        text("importConfig")
    );
    let mut args = vec![
        "compose".into(),
        "--project-directory".into(),
        directory.as_os_str().to_owned(),
        "--project-name".into(),
        project.into(),
    ];
    if let Some(files) = labels(server)[ENV_FILE]
        .as_str()
        .filter(|files| !files.is_empty())
    {
        for file in files.split(',') {
            args.extend(["--env-file".into(), directory.join(file).into_os_string()]);
        }
    } else if !directory.join(".env").is_file() && directory.join(".env.production").is_file() {
        args.extend([
            "--env-file".into(),
            directory.join(".env.production").into_os_string(),
        ]);
    }
    for file in files.split(',') {
        args.extend(["--file".into(), directory.join(file).into_os_string()]);
    }
    args.extend(["config".into(), "--format".into(), "json".into()]);
    let config = call(&args, QUICK, "importConfig").await?;
    serde_json::from_str(&config).map_err(|_| error("importConfig"))
}

fn environment(value: &Value) -> Result<BTreeMap<String, String>> {
    value["Config"]["Env"]
        .as_array()
        .ok_or_else(|| error("importConfig"))?
        .iter()
        .map(|item| {
            item.as_str()
                .and_then(|item| item.split_once('='))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .ok_or_else(|| error("importConfig"))
        })
        .collect()
}

fn database_url(env: &BTreeMap<String, String>) -> Result<&str> {
    let url = env
        .get("FERRY_DATABASE_URL")
        .ok_or_else(|| error("importDatabase"))?;
    let parsed = reqwest::Url::parse(url).map_err(|_| error("importDatabase"))?;
    match parsed.scheme() {
        "mysql" => bail!("{}", text("importMysql")),
        "postgres" | "postgresql" if parsed.host_str().is_some() => Ok(url),
        _ => bail!("{}", text("importDatabase")),
    }
}

fn unescape(component: &str) -> Result<String> {
    let mut decoded = Vec::new();
    let mut bytes = component.bytes();
    let nibble = |byte: u8| {
        (byte as char)
            .to_digit(16)
            .ok_or_else(|| error("importDatabase"))
    };
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = nibble(bytes.next().ok_or_else(|| error("importDatabase"))?)?;
            let low = nibble(bytes.next().ok_or_else(|| error("importDatabase"))?)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).map_err(|_| error("importDatabase"))
}

fn pg_service(url: &reqwest::Url) -> Result<String> {
    let mut fields = BTreeMap::from([
        (
            "host".to_owned(),
            url.host_str()
                .ok_or_else(|| error("importDatabase"))?
                .trim_matches(['[', ']'])
                .into(),
        ),
        ("port".into(), url.port().unwrap_or(5432).to_string()),
        (
            "dbname".into(),
            unescape(url.path().trim_start_matches('/'))?,
        ),
        ("user".into(), unescape(url.username())?),
        (
            "password".into(),
            unescape(url.password().unwrap_or_default())?,
        ),
        ("connect_timeout".into(), "10".into()),
    ]);
    for (key, value) in url.query_pairs() {
        ensure!(
            matches!(
                key.as_ref(),
                "sslmode"
                    | "sslrootcert"
                    | "sslcert"
                    | "sslkey"
                    | "application_name"
                    | "options"
                    | "connect_timeout"
            ),
            "{}",
            text("importDatabase")
        );
        fields.insert(key.into_owned(), value.into_owned());
    }
    ensure!(
        fields
            .values()
            .all(|value| !value.contains(['\r', '\n', '\0'])),
        "{}",
        text("importDatabase")
    );
    let mut service = String::from("[source]\n");
    for (key, value) in fields {
        service.push_str(&format!("{key}={value}\n"));
    }
    Ok(service)
}

async fn database_tls(server: &str, url: &mut reqwest::Url) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    let mut options = url.query_pairs().into_owned().collect::<Vec<_>>();
    for (key, value) in &mut options {
        if matches!(key.as_str(), "sslrootcert" | "sslcert" | "sslkey") {
            let content = call(
                &["exec", server, "cat", "--", value],
                QUICK,
                "importDatabase",
            )
            .await?;
            ensure!(
                !content.is_empty() && !content.contains('\u{fffd}'),
                "{}",
                text("importDatabase")
            );
            files.insert(key.clone(), content);
            *value = format!("/control/{key}");
        }
    }
    if !files.is_empty() {
        url.query_pairs_mut().clear().extend_pairs(&options);
    }
    Ok(files)
}

fn published(server: &Value) -> Result<(Vec<IpAddr>, u16)> {
    let bindings = server["NetworkSettings"]["Ports"]["4290/tcp"]
        .as_array()
        .ok_or_else(|| error("importPort"))?;
    let first = bindings.first().ok_or_else(|| error("importPort"))?;
    let host_port = field(first, "/HostPort", "importPort")?;
    let port = host_port.parse::<u16>().map_err(|_| error("importPort"))?;
    ensure!(port != 0, "{}", text("importPort"));
    let mut ips = Vec::new();
    for binding in bindings {
        ensure!(binding["HostPort"] == host_port, "{}", text("importPort"));
        let ip = field(binding, "/HostIp", "importPort")?
            .parse::<IpAddr>()
            .map_err(|_| error("importPort"))?;
        ensure!(!ips.contains(&ip), "{}", text("importPort"));
        ips.push(ip);
    }
    Ok((ips, port))
}

pub(super) fn bind(address: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    use std::os::fd::AsRawFd;
    use tokio::net::TcpSocket;

    let socket = if address.is_ipv6() {
        let socket = TcpSocket::new_v6()?;
        // Docker lists its IPv4 and IPv6 publications separately.
        let enabled: libc::c_int = 1;
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IPV6,
                libc::IPV6_V6ONLY,
                (&enabled as *const libc::c_int).cast(),
                std::mem::size_of_val(&enabled) as libc::socklen_t,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        socket
    } else {
        TcpSocket::new_v4()?
    };
    socket.set_reuseaddr(true)?;
    socket.bind(address)?;
    socket.listen(1024)
}

fn mount(server: &Value, directory: &Path) -> Result<Data> {
    let mounts = server["Mounts"]
        .as_array()
        .ok_or_else(|| error("importFiles"))?;
    ensure!(
        mounts.iter().all(|mount| !mount["Destination"]
            .as_str()
            .unwrap_or_default()
            .starts_with("/data/")),
        "{}",
        text("importFiles")
    );
    let mount = mounts
        .iter()
        .find(|mount| mount["Destination"] == "/data")
        .ok_or_else(|| error("importFiles"))?;
    match mount["Type"].as_str() {
        Some("bind") => {
            let path = PathBuf::from(field(mount, "/Source", "importFiles")?);
            let expected = directory.join("data/ferry");
            ensure!(path == expected && path.is_dir(), "{}", text("importFiles"));
            Ok(Data::Bind(path))
        }
        Some("volume") => Ok(Data::Volume(
            field(mount, "/Name", "importFiles")?.to_owned(),
        )),
        _ => bail!("{}", text("importFiles")),
    }
}

fn restart_policy(server: &Value) -> Result<String> {
    let policy = &server["HostConfig"]["RestartPolicy"];
    let name = policy["Name"]
        .as_str()
        .ok_or_else(|| error("importContainers"))?;
    match name {
        "" | "no" => Ok("no".into()),
        "always" | "unless-stopped" => Ok(name.into()),
        "on-failure" => Ok(match policy["MaximumRetryCount"].as_u64() {
            Some(n) if n > 0 => format!("on-failure:{n}"),
            _ => name.into(),
        }),
        _ => bail!("{}", text("importContainers")),
    }
}

async fn source_key(
    server: &str,
    env: &BTreeMap<String, String>,
    name: &str,
    file: &str,
) -> Result<String> {
    // The source inspection already checks Vault's file mode and agreement with the environment.
    if let Some(path) = env.get(file) {
        call(&["exec", server, "cat", "--", path], QUICK, "importKeys").await
    } else {
        Ok(env.get(name).cloned().unwrap_or_default())
    }
}

pub(super) async fn prepare(
    dir: &Path,
    source: &Path,
    mut arguments: Arguments,
    image: Option<&str>,
    yes: bool,
) -> Result<Option<Prepared>> {
    if read_record(dir)?.is_some() {
        return Ok(None);
    }
    call(&["compose", "version"], QUICK, "importCompose").await?;
    preflight::check_docker().await?;
    let source = source.canonicalize().map_err(|_| error("importConfig"))?;
    let lock = lock_source(&source)?;
    let servers = by_label(&format!("label={SERVICE}=ferry"), false).await?;
    let mut matches = servers.into_iter().filter(|server| {
        labels(server)[WORKDIR]
            .as_str()
            .is_some_and(|path| Path::new(path) == source)
    });
    let server = matches.next().ok_or_else(|| error("importContainers"))?;
    ensure!(matches.next().is_none(), "{}", text("importContainers"));
    let project = labels(&server)[PROJECT]
        .as_str()
        .ok_or_else(|| error("importContainers"))?;
    let server_id = field(&server, "/Id", "importContainers")?;
    let config = compose_config(&source, project, &server).await?;
    let mut source_env = environment(&server)?;
    let configured = &config["services"]["ferry"]["environment"];
    for name in [
        "FERRY_DATABASE_URL",
        "FERRY_MASTER_KEY",
        "FERRY_MASTER_KEY_FILE",
        "FERRY_MASTER_KEY_PREVIOUS",
        "FERRY_MASTER_KEY_PREVIOUS_FILE",
        "FERRY_TRUSTED_PROXIES",
        "FERRY_SECURE_COOKIE",
    ] {
        ensure!(
            configured[name].as_str().unwrap_or_default()
                == source_env.get(name).map(String::as_str).unwrap_or_default(),
            "{}",
            text("importConfigChanged")
        );
    }
    let url = database_url(&source_env)?;
    unused(dir).await?;
    let mut database_host = reqwest::Url::parse(url).map_err(|_| error("importDatabase"))?;
    let database_tls = database_tls(server_id, &mut database_host).await?;
    let service = pg_service(&database_host)?;
    let containers = by_label(&format!("label={PROJECT}={project}"), true).await?;
    ensure!(
        containers
            .iter()
            .all(|item| { labels(item)[SERVICE] != "ferry" || item["Id"] == server_id }),
        "{}",
        text("importContainers")
    );
    let running_service = |service: &str| {
        containers
            .iter()
            .find(|item| labels(item)[SERVICE] == service && item["State"]["Running"] == true)
    };
    let network = |name: &str| {
        config["networks"][name]["name"]
            .as_str()
            .filter(|name| server["NetworkSettings"]["Networks"].get(name).is_some())
    };
    let database_network = if database_host.host_str() == Some("postgres")
        && config["services"]["postgres"].is_object()
    {
        ensure!(
            running_service("postgres").is_some(),
            "{}",
            text("importDatabase")
        );
        network("backend")
    } else {
        network("egress")
    }
    .ok_or_else(|| error("importDatabase"))?
    .to_owned();
    let proxy_network = if let Some(proxy) = running_service("caddy") {
        let name = network("egress").ok_or_else(|| error("importConfig"))?;
        ensure!(
            proxy["NetworkSettings"]["Networks"].get(name).is_some() && !name.contains([',', '=']),
            "{}",
            text("importConfig")
        );
        Some(name.to_owned())
    } else {
        None
    };
    let auxiliary = containers
        .iter()
        .filter(|item| matches!(labels(item)[SERVICE].as_str(), Some("nats" | "redis")))
        .map(|item| field(item, "/Id", "importContainers").map(str::to_owned))
        .collect::<Result<_>>()?;

    let source_image = field(&server, "/Image", "importVersion")?;
    if let Some(image) = image {
        let expected = inspect("image", image)
            .await
            .map_err(|_| error("importVersion"))?
            .ok_or_else(|| error("importVersion"))?;
        ensure!(expected["Id"] == source_image, "{}", text("importVersion"));
    }
    let version = call(
        &["exec", server_id, "ferry-server", "--version"],
        QUICK,
        "importVersion",
    )
    .await?;
    ensure!(
        version.split_whitespace().last() == Some(env!("CARGO_PKG_VERSION")),
        "{}",
        text("importVersion")
    );
    let details = call(
        &[
            "exec",
            server_id,
            "ferry-server",
            "admin",
            "compose-import",
            "inspect",
        ],
        LONG,
        "importSource",
    )
    .await?;
    let details: Value = serde_json::from_str(details.trim()).map_err(|_| error("importSource"))?;
    let bytes = details["bytes"]
        .as_u64()
        .ok_or_else(|| error("importSource"))?;
    let s3 = details["s3"]
        .as_bool()
        .ok_or_else(|| error("importSource"))?;
    ensure!(
        details["postgres"]
            .as_u64()
            .is_some_and(|version| version < 180000),
        "{}",
        text("importPostgresVersion")
    );
    let data = mount(&server, &source)?;
    let special = call(
        &[
            "exec", server_id, "find", "/data", "!", "-type", "d", "!", "-type", "f", "-print",
            "-quit",
        ],
        QUICK,
        "importFiles",
    )
    .await?;
    ensure!(special.is_empty(), "{}", text("importFiles"));
    let usage = call(
        &["exec", server_id, "du", "-sb", "/data"],
        LONG,
        "importFiles",
    )
    .await?;
    let file_bytes = usage
        .split_whitespace()
        .next()
        .and_then(|size| size.parse::<u64>().ok())
        .ok_or_else(|| error("importFiles"))?;
    // Local objects are also written into the cluster catalogue on first start.
    let file_budget = if s3 {
        file_bytes
    } else {
        file_bytes.saturating_mul(2)
    };
    backup::inspect_import_space(dir, server_id, bytes, file_budget)
        .await
        .map_err(|_| error("importSpace"))?;

    let (binds, port) = published(&server)?;
    if proxy_network.is_some() && arguments.port == 443 {
        arguments.port = 8443;
    }
    let interfaces = node::interfaces()?;
    preflight::detect_addresses(&mut arguments)?;
    arguments.validate()?;
    for new_port in [arguments.port, arguments.cluster_port] {
        ensure!(new_port != port, "{}", text("importPort"));
        for ip in arguments.binds(&interfaces) {
            tokio::net::TcpListener::bind((ip, new_port))
                .await
                .map_err(|_| error("importPort"))?;
        }
    }
    let master_key = source_key(
        server_id,
        &source_env,
        "FERRY_MASTER_KEY",
        "FERRY_MASTER_KEY_FILE",
    )
    .await?;
    let master_key = master_key.trim().to_ascii_lowercase();
    let previous = source_key(
        server_id,
        &source_env,
        "FERRY_MASTER_KEY_PREVIOUS",
        "FERRY_MASTER_KEY_PREVIOUS_FILE",
    )
    .await?;
    let previous_master_keys = previous
        .split(',')
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    let valid_key =
        |value: &str| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit());
    ensure!(
        valid_key(&master_key) && previous_master_keys.iter().all(|key| valid_key(key)),
        "{}",
        text("importKeys")
    );
    let asked = image.unwrap_or(field(&server, "/Config/Image", "importVersion")?);
    let pinned = inspect("image", source_image)
        .await
        .map_err(|_| error("importVersion"))?
        .and_then(|image| image["RepoDigests"][0].as_str().map(str::to_owned))
        .ok_or_else(|| error("importVersion"))?;
    let mut node = node::new_node(
        &arguments,
        &interfaces,
        asked.into(),
        pinned,
        uuid::Uuid::new_v4().simple().to_string(),
    )?;
    node.master_key = master_key;
    node.previous_master_keys = previous_master_keys;
    node.id = ((uuid::Uuid::new_v4().as_u128() & ((1u128 << 62) - 1)) + 1).to_string();
    let ca = node
        .certificates
        .ca_key
        .clone()
        .context(text("importTarget"))?;
    node.certificates
        .renew_with(&node.cluster_id, &ca, Some(&node.id), arguments.names())?;
    let public_settings = |key: &str| {
        matches!(
            key,
            "FERRY_TRUSTED_PROXIES" | "FERRY_SECURE_COOKIE" | "FERRY_ALLOWED_HOSTS"
        )
    };
    let storage_settings = |key: &str| {
        key.starts_with("FERRY_ARTIFACT_S3_")
            || key.starts_with("AWS_")
            || key == "FERRY_ARTIFACT_STORE"
    };
    source_env.retain(|key, _| {
        public_settings(key) || storage_settings(key) || key == "FERRY_DATABASE_URL"
    });
    if !database_tls.is_empty() {
        source_env.insert("FERRY_DATABASE_URL".into(), database_host.to_string());
    }
    ensure!(
        source_env
            .values()
            .all(|value| !value.contains(['\r', '\n', '\0'])),
        "{}",
        text("importConfig")
    );
    let mut environment: BTreeMap<_, _> = source_env
        .iter()
        .filter(|(key, _)| public_settings(key) || s3 && storage_settings(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    environment
        .entry("FERRY_SECURE_COOKIE".into())
        .or_insert_with(|| "false".into());
    let listeners = binds
        .iter()
        .map(|&ip| SocketAddr::new(ip, port).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    node.compose = Some(ComposeSettings {
        binds,
        port,
        environment,
        s3,
        proxy_network,
    });
    let old = Old {
        directory: source,
        project: project.into(),
        server: server_id.into(),
        restart: restart_policy(&server)?,
        auxiliary,
    };
    if old.directory.join("data").starts_with(dir) || dir.starts_with(old.directory.join("data")) {
        bail!("{}", text("importConfig"));
    }
    eprintln!("{} {listeners}", text("importPlan"));
    eprintln!("{} {}", text("importClusterPort"), arguments.port);
    eprintln!("{}", text("importDowntime"));
    eprintln!("{}", text("importExcluded"));
    if !yes {
        eprintln!("{}", text("importConfirm"));
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        ensure!(answer.trim() == "yes", "{}", text("importCancelled"));
    }
    Ok(Some(Prepared {
        old,
        node,
        source_env,
        database_network,
        service,
        database_tls,
        data,
        _lock: lock,
    }))
}

struct Real<'a> {
    dir: &'a Path,
    host: Docker,
    prepared: Option<Source>,
}

struct Source {
    env: BTreeMap<String, String>,
    network: String,
    service: String,
    database_tls: BTreeMap<String, String>,
    data: Data,
}

impl Source {
    fn mount(&self, args: &mut Vec<String>, path: &str) -> Result<()> {
        match &self.data {
            Data::Bind(bind) => backup::bind(args, bind, path, true)?,
            Data::Volume(volume) => backup::volume(args, volume, path, true),
        }
        Ok(())
    }
}

fn one_shot(name: &str, network: &str, operation: &Operation) -> Vec<String> {
    let mut args = backup::one_shot(name, network);
    args.extend([
        "--label".into(),
        format!("{}={}", container::LABEL_CLUSTER, operation.node.cluster_id),
    ]);
    args
}

fn append(args: &mut Vec<String>, words: &[&str]) {
    args.extend(words.iter().map(|word| (*word).to_owned()));
}

impl Real<'_> {
    fn control(&self) -> PathBuf {
        self.dir.join("import-work")
    }

    fn sockets(&self) -> PathBuf {
        self.control().join("pg-socket")
    }

    async fn target_admin(
        &self,
        operation: &Operation,
        command: &[&str],
        key: &str,
    ) -> Result<String> {
        let mut args = one_shot(backup::ADMIN, "none", operation);
        backup::bind(&mut args, &self.control(), "/control", true)?;
        backup::bind(&mut args, &self.sockets(), backup::SOCKET, true)?;
        backup::volume(&mut args, operation.node.data_volume(), "/data", true);
        append(
            &mut args,
            &[
                "--entrypoint",
                "/bin/sh",
                &operation.node.pinned,
                "-ec",
                ". /control/env; exec ferry-server admin compose-import \"$@\"",
                "admin",
            ],
        );
        append(&mut args, command);
        call(&args, LONG, key).await
    }

    async fn remove_owned(&self, operation: &Operation) -> Result<()> {
        let filter = format!(
            "label={}={}",
            container::LABEL_CLUSTER,
            operation.node.cluster_id
        );
        let containers = call(&["ps", "-aq", "--filter", &filter], QUICK, "importCleanup").await?;
        for id in containers.lines() {
            call(&["rm", "-f", "-v", id], QUICK, "importCleanup").await?;
        }
        Ok(())
    }

    async fn require_fenced(&self, operation: &Operation) -> Result<()> {
        let old = inspect("container", &operation.old.server)
            .await
            .map_err(|_| error("importFence"))?
            .ok_or_else(|| error("importFence"))?;
        ensure!(
            labels(&old)[PROJECT] == operation.old.project
                && old["State"]["Running"] == false
                && restart_policy(&old)? == "no",
            "{}",
            text("importFence")
        );
        Ok(())
    }

    async fn create(&self, operation: &Operation) -> Result<()> {
        node::refuse_leftovers(&self.host, self.dir)
            .await
            .map_err(|_| error("importExisting"))?;
        self.host
            .pull(database::IMAGE)
            .await
            .map_err(|_| error("importTarget"))?;
        let node = &operation.node;
        let control = self.control();
        fs::create_dir(&control)?;
        fs::set_permissions(&control, fs::Permissions::from_mode(0o700))?;
        backup::admin_env(
            &control,
            Some((&node.master_key, &node.previous_master_keys)),
            Some(&node.database_password),
        )?;
        for name in [node.database_volume(), node.data_volume()] {
            self.host
                .create_volume(name, &node.cluster_id)
                .await
                .map_err(|_| error("importTarget"))?;
            ensure!(
                self.host.volume(name).await?.flatten().as_deref() == Some(&node.cluster_id),
                "{}",
                text("importTarget")
            );
        }
        backup::import_postgres(&control, POSTGRES, node)
            .await
            .map_err(|_| error("importTarget"))?;
        Ok(())
    }

    async fn transfer(&self, operation: &Operation) -> Result<()> {
        self.require_fenced(operation).await?;
        let source = self.prepared.as_ref().context(text("importSource"))?;
        let control = self.control();
        let env: String = source
            .env
            .iter()
            .map(|(key, value)| format!("{key}={value}\n"))
            .collect();
        journal::write(&control, "source.env", env.as_bytes())?;
        journal::write(&control, "pg_service.conf", source.service.as_bytes())?;
        for (name, contents) in &source.database_tls {
            journal::write(&control, name, contents.as_bytes())?;
        }
        let mut args = one_shot(SOURCE, &source.network, operation);
        source.mount(&mut args, "/data")?;
        backup::bind(&mut args, &control, "/control", true)?;
        append(
            &mut args,
            &[
                "--env-file",
                control
                    .join("source.env")
                    .to_str()
                    .context(text("importConfig"))?,
                "-e",
                "FERRY_MASTER_KEY_FILE=/control/master.key",
                "-e",
                "FERRY_MASTER_KEY_PREVIOUS_FILE=/control/master.previous",
                &operation.node.pinned,
                "admin",
                "compose-import",
                "snapshot",
            ],
        );
        let snapshot = call(&args, LONG, "importSource").await?;
        let snapshot: Value =
            serde_json::from_str(snapshot.trim()).map_err(|_| error("importSource"))?;
        ensure!(
            snapshot["s3"].as_bool() == operation.node.compose.as_ref().map(|settings| settings.s3),
            "{}",
            text("importConfigChanged")
        );
        backup::import_space(
            self.dir,
            snapshot["bytes"]
                .as_u64()
                .ok_or_else(|| error("importSource"))?,
            0,
        )
        .await
        .map_err(|_| error("importSpace"))?;
        journal::write(
            &control,
            "source-counts",
            &serde_json::to_vec(&snapshot["counts"])?,
        )?;
        let mut args = one_shot(SOURCE, &source.network, operation);
        backup::bind(&mut args, &control, "/control", false)?;
        append(
            &mut args,
            &[
                "--tmpfs",
                "/var/lib/postgresql/data",
                "--entrypoint",
                "/bin/sh",
                database::IMAGE,
                "-ec",
                "export PGSERVICEFILE=/control/pg_service.conf PGSERVICE=source; exec pg_dump -w -Fc --no-owner --no-acl -f /control/database.dump",
            ],
        );
        call(&args, LONG, "importTransfer").await?;
        let dump = control.join("database.dump");
        let checksum = hash(&dump)?;
        backup::restore_dump(
            &control,
            &self.sockets(),
            false,
            Some(&operation.node.cluster_id),
        )
        .await
        .map_err(|_| error("importTransfer"))?;
        ensure!(hash(&dump)? == checksum, "{}", text("importTransfer"));
        Ok(())
    }

    async fn copy(&self, operation: &Operation) -> Result<()> {
        let source = self.prepared.as_ref().context(text("importFiles"))?;
        let mut args = one_shot(SOURCE, "none", operation);
        source.mount(&mut args, "/source")?;
        backup::volume(&mut args, operation.node.data_volume(), "/data", false);
        append(
            &mut args,
            &[
                "--entrypoint",
                "/bin/bash",
                &operation.node.pinned,
                "-euo",
                "pipefail",
                "-c",
                r#"
            export LC_ALL=C
            test -z "$(find /source ! -type d ! -type f -print -quit)"
            cp -a --no-preserve=ownership /source/. /data/
            digest() {
                (cd "$1"; find . -type f -print0 | sort -z | xargs -0 -r sha256sum --zero | sha256sum)
            }
            old=$(digest /source)
            new=$(digest /data)
            test "$old" = "$new"
            rm -f /data/instance-id /data/setup-token /data/master.key
            chown -R 10001:10001 /data
            sync -f /data
        "#,
            ],
        );
        call(&args, LONG, "importFiles").await?;
        Ok(())
    }

    async fn verify(&self, operation: &Operation) -> Result<()> {
        self.require_fenced(operation).await?;
        let compose = operation
            .node
            .compose
            .as_ref()
            .context(text("importJournal"))?;
        let _listeners = compose
            .binds
            .iter()
            .map(|&ip| bind(SocketAddr::new(ip, compose.port)))
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|_| error("importPort"))?;
        let output = self
            .target_admin(operation, &["verify"], "importVerify")
            .await?;
        let actual: Value =
            serde_json::from_str(output.trim()).map_err(|_| error("importVerify"))?;
        let expected: Value =
            serde_json::from_slice(&fs::read(self.control().join("source-counts"))?)?;
        ensure!(actual == expected, "{}", text("importVerify"));
        let node = &operation.node;
        let identity = json!({
            "cluster_id": node.cluster_id,
            "ca_certificate": node.certificates.ca,
            "ca_key": node.certificates.ca_key,
            "applicant": node.arguments.applicant(node.certificates.public_key()?, &node.host_token),
            "issued": Issued {
                certificate: node.certificates.node.clone(),
                serial: node.certificates.serial.clone(),
                valid_until: node.certificates.valid_until,
            },
        });
        journal::write(
            &self.control(),
            "identity.json",
            &serde_json::to_vec(&identity)?,
        )?;
        self.target_admin(
            operation,
            &["prepare", "/control/identity.json", &node.id],
            "importVerify",
        )
        .await?;
        let temporary = Docker::new(&self.control(), &self.sockets())?;
        let mut plan = node.isolation_plan(
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            &node.original_image(),
            1,
        );
        let role = &mut plan.roles[0];
        role.env.remove("FERRY_CLUSTER_LINK");
        role.env.remove("FERRY_ARTIFACT_STORE");
        role.env.insert(
            "FERRY_DATABASE_URL".into(),
            Secret(format!(
                "postgres://ferry:{}@localhost/ferry?host={}",
                node.database_password,
                node::SOCKETS
            )),
        );
        let spec = container::Spec {
            role,
            cluster_id: &node.cluster_id,
            generation: 1,
            database: false,
            isolated: true,
        };
        temporary
            .write_files(&spec)
            .await
            .map_err(|_| error("importVerify"))?;
        temporary
            .create(&spec)
            .await
            .map_err(|_| error("importVerify"))?;
        let server = container::name(node::SERVER);
        temporary
            .start(&server)
            .await
            .map_err(|_| error("importVerify"))?;
        let started = tokio::time::Instant::now();
        loop {
            let ready = docker(
                &[
                    "exec",
                    &server,
                    "curl",
                    "-fsS",
                    "http://127.0.0.1:4290/api/ready",
                ],
                QUICK,
            )
            .await;
            if ready
                .ok()
                .and_then(|ready| serde_json::from_str::<Value>(&ready).ok())
                .is_some_and(|ready| {
                    ready["ready"] == true
                        && ready["restoring"] == true
                        && ready["cluster_id"] == node.cluster_id
                })
            {
                break;
            }
            ensure!(
                started.elapsed() < QUICK
                    && temporary
                        .container(&server)
                        .await?
                        .is_some_and(|server| server.running),
                "{}",
                text("importVerify")
            );
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        temporary
            .stop(&server)
            .await
            .map_err(|_| error("importVerify"))?;
        temporary
            .remove(&server)
            .await
            .map_err(|_| error("importVerify"))?;
        self.require_fenced(operation).await
    }
}

impl ImportHost for Real<'_> {
    async fn apply(&mut self, operation: &Operation, step: Step) -> Result<()> {
        match step {
            Step::Create => self.create(operation).await,
            Step::Fence => {
                let id = &operation.old.server;
                call(&["update", "--restart=no", id], QUICK, "importFence").await?;
                self.host.stop(id).await.map_err(|_| error("importFence"))?;
                self.require_fenced(operation).await
            }
            Step::Transfer => self.transfer(operation).await,
            Step::Files => self.copy(operation).await,
            Step::Verify => self.verify(operation).await,
            Step::Release => {
                self.require_fenced(operation).await?;
                let at = operation.cutover.context(text("importJournal"))?;
                let postgres = self
                    .host
                    .container(POSTGRES)
                    .await?
                    .context(text("importTarget"))?;
                ensure!(
                    postgres.cluster_id.as_deref() == Some(operation.node.cluster_id.as_str()),
                    "{}",
                    text("importTarget")
                );
                if !postgres.running {
                    self.host
                        .start(POSTGRES)
                        .await
                        .map_err(|_| error("importTarget"))?;
                }
                backup::wait_postgres(POSTGRES)
                    .await
                    .map_err(|_| error("importTarget"))?;
                self.target_admin(
                    operation,
                    &["release", &operation.node.cluster_id, &at.to_string()],
                    "importRelease",
                )
                .await?;
                Ok(())
            }
            Step::Finish => {
                self.require_fenced(operation).await?;
                if let Some(database) = self.host.container(POSTGRES).await?
                    && database.running
                    && database.cluster_id.as_deref() == Some(operation.node.cluster_id.as_str())
                {
                    self.host
                        .stop(POSTGRES)
                        .await
                        .map_err(|_| error("importFinish"))?;
                }
                self.remove_owned(operation).await?;
                for id in &operation.old.auxiliary {
                    if let Some(found) = inspect("container", id)
                        .await
                        .map_err(|_| error("importFinish"))?
                        && found["State"]["Running"] == true
                    {
                        self.host
                            .stop(id)
                            .await
                            .map_err(|_| error("importFinish"))?;
                    }
                }
                let mut node = operation.node.clone();
                node.database = Some(Volume::Established);
                let gateway = self
                    .host
                    .gateway()
                    .await
                    .map_err(|_| error("importFinish"))?;
                let plan = node.plan(gateway, &node.original_image(), 1, true);
                plan.validate()?;
                Journal {
                    current: Stage::after(plan, None),
                    committed: None,
                    phase: Phase::Applying,
                    error: None,
                    volumes: [(node.data_volume().to_owned(), Volume::Established)]
                        .into_iter()
                        .collect(),
                    names: [node::SERVER.to_owned()].into_iter().collect(),
                }
                .store(self.dir)?;
                Store::create(self.dir, node)?;
                if self.control().exists() {
                    fs::remove_dir_all(self.control())?;
                    File::open(self.dir)?.sync_all()?;
                }
                Ok(())
            }
            Step::Done => Ok(()),
        }
    }

    async fn rollback(&mut self, operation: &Operation) -> Result<()> {
        ensure!(operation.cutover.is_none(), "{}", text("importJournal"));
        self.remove_owned(operation).await?;
        let filter = format!(
            "label={}={}",
            container::LABEL_CLUSTER,
            operation.node.cluster_id
        );
        let volumes = call(
            &["volume", "ls", "-q", "--filter", &filter],
            QUICK,
            "importCleanup",
        )
        .await?;
        for volume in volumes.lines() {
            self.host
                .remove_volume(volume)
                .await
                .map_err(|_| error("importCleanup"))?;
        }
        if self.control().exists() {
            fs::remove_dir_all(self.control())?;
        }
        if operation.step != Step::Create {
            let id = &operation.old.server;
            self.host
                .start(id)
                .await
                .map_err(|_| error("importRollback"))?;
            call(
                &["update", "--restart", &operation.old.restart, id],
                QUICK,
                "importRollback",
            )
            .await?;
        }
        eprintln!("{}", text("importRolledBack"));
        Ok(())
    }
}

fn hash(path: &Path) -> Result<[u8; 32]> {
    let mut digest = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(digest.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: [Step; 7] = [
        Step::Create,
        Step::Fence,
        Step::Transfer,
        Step::Files,
        Step::Verify,
        Step::Release,
        Step::Finish,
    ];

    struct Fake {
        dir: PathBuf,
        fail: Option<Step>,
        calls: Vec<Step>,
        old_running: bool,
        restarted: bool,
        open: bool,
    }

    impl ImportHost for Fake {
        async fn apply(&mut self, operation: &Operation, step: Step) -> Result<()> {
            self.calls.push(step);
            let persisted = read(&self.dir)?.unwrap();
            assert_eq!(persisted.step, step);
            if step == Step::Release {
                assert_eq!(persisted.cutover, operation.cutover);
                assert!(persisted.cutover.is_some());
                assert!(!self.old_running);
            }
            if step == Step::Fence {
                self.old_running = false;
            }
            if self.fail == Some(step) {
                bail!("injected failure");
            }
            if step == Step::Finish {
                Store::create(&self.dir, operation.node.clone())?;
                self.open = true;
            }
            assert!(!self.open || !self.old_running);
            Ok(())
        }

        async fn rollback(&mut self, operation: &Operation) -> Result<()> {
            assert!(operation.cutover.is_none());
            assert!(!self.open);
            self.restarted = !self.old_running;
            self.old_running = true;
            Ok(())
        }
    }

    fn operation(dir: &Path, step: Step) -> Operation {
        let arguments = Arguments {
            private_ip: vec!["192.0.2.1".parse().unwrap()],
            public_ip: vec![],
            port: 443,
            cluster_port: 7443,
            domain: None,
            trusted_proxy: vec![],
        };
        let node = node::new_node(
            &arguments,
            &arguments.private_ip,
            "release".into(),
            "release".into(),
            uuid::Uuid::new_v4().simple().to_string(),
        )
        .unwrap();
        let operation = Operation {
            old: Old {
                directory: dir.into(),
                project: "compose-project".into(),
                server: "old-server".into(),
                restart: "unless-stopped".into(),
                auxiliary: vec![],
            },
            node,
            step,
            cutover: matches!(step, Step::Release | Step::Finish | Step::Done).then_some(1234),
        };
        if step == Step::Done {
            Store::create(dir, operation.node.clone()).unwrap();
        }
        operation.save(dir).unwrap();
        operation
    }

    #[tokio::test]
    async fn every_step_failure_returns_to_old_or_keeps_it_fenced() {
        for step in STEPS {
            let dir = tempfile::tempdir().unwrap();
            let mut operation = operation(dir.path(), Step::Create);
            let mut fake = Fake {
                dir: dir.path().into(),
                fail: Some(step),
                calls: vec![],
                old_running: true,
                restarted: false,
                open: false,
            };
            assert!(
                operation.run(dir.path(), &mut fake).await.is_err(),
                "{step:?}"
            );
            if matches!(step, Step::Release | Step::Finish) {
                assert!(!fake.old_running && !fake.restarted && !fake.open);
                assert_eq!(read(dir.path()).unwrap().unwrap().step, step);
            } else {
                assert!(fake.old_running && !fake.open);
                assert_eq!(fake.restarted, step != Step::Create);
                assert!(read(dir.path()).unwrap().is_none());
            }
        }
    }

    #[tokio::test]
    async fn recover_each_persisted_step_and_never_restart_old_after_cutover() {
        for step in STEPS.into_iter().chain([Step::Done]) {
            let dir = tempfile::tempdir().unwrap();
            operation(dir.path(), step);
            let mut record = read(dir.path()).unwrap().unwrap();
            let mut fake = Fake {
                dir: dir.path().into(),
                fail: None,
                calls: vec![],
                old_running: step == Step::Create,
                restarted: false,
                open: step == Step::Done,
            };
            if record.cutover.is_none() {
                assert!(
                    record.resume(dir.path(), &mut fake).await.is_err(),
                    "{step:?}"
                );
                assert!(fake.old_running && !fake.open && fake.calls.is_empty());
                assert!(read(dir.path()).unwrap().is_none());
            } else {
                record.resume(dir.path(), &mut fake).await.unwrap();
                assert!(!fake.old_running && !fake.restarted && fake.open);
                assert_eq!(read(dir.path()).unwrap().unwrap().step, Step::Done);
                assert!(read_record(dir.path()).unwrap().unwrap().node.is_none());
                assert_eq!(record.cutover, Some(1234));
            }
        }
    }

    #[test]
    fn refuses_mysql_sqlite_and_malformed_urls_without_echoing_credentials() {
        for url in [
            "mysql://owner:secret@mysql/ferry",
            "sqlite:///data/ferry",
            "secret",
        ] {
            let env = BTreeMap::from([("FERRY_DATABASE_URL".into(), url.into())]);
            let error = database_url(&env).unwrap_err().to_string();
            assert!(!error.contains("secret"));
            assert_eq!(
                error,
                text(if url.starts_with("mysql://") {
                    "importMysql"
                } else {
                    "importDatabase"
                })
            );
        }
    }

    #[test]
    fn postgres_connection_file_keeps_encoded_credentials_and_refuses_extra_lines() {
        let url =
            reqwest::Url::parse("postgresql://app:p%40ss%2Bw@[::1]:5555/ferry?sslmode=require")
                .unwrap();
        let service = pg_service(&url).unwrap();
        for entry in [
            "user=app",
            "password=p@ss+w",
            "host=::1",
            "port=5555",
            "sslmode=require",
        ] {
            assert!(service.lines().any(|line| line == entry));
        }
        let injected =
            reqwest::Url::parse("postgresql://app:pass%0Ahost=elsewhere@host/ferry").unwrap();
        assert!(pg_service(&injected).is_err());
    }

    #[test]
    fn refuses_missing_or_ambiguous_ports_and_nested_data_mounts() {
        assert!(published(&json!({})).is_err());
        let port = json!({"NetworkSettings":{"Ports":{"4290/tcp":[{"HostIp":"127.0.0.1","HostPort":"12345"}]}}});
        assert_eq!(
            published(&port).unwrap(),
            (vec!["127.0.0.1".parse::<IpAddr>().unwrap()], 12345)
        );
        let dual = json!({"NetworkSettings":{"Ports":{"4290/tcp":[
            {"HostIp":"0.0.0.0","HostPort":"12345"}, {"HostIp":"::","HostPort":"12345"}
        ]}}});
        assert_eq!(
            published(&dual).unwrap(),
            (
                vec![
                    IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                    IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
                ],
                12345
            )
        );
        let mounts = json!({"Mounts":[{"Destination":"/data/subdir","Type":"bind"}]});
        assert!(mount(&mounts, Path::new("/compose")).is_err());
    }
}

pub(super) async fn run(
    dir: &Path,
    source: &Path,
    prepared: Option<Prepared>,
) -> Result<Arc<Store>> {
    let saved = read(dir)?;
    if let Some(operation) = &saved
        && operation.step == Step::Done
    {
        print_complete(operation)?;
        return Ok(Arc::new(Store::load(dir)?.context(text("importJournal"))?));
    }
    let source = source.canonicalize().map_err(|_| error("importConfig"))?;
    let mut host = Real {
        dir,
        host: Docker::new(dir, &dir.join("sockets"))?,
        prepared: None,
    };
    let source_lock;
    let operation = if let Some(mut operation) = saved {
        ensure!(
            operation.old.directory == source,
            "{}",
            text("importJournal")
        );
        source_lock = lock_source(&source)?;
        operation.resume(dir, &mut host).await?;
        operation
    } else {
        let prepared = prepared.context(text("importJournal"))?;
        ensure!(prepared.old.directory == source, "{}", text("importConfig"));
        source_lock = prepared._lock;
        host.prepared = Some(Source {
            env: prepared.source_env,
            network: prepared.database_network,
            service: prepared.service,
            database_tls: prepared.database_tls,
            data: prepared.data,
        });
        let mut operation = Operation {
            old: prepared.old,
            node: prepared.node,
            step: Step::Create,
            cutover: None,
        };
        operation.save(dir)?;
        operation.run(dir, &mut host).await?;
        operation
    };
    let store = Arc::new(Store::load(dir)?.context(text("importJournal"))?);
    print_complete(&operation)?;
    drop(source_lock);
    Ok(store)
}

fn print_complete(operation: &Operation) -> Result<()> {
    eprintln!(
        "{} {} {}",
        text("importComplete"),
        operation.cutover.context(text("importJournal"))?,
        operation.old.server
    );
    eprintln!("{}", text("importRetention"));
    Ok(())
}
