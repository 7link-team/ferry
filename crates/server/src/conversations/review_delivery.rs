//! What a review of a result needs from conversations: whether an Agent can take a round, its
//! message inside the review's transaction, the turns that belong to it, and the Agent's reply.
use super::*;
use crate::collaboration::reviews::entities::{
    result_review_comments as comments, result_review_round_items as round_items,
    result_review_rounds as rounds, result_reviews as reviews,
};
use crate::entities::{
    ai_chat_agents as agents, ai_chat_turns as links, ai_chat_worktrees as trees,
};
use ferry_protocol::resources::ResourcePolicy;
use sea_orm::{DatabaseTransaction, Set};
use std::time::{Duration, Instant};

const MAX_NOTE: usize = 2_000;
/// `questions.rs` records where an answer went only after sending it.
const RECEIPT_WAIT: Duration = Duration::from_secs(2);

/// Why a round cannot be sent now. The page shows the message; `no_role` it words itself.
pub(crate) struct Blocked {
    pub(crate) code: &'static str,
    pub(crate) error: ApiError,
}

impl Blocked {
    pub(crate) fn new(code: &'static str, key: &'static str) -> Self {
        Self {
            code,
            error: error(StatusCode::CONFLICT, key),
        }
    }
}

/// A refusal is a reason to show; a fault of the server is not.
fn refusal<T>(result: Result<T>) -> Result<std::result::Result<T, ApiError>> {
    match result {
        Err(error) if error.0.is_server_error() => Err(error),
        other => Ok(other),
    }
}

pub(crate) struct Target {
    conversation: Id,
    room_agent: i64,
    pub(crate) agent_id: i64,
    pub(crate) group: bool,
    /// A private conversation left interrupted by its last turn is recovered with the send.
    recover: bool,
    system_prompt: String,
    /// What the Agent may do for the person its turn runs as.
    pub(crate) authority: Option<Scope>,
    file_runtime: bool,
    fixed_directory: bool,
    trees: Vec<trees::Model>,
}

async fn queued_message_goes_first(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
) -> Result<bool> {
    queue::blocks_send(conn, c).await
}

/// Reads the conversation and Agent a round would go to, with every reason against it. Without
/// access to the conversation it is "not found".
pub(crate) async fn target(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    conversation: Id,
    chat_agent: Id,
) -> Result<(Target, Vec<Blocked>)> {
    for permission in ["conversations.run", "conversations.read"] {
        scope.require(permission).map_err(|_| ApiError::missing())?;
    }
    let c = find(conn, scope, conversation).await?;
    let group = groups::is_group(conn, conversation).await?;
    if group == (i64::from(chat_agent) == 0) {
        return Err(ApiError::missing());
    }
    let mut blocked = Vec::new();
    let mut recover = false;
    let (agent_id, config, sponsor) = if group {
        let row = agents::Entity::find_by_id(chat_agent)
            .filter(agents::Column::ConversationId.eq(conversation))
            .filter(agents::Column::WorkspaceId.eq(scope.workspace_id))
            .one(conn)
            .await?
            .ok_or_else(ApiError::missing)?;
        if row.state == "removed" {
            blocked.push(Blocked::new(
                "agent_removed",
                "resultReview.agentUnavailable",
            ));
        } else if row.state != "active" {
            blocked.push(Blocked::new(
                "agent_interrupted",
                "conversations.interrupted",
            ));
        }
        (row.agent_id, row.config, Id::from(row.added_by))
    } else {
        (c.agent_id, c.config.clone(), scope.user.id)
    };
    match c.state.as_str() {
        "active" => {}
        "interrupted" if !group => {
            recover = c.owner_id == i64::from(scope.user.id)
                && scope.require("conversations.update").is_ok();
            if !recover {
                blocked.push(Blocked::new("recover_first", "resultReview.recoverFirst"));
            }
        }
        _ => blocked.push(Blocked::new("archived", "conversations.archived")),
    }
    if !group
        && (has_active(conn, conversation).await? || queued_message_goes_first(conn, &c).await?)
    {
        blocked.push(Blocked::new("busy", "conversations.busy"));
    }
    if blocked.is_empty() {
        // A worktree that is being created, moved or removed refuses the turn.
        let admitted = if recover {
            Box::pin(admission::change(conn, c.id)).await
        } else {
            Box::pin(admission::enqueue(conn, c.id, chat_agent.into()))
                .await
                .map(|_| ())
        };
        if let Err(error) = refusal(admitted)? {
            blocked.push(Blocked {
                code: "worktree",
                error,
            });
        }
    }

    let mut authority = None;
    if !blocked.iter().any(|reason| reason.code == "agent_removed") {
        match refusal(sponsored(conn, scope, sponsor, conversation, agent_id.into()).await)? {
            Err(error) if error.0 == StatusCode::CONFLICT => blocked.push(Blocked {
                code: "agent_disabled",
                error,
            }),
            Err(_) => blocked.push(Blocked::new(
                "agent_unavailable",
                "resultReview.agentUnavailable",
            )),
            // Without a platform role neither the replies nor a saved document get through.
            Ok((sponsor, agent)) => {
                match refusal(crate::platform_tools::intersect_agent(conn, sponsor, &agent).await)?
                {
                    Ok(scope) => authority = Some(scope),
                    Err(_) => blocked.push(Blocked::new("no_role", "resultReview.noRole")),
                }
            }
        }
    }
    let config: Configuration = serde_json::from_str(&config).map_err(|_| invalid())?;
    let trees = worktrees_of(conn, c.id).await?;
    let fixed_directory = config.directory_pinned(c.id, agent_id) || !trees.is_empty();
    let file_runtime = config
        .runtime
        .cli()
        .is_ok_and(crate::workflows::agent_files::runtime_supported);
    Ok((
        Target {
            conversation,
            room_agent: chat_agent.into(),
            agent_id,
            group,
            recover,
            system_prompt: config.system_prompt,
            authority,
            file_runtime,
            fixed_directory,
            trees,
        },
        blocked,
    ))
}

/// The person the Agent works for, checked as when its turn starts.
async fn sponsored(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    sponsor: Id,
    conversation: Id,
    agent: Id,
) -> Result<(Scope, ai_agents::Model)> {
    let sponsor = Scope::for_actor_in(conn, scope.workspace_id, sponsor).await?;
    sponsor.require("conversations.run")?;
    find(conn, &sponsor, conversation).await?;
    let agent = available(conn, &sponsor, agent).await?;
    Ok((sponsor, agent))
}

async fn worktrees_of(conn: &impl ConnectionTrait, room: i64) -> Result<Vec<trees::Model>> {
    Ok(trees::Entity::find()
        .filter(trees::Column::ConversationId.eq(room))
        .all(conn)
        .await?)
}

/// Members of a conversation with worktrees never see where those are on the host.
fn public_text(trees: &[trees::Model], row: Option<&turns::Model>, text: &str) -> Result<String> {
    trees.iter().try_fold(text.to_owned(), |text, tree| {
        worktrees::public_text(tree, row, &text)
    })
}

pub(crate) async fn public_comment(
    conn: &impl ConnectionTrait,
    room: i64,
    text: &str,
) -> Result<String> {
    if room == 0 {
        return Ok(text.to_owned());
    }
    public_text(&worktrees_of(conn, room).await?, None, text)
}

impl Target {
    pub(crate) fn file_blocks(&self) -> impl Iterator<Item = Blocked> {
        [
            (!self.file_runtime).then(|| Blocked::new("file_runtime", "resultReview.fileRuntime")),
            self.fixed_directory
                .then(|| Blocked::new("fixed_directory", "resultReview.fileFixedDirectory")),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn public_text(&self, text: &str) -> Result<String> {
        public_text(&self.trees, None, text)
    }

    /// Whether the message still fits together with the Agent's own instructions.
    pub(crate) fn fits(&self, prompt: &str, resources: &ResourcePolicy) -> bool {
        let bytes = self.system_prompt.len() + prompt.len();
        ferry_protocol::resources::allows(resources.agent_prompt_bytes, bytes)
            && (!self.group || bytes <= 63 * 1024)
    }
}

/// Posts the round's message in the caller's transaction. The caller has no blocking reason left,
/// and wakes the conversation after its commit.
pub(crate) async fn deliver(
    s: &AppState,
    tx: &DatabaseTransaction,
    scope: &Scope,
    target: &Target,
    prompt: String,
    client_id: String,
    resources: &ResourcePolicy,
) -> Result<(Id, Id)> {
    check_message(&prompt, &client_id, &[])?;
    check_message_resources(&prompt, &[], resources)?;
    let id = target.conversation;
    if !target.group && queued_message_goes_first(tx, &find(tx, scope, id).await?).await? {
        return Err(error(StatusCode::CONFLICT, "conversations.busy"));
    }
    if target.recover {
        Box::pin(recover_in(tx, scope, id)).await?;
        crate::hosts::activity_in(
            s,
            tx,
            scope,
            "update",
            "conversations",
            &id,
            json!({"state":"active"}),
        )
        .await?;
    }
    let sent = if target.group {
        // The room row, not the Agent: two members may each have brought the same one.
        let body = serde_json::from_value(json!({
            "prompt": prompt, "client_id": client_id, "agents": [Id::from(target.room_agent)],
        }))
        .map_err(|_| invalid())?;
        Box::pin(groups::send_in(s, tx, scope, id, body, None)).await?
    } else {
        queue::lift_stopped(tx, id.into()).await?;
        let body = Send {
            draft_version: None,
            prompt,
            client_id,
            attachments: vec![],
            reply_to: None,
        };
        Box::pin(send_in(s, tx, scope, id, body, resources)).await?
    };
    match sent.turns.as_slice() {
        [turn] if sent.created => Ok((sent.message, *turn)),
        // Someone else used this round's client ID first.
        _ => Err(conflict()),
    }
}

pub(crate) fn in_progress(state: &str) -> bool {
    active(state) || matches!(state, "waiting" | "held")
}

/// A round's turn and those that continue it after the Agent's questions were answered.
pub(crate) struct Progress {
    pub(crate) state: String,
    pub(crate) turns: Vec<i64>,
    /// An answer was given, but not yet which turn it started.
    unrecorded: bool,
}

/// `first` is the round's own turn; without it the round is over.
pub(crate) async fn progress(
    conn: &impl ConnectionTrait,
    round: &rounds::Model,
    first: Option<turns::Model>,
) -> Result<Progress> {
    let mut found = Progress {
        state: String::new(),
        turns: Vec::new(),
        unrecorded: false,
    };
    let (mut open, mut running, mut newest) = (false, None, 0);
    let mut next: Vec<turns::Model> = first.into_iter().collect();
    while let Some(turn) = next.pop() {
        if turn.conversation_id != round.conversation_id || found.turns.contains(&turn.id) {
            continue;
        }
        found.turns.push(turn.id);
        let decisions: HashMap<String, Value> =
            serde_json::from_str(&turn.decisions).unwrap_or_default();
        for (request, item) in decisions
            .iter()
            .filter(|(_, item)| item["tool"] == "ferry_ask_user")
        {
            if let Ok(receipt) = serde_json::from_value::<Id>(item["receipt"]["id"].clone()) {
                next.extend(continuation(conn, round, receipt.into()).await?);
            } else if let Some(receipt) = unrecorded(conn, &turn, request, item).await? {
                next.extend(continuation(conn, round, receipt).await?);
            } else if item["resolved"].is_null() || item["resolved"] == "paused" {
                open = true;
                found.unrecorded |= item["resolved"].is_null() && !item["response"].is_null();
            }
        }
        if in_progress(&turn.state) {
            running = Some(turn.state.clone());
        }
        if turn.id > newest {
            newest = turn.id;
            found.state = turn.state;
        }
    }
    if let Some(state) = running {
        found.state = state;
    } else if open {
        found.state = "waiting".into();
    }
    Ok(found)
}

/// What an answer sent, when the server stopped between sending it and writing the receipt.
async fn unrecorded(
    conn: &impl ConnectionTrait,
    turn: &turns::Model,
    request: &str,
    item: &Value,
) -> Result<Option<i64>> {
    if !item["resolved"].is_null() || item["response"].is_null() {
        return Ok(None);
    }
    let Ok(person) = serde_json::from_value::<Id>(item["decided_by"].clone()) else {
        return Ok(None);
    };
    let client_id = questions::follow_up_id(person, turn.id.into(), request, &item["response"]);
    use crate::entities::ai_chat_messages as chat;
    // A private message has the ID of its turn; both kinds are found here.
    Ok(chat::Entity::find()
        .filter(chat::Column::ConversationId.eq(turn.conversation_id))
        .filter(chat::Column::Role.eq("user"))
        .filter(chat::Column::OwnerId.eq(person))
        .filter(chat::Column::ClientId.eq(client_id))
        .one(conn)
        .await?
        // The person could have used this client ID for another message.
        .filter(|message| {
            item["input"]["question"]
                .as_str()
                .is_some_and(|question| message.prompt.starts_with(&format!("{question}\n\n")))
        })
        .map(|message| message.id))
}

/// The turn an answer started: its receipt names it in a private conversation, and in a group the
/// message, which may have gone to other Agents too.
async fn continuation(
    conn: &impl ConnectionTrait,
    round: &rounds::Model,
    receipt: i64,
) -> Result<Vec<turns::Model>> {
    let ids = if round.chat_agent_id == 0 {
        vec![receipt]
    } else {
        links::Entity::find()
            .filter(links::Column::ConversationId.eq(round.conversation_id))
            .filter(links::Column::MessageId.eq(receipt))
            .filter(links::Column::ChatAgentId.eq(round.chat_agent_id))
            .filter(links::Column::CallerTurnId.eq(0))
            .all(conn)
            .await?
            .into_iter()
            .map(|link| link.id)
            .collect()
    };
    Ok(turns::Entity::find()
        .filter(turns::Column::Id.is_in(ids))
        .all(conn)
        .await?)
}

/// Whether the running turn may use the reply action: it carries a round, or continues one.
pub(super) async fn answers_round(
    conn: &impl ConnectionTrait,
    turn: &turns::Model,
) -> Result<bool> {
    let here = || {
        rounds::Entity::find()
            .filter(rounds::Column::WorkspaceId.eq(turn.workspace_id))
            .filter(rounds::Column::ConversationId.eq(turn.conversation_id))
    };
    if here()
        .filter(rounds::Column::TurnId.eq(turn.id))
        .one(conn)
        .await?
        .is_some()
    {
        return Ok(true);
    }
    let earlier = here()
        .filter(rounds::Column::TurnId.lt(turn.id))
        .order_by_desc(rounds::Column::Id)
        .limit(500)
        .all(conn)
        .await?;
    if earlier.is_empty() {
        return Ok(false);
    }
    let asked = turns::Entity::find()
        .filter(turns::Column::Id.is_in(earlier.iter().map(|round| round.turn_id)))
        .filter(turns::Column::Decisions.contains("ferry_ask_user"))
        .all(conn)
        .await?;
    for first in asked {
        let Some(round) = earlier.iter().find(|round| round.turn_id == first.id) else {
            continue;
        };
        if progress(conn, round, Some(first))
            .await?
            .turns
            .contains(&turn.id)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn description(conversation: i64) -> Value {
    json!({
        "path":format!("/conversations/{}/review-replies", Id::from(conversation)),
        "method":"POST",
        "body":{"round_id":"the review round named in the message","replies":[{"comment":"comment number","outcome":"fixed|not_fixed|question","note":"1 to 2000 characters"}]},
        "description":"Give the result for every comment of the review round you were asked to work on, without approval. Say why for anything you did not change. Send all replies together: if one is invalid, none is saved. Sending again replaces your earlier replies. A person decides whether each comment is resolved."
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replies {
    round_id: Id,
    replies: Vec<Reply>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    comment: i32,
    outcome: String,
    note: String,
}

fn reply_invalid() -> ApiError {
    bad("resultReview.replyInvalid")
}

fn parse(body: Value) -> Result<Replies> {
    let mut body: Replies = serde_json::from_value(body).map_err(|_| reply_invalid())?;
    let mut seen = std::collections::HashSet::new();
    for reply in &mut body.replies {
        reply.note = reply.note.trim().to_owned();
        if !seen.insert(reply.comment)
            || !["fixed", "not_fixed", "question"].contains(&reply.outcome.as_str())
            || !(1..=MAX_NOTE).contains(&reply.note.chars().count())
            || reply.note.contains('\0')
        {
            return Err(reply_invalid());
        }
    }
    if body.replies.is_empty() {
        return Err(reply_invalid());
    }
    Ok(body)
}

/// `POST /conversations/{id}/review-replies` from the running turn of a round. It only writes the
/// replies of that round, so no approval is asked.
pub(super) async fn reply(
    s: &AppState,
    turn: &turns::Model,
    lease_owner: &str,
    body: Value,
) -> Result<Value> {
    let body = parse(body)?;
    let deadline = Instant::now() + RECEIPT_WAIT;
    loop {
        let (tx, current, _) = run::leased(s, turn, lease_owner).await?;
        Box::pin(admission::dispatch(&tx, &current)).await?;
        if current.state != "running" {
            return Err(conflict());
        }
        let round = rounds::Entity::find_by_id(body.round_id)
            .filter(rounds::Column::WorkspaceId.eq(current.workspace_id))
            .filter(rounds::Column::ConversationId.eq(current.conversation_id))
            .one(&tx)
            .await?
            .ok_or_else(ApiError::missing)?;
        let first = turns::Entity::find_by_id(round.turn_id).one(&tx).await?;
        let progress = progress(&tx, &round, first).await?;
        if progress.turns.contains(&current.id) {
            let saved = save(s, &tx, &current, &round, &body.replies).await?;
            tx.commit().await?;
            return Ok(saved);
        }
        tx.rollback().await?;
        if !progress.unrecorded {
            return Err(error(
                StatusCode::CONFLICT,
                "resultReview.replyNotThisRound",
            ));
        }
        if Instant::now() >= deadline {
            return Err(error(StatusCode::CONFLICT, "resultReview.replyRetry"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn save(
    s: &AppState,
    tx: &DatabaseTransaction,
    turn: &turns::Model,
    round: &rounds::Model,
    replies: &[Reply],
) -> Result<Value> {
    let scope = Scope::for_actor_in(tx, turn.workspace_id.into(), turn.owner_id.into()).await?;
    scope.require("conversations.run")?;
    let c = find(tx, &scope, turn.conversation_id.into()).await?;
    let execution = groups::execution(tx, turn, c).await?;
    let agent = usable(tx, &scope, execution.agent_id.into()).await?;
    crate::platform_tools::intersect_agent(tx, scope.clone(), &agent).await?;

    let review = reviews::Entity::find_by_id(round.review_id)
        .filter(reviews::Column::WorkspaceId.eq(round.workspace_id))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    crate::collaboration::reviews::require_round_visible(tx, &review, round).await?;
    let mut items: HashMap<i64, round_items::Model> = round_items::Entity::find()
        .filter(round_items::Column::RoundId.eq(round.id))
        .all(tx)
        .await?
        .into_iter()
        .map(|item| (item.comment_id, item))
        .collect();
    let mut sent: HashMap<i32, comments::Model> = comments::Entity::find()
        .filter(comments::Column::ReviewId.eq(round.review_id))
        .filter(comments::Column::Id.is_in(items.keys().copied()))
        .all(tx)
        .await?
        .into_iter()
        .map(|comment| (comment.number, comment))
        .collect();
    let trees = worktrees_of(tx, turn.conversation_id).await?;
    let now = db::now();
    for reply in replies {
        let comment = sent.remove(&reply.comment).ok_or_else(reply_invalid)?;
        let item = items.remove(&comment.id).ok_or_else(reply_invalid)?;
        if !["sent", "replied"].contains(&comment.state.as_str()) {
            return Err(conflict());
        }
        let mut item = item.into_active_model();
        item.outcome = Set(reply.outcome.clone());
        item.reply = Set(public_text(&trees, Some(turn), &reply.note)?);
        item.replied_at = Set(now);
        item.replied_by = Set(0);
        item.update(tx).await?;
        let version = comment.version + 1;
        let mut comment = comment.into_active_model();
        comment.state = Set("replied".into());
        comment.version = Set(version);
        comment.updated_at = Set(now);
        comment.updated_by = Set(0);
        comment.update(tx).await?;
    }
    let mut unanswered: Vec<i32> = sent
        .values()
        .filter(|comment| {
            items
                .get(&comment.id)
                .is_some_and(|item| item.outcome.is_empty())
        })
        .map(|comment| comment.number)
        .collect();
    unanswered.sort_unstable();
    let review_id = Id::from(review.id);
    let version = review.version + 1;
    let mut review = review.into_active_model();
    review.version = Set(version);
    review.updated_at = Set(now);
    review.updated_by = Set(0);
    review.update(tx).await?;
    crate::hosts::activity_in(
        s,
        tx,
        &scope,
        "reply",
        "result-reviews",
        &review_id,
        json!({"round_id": Id::from(round.id), "agent_id": Id::from(agent.id), "comments": replies.len()}),
    )
    .await?;
    Ok(json!({"round_id": Id::from(round.id), "saved": replies.len(), "unanswered": unanswered}))
}

#[cfg(test)]
#[path = "review_delivery_tests.rs"]
mod tests;
