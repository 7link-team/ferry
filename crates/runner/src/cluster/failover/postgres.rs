use super::{
    AUTOMATIC_SWITCH, Command, CopyId, MaintenanceFence, Network, Phase, Position, Promotion,
    Record, Reply, Request, Status, confirmed,
    route::{self, Route},
    state::{Barrier, Progress, Report},
    submit,
};
use crate::cluster::{
    channel::Peers,
    container,
    database::{self, Database},
    executor::Halt,
    host::{Docker, Host, docker, inspect, postgres_sql},
    journal::Volume,
    node::{Health, Store},
    replica::{self, Primary},
    upgrade,
};
use anyhow::{Context, ensure};
use ferry_protocol::cluster::members::MemberRole;
use std::{collections::BTreeSet, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::watch;

const TICK: Duration = Duration::from_millis(100);
const RENEW: Duration = Duration::from_secs(2);
pub(super) const LEASE: Duration = Duration::from_secs(10);
const QUERY: Duration = Duration::from_secs(5);
// An idle standby may report a replay-only advance on its periodic status update.
const PROTECTION_BARRIER_WAIT: Duration = Duration::from_secs(15);
const REPORT_WINDOW: Duration = Duration::from_secs(15);
const PRIMARY_LSN: &str = "SELECT pg_current_wal_flush_lsn();";
const DRAIN_CLIENTS: &str = "
    SELECT coalesce(bool_and(pg_terminate_backend(pid, 3000)), true)
    FROM pg_stat_activity WHERE usename = 'ferry' AND backend_type = 'client backend';
";
const PROBE_WRITE: &str = "
    SET synchronous_commit = on;
    SELECT CASE WHEN pg_try_advisory_xact_lock(4745522105441)
        THEN ARRAY[pg_create_restore_point('ferry-heartbeat')::text, pg_current_xact_id()::text] END;
";
const FILES_READY: &str = "
    SELECT NOT EXISTS (
        SELECT 1 FROM file_objects o WHERE o.state = 'ready' AND
          (SELECT count(DISTINCT c.node_id) FROM file_copies c
           JOIN cluster_nodes n ON n.id = c.node_id AND n.state = 'active'
           WHERE c.object_id = o.id AND c.state = 'durable') < 2
    );";

fn clock() -> anyhow::Result<Duration> {
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut value) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(Duration::new(
        value.tv_sec.try_into()?,
        value.tv_nsec.try_into()?,
    ))
}

pub(in crate::cluster) fn live_grant(store: &Store, epoch: u64) -> bool {
    store
        .database_authority
        .borrow()
        .is_some_and(|(granted_epoch, sent)| {
            granted_epoch == epoch && clock().is_ok_and(|now| before_deadline(sent, now))
        })
}

fn before_deadline(sent: Duration, now: Duration) -> bool {
    now.checked_sub(sent).is_some_and(|elapsed| elapsed < LEASE)
}

#[derive(Clone)]
struct Grant {
    status: Status,
    sent: Duration,
}

impl Grant {
    fn live_at(&self, now: Duration) -> bool {
        before_deadline(self.sent, now)
    }
}

fn automatic_due(enabled: bool, last_grant: Duration, now: Duration) -> bool {
    enabled
        && now
            .checked_sub(last_grant)
            .is_some_and(|elapsed| elapsed >= REPORT_WINDOW)
}

pub(super) async fn primary_available(store: &Store, epoch: u64) -> bool {
    if store.record().epoch != epoch || !store.is_primary(false) {
        return false;
    }
    if upgrade::database_held(&store.dir) {
        return true;
    }
    let name = container::name(database::ROLE);
    matches!(
        tokio::time::timeout(TICK * 10, postgres_sql(&name, "SELECT 1;")).await,
        Ok(Ok(_))
    )
}

pub(super) async fn wait_primary_lost(
    peers: &Arc<Peers>,
    primary: &CopyId,
    epoch: u64,
) -> anyhow::Result<()> {
    let network = Network::member(peers);
    let since = tokio::time::Instant::now();
    loop {
        let available = if peers.store().get().id.parse() == Ok(primary.member_id) {
            primary_available(peers.store(), epoch).await
        } else {
            matches!(
                network
                    .send(primary.member_id, Request::PrimaryAvailable { epoch })
                    .await,
                Ok(Reply::Reachable(true))
            )
        };
        ensure!(!available, "{}", upgrade::message("upgradeBusy"));
        if since.elapsed() >= LEASE {
            return Ok(());
        }
        tokio::time::sleep(RENEW).await;
    }
}

pub(in crate::cluster) async fn restore(
    store: &Arc<Store>,
    fence: MaintenanceFence,
    volumes: upgrade::Volumes,
) -> anyhow::Result<()> {
    let peers = Peers::new(store.clone());
    let dir = &store.dir;
    let _mutation = upgrade::wait_for_database_mutation(dir).await?;
    let node = store.get();
    let status = confirmed(&peers).await?;
    let record = &status.record;
    let restored = CopyId {
        member_id: node.id.parse()?,
        replica_id: volumes.database.clone(),
    };
    let held = record
        .maintenance
        .as_ref()
        .context(upgrade::message("upgradeStale"))?;
    ensure!(
        held.fence == fence
            && !held.writes_allowed
            && record.active_copy() == Some(&held.primary)
            && held.primary.member_id == restored.member_id
            && held.restored.as_ref().is_none_or(|copy| copy == &restored)
            && upgrade::sql_closed(dir),
        "{}",
        upgrade::message("upgradeStale")
    );
    if node.database_volume() == volumes.database && node.data_volume() == volumes.files {
        ensure!(
            held.restored.as_ref() == Some(&restored),
            "{}",
            upgrade::message("upgradeIdentity")
        );
    } else {
        let host = Docker::new(&dir.join("database"), &dir.join("sockets"))?;
        for volume in [&volumes.database, &volumes.files] {
            ensure!(
                host.volume(volume).await?.flatten().as_deref() == Some(&node.cluster_id),
                "{}",
                upgrade::message("upgradeIdentity")
            );
        }
        let name = container::name(database::ROLE);
        upgrade::hold_database(dir, true)?;
        store.database_authority.send_replace(None);
        if let Some(found) = inspect("container", &name).await? {
            let image = inspect("image", database::IMAGE)
                .await?
                .context(upgrade::message("upgradeIdentity"))?;
            ensure!(
                found["Config"]["Labels"][container::LABEL_CLUSTER].as_str()
                    == Some(&node.cluster_id)
                    && found["Image"] == image["Id"]
                    && found["Mounts"]
                        .as_array()
                        .is_some_and(|mounts| mounts.iter().any(|mount| {
                            mount["Name"].as_str() == Some(node.database_volume())
                                && mount["Destination"] == "/var/lib/postgresql/data"
                        })),
                "{}",
                upgrade::message("upgradeIdentity")
            );
            route::publish(
                store,
                &dir.join("sockets"),
                Route::from_status(&status, None),
            )?;
            host.fence(&name).await?;
            host.remove(&name).await?;
        }
        if held.restored.is_none() {
            submit(
                &peers,
                &status,
                Command::Restore {
                    epoch: record.epoch,
                    fence,
                    restored: restored.clone(),
                },
            )
            .await?;
        }
        let record = confirmed(&peers).await?.record;
        ensure!(
            record.active_copy() == Some(&restored),
            "{}",
            upgrade::message("upgradeStale")
        );
        store.update(|node| {
            node.protection_intent = true;
            node.protected_record = Some(record.clone());
            node.database = Some(Volume::Established);
            node.database_volume = Some(volumes.database);
            node.data_volume = Some(volumes.files);
            node.promotion = None;
            node.replicas.clear_grants();
        })?;
        store.decision.send_replace(record);
    }
    upgrade::hold_database(dir, false)?;
    drop(_mutation);
    store.protect_wake.notify_one();
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if route::ready_admin(store).is_ok() {
                return;
            }
            tokio::time::sleep(TICK).await;
        }
    })
    .await
    .context(upgrade::message("upgradePrimaryLost"))?;
    Ok(())
}

pub(in crate::cluster) async fn protect(peers: &Arc<Peers>) -> anyhow::Result<()> {
    let status = confirmed(peers).await?;
    request_protection(peers.store(), &status).await
}

pub(super) async fn request_protection(store: &Store, status: &Status) -> anyhow::Result<()> {
    if status.record.protected {
        return Ok(());
    }
    ensure!(
        status.record.maintenance.is_none(),
        "{}",
        upgrade::message("upgradeBusy")
    );
    ensure!(
        store.is_primary(false) && status.voters.len() == 3,
        "{}",
        crate::cluster::i18n::text("runner.protectNeedsThree")
    );
    ensure!(
        store.get().members.replicas.replacing.is_none(),
        "{}",
        crate::cluster::i18n::text("clusterReplacementBusy")
    );
    let consensus = store.consensus().context("Raft is unavailable")?;
    let ready = |applied: &super::store::Applied| {
        let configs = applied.membership.membership().get_joint_config();
        applied.record.epoch == status.record.epoch
            && configs.len() == 1
            && configs.first() == Some(&status.voters)
    };
    let applied = consensus.disk.applied()?;
    if !ready(&applied) {
        let configs = applied.membership.membership().get_joint_config();
        // Membership changes need the same maintenance lock as the actuator.
        tracing::info!(
            ?configs,
            "Waiting for Raft membership before protecting the database"
        );
        tokio::time::timeout(QUERY, async {
            loop {
                let applied = consensus.disk.applied()?;
                ensure!(
                    applied.record.epoch <= status.record.epoch,
                    "{}",
                    crate::cluster::i18n::text("runner.switchInProgress")
                );
                if ready(&applied) {
                    return anyhow::Ok(());
                }
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .context(crate::cluster::i18n::text("runner.protectNeedsThree"))??;
    }
    let mut pending = store.protect.lock().await;
    let record = consensus.record()?;
    ensure!(
        record.epoch == status.record.epoch,
        "{}",
        crate::cluster::i18n::text("runner.switchInProgress")
    );
    if record.protected {
        return Ok(());
    }
    ensure!(
        pending.is_none(),
        "{}",
        crate::cluster::i18n::text("runner.switchInProgress")
    );
    let (send, answer) = tokio::sync::oneshot::channel();
    *pending = Some(ProtectionRequest {
        epoch: status.record.epoch,
        result: send,
    });
    store.protect_wake.notify_one();
    drop(pending);
    answer.await?
}

pub(in crate::cluster) struct ProtectionRequest {
    epoch: u64,
    result: tokio::sync::oneshot::Sender<anyhow::Result<()>>,
}

pub(in crate::cluster) struct PlannedSwitch {
    epoch: u64,
    target: u64,
    result: tokio::sync::oneshot::Sender<anyhow::Result<()>>,
}

pub(super) async fn plan_switch(store: &Store, epoch: u64, target: u64) -> anyhow::Result<()> {
    ensure!(
        store.record().maintenance.is_none(),
        "{}",
        upgrade::message("upgradeBusy")
    );
    let mut pending = store.planned_switch.lock().await;
    ensure!(
        pending.is_none(),
        "{}",
        crate::cluster::i18n::text("runner.switchInProgress")
    );
    let (result, answer) = tokio::sync::oneshot::channel();
    *pending = Some(PlannedSwitch {
        epoch,
        target,
        result,
    });
    store.protect_wake.notify_one();
    drop(pending);
    tokio::time::timeout(Duration::from_secs(16), answer).await??
}

pub(in crate::cluster) struct Actuator {
    pub peers: Arc<Peers>,
    pub host: Docker,
    pub sockets: PathBuf,
    pub primary: Arc<Primary>,
    pub sql: watch::Sender<Option<SocketAddr>>,
    pub replication: watch::Sender<Option<SocketAddr>>,
    pub health: watch::Sender<Health>,
}

impl Actuator {
    fn store(&self) -> &Arc<Store> {
        self.peers.store()
    }

    fn close(&self, status: &Status, replication: bool) {
        self.sql.send_if_modified(|gate| gate.take().is_some());
        if replication {
            self.replication
                .send_if_modified(|gate| gate.take().is_some());
        }
        let mut route = Route::from_status(status, None);
        if !status.record.requires_lease() {
            route.protected |= self.store().get().protection_intent;
        }
        if let Err(error) = route::publish(self.store(), &self.sockets, route) {
            tracing::error!(%error, "Database route could not be closed");
        }
        self.health.send_if_modified(|health| {
            if *health != Health::Ready {
                return false;
            }
            *health = Health::Waiting(crate::cluster::i18n::text("runner.switchInProgress").into());
            true
        });
    }

    async fn stop(&self) -> anyhow::Result<()> {
        let _guard = upgrade::database_mutation(&self.store().dir)?;
        if upgrade::database_held(&self.store().dir) {
            return Ok(());
        }
        let name = container::name(database::ROLE);
        self.stop_container(&name).await
    }

    async fn stop_container(&self, name: &str) -> anyhow::Result<()> {
        self.host.fence(name).await
    }

    async fn stop_unadopted_promotion(
        &self,
        node: &crate::cluster::node::Node,
    ) -> anyhow::Result<()> {
        if let Some(journal) = &node.promotion
            && let Some(copy) = node.replicas.find(&journal.copy.replica_id)
            && node.database_volume() != copy.volume
        {
            let name = container::name(&copy.role_name(false));
            if self
                .host
                .container(&name)
                .await?
                .is_some_and(|found| found.running)
                && !standby_signal(&copy.volume).await?
            {
                self.stop_container(&name).await?;
            }
        }
        Ok(())
    }

    async fn renew(&self, result: watch::Sender<Option<Grant>>) {
        let mut last_primary_grant = clock().unwrap_or_default();
        let mut ticks = tokio::time::interval(RENEW);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            let update = async {
                let sent = clock()?;
                let status = confirmed(&self.peers).await?;
                let record = &status.record;
                if record.requires_lease()
                    && record.phase == Phase::Active
                    && self.store().is_primary(false)
                    && self.replication.borrow().is_some()
                    && !upgrade::database_held(&self.store().dir)
                {
                    self.host.primary_sql("SELECT 1;").await?;
                }
                Ok::<_, anyhow::Error>(Grant { status, sent })
            };
            if let Ok(Ok(grant)) = tokio::time::timeout(QUERY, update).await {
                if grant.status.record.phase == Phase::Active {
                    last_primary_grant = grant.sent;
                }
                let record = &grant.status.record;
                let local_primary = record
                    .active_copy()
                    .is_some_and(|copy| self.store().get().id.parse() == Ok(copy.member_id));
                self.store().database_authority.send_replace(
                    (record.requires_lease()
                        && local_primary
                        && !upgrade::database_held(&self.store().dir))
                    .then_some((record.epoch, grant.sent)),
                );
                result.send_replace(Some(grant));
            }
            if let Ok(now) = clock()
                && self.store().record().maintenance.is_none()
                && automatic_due(AUTOMATIC_SWITCH, last_primary_grant, now)
            {
                let _ = super::switch_inner(&self.peers, None, false).await;
            }
        }
    }

    pub(in crate::cluster) async fn run(self) {
        let (authority, mut grants) = watch::channel(None);
        if self.store().get().members.active.len() > 1 {
            self.peers.check().await;
        }
        let heartbeat = async {
            loop {
                let record = self.store().record();
                if record.protected && record.maintenance.is_none() && self.sql.borrow().is_some() {
                    let _ = self.host.primary_sql(PROBE_WRITE).await;
                }
                tokio::time::sleep(RENEW).await;
            }
        };
        let worker = async {
            let mut disabled_since = None;
            let mut promotion_failed_since = None;
            let mut fenced = false;
            loop {
                let node = self.store().get();
                let record = self.store().record();
                let lease_required = node.protection_intent || record.requires_lease();
                let grant = grants
                    .borrow_and_update()
                    .clone()
                    .filter(|grant: &Grant| clock().is_ok_and(|now| grant.live_at(now)));
                let status = grant
                    .as_ref()
                    .map(|grant| grant.status.clone())
                    .unwrap_or_else(|| Status {
                        record: record.clone(),
                        ..Status::default()
                    });
                let own_source = status
                    .record
                    .replication_source()
                    .is_some_and(|copy| node.id.parse() == Ok(copy.member_id));
                let authorized = !node.removed
                    && !self.peers.removed()
                    && (!lease_required
                        || (grant.is_some()
                            && own_source
                            && (!record.requires_lease() || status.record.requires_lease())
                            && record.epoch <= status.record.epoch
                            && (record.epoch < status.record.epoch
                                || record.phase == status.record.phase)));
                let legacy = !lease_required && node.role == MemberRole::Database;
                if status.record.phase == Phase::Disabled {
                    if disabled_since.is_none_or(|(epoch, _)| epoch != status.record.epoch) {
                        disabled_since = Some((status.record.epoch, tokio::time::Instant::now()));
                    }
                } else {
                    disabled_since = None;
                }
                if !matches!(status.record.phase, Phase::Selected(_))
                    || self.replication.borrow().is_some()
                {
                    promotion_failed_since = None;
                }

                if upgrade::database_held(&self.store().dir) {
                    self.close(&status, true);
                } else if !authorized || (!legacy && !own_source) {
                    let listening =
                        self.sql.borrow().is_some() || self.replication.borrow().is_some();
                    if listening {
                        self.close(&status, true);
                    }
                    if !fenced && (listening || node.database.is_some()) {
                        match self.stop().await {
                            Ok(()) => fenced = true,
                            Err(error) => tracing::warn!(%error, "Database stop pending"),
                        }
                    }
                    if let Err(error) = self.stop_unadopted_promotion(&node).await {
                        tracing::warn!(%error, "Interrupted promotion stop pending");
                    }
                    if record.requires_lease() && !self.store().is_primary(false) {
                        let next = if route::ready_admin(self.store()).is_ok() {
                            Health::Ready
                        } else {
                            Health::Waiting(
                                crate::cluster::i18n::text("runner.switchInProgress").into(),
                            )
                        };
                        self.health.send_if_modified(|health| {
                            if *health == next {
                                return false;
                            }
                            *health = next;
                            true
                        });
                    }
                    if status.record.phase == Phase::Disabled && grant.is_some() && !node.removed {
                        let fallback = disabled_since
                            .is_some_and(|(_, since)| since.elapsed() >= REPORT_WINDOW);
                        if let Err(error) = self.report(&status, fallback).await {
                            tracing::debug!(%error, "Database report pending");
                        }
                    }
                } else {
                    fenced = false;
                    let effect = self.step(&status, legacy);
                    tokio::pin!(effect);
                    let deadline = async {
                        loop {
                            tokio::time::sleep(TICK).await;
                            let current = self.store().record();
                            if current.epoch > status.record.epoch
                                || (current.requires_lease()
                                    && current.phase != status.record.phase)
                                || upgrade::database_held(&self.store().dir)
                                || self.store().get().removed
                                || self.peers.removed()
                                || (!legacy
                                    && !grants.borrow().as_ref().is_some_and(|new| {
                                        new.status.record.epoch == status.record.epoch
                                            && new.status.record.phase == status.record.phase
                                            && clock().is_ok_and(|now| new.live_at(now))
                                    }))
                            {
                                break;
                            }
                        }
                    };
                    tokio::select! {
                        biased;
                        () = deadline => {
                            self.close(&status, true);
                            if let Err(error) = self.stop().await {
                                tracing::warn!(%error, "Database stop pending");
                            }
                        }
                        answer = &mut effect => if let Err(error) = answer {
                            tracing::debug!(%error, "Database transition pending");
                            if matches!(status.record.phase, Phase::Selected(_))
                                && self.replication.borrow().is_none()
                            {
                                let since = promotion_failed_since.get_or_insert_with(tokio::time::Instant::now);
                                if since.elapsed() >= REPORT_WINDOW {
                                    self.close(&status, true);
                                    let _ = submit(&self.peers, &status, Command::Disable { epoch: status.record.epoch }).await;
                                }
                            }
                        },
                    }
                }
                tokio::select! {
                    _ = grants.changed() => {}
                    _ = self.store().protect_wake.notified() => {}
                    _ = tokio::time::sleep(TICK) => {}
                }
            }
        };
        tokio::join!(self.renew(authority), heartbeat, worker);
    }

    async fn step(&self, status: &Status, legacy: bool) -> anyhow::Result<()> {
        let record = &status.record;
        let store = self.store();
        let address = {
            let _mutation = upgrade::database_mutation(&store.dir)?;
            ensure!(
                !upgrade::database_held(&store.dir),
                "{}",
                upgrade::message("upgradeBusy")
            );
            if let Phase::Selected(candidate) = &record.phase {
                self.close(status, false);
                tokio::time::timeout(REPORT_WINDOW, self.start_selected(status, candidate))
                    .await??
            } else {
                if let Some(restored) = record
                    .maintenance
                    .as_ref()
                    .and_then(|held| held.restored.as_ref())
                    && record.active_copy() == Some(restored)
                    && store.get().database_volume() != restored.replica_id
                {
                    self.close(status, true);
                    anyhow::bail!("{}", upgrade::message("upgradeIdentity"));
                }
                self.start_database(status).await?
            }
        };
        self.replication.send_if_modified(|gate| {
            if *gate == Some(address) {
                return false;
            }
            *gate = Some(address);
            true
        });
        if !record.protected {
            if record.requires_lease() || (legacy && !store.get().protection_intent) {
                self.open(status, address)?;
            }
            if upgrade::replicas_frozen(&store.dir) {
                return Ok(());
            }
            let request = store.protect.lock().await.take();
            if let Some(request) = request.filter(|request| !request.result.is_closed()) {
                let answer = self.requested_protection(status, &request).await;
                let _ = request.result.send(answer);
            } else if store.get().protection_intent {
                self.activate_protection(status).await?;
            }
            return Ok(());
        }

        let primary = record
            .replication_source()
            .context("Database authority missing")?;
        let streaming = self.streaming_copies();
        match &record.phase {
            Phase::Selected(_) => {
                let Some(standby) = streaming.iter().next() else {
                    return Ok(());
                };
                let wait_set = BTreeSet::from([standby.clone()]);
                self.set_wait(&wait_set).await?;
                if let Some(barrier) = self
                    .opening_barriers(record, primary, &wait_set)
                    .await?
                    .pop()
                {
                    submit(
                        &self.peers,
                        status,
                        Command::Activate {
                            epoch: record.epoch,
                            barrier,
                        },
                    )
                    .await?;
                }
            }
            Phase::Active => {
                let waiting_for = record.synchronous_standbys(primary);
                if let Some(leaving) = &record.leaving {
                    if self.sql.borrow().is_some() {
                        self.close(status, false);
                        self.drain_clients().await?;
                    }
                    self.set_wait(&waiting_for).await?;
                    let command = if !leaving.wait_set_applied {
                        Some(Command::ConfirmWaitSet {
                            epoch: record.epoch,
                            attempt: leaving.attempt,
                            waiting_for,
                        })
                    } else {
                        self.opening_barriers(record, primary, &waiting_for)
                            .await?
                            .pop()
                            .map(|barrier| Command::FinishLeaving {
                                epoch: record.epoch,
                                attempt: leaving.attempt,
                                waiting_for,
                                barrier,
                            })
                    };
                    if let Some(command) = command {
                        submit(&self.peers, status, command).await?;
                    }
                    return Ok(());
                }
                self.set_wait(&waiting_for).await?;
                if let Some(switch) = store.planned_switch.lock().await.take()
                    && !switch.result.is_closed()
                {
                    let result = self.planned_switch(status, &switch).await;
                    let _ = switch.result.send(result);
                    return Ok(());
                }
                if self.sql.borrow().is_none() {
                    let barriers = self.opening_barriers(record, primary, &waiting_for).await?;
                    if barriers
                        .iter()
                        .any(|barrier| record.may_open(record.epoch, barrier))
                    {
                        self.open(status, address)?;
                    }
                } else {
                    self.open(status, address)?;
                }
                if record.maintenance.is_none() && !upgrade::replicas_frozen(&store.dir) {
                    self.stage_followers(status, primary, streaming).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn start_selected(
        &self,
        status: &Status,
        candidate: &Progress,
    ) -> anyhow::Result<SocketAddr> {
        promote(&self.host, self.store(), &status.record, candidate).await?;
        self.start_database(status).await
    }

    async fn start_database(&self, status: &Status) -> anyhow::Result<SocketAddr> {
        let name = container::name(database::ROLE);
        if !self
            .host
            .container(&name)
            .await?
            .is_some_and(|found| found.running)
        {
            self.close(status, true);
        }
        Database::new(
            self.host.clone(),
            self.store().clone(),
            Duration::from_secs(1),
        )
        .start()
        .await
        .map_err(|halt| match halt {
            Halt::Final(error) => {
                let refusal = Health::Refused(format!("{error:#}"));
                self.health.send_if_modified(|health| {
                    if *health == refusal {
                        return false;
                    }
                    *health = refusal;
                    true
                });
                error
            }
            Halt::Action(error) => error,
        })
    }

    async fn drain_clients(&self) -> anyhow::Result<()> {
        ensure!(
            tokio::time::timeout(QUERY, self.host.primary_sql(DRAIN_CLIENTS))
                .await??
                .trim()
                == "t",
            "{}",
            crate::cluster::i18n::text("runner.switchInProgress")
        );
        Ok(())
    }

    async fn planned_switch(&self, status: &Status, switch: &PlannedSwitch) -> anyhow::Result<()> {
        let _maintenance = upgrade::ordinary_action(&self.store().dir).await?;
        let record = &status.record;
        ensure!(
            record.maintenance.is_none(),
            "{}",
            upgrade::message("upgradeBusy")
        );
        let primary = record.active_copy().context("Database authority missing")?;
        ensure!(
            switch.epoch == record.epoch,
            "{}",
            crate::cluster::i18n::text("runner.switchInProgress")
        );
        let target = record
            .listed
            .get(&switch.target)
            .filter(|target| record.synchronous_standbys(primary).contains(target))
            .context(crate::cluster::i18n::text("runner.switchTargetBehind"))?;
        ensure!(
            self.streaming_copies().contains(target),
            "{}",
            crate::cluster::i18n::text("runner.switchTargetBehind")
        );
        self.close(status, false);
        self.drain_clients().await?;
        self.opening_barriers(record, primary, &BTreeSet::from([target.clone()]))
            .await
            .context(crate::cluster::i18n::text("runner.switchTargetBehind"))?;
        ensure!(
            !switch.result.is_closed(),
            "{}",
            crate::cluster::i18n::text("runner.switchInProgress")
        );
        submit(
            &self.peers,
            status,
            Command::Switch {
                epoch: switch.epoch,
                target: Some(switch.target),
            },
        )
        .await
    }

    async fn stage_followers(
        &self,
        status: &Status,
        primary: &CopyId,
        streaming: BTreeSet<CopyId>,
    ) -> anyhow::Result<()> {
        let record = &status.record;
        let retirement = record.retiring.as_ref();
        if record.listed.len() < 3 {
            let unlisted = streaming
                .iter()
                .filter(|copy| {
                    !record.listed.contains_key(&copy.member_id)
                        && match retirement {
                            Some(retiring) if retiring.replacement.is_some() => {
                                retiring.replacement == Some(copy.member_id)
                            }
                            Some(retiring) if retiring.member_id == copy.member_id => false,
                            _ => status.voters.contains(&copy.member_id),
                        }
                })
                .cloned()
                .collect();
            if let Some(barrier) = self.barriers(record, primary, &unlisted).await?.pop() {
                submit(
                    &self.peers,
                    status,
                    Command::List {
                        epoch: record.epoch,
                        barrier,
                    },
                )
                .await?;
                return Ok(());
            }
        } else if retirement.is_none() {
            let replacement = streaming.iter().find_map(|copy| {
                let previous = record.listed.get(&copy.member_id)?;
                (previous != copy
                    && previous != primary
                    && record
                        .synchronous_standbys(primary)
                        .iter()
                        .any(|other| other != previous && streaming.contains(other)))
                .then_some((previous, copy))
            });
            if let Some((previous, replacement)) = replacement
                && !self
                    .barriers(record, primary, &BTreeSet::from([replacement.clone()]))
                    .await?
                    .is_empty()
            {
                submit(
                    &self.peers,
                    status,
                    Command::BeginLeaving {
                        epoch: record.epoch,
                        copy: previous.clone(),
                    },
                )
                .await?;
                return Ok(());
            }
        }
        let candidate = streaming.into_iter().find(|copy| {
            !status.voters.contains(&copy.member_id)
                && retirement.is_none_or(|retiring| retiring.replacement == Some(copy.member_id))
        });
        if let Some(candidate) = candidate
            && record.replacement.as_ref() != Some(&candidate)
            && let Some(barrier) = self
                .barriers(record, primary, &BTreeSet::from([candidate]))
                .await?
                .pop()
        {
            submit(
                &self.peers,
                status,
                Command::StageReplacement {
                    epoch: record.epoch,
                    barrier,
                },
            )
            .await?;
        }
        Ok(())
    }

    fn open(&self, status: &Status, address: SocketAddr) -> anyhow::Result<()> {
        let _mutation = upgrade::database_mutation(&self.store().dir)?;
        ensure!(
            !upgrade::database_held(&self.store().dir),
            "{}",
            upgrade::message("upgradeBusy")
        );
        let previous = self.store().route.borrow().generation.clone();
        let opening = previous.is_none() || *self.sql.borrow() != Some(address);
        let generation = if opening {
            Some(uuid::Uuid::new_v4().simple().to_string())
        } else {
            previous
        };
        let mut route = Route::from_status(status, generation);
        if route.primary.is_none() && !route.protected {
            route.primary = Some(self.store().get().id).filter(|id| !id.is_empty());
        }
        route::publish(self.store(), &self.sockets, route)?;
        if opening {
            self.sql.send_replace(Some(address));
        }
        self.health.send_if_modified(|health| {
            if *health == Health::Ready {
                return false;
            }
            *health = Health::Ready;
            true
        });
        Ok(())
    }

    fn streaming_copies(&self) -> BTreeSet<CopyId> {
        self.primary
            .streaming_ids()
            .into_iter()
            .map(|(member_id, replica_id)| CopyId {
                member_id,
                replica_id,
            })
            .collect()
    }

    async fn requested_protection(
        &self,
        status: &Status,
        request: &ProtectionRequest,
    ) -> anyhow::Result<()> {
        let _maintenance = upgrade::ordinary_action(&self.store().dir).await?;
        ensure!(
            status.record.maintenance.is_none(),
            "{}",
            upgrade::message("upgradeBusy")
        );
        ensure!(
            status.record.epoch == request.epoch && !request.result.is_closed(),
            "{}",
            crate::cluster::i18n::text("runner.switchInProgress")
        );
        self.activate_protection(status).await
    }

    async fn activate_protection(&self, status: &Status) -> anyhow::Result<()> {
        let record = &status.record;
        let primary = record
            .active_copy()
            .context("Raft has not recorded the database copy")?;
        let standbys = self.streaming_copies();
        ensure!(
            status.voters.len() == 3
                && status.voters.contains(&primary.member_id)
                && standbys.len() == 2
                && standbys
                    .iter()
                    .all(|copy| status.voters.contains(&copy.member_id)),
            "{}",
            crate::cluster::i18n::text("runner.protectNeedsThree")
        );
        let files_ready = || async {
            ensure!(
                postgres_database_sql(&container::name(database::ROLE), FILES_READY)
                    .await?
                    .trim()
                    == "t",
                "{}",
                crate::cluster::i18n::text("runner.protectNeedsFiles")
            );
            anyhow::Ok(())
        };
        files_ready().await?;
        if !self.store().get().protection_intent {
            self.protection_barriers(record, primary, &standbys).await?;
            self.store().update(|node| node.protection_intent = true)?;
        }
        if !record.requires_lease() {
            self.close(status, false);
            self.drain_clients().await?;
        }
        self.host
            .primary_sql(
                "
            ALTER ROLE ferry SET synchronous_commit = 'on';
            ALTER ROLE ferry SET statement_timeout = '0';
            ALTER ROLE ferry SET transaction_timeout = '0';
        ",
            )
            .await?;
        files_ready().await?;
        self.set_wait(&standbys).await?;
        let barriers = self.protection_barriers(record, primary, &standbys).await?;
        submit(
            &self.peers,
            status,
            Command::Protect {
                epoch: record.epoch,
                barriers,
            },
        )
        .await
    }

    async fn protection_barriers(
        &self,
        record: &Record,
        primary: &CopyId,
        standbys: &BTreeSet<CopyId>,
    ) -> anyhow::Result<[Barrier; 2]> {
        tokio::time::timeout(PROTECTION_BARRIER_WAIT, async {
            // Check both copies against the same WAL position even while the
            // primary is still accepting writes before the first check passes.
            let lsn = parse_lsn(&self.host.primary_sql(PRIMARY_LSN).await?)?;
            loop {
                if let Ok(barriers) = self
                    .barriers_at(record, primary, standbys, lsn)
                    .await?
                    .try_into()
                {
                    return Ok(barriers);
                }
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .inspect_err(|_| {
            tracing::warn!(
                epoch = record.epoch,
                protection_intent = self.store().get().protection_intent,
                "Standbys did not confirm the protection WAL position in time"
            );
        })
        .context(crate::cluster::i18n::text("runner.protectNeedsThree"))?
    }

    async fn set_wait(&self, standbys: &BTreeSet<CopyId>) -> anyhow::Result<()> {
        let expected = wait_setting(standbys)?;
        if self
            .host
            .primary_sql("SHOW synchronous_standby_names;")
            .await?
            .trim()
            != expected
        {
            let change = format!(
                "ALTER SYSTEM SET synchronous_standby_names = '{expected}';\nSELECT pg_reload_conf();"
            );
            self.host.primary_sql(&change).await?;
        }
        ensure!(
            self.host
                .primary_sql("SHOW synchronous_standby_names;")
                .await?
                .trim()
                == expected,
            "PostgreSQL has not applied the synchronous copy list"
        );
        Ok(())
    }

    async fn barriers(
        &self,
        record: &Record,
        primary: &CopyId,
        standbys: &BTreeSet<CopyId>,
    ) -> anyhow::Result<Vec<Barrier>> {
        if standbys.is_empty() {
            return Ok(vec![]);
        }
        let lsn = parse_lsn(&self.host.primary_sql(PRIMARY_LSN).await?)?;
        self.barriers_at(record, primary, standbys, lsn).await
    }

    async fn opening_barriers(
        &self,
        record: &Record,
        primary: &CopyId,
        standbys: &BTreeSet<CopyId>,
    ) -> anyhow::Result<Vec<Barrier>> {
        let lsn = parse_lsn(
            &self
                .host
                .primary_sql("SELECT pg_create_restore_point('ferry-open');")
                .await?,
        )?;
        tokio::time::timeout(QUERY, async {
            loop {
                let covered = self.barriers_at(record, primary, standbys, lsn).await?;
                if !covered.is_empty() {
                    return anyhow::Ok(covered);
                }
                tokio::time::sleep(TICK).await;
            }
        })
        .await?
    }

    async fn barriers_at(
        &self,
        record: &Record,
        primary: &CopyId,
        standbys: &BTreeSet<CopyId>,
        lsn: u64,
    ) -> anyhow::Result<Vec<Barrier>> {
        let rows = self
            .host
            .primary_sql(&format!(
                "SELECT application_name FROM pg_stat_replication WHERE state = 'streaming'
             AND flush_lsn >= '{0:X}/{1:X}'::pg_lsn AND replay_lsn >= '{0:X}/{1:X}'::pg_lsn;",
                lsn >> 32,
                lsn as u32,
            ))
            .await?;
        let position = Position {
            lsn,
            lineage: record.replication_lineage(),
        };
        Ok(standbys
            .iter()
            .filter(|copy| {
                rows.lines()
                    .any(|name| name == replica::login(&copy.replica_id))
            })
            .map(|copy| Barrier {
                primary: Progress {
                    copy: primary.clone(),
                    position: position.clone(),
                },
                standby: Progress {
                    copy: copy.clone(),
                    position: position.clone(),
                },
                follows_epoch: record.epoch,
            })
            .collect())
    }

    async fn report(&self, status: &Status, fallback: bool) -> anyhow::Result<()> {
        let record = &status.record;
        let node = self.store().get();
        let id = node.id.parse()?;
        let Some(listed) = record.listed.get(&id) else {
            return Ok(());
        };
        if record.reports.contains_key(&id) {
            return Ok(());
        }
        if node.replicas.refused_through < record.epoch {
            self.store()
                .update(|node| node.replicas.refused_through = record.epoch)?;
        }
        if node.database == Some(Volume::Established)
            && (node
                .promotion
                .as_ref()
                .is_some_and(|promotion| promotion.copy == *listed)
                || node.database_volume() == listed.replica_id)
        {
            if !fallback {
                return Ok(());
            }
            let name = container::name(database::ROLE);
            let lineage = node
                .promotion
                .as_ref()
                .filter(|promotion| promotion.copy == *listed)
                .map_or_else(
                    || record.primary_lineage.clone(),
                    |promotion| promotion.position.lineage.clone(),
                );
            let position = self
                .report_stopped_primary(&node.cluster_id, node.database_volume(), &name, lineage)
                .await?;
            return self.submit_report(status, listed, position).await;
        }
        let Some(copy) = node.replicas.find(&listed.replica_id) else {
            return Ok(());
        };
        let name = container::name(&copy.role_name(false));
        let found = self
            .host
            .container(&name)
            .await?
            .context("Listed standby is unavailable")?;
        ensure!(
            found.cluster_id.as_deref() == Some(&node.cluster_id)
                && self.host.volume(&copy.volume).await?.flatten().as_deref()
                    == Some(&node.cluster_id),
            "Listed standby identity changed"
        );
        if let Some(promotion) = node
            .promotion
            .as_ref()
            .filter(|promotion| promotion.copy == *listed)
            && !standby_signal(&copy.volume).await?
        {
            let position = self
                .report_stopped_primary(
                    &node.cluster_id,
                    &copy.volume,
                    &name,
                    promotion.position.lineage.clone(),
                )
                .await?;
            return self.submit_report(status, listed, position).await;
        }
        if !found.running {
            self.host.start(&name).await?;
        }
        ensure!(
            self.host.replica_system(&name).await? == copy.system,
            "Standby system identity changed"
        );
        let lsn = parse_lsn(
            &postgres_sql(
                &name,
                "
            SELECT pg_last_wal_replay_lsn() WHERE pg_is_in_recovery()
             AND NOT EXISTS (SELECT 1 FROM pg_stat_wal_receiver)
             AND pg_last_wal_replay_lsn() >= coalesce(pg_last_wal_receive_lsn(), '0/0'::pg_lsn)
             AND EXISTS (SELECT 1 FROM pg_stat_activity WHERE backend_type = 'startup'
                         AND wait_event = 'RecoveryRetrieveRetryInterval');
        ",
            )
            .await?,
        )?;
        let flushed = self
            .store()
            .get()
            .replicas
            .find(&listed.replica_id)
            .context("Listed standby disappeared")?
            .flushed;
        ensure!(lsn >= flushed, "Standby has not replayed all confirmed WAL");
        let mut lineage = copy.lineage.clone();
        lineage.retain(|fork| fork.at <= lsn);
        self.submit_report(status, listed, Position { lsn, lineage })
            .await
    }

    async fn submit_report(
        &self,
        status: &Status,
        listed: &CopyId,
        position: Position,
    ) -> anyhow::Result<()> {
        let record = &status.record;
        let report = Report {
            refused_through: record.epoch,
            receiving: false,
            received_lsn: position.lsn,
            progress: Progress {
                copy: listed.clone(),
                position,
            },
        };
        submit(
            &self.peers,
            status,
            Command::Report {
                epoch: record.epoch,
                round: record.round,
                report,
            },
        )
        .await
    }

    async fn report_stopped_primary(
        &self,
        cluster: &str,
        volume: &str,
        name: &str,
        lineage: Vec<super::Fork>,
    ) -> anyhow::Result<Position> {
        ensure!(
            !self
                .host
                .container(name)
                .await?
                .is_some_and(|found| found.running)
                && self.host.volume(volume).await?.flatten().as_deref() == Some(cluster),
            "The listed former primary is not safely stopped"
        );
        let control = offline_data(volume, "LC_ALL=C pg_controldata /copy").await?;
        ensure!(
            control_field(&control, "Database cluster state")? == "shut down",
            "The former primary has no verified shutdown position"
        );
        let lsn = parse_lsn(control_field(&control, "Latest checkpoint location")?)?;
        Ok(Position { lsn, lineage })
    }
}

trait PromotionHost: Host {
    fn fence(&self, name: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn has_standby_signal(&self, volume: &str)
    -> impl Future<Output = anyhow::Result<bool>> + Send;
    fn control(&self, volume: &str) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn promote_standby(&self, name: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl PromotionHost for Docker {
    async fn fence(&self, name: &str) -> anyhow::Result<()> {
        let stopped = docker(&["stop", "--timeout", "5", name], Duration::from_secs(6)).await;
        if stopped.is_err() {
            let known_stopped = matches!(tokio::time::timeout(TICK * 10, self.container(name)).await,
                Ok(Ok(found)) if found.as_ref().is_none_or(|found| !found.running));
            if !known_stopped {
                docker(&["kill", name], QUERY).await?;
            }
        }
        Ok(())
    }

    async fn has_standby_signal(&self, volume: &str) -> anyhow::Result<bool> {
        standby_signal(volume).await
    }

    async fn control(&self, volume: &str) -> anyhow::Result<String> {
        offline_data(volume, "LC_ALL=C pg_controldata /copy").await
    }

    async fn promote_standby(&self, name: &str) -> anyhow::Result<()> {
        ensure!(
            postgres_sql(
                name,
                "SELECT CASE WHEN pg_is_in_recovery() THEN pg_promote(true, 4) ELSE true END;"
            )
            .await?
            .trim()
                == "t",
            "PostgreSQL has not confirmed promotion"
        );
        Ok(())
    }
}

async fn promote(
    host: &impl PromotionHost,
    store: &Store,
    record: &Record,
    candidate: &Progress,
) -> anyhow::Result<()> {
    let node = store.get();
    let copy = node.replicas.find(&candidate.copy.replica_id);
    let volume = copy
        .map(|copy| copy.volume.as_str())
        .unwrap_or(node.database_volume());
    ensure!(
        copy.is_some() || volume == candidate.copy.replica_id,
        "Selected copy is unavailable"
    );
    ensure!(
        host.volume(volume).await?.flatten().as_deref() == Some(&node.cluster_id),
        "Selected volume identity changed"
    );
    ensure!(
        record.epoch > 0 && node.replicas.refused_through >= record.epoch - 1,
        "Selected copy has not fenced the old epoch"
    );
    let prior = node.promotion.as_ref().is_some_and(|promotion| {
        promotion.copy == candidate.copy && promotion.epoch == record.epoch
    });
    let adopted = node.database_volume() == volume && node.database == Some(Volume::Established);
    let standby_mode = if adopted {
        false
    } else {
        host.has_standby_signal(volume).await?
    };
    let resumed = node.promotion.as_ref().is_some_and(|promotion| {
        promotion.copy == candidate.copy
            && promotion.position.lineage == candidate.position.lineage
            && promotion.position.lsn <= candidate.position.lsn
    });
    ensure!(
        adopted || standby_mode || prior || resumed,
        "Selected copy is missing standby.signal before promotion"
    );
    let mut position = candidate.position.clone();
    position.lineage = position.promotion(&candidate.copy, record.epoch);
    if !prior {
        store.update(|node| {
            node.promotion = Some(Promotion {
                copy: candidate.copy.clone(),
                epoch: record.epoch,
                position,
            })
        })?;
    }
    if adopted {
        return Ok(());
    }
    let copy = copy.context("Selected standby is unavailable")?;
    let standby = container::name(&copy.role_name(false));
    let found = host
        .container(&standby)
        .await?
        .context("Selected standby is unavailable")?;
    ensure!(
        found.cluster_id.as_deref() == Some(&node.cluster_id),
        "Selected standby identity changed"
    );
    if !found.running && standby_mode {
        host.start(&standby).await?;
    }
    if found.running || standby_mode {
        ensure!(
            host.replica_system(&standby).await? == copy.system,
            "Selected standby system identity changed"
        );
        host.promote_standby(&standby).await?;
    } else {
        let control = host.control(volume).await?;
        ensure!(
            control_field(&control, "Database system identifier")? == copy.system,
            "Selected standby system identity changed"
        );
    }
    let name = container::name(database::ROLE);
    host.fence(&name).await?;
    if host.container(&name).await?.is_some() {
        host.remove(&name).await?;
    }
    host.fence(&standby).await?;
    store.update(|node| {
        node.database_volume = Some(volume.to_owned());
        node.database = Some(Volume::Established);
        node.replicas.clear_grants();
    })?;
    Ok(())
}

async fn standby_signal(volume: &str) -> anyhow::Result<bool> {
    let result = offline_data(volume,
        "test -s /copy/PG_VERSION; if test -f /copy/standby.signal; then echo standby; else echo promoted; fi",
    ).await?;
    Ok(result.trim() == "standby")
}

async fn offline_data(volume: &str, command: &str) -> anyhow::Result<String> {
    let mount = format!("{volume}:/copy:ro");
    docker(
        &[
            "run",
            "--rm",
            "--pull",
            "never",
            "--network",
            "none",
            "--volume",
            &mount,
            "--entrypoint",
            "sh",
            database::IMAGE,
            "-ceu",
            command,
        ],
        QUERY,
    )
    .await
}

fn control_field<'a>(control: &'a str, name: &str) -> anyhow::Result<&'a str> {
    control
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(field, _)| *field == name)
        .map(|(_, value)| value.trim())
        .with_context(|| format!("Missing PostgreSQL control field: {name}"))
}

fn parse_lsn(text: &str) -> anyhow::Result<u64> {
    let (high, low) = text
        .trim()
        .split_once('/')
        .context("No proven WAL position")?;
    Ok(
        (u64::from(u32::from_str_radix(high, 16)?) << 32)
            | u64::from(u32::from_str_radix(low, 16)?),
    )
}

fn wait_setting(standbys: &BTreeSet<CopyId>) -> anyhow::Result<String> {
    ensure!(
        !standbys.is_empty()
            && standbys
                .iter()
                .all(|copy| replica::valid_id(&copy.replica_id)),
        "No eligible synchronous standby"
    );
    let names = standbys
        .iter()
        .map(|copy| replica::login(&copy.replica_id))
        .collect::<Vec<_>>();
    Ok(format!("ANY 1 ({})", names.join(", ")))
}

async fn postgres_database_sql(name: &str, sql: &str) -> anyhow::Result<String> {
    crate::cluster::host::database_sql(name, "ferry", sql).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::{fixture::Fake, host::Container, node_tests};
    use ferry_protocol::cluster::certificates::create_authority;

    impl PromotionHost for Fake {
        async fn fence(&self, name: &str) -> anyhow::Result<()> {
            if self
                .container(name)
                .await?
                .is_some_and(|container| container.running)
            {
                self.stop(name).await?;
            }
            Ok(())
        }

        async fn has_standby_signal(&self, _: &str) -> anyhow::Result<bool> {
            self.call(|world| Ok(!world.promoted)).await
        }

        async fn control(&self, _: &str) -> anyhow::Result<String> {
            self.call(|world| {
                assert!(world.promoted);
                Ok("Database system identifier: 42\n".into())
            })
            .await
        }

        async fn promote_standby(&self, name: &str) -> anyhow::Result<()> {
            self.call(|world| {
                let journal = Store::load(&world.dir)?.unwrap().get().promotion.unwrap();
                assert_eq!(journal.epoch, 2);
                assert_eq!(journal.position.lineage.last().unwrap().at, 10);
                assert!(world.containers[name].0.running);
                world.promoted = true;
                Ok(())
            })
            .await
        }
    }

    async fn interrupted_promotion(cut: Option<usize>) -> anyhow::Result<usize> {
        let dir = tempfile::tempdir()?;
        let authority = create_authority("c-1")?;
        let mut node = node_tests::node(
            &authority,
            "2",
            MemberRole::Server,
            "127.0.0.1:7443".parse()?,
        );
        node.database = Some(Volume::Established);
        node.replicas.refused_through = 1;
        let copy = node.replicas.test_standby("42");
        let current = container::name(database::ROLE);
        let standby = container::name(&copy.role_name(false));
        let host = Fake::new(dir.path().into());
        host.with(|world| {
            world.stop_at = cut;
            world.replica_system = Some(copy.system.clone());
            for (name, volume, running) in [
                (&current, node.database_volume(), true),
                (&standby, copy.volume.as_str(), false),
            ] {
                world
                    .volumes
                    .insert(volume.into(), Some(node.cluster_id.clone()));
                world.containers.insert(
                    name.clone(),
                    (
                        Container {
                            cluster_id: Some(node.cluster_id.clone()),
                            generation: Some(1),
                            running,
                        },
                        vec![volume.into()],
                    ),
                );
            }
        });
        let store = Store::create(dir.path(), node)?;
        let candidate = Progress {
            copy: CopyId {
                member_id: 2,
                replica_id: copy.id.clone(),
            },
            position: Position {
                lsn: 10,
                lineage: vec![],
            },
        };
        let mut record = Record::default();
        record.epoch = 2;
        record.phase = Phase::Selected(candidate.clone());
        record.protected = true;
        let mut work = tokio::spawn({
            let (host, record, candidate) = (host.clone(), record.clone(), candidate.clone());
            async move { promote(&host, &store, &record, &candidate).await }
        });
        let stopped = tokio::select! {
            result = &mut work => { result??; false }
            _ = async {
                while !host.with(|world| world.stopped) {
                    tokio::task::yield_now().await;
                }
            } => true,
        };
        assert_eq!(stopped, cut.is_some());
        let effects = host.calls();
        if stopped {
            work.abort();
            assert!(work.await.unwrap_err().is_cancelled());
            host.with(|world| {
                world.stopped = false;
                world.stop_at = None;
            });
        }
        let store = Store::load(dir.path())?.unwrap();
        promote(&host, &store, &record, &candidate).await?;
        assert_eq!(store.get().database_volume(), copy.volume);
        assert_eq!(store.get().promotion.unwrap().copy, candidate.copy);
        host.with(|world| {
            assert!(world.promoted);
            assert!(world.volumes.contains_key(database::VOLUME));
            assert!(!world.containers.contains_key(&current));
            assert!(!world.containers[&standby].0.running);
        });
        Ok(effects)
    }

    #[test]
    fn restored_primary_keeps_an_admin_only_lease_until_reprotected() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let authority = create_authority("c-1")?;
        let node = node_tests::node(
            &authority,
            "2",
            MemberRole::Server,
            "127.0.0.1:7443".parse()?,
        );
        let store = Store::create(dir.path(), node)?;
        let primary = CopyId {
            member_id: 2,
            replica_id: "original".into(),
        };
        let restored = CopyId {
            member_id: 2,
            replica_id: "restored".into(),
        };
        let fence = MaintenanceFence {
            operation: "upgrade".into(),
            generation: 1,
        };
        let mut record = Record::default();
        record
            .apply(Command::Mirror {
                primary: primary.clone(),
            })
            .unwrap();
        record.protected = true;
        record
            .apply(Command::BeginMaintenance {
                epoch: 1,
                primary,
                fence: fence.clone(),
                checkpoint: "checkpoint".into(),
            })
            .unwrap();
        record
            .apply(Command::Restore {
                epoch: 1,
                fence,
                restored,
            })
            .unwrap();

        let status = Status {
            record,
            ..Status::default()
        };
        let route = Route::from_status(&status, Some("admin".into()));
        assert!(route.maintenance);
        assert!(!route.protected);
        assert_eq!(route.primary.as_deref(), Some("2"));
        store.route.send_replace(route);
        store.decision.send_replace(status.record);
        assert!(route::ready_admin(&store).is_err());
        store.database_authority.send_replace(Some((2, clock()?)));
        assert!(route::ready_admin(&store).is_ok());
        assert!(route::ready(&store).is_err());
        upgrade::hold_database(dir.path(), true)?;
        assert!(route::ready_admin(&store).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn promotion_resumes_before_and_after_each_postgres_effect() -> anyhow::Result<()> {
        let effects = interrupted_promotion(None).await?;
        for cut in 0..2 * effects {
            interrupted_promotion(Some(cut)).await?;
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn lease_uses_request_time_and_counts_suspension() {
        let sent = Duration::from_secs(100);
        let late_grant = Grant {
            status: Status::default(),
            sent,
        };
        tokio::time::advance(RENEW * 3).await;
        assert!(late_grant.live_at(sent + RENEW * 3));
        assert!(late_grant.live_at(sent + LEASE - Duration::from_nanos(1)));
        assert!(!late_grant.live_at(sent + LEASE));
        assert!(!late_grant.live_at(sent - Duration::from_nanos(1)));
        assert!(!late_grant.live_at(sent + LEASE + RENEW));
        let renewed = Grant {
            status: Status::default(),
            sent: sent + RENEW,
        };
        assert!(renewed.live_at(sent + LEASE));
    }

    #[test]
    fn automatic_switch_remains_off_even_after_the_loss_window() {
        let sent = Duration::from_secs(100);
        assert!(!automatic_due(true, sent, sent + LEASE));
        assert!(automatic_due(true, sent, sent + REPORT_WINDOW));
        assert!(!automatic_due(
            AUTOMATIC_SWITCH,
            sent,
            sent + REPORT_WINDOW * 3
        ));
    }

    #[test]
    fn synchronous_wait_requires_one_of_the_exact_copy_ids() {
        let first = CopyId {
            member_id: 2,
            replica_id: "a".repeat(32),
        };
        let second = CopyId {
            member_id: 3,
            replica_id: "b".repeat(32),
        };
        assert_eq!(
            wait_setting(&BTreeSet::from([second.clone(), first.clone()])).unwrap(),
            format!(
                "ANY 1 ({}, {})",
                replica::login(&first.replica_id),
                replica::login(&second.replica_id)
            ),
        );
        assert!(wait_setting(&BTreeSet::new()).is_err());
        let invalid = CopyId {
            member_id: 4,
            replica_id: "*".into(),
        };
        assert!(wait_setting(&BTreeSet::from([invalid])).is_err());
    }
}
