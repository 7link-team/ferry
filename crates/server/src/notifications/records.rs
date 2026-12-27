//! Delivery history uses the viewer's resource grants, independently of subscription.
use super::{
    access,
    devices::positive,
    inbox::{SPEC, pagination},
    preferences::Personal,
    settings::{database, invalid},
};
use crate::{
    entities::{
        notification_attempts as attempt, notification_requests as parent, push_outbox as task,
    },
    error::{ApiError, Json, Path, Query, Result},
    resources::resource,
    state::AppState,
};
use axum::extract::State;
use sea_orm::{ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

#[tokio::test]
async fn extracted_scope_cannot_read_later_records_after_revocation() {
    use crate::entities::{
        sessions, users, workspace_members as members, workspace_roles as roles,
    };
    use sea_orm::{ConnectionTrait, IntoActiveModel, sea_query::Expr};
    let (_dir, s) = crate::agents::tests::setup().await;
    crate::accounts::auth::start_session(&s, &1.into(), &s.db)
        .await
        .unwrap();
    let session = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(1))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
        .id;
    roles::Entity::insert(
        roles::Model {
            id: 1,
            workspace_id: 1,
            name: "observer".into(),
            permissions: r#"["notifications.read","alerts.read"]"#.into(),
            builtin: 0,
            created_at: 1,
            updated_at: 1,
            version: 1,
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    let scope = crate::accounts::workspace::Scope::for_actor(&s, 1.into(), 1.into())
        .await
        .unwrap();
    scope.require("notifications.read").unwrap();
    scope.require("alerts.read").unwrap();
    let caller = || Personal {
        scope: scope.clone(),
        session,
        member: 1,
    };
    let page = || list(State(s.clone()), caller(), Query(HashMap::new()));
    let one = || detail(State(s.clone()), caller(), Path(("1".into(), "3".into())));
    roles::Entity::update_many()
        .col_expr(
            roles::Column::Permissions,
            Expr::value(r#"["notifications.read"]"#),
        )
        .filter(roles::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    s.db.execute_unprepared("INSERT INTO alert_events(id,workspace_id,rule_id,rule_name,target_kind,target_ref,state,message,triggered_at,recovered_at,trigger_delivery,recovery_delivery,version,created_at,updated_at) VALUES(1,1,1,'rule','host',1,'firing','',1,0,'','',1,1,1);
    INSERT INTO notification_requests(id,workspace_id,kind,source_id,dedup_key,created_at) VALUES(2,1,'alert_firing',1,'key',1);
    INSERT INTO push_outbox(id,workspace_id,device_id,binding_id,channel_epoch,event_id,notification_id,member_id,user_id,provider,state,next_at,expires_at,created_at,updated_at) VALUES(3,1,1,'binding',1,'event',2,1,1,'fcm','pending',1,2,1,1)").await.unwrap();
    assert_eq!(page().await.unwrap().0["total"], 0);
    assert_eq!(
        one().await.unwrap_err().0,
        axum::http::StatusCode::NOT_FOUND
    );
    roles::Entity::update_many()
        .col_expr(roles::Column::Permissions, Expr::value("[]"))
        .filter(roles::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(
        page().await.unwrap_err().0,
        axum::http::StatusCode::FORBIDDEN
    );
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(page().await.unwrap().0["total"], 1);
    users::Entity::update_many()
        .col_expr(users::Column::Active, Expr::value(0))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert!(page().await.is_err());
    assert!(one().await.is_err());
    users::Entity::update_many()
        .col_expr(users::Column::Active, Expr::value(1))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    members::Entity::update_many()
        .col_expr(members::Column::Id, Expr::value(99))
        .filter(members::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert!(page().await.is_err());
    assert!(one().await.is_err());
    assert!(
        super::inbox::count(State(s.clone()), caller())
            .await
            .is_err()
    );
    assert!(
        super::preferences::get(State(s.clone()), caller())
            .await
            .is_err()
    );
    assert!(
        super::devices::capabilities(State(s.clone()), caller())
            .await
            .is_err()
    );
}

#[test]
fn only_fixed_diagnostics_are_public() {
    for bad in ["", "other", "provider_error: data", "UNKNOWN"] {
        assert_eq!(code(Some(bad)), None)
    }
    assert_eq!(code(Some("rotated")), Some("rotated"));
    assert!(
        filter(
            &mut HashMap::from([("provider".into(), "other".into())]),
            "provider",
            &PROVIDERS
        )
        .is_err()
    );
}
const PROVIDERS: [&str; 3] = ["fcm", "apns", "unifiedpush"];
const STATES: [&str; 5] = ["pending", "leased", "sent", "cancelled", "dead"];
fn code(v: Option<&str>) -> Option<&str> {
    v.filter(|x| {
        matches!(
            *x,
            "accepted"
                | "timeout"
                | "rate_limited"
                | "provider_error"
                | "auth"
                | "invalid_token"
                | "rejected"
                | "rotated"
                | "expired"
                | "revoked"
                | "disabled"
                | "stale"
                | "unknown"
        )
    })
}
fn filter(
    raw: &mut HashMap<String, String>,
    field: &str,
    allowed: &[&str],
) -> Result<Option<String>> {
    raw.remove(field)
        .map(|x| {
            if allowed.contains(&x.as_str()) {
                Ok(x)
            } else {
                Err(invalid())
            }
        })
        .transpose()
}
fn item(t: &task::Model, kind: &str) -> Value {
    json!({"id":t.id.to_string(),"notification_id":t.notification_id.to_string(),"kind":kind,"provider":t.provider,"state":t.state,"attempts":t.attempts,"last_code":code(t.last_code.as_deref()),"created_at":t.created_at,"sent_at":t.sent_at})
}
async fn visible(
    tx: &DatabaseTransaction,
    p: &Personal,
    notification: Option<i64>,
    kind: Option<&str>,
) -> Result<BTreeMap<i64, String>> {
    p.scope.require("notifications.read")?;
    let mut parents = parent::Entity::find().filter(parent::Column::WorkspaceId.eq(p.workspace()));
    if let Some(n) = notification {
        parents = parents.filter(parent::Column::Id.eq(n))
    }
    if let Some(k) = kind {
        parents = parents.filter(parent::Column::Kind.eq(k))
    }
    let mut result = BTreeMap::new();
    for n in parents.all(tx).await.map_err(database)? {
        if access::can_view(tx, &p.scope, &n).await? {
            result.insert(n.id, n.kind);
        }
    }
    Ok(result)
}
pub(crate) async fn list(
    State(s): State<AppState>,
    mut p: Personal,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    p.scope.require("notifications.read")?;
    let notification = raw
        .remove("notification_id")
        .map(|v| positive(&v))
        .transpose()?;
    let provider = filter(&mut raw, "provider", &PROVIDERS)?;
    let state = filter(&mut raw, "state", &STATES)?;
    let kind = raw.remove("kind");
    if kind
        .as_deref()
        .is_some_and(|k| super::kind_bit(k).is_none())
    {
        return Err(invalid());
    }
    let q = pagination(raw)?;
    let tx = p.snapshot(&s).await?;
    p.scope.require("notifications.read")?;
    let parents = visible(&tx, &p, notification, kind.as_deref()).await?;
    let mut select = task::Entity::find()
        .filter(super::inbox::visible_ids(
            sea_orm::sea_query::Expr::col(task::Column::NotificationId),
            parents.keys().copied(),
        ))
        .filter(task::Column::Provider.is_in(PROVIDERS))
        .filter(task::Column::State.is_in(STATES));
    if let Some(v) = provider {
        select = select.filter(task::Column::Provider.eq(v))
    }
    if let Some(v) = state {
        select = select.filter(task::Column::State.eq(v))
    }
    let (page, total) =
        resource::list::<_, task::Model>(&tx, &SPEC, select, &p.scope.workspace_id, &q).await?;
    let items = page
        .iter()
        .map(|t| item(t, &parents[&t.notification_id]))
        .collect::<Vec<_>>();
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":total,"page":q.page,"page_size":q.page_size}),
    ))
}
pub(crate) async fn detail(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    p.scope.require("notifications.read")?;
    let tx = p.snapshot(&s).await?;
    p.scope.require("notifications.read")?;
    let t = task::Entity::find_by_id(positive(&id)?)
        .filter(task::Column::WorkspaceId.eq(p.workspace()))
        .one(&tx)
        .await
        .map_err(database)?
        .filter(|t| PROVIDERS.contains(&t.provider.as_str()) && STATES.contains(&t.state.as_str()))
        .ok_or_else(ApiError::missing)?;
    let parents = visible(&tx, &p, Some(t.notification_id), None).await?;
    let mut result = item(
        &t,
        parents
            .get(&t.notification_id)
            .ok_or_else(ApiError::missing)?,
    );
    let history = attempt::Entity::find()
        .filter(attempt::Column::OutboxId.eq(t.id))
        .order_by_asc(attempt::Column::AttemptNo)
        .all(&tx)
        .await
        .map_err(database)?;
    result["history"] = Value::Array(
        history
            .into_iter()
            .map(|a| {
                let outcome = match a.outcome.as_str() {
                    v @ ("started" | "accepted" | "temporary" | "permanent") => v,
                    _ => "unknown",
                };
                json!({
                    "attempt_no": a.attempt_no,
                    "outcome": outcome,
                    "http_status": a.http_status,
                    "reason_code": code(a.reason_code.as_deref()),
                    "duration_ms": a.duration_ms,
                    "started_at": a.started_at,
                    "finished_at": a.finished_at
                })
            })
            .collect(),
    );
    tx.commit().await?;
    Ok(Json(result))
}
