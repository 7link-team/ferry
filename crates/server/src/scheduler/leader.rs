//! The scheduling node: holds the `scheduler-leader` lease, triggers due
//! tasks, routes them to nodes and keeps resident shard assignments.
use super::{
    Dispatch, Handle,
    nodes::Executor,
    registry::{self, Kind},
    routing::{self, Routing},
};
use crate::{
    entities::{locks, scheduler_runs as runs, scheduler_tasks as tasks},
    error::Result,
};
use sea_orm::{
    ActiveValue::Set,
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
    sea_query::{Expr, Query, SimpleExpr},
};
use std::collections::HashMap;

pub const LEASE: &str = "scheduler-leader";
pub const TTL_MS: i64 = 30_000;
/// Periodic tasks this frequent are timed in memory and not recorded unless
/// they fail.
pub const RECORDED_FROM_MS: i64 = 60_000;
/// Periodic tasks at least this slow keep their successful runs by default.
pub const KEPT_FROM_MS: i64 = 300_000;

pub struct Lease {
    pub owner: String,
    /// Set on a takeover: ms since the previous node last renewed.
    pub handover_gap_ms: Option<i64>,
}

/// Next in-memory trigger time of each sub-minute task.
pub type Timers = HashMap<&'static str, i64>;

pub fn owner(handle: &Handle) -> String {
    format!("{}:{}", handle.worker_id(), handle.boot())
}

/// Insert a settings row for every registered task; mark removed ones.
pub async fn seed(db: &impl ConnectionTrait) -> Result<()> {
    let now = crate::db::now();
    let existing: HashMap<String, tasks::Model> = tasks::Entity::find()
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.key.clone(), row))
        .collect();
    for def in registry::tasks() {
        if existing.contains_key(def.key) {
            continue;
        }
        tasks::Entity::insert(tasks::ActiveModel {
            key: Set(def.key.into()),
            enabled: Set(1),
            schedule_kind: Set("interval".into()),
            schedule: Set(def.interval_ms.to_string()),
            timezone: Set(String::new()),
            routing: Set(def.routing.as_str().into()),
            timeout_ms: Set(def.timeout_ms),
            max_retries: Set(0),
            retry_delay_ms: Set(30_000),
            log_success: Set(i64::from(def.interval_ms >= KEPT_FROM_MS)),
            params: Set("{}".into()),
            next_trigger_at: Set(0),
            assignment: Set(String::new()),
            removed: Set(0),
            version: Set(1),
            updated_at: Set(now),
            updated_by: Set(0),
        })
        .on_conflict_do_nothing()
        .exec_without_returning(db)
        .await?;
    }
    for row in existing.values() {
        if row.removed == 0 && registry::find(&row.key).is_none() {
            tasks::Entity::update_many()
                .col_expr(tasks::Column::Removed, Expr::value(1))
                .filter(tasks::Column::Key.eq(&row.key))
                .exec(db)
                .await?;
        }
    }
    Ok(())
}

/// Take or renew the lease. `None` while another node holds it.
pub async fn acquire(db: &impl ConnectionTrait, handle: &Handle) -> Result<Option<Lease>> {
    let me = owner(handle);
    let now = crate::db::now();
    let previous = locks::Entity::find_by_id(LEASE).one(db).await?;
    if !crate::lock::acquire(db, LEASE, &me, now, TTL_MS).await? {
        return Ok(None);
    }
    // The previous holder last renewed a TTL before its lease ran out.
    let handover_gap_ms = previous
        .filter(|row| row.owner != me)
        .map(|row| now - (row.expires_at - TTL_MS));
    Ok(Some(Lease {
        owner: me,
        handover_gap_ms,
    }))
}

/// Give the lease up. Expire rather than delete: the next leader measures the
/// hand-over gap from this row, so a planned hand-over is not mistaken for
/// downtime.
pub async fn release(db: &impl ConnectionTrait, handle: &Handle) {
    let _ = locks::Entity::update_many()
        .col_expr(locks::Column::ExpiresAt, Expr::value(crate::db::now()))
        .filter(locks::Column::Name.eq(LEASE))
        .filter(locks::Column::Owner.eq(owner(handle)))
        .exec(db)
        .await;
}

/// True only while `owner` still holds an unexpired lease.
pub fn fence(owner: &str) -> SimpleExpr {
    Expr::exists(
        Query::select()
            .expr(Expr::val(1))
            .from(locks::Entity)
            .and_where(locks::Column::Name.eq(LEASE))
            .and_where(locks::Column::Owner.eq(owner))
            .and_where(locks::Column::ExpiresAt.gt(crate::db::now()))
            .to_owned(),
    )
}

/// One scheduling pass.
pub async fn tick(
    db: &impl ConnectionTrait,
    handle: &Handle,
    cluster: Option<&crate::cluster::Cluster>,
    lease: &Lease,
    live: &[Executor],
    timers: &mut Timers,
) -> Result<()> {
    if cluster.is_some_and(|c| c.direct_lost()) {
        return Err(crate::cluster::unavailable());
    }
    let clock_ok = crate::members::health::scheduler_clock_ok(db, cluster).await?;
    let now = crate::db::now();
    let nodes: Vec<i64> = live
        .iter()
        .filter(|node| node.protocol >= super::nodes::PROTOCOL && !node.draining())
        .map(|node| node.worker_id)
        .collect();
    let rows: HashMap<String, tasks::Model> = tasks::Entity::find()
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.key.clone(), row))
        .collect();
    reassign_lost(db, cluster, live, &nodes).await?;
    for def in registry::tasks() {
        let Some(row) = rows.get(def.key).filter(|row| row.removed == 0) else {
            continue;
        };
        if def.kind == Kind::Resident {
            let wanted: &[i64] = if row.enabled == 0 { &[] } else { &nodes };
            assign(db, handle, lease, row, wanted).await?;
            continue;
        }
        if row.enabled == 0 || !clock_ok {
            continue;
        }
        let routing = Routing::parse(&row.routing)
            .filter(|routing| def.routings.contains(routing))
            .unwrap_or(def.routing);
        let interval = interval_ms(row);
        if interval.is_some_and(|interval| interval < RECORDED_FROM_MS) {
            let interval = interval.unwrap_or_default().max(def.min_interval_ms);
            let next = timers.entry(def.key).or_insert(now);
            if now < *next {
                continue;
            }
            *next = now + interval;
            let seq = (now / interval.max(1)) as u64;
            for (node, shard) in routing::pick(routing, &nodes, def.key, seq, handle.worker_id()) {
                send(
                    handle,
                    cluster,
                    node,
                    Dispatch {
                        key: def.key.into(),
                        run_id: 0,
                        shard,
                        params: params(row),
                    },
                );
            }
        } else {
            trigger(db, handle, cluster, lease, row, routing, live, &nodes, now).await?;
        }
    }
    Ok(())
}

/// Milliseconds between triggers of an interval task; `None` for cron.
pub fn interval_ms(row: &tasks::Model) -> Option<i64> {
    (row.schedule_kind == "interval")
        .then(|| row.schedule.parse::<i64>().ok())
        .flatten()
}

fn params(row: &tasks::Model) -> serde_json::Value {
    serde_json::from_str(&row.params).unwrap_or_else(|_| serde_json::json!({}))
}

/// When a recorded task fires next after `now`.
pub fn next_after(row: &tasks::Model, now: i64) -> Result<i64> {
    match interval_ms(row) {
        Some(interval) => Ok(now + interval.max(1)),
        None => crate::cron_jobs::next_schedule(&row.schedule, &row.timezone, now),
    }
}

/// Hand a dispatch to `node`: in process for this node, over NATS otherwise.
pub fn send(
    handle: &Handle,
    cluster: Option<&crate::cluster::Cluster>,
    node: i64,
    dispatch: Dispatch,
) {
    if node == handle.worker_id() {
        let _ = handle.sender().send(dispatch);
    } else if let Some(cluster) = cluster {
        cluster.send_scheduler_dispatch(node, dispatch);
    }
}

#[allow(clippy::too_many_arguments)]
async fn trigger(
    db: &impl ConnectionTrait,
    handle: &Handle,
    cluster: Option<&crate::cluster::Cluster>,
    lease: &Lease,
    row: &tasks::Model,
    routing: Routing,
    live: &[Executor],
    nodes: &[i64],
    now: i64,
) -> Result<()> {
    let first = row.next_trigger_at == 0;
    if !first && row.next_trigger_at > now {
        return Ok(());
    }
    let next = next_after(row, now)?;
    let moved = tasks::Entity::update_many()
        .col_expr(tasks::Column::NextTriggerAt, Expr::value(next))
        .filter(tasks::Column::Key.eq(&row.key))
        .filter(tasks::Column::NextTriggerAt.eq(row.next_trigger_at))
        .filter(fence(&lease.owner))
        .exec(db)
        .await?
        .rows_affected;
    // A first sight only schedules; a lost lease or a concurrent edit wins.
    if first || moved == 0 {
        return Ok(());
    }
    let busy = runs::Entity::find()
        .filter(runs::Column::TaskKind.eq("builtin"))
        .filter(runs::Column::TaskKey.eq(&row.key))
        .filter(runs::Column::State.is_in(["queued", "running"]))
        .one(db)
        .await?
        .is_some();
    if busy {
        insert(
            db,
            handle,
            &row.key,
            0,
            "",
            None,
            "skipped",
            "scheduler.skipBusy",
            "schedule",
            now,
        )
        .await?;
        return Ok(());
    }
    let seq = (now / 1000) as u64;
    for (node, shard) in routing::pick(routing, nodes, &row.key, seq, handle.worker_id()) {
        let boot = live
            .iter()
            .find(|executor| executor.worker_id == node)
            .map(|executor| executor.boot.as_str())
            .unwrap_or_default();
        let id = insert(
            db, handle, &row.key, node, boot, shard, "queued", "", "schedule", now,
        )
        .await?;
        send(
            handle,
            cluster,
            node,
            Dispatch {
                key: row.key.clone(),
                run_id: id,
                shard,
                params: params(row),
            },
        );
    }
    Ok(())
}

/// Record a built-in task run.
#[allow(clippy::too_many_arguments)]
pub async fn insert(
    db: &impl ConnectionTrait,
    handle: &Handle,
    key: &str,
    node: i64,
    boot: &str,
    shard: Option<(u32, u32)>,
    state: &str,
    message: &str,
    trigger: &str,
    now: i64,
) -> Result<i64> {
    let id = handle.next_id()?;
    let (index, total) = shard.unwrap_or((0, 0));
    runs::Entity::insert(runs::ActiveModel {
        id: Set(id),
        task_kind: Set("builtin".into()),
        task_key: Set(key.into()),
        job_id: Set(0),
        workspace_id: Set(0),
        trigger: Set(trigger.into()),
        node: Set(node),
        node_boot: Set(boot.into()),
        shard_index: Set(i64::from(index)),
        shard_total: Set(i64::from(total)),
        state: Set(state.into()),
        scheduled_at: Set(now),
        dispatched_at: Set(if state == "queued" { now } else { 0 }),
        started_at: Set(0),
        finished_at: Set(if state == "queued" { 0 } else { now }),
        attempt: Set(0),
        message: Set(message.into()),
        ref_id: Set(0),
        triggered_by: Set(0),
        sealed_params: Set(None),
    })
    .exec_without_returning(db)
    .await?;
    Ok(id)
}

/// Keep a resident task's assignment equal to the nodes that should run it.
async fn assign(
    db: &impl ConnectionTrait,
    handle: &Handle,
    lease: &Lease,
    row: &tasks::Model,
    wanted: &[i64],
) -> Result<()> {
    let current: serde_json::Value = serde_json::from_str(&row.assignment).unwrap_or_default();
    let had: Vec<i64> = current["nodes"]
        .as_array()
        .map(|nodes| nodes.iter().filter_map(serde_json::Value::as_i64).collect())
        .unwrap_or_default();
    if !row.assignment.is_empty() && had == wanted {
        return Ok(());
    }
    let epoch = current["epoch"].as_i64().unwrap_or(0) + 1;
    let assignment = serde_json::json!({"epoch":epoch,"nodes":wanted}).to_string();
    let moved = tasks::Entity::update_many()
        .col_expr(tasks::Column::Assignment, Expr::value(assignment))
        .filter(tasks::Column::Key.eq(&row.key))
        .filter(tasks::Column::Assignment.eq(&row.assignment))
        .filter(fence(&lease.owner))
        .exec(db)
        .await?
        .rows_affected;
    if moved == 0 {
        return Ok(());
    }
    let now = crate::db::now();
    let total = wanted.len() as u32;
    for node in had.iter().filter(|node| !wanted.contains(node)) {
        insert(
            db, handle, &row.key, *node, "", None, "released", "", "assign", now,
        )
        .await?;
    }
    for (index, node) in wanted.iter().enumerate() {
        insert(
            db,
            handle,
            &row.key,
            *node,
            "",
            Some((index as u32, total)),
            "succeeded",
            "",
            "assign",
            now,
        )
        .await?;
    }
    Ok(())
}

/// Built-in runs on a node that is gone (or restarted): running ones are lost,
/// queued ones go elsewhere, or wait while no node can take them.
async fn reassign_lost(
    db: &impl ConnectionTrait,
    cluster: Option<&crate::cluster::Cluster>,
    live: &[Executor],
    nodes: &[i64],
) -> Result<()> {
    let open = runs::Entity::find()
        .filter(runs::Column::TaskKind.eq("builtin"))
        .filter(runs::Column::State.is_in(["queued", "running"]))
        .all(db)
        .await?;
    let now = crate::db::now();
    for run in open {
        if super::nodes::owner_alive(cluster, live, run.node, &run.node_boot).await? {
            continue;
        }
        let target = (run.state == "queued")
            .then(|| nodes.first())
            .flatten()
            .and_then(|node| live.iter().find(|executor| executor.worker_id == *node));
        if run.state == "queued" && target.is_none() {
            continue;
        }
        let mut update = runs::Entity::update_many()
            .filter(runs::Column::Id.eq(run.id))
            .filter(runs::Column::State.eq(&run.state))
            .filter(runs::Column::Node.eq(run.node))
            .filter(runs::Column::NodeBoot.eq(&run.node_boot));
        update = match target {
            Some(executor) => update
                .col_expr(runs::Column::Node, Expr::value(executor.worker_id))
                .col_expr(runs::Column::NodeBoot, Expr::value(executor.boot.clone()))
                .col_expr(runs::Column::DispatchedAt, Expr::value(now)),
            None => update
                .col_expr(runs::Column::State, Expr::value("lost"))
                .col_expr(runs::Column::FinishedAt, Expr::value(now))
                .col_expr(
                    runs::Column::Message,
                    Expr::value(crate::i18n::store_message(&crate::i18n::Message::new(
                        "scheduler.nodeLost",
                    ))),
                ),
        };
        update.exec(db).await?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scheduler::nodes::tests::node;

    pub(crate) fn executor(id: i64, boot: &str) -> Executor {
        Executor {
            worker_id: id,
            boot: boot.into(),
            protocol: 1,
            version: String::new(),
            heartbeat_at: crate::db::now(),
            info: serde_json::Value::Null,
        }
    }

    #[tokio::test]
    async fn only_one_node_holds_the_lease() {
        let (_dir, db) = crate::lock::tests::database().await;
        let (a, b) = (Handle::new(1, "a".into()), Handle::new(2, "b".into()));
        let (first, second) = tokio::join!(acquire(&db, &a), acquire(&db, &b));
        assert_ne!(first.unwrap().is_some(), second.unwrap().is_some());
    }

    #[tokio::test]
    async fn stale_leader_writes_are_fenced() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        let (a, b) = (Handle::new(1, "a".into()), Handle::new(2, "b".into()));
        let lease_a = acquire(&db, &a).await.unwrap().unwrap();
        locks::Entity::update_many()
            .col_expr(locks::Column::ExpiresAt, Expr::value(crate::db::now() - 1))
            .filter(locks::Column::Name.eq(LEASE))
            .exec(&db)
            .await
            .unwrap();
        assert!(acquire(&db, &b).await.unwrap().is_some());
        let due = crate::db::now() - 1;
        tasks::Entity::update_many()
            .col_expr(tasks::Column::NextTriggerAt, Expr::value(due))
            .filter(tasks::Column::Key.eq("retention.prune"))
            .exec(&db)
            .await
            .unwrap();
        tick(
            &db,
            &a,
            None,
            &lease_a,
            &[executor(1, "a")],
            &mut Timers::new(),
        )
        .await
        .unwrap();
        let row = tasks::Entity::find_by_id("retention.prune")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.next_trigger_at, due);
        assert!(runs::Entity::find().all(&db).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn minute_task_is_queued_once_per_trigger() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        let a = Handle::new(7, "x".into());
        let lease = acquire(&db, &a).await.unwrap().unwrap();
        tasks::Entity::update_many()
            .col_expr(
                tasks::Column::NextTriggerAt,
                Expr::value(crate::db::now() - 1),
            )
            .filter(tasks::Column::Key.eq("retention.prune"))
            .exec(&db)
            .await
            .unwrap();
        let live = [executor(7, "x")];
        let mut timers = Timers::new();
        tick(&db, &a, None, &lease, &live, &mut timers)
            .await
            .unwrap();
        tick(&db, &a, None, &lease, &live, &mut timers)
            .await
            .unwrap();
        let queued = runs::Entity::find()
            .filter(runs::Column::TaskKey.eq("retention.prune"))
            .all(&db)
            .await
            .unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(
            (
                queued[0].node,
                queued[0].node_boot.as_str(),
                queued[0].state.as_str()
            ),
            (7, "x", "queued")
        );
        let next = tasks::Entity::find_by_id("retention.prune")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert!(next.next_trigger_at > crate::db::now() + 50_000);
    }

    #[tokio::test]
    async fn sub_minute_tasks_are_dispatched_without_rows() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        let a = Handle::new(7, "x".into());
        let mut receiver = a.take_receiver().unwrap();
        let lease = acquire(&db, &a).await.unwrap().unwrap();
        let mut timers = Timers::new();
        tick(&db, &a, None, &lease, &[executor(7, "x")], &mut timers)
            .await
            .unwrap();
        let mut keys = Vec::new();
        while let Ok(dispatch) = receiver.try_recv() {
            keys.push(dispatch.key);
        }
        assert!(keys.contains(&"cron.dispatch".to_owned()));
        assert!(keys.contains(&"deployments.reconcile".to_owned()));
        assert!(!keys.contains(&"retention.prune".to_owned()));
        // Only resident assignments are recorded, no sub-minute trigger.
        let recorded = runs::Entity::find().all(&db).await.unwrap();
        assert!(
            recorded.iter().all(|run| run.trigger == "assign"),
            "{recorded:?}"
        );
        // Not again before the interval.
        tick(&db, &a, None, &lease, &[executor(7, "x")], &mut timers)
            .await
            .unwrap();
        assert!(receiver.try_recv().is_err());
    }

    #[tokio::test]
    async fn resident_tasks_get_one_shard_per_node() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        let a = Handle::new(3, "x".into());
        let lease = acquire(&db, &a).await.unwrap().unwrap();
        tick(
            &db,
            &a,
            None,
            &lease,
            &[executor(3, "x"), executor(5, "y")],
            &mut Timers::new(),
        )
        .await
        .unwrap();
        let row = tasks::Entity::find_by_id("health.checks")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let assignment: serde_json::Value = serde_json::from_str(&row.assignment).unwrap();
        assert_eq!(assignment["nodes"], serde_json::json!([3, 5]));
        assert_eq!(assignment["epoch"], 1);
        // Unchanged membership: no new epoch.
        tick(
            &db,
            &a,
            None,
            &lease,
            &[executor(3, "x"), executor(5, "y")],
            &mut Timers::new(),
        )
        .await
        .unwrap();
        let row = tasks::Entity::find_by_id("health.checks")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&row.assignment).unwrap()["epoch"],
            1
        );
    }

    #[tokio::test]
    async fn handover_gap_is_measured_from_old_lease() {
        let (_dir, db) = crate::lock::tests::database().await;
        let a = Handle::new(1, "a".into());
        assert_eq!(
            acquire(&db, &a).await.unwrap().unwrap().handover_gap_ms,
            None
        );
        locks::Entity::update_many()
            .col_expr(
                locks::Column::ExpiresAt,
                Expr::value(crate::db::now() - 90_000),
            )
            .filter(locks::Column::Name.eq(LEASE))
            .exec(&db)
            .await
            .unwrap();
        let b = Handle::new(2, "b".into());
        let gap = acquire(&db, &b)
            .await
            .unwrap()
            .unwrap()
            .handover_gap_ms
            .unwrap();
        assert!((119_000..=121_000).contains(&gap), "{gap}");
        // Renewing our own lease is not a takeover.
        assert_eq!(
            acquire(&db, &b).await.unwrap().unwrap().handover_gap_ms,
            None
        );
    }

    #[tokio::test]
    async fn lost_executor_runs_are_reassigned() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        node(&db, 7, crate::db::now(), None).await;
        let a = Handle::new(7, "x".into());
        let lease = acquire(&db, &a).await.unwrap().unwrap();
        for (id, state) in [(1, "queued"), (2, "running")] {
            runs::Entity::insert(runs::ActiveModel {
                id: Set(id),
                task_kind: Set("builtin".into()),
                task_key: Set("retention.prune".into()),
                node: Set(9),
                node_boot: Set("gone".into()),
                state: Set(state.into()),
                message: Set(String::new()),
                ..blank()
            })
            .exec(&db)
            .await
            .unwrap();
        }
        tick(
            &db,
            &a,
            None,
            &lease,
            &[executor(7, "x")],
            &mut Timers::new(),
        )
        .await
        .unwrap();
        let queued = runs::Entity::find_by_id(1).one(&db).await.unwrap().unwrap();
        assert_eq!(
            (
                queued.node,
                queued.node_boot.as_str(),
                queued.state.as_str()
            ),
            (7, "x", "queued")
        );
        let running = runs::Entity::find_by_id(2).one(&db).await.unwrap().unwrap();
        assert_eq!(running.state, "lost");
    }

    async fn insert_run(db: &sea_orm::DatabaseConnection, id: i64, node: i64, state: &str) {
        runs::Entity::insert(runs::ActiveModel {
            id: Set(id),
            task_kind: Set("builtin".into()),
            task_key: Set("retention.prune".into()),
            node: Set(node),
            node_boot: Set("x".into()),
            state: Set(state.into()),
            ..blank()
        })
        .exec(db)
        .await
        .unwrap();
    }

    fn stopping(id: i64) -> Executor {
        Executor {
            info: serde_json::json!({"draining":true}),
            ..executor(id, "x")
        }
    }

    #[tokio::test]
    async fn a_stopping_node_keeps_its_work_and_gets_nothing_new() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        let a = Handle::new(7, "x".into());
        let lease = acquire(&db, &a).await.unwrap().unwrap();
        insert_run(&db, 1, 3, "queued").await;
        insert_run(&db, 2, 3, "running").await;
        let due = crate::db::now() - 1;
        tasks::Entity::update_many()
            .col_expr(tasks::Column::NextTriggerAt, Expr::value(due))
            .filter(tasks::Column::Key.eq("collaboration.automation"))
            .exec(&db)
            .await
            .unwrap();
        // Node 3 sorts first, so failover routing would pick it.
        let live = [stopping(3), executor(7, "x")];
        tick(&db, &a, None, &lease, &live, &mut Timers::new())
            .await
            .unwrap();
        for (id, state) in [(1, "queued"), (2, "running")] {
            let run = runs::Entity::find_by_id(id)
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!((run.node, run.state.as_str()), (3, state));
        }
        let new = runs::Entity::find()
            .filter(runs::Column::TaskKey.eq("collaboration.automation"))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(new.node, 7);
        let row = tasks::Entity::find_by_id("health.checks")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let assignment: serde_json::Value = serde_json::from_str(&row.assignment).unwrap();
        assert_eq!(assignment["nodes"], serde_json::json!([7]));
    }

    #[tokio::test]
    async fn a_queued_run_waits_for_a_node_that_can_take_it() {
        let (_dir, db) = crate::lock::tests::database().await;
        seed(&db).await.unwrap();
        let a = Handle::new(7, "x".into());
        let lease = acquire(&db, &a).await.unwrap().unwrap();
        insert_run(&db, 1, 9, "queued").await;
        insert_run(&db, 2, 9, "running").await;
        let read = |id| {
            let db = db.clone();
            async move {
                let run = runs::Entity::find_by_id(id)
                    .one(&db)
                    .await
                    .unwrap()
                    .unwrap();
                (run.node, run.state)
            }
        };
        // Node 9 is gone and the only other one is stopping as well.
        tick(&db, &a, None, &lease, &[stopping(7)], &mut Timers::new())
            .await
            .unwrap();
        assert_eq!(read(1).await, (9, "queued".into()));
        assert_eq!(read(2).await, (9, "lost".into()));
        // Any node that comes back takes it over.
        tick(
            &db,
            &a,
            None,
            &lease,
            &[executor(9, "restarted")],
            &mut Timers::new(),
        )
        .await
        .unwrap();
        let run = runs::Entity::find_by_id(1).one(&db).await.unwrap().unwrap();
        assert_eq!(
            (run.node, run.node_boot.as_str(), run.state.as_str()),
            (9, "restarted", "queued")
        );
    }

    pub(crate) fn blank() -> runs::ActiveModel {
        runs::ActiveModel {
            id: Set(0),
            task_kind: Set(String::new()),
            task_key: Set(String::new()),
            job_id: Set(0),
            workspace_id: Set(0),
            trigger: Set("schedule".into()),
            node: Set(0),
            node_boot: Set(String::new()),
            shard_index: Set(0),
            shard_total: Set(0),
            state: Set(String::new()),
            scheduled_at: Set(0),
            dispatched_at: Set(0),
            started_at: Set(0),
            finished_at: Set(0),
            attempt: Set(0),
            message: Set(String::new()),
            ref_id: Set(0),
            triggered_by: Set(0),
            sealed_params: Set(None),
        }
    }
}
