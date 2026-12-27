//! This host's PostgreSQL: its container, and the proxy that is the only way
//! to it. Docker never starts it; whether it may run is decided here. With
//! one database there is nothing to decide, so `supervise` simply keeps it
//! running and opens the gate while it answers.

use super::{
    channel::{Peers, Purpose},
    container::{self, Spec},
    executor::Halt,
    host::Host,
    journal::Volume,
    node::{Health, Store},
};
use anyhow::{Context, anyhow, ensure};
use ferry_protocol::cluster::{File, Mount, Ready, Role, Secret};
use std::{collections::BTreeMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
};

/// postgres:17.12-trixie, amd64 and arm64.
pub(super) const IMAGE: &str =
    "postgres@sha256:00bac32e99d4924150fa2a55aa5ae7ef0cea493b04f9484af55219ca20152a57";
pub(super) const ROLE: &str = "database";
pub(super) const VOLUME: &str = "ferry-cluster-database-1";
const PORT: u16 = 5432;
/// Name PostgreSQL clients expect in a socket directory.
#[cfg(unix)]
const SOCKET: &str = ".s.PGSQL.5432";
/// The settings below; raised when they change, so that the container is
/// created again around the same volume.
const GENERATION: u64 = 1;
/// The first start creates the database files.
const FIRST_START: u32 = 600;

/// Open while clients may reach the database at this address.
pub(super) type Gate = watch::Receiver<Option<SocketAddr>>;

fn role(superuser: &str, password: &str, volume: &str) -> Role {
    let settings = [
        // Fixed at start, so set for the replicas that may join later.
        "wal_level=replica",
        "max_wal_senders=10",
        "max_replication_slots=10",
        "hot_standby=on",
        // A crashed database is started again from here, never by itself.
        "restart_after_crash=off",
    ];
    let env = [
        ("POSTGRES_DB", "ferry"),
        ("POSTGRES_USER", "postgres"),
        ("POSTGRES_PASSWORD", superuser),
        ("DATABASE_PASSWORD", password),
        // The built-in locale sorts the same in every image version.
        (
            "POSTGRES_INITDB_ARGS",
            "--data-checksums --encoding=UTF8 --locale-provider=builtin --locale=C --builtin-locale=C.UTF-8",
        ),
    ];
    Role {
        name: ROLE.into(),
        image: IMAGE.into(),
        args: std::iter::once("postgres".to_owned())
            .chain(settings.iter().flat_map(|s| ["-c".to_owned(), (*s).into()]))
            .collect(),
        env: env
            .map(|(key, value)| (key.to_owned(), Secret(value.into())))
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
        files: vec![File {
            path: "/docker-entrypoint-initdb.d/10-ferry.sh".into(),
            content: Secret(include_str!("../../../../scripts/postgres-init.sh").into()),
            user: 0,
            group: 0,
            // Run as a program: sourced, its shell options would stay in force.
            mode: 0o555,
        }],
        ports: vec![],
        volumes: vec![Mount {
            volume: volume.into(),
            path: "/var/lib/postgresql/data".into(),
        }],
        database_socket: None,
        seccomp: None,
        stop_grace_seconds: 120,
        ready: Ready::Process,
    }
}

pub(super) struct Database<H> {
    host: H,
    store: Arc<Store>,
    second: Duration,
}

impl<H: Host> Database<H> {
    pub(super) fn new(host: H, store: Arc<Store>, second: Duration) -> Self {
        Self {
            host,
            store,
            second,
        }
    }

    /// Keeps the database running and `gate` telling the truth. Never ends.
    pub(super) async fn supervise(
        self,
        gate: watch::Sender<Option<SocketAddr>>,
        health: watch::Sender<Health>,
    ) {
        loop {
            #[cfg(target_os = "linux")]
            if super::upgrade::database_held(&self.store.dir) {
                tokio::time::sleep(self.second).await;
                continue;
            }
            #[cfg(target_os = "linux")]
            let start = match super::upgrade::database_mutation(&self.store.dir) {
                Ok(_guard) => self.start().await,
                Err(_) => {
                    tokio::time::sleep(self.second).await;
                    continue;
                }
            };
            #[cfg(not(target_os = "linux"))]
            let start = self.start().await;
            match start {
                Ok(address) => {
                    health.send_replace(Health::Ready);
                    gate.send_replace(Some(address));
                    self.watch().await;
                    tracing::warn!("数据库已停止，重新启动");
                    gate.send_replace(None);
                    health.send_replace(Health::Waiting("数据库已停止".into()));
                }
                Err(Halt::Final(error)) => {
                    let error = format!("{error:#}");
                    tracing::error!(%error, "数据库不能启动");
                    health.send_replace(Health::Refused(error));
                }
                Err(Halt::Action(error)) => {
                    let error = format!("{error:#}");
                    tracing::warn!(%error, "数据库尚未启动，稍后重试");
                    health.send_replace(Health::Waiting(error));
                }
            }
            tokio::time::sleep(5 * self.second).await;
        }
    }

    /// Returns once the container is known not to run.
    async fn watch(&self) {
        loop {
            tokio::time::sleep(2 * self.second).await;
            #[cfg(target_os = "linux")]
            if super::upgrade::database_held(&self.store.dir) {
                return;
            }
            // Docker not answering says nothing about the container.
            match self.host.container(&container::name(ROLE)).await {
                Ok(Some(found)) if found.running => {}
                Ok(_) => return,
                Err(error) => tracing::warn!(%error, "无法查询数据库容器"),
            }
        }
    }

    /// Creates what is missing, starts the container and waits for answers.
    pub(super) async fn start(&self) -> Result<SocketAddr, Halt> {
        let node = self.store.get();
        let volume = node.database_volume();
        let role = role(&node.superuser_password, &node.database_password, volume);
        let spec = Spec {
            role: &role,
            cluster_id: &node.cluster_id,
            generation: GENERATION,
            database: true,
            isolated: false,
        };
        let name = container::name(ROLE);
        let fresh = self.check_volume(&node.cluster_id, volume).await?;
        let found = self.host.container(&name).await?;
        if let Some(found) = &found
            && found.cluster_id.as_ref() != Some(&node.cluster_id)
        {
            return Err(Halt::Final(anyhow!("容器 {name} 不属于本集群")));
        }
        let mut found = found;
        if fresh
            || found
                .as_ref()
                .is_some_and(|found| found.generation != Some(GENERATION))
        {
            if found.is_some() {
                self.stop().await?;
                self.host.remove(&name).await?;
                found = None;
            }
            if fresh {
                self.create_volume(&node.cluster_id, volume).await?;
            }
        }
        if found.is_none() {
            self.host.pull(&role.image).await?;
            self.host.write_files(&spec).await?;
            self.host.create(&spec).await?;
        }
        if !found.is_some_and(|found| found.running) {
            self.host.start(&name).await?;
        }
        let address = self.wait(&name, fresh).await?;
        if fresh {
            self.store
                .update(|node| node.database = Some(Volume::Established))?;
        }
        Ok(address)
    }

    pub(super) async fn stop(&self) -> anyhow::Result<()> {
        self.host.stop(&container::name(ROLE)).await
    }

    /// Whether the database still has to be created. Until it has answered
    /// once, nothing has stored data in it, and an interrupted creation cannot
    /// be continued by PostgreSQL's image: it starts over on an empty volume.
    async fn check_volume(&self, cluster_id: &str, volume: &str) -> Result<bool, Halt> {
        let state = self.store.get().database;
        let found = self.host.volume(volume).await?;
        if let Some(owner) = &found
            && owner.as_deref() != Some(cluster_id)
        {
            return Err(Halt::Final(anyhow!("数据卷 {VOLUME} 不属于本集群")));
        }
        match (state, found) {
            (Some(Volume::Established), Some(_)) => Ok(false),
            (Some(Volume::Established), None) => Err(Halt::Final(anyhow!(
                "数据卷 {VOLUME} 已丢失，不会用空卷代替"
            ))),
            (None, Some(_)) => Err(Halt::Final(anyhow!("主机上已有未记录的数据卷 {VOLUME}"))),
            (None, None) => {
                if volume != VOLUME {
                    return Err(Halt::Final(anyhow!(
                        "An adopted database volume cannot be initialized"
                    )));
                }
                self.store
                    .update(|node| node.database = Some(Volume::Creating))?;
                Ok(true)
            }
            (Some(Volume::Creating), _) => Ok(true),
        }
    }

    async fn create_volume(&self, cluster_id: &str, volume: &str) -> anyhow::Result<()> {
        ensure!(
            volume == VOLUME,
            "An adopted database volume cannot be initialized"
        );
        if self.host.volume(volume).await?.is_some() {
            self.host.remove_volume(volume).await?;
        }
        self.host.create_volume(volume, cluster_id).await?;
        let created = self.host.volume(volume).await?.flatten();
        ensure!(
            created.as_deref() == Some(cluster_id),
            "数据卷 {VOLUME} 创建后核对不符"
        );
        Ok(())
    }

    async fn wait(&self, name: &str, fresh: bool) -> anyhow::Result<SocketAddr> {
        let deadline = tokio::time::Instant::now() + FIRST_START * self.second;
        loop {
            let running = self.host.container(name).await?.is_some_and(|c| c.running);
            ensure!(running, "数据库容器启动后退出，请查看 docker logs {name}");
            if let Ok(ip) = self.host.address(name).await {
                let address = SocketAddr::new(ip, PORT);
                if self.host.accepts(address).await {
                    return Ok(address);
                }
            }
            // Recovery after a crash takes as long as it takes.
            ensure!(
                !fresh || tokio::time::Instant::now() < deadline,
                "数据库初始化超时"
            );
            tokio::time::sleep(self.second).await;
        }
    }
}

/// Asks for a session and leaves: a server that asks for the password is one
/// that accepts connections. It answers with an error while it recovers.
pub(super) async fn accepts(address: SocketAddr) -> anyhow::Result<()> {
    let mut stream = TcpStream::connect(address).await?;
    let protocol = 3_u32 << 16;
    let parameters = b"user\0ferry\0database\0ferry\0\0";
    let length = 8 + parameters.len() as u32;
    let mut request = length.to_be_bytes().to_vec();
    request.extend(protocol.to_be_bytes());
    request.extend(parameters);
    stream.write_all(&request).await?;
    ensure!(stream.read_u8().await? == b'R', "数据库尚未就绪");
    Ok(())
}

/// Copies one client connection. It ends when the gate closes: what the
/// database confirms after that must not reach anybody.
pub(super) async fn relay(
    mut client: impl AsyncRead + AsyncWrite + Unpin,
    mut gate: Gate,
    _store: &Store,
    _maintenance: bool,
) -> anyhow::Result<()> {
    ready(_store, _maintenance)?;
    let address = (*gate.borrow_and_update()).context("数据库尚未开放")?;
    #[cfg(target_os = "linux")]
    let lease = {
        let record = _store.record();
        record.requires_lease().then_some(record.epoch)
    };
    let copying = async {
        let startup = application_startup(&mut client).await?;
        let mut database = TcpStream::connect(address).await?;
        database.set_nodelay(true)?;
        database.write_all(&startup).await?;
        #[cfg(target_os = "linux")]
        if let Some(epoch) = lease {
            let (mut input, mut output) = tokio::io::split(&mut client);
            let (mut upstream, mut downstream) = database.split();
            let guard = || super::failover::postgres::live_grant(_store, epoch);
            return tokio::select! {
                result = granted_copy(&mut input, &mut downstream, guard) => result,
                result = granted_copy(&mut upstream, &mut output, guard) => result,
            };
        }
        tokio::io::copy_bidirectional(&mut client, &mut database).await?;
        anyhow::Ok(())
    };
    tokio::select! {
        biased;
        _ = gate.changed() => Ok(()),
        () = wait_sql_closed(_store), if !_maintenance => Ok(()),
        result = copying => result,
    }
}

async fn wait_sql_closed(_store: &Store) {
    #[cfg(target_os = "linux")]
    while !super::upgrade::sql_closed(&_store.dir) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    #[cfg(not(target_os = "linux"))]
    std::future::pending::<()>().await;
}

#[cfg(target_os = "linux")]
async fn granted_copy(
    input: &mut (impl AsyncRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    grant: impl Fn() -> bool,
) -> anyhow::Result<()> {
    let mut bytes = [0; 8192];
    loop {
        let read = input.read(&mut bytes).await?;
        if read == 0 {
            return Ok(());
        }
        ensure!(grant(), "Database lease expired");
        output.write_all(&bytes[..read]).await?;
    }
}

async fn application_startup(
    client: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> anyhow::Result<Vec<u8>> {
    for _ in 0..3 {
        let length = client.read_u32().await?;
        ensure!(
            (8..=10_000).contains(&length),
            "Invalid PostgreSQL startup length"
        );
        let mut bytes = vec![0; length as usize - 4];
        client.read_exact(&mut bytes).await?;
        let protocol = u32::from_be_bytes(bytes[..4].try_into()?);
        if matches!(protocol, 80877103 | 80877104) && length == 8 {
            client.write_u8(b'N').await?;
            continue;
        }
        ensure!(protocol == 196608, "Unsupported PostgreSQL startup request");
        let mut settings = bytes[4..]
            .strip_suffix(&[0])
            .context("Invalid PostgreSQL startup terminator")?
            .split(|byte| *byte == 0);
        loop {
            match settings.next() {
                Some(b"") if settings.next().is_none() => break,
                Some(b"user" | b"database") => ensure!(
                    settings.next() == Some(b"ferry".as_slice()),
                    "Unsupported PostgreSQL login"
                ),
                Some(b"options") => ensure!(
                    settings.next() == Some(b"-c timezone=UTC".as_slice()),
                    "Unsupported PostgreSQL startup options"
                ),
                Some(
                    b"DateStyle"
                    | b"TimeZone"
                    | b"client_encoding"
                    | b"extra_float_digits"
                    | b"application_name",
                ) => ensure!(
                    settings.next().is_some(),
                    "Invalid PostgreSQL startup settings"
                ),
                _ => anyhow::bail!("Unsupported PostgreSQL startup setting"),
            }
        }
        let mut packet = length.to_be_bytes().to_vec();
        packet.extend(bytes);
        return Ok(packet);
    }
    anyhow::bail!("Invalid PostgreSQL negotiation")
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    async fn startup(protocol: u32, parameters: &[u8]) -> anyhow::Result<Vec<u8>> {
        let (mut client, mut proxy) = tokio::io::duplex(256);
        client.write_u32(8 + parameters.len() as u32).await?;
        client.write_u32(protocol).await?;
        client.write_all(parameters).await?;
        application_startup(&mut proxy).await
    }

    #[tokio::test]
    async fn accepts_sqlx_utc_options_and_refuses_client_cancellation_or_commit_overrides() {
        let v3 = 196608;
        assert!(
            startup(v3, b"user\0ferry\0options\0-c timezone=UTC\0\0")
                .await
                .is_ok()
        );
        assert!(
            startup(v3, b"user\0ferry\0options\0-c synchronous_commit=off\0\0")
                .await
                .is_err()
        );
        assert!(
            startup(v3, b"user\0ferry\0statement_timeout\x0050\0\0")
                .await
                .is_err()
        );
        assert!(
            startup(v3, b"user\0ferry\0synchronous_commit\0local\0\0")
                .await
                .is_err()
        );
        assert!(startup(80877102, &[0; 8]).await.is_err());
    }
}

/// Where this host's server finds the database.
#[derive(Clone)]
pub(super) enum Source {
    Routed(Gate, Arc<Peers>),
    #[cfg(target_os = "linux")]
    Admin(Gate, Arc<Peers>),
    #[cfg(target_os = "linux")]
    Maintenance(Gate, Arc<Peers>),
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct RouteRequest {
    pub generation: Option<String>,
    pub maintenance: bool,
}

impl Source {
    pub(super) async fn serve(
        &self,
        mut client: impl AsyncRead + AsyncWrite + Unpin,
    ) -> anyhow::Result<()> {
        let (gate, peers, maintenance) = match self {
            Self::Routed(gate, peers) => (gate, peers, false),
            #[cfg(target_os = "linux")]
            Self::Admin(gate, peers) => {
                let store = peers.store();
                ensure!(
                    store.is_primary(false),
                    "{}",
                    super::upgrade::message("upgradePrimaryLost")
                );
                return relay(client, gate.clone(), store, true).await;
            }
            #[cfg(target_os = "linux")]
            Self::Maintenance(gate, peers) => (gate, peers, true),
        };
        let store = peers.store();
        ready(store, maintenance)?;
        if store.is_primary(false) {
            return relay(client, gate.clone(), store, maintenance).await;
        }
        let mut route = store.route.subscribe();
        let generation = route.borrow_and_update().generation.clone();
        let request = RouteRequest {
            generation,
            maintenance,
        };
        let copying = async {
            let mut database = peers.dial(Purpose::Database).await?;
            super::join::write(&mut database, &request).await?;
            tokio::io::copy_bidirectional(&mut client, &mut database).await?;
            anyhow::Ok(())
        };
        tokio::select! {
            biased;
            _ = route.wait_for(|route| route.generation != request.generation) => Ok(()),
            result = copying => result,
        }
    }
}

pub(super) fn ready(store: &Store, maintenance: bool) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    if maintenance {
        return super::failover::route::ready_admin(store);
    } else {
        ensure!(
            !super::upgrade::sql_closed(&store.dir),
            "{}",
            super::upgrade::message("upgradeBusy")
        );
    }
    super::failover::route::ready(store)
}

/// Listens where the server's container has its database socket. A file
/// rather than a port: no other container and no firewall comes in between.
#[cfg(unix)]
pub(super) fn listen(directory: &std::path::Path, source: Source) -> anyhow::Result<()> {
    let listener = bind_socket(directory, SOCKET).context("无法创建数据库套接字")?;
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((client, _)) => {
                    let source = source.clone();
                    tokio::spawn(async move {
                        if let Err(error) = source.serve(client).await {
                            tracing::debug!(%error, "数据库连接结束");
                        }
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "数据库套接字出错");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
    Ok(())
}

#[cfg(unix)]
pub(super) fn bind_socket(
    directory: &std::path::Path,
    name: &str,
) -> anyhow::Result<tokio::net::UnixListener> {
    bind_socket_for(directory, name, super::node::FERRY_USER)
}

#[cfg(unix)]
pub(super) fn bind_socket_for(
    directory: &std::path::Path,
    name: &str,
    group: u32,
) -> anyhow::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::{PermissionsExt, chown};
    let own = |path: &std::path::Path, mode| -> anyhow::Result<()> {
        chown(path, Some(0), Some(group))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        Ok(())
    };
    own(directory, 0o750)?;
    let path = directory.join(name);
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    own(&path, 0o660)?;
    Ok(listener)
}
