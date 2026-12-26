//! Messages for a running turn. They wait as `pending` until the turn's
//! dispatch loop hands them to the Runner (`sending`, then `delivered`); if the
//! turn ends first, they become an ordinary queued message instead of being lost.
use super::*;
use crate::entities::{ai_chat_turns as links, ai_turn_steers as steers};

/// The same ceiling as a message's text.
const TEXT_LIMIT: usize = 63 * 1024;
/// Steers one turn accepts; past this, send a new message instead.
pub(super) const STEER_LIMIT: u64 = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    text: String,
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
    if row.state != "running" {
        return Err(error(StatusCode::CONFLICT, "conversations.steerEnded"));
    }
    if !runs::steerable(&s, &c, &row).await {
        return Err(error(
            StatusCode::CONFLICT,
            "conversations.steerUnsupported",
        ));
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let row = find_turn(&tx, &c, turn).await?;
    if row.state != "running" || row.owner_id != i64::from(scope.user.id) {
        return Err(conflict());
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
    let now = db::now();
    steers::Entity::insert(
        steers::Model {
            id: steer_id.into(),
            workspace_id: row.workspace_id,
            conversation_id: c.id,
            turn_id: row.id,
            text: body.text,
            state: "pending".into(),
            created_at: now,
            created_by: scope.user.id.into(),
            updated_at: now,
            updated_by: scope.user.id.into(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"id": steer_id, "state": "pending"})),
    ))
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
    events::Entity::insert(
        events::Model {
            id: id.into(),
            workspace_id: steer.workspace_id,
            conversation_id: c.id,
            turn_id: steer.turn_id,
            sequence: c.next_sequence,
            payload: json!({"type":"steer","steer_id":Id::from(steer.id),"text":steer.text,"state":state}).to_string(),
            created_at: db::now(),
        }
        .into_active_model(),
    )
    .exec(conn)
    .await?;
    Ok(())
}

/// Claims the pending steers of a running turn for the dispatch loop. They stay
/// "sending" until handed to the Runner; none is reported delivered before that.
pub(super) async fn take(s: &AppState, turn: i64) -> Result<Vec<(i64, String)>> {
    let row = turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    if Box::pin(admission::managed(&tx, row.conversation_id)).await? {
        let current = turns::Entity::find_by_id(turn)
            .filter(turns::Column::State.eq("running"))
            .one(&tx)
            .await?
            .ok_or_else(conflict)?;
        Box::pin(admission::dispatch(&tx, &current)).await?;
    }
    let pending = steers::Entity::find()
        .filter(steers::Column::TurnId.eq(turn))
        .filter(steers::Column::State.eq("pending"))
        .order_by_asc(steers::Column::Id)
        .all(&tx)
        .await?;
    let mut out = Vec::with_capacity(pending.len());
    for steer in pending {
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

/// The steer reached the Runner: mark it delivered and tell the timeline.
pub(super) async fn delivered(s: &AppState, id: i64) -> Result<()> {
    let Some(mut steer) = steers::Entity::find_by_id(id).one(&s.db).await? else {
        return Ok(());
    };
    let tx = crate::variables::transaction(s, steer.workspace_id.into()).await?;
    let Some(mut c) = conversations::Entity::find_by_id(steer.conversation_id)
        .one(&tx)
        .await?
    else {
        return Ok(());
    };
    if Box::pin(admission::managed(&tx, c.id)).await? {
        steer = steers::Entity::find_by_id(id)
            .filter(steers::Column::ConversationId.eq(c.id))
            .filter(steers::Column::State.eq("sending"))
            .one(&tx)
            .await?
            .ok_or_else(conflict)?;
    }
    record(&tx, &mut c, &steer, s.next_id()?, "delivered").await?;
    c.into_active_model().reset_all().update(&tx).await?;
    steer.state = "delivered".into();
    steer.updated_at = db::now();
    let conversation_id = steer.conversation_id;
    steer.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    s.wake_conversation(conversation_id, WakeKind::State).await;
    Ok(())
}

/// Steers taken but never handed over go back to pending, for settle to queue.
pub(super) async fn release(s: &AppState, turn: i64) -> Result<()> {
    let Some(row) = turns::Entity::find_by_id(turn).one(&s.db).await? else {
        return Ok(());
    };
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    steers::Entity::update_many()
        .col_expr(
            steers::Column::State,
            sea_orm::sea_query::Expr::value("pending"),
        )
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

/// Turns steers whose turn ended before taking them into queued messages.
/// A steer that cannot be queued either is recorded as failed.
pub(crate) async fn settle(s: &AppState) -> Result<()> {
    let pending = steers::Entity::find()
        .filter(steers::Column::State.is_in(["pending", "sending"]))
        .order_by_asc(steers::Column::Id)
        .all(&s.db)
        .await?;
    for steer in pending {
        let Some(turn) = turns::Entity::find_by_id(steer.turn_id).one(&s.db).await? else {
            continue;
        };
        if active(&turn.state) {
            continue;
        }
        // Queue first: the message is idempotent by the steer's client id, so a
        // crash before the mark below only repeats it. Then exactly one settler
        // moves the steer on and records it.
        let state = match enqueue(s, &turn, &steer).await {
            Ok(()) => "queued",
            Err(e) => {
                tracing::warn!(error = %e.1, steer = steer.id, "Cannot queue a steer after its turn ended");
                "failed"
            }
        };
        let tx = crate::variables::transaction(s, steer.workspace_id.into()).await?;
        let claimed = steers::Entity::update_many()
            .col_expr(
                steers::Column::State,
                sea_orm::sea_query::Expr::value(state),
            )
            .col_expr(
                steers::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(db::now()),
            )
            .filter(steers::Column::Id.eq(steer.id))
            .filter(steers::Column::State.eq(steer.state.clone()))
            .exec(&tx)
            .await?;
        if claimed.rows_affected != 1 {
            continue;
        }
        let Some(mut c) = conversations::Entity::find_by_id(steer.conversation_id)
            .one(&tx)
            .await?
        else {
            continue;
        };
        record(&tx, &mut c, &steer, s.next_id()?, state).await?;
        c.into_active_model().reset_all().update(&tx).await?;
        tx.commit().await?;
        s.wake_conversation(steer.conversation_id, WakeKind::State)
            .await;
    }
    Ok(())
}
