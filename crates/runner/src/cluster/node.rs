//! What makes this host a node: its identity and secrets, created once and
//! written in one piece, and the parts of the node program that run on it.

use super::{
    Cluster,
    addresses::{ChangeInProgress, Endpoints},
    certificates::{self, Certificates, Recovery, Tls, secret},
    channel::{self, Offer, Peers},
    container,
    database::{self, Database, Source},
    entry::{self, Upstream},
    failover::{self, Consensus},
    host::{Docker, Host},
    journal::{self, Volume},
    link, members,
};
use anyhow::{Context, bail, ensure};
use clap::Args;
use ferry_protocol::cluster::{
    File, Mount, Phase, Plan, Ready, Role, Secret,
    members::{
        ActivationReply, ActivationRequest, Applicant, CreatedToken, Member, MemberRole, Members,
        NewToken, Place, RemoveRequest,
    },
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
pub(super) const IMAGE_FILE: &str = "image.json";
pub(super) const SERVER: &str = "ferry";
pub(super) const DATA_VOLUME: &str = "ferry-cluster-data-1";
/// Of the server's image, which runs unprivileged.
pub(super) const FERRY_USER: u32 = 10001;
const SERVER_PORT: u16 = 4290;
pub(super) const SOCKETS: &str = "/run/ferry-database";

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
    #[arg(long, value_delimiter = ',', value_parser = proxy_network, help = super::i18n::text("clusterTrustedProxy"))]
    #[serde(default)]
    pub(super) trusted_proxy: Vec<ipnet::IpNet>,
}

fn proxy_network(value: &str) -> Result<ipnet::IpNet, &'static str> {
    value
        .parse::<IpAddr>()
        .map(ipnet::IpNet::from)
        .or_else(|_| value.parse())
        .map_err(|_| super::i18n::text("clusterTrustedProxyInvalid"))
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
        ensure!(
            self.port != 80 && self.cluster_port != 80,
            super::i18n::text("clusterHttpPortReserved")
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
    pub(super) fn names(&self) -> Vec<String> {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) joined_to_replace: Option<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) previous_master_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) compose: Option<ComposeSettings>,
    pub(super) database_password: String,
    pub(super) superuser_password: String,
    pub(super) setup_token: String,
    /// The token with which this host enrols at its own server.
    pub(super) host_token: String,
    pub(super) certificates: Certificates,
    /// Of the volume, once its creation has begun.
    pub(super) database: Option<Volume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) database_volume: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) data_volume: Option<String>,
    #[serde(default)]
    pub(super) protection_intent: bool,
    #[serde(default)]
    pub(super) promotion: Option<failover::Promotion>,
    #[serde(default)]
    pub(super) protected_record: Option<failover::Record>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) raft_member: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) raft_retiring: Option<u64>,
    #[cfg(target_os = "linux")]
    #[serde(default)]
    pub(super) replicas: super::replica::Copies,
    /// The last list the server gave: enough to find the others after a
    /// restart, whoever of them is still there.
    #[serde(default)]
    pub(super) members: Members,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) address_change: Option<ChangeInProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) address_recovery: Option<ferry_protocol::cluster::members::RecoveredAddresses>,
    #[serde(default)]
    pub(super) removed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ComposeSettings {
    pub(super) binds: Vec<IpAddr>,
    pub(super) port: u16,
    pub(super) environment: BTreeMap<String, String>,
    pub(super) s3: bool,
    pub(super) proxy_network: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Image {
    pub(super) asked: String,
    pub(super) pinned: String,
}

/// The node's file, and what is derived from it for those who listen, dial
/// or decide who is a member. Several parts write to it, hence the lock.
pub(super) struct Store {
    pub(super) dir: PathBuf,
    node: Mutex<Node>,
    operator_keys: watch::Sender<(String, String)>,
    tls: watch::Sender<Arc<Tls>>,
    members: watch::Sender<Arc<Members>>,
    share: watch::Sender<Option<super::ShareGrant>>,
    pub(super) member_id: watch::Sender<String>,
    pub(super) address_lock: tokio::sync::Mutex<()>,
    consensus: Mutex<Option<Consensus>>,
    pub(super) decision: watch::Sender<failover::Record>,
    pub(super) route: watch::Sender<failover::route::Route>,
    #[cfg(target_os = "linux")]
    pub(super) database_authority: watch::Sender<Option<(u64, Duration)>>,
    #[cfg(target_os = "linux")]
    pub(super) protect: tokio::sync::Mutex<Option<failover::postgres::ProtectionRequest>>,
    #[cfg(target_os = "linux")]
    pub(super) protect_wake: tokio::sync::Notify,
    #[cfg(target_os = "linux")]
    pub(super) planned_switch: tokio::sync::Mutex<Option<failover::postgres::PlannedSwitch>>,
    pub(super) raft_membership: tokio::sync::Mutex<()>,
    clock: Mutex<Option<super::health::Clock>>,
    pub(super) disks: watch::Sender<
        BTreeMap<
            ferry_protocol::cluster::members::Filesystem,
            ferry_protocol::cluster::members::Space,
        >,
    >,
}

impl Store {
    #[cfg(target_os = "linux")]
    pub(super) fn directory(&self) -> &Path {
        &self.dir
    }

    pub(super) fn machine_telemetry(&self) -> ferry_protocol::cluster::members::MachineTelemetry {
        #[cfg(target_os = "linux")]
        let installation = self.dir.parent().and_then(super::local::installation_kind);
        #[cfg(not(target_os = "linux"))]
        let installation = None;
        ferry_protocol::cluster::members::MachineTelemetry {
            version: env!("CARGO_PKG_VERSION").into(),
            installation,
        }
    }

    pub(super) fn load(dir: &Path) -> anyhow::Result<Option<Self>> {
        match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => {
                let node = journal::decode(&bytes).context("节点信息无法读取")?;
                Self::new(dir, node).map(Some)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("节点信息无法读取"),
        }
    }

    pub(super) fn create(dir: &Path, node: Node) -> anyhow::Result<Self> {
        journal::write_versioned(dir, FILE, &node)?;
        Self::new(dir, node)
    }

    fn new(dir: &Path, node: Node) -> anyhow::Result<Self> {
        Ok(Self {
            dir: dir.to_owned(),
            operator_keys: watch::Sender::new(node.operator_keys()),
            tls: watch::Sender::new(Arc::new(node.certificates.tls()?)),
            members: watch::Sender::new(Arc::new(node.members.clone())),
            share: watch::Sender::new(None),
            member_id: watch::Sender::new(node.id.clone()),
            address_lock: tokio::sync::Mutex::new(()),
            consensus: Mutex::new(None),
            decision: watch::channel(node.protected_record.clone().unwrap_or_default()).0,
            route: watch::channel(failover::route::Route::default()).0,
            #[cfg(target_os = "linux")]
            database_authority: watch::channel(None).0,
            #[cfg(target_os = "linux")]
            protect: Default::default(),
            #[cfg(target_os = "linux")]
            protect_wake: Default::default(),
            #[cfg(target_os = "linux")]
            planned_switch: Default::default(),
            raft_membership: tokio::sync::Mutex::new(()),
            clock: Mutex::new(None),
            disks: watch::Sender::new(BTreeMap::new()),
            node: Mutex::new(node),
        })
    }

    pub(super) fn get(&self) -> Node {
        self.node.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(super) fn watch_operator_keys(&self) -> watch::Receiver<(String, String)> {
        self.operator_keys.subscribe()
    }

    pub(super) fn clock(&self) -> Option<super::health::Clock> {
        *self.clock.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn set_clock(&self, clock: super::health::Clock) {
        *self.clock.lock().unwrap_or_else(|error| error.into_inner()) = Some(clock);
    }

    pub(super) fn update_share(&self, host: Option<String>, requested_at: tokio::time::Instant) {
        self.share.send_modify(|grant| {
            *grant = host.map(|host| {
                let identity = grant
                    .as_ref()
                    .filter(|old| old.host == host && old.expires > tokio::time::Instant::now())
                    .map_or_else(|| Arc::new(()), |old| old.identity.clone());
                super::ShareGrant {
                    host,
                    expires: requested_at + Duration::from_secs(30),
                    identity,
                }
            });
        });
    }

    pub(super) fn refresh_share(
        &self,
        reported_as: &Node,
        host: Option<String>,
        requested_at: tokio::time::Instant,
    ) {
        let current = self.node.lock().unwrap_or_else(|e| e.into_inner());
        if current.removed
            || current.id != reported_as.id
            || current.master_key != reported_as.master_key
            || current.certificates.node_key != reported_as.certificates.node_key
        {
            return;
        }
        #[cfg(target_os = "linux")]
        if super::rotation::pending(&self.dir) {
            return;
        }
        self.update_share(host, requested_at);
    }

    pub(super) fn watch_share(&self) -> watch::Receiver<Option<super::ShareGrant>> {
        self.share.subscribe()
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

    pub(super) fn consensus(&self) -> Option<Consensus> {
        self.consensus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn set_consensus(&self, consensus: Option<Consensus>) {
        *self.consensus.lock().unwrap_or_else(|e| e.into_inner()) = consensus;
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
        journal::write_versioned(&self.dir, FILE, &next)?;
        if next.removed || next.id != node.id || next.master_key != node.master_key {
            self.update_share(None, tokio::time::Instant::now());
        }
        if let Some(tls) = tls {
            self.tls.send_replace(Arc::new(tls));
        }
        if next.members != node.members {
            self.members.send_replace(Arc::new(next.members.clone()));
        }
        if next.id != node.id {
            self.member_id.send_replace(next.id.clone());
        }
        if next.master_key != node.master_key || next.host_token != node.host_token {
            self.operator_keys.send_replace(next.operator_keys());
        }
        *node = next;
        Ok(())
    }

    /// Most answers say nothing new about who is a member and how to reach
    /// them. Those are not worth a write, but are shown all the same.
    pub(super) fn update_members(&self, members: Members) -> anyhow::Result<()> {
        let node = self.get();
        let skewed = |list: &Members| {
            list.active
                .iter()
                .find(|member| member.id == node.id)
                .filter(|member| member.health.clock_offset_ms.is_some())
                .map(|member| member.health.clock_skewed())
        };
        // An offline renewal after restart needs the last known clock decision.
        if members.version != node.members.version || skewed(&members) != skewed(&node.members) {
            return self.update(|node| node.members = members);
        }
        self.node.lock().unwrap_or_else(|e| e.into_inner()).members = members;
        Ok(())
    }

    pub(super) fn image(&self) -> anyhow::Result<Image> {
        match std::fs::read(self.dir.join(IMAGE_FILE)) {
            Ok(bytes) => journal::decode(&bytes).context("镜像信息无法读取"),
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
        let measured = self
            .clock()
            .map(|clock| !clock.within_limit(members::now()));
        let saved = || {
            let node = self.get();
            node.members
                .active
                .iter()
                .find(|member| member.id == node.id)
                .is_some_and(|member| member.health.clock_skewed())
        };
        ensure!(
            !measured.unwrap_or_else(saved),
            "{}",
            super::i18n::text("clusterClockSkew")
        );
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
        #[cfg(target_os = "linux")]
        ensure!(
            !super::backup::isolating(dir)?,
            "恢复隔离期间不能更换服务端镜像"
        );
        let next = Image {
            asked: image.to_owned(),
            pinned: host.pin(image).await?,
        };
        journal::write_versioned(dir, IMAGE_FILE, &next)?;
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
    let image = server_image(image, env!("CARGO_PKG_VERSION"));
    let pinned = host.pin(&image).await?;
    let cluster_id = uuid::Uuid::new_v4().simple().to_string();
    let node = new_node(arguments, interfaces, image, pinned, cluster_id)?;
    // Everything at once: before this nothing was created, after it the rest
    // is repeated until it succeeds, always with the same secrets.
    Ok(Arc::new(Store::create(dir, node)?))
}

pub(super) fn server_image(image: Option<&str>, version: &str) -> String {
    image.map_or_else(
        || format!("ghcr.io/7link-team/ferry-server:v{version}"),
        str::to_owned,
    )
}

pub(super) fn new_node(
    arguments: &Arguments,
    interfaces: &[IpAddr],
    image: String,
    pinned: String,
    cluster_id: String,
) -> anyhow::Result<Node> {
    Ok(Node {
        certificates: certificates::create(&cluster_id, arguments.names())?,
        binds: arguments.binds(interfaces),
        arguments: arguments.clone(),
        joined_to_replace: None,
        cluster_id,
        id: String::new(),
        role: MemberRole::Database,
        host_name: host_name(),
        image,
        pinned,
        master_key: secret()?,
        previous_master_keys: Vec::new(),
        compose: None,
        database_password: secret()?,
        superuser_password: secret()?,
        setup_token: secret()?,
        host_token: secret()?,
        database: None,
        database_volume: None,
        data_volume: None,
        protection_intent: false,
        promotion: None,
        protected_record: None,
        raft_member: None,
        raft_retiring: None,
        #[cfg(target_os = "linux")]
        replicas: Default::default(),
        members: Members::default(),
        address_change: None,
        address_recovery: None,
        removed: false,
    })
}

/// Data without the secrets that belong to it is somebody's lost cluster.
pub(super) async fn refuse_leftovers(host: &impl Host, dir: &Path) -> anyhow::Result<()> {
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
    pub(super) fn database_volume(&self) -> &str {
        self.database_volume.as_deref().unwrap_or(database::VOLUME)
    }

    pub(super) fn data_volume(&self) -> &str {
        self.data_volume.as_deref().unwrap_or(DATA_VOLUME)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn original_image(&self) -> Image {
        Image {
            asked: self.image.clone(),
            pinned: self.pinned.clone(),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn isolation_plan(&self, gateway: IpAddr, image: &Image, generation: u64) -> Plan {
        let mut plan = self.plan(gateway, image, generation, true);
        plan.roles[0].env.insert(
            container::RESTORE_NETWORK_FLAG.into(),
            Secret("true".into()),
        );
        plan
    }

    pub(super) fn operator_token(&self) -> Option<String> {
        (!self.host_token.is_empty()).then(|| {
            ferry_protocol::cluster::certificates::fingerprint(
                self.certificates.node_key.as_bytes(),
            )
        })
    }

    fn operator_keys(&self) -> (String, String) {
        (
            ferry_protocol::cluster::members::internal_secret(&self.master_key),
            self.operator_token().unwrap_or_default(),
        )
    }

    /// What this host runs apart from the database.
    pub(super) fn plan(
        &self,
        gateway: IpAddr,
        image: &Image,
        generation: u64,
        active: bool,
    ) -> Plan {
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
            ("FERRY_CLUSTER_MANAGED", "true".into()),
            ("FERRY_MASTER_KEY_FILE", "/etc/ferry/master.key".into()),
            ("FERRY_SECURE_COOKIE", "true".into()),
            // The node program is the only one who speaks from this address.
            (
                "FERRY_TRUSTED_PROXIES",
                format!("{gateway}/{}", prefix(gateway)),
            ),
        ];
        let mut files = vec![File {
            mode: 0o600,
            ..file("master.key", &self.master_key)
        }];
        let acme = ferry_protocol::cluster::domain::DIRECTORY_ENV;
        if let Ok(directory) = std::env::var(acme)
            && !directory.is_empty()
        {
            env.push((acme, directory));
        }
        if !self.previous_master_keys.is_empty() {
            env.push((
                "FERRY_MASTER_KEY_PREVIOUS_FILE",
                "/etc/ferry/master.previous".into(),
            ));
            files.push(File {
                mode: 0o600,
                ..file("master.previous", &self.previous_master_keys.join(","))
            });
        }
        // The initial server must serve /register before this node has an ID.
        // Once registered, standby servers also take part in file storage.
        if !self.id.is_empty() {
            env.extend([
                ("FERRY_CLUSTER_LINK", SOCKETS.into()),
                ("FERRY_CLUSTER_MEMBER", self.id.clone()),
                ("FERRY_ARTIFACT_STORE", "cluster".into()),
            ]);
            #[cfg(target_os = "linux")]
            env.push((
                "FERRY_CLUSTER_MAINTENANCE_DATABASE_URL",
                format!(
                    "postgres://ferry:{}@localhost/ferry?host={SOCKETS}/{}",
                    self.database_password,
                    super::upgrade::CHECK_SOCKET
                ),
            ));
        }
        let first = self.role == MemberRole::Database;
        if first {
            env.extend([
                ("FERRY_SETUP_TOKEN_FILE", "/etc/ferry/setup-token".into()),
                ("FERRY_HOST_TOKEN_FILE", "/etc/ferry/host-token".into()),
                (
                    "FERRY_HOST_NAME",
                    self.host_name.replace(char::is_control, ""),
                ),
            ]);
            files.extend([
                file("setup-token", &self.setup_token),
                file("host-token", &self.host_token),
            ]);
        }
        if let Some(token) = self.operator_token() {
            env.push((
                "FERRY_LOCAL_OPERATOR_TOKEN_FILE",
                "/etc/ferry/local-operator-token".into(),
            ));
            files.push(file("local-operator-token", &token));
        }
        let (probe, expected) = if first || active {
            ("/api/ready", "/ready")
        } else {
            env.push(("FERRY_STANDBY", "true".into()));
            ("/api/status", "/ok")
        };
        let mut expect = BTreeMap::from([(expected.into(), true.into())]);
        if !self.id.is_empty() && (first || active) {
            expect.insert("/cluster_id".into(), self.cluster_id.clone().into());
        }
        let mut plan = Plan {
            cluster_id: self.cluster_id.clone(),
            generation,
            // The first start creates the whole schema. Activation allows one
            // restart from the Server's 60-second startup watchdog.
            ready_timeout_seconds: if !first && active { 130 } else { 900 },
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
                    volume: self.data_volume().into(),
                    path: "/data".into(),
                }],
                database_socket: Some(SOCKETS.into()),
                seccomp: Some(include_str!("../../../../sandbox-seccomp.json").into()),
                stop_grace_seconds: 60,
                ready: Ready::Http {
                    address: (Ipv4Addr::UNSPECIFIED, SERVER_PORT).into(),
                    path: probe.into(),
                    tls: None,
                    expect,
                },
            }],
        };
        if let Some(compose) = &self.compose {
            let env = &mut plan.roles[0].env;
            if compose.s3 {
                env.remove("FERRY_ARTIFACT_STORE");
            }
            for (key, value) in &compose.environment {
                let value = if key == "FERRY_TRUSTED_PROXIES" {
                    format!("{gateway}/{},{}", prefix(gateway), value)
                } else {
                    value.clone()
                };
                env.insert(key.clone(), Secret(value));
            }
            if let Some(network) = &compose.proxy_network {
                env.insert(
                    container::COMPOSE_PROXY_NETWORK.into(),
                    Secret(network.clone()),
                );
            }
        }
        plan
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) restoring: bool,
    pub(super) activation: Health,
    pub(super) files: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) replicas: Vec<ferry_protocol::cluster::replica::Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replica_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replica_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) failover: Option<failover::Status>,
}

#[derive(Clone)]
struct ActivationStatus {
    health: Health,
    files: Option<serde_json::Value>,
}

/// The running parts of this node, as far as others ask about them.
#[derive(Clone)]
pub(super) struct Running {
    pub(super) store: Arc<Store>,
    pub(super) upstream: Arc<Upstream>,
    pub(super) maintenance: Arc<tokio::sync::Mutex<()>>,
    local_server: Arc<Upstream>,
    peers: Arc<Peers>,
    entry_bound: watch::Receiver<BTreeSet<SocketAddr>>,
    channel_bound: watch::Receiver<BTreeSet<SocketAddr>>,
    database: watch::Receiver<Health>,
    entry: watch::Receiver<Health>,
    compose_entry: Option<watch::Receiver<Health>>,
    channel: watch::Receiver<Health>,
    server: watch::Sender<Health>,
    membership: watch::Receiver<Health>,
    activation: watch::Receiver<ActivationStatus>,
    #[cfg(target_os = "linux")]
    replicas: watch::Receiver<super::members::Snapshot>,
    failover: watch::Receiver<failover::Status>,
    redeploy: Arc<tokio::sync::Notify>,
}

impl Running {
    pub(super) async fn set_address(&self, edit: super::addresses::Options) -> anyhow::Result<()> {
        super::addresses::online(
            &self.store,
            &self.upstream,
            self.entry_bound.clone(),
            self.channel_bound.clone(),
            edit,
        )
        .await
    }

    pub(super) async fn status(&self) -> anyhow::Result<NodeStatus> {
        let node = self.store.get();
        let failover = self.failover.borrow().clone();
        let (setup_required, mut failover) = tokio::join!(
            tokio::time::timeout(Duration::from_millis(500), self.setup_required()),
            failover.for_node(&node, &self.peers),
        );
        if let Some(maintenance) = &mut failover.record.maintenance {
            maintenance.checkpoint = None;
        }
        let (setup_required, restoring) = setup_required
            .ok()
            .and_then(Result::ok)
            .map_or((None, false), |(required, restoring)| {
                (Some(required), restoring)
            });
        let activation = self.activation.borrow().clone();
        #[cfg(target_os = "linux")]
        let (replica_epoch, replicas) = {
            let report = self.replicas.borrow().clone();
            (report.epoch, report.copies)
        };
        #[cfg(not(target_os = "linux"))]
        let (replica_epoch, replicas) = (None, Vec::new());
        let mut members = node.members.active;
        // Of its own ways this host knows more than the server has heard.
        if let Some(own) = members.iter_mut().find(|member| member.id == node.id) {
            own.paths = self.peers.paths().borrow().clone();
        }
        Ok(NodeStatus {
            urls: node.arguments.urls(),
            fingerprint: certificates::fingerprint(&node.certificates.node)?,
            database: self.database.borrow().clone(),
            entry: self
                .compose_entry
                .as_ref()
                .map(|entry| entry.borrow().clone())
                .filter(|entry| *entry != Health::Ready)
                .unwrap_or_else(|| self.entry.borrow().clone()),
            channel: self.channel.borrow().clone(),
            server: self.server.borrow().clone(),
            membership: self.membership.borrow().clone(),
            id: node.id,
            valid_until: node.certificates.valid_until,
            members,
            setup_required,
            restoring,
            activation: activation.health,
            files: activation.files,
            replica_notice: if failover.record.requires_lease() && !failover.record.protected {
                Some(super::i18n::text("runner.switchUnprotected").into())
            } else {
                (!failover.record.protected && !replicas.is_empty())
                    .then(|| "备用副本目前不能接管数据库".into())
            },
            replicas,
            replica_epoch,
            failover: Some(failover),
        })
    }

    async fn setup_required(&self) -> anyhow::Result<(bool, bool)> {
        #[cfg(target_os = "linux")]
        if super::backup::isolating(&self.store.dir)? {
            let ready = self.upstream.get("/api/ready").await?;
            if ready["restoring"].as_bool() == Some(true) {
                return Ok((false, true));
            }
        }
        let answer = self.upstream.get("/api/setup").await?;
        answer["required"]
            .as_bool()
            .map(|required| (required, false))
            .context("服务端的回答无法识别")
    }

    pub(super) async fn token(
        &self,
        minutes: u32,
        replace: Option<String>,
    ) -> anyhow::Result<CreatedToken> {
        // Under protection the record of the majority decides: a new machine
        // joins first, and removing the old one gives it the place.
        ensure!(
            replace.is_none()
                || !(self.store.get().protection_intent || self.store.record().requires_lease()),
            "{}",
            super::i18n::text("clusterReplacementProtected")
        );
        let asked = NewToken { minutes, replace };
        self.local_server.call("/tokens", &asked).await
    }

    pub(super) async fn remove(&self, id: &str, confirm_lost: Option<u64>) -> anyhow::Result<()> {
        let body = RemoveRequest {
            id: id.into(),
            confirm_lost,
        };
        failover::remove(&self.store, &self.peers, &self.upstream, body).await
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn protect(&self) -> anyhow::Result<()> {
        failover::postgres::protect(&self.peers).await
    }

    pub(super) async fn failover(&self, target: Option<u64>) -> anyhow::Result<()> {
        failover::switch(&self.peers, target).await
    }

    /// By the server, or by the operator's file if there is one.
    pub(super) async fn renew(&self, recovery: Option<&Recovery>) -> anyhow::Result<()> {
        match recovery {
            Some(_) => {
                let _lock = self
                    .store
                    .address_lock
                    .try_lock()
                    .context(super::i18n::text("clusterAddressPending"))?;
                let node = self.store.get();
                ensure!(
                    node.address_change.is_none() && node.address_recovery.is_none(),
                    "{}",
                    super::i18n::text("clusterAddressPending")
                );
                self.store.renew_alone(recovery)
            }
            None => members::renew(&self.store, &self.upstream).await,
        }
    }

    pub(super) async fn set_domain_certificate(
        &self,
        request: &ferry_protocol::cluster::domain::Request,
    ) -> anyhow::Result<()> {
        entry::set_domain_certificate(&self.store, &self.upstream, request).await?;
        Ok(())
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
    #[cfg(target_os = "linux")]
    tokio::spawn(super::health::monitor(
        store.clone(),
        dir.to_owned(),
        docker.clone(),
    ));
    let second = Duration::from_secs(1);
    let waiting = |text: &str| watch::channel(Health::Waiting(text.into()));
    let own = node.role == MemberRole::Database;
    let peers = Peers::new(store.clone());
    let (gate, open) = watch::channel(None);
    #[cfg(target_os = "linux")]
    let (replication, replication_open) = watch::channel(None);
    #[cfg(target_os = "linux")]
    let (replicas, replicas_seen) = watch::channel(super::members::Snapshot::default());
    let (database_health, database_seen) = waiting("数据库正在启动");
    let looking = docker.clone();
    let lookup = move || -> futures_util::future::BoxFuture<'static, _> {
        let docker = looking.clone();
        Box::pin(async move {
            let ip = docker.address(&container::name(SERVER)).await?;
            Ok(SocketAddr::new(ip, SERVER_PORT))
        })
    };
    let local_server = Arc::new(Upstream::local(Box::new(lookup), &store));
    let upstream = Arc::new(Upstream::routed(
        local_server.clone(),
        peers.clone(),
        &store,
    ));
    let source = Source::Routed(open.clone(), peers.clone());
    let links = Arc::new(link::Links::default());
    #[cfg(unix)]
    {
        database::listen(sockets, source)?;
        #[cfg(target_os = "linux")]
        {
            let admin = sockets.join(super::upgrade::ADMIN_SOCKET);
            std::fs::create_dir_all(&admin)?;
            database::listen(&admin, Source::Admin(open.clone(), peers.clone()))?;
            let check = sockets.join(super::upgrade::CHECK_SOCKET);
            std::fs::create_dir_all(&check)?;
            database::listen(&check, Source::Maintenance(open.clone(), peers.clone()))?;
        }
        link::listen(sockets, links.clone(), peers.clone())?;
        let record = store.record();
        failover::route::publish(
            &store,
            sockets,
            failover::route::Route {
                protected: record.protected || (node.protection_intent && !record.requires_lease()),
                requires_lease: record.requires_lease() || node.protection_intent,
                maintenance: record.maintenance.is_some(),
                epoch: record.epoch,
                listed: record.listed.keys().map(u64::to_string).collect(),
                ..Default::default()
            },
        )?;
        tokio::spawn(failover::route::follow(peers.clone(), sockets.to_owned()));
    }
    #[cfg(not(unix))]
    drop(source);
    #[cfg(target_os = "linux")]
    let primary = {
        let primary = super::replica::Primary::start(
            docker.clone(),
            store.clone(),
            replication_open,
            replicas.clone(),
            upstream.clone(),
            peers.clone(),
        );
        let replica_dir = dir.join("replica");
        let replica_socket = dir.join("rs");
        let result = Docker::new(&replica_dir, &replica_socket).and_then(|docker| {
            super::replica::follow(
                docker,
                store.clone(),
                peers.clone(),
                &replica_socket,
                replicas,
            )
        });
        if let Err(error) = result {
            tracing::warn!(%error, "无法启动备用副本管理");
        }
        Some(primary)
    };
    let streaming = {
        #[cfg(target_os = "linux")]
        let primary = primary.clone();
        move || {
            #[cfg(target_os = "linux")]
            if let Some(primary) = &primary {
                return primary.streaming();
            }
            Default::default()
        }
    };
    let failover_seen = failover::start(dir.to_owned(), store.clone(), peers.clone(), streaming);
    #[cfg(target_os = "linux")]
    tokio::spawn(failover::web::requests(peers.clone(), upstream.clone()));
    #[cfg(target_os = "linux")]
    tokio::spawn(super::backup::web_requests(
        dir.to_owned(),
        store.clone(),
        upstream.clone(),
    ));
    #[cfg(target_os = "linux")]
    let looking = {
        tokio::spawn(super::backup::schedule(dir.to_owned(), store.clone()));
        let actuator = failover::postgres::Actuator {
            peers: peers.clone(),
            host: Docker::new(&dir.join("database"), sockets)?,
            sockets: sockets.to_owned(),
            primary: primary.clone().context("Replica controller missing")?,
            sql: gate,
            replication,
            health: database_health.clone(),
        };
        tokio::spawn(actuator.run());
        (!own).then_some(database_health)
    };
    #[cfg(not(target_os = "linux"))]
    let looking = if own {
        let docker = Docker::new(&dir.join("database"), sockets)?;
        let database = Database::new(docker, store.clone(), second);
        tokio::spawn(database.supervise(gate, database_health));
        None
    } else {
        Some(database_health)
    };
    tokio::spawn(members::look_around(store.clone(), peers.clone(), looking));

    let (entry_health, entry_seen) = waiting("网页入口正在启动");
    let serving = Arc::new(Upstream::web(local_server.clone(), peers.clone(), &store));
    let domain = entry::start_domain(dir, store.clone(), upstream.clone(), entry_seen.clone());
    let tls = store.watch_tls();
    let entry_state = store.dir.clone();
    let (entry_bound, entry_bindings) = watch::channel(BTreeSet::new());
    tokio::spawn(listen(
        store.clone(),
        false,
        entry_health,
        entry_bound,
        move |listener| {
            entry::serve(
                listener,
                tls.clone(),
                serving.clone(),
                entry_state.clone(),
                domain.clone(),
            )
        },
    ));
    let compose_entry = node.compose.as_ref().map(|compose| {
        let (health, seen) = waiting(super::i18n::text("importPlan"));
        let serving = Arc::new(Upstream::web(local_server.clone(), peers.clone(), &store));
        let state = store.dir.clone();
        tokio::spawn(listen_compose(compose.clone(), health, move |listener| {
            entry::serve_http(listener, serving.clone(), state.clone())
        }));
        seen
    });
    let (channel_health, channel_seen) = waiting("集群端口正在启动");
    let offer = Arc::new(Offer {
        store: store.clone(),
        server: upstream.clone(),
        local_server: local_server.clone(),
        database: open,
        links,
        #[cfg(target_os = "linux")]
        replicas: primary,
    });
    let (channel_bound, channel_bindings) = watch::channel(BTreeSet::new());
    tokio::spawn(listen(
        store.clone(),
        true,
        channel_health,
        channel_bound,
        move |listener| channel::serve(listener, offer.clone()),
    ));

    let (membership_health, membership_seen) = waiting("尚未登记为集群成员");
    let keeping = (store.clone(), upstream.clone(), peers.clone());
    tokio::spawn(members::keep(
        keeping.0,
        keeping.1,
        keeping.2,
        membership_health,
        second,
        #[cfg(target_os = "linux")]
        replicas_seen.clone(),
        failover_seen.clone(),
    ));
    let (server_health, _) = waiting("Ferry 服务端尚未部署");
    let (activation, activation_seen) = watch::channel(ActivationStatus {
        health: Health::Waiting("尚未核对文件目录".into()),
        files: None,
    });
    let running = Running {
        store,
        upstream,
        local_server,
        maintenance: Arc::new(tokio::sync::Mutex::new(())),
        peers,
        entry_bound: entry_bindings,
        channel_bound: channel_bindings,
        database: database_seen,
        entry: entry_seen,
        compose_entry,
        channel: channel_seen,
        server: server_health,
        membership: membership_seen,
        activation: activation_seen,
        #[cfg(target_os = "linux")]
        replicas: replicas_seen,
        failover: failover_seen,
        redeploy: Arc::new(tokio::sync::Notify::new()),
    };
    tokio::spawn(deploy(running.clone(), docker, cluster, activation));
    Ok(running)
}

/// The address of the Compose installation this one was moved from.
async fn listen_compose<F, W>(compose: ComposeSettings, health: watch::Sender<Health>, serve: F)
where
    F: Fn(TcpListener) -> W,
    W: Future<Output = anyhow::Result<std::convert::Infallible>> + Send + 'static,
{
    let mut serving = tokio::task::JoinSet::new();
    for ip in compose.binds {
        let address = SocketAddr::new(ip, compose.port);
        let listener = loop {
            #[cfg(target_os = "linux")]
            let binding = super::import::bind(address);
            #[cfg(not(target_os = "linux"))]
            let binding = TcpListener::bind(address).await;
            match binding {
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
        if let Ok(Err(error)) = ended {
            health.send_replace(Health::Waiting(error.to_string()));
        }
    }
}

/// Opens one port on every address. They may appear only after the program
/// has started.
async fn listen<F, W>(
    store: Arc<Store>,
    cluster: bool,
    health: watch::Sender<Health>,
    bound: watch::Sender<BTreeSet<SocketAddr>>,
    serve: F,
) where
    F: Fn(TcpListener) -> W,
    W: Future<Output = anyhow::Result<std::convert::Infallible>> + Send + 'static,
{
    let mut serving = BTreeMap::<SocketAddr, tokio::task::JoinHandle<_>>::new();
    loop {
        let node = store.get();
        let Endpoints { entry, channel } = Endpoints::listening(&node);
        let wanted = if cluster { channel } else { entry };
        let obsolete: Vec<_> = serving
            .keys()
            .filter(|address| !wanted.contains(address) || serving[*address].is_finished())
            .copied()
            .collect();
        for address in obsolete {
            let task = serving.remove(&address).expect("listener is tracked");
            task.abort();
            if let Ok(Err(error)) = task.await {
                tracing::warn!(%address, %error, "监听已停止");
            }
        }
        let mut state = Health::Ready;
        for address in wanted {
            if serving.contains_key(&address) {
                continue;
            }
            match TcpListener::bind(address).await {
                Ok(listener) => {
                    serving.insert(address, tokio::spawn(serve(listener)));
                }
                Err(error) => state = Health::Waiting(format!("无法监听 {address}：{error}")),
            }
        }
        health.send_if_modified(|health| std::mem::replace(health, state.clone()) != state);
        let addresses = serving.keys().copied().collect();
        bound.send_if_modified(|bound| std::mem::replace(bound, addresses) != *bound);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Brings the host to the plan this program wants, once there is a database:
/// the first one, or a newer one if the image or the program has changed. A
/// first deployment that failed gets another try with every start.
async fn deploy(
    running: Running,
    docker: Docker,
    cluster: Cluster,
    activation: watch::Sender<ActivationStatus>,
) {
    let mut database = running.database.clone();
    let ready = database.wait_for(|health| *health == Health::Ready);
    if ready.await.is_err() {
        return;
    }
    let store = &running.store;
    let mut retried = false;
    let mut redeploy = false;
    let mut reported_failure = None;
    let mut member_id = store.member_id.subscribe();
    loop {
        #[cfg(target_os = "linux")]
        if super::upgrade::locked(&store.dir) {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let maintenance = running.maintenance.lock().await;
        #[cfg(target_os = "linux")]
        if super::rotation::pending(&store.dir) {
            drop(maintenance);
            running.redeploy.notified().await;
            continue;
        }
        cluster.settled().await;
        let (status, _) = cluster.status().await;
        let plans = async {
            let generation = status.generation + 1;
            let node = store.get();
            let image = store.image()?;
            #[cfg(target_os = "linux")]
            if node.id.is_empty()
                && status.committed_generation.is_none()
                && node.role == MemberRole::Database
            {
                super::upgrade::bootstrap_schema(&store.dir, &node, &image.pinned).await?;
            }
            #[cfg(target_os = "linux")]
            if super::backup::isolating(&store.dir)? {
                let ready = running.upstream.get("/api/ready").await.ok();
                if ready.as_ref().is_some_and(|ready| {
                    ready["ready"] == true
                        && ready["cluster_id"].as_str() == Some(&node.cluster_id)
                        && ready["restore_released"] == true
                }) {
                    super::backup::finish_isolation(&store.dir)?;
                } else {
                    let gateway = docker.role_gateway(container::RESTORE_NETWORK).await?;
                    let plan = node.isolation_plan(gateway, &image, generation);
                    return anyhow::Ok((node, plan.clone(), plan));
                }
            }
            let gateway = docker.gateway().await?;
            let active = node.plan(gateway, &image, generation, true);
            let standby = node.plan(gateway, &image, generation, false);
            anyhow::Ok((node, active, standby))
        };
        let (node, active, standby) = match plans.await {
            Ok(plans) => plans,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "无法准备 Docker 网络");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let current = cluster.current();
        let same = |plan: &Plan| {
            current.as_ref().is_some_and(|current| {
                let mut plan = plan.clone();
                plan.generation = current.generation;
                **current == plan
            })
        };
        let first = node.role == MemberRole::Database;
        let current_active = current
            .as_ref()
            .is_some_and(|plan| !plan.roles[0].env.contains_key("FERRY_STANDBY"));
        let ready = status.phase == Some(Phase::Committed)
            && status
                .roles
                .iter()
                .any(|role| role.name == SERVER && role.ready);
        let failure = (!first && current_active && status.phase == Some(Phase::Failed))
            .then(|| status.error.as_deref().unwrap_or("服务端部署失败"));

        let mut allowed = first || current_active && failure.is_none();
        let mut hold = false;
        if let Some(reason) = failure {
            if reported_failure != Some(status.generation)
                && let Ok(reply) = ask_activation(
                    &running,
                    &node,
                    Some(false),
                    Some("server_readiness_failed"),
                )
                .await
            {
                reported_failure = Some(status.generation);
                activation.send_modify(|state| state.files = reply.files);
            }
            activation.send_modify(|state| state.health = Health::Refused(reason.into()));
            hold = reported_failure != Some(status.generation) || same(&active) && !redeploy;
        }
        if !hold && !node.id.is_empty() && status.committed_generation.is_some() {
            let applied = (current_active && ready && !first).then_some(true);
            match ask_activation(&running, &node, applied, None).await {
                Ok(reply) => {
                    allowed = first || reply.allowed;
                    activation.send_replace(ActivationStatus {
                        health: if allowed && current_active && ready {
                            Health::Ready
                        } else {
                            Health::Waiting(
                                reply
                                    .reason
                                    .unwrap_or_else(|| "正在核对服务端就绪状态".into()),
                            )
                        },
                        files: reply.files,
                    });
                }
                Err(error) => {
                    activation.send_modify(|state| {
                        state.health = Health::Waiting(format!("{error:#}"));
                    });
                }
            }
        }
        if !hold {
            let wanted = if allowed { active } else { standby };
            if !same(&wanted) {
                let status = cluster.plan(wanted).await;
                if let Some(refusal) = status.refused {
                    tracing::error!(reason = %refusal.reason, "Ferry 不能在此主机上部署");
                    running.server.send_replace(Health::Refused(refusal.reason));
                } else {
                    running.server.send_replace(Health::Ready);
                }
            } else {
                let failed = status.phase == Some(Phase::Failed);
                if failed && (redeploy || !retried && status.committed_generation.is_none()) {
                    let _ = cluster.resume().await;
                }
                running.server.send_replace(Health::Ready);
            }
        } else {
            running.server.send_replace(Health::Ready);
        }
        retried = true;
        // Counting the copies costs the database more the more files there are.
        let settled = activation.borrow().health == Health::Ready;
        let pause = Duration::from_secs(if settled { 15 } else { 3 });
        drop(maintenance);
        redeploy = tokio::select! {
            _ = running.redeploy.notified() => true,
            result = member_id.changed() => if result.is_err() { return; } else { false },
            _ = tokio::time::sleep(pause) => false,
        };
    }
}

async fn ask_activation(
    running: &Running,
    node: &Node,
    ready: Option<bool>,
    reason: Option<&str>,
) -> anyhow::Result<ActivationReply> {
    #[cfg(target_os = "linux")]
    let _maintenance = super::upgrade::ordinary(&running.store.dir)?;
    let request = ActivationRequest {
        id: node.id.clone(),
        ready,
        reason: reason.map(str::to_owned),
    };
    running
        .upstream
        .call_as(node, "/activation", &request)
        .await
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
                #[cfg(target_os = "linux")]
                if error.kind() == std::io::ErrorKind::AddrInUse {
                    let owner = super::preflight::port_process(port)
                        .unwrap_or_else(|| "未知进程（请在宿主机运行 ss -ltnp）".into());
                    let flag = if port == arguments.port {
                        "--port"
                    } else {
                        "--cluster-port"
                    };
                    bail!("{address} 被 {owner} 占用。请停止该进程或用 {flag} 更换端口");
                }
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
