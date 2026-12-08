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
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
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

/// Called after a room's turn has ended. Only a completed turn moves an item
/// (in progress → review); failures and stops show as blocked while they are
/// the latest turn. Items reassigned away no longer carry this conversation.
pub(crate) async fn on_turn_finished(s: &AppState, conversation_id: Id, state: &str) -> Result<()> {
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
        if current.conversation_id != i64::from(conversation_id)
            || Status::parse(&current.status) != Status::InProgress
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
    }
    Ok(())
}
