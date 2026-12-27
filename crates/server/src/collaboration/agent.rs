//! Handing a work item to its Agent (design §5) and mirroring the Agent's
//! finished turns back onto the item. The conversation side commits its own
//! transactions, so every step here is safe to retry.
use super::api::{self, find, invalid, view};
use super::model::Status;
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{ai_conversations as conversations, ai_turns as turns, work_items as items},
    error::{ApiError, Json, Path, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect,
    sea_query::{Expr, ExprTrait},
};
use serde::Deserialize;
use serde_json::{Value, json};

/// Turn states that still occupy the Agent.
const ACTIVE_TURNS: [&str; 3] = ["queued", "running", "waiting"];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ExecuteBody {
    #[serde(default)]
    note: String,
}

fn conflict(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new(key))
}

/// The item's conversation when it still exists and is active.
async fn usable_conversation(
    s: &AppState,
    row: &items::Model,
) -> Result<Option<conversations::Model>> {
    if row.conversation_id == 0 {
        return Ok(None);
    }
    Ok(conversations::Entity::find_by_id(row.conversation_id)
        .filter(conversations::Column::WorkspaceId.eq(row.workspace_id))
        .filter(conversations::Column::State.eq("active"))
        .one(&s.db)
        .await?)
}

fn prompt(row: &items::Model, first: bool, note: &str) -> String {
    let locale = crate::i18n::current_locale();
    let none = || crate::i18n::render(locale, &Message::new("collaboration.prompt.none"));
    let message = if first {
        let description = row.description.trim();
        let mut text = crate::i18n::render(
            locale,
            &Message::new("collaboration.prompt.first")
                .with("number", row.number.to_string())
                .with("title", row.title.clone())
                .with(
                    "description",
                    if description.is_empty() {
                        none()
                    } else {
                        description.to_owned()
                    },
                )
                .with(
                    "due",
                    if row.due_date.is_empty() {
                        none()
                    } else {
                        row.due_date.clone()
                    },
                ),
        );
        if !note.is_empty() {
            text.push_str("\n\n");
            text.push_str(note);
        }
        // Linked documents and uploaded files are read through platform tools.
        if description.contains("(doc:") || description.contains("/collaboration-files/") {
            text.push_str("\n\n");
            text.push_str(&crate::i18n::render(
                locale,
                &Message::new("collaboration.prompt.references"),
            ));
        }
        return text;
    } else {
        Message::new("collaboration.prompt.continue")
            .with("number", row.number.to_string())
            .with(
                "note",
                if note.is_empty() {
                    String::new()
                } else {
                    format!("\n\n{note}")
                },
            )
    };
    crate::i18n::render(locale, &message)
}

pub async fn execute(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<ExecuteBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    scope.require("conversations.run")?;
    let note = body.note.trim().to_owned();
    if note.chars().count() > 2000 {
        return Err(invalid());
    }
    let row = find(&s.db, scope.workspace_id, id).await?;
    if super::api::container(&row.kind)
        || row.assignee_kind != "agent"
        || Status::parse(&row.status).finished()
    {
        return Err(conflict("collaboration.not_executable"));
    }
    let agent = Id::from(row.assignee_id);
    // The Agent must be usable by whoever clicks, as when creating a room.
    crate::conversations::available(&s.db, &scope, agent).await?;

    // 1. A room: reuse the linked one, or create it and link it at once.
    let conversation = match usable_conversation(&s, &row).await? {
        Some(c) => Id::from(c.id),
        None => {
            // Collaborators share the room: people as members, Agents beside
            // the assignee (who leads and receives the hand-off).
            let helpers = api::collaborators_of(&s.db, vec![row.id])
                .await?
                .remove(&row.id)
                .unwrap_or_default();
            let me = i64::from(scope.user.id);
            let mut members: Vec<Id> = vec![];
            let mut people: Vec<i64> = helpers
                .iter()
                .filter(|(kind, _)| kind == "user")
                .map(|(_, id)| *id)
                .collect();
            people.push(row.created_by);
            people.sort_unstable();
            people.dedup();
            members.extend(
                people
                    .into_iter()
                    .filter(|id| *id != me && *id != 0)
                    .map(Id::from),
            );
            let mut agents = vec![agent];
            agents.extend(
                helpers
                    .iter()
                    .filter(|(kind, id)| kind == "agent" && *id != i64::from(agent))
                    .map(|(_, id)| Id::from(*id))
                    .take(7),
            );
            let title: String = format!("#{} {}", row.number, row.title)
                .chars()
                .take(128)
                .collect();
            let created =
                crate::conversations::create_group_for(&s, &scope, title, agents, members).await?;
            let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
            let current = find(&tx, scope.workspace_id, id).await?;
            if (current.assignee_kind.as_str(), current.assignee_id)
                != (row.assignee_kind.as_str(), row.assignee_id)
                || current.conversation_id != row.conversation_id
            {
                // Reassigned or linked by a concurrent click meanwhile: the
                // fresh room has no turns yet, so it is archived, not left over.
                drop(tx);
                conversations::Entity::update_many()
                    .col_expr(conversations::Column::State, Expr::value("archived"))
                    .col_expr(
                        conversations::Column::Version,
                        Expr::col(conversations::Column::Version).add(1),
                    )
                    .col_expr(conversations::Column::UpdatedAt, Expr::value(db::now()))
                    .filter(conversations::Column::Id.eq(created))
                    .exec(&s.db)
                    .await?;
                return Err(conflict("collaboration.agent_busy"));
            }
            items::Entity::update_many()
                .col_expr(
                    items::Column::ConversationId,
                    Expr::value(i64::from(created)),
                )
                .filter(items::Column::Id.eq(row.id))
                .exec(&tx)
                .await?;
            api::record(
                &s,
                &tx,
                &row,
                "agent_started",
                json!({"conversation_id": created, "previous_conversation_id": Id::from(row.conversation_id)}),
                i64::from(scope.user.id),
            )
            .await?;
            tx.commit().await?;
            created
        }
    };

    // 2. One message at a time: a busy Agent is not queued behind.
    let work = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(conversation))
        .filter(turns::Column::Purpose.ne("introduction"));
    if work
        .clone()
        .filter(turns::Column::State.is_in(ACTIVE_TURNS))
        .count(&s.db)
        .await?
        > 0
    {
        return Err(conflict("collaboration.agent_busy"));
    }
    let sent = work.count(&s.db).await?;
    let first = sent == 0;
    // Same client id until the room has another turn, so a double click is one
    // message while a retry after each ended turn is a new one.
    crate::conversations::post_to_agent(
        &s,
        &scope,
        conversation,
        agent,
        prompt(&row, first, &note),
        format!("wi-{}-{sent}", row.id),
    )
    .await?;

    // 3. Sent: the item is being worked on (a review sent back is rework).
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut current = find(&tx, scope.workspace_id, id).await?;
    // Only while the item is still this Agent's, in this room: a reassignment
    // racing the send must not be moved on the old assignee's behalf.
    let still = (current.assignee_kind.as_str(), current.assignee_id)
        == (row.assignee_kind.as_str(), row.assignee_id)
        && current.conversation_id == i64::from(conversation);
    // Sending it back to the Agent answers a request for a person.
    if still && !current.attention.is_empty() {
        items::Entity::update_many()
            .col_expr(items::Column::Attention, Expr::value(""))
            .col_expr(items::Column::AttentionNote, Expr::value(""))
            .col_expr(items::Column::AttentionAt, Expr::value(0_i64))
            .col_expr(items::Column::AttentionAgentId, Expr::value(0_i64))
            .filter(items::Column::Id.eq(current.id))
            .exec(&tx)
            .await?;
        api::record(
            &s,
            &tx,
            &current,
            "attention",
            json!({"attention": "", "note": note, "agent_id": Id::from(0)}),
            i64::from(scope.user.id),
        )
        .await?;
        current.attention.clear();
        current.attention_note.clear();
        current.attention_at = 0;
        current.attention_agent_id = 0;
    }
    if still
        && matches!(
            Status::parse(&current.status),
            Status::Todo | Status::Review
        )
    {
        current = api::apply_transition(
            &s,
            &tx,
            &current,
            Status::InProgress,
            i64::from(scope.user.id),
        )
        .await?;
    }
    let value = view(&tx, scope.workspace_id, &current).await?;
    tx.commit().await?;
    let value = super::automation::settle(&s, Some(&row), &current, value).await;
    Ok(Json(value))
}

/// Adds the caller to the item's room so they can read, approve and answer.
pub async fn join(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.update")?;
    scope.require("conversations.read")?;
    let row = find(&s.db, scope.workspace_id, id).await?;
    let Some(c) = usable_conversation(&s, &row).await? else {
        return Err(conflict("collaboration.no_conversation"));
    };
    crate::conversations::join(&s, &scope, c.id.into()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Called after a room's turn has ended. Its time is logged on the item it
/// worked on, as the Agent's, whatever the outcome. Only a completed turn
/// moves an item (in progress → review); failures and stops show as blocked
/// while they are the latest turn. Items reassigned away no longer carry
/// this conversation.
pub(crate) async fn on_turn_finished(
    s: &AppState,
    conversation_id: Id,
    turn_id: i64,
    state: &str,
) -> Result<()> {
    if let Err(error) = super::worklog::log_turn(s, turn_id).await {
        tracing::warn!(turn = turn_id, %error, "the Agent's turn was not logged on its work item");
    }
    if state != "completed" {
        return Ok(());
    }
    let rows = items::Entity::find()
        .filter(items::Column::ConversationId.eq(conversation_id))
        .filter(items::Column::DeletedAt.eq(0))
        .all(&s.db)
        .await?;
    for row in rows {
        let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
        let current = find(&tx, row.workspace_id.into(), row.id.into()).await?;
        // Work handed to a person, or waiting for one, is not the Agent's to finish.
        if current.conversation_id != i64::from(conversation_id)
            || Status::parse(&current.status) != Status::InProgress
            || current.assignee_kind == "user"
            || !current.attention.is_empty()
        {
            continue;
        }
        let next = api::apply_transition(s, &tx, &current, Status::Review, 0).await?;
        api::record(
            s,
            &tx,
            &next,
            "agent_finished",
            json!({"conversation_id": conversation_id, "state": state}),
            0,
        )
        .await?;
        tx.commit().await?;
        super::automation::after_change(s, Some(&current), &next).await;
    }
    Ok(())
}

/// Statuses an Agent may set on the item it tracks. Accepting the work
/// (done) and closing it stay with people.
const TRACKED_STATUSES: [&str; 3] = ["todo", "in_progress", "review"];

/// `POST /conversations/{id}/work-items` from a running Agent: the work item
/// that stands for what it is doing in this conversation. Without `id` it
/// creates one (a task assigned to the Agent unless the body says otherwise,
/// in progress, linked to the conversation); with `id` it updates one linked
/// to this conversation - fields as in `PATCH /work-items/{id}`, plus
/// `status`. `attention: "human"` with `attention_note` asks a person to step
/// in. Only items of this conversation can be touched, so no approval is
/// asked; the turn owner's and the Agent's permissions still apply.
pub(crate) async fn track(
    s: &AppState,
    scope: Scope,
    conversation: Id,
    agent: Id,
    body: Value,
) -> Result<Value> {
    crate::platform_tools::as_agent(agent, track_inner(s, scope, conversation, agent, body)).await
}

async fn track_inner(
    s: &AppState,
    scope: Scope,
    conversation: Id,
    agent: Id,
    body: Value,
) -> Result<Value> {
    let Value::Object(mut fields) = body else {
        return Err(invalid());
    };
    let id = match fields.remove("id") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value::<Id>(v).map_err(|_| invalid())?),
    };
    let status = match fields.remove("status") {
        None | Some(Value::Null) => None,
        Some(Value::String(v)) if TRACKED_STATUSES.contains(&v.trim()) => {
            Some(Status::from_input(v.trim()).ok_or_else(invalid)?)
        }
        Some(_) => return Err(conflict("collaboration.agent_status")),
    };
    let created = id.is_none();
    let id = match id {
        Some(id) => {
            let row = find(&s.db, scope.workspace_id, id).await?;
            if row.origin_conversation_id != i64::from(conversation) {
                return Err(conflict("collaboration.not_tracked_here"));
            }
            if !fields.is_empty() {
                let body = serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?;
                api::update(
                    State(s.clone()),
                    scope.clone(),
                    Path((String::new(), id)),
                    Json(body),
                )
                .await?;
            }
            id
        }
        None => {
            fields
                .entry("kind")
                .or_insert_with(|| Value::String("task".into()));
            if !fields.contains_key("assignee_kind") && !fields.contains_key("assignee_id") {
                fields.insert("assignee_kind".into(), json!("agent"));
                fields.insert("assignee_id".into(), json!(agent));
            }
            let body = serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?;
            let (_, Json(created)) =
                api::create(State(s.clone()), scope.clone(), Json(body)).await?;
            let id: Id = serde_json::from_value(created["id"].clone()).map_err(|_| invalid())?;
            let tx = crate::variables::transaction(s, scope.workspace_id).await?;
            let row = find(&tx, scope.workspace_id, id).await?;
            // The Agent's own item works in this room; someone else's is
            // only traced back to it.
            let mut link = items::Entity::update_many().col_expr(
                items::Column::OriginConversationId,
                Expr::value(i64::from(conversation)),
            );
            if (row.assignee_kind.as_str(), row.assignee_id) == ("agent", i64::from(agent)) {
                link = link.col_expr(
                    items::Column::ConversationId,
                    Expr::value(i64::from(conversation)),
                );
            }
            link.filter(items::Column::Id.eq(row.id)).exec(&tx).await?;
            api::record(
                s,
                &tx,
                &row,
                "tracked",
                json!({"conversation_id": conversation, "agent_id": agent}),
                i64::from(scope.user.id),
            )
            .await?;
            tx.commit().await?;
            id
        }
    };
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let mut row = find(&tx, scope.workspace_id, id).await?;
    let before = row.clone();
    let from = Status::parse(&row.status);
    // New work starts in progress: the Agent is on it now.
    let to = status.unwrap_or(if created && from == Status::Todo {
        Status::InProgress
    } else {
        from
    });
    if to != from {
        scope.require("collaboration.update")?;
        // The kind's workflow (or the built-in flow) decides, as for people.
        let (to, stage) = super::schemes::resolve(&tx, &row, to.as_str()).await?;
        row = api::apply_move(s, &tx, &row, to, stage, i64::from(scope.user.id)).await?;
    }
    let value = view(&tx, scope.workspace_id, &row).await?;
    tx.commit().await?;
    Ok(super::automation::settle(s, Some(&before), &row, value).await)
}

/// What a conversation turn is told about work tracking: the rule, and the
/// items already standing for this conversation's work, so the Agent keeps
/// them current instead of opening duplicates.
pub(crate) async fn tracking_context(
    conn: &impl sea_orm::ConnectionTrait,
    workspace_id: Id,
    conversation: Id,
) -> Result<String> {
    use sea_orm::QueryOrder;
    let rows = items::Entity::find()
        .filter(items::Column::WorkspaceId.eq(workspace_id))
        .filter(items::Column::OriginConversationId.eq(conversation))
        .filter(items::Column::DeletedAt.eq(0))
        .order_by_desc(items::Column::Id)
        .limit(20)
        .all(conn)
        .await?;
    let mut out = format!(
        "<work_tracking source=\"platform\">
When the user asks for real work (not a quick question), track it as a work item: ferry_request POST /conversations/{conversation}/work-items (no approval; see ferry_discover conversation_actions). Keep it current as you go: status in_progress while working, review when finished for a person to accept. When a person must decide, approve or act, set attention to human with attention_note, and assign that person when you know who. One item per piece of work; update an existing one with its id.
"
    );
    if !rows.is_empty() {
        out.push_str(
            "Items of this conversation:
",
        );
        for r in &rows {
            let title: String = r
                .title
                .chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect();
            out.push_str(&format!(
                "- id {} #{} [{}] {}{}
",
                Id::from(r.id),
                r.number,
                r.status,
                title,
                if r.attention.is_empty() {
                    ""
                } else {
                    " (waiting for a person)"
                }
            ));
        }
    }
    out.push_str(
        "</work_tracking>

",
    );
    Ok(out)
}

/// The item standing for the work in a conversation: the latest unfinished
/// one tracked from, or worked in, that conversation.
pub(crate) async fn item_of(
    conn: &impl sea_orm::ConnectionTrait,
    workspace_id: i64,
    conversation: i64,
) -> Result<Option<items::Model>> {
    use sea_orm::{Condition, QueryOrder};
    Ok(items::Entity::find()
        .filter(items::Column::WorkspaceId.eq(workspace_id))
        .filter(items::Column::DeletedAt.eq(0))
        .filter(items::Column::Status.is_not_in(["done", "closed"]))
        .filter(
            Condition::any()
                .add(items::Column::OriginConversationId.eq(conversation))
                .add(items::Column::ConversationId.eq(conversation)),
        )
        .order_by_desc(items::Column::UpdatedAt)
        .order_by_desc(items::Column::Id)
        .one(conn)
        .await?)
}

/// A workflow or pipeline an Agent created (`run` none) or started in a
/// conversation goes onto the item standing for the work there: the latest
/// unfinished one tracked from, or worked in, that conversation.
pub(crate) async fn note_run(
    s: &AppState,
    workspace_id: i64,
    conversation: i64,
    kind: &str,
    resource: i64,
    run: Option<i64>,
) -> Result<()> {
    let Some(row) = item_of(&s.db, workspace_id, conversation).await? else {
        return Ok(());
    };
    let tx = crate::variables::transaction(s, workspace_id.into()).await?;
    api::record(
        s,
        &tx,
        &row,
        "run",
        json!({"kind": kind, "resource_id": Id::from(resource), "run_id": run.map(Id::from), "conversation_id": Id::from(conversation)}),
        0,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The workflows and pipelines recorded on an item, newest first, with
/// their names and the state of the run when one was started.
pub(crate) async fn runs_of(
    conn: &impl sea_orm::ConnectionTrait,
    workspace_id: Id,
    item: i64,
) -> Result<Vec<Value>> {
    use crate::entities::{
        pipeline_runs, pipelines, work_item_events as events, workflow_executions, workflows,
    };
    use sea_orm::QueryOrder;
    let mut out = Vec::new();
    for event in events::Entity::find()
        .filter(events::Column::WorkItemId.eq(item))
        .filter(events::Column::Action.eq("run"))
        .order_by_desc(events::Column::Id)
        .limit(20)
        .all(conn)
        .await?
    {
        let detail: Value = serde_json::from_str(&event.detail).unwrap_or_default();
        let Some(resource) = detail["resource_id"]
            .as_str()
            .and_then(|v| v.parse::<i64>().ok())
        else {
            continue;
        };
        let run = detail["run_id"]
            .as_str()
            .and_then(|v| v.parse::<i64>().ok());
        let pipeline = detail["kind"] == "pipeline";
        let name = if pipeline {
            pipelines::Entity::find_by_id(resource)
                .filter(pipelines::Column::WorkspaceId.eq(workspace_id))
                .one(conn)
                .await?
                .map(|p| p.name)
        } else {
            workflows::Entity::find_by_id(resource)
                .filter(workflows::Column::WorkspaceId.eq(workspace_id))
                .one(conn)
                .await?
                .map(|w| w.name)
        };
        let state = match run {
            None => None,
            Some(run) if pipeline => pipeline_runs::Entity::find_by_id(run)
                .filter(pipeline_runs::Column::WorkspaceId.eq(workspace_id))
                .one(conn)
                .await?
                .map(|r| r.state),
            Some(run) => workflow_executions::Entity::find_by_id(run)
                .filter(workflow_executions::Column::WorkspaceId.eq(workspace_id))
                .one(conn)
                .await?
                .map(|r| r.state),
        };
        out.push(json!({
            "kind": if pipeline { "pipeline" } else { "workflow" },
            "resource_id": Id::from(resource),
            "run_id": run.map(Id::from),
            "name": name,
            "deleted": name.is_none(),
            "state": state,
            "created_at": event.created_at,
        }));
    }
    Ok(out)
}
