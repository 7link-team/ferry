//! Everything the executor does to the host apart from its journal: files,
//! Docker and readiness checks. The trait exists so that tests can stop the
//! executor before and after each of these calls.

use super::container::{self, HostFile, LABEL_CLUSTER, LABEL_GENERATION, Spec};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::{Ready, Role};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    future::Future,
    io::Write,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

/// What `docker inspect` says about a container under one of our names.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Container {
    pub(super) cluster_id: Option<String>,
    pub(super) generation: Option<u64>,
    pub(super) running: bool,
}

type Answer<T> = anyhow::Result<T>;

pub(super) trait Host: Send + Sync + 'static {
    /// Whether Docker answers at all.
    fn available(&self) -> impl Future<Output = bool> + Send;
    fn pull(&self, image: &str) -> impl Future<Output = Answer<()>> + Send;
    fn write_files(&self, spec: &Spec<'_>) -> impl Future<Output = Answer<()>> + Send;
    /// Removes the files of every container not in `keep`.
    fn forget_files(&self, keep: &BTreeSet<String>) -> impl Future<Output = Answer<()>> + Send;
    fn container(&self, name: &str) -> impl Future<Output = Answer<Option<Container>>> + Send;
    fn create(&self, spec: &Spec<'_>) -> impl Future<Output = Answer<()>> + Send;
    fn start(&self, name: &str) -> impl Future<Output = Answer<()>> + Send;
    fn stop(&self, name: &str) -> impl Future<Output = Answer<()>> + Send;
    fn rename(&self, from: &str, to: &str) -> impl Future<Output = Answer<()>> + Send;
    fn remove(&self, name: &str) -> impl Future<Output = Answer<()>> + Send;
    /// The cluster a volume belongs to; `Some(None)` without our label.
    fn volume(&self, name: &str) -> impl Future<Output = Answer<Option<Option<String>>>> + Send;
    fn create_volume(
        &self,
        name: &str,
        cluster_id: &str,
    ) -> impl Future<Output = Answer<()>> + Send;
    fn remove_volume(&self, name: &str) -> impl Future<Output = Answer<()>> + Send;
    /// The image by digest, fetched if it is not here yet.
    fn pin(&self, image: &str) -> impl Future<Output = Answer<String>> + Send;
    /// This host's address in the network of the roles, from which they see
    /// everything the node program forwards.
    fn gateway(&self) -> impl Future<Output = Answer<IpAddr>> + Send;
    /// A running container's own address.
    fn address(&self, name: &str) -> impl Future<Output = Answer<IpAddr>> + Send;
    /// Whether PostgreSQL there answers a client of this user and database.
    fn accepts(&self, database: SocketAddr) -> impl Future<Output = bool> + Send;
    fn ready(&self, role: &Role) -> impl Future<Output = Result<(), String>> + Send;
}

#[derive(Clone)]
pub(super) struct Docker {
    files: PathBuf,
    /// Where the database proxy listens.
    sockets: PathBuf,
}

const QUICK: Duration = Duration::from_secs(120);
/// Above the longest grace period a plan may ask for.
const STOP: Duration = Duration::from_secs(3900);
const PULL: Duration = Duration::from_secs(3600);
const PROBE: Duration = Duration::from_secs(5);

async fn docker(args: &[impl AsRef<OsStr>], limit: Duration) -> anyhow::Result<String> {
    let action = args[0].as_ref().to_string_lossy().into_owned();
    let output = tokio::process::Command::new("docker")
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(limit, output)
        .await
        .with_context(|| format!("docker {action} 超过 {}s 未完成", limit.as_secs()))?
        .context("无法运行 docker")?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    bail!(
        "docker {action} 失败：{}",
        stderr.trim().chars().take(400).collect::<String>()
    )
}

/// `None` when Docker says that the object does not exist, which is not the
/// same as Docker not answering.
async fn inspect(kind: &str, name: &str) -> anyhow::Result<Option<Value>> {
    let args = [kind, "inspect", "--format", "{{json .}}", name];
    match docker(&args, QUICK).await {
        Ok(text) => Ok(Some(
            serde_json::from_str(&text).context("docker inspect 的输出无法解析")?,
        )),
        Err(error) => {
            let text = error.to_string().to_lowercase();
            let missing = [
                format!("no such {kind}"),
                format!("{kind} {} not found", name.to_lowercase()),
            ];
            match missing.iter().any(|missing| text.contains(missing)) {
                true => Ok(None),
                false => Err(error),
            }
        }
    }
}

fn label(value: &Value, name: &str) -> Option<String> {
    value.get(name)?.as_str().map(str::to_owned)
}

impl Docker {
    pub(super) fn new(dir: &Path, sockets: &Path) -> anyhow::Result<Self> {
        let files = dir.join("files");
        // `docker --mount` separates its fields with commas.
        ensure!(
            files
                .to_str()
                .is_some_and(|text| !text.contains([',', '"', '\n'])),
            "状态目录的路径不能包含逗号、引号或换行"
        );
        std::fs::create_dir_all(&files)?;
        let sockets = sockets.to_owned();
        Ok(Self { files, sockets })
    }

    fn files_of(&self, spec: &Spec<'_>) -> PathBuf {
        self.files
            .join(container::files_name(&spec.role.name, spec.generation))
    }

    async fn network(&self, name: &str) -> anyhow::Result<Value> {
        if let Some(found) = inspect("network", name).await? {
            return Ok(found);
        }
        let mut args = vec!["network", "create"];
        if name == container::DATABASE_NETWORK {
            args.push("--internal");
        }
        args.push(name);
        self.run(&args, QUICK).await?;
        let created = inspect("network", name).await?;
        created.with_context(|| format!("Docker 网络 {name} 未能创建"))
    }

    async fn run(&self, args: &[&str], limit: Duration) -> anyhow::Result<()> {
        docker(args, limit).await.map(drop)
    }
}

/// Publishes the directory complete or not at all. One that exists already is
/// left alone: its container may be running, and a generation never changes.
fn publish(target: &Path, files: &[HostFile]) -> anyhow::Result<()> {
    if target.exists() {
        return Ok(());
    }
    let parent = target.parent().context("配置目录无效")?;
    let staging = tempfile::Builder::new()
        .prefix("staging-")
        .tempdir_in(parent)?;
    for given in files {
        let path = staging.path().join(&given.name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        file.write_all(given.content.as_bytes())?;
        #[cfg(unix)]
        if let Some((user, group, mode)) = given.owner {
            use std::os::unix::fs::{PermissionsExt, fchown};
            fchown(&file, Some(user), Some(group)).context("无法设置配置文件属主")?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = given.owner;
        file.sync_all()?;
    }
    #[cfg(unix)]
    std::fs::File::open(staging.path())?.sync_all()?;
    crate::update::durable_rename(staging.path(), target, false)?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

impl Host for Docker {
    async fn available(&self) -> bool {
        let args = ["version", "--format", "{{.Server.Version}}"];
        docker(&args, QUICK).await.is_ok()
    }

    async fn pull(&self, image: &str) -> Answer<()> {
        // Pinned by digest, so a local copy is the right one, even offline.
        if inspect("image", image).await?.is_some() {
            return Ok(());
        }
        self.run(&["pull", "--quiet", image], PULL).await
    }

    async fn write_files(&self, spec: &Spec<'_>) -> Answer<()> {
        publish(&self.files_of(spec), &spec.files())
    }

    async fn forget_files(&self, keep: &BTreeSet<String>) -> Answer<()> {
        for entry in std::fs::read_dir(&self.files)? {
            let entry = entry?;
            if !keep.contains(entry.file_name().to_string_lossy().as_ref()) {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    async fn container(&self, name: &str) -> Answer<Option<Container>> {
        Ok(inspect("container", name).await?.map(|found| {
            let labels = &found["Config"]["Labels"];
            Container {
                cluster_id: label(labels, LABEL_CLUSTER),
                generation: label(labels, LABEL_GENERATION).and_then(|text| text.parse().ok()),
                running: found["State"]["Running"] == true,
            }
        }))
    }

    async fn create(&self, spec: &Spec<'_>) -> Answer<()> {
        self.network(spec.network()).await?;
        let args: Vec<OsString> = spec.create_args(&self.files_of(spec), &self.sockets);
        docker(&args, PULL).await.map(drop)
    }

    async fn start(&self, name: &str) -> Answer<()> {
        self.run(&["start", name], QUICK).await
    }

    async fn stop(&self, name: &str) -> Answer<()> {
        // The grace period was given when the container was created.
        self.run(&["stop", name], STOP).await
    }

    async fn rename(&self, from: &str, to: &str) -> Answer<()> {
        self.run(&["rename", from, to], QUICK).await
    }

    async fn remove(&self, name: &str) -> Answer<()> {
        self.run(&["rm", "--force", name], QUICK).await
    }

    async fn volume(&self, name: &str) -> Answer<Option<Option<String>>> {
        Ok(inspect("volume", name)
            .await?
            .map(|found| label(&found["Labels"], LABEL_CLUSTER)))
    }

    async fn create_volume(&self, name: &str, cluster_id: &str) -> Answer<()> {
        let label = format!("{LABEL_CLUSTER}={cluster_id}");
        self.run(&["volume", "create", "--label", &label, name], QUICK)
            .await
    }

    async fn remove_volume(&self, name: &str) -> Answer<()> {
        self.run(&["volume", "rm", name], QUICK).await
    }

    async fn pin(&self, image: &str) -> Answer<String> {
        self.pull(image).await?;
        let found = inspect("image", image).await?.context("镜像不存在")?;
        // A reference by digest stays what the operator asked for.
        if image.contains("@sha256:") {
            return Ok(image.to_owned());
        }
        let digests = found["RepoDigests"].as_array().into_iter().flatten();
        let repository = image
            .rsplit_once(':')
            .filter(|(_, tag)| !tag.contains('/'))
            .map_or(image, |(name, _)| name);
        digests
            .filter_map(Value::as_str)
            .find(|digest| digest.split('@').next() == Some(repository))
            .map(str::to_owned)
            .with_context(|| format!("镜像 {image} 没有来自仓库的摘要，无法固定版本"))
    }

    async fn gateway(&self) -> Answer<IpAddr> {
        let found = self.network(container::NETWORK).await?;
        let configs = found["IPAM"]["Config"].as_array().into_iter().flatten();
        configs
            .filter_map(|config| config["Gateway"].as_str()?.parse().ok())
            .next()
            .context("Docker 网络没有网关地址")
    }

    async fn address(&self, name: &str) -> Answer<IpAddr> {
        let found = inspect("container", name).await?.context("容器不存在")?;
        own_address(&found)
    }

    async fn accepts(&self, database: SocketAddr) -> bool {
        tokio::time::timeout(PROBE, super::database::accepts(database))
            .await
            .is_ok_and(|answer| answer.is_ok())
    }

    async fn ready(&self, role: &Role) -> Result<(), String> {
        let check = async {
            // Another process may be the one that answers.
            let found = inspect("container", &container::name(&role.name)).await?;
            let found = found.context("容器不存在")?;
            let state = &found["State"];
            ensure!(
                state["Running"] == true && state["Restarting"] != true,
                "容器没有持续运行（退出码 {}）",
                state["ExitCode"]
            );
            let mut ready = role.ready.clone();
            if let Ready::Tcp { address } | Ready::Http { address, .. } = &mut ready
                && address.ip().is_unspecified()
            {
                address.set_ip(own_address(&found)?);
            }
            judge(&ready).await
        };
        check.await.map_err(|error| format!("{error:#}"))
    }
}

fn own_address(container: &Value) -> anyhow::Result<IpAddr> {
    let networks = container["NetworkSettings"]["Networks"].as_object();
    networks
        .into_iter()
        .flat_map(|networks| networks.values())
        .filter_map(|network| network["IPAddress"].as_str()?.parse().ok())
        .next()
        .context("容器没有地址，可能没有运行")
}

/// The part of a readiness check that does not need Docker.
async fn judge(ready: &Ready) -> anyhow::Result<()> {
    let (address, path, tls, expect) = match ready {
        Ready::Process => return Ok(()),
        Ready::Tcp { address } => {
            let connecting = tokio::net::TcpStream::connect(address);
            tokio::time::timeout(PROBE, connecting)
                .await
                .with_context(|| format!("{address} 没有回应"))?
                .with_context(|| format!("无法连接 {address}"))?;
            return Ok(());
        }
        Ready::Http {
            address,
            path,
            tls,
            expect,
        } => (address, path, tls, expect),
    };
    let mut client = reqwest::Client::builder().no_proxy().timeout(PROBE);
    let url = match tls {
        None => format!("http://{address}{path}"),
        Some(tls) => {
            client = client.resolve(&tls.server_name, *address);
            if let Some(ca) = &tls.ca {
                client = client
                    .tls_built_in_root_certs(false)
                    .add_root_certificate(reqwest::Certificate::from_pem(ca.0.as_bytes())?);
            }
            format!("https://{}:{}{path}", tls.server_name, address.port())
        }
    };
    let response = client.build()?.get(url).send().await?;
    let status = response.status();
    let body = response.text().await?;
    ensure!(
        status.is_success(),
        "HTTP {}：{}",
        status.as_u16(),
        body.chars().take(200).collect::<String>()
    );
    expected(&body, expect)
}

fn expected(body: &str, expect: &BTreeMap<String, Value>) -> anyhow::Result<()> {
    if expect.is_empty() {
        return Ok(());
    }
    let answer: Value = serde_json::from_str(body).context("响应不是 JSON")?;
    for (pointer, wanted) in expect {
        let found = answer.pointer(pointer).unwrap_or(&Value::Null);
        ensure!(found == wanted, "{pointer} 是 {found}，应为 {wanted}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn files_are_published_complete_and_never_rewritten() {
        #[cfg(unix)]
        let owner = Some(unsafe { (libc::geteuid(), libc::getegid(), 0o440) });
        #[cfg(not(unix))]
        let owner = None;
        let file = |content: &str| HostFile {
            name: "0".into(),
            content: content.into(),
            owner,
        };
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("role.1");
        publish(&target, &[file("one")]).unwrap();
        publish(&target, &[file("two")]).unwrap();
        let path = target.join("0");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o440);
        }
    }

    #[tokio::test]
    async fn readiness_is_a_connection_or_an_expected_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = [0; 1024];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let found = request[..read].starts_with(b"GET /api/ready ");
                let status = if found { "200 OK" } else { "503 Busy" };
                let body = r#"{"checks":{"cluster":true}}"#;
                let text = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(text.as_bytes()).await;
            }
        });
        let http = |path: &str, wanted: &[(&str, Value)]| Ready::Http {
            address,
            path: path.into(),
            tls: None,
            expect: wanted
                .iter()
                .map(|(pointer, value)| ((*pointer).into(), value.clone()))
                .collect(),
        };
        judge(&Ready::Process).await.unwrap();
        judge(&Ready::Tcp { address }).await.unwrap();
        judge(&http("/api/ready", &[])).await.unwrap();
        let cluster = ("/checks/cluster", Value::Bool(true));
        judge(&http("/api/ready", &[cluster])).await.unwrap();
        let other = ("/cluster_id", Value::String("c-1".into()));
        judge(&http("/api/ready", &[other])).await.unwrap_err();
        let busy = judge(&http("/", &[])).await.unwrap_err();
        assert!(busy.to_string().contains("503"), "{busy}");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        judge(&Ready::Tcp { address }).await.unwrap_err();
    }
}
