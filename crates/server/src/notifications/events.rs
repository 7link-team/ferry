#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_source_keys() {
        use sha2::{Digest, Sha256};
        assert_eq!(
            key("approval", 42, Some("a\"b")),
            hex::encode(Sha256::digest(br#"["approval","42","a\"b"]"#))
        );
        assert_ne!(
            key("alert_firing", 42, None),
            key("alert_recovered", 42, None)
        );
        assert_eq!(
            key("conversation", 42, None),
            hex::encode(Sha256::digest(br#"["conversation","42",null]"#))
        );
    }
    #[tokio::test]
    async fn inbox_only_is_atomic_and_replay_cannot_add_a_later_subscriber() {
        use crate::entities::{
            alert_events, notification_preferences as prefs, notification_recipients as inbox,
            push_outbox as jobs, users, workspace_members,
        };
        use sea_orm::{IntoActiveModel, sea_query::Expr};
        let (_dir, s) = crate::agents::tests::setup().await;
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1_i64))
            .exec(&s.db)
            .await
            .unwrap();
        alert_events::Entity::insert(
            alert_events::Model {
                id: 18,
                workspace_id: 1,
                delivery_node: 0,
                delivery_boot: String::new(),
                rule_id: 17,
                rule_name: String::new(),
                target_kind: "application-health".into(),
                target_ref: 19,
                state: "firing".into(),
                message: String::new(),
                triggered_at: 1,
                recovered_at: 0,
                trigger_delivery: String::new(),
                recovery_delivery: String::new(),
                version: 1,
                created_at: 1,
                updated_at: 1,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let event = || Event::Alert(1, 18, false);
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        publish_in(&s, &tx, event()).await.unwrap();
        assert!(requests::Entity::find().one(&tx).await.unwrap().is_none());
        tx.commit().await.unwrap();
        for (member, user) in [(1, 1), (3, 2)] {
            prefs::Entity::insert(
                prefs::Model {
                    workspace_id: 1,
                    member_id: member,
                    user_id: user,
                    categories: 64,
                    version: 1,
                    updated_at: 1,
                    updated_by: user,
                }
                .into_active_model(),
            )
            .exec(&s.db)
            .await
            .unwrap();
        }
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        publish_in(&s, &tx, event()).await.unwrap();
        assert_eq!(inbox::Entity::find().all(&tx).await.unwrap().len(), 1);
        tx.rollback().await.unwrap();
        assert!(requests::Entity::find().one(&s.db).await.unwrap().is_none());
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        publish_in(&s, &tx, event()).await.unwrap();
        tx.commit().await.unwrap();
        workspace_members::Entity::insert(
            workspace_members::Model {
                id: 3,
                workspace_id: 1,
                user_id: 2,
                role_id: 1,
                state: "active".into(),
                version: 1,
                created_at: 1,
                updated_at: 1,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        publish_in(&s, &tx, event()).await.unwrap();
        tx.commit().await.unwrap();
        let rows = requests::Entity::find().all(&s.db).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].finished_at, Some(rows[0].created_at));
        let rows = inbox::Entity::find().all(&s.db).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].member_id, 1);
        assert!(jobs::Entity::find().one(&s.db).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn failed_batch_keeps_outer_writes_and_outer_rollback_removes_success() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared("CREATE TABLE probe(id INTEGER PRIMARY KEY)")
            .await
            .unwrap();
        let tx = db.begin().await.unwrap();
        tx.execute_unprepared("INSERT INTO probe VALUES(1)")
            .await
            .unwrap();
        savepoint(&tx, |sub| {
            Box::pin(async move {
                sub.execute_unprepared("INSERT INTO probe VALUES(2)")
                    .await?;
                sub.execute_unprepared("INSERT INTO probe VALUES(1)")
                    .await?;
                Ok(())
            })
        })
        .await
        .unwrap();
        tx.execute_unprepared("INSERT INTO probe VALUES(2)")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let tx = db.begin().await.unwrap();
        savepoint(&tx, |sub| {
            Box::pin(async move {
                sub.execute_unprepared("INSERT INTO probe VALUES(3)")
                    .await?;
                Ok(())
            })
        })
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(
            db.query_all_raw(sea_orm::Statement::from_string(
                sea_orm::DbBackend::Sqlite,
                "SELECT id FROM probe"
            ))
            .await
            .unwrap()
            .len(),
            2
        );
    }
}

use super::settings::database;
use crate::{
    entities::{ai_turns as turns, notification_requests as requests},
    error::{ApiError, Result},
    state::AppState,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Statement, TransactionTrait,
};
use sha2::{Digest, Sha256};

pub(crate) enum Event {
    Approval(i64, i64, String),
    Ended(i64, Vec<i64>),
    PipelineFailure(i64, i64),
    PipelineApproval(i64, i64, String),
    WorkflowFailure(i64, i64),
    Alert(i64, i64, bool),
}

fn key(kind: &str, id: i64, reference: Option<&str>) -> String {
    let bytes = serde_json::to_vec(&(kind, id.to_string(), reference)).expect("string tuple");
    hex::encode(Sha256::digest(bytes))
}

pub(super) enum Failure {
    Ordinary,
    Database(DbErr),
    Duplicate(DbErr, i64, String, Option<(i64, i64, String)>),
}
impl From<ApiError> for Failure {
    fn from(_: ApiError) -> Self {
        Self::Ordinary
    }
}
impl From<DbErr> for Failure {
    fn from(e: DbErr) -> Self {
        Self::Database(e)
    }
}
pub(super) type Batch<T> = std::result::Result<T, Failure>;

async fn savepoint(
    tx: &DatabaseTransaction,
    write: impl for<'a> FnOnce(&'a DatabaseTransaction) -> futures::future::BoxFuture<'a, Batch<()>>,
) -> Result<()> {
    let sub = TransactionTrait::begin(tx).await.map_err(database)?;
    let failure = match write(&sub).await {
        Ok(()) => return sub.commit().await.map_err(database),
        Err(e) => e,
    };
    sub.rollback().await.map_err(database)?;
    // ROLLBACK TO fails if the engine rolled back the outer transaction.
    // Probe the same connection as well before allowing the business write to continue.
    if tx
        .query_one_raw(Statement::from_string(
            tx.get_database_backend(),
            "SELECT 1",
        ))
        .await
        .map_err(database)?
        .is_none()
    {
        return Err(database(DbErr::Custom("transaction lost".into())));
    }
    match failure {
        Failure::Duplicate(err, w, dedup, child) => {
            let (table, index, columns) = match &child {
                None => (
                    "notification_requests",
                    "ux_nr_key",
                    "notification_requests.workspace_id, notification_requests.dedup_key",
                ),
                Some((_, _, binding)) if binding.is_empty() => (
                    "notification_recipients",
                    "PRIMARY",
                    "notification_recipients.notification_id, notification_recipients.member_id",
                ),
                _ => (
                    "push_outbox",
                    "ux_po_dedup",
                    "push_outbox.binding_id, push_outbox.notification_id",
                ),
            };
            let pg = if index == "PRIMARY" {
                "notification_recipients_pkey"
            } else {
                index
            };
            if let Some(sea_orm::SqlErr::UniqueConstraintViolation(message)) = err.sql_err()
                && (message == format!("UNIQUE constraint failed: {columns}")
                    || message.ends_with(&format!("for key '{table}.{index}'"))
                    || message.ends_with(&format!("for key '{index}'"))
                    || message.ends_with(&format!("\"{pg}\"")))
                && let Some(parent) = requests::Entity::find()
                    .filter(requests::Column::WorkspaceId.eq(w))
                    .filter(requests::Column::DedupKey.eq(&dedup))
                    .lock_exclusive()
                    .one(tx)
                    .await
                    .map_err(database)?
                    .filter(|r| {
                        r.dedup_key == dedup && child.as_ref().is_none_or(|(id, _, _)| *id == r.id)
                    })
            {
                use crate::entities::{notification_recipients as inbox, push_outbox as tasks};
                let same = match child {
                    None => true,
                    Some((_, member, b)) if b.is_empty() => {
                        inbox::Entity::find_by_id((parent.id, member))
                            .filter(inbox::Column::WorkspaceId.eq(w))
                            .one(tx)
                            .await
                            .map_err(database)?
                            .is_some()
                    }
                    Some((_, _, b)) => tasks::Entity::find()
                        .filter(tasks::Column::WorkspaceId.eq(w))
                        .filter(tasks::Column::NotificationId.eq(parent.id))
                        .filter(tasks::Column::BindingId.eq(&b))
                        .one(tx)
                        .await
                        .map_err(database)?
                        .is_some_and(|r| r.binding_id == b),
                };
                if same {
                    return Ok(());
                }
            }
        }
        Failure::Database(DbErr::Conn(e)) => return Err(database(DbErr::Conn(e))),
        _ => {}
    }
    tracing::warn!("push_enqueue_failed");
    Ok(())
}

/// The caller holds the source workspace lock from before its business writes.
/// Never acquire it for the first time inside the publication savepoint.
pub(crate) async fn publish_in(s: &AppState, tx: &DatabaseTransaction, event: Event) -> Result<()> {
    let state = s.clone();
    savepoint(tx, move |sub| {
        Box::pin(async move {
            let (w, sources) = match event {
                Event::Approval(w, id, r) => (w, vec![("approval", id, Some(r))]),
                Event::PipelineApproval(w, id, r) => (w, vec![("pipeline_approval", id, Some(r))]),
                Event::PipelineFailure(w, id) => (w, vec![("pipeline_failure", id, None)]),
                Event::WorkflowFailure(w, id) => (w, vec![("workflow_failure", id, None)]),
                Event::Alert(w, id, recovered) => (
                    w,
                    vec![(
                        if recovered {
                            "alert_recovered"
                        } else {
                            "alert_firing"
                        },
                        id,
                        None,
                    )],
                ),
                Event::Ended(w, ids) => {
                    let mut items = Vec::new();
                    for row in turns::Entity::find()
                        .filter(turns::Column::WorkspaceId.eq(w))
                        .filter(turns::Column::Id.is_in(ids))
                        .order_by_asc(turns::Column::Id)
                        .all(sub)
                        .await?
                    {
                        if row.purpose != "message" {
                            continue;
                        }
                        let questions = crate::conversations::pending_questions(&row)?;
                        if questions.is_empty()
                            && matches!(row.state.as_str(), "completed" | "failed" | "timed_out")
                        {
                            items.push(("conversation", row.id, None))
                        } else {
                            items.extend(
                                questions.into_iter().map(|r| ("question", row.id, Some(r))),
                            );
                        }
                    }
                    (w, items)
                }
            };
            let mut parents = Vec::new();
            for (kind, id, reference) in sources {
                if w <= 0
                    || id <= 0
                    || reference
                        .as_ref()
                        .is_some_and(|r| r.is_empty() || r.len() > 65535)
                {
                    return Err(Failure::Ordinary);
                }
                parents.push(requests::Model {
                    id: 0,
                    workspace_id: w,
                    kind: kind.into(),
                    source_id: id,
                    dedup_key: key(kind, id, reference.as_deref()),
                    source_ref: reference,
                    created_at: 0,
                    created_by: 0,
                    finished_at: None,
                    finished_by: 0,
                });
            }
            if !parents.is_empty() {
                super::outbox::materialize(&state, sub, w, parents).await?
            }
            Ok(())
        })
    })
    .await
}
