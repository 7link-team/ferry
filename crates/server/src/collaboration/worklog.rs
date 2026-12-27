//! Time logged on work items (benchmark: Jira worklog). Hours are for the
//! record and for estimating; progress stays count based. People log their
//! own time; an Agent's finished turn logs itself, once per turn.
use std::collections::HashMap;

use axum::{extract::State, http::StatusCode};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{self, container, find, record};
use super::model;
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        ai_chat_agents, ai_chat_turns, ai_conversations as conversations, ai_turns as turns,
        work_item_worklogs as logs, work_items as items, workspaces,
    },
    error::{ApiError, Json, Path, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};

/// Most one entry may log, in minutes.
const MAX_MINUTES: i32 = 24 * 60;
const MAX_NOTE: usize = 2000;

fn worklog_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.worklog_invalid"),
    )
}

/// Hours as whole minutes: more than 0, at most 24.
fn minutes_of(hours: f64) -> Result<i32> {
    if !hours.is_finite() || hours <= 0.0 || hours > 24.0 {
        return Err(worklog_invalid());
    }
    let minutes = (hours * 60.0).round() as i32;
    if (1..=MAX_MINUTES).contains(&minutes) {
        Ok(minutes)
    } else {
        Err(worklog_invalid())
    }
}

/// Minutes as hours with one decimal, for history details.
fn hours_of(minutes: i32) -> f64 {
    (f64::from(minutes) / 6.0).round() / 10.0
}

/// Minutes logged on each of these items (all of the workspace's for `None`).
pub(crate) async fn logged(
    conn: &impl ConnectionTrait,
    workspace: Id,
    ids: Option<Vec<i64>>,
) -> Result<HashMap<i64, i64>> {
    let mut query = logs::Entity::find().filter(logs::Column::WorkspaceId.eq(workspace));
    if let Some(ids) = ids {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        query = query.filter(logs::Column::WorkItemId.is_in(ids));
    }
    let mut out: HashMap<i64, i64> = HashMap::new();
    for row in query.all(conn).await? {
        *out.entry(row.work_item_id).or_default() += i64::from(row.minutes);
    }
    Ok(out)
}

/// Who may change an entry: its author, or a workspace manager.
fn can_change(scope: &Scope, row: &logs::Model) -> bool {
    (row.author_kind == "user" && row.author_id == i64::from(scope.user.id))
        || scope.require("workspace.manage").is_ok()
}

fn entry_json(row: &logs::Model, author: Option<Value>, editable: bool) -> Value {
    json!({
        "id": Id::from(row.id),
        "author_kind": row.author_kind,
        "author_id": Id::from(row.author_id),
        "author": author.unwrap_or_else(|| json!({"kind": row.author_kind, "id": Id::from(row.author_id), "name": "", "avatar": null})),
        "minutes": row.minutes,
        "date": row.work_date,
        "note": row.note,
        "turn_id": row.turn_id.map(Id::from),
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "editable": editable,
    })
}

async fn authors(
    conn: &impl ConnectionTrait,
    workspace: Id,
    rows: &[logs::Model],
) -> Result<HashMap<(String, i64), Value>> {
    let extra: Vec<(String, i64)> = rows
        .iter()
        .map(|r| (r.author_kind.clone(), r.author_id))
        .collect();
    api::assignees(conn, workspace, &[], &extra).await
}

/// History detail of an entry: what, how long, which day, by whom.
fn detail(op: &str, row: &logs::Model, author: Option<&Value>) -> Value {
    json!({
        "op": op,
        "minutes": row.minutes,
        "hours": hours_of(row.minutes),
        "date": row.work_date,
        "author_kind": row.author_kind,
        "author_name": author.and_then(|a| a["name"].as_str()).unwrap_or(""),
    })
}

/// The item's time: entries newest first, with logged, estimate and remaining.
pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let row = find(&s.db, scope.workspace_id, id).await?;
    let rows = logs::Entity::find()
        .filter(logs::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(logs::Column::WorkItemId.eq(row.id))
        .order_by_desc(logs::Column::WorkDate)
        .order_by_desc(logs::Column::Id)
        .all(&s.db)
        .await?;
    let people = authors(&s.db, scope.workspace_id, &rows).await?;
    let updatable = scope.require("collaboration.update").is_ok();
    let total: i64 = rows.iter().map(|r| i64::from(r.minutes)).sum();
    let estimate = i64::from(row.estimate_minutes);
    Ok(Json(json!({
        "items": rows.iter().map(|r| entry_json(
            r,
            people.get(&(r.author_kind.clone(), r.author_id)).cloned(),
            updatable && can_change(&scope, r),
        )).collect::<Vec<_>>(),
        "logged_minutes": total,
        "estimate_minutes": estimate,
        "remaining_minutes": (estimate - total).max(0),
        "loggable": !container(&row.kind),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    hours: f64,
    /// `YYYY-MM-DD`; today in the workspace calendar when left out.
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    note: String,
}

async fn today(conn: &impl ConnectionTrait, workspace: Id, at: i64) -> Result<String> {
    let timezone = workspaces::Entity::find_by_id(i64::from(workspace))
        .one(conn)
        .await?
        .and_then(|w| w.timezone)
        .unwrap_or_else(|| "UTC".to_owned());
    Ok(model::date_in(&timezone, at).format("%Y-%m-%d").to_string())
}

fn check_date(date: &str) -> Result<()> {
    model::parse_date(date)
        .map(|_| ())
        .ok_or_else(worklog_invalid)
}

fn check_note(note: &str) -> Result<()> {
    if note.chars().count() > MAX_NOTE {
        Err(worklog_invalid())
    } else {
        Ok(())
    }
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.update")?;
    let minutes = minutes_of(body.hours)?;
    let note = body.note.trim().to_owned();
    check_note(&note)?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let item = find(&tx, scope.workspace_id, id).await?;
    if container(&item.kind) {
        return Err(worklog_invalid());
    }
    let now = db::now();
    let date = match body.date.map(|d| d.trim().to_owned()) {
        Some(d) if !d.is_empty() => d,
        _ => today(&tx, scope.workspace_id, now).await?,
    };
    check_date(&date)?;
    let me = i64::from(scope.user.id);
    let row = logs::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        work_item_id: item.id,
        author_kind: "user".into(),
        author_id: me,
        minutes,
        work_date: date,
        note,
        turn_id: None,
        created_at: now,
        created_by: me,
        updated_at: now,
    };
    insert(&tx, &row).await?;
    let people = authors(&tx, scope.workspace_id, std::slice::from_ref(&row)).await?;
    let author = people.get(&("user".to_owned(), me)).cloned();
    record(
        &s,
        &tx,
        &item,
        "worklog",
        detail("added", &row, author.as_ref()),
        me,
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(entry_json(&row, author, true))))
}

async fn insert(conn: &impl ConnectionTrait, row: &logs::Model) -> Result<()> {
    logs::Entity::insert(logs::ActiveModel {
        id: Set(row.id),
        workspace_id: Set(row.workspace_id),
        work_item_id: Set(row.work_item_id),
        author_kind: Set(row.author_kind.clone()),
        author_id: Set(row.author_id),
        minutes: Set(row.minutes),
        work_date: Set(row.work_date.clone()),
        note: Set(row.note.clone()),
        turn_id: Set(row.turn_id),
        created_at: Set(row.created_at),
        created_by: Set(row.created_by),
        updated_at: Set(row.updated_at),
    })
    .exec(conn)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    #[serde(default)]
    hours: Option<f64>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

async fn own_entry(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    item: &items::Model,
    log: Id,
) -> Result<logs::Model> {
    let row = logs::Entity::find_by_id(i64::from(log))
        .filter(logs::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(logs::Column::WorkItemId.eq(item.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if !can_change(scope, &row) {
        return Err(ApiError::forbidden());
    }
    Ok(row)
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, log)): Path<(String, Id, Id)>,
    Json(body): Json<UpdateBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let item = find(&tx, scope.workspace_id, id).await?;
    let mut row = own_entry(&tx, &scope, &item, log).await?;
    if let Some(hours) = body.hours {
        row.minutes = minutes_of(hours)?;
    }
    if let Some(date) = body.date {
        row.work_date = date.trim().to_owned();
        check_date(&row.work_date)?;
    }
    if let Some(note) = body.note {
        row.note = note.trim().to_owned();
        check_note(&row.note)?;
    }
    row.updated_at = db::now();
    logs::Entity::update(logs::ActiveModel {
        id: Set(row.id),
        minutes: Set(row.minutes),
        work_date: Set(row.work_date.clone()),
        note: Set(row.note.clone()),
        updated_at: Set(row.updated_at),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    let people = authors(&tx, scope.workspace_id, std::slice::from_ref(&row)).await?;
    let author = people
        .get(&(row.author_kind.clone(), row.author_id))
        .cloned();
    record(
        &s,
        &tx,
        &item,
        "worklog",
        detail("updated", &row, author.as_ref()),
        i64::from(scope.user.id),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(entry_json(&row, author, true)))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, log)): Path<(String, Id, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let item = find(&tx, scope.workspace_id, id).await?;
    let row = own_entry(&tx, &scope, &item, log).await?;
    logs::Entity::delete_by_id(row.id).exec(&tx).await?;
    let people = authors(&tx, scope.workspace_id, std::slice::from_ref(&row)).await?;
    record(
        &s,
        &tx,
        &item,
        "worklog",
        detail(
            "deleted",
            &row,
            people.get(&(row.author_kind.clone(), row.author_id)),
        ),
        i64::from(scope.user.id),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- Agents

/// A turn's working time as logged minutes: rounded to 0.1 h, at least 0.1 h,
/// at most one entry's 24 h.
pub(crate) fn turn_minutes(created_at: i64, ended_at: i64) -> i32 {
    let tenths = ((ended_at - created_at).max(0) + 180_000) / 360_000;
    (tenths.max(1) * 6).min(i64::from(MAX_MINUTES)) as i32
}

/// The Agent that ran a turn: the room Agent it was addressed to, else the
/// conversation's Agent.
async fn agent_of(
    conn: &impl ConnectionTrait,
    turn: &turns::Model,
    item: &items::Model,
) -> Result<i64> {
    if let Some(link) = ai_chat_turns::Entity::find_by_id(turn.id).one(conn).await?
        && let Some(member) = ai_chat_agents::Entity::find_by_id(link.chat_agent_id)
            .one(conn)
            .await?
        && member.agent_id != 0
    {
        return Ok(member.agent_id);
    }
    if let Some(c) = conversations::Entity::find_by_id(turn.conversation_id)
        .one(conn)
        .await?
        && c.agent_id != 0
    {
        return Ok(c.agent_id);
    }
    Ok(if item.assignee_kind == "agent" {
        item.assignee_id
    } else {
        0
    })
}

/// Logs a finished turn's time on the item it worked on, as the Agent's
/// entry. Once per turn: the turn id is unique, so a retry adds nothing.
pub(crate) async fn log_turn(s: &AppState, turn_id: i64) -> Result<()> {
    let Some(turn) = turns::Entity::find_by_id(turn_id).one(&s.db).await? else {
        return Ok(());
    };
    if turn.purpose == "introduction" {
        return Ok(());
    }
    let Some(item) = super::agent::item_of(&s.db, turn.workspace_id, turn.conversation_id).await?
    else {
        return Ok(());
    };
    if container(&item.kind) {
        return Ok(());
    }
    let tx = crate::variables::transaction(s, turn.workspace_id.into()).await?;
    if logs::Entity::find()
        .filter(logs::Column::TurnId.eq(turn.id))
        .one(&tx)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let agent = agent_of(&tx, &turn, &item).await?;
    if agent == 0 {
        return Ok(());
    }
    let now = db::now();
    let row = logs::Model {
        id: i64::from(s.next_id()?),
        workspace_id: item.workspace_id,
        work_item_id: item.id,
        author_kind: "agent".into(),
        author_id: agent,
        minutes: turn_minutes(turn.created_at, turn.updated_at),
        work_date: today(&tx, item.workspace_id.into(), turn.updated_at).await?,
        note: String::new(),
        turn_id: Some(turn.id),
        created_at: now,
        created_by: 0,
        updated_at: now,
    };
    insert(&tx, &row).await?;
    let people = authors(&tx, item.workspace_id.into(), std::slice::from_ref(&row)).await?;
    let mut d = detail("added", &row, people.get(&("agent".to_owned(), agent)));
    d["turn_id"] = json!(Id::from(turn.id));
    record(s, &tx, &item, "worklog", d, 0).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_become_minutes_within_a_day() {
        assert_eq!(minutes_of(1.5).unwrap(), 90);
        assert_eq!(minutes_of(24.0).unwrap(), 1440);
        assert_eq!(minutes_of(0.01).unwrap(), 1);
        assert_eq!(minutes_of(0.005).unwrap_err().0, 400);
        for bad in [0.0, -1.0, 24.01, f64::NAN, f64::INFINITY] {
            assert!(minutes_of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn turns_round_to_a_tenth_of_an_hour() {
        let minute = 60_000;
        assert_eq!(turn_minutes(0, 0), 6);
        assert_eq!(turn_minutes(0, 2 * minute), 6);
        assert_eq!(turn_minutes(0, 8 * minute), 6);
        assert_eq!(turn_minutes(0, 9 * minute), 12);
        assert_eq!(turn_minutes(0, 95 * minute), 96);
        assert_eq!(turn_minutes(10, 0), 6);
        assert_eq!(turn_minutes(0, 30 * 60 * minute), 1440);
    }
}
