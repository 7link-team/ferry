//! Deferred attempts for one conversation turn. Mutations take the workspace lock.
use super::*;
use crate::entities::{ai_calls as calls, ai_turn_retries as retries};
use sea_orm::{DatabaseTransaction, QueryTrait, sea_query::Expr};

pub(super) const WAITING: &str = "retry_wait";
const MAX_ATTEMPTS: i32 = 10;
const MAX_WAIT_MS: i64 = 30_000;

fn due_at(now: i64, attempts: i32, not_before: Option<i64>, deadline: Option<i64>) -> Option<i64> {
    let seconds = match attempts {
        0 => 5,
        1 => 8,
        2 => 12,
        3 => 18,
        4 => 25,
        5..MAX_ATTEMPTS => 30,
        _ => return None,
    };
    let due = std::cmp::max(
        now.saturating_add(seconds * 1000),
        not_before.unwrap_or(now),
    );
    (due <= now.saturating_add(MAX_WAIT_MS) && deadline.is_none_or(|end| due < end)).then_some(due)
}

async fn enabled(s: &AppState) -> Result<bool> {
    let live = crate::scheduler::nodes::live_for(s, db::now()).await?;
    Ok(!live.is_empty() && live.iter().all(|node| node.info["conversation_retry"] == 1))
}

pub(super) async fn defer(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    error: &ApiError,
    deadline: Option<i64>,
) -> Result<bool> {
    if row.purpose != "message"
        || error.2.as_ref().is_none_or(|message| {
            !matches!(
                message.key.as_str(),
                "upstream.rateLimited" | "upstream.unreachable"
            )
        })
        || !enabled(s).await?
    {
        return Ok(false);
    }
    let (tx, mut current, mut room) = run::leased(s, row, owner).await?;
    if current.state != "running" || room.state != "active" {
        return Ok(false);
    }
    run::api_authorized_in(&tx, &current, &room).await?;
    let recorded = calls::Entity::find()
        .filter(calls::Column::WorkspaceId.eq(current.workspace_id))
        .filter(calls::Column::ConversationTurnId.eq(current.id))
        .order_by_desc(calls::Column::Id)
        .one(&tx)
        .await?;
    let Some(recorded) = recorded.filter(|call| {
        matches!(
            call.state.as_str(),
            "rejected_rate_limit" | "not_dispatched"
        )
    }) else {
        return Ok(false);
    };
    let snapshot: Value = serde_json::from_str(&recorded.price_snapshot).map_err(|_| invalid())?;
    let round = snapshot["conversation_round"]
        .as_i64()
        .and_then(|round| i32::try_from(round).ok())
        .ok_or_else(invalid)?;
    let now = db::now();
    let previous = retries::Entity::find_by_id(current.id).one(&tx).await?;
    let mut retry = previous.clone().unwrap_or(retries::Model {
        turn_id: current.id,
        attempt_count: 0,
        round,
        predecessor_call_id: 0,
        kind: "automatic".into(),
        next_attempt_at: None,
        next_attempt_by: 0,
        deadline_at: deadline,
        deadline_by: 0,
        created_at: now,
        created_by: 0,
        updated_at: now,
        updated_by: 0,
    });
    if retry.predecessor_call_id == recorded.id {
        return Ok(false);
    }
    retry.round = round;
    retry.predecessor_call_id = recorded.id;
    retry.next_attempt_at = (retry.kind == "automatic")
        .then(|| {
            due_at(
                now,
                retry.attempt_count,
                snapshot["retry_not_before"].as_i64(),
                retry.deadline_at,
            )
        })
        .flatten();
    retry.next_attempt_by = 0;
    retry.updated_at = now;
    retry.updated_by = 0;
    let parked = retry.next_attempt_at.is_some();
    if previous.is_some() {
        retry.into_active_model().reset_all().update(&tx).await?;
    } else {
        retries::Entity::insert(retry.into_active_model())
            .exec(&tx)
            .await?;
    }
    if !parked {
        tx.commit().await?;
        return Ok(false);
    }
    current.state = WAITING.into();
    current.error = error.stored();
    current.lease_owner.clear();
    current.expires_at = 0;
    current.version += 1;
    current.updated_at = now;
    current.into_active_model().reset_all().update(&tx).await?;
    room.version += 1;
    room.updated_at = now;
    room.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, WakeKind::State)
        .await;
    Ok(true)
}

pub(super) async fn due(tx: &DatabaseTransaction, turn: i64) -> Result<Option<retries::Model>> {
    use sea_orm::sea_query::ExprTrait;
    Ok(retries::Entity::find_by_id(turn)
        .filter(
            Expr::col(retries::Column::NextAttemptAt).lte(db::now_expr(tx.get_database_backend())),
        )
        .one(tx)
        .await?)
}

pub(super) async fn claimed(tx: &DatabaseTransaction, mut retry: retries::Model) -> Result<()> {
    if retry.kind == "automatic" {
        retry.attempt_count += 1;
    }
    retry.next_attempt_at = None;
    retry.next_attempt_by = 0;
    retry.updated_at = db::now();
    retry.updated_by = 0;
    retry.into_active_model().reset_all().update(tx).await?;
    Ok(())
}

pub(super) async fn clear(tx: &DatabaseTransaction, turn: i64, superseded: bool) -> Result<()> {
    let mut update = retries::Entity::update_many()
        .col_expr(retries::Column::NextAttemptAt, Expr::value(None::<i64>))
        .col_expr(retries::Column::NextAttemptBy, Expr::value(0_i64))
        .col_expr(retries::Column::UpdatedAt, Expr::value(db::now()))
        .col_expr(retries::Column::UpdatedBy, Expr::value(0_i64))
        .filter(retries::Column::TurnId.eq(turn));
    if superseded {
        update = update.col_expr(retries::Column::Kind, Expr::value("superseded"));
    }
    update.exec(tx).await?;
    Ok(())
}

/// The send receipt has already been checked. Abandon only this actor's waiting
/// turn for the same target. API history already contains the original input.
pub(super) async fn supersede(
    tx: &DatabaseTransaction,
    room: i64,
    actor: Id,
    agent_ids: Option<Vec<i64>>,
) -> Result<()> {
    use crate::entities::{ai_chat_messages as messages, ai_chat_turns as links};
    let mut waiting = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(room))
        .filter(turns::Column::State.eq(WAITING));
    if let Some(ids) = agent_ids {
        // A group turn runs as the room Agent's sponsor, not the sender.
        waiting = waiting.filter(
            turns::Column::Id.in_subquery(
                links::Entity::find()
                    .select_only()
                    .column(links::Column::Id)
                    .filter(links::Column::ConversationId.eq(room))
                    .filter(links::Column::ChatAgentId.is_in(ids))
                    .filter(
                        links::Column::MessageId.in_subquery(
                            messages::Entity::find()
                                .select_only()
                                .column(messages::Column::Id)
                                .filter(messages::Column::ConversationId.eq(room))
                                .filter(messages::Column::OwnerId.eq(actor))
                                .filter(messages::Column::Role.eq("user"))
                                .into_query(),
                        ),
                    )
                    .into_query(),
            ),
        );
    } else {
        waiting = waiting.filter(turns::Column::OwnerId.eq(actor));
    }
    for mut turn in waiting.all(tx).await? {
        clear(tx, turn.id, true).await?;
        turn.state = "cancelled".into();
        turn.error.clear();
        turn.version += 1;
        turn.updated_at = db::now();
        turn.into_active_model().reset_all().update(tx).await?;
    }
    Ok(())
}

async fn resumable_call(
    conn: &impl ConnectionTrait,
    row: &turns::Model,
    retry: &retries::Model,
) -> Result<Option<calls::Model>> {
    if !matches!(row.state.as_str(), "failed" | "cancelled") || retry.kind == "superseded" {
        return Ok(None);
    }
    let last = calls::Entity::find()
        .filter(calls::Column::WorkspaceId.eq(row.workspace_id))
        .filter(calls::Column::ConversationTurnId.eq(row.id))
        .order_by_desc(calls::Column::Id)
        .one(conn)
        .await?;
    let Some(call) = last.filter(|call| {
        call.id == retry.predecessor_call_id
            && matches!(
                call.state.as_str(),
                "rejected_rate_limit" | "not_dispatched"
            )
    }) else {
        return Ok(None);
    };
    use crate::entities::ai_chat_turns as links;
    let mut newer = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(row.conversation_id))
        .filter(turns::Column::Id.gt(row.id));
    if let Some(link) = links::Entity::find_by_id(row.id).one(conn).await? {
        newer = newer.filter(
            turns::Column::Id.in_subquery(
                links::Entity::find()
                    .select_only()
                    .column(links::Column::Id)
                    .filter(links::Column::ChatAgentId.eq(link.chat_agent_id))
                    .into_query(),
            ),
        );
    }
    Ok(newer.one(conn).await?.is_none().then_some(call))
}

fn manual_after(call: &calls::Model) -> Result<Option<i64>> {
    let snapshot: Value = serde_json::from_str(&call.price_snapshot).map_err(|_| invalid())?;
    Ok(snapshot["retry_not_before"].as_i64())
}

pub(super) async fn decorate(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    scope: &Scope,
    ids: &[i64],
    values: &mut [Value],
) -> Result<()> {
    let mut saved: HashMap<_, _> = retries::Entity::find()
        .filter(retries::Column::TurnId.is_in(ids.iter().copied()))
        .all(conn)
        .await?
        .into_iter()
        .map(|retry| (retry.turn_id, retry))
        .collect();
    for (id, value) in ids.iter().zip(values) {
        let Some(retry) = saved.remove(id) else {
            continue;
        };
        let Some(row) = turns::Entity::find_by_id(*id).one(conn).await? else {
            continue;
        };
        let allowed = c.state == "active"
            && row.owner_id == i64::from(scope.user.id)
            && scope.require("conversations.run").is_ok();
        let resumable = if allowed && scope.require("credentials.use").is_ok() {
            resumable_call(conn, &row, &retry).await?
        } else {
            None
        };
        value["retry"] = json!({
            "next_attempt_at": retry.next_attempt_at,
            "attempt": std::cmp::min(retry.attempt_count + 1, MAX_ATTEMPTS),
            "max_attempts": MAX_ATTEMPTS,
            "can_cancel": allowed && row.state == WAITING,
            "can_retry": resumable.is_some(),
            "manual_after": resumable.as_ref().map(manual_after).transpose()?.flatten(),
        });
    }
    Ok(())
}

pub(super) async fn manual(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, id)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    scope.require("credentials.use")?;
    if !enabled(&s).await? {
        return Err(conflict());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut c = find(&tx, &scope, room).await?;
    let mut row = find_turn(&tx, &c, id).await?;
    if c.state != "active" || row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    run::api_authorized_in(&tx, &row, &c).await?;
    let mut retry = retries::Entity::find_by_id(row.id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let Some(call) = resumable_call(&tx, &row, &retry).await? else {
        return Err(conflict());
    };
    if manual_after(&call)?.is_some_and(|time| time > db::now()) {
        return Err(error(StatusCode::TOO_MANY_REQUESTS, "upstream.rateLimited"));
    }
    let resources = crate::accounts::resource_policy::load(&tx).await?;
    let now = db::now();
    retry.kind = "manual".into();
    retry.next_attempt_at = Some(now);
    retry.next_attempt_by = scope.user.id.into();
    retry.deadline_at = resources.task_timeout_seconds.map(|seconds| {
        now.saturating_add(i64::try_from(seconds.saturating_mul(1000)).unwrap_or(i64::MAX))
    });
    retry.deadline_by = scope.user.id.into();
    retry.updated_at = now;
    retry.updated_by = scope.user.id.into();
    retry.into_active_model().reset_all().update(&tx).await?;
    row.state = WAITING.into();
    row.lease_owner.clear();
    row.version += 1;
    row.updated_at = now;
    row.into_active_model().reset_all().update(&tx).await?;
    c.version += 1;
    c.updated_at = now;
    c.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    s.wake_conversation(room.into(), WakeKind::State).await;
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increases_wait_with_a_ten_attempt_limit_and_honors_expiry() {
        let waits: Vec<_> = (0..=10)
            .filter_map(|n| due_at(1000, n, None, None))
            .collect();
        assert_eq!(
            waits,
            [
                6000, 9000, 13000, 19000, 26000, 31000, 31000, 31000, 31000, 31000
            ]
        );
        assert_eq!(due_at(1000, 0, Some(22_000), None), Some(22_000));
        assert_eq!(due_at(1000, 0, Some(31_001), None), None);
        assert_eq!(due_at(1000, 0, None, Some(6000)), None);
    }
}
