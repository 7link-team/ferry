//! Built-in tasks the scheduler knows about. Admins may change schedule,
//! routing (within `routings`) and the declared parameters, never the code.
use super::routing::Routing;
use crate::{error::Result, state::AppState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Each trigger is one execution on the node(s) routing picks.
    Periodic,
    /// Every node keeps its own loop and handles the items of its shard.
    Resident,
}

pub type Handler = fn(AppState, Ctx) -> futures::future::BoxFuture<'static, Result<()>>;

pub struct Ctx {
    pub key: &'static str,
    pub shard: Option<(u32, u32)>,
    pub params: serde_json::Value,
    pub deadline: tokio::time::Instant,
    pub cancel: tokio::sync::watch::Receiver<bool>,
}

pub struct TaskDef {
    pub key: &'static str,
    pub kind: Kind,
    pub interval_ms: i64,
    pub min_interval_ms: i64,
    pub routing: Routing,
    pub routings: &'static [Routing],
    pub timeout_ms: i64,
    pub params: &'static [&'static str],
    pub handler: Option<Handler>,
}

const ONE: &[Routing] = &[
    Routing::Failover,
    Routing::First,
    Routing::RoundRobin,
    Routing::ConsistentHash,
];
const SHARDS: &[Routing] = &[Routing::ShardBroadcast];

const fn periodic(key: &'static str, interval_ms: i64, min_interval_ms: i64) -> TaskDef {
    TaskDef {
        key,
        kind: Kind::Periodic,
        interval_ms,
        min_interval_ms,
        routing: Routing::Failover,
        routings: ONE,
        timeout_ms: 300_000,
        params: &[],
        handler: None,
    }
}

const fn resident(key: &'static str) -> TaskDef {
    TaskDef {
        key,
        kind: Kind::Resident,
        interval_ms: 0,
        min_interval_ms: 0,
        routing: Routing::ShardBroadcast,
        routings: SHARDS,
        timeout_ms: 0,
        params: &[],
        handler: None,
    }
}

macro_rules! handler {
    (|$s:ident| $body:expr) => {
        Some(|$s: AppState, _ctx: Ctx| Box::pin(async move { $body }))
    };
}

/// Conversation housekeeping resumes waiting turns every 6th round, as before.
static HOUSEKEEPING_ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const fn with(task: TaskDef, handler: Option<Handler>) -> TaskDef {
    TaskDef { handler, ..task }
}

static TASKS: [TaskDef; 13] = [
    with(
        periodic("deployments.reconcile", 15_000, 5_000),
        handler!(|s| crate::deployments::reconciler::reconcile_once(&s).await),
    ),
    with(
        periodic("holes.probe", 15_000, 5_000),
        handler!(|s| crate::holes::probe_task(&s).await),
    ),
    with(
        periodic("retention.prune", 60_000, 60_000),
        handler!(|s| super::retention::prune(&s).await),
    ),
    TaskDef {
        routing: Routing::Leader,
        routings: &[Routing::Leader],
        handler: handler!(|s| crate::cron_jobs::dispatch(&s, &s.scheduler).await),
        ..periodic("cron.dispatch", 1_000, 1_000)
    },
    with(
        periodic("insights.schedule", 2_000, 1_000),
        handler!(|s| crate::repositories::analysis::insights::schedule_due(&s).await),
    ),
    with(
        periodic("repositories.discover", 2_000, 1_000),
        handler!(|s| crate::repositories::analysis::discover_due(&s).await),
    ),
    with(
        periodic("marketplace.sync", 60_000, 30_000),
        handler!(|s| crate::marketplace::platform::sync_due(&s).await),
    ),
    with(
        periodic("conversations.housekeeping", 5_000, 1_000),
        handler!(|s| {
            let round = HOUSEKEEPING_ROUND.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::conversations::run::housekeeping(&s, round).await;
            Ok(())
        }),
    ),
    with(
        periodic("recovery.orphans", 30_000, 10_000),
        handler!(|s| super::orphans::recover(&s).await),
    ),
    with(
        periodic("collaboration.automation", 3_600_000, 60_000),
        handler!(|s| crate::collaboration::automation::scan_due(&s).await),
    ),
    resident("alerts.evaluate"),
    resident("health.checks"),
    resident("repositories.poll"),
];

pub fn tasks() -> &'static [TaskDef] {
    &TASKS
}

pub fn find(key: &str) -> Option<&'static TaskDef> {
    tasks().iter().find(|task| task.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_periodic_task_has_a_handler() {
        for task in tasks() {
            if task.kind == Kind::Periodic {
                assert!(task.handler.is_some(), "{}", task.key);
            }
        }
    }

    #[test]
    fn keys_are_unique_and_defaults_allowed() {
        let mut keys: Vec<_> = tasks().iter().map(|task| task.key).collect();
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count);
        assert_eq!(count, 13);
        for task in tasks() {
            assert!(task.routings.contains(&task.routing), "{}", task.key);
            match task.kind {
                Kind::Periodic => assert!(
                    task.interval_ms >= task.min_interval_ms && task.min_interval_ms > 0,
                    "{}",
                    task.key
                ),
                Kind::Resident => assert_eq!(task.routing, Routing::ShardBroadcast, "{}", task.key),
            }
        }
        assert_eq!(find("cron.dispatch").unwrap().routings, &[Routing::Leader]);
        assert_eq!(find("deployments.reconcile").unwrap().interval_ms, 15_000);
        assert!(find("nope").is_none());
    }
}
