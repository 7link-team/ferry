//! Worker slots are allocated under a transactional database lock. A lease is
//! refreshed only by an owner-matched database write, never just by a timer.
mod resources;

use crate::{
    cluster::database_route::DatabaseRoute,
    lock,
    snowflake::{Generator, TTL},
};
use sea_orm::{
    ActiveValue::Set, IntoActiveModel, QueryOrder, TransactionTrait, entity::prelude::*,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crate::entities::worker_ids::{ActiveModel, Column, Entity, Model};

/// Node resources are reported after every this many heartbeats (10 s each).
const REPORT_EVERY_BEATS: u64 = 3;

/// Why this process must end instead of heartbeating on.
#[derive(Debug)]
pub enum Lost {
    /// Another process holds this worker ID now: IDs issued here could repeat
    /// its own, and its scheduler already recovers this process's work.
    Reclaimed,
    /// The database was upgraded past this build while it was out of touch.
    Excluded(String),
}
impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reclaimed => f.write_str("worker slot was reclaimed; refusing to issue IDs"),
            Self::Excluded(reason) => f.write_str(reason),
        }
    }
}
impl std::error::Error for Lost {}

pub struct Worker {
    pub generator: Arc<Generator>,
    id: i64,
    instance: String,
    started_at: i64,
    /// New on every start: tells this process apart from a restart that got
    /// the same worker id back.
    boot: String,
    report_tick: tokio::sync::watch::Sender<()>,
}
/// This node's name as shown to administrators; empty when unknown.
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default()
}

impl Worker {
    #[cfg(test)]
    pub async fn allocate(db: &DatabaseConnection, instance: &str) -> anyhow::Result<Self> {
        Self::allocate_on_route(db, instance, None).await
    }

    /// Retry contention for a slot, but leave an unanswered cluster commit for
    /// the next authorized process to reconcile from its durable identity.
    pub(crate) async fn allocate_on_route(
        db: &DatabaseConnection,
        instance: &str,
        route: Option<&DatabaseRoute>,
    ) -> anyhow::Result<Self> {
        let mut attempt = 0;
        loop {
            let mut commit_started = false;
            match Self::try_allocate(db, instance, route, &mut commit_started).await {
                Err(error) if attempt < 10 && (route.is_none() || !commit_started) => {
                    attempt += 1;
                    tracing::debug!(%error, attempt, "retrying worker id allocation");
                    let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]);
                    tokio::time::sleep(Duration::from_millis(50 + jitter)).await;
                }
                result => return result,
            }
        }
    }
    async fn try_allocate(
        db: &DatabaseConnection,
        instance: &str,
        route: Option<&DatabaseRoute>,
        commit_started: &mut bool,
    ) -> anyhow::Result<Self> {
        let started = Instant::now();
        let now = crate::db::now();
        let tx = db.begin().await?;
        // The row write lock lives until commit, even if allocation exceeds its
        // TTL. Any error/cancellation drops and rolls back this transaction.
        anyhow::ensure!(
            lock::acquire(&tx, "worker-id", instance, now, TTL.as_millis() as i64).await?,
            "worker-id allocation lock is busy; refusing startup"
        );
        let rows = Entity::find()
            .order_by_asc(Column::WorkerId)
            .all(&tx)
            .await?;
        let reclaim = route.is_none_or(DatabaseRoute::may_reclaim);
        let id = rows
            .iter()
            .find(|r| r.instance_id == instance)
            .map(|r| r.worker_id)
            .or_else(|| {
                (0..1024).find(|id| {
                    rows.iter().all(|r| {
                        r.worker_id != *id
                            || (reclaim && r.heartbeat_at < now - TTL.as_millis() as i64)
                    })
                })
            })
            .ok_or_else(|| {
                anyhow::anyhow!("all 1024 worker id slots are occupied; refusing startup")
            })?;
        anyhow::ensure!((0..1024).contains(&id), "invalid stored worker id");
        // A reused slot must not keep advertising the previous build's version.
        let identity = serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"hostname":hostname(),crate::schema::WORKER_FLAG:true}).to_string();
        let model = Model {
            worker_id: id,
            instance_id: instance.into(),
            heartbeat_at: now,
            info: Some(identity.clone()),
        };
        if let Some(previous) = rows.iter().find(|r| r.worker_id == id) {
            anyhow::ensure!(
                previous.instance_id == instance || route.is_none_or(DatabaseRoute::may_reclaim),
                "worker slot reuse is waiting for database recovery"
            );
            let changed = Entity::update_many()
                .set(ActiveModel {
                    instance_id: Set(instance.into()),
                    heartbeat_at: Set(now),
                    info: Set(Some(identity)),
                    ..Default::default()
                })
                .filter(Column::WorkerId.eq(id))
                .filter(Column::InstanceId.eq(&previous.instance_id))
                .filter(Column::HeartbeatAt.eq(previous.heartbeat_at))
                .exec(&tx)
                .await?
                .rows_affected;
            // A heartbeat may have renewed an expired candidate after the
            // SELECT on MySQL/Postgres. Never steal that freshly renewed lease.
            anyhow::ensure!(
                changed == 1,
                "worker slot renewed during allocation; refusing startup"
            );
        } else {
            Entity::insert(model.into_active_model()).exec(&tx).await?;
        }
        // Verify ownership and renew before completing the allocation.
        anyhow::ensure!(
            lock::renew(
                &tx,
                "worker-id",
                instance,
                crate::db::now(),
                TTL.as_millis() as i64
            )
            .await?
                == 1,
            "lost worker-id allocation lock"
        );
        lock::release(&tx, "worker-id", instance).await?;
        *commit_started = true;
        tx.commit().await?;
        let generator = Arc::new(Generator::new(id as u16, started)?);
        // Also refuse startup when a database operation took longer than TTL.
        generator.next_id()?;
        let (report_tick, _) = tokio::sync::watch::channel(());
        Ok(Self {
            generator,
            id,
            instance: instance.into(),
            started_at: now,
            boot: uuid::Uuid::new_v4().simple().to_string(),
            report_tick,
        })
    }
    pub fn id(&self) -> i64 {
        self.id
    }
    pub fn boot(&self) -> &str {
        &self.boot
    }
    pub async fn describe(&self, s: &crate::state::AppState) -> anyhow::Result<()> {
        let hostname = hostname();
        let data = s.data_dir.clone();
        let (resources, addresses) =
            tokio::task::spawn_blocking(move || resources::sample(data)).await?;
        let _report = s.monitor.sql_report.lock().await;
        let snapshot = s
            .monitor
            .sql
            .lock()
            .map(|rows| {
                rows.iter()
                    .take(20)
                    .map(|(template, stat)| (template.clone(), stat.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let sql = snapshot
            .iter()
            .map(|(template, stat)| serde_json::json!({"template":template,"metrics":stat}))
            .collect::<Vec<_>>();
        // A node whose report fails still counts as alive.
        let geoip = crate::geoip::report(s).await.unwrap_or_default();
        let info = serde_json::json!({"geoip":geoip,"hostname":hostname,"addresses":addresses,"bind":s.bind.to_string(),"version":env!("CARGO_PKG_VERSION"),crate::schema::WORKER_FLAG:true,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"started_at":self.started_at,"cluster":s.cluster.is_some(),"resources":resources,"database_pool":crate::platform_monitor::database::pool(&s.db),"sql":sql,"boot":self.boot,"scheduler_protocol":crate::scheduler::nodes::PROTOCOL,"scheduler":s.scheduler.counters(),"draining":!s.scheduler.claiming(),"conversation_queue":1,"conversation_retry":1});
        let mut info = info;
        if let Some(cluster) = s
            .cluster
            .as_ref()
            .filter(|c| c.transport_name() == "direct")
        {
            info["boot"] = serde_json::json!(s.scheduler.boot());
            info["cluster_node"] = serde_json::json!(cluster.node);
        }
        info["worktree_index_v1"] = serde_json::Value::Bool(true);
        if crate::terminal_conversations::enabled() {
            info["terminal_v1"] = serde_json::Value::Bool(true);
        }
        Entity::update_many()
            .col_expr(Column::Info, Expr::value(Some(info.to_string())))
            .filter(Column::WorkerId.eq(self.id))
            .filter(Column::InstanceId.eq(&self.instance))
            .exec(&s.db)
            .await?;
        Ok(())
    }
    /// Report this node's state now instead of with the next regular report.
    pub fn report(&self) {
        self.report_tick.send_replace(());
    }
    pub fn resource_updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.report_tick.subscribe()
    }
    async fn heartbeat(&self, db: &DatabaseConnection) -> anyhow::Result<()> {
        let started = Instant::now();
        let beat = || {
            Entity::update_many()
                .col_expr(Column::HeartbeatAt, Expr::value(crate::db::now()))
                .filter(Column::WorkerId.eq(self.id))
                .filter(Column::InstanceId.eq(&self.instance))
        };
        let kept = beat().filter(Column::HeartbeatAt.ne(0)).exec(db).await?;
        // An upgrade that saw no heartbeat for a while released this slot. Do
        // not rely on the clock for that: it stands still while a host sleeps.
        if kept.rows_affected != 1 {
            // Ends the local lease too, so a check that fails is repeated.
            self.generator.stop();
            if beat().exec(db).await?.rows_affected != 1 {
                return Err(Lost::Reclaimed.into());
            }
        }
        // Registered first, checked second, as at start-up; no ID is issued
        // before both.
        if !self.generator.renewed_within(crate::snowflake::TTL)
            && let Err(error) = crate::schema::verify(db).await
        {
            if error.is::<DbErr>() {
                return Err(error);
            }
            // The process ends now: nobody needs to watch this slot.
            if let Err(error) = self.release(db).await {
                tracing::warn!(%error, "worker slot not released");
            }
            return Err(Lost::Excluded(error.to_string()).into());
        }
        // Start time, not completion time: a slow DB response cannot extend
        // the local lease beyond the heartbeat actually stored in the DB.
        self.generator.heartbeat(started);
        Ok(())
    }
    pub async fn release(&self, db: &DatabaseConnection) -> anyhow::Result<()> {
        self.generator.stop();
        // Retain identity for restart affinity, but make the slot reclaimable.
        Entity::update_many()
            .col_expr(Column::HeartbeatAt, Expr::value(0_i64))
            .filter(Column::WorkerId.eq(self.id))
            .filter(Column::InstanceId.eq(&self.instance))
            .exec(db)
            .await?;
        Ok(())
    }
    /// Keeps the worker ID until `stop`. Ends early only when this process may
    /// not continue; the caller must then end it.
    pub async fn run(
        &self,
        db: &DatabaseConnection,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), Lost> {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut beats: u64 = 0;
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => return Ok(()),
                _ = interval.tick() => match self.heartbeat(db).await {
                    // Resources are sampled every third heartbeat (30 s); the
                    // heartbeat itself stays at 10 s for the ID lease.
                    Ok(()) => { beats += 1; if beats % REPORT_EVERY_BEATS == 0 { self.report(); } }
                    Err(error) => match error.downcast::<Lost>() {
                        Ok(lost) => return Err(lost),
                        Err(error) => tracing::error!(%error, "worker heartbeat failed"),
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn describe_reports_boot_and_scheduler_protocol() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let worker = Worker::allocate(&s.db, "describe-test").await.unwrap();
        assert_eq!(worker.boot().len(), 32);
        worker.describe(&s).await.unwrap();
        let nodes = crate::scheduler::nodes::live(&s.db, crate::db::now())
            .await
            .unwrap();
        let me = nodes.iter().find(|n| n.worker_id == worker.id()).unwrap();
        assert_eq!(me.boot, worker.boot());
        assert_eq!(me.protocol, crate::scheduler::nodes::PROTOCOL);
        assert!(me.info["scheduler"].is_object());
        assert_eq!(me.info["conversation_queue"], 1);
    }
    use super::*;
    use crate::lock::tests::database;
    #[tokio::test]
    async fn allocation_restart_reclaim_and_release() {
        let (_dir, db) = database().await;
        crate::schema::migrate(&db, None).await.unwrap();
        let a = Worker::allocate(&db, "a").await.unwrap();
        let b = Worker::allocate(&db, "b").await.unwrap();
        assert_eq!(a.id, 0);
        assert_eq!(b.id, 1);
        let restarted = Worker::allocate(&db, "a").await.unwrap();
        assert_eq!(restarted.id, a.id);
        a.generator
            .heartbeat(Instant::now() - TTL - Duration::from_secs(1));
        assert!(a.generator.next_id().is_err());
        a.heartbeat(&db).await.unwrap();
        assert!(a.generator.next_id().is_ok());
        Entity::update_many()
            .col_expr(
                Column::HeartbeatAt,
                Expr::value(crate::db::now() - TTL.as_millis() as i64 - 1),
            )
            .filter(Column::WorkerId.eq(a.id))
            .exec(&db)
            .await
            .unwrap();
        let c = Worker::allocate(&db, "c").await.unwrap();
        assert_eq!(c.id, a.id);
        assert!(a.heartbeat(&db).await.is_err());
        assert!(a.generator.next_id().is_err());
        a.release(&db).await.unwrap();
        assert_ne!(
            Entity::find_by_id(c.id)
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .heartbeat_at,
            0
        );
        c.release(&db).await.unwrap();
        assert!(c.generator.next_id().is_err());
        let c = Worker::allocate(&db, "c").await.unwrap();
        assert_eq!(c.id, 0);
        c.release(&db).await.unwrap();
        assert_eq!(Worker::allocate(&db, "d").await.unwrap().id, 0);
    }

    #[tokio::test]
    async fn a_reopened_cluster_uses_free_worker_slots_before_reclaiming_any() {
        let (dir, db) = database().await;
        crate::schema::migrate(&db, None).await.unwrap();
        let a = Worker::allocate(&db, "a").await.unwrap();
        Entity::update_many()
            .col_expr(Column::HeartbeatAt, Expr::value(0))
            .filter(Column::WorkerId.eq(a.id))
            .exec(&db)
            .await
            .unwrap();
        std::fs::write(
            dir.path().join("database-route.json"),
            br#"{"protected":true,"primary":"1","generation":"opened"}"#,
        )
        .unwrap();
        let route = DatabaseRoute::new(dir.path());
        let b = Worker::allocate_on_route(&db, "b", Some(&route))
            .await
            .unwrap();
        assert_eq!(b.id, 1);
        let a_again = Worker::allocate_on_route(&db, "a", Some(&route))
            .await
            .unwrap();
        assert_eq!(a_again.id, 0);
    }
    #[tokio::test]
    async fn losing_the_worker_id_ends_the_heartbeat() {
        let (_dir, db) = database().await;
        let worker = Worker::allocate(&db, "a").await.unwrap();
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        Entity::update_many()
            .col_expr(Column::InstanceId, Expr::value("b"))
            .filter(Column::WorkerId.eq(worker.id))
            .exec(&db)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), worker.run(&db, stopped))
            .await
            .expect("does not keep heartbeating a slot it lost")
            .unwrap_err();
        assert!(worker.generator.next_id().is_err());
    }
    #[tokio::test]
    async fn returning_after_a_long_gap_checks_the_schema_again() {
        let (_dir, db) = database().await;
        crate::schema::migrate(&db, None).await.unwrap();
        let worker = Worker::allocate(&db, "a").await.unwrap();
        db.execute_unprepared("UPDATE schema_state SET oldest_version = '99.0.0'")
            .await
            .unwrap();
        // Without a gap the migrating process sees this replica instead.
        worker.heartbeat(&db).await.unwrap();
        let gap = Instant::now() - crate::snowflake::TTL - Duration::from_secs(1);
        worker.generator.heartbeat(gap);
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let lost = tokio::time::timeout(Duration::from_secs(5), worker.run(&db, stopped))
            .await
            .expect("ends instead of serving an incompatible schema")
            .unwrap_err();
        assert!(matches!(lost, Lost::Excluded(_)), "{lost}");
        assert!(worker.generator.next_id().is_err());
    }
    #[tokio::test]
    async fn a_released_slot_is_kept_only_on_a_compatible_schema() {
        let (_dir, db) = database().await;
        crate::schema::migrate(&db, None).await.unwrap();
        let worker = Worker::allocate(&db, "a").await.unwrap();
        // The local lease is fresh throughout, as after a suspended host wakes.
        let release = "UPDATE worker_ids SET heartbeat_at = 0";
        db.execute_unprepared(release).await.unwrap();
        worker.heartbeat(&db).await.unwrap();
        let row = Entity::find_by_id(worker.id).one(&db).await.unwrap();
        assert!(row.unwrap().heartbeat_at > 0);
        assert!(worker.generator.next_id().is_ok());
        // The check itself fails: it is repeated, not forgotten.
        db.execute_unprepared(release).await.unwrap();
        db.execute_unprepared("ALTER TABLE seaql_migrations RENAME COLUMN version TO away")
            .await
            .unwrap();
        for _ in 0..2 {
            let error = worker.heartbeat(&db).await.unwrap_err();
            assert!(error.is::<DbErr>(), "{error}");
            assert!(worker.generator.next_id().is_err());
        }
        db.execute_unprepared("ALTER TABLE seaql_migrations RENAME COLUMN away TO version")
            .await
            .unwrap();
        worker.heartbeat(&db).await.unwrap();
        db.execute_unprepared(release).await.unwrap();
        db.execute_unprepared("UPDATE schema_state SET oldest_version = '99.0.0'")
            .await
            .unwrap();
        let error = worker.heartbeat(&db).await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<Lost>(),
            Some(Lost::Excluded(_))
        ));
        let row = Entity::find_by_id(worker.id).one(&db).await.unwrap();
        assert_eq!(row.unwrap().heartbeat_at, 0);
    }
    #[tokio::test]
    async fn a_stopping_node_reports_it_and_stays_live() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let worker = Worker::allocate(&s.db, "draining-test").await.unwrap();
        worker.describe(&s).await.unwrap();
        let read = || async {
            crate::scheduler::nodes::live(&s.db, crate::db::now())
                .await
                .unwrap()
                .into_iter()
                .find(|node| node.worker_id == worker.id())
                .unwrap()
        };
        assert!(!read().await.draining());
        let mut updates = worker.resource_updates();
        s.scheduler.stop_claiming();
        worker.report();
        assert!(updates.has_changed().unwrap());
        updates.mark_unchanged();
        worker.describe(&s).await.unwrap();
        assert!(read().await.draining());
    }
    #[tokio::test]
    async fn exhaustion_rolls_back_allocation_lock() {
        let (_dir, db) = database().await;
        let now = crate::db::now();
        // Chunk to stay below SQLite's bind parameter limit.
        for batch in 0..8 {
            Entity::insert_many((batch * 128..(batch + 1) * 128).map(|id| {
                Model {
                    worker_id: id,
                    instance_id: format!("instance-{id}"),
                    heartbeat_at: now,
                    info: None,
                }
                .into_active_model()
            }))
            .exec(&db)
            .await
            .unwrap();
        }
        let error = Worker::allocate(&db, "overflow").await.err().unwrap();
        assert!(error.to_string().contains("1024"));
        assert!(
            crate::entities::locks::Entity::find_by_id("worker-id")
                .one(&db)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(Worker::allocate(&db, "instance-42").await.unwrap().id, 42);
    }
    #[tokio::test]
    async fn concurrent_allocations_and_background_shutdown() {
        let (_dir, db) = database().await;
        crate::schema::migrate(&db, None).await.unwrap();
        let (a, b) = tokio::join!(Worker::allocate(&db, "a"), Worker::allocate(&db, "b"));
        let a = a.unwrap();
        let b = b.unwrap();
        assert_ne!(a.id, b.id);
        a.generator
            .heartbeat(Instant::now() - TTL - Duration::from_secs(1));
        let (send, receive) = tokio::sync::watch::channel(false);
        let worker = Arc::new(a);
        let task_worker = worker.clone();
        let task_db = db.clone();
        let task = tokio::spawn(async move {
            task_worker.run(&task_db, receive).await.unwrap();
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while worker.generator.next_id().is_err() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        send.send(true).unwrap();
        task.await.unwrap();
        worker.release(&db).await.unwrap();
        assert!(worker.generator.next_id().is_err());
    }
}
