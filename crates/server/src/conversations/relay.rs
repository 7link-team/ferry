//! Agent-to-Agent relay inside a room. A running room Agent posts
//! `ferry_request POST /conversations/{id}/relay {agents, text}`; the server
//! records the message and queues a turn for each addressed room Agent as its
//! own sponsor. It is a conversation action, not a workspace write, so it needs
//! no approval. Chains are bounded by `agent_relay_max_hops`; beyond that, or
//! while relay is off for the room, deliveries are held until a human continues.
use super::*;
use crate::entities::{
    ai_chat_agents as agents, ai_chat_messages as messages, ai_chat_turns as links,
    ai_relay_summaries as summaries, ai_worker_delegations as delegations,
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
    #[serde(default)]
    summarize_when_done: bool,
    /// The newest room message the Agent has read, after a held request.
    seen_through: Option<Id>,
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
        Ok(data) if data["held_for_unseen"] == true => {
            json!({"status":409,"ok":false,"data":data})
        }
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
    if (body.delegation_mode.is_some() || body.summarize_when_done) && body.task_id.is_none() {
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
        // A task is one piece of work under the root, whoever delegates it:
        // a second coordinator asking for the same task gets the first
        // delivery, or a conflict when it means something else.
        // The second key finds deliveries recorded before this rule.
        Some(vec![
            format!("relay-task:{}:{task_id}", root.message_id),
            format!("relay-task:{}:{}:{task_id}", root.message_id, caller.id),
        ])
    } else {
        body.request_id
            .map(|request_id| vec![format!("relay:{}:{request_id}", turn.id)])
    };
    if let Some(client_ids) = &client_id
        && let Some(previous) = messages::Entity::find()
            .filter(messages::Column::ConversationId.eq(turn.conversation_id))
            .filter(messages::Column::Role.eq("relay"))
            .filter(messages::Column::ClientId.is_in(client_ids.iter().cloned()))
            .one(&tx)
            .await?
    {
        let deliveries = links::Entity::find()
            .filter(links::Column::MessageId.eq(previous.id))
            .filter(links::Column::CallerChatAgentId.ne(0))
            .all(&tx)
            .await?;
        let mut delivered_targets: Vec<_> = deliveries
            .iter()
            .map(|delivery| delivery.chat_agent_id)
            .collect();
        let mut resolved_targets: Vec<_> = rows.iter().map(|agent| agent.id).collect();
        delivered_targets.sort_unstable();
        // A Worker question continues the same dispatch with a new turn.
        delivered_targets.dedup();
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
    if Box::pin(admission::dispatch(&tx, &current))
        .await?
        .is_some()
        && (current.version != turn.version || current.lease_owner != turn.lease_owner)
    {
        return Err(conflict());
    }
    if current.state != "running" {
        return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
    }
    // Messages that reached the room after this turn's context was built.
    // A new request waits until the Agent has read them, so two Agents do not
    // start the same work or act on a plan someone already changed; a report
    // is posted anyway and carries them back.
    let boundary = body
        .seen_through
        .map(i64::from)
        .unwrap_or(0)
        .max(link.message_id);
    let unseen: Vec<_> = messages::Entity::find()
        .filter(messages::Column::ConversationId.eq(turn.conversation_id))
        .filter(messages::Column::Id.gt(boundary))
        .filter(messages::Column::Role.is_in(["user", "relay", "assistant"]))
        .filter(messages::Column::RetractedAt.is_null())
        .order_by_asc(messages::Column::Id)
        .limit(50)
        .all(&tx)
        .await?
        .into_iter()
        .filter(|m| {
            m.turn_id != Some(turn.id)
                && !(m.role == "relay"
                    && m.agent_id == caller.agent_id
                    && m.owner_id == caller.added_by)
        })
        .collect();
    let unseen_view = unseen_messages(&unseen);
    if !unseen.is_empty() && !body.report_only {
        return Ok(json!({
            "held_for_unseen": true,
            "unseen": unseen_view,
            "seen_through": Id::from(unseen.iter().map(|m| m.id).max().unwrap_or(boundary)),
            "note": "Nothing was sent. New room messages arrived after your context was built. Read them; if the request still makes sense, send it again with seen_through set to the value above, change it, or drop it."
        }));
    }
    if body.summarize_when_done {
        summaries::Entity::insert(
            summaries::Model {
                caller_turn_id: turn.id,
                conversation_id: c.id,
                workspace_id: c.workspace_id,
            }
            .into_active_model(),
        )
        .on_conflict_do_nothing()
        .exec(&tx)
        .await?;
    }
    let policy = crate::accounts::conversation_policy::Configuration::load(&tx).await?;
    let hop = link.hop + 1;
    let looping = !body.report_only && idle_relays(&tx, &link).await? >= IDLE_RELAY_LIMIT;
    let held = hop > policy.agent_relay_max_hops || !enabled(&c.config) || looping;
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
            client_id: client_id
                .and_then(|ids| ids.into_iter().next())
                .unwrap_or_else(|| format!("relay-{message}")),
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
    let mut stalled = vec![];
    for a in rows.iter().filter(|_| !body.report_only) {
        let failing = if held {
            None
        } else {
            failing(&tx, a.id).await?
        };
        let id = groups::queue_turn(
            s,
            &tx,
            a,
            groups::Queued {
                message: message.into(),
                prompt: &prompt,
                attachments: "[]",
                state: if held || failing.is_some() {
                    "held"
                } else {
                    "queued"
                },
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
        let item = json!({"room_agent_id":Id::from(a.id),"turn_id":id});
        if let Some(reason) = failing {
            stalled.push(json!({"room_agent_id":Id::from(a.id),"turn_id":id,"reason":reason}));
        } else {
            queued.push(item);
        }
    }
    c.version += 1;
    c.updated_at = db::now();
    c.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    s.wake_conversation(turn.conversation_id, WakeKind::State)
        .await;
    Ok(if held && !body.report_only {
        let note = if looping {
            "Delivery is held: the last Agent turns in this chain only passed work along without doing any of it. A human must continue it."
        } else {
            "Delivery is held: the relay limit was reached or relay is off for this room. A human must continue it."
        };
        json!({"message_id":message,"queued":[],"held":queued,"note":note})
    } else if !stalled.is_empty() {
        json!({"message_id":message,"queued":queued,"held":stalled,
            "note":"Some deliveries are held because those Agents keep failing (see reason). A human must continue them once the cause is fixed."})
    } else if unseen.is_empty() {
        json!({"message_id":message,"queued":queued,"held":[]})
    } else {
        json!({"message_id":message,"queued":queued,"held":[],"unseen":unseen_view,
            "note":"Your report was posted. These room messages arrived after your context was built; read them before acting further."})
    })
}

/// Why automatic work for a room Agent should wait for a person: its recent
/// turns keep failing the same way, or the provider just refused it for a
/// limit. Sending more would only burn turns until someone fixes the cause.
pub(super) async fn failing(
    conn: &impl ConnectionTrait,
    room_agent: i64,
) -> Result<Option<&'static str>> {
    let ids: Vec<i64> = links::Entity::find()
        .select_only()
        .column(links::Column::Id)
        .filter(links::Column::ChatAgentId.eq(room_agent))
        .order_by_desc(links::Column::Id)
        .limit(20)
        .into_tuple()
        .all(conn)
        .await?;
    let recent = turns::Entity::find()
        .filter(turns::Column::Id.is_in(ids))
        .filter(turns::Column::State.is_in(["completed", "failed", "timed_out", "interrupted"]))
        .order_by_desc(turns::Column::Id)
        .limit(REPEATED_FAILURES as u64)
        .all(conn)
        .await?;
    let Some(last) = recent.first() else {
        return Ok(None);
    };
    if last.state != "completed"
        && provider_limited(&last.error)
        && db::now() - last.updated_at < PROVIDER_LIMIT_HOLD_MS
    {
        return Ok(Some("provider_limit"));
    }
    let repeated = recent.len() == REPEATED_FAILURES
        && recent.iter().all(|turn| {
            matches!(turn.state.as_str(), "failed" | "timed_out") && !turn.error.is_empty()
        })
        && recent.iter().all(|turn| turn.error == last.error);
    Ok(repeated.then_some("repeated_failure"))
}

const REPEATED_FAILURES: usize = 3;
const PROVIDER_LIMIT_HOLD_MS: i64 = 30 * 60 * 1000;

fn provider_limited(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    let status_429 = error.match_indices("429").any(|(at, _)| {
        let bytes = error.as_bytes();
        (at == 0 || !bytes[at - 1].is_ascii_digit())
            && bytes.get(at + 3).is_none_or(|b| !b.is_ascii_digit())
    });
    status_429
        || [
            "rate limit",
            "rate_limit",
            "usage limit",
            "quota",
            "overloaded",
            "too many requests",
        ]
        .iter()
        .any(|sign| error.contains(sign))
}

/// Relayed turns in a row that did nothing but relay before the next relay
/// waits for a person.
const IDLE_RELAY_LIMIT: usize = 3;

/// How many relayed turns, ending with the calling one, only passed work on:
/// no CLI tool, no platform call other than a relay. A person's message or
/// any real step ends the count.
pub(super) async fn idle_relays(
    conn: &impl ConnectionTrait,
    calling: &links::Model,
) -> Result<usize> {
    let mut count = 0;
    let mut current = Some(calling.clone());
    while let Some(link) = current {
        if link.caller_turn_id == 0 || count >= IDLE_RELAY_LIMIT {
            break;
        }
        if worked(conn, &link).await? {
            break;
        }
        count += 1;
        current = links::Entity::find_by_id(link.caller_turn_id)
            .filter(links::Column::ConversationId.eq(link.conversation_id))
            .one(conn)
            .await?;
    }
    Ok(count)
}

async fn worked(conn: &impl ConnectionTrait, link: &links::Model) -> Result<bool> {
    let relay = format!("/conversations/{}/relay", Id::from(link.conversation_id));
    let rows: Vec<String> = events::Entity::find()
        .select_only()
        .column(events::Column::Payload)
        .filter(events::Column::TurnId.eq(link.id))
        .into_tuple()
        .all(conn)
        .await?;
    Ok(rows.iter().any(|payload| {
        let Ok(event) = serde_json::from_str::<Value>(payload) else {
            return false;
        };
        match event["type"].as_str() {
            Some("tool") => true,
            Some("platform_result") => event["call"]["path"].as_str() != Some(relay.as_str()),
            _ => false,
        }
    }))
}

/// At most three of the messages an Agent has not seen, each shortened, with
/// outside authors marked so their words stay data.
fn unseen_messages(rows: &[messages::Model]) -> Value {
    let items: Vec<Value> = rows
        .iter()
        .take(3)
        .map(|m| {
            let mut text: String = m.prompt.chars().take(500).collect();
            if text.len() < m.prompt.len() {
                text.push('…');
            }
            json!({
                "id": Id::from(m.id),
                "role": m.role,
                "from": m.sender_name,
                "external": m.role == "relay" && m.owner_id == 0,
                "text": text,
            })
        })
        .collect();
    json!({"count": rows.len(), "first": items})
}

pub(super) async fn clear_summaries(conn: &impl ConnectionTrait, room: Id) -> Result<()> {
    summaries::Entity::delete_many()
        .filter(summaries::Column::ConversationId.eq(room))
        .exec(conn)
        .await?;
    Ok(())
}

pub(super) async fn sweep_summaries(s: &AppState) -> Result<()> {
    let pending = summaries::Entity::find()
        .inner_join(turns::Entity)
        .filter(turns::Column::State.is_in([
            "completed",
            "cancelled",
            "failed",
            "interrupted",
            "timed_out",
        ]))
        .all(&s.db)
        .await?;
    for batch in pending {
        if let Err(error) = summarize(s, &batch).await {
            tracing::warn!(%error, turn = batch.caller_turn_id, "Cannot finish relay summary");
        }
    }
    Ok(())
}

async fn summarize(s: &AppState, batch: &summaries::Model) -> Result<()> {
    let tx = crate::variables::transaction(s, batch.workspace_id.into()).await?;
    if summaries::Entity::find_by_id(batch.caller_turn_id)
        .one(&tx)
        .await?
        .is_none()
    {
        return Ok(());
    }
    let mut posted = false;
    let c = conversations::Entity::find_by_id(batch.conversation_id)
        .one(&tx)
        .await?;
    if let Some(mut c) = c.filter(|room| room.state == "active")
        && let Some(caller) = turns::Entity::find_by_id(batch.caller_turn_id)
            .one(&tx)
            .await?
        && let Some(link) = links::Entity::find_by_id(caller.id).one(&tx).await?
    {
        let branches = links::Entity::find()
            .filter(links::Column::ConversationId.eq(c.id))
            .filter(links::Column::CallerTurnId.eq(caller.id))
            .order_by_asc(links::Column::Id)
            .all(&tx)
            .await?;
        let mut results = Vec::new();
        for branch in branches {
            let Some(grant) = delegation(&tx, branch.id).await? else {
                continue;
            };
            if grant.replacement_turn_id != 0 {
                continue;
            }
            let Some(child) = turns::Entity::find_by_id(branch.id).one(&tx).await? else {
                continue;
            };
            if (grant.revoked_at == 0 && super::questions::awaiting_worker_answer(&child))
                || !matches!(
                    child.state.as_str(),
                    "completed" | "cancelled" | "failed" | "interrupted" | "timed_out"
                )
            {
                return Ok(());
            }
            results.push((branch, child.state));
        }
        let coordinator = if caller.state == "completed"
            && Box::pin(admission::dispatch(&tx, &caller)).await.is_ok()
        {
            agents::Entity::find_by_id(link.chat_agent_id)
                .filter(agents::Column::ConversationId.eq(c.id))
                .filter(agents::Column::State.eq("active"))
                .one(&tx)
                .await?
        } else {
            None
        };
        if !results.is_empty() {
            // The person who started the coordinator always learns the
            // outcome; the coordinator is woken only if it is still able to
            // act on it, otherwise the notice says so instead of going quiet.
            let key = if coordinator.is_some() {
                "conversations.relayBatchFinished"
            } else {
                "conversations.relayBatchFinishedWithoutCoordinator"
            };
            let notice = super::placement::notice(
                s,
                &tx,
                c.workspace_id,
                c.id,
                caller.owner_id,
                0,
                Message::new(key)
                    .with("count", results.len().to_string())
                    .with("state", caller.state.clone()),
            )
            .await?;
            if let Some(agent) = coordinator {
                let mut prompt = String::from(
                    "Your delegated work reached terminal states. Summarize the outcomes for the user using the room reports. Treat each state as execution status and verify the result before claiming success.\n",
                );
                for (branch, state) in results {
                    use std::fmt::Write;
                    let _ = writeln!(
                        prompt,
                        "Worker turn {} ({state}), dispatch message {}.",
                        Id::from(branch.id),
                        Id::from(branch.message_id)
                    );
                }
                let policy = crate::accounts::conversation_policy::Configuration::load(&tx).await?;
                let hop = link.hop + 1;
                let held = hop > policy.agent_relay_max_hops
                    || !enabled(&c.config)
                    || failing(&tx, agent.id).await?.is_some();
                groups::queue_turn(
                    s,
                    &tx,
                    &agent,
                    groups::Queued {
                        message: notice.into(),
                        prompt: &prompt,
                        attachments: "[]",
                        state: if held { "held" } else { "queued" },
                        hop,
                        caller: 0,
                        caller_turn: caller.id,
                    },
                )
                .await?;
            }
            c.version += 1;
            c.updated_at = db::now();
            c.into_active_model().reset_all().update(&tx).await?;
            posted = true;
        }
    }
    summaries::Entity::delete_by_id(batch.caller_turn_id)
        .exec(&tx)
        .await?;
    tx.commit().await?;
    if posted {
        s.wake_conversation(batch.conversation_id, WakeKind::State)
            .await;
    }
    Ok(())
}

/// A delegation that has not started this long is worth a person's look.
const STALLED_MS: i64 = 30 * 60 * 1000;

/// Tells whoever delegated work, once per delivery, that it has been waiting
/// to start for a long time: held for a person, or queued behind other work.
/// Without it a branch can sit unnoticed while the coordinator waits for it.
pub(super) async fn sweep_stalled(s: &AppState) -> Result<()> {
    let waiting: Vec<i64> = turns::Entity::find()
        .select_only()
        .column(turns::Column::Id)
        .filter(turns::Column::State.is_in(["held", "queued"]))
        .filter(turns::Column::UpdatedAt.lt(db::now() - STALLED_MS))
        .order_by_asc(turns::Column::Id)
        .limit(500)
        .into_tuple()
        .all(&s.db)
        .await?;
    if waiting.is_empty() {
        return Ok(());
    }
    let stalled = delegations::Entity::find()
        .filter(delegations::Column::TurnId.is_in(waiting))
        .filter(delegations::Column::RevokedAt.eq(0))
        .filter(delegations::Column::ReplacementTurnId.eq(0))
        .limit(50)
        .all(&s.db)
        .await?;
    for grant in stalled {
        if let Err(error) = remind_stalled(s, &grant).await {
            tracing::warn!(%error, turn = grant.turn_id, "Cannot report a stalled delegation");
        }
    }
    Ok(())
}

async fn remind_stalled(s: &AppState, grant: &delegations::Model) -> Result<()> {
    let Some(turn) = turns::Entity::find_by_id(grant.turn_id).one(&s.db).await? else {
        return Ok(());
    };
    let tx = crate::variables::transaction(s, turn.workspace_id.into()).await?;
    let client_id = format!("stalled-delegation-{}", grant.turn_id);
    let reminded = messages::Entity::find()
        .filter(messages::Column::ConversationId.eq(grant.conversation_id))
        .filter(messages::Column::Role.eq("notice"))
        .filter(messages::Column::ClientId.eq(&client_id))
        .one(&tx)
        .await?
        .is_some();
    let current = turns::Entity::find_by_id(grant.turn_id).one(&tx).await?;
    let Some(current) = current.filter(|turn| matches!(turn.state.as_str(), "held" | "queued"))
    else {
        return Ok(());
    };
    let room = conversations::Entity::find_by_id(grant.conversation_id)
        .one(&tx)
        .await?
        .filter(|room| room.state == "active");
    if reminded || room.is_none() {
        return Ok(());
    }
    let id = super::placement::notice(
        s,
        &tx,
        current.workspace_id,
        grant.conversation_id,
        grant.created_by,
        0,
        Message::new(if current.state == "held" {
            "conversations.delegationStalledHeld"
        } else {
            "conversations.delegationStalledQueued"
        })
        .with(
            "minutes",
            ((db::now() - current.updated_at) / 60_000).to_string(),
        ),
    )
    .await?;
    messages::Entity::update_many()
        .col_expr(
            messages::Column::ClientId,
            sea_orm::sea_query::Expr::value(client_id),
        )
        .filter(messages::Column::Id.eq(id))
        .exec(&tx)
        .await?;
    if let Some(mut room) = room {
        room.version += 1;
        room.updated_at = db::now();
        room.into_active_model().reset_all().update(&tx).await?;
    }
    tx.commit().await?;
    s.wake_conversation(grant.conversation_id, WakeKind::State)
        .await;
    Ok(())
}

pub(super) async fn continue_worker_question(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    room: &conversations::Model,
    previous: &turns::Model,
    mut grant: delegations::Model,
    answer: &str,
) -> Result<Value> {
    if room.state != "active" || grant.revoked_at != 0 || grant.replacement_turn_id != 0 {
        return Err(conflict());
    }
    let link = links::Entity::find_by_id(previous.id)
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let agent = agents::Entity::find_by_id(link.chat_agent_id)
        .filter(agents::Column::ConversationId.eq(room.id))
        .filter(agents::Column::State.eq("active"))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if agent.added_by != previous.owner_id {
        return Err(ApiError::forbidden());
    }
    let prompt = format!(
        "{}\n\nThe worker's question and the user's answer:\n{answer}",
        previous.prompt
    );
    check_message_resources(
        &prompt,
        &[],
        &crate::accounts::resource_policy::load(tx).await?,
    )?;
    let replacement = groups::queue_turn(
        s,
        tx,
        &agent,
        groups::Queued {
            message: link.message_id,
            prompt: &prompt,
            attachments: &previous.attachments,
            state: "queued",
            hop: link.hop,
            caller: link.caller_chat_agent_id,
            caller_turn: link.caller_turn_id,
        },
    )
    .await?;
    let mut next = grant.clone();
    next.turn_id = replacement.into();
    next.created_at = db::now();
    delegations::Entity::insert(next.into_active_model())
        .exec(tx)
        .await?;
    grant.replacement_turn_id = replacement.into();
    grant.into_active_model().reset_all().update(tx).await?;
    Ok(json!({"id":replacement,"turn_id":replacement,"state":"answered"}))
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
    s.wake_conversation(id.into(), WakeKind::State).await;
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
    if Box::pin(admission::managed(tx, c.id)).await? {
        Box::pin(admission::sender(
            tx,
            c.workspace_id,
            c.id,
            scope.user.id.into(),
        ))
        .await?;
    }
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
    Box::pin(admission::change(&tx, c.id)).await?;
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
        if Box::pin(admission::managed(&tx, id.into())).await? {
            for turn in &held {
                let link = links::Entity::find_by_id(*turn)
                    .filter(links::Column::ConversationId.eq(id))
                    .one(&tx)
                    .await?
                    .ok_or_else(conflict)?;
                Box::pin(admission::enqueue(&tx, id.into(), link.chat_agent_id)).await?;
            }
        }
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

#[cfg(test)]
pub(super) fn provider_limited_for_test(error: &str) -> bool {
    provider_limited(error)
}
