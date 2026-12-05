//! Agent-to-Agent relay inside a room. A running room Agent posts
//! `ferry_request POST /conversations/{id}/relay {agents, text}`; the server
//! records the message and queues a turn for each addressed room Agent as its
//! own sponsor. It is a conversation action, not a workspace write, so it needs
//! no approval. Chains are bounded by `agent_relay_max_hops`; beyond that, or
//! while relay is off for the room, deliveries are held until a human continues.
use super::*;
use crate::entities::{
    ai_chat_agents as agents, ai_chat_messages as messages, ai_chat_turns as links,
    ai_worker_delegations as delegations,
};
use std::collections::HashSet;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/reassignments",
            axum::routing::post(reassign),
        )
        .route(
            "/{workspace}/conversations/{id}/relay",
            axum::routing::patch(switch),
        )
        .route(
            "/{workspace}/conversations/{id}/relay/continue",
            axum::routing::post(resume),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayBody {
    agents: Vec<Id>,
    text: String,
    request_id: Option<String>,
    task_id: Option<String>,
    delegation_mode: Option<DelegationMode>,
    #[serde(default)]
    report_only: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DelegationMode {
    ReadWrite,
    PostOnly,
}

impl DelegationMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::ReadWrite => "read_write",
            Self::PostOnly => "post_only",
        }
    }
}

pub(super) async fn delegation(
    conn: &impl ConnectionTrait,
    turn: i64,
) -> Result<Option<delegations::Model>> {
    Ok(delegations::Entity::find_by_id(turn).one(conn).await?)
}

pub(super) async fn revoke(conn: &impl ConnectionTrait, turn: i64, actor: Id) -> Result<bool> {
    use sea_orm::sea_query::Expr;
    let result = delegations::Entity::update_many()
        .col_expr(delegations::Column::RevokedAt, Expr::value(db::now()))
        .col_expr(
            delegations::Column::RevokedBy,
            Expr::value(i64::from(actor)),
        )
        .filter(delegations::Column::TurnId.eq(turn))
        .filter(delegations::Column::RevokedAt.eq(0))
        .exec(conn)
        .await?;
    Ok(result.rows_affected != 0)
}

/// Handles a platform call that is a relay from the running turn. Returns the
/// tool result for any `POST /conversations/{id}/relay`, `None` otherwise.
pub(super) async fn intercept(
    s: &AppState,
    turn: &turns::Model,
    call: &crate::platform_tools::Call,
) -> Result<Option<Value>> {
    let Some(target) = call
        .path
        .strip_prefix("/conversations/")
        .and_then(|rest| rest.strip_suffix("/relay"))
    else {
        return Ok(None);
    };
    if call.method != "POST" {
        return Ok(None);
    }
    let result = if target != Id::from(turn.conversation_id).to_string() {
        Err(ApiError::forbidden())
    } else {
        match serde_json::from_value::<RelayBody>(call.body.clone()) {
            Ok(body) => relay(s, turn, body).await,
            Err(_) => Err(invalid()),
        }
    };
    Ok(Some(match result {
        Ok(data) => json!({"status":200,"ok":true,"data":data}),
        Err(e) => {
            json!({"status":e.0.as_u16(),"ok":false,"data":{"error":e.1,"key":e.2.map(|m| m.key)}})
        }
    }))
}

async fn relay(s: &AppState, turn: &turns::Model, body: RelayBody) -> Result<Value> {
    let mut targets = body.agents;
    targets.sort();
    targets.dedup();
    if targets.is_empty() || targets.len() > 8 {
        return Err(bad("conversations.tooManyTargets"));
    }
    if body.text.trim().is_empty() || body.text.len() > 63 * 1024 {
        return Err(invalid());
    }
    if let Some(request_id) = &body.request_id {
        check_message(&body.text, request_id, &[])?;
        if request_id.len() > 80 {
            return Err(invalid());
        }
    }
    if let Some(task_id) = &body.task_id {
        check_message(&body.text, task_id, &[])?;
        if body.report_only || task_id.len() > 64 {
            return Err(invalid());
        }
    }
    if body.delegation_mode.is_some() && body.task_id.is_none() {
        return Err(invalid());
    }
    let mode = body
        .task_id
        .as_ref()
        .map(|_| body.delegation_mode.unwrap_or(DelegationMode::ReadWrite));
    let tx = crate::variables::transaction(s, turn.workspace_id.into()).await?;
    let link = links::Entity::find_by_id(turn.id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    let caller = agents::Entity::find_by_id(link.chat_agent_id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    let mut c = conversations::Entity::find_by_id(turn.conversation_id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if let Some(grant) = delegation(&tx, turn.id).await?
        && (grant.revoked_at != 0 || (grant.mode == "post_only" && !body.report_only))
    {
        return Err(ApiError::forbidden());
    }
    let rows = super::room_agents::resolve(&tx, turn.conversation_id.into(), &targets, &[]).await?;
    if rows
        .iter()
        .any(|a| a.id == caller.id || a.state != "active")
    {
        return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
    }
    if body.report_only
        && !(link.caller_turn_id != 0
            && matches!(rows.as_slice(), [target] if target.id == link.caller_chat_agent_id))
    {
        return Err(ApiError::forbidden());
    }
    let client_id = if let Some(task_id) = body.task_id {
        let mut root = link.clone();
        while root.caller_turn_id != 0 && root.caller_turn_id < root.id {
            let Some(parent) = links::Entity::find_by_id(root.caller_turn_id)
                .filter(links::Column::ConversationId.eq(turn.conversation_id))
                .one(&tx)
                .await?
            else {
                break;
            };
            root = parent;
        }
        Some(format!(
            "relay-task:{}:{}:{task_id}",
            root.message_id, caller.id
        ))
    } else {
        body.request_id
            .map(|request_id| format!("relay:{}:{request_id}", turn.id))
    };
    if let Some(client_id) = &client_id
        && let Some(previous) = messages::Entity::find()
            .filter(messages::Column::ConversationId.eq(turn.conversation_id))
            .filter(messages::Column::Role.eq("relay"))
            .filter(messages::Column::ClientId.eq(client_id))
            .one(&tx)
            .await?
    {
        let deliveries = links::Entity::find()
            .filter(links::Column::MessageId.eq(previous.id))
            .filter(links::Column::CallerChatAgentId.eq(caller.id))
            .all(&tx)
            .await?;
        let mut delivered_targets: Vec<_> = deliveries
            .iter()
            .map(|delivery| delivery.chat_agent_id)
            .collect();
        let mut resolved_targets: Vec<_> = rows.iter().map(|agent| agent.id).collect();
        delivered_targets.sort_unstable();
        resolved_targets.sort_unstable();
        let previous_is_report = previous.reply_to.is_some();
        if previous.prompt != body.text
            || previous_is_report != body.report_only
            || (!body.report_only && delivered_targets != resolved_targets)
        {
            return Err(conflict());
        }
        if body.report_only {
            return Ok(json!({"message_id":Id::from(previous.id),"queued":[],"held":[]}));
        }
        let delivery_ids: Vec<_> = deliveries.iter().map(|delivery| delivery.id).collect();
        let held_ids: HashSet<_> = turns::Entity::find()
            .filter(turns::Column::Id.is_in(delivery_ids))
            .filter(turns::Column::State.eq("held"))
            .all(&tx)
            .await?
            .into_iter()
            .map(|delivery| delivery.id)
            .collect();
        let (mut queued, mut held) = (Vec::new(), Vec::new());
        for delivery in deliveries {
            let grant = delegation(&tx, delivery.id).await?;
            if grant.as_ref().map(|grant| grant.mode.as_str()) != mode.map(DelegationMode::as_str)
                && grant.is_some()
            {
                return Err(conflict());
            }
            let item = json!({"room_agent_id":Id::from(delivery.chat_agent_id),"turn_id":Id::from(delivery.id)});
            if held_ids.contains(&delivery.id) {
                held.push(item);
            } else {
                queued.push(item);
            }
        }
        return Ok(json!({"message_id":Id::from(previous.id),"queued":queued,"held":held}));
    }
    let current = find_turn(&tx, &c, Id::from(turn.id)).await?;
    if current.state != "running" {
        return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
    }
    let policy = crate::accounts::conversation_policy::Configuration::load(&tx).await?;
    let hop = link.hop + 1;
    let held = hop > policy.agent_relay_max_hops || !enabled(&c.config);
    let name = serde_json::from_str::<Value>(&caller.config)
        .ok()
        .and_then(|config| config["name"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let name_for_prompt = name.clone();
    let mut addressed: Vec<Id> = rows.iter().map(|a| Id::from(a.agent_id)).collect();
    addressed.sort();
    addressed.dedup();
    // Each target's sponsor is notified like a mention.
    let mut sponsors: Vec<Id> = rows.iter().map(|a| Id::from(a.added_by)).collect();
    sponsors.sort();
    sponsors.dedup();
    let message = s.next_id()?;
    messages::Entity::insert(
        messages::Model {
            id: message.into(),
            workspace_id: turn.workspace_id,
            conversation_id: turn.conversation_id,
            owner_id: caller.added_by,
            created_at: db::now(),
            client_id: client_id.unwrap_or_else(|| format!("relay-{message}")),
            prompt: body.text.clone(),
            attachments: "[]".into(),
            targets: serde_json::to_string(&addressed).unwrap(),
            role: "relay".into(),
            agent_id: caller.agent_id,
            // turn_id marks a turn's own reply (unique per turn and role);
            // the calling turn is recorded on the delivered turns' links.
            turn_id: None,
            reply_to: body.report_only.then_some(link.message_id),
            sender_name: name.clone(),
            text_items: None,
            version: 1,
            edited_at: None,
            retracted_at: None,
            mentions: serde_json::to_string(&sponsors).unwrap(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    // Tell the target who wrote and how to answer.
    let prompt = format!(
        "Message from Agent {} (room Agent {}). Set report_only to true when relaying progress or results to that Agent. Request a new action with a regular relay.

{}",
        name_for_prompt,
        Id::from(caller.id),
        body.text
    );
    let mut queued = vec![];
    for a in rows.iter().filter(|_| !body.report_only) {
        let id = groups::queue_turn(
            s,
            &tx,
            a,
            groups::Queued {
                message: message.into(),
                prompt: &prompt,
                attachments: "[]",
                state: if held { "held" } else { "queued" },
                hop,
                caller: caller.id,
                caller_turn: turn.id,
            },
        )
        .await?;
        if let Some(mode) = mode {
            delegations::Entity::insert(
                delegations::Model {
                    turn_id: id.into(),
                    conversation_id: c.id,
                    mode: mode.as_str().into(),
                    created_at: db::now(),
                    created_by: current.owner_id,
                    revoked_at: 0,
                    revoked_by: 0,
                    replacement_turn_id: 0,
                }
                .into_active_model(),
            )
            .exec(&tx)
            .await?;
        }
        queued.push(json!({"room_agent_id":Id::from(a.id),"turn_id":id}));
    }
    c.version += 1;
    c.updated_at = db::now();
    c.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    Ok(if held && !body.report_only {
        json!({"message_id":message,"queued":[],"held":queued,
            "note":"Delivery is held: the relay limit was reached or relay is off for this room. A human must continue it."})
    } else {
        json!({"message_id":message,"queued":queued,"held":[]})
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReassignBody {
    pub(super) room_agent_id: Id,
}

pub(super) async fn reassign(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, turn)): Path<(String, Id, Id)>,
    Json(body): Json<ReassignBody>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut room = participant_room(&tx, &scope, id).await?;
    let previous = find_turn(&tx, &room, turn).await?;
    let mut grant = delegation(&tx, previous.id)
        .await?
        .filter(|grant| grant.created_by == i64::from(scope.user.id))
        .ok_or_else(ApiError::missing)?;
    if room.state != "active" || previous.state != "cancelled" || grant.revoked_at == 0 {
        return Err(conflict());
    }
    if grant.replacement_turn_id != 0 {
        let replacement = links::Entity::find_by_id(grant.replacement_turn_id)
            .filter(links::Column::ConversationId.eq(room.id))
            .one(&tx)
            .await?
            .ok_or_else(conflict)?;
        if replacement.chat_agent_id != i64::from(body.room_agent_id) {
            return Err(conflict());
        }
        return Ok(Json(json!({"turn_id":Id::from(replacement.id)})));
    }
    let link = links::Entity::find_by_id(previous.id)
        .filter(links::Column::ConversationId.eq(room.id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let recipient = agents::Entity::find_by_id(body.room_agent_id)
        .filter(agents::Column::ConversationId.eq(room.id))
        .filter(agents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(agents::Column::State.eq("active"))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if recipient.id == link.caller_chat_agent_id {
        return Err(conflict());
    }
    let mut message = messages::Entity::find_by_id(link.message_id)
        .filter(messages::Column::ConversationId.eq(room.id))
        .one(&tx)
        .await?
        .filter(|message| message.retracted_at.is_none())
        .ok_or_else(conflict)?;
    message.id = s.next_id()?.into();
    message.client_id = format!("reassignment:{}", previous.id);
    message.created_at = db::now();
    message.reply_to = Some(link.message_id);
    message.owner_id = scope.user.id.into();
    message.targets = json!([Id::from(recipient.agent_id)]).to_string();
    message.mentions = json!([Id::from(recipient.added_by)]).to_string();
    let message_id = message.id;
    messages::Entity::insert(message.into_active_model())
        .exec(&tx)
        .await?;
    let replacement = groups::queue_turn(&s, &tx, &recipient, groups::Queued {
        message: message_id,
        prompt: &format!("You are taking over a recalled task. Verify the status of any actions the previous Worker may have attempted before repeating them.\n\n{}", previous.prompt),
        attachments: &previous.attachments,
        state: "queued",
        hop: link.hop,
        caller: link.caller_chat_agent_id,
        caller_turn: link.caller_turn_id,
    }).await?;
    delegations::Entity::insert(
        delegations::Model {
            turn_id: replacement.into(),
            conversation_id: room.id,
            mode: grant.mode.clone(),
            created_at: db::now(),
            created_by: grant.created_by,
            revoked_at: 0,
            revoked_by: 0,
            replacement_turn_id: 0,
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    grant.replacement_turn_id = replacement.into();
    grant.into_active_model().reset_all().update(&tx).await?;
    room.version += 1;
    room.updated_at = db::now();
    room.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(&s, &tx, &scope, "reassign", "conversations", &id,
        json!({"turn_id":turn,"replacement_turn_id":replacement,"room_agent_id":body.room_agent_id})).await?;
    tx.commit().await?;
    Ok(Json(json!({"turn_id":replacement})))
}

/// Relay is on for rooms unless a member turned it off.
fn enabled(config: &str) -> bool {
    serde_json::from_str::<Value>(config)
        .ok()
        .and_then(|config| config["relay_enabled"].as_bool())
        .unwrap_or(true)
}

async fn participant_room(
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
) -> Result<conversations::Model> {
    let c = find(tx, scope, id).await?;
    if !groups::is_group(tx, id).await? {
        return Err(ApiError::missing());
    }
    Ok(c)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SwitchBody {
    enabled: bool,
}

/// Any room participant may turn Agent-to-Agent relay on or off.
pub(super) async fn switch(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<SwitchBody>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut c = participant_room(&tx, &scope, id).await?;
    let mut config: Value = serde_json::from_str(&c.config).map_err(|_| invalid())?;
    config["relay_enabled"] = json!(body.enabled);
    c.config = config.to_string();
    c.version += 1;
    c.updated_at = db::now();
    let version = c.version;
    c.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "update",
        "conversations",
        &id,
        json!({"changes":{"relay_enabled":body.enabled}}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"relay_enabled":body.enabled,"version":version}),
    ))
}

/// Delivers held relays now, as a new chain (hop 0).
pub(super) async fn resume(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut c = participant_room(&tx, &scope, id).await?;
    let held: Vec<i64> = turns::Entity::find()
        .select_only()
        .column(turns::Column::Id)
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::State.eq("held"))
        .into_tuple()
        .all(&tx)
        .await?;
    if !held.is_empty() {
        turns::Entity::update_many()
            .col_expr(
                turns::Column::State,
                sea_orm::sea_query::Expr::value("queued"),
            )
            .col_expr(
                turns::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(db::now()),
            )
            .filter(turns::Column::Id.is_in(held.clone()))
            .exec(&tx)
            .await?;
        links::Entity::update_many()
            .col_expr(links::Column::Hop, sea_orm::sea_query::Expr::value(0_i64))
            .filter(links::Column::Id.is_in(held.clone()))
            .exec(&tx)
            .await?;
        c.version += 1;
        c.updated_at = db::now();
        c.into_active_model().reset_all().update(&tx).await?;
        crate::hosts::activity_in(
            &s,
            &tx,
            &scope,
            "relay_continue",
            "conversations",
            &id,
            json!({"turns":held.iter().map(|t| Id::from(*t)).collect::<Vec<_>>()}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"queued":held.len()})))
}
