//! What makes this host a node: its identity and secrets, created once and
//! written in one piece, and the parts of the node program that run on it.

use super::{
    Cluster,
    certificates::{self, Certificates},
    container,
    database::{self, Database},
    entry::{self, Upstream},
    host::{Docker, Host},
    journal::{self, Volume},
};
use anyhow::{Context, anyhow, bail, ensure};
use clap::Args;
use ferry_protocol::cluster::{File, Mount, Phase, Plan, Ready, Role, Secret};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch};

const FILE: &str = "node.json";
/// Beside the state, not in it: it is for the operator to take away.
pub(super) const RECOVERY_FILE: &str = "recovery.json";
const SERVER: &str = "ferry";
const DATA_VOLUME: &str = "ferry-cluster-data-1";
/// Of the server's image, which runs unprivileged.
pub(super) const FERRY_USER: u32 = 10001;
const SERVER_PORT: u16 = 4290;
const SOCKETS: &str = "/run/ferry-database";

/// What the operator says about this host. Kept, and compared when the same
/// command is given again.
#[derive(Args, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Arguments {
    /// Address of this host in the internal network; repeat or separate by commas.
    #[arg(long, value_delimiter = ',')]
    pub(super) private_ip: Vec<IpAddr>,
    /// Address of this host on the internet; repeat or separate by commas.
    #[arg(long, value_delimiter = ',')]
    pub(super) public_ip: Vec<IpAddr>,
    /// Port of the web interface.
    #[arg(long, default_value_t = 443, value_parser = clap::value_parser!(u16).range(1..))]
    pub(super) port: u16,
    /// Port on which the hosts of the cluster reach each other.
    #[arg(long, default_value_t = 7443, value_parser = clap::value_parser!(u16).range(1..))]
    pub(super) cluster_port: u16,
    /// Domain under which the web interface is opened.
    #[arg(long)]
    pub(super) domain: Option<String>,
}

impl Arguments {
    /// Internal addresses first: that is the order in which they are tried.
    pub(super) fn addresses(&self) -> impl Iterator<Item = IpAddr> {
        self.private_ip.iter().chain(&self.public_ip).copied()
    }

    pub(super) fn validate(&self) -> anyhow::Result<()> {
        let addresses: Vec<_> = self.addresses().collect();
        ensure!(
            !addresses.is_empty(),
            "至少需要一个地址：--private-ip 或 --public-ip"
        );
        for address in &addresses {
            let usable = match address.to_canonical() {
                IpAddr::V4(ip) => !ip.is_broadcast() && !ip.is_link_local(),
                IpAddr::V6(ip) => !ip.is_unicast_link_local(),
            };
            ensure!(
                usable
                    && address.to_canonical() == *address
                    && !address.is_unspecified()
                    && !address.is_loopback()
                    && !address.is_multicast(),
                "其他主机无法使用地址 {address}"
            );
        }
        let unique: BTreeSet<_> = addresses.iter().collect();
        ensure!(unique.len() == addresses.len(), "同一个地址给出了两次");
        ensure!(
            self.port != self.cluster_port,
            "--port 与 --cluster-port 不能相同"
        );
        if let Some(domain) = &self.domain {
            let labels: Vec<_> = domain.split('.').collect();
            let valid = |label: &&str| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            };
            ensure!(
                domain.len() <= 253
                    && labels.len() > 1
                    && labels.iter().all(valid)
                    && domain.parse::<IpAddr>().is_err(),
                "--domain 不是有效的域名：{domain}"
            );
        }
        Ok(())
    }

    /// Where a port is opened: on the given addresses, or on all of them if
    /// one is not on any interface, as behind a NAT.
    pub(super) fn binds(&self, interfaces: &[IpAddr]) -> Vec<IpAddr> {
        let addresses: Vec<_> = self.addresses().collect();
        if addresses.iter().all(|address| interfaces.contains(address)) {
            return addresses;
        }
        // On Linux the IPv6 one takes IPv4 connections as well.
        vec![match addresses.iter().any(IpAddr::is_ipv6) {
            true => Ipv6Addr::UNSPECIFIED.into(),
            false => Ipv4Addr::UNSPECIFIED.into(),
        }]
    }

    /// The web interface under every name this host has, the best one first.
    pub(super) fn urls(&self) -> Vec<String> {
        let port = match self.port {
            443 => String::new(),
            port => format!(":{port}"),
        };
        let addresses = self.addresses().map(|address| match address {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        });
        let names = self.domain.iter().cloned().chain(addresses);
        names.map(|name| format!("https://{name}{port}")).collect()
    }

    /// Under an address of its own, which its certificate always contains.
    pub(super) fn local_url(&self) -> String {
        let urls = self.urls();
        urls[usize::from(self.domain.is_some())].clone()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Node {
    pub(super) arguments: Arguments,
    pub(super) binds: Vec<IpAddr>,
    pub(super) cluster_id: String,
    host_name: String,
    /// As asked for, and as pinned when the node was created.
    image: String,
    pinned: String,
    pub(super) master_key: String,
    pub(super) database_password: String,
    pub(super) superuser_password: String,
    pub(super) setup_token: String,
    /// The token with which this host enrols at its own server.
    pub(super) host_token: String,
    pub(super) certificates: Certificates,
    /// Of the volume, once its creation has begun.
    pub(super) database: Option<Volume>,
}

/// The node's file. The database writes to it as well, hence the lock.
pub(super) struct Store {
    dir: PathBuf,
    node: Mutex<Node>,
}

impl Store {
    pub(super) fn load(dir: &Path) -> anyhow::Result<Option<Self>> {
        let node = match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("节点信息无法读取")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("节点信息无法读取"),
        };
        Ok(Some(Self {
            dir: dir.to_owned(),
            node: Mutex::new(node),
        }))
    }

    fn create(dir: &Path, node: Node) -> anyhow::Result<Self> {
        journal::write(dir, FILE, &serde_json::to_vec(&node)?)?;
        Ok(Self {
            dir: dir.to_owned(),
            node: Mutex::new(node),
        })
    }

    pub(super) fn get(&self) -> Node {
        self.node.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(super) fn update(&self, change: impl FnOnce(&mut Node)) -> anyhow::Result<()> {
        let mut node = self.node.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = node.clone();
        change(&mut next);
        journal::write(&self.dir, FILE, &serde_json::to_vec(&next)?)?;
        *node = next;
        Ok(())
    }
}

/// 256 random bits, in the form the server expects of tokens and keys.
fn secret() -> anyhow::Result<String> {
    let mut bytes = [0; 32];
    tokio_rustls::rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| anyhow!("系统没有提供随机数"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The node of this host: the existing one if the arguments are the same, or
/// a new one if nothing here says that there ever was one.
pub(super) async fn prepare(
    host: &impl Host,
    dir: &Path,
    arguments: &Arguments,
    image: Option<&str>,
    interfaces: &[IpAddr],
) -> anyhow::Result<Arc<Store>> {
    arguments.validate()?;
    if let Some(store) = Store::load(dir)? {
        let node = store.get();
        ensure!(
            node.arguments == *arguments,
            "此主机已经初始化，参数与当时不同。当时的参数：{}",
            serde_json::to_string(&node.arguments)?
        );
        if let Some(image) = image {
            ensure!(
                image == node.image,
                "此主机使用镜像 {}，重复执行不能更换镜像",
                node.image
            );
        }
        return Ok(Arc::new(store));
    }
    refuse_leftovers(host, dir).await?;
    let image = image.map_or_else(
        || {
            format!(
                "ghcr.io/7link-team/ferry-server:v{}",
                env!("CARGO_PKG_VERSION")
            )
        },
        str::to_owned,
    );
    let pinned = host.pin(&image).await?;
    let cluster_id = uuid::Uuid::new_v4().simple().to_string();
    let names = arguments
        .addresses()
        .map(|address| address.to_string())
        .chain(arguments.domain.clone())
        .collect();
    let node = Node {
        certificates: certificates::create(&cluster_id, names)?,
        binds: arguments.binds(interfaces),
        arguments: arguments.clone(),
        cluster_id,
        host_name: sysinfo::System::host_name().unwrap_or_default(),
        image,
        pinned,
        master_key: secret()?,
        database_password: secret()?,
        superuser_password: secret()?,
        setup_token: secret()?,
        host_token: secret()?,
        database: None,
    };
    // Everything at once: before this nothing was created, after it the rest
    // is repeated until it succeeds, always with the same secrets.
    Ok(Arc::new(Store::create(dir, node)?))
}

/// Data without the secrets that belong to it is somebody's lost cluster.
async fn refuse_leftovers(host: &impl Host, dir: &Path) -> anyhow::Result<()> {
    ensure!(
        !dir.join(journal::FILE).exists(),
        "{} 中有另一个集群的计划，拒绝初始化",
        dir.display()
    );
    for role in ["database", SERVER] {
        for name in [container::name(role), container::previous(role)] {
            ensure!(
                host.container(&name).await?.is_none(),
                "主机上已有容器 {name}，但没有它所属集群的信息，拒绝初始化"
            );
        }
    }
    for volume in [database::VOLUME, DATA_VOLUME] {
        ensure!(
            host.volume(volume).await?.is_none(),
            "主机上已有数据卷 {volume}，但没有它所属集群的信息，拒绝初始化"
        );
    }
    Ok(())
}

impl Node {
    /// What this host runs apart from the database.
    pub(super) fn plan(&self, gateway: IpAddr) -> Plan {
        let file = |name: &str, content: &str| File {
            path: format!("/etc/ferry/{name}"),
            content: Secret(content.into()),
            user: FERRY_USER,
            group: FERRY_USER,
            mode: 0o400,
        };
        let database = format!(
            "postgres://ferry:{}@localhost/ferry?host={SOCKETS}",
            self.database_password
        );
        let env = [
            ("FERRY_DATABASE_URL", database),
            ("FERRY_MASTER_KEY", self.master_key.clone()),
            ("FERRY_SECURE_COOKIE", "true".into()),
            // The node program is the only one who speaks from this address.
            (
                "FERRY_TRUSTED_PROXIES",
                format!("{gateway}/{}", prefix(gateway)),
            ),
            ("FERRY_SETUP_TOKEN_FILE", "/etc/ferry/setup-token".into()),
            ("FERRY_HOST_TOKEN_FILE", "/etc/ferry/host-token".into()),
            (
                "FERRY_HOST_NAME",
                self.host_name.replace(char::is_control, ""),
            ),
        ];
        Plan {
            cluster_id: self.cluster_id.clone(),
            generation: 1,
            // The first start creates the whole schema.
            ready_timeout_seconds: 900,
            roles: vec![Role {
                name: SERVER.into(),
                image: self.pinned.clone(),
                args: vec![],
                env: env
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), Secret(value)))
                    .collect(),
                files: vec![
                    file("setup-token", &self.setup_token),
                    file("host-token", &self.host_token),
                ],
                ports: vec![],
                volumes: vec![Mount {
                    volume: DATA_VOLUME.into(),
                    path: "/data".into(),
                }],
                database_socket: Some(SOCKETS.into()),
                seccomp: Some(include_str!("../../../../sandbox-seccomp.json").into()),
                stop_grace_seconds: 60,
                ready: Ready::Http {
                    address: (Ipv4Addr::UNSPECIFIED, SERVER_PORT).into(),
                    path: "/api/ready".into(),
                    tls: None,
                    expect: BTreeMap::from([("/ready".into(), true.into())]),
                },
            }],
        }
    }

    /// What the operator needs to start over from a copy of the database.
    pub(super) fn recovery(&self) -> serde_json::Value {
        serde_json::json!({
            "cluster_id": self.cluster_id,
            "master_key": self.master_key,
            "ca_certificate": self.certificates.ca,
            "ca_private_key": self.certificates.ca_key,
            "urls": self.arguments.urls(),
        })
    }

    /// Where this host opens its own web interface.
    pub(super) fn local_entry(&self) -> SocketAddr {
        let ip = match self.binds[0] {
            IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            ip => ip,
        };
        SocketAddr::new(ip, self.arguments.port)
    }
}

fn prefix(address: IpAddr) -> u8 {
    if address.is_ipv4() { 32 } else { 128 }
}

/// How one part of the node program is doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub(super) enum Health {
    Waiting(String),
    Ready,
    /// It will not get better by waiting.
    Refused(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct NodeStatus {
    pub(super) urls: Vec<String>,
    pub(super) fingerprint: String,
    pub(super) database: Health,
    pub(super) entry: Health,
    /// Whether the plan with the server has been taken on; how that goes is
    /// in the plan's own status.
    pub(super) server: Health,
    /// Whether the administrator still has to be created; unknown while the
    /// server does not answer.
    pub(super) setup_required: Option<bool>,
}

/// The running parts of this node, as far as others ask about them.
#[derive(Clone)]
pub(super) struct Running {
    store: Arc<Store>,
    docker: Docker,
    database: watch::Receiver<Health>,
    entry: watch::Receiver<Health>,
    server: watch::Receiver<Health>,
}

impl Running {
    pub(super) async fn status(&self) -> anyhow::Result<NodeStatus> {
        let node = self.store.get();
        let setup_required = self.setup_required().await.ok();
        Ok(NodeStatus {
            urls: node.arguments.urls(),
            fingerprint: certificates::fingerprint(&node.certificates.node)?,
            database: self.database.borrow().clone(),
            entry: self.entry.borrow().clone(),
            server: self.server.borrow().clone(),
            setup_required,
        })
    }

    async fn setup_required(&self) -> anyhow::Result<bool> {
        let address = self.docker.address(&container::name(SERVER)).await?;
        let answer: serde_json::Value = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?
            .get(format!("http://{address}:{SERVER_PORT}/api/setup"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        answer["required"].as_bool().context("服务端的回答无法识别")
    }
}

/// Starts everything a node runs besides the plan executor.
pub(super) fn start(
    dir: &Path,
    store: Arc<Store>,
    docker: Docker,
    sockets: &Path,
    cluster: Cluster,
) -> anyhow::Result<Running> {
    let node = store.get();
    let second = Duration::from_secs(1);
    let waiting = |text: &str| watch::channel(Health::Waiting(text.into()));
    let (gate, open) = watch::channel(None);
    let (database_health, database_seen) = waiting("数据库正在启动");
    #[cfg(unix)]
    database::listen(sockets, open.clone())?;
    #[cfg(not(unix))]
    let _ = sockets;
    // Its files are kept apart from those the plan executor tidies up.
    let database = Database::new(
        Docker::new(&dir.join("database"), sockets)?,
        store.clone(),
        second,
    );
    tokio::spawn(database.supervise(gate, database_health));

    let (entry_health, entry_seen) = waiting("网页入口正在启动");
    let looking = docker.clone();
    let upstream = Arc::new(Upstream::new(Box::new(move || {
        let docker = looking.clone();
        Box::pin(async move {
            let ip = docker.address(&container::name(SERVER)).await?;
            Ok(SocketAddr::new(ip, SERVER_PORT))
        })
    })));
    tokio::spawn(serve_entry(node.clone(), upstream, entry_health));
    let (server_health, server_seen) = waiting("Ferry 服务端尚未部署");
    tokio::spawn(deploy(node, docker.clone(), open, cluster, server_health));
    Ok(Running {
        store,
        docker,
        database: database_seen,
        entry: entry_seen,
        server: server_seen,
    })
}

/// Addresses may appear only after the program has started.
async fn serve_entry(node: Node, upstream: Arc<Upstream>, health: watch::Sender<Health>) {
    let mut serving = tokio::task::JoinSet::new();
    for ip in &node.binds {
        let address = SocketAddr::new(*ip, node.arguments.port);
        let listener = loop {
            match TcpListener::bind(address).await {
                Ok(listener) => break listener,
                Err(error) => {
                    let error = format!("无法监听 {address}：{error}");
                    tracing::warn!("{error}");
                    health.send_replace(Health::Waiting(error));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        };
        let (certificates, upstream) = (node.certificates.clone(), upstream.clone());
        serving.spawn(async move { entry::serve(listener, &certificates, upstream).await });
    }
    health.send_replace(Health::Ready);
    while let Some(ended) = serving.join_next().await {
        let error = match ended {
            Ok(Err(error)) => format!("{error:#}"),
            Err(error) => error.to_string(),
        };
        tracing::error!(%error, "网页入口已停止");
        health.send_replace(Health::Refused(error));
    }
}

/// Hands over the first plan once there is a database, and gives a first
/// deployment that failed another try with every start of the program.
async fn deploy(
    node: Node,
    docker: Docker,
    mut database: watch::Receiver<Option<SocketAddr>>,
    cluster: Cluster,
    health: watch::Sender<Health>,
) {
    if database.wait_for(Option::is_some).await.is_err() {
        return;
    }
    cluster.settled().await;
    let (status, _) = cluster.status().await;
    if status.generation == 0 {
        let gateway = loop {
            match docker.gateway().await {
                Ok(gateway) => break gateway,
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), "无法准备 Docker 网络");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        };
        let status = cluster.plan(node.plan(gateway)).await;
        if let Some(refusal) = status.refused {
            tracing::error!(reason = %refusal.reason, "Ferry 不能在此主机上部署");
            health.send_replace(Health::Refused(refusal.reason));
            return;
        }
    } else if status.phase == Some(Phase::Failed) && status.committed_generation.is_none() {
        let _ = cluster.resume().await;
    }
    health.send_replace(Health::Ready);
}

const MEMORY: u64 = 1536 * 1024 * 1024;
const DISK: u64 = 5 * 1024 * 1024 * 1024;

/// Before anything is created: what cannot work is said now.
pub(super) async fn check_host(
    host: &impl Host,
    dir: &Path,
    arguments: &Arguments,
    interfaces: &[IpAddr],
) -> anyhow::Result<()> {
    ensure!(
        matches!(std::env::consts::ARCH, "x86_64" | "aarch64"),
        "只支持 amd64 与 arm64"
    );
    ensure!(
        host.available().await,
        "无法使用 Docker：请先安装并启动 Docker，且本命令需要有权使用它"
    );
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    ensure!(
        system.total_memory() >= MEMORY,
        "内存不足：至少需要 {} MiB",
        MEMORY >> 20
    );
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let holds = |disk: &&sysinfo::Disk| dir.starts_with(disk.mount_point());
    let disk = disks
        .iter()
        .filter(holds)
        .max_by_key(|disk| disk.mount_point().as_os_str().len());
    if let Some(disk) = disk {
        ensure!(
            disk.available_space() >= DISK,
            "磁盘空间不足：{} 至少需要 {} GiB 可用",
            disk.mount_point().display(),
            DISK >> 30
        );
    }
    for port in [arguments.port, arguments.cluster_port] {
        for ip in arguments.binds(interfaces) {
            let address = SocketAddr::new(ip, port);
            if let Err(error) = TcpListener::bind(address).await {
                bail!("无法监听 {address}：{error}");
            }
        }
    }
    Ok(())
}

pub(super) fn interfaces() -> anyhow::Result<Vec<IpAddr>> {
    let found = local_ip_address::list_afinet_netifas().context("无法读取网卡地址")?;
    Ok(found.into_iter().map(|(_, address)| address).collect())
}
