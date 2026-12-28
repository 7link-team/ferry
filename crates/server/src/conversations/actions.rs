//! Human submission of structured actions proposed by a running Agent.
use super::*;
use crate::entities::{
    ai_chat_actions as cards, ai_chat_thread_items as thread_items, ai_chat_turns as links, users,
};
use sha2::{Digest, Sha256};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/{workspace}/conversations/{id}/action-cards/{card}/decisions",
            post(decide),
        )
        .route(
            "/{workspace}/conversations/{id}/action-cards/{card}/feedback",
            post(feedback),
        )
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    #[serde(default)]
    title: String,
    agent_ids: Vec<Id>,
    #[serde(default)]
    member_ids: Vec<Id>,
}

#[derive(Deserialize, Serialize)]
struct Target {
    id: Id,
    revision_id: Id,
    name: String,
}

#[derive(Deserialize, Serialize)]
struct Targets {
    agents: Vec<Target>,
    members: Vec<String>,
}

pub(super) struct Submission {
    pub room: Id,
    pub card: Id,
}

/// Proposal storage is an in-room action. The tool never creates the target group.
pub(super) async fn propose(
    s: &AppState,
    turn: &turns::Model,
    lease_owner: &str,
    request_id: &str,
    path: &str,
    body: Value,
) -> Result<Value> {
    if path
        != format!(
            "/conversations/{}/action-cards",
            Id::from(turn.conversation_id)
        )
    {
        return Err(ApiError::forbidden());
    }
    let mut body: Proposal = serde_json::from_value(body).map_err(|_| invalid())?;
    if body.title.len() > 256 || body.title.contains('\0') {
        return Err(bad("conversations.titleInvalid"));
    }
    if body.agent_ids.is_empty() || body.agent_ids.len() > 8 || body.member_ids.len() > 100 {
        return Err(invalid());
    }
    body.agent_ids.sort_unstable();
    body.agent_ids.dedup();
    body.member_ids.sort_unstable();
    body.member_ids.dedup();
    let payload = serde_json::to_string(&body).map_err(|_| invalid())?;
    let (tx, current, mut room) = run::leased(s, turn, lease_owner).await?;
    Box::pin(admission::dispatch(&tx, &current)).await?;
    if current.state != "running" || room.state != "active" {
        return Err(conflict());
    }
    let scope =
        Scope::for_actor_in(&tx, current.workspace_id.into(), current.owner_id.into()).await?;
    scope.require("conversations.run")?;
    super::find(&tx, &scope, room.id.into()).await?;
    let execution = groups::execution(&tx, &current, room.clone()).await?;
    usable(&tx, &scope, execution.agent_id.into()).await?;
    if let Some(card) = cards::Entity::find()
        .filter(cards::Column::TurnId.eq(current.id))
        .filter(cards::Column::RequestId.eq(request_id))
        .one(&tx)
        .await?
    {
        if card.payload != payload {
            return Err(conflict());
        }
        return Ok(json!({"id":Id::from(card.id),"state":card.state}));
    }
    let mut agents = Vec::new();
    for agent_id in body.agent_ids {
        let agent = available(&tx, &scope, agent_id).await?;
        if agent.visibility != "workspace" {
            return Err(conflict());
        }
        agents.push(Target {
            id: agent_id,
            revision_id: agent.revision_id.into(),
            name: agent.name,
        });
    }
    let members = member_names(&tx, &scope, &body.member_ids)
        .await?
        .ok_or_else(ApiError::missing)?;
    let id = s.next_id()?;
    let now = db::now();
    cards::Entity::insert(
        cards::Model {
            id: id.into(),
            conversation_id: room.id,
            turn_id: current.id,
            request_id: request_id.into(),
            state: "pending".into(),
            payload,
            targets: serde_json::to_string(&Targets { agents, members }).map_err(|_| invalid())?,
            created_at: now,
            created_by: current.owner_id,
            decided_at: 0,
            decided_by: 0,
            result_conversation_id: 0,
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    room.version += 1;
    room.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    Ok(json!({"id":id,"state":"pending"}))
}

pub(super) async fn find(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    room: Id,
    card: Id,
) -> Result<cards::Model> {
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    super::find(conn, scope, room).await?;
    cards::Entity::find_by_id(card)
        .filter(cards::Column::ConversationId.eq(room))
        .filter(cards::Column::CreatedBy.eq(scope.user.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

pub(super) async fn targets_match(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    card: &cards::Model,
) -> Result<bool> {
    let targets: Targets = serde_json::from_str(&card.targets).map_err(|_| invalid())?;
    for target in targets.agents {
        match available(conn, scope, target.id).await {
            Ok(agent)
                if agent.visibility == "workspace"
                    && agent.revision_id == i64::from(target.revision_id)
                    && agent.name == target.name => {}
            Ok(_) => return Ok(false),
            Err(error)
                if matches!(
                    error.0,
                    StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::CONFLICT
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    }
    let payload: Proposal = serde_json::from_str(&card.payload).map_err(|_| invalid())?;
    Ok(member_names(conn, scope, &payload.member_ids)
        .await?
        .as_ref()
        == Some(&targets.members))
}

async fn member_names(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    ids: &[Id],
) -> Result<Option<Vec<String>>> {
    let mut names = Vec::with_capacity(ids.len());
    for id in ids {
        if !groups::eligible_member(conn, scope, *id).await? {
            return Ok(None);
        }
        let Some(user) = users::Entity::find_by_id(*id)
            .filter(users::Column::Active.eq(1))
            .one(conn)
            .await?
        else {
            return Ok(None);
        };
        names.push(user.name);
    }
    Ok(Some(names))
}

pub(super) async fn list(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    room: Id,
) -> Result<Vec<Value>> {
    if crate::platform_tools::current_agent().is_some() {
        return Ok(vec![]);
    }
    let cards = cards::Entity::find()
        .filter(cards::Column::ConversationId.eq(room))
        .filter(cards::Column::CreatedBy.eq(scope.user.id))
        .order_by_asc(cards::Column::Id)
        .all(conn)
        .await?;
    cards.into_iter().map(|card| {
        let payload: Proposal = serde_json::from_str(&card.payload).map_err(|_| invalid())?;
        let targets: Targets = serde_json::from_str(&card.targets).map_err(|_| invalid())?;
        Ok(json!({"id":Id::from(card.id),"turn_id":Id::from(card.turn_id),
            "state":card.state,"title":payload.title,"targets":targets.agents,"members":targets.members,
            "can_feedback":card.state == "pending" && scope.require("conversations.run").is_ok(),
            "created_at":card.created_at,"result_id":Id::from(card.result_conversation_id)}))
    }).collect()
}

pub(super) async fn finish(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    mut card: cards::Model,
    state: &str,
    result: i64,
) -> Result<()> {
    let room_id = Id::from(card.conversation_id);
    let mut room = super::find(tx, scope, room_id).await?;
    let id = Id::from(card.id);
    card.state = state.into();
    card.result_conversation_id = result;
    card.decided_at = db::now();
    card.decided_by = scope.user.id.into();
    card.into_active_model().reset_all().update(tx).await?;
    room.version += 1;
    room.into_active_model().reset_all().update(tx).await?;
    crate::hosts::activity_in(
        s,
        tx,
        scope,
        "decide_action",
        "conversations",
        &room_id,
        json!({"card_id":id,"state":state,"result_id":Id::from(result)}),
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    submit: bool,
}

/// The requested group is created only with the current human submitter's authority.
async fn decide(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, id)): Path<(String, Id, Id)>,
    Json(body): Json<Decision>,
) -> Result<(StatusCode, Json<Value>)> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let card = find(&tx, &scope, room, id).await?;
    if !body.submit {
        match card.state.as_str() {
            "pending" => finish(&s, &tx, &scope, card, "rejected", 0).await?,
            "rejected" => (),
            _ => return Err(conflict()),
        }
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(json!({"state":"rejected"}))));
    }
    scope.require("conversations.create")?;
    if card.result_conversation_id != 0 {
        return Ok((
            StatusCode::OK,
            Json(json!({"id":Id::from(card.result_conversation_id)})),
        ));
    }
    if card.state != "pending" {
        return Err(conflict());
    }
    Box::pin(admission::card(&tx, &card)).await?;
    if !targets_match(&tx, &scope, &card).await? {
        finish(&s, &tx, &scope, card, "expired", 0).await?;
        tx.commit().await?;
        return Err(conflict());
    }
    tx.rollback().await?;
    let proposal: Proposal = serde_json::from_str(&card.payload).map_err(|_| invalid())?;
    create_conversation(
        s,
        scope,
        Create {
            _worktree: (),
            host_id: None,
            agent_id: String::new(),
            title: proposal.title,
            cwd: None,
            permission: None,
            kind: "group".into(),
            member_ids: proposal.member_ids,
            agent_ids: proposal.agent_ids,
            native_session_id: None,
            approval_mode: None,
            agent_modes: HashMap::new(),
        },
        Some(Submission { room, card: id }),
        None,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feedback {
    text: String,
}

// The next message is anchored to the card's own source turn even if a new turn has begun.
pub(super) async fn feedback_source(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    room: Id,
    card: Id,
) -> Result<turns::Model> {
    scope.require("conversations.run")?;
    let card = find(conn, scope, room, card).await?;
    if card.state != "pending" {
        return Err(conflict());
    }
    turns::Entity::find_by_id(card.turn_id)
        .filter(turns::Column::ConversationId.eq(room))
        .filter(turns::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(turns::Column::OwnerId.eq(scope.user.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

async fn feedback(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, card)): Path<(String, Id, Id)>,
    Json(body): Json<Feedback>,
) -> Result<Json<Value>> {
    let source = feedback_source(&s.db, &scope, room, card).await?;
    if body.text.encode_utf16().count() > 4096 {
        return Err(bad("conversations.messageTooLong"));
    }
    let text = body.text.trim().to_owned();
    let client_id = format!("proposal-{card}-{:x}", Sha256::digest(text.as_bytes()));
    check_message(&text, &client_id, &[])?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    check_message_resources(&text, &[], &resources)?;
    if !groups::is_group(&s.db, room).await? {
        return Box::pin(queue::enqueue_proposal_feedback(
            s,
            scope,
            room,
            card,
            source.id.into(),
            text,
            client_id,
        ))
        .await;
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let source = feedback_source(&tx, &scope, room, card).await?;
    let link = links::Entity::find_by_id(source.id)
        .filter(links::Column::ConversationId.eq(room))
        .filter(links::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let thread = thread_items::Entity::find_by_id(link.message_id)
        .one(&tx)
        .await?
        .map(|item| Id::from(item.thread_id));
    let message = serde_json::from_value(json!({
        "prompt": text,
        "client_id": client_id,
        "agents": [Id::from(link.chat_agent_id)],
        "reply_to": Id::from(link.message_id),
        "thread_id": thread,
    }))
    .map_err(|_| invalid())?;
    let sent = Box::pin(groups::send_in(&s, &tx, &scope, room, message, None)).await?;
    tx.commit().await?;
    if sent.created {
        s.wake_conversation(room.into(), WakeKind::State).await;
    }
    Ok(Json(json!({"id":sent.message})))
}

pub(super) async fn delete(conn: &impl ConnectionTrait, room: Id) -> Result<()> {
    cards::Entity::delete_many()
        .filter(cards::Column::ConversationId.eq(room))
        .exec(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn action_card_proposal_and_submission_are_idempotent_and_private() {
        let (_dir, s, room, owner, member, turn, _) =
            super::super::tests::running_caller_and_target().await;
        let source = super::super::find(&s.db, &owner, room).await.unwrap();
        let path = format!("/conversations/{room}/action-cards");
        let proposal = json!({"title":"Proposed group","agent_ids":[Id::from(source.agent_id)]});
        let propose_card =
            |request_id, body| propose(&s, &turn, &turn.lease_owner, request_id, &path, body);
        let proposed = propose_card("same-request", proposal.clone())
            .await
            .unwrap();
        assert_eq!(
            proposed,
            propose_card("same-request", proposal.clone())
                .await
                .unwrap()
        );
        let mut changed = proposal.clone();
        changed["title"] = json!("Different group");
        assert!(
            matches!(propose_card("same-request", changed).await, Err(error) if error.0 == StatusCode::CONFLICT)
        );
        let card: Id = serde_json::from_value(proposed["id"].clone()).unwrap();
        assert!(list(&s.db, &member, room).await.unwrap().is_empty());

        let reply = |scope: Scope, text: &str| {
            feedback(
                State(s.clone()),
                scope,
                Path(("1".into(), room, card)),
                Json(Feedback { text: text.into() }),
            )
        };
        assert!(
            matches!(reply(member.clone(), "Try a smaller group").await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        assert!(
            matches!(reply(owner.clone(), "   ").await, Err(error) if error.0 == StatusCode::BAD_REQUEST)
        );

        let (first_reply, retry_reply) = tokio::join!(
            reply(owner.clone(), "Try a smaller group"),
            reply(owner.clone(), " Try a smaller group "),
        );
        let first_reply = first_reply.unwrap().0;
        assert_eq!(first_reply, retry_reply.unwrap().0);
        let reply_id: Id = serde_json::from_value(first_reply["id"].clone()).unwrap();
        let source_link = links::Entity::find_by_id(turn.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let reply_msg = crate::entities::ai_chat_messages::Entity::find_by_id(reply_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply_msg.prompt, "Try a smaller group");
        assert_eq!(reply_msg.reply_to, Some(source_link.message_id));
        let destination = links::Entity::find()
            .filter(links::Column::MessageId.eq(reply_id))
            .all(&s.db)
            .await
            .unwrap();
        assert_eq!(destination.len(), 1);
        assert_eq!(destination[0].chat_agent_id, source_link.chat_agent_id);
        assert_eq!(
            find(&s.db, &owner, room, card).await.unwrap().state,
            "pending"
        );

        let submit = |scope: Scope, id| {
            decide(
                State(s.clone()),
                scope,
                Path(("1".into(), room, id)),
                Json(Decision { submit: true }),
            )
        };
        assert!(
            matches!(submit(member, card).await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        let (first, retry) = tokio::join!(submit(owner.clone(), card), submit(owner.clone(), card));
        let (first, retry) = (first.unwrap(), retry.unwrap());
        assert_eq!(first.1.0, retry.1.0);
        assert!(first.0 == StatusCode::CREATED || retry.0 == StatusCode::CREATED);
        assert!(first.0 == StatusCode::OK || retry.0 == StatusCode::OK);
        let result_id: Id = serde_json::from_value(first.1.0["id"].clone()).unwrap();
        let result = super::super::find(&s.db, &owner, result_id).await.unwrap();
        assert!(
            matches!(reply(owner.clone(), "Now change it").await, Err(error) if error.0 == StatusCode::CONFLICT)
        );
        assert_eq!(result.title, "Proposed group");
        assert_eq!(result.owner_id, i64::from(owner.user.id));
        assert!(groups::is_group(&s.db, result_id).await.unwrap());

        let later = propose_card("later", proposal).await.unwrap();
        let later_id: Id = serde_json::from_value(later["id"].clone()).unwrap();
        let record = find(&s.db, &owner, room, later_id).await.unwrap();
        let mut target_snapshot: Targets = serde_json::from_str(&record.targets).unwrap();
        target_snapshot.agents[0].revision_id = 0.into();
        let mut record = record;
        record.targets = serde_json::to_string(&target_snapshot).unwrap();
        record
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        assert!(
            matches!(submit(owner.clone(), later_id).await, Err(error) if error.0 == StatusCode::CONFLICT)
        );
        assert_eq!(
            find(&s.db, &owner, room, later_id).await.unwrap().state,
            "expired"
        );
    }
}
