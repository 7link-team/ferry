use crate::{
    db,
    i18n::{Message, StoredText, store_message},
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DatabaseBackend, DatabaseTransaction,
    DbErr, EntityTrait, QueryFilter, Statement, sea_query::Expr,
};

pub(crate) async fn prepare(tx: &DatabaseTransaction) -> Result<(), DbErr> {
    // Scheduler dispatch records, including queued ones, belong to a worker boot.
    for (kind, predicate) in [
        ("pipeline_runs", "state IN ('running', 'cancelling')"),
        (
            "workflow_executions",
            "state IN ('running', 'waiting', 'cancelling')",
        ),
        ("cron_runs", "state = 'running'"),
        ("scheduler_runs", "state IN ('queued', 'running')"),
        ("repository_analysis_jobs", "state = 'running'"),
        ("deployment_revisions", "state = 'running'"),
        ("notification_deliveries", "state = 'sending'"),
        ("push_outbox", "state = 'leased'"),
        (
            "ai_turns",
            "state IN ('running', 'stopping', 'waiting', 'held')",
        ),
    ] {
        finish(tx, kind, predicate, true).await?;
    }

    let now = db::now();
    tx.execute_unprepared(&format!(
        "UPDATE ai_chat_queue SET state = 'paused', editing_token = '', editing_until = 0, \
         reason = CASE WHEN EXISTS (SELECT 1 FROM ai_turn_steers s \
           WHERE s.id = ai_chat_queue.steer_id AND s.state = 'sending') \
           THEN 'unconfirmed' ELSE 'conversations.interrupted' END, \
         updated_at = {now}, updated_by = 0, version = version + 1 WHERE state = 'steering'"
    ))
    .await?;
    // Settling a legacy pending steer normally queues a new turn. A restore must leave that choice to its author.
    tx.execute_unprepared(&format!(
        "UPDATE ai_turn_steers SET state = CASE WHEN state = 'sending' THEN 'unconfirmed' ELSE 'returned' END, \
         updated_at = {now}, updated_by = 0 WHERE state IN ('pending', 'sending')"
    )).await?;
    tx.execute_unprepared(&format!(
        "UPDATE ai_chat_worktrees SET state = CASE state WHEN 'pending' THEN 'failed' \
         WHEN 'recycling' THEN 'ready' WHEN 'restoring' THEN 'recycled' ELSE state END, \
         updated_at = {now}, updated_by = 0, version = version + 1 WHERE id IN \
         (SELECT worktree_id FROM conversation_worktree_operations WHERE active_slot IS NOT NULL)"
    ))
    .await?;
    tx.execute_unprepared(&format!(
        "UPDATE conversation_worktree_operations SET state = 'failed', error_code = 'binding_changed', \
         active_slot = NULL, lease_owner = NULL, lease_until = 0, updated_at = {now}, updated_by = 0, \
         version = version + 1 WHERE active_slot IS NOT NULL"
    )).await?;
    Ok(())
}

pub(super) async fn finish_unselected(
    tx: &DatabaseTransaction,
    kind: &str,
    predicate: &str,
) -> Result<(), DbErr> {
    if kind == "ai_relay_summaries" {
        tx.execute_unprepared(&format!("DELETE FROM ai_relay_summaries WHERE {predicate}"))
            .await?;
        return Ok(());
    }
    finish(tx, kind, predicate, false).await
}

async fn finish(
    tx: &DatabaseTransaction,
    kind: &str,
    predicate: &str,
    interrupted: bool,
) -> Result<(), DbErr> {
    let now = db::now();
    let reason = if interrupted {
        "restore.interruptedWork"
    } else {
        "restore.skippedWork"
    };
    let message = || store_message(&Message::new(reason));
    let output = || StoredText::from_message(Message::new(reason)).stored();
    let parameter = if tx.get_database_backend() == DatabaseBackend::Postgres {
        "$1"
    } else {
        "?"
    };
    let (update, value) = match kind {
        "pipeline_runs" => {
            for table in ["pipeline_run_jobs", "pipeline_run_steps"] {
                tx.execute_unprepared(&format!(
                    "UPDATE {table} SET state = CASE WHEN state = 'queued' THEN 'skipped' ELSE 'cancelled' END, \
                     finished_at = {now} WHERE state IN ('queued', 'running', 'waiting', 'approved', 'cancelling') \
                     AND run_id IN (SELECT id FROM pipeline_runs WHERE {predicate})"
                )).await?;
            }
            (
                format!("state = 'cancelled', finished_at = {now}, lease_owner = ''"),
                None,
            )
        }
        "workflow_executions" => {
            tx.execute_raw(Statement::from_sql_and_values(
                tx.get_database_backend(),
                format!(
                    "UPDATE workflow_node_runs SET state = 'failed', error = {parameter}, \
                         finished_at = {now}, finished_by = 0, version = version + 1 \
                         WHERE state IN ('running', 'waiting') \
                         AND execution_id IN (SELECT id FROM workflow_executions WHERE {predicate})"
                ),
                [message().into()],
            ))
            .await?;
            // A failed execution can be retried through the ordinary workflow API.
            let state = if interrupted { "failed" } else { "cancelled" };
            (
                format!(
                    "state = '{state}', end_reason = {parameter}, finished_at = {now}, \
                       finished_by = 0, lease_owner = '', version = version + 1"
                ),
                Some(reason.to_owned()),
            )
        }
        "cron_runs" => (
            format!(
                "state = 'failed', output = {parameter}, finished_at = {now}, \
                                 updated_at = {now}, version = version + 1"
            ),
            Some(output()),
        ),
        "scheduler_runs" => (
            format!("state = 'failed', message = {parameter}, finished_at = {now}"),
            Some(message()),
        ),
        "repository_analysis_jobs" => {
            tx.execute_raw(Statement::from_sql_and_values(
                tx.get_database_backend(),
                format!("UPDATE repository_analysis_sources SET state = 'failed', last_error = {parameter} \
                         WHERE state <> 'unavailable' AND id IN \
                         (SELECT id FROM repository_analysis_jobs WHERE {predicate})"),
                [message().into()],
            )).await?;
            // Both claim paths check retry_at. An explicit collection request clears it.
            (
                format!(
                    "state = 'failed', last_error = {parameter}, retry_at = {}, \
                      lease_owner = '', lease_until = 0, cursor = '', updated_at = {now}",
                    i64::MAX
                ),
                Some(message()),
            )
        }
        "deployment_revisions" => {
            let state = if interrupted {
                "needs-review"
            } else {
                "failed"
            };
            tx.execute_unprepared(&format!(
                "UPDATE deployments SET state = '{state}', updated_at = {now}, version = version + 1 \
                 WHERE state IN ('queued', 'running') AND EXISTS (SELECT 1 FROM deployment_revisions \
                 WHERE deployment_id = deployments.id AND number = deployments.revision_number AND {predicate})"
            )).await?;
            let uncertain =
                StoredText::from_message(Message::new("deployment.output.targetUncertain"))
                    .stored();
            let skipped =
                StoredText::from_message(Message::new("deployment.output.skipped")).stored();
            for (from, to, detail) in [
                ("running", "needs-review", uncertain),
                ("pending", "skipped", skipped),
            ] {
                tx.execute_raw(Statement::from_sql_and_values(
                    tx.get_database_backend(),
                    format!("UPDATE deployment_revision_targets SET state = '{to}', finished_at = {now}, output = {parameter} \
                             WHERE state = '{from}' AND revision_id IN (SELECT id FROM deployment_revisions WHERE {predicate})"),
                    [detail.into()],
                )).await?;
            }
            (
                format!(
                    "state = 'failed', output = {parameter}, finished_at = {now}, updated_at = {now}, version = version + 1"
                ),
                Some(output()),
            )
        }
        "notification_deliveries" => {
            let state = if interrupted { "unknown" } else { "failed" };
            (
                format!(
                    "state = '{state}', result = {parameter}, updated_at = {now}, updated_by = 0, version = version + 1"
                ),
                Some(message()),
            )
        }
        "push_outbox" => {
            let (state, code) = if interrupted {
                ("dead", "unknown")
            } else {
                ("cancelled", "disabled")
            };
            if interrupted {
                tx.execute_unprepared(&format!(
                    "UPDATE notification_attempts SET outcome = 'unknown', reason_code = 'unknown', \
                     finished_at = {now}, finished_by = 0 WHERE outcome = 'started' \
                     AND outbox_id IN (SELECT id FROM push_outbox WHERE {predicate})"
                )).await?;
            }
            (
                format!(
                    "state = '{state}', last_code = '{code}', lease_owner = NULL, lease_until = 0, \
                      updated_at = {now}, updated_by = 0, version = version + 1"
                ),
                None,
            )
        }
        "ai_turns" => {
            if interrupted {
                settle_turn_links(tx, predicate, now).await?;
            }
            let state = if interrupted {
                "interrupted"
            } else {
                "cancelled"
            };
            (
                format!(
                    "state = '{state}', error = {parameter}, lease_owner = '', expires_at = 0, \
                      updated_at = {now}, version = version + 1"
                ),
                Some(message()),
            )
        }
        "ai_chat_queue" => (
            format!(
                "state = 'paused', reason = 'conversations.interrupted', \
                                   editing_token = '', editing_until = 0, updated_at = {now}, \
                                   updated_by = 0, version = version + 1"
            ),
            None,
        ),
        _ => return Err(DbErr::Custom(format!("Unknown restored work table {kind}"))),
    };
    let sql = format!("UPDATE {kind} SET {update} WHERE {predicate}");
    if let Some(value) = value {
        tx.execute_raw(Statement::from_sql_and_values(
            tx.get_database_backend(),
            sql,
            [value.into()],
        ))
        .await?;
    } else {
        tx.execute_unprepared(&sql).await?;
    }
    if kind == "push_outbox" {
        tx.execute_unprepared(&format!(
            "UPDATE notification_requests SET finished_at = {now}, finished_by = 0 \
             WHERE finished_at IS NULL AND EXISTS (SELECT 1 FROM push_outbox \
                 WHERE notification_id = notification_requests.id) \
             AND NOT EXISTS (SELECT 1 FROM push_outbox WHERE notification_id = notification_requests.id \
                 AND state IN ('pending', 'leased'))"
        )).await?;
    }
    Ok(())
}

async fn settle_turn_links(
    tx: &DatabaseTransaction,
    predicate: &str,
    now: i64,
) -> Result<(), DbErr> {
    use crate::entities::ai_turns;
    tx.execute_unprepared(&format!(
        "UPDATE ai_conversations SET native_session_id = '', updated_at = {now}, version = version + 1 \
         WHERE native_session_id <> '' AND id IN (SELECT conversation_id FROM ai_turns WHERE {predicate})"
    )).await?;
    tx.execute_unprepared(&format!(
        "UPDATE ai_chat_agents SET native_session_id = '' WHERE id IN (SELECT chat_agent_id FROM ai_chat_turns \
         WHERE id IN (SELECT id FROM ai_turns WHERE {predicate}))"
    )).await?;
    tx.execute_unprepared(&format!(
        "UPDATE ai_chat_actions SET state = 'expired', decided_at = {now}, decided_by = 0 WHERE state = 'pending' \
         AND turn_id IN (SELECT id FROM ai_turns WHERE {predicate})"
    )).await?;
    for row in ai_turns::Entity::find()
        .filter(Expr::cust(predicate.to_owned()))
        .all(tx)
        .await?
    {
        let decisions = crate::conversations::run::settle_restored_decisions(&row.decisions);
        if decisions != row.decisions {
            ai_turns::ActiveModel {
                id: Set(row.id),
                decisions: Set(decisions),
                ..Default::default()
            }
            .update(tx)
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{
        ai_chat_worktrees, conversation_worktree_operations, notification_deliveries,
        scheduler_runs,
    };
    use sea_orm::TransactionTrait;

    #[tokio::test]
    async fn interrupted_worktree_operation_releases_its_slot() {
        let (_dir, s) = crate::agents::tests::setup().await;
        s.db.execute_unprepared(
            "INSERT INTO ai_chat_worktrees (id, workspace_id, conversation_id, chat_agent_id, agent_id, sponsor_id, \
               current_slot, host_id, installation_id, repo_identity, branch, source_json, state, created_at, updated_at) \
               VALUES (1, 1, 1, 0, 1, 1, 1, 1, 'old', 'repository', 'branch', '{}', 'pending', 1, 1)"
        ).await.unwrap();
        s.db.execute_unprepared(
            "INSERT INTO conversation_worktree_operations (operation_id, workspace_id, conversation_id, actor_id, request_id, \
               fingerprint, active_slot, state, lease_owner, lease_until, worktree_id, action, intent_json, created_at, updated_at) \
               VALUES (1, 1, 1, 1, 'old-request', 'old-fingerprint', 1, 'issued', 'old-lease', 100, 1, 'create', '{}', 1, 1)"
        ).await.unwrap();
        let tx = s.db.begin().await.unwrap();
        prepare(&tx).await.unwrap();
        tx.commit().await.unwrap();

        let tree = ai_chat_worktrees::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let op = conversation_worktree_operations::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tree.state, "failed");
        assert_eq!(op.state, "failed");
        assert_eq!(op.active_slot, None);
        assert_eq!((op.lease_owner, op.lease_until), (None, 0));
    }

    #[test]
    fn interrupted_turn_choices_are_visible_and_release_the_admission_lock() {
        let original = serde_json::json!({
            "question": {"tool":"ferry_ask_user", "resolved":"paused"},
            "approval": {"tool":"deploy"},
            "previous": {"tool":"read", "decision":true, "continuing":true}
        });
        let settled = crate::conversations::run::settle_restored_decisions(&original.to_string());
        assert!(!crate::conversations::admission::unresolved(&settled));
        let value: serde_json::Value = serde_json::from_str(&settled).unwrap();
        assert_eq!(value["question"]["resolved"], "abandoned");
        assert_eq!(value["approval"]["resolved"], "dismissed");
        assert_eq!(value["previous"]["decision"], true);
    }

    #[tokio::test]
    async fn interrupted_scheduler_work_is_finished_and_retained_as_history() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let now = db::now();
        s.db.execute_unprepared(&format!(
            "INSERT INTO scheduler_runs (id, task_key, state, scheduled_at, message) VALUES \
             (1, 'retention.prune', 'running', {}, ''), (2, 'retention.prune', 'queued', {now}, '')",
            now - 360 * 86_400_000_i64,
        )).await.unwrap();
        let tx = s.db.begin().await.unwrap();
        prepare(&tx).await.unwrap();
        tx.commit().await.unwrap();
        let interrupted = scheduler_runs::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(interrupted.state, "failed");
        assert!(interrupted.finished_at >= now);
        assert_eq!(
            crate::i18n::decode_stored(&interrupted.message)
                .unwrap()
                .key,
            "restore.interruptedWork"
        );

        crate::scheduler::retention::prune_scheduler_runs(&s)
            .await
            .unwrap();
        assert!(
            scheduler_runs::Entity::find_by_id(1)
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            scheduler_runs::Entity::find_by_id(2)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "failed"
        );
    }

    #[tokio::test]
    async fn interrupted_delivery_outcome_is_unknown_and_unselected_delivery_is_failed() {
        let (_dir, s) = crate::agents::tests::setup().await;
        s.db.execute_unprepared(
            "INSERT INTO notification_deliveries (id, source, source_id, client_id, request_hash, state, subject, body, result) VALUES \
             (1, 'manual', '', 'one', '', 'sending', '', '', ''), \
             (2, 'manual', '', 'two', '', 'pending', '', '', '')"
        ).await.unwrap();
        let tx = s.db.begin().await.unwrap();
        prepare(&tx).await.unwrap();
        finish_unselected(&tx, "notification_deliveries", "state = 'pending'")
            .await
            .unwrap();
        tx.commit().await.unwrap();

        for (id, state, reason) in [
            (1, "unknown", "restore.interruptedWork"),
            (2, "failed", "restore.skippedWork"),
        ] {
            let row = notification_deliveries::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.state, state);
            assert_eq!(crate::i18n::decode_stored(&row.result).unwrap().key, reason);
        }
    }
}
