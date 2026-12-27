//! What makes this host a node: its identity and secrets, created once and
//! written in one piece, and the parts of the node program that run on it.

use super::{
    Cluster,
    certificates::{self, Certificates, Recovery, Tls, secret},
    channel::{self, Offer, Peers},
    container,
    database::{self, Database, Source},
    entry::{self, Upstream},
    host::{Docker, Host},
    journal::{self, Volume},
    link, members,
};
use anyhow::{Context, bail, ensure};
use clap::Args;
use ferry_protocol::cluster::{
    File, Mount, Phase, Plan, Ready, Role, Secret,
    members::{Applicant, CreatedToken, Member, MemberRole, Members, NewToken, Place},
};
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
/// The server image, if another one than at first. Its own file, because the
/// command that changes it runs beside the program that keeps the other.
const IMAGE_FILE: &str = "image.json";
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

    pub(super) fn place(&self) -> Place {
        Place {
            private: self.private_ip.clone(),
            public: self.public_ip.clone(),
            port: self.port,
            cluster_port: self.cluster_port,
        }
    }

    pub(super) fn applicant(&self, public_key: String, host_token: &str) -> Applicant {
        Applicant {
            name: host_name(),
            place: self.place(),
            domain: self.domain.clone(),
            public_key,
            host_token: Secret(host_token.into()),
        }
    }

    /// Everything the host's certificate is valid for.
    fn names(&self) -> Vec<String> {
        let addresses = self.addresses().map(|address| address.to_string());
        addresses.chain(self.domain.clone()).collect()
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

pub(super) fn host_name() -> String {
    sysinfo::System::host_name().unwrap_or_default()
}

fn first_role() -> MemberRole {
    MemberRole::Database
}

/// Fields with a default came later: a host installed before has none.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Node {
    pub(super) arguments: Arguments,
    pub(super) binds: Vec<IpAddr>,
    pub(super) cluster_id: String,
    /// Given by the server; empty until the first host has registered.
    #[serde(default)]
    pub(super) id: String,
    #[serde(default = "first_role")]
    pub(super) role: MemberRole,
    pub(super) host_name: String,
    /// As asked for, and as pinned when the node was created.
    pub(super) image: String,
    pub(super) pinned: String,
    pub(super) master_key: String,
    pub(super) database_password: String,
    pub(super) superuser_password: String,
    pub(super) setup_token: String,
    /// The token with which this host enrols at its own server.
    pub(super) host_token: String,
    pub(super) certificates: Certificates,
    /// Of the volume, once its creation has begun.
    pub(super) database: Option<Volume>,
    /// The last list the server gave: enough to find the others after a
    /// restart, whoever of them is still there.
    #[serde(default)]
    pub(super) members: Members,
    #[serde(default)]
    pub(super) removed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Image {
    asked: String,
    pub(super) pinned: String,
}

/// The node's file, and what is derived from it for those who listen, dial
/// or decide who is a member. Several parts write to it, hence the lock.
pub(super) struct Store {
    dir: PathBuf,
    node: Mutex<Node>,
    tls: watch::Sender<Arc<Tls>>,
    members: watch::Sender<Arc<Members>>,
    pub(super) member_id: watch::Sender<String>,
}

impl Store {
    pub(super) fn load(dir: &Path) -> anyhow::Result<Option<Self>> {
        match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => {
                let node = serde_json::from_slice(&bytes).context("节点信息无法读取")?;
                Self::new(dir, node).map(Some)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("节点信息无法读取"),
        }
    }

    pub(super) fn create(dir: &Path, node: Node) -> anyhow::Result<Self> {
        journal::write(dir, FILE, &serde_json::to_vec(&node)?)?;
        Self::new(dir, node)
    }

    fn new(dir: &Path, node: Node) -> anyhow::Result<Self> {
        Ok(Self {
            dir: dir.to_owned(),
            tls: watch::Sender::new(Arc::new(node.certificates.tls()?)),
            members: watch::Sender::new(Arc::new(node.members.clone())),
            member_id: watch::Sender::new(node.id.clone()),
            node: Mutex::new(node),
        })
    }

    pub(super) fn get(&self) -> Node {
        self.node.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(super) fn tls(&self) -> Arc<Tls> {
        self.tls.borrow().clone()
    }

    pub(super) fn watch_tls(&self) -> watch::Receiver<Arc<Tls>> {
        self.tls.subscribe()
    }

    pub(super) fn members(&self) -> watch::Receiver<Arc<Members>> {
        self.members.subscribe()
    }

    pub(super) fn update(&self, change: impl FnOnce(&mut Node)) -> anyhow::Result<()> {
        self.try_update(|node| {
            change(node);
            Ok(())
        })
    }

    /// Changes everything or nothing.
    pub(super) fn try_update(
        &self,
        change: impl FnOnce(&mut Node) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut node = self.node.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = node.clone();
        change(&mut next)?;
        let tls = match next.certificates == node.certificates {
            true => None,
            false => Some(next.certificates.tls()?),
        };
        journal::write(&self.dir, FILE, &serde_json::to_vec(&next)?)?;
        if let Some(tls) = tls {
            self.tls.send_replace(Arc::new(tls));
        }
        if next.members != node.members {
            self.members.send_replace(Arc::new(next.members.clone()));
        }
        if next.id != node.id {
            self.member_id.send_replace(next.id.clone());
        }
        *node = next;
        Ok(())
    }

    /// Most answers say nothing new about who is a member and how to reach
    /// them. Those are not worth a write, but are shown all the same.
    pub(super) fn update_members(&self, members: Members) -> anyhow::Result<()> {
        let version = self.get().members.version;
        if members.version != version {
            return self.update(|node| node.members = members);
        }
        self.node.lock().unwrap_or_else(|e| e.into_inner()).members = members;
        Ok(())
    }

    pub(super) fn image(&self) -> anyhow::Result<Image> {
        match std::fs::read(self.dir.join(IMAGE_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("镜像信息无法读取"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let node = self.get();
                Ok(Image {
                    asked: node.image,
                    pinned: node.pinned,
                })
            }
            Err(error) => Err(error).context("镜像信息无法读取"),
        }
    }

    /// The authority's key makes a new certificate without any server.
    pub(super) fn renew_alone(&self, recovery: Option<&Recovery>) -> anyhow::Result<()> {
        self.try_update(|node| {
            let given = recovery
                .map(|file| file.of(&node.certificates))
                .transpose()?;
            let key = match given.or(node.certificates.ca_key.as_deref()) {
                Some(key) => key.to_owned(),
                None => bail!("本机没有集群 CA 的私钥，请用 --recovery 指定恢复文件"),
            };
            let id = Some(node.id.as_str()).filter(|id| !id.is_empty());
            let names = node.arguments.names();
            node.certificates
                .renew_with(&node.cluster_id, &key, id, names)
        })
    }
}

/// The node this host already is, if the arguments are still the same. Refuses
/// a host with data of a cluster it knows nothing about. Another image is
/// noted here and taken on by the running program.
pub(super) async fn existing(
    host: &impl Host,
    dir: &Path,
    arguments: &Arguments,
    image: Option<&str>,
) -> anyhow::Result<Option<Arc<Store>>> {
    arguments.validate()?;
    let Some(store) = Store::load(dir)? else {
        refuse_leftovers(host, dir).await?;
        return Ok(None);
    };
    let node = store.get();
    ensure!(
        node.arguments == *arguments,
        "此主机已经初始化，参数与当时不同。当时的参数：{}",
        serde_json::to_string(&node.arguments)?
    );
    if let Some(image) = image
        && image != store.image()?.asked
    {
        let next = Image {
            asked: image.to_owned(),
            pinned: host.pin(image).await?,
        };
        journal::write(dir, IMAGE_FILE, &serde_json::to_vec(&next)?)?;
    }
    Ok(Some(Arc::new(store)))
}

/// The first host of a new cluster, or the node this host already is.
pub(super) async fn prepare(
    host: &impl Host,
    dir: &Path,
    arguments: &Arguments,
    image: Option<&str>,
    interfaces: &[IpAddr],
) -> anyhow::Result<Arc<Store>> {
    if let Some(store) = existing(host, dir, arguments, image).await? {
        return Ok(store);
    }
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
    let node = Node {
        certificates: certificates::create(&cluster_id, arguments.names())?,
        binds: arguments.binds(interfaces),
        arguments: arguments.clone(),
        cluster_id,
        id: String::new(),
        role: MemberRole::Database,
        host_name: host_name(),
        image,
        pinned,
        master_key: secret()?,
        database_password: secret()?,
        superuser_password: secret()?,
        setup_token: secret()?,
        host_token: secret()?,
        database: None,
        members: Members::default(),
        removed: false,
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
    pub(super) fn plan(&self, gateway: IpAddr, image: &Image, generation: u64) -> Plan {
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
        let mut env = vec![
            ("FERRY_DATABASE_URL", database),
            ("FERRY_MASTER_KEY", self.master_key.clone()),
            ("FERRY_SECURE_COOKIE", "true".into()),
            // The node program is the only one who speaks from this address.
            (
                "FERRY_TRUSTED_PROXIES",
                format!("{gateway}/{}", prefix(gateway)),
            ),
        ];
        // Until file storage spans members, the server beside the database
        // works and the others keep their place as standby servers.
        let works = self.role == MemberRole::Database;
        let (files, probe, expected) = if works {
            // The initial server must serve /register before this node has an ID.
            if !self.id.is_empty() {
                env.extend([
                    ("FERRY_CLUSTER_LINK", SOCKETS.into()),
                    ("FERRY_CLUSTER_MEMBER", self.id.clone()),
                ]);
            }
            env.extend([
                ("FERRY_SETUP_TOKEN_FILE", "/etc/ferry/setup-token".into()),
                ("FERRY_HOST_TOKEN_FILE", "/etc/ferry/host-token".into()),
                (
                    "FERRY_HOST_NAME",
                    self.host_name.replace(char::is_control, ""),
                ),
            ]);
            let files = vec![
                file("setup-token", &self.setup_token),
                file("host-token", &self.host_token),
            ];
            (files, "/api/ready", "/ready")
        } else {
            env.push(("FERRY_STANDBY", "true".into()));
            (vec![], "/api/status", "/ok")
        };
        Plan {
            cluster_id: self.cluster_id.clone(),
            generation,
            // The first start creates the whole schema.
            ready_timeout_seconds: 900,
            roles: vec![Role {
                name: SERVER.into(),
                image: image.pinned.clone(),
                args: vec![],
                env: env
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), Secret(value)))
                    .collect(),
                files,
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
                    path: probe.into(),
                    tls: None,
                    expect: BTreeMap::from([(expected.into(), true.into())]),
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
    /// Whether the server lists this host as a member.
    pub(super) membership: Health,
    /// The cluster port.
    pub(super) channel: Health,
    pub(super) id: String,
    pub(super) valid_until: i64,
    pub(super) members: Vec<Member>,
    /// Whether the administrator still has to be created; unknown while the
    /// server does not answer.
    pub(super) setup_required: Option<bool>,
}

/// The running parts of this node, as far as others ask about them.
#[derive(Clone)]
pub(super) struct Running {
    store: Arc<Store>,
    upstream: Arc<Upstream>,
    peers: Arc<Peers>,
    database: watch::Receiver<Health>,
    entry: watch::Receiver<Health>,
    channel: watch::Receiver<Health>,
    server: watch::Sender<Health>,
    membership: watch::Receiver<Health>,
    redeploy: Arc<tokio::sync::Notify>,
}

impl Running {
    pub(super) async fn status(&self) -> anyhow::Result<NodeStatus> {
        let node = self.store.get();
        let setup_required = self.setup_required().await.ok();
        let mut members = node.members.active;
        // Of its own ways this host knows more than the server has heard.
        if let Some(own) = members.iter_mut().find(|member| member.id == node.id) {
            own.paths = self.peers.paths().borrow().clone();
        }
        Ok(NodeStatus {
            urls: node.arguments.urls(),
            fingerprint: certificates::fingerprint(&node.certificates.node)?,
            database: self.database.borrow().clone(),
            entry: self.entry.borrow().clone(),
            channel: self.channel.borrow().clone(),
            server: self.server.borrow().clone(),
            membership: self.membership.borrow().clone(),
            id: node.id,
            valid_until: node.certificates.valid_until,
            members,
            setup_required,
        })
    }

    async fn setup_required(&self) -> anyhow::Result<bool> {
        let answer = self.upstream.get("/api/setup").await?;
        answer["required"].as_bool().context("服务端的回答无法识别")
    }

    pub(super) async fn token(&self, minutes: u32) -> anyhow::Result<CreatedToken> {
        let asked = NewToken { minutes };
        self.upstream.call("/tokens", &asked).await
    }

    pub(super) async fn remove(&self, id: &str) -> anyhow::Result<()> {
        let body = serde_json::json!({"id": id});
        let _: serde_json::Value = self.upstream.call("/remove", &body).await?;
        Ok(())
    }

    /// By the server, or by the operator's file if there is one.
    pub(super) async fn renew(&self, recovery: Option<&Recovery>) -> anyhow::Result<()> {
        match recovery {
            Some(_) => self.store.renew_alone(recovery),
            None => members::renew(&self.store, &self.upstream).await,
        }
    }

    /// The image or something else in the plan may be another one now.
    pub(super) fn redeploy(&self) {
        self.server
            .send_replace(Health::Waiting("正在核对部署计划".into()));
        self.redeploy.notify_one();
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
    let own = node.role == MemberRole::Database;
    let peers = Peers::new(store.clone());
    let (gate, open) = watch::channel(None);
    let (database_health, database_seen) = waiting("数据库正在启动");
    let looking = docker.clone();
    let (upstream, source) = if own {
        let lookup = move || -> futures_util::future::BoxFuture<'static, _> {
            let docker = looking.clone();
            Box::pin(async move {
                let ip = docker.address(&container::name(SERVER)).await?;
                Ok(SocketAddr::new(ip, SERVER_PORT))
            })
        };
        let upstream = Upstream::local(Box::new(lookup), &store);
        (upstream, Source::Own(open.clone()))
    } else {
        let upstream = Upstream::remote(peers.clone(), &store);
        (upstream, Source::Elsewhere(peers.clone()))
    };
    let upstream = Arc::new(upstream);
    let links = Arc::new(link::Links::default());
    #[cfg(unix)]
    {
        database::listen(sockets, source)?;
        link::listen(sockets, links.clone(), peers.clone())?;
    }
    #[cfg(not(unix))]
    drop(source);
    let looking = if own {
        // Its files are kept apart from those the plan executor tidies up.
        let docker = Docker::new(&dir.join("database"), sockets)?;
        let database = Database::new(docker, store.clone(), second);
        tokio::spawn(database.supervise(gate, database_health));
        None
    } else {
        Some(database_health)
    };
    tokio::spawn(members::look_around(store.clone(), peers.clone(), looking));

    let (entry_health, entry_seen) = waiting("网页入口正在启动");
    let (serving, tls) = (upstream.clone(), store.watch_tls());
    let port = node.arguments.port;
    tokio::spawn(listen(
        node.binds.clone(),
        port,
        entry_health,
        move |listener| entry::serve(listener, tls.clone(), serving.clone()),
    ));
    let (channel_health, channel_seen) = waiting("集群端口正在启动");
    let offer = Arc::new(Offer {
        store: store.clone(),
        server: upstream.clone(),
        database: open,
        links,
    });
    let port = node.arguments.cluster_port;
    tokio::spawn(listen(node.binds, port, channel_health, move |listener| {
        channel::serve(listener, offer.clone())
    }));

    let (membership_health, membership_seen) = waiting("尚未登记为集群成员");
    let keeping = (store.clone(), upstream.clone(), peers.clone());
    tokio::spawn(members::keep(
        keeping.0,
        keeping.1,
        keeping.2,
        membership_health,
        second,
    ));
    let (server_health, _) = waiting("Ferry 服务端尚未部署");
    let redeploy = Arc::new(tokio::sync::Notify::new());
    let ready = database_seen.clone();
    let deploying = deploy(
        store.clone(),
        docker,
        ready,
        cluster,
        server_health.clone(),
        redeploy.clone(),
    );
    tokio::spawn(deploying);
    Ok(Running {
        store,
        upstream,
        peers,
        database: database_seen,
        entry: entry_seen,
        channel: channel_seen,
        server: server_health,
        membership: membership_seen,
        redeploy,
    })
}

/// Opens one port on every address. They may appear only after the program
/// has started.
async fn listen<F, W>(ips: Vec<IpAddr>, port: u16, health: watch::Sender<Health>, serve: F)
where
    F: Fn(TcpListener) -> W,
    W: Future<Output = anyhow::Result<std::convert::Infallible>> + Send + 'static,
{
    let mut serving = tokio::task::JoinSet::new();
    for ip in ips {
        let address = SocketAddr::new(ip, port);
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
        serving.spawn(serve(listener));
    }
    health.send_replace(Health::Ready);
    while let Some(ended) = serving.join_next().await {
        let error = match ended {
            Ok(Err(error)) => format!("{error:#}"),
            Err(error) => error.to_string(),
        };
        tracing::error!(%error, port, "监听已停止");
        health.send_replace(Health::Refused(error));
    }
}

/// Brings the host to the plan this program wants, once there is a database:
/// the first one, or a newer one if the image or the program has changed. A
/// first deployment that failed gets another try with every start.
async fn deploy(
    store: Arc<Store>,
    docker: Docker,
    mut database: watch::Receiver<Health>,
    cluster: Cluster,
    health: watch::Sender<Health>,
    redeploy: Arc<tokio::sync::Notify>,
) {
    let ready = database.wait_for(|health| *health == Health::Ready);
    if ready.await.is_err() {
        return;
    }
    let mut retried = false;
    let mut member_id = store.member_id.subscribe();
    loop {
        cluster.settled().await;
        let (status, _) = cluster.status().await;
        let wanted = async {
            let gateway = docker.gateway().await?;
            let generation = status.generation + 1;
            anyhow::Ok(store.get().plan(gateway, &store.image()?, generation))
        };
        let mut wanted = match wanted.await {
            Ok(wanted) => wanted,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "无法准备 Docker 网络");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let current = cluster.current();
        let same = current.is_some_and(|current| {
            wanted.generation = current.generation;
            *current == wanted
        });
        if !same {
            wanted.generation = status.generation + 1;
            let status = cluster.plan(wanted).await;
            if let Some(refusal) = status.refused {
                tracing::error!(reason = %refusal.reason, "Ferry 不能在此主机上部署");
                health.send_replace(Health::Refused(refusal.reason));
            } else {
                health.send_replace(Health::Ready);
            }
        } else {
            let first =
                status.phase == Some(Phase::Failed) && status.committed_generation.is_none();
            if first && !retried {
                let _ = cluster.resume().await;
            }
            health.send_replace(Health::Ready);
        }
        retried = true;
        tokio::select! {
            _ = redeploy.notified() => {}
            result = member_id.changed() => if result.is_err() { return; },
        }
    }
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
