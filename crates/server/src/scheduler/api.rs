//! Platform console for the scheduler: built-in and workspace tasks, nodes
//! and runs. Every endpoint requires a platform administrator. Workspace
//! tasks keep running as their `run_as` user whatever the console does.
use super::{
    handle::Dispatch,
    leader,
    nodes::{self, Executor},
    registry::{self, Kind},
    routing::{self, Routing},
};
use crate::{
    accounts::{
        platform::{Admin, check_admin},
        workspace::Scope,
    },
    cron_jobs::Body,
    db,
    entities::{
        cron_jobs as jobs, cron_runs, locks, scheduler_runs as runs, scheduler_tasks as tasks,
        workspaces,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, TransactionTrait,
    sea_query::{Expr, ExprTrait, Func},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

fn bad(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::BAD_REQUEST, Message::new(key))
}

fn conflict(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new(key))
}

async fn platform_activity(
    s: &AppState,
    conn: &impl ConnectionTrait,
    admin: &Admin,
    action: &str,
    resource: &str,
    resource_id: Id,
    details: Value,
) -> Result<()> {
    crate::hosts::activity_record(
        s,
        conn,
        Id::from(0),
        (admin.0.user.id, &admin.0.user.name),
        action,
        resource,
        resource_id,
        details,
    )
    .await
}

/// Resident shards a node holds, read from each task's stored assignment.
fn shards(rows: &[tasks::Model], node: i64) -> Vec<Value> {
    rows.iter()
        .filter(|row| registry::find(&row.key).is_some_and(|def| def.kind == Kind::Resident))
        .filter_map(|row| {
            let assignment: Value = serde_json::from_str(&row.assignment).ok()?;
            let nodes: Vec<i64> = assignment["nodes"]
                .as_array()?
                .iter()
                .filter_map(Value::as_i64)
                .collect();
            let index = nodes.iter().position(|id| *id == node)?;
            Some(json!({"key": row.key, "index": index, "total": nodes.len()}))
        })
        .collect()
}

fn node_json(node: &Executor, rows: &[tasks::Model], leader: Option<i64>) -> Value {
    json!({
        "worker_id": node.worker_id,
        "boot": node.boot,
        "version": node.version,
        "protocol": node.protocol,
        "hostname": node.info["hostname"],
        "heartbeat_at": node.heartbeat_at,
        "started_at": node.info["started_at"],
        "leader": leader == Some(node.worker_id),
        "counters": node.info.get("scheduler").cloned().unwrap_or_else(|| json!({})),
        "shards": shards(rows, node.worker_id),
    })
}

/// The live scheduling lease, as `(node, boot, expires_at)`.
async fn lease(conn: &impl ConnectionTrait, now: i64) -> Result<Option<(i64, String, i64)>> {
    let row = locks::Entity::find_by_id(leader::LEASE.to_owned())
        .one(conn)
        .await?
        .filter(|row| row.expires_at > now);
    Ok(row.and_then(|row| {
        let (node, boot) = row.owner.split_once(':')?;
        Some((node.parse().ok()?, boot.to_owned(), row.expires_at))
    }))
}

async fn current_tasks(conn: &impl ConnectionTrait) -> Result<Vec<tasks::Model>> {
    Ok(tasks::Entity::find()
        .filter(tasks::Column::Removed.eq(0))
        .order_by_asc(tasks::Column::Key)
        .all(conn)
        .await?)
}

/// The cron runs behind workspace scheduler records, by id.
async fn cron_states(
    conn: &impl ConnectionTrait,
    ids: &[i64],
) -> Result<HashMap<i64, cron_runs::Model>> {
    let mut found = HashMap::new();
    for chunk in ids.chunks(500) {
        for run in cron_runs::Entity::find()
            .filter(cron_runs::Column::Id.is_in(chunk.to_vec()))
            .all(conn)
            .await?
        {
            found.insert(run.id, run);
        }
    }
    Ok(found)
}

pub async fn overview(State(s): State<AppState>, admin: Admin) -> Result<Json<Value>> {
    check_admin(&s.db, &admin).await?;
    let now = db::now();
    let leader = lease(&s.db, now).await?;
    let live = nodes::live_for(&s, now).await?;
    let rows = current_tasks(&s.db).await?;
    let builtin_paused = rows.iter().filter(|row| row.enabled == 0).count() as u64;
    let workspace_total = jobs::Entity::find().count(&s.db).await?;
    let workspace_paused = jobs::Entity::find()
        .filter(jobs::Column::Enabled.eq(0))
        .count(&s.db)
        .await?;
    let since = now - DAY_MS;
    let rows_24h: Vec<(i64, String, String, i64)> = runs::Entity::find()
        .select_only()
        .column(runs::Column::ScheduledAt)
        .column(runs::Column::State)
        .column(runs::Column::TaskKind)
        .column(runs::Column::RefId)
        .filter(runs::Column::ScheduledAt.gte(since))
        .into_tuple()
        .all(&s.db)
        .await?;
    let refs: Vec<i64> = rows_24h
        .iter()
        .filter(|row| row.2 == "workspace" && row.3 != 0)
        .map(|row| row.3)
        .collect();
    let states = cron_states(&s.db, &refs).await?;
    let recent: Vec<(i64, String)> = rows_24h
        .into_iter()
        .map(|(at, state, kind, reference)| {
            let state = match states.get(&reference) {
                Some(run) if kind == "workspace" => run.state.clone(),
                _ => state,
            };
            (at, state)
        })
        .collect();
    let start = since - since.rem_euclid(HOUR_MS);
    let mut hourly: Vec<(i64, u64, u64)> =
        (0..25).map(|hour| (start + hour * HOUR_MS, 0, 0)).collect();
    let (mut failed, mut lost) = (0u64, 0u64);
    for (at, state) in &recent {
        let bad_run = state == "failed" || state == "lost";
        if let Some(entry) = hourly.get_mut(((at - start) / HOUR_MS) as usize) {
            entry.1 += 1;
            entry.2 += u64::from(bad_run);
        }
        failed += u64::from(state == "failed");
        lost += u64::from(state == "lost");
    }
    let leader_node = leader.as_ref().map(|lease| lease.0);
    Ok(Json(json!({
        "active": s.scheduler.active(),
        "gate": nodes::gate(&live),
        "leader": leader.map(|(node, boot, expires_at)| json!({"node": node, "boot": boot, "expires_at": expires_at})),
        "nodes": live.iter().map(|node| node_json(node, &rows, leader_node)).collect::<Vec<_>>(),
        "tasks": {
            "total": rows.len() as u64 + workspace_total,
            "paused": builtin_paused + workspace_paused,
        },
        "runs_24h": {"total": recent.len(), "failed": failed, "lost": lost},
        "hourly": hourly
            .into_iter()
            .map(|(hour, total, failed)| json!({"hour": hour, "total": total, "failed": failed}))
            .collect::<Vec<_>>(),
        "now": now,
    })))
}

pub async fn list_nodes(State(s): State<AppState>, admin: Admin) -> Result<Json<Value>> {
    check_admin(&s.db, &admin).await?;
    let now = db::now();
    let leader = lease(&s.db, now).await?.map(|lease| lease.0);
    let live = nodes::live_for(&s, now).await?;
    let rows = current_tasks(&s.db).await?;
    let items: Vec<Value> = live
        .iter()
        .map(|node| node_json(node, &rows, leader))
        .collect();
    let total = items.len();
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": 1,
        "page_size": total.max(1),
    })))
}

fn page_of(raw: &HashMap<String, String>) -> Result<(u64, u64)> {
    let number = |key: &str, default: u64| -> Result<u64> {
        match raw.get(key).filter(|value| !value.is_empty()) {
            Some(value) => value.parse::<u64>().map_err(|_| bad("request.query")),
            None => Ok(default),
        }
    };
    let page = number("page", 1)?;
    let size = number("page_size", 20)?;
    if page == 0 || !(1..=100).contains(&size) {
        return Err(bad("request.query"));
    }
    Ok((page, size))
}

fn builtin_json(row: &tasks::Model, last: Option<Value>) -> Value {
    let def = registry::find(&row.key);
    json!({
        "kind": "builtin",
        "key": row.key,
        "name": row.key,
        "task_kind": match def.map(|def| def.kind) {
            Some(Kind::Resident) => "resident",
            _ => "periodic",
        },
        "workspace_id": "0",
        "workspace_name": "",
        "schedule_kind": row.schedule_kind,
        "schedule": row.schedule,
        "timezone": row.timezone,
        "routing": row.routing,
        "routings": def
            .map(|def| def.routings.iter().map(|r| r.as_str()).collect::<Vec<_>>())
            .unwrap_or_default(),
        "min_interval_ms": def.map(|def| def.min_interval_ms).unwrap_or(0),
        "param_keys": def.map(|def| def.params).unwrap_or(&[]),
        "params": serde_json::from_str::<Value>(&row.params).unwrap_or_else(|_| json!({})),
        "timeout_ms": row.timeout_ms,
        "max_retries": row.max_retries,
        "retry_delay_ms": row.retry_delay_ms,
        "log_success": row.log_success != 0,
        "enabled": row.enabled != 0,
        "last": last,
        "next_at": row.next_trigger_at,
        "version": row.version,
    })
}

fn finished_or_scheduled(finished: i64, scheduled: i64) -> i64 {
    if finished > 0 { finished } else { scheduled }
}

async fn builtin_last(conn: &impl ConnectionTrait, key: &str) -> Result<Option<Value>> {
    Ok(runs::Entity::find()
        .filter(runs::Column::TaskKind.eq("builtin"))
        .filter(runs::Column::TaskKey.eq(key))
        .order_by_desc(runs::Column::ScheduledAt)
        .one(conn)
        .await?
        .map(|run| {
            json!({
                "state": run.state,
                "at": finished_or_scheduled(run.finished_at, run.scheduled_at),
                "node": run.node,
            })
        }))
}

async fn workspace_last(conn: &impl ConnectionTrait, job: i64) -> Result<Option<Value>> {
    Ok(cron_runs::Entity::find()
        .filter(cron_runs::Column::JobId.eq(job))
        .order_by_desc(cron_runs::Column::ScheduledAt)
        .one(conn)
        .await?
        .map(|run| {
            json!({
                "state": run.state,
                "at": finished_or_scheduled(run.finished_at, run.scheduled_at),
                "node": run.node,
                "run_id": Id::from(run.id),
            })
        }))
}

/// Built-in tasks first, then workspace tasks; one page may hold both.
pub async fn list_tasks(
    State(s): State<AppState>,
    admin: Admin,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    check_admin(&s.db, &admin).await?;
    let (page, size) = page_of(&raw)?;
    let kind = raw.get("kind").map(String::as_str).unwrap_or("all");
    let state = raw.get("state").map(String::as_str).unwrap_or("");
    if !matches!(kind, "" | "all" | "builtin" | "workspace")
        || !matches!(state, "" | "enabled" | "paused")
    {
        return Err(bad("request.query"));
    }
    let workspace = match raw.get("workspace_id").filter(|value| !value.is_empty()) {
        Some(value) => Some(value.parse::<i64>().map_err(|_| bad("request.query"))?),
        None => None,
    };
    let search = raw
        .get("q")
        .map(|q| q.trim().to_lowercase())
        .filter(|q| !q.is_empty());
    let builtin: Vec<tasks::Model> = if kind == "workspace" || workspace.is_some() {
        Vec::new()
    } else {
        current_tasks(&s.db)
            .await?
            .into_iter()
            .filter(|row| match state {
                "enabled" => row.enabled != 0,
                "paused" => row.enabled == 0,
                _ => true,
            })
            .filter(|row| search.as_ref().is_none_or(|q| row.key.contains(q.as_str())))
            .collect()
    };
    let offset = (page - 1) * size;
    let mut items = Vec::new();
    for row in builtin.iter().skip(offset as usize).take(size as usize) {
        items.push(builtin_json(row, builtin_last(&s.db, &row.key).await?));
    }
    let mut workspace_total = 0;
    if kind != "builtin" {
        let mut select = jobs::Entity::find();
        if let Some(id) = workspace {
            select = select.filter(jobs::Column::WorkspaceId.eq(id));
        }
        match state {
            "enabled" => select = select.filter(jobs::Column::Enabled.ne(0)),
            "paused" => select = select.filter(jobs::Column::Enabled.eq(0)),
            _ => {}
        }
        if let Some(q) = &search {
            select = select.filter(
                Expr::expr(Func::lower(Expr::col(jobs::Column::Name))).like(format!("%{q}%")),
            );
        }
        workspace_total = select.clone().count(&s.db).await?;
        let room = size - items.len() as u64;
        if room > 0 {
            let rows = select
                .order_by_asc(jobs::Column::WorkspaceId)
                .order_by_asc(jobs::Column::Id)
                .offset(offset.saturating_sub(builtin.len() as u64))
                .limit(room)
                .all(&s.db)
                .await?;
            let ids: Vec<i64> = rows.iter().map(|row| row.workspace_id).collect();
            let spaces: HashMap<i64, workspaces::Model> = workspaces::Entity::find()
                .filter(workspaces::Column::Id.is_in(ids))
                .all(&s.db)
                .await?
                .into_iter()
                .map(|row| (row.id, row))
                .collect();
            for row in rows {
                let body: Option<Body> = serde_json::from_str(&row.config).ok();
                let space = spaces.get(&row.workspace_id);
                items.push(json!({
                    "kind": "workspace",
                    "id": Id::from(row.id),
                    "name": row.name,
                    "workspace_id": Id::from(row.workspace_id),
                    "workspace_name": space.map(|w| w.name.as_str()).unwrap_or_default(),
                    "workspace_slug": space.map(|w| w.slug.as_str()).unwrap_or_default(),
                    "scope": row.scope,
                    "schedule_kind": "cron",
                    "schedule": body.as_ref().map(|b| b.schedule.as_str()).unwrap_or_default(),
                    "timezone": body.as_ref().map(|b| b.timezone.as_str()).unwrap_or_default(),
                    "routing": "claim",
                    "enabled": row.enabled != 0,
                    "run_as_name": row.run_as_name,
                    "last": workspace_last(&s.db, row.id).await?,
                    "next_at": row.next_run_at,
                    "version": row.version,
                }));
            }
        }
    }
    Ok(Json(json!({
        "items": items,
        "total": builtin.len() as u64 + workspace_total,
        "page": page,
        "page_size": size,
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltinPatch {
    pub version: i64,
    pub enabled: Option<bool>,
    pub schedule_kind: Option<String>,
    pub schedule: Option<String>,
    pub timezone: Option<String>,
    pub routing: Option<String>,
    pub timeout_ms: Option<i64>,
    pub max_retries: Option<i64>,
    pub retry_delay_ms: Option<i64>,
    pub log_success: Option<bool>,
    pub params: Option<Map<String, Value>>,
}

fn check_params(def: &registry::TaskDef, params: &Map<String, Value>) -> Result<()> {
    if params.keys().any(|key| !def.params.contains(&key.as_str())) {
        return Err(bad("scheduler.paramsInvalid"));
    }
    Ok(())
}

async fn builtin_row(conn: &impl ConnectionTrait, key: &str) -> Result<tasks::Model> {
    tasks::Entity::find_by_id(key.to_owned())
        .filter(tasks::Column::Removed.eq(0))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// Check a changed schedule against what the task allows.
fn check_schedule(
    def: &registry::TaskDef,
    kind: &str,
    schedule: &str,
    timezone: &str,
) -> Result<()> {
    if def.kind == Kind::Resident {
        return Err(bad("scheduler.residentSchedule"));
    }
    match kind {
        "interval" => {
            let interval: i64 = schedule
                .parse()
                .map_err(|_| bad("scheduler.scheduleInvalid"))?;
            if interval < def.min_interval_ms {
                return Err(bad("scheduler.intervalTooShort"));
            }
        }
        "cron" => {
            let zone = if timezone.is_empty() { "UTC" } else { timezone };
            crate::cron_jobs::next_schedule(schedule, zone, db::now())?;
        }
        _ => return Err(bad("scheduler.scheduleInvalid")),
    }
    Ok(())
}

pub async fn update_builtin(
    State(s): State<AppState>,
    admin: Admin,
    Path(key): Path<String>,
    Json(patch): Json<BuiltinPatch>,
) -> Result<Json<Value>> {
    check_admin(&s.db, &admin).await?;
    let def = registry::find(&key).ok_or_else(ApiError::missing)?;
    let row = builtin_row(&s.db, &key).await?;
    if let Some(value) = &patch.routing {
        let routing = Routing::parse(value).ok_or_else(|| bad("scheduler.routingInvalid"))?;
        if !def.routings.contains(&routing) {
            return Err(bad("scheduler.routingInvalid"));
        }
    }
    let schedule_kind = patch.schedule_kind.clone().unwrap_or(row.schedule_kind);
    let schedule = patch
        .schedule
        .as_deref()
        .map(str::trim)
        .unwrap_or(&row.schedule)
        .to_owned();
    let timezone = patch.timezone.clone().unwrap_or(row.timezone);
    let rescheduled =
        patch.schedule_kind.is_some() || patch.schedule.is_some() || patch.timezone.is_some();
    if rescheduled {
        check_schedule(def, &schedule_kind, &schedule, &timezone)?;
    }
    if patch
        .timeout_ms
        .is_some_and(|ms| !(1_000..=DAY_MS).contains(&ms))
        || patch.max_retries.is_some_and(|n| !(0..=10).contains(&n))
        || patch
            .retry_delay_ms
            .is_some_and(|ms| !(1_000..=HOUR_MS).contains(&ms))
    {
        return Err(bad("scheduler.configurationInvalid"));
    }
    if let Some(params) = &patch.params {
        check_params(def, params)?;
    }
    let now = db::now();
    let tx = s.db.begin().await?;
    let mut update = tasks::Entity::update_many()
        .col_expr(
            tasks::Column::Version,
            Expr::col(tasks::Column::Version).add(1),
        )
        .col_expr(tasks::Column::UpdatedAt, Expr::value(now))
        .col_expr(
            tasks::Column::UpdatedBy,
            Expr::value(i64::from(admin.0.user.id)),
        );
    if let Some(enabled) = patch.enabled {
        update = update.col_expr(tasks::Column::Enabled, Expr::value(i64::from(enabled)));
    }
    if rescheduled {
        update = update
            .col_expr(tasks::Column::ScheduleKind, Expr::value(schedule_kind))
            .col_expr(tasks::Column::Schedule, Expr::value(schedule))
            .col_expr(tasks::Column::Timezone, Expr::value(timezone));
    }
    // The scheduling node computes the next trigger afresh on first sight.
    if rescheduled || patch.enabled == Some(true) {
        update = update.col_expr(tasks::Column::NextTriggerAt, Expr::value(0));
    }
    if let Some(routing) = &patch.routing {
        update = update.col_expr(tasks::Column::Routing, Expr::value(routing.clone()));
    }
    if let Some(ms) = patch.timeout_ms {
        update = update.col_expr(tasks::Column::TimeoutMs, Expr::value(ms));
    }
    if let Some(n) = patch.max_retries {
        update = update.col_expr(tasks::Column::MaxRetries, Expr::value(n));
    }
    if let Some(ms) = patch.retry_delay_ms {
        update = update.col_expr(tasks::Column::RetryDelayMs, Expr::value(ms));
    }
    if let Some(on) = patch.log_success {
        update = update.col_expr(tasks::Column::LogSuccess, Expr::value(i64::from(on)));
    }
    if let Some(params) = &patch.params {
        update = update.col_expr(
            tasks::Column::Params,
            Expr::value(Value::Object(params.clone()).to_string()),
        );
    }
    let count = update
        .filter(tasks::Column::Key.eq(&key))
        .filter(tasks::Column::Version.eq(patch.version))
        .exec(&tx)
        .await?
        .rows_affected;
    if count == 0 {
        return Err(conflict("scheduler.changed"));
    }
    platform_activity(
        &s,
        &tx,
        &admin,
        "scheduler-task-update",
        "scheduler-tasks",
        Id::from(0),
        json!({
            "key": key,
            "enabled": patch.enabled,
            "schedule_kind": patch.schedule_kind,
            "schedule": patch.schedule,
            "timezone": patch.timezone,
            "routing": patch.routing,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"key": key, "version": patch.version + 1})))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBody {
    #[serde(default)]
    pub params: Option<Map<String, Value>>,
}

/// One manual run of a periodic built-in task, routed like a scheduled one.
pub async fn run_builtin(
    State(s): State<AppState>,
    admin: Admin,
    Path(key): Path<String>,
    Json(body): Json<RunBody>,
) -> Result<(StatusCode, Json<Value>)> {
    check_admin(&s.db, &admin).await?;
    let def = registry::find(&key).ok_or_else(ApiError::missing)?;
    if def.kind == Kind::Resident {
        return Err(bad("scheduler.residentNoRun"));
    }
    let row = builtin_row(&s.db, &key).await?;
    let mut params = match serde_json::from_str::<Value>(&row.params) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Some(extra) = &body.params {
        check_params(def, extra)?;
        params.extend(extra.clone());
    }
    let busy = runs::Entity::find()
        .filter(runs::Column::TaskKind.eq("builtin"))
        .filter(runs::Column::TaskKey.eq(&key))
        .filter(runs::Column::State.is_in(["queued", "running"]))
        .one(&s.db)
        .await?
        .is_some();
    if busy {
        return Err(conflict("scheduler.busy"));
    }
    // While the old loops run, nothing would take the run.
    if !s.scheduler.active() {
        return Err(conflict("scheduler.inactive"));
    }
    let now = db::now();
    let live: Vec<Executor> = nodes::live_for(&s, now)
        .await?
        .into_iter()
        .filter(|node| node.protocol >= nodes::PROTOCOL)
        .collect();
    let me = s.scheduler.worker_id();
    let routing = Routing::parse(&row.routing).unwrap_or(def.routing);
    let targets = if routing == Routing::Leader {
        let node = lease(&s.db, now).await?.map_or(me, |lease| lease.0);
        vec![(node, None)]
    } else {
        let mut ids: Vec<i64> = live
            .iter()
            .filter(|node| !node.draining())
            .map(|node| node.worker_id)
            .collect();
        if ids.is_empty() {
            ids.push(me);
        }
        routing::pick(routing, &ids, &key, (now / 1000) as u64, me)
    };
    let tx = s.db.begin().await?;
    let mut dispatches = Vec::new();
    for (node, shard) in targets {
        let boot = live
            .iter()
            .find(|executor| executor.worker_id == node)
            .map(|executor| executor.boot.as_str())
            .unwrap_or(if node == me { s.scheduler.boot() } else { "" });
        let id = leader::insert(
            &tx,
            &s.scheduler,
            &key,
            node,
            boot,
            shard,
            "queued",
            "",
            "manual",
            now,
        )
        .await?;
        let sealed = s.vault.seal(
            &Value::Object(params.clone()).to_string(),
            &format!("scheduler-run:{id}"),
        )?;
        runs::Entity::update_many()
            .col_expr(runs::Column::SealedParams, Expr::value(sealed))
            .col_expr(
                runs::Column::TriggeredBy,
                Expr::value(i64::from(admin.0.user.id)),
            )
            .filter(runs::Column::Id.eq(id))
            .exec(&tx)
            .await?;
        dispatches.push((
            node,
            Dispatch {
                key: key.clone(),
                run_id: id,
                shard,
                params: Value::Object(params.clone()),
            },
        ));
    }
    let ids: Vec<Id> = dispatches.iter().map(|(_, d)| Id::from(d.run_id)).collect();
    platform_activity(
        &s,
        &tx,
        &admin,
        "scheduler-task-run",
        "scheduler-tasks",
        Id::from(0),
        json!({"key": key, "run_ids": ids, "params": body.params}),
    )
    .await?;
    tx.commit().await?;
    for (node, dispatch) in dispatches {
        leader::send(&s.scheduler, s.cluster.as_deref(), node, dispatch);
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"ids": ids}))))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePatch {
    pub version: i64,
    pub enabled: Option<bool>,
    pub schedule: Option<String>,
    pub timezone: Option<String>,
}

fn corrupt() -> ApiError {
    bad("cron.configCorrupt")
}

/// Pause, resume or reschedule a workspace task. Nothing else changes: the
/// task keeps running as its `run_as` user.
pub async fn update_workspace(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
    Json(patch): Json<WorkspacePatch>,
) -> Result<Json<Value>> {
    check_admin(&s.db, &admin).await?;
    let workspace = jobs::Entity::find_by_id(i64::from(id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?
        .workspace_id;
    let tx = crate::variables::transaction(&s, Id::from(workspace)).await?;
    let row = jobs::Entity::find_by_id(i64::from(id))
        .filter(jobs::Column::WorkspaceId.eq(workspace))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut body: Body = serde_json::from_str(&row.config).map_err(|_| corrupt())?;
    if let Some(schedule) = &patch.schedule {
        body.schedule = schedule.trim().to_owned();
    }
    if let Some(timezone) = &patch.timezone {
        body.timezone = timezone.trim().to_owned();
    }
    if let Some(enabled) = patch.enabled {
        body.enabled = enabled;
    }
    let now = db::now();
    // Checked even while paused; the workspace's business time zone, when
    // set, decides the next run as it does on the workspace page.
    crate::cron_jobs::next_schedule(&body.schedule, &body.timezone, now)?;
    let next = crate::cron_jobs::next_in_workspace(&tx, Id::from(workspace), &body, now).await?;
    let config = serde_json::to_string(&body).map_err(|_| corrupt())?;
    let count = jobs::Entity::update_many()
        .col_expr(jobs::Column::Config, Expr::value(config))
        .col_expr(jobs::Column::Enabled, Expr::value(i64::from(body.enabled)))
        .col_expr(
            jobs::Column::NextRunAt,
            Expr::value(if body.enabled { next } else { 0 }),
        )
        .col_expr(
            jobs::Column::Version,
            Expr::col(jobs::Column::Version).add(1),
        )
        .col_expr(jobs::Column::UpdatedAt, Expr::value(now))
        .filter(jobs::Column::WorkspaceId.eq(workspace))
        .filter(jobs::Column::Id.eq(row.id))
        .filter(jobs::Column::Version.eq(patch.version))
        .exec(&tx)
        .await?
        .rows_affected;
    if count == 0 {
        return Err(conflict("cron.configChanged"));
    }
    let details = json!({
        "by": "platform",
        "name": row.name,
        "enabled": body.enabled,
        "schedule": body.schedule,
        "timezone": body.timezone,
    });
    crate::hosts::activity_record(
        &s,
        &tx,
        Id::from(workspace),
        (admin.0.user.id, &admin.0.user.name),
        "schedule-update",
        "cron-jobs",
        id,
        details.clone(),
    )
    .await?;
    let mut platform = details;
    platform["workspace_id"] = json!(Id::from(workspace));
    platform_activity(
        &s,
        &tx,
        &admin,
        "scheduler-task-update",
        "cron-jobs",
        id,
        platform,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"id": id, "version": patch.version + 1})))
}

fn run_as_denied() -> ApiError {
    ApiError::localized(StatusCode::FORBIDDEN, Message::new("scheduler.runAsDenied"))
}

/// Run a workspace task once as its `run_as` user, with that user's current
/// permissions; the platform administrator is recorded as the trigger only.
pub async fn run_workspace(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
) -> Result<(StatusCode, Json<Value>)> {
    check_admin(&s.db, &admin).await?;
    let row = jobs::Entity::find_by_id(i64::from(id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let workspace = Id::from(row.workspace_id);
    let scope = Scope::for_actor(&s, workspace, Id::from(row.run_as))
        .await
        .map_err(|_| run_as_denied())?;
    scope
        .require("cron-jobs.run")
        .map_err(|_| run_as_denied())?;
    let body: Body = serde_json::from_str(&row.config).map_err(|_| corrupt())?;
    crate::cron_jobs::validate(&s.db, &scope, &body, false)
        .await
        .map_err(|error| {
            if error.0 == StatusCode::FORBIDDEN {
                run_as_denied()
            } else {
                error
            }
        })?;
    let tx = crate::variables::transaction(&s, workspace).await?;
    let current = jobs::Entity::find_by_id(row.id)
        .filter(jobs::Column::WorkspaceId.eq(row.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if current.version != row.version || crate::cron_jobs::busy(&tx, workspace, id).await? {
        return Err(conflict("cron.changedOrBusy"));
    }
    // Execution builds its scope from `cron_runs.triggered_by`, so that is
    // run_as; the administrator is recorded in the scheduler log instead.
    let now = db::now();
    let run = crate::cron_jobs::insert_run(
        &s,
        &tx,
        &row,
        Id::from(row.run_as),
        "manual",
        "queued",
        None,
        now,
    )
    .await?;
    runs::Entity::insert(runs::ActiveModel {
        id: sea_orm::Set(s.scheduler.next_id()?),
        task_kind: sea_orm::Set("workspace".into()),
        task_key: sea_orm::Set(String::new()),
        job_id: sea_orm::Set(row.id),
        workspace_id: sea_orm::Set(row.workspace_id),
        trigger: sea_orm::Set("manual".into()),
        node: sea_orm::Set(0),
        node_boot: sea_orm::Set(String::new()),
        shard_index: sea_orm::Set(0),
        shard_total: sea_orm::Set(0),
        state: sea_orm::Set("queued".into()),
        scheduled_at: sea_orm::Set(now),
        dispatched_at: sea_orm::Set(now),
        started_at: sea_orm::Set(0),
        finished_at: sea_orm::Set(0),
        attempt: sea_orm::Set(0),
        message: sea_orm::Set(String::new()),
        ref_id: sea_orm::Set(i64::from(run)),
        sealed_params: sea_orm::Set(None),
        triggered_by: sea_orm::Set(i64::from(admin.0.user.id)),
    })
    .exec_without_returning(&tx)
    .await?;
    crate::hosts::activity_record(
        &s,
        &tx,
        workspace,
        (admin.0.user.id, &admin.0.user.name),
        "run-now",
        "cron-jobs",
        id,
        json!({"run_id": run, "by": "platform"}),
    )
    .await?;
    platform_activity(
        &s,
        &tx,
        &admin,
        "scheduler-task-run",
        "cron-jobs",
        id,
        json!({"workspace_id": workspace, "run_id": run, "name": row.name}),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"id": run}))))
}

const RUN_SPEC: Spec = Spec {
    search: &["task_key"],
    filters: &[
        "task_kind",
        "task_key",
        "job_id",
        "workspace_id",
        "node",
        "state",
        "trigger",
    ],
    sortable: &["scheduled_at"],
    default_sort: "-scheduled_at",
};

pub async fn list_runs(
    State(s): State<AppState>,
    admin: Admin,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    check_admin(&s.db, &admin).await?;
    let mut select = runs::Entity::find();
    if let Some(since) = raw.remove("since").filter(|value| !value.is_empty()) {
        let since: i64 = since.parse().map_err(|_| bad("request.query"))?;
        select = select.filter(runs::Column::ScheduledAt.gte(since));
    }
    let query = ListQuery::parse(&RUN_SPEC, &raw)?;
    let (rows, total) = resource::global_list::<runs::Entity, runs::Model>(
        &s.db, &admin, &RUN_SPEC, select, &query,
    )
    .await?;
    let ids: Vec<i64> = rows
        .iter()
        .map(|row| row.workspace_id)
        .filter(|id| *id != 0)
        .collect();
    let names: HashMap<i64, String> = workspaces::Entity::find()
        .filter(workspaces::Column::Id.is_in(ids))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect();
    let refs: Vec<i64> = rows
        .iter()
        .filter(|row| row.task_kind == "workspace" && row.ref_id != 0)
        .map(|row| row.ref_id)
        .collect();
    let cron = cron_states(&s.db, &refs).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|mut row| {
            // A workspace record shows how its cron run went.
            if let Some(run) = cron
                .get(&row.ref_id)
                .filter(|_| row.task_kind == "workspace")
            {
                row.state = run.state.clone();
                row.node = run.node;
                row.started_at = run.started_at;
                row.finished_at = run.finished_at;
                row.message = crate::i18n::display_text_stored(&run.output)
                    .chars()
                    .take(300)
                    .collect();
            } else {
                row.message = crate::i18n::display_stored(&row.message);
            }
            json!({
                "id": Id::from(row.id),
                "task_kind": row.task_kind,
                "task_key": row.task_key,
                "job_id": Id::from(row.job_id),
                "workspace_id": Id::from(row.workspace_id),
                "workspace_name": names.get(&row.workspace_id).cloned().unwrap_or_default(),
                "trigger": row.trigger,
                "node": row.node,
                "shard": (row.shard_total > 0)
                    .then(|| json!({"index": row.shard_index, "total": row.shard_total})),
                "state": row.state,
                "scheduled_at": row.scheduled_at,
                "started_at": row.started_at,
                "finished_at": row.finished_at,
                "elapsed_ms": (row.started_at > 0 && row.finished_at >= row.started_at)
                    .then(|| row.finished_at - row.started_at),
                "attempt": row.attempt,
                "message": row.message,
                "ref_id": Id::from(row.ref_id),
                "triggered_by": Id::from(row.triggered_by),
            })
        })
        .collect();
    Ok(Json(
        json!({"items": items, "total": total, "page": query.page, "page_size": query.page_size}),
    ))
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
