//! Messages for a running turn. They wait as `pending` until the turn's next
//! heartbeat hands them to the Runner; if the turn ends first, they become an
//! ordinary queued message instead of being lost.
use super::*;
use crate::entities::{ai_chat_turns as links, ai_turn_steers as steers};
use ferry_protocol::agent::Input;

/// The same ceiling as a message's text.
const TEXT_LIMIT: usize = 63 * 1024;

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
        return Err(error(StatusCode::CONFLICT, "conversations.steerUnsupported"));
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
    .exec(&s.db)
    .await?;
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

/// Pending steers of a running turn, marked delivered inside the heartbeat's
/// transaction and returned as Runner input. The caller saves `c`.
pub(super) async fn take(
    s: &AppState,
    tx: &impl ConnectionTrait,
    turn: &turns::Model,
    c: &mut conversations::Model,
) -> Result<Vec<Input>> {
    let pending = steers::Entity::find()
        .filter(steers::Column::TurnId.eq(turn.id))
        .filter(steers::Column::State.eq("pending"))
        .order_by_asc(steers::Column::Id)
        .all(tx)
        .await?;
    let mut inputs = Vec::with_capacity(pending.len());
    for mut steer in pending {
        record(tx, c, &steer, s.next_id()?, "delivered").await?;
        inputs.push(Input::Steer {
            text: steer.text.clone(),
        });
        steer.state = "delivered".into();
        steer.updated_at = db::now();
        steer.into_active_model().reset_all().update(tx).await?;
    }
    Ok(inputs)
}

/// Sends a steer as an ordinary message from the turn's owner to the same Agent.
async fn enqueue(s: &AppState, turn: &turns::Model, steer: &steers::Model) -> Result<()> {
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
        groups::send_message(State(s.clone()), scope, Path((String::new(), conversation)), Json(body)).await?;
    } else {
        let body: Send = serde_json::from_value(json!({"prompt": steer.text, "client_id": client}))
            .map_err(|_| invalid())?;
        send(State(s.clone()), scope, Path((String::new(), conversation)), Json(body)).await?;
    }
    Ok(())
}

/// Turns steers whose turn ended before taking them into queued messages.
/// A steer that cannot be queued either is recorded as failed.
pub(crate) async fn settle(s: &AppState) -> Result<()> {
    let pending = steers::Entity::find()
        .filter(steers::Column::State.eq("pending"))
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
        // Claim it, so two settlers never queue the same steer twice.
        let claimed = steers::Entity::update_many()
            .col_expr(steers::Column::State, sea_orm::sea_query::Expr::value("queued"))
            .col_expr(steers::Column::UpdatedAt, sea_orm::sea_query::Expr::value(db::now()))
            .filter(steers::Column::Id.eq(steer.id))
            .filter(steers::Column::State.eq("pending"))
            .exec(&s.db)
            .await?;
        if claimed.rows_affected != 1 {
            continue;
        }
        let state = match enqueue(s, &turn, &steer).await {
            Ok(()) => "queued",
            Err(e) => {
                tracing::warn!(error = %e.1, steer = steer.id, "Cannot queue a steer after its turn ended");
                steers::Entity::update_many()
                    .col_expr(steers::Column::State, sea_orm::sea_query::Expr::value("failed"))
                    .filter(steers::Column::Id.eq(steer.id))
                    .exec(&s.db)
                    .await?;
                "failed"
            }
        };
        let tx = crate::variables::transaction(s, steer.workspace_id.into()).await?;
        let Some(mut c) = conversations::Entity::find_by_id(steer.conversation_id).one(&tx).await? else {
            continue;
        };
        record(&tx, &mut c, &steer, s.next_id()?, state).await?;
        c.into_active_model().reset_all().update(&tx).await?;
        tx.commit().await?;
    }
    Ok(())
}
