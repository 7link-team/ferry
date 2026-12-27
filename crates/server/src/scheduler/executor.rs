//! Every node: receive dispatches (in process or over NATS), pick up runs
//! queued for this node, and run the task's handler.
use super::{
    Dispatch, Handle,
    leader::{self, KEPT_FROM_MS},
    registry::{self, Ctx, Handler},
};
use crate::{
    entities::{scheduler_runs as runs, scheduler_tasks as tasks},
    state::AppState,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
use std::time::Duration;

/// Run one dispatch with the task's registered handler.
pub async fn execute(s: &AppState, handle: &Handle, dispatch: Dispatch) {
    if s.require_live_cluster().is_err() {
        return;
    }
    let Some(handler) = registry::find(&dispatch.key).and_then(|def| def.handler) else {
        return no_handler(s, handle, &dispatch).await;
    };
    execute_with(s, handle, dispatch, handler).await;
}

async fn no_handler(s: &AppState, handle: &Handle, dispatch: &Dispatch) {
    let message = stored(&crate::i18n::Message::new("scheduler.noHandler"));
    if dispatch.run_id > 0 {
        let _ = finish(s, dispatch.run_id, "failed", &message).await;
    } else {
        let _ = leader::insert(
            &s.db,
            handle,
            &dispatch.key,
            handle.worker_id(),
            handle.boot(),
            dispatch.shard,
            "failed",
            &message,
            "schedule",
            crate::db::now(),
        )
        .await;
    }
}

fn stored(message: &crate::i18n::Message) -> String {
    crate::i18n::store_message(message)
}

/// Longest error text kept on a run.
const MESSAGE_LIMIT: usize = 2_000;

fn error_text(error: &crate::error::ApiError) -> String {
    let text = match &error.2 {
        Some(message) => stored(message),
        None => error.1.clone(),
    };
    text.chars().take(MESSAGE_LIMIT).collect()
}

async fn finish(s: &AppState, id: i64, state: &str, message: &str) -> crate::error::Result<()> {
    s.require_live_cluster()?;
    let mut update = runs::Entity::update_many()
        .col_expr(runs::Column::State, Expr::value(state))
        .col_expr(runs::Column::FinishedAt, Expr::value(crate::db::now()))
        .col_expr(runs::Column::Message, Expr::value(message))
        .filter(runs::Column::Id.eq(id));
    if s.cluster
        .as_ref()
        .is_some_and(|c| c.transport_name() == "direct")
    {
        update = update
            .filter(runs::Column::Node.eq(s.scheduler.worker_id()))
            .filter(runs::Column::NodeBoot.eq(s.scheduler.boot()))
            .filter(runs::Column::State.is_in(["queued", "running"]));
    }
    update.exec(&s.db).await?;
    Ok(())
}

/// Run one dispatch with `handler` (tests pass their own).
pub async fn execute_with(s: &AppState, handle: &Handle, dispatch: Dispatch, handler: Handler) {
    let Some(def) = registry::find(&dispatch.key) else {
        return;
    };
    let settings = tasks::Entity::find_by_id(def.key)
        .one(&s.db)
        .await
        .ok()
        .flatten();
    let interval = settings
        .as_ref()
        .and_then(leader::interval_ms)
        .unwrap_or(def.interval_ms);
    let timeout_ms = settings
        .as_ref()
        .map(|row| row.timeout_ms)
        .unwrap_or(def.timeout_ms)
        .max(1_000);
    let keep_success = settings
        .as_ref()
        .map(|row| row.log_success != 0)
        .unwrap_or(false);
    if s.require_live_cluster().is_err() {
        return;
    }
    if !crate::members::health::scheduler_clock_ok(&s.db, s.cluster.as_deref())
        .await
        .unwrap_or(false)
    {
        let manual = dispatch.run_id > 0
            && runs::Entity::find_by_id(dispatch.run_id)
                .one(&s.db)
                .await
                .is_ok_and(|run| run.is_some_and(|run| run.trigger == "manual"));
        if !manual {
            return;
        }
    }
    if dispatch.run_id > 0 {
        // Only the node the run was given to takes it, and only once.
        let claimed = runs::Entity::update_many()
            .col_expr(runs::Column::State, Expr::value("running"))
            .col_expr(runs::Column::StartedAt, Expr::value(crate::db::now()))
            .filter(runs::Column::Id.eq(dispatch.run_id))
            .filter(runs::Column::State.eq("queued"))
            .filter(runs::Column::Node.eq(handle.worker_id()))
            .filter(runs::Column::NodeBoot.eq(handle.boot()))
            .exec(&s.db)
            .await
            .map(|result| result.rows_affected == 1)
            .unwrap_or(false);
        if !claimed {
            return;
        }
    } else if !handle.begin(def.key) {
        // The previous unrecorded trigger is still running here.
        return;
    }
    if s.require_live_cluster().is_err() {
        return;
    }
    let (_cancel, cancel) = tokio::sync::watch::channel(false);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms as u64);
    let ctx = Ctx {
        key: def.key,
        shard: dispatch.shard,
        params: dispatch.params,
        deadline,
        cancel,
    };
    let started = std::time::Instant::now();
    let result = tokio::time::timeout_at(deadline, handler(s.clone(), ctx)).await;
    if s.require_live_cluster().is_err() {
        return;
    }
    let elapsed = started.elapsed().as_millis() as i64;
    if dispatch.run_id == 0 {
        handle.end(def.key);
    }
    let (state, message) = match &result {
        Ok(Ok(())) if dispatch.run_id == 0 && elapsed > interval => (
            "succeeded",
            stored(&crate::i18n::Message::new("scheduler.slow")),
        ),
        Ok(Ok(())) => ("succeeded", String::new()),
        Ok(Err(error)) => ("failed", error_text(error)),
        Err(_) => (
            "timeout",
            stored(&crate::i18n::Message::new("scheduler.timeout")),
        ),
    };
    handle.record(def.key, state == "succeeded", elapsed);
    if state != "succeeded" {
        tracing::warn!(task = def.key, %message, "scheduled task did not succeed");
    }
    if dispatch.run_id > 0 {
        let drop_success = state == "succeeded" && interval < KEPT_FROM_MS && !keep_success;
        // A manual run is kept: someone asked for it and looks for its result.
        let dropped = drop_success
            && runs::Entity::delete_many()
                .filter(runs::Column::Id.eq(dispatch.run_id))
                .filter(runs::Column::Trigger.ne("manual"))
                .exec(&s.db)
                .await
                .is_ok_and(|done| done.rows_affected > 0);
        if !dropped {
            let _ = finish(s, dispatch.run_id, state, &message).await;
        }
    } else if state != "succeeded" || !message.is_empty() {
        let _ = leader::insert(
            &s.db,
            handle,
            def.key,
            handle.worker_id(),
            handle.boot(),
            dispatch.shard,
            state,
            &message,
            "schedule",
            crate::db::now(),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::leader::tests::executor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn counting(
        _: AppState,
        _: Ctx,
    ) -> futures::future::BoxFuture<'static, crate::error::Result<()>> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    static ONCE: AtomicUsize = AtomicUsize::new(0);
    fn once(_: AppState, _: Ctx) -> futures::future::BoxFuture<'static, crate::error::Result<()>> {
        ONCE.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn failing(
        _: AppState,
        _: Ctx,
    ) -> futures::future::BoxFuture<'static, crate::error::Result<()>> {
        Box::pin(async {
            Err(crate::error::ApiError::raw(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "boom".into(),
            ))
        })
    }

    async fn queued(s: &AppState, handle: &Handle, key: &str) -> i64 {
        leader::seed(&s.db).await.unwrap();
        leader::insert(
            &s.db,
            handle,
            key,
            handle.worker_id(),
            handle.boot(),
            None,
            "queued",
            "",
            "schedule",
            crate::db::now(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn recorded_run_executes_once_even_if_dispatched_twice() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let handle = Handle::new(7, "x".into());
        let id = queued(&s, &handle, "marketplace.sync").await;
        let dispatch = Dispatch {
            key: "marketplace.sync".into(),
            run_id: id,
            shard: None,
            params: serde_json::json!({}),
        };
        // Its own counter: other tests run `counting` in parallel.
        execute_with(&s, &handle, dispatch.clone(), once).await;
        execute_with(&s, &handle, dispatch, once).await;
        assert_eq!(ONCE.load(Ordering::SeqCst), 1);
        // 60 s task without log_success: a success leaves no row.
        assert!(
            runs::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
        assert!(handle.counters()["marketplace.sync"]["ok"].as_u64() >= Some(1));
    }

    #[tokio::test]
    async fn a_manual_run_keeps_its_success() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let handle = Handle::new(7, "x".into());
        leader::seed(&s.db).await.unwrap();
        let id = leader::insert(
            &s.db,
            &handle,
            "retention.prune",
            handle.worker_id(),
            handle.boot(),
            None,
            "queued",
            "",
            "manual",
            crate::db::now(),
        )
        .await
        .unwrap();
        let dispatch = Dispatch {
            key: "retention.prune".into(),
            run_id: id,
            shard: None,
            params: serde_json::json!({}),
        };
        execute_with(&s, &handle, dispatch, counting).await;
        // Someone asked for this run: its result stays visible.
        let run = runs::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.state, "succeeded");
    }

    #[tokio::test]
    async fn a_run_for_another_node_is_not_taken() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let handle = Handle::new(7, "x".into());
        let id = queued(&s, &handle, "marketplace.sync").await;
        let other = Handle::new(8, "y".into());
        execute_with(
            &s,
            &other,
            Dispatch {
                key: "marketplace.sync".into(),
                run_id: id,
                shard: None,
                params: serde_json::json!({}),
            },
            failing,
        )
        .await;
        assert_eq!(
            runs::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "queued"
        );
    }

    #[tokio::test]
    async fn sub_minute_failures_are_recorded_and_successes_are_not() {
        let (_dir, s) = crate::agents::tests::setup().await;
        leader::seed(&s.db).await.unwrap();
        let handle = Handle::new(7, "x".into());
        let dispatch = Dispatch {
            key: "holes.probe".into(),
            run_id: 0,
            shard: None,
            params: serde_json::json!({}),
        };
        execute_with(&s, &handle, dispatch.clone(), counting).await;
        assert!(
            runs::Entity::find()
                .filter(runs::Column::TaskKey.eq("holes.probe"))
                .all(&s.db)
                .await
                .unwrap()
                .is_empty()
        );
        execute_with(&s, &handle, dispatch, failing).await;
        let rows = runs::Entity::find()
            .filter(runs::Column::TaskKey.eq("holes.probe"))
            .all(&s.db)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].state.as_str(), rows[0].node), ("failed", 7));
        assert!(rows[0].message.contains("boom"));
    }

    #[tokio::test]
    async fn a_task_without_handler_fails_its_run() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let handle = Handle::new(7, "x".into());
        let id = queued(&s, &handle, "alerts.evaluate").await;
        execute(
            &s,
            &handle,
            Dispatch {
                key: "alerts.evaluate".into(),
                run_id: id,
                shard: None,
                params: serde_json::json!({}),
            },
        )
        .await;
        assert_eq!(
            runs::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "failed"
        );
        let _ = executor(7, "x");
    }
}
