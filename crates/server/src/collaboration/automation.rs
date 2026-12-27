//! Automation rules of work items (Jira Automation, PingCode 自动化): when
//! something happens to an item, if it matches the conditions, then do the
//! actions — including handing it to an Agent to execute.
//!
//! Rules are written by members with `collaboration.update`, by hand or
//! drafted from one sentence ([`super::rule_text`]). Their actions run as
//! the member who last saved the rule, through the same handlers people use,
//! so every permission and validation still applies.
//!
//! Changes reach rules through one call after each commit ([`settle`] /
//! [`after_change`]); the overdue / due-today trigger comes from the
//! `collaboration.automation` scheduler task ([`scan_due`]). A rule's
//! failure is recorded in its run log and never undoes or fails the change
//! that triggered it. Changes made by a rule may trigger other rules, in a
//! chain of at most [`MAX_DEPTH`] runs in which a rule acts on the same item
//! at most once, so rules cannot loop.
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use axum::{extract::State, http::StatusCode};
use futures::future::BoxFuture;
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::api::{self, find};
use super::model::{self, Status};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        users, work_item_links as links, work_item_rule_runs as runs, work_item_rules as rules,
        work_items as items, workspaces,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};

/// Rule runs one change can lead to, the change itself not counted.
pub(crate) const MAX_DEPTH: i32 = 5;
const MAX_RULES: u64 = 100;
/// `work_item_rules.enabled`: runs.
const ENABLED: i32 = 1;
/// `work_item_rules.enabled`: written or last changed by an Agent; never runs
/// until a member reviews and enables it, and then runs as that member.
const PROPOSED: i32 = 2;
const MAX_ACTIONS: usize = 10;
const NAME_MAX: usize = 64;
const TEXT_MAX: usize = 2000;
const TITLE_MAX: usize = 200;
/// Items one due-date scan looks at per workspace and trigger.
const SCAN_LIMIT: u64 = 500;
const DUE: [&str; 2] = ["today", "overdue"];
const PRIORITIES: [&str; 4] = ["urgent", "high", "medium", "low"];

fn rule_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.rule_invalid"),
    )
}

// ---------------------------------------------------------------- the rule

/// When a rule runs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Trigger {
    Created,
    /// Empty `from` / `to` match any status.
    StatusChanged {
        #[serde(default)]
        from: String,
        #[serde(default)]
        to: String,
    },
    AssigneeChanged,
    /// On the parent, once its last open sub-item is done or closed.
    ChildrenDone,
    /// On an item, once the last open item blocking it is done or closed.
    BlockerDone,
    /// `today`: on its due date; `overdue`: once past it. Once per due date.
    Due {
        when: String,
    },
    /// The description now says the work is not needed.
    NotNeeded,
}

impl Trigger {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Trigger::Created => "created",
            Trigger::StatusChanged { .. } => "status_changed",
            Trigger::AssigneeChanged => "assignee_changed",
            Trigger::ChildrenDone => "children_done",
            Trigger::BlockerDone => "blocker_done",
            Trigger::Due { .. } => "due",
            Trigger::NotNeeded => "not_needed",
        }
    }
}

/// Which items a rule acts on; empty fields match anything. Lists are
/// comma-separated, as in saved views.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Conditions {
    pub kind: String,
    pub status: String,
    pub priority: String,
    /// `none`, `user:{id}` or `agent:{id}`.
    pub assignee: String,
    pub iteration_id: String,
    pub milestone_id: String,
    /// Case-insensitive part of the title.
    pub title: String,
}

/// What a rule does, in order; the first failure stops the rest.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Action {
    /// Through the shortest allowed path of transitions.
    SetStatus {
        status: String,
    },
    /// `user:{id}`, `agent:{id}`, or empty for nobody.
    SetAssignee {
        assignee: String,
    },
    SetPriority {
        priority: String,
    },
    /// `0` takes it out of its iteration.
    SetIteration {
        iteration_id: String,
    },
    /// A note in the item's history.
    Note {
        text: String,
    },
    /// A sub-item; `{title}` and `{number}` stand for the item's.
    CreateChild {
        kind: String,
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        assignee: String,
    },
    /// Moves the item's parent to `status` (done or closed) once every
    /// sub-item of it is finished.
    CloseParent {
        #[serde(default = "done")]
        status: String,
    },
    /// Sends a message through a notification channel.
    Notify {
        channel_id: String,
        #[serde(default)]
        message: String,
    },
    /// Assigns the item to the Agent and has it execute, with `note` added
    /// to what it is told (交给智能体).
    HandToAgent {
        agent_id: String,
        #[serde(default)]
        note: String,
    },
}

fn done() -> String {
    "done".into()
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Action::SetStatus { .. } => "set_status",
            Action::SetAssignee { .. } => "set_assignee",
            Action::SetPriority { .. } => "set_priority",
            Action::SetIteration { .. } => "set_iteration",
            Action::Note { .. } => "note",
            Action::CreateChild { .. } => "create_child",
            Action::CloseParent { .. } => "close_parent",
            Action::Notify { .. } => "notify",
            Action::HandToAgent { .. } => "hand_to_agent",
        }
    }
}

fn id_like(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
}

fn id_of(value: &str) -> Option<i64> {
    id_like(value).then(|| value.parse().ok()).flatten()
}

fn list_of(value: &str, allowed: &[&str]) -> bool {
    value.is_empty() || value.split(',').all(|v| allowed.contains(&v))
}

fn statuses() -> Vec<&'static str> {
    Status::ALL.iter().map(|s| s.as_str()).collect()
}

/// `user:{id}` / `agent:{id}` → (kind, id).
fn person(value: &str) -> Option<(&str, i64)> {
    let (kind, id) = value.split_once(':')?;
    matches!(kind, "user" | "agent")
        .then(|| id_of(id).map(|id| (kind, id)))
        .flatten()
}

fn within(text: &str, max: usize) -> bool {
    text.chars().count() <= max
}

impl Conditions {
    fn check(&self) -> bool {
        list_of(&self.kind, &api::KINDS)
            && list_of(&self.status, &statuses())
            && list_of(&self.priority, &PRIORITIES)
            && (self.assignee.is_empty()
                || self.assignee == "none"
                || person(&self.assignee).is_some())
            && [&self.iteration_id, &self.milestone_id]
                .iter()
                .all(|v| v.is_empty() || id_like(v))
            && within(&self.title, TITLE_MAX)
    }

    pub(crate) fn matches(&self, row: &items::Model) -> bool {
        let listed =
            |list: &str, value: &str| list.is_empty() || list.split(',').any(|v| v == value);
        let assignee = match self.assignee.as_str() {
            "" => true,
            "none" => row.assignee_kind.is_empty(),
            other => person(other) == Some((row.assignee_kind.as_str(), row.assignee_id)),
        };
        listed(&self.kind, &row.kind)
            && listed(&self.status, &row.status)
            && listed(&self.priority, &row.priority)
            && assignee
            && (self.iteration_id.is_empty() || id_of(&self.iteration_id) == Some(row.iteration_id))
            && (self.milestone_id.is_empty() || id_of(&self.milestone_id) == Some(row.milestone_id))
            && (self.title.trim().is_empty()
                || row
                    .title
                    .to_lowercase()
                    .contains(&self.title.trim().to_lowercase()))
    }
}

fn check_trigger(trigger: &Trigger) -> bool {
    let status = |v: &str| v.is_empty() || Status::from_input(v).is_some();
    match trigger {
        Trigger::StatusChanged { from, to } => {
            status(from) && status(to) && (from.is_empty() || from != to)
        }
        Trigger::Due { when } => DUE.contains(&when.as_str()),
        _ => true,
    }
}

/// Validates actions against the workspace, as `scope` (the author).
async fn check_actions(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    actions: &[Action],
) -> Result<()> {
    if actions.is_empty() || actions.len() > MAX_ACTIONS {
        return Err(rule_invalid());
    }
    let me = i64::from(scope.user.id);
    let assignable = |value: &str| value.is_empty() || person(value).is_some();
    for action in actions {
        let ok = match action {
            Action::SetStatus { status } => Status::from_input(status).is_some(),
            Action::SetAssignee { assignee } => assignable(assignee),
            Action::SetPriority { priority } => PRIORITIES.contains(&priority.as_str()),
            Action::SetIteration { iteration_id } => iteration_id == "0" || id_like(iteration_id),
            Action::Note { text } => !text.trim().is_empty() && within(text, TEXT_MAX),
            Action::CreateChild {
                kind,
                title,
                description,
                assignee,
            } => {
                api::KINDS.contains(&kind.as_str())
                    && !title.trim().is_empty()
                    && within(title, TITLE_MAX)
                    && within(description, 100_000)
                    && assignable(assignee)
            }
            Action::CloseParent { status } => matches!(status.as_str(), "done" | "closed"),
            Action::Notify {
                channel_id,
                message,
            } => id_like(channel_id) && within(message, TEXT_MAX),
            Action::HandToAgent { agent_id, note } => id_like(agent_id) && within(note, TEXT_MAX),
        };
        if !ok {
            return Err(rule_invalid());
        }
        // What the rule hands out must be the author's to hand out.
        let people = match action {
            Action::SetAssignee { assignee } | Action::CreateChild { assignee, .. } => {
                person(assignee).into_iter().collect::<Vec<_>>()
            }
            Action::HandToAgent { agent_id, .. } => {
                scope.require("conversations.run")?;
                vec![("agent", id_of(agent_id).unwrap_or(0))]
            }
            _ => vec![],
        };
        for (kind, id) in people {
            api::check_member(conn, scope.workspace_id, me, kind, id)
                .await
                .map_err(|_| rule_invalid())?;
        }
        if let Action::SetIteration { iteration_id } = action
            && iteration_id != "0"
            && super::planning::live_iteration(
                conn,
                scope.workspace_id,
                id_of(iteration_id).unwrap_or(0),
            )
            .await?
            .is_none()
        {
            return Err(rule_invalid());
        }
        if let Action::Notify { channel_id, .. } = action {
            scope.require("notifications.send")?;
            crate::notifications::center::channel_in(
                conn,
                scope.workspace_id,
                Id::from(id_of(channel_id).unwrap_or(0)),
            )
            .await
            .map_err(|_| rule_invalid())?;
        }
    }
    Ok(())
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_str(text).ok()
}

/// A stored rule, read back. Rows that no longer parse never run.
#[derive(Clone)]
struct Rule {
    row: rules::Model,
    trigger: Trigger,
    api_token_origin: bool,
    conditions: Conditions,
    actions: Vec<Action>,
}

impl Rule {
    fn of(row: rules::Model) -> Option<Rule> {
        let mut trigger = parse::<Value>(&row.trigger_config)?;
        let api_token_origin = trigger
            .as_object_mut()?
            .remove("api_token")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Some(Rule {
            trigger: serde_json::from_value(trigger).ok()?,
            api_token_origin,
            conditions: parse(&row.conditions)?,
            actions: parse(&row.actions)?,
            row,
        })
    }
}

// ---------------------------------------------------------------- endpoints

fn json_of(row: &rules::Model, actor: Option<&String>) -> Value {
    let mut trigger = parse::<Value>(&row.trigger_config).unwrap_or(Value::Null);
    if let Some(trigger) = trigger.as_object_mut() {
        trigger.remove("api_token");
    }
    json!({
        "id": Id::from(row.id),
        "name": row.name,
        "enabled": row.enabled == ENABLED,
        "proposed": row.enabled == PROPOSED,
        "trigger": trigger,
        "conditions": parse::<Value>(&row.conditions).unwrap_or_else(|| json!({})),
        "actions": parse::<Value>(&row.actions).unwrap_or_else(|| json!([])),
        "source_text": row.source_text,
        "runs_as": Id::from(row.updated_by),
        "runs_as_name": actor,
        "updated_at": row.updated_at,
    })
}

async fn names(
    conn: &impl ConnectionTrait,
    ids: Vec<i64>,
) -> Result<std::collections::HashMap<i64, String>> {
    Ok(users::Entity::find()
        .filter(users::Column::Id.is_in(ids))
        .all(conn)
        .await?
        .into_iter()
        .map(|u| (u.id, u.name))
        .collect())
}

pub async fn list(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let rows = rules::Entity::find()
        .filter(rules::Column::WorkspaceId.eq(scope.workspace_id))
        .order_by_asc(rules::Column::Id)
        .all(&s.db)
        .await?;
    let names = names(&s.db, rows.iter().map(|r| r.updated_by).collect()).await?;
    Ok(Json(json!({
        "items": rows.iter().map(|r| json_of(r, names.get(&r.updated_by))).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    /// `{"type": "created" | "status_changed" (with optional `from` / `to`)
    /// | "assignee_changed" | "children_done" | "blocker_done" | "due" (with
    /// `when`: "today" | "overdue") | "not_needed"}`.
    #[serde(default)]
    trigger: Option<Value>,
    /// `{kind, status, priority, assignee, iteration_id, milestone_id,
    /// title}`, all optional; see [`Conditions`].
    #[serde(default)]
    conditions: Option<Value>,
    /// 1-10 of `{"type": "set_status" | "set_assignee" | "set_priority" |
    /// "set_iteration" | "note" | "create_child" | "close_parent" | "notify" |
    /// "hand_to_agent", …}`; see [`Action`]. `GET work-item-rules-draft`
    /// drafts all three from a sentence.
    #[serde(default)]
    actions: Option<Value>,
    #[serde(default)]
    source_text: Option<String>,
}

/// Validated columns of a rule.
struct Parts {
    name: String,
    enabled: i32,
    trigger: String,
    conditions: String,
    actions: String,
    source_text: String,
}

async fn parts(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    body: RuleBody,
    current: Option<&rules::Model>,
) -> Result<Parts> {
    let name = match (&body.name, current) {
        (Some(name), _) => name.trim().to_owned(),
        (None, Some(row)) => row.name.clone(),
        (None, None) => String::new(),
    };
    if name.is_empty() || !within(&name, NAME_MAX) {
        return Err(rule_invalid());
    }
    let trigger: Trigger = match (body.trigger, current) {
        (Some(v), _) => serde_json::from_value(v).map_err(|_| rule_invalid())?,
        (None, Some(row)) => Rule::of(row.clone()).ok_or_else(rule_invalid)?.trigger,
        (None, None) => return Err(rule_invalid()),
    };
    let conditions: Conditions = match (body.conditions, current) {
        (Some(v), _) => serde_json::from_value(v).map_err(|_| rule_invalid())?,
        (None, Some(row)) => parse(&row.conditions).ok_or_else(rule_invalid)?,
        (None, None) => Conditions::default(),
    };
    let actions: Vec<Action> = match (body.actions, current) {
        (Some(v), _) => serde_json::from_value(v).map_err(|_| rule_invalid())?,
        (None, Some(row)) => parse(&row.actions).ok_or_else(rule_invalid)?,
        (None, None) => return Err(rule_invalid()),
    };
    let source_text = body
        .source_text
        .or_else(|| current.map(|r| r.source_text.clone()))
        .unwrap_or_default();
    if !check_trigger(&trigger) || !conditions.check() || !within(&source_text, TEXT_MAX) {
        return Err(rule_invalid());
    }
    // Saving makes the saver the one the rule acts as: everything it does
    // is checked against them now and again whenever it runs.
    check_actions(conn, scope, &actions).await?;
    let to_text = |v: Value| serde_json::to_string(&v).map_err(|_| rule_invalid());
    let mut trigger = serde_json::to_value(&trigger).map_err(|_| rule_invalid())?;
    if crate::members::ownership::via_token() {
        trigger["api_token"] = json!(true);
    }
    Ok(Parts {
        name,
        // Rules run without any Agent: one an Agent writes or changes is only
        // a proposal until a member enables it.
        enabled: if crate::platform_tools::current_agent().is_some() {
            PROPOSED
        } else {
            match body.enabled {
                Some(on) => i32::from(on),
                None => current.map_or(ENABLED, |r| r.enabled),
            }
        },
        trigger: to_text(trigger)?,
        conditions: to_text(serde_json::to_value(&conditions).map_err(|_| rule_invalid())?)?,
        actions: to_text(serde_json::to_value(&actions).map_err(|_| rule_invalid())?)?,
        source_text,
    })
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<RuleBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.update")?;
    let p = parts(&s.db, &scope, body, None).await?;
    let count = rules::Entity::find()
        .filter(rules::Column::WorkspaceId.eq(scope.workspace_id))
        .count(&s.db)
        .await?;
    if count >= MAX_RULES {
        return Err(rule_invalid());
    }
    let (now, by) = (db::now(), i64::from(scope.user.id));
    let row = rules::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        name: p.name,
        enabled: p.enabled,
        trigger_config: p.trigger,
        conditions: p.conditions,
        actions: p.actions,
        source_text: p.source_text,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
    };
    rules::Entity::insert(rules::ActiveModel::from(row.clone()))
        .exec(&s.db)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json_of(&row, Some(&scope.user.name))),
    ))
}

async fn find_rule(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<rules::Model> {
    rules::Entity::find_by_id(id)
        .filter(rules::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<RuleBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let row = find_rule(&s.db, &scope, id).await?;
    let p = parts(&s.db, &scope, body, Some(&row)).await?;
    let next = rules::Model {
        name: p.name,
        enabled: p.enabled,
        trigger_config: p.trigger,
        conditions: p.conditions,
        actions: p.actions,
        source_text: p.source_text,
        updated_at: db::now(),
        updated_by: i64::from(scope.user.id),
        ..row
    };
    rules::Entity::update(rules::ActiveModel {
        id: Set(next.id),
        name: Set(next.name.clone()),
        enabled: Set(next.enabled),
        trigger_config: Set(next.trigger_config.clone()),
        conditions: Set(next.conditions.clone()),
        actions: Set(next.actions.clone()),
        source_text: Set(next.source_text.clone()),
        updated_at: Set(next.updated_at),
        updated_by: Set(next.updated_by),
        ..Default::default()
    })
    .exec(&s.db)
    .await?;
    Ok(Json(json_of(&next, Some(&scope.user.name))))
}

/// Deletes the rule; its runs stay in the log under the name it had.
pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.update")?;
    let row = find_rule(&s.db, &scope, id).await?;
    rules::Entity::delete_by_id(row.id).exec(&s.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunsQuery {
    #[serde(default)]
    rule_id: Option<Id>,
    #[serde(default)]
    work_item_id: Option<Id>,
}

/// `GET work-item-rule-runs`: the latest 200 runs, newest first.
pub async fn runs(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<RunsQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let mut select = runs::Entity::find().filter(runs::Column::WorkspaceId.eq(scope.workspace_id));
    if let Some(rule) = query.rule_id.filter(|id| i64::from(*id) != 0) {
        select = select.filter(runs::Column::RuleId.eq(rule));
    }
    if let Some(item) = query.work_item_id.filter(|id| i64::from(*id) != 0) {
        select = select.filter(runs::Column::WorkItemId.eq(item));
    }
    let rows = select
        // Ids follow start time: a run comes before the runs it led to.
        .order_by_desc(runs::Column::Id)
        .limit(200)
        .all(&s.db)
        .await?;
    let names = names(&s.db, rows.iter().map(|r| r.created_by).collect()).await?;
    Ok(Json(json!({"items": rows.iter().map(|r| json!({
        "id": Id::from(r.id),
        "rule_id": Id::from(r.rule_id),
        "rule_name": r.rule_name,
        "work_item_id": Id::from(r.work_item_id),
        "work_item_number": r.work_item_number,
        "trigger": r.trigger_name,
        "depth": r.depth,
        "result": r.result,
        "error": crate::i18n::display_stored(&r.error),
        "detail": parse::<Value>(&r.detail).unwrap_or_else(|| json!([])),
        "created_at": r.created_at,
        "runs_as": Id::from(r.created_by),
        "runs_as_name": names.get(&r.created_by),
    })).collect::<Vec<_>>()})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftQuery {
    #[serde(default)]
    text: String,
}

/// `GET work-item-rules-draft?text=…`: a rule drafted from one sentence, for
/// the editor to show and the member to confirm; nothing is saved.
pub async fn draft(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<DraftQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let text: String = query.text.chars().take(TEXT_MAX).collect();
    let vocabulary = super::rule_text::Words {
        names: super::views::vocabulary(&s.db, &scope).await?,
        channels: crate::entities::notification_channels::Entity::find()
            .filter(
                crate::entities::notification_channels::Column::WorkspaceId.eq(scope.workspace_id),
            )
            .all(&s.db)
            .await?
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect(),
        me: i64::from(scope.user.id),
    };
    let draft = super::rule_text::interpret(&text, &vocabulary);
    Ok(Json(serde_json::to_value(draft).unwrap_or_default()))
}

// ---------------------------------------------------------------- running

/// Something that happened to an item, as rules see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Created,
    Status {
        from: String,
        to: String,
    },
    Assignee,
    ChildrenDone,
    BlockerDone,
    /// `key` makes it fire once per due date.
    Due {
        when: String,
        key: String,
    },
    NotNeeded,
}

impl Event {
    fn matches(&self, trigger: &Trigger) -> bool {
        match (self, trigger) {
            (Event::Created, Trigger::Created)
            | (Event::Assignee, Trigger::AssigneeChanged)
            | (Event::ChildrenDone, Trigger::ChildrenDone)
            | (Event::BlockerDone, Trigger::BlockerDone)
            | (Event::NotNeeded, Trigger::NotNeeded) => true,
            (Event::Status { from, to }, Trigger::StatusChanged { from: f, to: t }) => {
                (f.is_empty() || f == from) && (t.is_empty() || t == to)
            }
            (Event::Due { when, .. }, Trigger::Due { when: w }) => when == w,
            _ => false,
        }
    }

    fn key(&self) -> &str {
        match self {
            Event::Due { key, .. } => key,
            _ => "",
        }
    }
}

/// Phrases saying the work is not needed, in the six UI languages.
pub(crate) const NOT_NEEDED: &[&str] = &[
    "not needed",
    "no longer needed",
    "not required",
    "won't do",
    "wont do",
    "不需要",
    "不再需要",
    "无需",
    "無需",
    "不用做",
    "不做了",
    "不要になった",
    "不要です",
    "必要ない",
    "必要なくなった",
    "필요 없",
    "필요없",
    "더 이상 필요하지 않",
    "tidak diperlukan",
    "tidak perlu",
];

pub(crate) fn says_not_needed(text: &str) -> bool {
    let text = text.to_lowercase();
    NOT_NEEDED.iter().any(|p| text.contains(p))
}

/// What a change means to rules, on the item itself.
fn events_of(before: Option<&items::Model>, after: &items::Model) -> Vec<Event> {
    let Some(before) = before else {
        let mut out = vec![Event::Created];
        if says_not_needed(&after.description) {
            out.push(Event::NotNeeded);
        }
        return out;
    };
    let mut out = Vec::new();
    if before.status != after.status {
        out.push(Event::Status {
            from: before.status.clone(),
            to: after.status.clone(),
        });
    }
    if (before.assignee_kind.as_str(), before.assignee_id)
        != (after.assignee_kind.as_str(), after.assignee_id)
    {
        out.push(Event::Assignee);
    }
    if says_not_needed(&after.description) && !says_not_needed(&before.description) {
        out.push(Event::NotNeeded);
    }
    out
}

/// One chain of rule runs started by one change.
#[derive(Clone, Default)]
struct Chain {
    depth: i32,
    /// (rule, item) pairs that already ran in this chain.
    fired: Arc<Mutex<HashSet<(i64, i64)>>>,
}

tokio::task_local! {
    /// The chain the current change belongs to, when a rule made it.
    static CHAIN: Chain;
}

async fn enabled_rules(conn: &impl ConnectionTrait, workspace: i64) -> Result<Vec<Rule>> {
    Ok(rules::Entity::find()
        .filter(rules::Column::WorkspaceId.eq(workspace))
        .filter(rules::Column::Enabled.eq(1))
        .order_by_asc(rules::Column::Id)
        .all(conn)
        .await?
        .into_iter()
        .filter_map(Rule::of)
        .collect())
}

/// The one call after a committed change: runs the matching rules and
/// returns the item's fresh view when any ran (`value` otherwise).
pub(crate) async fn settle(
    s: &AppState,
    before: Option<&items::Model>,
    after: &items::Model,
    value: Value,
) -> Value {
    if !after_change(s, before, after).await {
        return value;
    }
    let workspace = Id::from(after.workspace_id);
    match find(&s.db, workspace, Id::from(after.id)).await {
        Ok(row) => api::view(&s.db, workspace, &row).await.unwrap_or(value),
        Err(_) => value,
    }
}

/// Runs the rules a committed change triggers, on the item and on the items
/// it finished (its parent, the items it blocked). Whether any rule ran.
/// Never fails: problems are logged and recorded in the run log.
pub(crate) fn after_change<'a>(
    s: &'a AppState,
    before: Option<&'a items::Model>,
    after: &'a items::Model,
) -> BoxFuture<'a, bool> {
    Box::pin(async move {
        match react(s, before, after).await {
            Ok(ran) => ran,
            Err(error) => {
                tracing::warn!(item = after.id, error = %error.1, "work item rules could not run");
                false
            }
        }
    })
}

async fn react(s: &AppState, before: Option<&items::Model>, after: &items::Model) -> Result<bool> {
    let workspace = after.workspace_id;
    let rules = enabled_rules(&s.db, workspace).await?;
    if rules.is_empty() {
        return Ok(false);
    }
    let mut events: Vec<(i64, Event)> = events_of(before, after)
        .into_iter()
        .map(|e| (after.id, e))
        .collect();
    let finished = Status::parse(&after.status).finished()
        && before.is_none_or(|b| !Status::parse(&b.status).finished());
    let wanted = |name: &str| rules.iter().any(|r| r.trigger.name() == name);
    if finished && after.parent_id != 0 && wanted("children_done") {
        let open = api::live(Id::from(workspace))
            .filter(items::Column::ParentId.eq(after.parent_id))
            .filter(items::Column::Status.is_not_in(["done", "closed"]))
            .count(&s.db)
            .await?;
        if open == 0 {
            events.push((after.parent_id, Event::ChildrenDone));
        }
    }
    if finished && wanted("blocker_done") {
        let blocked: Vec<i64> = links::Entity::find()
            .filter(links::Column::WorkspaceId.eq(workspace))
            .filter(links::Column::SourceId.eq(after.id))
            .filter(links::Column::Kind.eq("blocks"))
            .all(&s.db)
            .await?
            .into_iter()
            .map(|l| l.target_id)
            .collect();
        for target in blocked {
            let blockers: Vec<i64> = links::Entity::find()
                .filter(links::Column::WorkspaceId.eq(workspace))
                .filter(links::Column::TargetId.eq(target))
                .filter(links::Column::Kind.eq("blocks"))
                .all(&s.db)
                .await?
                .into_iter()
                .map(|l| l.source_id)
                .collect();
            let open = api::live(Id::from(workspace))
                .filter(items::Column::Id.is_in(blockers))
                .filter(items::Column::Status.is_not_in(["done", "closed"]))
                .count(&s.db)
                .await?;
            if open == 0 {
                events.push((target, Event::BlockerDone));
            }
        }
    }
    let mut ran = false;
    for (item, event) in events {
        ran |= fire(s, &rules, workspace, item, &event).await?;
    }
    Ok(ran)
}

/// Runs every rule of `rules` that `event` on `item` triggers.
async fn fire(
    s: &AppState,
    rules: &[Rule],
    workspace: i64,
    item: i64,
    event: &Event,
) -> Result<bool> {
    let chain = CHAIN.try_with(Clone::clone).unwrap_or_default();
    let mut ran = false;
    for rule in rules.iter().filter(|r| event.matches(&r.trigger)) {
        // Earlier rules may have changed or removed it.
        let Ok(row) = find(&s.db, Id::from(workspace), Id::from(item)).await else {
            return Ok(ran);
        };
        if !rule.conditions.matches(&row) {
            continue;
        }
        if !event.key().is_empty()
            && runs::Entity::find()
                .filter(runs::Column::RuleId.eq(rule.row.id))
                .filter(runs::Column::WorkItemId.eq(row.id))
                .filter(runs::Column::TriggerKey.eq(event.key()))
                .count(&s.db)
                .await?
                > 0
        {
            continue;
        }
        let held = if chain.depth >= MAX_DEPTH {
            Some("collaboration.rule_too_deep")
        } else if !chain
            .fired
            .lock()
            .map(|mut fired| fired.insert((rule.row.id, row.id)))
            .unwrap_or(false)
        {
            Some("collaboration.rule_loop")
        } else {
            None
        };
        let (run_id, started) = (i64::from(s.next_id()?), db::now());
        let (result, error, detail) = match held {
            Some(key) => (
                "skipped",
                crate::i18n::store_message(&Message::new(key)),
                vec![],
            ),
            None => {
                ran = true;
                let next = Chain {
                    depth: chain.depth + 1,
                    fired: chain.fired.clone(),
                };
                // Its own task: a chain of handlers calling rules calling
                // handlers would otherwise nest ever deeper on one stack.
                let (state, owned, item) = (s.clone(), rule.clone(), row.clone());
                let token = crate::members::ownership::via_token() || rule.api_token_origin;
                let task = tokio::spawn(CHAIN.scope(
                    next,
                    crate::members::ownership::with_token_origin(token, async move {
                        let mut done = Vec::new();
                        let outcome = perform(&state, &owned, &item, run_id, &mut done).await;
                        (outcome, done)
                    }),
                ));
                match task.await {
                    Ok((Ok(()), done)) => ("succeeded", String::new(), done),
                    Ok((Err(error), done)) => ("failed", error_text(&error), done),
                    Err(error) => {
                        tracing::warn!(rule = rule.row.id, %error, "a work item rule stopped");
                        ("failed", error.to_string(), vec![])
                    }
                }
            }
        };
        if result == "failed" {
            tracing::warn!(rule = rule.row.id, item = row.id, "a work item rule failed");
        }
        runs::Entity::insert(runs::ActiveModel::from(runs::Model {
            id: run_id,
            workspace_id: workspace,
            rule_id: rule.row.id,
            rule_name: rule.row.name.clone(),
            work_item_id: row.id,
            work_item_number: row.number,
            trigger_name: rule.trigger.name().to_owned(),
            trigger_key: event.key().to_owned(),
            depth: chain.depth,
            result: result.to_owned(),
            error,
            detail: Value::Array(detail).to_string(),
            created_at: started,
            created_by: rule.row.updated_by,
        }))
        .exec(&s.db)
        .await?;
        if result != "skipped" {
            api::record(
                s,
                &s.db,
                &row,
                "automation",
                json!({"rule_id": Id::from(rule.row.id), "rule_name": rule.row.name, "result": result, "run_id": Id::from(run_id)}),
                0,
            )
            .await?;
        }
    }
    Ok(ran)
}

fn error_text(error: &ApiError) -> String {
    let text = match &error.2 {
        Some(message) => crate::i18n::store_message(message),
        None => error.1.clone(),
    };
    text.chars().take(TEXT_MAX).collect()
}

/// The shortest chain of allowed transitions from one status to another.
pub(crate) fn path(from: Status, to: Status) -> Option<Vec<Status>> {
    let mut queue = std::collections::VecDeque::from([(from, Vec::new())]);
    let mut seen = HashSet::from([from]);
    while let Some((at, steps)) = queue.pop_front() {
        if at == to {
            return Some(steps);
        }
        for next in Status::ALL {
            if model::can_transition(at, next) && seen.insert(next) {
                let mut more = steps.clone();
                more.push(next);
                queue.push_back((next, more));
            }
        }
    }
    None
}

fn body<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| api::invalid())
}

/// Moves an item to `to` through the transition handler, step by step.
async fn move_to(s: &AppState, scope: &Scope, item: Id, to: Status) -> Result<bool> {
    let row = find(&s.db, scope.workspace_id, item).await?;
    let steps = path(Status::parse(&row.status), to).ok_or_else(api::transition_invalid)?;
    for step in &steps {
        api::transition(
            State(s.clone()),
            scope.clone(),
            Path((String::new(), item)),
            Json(body(json!({"to": step.as_str()}))?),
        )
        .await?;
    }
    Ok(!steps.is_empty())
}

async fn patch(s: &AppState, scope: &Scope, item: Id, fields: Value) -> Result<()> {
    api::update(
        State(s.clone()),
        scope.clone(),
        Path((String::new(), item)),
        Json(body(fields)?),
    )
    .await?;
    Ok(())
}

fn assignee_fields(value: &str) -> Value {
    match person(value) {
        Some((kind, id)) => json!({"assignee_kind": kind, "assignee_id": Id::from(id)}),
        None => json!({"assignee_kind": ""}),
    }
}

/// Does a rule's actions on `row` as the member who last saved the rule.
async fn perform(
    s: &AppState,
    rule: &Rule,
    row: &items::Model,
    run_id: i64,
    done: &mut Vec<Value>,
) -> Result<()> {
    let workspace = Id::from(row.workspace_id);
    let scope = Scope::for_actor(s, workspace, Id::from(rule.row.updated_by)).await?;
    scope.require("collaboration.update")?;
    let item = Id::from(row.id);
    for (index, action) in rule.actions.iter().enumerate() {
        let changed = match action {
            Action::SetStatus { status } => {
                let to = Status::from_input(status).ok_or_else(rule_invalid)?;
                move_to(s, &scope, item, to).await?
            }
            Action::SetAssignee { assignee } => {
                patch(s, &scope, item, assignee_fields(assignee)).await?;
                true
            }
            Action::SetPriority { priority } => {
                patch(s, &scope, item, json!({ "priority": priority })).await?;
                true
            }
            Action::SetIteration { iteration_id } => {
                patch(s, &scope, item, json!({ "iteration_id": iteration_id })).await?;
                true
            }
            Action::Note { text } => {
                let current = find(&s.db, workspace, item).await?;
                api::record(
                    s,
                    &s.db,
                    &current,
                    "automation_note",
                    json!({"rule_id": Id::from(rule.row.id), "rule_name": rule.row.name, "text": text}),
                    0,
                )
                .await?;
                true
            }
            Action::CreateChild {
                kind,
                title,
                description,
                assignee,
            } => {
                let current = find(&s.db, workspace, item).await?;
                let fill = |text: &str| {
                    text.replace("{title}", &current.title)
                        .replace("{number}", &current.number.to_string())
                };
                let title: String = fill(title).chars().take(TITLE_MAX).collect();
                let mut fields = json!({
                    "kind": kind, "parent_id": item, "title": title,
                    "description": fill(description),
                });
                if kind == "defect" {
                    fields["severity"] = json!("major");
                }
                if let (Value::Object(target), Value::Object(people)) =
                    (&mut fields, assignee_fields(assignee))
                    && !assignee.is_empty()
                {
                    target.extend(people);
                }
                scope.require("collaboration.create")?;
                api::create(State(s.clone()), scope.clone(), Json(body(fields)?)).await?;
                true
            }
            Action::CloseParent { status } => {
                let current = find(&s.db, workspace, item).await?;
                let open = api::live(workspace)
                    .filter(items::Column::ParentId.eq(current.parent_id))
                    .filter(items::Column::Status.is_not_in(["done", "closed"]))
                    .count(&s.db)
                    .await?;
                if current.parent_id == 0 || open > 0 {
                    false
                } else {
                    let to = Status::from_input(status).ok_or_else(rule_invalid)?;
                    move_to(s, &scope, Id::from(current.parent_id), to).await?
                }
            }
            Action::Notify {
                channel_id,
                message,
            } => {
                scope.require("notifications.send")?;
                let current = find(&s.db, workspace, item).await?;
                let heading = format!("#{} {}", current.number, current.title);
                let mut fields = vec![(String::new(), heading)];
                if !message.trim().is_empty() {
                    fields.push((String::new(), message.clone()));
                }
                let notice = crate::notifications::webhook::Notice {
                    title: &rule.row.name,
                    accent: None,
                    field_links: vec![],
                    field_accents: vec![],
                    fields,
                    generic: json!({"event": "work_item_rule", "rule_id": Id::from(rule.row.id), "work_item_id": item, "number": current.number, "title": current.title, "message": message}),
                };
                crate::notifications::center::send_system_notice(
                    s,
                    workspace,
                    Id::from(id_of(channel_id).unwrap_or(0)),
                    format!("rule:{run_id}:{index}"),
                    "work-item-rule",
                    &rule.row.id.to_string(),
                    &notice,
                )
                .await?;
                true
            }
            Action::HandToAgent { agent_id, note } => {
                let agent = id_of(agent_id).unwrap_or(0);
                let current = find(&s.db, workspace, item).await?;
                if (current.assignee_kind.as_str(), current.assignee_id) != ("agent", agent) {
                    patch(
                        s,
                        &scope,
                        item,
                        json!({"assignee_kind": "agent", "assignee_id": Id::from(agent)}),
                    )
                    .await?;
                }
                super::agent::execute(
                    State(s.clone()),
                    scope.clone(),
                    Path((String::new(), item)),
                    Json(body(json!({ "note": note.trim() }))?),
                )
                .await?;
                true
            }
        };
        done.push(json!({"type": action.name(), "changed": changed}));
    }
    Ok(())
}

/// The `collaboration.automation` scheduler task: items due today or overdue
/// for every workspace with such a rule, each firing once per due date.
pub(crate) async fn scan_due(s: &AppState) -> Result<()> {
    let workspaces: Vec<i64> = rules::Entity::find()
        .select_only()
        .column(rules::Column::WorkspaceId)
        .filter(rules::Column::Enabled.eq(1))
        .distinct()
        .into_tuple()
        .all(&s.db)
        .await?;
    for workspace in workspaces {
        if let Err(error) = scan_workspace(s, workspace, db::now()).await {
            tracing::warn!(workspace, error = %error.1, "due-date rules could not run");
        }
    }
    Ok(())
}

pub(crate) async fn scan_workspace(s: &AppState, workspace: i64, now: i64) -> Result<()> {
    let rules: Vec<Rule> = enabled_rules(&s.db, workspace)
        .await?
        .into_iter()
        .filter(|r| matches!(r.trigger, Trigger::Due { .. }))
        .collect();
    if rules.is_empty() {
        return Ok(());
    }
    let timezone = workspaces::Entity::find_by_id(workspace)
        .one(&s.db)
        .await?
        .and_then(|w| w.timezone)
        .unwrap_or_else(|| "UTC".to_owned());
    let today = model::today_in(&timezone, now);
    for when in DUE {
        if !rules
            .iter()
            .any(|r| r.trigger == Trigger::Due { when: when.into() })
        {
            continue;
        }
        let mut select = api::live(Id::from(workspace))
            .filter(items::Column::Status.is_not_in(["done", "closed"]))
            .filter(items::Column::DueDate.ne(""));
        select = if when == "today" {
            select.filter(items::Column::DueDate.eq(today.clone()))
        } else {
            select.filter(items::Column::DueDate.lt(today.clone()))
        };
        let due = select
            .order_by_asc(items::Column::DueDate)
            .limit(SCAN_LIMIT)
            .all(&s.db)
            .await?;
        for row in due {
            let event = Event::Due {
                when: when.into(),
                key: format!("{when}:{}", row.due_date),
            };
            crate::members::ownership::with_token_origin(
                row.api_token_origin != 0,
                fire(s, &rules, workspace, row.id, &event),
            )
            .await?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDraftBody {
    agent_id: Id,
    /// What to automate, in the member's words.
    request: String,
}

/// `POST /{ws}/work-item-rules/agent` — a task for an Agent to write rules
/// for `request`, started at once. The Agent saves them through the rules
/// API, where they stay proposals until a member reviews and enables them,
/// so rules never depend on an Agent to run.
pub async fn draft_by_agent(
    State(s): State<AppState>,
    scope: Scope,
    Path(workspace): Path<String>,
    Json(body): Json<AgentDraftBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    scope.require("collaboration.create")?;
    scope.require("conversations.run")?;
    let request = body.request.trim();
    if request.is_empty() || !within(request, TEXT_MAX) {
        return Err(rule_invalid());
    }
    let existing = rules::Entity::find()
        .filter(rules::Column::WorkspaceId.eq(scope.workspace_id))
        .order_by_asc(rules::Column::Id)
        .all(&s.db)
        .await?
        .iter()
        .map(|r| format!("- {}", r.name))
        .collect::<Vec<_>>();
    let locale = crate::i18n::current_locale();
    let title: String =
        crate::i18n::render(locale, &Message::new("collaboration.rule.agentTaskTitle"))
            .chars()
            .take(TITLE_MAX)
            .collect();
    let description = crate::i18n::render(
        locale,
        &Message::new("collaboration.rule.agentTaskBody")
            .with("path", "/work-item-rules")
            .with(
                "rules",
                if existing.is_empty() {
                    "-".to_owned()
                } else {
                    existing.join("\n")
                },
            )
            .with("request", request.to_owned()),
    );
    let input: api::Body = serde_json::from_value(json!({
        "kind": "task",
        "title": title,
        "description": description,
        "assignee_kind": "agent",
        "assignee_id": body.agent_id,
    }))
    .map_err(|_| rule_invalid())?;
    let (_, Json(item)) = api::create(State(s.clone()), scope.clone(), Json(input)).await?;
    let item_id: Id = serde_json::from_value(item["id"].clone()).map_err(|_| rule_invalid())?;
    let started = super::agent::execute(
        State(s),
        scope,
        Path((workspace, item_id)),
        Json(serde_json::from_value(json!({})).map_err(|_| rule_invalid())?),
    )
    .await?;
    Ok(Json(json!({ "item": item, "run": started.0 })))
}
