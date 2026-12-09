//! Delivery planning: milestones are delivery points with a date and hold
//! iterations (time boxes); tasks and defects are planned into an iteration,
//! goals and requirements target a milestone. The roadmap puts milestones,
//! their iterations and their goals/requirements on one time line.
use super::api::{self, Ctx, container, live};
use super::model::{self, Status};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{iterations, milestones, work_items as items, workspaces},
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter,
    QueryOrder, Set, sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const MILESTONE_STATUSES: [&str; 4] = ["planned", "active", "done", "cancelled"];
const ITERATION_STATUSES: [&str; 3] = ["planned", "active", "done"];
/// The longest iteration a burndown is drawn for.
const MAX_BURNDOWN_DAYS: i64 = 366;

const MILESTONE_SPEC: Spec = Spec {
    search: &["name"],
    filters: &["status"],
    sortable: &["due_date", "start_date", "name", "created_at", "updated_at"],
    default_sort: "due_date",
};
const ITERATION_SPEC: Spec = Spec {
    search: &["name"],
    filters: &["status", "milestone_id"],
    sortable: &["start_date", "due_date", "name", "created_at", "updated_at"],
    default_sort: "start_date",
};

pub(crate) fn plan_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.plan_invalid"),
    )
}

pub(crate) async fn live_milestone(
    conn: &impl ConnectionTrait,
    workspace: Id,
    id: i64,
) -> Result<Option<milestones::Model>> {
    Ok(milestones::Entity::find_by_id(id)
        .filter(milestones::Column::WorkspaceId.eq(workspace))
        .filter(milestones::Column::DeletedAt.eq(0))
        .one(conn)
        .await?)
}

pub(crate) async fn live_iteration(
    conn: &impl ConnectionTrait,
    workspace: Id,
    id: i64,
) -> Result<Option<iterations::Model>> {
    Ok(iterations::Entity::find_by_id(id)
        .filter(iterations::Column::WorkspaceId.eq(workspace))
        .filter(iterations::Column::DeletedAt.eq(0))
        .one(conn)
        .await?)
}

/// Done/total counts, estimates and logged time of tasks and defects.
/// Progress is the done count; hours are secondary information only.
#[derive(Default, Clone, Copy)]
struct Tally {
    total: u64,
    done: u64,
    estimate: i64,
    done_estimate: i64,
    logged: i64,
}

impl Tally {
    fn add(&mut self, row: &items::Model, logged: i64) {
        let finished = Status::parse(&row.status).finished();
        self.total += 1;
        self.estimate += i64::from(row.estimate_minutes);
        self.logged += logged;
        if finished {
            self.done += 1;
            self.done_estimate += i64::from(row.estimate_minutes);
        }
    }
    fn merge(&mut self, other: Tally) {
        self.total += other.total;
        self.done += other.done;
        self.estimate += other.estimate;
        self.done_estimate += other.done_estimate;
        self.logged += other.logged;
    }
    fn json(&self) -> Value {
        json!({
            "total": self.total, "done": self.done,
            "estimate_minutes": self.estimate, "done_estimate_minutes": self.done_estimate,
            "logged_minutes": self.logged,
            "progress": (self.done * 100).checked_div(self.total).unwrap_or(0) as i64,
        })
    }
}

/// Tallies of every iteration's tasks and defects, in two queries.
async fn iteration_tallies(
    conn: &impl ConnectionTrait,
    workspace: Id,
) -> Result<HashMap<i64, Tally>> {
    let logged = super::worklog::logged(conn, workspace, None).await?;
    let mut out: HashMap<i64, Tally> = HashMap::new();
    for row in live(workspace)
        .filter(items::Column::IterationId.ne(0))
        .all(conn)
        .await?
    {
        if !container(&row.kind) {
            out.entry(row.iteration_id)
                .or_default()
                .add(&row, logged.get(&row.id).copied().unwrap_or(0));
        }
    }
    Ok(out)
}

fn milestone_json(m: &milestones::Model) -> Value {
    json!({
        "id": Id::from(m.id), "name": m.name, "version": m.version, "description": m.description, "status": m.status,
        "release_notes": m.release_notes.clone().unwrap_or_default(),
        "start_date": m.start_date, "due_date": m.due_date,
        "created_at": m.created_at, "updated_at": m.updated_at,
    })
}

fn iteration_json(i: &iterations::Model, milestone: Option<&str>, tally: Tally) -> Value {
    json!({
        "id": Id::from(i.id), "milestone_id": Id::from(i.milestone_id), "milestone_name": milestone,
        "name": i.name, "version": i.version, "description": i.description, "status": i.status,
        "start_date": i.start_date, "due_date": i.due_date,
        "created_at": i.created_at, "updated_at": i.updated_at,
        "stats": tally.json(),
    })
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PlanBody {
    name: Option<String>,
    /// Optional version label shown on the roadmap, e.g. 1.0.0 or 0.3.
    version: Option<String>,
    description: Option<String>,
    status: Option<String>,
    start_date: Option<String>,
    due_date: Option<String>,
    /// Iterations only: the milestone they belong to.
    milestone_id: Option<Id>,
}

struct Plan {
    name: String,
    version: String,
    description: String,
    status: String,
    start_date: String,
    due_date: String,
    milestone_id: i64,
}

impl Plan {
    fn apply(mut self, body: PlanBody) -> Plan {
        if let Some(v) = body.name {
            self.name = v.trim().to_owned();
        }
        if let Some(v) = body.version {
            self.version = v.trim().to_owned();
        }
        if let Some(v) = body.description {
            self.description = v;
        }
        if let Some(v) = body.status {
            self.status = v.trim().to_owned();
        }
        if let Some(v) = body.start_date {
            self.start_date = v.trim().to_owned();
        }
        if let Some(v) = body.due_date {
            self.due_date = v.trim().to_owned();
        }
        if let Some(v) = body.milestone_id {
            self.milestone_id = i64::from(v);
        }
        self
    }
    fn check(&self, statuses: &[&str], dated: bool) -> Result<()> {
        let ok = (1..=200).contains(&self.name.chars().count())
            && self.version.chars().count() <= 40
            && self.description.chars().count() <= 20_000
            && statuses.contains(&self.status.as_str())
            && [&self.start_date, &self.due_date]
                .iter()
                .all(|d| d.is_empty() || model::parse_date(d).is_some())
            && (self.start_date.is_empty()
                || self.due_date.is_empty()
                || self.start_date <= self.due_date)
            // An iteration is a time box: it needs both ends.
            && (!dated || (!self.start_date.is_empty() && !self.due_date.is_empty()));
        if ok { Ok(()) } else { Err(plan_invalid()) }
    }
}

// ---------------------------------------------------------------- milestones

pub async fn list_milestones(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let query = ListQuery::parse(&MILESTONE_SPEC, &raw)?;
    let base = milestones::Entity::find().filter(milestones::Column::DeletedAt.eq(0));
    let (rows, total): (Vec<milestones::Model>, u64) =
        resource::list(&s.db, &MILESTONE_SPEC, base, &scope.workspace_id, &query).await?;
    let tallies = iteration_tallies(&s.db, scope.workspace_id).await?;
    let all_iterations = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(iterations::Column::DeletedAt.eq(0))
        .all(&s.db)
        .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|m| {
            let mut tally = Tally::default();
            let mut count = 0;
            for i in all_iterations.iter().filter(|i| i.milestone_id == m.id) {
                count += 1;
                tally.merge(tallies.get(&i.id).copied().unwrap_or_default());
            }
            let mut v = milestone_json(m);
            v["iteration_count"] = json!(count);
            v["stats"] = tally.json();
            v
        })
        .collect();
    Ok(Json(
        json!({"items": items, "total": total, "page": query.page, "page_size": query.page_size}),
    ))
}

pub async fn get_milestone(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let m = live_milestone(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(milestone_json(&m)))
}

pub async fn create_milestone(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<PlanBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    if body.milestone_id.is_some() {
        return Err(plan_invalid());
    }
    let plan = Plan {
        name: String::new(),
        version: String::new(),
        description: String::new(),
        status: "planned".into(),
        start_date: String::new(),
        due_date: String::new(),
        milestone_id: 0,
    }
    .apply(body);
    plan.check(&MILESTONE_STATUSES, false)?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let row = milestones::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        name: plan.name,
        version: plan.version,
        description: plan.description,
        release_notes: None,
        status: plan.status,
        start_date: plan.start_date,
        due_date: plan.due_date,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        deleted_at: 0,
        deleted_by: 0,
    };
    milestones::Entity::insert(row.clone().into_active_model())
        .exec(&s.db)
        .await?;
    Ok((StatusCode::CREATED, Json(milestone_json(&row))))
}

pub async fn update_milestone(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<PlanBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    if body.milestone_id.is_some() {
        return Err(plan_invalid());
    }
    let row = live_milestone(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let plan = Plan {
        name: row.name.clone(),
        version: row.version.clone(),
        description: row.description.clone(),
        status: row.status.clone(),
        start_date: row.start_date.clone(),
        due_date: row.due_date.clone(),
        milestone_id: 0,
    }
    .apply(body);
    plan.check(&MILESTONE_STATUSES, false)?;
    let mut active = row.into_active_model();
    active.name = Set(plan.name);
    active.version = Set(plan.version);
    active.description = Set(plan.description);
    active.status = Set(plan.status);
    active.start_date = Set(plan.start_date);
    active.due_date = Set(plan.due_date);
    active.updated_at = Set(db::now());
    active.updated_by = Set(i64::from(scope.user.id));
    let saved = milestones::Entity::update(active).exec(&s.db).await?;
    Ok(Json(milestone_json(&saved)))
}

/// A milestone with iterations stays; goals and requirements that targeted
/// it become unscheduled.
pub async fn remove_milestone(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = live_milestone(&tx, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let count = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(iterations::Column::MilestoneId.eq(row.id))
        .filter(iterations::Column::DeletedAt.eq(0))
        .count(&tx)
        .await?;
    if count > 0 {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("collaboration.milestone_has_iterations").with("count", count.to_string()),
        ));
    }
    items::Entity::update_many()
        .col_expr(items::Column::MilestoneId, Expr::value(0_i64))
        .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(items::Column::MilestoneId.eq(row.id))
        .exec(&tx)
        .await?;
    milestones::Entity::update_many()
        .col_expr(milestones::Column::DeletedAt, Expr::value(db::now()))
        .col_expr(
            milestones::Column::DeletedBy,
            Expr::value(i64::from(scope.user.id)),
        )
        .filter(milestones::Column::Id.eq(row.id))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- iterations

async fn milestone_names(
    conn: &impl ConnectionTrait,
    workspace: Id,
) -> Result<HashMap<i64, String>> {
    Ok(milestones::Entity::find()
        .filter(milestones::Column::WorkspaceId.eq(workspace))
        .filter(milestones::Column::DeletedAt.eq(0))
        .all(conn)
        .await?
        .into_iter()
        .map(|m| (m.id, m.name))
        .collect())
}

/// Iterations, by start date; `milestone_id` narrows to one milestone.
pub async fn list_iterations(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let query = ListQuery::parse(&ITERATION_SPEC, &raw)?;
    let base = iterations::Entity::find().filter(iterations::Column::DeletedAt.eq(0));
    let (rows, total): (Vec<iterations::Model>, u64) =
        resource::list(&s.db, &ITERATION_SPEC, base, &scope.workspace_id, &query).await?;
    let names = milestone_names(&s.db, scope.workspace_id).await?;
    let tallies = iteration_tallies(&s.db, scope.workspace_id).await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|i| {
            iteration_json(
                i,
                names.get(&i.milestone_id).map(String::as_str),
                tallies.get(&i.id).copied().unwrap_or_default(),
            )
        })
        .collect();
    Ok(Json(
        json!({"items": items, "total": total, "page": query.page, "page_size": query.page_size}),
    ))
}

pub async fn get_iteration(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let i = live_iteration(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let names = milestone_names(&s.db, scope.workspace_id).await?;
    let tallies = iteration_tallies(&s.db, scope.workspace_id).await?;
    Ok(Json(iteration_json(
        &i,
        names.get(&i.milestone_id).map(String::as_str),
        tallies.get(&i.id).copied().unwrap_or_default(),
    )))
}

async fn check_milestone(conn: &impl ConnectionTrait, workspace: Id, id: i64) -> Result<()> {
    if id != 0 && live_milestone(conn, workspace, id).await?.is_none() {
        return Err(plan_invalid());
    }
    Ok(())
}

pub async fn create_iteration(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<PlanBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    let plan = Plan {
        name: String::new(),
        version: String::new(),
        description: String::new(),
        status: "planned".into(),
        start_date: String::new(),
        due_date: String::new(),
        milestone_id: 0,
    }
    .apply(body);
    plan.check(&ITERATION_STATUSES, true)?;
    check_milestone(&s.db, scope.workspace_id, plan.milestone_id).await?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let row = iterations::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        name: plan.name,
        version: plan.version,
        description: plan.description,
        status: plan.status,
        start_date: plan.start_date,
        due_date: plan.due_date,
        milestone_id: plan.milestone_id,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        deleted_at: 0,
        deleted_by: 0,
    };
    iterations::Entity::insert(row.clone().into_active_model())
        .exec(&s.db)
        .await?;
    let names = milestone_names(&s.db, scope.workspace_id).await?;
    Ok((
        StatusCode::CREATED,
        Json(iteration_json(
            &row,
            names.get(&row.milestone_id).map(String::as_str),
            Tally::default(),
        )),
    ))
}

pub async fn update_iteration(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<PlanBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let row = live_iteration(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let plan = Plan {
        name: row.name.clone(),
        version: row.version.clone(),
        description: row.description.clone(),
        status: row.status.clone(),
        start_date: row.start_date.clone(),
        due_date: row.due_date.clone(),
        milestone_id: row.milestone_id,
    }
    .apply(body);
    plan.check(&ITERATION_STATUSES, true)?;
    if plan.milestone_id != row.milestone_id {
        check_milestone(&s.db, scope.workspace_id, plan.milestone_id).await?;
    }
    let mut active = row.into_active_model();
    active.name = Set(plan.name);
    active.version = Set(plan.version);
    active.description = Set(plan.description);
    active.status = Set(plan.status);
    active.start_date = Set(plan.start_date);
    active.due_date = Set(plan.due_date);
    active.milestone_id = Set(plan.milestone_id);
    active.updated_at = Set(db::now());
    active.updated_by = Set(i64::from(scope.user.id));
    let saved = iterations::Entity::update(active).exec(&s.db).await?;
    let names = milestone_names(&s.db, scope.workspace_id).await?;
    let tallies = iteration_tallies(&s.db, scope.workspace_id).await?;
    Ok(Json(iteration_json(
        &saved,
        names.get(&saved.milestone_id).map(String::as_str),
        tallies.get(&saved.id).copied().unwrap_or_default(),
    )))
}

/// Deleting an iteration returns its items to the unplanned pool.
pub async fn remove_iteration(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = live_iteration(&tx, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    items::Entity::update_many()
        .col_expr(items::Column::IterationId, Expr::value(0_i64))
        .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(items::Column::IterationId.eq(row.id))
        .exec(&tx)
        .await?;
    iterations::Entity::update_many()
        .col_expr(iterations::Column::DeletedAt, Expr::value(db::now()))
        .col_expr(
            iterations::Column::DeletedBy,
            Expr::value(i64::from(scope.user.id)),
        )
        .filter(iterations::Column::Id.eq(row.id))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarryBody {
    /// Where unfinished items go; "0" returns them to the unplanned pool.
    to_iteration_id: Id,
}

/// Moves the iteration's unfinished tasks and defects to another iteration
/// (or the unplanned pool), recording the move on each item.
pub async fn carry_over(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<CarryBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let from = live_iteration(&tx, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let to = i64::from(body.to_iteration_id);
    if to == from.id || (to != 0 && live_iteration(&tx, scope.workspace_id, to).await?.is_none()) {
        return Err(plan_invalid());
    }
    let by = i64::from(scope.user.id);
    let mut moved = 0;
    for row in live(scope.workspace_id)
        .filter(items::Column::IterationId.eq(from.id))
        .all(&tx)
        .await?
    {
        if Status::parse(&row.status).finished() || container(&row.kind) {
            continue;
        }
        items::Entity::update_many()
            .col_expr(items::Column::IterationId, Expr::value(to))
            .col_expr(items::Column::UpdatedAt, Expr::value(db::now()))
            .col_expr(items::Column::UpdatedBy, Expr::value(by))
            .filter(items::Column::Id.eq(row.id))
            .exec(&tx)
            .await?;
        let mut next = row.clone();
        next.iteration_id = to;
        api::record(
            &s,
            &tx,
            &next,
            "updated",
            json!({"iteration_id": {"before": Id::from(from.id), "after": Id::from(to)}}),
            by,
        )
        .await?;
        moved += 1;
    }
    tx.commit().await?;
    Ok(Json(json!({"moved": moved})))
}

/// Remaining tasks and defects at the end of each day of the iteration, with
/// the ideal straight line. Days after today have no remaining count.
pub async fn burndown(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let it = live_iteration(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(
        burndown_of(&s.db, scope.workspace_id, &it, db::now()).await?,
    ))
}

/// The burndown of one iteration at `now` (also part of its report).
pub(crate) async fn burndown_of(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    it: &iterations::Model,
    now: i64,
) -> Result<Value> {
    let timezone = workspaces::Entity::find_by_id(i64::from(workspace_id))
        .one(conn)
        .await?
        .and_then(|w| w.timezone)
        .unwrap_or_else(|| "UTC".to_owned());
    let today = model::today_in(&timezone, now);
    let (Some(start), Some(end)) = (
        model::parse_date(&it.start_date),
        model::parse_date(&it.due_date),
    ) else {
        return Err(plan_invalid());
    };
    let span = (end - start).num_days().min(MAX_BURNDOWN_DAYS);
    let rows: Vec<items::Model> = live(workspace_id)
        .filter(items::Column::IterationId.eq(it.id))
        .all(conn)
        .await?
        .into_iter()
        .filter(|r| !container(&r.kind))
        .collect();
    // The day each finished item was closed, in the workspace calendar.
    let closed: Vec<Option<String>> = rows
        .iter()
        .map(|r| {
            (Status::parse(&r.status).finished() && r.closed_at > 0)
                .then(|| model::today_in(&timezone, r.closed_at))
        })
        .collect();
    let total = rows.len() as f64;
    let days: Vec<Value> = (0..=span)
        .map(|offset| {
            let day = (start + chrono::Duration::days(offset))
                .format("%Y-%m-%d")
                .to_string();
            let remaining = (day <= today).then(|| {
                closed
                    .iter()
                    .filter(|c| c.as_ref().is_none_or(|at| *at > day))
                    .count()
            });
            let ideal = if span == 0 {
                0.0
            } else {
                total * (1.0 - offset as f64 / span as f64)
            };
            json!({"day": day, "remaining": remaining, "ideal": (ideal * 10.0).round() / 10.0})
        })
        .collect();
    Ok(json!({"total": rows.len(), "days": days, "today": today}))
}

// ---------------------------------------------------------------- roadmap

/// Milestones by date with their iterations and the goals and requirements
/// due for them; goals and requirements with no milestone come last.
pub async fn roadmap(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let ms = milestones::Entity::find()
        .filter(milestones::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(milestones::Column::DeletedAt.eq(0))
        .order_by_asc(milestones::Column::DueDate)
        .order_by_asc(milestones::Column::CreatedAt)
        .all(&s.db)
        .await?;
    let its = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(iterations::Column::DeletedAt.eq(0))
        .order_by_asc(iterations::Column::StartDate)
        .all(&s.db)
        .await?;
    let tallies = iteration_tallies(&s.db, scope.workspace_id).await?;
    let containers: Vec<items::Model> = live(scope.workspace_id)
        .filter(items::Column::Kind.is_in(["goal", "requirement"]))
        .order_by_asc(items::Column::Number)
        .all(&s.db)
        .await?;
    let ctx = Ctx::load(&s.db, scope.workspace_id, &containers).await?;
    let brief = |row: &items::Model| {
        let v = ctx.json(row);
        json!({
            "id": v["id"], "number": v["number"], "kind": v["kind"], "title": v["title"],
            "status": v["status"], "progress": v["progress"], "due_date": v["due_date"],
            "start_date": v["start_date"], "parent_id": v["parent_id"], "overdue": v["overdue"],
        })
    };
    let names: HashMap<i64, &str> = ms.iter().map(|m| (m.id, m.name.as_str())).collect();
    let iteration_view = |i: &iterations::Model| {
        iteration_json(
            i,
            names.get(&i.milestone_id).copied(),
            tallies.get(&i.id).copied().unwrap_or_default(),
        )
    };
    let milestones: Vec<Value> = ms
        .iter()
        .map(|m| {
            let mut v = milestone_json(m);
            v["iterations"] = json!(
                its.iter()
                    .filter(|i| i.milestone_id == m.id)
                    .map(iteration_view)
                    .collect::<Vec<_>>()
            );
            v["items"] = json!(
                containers
                    .iter()
                    .filter(|c| c.milestone_id == m.id)
                    .map(brief)
                    .collect::<Vec<_>>()
            );
            v
        })
        .collect();
    let spans: HashMap<i64, (String, String)> = its
        .iter()
        .map(|i| (i.id, (i.start_date.clone(), i.due_date.clone())))
        .collect();
    let dependencies =
        super::links::iteration_dependencies(&s.db, scope.workspace_id, &spans).await?;
    Ok(Json(json!({
        "today": ctx.today,
        "dependencies": dependencies,
        "milestones": milestones,
        "loose_iterations": its.iter().filter(|i| i.milestone_id == 0 || !names.contains_key(&i.milestone_id)).map(iteration_view).collect::<Vec<_>>(),
        "unscheduled": containers.iter().filter(|c| c.milestone_id == 0).map(brief).collect::<Vec<_>>(),
    })))
}
