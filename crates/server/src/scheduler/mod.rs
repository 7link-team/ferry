//! Distributed scheduler: one node holding the `scheduler-leader` lease
//! decides when each background task runs and on which node; every node
//! executes what it is given. See
//! docs/superpowers/specs/2026-12-04-distributed-scheduler-design.md.
pub mod handle;
pub mod nodes;
pub mod registry;
pub mod routing;
pub use handle::{Dispatch, Handle};
pub mod api;
pub mod executor;
pub mod leader;
pub mod orphans;
pub mod retention;

use crate::state::AppState;
use tokio::sync::watch;

/// Scheduler loop of this node: membership and gate every 10 s, scheduling
/// every second while holding the lease, and executing what it is given.
/// Whether this node runs the new scheduler; `None` when the nodes could not
/// be read.
pub(crate) fn gate_on(live: &crate::error::Result<Vec<nodes::Executor>>, me: i64) -> Option<bool> {
    let live = live.as_ref().ok()?;
    Some(nodes::gate(live) && live.iter().any(|node| node.worker_id == me))
}

pub async fn run(s: AppState, mut drain: watch::Receiver<bool>) {
    use crate::entities::scheduler_runs as runs;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
    use std::time::Duration;

    let handle = s.scheduler.clone();
    if let Err(error) = leader::seed(&s.db).await {
        tracing::warn!(error = %error.1, "scheduler task settings could not be prepared");
    }
    if let Err(error) = orphans::recover_previous_boot(&s, handle.worker_id(), handle.boot()).await
    {
        tracing::warn!(error = %error.1, "work left by this node's previous start could not be recovered");
    }
    let Some(mut receiver) = handle.take_receiver() else {
        return;
    };
    let forward = match &s.cluster {
        Some(cluster) => match cluster
            .subscribe_scheduler_dispatches(handle.worker_id())
            .await
        {
            Ok(mut subscriber) => {
                let sender = handle.sender();
                Some(tokio::spawn(async move {
                    use futures::StreamExt;
                    while let Some(dispatch) = subscriber.next().await {
                        let _ = sender.send(dispatch);
                    }
                }))
            }
            Err(error) => {
                tracing::warn!(%error, "scheduler dispatches cannot be received over NATS");
                None
            }
        },
        None => None,
    };
    let mut refresh = tokio::time::interval(Duration::from_secs(10));
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut poll = tokio::time::interval(Duration::from_secs(2));
    for timer in [&mut refresh, &mut tick, &mut poll] {
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    }
    let mut claiming = handle.claiming_changes();
    let mut lease: Option<leader::Lease> = None;
    let mut live = Vec::new();
    let mut timers = leader::Timers::new();
    let mut work = tokio::task::JoinSet::new();
    // Task key per running execution, to say what a shutdown is waiting for.
    let mut running = std::collections::HashMap::new();
    loop {
        tokio::select! {
            _ = drain.changed() => break,
            // Stopping: another node schedules from now on. What this node was
            // already given is still taken and run.
            _ = claiming.changed(), if lease.is_some() => {
                if !handle.claiming() {
                    leader::release(&s.db, &handle).await;
                    lease = None;
                }
            },
            _ = refresh.tick() => {
                if s.require_live_cluster().is_err() { break; }
                let read = nodes::live_for(&s, crate::db::now()).await;
                // A failed read keeps the previous state and decides nothing.
                let Some(on) = gate_on(&read, handle.worker_id()) else {
                    tracing::warn!("scheduler could not read live nodes");
                    continue;
                };
                live = read.unwrap_or_default();
                handle.set_active(on);
                lease = if on && handle.claiming() {
                    match leader::acquire(&s.db, &handle).await {
                        Ok(Some(next)) => {
                            if lease.is_none() {
                                // A new term: the first workspace dispatch decides
                                // whether missed fires run or count as downtime.
                                handle.set_handover(next.handover_gap_ms);
                                timers.clear();
                            }
                            Some(next)
                        }
                        Ok(None) => None,
                        Err(error) => {
                            tracing::warn!(error = %error.1, "scheduler lease unavailable");
                            None
                        }
                    }
                } else {
                    None
                };
                load_assignments(&s, &handle).await;
            },
            _ = tick.tick(), if lease.is_some() => {
                if let Some(current) = &lease
                    && let Err(error) = leader::tick(&s.db, &handle, s.cluster.as_deref(), current, &live, &mut timers).await
                {
                    tracing::warn!(error = %error.1, "scheduling pass failed");
                }
                load_assignments(&s, &handle).await;
            },
            _ = poll.tick(), if handle.active() => {
                // Fallback when a dispatch message was lost.
                if let Ok(queued) = runs::Entity::find()
                    .filter(runs::Column::Node.eq(handle.worker_id()))
                    .filter(runs::Column::NodeBoot.eq(handle.boot()))
                    .filter(runs::Column::State.eq("queued"))
                    .filter(runs::Column::TaskKind.eq("builtin"))
                    .all(&s.db)
                    .await
                {
                    for run in queued {
                        let params = match run.sealed_params {
                            None => serde_json::json!({}),
                            Some(sealed) => match s.vault.open_secret(&sealed, &format!("scheduler-run:{}", run.id)) {
                                Ok(value) => match serde_json::from_str(&value) {
                                    Ok(params) => params,
                                    Err(_) => {
                                        tracing::warn!(run = run.id, "invalid stored scheduler run parameters");
                                        continue;
                                    }
                                },
                                Err(_) => {
                                    tracing::warn!(run = run.id, "scheduler run parameters could not be opened");
                                    continue;
                                }
                            }
                        };
                        let _ = handle.sender().send(Dispatch {
                            key: run.task_key,
                            run_id: run.id,
                            shard: (run.shard_total > 0).then_some((run.shard_index as u32, run.shard_total as u32)),
                            params,
                        });
                    }
                }
            },
            Some(dispatch) = receiver.recv() => {
                if handle.active() && !s.cluster.as_ref().is_some_and(|c| c.direct_lost()) {
                    let (s, handle) = (s.clone(), handle.clone());
                    let key = dispatch.key.clone();
                    let task = work.spawn(async move { executor::execute(&s, &handle, dispatch).await });
                    running.insert(task.id(), key);
                }
            },
            Some(done) = work.join_next_with_id(), if !work.is_empty() => {
                running.remove(&match done {
                    Ok((id, ())) => id,
                    Err(error) => error.id(),
                });
            },
        }
    }
    if let Some(forward) = forward {
        forward.abort();
    }
    if lease.is_some() && s.require_live_cluster().is_ok() {
        leader::release(&s.db, &handle).await;
    }
    if !running.is_empty() {
        let mut keys: Vec<_> = running.values().cloned().collect();
        keys.sort();
        tracing::info!(tasks = ?keys, "shutdown waits up to 30 s for running scheduled tasks");
    }
    let _ = tokio::time::timeout(Duration::from_secs(30), async {
        while work.join_next().await.is_some() {}
    })
    .await;
    work.shutdown().await;
    // Whatever is still running here will not finish: let another node know.
    // Runs not yet taken stay queued for the next node that can take them.
    if s.require_live_cluster().is_err() {
        return;
    }
    let _ = runs::Entity::update_many()
        .col_expr(runs::Column::State, Expr::value("lost"))
        .col_expr(runs::Column::FinishedAt, Expr::value(crate::db::now()))
        .filter(runs::Column::Node.eq(handle.worker_id()))
        .filter(runs::Column::NodeBoot.eq(handle.boot()))
        .filter(runs::Column::State.eq("running"))
        .filter(runs::Column::TaskKind.eq("builtin"))
        .exec(&s.db)
        .await;
}

/// Read every resident task's assignment into this node's handle.
async fn load_assignments(s: &AppState, handle: &Handle) {
    use crate::entities::scheduler_tasks as tasks;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    let keys: Vec<&str> = registry::tasks()
        .iter()
        .filter(|def| def.kind == registry::Kind::Resident)
        .map(|def| def.key)
        .collect();
    let Ok(rows) = tasks::Entity::find()
        .filter(tasks::Column::Key.is_in(keys))
        .all(&s.db)
        .await
    else {
        return;
    };
    for row in rows {
        let value: serde_json::Value = serde_json::from_str(&row.assignment).unwrap_or_default();
        let Some(nodes) = value["nodes"].as_array() else {
            continue;
        };
        let nodes = nodes.iter().filter_map(serde_json::Value::as_i64).collect();
        handle.set_assignment(&row.key, value["epoch"].as_i64().unwrap_or(0), nodes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn old_loops_skip_scheduled_work_when_active() {
        use crate::entities::locks;
        use sea_orm::EntityTrait;
        for active in [true, false] {
            let (_dir, s) = crate::agents::tests::setup().await;
            s.scheduler.set_active(active);
            let (stop, drain) = watch::channel(false);
            let task = tokio::spawn(crate::deployments::reconciler::run(s.clone(), drain));
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let held =
                locks::Entity::find_by_id(crate::deployments::reconciler::LEASE_NAME.to_owned())
                    .one(&s.db)
                    .await
                    .unwrap()
                    .is_some();
            stop.send(true).unwrap();
            task.await.unwrap();
            assert_eq!(held, !active, "active = {active}");
        }
    }

    #[tokio::test]
    async fn single_node_takes_the_lease_and_its_shards() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let me = s.scheduler.worker_id();
        crate::scheduler::nodes::tests::node(
            &s.db,
            me,
            crate::db::now(),
            Some(serde_json::json!({"boot": s.scheduler.boot(), "scheduler_protocol": 1})),
        )
        .await;
        let (stop, drain) = watch::channel(false);
        let task = tokio::spawn(run(s.clone(), drain));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !(s.scheduler.active()
            && s.scheduler
                .assignment("health.checks")
                .is_some_and(|(_, nodes)| nodes == vec![me]))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "scheduler never became active"
            );
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(s.scheduler.owns("health.checks", 42));
        stop.send(true).unwrap();
        task.await.unwrap();
        // Draining gives the lease up.
        use sea_orm::EntityTrait;
        assert!(
            crate::entities::locks::Entity::find_by_id(leader::LEASE)
                .one(&s.db)
                .await
                .unwrap()
                .is_none_or(|row| row.expires_at <= crate::db::now())
        );
    }

    async fn wait(what: &str, mut done: impl AsyncFnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !done().await {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn stopping_hands_scheduling_over_but_runs_what_was_assigned() {
        use crate::entities::{locks, scheduler_runs as runs};
        use sea_orm::EntityTrait;
        let (_dir, s) = crate::agents::tests::setup().await;
        // Its own boot: the default handle has none.
        let handle = Handle::new(1, "boot".into());
        let s = handle::tests::with_handle(&s, handle.clone());
        nodes::tests::node(
            &s.db,
            1,
            crate::db::now(),
            Some(serde_json::json!({"boot":"boot","scheduler_protocol":1})),
        )
        .await;
        let leads = async || {
            locks::Entity::find_by_id(leader::LEASE)
                .one(&s.db)
                .await
                .unwrap()
                .is_some_and(|row| row.expires_at > crate::db::now())
        };
        let queue = async |id: i64| {
            runs::Entity::insert(runs::ActiveModel {
                id: sea_orm::ActiveValue::Set(id),
                task_kind: sea_orm::ActiveValue::Set("builtin".into()),
                task_key: sea_orm::ActiveValue::Set("retention.prune".into()),
                trigger: sea_orm::ActiveValue::Set("manual".into()),
                node: sea_orm::ActiveValue::Set(1),
                node_boot: sea_orm::ActiveValue::Set("boot".into()),
                state: sea_orm::ActiveValue::Set("queued".into()),
                ..leader::tests::blank()
            })
            .exec(&s.db)
            .await
            .unwrap();
        };
        let state = async |id: i64| {
            runs::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state
        };
        let (stop, drain) = watch::channel(false);
        let task = tokio::spawn(run(s.clone(), drain));
        wait("the node leads", &leads).await;
        handle.stop_claiming();
        wait("the lease is given up", async || !leads().await).await;
        // Assigned just before the leader learned that this node is stopping.
        queue(1).await;
        wait("the assigned run is executed", async || {
            state(1).await == "succeeded"
        })
        .await;
        assert!(!leads().await, "the lease is not taken again");
        stop.send(true).unwrap();
        task.await.unwrap();
        assert!(!leads().await);
    }

    #[tokio::test]
    async fn stopping_leaves_untaken_runs_queued() {
        use crate::entities::scheduler_runs as runs;
        use sea_orm::{ActiveValue::Set, EntityTrait};
        let (_dir, s) = crate::agents::tests::setup().await;
        for (id, state) in [(1, "queued"), (2, "running")] {
            runs::Entity::insert(runs::ActiveModel {
                id: Set(id),
                task_kind: Set("builtin".into()),
                task_key: Set("retention.prune".into()),
                node: Set(s.scheduler.worker_id()),
                node_boot: Set(s.scheduler.boot().into()),
                state: Set(state.into()),
                ..leader::tests::blank()
            })
            .exec(&s.db)
            .await
            .unwrap();
        }
        // No live node row, so the scheduler stays off and takes nothing.
        let (stop, drain) = watch::channel(false);
        let task = tokio::spawn(run(s.clone(), drain));
        tokio::time::sleep(Duration::from_millis(300)).await;
        stop.send(true).unwrap();
        task.await.unwrap();
        for (id, expected) in [(1, "queued"), (2, "lost")] {
            let run = runs::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(run.state, expected);
        }
    }

    use std::time::Duration;

    #[test]
    fn a_failed_node_read_decides_nothing() {
        // One database error must not switch the scheduler off: that would
        // restart the old loops and, at boot, the old start-up recovery.
        assert_eq!(gate_on(&Err(crate::error::ApiError::missing()), 1), None);
        assert_eq!(gate_on(&Ok(Vec::new()), 1), Some(false));
    }

    #[tokio::test]
    async fn an_undecided_start_reports_it() {
        let handle = Handle::new(1, "a".into());
        assert!(!handle.decided_within(Duration::from_millis(20)).await);
        handle.set_active(false);
        assert!(handle.decided_within(Duration::from_millis(20)).await);
    }
    #[tokio::test]
    async fn shutting_down_ends_the_wait_for_a_decision() {
        let handle = Handle::new(1, "a".into());
        let (drain, mut drained) = tokio::sync::watch::channel(false);
        drain.send(true).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(handle.decided_or_drained(&mut drained).await, None);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "no 30 s wait on shutdown"
        );
        handle.set_active(true);
        let (_drain, mut open) = tokio::sync::watch::channel(false);
        assert_eq!(handle.decided_or_drained(&mut open).await, Some(true));
    }
}
