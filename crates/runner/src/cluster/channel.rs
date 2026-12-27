//! The cluster port: everything between hosts goes through here, encrypted
//! and with both sides known. What a connection is for is said by its ALPN
//! name, so a connection serves one purpose and the certificate rules follow
//! from the purpose before anything is read.

use super::{
    database::{self, Gate},
    entry::Upstream,
    join, link,
    node::Store,
};
use anyhow::{Context, anyhow, bail, ensure};
use ferry_protocol::cluster::{
    certificates::{matches_public_key, node_name, serial},
    members::{Member, MemberRole, Members, Path},
};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use tokio_rustls::{
    LazyConfigAcceptor, TlsConnector, client,
    rustls::{
        client::verify_server_name,
        pki_types::{CertificateDer, ServerName},
        server::ParsedCertificate,
    },
    server,
};

const HANDSHAKE: Duration = Duration::from_secs(10);
/// For one address, before the next one is tried.
const REACH: Duration = Duration::from_secs(4);

/// Both answers to a check.
const WELCOME: [u8; 2] = *b"ok";
const REMOVED: [u8; 2] = *b"no";

#[derive(Debug)]
struct Removed;
impl std::fmt::Display for Removed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("本机已被移出集群")
    }
}
impl std::error::Error for Removed {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Asking to become a member. Needs no certificate and offers nothing else.
    Enroll,
    /// To the server that does the work.
    Server,
    /// Fallback web traffic to a ready server on this host.
    Web,
    Database,
    Consensus,
    #[cfg(target_os = "linux")]
    Replica,
    #[cfg(target_os = "linux")]
    Upgrade,
    /// Between two servers, also of hosts without a database.
    Link,
    /// Whether this way works at all.
    Check,
}

impl Purpose {
    pub(super) const MEMBERS: &'static [Self] = &[
        Self::Server,
        Self::Database,
        Self::Consensus,
        Self::Check,
        Self::Link,
        Self::Web,
        #[cfg(target_os = "linux")]
        Self::Replica,
        #[cfg(target_os = "linux")]
        Self::Upgrade,
    ];

    pub(super) fn name(self) -> &'static [u8] {
        match self {
            Self::Enroll => b"ferry-enroll",
            Self::Server => b"ferry-server",
            Self::Web => b"ferry-web",
            Self::Database => b"ferry-database",
            Self::Consensus => b"ferry-consensus",
            #[cfg(target_os = "linux")]
            Self::Replica => b"ferry-replica",
            #[cfg(target_os = "linux")]
            Self::Upgrade => b"ferry-upgrade",
            Self::Link => b"ferry-link",
            Self::Check => b"ferry-check",
        }
    }
}

/// What this host lets the other members use.
pub(super) struct Offer {
    pub(super) store: Arc<Store>,
    /// The server that answers membership requests.
    pub(super) server: Arc<Upstream>,
    /// The server on this host.
    pub(super) local_server: Arc<Upstream>,
    /// This host's own database; never opens if there is none.
    pub(super) database: Gate,
    pub(super) links: Arc<link::Links>,
    #[cfg(target_os = "linux")]
    pub(super) replicas: Option<Arc<super::replica::Primary>>,
}

pub(super) async fn serve(listener: TcpListener, offer: Arc<Offer>) -> anyhow::Result<Infallible> {
    // Joining needs no certificate, so strangers must not use up everything.
    let strangers = Arc::new(tokio::sync::Semaphore::new(16));
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "集群端口无法接受连接");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (offer, strangers) = (offer.clone(), strangers.clone());
        tokio::spawn(async move {
            if let Err(error) = answer(stream, &offer, &strangers).await {
                tracing::debug!(error = %format!("{error:#}"), "集群连接结束");
            }
        });
    }
}

async fn answer(
    stream: TcpStream,
    offer: &Offer,
    strangers: &tokio::sync::Semaphore,
) -> anyhow::Result<()> {
    stream.set_nodelay(true)?;
    let tls = offer.store.tls();
    let accepting = async {
        let start = LazyConfigAcceptor::new(Default::default(), stream).await?;
        let asked = |purpose: &Purpose| {
            let hello = start.client_hello();
            let names = hello.alpn().into_iter().flatten();
            names.into_iter().any(|name| name == purpose.name())
        };
        if asked(&Purpose::Enroll) {
            return anyhow::Ok((
                Purpose::Enroll,
                start.into_stream(tls.enroll.clone()).await?,
                false,
            ));
        }
        let purpose = Purpose::MEMBERS.iter().copied().find(asked);
        let purpose = purpose.context("对方没有说明用途")?;
        #[cfg(target_os = "linux")]
        if purpose == Purpose::Check
            && let Some(name) = start.client_hello().server_name()
            && name != node_name(&offer.store.get().id)
            && let Some(retired) = super::backup::disaster::retired(offer.store.directory())?
            && name == node_name(&retired.id)
        {
            // The former identity can only tell authenticated old members to stop.
            let mut config = (*retired.certificates.tls()?.member).clone();
            config.alpn_protocols = vec![Purpose::Check.name().to_vec()];
            return Ok((purpose, start.into_stream(Arc::new(config)).await?, true));
        }
        Ok((purpose, start.into_stream(tls.member.clone()).await?, false))
    };
    let (purpose, mut stream, retired) = tokio::time::timeout(HANDSHAKE, accepting)
        .await
        .context("握手超时")??;
    if retired {
        stream.write_all(&REMOVED).await?;
        stream.shutdown().await?;
        return Ok(());
    }
    if purpose == Purpose::Enroll {
        let _permit = strangers.try_acquire().context("同时加入的主机过多")?;
        return join::answer(stream, offer).await;
    }
    let mut members = offer.store.members();
    let shown = certificate(&stream)?;
    let member = identify(&shown, &members.borrow_and_update());
    if purpose == Purpose::Check && rejected_member(&shown, &members.borrow()) {
        // It cannot hear it from the server any more.
        stream.write_all(&REMOVED).await?;
        stream.shutdown().await?;
        return Ok(());
    }
    if purpose == Purpose::Link {
        let member = match member {
            Ok(member) if member != offer.store.get().id => member,
            Ok(_) => return link::refuse(&mut stream, "不能连接本机").await,
            Err(error) => return link::refuse(&mut stream, &error.to_string()).await,
        };
        return tokio::select! {
            biased;
            () = removed(&mut members, &member, Some(&shown)) => {
                bail!("成员 {member} 已被移出集群或证书已被停用，连接断开")
            }
            result = offer.links.answer(stream, &member) => result,
        };
    }
    let member = member?;
    #[cfg(target_os = "linux")]
    if purpose == Purpose::Upgrade {
        ensure!(
            members
                .borrow()
                .active
                .iter()
                .any(|node| node.id == member && node.role == MemberRole::Database),
            "{}",
            super::upgrade::message("upgradeDatabaseHost")
        );
        return super::upgrade::peer(stream, &offer.store).await;
    }
    if purpose == Purpose::Consensus {
        return tokio::select! {
            biased;
            () = removed(&mut members, &member, Some(&shown)) => bail!("成员已被移除，Raft 连接断开"),
            result = super::failover::network::answer(stream, &offer.store, &member) => result,
        };
    }
    #[cfg(target_os = "linux")]
    if purpose == Purpose::Replica {
        ensure!(offer.store.is_primary(true), "本机没有主库");
        return offer
            .replicas
            .as_ref()
            .context("本机没有主库")?
            .answer(stream, &member, &shown)
            .await;
    }
    let working = async {
        match purpose {
            Purpose::Check => {
                stream.write_all(&WELCOME).await?;
                stream.shutdown().await?;
                Ok(())
            }
            Purpose::Web => {
                super::failover::route::ready(&offer.store)?;
                let mut server = offer.local_server.connect_ready().await?;
                stream.write_all(&WELCOME).await?;
                tokio::io::copy_bidirectional(&mut stream, &mut server).await?;
                Ok(())
            }
            _ if !offer.store.is_primary(false) => bail!("本机没有数据库，也不处理请求"),
            Purpose::Server => {
                super::failover::route::ready(&offer.store)?;
                let mut server = offer.local_server.connect().await?;
                tokio::io::copy_bidirectional(&mut stream, &mut server).await?;
                Ok(())
            }
            Purpose::Database => {
                super::failover::route::ready(&offer.store)?;
                let generation: Option<String> =
                    tokio::time::timeout(REACH, super::join::read(&mut stream)).await??;
                let mut route = offer.store.route.subscribe();
                ensure!(
                    route.borrow_and_update().admits(generation.as_deref()),
                    "Database route generation changed"
                );
                tokio::select! {
                    biased;
                    _ = route.wait_for(|route| !route.admits(generation.as_deref())) => Ok(()),
                    result = database::relay(stream, offer.database.clone(), &offer.store) => result,
                }
            }
            #[cfg(target_os = "linux")]
            Purpose::Replica => unreachable!("answered above"),
            #[cfg(target_os = "linux")]
            Purpose::Upgrade => unreachable!("answered above"),
            Purpose::Enroll | Purpose::Link | Purpose::Consensus => unreachable!("answered above"),
        }
    };
    let removed = async {
        while members.changed().await.is_ok() {
            if identify(&shown, &members.borrow_and_update()).is_err() {
                return;
            }
        }
        std::future::pending().await
    };
    tokio::select! {
        result = working => result,
        () = removed => bail!("成员 {member} 已被移出集群，连接断开"),
    }
}

fn certificate(stream: &server::TlsStream<TcpStream>) -> anyhow::Result<CertificateDer<'static>> {
    let shown = stream.get_ref().1.peer_certificates().unwrap_or_default();
    let first = shown.first().context("对方没有出示证书")?;
    Ok(first.clone().into_owned())
}

pub(super) fn denied(shown: &CertificateDer<'_>, members: &Members) -> bool {
    serial(shown).is_none_or(|number| members.denied.contains(&number))
}

fn rejected_member(shown: &CertificateDer<'_>, members: &Members) -> bool {
    denied(shown, members)
        || ParsedCertificate::try_from(shown).is_ok_and(|parsed| {
            members
                .removed
                .iter()
                .any(|(id, key)| names_member(&parsed, id, key))
        })
}

fn names_member(parsed: &ParsedCertificate<'_>, id: &str, key: &str) -> bool {
    ServerName::try_from(node_name(id)).is_ok_and(|name| verify_server_name(parsed, &name).is_ok())
        && matches_public_key(parsed.subject_public_key_info().as_ref(), key)
}

pub(super) async fn removed(
    members: &mut watch::Receiver<Arc<Members>>,
    id: &str,
    shown: Option<&CertificateDer<'_>>,
) {
    loop {
        let listed = {
            let members = members.borrow_and_update();
            members.active.iter().any(|member| member.id == id)
                && shown.is_none_or(|cert| identify(cert, &members).is_ok_and(|peer| peer == id))
        };
        if !listed {
            return;
        }
        if members.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Which member this is. The certificate is known to be the cluster's; that
/// alone does not make anybody a member still.
fn identify(shown: &CertificateDer<'_>, members: &Members) -> anyhow::Result<String> {
    ensure!(!denied(shown, members), "证书已被停用");
    let parsed = ParsedCertificate::try_from(shown)?;
    let member = members
        .active
        .iter()
        .find(|member| names_member(&parsed, &member.id, &member.public_key));
    Ok(member.context("对方不是集群成员")?.id.clone())
}

/// The ways from this host to the others.
pub(super) struct Peers {
    store: Arc<Store>,
    /// The address that works, per member. Every check looks for a better one.
    best: Mutex<HashMap<String, SocketAddr>>,
    found: watch::Sender<Vec<Path>>,
    removed: AtomicBool,
}

pub(super) type Stream = client::TlsStream<TcpStream>;

impl Peers {
    pub(super) fn new(store: Arc<Store>) -> Arc<Self> {
        Arc::new(Self {
            store,
            best: Mutex::default(),
            found: watch::Sender::new(vec![]),
            removed: AtomicBool::new(false),
        })
    }

    pub(super) fn paths(&self) -> watch::Receiver<Vec<Path>> {
        self.found.subscribe()
    }

    pub(super) fn store(&self) -> &Store {
        &self.store
    }

    /// Whether another member has said that this host is none any more.
    pub(super) fn removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }

    /// To the host that has the database, which is another one.
    pub(super) async fn dial(&self, purpose: Purpose) -> anyhow::Result<Stream> {
        let members = self.store.members().borrow().clone();
        let primary = self.store.primary_id({
            #[cfg(target_os = "linux")]
            {
                purpose == Purpose::Replica
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        });
        let member = members
            .active
            .iter()
            .find(|member| Some(&member.id) == primary.as_ref());
        self.dial_member(member.context("没有已知的数据库主机")?, purpose)
            .await
    }

    pub(super) async fn dial_web(&self) -> anyhow::Result<Stream> {
        let members = self.store.members().borrow().clone();
        let own = self.store.get().id;
        // The database server is available during the initial standby phase.
        let mut candidates: Vec<_> = members
            .active
            .iter()
            .filter(|member| member.id != own)
            .collect();
        let primary = self.store.primary_id(false);
        candidates.sort_by_key(|member| Some(&member.id) != primary.as_ref());
        for member in candidates {
            if let Ok(stream) = self.dial_member(member, Purpose::Web).await {
                return Ok(stream);
            }
        }
        bail!("没有就绪的集群服务端")
    }

    pub(super) async fn dial_member(
        &self,
        member: &Member,
        purpose: Purpose,
    ) -> anyhow::Result<Stream> {
        let best = self.best().get(&member.id).copied();
        let addresses = member.place.addresses();
        let rest = addresses.filter(|address| Some(*address) != best);
        let mut errors = vec![];
        for address in best.into_iter().chain(rest) {
            match self.reach(&member.id, address, purpose).await {
                Ok(stream) => {
                    self.best().insert(member.id.clone(), address);
                    return Ok(stream);
                }
                Err(error) => errors.push(format!("{address}：{error:#}")),
            }
        }
        bail!("无法连接 {}：{}", member.name, errors.join("；"))
    }

    fn best(&self) -> std::sync::MutexGuard<'_, HashMap<String, SocketAddr>> {
        self.best.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn reach(
        &self,
        id: &str,
        address: SocketAddr,
        purpose: Purpose,
    ) -> anyhow::Result<Stream> {
        let mut config = (*self.store.tls().client).clone();
        config.alpn_protocols = vec![purpose.name().to_vec()];
        let name = ServerName::try_from(node_name(id))?;
        let connecting = async {
            let stream = TcpStream::connect(address).await?;
            stream.set_nodelay(true)?;
            // Not just any member: the address must still be that of this one.
            let mut stream = TlsConnector::from(Arc::new(config))
                .connect(name, stream)
                .await?;
            let shown = stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certificates| certificates.first())
                .context("missing member certificate")?;
            ensure!(
                identify(shown, &self.store.members().borrow())? == id,
                "wrong cluster member"
            );
            if purpose == Purpose::Web {
                let mut answer = [0; WELCOME.len()];
                stream.read_exact(&mut answer).await?;
                ensure!(answer == WELCOME, "服务端尚未就绪");
            }
            anyhow::Ok(stream)
        };
        let reach = if purpose == Purpose::Consensus {
            Duration::from_millis(500)
        } else {
            REACH
        };
        tokio::time::timeout(reach, connecting)
            .await
            .map_err(|_| anyhow!("没有回应"))?
    }

    /// Tries every address of every other member, and prefers the first in
    /// the operator's order from now on that works.
    pub(super) async fn check(&self) {
        let members = self.store.members().borrow().clone();
        let own = self.store.get().id;
        let tries = members
            .active
            .iter()
            .filter(|member| member.id != own)
            .flat_map(|member| {
                member
                    .place
                    .addresses()
                    .map(|address| (&member.id, address))
            })
            .map(|(id, address)| async move {
                let error = self.greet(id, address).await.err();
                if error.as_ref().is_some_and(|error| error.is::<Removed>()) {
                    self.removed.store(true, Ordering::Release);
                }
                Path {
                    to: id.clone(),
                    address,
                    error: error.map(|error| format!("{error:#}")),
                }
            });
        let found = futures_util::future::join_all(tries).await;
        let mut best = HashMap::new();
        for path in found.iter().filter(|path| path.error.is_none()) {
            best.entry(path.to.clone()).or_insert(path.address);
        }
        *self.best() = best;
        self.found.send_replace(found);
    }

    /// Through to the first answer: only then has the other side accepted us.
    async fn greet(&self, id: &str, address: SocketAddr) -> anyhow::Result<()> {
        let mut stream = self.reach(id, address, Purpose::Check).await?;
        let mut answer = [0; 2];
        let reading = tokio::time::timeout(REACH, stream.read_exact(&mut answer));
        reading.await.map_err(|_| anyhow!("没有回应"))??;
        if answer == REMOVED {
            return Err(Removed.into());
        }
        ensure!(answer == WELCOME, "回应无法识别");
        Ok(())
    }
}
