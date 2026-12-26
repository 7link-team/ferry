//! `retention.prune`: every history clean-up the old loops did once a minute
//! on every node, now on one node per trigger.

use crate::{error::Result, state::AppState};
use futures::future::BoxFuture;
use std::sync::atomic::{AtomicU64, Ordering};

/// Repository event pruning is heavier and was every 10 minutes before.
const POLLING_EVERY: u64 = 10;
static ROUND: AtomicU64 = AtomicU64::new(0);

/// One `retention.prune` trigger. Every step runs even when one fails.
pub async fn prune(s: &AppState) -> Result<()> {
    let polling = ROUND.fetch_add(1, Ordering::Relaxed) % POLLING_EVERY == 0;
    let mut steps: Vec<(&'static str, BoxFuture<'_, Result<()>>)> = vec![
        (
            "pipeline history",
            Box::pin(crate::maintenance::prune_history(s, false)),
        ),
        (
            "pipeline artifacts",
            Box::pin(crate::pipelines::artifacts::prune_expired(s)),
        ),
        (
            "deployment history",
            Box::pin(crate::maintenance::prune_history(s, true)),
        ),
        ("cron runs", Box::pin(crate::cron_jobs::prune(s))),
        (
            "collaboration files",
            Box::pin(crate::collaboration::knowledge::prune_unused_files(s)),
        ),
        ("scheduler runs", Box::pin(prune_scheduler_runs(s))),
        (
            "sign-in history",
            Box::pin(crate::accounts::logins::prune(s)),
        ),
        (
            "IP location updates",
            Box::pin(crate::geoip::history::prune(s)),
        ),
        (
            "alert events",
            Box::pin(crate::notifications::alerts::prune(s)),
        ),
        (
            "health observations",
            Box::pin(async move {
                crate::monitoring::prune_observations(s).await;
                Ok(())
            }),
        ),
    ];
    if polling {
        steps.push((
            "repository events",
            Box::pin(crate::repositories::monitor::polling::prune(s)),
        ));
    }
    run_steps(steps).await
}

/// Scheduler run records live as long as platform monitor history.
pub(crate) async fn prune_scheduler_runs(s: &AppState) -> Result<()> {
    use crate::entities::{platform_state, scheduler_runs as runs};
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    let stored = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .and_then(|row| row.monitor_config);
    let days = crate::platform_monitor::retention::Limits::read(stored.as_deref())
        .unwrap_or_default()
        .days as i64;
    runs::Entity::delete_many()
        .filter(runs::Column::ScheduledAt.lt(crate::db::now() - days * 86_400_000))
        .filter(runs::Column::State.is_not_in(["queued", "running"]))
        .exec(&s.db)
        .await?;
    Ok(())
}

/// Runs each step in order, logs each failure and reports them together.
async fn run_steps(steps: Vec<(&'static str, BoxFuture<'_, Result<()>>)>) -> Result<()> {
    let mut failed = Vec::new();
    for (name, step) in steps {
        if let Err(error) = step.await {
            tracing::warn!(%error, step = name, "history clean-up step failed");
            failed.push(format!("{name}: {}", error.stored()));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(crate::error::ApiError::raw(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            failed.join("; "),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn scheduler_runs_past_the_monitor_retention_are_pruned() {
        use crate::entities::scheduler_runs as runs;
        use sea_orm::{EntityTrait, PaginatorTrait};
        let (_dir, s) = crate::agents::tests::setup().await;
        let handle = crate::scheduler::Handle::new(3, "b".into());
        let now = crate::db::now();
        for at in [now - 40 * 86_400_000, now - 86_400_000] {
            crate::scheduler::leader::insert(
                &s.db,
                &handle,
                "retention.prune",
                3,
                "b",
                None,
                "failed",
                "",
                "schedule",
                at,
            )
            .await
            .unwrap();
        }
        prune_scheduler_runs(&s).await.unwrap();
        // Default monitor retention is 30 days.
        assert_eq!(runs::Entity::find().count(&s.db).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn retention_task_runs_every_step_even_if_one_fails() {
        let ran = Arc::new(AtomicUsize::new(0));
        let step = |fail: bool| {
            let ran = ran.clone();
            Box::pin(async move {
                ran.fetch_add(1, Ordering::SeqCst);
                if fail {
                    Err(crate::error::ApiError::bad("boom"))
                } else {
                    Ok(())
                }
            }) as futures::future::BoxFuture<'static, crate::error::Result<()>>
        };
        let result = run_steps(vec![
            ("first", step(false)),
            ("broken", step(true)),
            ("last", step(false)),
        ])
        .await;
        assert_eq!(ran.load(Ordering::SeqCst), 3);
        let error = result.unwrap_err();
        assert!(format!("{error:?}").contains("broken"), "{error:?}");
    }

    #[tokio::test]
    async fn retention_task_runs_against_a_real_database() {
        let (_dir, s) = crate::agents::tests::setup().await;
        prune(&s).await.unwrap();
        prune(&s).await.unwrap();
    }
}
