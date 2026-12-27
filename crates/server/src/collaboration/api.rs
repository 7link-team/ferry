//! `/api/workspaces/{ws}/work-items`: CRUD, history, transitions and board
//! order. Every query is bound to the scope's workspace and skips logically
//! deleted rows; every write appends to `work_item_events`.
use super::model::{self, Status, TurnView};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        ai_agents, ai_conversations, ai_turns as turns, users,
        work_item_collaborators as collaborators, work_item_events as events, work_items as items,
        workspace_members, workspaces,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Set, sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// What an item can be waiting for: nothing, or a person to step in.
pub(crate) const ATTENTION: [&str; 2] = ["", "human"];

pub(crate) const KINDS: [&str; 4] = ["goal", "requirement", "task", "defect"];

/// Goals and requirements hold other items; their progress comes from them.
pub(crate) fn container(kind: &str) -> bool {
    matches!(kind, "goal" | "requirement")
}
pub(crate) const PRIORITIES: [&str; 4] = ["urgent", "high", "medium", "low"];
pub(crate) const SEVERITIES: [&str; 3] = ["critical", "major", "minor"];
/// Collaborators per item, besides its assignee.
const MAX_COLLABORATORS: usize = 20;

const SPEC: Spec = Spec {
    search: &["title"],
    filters: &[
        "number",
        "kind",
        "status",
        "priority",
        "assignee_kind",
        "assignee_id",
        "parent_id",
        "iteration_id",
        "milestone_id",
        "conversation_id",
        "origin_conversation_id",
        "attention",
    ],
    sortable: &[
        "number",
        "rank",
        "due_date",
        "start_date",
        "priority",
        "created_at",
        "updated_at",
    ],
    default_sort: "-number",
};

pub(crate) fn invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.invalid"),
    )
}
fn parent_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.parent_invalid"),
    )
}
fn assignee_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.assignee_invalid"),
    )
}

// ---------------------------------------------------------------- reading

/// Everything an item's computed fields need, loaded once per response.
pub(crate) struct Ctx {
    pub today: String,
    pub timezone: String,
    turns: HashMap<i64, TurnView>,
    /// conversation id → state; a linked id missing here was deleted.
    rooms: HashMap<i64, String>,
    assignees: HashMap<(String, i64), Value>,
    /// parent id → live children (for progress through the tree).
    children: HashMap<i64, Vec<items::Model>>,
    /// item id → its collaborators (kind, id), in a stable order.
    collaborators: HashMap<i64, Vec<(String, i64)>>,
    /// item id → minutes logged on it.
    logged: HashMap<i64, i64>,
    /// kind → its custom fields and workflow.
    schemes: HashMap<String, super::schemes::Scheme>,
    /// item id → its custom field values.
    values: HashMap<i64, serde_json::Map<String, Value>>,
}

/// Collaborators of these items, by item.
pub(crate) async fn collaborators_of(
    conn: &impl ConnectionTrait,
    ids: Vec<i64>,
) -> Result<HashMap<i64, Vec<(String, i64)>>> {
    let mut out: HashMap<i64, Vec<(String, i64)>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    for c in collaborators::Entity::find()
        .filter(collaborators::Column::WorkItemId.is_in(ids))
        .order_by_asc(collaborators::Column::Kind)
        .order_by_asc(collaborators::Column::MemberId)
        .all(conn)
        .await?
    {
        out.entry(c.work_item_id)
            .or_default()
            .push((c.kind, c.member_id));
    }
    Ok(out)
}

impl Ctx {
    pub(crate) async fn load(
        conn: &impl ConnectionTrait,
        workspace_id: Id,
        rows: &[items::Model],
    ) -> Result<Ctx> {
        Ctx::load_at(conn, workspace_id, rows, db::now()).await
    }

    pub(crate) async fn load_at(
        conn: &impl ConnectionTrait,
        workspace_id: Id,
        rows: &[items::Model],
        now: i64,
    ) -> Result<Ctx> {
        let timezone = workspaces::Entity::find_by_id(i64::from(workspace_id))
            .one(conn)
            .await?
            .and_then(|w| w.timezone)
            .unwrap_or_else(|| "UTC".to_owned());
        let today = model::today_in(&timezone, now);
        let linked: Vec<i64> = rows
            .iter()
            .map(|r| r.conversation_id)
            .filter(|id| *id != 0)
            .collect();
        let rooms = if linked.is_empty() {
            HashMap::new()
        } else {
            ai_conversations::Entity::find()
                .filter(ai_conversations::Column::Id.is_in(linked.clone()))
                .filter(ai_conversations::Column::WorkspaceId.eq(workspace_id))
                .all(conn)
                .await?
                .into_iter()
                .map(|c| (c.id, c.state))
                .collect()
        };
        let turns = latest_turns(conn, linked).await?;
        // Any item may have been broken down, so its progress needs the tree.
        let mut children: HashMap<i64, Vec<items::Model>> = HashMap::new();
        for row in live(workspace_id)
            .filter(items::Column::ParentId.ne(0))
            .all(conn)
            .await?
        {
            children.entry(row.parent_id).or_default().push(row);
        }
        let collaborators = collaborators_of(conn, rows.iter().map(|r| r.id).collect()).await?;
        let extra: Vec<(String, i64)> = collaborators
            .values()
            .flatten()
            .cloned()
            .chain(
                rows.iter()
                    .filter(|r| r.attention_agent_id != 0)
                    .map(|r| ("agent".to_owned(), r.attention_agent_id)),
            )
            .collect();
        let assignees = assignees(conn, workspace_id, rows, &extra).await?;
        let logged = super::worklog::logged(
            conn,
            workspace_id,
            Some(rows.iter().map(|r| r.id).collect()),
        )
        .await?;
        let schemes = super::schemes::load_all(conn, workspace_id).await?;
        let values = super::schemes::values_of(conn, rows.iter().map(|r| r.id).collect()).await?;
        Ok(Ctx {
            today,
            timezone,
            turns,
            rooms,
            assignees,
            children,
            collaborators,
            logged,
            schemes,
            values,
        })
    }

    /// Whether an item has been broken down into live children.
    pub(crate) fn has_children(&self, id: i64) -> bool {
        self.children.get(&id).is_some_and(|c| !c.is_empty())
    }

    fn progress(&self, goal: i64) -> u8 {
        let mut leaves = Vec::new();
        let mut stack = vec![goal];
        let mut seen = HashSet::new();
        while let Some(parent) = stack.pop() {
            if !seen.insert(parent) {
                continue;
            }
            for child in self.children.get(&parent).into_iter().flatten() {
                // A broken-down item counts through what it was broken into.
                if container(&child.kind) || self.has_children(child.id) {
                    stack.push(child.id);
                } else {
                    leaves.push((Status::parse(&child.status), child.estimate_minutes));
                }
            }
        }
        model::progress(&leaves)
    }

    pub(crate) fn assignee(&self, kind: &str, id: i64) -> Option<Value> {
        self.assignees.get(&(kind.to_owned(), id)).cloned()
    }

    pub(crate) fn blocked(&self, row: &items::Model) -> Option<model::Blocked> {
        model::blocked(
            Status::parse(&row.status),
            &row.blocked_reason,
            self.turns.get(&row.conversation_id).cloned(),
        )
    }

    pub(crate) fn json(&self, row: &items::Model) -> Value {
        let status = Status::parse(&row.status);
        let blocked = self
            .blocked(row)
            .map(|b| json!({"kind": b.kind(), "reason": b.reason()}));
        let scheme = self.schemes.get(&row.kind).cloned().unwrap_or_default();
        let (stage, next) = scheme.flow_json(row);
        json!({
            "id": Id::from(row.id),
            "number": row.number,
            "kind": row.kind,
            "parent_id": Id::from(row.parent_id),
            "title": row.title,
            "description": row.description,
            "status": status.as_str(),
            "stage": stage,
            "next": next,
            "custom_fields": scheme.values_json(self.values.get(&row.id)),
            "priority": row.priority,
            "severity": row.severity,
            "assignee_kind": row.assignee_kind,
            "assignee_id": Id::from(row.assignee_id),
            "assignee": self.assignees.get(&(row.assignee_kind.clone(), row.assignee_id)),
            "start_date": row.start_date,
            "due_date": row.due_date,
            "estimate_minutes": row.estimate_minutes,
            "logged_minutes": self.logged.get(&row.id).copied().unwrap_or(0),
            "blocked_reason": row.blocked_reason,
            "blocked": blocked,
            "attention": row.attention,
            "attention_note": row.attention_note,
            "attention_at": row.attention_at,
            "attention_agent": (row.attention_agent_id != 0).then(|| {
                self.assignee("agent", row.attention_agent_id)
                    .unwrap_or_else(|| json!({"kind": "agent", "id": Id::from(row.attention_agent_id), "name": "", "avatar": null}))
            }),
            "origin_conversation_id": Id::from(row.origin_conversation_id),
            "conversation_id": Id::from(row.conversation_id),
            "conversation_state": (row.conversation_id != 0).then(|| {
                self.rooms.get(&row.conversation_id).map_or("deleted", String::as_str)
            }),
            "rank": row.rank,
            "iteration_id": Id::from(row.iteration_id),
            "milestone_id": Id::from(row.milestone_id),
            "progress": (container(&row.kind) || self.has_children(row.id)).then(|| self.progress(row.id)),
            "children_count": self.children.get(&row.id).map_or(0, Vec::len),
            "collaborators": self.collaborators.get(&row.id).into_iter().flatten().map(|(kind, id)| {
                self.assignee(kind, *id).unwrap_or_else(|| json!({"kind": kind, "id": Id::from(*id), "name": "", "avatar": null}))
            }).collect::<Vec<_>>(),
            "overdue": model::overdue(status, &row.due_date, &self.today),
            "created_at": row.created_at,
            "created_by": Id::from(row.created_by),
            "updated_at": row.updated_at,
            "updated_by": Id::from(row.updated_by),
            "closed_at": row.closed_at,
            "closed_by": Id::from(row.closed_by),
        })
    }
}

/// The latest non-introduction turn of each conversation, in two queries.
pub(crate) async fn latest_turns(
    conn: &impl ConnectionTrait,
    conversations: Vec<i64>,
) -> Result<HashMap<i64, TurnView>> {
    if conversations.is_empty() {
        return Ok(HashMap::new());
    }
    let latest: Vec<i64> = turns::Entity::find()
        .select_only()
        .column_as(turns::Column::Id.max(), "id")
        .filter(turns::Column::ConversationId.is_in(conversations))
        .filter(turns::Column::Purpose.ne("introduction"))
        .group_by(turns::Column::ConversationId)
        .into_tuple()
        .all(conn)
        .await?;
    Ok(turns::Entity::find()
        .filter(turns::Column::Id.is_in(latest))
        .all(conn)
        .await?
        .into_iter()
        .map(|t| {
            let waiting = crate::conversations::waiting_kind(&t);
            (
                t.conversation_id,
                TurnView {
                    state: t.state,
                    waiting,
                },
            )
        })
        .collect())
}

pub(crate) async fn assignees(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    rows: &[items::Model],
    extra: &[(String, i64)],
) -> Result<HashMap<(String, i64), Value>> {
    let ids = |kind: &str| -> Vec<i64> {
        let mut out: Vec<i64> = rows
            .iter()
            .filter(|r| r.assignee_kind == kind && r.assignee_id != 0)
            .map(|r| r.assignee_id)
            .chain(extra.iter().filter(|(k, _)| k == kind).map(|(_, id)| *id))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    let mut out = HashMap::new();
    let people = ids("user");
    if !people.is_empty() {
        let avatars = crate::accounts::preferences::avatars(conn, people.clone()).await?;
        for user in users::Entity::find()
            .filter(users::Column::Id.is_in(people))
            .all(conn)
            .await?
        {
            out.insert(
                ("user".to_owned(), user.id),
                json!({"kind":"user","id":Id::from(user.id),"name":user.name,"avatar":avatars.get(&user.id)}),
            );
        }
    }
    let robots = ids("agent");
    if !robots.is_empty() {
        for agent in ai_agents::Entity::find()
            .filter(ai_agents::Column::WorkspaceId.eq(workspace_id))
            .filter(ai_agents::Column::Id.is_in(robots))
            .all(conn)
            .await?
        {
            let avatar = agent
                .avatar
                .as_deref()
                .and_then(|v| serde_json::from_str::<Value>(v).ok());
            out.insert(
                ("agent".to_owned(), agent.id),
                json!({"kind":"agent","id":Id::from(agent.id),"name":agent.name,"avatar":avatar,"state":agent.state}),
            );
        }
    }
    Ok(out)
}

pub(crate) fn live(workspace_id: Id) -> sea_orm::Select<items::Entity> {
    items::Entity::find()
        .filter(items::Column::WorkspaceId.eq(workspace_id))
        .filter(items::Column::DeletedAt.eq(0))
}

pub(crate) async fn find(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    id: Id,
) -> Result<items::Model> {
    live(workspace_id)
        .filter(items::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

pub(crate) async fn view(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    row: &items::Model,
) -> Result<Value> {
    let ctx = Ctx::load(conn, workspace_id, std::slice::from_ref(row)).await?;
    Ok(ctx.json(row))
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    // `focus` is a key number from the overview (blocked/overdue/due this week).
    let focus = raw.remove("focus").filter(|f| !f.is_empty());
    let mut base = items::Entity::find().filter(items::Column::DeletedAt.eq(0));
    // Calendar months: due dates are `YYYY-MM-DD` labels, so text order is date order.
    for (key, after) in [("due_from", true), ("due_to", false)] {
        if let Some(day) = raw.remove(key).filter(|v| !v.is_empty()) {
            if model::parse_date(&day).is_none() {
                return Err(invalid());
            }
            base = base.filter(items::Column::DueDate.ne("")).filter(if after {
                items::Column::DueDate.gte(day)
            } else {
                items::Column::DueDate.lte(day)
            });
        }
    }
    // `due` names a range relative to today in the workspace timezone, so a
    // saved view keeps meaning "this week"; `overdue` also means unfinished.
    if let Some(due) = raw.remove("due").filter(|v| !v.is_empty()) {
        let (from, to) = due_range(&s.db, scope.workspace_id, &due).await?;
        base = base.filter(items::Column::DueDate.ne(""));
        if let Some(from) = from {
            base = base.filter(items::Column::DueDate.gte(from));
        }
        base = base.filter(items::Column::DueDate.lte(to));
        if due == "overdue" {
            base = base.filter(items::Column::Status.is_not_in(["done", "closed"]));
        }
    }
    // `goal` is a goal's whole subtree (the overview's scope), unlike `parent_id`.
    if let Some(goal) = raw.remove("goal").filter(|g| !g.is_empty()) {
        let goal: i64 = goal.parse().map_err(|_| invalid())?;
        let all = live(scope.workspace_id).all(&s.db).await?;
        let mut ids = super::overview::subtree(&all, goal);
        ids.remove(&goal);
        base = base.filter(items::Column::Id.is_in(ids));
    }
    // Someone's items: those they are answerable for and those they help with.
    if let (Some(kind), Some(member)) = (
        raw.get("assignee_kind").filter(|k| !k.is_empty()).cloned(),
        raw.get("assignee_id").filter(|v| !v.is_empty()).cloned(),
    ) {
        let member: i64 = member.parse().map_err(|_| invalid())?;
        raw.remove("assignee_kind");
        raw.remove("assignee_id");
        let helping = sea_orm::sea_query::Query::select()
            .column(collaborators::Column::WorkItemId)
            .from(collaborators::Entity)
            .and_where(collaborators::Column::WorkspaceId.eq(scope.workspace_id))
            .and_where(collaborators::Column::Kind.eq(kind.clone()))
            .and_where(collaborators::Column::MemberId.eq(member))
            .to_owned();
        base = base.filter(
            Condition::any()
                .add(
                    Condition::all()
                        .add(items::Column::AssigneeKind.eq(kind))
                        .add(items::Column::AssigneeId.eq(member)),
                )
                .add(items::Column::Id.in_subquery(helping)),
        );
    }
    let query = ListQuery::parse(&SPEC, &raw)?;
    if let Some(focus) = focus {
        let ids =
            super::overview::focus_ids_at(&s.db, scope.workspace_id, &focus, db::now()).await?;
        base = base.filter(items::Column::Id.is_in(ids));
    }
    let (rows, total): (Vec<items::Model>, u64) =
        resource::list(&s.db, &SPEC, base, &scope.workspace_id, &query).await?;
    let ctx = Ctx::load(&s.db, scope.workspace_id, &rows).await?;
    Ok(Json(json!({
        "items": rows.iter().map(|r| ctx.json(r)).collect::<Vec<_>>(),
        "total": total, "page": query.page, "page_size": query.page_size,
    })))
}

/// The due dates (inclusive, `YYYY-MM-DD`) a `due` filter names.
pub(crate) async fn due_range(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    due: &str,
) -> Result<(Option<String>, String)> {
    use chrono::{Datelike, Duration};
    let timezone = workspaces::Entity::find_by_id(i64::from(workspace_id))
        .one(conn)
        .await?
        .and_then(|w| w.timezone)
        .unwrap_or_else(|| "UTC".to_owned());
    let today = model::date_in(&timezone, db::now());
    let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
    let text = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();
    Ok(match due {
        "today" => (Some(text(today)), text(today)),
        "this_week" => (Some(text(monday)), text(monday + Duration::days(6))),
        "next_week" => (
            Some(text(monday + Duration::days(7))),
            text(monday + Duration::days(13)),
        ),
        "overdue" => (None, text(today - Duration::days(1))),
        _ => return Err(invalid()),
    })
}

pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let row = find(&s.db, scope.workspace_id, id).await?;
    let mut value = view(&s.db, scope.workspace_id, &row).await?;
    value["runs"] = json!(super::agent::runs_of(&s.db, scope.workspace_id, row.id).await?);
    // Whether "join" has anything left to do for the caller.
    if row.conversation_id != 0 {
        value["joined"] =
            json!(crate::conversations::reads(&s.db, &scope, row.conversation_id).await?);
    }
    Ok(Json(value))
}

pub async fn events(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    find(&s.db, scope.workspace_id, id).await?;
    let rows = events::Entity::find()
        .filter(events::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(events::Column::WorkItemId.eq(id))
        .order_by_desc(events::Column::CreatedAt)
        .order_by_desc(events::Column::Id)
        .all(&s.db)
        .await?;
    let people: Vec<i64> = rows
        .iter()
        .map(|e| e.created_by)
        .filter(|id| *id != 0)
        .collect();
    let names: HashMap<i64, String> = users::Entity::find()
        .filter(users::Column::Id.is_in(people))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|u| (u.id, u.name))
        .collect();
    Ok(Json(json!({"items": rows.iter().map(|e| json!({
        "id": Id::from(e.id),
        "action": e.action,
        "detail": serde_json::from_str::<Value>(&e.detail).unwrap_or(Value::Null),
        "created_at": e.created_at,
        "created_by": Id::from(e.created_by),
        "created_by_name": names.get(&e.created_by),
    })).collect::<Vec<_>>()})))
}

// ---------------------------------------------------------------- writing

pub(crate) async fn record(
    s: &AppState,
    conn: &impl ConnectionTrait,
    row: &items::Model,
    action: &str,
    detail: Value,
    by: i64,
) -> Result<()> {
    events::Entity::insert(events::ActiveModel {
        id: Set(i64::from(s.next_id()?)),
        workspace_id: Set(row.workspace_id),
        work_item_id: Set(row.id),
        action: Set(action.to_owned()),
        detail: Set(detail.to_string()),
        created_at: Set(db::now()),
        created_by: Set(by),
    })
    .exec(conn)
    .await?;
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Body {
    kind: Option<String>,
    parent_id: Option<Id>,
    title: Option<String>,
    description: Option<String>,
    priority: Option<String>,
    severity: Option<String>,
    assignee_kind: Option<String>,
    assignee_id: Option<Id>,
    start_date: Option<String>,
    due_date: Option<String>,
    estimate_minutes: Option<i32>,
    blocked_reason: Option<String>,
    /// Tasks and defects: the iteration they are planned in ("0" for none).
    iteration_id: Option<Id>,
    /// Goals and requirements: the milestone they are due for ("0" for none).
    milestone_id: Option<Id>,
    /// Replaces the collaborators: people (and Agents, below goals and
    /// requirements) working on it besides the assignee.
    collaborators: Option<Vec<Person>>,
    /// `human` asks a person to step in (with `attention_note` saying what
    /// for); empty clears it.
    attention: Option<String>,
    attention_note: Option<String>,
    /// Custom field values by field key, merged into the item's; null or
    /// empty clears one.
    custom_fields: Option<serde_json::Map<String, Value>>,
    /// An optional workflow stage key or built-in status to apply on update.
    transition_to: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Person {
    kind: String,
    id: Id,
}

/// The editable fields of a work item, validated together.
#[derive(Clone, PartialEq)]
struct Fields {
    kind: String,
    parent_id: i64,
    title: String,
    description: String,
    priority: String,
    severity: String,
    assignee_kind: String,
    assignee_id: i64,
    start_date: String,
    due_date: String,
    estimate_minutes: i32,
    blocked_reason: String,
    iteration_id: i64,
    milestone_id: i64,
    collaborators: Vec<(String, i64)>,
    attention: String,
    attention_note: String,
}

impl Fields {
    fn of(row: &items::Model, collaborators: Vec<(String, i64)>) -> Fields {
        Fields {
            kind: row.kind.clone(),
            parent_id: row.parent_id,
            title: row.title.clone(),
            description: row.description.clone(),
            priority: row.priority.clone(),
            severity: row.severity.clone(),
            assignee_kind: row.assignee_kind.clone(),
            assignee_id: row.assignee_id,
            start_date: row.start_date.clone(),
            due_date: row.due_date.clone(),
            estimate_minutes: row.estimate_minutes,
            blocked_reason: row.blocked_reason.clone(),
            iteration_id: row.iteration_id,
            milestone_id: row.milestone_id,
            collaborators,
            attention: row.attention.clone(),
            attention_note: row.attention_note.clone(),
        }
    }

    fn blank() -> Fields {
        Fields {
            kind: String::new(),
            parent_id: 0,
            title: String::new(),
            description: String::new(),
            priority: "medium".into(),
            severity: String::new(),
            assignee_kind: String::new(),
            assignee_id: 0,
            start_date: String::new(),
            due_date: String::new(),
            estimate_minutes: 0,
            blocked_reason: String::new(),
            iteration_id: 0,
            milestone_id: 0,
            collaborators: Vec::new(),
            attention: String::new(),
            attention_note: String::new(),
        }
    }

    /// Apply a body. A kind change clears fields the new kind does not use.
    fn apply(mut self, body: Body) -> Fields {
        let kind_changed = body.kind.as_ref().is_some_and(|k| *k != self.kind);
        if let Some(v) = body.kind {
            self.kind = v.trim().to_owned();
        }
        if kind_changed {
            if self.kind != "defect" {
                self.severity.clear();
            }
            // Containers target a milestone; tasks and defects sit in an iteration.
            if container(&self.kind) {
                self.iteration_id = 0;
            } else {
                self.milestone_id = 0;
            }
            if container(&self.kind) {
                self.estimate_minutes = 0;
                if self.assignee_kind == "agent" {
                    self.assignee_kind.clear();
                    self.assignee_id = 0;
                }
                self.collaborators.retain(|(kind, _)| kind != "agent");
            }
        }
        if let Some(v) = body.parent_id {
            self.parent_id = i64::from(v);
        }
        if let Some(v) = body.title {
            self.title = v.trim().to_owned();
        }
        if let Some(v) = body.description {
            self.description = v;
        }
        if let Some(v) = body.priority {
            self.priority = v.trim().to_owned();
        }
        if let Some(v) = body.severity {
            self.severity = v.trim().to_owned();
        }
        if let Some(v) = body.assignee_kind {
            self.assignee_kind = v.trim().to_owned();
            if self.assignee_kind.is_empty() {
                self.assignee_id = 0;
            }
        }
        if let Some(v) = body.assignee_id {
            self.assignee_id = i64::from(v);
        }
        if let Some(v) = body.start_date {
            self.start_date = v.trim().to_owned();
        }
        if let Some(v) = body.due_date {
            self.due_date = v.trim().to_owned();
        }
        if let Some(v) = body.estimate_minutes {
            self.estimate_minutes = v;
        }
        if let Some(v) = body.blocked_reason {
            self.blocked_reason = v.trim().to_owned();
        }
        if let Some(v) = body.iteration_id {
            self.iteration_id = i64::from(v);
        }
        if let Some(v) = body.milestone_id {
            self.milestone_id = i64::from(v);
        }
        if let Some(v) = body.attention {
            self.attention = v.trim().to_owned();
            if self.attention.is_empty() {
                self.attention_note.clear();
            }
        }
        if let Some(v) = body.attention_note {
            self.attention_note = v.trim().to_owned();
        }
        if let Some(list) = body.collaborators {
            self.collaborators = list
                .into_iter()
                .map(|p| (p.kind.trim().to_owned(), i64::from(p.id)))
                .collect();
        }
        // The assignee is not also a collaborator.
        let owner = (self.assignee_kind.clone(), self.assignee_id);
        self.collaborators.retain(|c| *c != owner);
        self.collaborators.sort();
        self.collaborators.dedup();
        self
    }

    fn check_shape(&self) -> Result<()> {
        let chars = self.title.chars().count();
        let goal = container(&self.kind);
        let ok = KINDS.contains(&self.kind.as_str())
            && (1..=200).contains(&chars)
            && self.description.chars().count() <= 100_000
            && PRIORITIES.contains(&self.priority.as_str())
            && if self.kind == "defect" {
                SEVERITIES.contains(&self.severity.as_str())
            } else {
                self.severity.is_empty()
            }
            && (0..=100_000).contains(&self.estimate_minutes)
            && (!goal || self.estimate_minutes == 0)
            && (if goal {
                self.iteration_id == 0
            } else {
                self.milestone_id == 0
            })
            && self.blocked_reason.chars().count() <= 500
            && ATTENTION.contains(&self.attention.as_str())
            && self.attention_note.chars().count() <= 500
            && (!self.attention.is_empty() || self.attention_note.is_empty())
            && [&self.start_date, &self.due_date]
                .iter()
                .all(|d| d.is_empty() || model::parse_date(d).is_some())
            && (self.start_date.is_empty()
                || self.due_date.is_empty()
                || self.start_date <= self.due_date);
        if !ok {
            return Err(invalid());
        }
        let assignee_ok = match self.assignee_kind.as_str() {
            "" => self.assignee_id == 0,
            "user" => self.assignee_id != 0,
            "agent" => self.assignee_id != 0 && !goal,
            _ => false,
        };
        let collaborators_ok = self.collaborators.len() <= MAX_COLLABORATORS
            && self
                .collaborators
                .iter()
                .all(|(kind, id)| *id != 0 && (kind == "user" || (kind == "agent" && !goal)));
        if !assignee_ok || !collaborators_ok {
            return Err(assignee_invalid());
        }
        Ok(())
    }
}

/// A planned iteration or milestone must exist in this workspace.
async fn check_plan(conn: &impl ConnectionTrait, workspace_id: Id, f: &Fields) -> Result<()> {
    if f.iteration_id != 0
        && super::planning::live_iteration(conn, workspace_id, f.iteration_id)
            .await?
            .is_none()
    {
        return Err(super::planning::plan_invalid());
    }
    if f.milestone_id != 0
        && super::planning::live_milestone(conn, workspace_id, f.milestone_id)
            .await?
            .is_none()
    {
        return Err(super::planning::plan_invalid());
    }
    Ok(())
}

async fn check_assignee(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    user_id: i64,
    f: &Fields,
) -> Result<()> {
    check_member(conn, workspace_id, user_id, &f.assignee_kind, f.assignee_id).await
}

/// Collaborators added by this change must be assignable too.
async fn check_collaborators(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    user_id: i64,
    before: &[(String, i64)],
    after: &[(String, i64)],
) -> Result<()> {
    for (kind, id) in after.iter().filter(|c| !before.contains(c)) {
        check_member(conn, workspace_id, user_id, kind, *id).await?;
    }
    Ok(())
}

pub(crate) async fn check_member(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    user_id: i64,
    kind: &str,
    member: i64,
) -> Result<()> {
    let found = match kind {
        "user" => {
            workspace_members::Entity::find()
                .filter(workspace_members::Column::WorkspaceId.eq(workspace_id))
                .filter(workspace_members::Column::UserId.eq(member))
                .filter(workspace_members::Column::State.eq("active"))
                .count(conn)
                .await?
                > 0
        }
        "agent" => {
            ai_agents::Entity::find()
                .filter(ai_agents::Column::WorkspaceId.eq(workspace_id))
                .filter(ai_agents::Column::Id.eq(member))
                .filter(ai_agents::Column::State.eq("enabled"))
                // Another member's private Agent is not theirs to hand out.
                .filter(
                    Condition::any()
                        .add(ai_agents::Column::Visibility.eq("workspace"))
                        .add(ai_agents::Column::OwnerId.eq(user_id)),
                )
                .count(conn)
                .await?
                > 0
        }
        _ => true,
    };
    if found {
        Ok(())
    } else {
        Err(assignee_invalid())
    }
}

/// The work breakdown tree, at any depth: goals under goals; requirements
/// under goals or requirements; tasks and defects under any item, but only
/// tasks and defects under them. Never under itself or its own descendants.
pub(crate) fn fits_under(kind: &str, parent: &str) -> bool {
    match kind {
        "goal" => parent == "goal",
        "requirement" => container(parent),
        _ => true,
    }
}

async fn check_tree(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    id: Option<i64>,
    f: &Fields,
) -> Result<()> {
    let all = live(workspace_id).all(conn).await?;
    let by_id: HashMap<i64, &items::Model> = all.iter().map(|r| (r.id, r)).collect();
    if let Some(id) = id
        && !all
            .iter()
            .filter(|r| r.parent_id == id)
            .all(|r| fits_under(&r.kind, &f.kind))
    {
        return Err(parent_invalid());
    }
    if f.parent_id == 0 {
        return Ok(());
    }
    let parent = by_id.get(&f.parent_id).ok_or_else(parent_invalid)?;
    if !fits_under(&f.kind, &parent.kind) {
        return Err(parent_invalid());
    }
    // Walk up from the new parent: reaching this item would make a cycle.
    let mut seen = HashSet::new();
    let mut cursor = f.parent_id;
    while cursor != 0 {
        if Some(cursor) == id || !seen.insert(cursor) {
            return Err(parent_invalid());
        }
        cursor = by_id.get(&cursor).map_or(0, |r| r.parent_id);
    }
    Ok(())
}

/// Replaces an item's collaborators.
async fn save_collaborators(
    s: &AppState,
    conn: &impl ConnectionTrait,
    row: &items::Model,
    list: &[(String, i64)],
    by: i64,
) -> Result<()> {
    collaborators::Entity::delete_many()
        .filter(collaborators::Column::WorkItemId.eq(row.id))
        .exec(conn)
        .await?;
    for (kind, member) in list {
        collaborators::Entity::insert(collaborators::ActiveModel {
            id: Set(i64::from(s.next_id()?)),
            workspace_id: Set(row.workspace_id),
            work_item_id: Set(row.id),
            kind: Set(kind.clone()),
            member_id: Set(*member),
            created_at: Set(db::now()),
            created_by: Set(by),
        })
        .exec(conn)
        .await?;
    }
    Ok(())
}

fn people(list: &[(String, i64)]) -> Value {
    json!(
        list.iter()
            .map(|(kind, id)| json!({"kind": kind, "id": Id::from(*id)}))
            .collect::<Vec<_>>()
    )
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<Body>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    if body.transition_to.is_some() {
        return Err(invalid());
    }
    let mut body = body;
    let patch = body.custom_fields.take().unwrap_or_default();
    let fields = Fields::blank().apply(body);
    fields.check_shape()?;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
        check_assignee(&tx, scope.workspace_id, i64::from(scope.user.id), &fields).await?;
        check_collaborators(
            &tx,
            scope.workspace_id,
            i64::from(scope.user.id),
            &[],
            &fields.collaborators,
        )
        .await?;
        check_tree(&tx, scope.workspace_id, None, &fields).await?;
        check_plan(&tx, scope.workspace_id, &fields).await?;
        let scheme = super::schemes::load(&tx, scope.workspace_id, &fields.kind).await?;
        let values = super::schemes::check_values(
            &tx,
            scope.workspace_id,
            &scheme.fields,
            &serde_json::Map::new(),
            patch.clone(),
            true,
        )
        .await?;
        let number: Option<i64> = items::Entity::find()
            .select_only()
            .column_as(items::Column::Number.max(), "number")
            .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
            .into_tuple::<Option<i64>>()
            .one(&tx)
            .await?
            .flatten();
        let rank = super::rank::append(&tx, scope.workspace_id, Status::Todo).await?;
        let now = db::now();
        let by = i64::from(scope.user.id);
        let f = fields.clone();
        let row = items::Model {
            id: i64::from(s.next_id()?),
            workspace_id: i64::from(scope.workspace_id),
            number: number.unwrap_or(0) + 1,
            kind: f.kind,
            parent_id: f.parent_id,
            title: f.title,
            description: f.description,
            status: Status::Todo.as_str().to_owned(),
            priority: f.priority,
            severity: f.severity,
            assignee_kind: f.assignee_kind,
            assignee_id: f.assignee_id,
            start_date: f.start_date,
            due_date: f.due_date,
            api_token_origin: i64::from(crate::members::ownership::via_token()),
            estimate_minutes: f.estimate_minutes,
            blocked_reason: f.blocked_reason,
            conversation_id: 0,
            attention: f.attention.clone(),
            attention_note: f.attention_note.clone(),
            attention_at: if f.attention.is_empty() { 0 } else { now },
            attention_agent_id: if f.attention.is_empty() {
                0
            } else {
                crate::platform_tools::current_agent().map_or(0, i64::from)
            },
            origin_conversation_id: 0,
            // New items start in the workflow's first status (a to-do one).
            stage: scheme
                .workflow
                .as_ref()
                .map(|w| w.statuses[0].key.clone())
                .unwrap_or_default(),
            rank,
            iteration_id: f.iteration_id,
            milestone_id: f.milestone_id,
            created_at: now,
            created_by: by,
            updated_at: now,
            updated_by: by,
            closed_at: 0,
            closed_by: 0,
            deleted_at: 0,
            deleted_by: 0,
        };
        let active: items::ActiveModel = row.clone().into();
        match items::Entity::insert(active).exec(&tx).await {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.sql_err(),
                    Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
                ) =>
            {
                drop(tx);
                if attempt >= 3 {
                    return Err(ApiError::localized(
                        StatusCode::CONFLICT,
                        Message::new("collaboration.number_conflict"),
                    ));
                }
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        record(
            &s,
            &tx,
            &row,
            "created",
            json!({"number": row.number, "kind": row.kind, "title": row.title}),
            by,
        )
        .await?;
        save_collaborators(&s, &tx, &row, &fields.collaborators, by).await?;
        if !values.is_empty() {
            super::schemes::save_values(&tx, &row, &values, by).await?;
        }
        let value = view(&tx, scope.workspace_id, &row).await?;
        tx.commit().await?;
        let value = super::automation::settle(&s, None, &row, value).await;
        return Ok((StatusCode::CREATED, Json(value)));
    }
}

fn change<T: PartialEq + serde::Serialize>(
    out: &mut serde_json::Map<String, Value>,
    name: &str,
    before: &T,
    after: &T,
) {
    if before != after {
        out.insert(name.to_owned(), json!({"before": before, "after": after}));
    }
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Body>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let mut body = body;
    let transition_to = body.transition_to.take();
    let patch = body.custom_fields.take();
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    let transition_to = transition_to.as_deref().map(str::trim).filter(|target| {
        let current = if row.stage.is_empty() {
            &row.status
        } else {
            &row.stage
        };
        *target != current || body.kind.as_deref().is_some_and(|kind| kind != row.kind)
    });
    let current = collaborators_of(&tx, vec![row.id])
        .await?
        .remove(&row.id)
        .unwrap_or_default();
    let before = Fields::of(&row, current);
    let asked = body.attention.is_some();
    let mut after = before.clone().apply(body);
    // Claiming an item that waits for a person answers it.
    let me = i64::from(scope.user.id);
    if !asked
        && !before.attention.is_empty()
        && (after.assignee_kind.as_str(), after.assignee_id) == ("user", me)
        && (before.assignee_kind.as_str(), before.assignee_id) != ("user", me)
    {
        after.attention.clear();
        after.attention_note.clear();
    }
    let stored = super::schemes::values_of(&tx, vec![row.id])
        .await?
        .remove(&row.id)
        .unwrap_or_default();
    let scheme = super::schemes::load(&tx, scope.workspace_id, &after.kind).await?;
    // Sent values are checked against the item's (new) kind; required
    // fields only when values are being edited.
    let values = match patch {
        Some(patch) => {
            super::schemes::check_values(
                &tx,
                scope.workspace_id,
                &scheme.fields,
                &stored,
                patch,
                true,
            )
            .await?
        }
        None => stored.clone(),
    };
    if after == before && values == stored && transition_to.is_none() {
        let value = view(&tx, scope.workspace_id, &row).await?;
        return Ok(Json(value));
    }
    after.check_shape()?;
    if (after.assignee_kind.as_str(), after.assignee_id)
        != (before.assignee_kind.as_str(), before.assignee_id)
    {
        check_assignee(&tx, scope.workspace_id, i64::from(scope.user.id), &after).await?;
    }
    check_collaborators(
        &tx,
        scope.workspace_id,
        i64::from(scope.user.id),
        &before.collaborators,
        &after.collaborators,
    )
    .await?;
    if after.parent_id != before.parent_id || after.kind != before.kind {
        check_tree(&tx, scope.workspace_id, Some(row.id), &after).await?;
    }
    if (after.iteration_id, after.milestone_id) != (before.iteration_id, before.milestone_id) {
        check_plan(&tx, scope.workspace_id, &after).await?;
    }
    let by = i64::from(scope.user.id);
    let reassigned = (after.assignee_kind.as_str(), after.assignee_id)
        != (before.assignee_kind.as_str(), before.assignee_id);
    let mut next = row.clone();
    next.kind = after.kind.clone();
    next.parent_id = after.parent_id;
    next.title = after.title.clone();
    next.description = after.description.clone();
    next.priority = after.priority.clone();
    next.severity = after.severity.clone();
    next.assignee_kind = after.assignee_kind.clone();
    next.assignee_id = after.assignee_id;
    next.start_date = after.start_date.clone();
    next.due_date = after.due_date.clone();
    if next.due_date != row.due_date {
        next.api_token_origin = i64::from(crate::members::ownership::via_token());
    }
    next.estimate_minutes = after.estimate_minutes;
    next.blocked_reason = after.blocked_reason.clone();
    next.iteration_id = after.iteration_id;
    next.milestone_id = after.milestone_id;
    // Another kind has another workflow: same category, that workflow's status.
    if after.kind != before.kind {
        next.stage = scheme
            .workflow
            .as_ref()
            .map(|w| w.stage_for(Status::parse(&row.status)))
            .unwrap_or_default();
    }
    let attention_changed =
        (&before.attention, &before.attention_note) != (&after.attention, &after.attention_note);
    if attention_changed {
        next.attention = after.attention.clone();
        next.attention_note = after.attention_note.clone();
        (next.attention_at, next.attention_agent_id) = if after.attention.is_empty() {
            (0, 0)
        } else {
            (
                db::now(),
                crate::platform_tools::current_agent().map_or(0, i64::from),
            )
        };
    }
    if reassigned {
        next.conversation_id = 0;
    }
    let movement = match transition_to {
        Some(target) => Some(super::schemes::resolve(&tx, &next, target).await?),
        None => None,
    };
    next.updated_at = db::now();
    next.updated_by = by;
    let mut active = sea_orm::ActiveModelTrait::reset_all(
        sea_orm::IntoActiveModel::into_active_model(next.clone()),
    );
    for column in [items::Column::Id, items::Column::WorkspaceId] {
        sea_orm::ActiveModelTrait::not_set(&mut active, column);
    }
    items::Entity::update_many()
        .set(active)
        .filter(items::Column::Id.eq(row.id))
        .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
        .exec(&tx)
        .await?;

    let mut updated = serde_json::Map::new();
    change(&mut updated, "kind", &before.kind, &after.kind);
    change(
        &mut updated,
        "parent_id",
        &Id::from(before.parent_id),
        &Id::from(after.parent_id),
    );
    change(&mut updated, "title", &before.title, &after.title);
    if before.description != after.description {
        updated.insert("description".into(), json!({"changed": true}));
    }
    change(&mut updated, "priority", &before.priority, &after.priority);
    change(&mut updated, "severity", &before.severity, &after.severity);
    change(
        &mut updated,
        "start_date",
        &before.start_date,
        &after.start_date,
    );
    change(&mut updated, "due_date", &before.due_date, &after.due_date);
    change(
        &mut updated,
        "iteration_id",
        &Id::from(before.iteration_id),
        &Id::from(after.iteration_id),
    );
    change(
        &mut updated,
        "milestone_id",
        &Id::from(before.milestone_id),
        &Id::from(after.milestone_id),
    );
    change(
        &mut updated,
        "estimate_minutes",
        &before.estimate_minutes,
        &after.estimate_minutes,
    );
    if values != stored {
        super::schemes::save_values(&tx, &next, &values, by).await?;
        let mut keys: Vec<&String> = values.keys().chain(stored.keys()).collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            if values.get(key) != stored.get(key) {
                let name = scheme
                    .fields
                    .iter()
                    .find(|f| &f.key == key)
                    .map_or(key.as_str(), |f| f.name.as_str());
                updated.insert(
                    format!("custom_fields.{key}"),
                    json!({"name": name, "before": stored.get(key), "after": values.get(key)}),
                );
            }
        }
    }
    if !updated.is_empty() {
        record(&s, &tx, &next, "updated", Value::Object(updated), by).await?;
    }
    if reassigned {
        let mut detail = serde_json::Map::new();
        change(
            &mut detail,
            "assignee_kind",
            &before.assignee_kind,
            &after.assignee_kind,
        );
        change(
            &mut detail,
            "assignee_id",
            &Id::from(before.assignee_id),
            &Id::from(after.assignee_id),
        );
        detail.insert(
            "conversation_id".into(),
            json!(Id::from(row.conversation_id)),
        );
        record(&s, &tx, &next, "assigned", Value::Object(detail), by).await?;
    }
    if before.collaborators != after.collaborators {
        save_collaborators(&s, &tx, &next, &after.collaborators, by).await?;
        record(
            &s,
            &tx,
            &next,
            "collaborators",
            json!({"before": people(&before.collaborators), "after": people(&after.collaborators)}),
            by,
        )
        .await?;
    }
    if attention_changed {
        record(
            &s,
            &tx,
            &next,
            "attention",
            json!({"attention": next.attention, "note": next.attention_note, "agent_id": Id::from(next.attention_agent_id)}),
            by,
        )
        .await?;
    }
    if before.blocked_reason != after.blocked_reason {
        let action = if after.blocked_reason.is_empty() {
            "unblocked"
        } else {
            "blocked"
        };
        record(
            &s,
            &tx,
            &next,
            action,
            json!({"blocked_reason": {"before": before.blocked_reason, "after": after.blocked_reason}}),
            by,
        )
        .await?;
    }
    if let Some((to, stage)) = movement {
        next = apply_move(&s, &tx, &next, to, stage, by).await?;
    }
    let value = view(&tx, scope.workspace_id, &next).await?;
    tx.commit().await?;
    let value = super::automation::settle(&s, Some(&row), &next, value).await;
    Ok(Json(value))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    let children = live(scope.workspace_id)
        .filter(items::Column::ParentId.eq(row.id))
        .count(&tx)
        .await?;
    if children > 0 {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("collaboration.goal_has_children").with("count", children.to_string()),
        ));
    }
    let by = i64::from(scope.user.id);
    items::Entity::update_many()
        .col_expr(items::Column::DeletedAt, Expr::value(db::now()))
        .col_expr(items::Column::DeletedBy, Expr::value(by))
        .filter(items::Column::Id.eq(row.id))
        .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
        .exec(&tx)
        .await?;
    record(&s, &tx, &row, "deleted", json!({}), by).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- flow

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionBody {
    to: String,
}

/// A system move (an Agent starting or finishing) to `to`: with a workflow,
/// onto its first status of that category.
pub(crate) async fn apply_transition(
    s: &AppState,
    conn: &impl ConnectionTrait,
    row: &items::Model,
    to: Status,
    by: i64,
) -> Result<items::Model> {
    let stage = super::schemes::stage_for(conn, row.workspace_id.into(), &row.kind, to).await?;
    apply_move(s, conn, row, to, stage, by).await
}

/// Moves an item to `to` and workflow status `stage` (already validated) at
/// the end of the target column; done/closed stamp `closed_*`, reopening
/// clears them.
pub(crate) async fn apply_move(
    s: &AppState,
    conn: &impl ConnectionTrait,
    row: &items::Model,
    to: Status,
    stage: String,
    by: i64,
) -> Result<items::Model> {
    let from = Status::parse(&row.status);
    let workspace_id = Id::from(row.workspace_id);
    let mut next = row.clone();
    next.status = to.as_str().to_owned();
    let stage_before = std::mem::replace(&mut next.stage, stage);
    next.rank = super::rank::append(conn, workspace_id, to).await?;
    let now = db::now();
    (next.closed_at, next.closed_by) = if to.finished() { (now, by) } else { (0, 0) };
    // Finished work no longer waits for anyone.
    if to.finished() {
        next.attention.clear();
        next.attention_note.clear();
        next.attention_at = 0;
        next.attention_agent_id = 0;
    }
    next.updated_at = now;
    next.updated_by = by;
    items::Entity::update_many()
        .col_expr(items::Column::Status, Expr::value(next.status.clone()))
        .col_expr(items::Column::Stage, Expr::value(next.stage.clone()))
        .col_expr(items::Column::Rank, Expr::value(next.rank.clone()))
        .col_expr(items::Column::ClosedAt, Expr::value(next.closed_at))
        .col_expr(items::Column::ClosedBy, Expr::value(next.closed_by))
        .col_expr(
            items::Column::Attention,
            Expr::value(next.attention.clone()),
        )
        .col_expr(
            items::Column::AttentionNote,
            Expr::value(next.attention_note.clone()),
        )
        .col_expr(items::Column::AttentionAt, Expr::value(next.attention_at))
        .col_expr(
            items::Column::AttentionAgentId,
            Expr::value(next.attention_agent_id),
        )
        .col_expr(items::Column::UpdatedAt, Expr::value(now))
        .col_expr(items::Column::UpdatedBy, Expr::value(by))
        .filter(items::Column::Id.eq(row.id))
        .filter(items::Column::WorkspaceId.eq(row.workspace_id))
        .exec(conn)
        .await?;
    let mut detail = json!({"before": from.as_str(), "after": to.as_str()});
    if !(stage_before.is_empty() && next.stage.is_empty()) {
        let names = super::schemes::load(conn, workspace_id, &row.kind)
            .await?
            .workflow
            .map(|w| w.statuses)
            .unwrap_or_default();
        let name = |key: &str| names.iter().find(|s| s.key == key).map(|s| s.name.clone());
        detail["stage_before"] = json!(name(&stage_before));
        detail["stage_after"] = json!(name(&next.stage));
    }
    record(s, conn, &next, "status", detail, by).await?;
    // Accepted work an Agent did becomes a knowledge draft to review.
    if to == Status::Done && from == Status::Review && next.conversation_id != 0 {
        super::knowledge::propose_from(s, conn, &next, by).await?;
    }
    Ok(next)
}

pub(crate) fn transition_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        Message::new("collaboration.transition_invalid"),
    )
}

pub async fn transition(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<TransitionBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    let (to, stage) = super::schemes::resolve(&tx, &row, body.to.trim()).await?;
    let next = apply_move(&s, &tx, &row, to, stage, i64::from(scope.user.id)).await?;
    let value = view(&tx, scope.workspace_id, &next).await?;
    tx.commit().await?;
    let value = super::automation::settle(&s, Some(&row), &next, value).await;
    Ok(Json(value))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankBody {
    #[serde(default)]
    before_id: Option<Id>,
    #[serde(default)]
    after_id: Option<Id>,
}

/// Places an item between the card above it (`before_id`) and the card below
/// it (`after_id`) in its own column. Either may be omitted at a column edge.
pub async fn rank(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<RankBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    let status = Status::parse(&row.status);
    let neighbour = |other: Option<Id>| {
        let tx = &tx;
        let row = &row;
        async move {
            match other.filter(|o| i64::from(*o) != 0) {
                None => Ok(None),
                Some(other) if i64::from(other) == row.id => Err(invalid()),
                Some(other) => {
                    let n = find(tx, scope.workspace_id, other)
                        .await
                        .map_err(|_| invalid())?;
                    if n.status != row.status {
                        return Err(invalid());
                    }
                    Ok(Some(n.id))
                }
            }
        }
    };
    let before = neighbour(body.before_id).await?;
    let after = neighbour(body.after_id).await?;
    let ranks = |rows: &[items::Model]| {
        let get = |id: Option<i64>| {
            id.and_then(|id| rows.iter().find(|r| r.id == id))
                .map(|r| r.rank.clone())
        };
        (get(before), get(after))
    };
    let mut rows = super::rank::column(scope.workspace_id, status)
        .all(&tx)
        .await?;
    let (mut low, mut high) = ranks(&rows);
    let fits = |low: &Option<String>, high: &Option<String>| match (low, high) {
        (Some(l), Some(h)) => l < h,
        _ => true,
    };
    let mut key = super::rank::between(low.as_deref().unwrap_or(""), high.as_deref());
    if !fits(&low, &high) || key.len() > super::rank::MAX_LEN || high.as_deref() == Some("") {
        rows = super::rank::renumber(&tx, scope.workspace_id, status).await?;
        (low, high) = ranks(&rows);
        if !fits(&low, &high) {
            return Err(invalid());
        }
        key = super::rank::between(low.as_deref().unwrap_or(""), high.as_deref());
    }
    let by = i64::from(scope.user.id);
    let now = db::now();
    items::Entity::update_many()
        .col_expr(items::Column::Rank, Expr::value(key.clone()))
        .col_expr(items::Column::UpdatedAt, Expr::value(now))
        .col_expr(items::Column::UpdatedBy, Expr::value(by))
        .filter(items::Column::Id.eq(row.id))
        .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
        .exec(&tx)
        .await?;
    let mut next = row;
    next.rank = key;
    next.updated_at = now;
    next.updated_by = by;
    let value = view(&tx, scope.workspace_id, &next).await?;
    tx.commit().await?;
    Ok(Json(value))
}

/// Who a work item can be assigned to: active members and enabled Agents the
/// caller can see. Served here so assigning needs no member/Agent admin rights.
pub async fn assignee_options(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let member_ids: Vec<i64> = workspace_members::Entity::find()
        .select_only()
        .column(workspace_members::Column::UserId)
        .filter(workspace_members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(workspace_members::Column::State.eq("active"))
        .into_tuple()
        .all(&s.db)
        .await?;
    let people = users::Entity::find()
        .filter(users::Column::Id.is_in(member_ids.clone()))
        .filter(users::Column::Active.eq(1))
        .order_by_asc(users::Column::Name)
        .all(&s.db)
        .await?;
    let avatars = crate::accounts::preferences::avatars(&s.db, member_ids).await?;
    let agents = ai_agents::Entity::find()
        .filter(ai_agents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(ai_agents::Column::State.eq("enabled"))
        .order_by_asc(ai_agents::Column::Name)
        .all(&s.db)
        .await?
        .into_iter()
        .filter(|a| a.visibility == "workspace" || a.owner_id == i64::from(scope.user.id));
    let mut items: Vec<Value> = people
        .iter()
        .map(|u| json!({"kind":"user","id":Id::from(u.id),"name":u.name,"avatar":avatars.get(&u.id)}))
        .collect();
    items.extend(agents.map(|a| {
        json!({"kind":"agent","id":Id::from(a.id),"name":a.name,"avatar":a.avatar.as_deref().and_then(|v| serde_json::from_str::<Value>(v).ok())})
    }));
    Ok(Json(json!({"items": items})))
}
