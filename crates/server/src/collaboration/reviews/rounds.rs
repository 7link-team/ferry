//! Rounds of a review: one message sent to an Agent, and its reply to each comment.
use super::{
    anchor::Anchor,
    api::ReviewerScope,
    comments::conflict,
    entities::{
        result_review_comments as comments, result_review_revisions as revisions,
        result_review_round_items as items, result_review_rounds as rounds,
        result_reviews as reviews,
    },
    service::{self, Subject},
    snapshot,
};
use crate::{
    accounts::{resource_policy, workspace::Scope},
    collaboration::{api as work_items, automation, model::Status},
    conversations::review_delivery::{self as delivery, Blocked, Target},
    db,
    definitions::access,
    entities::{ai_agents, ai_conversations, ai_turns as turns, knowledge_docs, users},
    error::{ApiError, Json, Path, Result, internal_fault},
    i18n::{self, Message},
    snowflake::Id,
    state::{AppState, WakeKind},
    variables,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait,
    IntoActiveModel, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const MAX_COMMENTS: usize = 50;
const MAX_ROUNDS: u64 = 100;
const MAX_BYTES: usize = 48 * 1024;

/// A turn in one of these states still belongs to its round.
pub(super) fn active(turn_state: &str) -> bool {
    delivery::in_progress(turn_state)
}

pub(super) async fn newest(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
) -> Result<Option<rounds::Model>> {
    Ok(rounds::Entity::find()
        .filter(rounds::Column::WorkspaceId.eq(review.workspace_id))
        .filter(rounds::Column::ReviewId.eq(review.id))
        .order_by_desc(rounds::Column::Number)
        .one(conn)
        .await?)
}

async fn state_of(conn: &impl ConnectionTrait, round: &rounds::Model) -> Result<String> {
    let first = turns::Entity::find_by_id(round.turn_id).one(conn).await?;
    Ok(delivery::progress(conn, round, first).await?.state)
}

pub(super) async fn reply_turns(
    conn: &impl ConnectionTrait,
    round: &rounds::Model,
) -> Result<Vec<i64>> {
    let first = turns::Entity::find_by_id(round.turn_id).one(conn).await?;
    Ok(delivery::progress(conn, round, first).await?.turns)
}

/// The state of the newest round's turn, following its continuations; empty without one.
pub(super) async fn turn_state(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
) -> Result<String> {
    match newest(conn, review).await? {
        Some(round) => state_of(conn, &round).await,
        None => Ok(String::new()),
    }
}

/// Whether a comment was sent in a round that is still in progress. A round only starts when the
/// one before it is over, so only the newest can be.
pub(super) async fn holds(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    comment_id: i64,
) -> Result<bool> {
    let Some(round) = newest(conn, review).await? else {
        return Ok(false);
    };
    let carried = items::Entity::find()
        .filter(items::Column::RoundId.eq(round.id))
        .filter(items::Column::CommentId.eq(comment_id))
        .one(conn)
        .await?
        .is_some();
    Ok(carried && active(&state_of(conn, &round).await?))
}

/// Whether a comment was ever sent.
pub(super) async fn sent(conn: &impl ConnectionTrait, comment_id: i64) -> Result<bool> {
    Ok(items::Entity::find()
        .filter(items::Column::CommentId.eq(comment_id))
        .one(conn)
        .await?
        .is_some())
}

/// Every round with its items, oldest first, as the review page shows them.
pub(super) async fn views(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    hidden: &HashSet<i64>,
) -> Result<Vec<Value>> {
    let rows = rounds::Entity::find()
        .filter(rounds::Column::WorkspaceId.eq(review.workspace_id))
        .filter(rounds::Column::ReviewId.eq(review.id))
        .order_by_asc(rounds::Column::Number)
        .all(conn)
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut carried: HashMap<i64, Vec<Value>> = HashMap::new();
    for item in items::Entity::find()
        .filter(
            items::Column::RoundId.is_in(
                rows.iter()
                    .filter(|row| !hidden.contains(&row.revision_id))
                    .map(|row| row.id),
            ),
        )
        .order_by_asc(items::Column::Id)
        .all(conn)
        .await?
    {
        carried.entry(item.round_id).or_default().push(json!({
            "comment_id": Id::from(item.comment_id),
            "body": item.body,
            "outcome": item.outcome,
            "reply": item.reply,
            "replied_at": item.replied_at,
        }));
    }
    let mut first: HashMap<i64, turns::Model> = turns::Entity::find()
        .filter(turns::Column::Id.is_in(rows.iter().map(|row| row.turn_id)))
        .all(conn)
        .await?
        .into_iter()
        .map(|turn| (turn.id, turn))
        .collect();
    let conversations: HashSet<i64> = ai_conversations::Entity::find()
        .select_only()
        .column(ai_conversations::Column::Id)
        .filter(ai_conversations::Column::Id.is_in(rows.iter().map(|row| row.conversation_id)))
        .into_tuple::<i64>()
        .all(conn)
        .await?
        .into_iter()
        .collect();
    let agents: HashMap<i64, String> = ai_agents::Entity::find()
        .select_only()
        .columns([ai_agents::Column::Id, ai_agents::Column::Name])
        .filter(ai_agents::Column::WorkspaceId.eq(review.workspace_id))
        .filter(ai_agents::Column::Id.is_in(rows.iter().map(|row| row.agent_id)))
        .into_tuple::<(i64, String)>()
        .all(conn)
        .await?
        .into_iter()
        .collect();
    let people = names(conn, rows.iter().map(|row| row.created_by)).await?;
    let mut views = Vec::with_capacity(rows.len());
    for row in rows {
        let progress = delivery::progress(conn, &row, first.remove(&row.turn_id)).await?;
        views.push(json!({
            "id": Id::from(row.id),
            "number": row.number,
            "revision_id": Id::from(row.revision_id),
            "conversation_id": Id::from(row.conversation_id),
            "conversation_deleted": !conversations.contains(&row.conversation_id),
            "chat_agent_id": Id::from(row.chat_agent_id),
            "agent_id": Id::from(row.agent_id),
            "agent_name": agents.get(&row.agent_id),
            "message_id": Id::from(row.message_id),
            "turn_id": Id::from(row.turn_id),
            "turn_state": progress.state,
            "created_at": row.created_at,
            "created_by": Id::from(row.created_by),
            "created_by_name": people.get(&row.created_by),
            "items": carried.remove(&row.id).unwrap_or_default(),
        }));
    }
    Ok(views)
}

pub(super) async fn names(
    conn: &impl ConnectionTrait,
    ids: impl Iterator<Item = i64>,
) -> Result<HashMap<i64, String>> {
    Ok(users::Entity::find()
        .select_only()
        .columns([users::Column::Id, users::Column::Name])
        .filter(users::Column::Id.is_in(ids.collect::<HashSet<_>>()))
        .into_tuple::<(i64, String)>()
        .all(conn)
        .await?
        .into_iter()
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewRound {
    version: i64,
    comment_ids: Vec<Id>,
    conversation_id: Id,
    chat_agent_id: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SendRound {
    request_id: String,
    version: i64,
    comment_ids: Vec<Id>,
    conversation_id: Id,
    chat_agent_id: Id,
}

fn invalid(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::BAD_REQUEST, Message::new(key))
}

fn chosen_ids(ids: &[Id]) -> Result<HashSet<i64>> {
    let chosen: HashSet<i64> = ids.iter().map(|id| i64::from(*id)).collect();
    if !(1..=MAX_COMMENTS).contains(&ids.len()) || chosen.len() != ids.len() {
        return Err(invalid("resultReview.selectionInvalid"));
    }
    Ok(chosen)
}

/// Everything a round would write, and every reason not to.
struct Prepared {
    revision: revisions::Model,
    comments: Vec<comments::Model>,
    target: Target,
    message: String,
    blocked: Vec<Blocked>,
}

async fn prepare(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    review: &reviews::Model,
    subject: &Subject,
    wanted: &PreviewRound,
    round_id: Id,
    resources: &ferry_protocol::resources::ResourcePolicy,
) -> Result<Prepared> {
    service::writable(scope, &review.subject_kind)?;
    let chosen = chosen_ids(&wanted.comment_ids)?;
    if review.version != wanted.version {
        return Err(conflict());
    }
    if review.subject_kind == service::CHAT_FILE
        && review.conversation_id != i64::from(wanted.conversation_id)
    {
        return Err(Blocked::new("file_conversation", "resultReview.fileConversation").error);
    }
    if let Subject::Worktree(tree) = subject {
        if review.conversation_id != i64::from(wanted.conversation_id)
            || tree.chat_agent_id != i64::from(wanted.chat_agent_id)
        {
            return Err(Blocked::new("worktree_target", "resultReview.worktreeTarget").error);
        }
    }
    let (target, mut blocked) =
        delivery::target(conn, scope, wanted.conversation_id, wanted.chat_agent_id).await?;
    if let (Subject::Document(doc), Some(agent)) = (subject, &target.authority) {
        // The Agent reads and saves the document as the person it works for.
        let reads = snapshot::document(conn, agent, doc.id.into()).await;
        match reads {
            Err(error) if error.0.is_server_error() => return Err(error),
            Ok(_) if agent.require("collaboration.update").is_ok() => {}
            _ => blocked.push(Blocked::new("no_access", "resultReview.agentNoAccess")),
        }
    }
    if matches!(subject, Subject::File(_)) {
        blocked.extend(target.file_blocks());
        if target
            .authority
            .as_ref()
            .is_some_and(|agent| agent.require("conversations.read").is_err())
        {
            blocked.push(Blocked::new("no_access", "resultReview.agentFileNoAccess"));
        }
    }
    let comments = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(review.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .filter(comments::Column::Id.is_in(chosen.iter().copied()))
        .order_by_asc(comments::Column::Number)
        .all(conn)
        .await?;
    if comments.len() != chosen.len() {
        return Err(ApiError::missing());
    }
    if review.state != "open" {
        blocked.push(Blocked::new("closed", "resultReview.reviewClosed"));
    }
    if active(&turn_state(conn, review).await?) {
        blocked.push(Blocked::new("round_active", "resultReview.roundActive"));
    }
    // A sent comment that got no reply is sent again as it is; a reply needs a new comment text.
    if comments
        .iter()
        .any(|comment| !["open", "sent"].contains(&comment.state.as_str()))
    {
        blocked.push(Blocked::new("comments", "resultReview.commentNotSendable"));
    }
    if rounds::Entity::find()
        .filter(rounds::Column::WorkspaceId.eq(review.workspace_id))
        .filter(rounds::Column::ReviewId.eq(review.id))
        .count(conn)
        .await?
        >= MAX_ROUNDS
    {
        blocked.push(Blocked::new("round_limit", "resultReview.roundLimit"));
    }
    let revision = service::newest_revision(conn, review).await?;
    let message = if service::hidden(conn, review, &revision).await? {
        blocked.push(Blocked::new("file_withdrawn", "resultReview.fileWithdrawn"));
        String::new()
    } else {
        let mut hidden = HashSet::new();
        if matches!(subject, Subject::File(_)) {
            let ids: HashSet<_> = comments
                .iter()
                .flat_map(|row| [row.anchor_revision_id, row.position_revision_id])
                .collect();
            let revisions = revisions::Entity::find()
                .filter(revisions::Column::ReviewId.eq(review.id))
                .filter(revisions::Column::Id.is_in(ids))
                .all(conn)
                .await?;
            hidden = service::hidden_revisions(conn, review, &revisions).await?;
        }
        target.public_text(&render(
            subject,
            &revision,
            &comments,
            wanted.conversation_id,
            round_id,
            &hidden,
        )?)?
    };
    if message.len() > MAX_BYTES {
        blocked.push(Blocked::new("too_long", "resultReview.messageTooLong"));
    } else if !target.fits(&message, resources) {
        blocked.push(Blocked::new(
            "too_long",
            "conversations.messageTooLongWithInstructions",
        ));
    }
    Ok(Prepared {
        revision,
        comments,
        target,
        message,
        blocked,
    })
}

/// The whole message, in the sender's language. Quoted text is data: it stays inside a fence that
/// nothing in it can close.
fn render(
    subject: &Subject,
    revision: &revisions::Model,
    comments: &[comments::Model],
    conversation: Id,
    round: Id,
    hidden: &HashSet<i64>,
) -> Result<String> {
    let locale = i18n::current_locale();
    let text = |message: Message| i18n::render(locale, &message);
    let title: String = subject
        .title()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut out = text(
        Message::new("resultReview.message.intro")
            .with("title", title.trim())
            .with("revision", revision.number.to_string())
            .with("round", round.to_string()),
    );
    out.push('\n');
    out.push_str(&text(match subject {
        Subject::Document(doc) => Message::new("resultReview.message.document")
            .with("document", Id::from(doc.id).to_string()),
        Subject::File(_) => Message::new("resultReview.message.file")
            .with("conversation", conversation.to_string())
            .with("file", Id::from(revision.source_id).to_string())
            .with("name", title.trim()),
        Subject::Worktree(_) => Message::new("resultReview.message.worktree"),
    }));
    for comment in comments {
        if comment.anchor_kind == "review" {
            out.push_str("\n\n### ");
            out.push_str(&text(
                Message::new("resultReview.message.general")
                    .with("number", comment.number.to_string()),
            ));
            out.push('\n');
            out.push_str(&comment.body);
            continue;
        }
        let original: Anchor = serde_json::from_str(&comment.anchor_json)
            .map_err(|_| internal_fault("invalid result review line anchor"))?;
        let lost =
            comment.position_state == "lost" || hidden.contains(&comment.position_revision_id);
        let position: Option<Anchor> = (!lost)
            .then(|| serde_json::from_str(&comment.position_json))
            .transpose()
            .map_err(|_| internal_fault("invalid result review position"))?;
        let heading = match &position {
            None => Message::new("resultReview.message.lost"),
            Some(at) if at.start == at.end => {
                Message::new("resultReview.message.line").with("start", at.start.to_string())
            }
            Some(at) => Message::new("resultReview.message.lines")
                .with("start", at.start.to_string())
                .with("end", at.end.to_string()),
        };
        out.push_str("\n\n### ");
        out.push_str(&text(heading.with("number", comment.number.to_string())));
        if matches!(subject, Subject::Worktree(_)) {
            let at = position.as_ref().unwrap_or(&original);
            out.push_str(" · ");
            out.push_str(&text(
                Message::new("resultReview.message.patchLocation")
                    .with("path", at.path.clone())
                    .with(
                        "side",
                        text(Message::new(match at.side {
                            super::anchor::Side::Old => "resultReview.message.oldSide",
                            super::anchor::Side::New => "resultReview.message.newSide",
                        })),
                    )
                    .with("start", at.start.to_string())
                    .with("end", at.end.to_string()),
            ));
        }
        // Where the text changed, both what the person commented on and what stands there now.
        out.push('\n');
        match position {
            Some(at) if comment.position_state != "changed" => out.push_str(&fenced(&at.quote)),
            position => {
                if !hidden.contains(&comment.anchor_revision_id) {
                    out.push_str(&fenced(&original.quote));
                }
                if let Some(at) = position {
                    out.push_str(&text(Message::new("resultReview.message.changed")));
                    out.push('\n');
                    out.push_str(&fenced(&at.quote));
                }
            }
        }
        out.push_str(&text(Message::new("resultReview.message.comment")));
        out.push('\n');
        out.push_str(&comment.body);
    }
    out.push_str("\n\n---\n");
    out.push_str(&text(
        Message::new("resultReview.message.reply").with("conversation", conversation.to_string()),
    ));
    let numbers: Vec<Value> = comments
        .iter()
        .take(1)
        .map(|comment| json!({"comment": comment.number, "outcome": "fixed", "note": "…"}))
        .collect();
    out.push('\n');
    out.push_str(&fenced(
        &json!({"round_id": round, "replies": numbers}).to_string(),
    ));
    Ok(out.trim_end().to_owned())
}

fn fenced(text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}\n{text}\n{fence}\n")
}

/// Whether some reader of a group may not open the document the message quotes.
async fn restricted(conn: &impl ConnectionTrait, doc: &knowledge_docs::Model) -> Result<bool> {
    let (mut access, mut parent) = (doc.access.clone(), doc.parent_id);
    let mut seen = HashSet::from([doc.id]);
    loop {
        if access == "members" {
            return Ok(true);
        }
        if parent == 0 || !seen.insert(parent) {
            return Ok(false);
        }
        let above = knowledge_docs::Entity::find_by_id(parent)
            .filter(knowledge_docs::Column::WorkspaceId.eq(doc.workspace_id))
            .filter(knowledge_docs::Column::DeletedAt.eq(0))
            .one(conn)
            .await?;
        let Some(above) = above else {
            return Ok(false);
        };
        (access, parent) = (above.access, above.parent_id);
    }
}

pub(super) async fn preview(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<PreviewRound>,
) -> Result<Json<Value>> {
    let resources = resource_policy::load(&s.db).await?;
    // The real round gets another ID; every ID has the same length in the message.
    let round_id = s.next_id()?;
    let tx = access::snapshot(&s.db).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let (review, doc) = service::subject_review(&tx, &scope, id).await?;
    let prepared = prepare(&tx, &scope, &review, &doc, &body, round_id, &resources).await?;
    let mut notices = vec!["visible"];
    if prepared.target.group
        && let Subject::Document(doc) = &doc
        && restricted(&tx, doc).await?
    {
        notices.push("restricted");
    }
    tx.commit().await?;
    let locale = i18n::current_locale();
    Ok(Json(json!({
        "bytes": prepared.message.len(),
        "message": prepared.message,
        "notices": notices,
        "blocked": prepared.blocked.iter().map(|reason| json!({
            "code": reason.code, "message": reason.error.render(locale),
        })).collect::<Vec<_>>(),
    })))
}

pub(super) async fn send(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<SendRound>,
) -> Result<(StatusCode, Json<Value>)> {
    let round_id = s.next_id()?;
    send_as(&s, &scope, id, body, round_id).await
}

async fn send_as(
    s: &AppState,
    scope: &Scope,
    id: Id,
    body: SendRound,
    round_id: Id,
) -> Result<(StatusCode, Json<Value>)> {
    let SendRound {
        request_id,
        version,
        comment_ids,
        conversation_id,
        chat_agent_id,
    } = body;
    if request_id.is_empty()
        || request_id.trim() != request_id
        || request_id.chars().count() > 36
        || request_id.chars().any(char::is_control)
    {
        return Err(invalid("resultReview.selectionInvalid"));
    }
    let wanted = PreviewRound {
        version,
        comment_ids,
        conversation_id,
        chat_agent_id,
    };
    let resources = resource_policy::load(&s.db).await?;

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, scope).await?;
    let (review, doc) = service::subject_review(&tx, &scope, id).await?;
    service::writable(&scope, &review.subject_kind)?;
    if let Some(round) = replay(&tx, &scope, &review, &request_id, &wanted).await? {
        return Ok((StatusCode::OK, Json(view(&tx, &review, &round).await?)));
    }
    let prepared = prepare(&tx, &scope, &review, &doc, &wanted, round_id, &resources).await?;
    if let Some(reason) = prepared.blocked.into_iter().next() {
        return Err(reason.error);
    }
    let (message_id, turn_id) = delivery::deliver(
        s,
        &tx,
        &scope,
        &prepared.target,
        prepared.message,
        format!("result-review-{round_id}"),
        &resources,
    )
    .await?;

    let now = db::now();
    let actor = i64::from(scope.user.id);
    let number = newest(&tx, &review)
        .await?
        .map_or(1, |round| round.number + 1);
    let round = rounds::Model {
        id: round_id.into(),
        workspace_id: review.workspace_id,
        review_id: review.id,
        number,
        request_id,
        revision_id: prepared.revision.id,
        conversation_id: conversation_id.into(),
        chat_agent_id: chat_agent_id.into(),
        agent_id: prepared.target.agent_id,
        message_id: message_id.into(),
        turn_id: turn_id.into(),
        created_at: now,
        created_by: actor,
    };
    rounds::Entity::insert(round.clone().into_active_model())
        .exec(&tx)
        .await?;
    let count = prepared.comments.len();
    for comment in prepared.comments {
        let body = prepared.target.public_text(&comment.body)?;
        items::Entity::insert(
            items::Model {
                id: s.next_id()?.into(),
                workspace_id: review.workspace_id,
                round_id: round.id,
                comment_id: comment.id,
                body: body.clone(),
                outcome: String::new(),
                reply: String::new(),
                replied_at: 0,
                replied_by: 0,
            }
            .into_active_model(),
        )
        .exec(&tx)
        .await?;
        let version = comment.version + 1;
        let mut changed = comment.into_active_model();
        changed.body = Set(body);
        changed.state = Set("sent".into());
        changed.version = Set(version);
        changed.updated_at = Set(now);
        changed.updated_by = Set(actor);
        changed.update(&tx).await?;
    }
    let moved = return_to_agent(
        s,
        &tx,
        &review,
        &round,
        prepared.revision.number,
        count,
        actor,
    )
    .await?;
    let details = json!({
        "round_id": round_id, "conversation_id": conversation_id, "turn_id": turn_id, "comments": count,
    });
    service::touch(&tx, review.clone(), actor, now).await?;
    crate::hosts::activity_in(s, &tx, &scope, "send", "result-reviews", &id, details).await?;
    let sent = view(&tx, &review, &round).await?;
    tx.commit().await?;
    s.wake_conversation(conversation_id.into(), WakeKind::State)
        .await;
    if let Some((before, after)) = moved {
        automation::settle(s, Some(&before), &after, Value::Null).await;
    }
    Ok((StatusCode::CREATED, Json(sent)))
}

/// The round an earlier request with the same ID sent. Its answer may have been lost, so this
/// comes before the version check.
async fn replay(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    review: &reviews::Model,
    request_id: &str,
    wanted: &PreviewRound,
) -> Result<Option<rounds::Model>> {
    let round = rounds::Entity::find()
        .filter(rounds::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(rounds::Column::CreatedBy.eq(scope.user.id))
        .filter(rounds::Column::RequestId.eq(request_id))
        .one(conn)
        .await?;
    let Some(round) = round else {
        return Ok(None);
    };
    let carried: HashSet<i64> = items::Entity::find()
        .select_only()
        .column(items::Column::CommentId)
        .filter(items::Column::RoundId.eq(round.id))
        .into_tuple::<i64>()
        .all(conn)
        .await?
        .into_iter()
        .collect();
    if round.request_id != request_id
        || round.review_id != review.id
        || round.conversation_id != i64::from(wanted.conversation_id)
        || round.chat_agent_id != i64::from(wanted.chat_agent_id)
        || carried != chosen_ids(&wanted.comment_ids)?
    {
        return Err(conflict());
    }
    Ok(Some(round))
}

async fn view(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    round: &rounds::Model,
) -> Result<Value> {
    let id = json!(Id::from(round.id));
    let mut hidden = HashSet::new();
    if review.subject_kind == service::CHAT_FILE {
        let revision = service::revision_by_id(conn, review, round.revision_id).await?;
        if service::hidden(conn, review, &revision).await? {
            hidden.insert(revision.id);
        }
    }
    views(conn, review, &hidden)
        .await?
        .into_iter()
        .find(|view| view["id"] == id)
        .ok_or_else(|| internal_fault("result review round disappeared"))
}

type Moved = (
    crate::entities::work_items::Model,
    crate::entities::work_items::Model,
);

/// Sending comments puts the linked work item back in progress, but only where the end of the
/// Agent's turn will return it to review.
async fn return_to_agent(
    s: &AppState,
    tx: &DatabaseTransaction,
    review: &reviews::Model,
    round: &rounds::Model,
    revision: i32,
    comments: usize,
    actor: i64,
) -> Result<Option<Moved>> {
    let Some(item) = service::linked_item(tx, review).await? else {
        return Ok(None);
    };
    work_items::record(
        s,
        tx,
        &item,
        "review_sent",
        json!({
            "review_id": Id::from(review.id), "round_id": Id::from(round.id),
            "conversation_id": Id::from(round.conversation_id), "round": round.number,
            "revision": revision, "comments": comments,
        }),
        actor,
    )
    .await?;
    if Status::parse(&item.status) != Status::Review
        || item.conversation_id != round.conversation_id
        || item.assignee_kind == "user"
        || !item.attention.is_empty()
    {
        return Ok(None);
    }
    let next = work_items::apply_transition(s, tx, &item, Status::InProgress, actor).await?;
    Ok(Some((item, next)))
}

/// The conversation tests drive rounds through these, as the page would.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::{
        collaboration::{knowledge, tests::id_of},
        error::Query,
    };

    fn parse<T: serde::de::DeserializeOwned>(body: Value) -> T {
        serde_json::from_value(body).unwrap()
    }

    /// A document under review with one comment on each of `lines`.
    pub(crate) async fn review(
        s: &AppState,
        scope: &Scope,
        text: &str,
        lines: &[(u32, &str)],
        item: Option<Id>,
    ) -> (Id, Id, Vec<Id>) {
        let (_, Json(doc)) = knowledge::create(
            State(s.clone()),
            scope.clone(),
            Json(parse(json!({"title": "Release notes", "body": text}))),
        )
        .await
        .unwrap();
        let doc = id_of(&doc);
        let (review, _) = service::create(s, scope, doc, item).await.unwrap();
        let id = Id::from(review.id);
        let revision = service::newest_revision(&s.db, &review).await.unwrap().id;
        let mut comments = Vec::new();
        for (index, (line, body)) in lines.iter().enumerate() {
            let (_, Json(added)) = super::super::api::add_comment(
                State(s.clone()),
                ReviewerScope(scope.clone()),
                Path((scope.workspace_id, id)),
                Json(parse(json!({
                    "client_key": format!("c{index}"), "revision_id": Id::from(revision), "body": body,
                    "anchor": {"path": "", "side": "new", "start": line, "end": line},
                }))),
            )
            .await
            .unwrap();
            comments.push(id_of(&added));
        }
        (doc, id, comments)
    }

    pub(crate) async fn view(
        s: &AppState,
        scope: &Scope,
        id: Id,
        known: Option<i64>,
    ) -> Result<Value> {
        super::super::api::get(
            State(s.clone()),
            ReviewerScope(scope.clone()),
            Path((scope.workspace_id, id)),
            Query(parse(json!({"known_version": known}))),
        )
        .await
        .map(|Json(view)| view)
    }

    pub(crate) async fn preview(s: &AppState, scope: &Scope, id: Id, body: Value) -> Result<Value> {
        super::preview(
            State(s.clone()),
            ReviewerScope(scope.clone()),
            Path((scope.workspace_id, id)),
            Json(parse(body)),
        )
        .await
        .map(|Json(view)| view)
    }

    pub(crate) async fn send(
        s: &AppState,
        scope: &Scope,
        id: Id,
        body: Value,
    ) -> Result<(StatusCode, Value)> {
        super::send(
            State(s.clone()),
            ReviewerScope(scope.clone()),
            Path((scope.workspace_id, id)),
            Json(parse(body)),
        )
        .await
        .map(|(status, Json(round))| (status, round))
    }

    pub(crate) async fn send_as(
        s: &AppState,
        scope: &Scope,
        id: Id,
        body: Value,
        round: Id,
    ) -> Result<StatusCode> {
        super::send_as(s, scope, id, parse(body), round)
            .await
            .map(|(status, _)| status)
    }

    /// Whether the request of a page is let in at all.
    pub(crate) async fn admitted(
        s: &AppState,
        mut parts: axum::http::request::Parts,
    ) -> StatusCode {
        use axum::extract::FromRequestParts;
        ReviewerScope::from_request_parts(&mut parts, s)
            .await
            .map_or_else(|error| error.0, |_| StatusCode::OK)
    }
}
