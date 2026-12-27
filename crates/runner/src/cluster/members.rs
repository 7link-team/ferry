//! Keeps this host's place in the cluster: says that it is there and what it
//! can reach, stores the list of members it gets back, and has its
//! certificate renewed long before it ends.

use super::{
    channel::Peers,
    entry::{Failed, Upstream},
    node::{Health, Node, Store},
};
use anyhow::Context;
use ferry_protocol::cluster::{
    Secret,
    members::{
        ClockSample, Identity, Issued, Member, MemberRole, Members, Register, Renew, Sync, Synced,
    },
};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

/// A third of a certificate's life: enough for a host that was away for
/// months, and for a server that refuses for weeks.
const RENEW_BEFORE_MS: i64 = 120 * 24 * 3_600_000;
const CHECK_EVERY: Duration = Duration::from_secs(30);

/// The copies of the database as their primary sees them.
#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub(super) epoch: Option<u64>,
    pub(super) copies: Vec<ferry_protocol::cluster::replica::Status>,
}

pub(super) fn chosen(members: &Members) -> Vec<&Member> {
    let placement = &members.replicas;
    placement
        .assigned
        .iter()
        .chain(
            placement
                .replacing
                .iter()
                .map(|replacement| &replacement.new),
        )
        .filter_map(|id| {
            members
                .active
                .iter()
                .find(|m| m.id == *id && m.role == MemberRole::Server)
        })
        .collect()
}

pub(super) fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}

fn due(valid_until: i64, now: i64) -> bool {
    valid_until - now < RENEW_BEFORE_MS
}

/// Never ends. `second` is shorter in tests.
pub(super) async fn keep(
    store: Arc<Store>,
    server: Arc<Upstream>,
    peers: Arc<Peers>,
    health: watch::Sender<Health>,
    second: Duration,
    #[cfg(target_os = "linux")] replicas: watch::Receiver<Snapshot>,
    failover: watch::Receiver<super::failover::Status>,
) {
    loop {
        #[cfg(target_os = "linux")]
        let copies = Some(replicas.borrow().clone());
        #[cfg(not(target_os = "linux"))]
        let copies = None;
        let mut status = failover.borrow().clone();
        if let Some(maintenance) = &mut status.record.maintenance {
            maintenance.checkpoint = None;
        }
        let switching = serde_json::to_value(&status).ok();
        match step(&store, &server, &peers, copies, switching).await {
            Ok(true) => {
                health.send_if_modified(|health| {
                    let changed = *health != Health::Ready;
                    *health = Health::Ready;
                    changed
                });
            }
            Ok(false) => {
                tracing::error!("此主机已被移出集群");
                health.send_replace(Health::Refused("此主机已被移出集群".into()));
                return;
            }
            Err(error) => {
                let old = error
                    .downcast_ref::<Failed>()
                    .is_some_and(|f| f.status == 404);
                health.send_replace(if old {
                    let text =
                        "服务端镜像不支持集群成员，请用 cluster start --image 换用本版本的镜像";
                    Health::Refused(text.into())
                } else {
                    Health::Waiting(format!("{error:#}"))
                });
                tokio::time::sleep(3 * second).await;
            }
        }
    }
}

/// One report and its answer. `false` once this host is no member any more.
async fn step(
    store: &Store,
    server: &Upstream,
    peers: &Peers,
    replicas: Option<Snapshot>,
    failover: Option<serde_json::Value>,
) -> anyhow::Result<bool> {
    let node = store.get();
    if node.removed {
        return Ok(false);
    }
    if peers.removed() {
        store.update_share(None, tokio::time::Instant::now());
        store.update(|node| node.removed = true)?;
        return Ok(false);
    }
    if node.id.is_empty() {
        register(store, server, &node).await?;
        return Ok(true);
    }
    let recovering = node.address_recovery.is_some();
    let started = tokio::time::Instant::now();
    let signing_clock = match server.call::<_, ClockSample>("/clock", &()).await {
        Ok(sample) => {
            let received = tokio::time::Instant::now();
            store.set_clock(super::health::Clock::sample(
                sample.reference_ms,
                started,
                received,
            ));
            Some(super::health::Clock::sample(
                sample.server_ms,
                started,
                received,
            ))
        }
        Err(error)
            if error
                .downcast_ref::<Failed>()
                .is_some_and(|f| f.status == 404) =>
        {
            None
        }
        Err(error) => return Err(error),
    };
    let wall = now();
    let report = Sync {
        id: node.id.clone(),
        paths: peers.paths().borrow().clone(),
        replica_epoch: replicas.as_ref().and_then(|report| report.epoch),
        replicas: replicas.map(|report| report.copies),
        #[cfg(target_os = "linux")]
        upgrade: super::upgrade::summary(store.directory()),
        #[cfg(not(target_os = "linux"))]
        upgrade: None,
        failover,
        telemetry: Some(store.machine_telemetry()),
        #[cfg(target_os = "linux")]
        backup: super::backup::member_status(store),
        #[cfg(not(target_os = "linux"))]
        backup: None,
        clock: Some(wall),
        clock_offset_ms: store.clock().map(|clock| wall.saturating_sub(clock.now())),
        disks: store.disks.borrow().clone(),
        // Report the current clock first, but keep the recovered routes until
        // the server confirms it has installed the address map.
        version: if recovering { 0 } else { node.members.version },
    };
    let sent = tokio::time::Instant::now();
    let server_time = signing_clock.map_or(wall, |clock| clock.now());
    match server
        .call_as_at(&node, "/sync", &report, server_time)
        .await?
    {
        Synced::Members(members) => {
            if recovering {
                super::addresses::publish_recovery(store, server).await?;
                return Ok(true);
            }
            let host = members
                .active
                .iter()
                .find(|member| member.id == node.id)
                .and_then(|member| member.host_id.clone());
            store.refresh_share(&node, host, sent);
            store.update_members(members)?;
        }
        // The host with the database cannot be removed; it is unknown to a
        // database that was restored from before it had registered.
        Synced::Removed if node.role == MemberRole::Database && !store.record().protected => {
            store.update_share(None, sent);
            store.update(|node| node.id.clear())?;
        }
        Synced::Removed => {
            store.update_share(None, sent);
            store.update(|node| node.removed = true)?;
            return Ok(false);
        }
    }
    if node.address_change.is_none()
        && due(node.certificates.valid_until, wall)
        && store.clock().is_none_or(|clock| clock.within_limit(wall))
        && let Err(error) = renew(store, server).await
    {
        tracing::warn!(error = %format!("{error:#}"), "证书未能续期，稍后重试");
    }
    Ok(true)
}

async fn register(store: &Store, server: &Upstream, node: &Node) -> anyhow::Result<()> {
    let own = &node.certificates;
    let Some(ca_key) = own.ca_key.clone() else {
        anyhow::bail!("本机没有集群 CA 的私钥，无法登记集群");
    };
    let body = Register {
        cluster_id: node.cluster_id.clone(),
        ca: own.ca.clone(),
        ca_key: Secret(ca_key),
        node: node
            .arguments
            .applicant(own.public_key()?, &node.host_token),
    };
    let Identity { id, issued } = server.call("/register", &body).await?;
    store.try_update(|node| {
        node.certificates.accept(issued)?;
        node.id = id;
        Ok(())
    })?;
    tracing::info!("已登记为集群成员");
    Ok(())
}

/// Open connections go on; new ones use the new certificate.
pub(super) async fn renew(store: &Store, server: &Upstream) -> anyhow::Result<()> {
    let _lock = store
        .address_lock
        .try_lock()
        .context(super::i18n::text("clusterAddressPending"))?;
    anyhow::ensure!(
        store.clock().is_none_or(|clock| clock.within_limit(now())),
        "{}",
        super::i18n::text("clusterClockSkew")
    );
    let node = store.get();
    anyhow::ensure!(
        node.address_change.is_none() && node.address_recovery.is_none(),
        "{}",
        super::i18n::text("clusterAddressPending")
    );
    let body = Renew {
        id: node.id.clone(),
        public_key: node.certificates.public_key()?,
    };
    let issued: Issued = server.call_as(&node, "/renew", &body).await?;
    store.try_update(|node| node.certificates.accept(issued))?;
    tracing::info!("证书已续期");
    Ok(())
}

/// Tries every way to every member, at intervals and whenever the list
/// changes. A host without the database learns here whether it has one.
pub(super) async fn look_around(
    store: Arc<Store>,
    peers: Arc<Peers>,
    database: Option<watch::Sender<Health>>,
) {
    let mut members = store.members();
    loop {
        members.borrow_and_update();
        peers.check().await;
        if peers.removed() {
            // Its reports do not get through any more to be told by those.
            if let Err(error) = store.update(|node| node.removed = true) {
                tracing::warn!(%error, "无法保存移出状态");
            }
            return;
        }
        if let Some(health) = &database
            && !store.record().protected
        {
            let next = reach_database(&store, &peers);
            health.send_if_modified(|health| std::mem::replace(health, next.clone()) != next);
        }
        let settled = database
            .as_ref()
            .is_none_or(|h| *h.borrow() == Health::Ready);
        // Another member may not have heard of this host yet.
        let pause = if settled {
            CHECK_EVERY
        } else {
            Duration::from_secs(2)
        };
        tokio::select! {
            _ = members.changed() => {
                let known = members.borrow().version;
                tracing::debug!(known, "成员名单有变化");
            }
            () = tokio::time::sleep(pause) => {}
        }
    }
}

fn reach_database(store: &Store, peers: &Peers) -> Health {
    let members = store.members().borrow().clone();
    let has = members
        .active
        .iter()
        .find(|m| m.role == MemberRole::Database);
    let Some(member) = has else {
        return Health::Waiting("没有已知的数据库主机".into());
    };
    let paths = peers.paths().borrow().clone();
    let mut ways = paths.iter().filter(|path| path.to == member.id);
    if ways.clone().any(|path| path.error.is_none()) {
        return Health::Ready;
    }
    let reason = ways.find_map(|path| path.error.clone()).unwrap_or_default();
    Health::Waiting(format!("无法连接数据库主机 {}：{reason}", member.name))
}

#[cfg(test)]
pub(super) mod tests;
