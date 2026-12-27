//! Recipient access is evaluated against the current business resource, never a cached grant.
use super::settings::database;
use crate::{
    accounts::workspace::Scope,
    definitions::access::Operation,
    entities::{
        ai_turns, notification_requests as requests, pipeline_run_jobs as jobs,
        session_refresh_tokens as grants, sessions, users, workspace_members as members,
    },
    error::{ApiError, Result},
    snowflake::Id,
};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter};
use serde_json::{Value, json};

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::IntoActiveModel;

    #[tokio::test]
    async fn refresh_grants_only_extend_background_eligibility_for_the_same_session() {
        let (_dir, s) = crate::agents::tests::setup().await;
        sessions::Entity::insert(
            sessions::Model {
                id: 88,
                user_id: 1,
                workspace_id: 1,
                token_hash: "a".repeat(64),
                created_at: 1,
                seen_at: 1,
                expires_at: 10,
                ip: String::new(),
                user_agent: String::new(),
                client_kind: None,
                client_version: None,
                client_build: None,
                client_info: None,
                client_changed_at: 0,
                client_changed_by: 0,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        assert!(session(&s.db, 1, 88, 9).await.unwrap());
        assert!(!session(&s.db, 1, 88, 10).await.unwrap());
        grants::Entity::insert(
            grants::Model {
                session_id: 88,
                token_hash: "b".repeat(64),
                previous_hash: None,
                access_ttl_ms: 60000,
                created_at: 1,
                created_by: 1,
                rotated_at: 1,
                rotated_by: 1,
                expires_at: 20,
                expires_by: 0,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        assert!(session(&s.db, 1, 88, 19).await.unwrap());
        assert!(!session(&s.db, 2, 88, 19).await.unwrap());
        assert!(!session(&s.db, 1, 88, 20).await.unwrap());
        let row = sessions::Entity::find_by_id(88)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.seen_at, row.expires_at), (1, 10));
        assert!(member(&s.db, 1, 1, 1).await.unwrap());
        assert!(!member(&s.db, 1, 1, 2).await.unwrap());
        assert!(!member(&s.db, 2, 1, 1).await.unwrap());
    }
}

pub(super) async fn member(
    tx: &impl ConnectionTrait,
    workspace: i64,
    user: i64,
    id: i64,
) -> Result<bool> {
    if workspace <= 0 || user <= 0 || id <= 0 {
        return Ok(false);
    }
    Ok(members::Entity::find_by_id(id)
        .filter(members::Column::UserId.eq(user))
        .filter(members::Column::WorkspaceId.eq(workspace))
        .one(tx)
        .await
        .map_err(database)?
        .is_some_and(|m| m.state == "active")
        && users::Entity::find_by_id(user)
            .filter(users::Column::Active.eq(1))
            .one(tx)
            .await
            .map_err(database)?
            .is_some())
}

pub(super) async fn session(
    tx: &impl ConnectionTrait,
    user: i64,
    id: i64,
    now: i64,
) -> Result<bool> {
    let Some(row) = sessions::Entity::find_by_id(id)
        .filter(sessions::Column::UserId.eq(user))
        .one(tx)
        .await
        .map_err(database)?
    else {
        return Ok(false);
    };
    Ok(row.expires_at > now
        || grants::Entity::find_by_id(id)
            .filter(grants::Column::ExpiresAt.gt(now))
            .one(tx)
            .await
            .map_err(database)?
            .is_some())
}

pub(super) async fn target(
    tx: &DatabaseTransaction,
    scope: &Scope,
    parent: &requests::Model,
) -> Result<Value> {
    resolve(tx, scope, parent, false).await
}

pub(super) async fn can_view(
    tx: &DatabaseTransaction,
    scope: &Scope,
    parent: &requests::Model,
) -> Result<bool> {
    scope.require("notifications.read")?;
    match resolve(tx, scope, parent, true).await {
        Ok(_) => Ok(true),
        Err(e) if e.0.is_client_error() => Ok(false),
        Err(e) => Err(e),
    }
}

async fn resolve(
    tx: &DatabaseTransaction,
    scope: &Scope,
    parent: &requests::Model,
    view: bool,
) -> Result<Value> {
    let id = parent.source_id;
    let kind = parent.kind.as_str();
    let reference = parent.source_ref.as_deref();
    if parent.workspace_id != i64::from(scope.workspace_id)
        || id <= 0
        || super::kind_bit(kind).is_none()
        || reference.is_some() != matches!(kind, "approval" | "question" | "pipeline_approval")
        || reference.is_some_and(|s| s.is_empty() || s.len() > 65535)
    {
        return Err(ApiError::missing());
    }
    let actor = i64::from(scope.user.id);
    match kind {
        "approval" | "conversation" | "question" => {
            let row = ai_turns::Entity::find_by_id(id)
                .filter(ai_turns::Column::WorkspaceId.eq(scope.workspace_id))
                .one(tx)
                .await
                .map_err(database)?
                .ok_or_else(ApiError::missing)?;
            crate::conversations::notification_target(tx, scope, &row, kind, reference, view).await
        }
        "pipeline_failure" | "pipeline_approval" => {
            use crate::pipelines::runs;
            let op = if kind == "pipeline_approval" && !view {
                Operation::Run
            } else {
                Operation::View
            };
            let run = runs::scoped(tx, scope, &id.to_string(), op).await?;
            if run.pipeline_id <= 0 {
                return Err(ApiError::missing());
            }
            let mut value =
                json!({"pipeline_id":run.pipeline_id.to_string(),"run_id":id.to_string()});
            if let Some(key) = reference {
                if !view {
                    runs::can_approve(&run, key)?;
                    let job = jobs::Entity::find()
                        .filter(jobs::Column::RunId.eq(id))
                        .filter(jobs::Column::JobKey.eq(key))
                        .one(tx)
                        .await
                        .map_err(database)?
                        .ok_or_else(ApiError::missing)?;
                    if job.job_key != key || job.state != "waiting" {
                        return Err(ApiError::missing());
                    }
                }
                value["job_key"] = json!(key);
            } else if !view && (run.state != "failed" || run.triggered_by != actor) {
                return Err(ApiError::missing());
            }
            Ok(value)
        }
        "workflow_failure" => {
            scope.require("workflows.read")?;
            let run = crate::workflows::run::authorized(tx, scope, id.into()).await?;
            if run.workflow_id <= 0
                || (!view && (run.state != "failed" || run.triggered_by != actor))
            {
                return Err(ApiError::missing());
            }
            Ok(json!({"workflow_id":run.workflow_id.to_string(),"run_id":id.to_string()}))
        }
        "alert_firing" | "alert_recovered" => {
            let row = super::alerts::visible_event(tx, scope, Id::from(id)).await?;
            if !view && row.state != kind.trim_start_matches("alert_") {
                return Err(ApiError::missing());
            }
            Ok(json!({"alert_event_id":id.to_string()}))
        }
        _ => Err(ApiError::missing()),
    }
}
