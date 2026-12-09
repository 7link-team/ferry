//! Release notes for a milestone: a Markdown draft built from its finished
//! work (requirements and tasks as features, defects as fixes), saved on the
//! milestone, and optionally handed to an Agent to write up.
use super::api::{self, container, live};
use super::model::Status;
use super::planning::{live_milestone, plan_invalid};
use crate::{
    accounts::workspace::Scope,
    entities::{iterations, milestones, work_items as items},
    error::{ApiError, Json, Path, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::extract::State;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, Set};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

/// The longest release notes kept on a milestone.
const MAX_NOTES: usize = 50_000;

fn text(key: &str) -> String {
    crate::i18n::render(crate::i18n::current_locale(), &Message::new(key))
}

/// The milestone's work: goals and requirements that target it, and tasks and
/// defects planned into its iterations.
async fn work_of(
    conn: &impl ConnectionTrait,
    workspace: Id,
    milestone: i64,
) -> Result<Vec<items::Model>> {
    let iteration_ids: Vec<i64> = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(workspace))
        .filter(iterations::Column::DeletedAt.eq(0))
        .filter(iterations::Column::MilestoneId.eq(milestone))
        .all(conn)
        .await?
        .into_iter()
        .map(|i| i.id)
        .collect();
    let mut rows: Vec<items::Model> = live(workspace)
        .all(conn)
        .await?
        .into_iter()
        .filter(|row| {
            if container(&row.kind) {
                row.milestone_id == milestone
            } else {
                iteration_ids.contains(&row.iteration_id)
            }
        })
        .collect();
    rows.sort_by_key(|row| row.number);
    Ok(rows)
}

/// The Markdown draft. Features are finished requirements, plus finished
/// tasks whose requirement is not already listed; fixes are finished defects.
/// Unfinished work is listed last so nobody ships it by mistake.
pub(crate) fn draft(milestone: &milestones::Model, rows: &[items::Model]) -> String {
    let done = |row: &items::Model| Status::parse(&row.status).finished();
    let line = |row: &items::Model| format!("- {} (#{})", row.title.trim(), row.number);
    let features: Vec<&items::Model> = rows
        .iter()
        .filter(|r| r.kind == "requirement" && done(r))
        .collect();
    let listed: HashSet<i64> = features.iter().map(|r| r.id).collect();
    let mut out = format!(
        "# {}{}\n",
        milestone.name.trim(),
        if milestone.version.is_empty() {
            String::new()
        } else {
            format!(" {}", milestone.version)
        }
    );
    let tasks: Vec<&items::Model> = rows
        .iter()
        .filter(|r| r.kind == "task" && done(r) && !listed.contains(&r.parent_id))
        .collect();
    let fixes: Vec<&items::Model> = rows
        .iter()
        .filter(|r| r.kind == "defect" && done(r))
        .collect();
    let open: Vec<&items::Model> = rows
        .iter()
        .filter(|r| r.kind != "goal" && !done(r))
        .collect();
    if features.is_empty() && tasks.is_empty() && fixes.is_empty() {
        out.push_str(&format!("\n{}\n", text("collaboration.release.empty")));
    }
    for (heading, list) in [
        ("collaboration.release.features", [features, tasks].concat()),
        ("collaboration.release.fixes", fixes),
        ("collaboration.release.open", open),
    ] {
        if list.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}\n\n", text(heading)));
        for row in list {
            out.push_str(&line(row));
            out.push('\n');
        }
    }
    out
}

/// `GET /{ws}/milestones/{id}/release-draft` — the generated draft, without saving.
pub async fn get_draft(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let m = live_milestone(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let rows = work_of(&s.db, scope.workspace_id, m.id).await?;
    Ok(Json(json!({ "markdown": draft(&m, &rows) })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotesBody {
    release_notes: String,
}

/// `PUT /{ws}/milestones/{id}/release-notes` — replaces the saved notes.
pub async fn save(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<NotesBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    if body.release_notes.chars().count() > MAX_NOTES {
        return Err(plan_invalid());
    }
    let m = live_milestone(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut active = m.into_active_model();
    active.release_notes = Set(Some(body.release_notes));
    active.updated_at = Set(crate::db::now());
    active.updated_by = Set(i64::from(scope.user.id));
    let saved = milestones::Entity::update(active).exec(&s.db).await?;
    Ok(Json(
        json!({ "id": Id::from(saved.id), "release_notes": saved.release_notes.unwrap_or_default() }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBody {
    agent_id: Id,
    #[serde(default)]
    note: String,
}

/// `POST /{ws}/milestones/{id}/release-notes/agent` — a task for an Agent to
/// write the notes from the draft and save them on the milestone, started at
/// once. The Agent saves through the same API, under its own permissions.
pub async fn hand_to_agent(
    State(s): State<AppState>,
    scope: Scope,
    Path((workspace, id)): Path<(String, Id)>,
    Json(body): Json<AgentBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    scope.require("collaboration.create")?;
    scope.require("conversations.run")?;
    if body.note.chars().count() > 2000 {
        return Err(plan_invalid());
    }
    let m = live_milestone(&s.db, scope.workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let rows = work_of(&s.db, scope.workspace_id, m.id).await?;
    let name = format!(
        "{}{}",
        m.name.trim(),
        if m.version.is_empty() {
            String::new()
        } else {
            format!(" {}", m.version)
        }
    );
    let locale = crate::i18n::current_locale();
    let title = crate::i18n::render(
        locale,
        &Message::new("collaboration.release.taskTitle").with("name", name.clone()),
    );
    let mut description = crate::i18n::render(
        locale,
        &Message::new("collaboration.release.taskBody")
            .with(
                "path",
                format!("/milestones/{}/release-notes", Id::from(m.id)),
            )
            .with("draft", draft(&m, &rows)),
    );
    if !body.note.trim().is_empty() {
        description.push_str("\n\n");
        description.push_str(body.note.trim());
    }
    let input: api::Body = serde_json::from_value(json!({
        "kind": "task",
        "title": title.chars().take(200).collect::<String>(),
        "description": description,
        "assignee_kind": "agent",
        "assignee_id": body.agent_id,
    }))
    .map_err(|_| plan_invalid())?;
    let (_, Json(item)) = api::create(State(s.clone()), scope.clone(), Json(input)).await?;
    let item_id: Id = serde_json::from_value(item["id"].clone()).map_err(|_| plan_invalid())?;
    let started = super::agent::execute(
        State(s),
        scope,
        Path((workspace, item_id)),
        Json(serde_json::from_value(json!({})).map_err(|_| plan_invalid())?),
    )
    .await?;
    Ok(Json(json!({ "item": item, "run": started.0 })))
}
