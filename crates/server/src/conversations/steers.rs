//! Messages for a running turn. They wait as `pending` until the turn's
//! dispatch loop hands them to the Runner (`sending`, then `delivered`); if the
//! turn ends first, settle returns undelivered input or records uncertain delivery.
use super::*;
use crate::entities::{ai_chat_turns as links, ai_turn_steers as steers};
use sea_orm::sea_query::{Expr, ExprTrait};

/// The same ceiling as a message's text.
const TEXT_LIMIT: usize = 63 * 1024;
/// Steers one turn accepts; past this, send a new message instead.
pub(super) const STEER_LIMIT: u64 = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    text: String,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    draft_version: Option<i64>,
}

/// Accepts a message for a running turn, if its CLI and Runner can take one.
pub(super) async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, turn)): Path<(String, Id, Id)>,
    Json(body): Json<Body>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.run")?;
    let c = find(&s.db, &scope, id).await?;
    let row = find_turn(&s.db, &c, turn).await?;
    if row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    if body.text.trim().is_empty() || body.text.len() > TEXT_LIMIT || body.text.contains('\0') {
        return Err(invalid());
    }
    if let Some(client_id) = &body.client_id {
        check_message(&body.text, client_id, &[])?;
    }
    let steerable = row.state == "running" && runs::steerable(&s, &c, &row).await;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let row = find_turn(&tx, &c, turn).await?;
    if row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    if let Some(client_id) = &body.client_id
        && let Some(prior) = steers::Entity::find()
            .filter(steers::Column::TurnId.eq(row.id))
            .filter(steers::Column::CreatedBy.eq(scope.user.id))
            .filter(steers::Column::ClientId.eq(client_id))
            .one(&tx)
            .await?
    {
        if prior.text != body.text {
            return Err(conflict());
        }
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({"id":Id::from(prior.id),"state":"pending"})),
        ));
    }
    if row.state != "running" {
        return Err(error(StatusCode::CONFLICT, "conversations.steerEnded"));
    }
    if !steerable {
        return Err(error(
            StatusCode::CONFLICT,
            "conversations.steerUnsupported",
        ));
    }
    Box::pin(admission::dispatch(&tx, &row)).await?;
    let taken = steers::Entity::find()
        .filter(steers::Column::TurnId.eq(row.id))
        .count(&tx)
        .await?;
    if taken >= STEER_LIMIT {
        return Err(error(StatusCode::CONFLICT, "conversations.steerLimit"));
    }
    let steer_id = s.next_id()?;
    let now = accepted_at(&tx, row.id).await?;
    steers::Entity::insert(
        steers::Model {
            id: steer_id.into(),
            workspace_id: row.workspace_id,
            conversation_id: c.id,
            turn_id: row.id,
            client_id: body.client_id,
            text: body.text,
            state: "pending".into(),
            api_token_origin: i64::from(crate::members::ownership::via_token()),
            created_at: now,
            created_by: scope.user.id.into(),
            updated_at: now,
            updated_by: scope.user.id.into(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    let cleared = drafts::clear(&tx, &scope, id, body.draft_version).await?;
    tx.commit().await?;
    if cleared.is_some() {
        s.wake_conversation(id.into(), WakeKind::State).await;
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"id": steer_id, "state": "pending", "draft_version":cleared})),
    ))
}

/// Workspace serialization gives all nodes one acceptance order for a turn.
pub(super) async fn accepted_at(tx: &sea_orm::DatabaseTransaction, turn: i64) -> Result<i64> {
    let last = steers::Entity::find()
        .filter(steers::Column::TurnId.eq(turn))
        .order_by_desc(steers::Column::CreatedAt)
        .one(tx)
        .await?;
    Ok(last.map_or(db::now(), |row| {
        Ord::max(db::now(), row.created_at.saturating_add(1))
    }))
}

/// Records what happened to a steer in the conversation's event stream.
async fn record(
    conn: &impl ConnectionTrait,
    c: &mut conversations::Model,
    steer: &steers::Model,
    id: Id,
    state: &str,
) -> Result<()> {
    c.next_sequence = c.next_sequence.checked_add(1).ok_or_else(invalid)?;
    c.updated_at = db::now();
    let mut payload =
        json!({"type":"steer","steer_id":Id::from(steer.id),"text":steer.text,"state":state});
    if state == "unconfirmed" {
        payload["message_key"] = json!("conversations.steerUnconfirmed");
    } else if steer.state == "unconfirmed" && state == "delivered" {
        payload["late"] = json!(true);
        payload["message_key"] = json!("conversations.steerConfirmedLate");
    }
    events::Entity::insert(
        events::Model {
            id: id.into(),
            workspace_id: steer.workspace_id,
            conversation_id: c.id,
            turn_id: steer.turn_id,
            sequence: c.next_sequence,
            payload: payload.to_string(),
            created_at: db::now(),
        }
        .into_active_model(),
    )
    .exec(conn)
    .await?;
    Ok(())
}

async fn lease(
    s: &AppState,
    turn: i64,
    owner: &str,
    releasing: bool,
) -> Result<Option<sea_orm::DatabaseTransaction>> {
    let Some(initial) = turns::Entity::find_by_id(turn).one(&s.db).await? else {
        return Ok(None);
    };
    let tx = crate::variables::transaction(s, initial.workspace_id.into()).await?;
    let Some(row) = turns::Entity::find_by_id(turn)
        .filter(turns::Column::LeaseOwner.eq(owner))
        .filter(Expr::col(turns::Column::ExpiresAt).gt(db::now_expr(tx.get_database_backend())))
        .one(&tx)
        .await?
    else {
        return Ok(None);
    };
    if owner.is_empty() || !(row.state == "running" || releasing && row.state == "stopping") {
        return Ok(None);
    }
    if !releasing && let Err(error) = Box::pin(admission::dispatch(&tx, &row)).await {
        if error.0.is_server_error() {
            return Err(error);
        }
        return Ok(None);
    }
    Ok(Some(tx))
}

/// Claims the pending steers of a running turn for the dispatch loop.
pub(super) async fn take(
    s: &AppState,
    turn: i64,
    owner: &str,
    machine: bool,
) -> Result<Vec<(i64, String)>> {
    let pending = steers::Entity::find()
        .filter(steers::Column::TurnId.eq(turn))
        .filter(steers::Column::State.eq("pending"));
    // The dispatch loop polls even when no user has sent an interruption.
    // Acquire the workspace write lock only when there may be work to claim.
    if pending
        .clone()
        .select_only()
        .column(steers::Column::Id)
        .into_tuple::<i64>()
        .one(&s.db)
        .await?
        .is_none()
    {
        return Ok(Vec::new());
    }
    let Some(tx) = lease(s, turn, owner, false).await? else {
        return Ok(Vec::new());
    };
    let pending = pending
        .order_by_asc(steers::Column::CreatedAt)
        .order_by_asc(steers::Column::Id)
        .all(&tx)
        .await?;
    let mut out = Vec::with_capacity(pending.len());
    for steer in pending {
        if machine && steer.api_token_origin != 0 {
            let changed = super::queue::reconcile_steer(&tx, &steer, "failed").await?;
            save_outcome(s, &tx, steer, "failed", changed).await?;
            continue;
        }
        let claimed = steers::Entity::update_many()
            .col_expr(
                steers::Column::State,
                sea_orm::sea_query::Expr::value("sending"),
            )
            .col_expr(
                steers::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(db::now()),
            )
            .filter(steers::Column::Id.eq(steer.id))
            .filter(steers::Column::State.eq("pending"))
            .exec(&tx)
            .await?;
        if claimed.rows_affected == 1 {
            out.push((steer.id, steer.text));
        }
    }
    tx.commit().await?;
    Ok(out)
}

/// Keeps the workspace lock until the caller hands input to the Runner.
pub(super) async fn handover(
    s: &AppState,
    turn: i64,
    owner: &str,
    id: i64,
) -> Result<Option<sea_orm::DatabaseTransaction>> {
    let Some(tx) = lease(s, turn, owner, false).await? else {
        return Ok(None);
    };
    let sending = steers::Entity::find_by_id(id)
        .filter(steers::Column::TurnId.eq(turn))
        .filter(steers::Column::State.eq("sending"))
        .one(&tx)
        .await?
        .is_some();
    Ok(sending.then_some(tx))
}

async fn save_outcome(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    steer: steers::Model,
    state: &str,
    queue_changed: bool,
) -> Result<bool> {
    let Some(mut c) = conversations::Entity::find_by_id(steer.conversation_id)
        .one(tx)
        .await?
    else {
        return Ok(false);
    };
    record(tx, &mut c, &steer, s.next_id()?, state).await?;
    if queue_changed {
        c.version += 1;
    }
    c.into_active_model().reset_all().update(tx).await?;
    let mut update = steer.into_active_model();
    update.state = sea_orm::Set(state.into());
    update.updated_at = sea_orm::Set(db::now());
    update.update(tx).await?;
    Ok(true)
}

/// A receipt remains valid after the turn has ended if the steer was handed off.
pub(super) async fn delivered(s: &AppState, id: i64) -> Result<()> {
    let Some(initial) = steers::Entity::find_by_id(id).one(&s.db).await? else {
        return Ok(());
    };
    let tx = crate::variables::transaction(s, initial.workspace_id.into()).await?;
    let Some(steer) = steers::Entity::find_by_id(id)
        .filter(steers::Column::State.is_in(["sending", "unconfirmed"]))
        .one(&tx)
        .await?
    else {
        return Ok(());
    };
    let changed = super::queue::reconcile_steer(&tx, &steer, "delivered").await?;
    if save_outcome(s, &tx, steer, "delivered", changed).await? {
        tx.commit().await?;
        s.wake_conversation(initial.conversation_id, WakeKind::State)
            .await;
    }
    Ok(())
}

/// Releases only steers that this loop still holds and has never handed over.
pub(super) async fn release(s: &AppState, turn: i64, owner: &str, ids: &[i64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let Some(tx) = lease(s, turn, owner, true).await? else {
        return Ok(());
    };
    steers::Entity::update_many()
        .col_expr(steers::Column::State, Expr::value("pending"))
        .col_expr(steers::Column::UpdatedAt, Expr::value(db::now()))
        .filter(steers::Column::Id.is_in(ids.iter().copied()))
        .filter(steers::Column::TurnId.eq(turn))
        .filter(steers::Column::State.eq("sending"))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Sends a steer as an ordinary message from the turn's owner to the same Agent.
/// Its client id is the steer's, so repeating it never sends a second message.
pub(super) async fn enqueue(
    s: &AppState,
    turn: &turns::Model,
    steer: &steers::Model,
) -> Result<()> {
    let origin = if Box::pin(admission::managed(&s.db, turn.conversation_id)).await? {
        let tx = crate::variables::transaction(s, turn.workspace_id.into()).await?;
        let tree = Box::pin(admission::dispatch(&tx, turn))
            .await?
            .ok_or_else(conflict)?;
        tx.commit().await?;
        Some((turn.id, tree.id))
    } else {
        None
    };
    let scope = Scope::for_actor_in(&s.db, turn.workspace_id.into(), turn.owner_id.into()).await?;
    let conversation = Id::from(turn.conversation_id);
    let client = format!("steer-{}", Id::from(steer.id));
    if groups::is_group(&s.db, conversation).await? {
        let link = links::Entity::find_by_id(turn.id)
            .one(&s.db)
            .await?
            .ok_or_else(ApiError::missing)?;
        let body: groups::MessageBody = serde_json::from_value(json!({
            "prompt": steer.text, "client_id": client, "agents": [Id::from(link.chat_agent_id)],
        }))
        .map_err(|_| invalid())?;
        groups::send_from(s.clone(), scope, conversation, body, origin).await?;
    } else {
        let body: Send = serde_json::from_value(json!({"prompt": steer.text, "client_id": client}))
            .map_err(|_| invalid())?;
        send(
            State(s.clone()),
            scope,
            Path((String::new(), conversation)),
            Json(body),
        )
        .await?;
    }
    Ok(())
}

/// Reconciles unfinished steers after their turn has ended.
pub(crate) async fn settle(s: &AppState) -> Result<()> {
    let pending = steers::Entity::find()
        .filter(steers::Column::State.is_in(["pending", "sending"]))
        .filter(Expr::cust("EXISTS (SELECT 1 FROM ai_turns t WHERE t.id = ai_turn_steers.turn_id AND t.state NOT IN ('queued','running','stopping','waiting'))"))
        .order_by_asc(steers::Column::CreatedAt)
        .order_by_asc(steers::Column::Id)
        .all(&s.db)
        .await?;
    for initial in pending {
        let tx = crate::variables::transaction(s, initial.workspace_id.into()).await?;
        let Some(turn) = turns::Entity::find_by_id(initial.turn_id).one(&tx).await? else {
            continue;
        };
        if active(&turn.state) || turn.state == "waiting" {
            continue;
        }
        let Some(steer) = steers::Entity::find_by_id(initial.id)
            .filter(steers::Column::State.is_in(["pending", "sending"]))
            .one(&tx)
            .await?
        else {
            continue;
        };
        let state = if steer.state == "pending" {
            "returned"
        } else {
            "unconfirmed"
        };
        let changed = super::queue::reconcile_steer(&tx, &steer, state).await?;
        if changed || state == "unconfirmed" {
            if save_outcome(s, &tx, steer, state, changed).await? {
                tx.commit().await?;
                s.wake_conversation(initial.conversation_id, WakeKind::State)
                    .await;
            }
            continue;
        }
        tx.rollback().await?;

        // A legacy pending steer was never handed over. Its client id makes
        // fallback idempotent across settlers and restarts.
        let state = match crate::members::ownership::with_token_origin(
            steer.api_token_origin != 0,
            enqueue(s, &turn, &steer),
        )
        .await
        {
            Ok(()) => "queued",
            Err(e) => {
                tracing::warn!(error = %e.1, steer = steer.id, "Cannot queue a steer after its turn ended");
                "failed"
            }
        };
        let tx = crate::variables::transaction(s, steer.workspace_id.into()).await?;
        let Some(steer) = steers::Entity::find_by_id(initial.id)
            .filter(steers::Column::State.eq("pending"))
            .one(&tx)
            .await?
        else {
            continue;
        };
        if save_outcome(s, &tx, steer, state, false).await? {
            tx.commit().await?;
            s.wake_conversation(initial.conversation_id, WakeKind::State)
                .await;
        }
    }
    Ok(())
}
