use crate::error::{Json, Path, Query};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        alert_events as events, alert_rules as rules, cron_jobs, cron_runs, deployments, hosts,
        pipeline_runs, pipelines,
    },
    error::{ApiError, Result},
    i18n::{self, Message},
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    sea_query::{Expr, ExprTrait},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::sync::watch;
const RULES: Spec = Spec {
    search: &["name"],
    filters: &["target_kind", "target_ref", "metric"],
    sortable: &["name", "created_at"],
    default_sort: "-created_at",
};
const EVENTS: Spec = Spec {
    search: &["rule_name"],
    filters: &["rule_id", "state", "target_kind", "target_ref"],
    sortable: &["created_at", "triggered_at", "recovered_at"],
    default_sort: "-created_at",
};
#[derive(Deserialize)]
pub struct Body {
    name: String,
    #[serde(default)]
    description: String,
    target_kind: String,
    target_ref: String,
    metric: String,
    #[serde(default)]
    threshold: i64,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    webhook: Option<String>,
    #[serde(default)]
    clear_webhook: bool,
    #[serde(default)]
    notification_channel_id: Option<String>,
    #[serde(default)]
    version: i64,
}
fn public(r: rules::Model) -> Value {
    json!({"id":Id::from(r.id),"name":r.name,"description":r.description,"target_kind":r.target_kind,"target_ref":Id::from(r.target_ref),"metric":r.metric,"threshold":r.threshold,"enabled":r.enabled==1,"has_webhook":!r.webhook.is_empty(),"notification_channel_id":Id::from(r.notification_channel_id),"last_error":crate::i18n::display_stored(&r.last_error),"version":r.version,"created_at":r.created_at,"updated_at":r.updated_at})
}
fn event(r: events::Model) -> Value {
    json!({"id":Id::from(r.id),"rule_id":Id::from(r.rule_id),"rule_name":r.rule_name,"target_kind":r.target_kind,"target_ref":Id::from(r.target_ref),"state":r.state,"message":crate::i18n::display_stored(&r.message),"triggered_at":r.triggered_at,"recovered_at":r.recovered_at,"trigger_delivery":crate::i18n::display_stored(&r.trigger_delivery),"recovery_delivery":crate::i18n::display_stored(&r.recovery_delivery),"created_at":r.created_at,"version":r.version})
}
fn permission(kind: &str) -> Result<&'static str> {
    match kind {
        "host" => Ok("hosts.read"),
        "health-check" => Ok("alerts.read"),
        "application-health" => Ok("deployments.read"),
        "pipeline" => Ok("pipelines.read"),
        "deployment" => Ok("deployments.read"),
        "cron-job" => Ok("cron-jobs.read"),
        _ => Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("alerts.targetInvalid"),
        )),
    }
}
async fn target(conn: &impl ConnectionTrait, scope: &Scope, kind: &str, id: Id) -> Result<()> {
    scope.require(permission(kind)?)?;
    macro_rules! exists {
        ($e:ident) => {
            $e::Entity::find_by_id(i64::from(id))
                .filter($e::Column::WorkspaceId.eq(scope.workspace_id))
                .one(conn)
                .await?
                .is_some()
        };
    }
    if kind == "health-check" {
        crate::monitoring::scoped(conn, scope, id).await?;
        return Ok(());
    }
    let present = match kind {
        "host" => exists!(hosts),
        "pipeline" => exists!(pipelines),
        "deployment" | "application-health" => exists!(deployments),
        "cron-job" => exists!(cron_jobs),
        _ => false,
    };
    if present {
        Ok(())
    } else {
        Err(ApiError::missing())
    }
}
async fn validate(conn: &impl ConnectionTrait, scope: &Scope, b: &Body) -> Result<()> {
    if b.name.trim().is_empty()
        || b.name.chars().count() > 60
        || b.description.chars().count() > 2000
    {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("alerts.nameInvalid"),
        ));
    }
    let valid = if b.target_kind == "health-check" {
        matches!(b.metric.as_str(), "health-failed" | "certificate-expiring")
    } else if b.target_kind == "application-health" {
        b.metric == "health-failed"
    } else if b.target_kind == "host" {
        match b.metric.as_str() {
            "offline" => true,
            "load1" => b.threshold >= 0,
            "cpu-percent" | "memory-percent" | "disk-percent" => (0..=100).contains(&b.threshold),
            _ => false,
        }
    } else if b.target_kind == "deployment" {
        matches!(b.metric.as_str(), "execution-failed" | "failover-attention")
    } else {
        b.metric == "execution-failed"
    };
    if !valid {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("alerts.metricInvalid"),
        ));
    }
    if let Some(url) = b.webhook.as_ref().filter(|s| !s.is_empty()) {
        let parsed = reqwest::Url::parse(url).map_err(|_| {
            ApiError::localized(
                StatusCode::BAD_REQUEST,
                Message::new("alerts.webhookInvalid"),
            )
        })?;
        if url.len() > 4096
            || !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.fragment().is_some()
        {
            return Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                Message::new("alerts.webhookAddressInvalid"),
            ));
        }
    }
    target(conn, scope, &b.target_kind, Id::reference(&b.target_ref)?).await
}
fn aad(workspace: Id, id: Id) -> String {
    format!("alert-webhook:{workspace}:{id}")
}
async fn notification_channel(
    _s: &AppState,
    conn: &impl ConnectionTrait,
    scope: &Scope,
    b: &Body,
    old: i64,
) -> Result<i64> {
    let Some(value) = &b.notification_channel_id else {
        return Ok(old);
    };
    let id = if value.is_empty() {
        Id::default()
    } else {
        Id::reference(value)?
    };
    if i64::from(id) == 0 || i64::from(id) == old {
        return Ok(id.into());
    }
    let channel = super::center::channel_in(conn, scope.workspace_id, id).await?;
    super::center::authorize_in(conn, scope, &channel).await?;
    Ok(id.into())
}

pub(crate) async fn prepare_channels(s: &AppState) -> Result<()> {
    for rule in rules::Entity::find()
        .filter(rules::Column::NotificationChannelId.eq(0))
        .filter(rules::Column::Webhook.ne(""))
        .all(&s.db)
        .await?
    {
        let tx = crate::variables::transaction(s, rule.workspace_id.into()).await?;
        let Some(rule) = rules::Entity::find_by_id(rule.id).one(&tx).await? else {
            continue;
        };
        if rule.notification_channel_id != 0 || rule.webhook.is_empty() {
            continue;
        }
        let url = s.vault.open_secret(
            &rule.webhook,
            &aad(rule.workspace_id.into(), rule.id.into()),
        )?;
        let parsed = reqwest::Url::parse(&url).map_err(|_| ApiError::missing())?;
        let provider = super::channel::provider(&parsed).to_owned();
        let config = super::center::Transport {
            webhook: url,
            options: super::channel::Options {
                provider: provider.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        let id = super::center::import_channel(
            s,
            &tx,
            rule.workspace_id.into(),
            rule.name.clone(),
            provider,
            true,
            config,
        )
        .await?;
        rules::Entity::update_many()
            .col_expr(rules::Column::NotificationChannelId, Expr::value(id))
            .filter(rules::Column::Id.eq(rule.id))
            .exec(&tx)
            .await?;
        tx.commit().await?;
    }
    Ok(())
}
fn webhook(s: &AppState, scope: &Scope, id: Id, b: &Body, old: &str) -> Result<String> {
    if b.clear_webhook {
        return Ok(String::new());
    }
    match b.webhook.as_ref().filter(|v| !v.is_empty()) {
        Some(url) => s.vault.seal(url, &aad(scope.workspace_id, id)),
        None => Ok(old.into()),
    }
}
async fn scoped(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<rules::Model> {
    rules::Entity::find_by_id(i64::from(id))
        .filter(rules::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
async fn read_snapshot(
    s: &AppState,
    scope: &Scope,
) -> Result<(sea_orm::DatabaseTransaction, Scope)> {
    let tx = crate::definitions::access::snapshot(&s.db).await?;
    let current = super::preferences::rebuild_scope(&tx, scope).await?;
    current.require("alerts.read")?;
    Ok((tx, current))
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("alerts.read")?;
    let (tx, scope) = read_snapshot(&s, &scope).await?;
    let q = ListQuery::parse(&RULES, &raw)?;
    let (rows, total) = resource::list::<rules::Entity, rules::Model>(
        &tx,
        &RULES,
        rules::Entity::find(),
        &scope.workspace_id,
        &q,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"items":rows.into_iter().map(public).collect::<Vec<_>>(),"total":total,"page":q.page,"page_size":q.page_size}),
    ))
}
pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("alerts.read")?;
    let (tx, scope) = read_snapshot(&s, &scope).await?;
    let row = scoped(&tx, &scope, id).await?;
    tx.commit().await?;
    Ok(Json(public(row)))
}
pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(b): Json<Body>,
) -> Result<(StatusCode, Json<Value>)> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let result = create_in(&s, &tx, &scope, b).await?;
    tx.commit().await?;
    Ok(result)
}
pub(crate) async fn create_in(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    b: Body,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("alerts.create")?;
    let id = s.next_id()?;
    validate(tx, &scope, &b).await?;
    let channel_id = notification_channel(s, tx, scope, &b, 0).await?;
    let now = db::now();
    rules::Entity::insert(rules::ActiveModel {
        id: Set(id.into()),
        workspace_id: Set(scope.workspace_id.into()),
        name: Set(b.name.trim().into()),
        description: Set(b.description.clone()),
        target_kind: Set(b.target_kind.clone()),
        target_ref: Set(Id::reference(&b.target_ref)?.into()),
        metric: Set(b.metric.clone()),
        threshold: Set(b.threshold),
        enabled: Set(i64::from(b.enabled)),
        run_as: Set(scope.user.id.into()),
        webhook: Set(webhook(&s, &scope, id, &b, "")?),
        notification_channel_id: Set(channel_id),
        last_error: Set(String::new()),
        version: Set(1),
        created_at: Set(now),
        updated_at: Set(now),
    })
    .exec(tx)
    .await?;
    crate::hosts::activity_in(
        &s,
        tx,
        &scope,
        "create",
        "alert-rules",
        &id,
        json!({"name":b.name}),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id,"version":1}))))
}
pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(b): Json<Body>,
) -> Result<Json<Value>> {
    scope.require("alerts.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let old = scoped(&tx, &scope, id).await?;
    validate(&tx, &scope, &b).await?;
    if old.target_kind != b.target_kind
        || old.target_ref != i64::from(Id::reference(&b.target_ref)?)
        || old.metric != b.metric
    {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("alerts.targetImmutable"),
        ));
    }
    let channel_id = notification_channel(&s, &tx, &scope, &b, old.notification_channel_id).await?;
    let n = rules::Entity::update_many()
        .col_expr(rules::Column::Name, Expr::value(b.name.trim()))
        .col_expr(
            rules::Column::Description,
            Expr::value(b.description.clone()),
        )
        .col_expr(rules::Column::Threshold, Expr::value(b.threshold))
        .col_expr(rules::Column::Enabled, Expr::value(i64::from(b.enabled)))
        .col_expr(rules::Column::RunAs, Expr::value(scope.user.id))
        .col_expr(
            rules::Column::NotificationChannelId,
            Expr::value(channel_id),
        )
        .col_expr(
            rules::Column::Webhook,
            Expr::value(webhook(&s, &scope, id, &b, &old.webhook)?),
        )
        .col_expr(rules::Column::Version, Expr::value(b.version + 1))
        .col_expr(rules::Column::UpdatedAt, Expr::value(db::now()))
        .filter(rules::Column::Id.eq(id))
        .filter(rules::Column::Version.eq(b.version))
        .exec(&tx)
        .await?
        .rows_affected;
    if n == 0 {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("alerts.ruleChanged"),
        ));
    }
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "update",
        "alert-rules",
        &id,
        json!({"name":b.name,"enabled":b.enabled}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"version":b.version+1})))
}
pub async fn delete(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("alerts.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    scoped(&tx, &scope, id).await?;
    rules::Entity::delete_by_id(i64::from(id)).exec(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "delete",
        "alert-rules",
        &id,
        json!({"events_preserved":true}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn history(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("alerts.read")?;
    let (tx, scope) = read_snapshot(&s, &scope).await?;
    let q = ListQuery::parse(&EVENTS, &raw)?;
    let (rows, total) = resource::list::<events::Entity, events::Model>(
        &tx,
        &EVENTS,
        events::Entity::find(),
        &scope.workspace_id,
        &q,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"items":rows.into_iter().map(event).collect::<Vec<_>>(),"total":total,"page":q.page,"page_size":q.page_size}),
    ))
}
#[tokio::test]
async fn alert_reads_recheck_scope_after_extraction() {
    use crate::entities::{workspace_members, workspace_roles};
    use sea_orm::IntoActiveModel;
    let (_dir, s) = crate::agents::tests::setup().await;
    workspace_roles::Entity::delete_by_id(1)
        .exec(&s.db)
        .await
        .unwrap();
    workspace_roles::Entity::insert(
        workspace_roles::Model {
            id: 1,
            workspace_id: 1,
            name: "Viewer".into(),
            permissions: json!(["alerts.read"]).to_string(),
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
    let scope = Scope::for_actor_in(&s.db, 1.into(), 1.into())
        .await
        .unwrap();
    scope.require("alerts.read").unwrap();
    let mut restricted = scope.clone();
    restricted.permissions.clear();
    let event = |id| {
        events::Model {
            id,
            workspace_id: 1,
            rule_id: 1,
            rule_name: String::new(),
            target_kind: "application-health".into(),
            target_ref: 1,
            state: "firing".into(),
            message: String::new(),
            triggered_at: 1,
            recovered_at: 0,
            trigger_delivery: String::new(),
            recovery_delivery: String::new(),
            version: 1,
            created_at: 1,
            updated_at: 1,
            delivery_node: 0,
            delivery_boot: String::new(),
        }
        .into_active_model()
    };
    events::Entity::insert(event(81)).exec(&s.db).await.unwrap();
    let read = |scope| detail(State(s.clone()), scope, Path(("1".into(), 81.into())));
    assert!(read(scope.clone()).await.is_ok());
    assert!(read(restricted).await.is_err());
    workspace_roles::Entity::update_many()
        .col_expr(workspace_roles::Column::Permissions, Expr::value("[]"))
        .filter(workspace_roles::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let tx = crate::definitions::access::snapshot(&s.db).await.unwrap();
    assert!(visible_event(&tx, &scope, 81.into()).await.is_err());
    tx.commit().await.unwrap();
    assert!(read(scope.clone()).await.is_err());
    workspace_roles::Entity::update_many()
        .col_expr(
            workspace_roles::Column::Permissions,
            Expr::value(json!(["alerts.read"]).to_string()),
        )
        .filter(workspace_roles::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert!(read(scope.clone()).await.is_ok());
    workspace_members::Entity::delete_by_id(1)
        .exec(&s.db)
        .await
        .unwrap();
    events::Entity::insert(event(82)).exec(&s.db).await.unwrap();
    assert!(
        detail(
            State(s.clone()),
            scope.clone(),
            Path(("1".into(), 82.into()))
        )
        .await
        .is_err()
    );
    assert!(
        history(State(s.clone()), scope.clone(), Query(HashMap::new()))
            .await
            .is_err()
    );
    assert!(
        list(State(s.clone()), scope.clone(), Query(HashMap::new()))
            .await
            .is_err()
    );
    assert!(read(scope).await.is_err());
}

pub(crate) async fn visible_event(
    conn: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
) -> Result<events::Model> {
    let scope = super::preferences::rebuild_scope(conn, scope).await?;
    scope.require("alerts.read")?;
    events::Entity::find_by_id(i64::from(id))
        .filter(events::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
pub async fn detail(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("alerts.read")?;
    let tx = crate::definitions::access::snapshot(&s.db).await?;
    let row = visible_event(&tx, &scope, id).await?;
    tx.commit().await?;
    Ok(Json(event(row)))
}
async fn abnormal(
    s: &AppState,
    r: &rules::Model,
    app_health: &mut Option<Value>,
) -> Result<Option<(bool, Message)>> {
    let scope = Scope::for_actor(s, r.workspace_id.into(), r.run_as.into()).await?;
    scope.require("alerts.read")?;
    target(&s.db, &scope, &r.target_kind, r.target_ref.into()).await?;
    if r.target_kind == "deployment" && r.metric == "failover-attention" {
        let app = crate::entities::deployments::Entity::find_by_id(r.target_ref)
            .filter(crate::entities::deployments::Column::WorkspaceId.eq(r.workspace_id))
            .one(&s.db)
            .await?
            .ok_or_else(ApiError::missing)?;
        return Ok(Some(
            crate::deployments::reconciler::alert(&s.db, &app, db::now()).await?,
        ));
    }
    if r.target_kind == "application-health" {
        let Json(value) = crate::monitoring::application(
            State(s.clone()),
            scope,
            Path((r.workspace_id.to_string(), r.target_ref.into())),
        )
        .await?;
        let result = match value["health"].as_str() {
            Some("up") => Some((false, Message::new("monitoring.recovered"))),
            Some("down" | "degraded") => Some((true, Message::new("monitoring.failed"))),
            _ => None,
        };
        *app_health = Some(value);
        return Ok(result);
    }
    if r.target_kind == "health-check" {
        let row = crate::monitoring::scoped(&s.db, &scope, r.target_ref.into()).await?;
        if r.metric == "certificate-expiring" {
            return Ok(crate::monitoring::certificate_alert(&row, db::now()));
        }
        return Ok(match crate::monitoring::state(&row, db::now()).as_str() {
            "up" => Some((false, Message::new("monitoring.recovered"))),
            "down" => Some((true, Message::new("monitoring.failed"))),
            _ => None,
        });
    }
    if r.target_kind == "host" {
        let host = hosts::Entity::find_by_id(r.target_ref)
            .one(&s.db)
            .await?
            .ok_or_else(ApiError::missing)?;
        if r.metric == "offline" {
            return Ok(Some((
                host.state != "online",
                Message::new("alerts.hostState").with("state", host.state),
            )));
        }
        if host.state != "online" {
            return Ok(None);
        }
        let metrics: Value = serde_json::from_str(&host.metrics).unwrap_or(Value::Null);
        let value = match r.metric.as_str() {
            "load1" => metrics["load1"].as_f64(),
            "cpu-percent" => metrics["cpu_percent"].as_f64(),
            "memory-percent" | "disk-percent" => {
                let prefix = if r.metric == "memory-percent" {
                    "mem"
                } else {
                    "disk"
                };
                metrics[format!("{prefix}_used")]
                    .as_f64()
                    .zip(metrics[format!("{prefix}_total")].as_f64())
                    .filter(|(_, total)| *total > 0.)
                    .map(|(used, total)| used / total * 100.)
            }
            _ => None,
        };
        return Ok(value.filter(|v| v.is_finite()).map(|v| {
            (
                v > r.threshold as f64,
                Message::new("alerts.metricValue")
                    .with("metric", r.metric.clone())
                    .with("value", format!("{v:.2}"))
                    .with("threshold", r.threshold.to_string()),
            )
        }));
    }
    let state = match r.target_kind.as_str() {
        "pipeline" => pipeline_runs::Entity::find()
            .filter(pipeline_runs::Column::WorkspaceId.eq(r.workspace_id))
            .filter(pipeline_runs::Column::PipelineId.eq(r.target_ref))
            .order_by_desc(pipeline_runs::Column::CreatedAt)
            .order_by_desc(pipeline_runs::Column::Id)
            .one(&s.db)
            .await?
            .map(|r| r.state),
        "deployment" => deployments::Entity::find_by_id(r.target_ref)
            .one(&s.db)
            .await?
            .map(|r| r.state),
        "cron-job" => cron_runs::Entity::find()
            .filter(cron_runs::Column::WorkspaceId.eq(r.workspace_id))
            .filter(cron_runs::Column::JobId.eq(r.target_ref))
            .filter(cron_runs::Column::State.ne("skipped"))
            .order_by_desc(cron_runs::Column::CreatedAt)
            .order_by_desc(cron_runs::Column::Id)
            .one(&s.db)
            .await?
            .map(|r| r.state),
        _ => None,
    };
    Ok(state.and_then(|v| match v.as_str() {
        "failed" | "needs-review" => {
            Some((true, Message::new("alerts.executionState").with("state", v)))
        }
        "succeeded" => Some((false, Message::new("alerts.executionSucceeded"))),
        _ => None,
    }))
}
fn app_health_fields(
    locale: i18n::Locale,
    health: &Value,
    row: &events::Model,
) -> Vec<(String, String)> {
    let label = |key| i18n::render(locale, &Message::new(key));
    let state = |value: &Value| {
        let key = match value.as_str() {
            Some("up") => "monitoring.up",
            Some("down") => "monitoring.down",
            Some("degraded") => "monitoring.degraded",
            Some("stale") => "monitoring.stale",
            Some("paused") => "monitoring.paused",
            Some("pending") => "monitoring.pending",
            _ => "monitoring.unknown",
        };
        label(key)
    };
    let count = |key: &str| health[key].as_u64().unwrap_or_default();
    let mut fields = vec![
        (
            label("monitoring.deployment_id"),
            health["name"].as_str().unwrap_or("").into(),
        ),
        (label("monitoring.state"), state(&health["health"])),
        (
            label("monitoring.entry_state"),
            state(&health["entry_state"]),
        ),
        (
            label("monitoring.replicas"),
            format!(
                "{} / {}",
                count("healthy_instances"),
                count("expected_instances")
            ),
        ),
    ];
    if count("unknown_instances") > 0 {
        fields.push((
            label("monitoring.unknown_instances"),
            count("unknown_instances").to_string(),
        ));
    }
    if let Some(services) = health["services"].as_array() {
        for service in services
            .iter()
            .filter(|service| {
                service["healthy"].as_u64() < service["expected"].as_u64()
                    || service["unknown"].as_u64().unwrap_or_default() > 0
            })
            .take(5)
        {
            if let Some(name) = service["name"].as_str() {
                fields.push((
                    name.into(),
                    format!("{} / {}", service["healthy"], service["expected"]),
                ));
            }
        }
    }
    for (key, millis) in [
        ("alerts.triggeredAt", row.triggered_at),
        ("alerts.recoveredAt", row.recovered_at),
    ] {
        if millis > 0
            && let Some(time) = chrono::DateTime::from_timestamp_millis(millis)
        {
            fields.push((
                label(key),
                time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ));
        }
    }
    fields
}

async fn deliver(
    s: &AppState,
    r: &rules::Model,
    id: Id,
    recovered: bool,
    app_health: Option<&Value>,
) -> Result<()> {
    let column = if recovered {
        events::Column::RecoveryDelivery
    } else {
        events::Column::TriggerDelivery
    };
    let row = events::Entity::find_by_id(i64::from(id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let locale = if r.notification_channel_id != 0 {
        let channel_id = r.notification_channel_id.into();
        super::center::channel(s, r.workspace_id.into(), channel_id)
            .await
            .ok()
            .and_then(|channel| super::center::decode(s, &channel).ok())
            .map(|transport| transport.locale())
            .unwrap_or_default()
    } else {
        i18n::current_locale()
    };
    let title = i18n::render(
        locale,
        &Message::new(if recovered {
            "alerts.noticeRecovered"
        } else {
            "alerts.noticeTriggered"
        })
        .with("name", row.rule_name.clone()),
    );
    let (state, kind, message) = (
        row.state.clone(),
        row.target_kind.clone(),
        i18n::render_stored(locale, &row.message),
    );
    let accent = app_health.map(|_| {
        if recovered {
            super::webhook::Accent::Green
        } else {
            super::webhook::Accent::Red
        }
    });
    let fields = app_health.map_or_else(
        || {
            vec![
                (
                    i18n::render(locale, &Message::new("alerts.stateLabel")),
                    state,
                ),
                (
                    i18n::render(locale, &Message::new("alerts.kindLabel")),
                    kind,
                ),
                (
                    i18n::render(locale, &Message::new("alerts.messageLabel")),
                    message,
                ),
            ]
        },
        |health| app_health_fields(locale, health, &row),
    );
    let data = i18n::with_locale(locale, async { event(row) }).await;
    let mut generic = json!({"event":if recovered{"recovered"}else{"triggered"},"data":data});
    if app_health.is_some() {
        generic["title"] = json!(title);
        generic["details"] = json!(
            fields
                .iter()
                .map(|(label, value)| json!({"label":label,"value":value}))
                .collect::<Vec<_>>()
        );
    }
    let notice = crate::notifications::webhook::Notice {
        title: &title,
        accent,
        field_links: vec![],
        field_accents: vec![],
        fields,
        generic,
    };
    s.require_live_cluster()?;
    let result = if r.notification_channel_id != 0 {
        match crate::notifications::center::send_system_notice(
            s,
            r.workspace_id.into(),
            r.notification_channel_id.into(),
            format!(
                "alert:{id}:{}",
                if recovered { "recovered" } else { "triggered" }
            ),
            "alert",
            &id.to_string(),
            &notice,
        )
        .await
        {
            Ok(result) => result,
            Err(error) => error.2.as_ref().map(i18n::store_message).unwrap_or(error.1),
        }
    } else {
        match s
            .vault
            .open_secret(&r.webhook, &aad(r.workspace_id.into(), r.id.into()))
        {
            Ok(url) => {
                let policy = crate::accounts::resource_policy::load(&s.db).await?;
                let client = crate::accounts::resource_policy::http(&policy)
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(crate::error::internal_fault)?;
                s.require_live_cluster()?;
                crate::notifications::webhook::deliver(&client, &url, &notice).await
            }
            Err(_) => i18n::store_message(&Message::new("alerts.webhookDecryptFailed")),
        }
    };
    s.require_live_cluster()?;
    let mut update = events::Entity::update_many()
        .col_expr(column, Expr::value(result))
        .filter(events::Column::Id.eq(id));
    if s.cluster
        .as_ref()
        .is_some_and(|c| c.transport_name() == "direct")
    {
        update = update
            .filter(events::Column::DeliveryNode.eq(s.scheduler.worker_id()))
            .filter(events::Column::DeliveryBoot.eq(s.scheduler.boot()))
            .filter(column.eq(i18n::store_message(&Message::new("alerts.delivering"))));
    }
    update.exec(&s.db).await?;
    Ok(())
}
async fn evaluate(s: &AppState, r: rules::Model) -> Result<()> {
    s.require_live_cluster()?;
    let mut app_health = None;
    let observed = abnormal(s, &r, &mut app_health).await;
    let error = if observed.is_err() {
        i18n::store_message(&Message::new("alerts.targetUnavailable"))
    } else {
        String::new()
    };
    // Most evaluations leave the error unchanged; skip the write then.
    if r.last_error != error {
        rules::Entity::update_many()
            .col_expr(rules::Column::LastError, Expr::value(error))
            .filter(rules::Column::Id.eq(r.id))
            .exec(&s.db)
            .await?;
    }
    let Ok(Some((firing, message))) = observed else {
        return Ok(());
    };
    let tx = crate::variables::transaction(s, r.workspace_id.into()).await?;
    let Some(current) = rules::Entity::find_by_id(r.id)
        .filter(rules::Column::Version.eq(r.version))
        .filter(rules::Column::Enabled.eq(1))
        .one(&tx)
        .await?
    else {
        return Ok(());
    };
    let active = events::Entity::find()
        .filter(events::Column::RuleId.eq(r.id))
        .filter(events::Column::WorkspaceId.eq(r.workspace_id))
        .filter(events::Column::State.eq("firing"))
        .one(&tx)
        .await?;
    if !firing
        && s.cluster
            .as_ref()
            .is_some_and(|c| c.transport_name() == "direct")
        && active.as_ref().is_some_and(|row| {
            row.trigger_delivery == i18n::store_message(&Message::new("alerts.delivering"))
        })
    {
        // Both deliveries share the owner fields. Let the trigger settle before
        // assigning those fields to the recovery delivery.
        return Ok(());
    }
    let now = db::now();
    let delivery = if current.webhook.is_empty() && current.notification_channel_id == 0 {
        i18n::store_message(&Message::new("alerts.webhookMissing"))
    } else {
        i18n::store_message(&Message::new("alerts.delivering"))
    };
    let transition = match (firing, active) {
        (true, None) => {
            let id = s.next_id()?;
            events::Entity::insert(events::ActiveModel {
                delivery_node: sea_orm::ActiveValue::Set(s.scheduler.worker_id()),
                delivery_boot: sea_orm::ActiveValue::Set(s.scheduler.boot().into()),
                id: Set(id.into()),
                workspace_id: Set(r.workspace_id),
                rule_id: Set(r.id),
                rule_name: Set(r.name.clone()),
                target_kind: Set(r.target_kind.clone()),
                target_ref: Set(r.target_ref),
                state: Set("firing".into()),
                message: Set(i18n::store_message(&message)),
                triggered_at: Set(now),
                recovered_at: Set(0),
                trigger_delivery: Set(delivery.into()),
                recovery_delivery: Set(String::new()),
                version: Set(1),
                created_at: Set(now),
                updated_at: Set(now),
            })
            .exec(&tx)
            .await?;
            Some((id, false))
        }
        (false, Some(event)) => {
            events::Entity::update_many()
                .col_expr(events::Column::State, Expr::value("recovered"))
                .col_expr(events::Column::RecoveredAt, Expr::value(now))
                .col_expr(events::Column::RecoveryDelivery, Expr::value(delivery))
                .col_expr(
                    events::Column::DeliveryNode,
                    Expr::value(s.scheduler.worker_id()),
                )
                .col_expr(
                    events::Column::DeliveryBoot,
                    Expr::value(s.scheduler.boot()),
                )
                .col_expr(events::Column::UpdatedAt, Expr::value(now))
                .col_expr(
                    events::Column::Version,
                    Expr::col(events::Column::Version).add(1),
                )
                .filter(events::Column::Id.eq(event.id))
                .exec(&tx)
                .await?;
            Some((Id::from(event.id), true))
        }
        _ => None,
    };
    if let Some((id, recovered)) = transition {
        crate::hosts::activity_record(
            s,
            &tx,
            r.workspace_id.into(),
            (Id::default(), "系统"),
            if recovered {
                "alert-recovered"
            } else {
                "alert-triggered"
            },
            "alert-events",
            id,
            json!({"rule_id":Id::from(r.id)}),
        )
        .await?;
        super::events::publish_in(
            s,
            &tx,
            super::events::Event::Alert(r.workspace_id, id.into(), recovered),
        )
        .await?;
    }
    tx.commit().await?;
    if let Some((id, recovered)) = transition {
        if !current.webhook.is_empty() || current.notification_channel_id != 0 {
            deliver(s, &current, id, recovered, app_health.as_ref()).await?;
        }
    }
    Ok(())
}
pub(crate) async fn prune(s: &AppState) -> Result<()> {
    use crate::entities::settings;
    for setting in settings::Entity::find()
        .filter(settings::Column::Key.eq("history_retention_days"))
        .filter(settings::Column::Value.gt(0))
        .all(&s.db)
        .await?
    {
        let workspace = Id::from(setting.workspace_id);
        let tx = crate::variables::transaction(s, workspace).await?;
        let days = crate::maintenance::setting(&tx, workspace, "history_retention_days").await?;
        if days == 0 {
            continue;
        }
        let rows = events::Entity::find()
            .filter(events::Column::WorkspaceId.eq(workspace))
            .filter(events::Column::State.eq("recovered"))
            .filter(events::Column::RecoveredAt.lt(db::now() - days * 86_400_000))
            .limit(200)
            .all(&tx)
            .await?;
        if !rows.is_empty() {
            let count = events::Entity::delete_many()
                .filter(events::Column::WorkspaceId.eq(workspace))
                .filter(events::Column::Id.is_in(rows.iter().map(|r| r.id)))
                .exec(&tx)
                .await?
                .rows_affected;
            crate::hosts::activity_record(
                s,
                &tx,
                workspace,
                (Id::default(), "系统"),
                "retention-cleanup",
                "alert-events",
                Id::default(),
                json!({"removed":count,"retention_days":days}),
            )
            .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
async fn recover_deliveries(conn: &impl ConnectionTrait) -> Result<()> {
    for column in [
        events::Column::TriggerDelivery,
        events::Column::RecoveryDelivery,
    ] {
        events::Entity::update_many()
            .col_expr(
                column,
                Expr::value(i18n::store_message(&Message::new(
                    "alerts.deliveryInterrupted",
                ))),
            )
            .filter(
                sea_orm::Condition::any()
                    .add(column.eq("投递中"))
                    .add(column.eq(i18n::store_message(&Message::new("alerts.delivering")))),
            )
            .exec(conn)
            .await?;
    }
    Ok(())
}

/// Deliveries cut off because their node is gone.
pub(crate) async fn recover_orphans(
    s: &AppState,
    live: &[crate::scheduler::nodes::Executor],
    only: Option<i64>,
) -> Result<()> {
    let delivering = [
        "投递中".to_owned(),
        i18n::store_message(&Message::new("alerts.delivering")),
    ];
    let interrupted = i18n::store_message(&Message::new("alerts.deliveryInterrupted"));
    for row in events::Entity::find()
        .filter(
            sea_orm::Condition::any()
                .add(events::Column::TriggerDelivery.is_in(delivering.clone()))
                .add(events::Column::RecoveryDelivery.is_in(delivering.clone())),
        )
        .all(&s.db)
        .await?
    {
        if !crate::scheduler::nodes::owned_by(only, row.delivery_node, &row.delivery_boot)
            || crate::scheduler::nodes::owner_alive(
                s.cluster.as_deref(),
                live,
                row.delivery_node,
                &row.delivery_boot,
            )
            .await?
        {
            continue;
        }
        for (column, value) in [
            (events::Column::TriggerDelivery, &row.trigger_delivery),
            (events::Column::RecoveryDelivery, &row.recovery_delivery),
        ] {
            if delivering.contains(value) {
                let mut update = events::Entity::update_many()
                    .col_expr(column, Expr::value(interrupted.clone()))
                    .filter(events::Column::Id.eq(row.id))
                    .filter(column.eq(value.clone()));
                if s.cluster
                    .as_ref()
                    .is_some_and(|c| c.transport_name() == "direct")
                {
                    update = update
                        .filter(events::Column::DeliveryNode.eq(row.delivery_node))
                        .filter(events::Column::DeliveryBoot.eq(&row.delivery_boot));
                }
                update.exec(&s.db).await?;
            }
        }
    }
    Ok(())
}

pub async fn scheduler(s: AppState, mut drain: watch::Receiver<bool>) {
    // With the scheduler active, `recovery.orphans` handles dead owners only.
    let Some(decided) = s.scheduler.decided_or_drained(&mut drain).await else {
        return;
    };
    if decided && !s.scheduler.active() {
        if let Err(error) = recover_deliveries(&s.db).await {
            tracing::error!(%error,"告警投递恢复失败");
            return;
        }
    }
    let mut cleanup = std::time::Instant::now();
    loop {
        if std::time::Instant::now() >= cleanup && !s.scheduler.active() {
            if let Err(error) = prune(&s).await {
                tracing::error!(%error,"告警历史清理失败");
            }
            cleanup = std::time::Instant::now() + Duration::from_secs(60);
        }
        if *drain.borrow() {
            break;
        }
        match enabled_rules(&s).await {
            Ok(rows) => {
                let started = std::time::Instant::now();
                let mut ok = true;
                for row in owned_rules(&s.scheduler, rows) {
                    if *drain.borrow() || !s.scheduler.claiming() {
                        break;
                    }
                    if let Err(error) = evaluate(&s, row).await {
                        ok = false;
                        tracing::error!(%error,"告警检查失败");
                    }
                }
                s.scheduler
                    .record("alerts.evaluate", ok, started.elapsed().as_millis() as i64);
            }
            Err(error) => tracing::error!(%error,"告警规则读取失败"),
        }
        tokio::select! {_=drain.changed()=>{},_=tokio::time::sleep(Duration::from_secs(2))=>{}}
    }
}
pub(crate) async fn enabled_rules(s: &AppState) -> Result<Vec<rules::Model>> {
    Ok(rules::Entity::find()
        .filter(rules::Column::Enabled.eq(1))
        .all(&s.db)
        .await?)
}

/// The rules this node evaluates: its shard once the scheduler is active.
pub(crate) fn owned_rules(
    handle: &crate::scheduler::Handle,
    rows: Vec<rules::Model>,
) -> Vec<rules::Model> {
    handle.retain_owned("alerts.evaluate", rows, |row| row.id)
}

pub async fn ensure_unreferenced(
    conn: &impl ConnectionTrait,
    workspace: Id,
    kind: &str,
    ids: &[Id],
) -> Result<()> {
    if rules::Entity::find()
        .filter(rules::Column::WorkspaceId.eq(workspace))
        .filter(rules::Column::TargetKind.eq(kind))
        .filter(rules::Column::TargetRef.is_in(ids.iter().copied()))
        .one(conn)
        .await?
        .is_some()
    {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("alerts.targetReferenced"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod locale_tests {
    use super::*;
    use crate::i18n::{Locale, render_stored, with_locale};
    use sea_orm::{ActiveModelTrait, Database, IntoActiveModel};
    use sea_orm_migration::MigratorTrait;

    #[tokio::test]
    async fn application_health_delivery_uses_the_saved_channel_language() {
        let (_dir, s) = crate::deployments::blueprint_tests::fixture(&[]).await;
        let (send, mut received) = tokio::sync::mpsc::channel(2);
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let send = send.clone();
                async move {
                    send.send(body).await.unwrap();
                    StatusCode::NO_CONTENT
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let webhook = format!("http://{}", listener.local_addr().unwrap());
        let receiver = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (_, Json(channel)) = super::super::center::create(
            State(s.clone()),
            crate::agents::tests::admin(1),
            Json(serde_json::from_value(json!({
                "name":"Test", "provider":"Webhook", "webhook":webhook, "language":"ms-MY", "enabled":true
            })).unwrap()),
        ).await.unwrap();
        let channel_id: Id = serde_json::from_value(channel["id"].clone()).unwrap();
        let rule = rules::Model {
            id: 17,
            workspace_id: 1,
            name: "Edge health".into(),
            description: String::new(),
            target_kind: "application-health".into(),
            target_ref: 19,
            metric: "health-failed".into(),
            threshold: 0,
            enabled: 1,
            run_as: 1,
            webhook: String::new(),
            notification_channel_id: channel_id.into(),
            last_error: String::new(),
            version: 1,
            created_at: 1,
            updated_at: 1,
        };
        let mut row = events::Model {
            delivery_node: 0,
            delivery_boot: String::new(),
            id: 18,
            workspace_id: 1,
            rule_id: 17,
            rule_name: rule.name.clone(),
            target_kind: rule.target_kind.clone(),
            target_ref: 19,
            state: "firing".into(),
            message: i18n::store_message(&Message::new("monitoring.failed")),
            triggered_at: 1_760_000_000_000,
            recovered_at: 0,
            trigger_delivery: String::new(),
            recovery_delivery: String::new(),
            version: 1,
            created_at: 1,
            updated_at: 1,
        };
        events::Entity::insert(row.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        let health = json!({"name":"Edge API","health":"degraded","entry_state":"up",
            "healthy_instances":1,"expected_instances":3,"unknown_instances":1,
            "services":[{"name":"edge","healthy":1,"expected":3,"unknown":1}]});
        with_locale(
            Locale::ZhCn,
            deliver(&s, &rule, 18.into(), false, Some(&health)),
        )
        .await
        .unwrap();
        let notice = tokio::time::timeout(Duration::from_secs(2), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            notice["title"],
            i18n::render(
                Locale::MsMy,
                &Message::new("alerts.noticeTriggered").with("name", "Edge health")
            )
        );
        assert!(
            notice["details"]
                .as_array()
                .unwrap()
                .contains(&json!({"label":"edge","value":"1 / 3"}))
        );
        assert_eq!(notice["data"]["state"], "firing");
        row.recovered_at = row.triggered_at + 60_000;
        row.state = "recovered".into();
        row.into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let healthy = json!({"name":"Edge API","health":"up","entry_state":"up","healthy_instances":3,"expected_instances":3});
        deliver(&s, &rule, 18.into(), true, Some(&healthy))
            .await
            .unwrap();
        let notice = tokio::time::timeout(Duration::from_secs(2), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(notice["event"], "recovered");
        assert!(
            notice["details"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "Masa pulih (UTC)")
        );
        receiver.abort();
    }

    #[tokio::test]
    async fn failover_metric_uses_existing_firing_and_recovery_events() {
        use crate::agents::tests::admin;
        use crate::deployments::{blueprint_tests, events as failover};
        let (_dir, s) = blueprint_tests::fixture(&[6091, 6092]).await;
        let deployment = blueprint_tests::create_app(&s, blueprint_tests::body(&[6091, 6092]))
            .await
            .unwrap();
        let body = || {
            serde_json::from_value(json!({"name":"failover","target_kind":"deployment","target_ref":deployment,"metric":"failover-attention","enabled":true})).unwrap()
        };
        let (_, Json(created)) = create(State(s.clone()), admin(1), Json(body()))
            .await
            .unwrap();
        let id: Id = created["id"].as_str().unwrap().parse().unwrap();
        let rule = rules::Entity::find_by_id(i64::from(id))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert!(!abnormal(&s, &rule, &mut None).await.unwrap().unwrap().0);
        for kind in [failover::Kind::NeedsAttention, failover::Kind::Acknowledged] {
            failover::record(
                &s,
                &s.db,
                failover::NewEvent {
                    workspace: 1.into(),
                    deployment: deployment.parse().unwrap(),
                    kind,
                    instance: "nats-0".into(),
                    host: 6091.into(),
                    revision: 0.into(),
                    message: Message::new("deployment.failoverReason.interrupted"),
                    data: json!({}),
                },
            )
            .await
            .unwrap();
            evaluate(&s, rule.clone()).await.unwrap();
            let rows = events::Entity::find()
                .filter(events::Column::RuleId.eq(id))
                .all(&s.db)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].state,
                if kind == failover::Kind::NeedsAttention {
                    "firing"
                } else {
                    "recovered"
                }
            );
        }
        let err = create(State(s.clone()), admin(2), Json(body()))
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn persisted_event_projection_and_restart_keep_identity_and_legacy_values() {
        let db = Database::connect("sqlite::memory:").await.unwrap();
        crate::migration::Migrator::up(&db, None).await.unwrap();
        let name = r#"User {name} {"$system_message":{"key":"error.forbidden"}}"#;
        let message = Message::new("alerts.metricValue")
            .with("metric", "load1")
            .with("value", "4.20")
            .with("threshold", "3");
        let pending = i18n::store_message(&Message::new("alerts.delivering"));
        for (id, delivery) in [
            (1, pending.clone()),
            (2, "投递中".into()),
            (3, "HTTP 204".into()),
        ] {
            events::Entity::insert(
                events::Model {
                    delivery_node: 0,
                    delivery_boot: String::new(),
                    id,
                    workspace_id: 7,
                    rule_id: 8,
                    rule_name: name.into(),
                    target_kind: "host".into(),
                    target_ref: 9,
                    state: "firing".into(),
                    message: i18n::store_message(&message),
                    triggered_at: 1,
                    recovered_at: 0,
                    trigger_delivery: delivery.clone(),
                    recovery_delivery: delivery,
                    version: 1,
                    created_at: 1,
                    updated_at: 1,
                }
                .into_active_model(),
            )
            .exec(&db)
            .await
            .unwrap();
        }
        recover_deliveries(&db).await.unwrap();
        // A second startup neither changes final statuses nor initiates a retry.
        recover_deliveries(&db).await.unwrap();
        for id in [1, 2, 3] {
            let row = events::Entity::find_by_id(id)
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.rule_name, name);
            if id == 3 {
                assert_eq!(row.trigger_delivery, "HTTP 204");
                assert_eq!(row.recovery_delivery, "HTTP 204");
            } else {
                assert_eq!(
                    row.trigger_delivery,
                    i18n::store_message(&Message::new("alerts.deliveryInterrupted"))
                );
                assert_eq!(row.recovery_delivery, row.trigger_delivery);
            }
            for locale in Locale::ALL {
                let view = with_locale(locale, async { event(row.clone()) }).await;
                assert_eq!(view["rule_name"], name);
                assert_eq!(view["message"], i18n::render(locale, &message));
                assert_eq!(
                    view["trigger_delivery"],
                    render_stored(locale, &row.trigger_delivery)
                );
                assert_eq!(view["state"], "firing");
            }
        }
        let rule = rules::Model {
            id: 8,
            workspace_id: 7,
            name: name.into(),
            description: name.into(),
            target_kind: "host".into(),
            target_ref: 9,
            metric: "load1".into(),
            threshold: 3,
            enabled: 1,
            run_as: 1,
            webhook: String::new(),
            notification_channel_id: 0,
            last_error: i18n::store_message(&Message::new("alerts.targetUnavailable")),
            version: 1,
            created_at: 1,
            updated_at: 1,
        };
        for locale in Locale::ALL {
            let view = with_locale(locale, async { public(rule.clone()) }).await;
            assert_eq!(view["last_error"], render_stored(locale, &rule.last_error));
            assert_eq!(view["name"], name);
            assert_eq!(view["description"], name);
        }
    }
}

#[cfg(test)]
mod shard_tests {
    use super::*;

    fn rule(id: i64) -> rules::Model {
        rules::Model {
            id,
            workspace_id: 1,
            name: format!("rule-{id}"),
            description: String::new(),
            target_kind: "deployment".into(),
            target_ref: 1,
            metric: "health".into(),
            threshold: 1,
            enabled: 1,
            run_as: 1,
            webhook: String::new(),
            notification_channel_id: 0,
            last_error: String::new(),
            version: 1,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn each_rule_is_evaluated_by_one_shard() {
        let (one, two) = crate::scheduler::handle::tests::pair("alerts.evaluate");
        let rows: Vec<_> = (1..=6).map(rule).collect();
        let mut seen: Vec<i64> = owned_rules(&one, rows.clone())
            .into_iter()
            .chain(owned_rules(&two, rows.clone()))
            .map(|row| row.id)
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, (1..=6).collect::<Vec<_>>());
        assert_eq!(owned_rules(&Default::default(), rows).len(), 6);
    }
}

#[cfg(test)]
mod orphan_tests {
    use super::*;
    use sea_orm::{ActiveModelTrait, IntoActiveModel};

    #[tokio::test]
    async fn interrupted_delivery_only_for_dead_owner() {
        let (_dir, s) = crate::agents::tests::setup().await;
        crate::scheduler::nodes::tests::node(
            &s.db,
            1,
            db::now(),
            Some(json!({"boot":"now","scheduler_protocol":1})),
        )
        .await;
        let live = crate::scheduler::nodes::live(&s.db, db::now())
            .await
            .unwrap();
        let delivering = i18n::store_message(&Message::new("alerts.delivering"));
        for (id, boot) in [(21, "before"), (22, "now")] {
            events::Model {
                id,
                workspace_id: 1,
                rule_id: 1,
                rule_name: "rule".into(),
                target_kind: "deployment".into(),
                target_ref: 1,
                state: "firing".into(),
                message: String::new(),
                triggered_at: 0,
                recovered_at: 0,
                trigger_delivery: delivering.clone(),
                recovery_delivery: String::new(),
                delivery_node: 1,
                delivery_boot: boot.into(),
                version: 1,
                created_at: 0,
                updated_at: 0,
            }
            .into_active_model()
            .insert(&s.db)
            .await
            .unwrap();
        }
        recover_orphans(&s, &live, None).await.unwrap();
        let delivery = |id: i64| {
            let s = s.clone();
            async move {
                events::Entity::find_by_id(id)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .unwrap()
                    .trigger_delivery
            }
        };
        assert!(delivery(21).await.contains("alerts.deliveryInterrupted"));
        assert_eq!(delivery(22).await, delivering);
    }
}
