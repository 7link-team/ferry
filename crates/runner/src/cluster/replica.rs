//! Asynchronous copies of the current database. They never open a SQL gate.

mod primary;
mod wire;

pub(super) use primary::Primary;

use super::{
    channel::{Peers, Purpose},
    container::{self, Spec},
    database,
    host::Host,
    join,
    members::chosen,
    node::Store,
};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::{
    File, Mount, Ready, Role, Secret,
    members::Member,
    replica::{Primary as Info, Progress, Reply, Request, Status},
};
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{net::UnixListener, sync::watch};

const MIB: u64 = 1024 * 1024;
const RESERVE: u64 = 256 * MIB;
const POSTGRES: u32 = 999;
const PGDATA: &str = "/var/lib/postgresql/data";
const SOCKET_DIR: &str = "/run/ferry-replica";
const PASSFILE: &str = "/run/ferry-replica.pgpass";
const EVERY: Duration = Duration::from_secs(2);
const CONTROL: Duration = Duration::from_secs(15);

fn picked(store: &Store) -> Vec<Member> {
    let node = store.get();
    let record = store.record();
    if !record.requires_lease() {
        return chosen(&node.members).into_iter().cloned().collect();
    }
    let Some(primary) = record.replication_source() else {
        return vec![];
    };
    let voters = &store.route.borrow().voters;
    let retirement = record.retiring.as_ref();
    let mut members: Vec<_> = node
        .members
        .active
        .into_iter()
        .filter_map(|member| {
            let id = member.id.parse::<u64>().ok()?;
            let listed = record.listed.contains_key(&id);
            if id == primary.member_id
                || (!listed && retirement.is_some_and(|retiring| retiring.member_id == id))
                || (!record.protected && !voters.contains(&member.id))
            {
                return None;
            }
            let priority =
                if listed || retirement.is_some_and(|retiring| retiring.replacement == Some(id)) {
                    0
                } else if voters.contains(&member.id) {
                    1
                } else {
                    2
                };
            Some((priority, id, member))
        })
        .collect();
    members.sort_by_key(|(priority, id, _)| (*priority, *id));
    members
        .into_iter()
        .take(3)
        .map(|(_, _, member)| member)
        .collect()
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Copies {
    installed: Option<Copy>,
    staging: Option<Copy>,
    #[serde(default)]
    retiring: Option<Copy>,
    grants: std::collections::BTreeMap<String, primary::Grant>,
    #[serde(default)]
    pub(super) refused_through: u64,
}

impl Copies {
    pub(super) fn clear_grants(&mut self) {
        self.grants.clear();
    }

    pub(super) fn find(&self, id: &str) -> Option<&Copy> {
        [&self.installed, &self.staging, &self.retiring]
            .into_iter()
            .flatten()
            .find(|copy| copy.verified && copy.id == id)
    }

    fn save_flush(&mut self, id: &str, epoch: u64, flushed: u64) {
        for copy in [&mut self.installed, &mut self.staging]
            .into_iter()
            .flatten()
        {
            if copy.id == id && copy.epoch == epoch {
                copy.flushed = copy.flushed.max(flushed);
            }
        }
    }

    pub(super) fn local_verified(&self) -> impl Iterator<Item = &Copy> {
        [&self.installed, &self.staging, &self.retiring]
            .into_iter()
            .flatten()
            .filter(|copy| copy.verified)
    }
}

impl Copies {
    pub(super) fn disk_container(&self) -> Option<String> {
        self.staging
            .as_ref()
            .map(|copy| container::name(&copy.role_name(true)))
            .or_else(|| {
                self.installed
                    .as_ref()
                    .map(|copy| container::name(&copy.role_name(false)))
            })
    }
}

#[cfg(test)]
impl Copies {
    pub(super) fn test_standby(&mut self, system: &str) -> Copy {
        let mut copy = Copy::new(system.into());
        copy.verified = true;
        self.installed = Some(copy.clone());
        copy
    }

    pub(super) fn recorded_volume(&self, volume: &str, backup: bool) -> bool {
        [self.installed.as_ref(), self.staging.as_ref()]
            .into_iter()
            .flatten()
            .any(|copy| copy.volume == volume && (backup || copy.verified))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Copy {
    pub(super) id: String,
    pub(super) volume: String,
    pub(super) system: String,
    verified: bool,
    #[serde(default)]
    pub(super) epoch: u64,
    #[serde(default)]
    pub(super) lineage: Vec<super::failover::Fork>,
    #[serde(default)]
    pub(super) flushed: u64,
}

impl Copy {
    fn new(system: String) -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        Self {
            volume: format!("ferry-cluster-replica-{id}"),
            id,
            system,
            verified: false,
            epoch: 0,
            lineage: vec![],
            flushed: 0,
        }
    }

    fn role(&self, password: &Secret, backup: bool) -> Role {
        let name = login(&self.id);
        let application = if backup {
            format!("backup_{name}")
        } else {
            name.clone()
        };
        let conn = format!(
            "host={SOCKET_DIR} port=5432 user={name} application_name={application} passfile={PASSFILE} sslmode=disable gssencmode=disable"
        );
        let args: Vec<String> = if backup {
            let backup = r#"chmod 0700 "$PGDATA"
chown postgres:postgres "$PGDATA"
gosu postgres pg_basebackup --pgdata="$PGDATA" --format=plain --wal-method=stream --slot="$1" --dbname="$2" --no-estimate-size --label=ferry --no-password
gosu postgres pg_verifybackup "$PGDATA"
test "$(LC_ALL=C gosu postgres pg_controldata "$PGDATA" | sed -n 's/^Database system identifier: *//p')" = "$3"
gosu postgres touch "$PGDATA/standby.signal"
sync "$PGDATA/standby.signal" "$PGDATA""#;
            vec![
                "sh".into(),
                "-ceu".into(),
                backup.into(),
                "_".into(),
                name.clone(),
                conn,
                self.system.clone(),
            ]
        } else {
            let start = r#"test -s "$PGDATA/PG_VERSION"
test -f "$PGDATA/standby.signal"
exec gosu postgres postgres "$@""#;
            vec![
                "sh".into(),
                "-ceu".into(),
                start.into(),
                "_".into(),
                "-c".into(),
                "listen_addresses=".into(),
                "-c".into(),
                "hot_standby=on".into(),
                "-c".into(),
                "restart_after_crash=off".into(),
                "-c".into(),
                format!("primary_conninfo={conn}"),
                "-c".into(),
                format!("primary_slot_name={name}"),
            ]
        };
        Role {
            name: self.role_name(backup),
            image: database::IMAGE.into(),
            args,
            env: Default::default(),
            files: vec![File {
                path: PASSFILE.into(),
                content: Secret(format!("*:5432:*:{name}:{}\n", password.0)),
                user: POSTGRES,
                group: POSTGRES,
                mode: 0o600,
            }],
            ports: vec![],
            volumes: vec![Mount {
                volume: self.volume.clone(),
                path: PGDATA.into(),
            }],
            database_socket: Some(SOCKET_DIR.into()),
            seccomp: None,
            stop_grace_seconds: 10,
            ready: Ready::Process,
        }
    }

    pub(super) fn role_name(&self, backup: bool) -> String {
        let purpose = if backup { "copy" } else { "replica" };
        format!("{purpose}-{}", self.id)
    }
}

pub(super) fn login(id: &str) -> String {
    format!("r_{id}")
}

pub(super) fn valid_id(id: &str) -> bool {
    uuid::Uuid::try_parse(id).is_ok_and(|uuid| uuid.simple().to_string() == id)
}

#[derive(Clone)]
struct Report {
    epoch: Option<u64>,
    progress: Progress,
    streaming: bool,
    lag_bytes: Option<u64>,
    lag_seconds: Option<f64>,
}

impl Report {
    fn progress(progress: Progress) -> Self {
        Self {
            epoch: None,
            progress,
            streaming: false,
            lag_bytes: None,
            lag_seconds: None,
        }
    }

    fn from_info(info: Info, epoch: u64) -> Self {
        let progress = if info.catching_up {
            Progress::Behind
        } else if !info.streaming {
            stopped("未收到预写日志流")
        } else if info.lag_bytes.unwrap_or_default() > MIB
            || info.lag_seconds.unwrap_or_default() > 5.0
        {
            Progress::Behind
        } else {
            Progress::Streaming
        };
        Self {
            epoch: Some(epoch),
            progress,
            streaming: info.streaming,
            lag_bytes: info.lag_bytes,
            lag_seconds: info.lag_seconds,
        }
    }

    fn status(&self, member: &Member) -> Status {
        Status {
            member: member.id.clone(),
            host: member.name.clone(),
            progress: self.progress.clone(),
            lag_bytes: self.lag_bytes,
            lag_seconds: self.lag_seconds,
        }
    }
}

pub(super) fn follow(
    host: impl Host,
    store: Arc<Store>,
    peers: Arc<Peers>,
    sockets: &Path,
    status: watch::Sender<Snapshot>,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(sockets)?;
    let listener = database::bind_socket_for(sockets, ".s.PGSQL.5432", POSTGRES)?;
    let (report, reporting) = watch::channel(Report::progress(Progress::Preparing));
    tokio::spawn(send_reports(
        store.clone(),
        peers.clone(),
        reporting,
        status,
    ));
    tokio::spawn(listen(listener, store.clone(), peers.clone()));
    tokio::spawn(
        Follower {
            host,
            store,
            remote: peers,
            report,
        }
        .keep(),
    );
    Ok(())
}

async fn request(peers: &Peers, request: Request) -> anyhow::Result<Reply> {
    tokio::time::timeout(CONTROL, async {
        let mut stream = peers.dial(Purpose::Replica).await?;
        join::write(&mut stream, &request).await?;
        match join::read(&mut stream).await? {
            Reply::Refused(reason) => bail!("{reason}"),
            reply => Ok(reply),
        }
    })
    .await
    .context("主库副本管理请求超时")?
}

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub(super) epoch: Option<u64>,
    pub(super) copies: Vec<Status>,
}

async fn send_reports(
    store: Arc<Store>,
    peers: Arc<Peers>,
    mut report: watch::Receiver<Report>,
    statuses: watch::Sender<Snapshot>,
) {
    loop {
        let node = store.get();
        let picked = picked(&store);
        let own = report.borrow_and_update().clone();
        let epoch = store.record().epoch;
        if !node.removed && picked.iter().any(|m| m.id == node.id) {
            let update = Request::Report {
                epoch: own.epoch.unwrap_or(epoch),
                progress: own.progress.clone(),
                streaming: own.streaming,
                lag_bytes: own.lag_bytes,
                lag_seconds: own.lag_seconds,
            };
            match request(&peers, update).await {
                Ok(Reply::Status { epoch, copies }) => {
                    statuses.send_replace(Snapshot {
                        epoch: Some(epoch),
                        copies,
                    });
                }
                _ => {
                    statuses.send_replace(Snapshot {
                        epoch: None,
                        copies: picked
                            .iter()
                            .filter(|m| m.id == node.id)
                            .map(|m| own.status(m))
                            .collect(),
                    });
                }
            }
        } else if !store.is_primary(true) {
            statuses.send_replace(Snapshot::default());
        }
        tokio::select! {
            result = report.changed() => {
                if result.is_err() {
                    return;
                }
            }
            _ = tokio::time::sleep(EVERY) => {}
        }
    }
}

async fn listen(listener: UnixListener, store: Arc<Store>, peers: Arc<Peers>) {
    loop {
        let Ok((mut local, _)) = listener.accept().await else {
            tokio::time::sleep(EVERY).await;
            continue;
        };
        let node = store.get();
        if node.removed || !picked(&store).iter().any(|m| m.id == node.id) {
            continue;
        }
        let peers = peers.clone();
        let store = store.clone();
        tokio::spawn(async move {
            let mut decisions = store.decision.subscribe();
            let record = store.record();
            let epoch = record.epoch;
            let source = store.primary_id(true);
            let connecting = async {
                let (startup, role) = wire::startup(&mut local).await?;
                let id = role.strip_prefix("r_").context("未知的副本角色")?;
                ensure!(valid_id(id), "未知的副本角色");
                let copies = &node.replicas;
                let backup = startup
                    .split(|byte| *byte == 0)
                    .any(|field| field == format!("backup_{role}").as_bytes());
                ensure!(
                    !record.requires_lease() || epoch > copies.refused_through,
                    "Replication epoch refused"
                );
                ensure!(
                    [&copies.installed, &copies.staging]
                        .iter()
                        .filter_map(|copy| copy.as_ref())
                        .any(|c| c.id == id && (!record.requires_lease() || c.epoch == epoch)),
                    "本机没有该副本"
                );
                let mut remote = peers.dial(Purpose::Replica).await?;
                join::write(
                    &mut remote,
                    &Request::Stream {
                        id: id.into(),
                        epoch: own.epoch.unwrap_or(epoch),
                        backup,
                    },
                )
                .await?;
                ensure!(
                    matches!(join::read(&mut remote).await?, Reply::Streaming),
                    "主库未开放复制"
                );
                wire::send_startup(&mut remote, &startup).await?;
                anyhow::Ok((remote, id.to_owned(), backup))
            };
            if let Ok(Ok((remote, id, backup))) = tokio::time::timeout(CONTROL, connecting).await {
                let (mut input, mut output) = tokio::io::split(local);
                let (mut upstream, mut feedback) = tokio::io::split(remote);
                tokio::select! {
                    biased;
                    _ = async {
                        loop {
                            if store.primary_id(true) != source || store.record().epoch != epoch
                                || (store.record().protected && store.get().replicas.refused_through >= epoch) { break; }
                            tokio::select! {
                                _ = decisions.changed() => {},
                                _ = tokio::time::sleep(Duration::from_millis(100)) => {},
                            }
                        }
                    } => {},
                    _ = tokio::io::copy(&mut upstream, &mut output) => {}
                    _ = wire::feedback(&mut input, &mut feedback, |flushed| {
                        if !backup && store.get().replicas.find(&id)
                            .is_some_and(|copy| copy.epoch == epoch && copy.flushed < flushed)
                        {
                            store.update(|node| node.replicas.save_flush(&id, epoch, flushed))?;
                        }
                        anyhow::Ok(())
                    }) => {}
                }
            }
        });
    }
}

trait Remote: Send + Sync + 'static {
    fn ask(
        &self,
        message: Request,
    ) -> impl std::future::Future<Output = anyhow::Result<Reply>> + Send;
    fn removed(&self) -> bool;
}

impl Remote for Arc<Peers> {
    async fn ask(&self, message: Request) -> anyhow::Result<Reply> {
        request(self, message).await
    }
    fn removed(&self) -> bool {
        Peers::removed(self)
    }
}

struct Follower<H, R> {
    host: H,
    store: Arc<Store>,
    remote: R,
    report: watch::Sender<Report>,
}

impl<H: Host, R: Remote> Follower<H, R> {
    async fn keep(self) {
        let mut delay = EVERY;
        loop {
            let serial = super::upgrade::mutation(&self.store.dir);
            if serial.is_err()
                || (super::upgrade::replicas_frozen(&self.store.dir)
                    && !self.follows_selected_copy())
            {
                tokio::time::sleep(EVERY).await;
                continue;
            }
            match self.step().await {
                Ok(()) => delay = EVERY,
                Err(error) => {
                    self.report
                        .send_replace(Report::progress(stopped(error.to_string())));
                    let node = self.store.get();
                    if let Some(copy) = node.replicas.staging.filter(|c| !c.verified) {
                        let _ = self.discard(&node.cluster_id, &copy).await;
                    }
                    delay = (delay * 2).min(Duration::from_secs(30));
                }
            }
            drop(serial);
            tokio::time::sleep(delay).await;
        }
    }

    fn follows_selected_copy(&self) -> bool {
        let node = self.store.get();
        node.replicas.installed.is_some_and(|copy| {
            node.id
                .parse()
                .is_ok_and(|member| self.store.record().can_reuse_copy(member, &copy.id))
        })
    }

    async fn step(&self) -> anyhow::Result<()> {
        let node = self.store.get();
        let cluster = &node.cluster_id;
        let record = self.store.record();
        let listed = record
            .listed
            .get(&node.id.parse::<u64>().unwrap_or_default());
        if record.requires_lease()
            && (self.store.is_primary(true) || record.replication_source().is_none())
        {
            return Ok(());
        }
        if !self.eligible() {
            if record.requires_lease() && !record.protected {
                return Ok(());
            }
            let copies = [
                node.replicas.staging,
                node.replicas.installed,
                node.replicas.retiring,
            ];
            if copies.iter().all(Option::is_none) {
                return Ok(());
            }
            for copy in copies.into_iter().flatten() {
                self.remove_copy(cluster, &copy).await?;
            }
            self.store.update(|n| n.replicas = Copies::default())?;
            return Ok(());
        }
        if let Some(copy) = node.replicas.retiring {
            if (!record.requires_lease() || record.protected)
                && listed.is_none_or(|listed| listed.replica_id != copy.id)
            {
                self.remove_copy(cluster, &copy).await?;
                self.store.update(|n| n.replicas.retiring = None)?;
            }
        }
        if let Some(copy) = node.replicas.staging {
            if copy.verified
                && let Some(info) = self.resume(cluster, &copy).await?
            {
                if info.streaming {
                    if !record.protected
                        || record.active_copy().is_some_and(|_| {
                            listed.is_none_or(|listed| listed.replica_id == copy.id)
                        })
                    {
                        self.store.update(|n| {
                            n.replicas.retiring = n.replicas.installed.take();
                            n.replicas.installed = n.replicas.staging.take();
                        })?;
                    }
                }
                self.report
                    .send_replace(Report::from_info(info, copy.epoch));
            } else {
                self.discard(cluster, &copy).await?;
            }
            return Ok(());
        }
        if let Some(mut copy) = node.replicas.installed {
            if record.protected
                && copy.epoch != record.epoch
                && self.follow_compatible(cluster, &mut copy, &record).await?
            {
                return Ok(());
            }
            if record.protected
                && record.epoch == 1
                && copy.epoch == 0
                && listed.is_some_and(|listed| listed.replica_id == copy.id)
            {
                copy.epoch = 1;
                self.store
                    .update(|node| node.replicas.installed = Some(copy.clone()))?;
            }
            if let Some(info) = self.resume(cluster, &copy).await? {
                self.report
                    .send_replace(Report::from_info(info, copy.epoch));
                return Ok(());
            }
            if node.database_volume() != copy.volume {
                self.remove_container(cluster, &copy, false).await?;
            }
        }
        self.copy(cluster).await
    }

    async fn follow_compatible(
        &self,
        cluster: &str,
        copy: &mut Copy,
        record: &super::failover::Record,
    ) -> anyhow::Result<bool> {
        let node = self.store.get();
        if node.database_volume() == copy.volume
            || !node
                .id
                .parse()
                .is_ok_and(|id| record.can_reuse_copy(id, &copy.id))
        {
            return Ok(false);
        }
        let password = match self
            .remote
            .ask(Request::Prepare {
                id: copy.id.clone(),
            })
            .await?
        {
            Reply::Prepared(password) => password,
            _ => bail!("主库未分配复制凭据"),
        };
        self.remove_container(cluster, copy, false).await?;
        copy.epoch = record.epoch;
        copy.lineage = record.replication_lineage();
        self.store.update(|node| {
            node.replicas.refused_through = node.replicas.refused_through.max(record.epoch - 1);
            node.replicas.installed = Some(copy.clone());
        })?;
        self.start(cluster, copy, &password).await?;
        let streaming = tokio::time::timeout(CONTROL, async {
            loop {
                let info = self.inspect(Some(copy.id.clone())).await?;
                if info.streaming {
                    return anyhow::Ok(info);
                }
                tokio::time::sleep(EVERY).await;
            }
        })
        .await;
        if let Ok(Ok(info)) = streaming {
            self.report
                .send_replace(Report::from_info(info, copy.epoch));
            return Ok(true);
        }
        self.remove_container(cluster, copy, false).await?;
        Ok(false)
    }

    fn eligible(&self) -> bool {
        let node = self.store.get();
        !node.removed
            && !self.remote.removed()
            && picked(&self.store).iter().any(|m| m.id == node.id)
    }

    async fn inspect(&self, id: Option<String>) -> anyhow::Result<Info> {
        match self.remote.ask(Request::Inspect { id }).await? {
            Reply::Info(info) => Ok(info),
            _ => bail!("主库的复制信息无法识别"),
        }
    }

    async fn copy(&self, cluster: &str) -> anyhow::Result<()> {
        self.report
            .send_replace(Report::progress(Progress::Preparing));
        let info = self.inspect(None).await?;
        self.host.pull(database::IMAGE).await?;
        check_space(self.host.disk_free(None).await?, info.bytes)?;
        let record = self.store.record();
        let mut copy = Copy::new(info.system);
        copy.epoch = record.epoch;
        copy.lineage = record.replication_lineage();
        self.store
            .update(|n| n.replicas.staging = Some(copy.clone()))?;
        let password = match self
            .remote
            .ask(Request::Prepare {
                id: copy.id.clone(),
            })
            .await?
        {
            Reply::Prepared(password) => password,
            _ => bail!("未收到副本连接凭据"),
        };
        self.report
            .send_replace(Report::progress(Progress::Copying));
        ensure!(
            self.host.volume(&copy.volume).await?.is_none(),
            "副本数据卷已存在"
        );
        self.host.create_volume(&copy.volume, cluster).await?;
        ensure!(
            self.check_volume(cluster, &copy).await?,
            "副本数据卷未能创建"
        );
        let role = copy.role(&password, true);
        let spec = Self::spec(cluster, &role);
        self.host.write_files(&spec).await?;
        self.host.create(&spec).await?;
        let name = container::name(&role.name);
        let result = self.host.backup(&name);
        tokio::pin!(result);
        loop {
            tokio::select! {
                result = &mut result => { result?; break; }
                _ = tokio::time::sleep(EVERY) => ensure!(self.eligible(), "本机已不再负责备用副本"),
            }
        }
        self.store.update(|n| {
            n.replicas
                .staging
                .as_mut()
                .expect("copy attempt is recorded")
                .verified = true;
        })?;
        self.remove_container(cluster, &copy, true).await?;
        self.start(cluster, &copy, &password).await
    }

    async fn resume(&self, cluster: &str, copy: &Copy) -> anyhow::Result<Option<Info>> {
        let record = self.store.record();
        if record.requires_lease() && copy.epoch != record.epoch {
            return Ok(None);
        }
        if !self.check_volume(cluster, copy).await? {
            return Ok(None);
        }
        let info = self.inspect(Some(copy.id.clone())).await?;
        if info.system != copy.system || !info.usable_slot {
            return Ok(None);
        }
        self.remove_container(cluster, copy, true).await?;
        let name = container::name(&copy.role_name(false));
        if self
            .container(cluster, &name)
            .await?
            .is_some_and(|c| c.running)
        {
            if self.host.replica_system(&name).await? != copy.system {
                return Ok(None);
            }
        } else {
            let password = match self
                .remote
                .ask(Request::Prepare {
                    id: copy.id.clone(),
                })
                .await?
            {
                Reply::Prepared(password) => password,
                _ => bail!("未收到副本连接凭据"),
            };
            self.start(cluster, copy, &password).await?;
        }
        Ok(Some(info))
    }

    fn spec<'a>(cluster: &'a str, role: &'a Role) -> Spec<'a> {
        Spec {
            cluster_id: cluster,
            role,
            generation: 1,
            database: false,
            isolated: true,
        }
    }

    async fn start(&self, cluster: &str, copy: &Copy, password: &Secret) -> anyhow::Result<()> {
        let role = copy.role(password, false);
        let name = container::name(&role.name);
        let found = self.container(cluster, &name).await?;
        if found.is_none() {
            self.host.pull(database::IMAGE).await?;
            let spec = Self::spec(cluster, &role);
            self.host.write_files(&spec).await?;
            self.host.create(&spec).await?;
        }
        if !found.is_some_and(|c| c.running) {
            self.host.start(&name).await?;
        }
        Ok(())
    }

    async fn container(
        &self,
        cluster: &str,
        name: &str,
    ) -> anyhow::Result<Option<super::host::Container>> {
        let found = self.host.container(name).await?;
        ensure!(
            found.as_ref().is_none_or(|c| c.cluster_id.as_deref() == Some(cluster) && c.generation == Some(1)),
            "容器 {name} 不属于本集群的副本"
        );
        Ok(found)
    }

    async fn check_volume(&self, cluster: &str, copy: &Copy) -> anyhow::Result<bool> {
        ensure!(
            valid_id(&copy.id) && copy.volume == format!("ferry-cluster-replica-{}", copy.id),
            "已记录的副本数据卷标识无效"
        );
        match self.host.volume(&copy.volume).await? {
            None => Ok(false),
            Some(owner) => {
                ensure!(
                    owner.as_deref() == Some(cluster),
                    "数据卷 {} 不属于本集群",
                    copy.volume
                );
                Ok(true)
            }
        }
    }

    async fn remove_container(
        &self,
        cluster: &str,
        copy: &Copy,
        backup: bool,
    ) -> anyhow::Result<()> {
        let name = container::name(&copy.role_name(backup));
        if let Some(found) = self.container(cluster, &name).await? {
            if found.running && !backup {
                self.host.stop(&name).await?;
            }
            self.host.remove(&name).await?;
        }
        Ok(())
    }

    async fn remove_copy(&self, cluster: &str, copy: &Copy) -> anyhow::Result<()> {
        let node = self.store.get();
        ensure!(
            !self
                .store
                .record()
                .listed
                .values()
                .any(|listed| listed.replica_id == copy.id),
            "The listed database copy must be retained"
        );
        if node.database_volume() == copy.volume {
            return Ok(());
        }
        self.remove_container(cluster, copy, true).await?;
        self.remove_container(cluster, copy, false).await?;
        if self.check_volume(cluster, copy).await? {
            self.host.remove_volume(&copy.volume).await?;
        }
        let node = self.store.get();
        let keep = [node.replicas.installed, node.replicas.staging]
            .into_iter()
            .flatten()
            .filter(|c| c.id != copy.id)
            .flat_map(|c| {
                [
                    container::files_name(&c.role_name(false), 1),
                    container::files_name(&c.role_name(true), 1),
                ]
            })
            .collect();
        self.host.forget_files(&keep).await
    }

    async fn discard(&self, cluster: &str, copy: &Copy) -> anyhow::Result<()> {
        self.remove_copy(cluster, copy).await?;
        if self.eligible() {
            ensure!(
                matches!(
                    self.remote
                        .ask(Request::Discard {
                            id: copy.id.clone()
                        })
                        .await?,
                    Reply::Discarded
                ),
                "主库尚未释放未完成副本的槽"
            );
        }
        self.store.update(|n| n.replicas.staging = None)
    }
}

fn stopped(reason: impl Into<String>) -> Progress {
    Progress::Stopped {
        reason: reason.into(),
    }
}

fn check_space(free: u64, bytes: u64) -> anyhow::Result<()> {
    let needed = bytes.saturating_add(RESERVE);
    ensure!(
        free >= needed,
        "磁盘空间不足：需要 {needed} 字节，可用 {free} 字节"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
