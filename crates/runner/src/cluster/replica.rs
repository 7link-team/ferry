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
    node::Store,
};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::{
    File, Mount, Ready, Role, Secret,
    members::{Member, MemberRole, Members},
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

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Copies {
    installed: Option<Copy>,
    staging: Option<Copy>,
    #[serde(default)]
    retiring: Option<Copy>,
    grants: std::collections::BTreeMap<String, primary::Grant>,
}

#[cfg(test)]
impl Copies {
    pub(super) fn recorded_volume(&self, volume: &str, backup: bool) -> bool {
        [self.installed.as_ref(), self.staging.as_ref()]
            .into_iter()
            .flatten()
            .any(|copy| copy.volume == volume && (backup || copy.verified))
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Copy {
    id: String,
    volume: String,
    system: String,
    verified: bool,
}

impl Copy {
    fn new(system: String) -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        Self {
            volume: format!("ferry-cluster-replica-{id}"),
            id,
            system,
            verified: false,
        }
    }

    fn role(&self, password: &Secret, backup: bool) -> Role {
        let name = login(&self.id);
        let conn = format!(
            "host={SOCKET_DIR} port=5432 user={name} application_name={name} passfile={PASSFILE} sslmode=disable gssencmode=disable"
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

    fn role_name(&self, backup: bool) -> String {
        let purpose = if backup { "copy" } else { "replica" };
        format!("{purpose}-{}", self.id)
    }
}

fn login(id: &str) -> String {
    format!("r_{id}")
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::try_parse(id).is_ok_and(|uuid| uuid.simple().to_string() == id)
}

fn chosen(members: &Members) -> Vec<&Member> {
    if members.active.len() < 3
        || !members
            .active
            .iter()
            .any(|m| m.role == MemberRole::Database)
    {
        return vec![];
    }
    let mut candidates: Vec<_> = members
        .active
        .iter()
        .filter_map(|member| {
            if member.role == MemberRole::Database {
                return None;
            }
            Some((member.id.parse::<u64>().ok()?, member))
        })
        .collect();
    candidates.sort_unstable_by_key(|(number, _)| *number);
    candidates
        .into_iter()
        .take(2)
        .map(|(_, member)| member)
        .collect()
}

#[derive(Clone)]
struct Report {
    progress: Progress,
    lag_bytes: Option<u64>,
    lag_seconds: Option<f64>,
}

impl Report {
    fn progress(progress: Progress) -> Self {
        Self {
            progress,
            lag_bytes: None,
            lag_seconds: None,
        }
    }

    fn from_info(info: Info) -> Self {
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
            progress,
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
    status: watch::Sender<Vec<Status>>,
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

async fn send_reports(
    store: Arc<Store>,
    peers: Arc<Peers>,
    mut report: watch::Receiver<Report>,
    statuses: watch::Sender<Vec<Status>>,
) {
    loop {
        let node = store.get();
        let picked = chosen(&node.members);
        let own = report.borrow_and_update().clone();
        if !node.removed && picked.iter().any(|m| m.id == node.id) {
            let update = Request::Report {
                progress: own.progress.clone(),
                lag_bytes: own.lag_bytes,
                lag_seconds: own.lag_seconds,
            };
            match request(&peers, update).await {
                Ok(Reply::Status(status)) => {
                    statuses.send_replace(status);
                }
                _ => {
                    statuses.send_replace(
                        picked
                            .iter()
                            .filter(|m| m.id == node.id)
                            .map(|m| own.status(m))
                            .collect(),
                    );
                }
            }
        } else {
            statuses.send_replace(vec![]);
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
        if node.removed || !chosen(&node.members).iter().any(|m| m.id == node.id) {
            continue;
        }
        let peers = peers.clone();
        tokio::spawn(async move {
            let connecting = async {
                let (startup, role) = wire::startup(&mut local).await?;
                let id = role.strip_prefix("r_").context("未知的副本角色")?;
                ensure!(valid_id(id), "未知的副本角色");
                let copies = node.replicas;
                ensure!(
                    [copies.installed, copies.staging]
                        .iter()
                        .flatten()
                        .any(|c| c.id == id),
                    "本机没有该副本"
                );
                let mut remote = peers.dial(Purpose::Replica).await?;
                join::write(&mut remote, &Request::Stream { id: id.into() }).await?;
                ensure!(
                    matches!(join::read(&mut remote).await?, Reply::Streaming),
                    "主库未开放复制"
                );
                wire::send_startup(&mut remote, &startup).await?;
                anyhow::Ok(remote)
            };
            if let Ok(Ok(mut remote)) = tokio::time::timeout(CONTROL, connecting).await {
                let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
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
            tokio::time::sleep(delay).await;
        }
    }

    async fn step(&self) -> anyhow::Result<()> {
        let node = self.store.get();
        let cluster = &node.cluster_id;
        if !self.eligible() {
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
            self.remove_copy(cluster, &copy).await?;
            self.store.update(|n| n.replicas.retiring = None)?;
        }
        if let Some(copy) = node.replicas.staging {
            if copy.verified
                && let Some(info) = self.resume(cluster, &copy).await?
            {
                if info.streaming {
                    self.store.update(|n| {
                        n.replicas.retiring = n.replicas.installed.take();
                        n.replicas.installed = n.replicas.staging.take();
                    })?;
                }
                self.report.send_replace(Report::from_info(info));
            } else {
                self.discard(cluster, &copy).await?;
            }
            return Ok(());
        }
        if let Some(copy) = node.replicas.installed {
            if let Some(info) = self.resume(cluster, &copy).await? {
                self.report.send_replace(Report::from_info(info));
                return Ok(());
            }
            self.remove_container(cluster, &copy, false).await?;
        }
        self.copy(cluster).await
    }

    fn eligible(&self) -> bool {
        let node = self.store.get();
        !node.removed
            && !self.remote.removed()
            && chosen(&node.members).iter().any(|m| m.id == node.id)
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
        let copy = Copy::new(info.system);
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
