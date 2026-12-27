//! Personal, one-time reminders in the conversation that created them.
use super::*;
use crate::entities::ai_chat_reminders as reminders;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/{workspace}/conversations/{id}/reminders/{reminder}",
        axum::routing::patch(change),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReminderBody {
    title: String,
    due_at: String,
}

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
            "/conversations/{}/reminders",
            Id::from(turn.conversation_id)
        )
    {
        return Err(ApiError::forbidden());
    }
    let body: ReminderBody = serde_json::from_value(body).map_err(|_| invalid())?;
    let title = body.title.trim();
    if title.is_empty() || title.len() > 256 || title.chars().any(char::is_control) {
        return Err(invalid());
    }
    let due_at = chrono::DateTime::parse_from_rfc3339(&body.due_at)
        .map_err(|_| invalid())?
        .timestamp_millis();
    let (tx, current, mut room) = run::leased(s, turn, lease_owner).await?;
    if current.state != "running" || room.state != "active" {
        return Err(conflict());
    }
    let scope =
        Scope::for_actor_in(&tx, current.workspace_id.into(), current.owner_id.into()).await?;
    scope.require("conversations.run")?;
    find(&tx, &scope, room.id.into()).await?;
    let execution = groups::execution(&tx, &current, room.clone()).await?;
    usable(&tx, &scope, execution.agent_id.into()).await?;
    if let Some(prior) = reminders::Entity::find()
        .filter(reminders::Column::TurnId.eq(current.id))
        .filter(reminders::Column::RequestId.eq(request_id))
        .one(&tx)
        .await?
    {
        if prior.title != title || prior.requested_due_at != due_at {
            return Err(conflict());
        }
        return Ok(view(&prior));
    }
    let now = db::now();
    if due_at <= now {
        return Err(bad("conversations.reminderFuture"));
    }
    let record = reminders::Model {
        id: s.next_id()?.into(),
        workspace_id: room.workspace_id,
        conversation_id: room.id,
        turn_id: current.id,
        request_id: request_id.into(),
        title: title.into(),
        state: "scheduled".into(),
        requested_due_at: due_at,
        requested_due_by: scope.user.id.into(),
        due_at,
        due_by: scope.user.id.into(),
        created_at: now,
        created_by: scope.user.id.into(),
        triggered_at: 0,
        triggered_by: 0,
        updated_at: now,
        updated_by: scope.user.id.into(),
        version: 1,
    };
    let result = view(&record);
    reminders::Entity::insert(record.into_active_model())
        .exec(&tx)
        .await?;
    room.version += 1;
    room.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    Ok(result)
}

fn view(row: &reminders::Model) -> Value {
    json!({"id":Id::from(row.id),"title":row.title,"state":row.state,"due_at":row.due_at,
        "triggered_at":row.triggered_at,"version":row.version})
}

pub(super) async fn list(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    room: Id,
) -> Result<Vec<Value>> {
    if crate::platform_tools::current_agent().is_some() {
        return Ok(vec![]);
    }
    Ok(reminders::Entity::find()
        .filter(reminders::Column::ConversationId.eq(room))
        .filter(reminders::Column::CreatedBy.eq(scope.user.id))
        .order_by_asc(reminders::Column::DueAt)
        .all(conn)
        .await?
        .iter()
        .map(view)
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Snooze,
    Cancel,
    Complete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeBody {
    operation: Operation,
    version: i64,
}

/// Update one personal reminder with optimistic concurrency.
async fn change(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, reminder)): Path<(String, Id, Id)>,
    Json(body): Json<ChangeBody>,
) -> Result<Json<Value>> {
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut room = find(&tx, &scope, id).await?;
    let mut row = reminders::Entity::find_by_id(reminder)
        .filter(reminders::Column::ConversationId.eq(id))
        .filter(reminders::Column::CreatedBy.eq(scope.user.id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if row.version != body.version || !matches!(row.state.as_str(), "due" | "scheduled") {
        return Err(conflict());
    }
    let now = db::now();
    row.state = match body.operation {
        Operation::Snooze => {
            row.due_at = row.due_at.max(now).saturating_add(3_600_000);
            row.due_by = scope.user.id.into();
            "scheduled"
        }
        Operation::Cancel => "cancelled",
        Operation::Complete if row.state == "due" => "completed",
        Operation::Complete => return Err(conflict()),
    }
    .into();
    row.updated_by = scope.user.id.into();
    row.updated_at = now;
    row.version += 1;
    let result = view(&row);
    row.into_active_model().reset_all().update(&tx).await?;
    room.version += 1;
    room.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "update_reminder",
        "conversations",
        &id,
        result.clone(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(result))
}

pub(super) async fn sweep(s: &AppState) -> Result<()> {
    let now = db::now();
    let due = reminders::Entity::find()
        .filter(reminders::Column::State.eq("scheduled"))
        .filter(reminders::Column::DueAt.lte(now))
        .order_by_asc(reminders::Column::DueAt)
        .limit(100)
        .all(&s.db)
        .await?;
    for selected in due {
        // One broken row must not stop the others from being delivered.
        if let Err(error) = deliver(s, &selected, now).await {
            tracing::warn!(%error, reminder = selected.id, "Cannot deliver reminder");
        }
    }
    Ok(())
}

async fn deliver(s: &AppState, selected: &reminders::Model, now: i64) -> Result<()> {
    let tx = crate::variables::transaction(s, selected.workspace_id.into()).await?;
    let Some(mut row) = reminders::Entity::find_by_id(selected.id)
        .filter(reminders::Column::State.eq("scheduled"))
        .filter(reminders::Column::DueAt.lte(now))
        .one(&tx)
        .await?
    else {
        return Ok(());
    };
    // A reminder only reaches someone who can still open the conversation.
    let room = match Scope::for_actor_in(&tx, row.workspace_id.into(), row.created_by.into()).await
    {
        Ok(scope) => find(&tx, &scope, row.conversation_id.into())
            .await
            .ok()
            .filter(|room| room.state == "active"),
        Err(_) => None,
    };
    if let Some(c) = &room {
        Box::pin(admission::message(&tx, c)).await?;
    }
    let reachable = room.is_some();
    row.state = if reachable { "due" } else { "cancelled" }.into();
    row.triggered_at = if reachable { now } else { 0 };
    row.triggered_by = 0;
    row.updated_at = now;
    row.updated_by = 0;
    row.version += 1;
    row.into_active_model().reset_all().update(&tx).await?;
    if let Some(mut room) = room {
        room.version += 1;
        room.into_active_model().reset_all().update(&tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn delete(conn: &impl ConnectionTrait, room: Id) -> Result<()> {
    reminders::Entity::delete_many()
        .filter(reminders::Column::ConversationId.eq(room))
        .exec(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reminder_delivers_once_and_rejects_stale_and_foreign_changes() {
        let (_dir, s, room, owner, member, turn, _) =
            super::super::tests::running_caller_and_target().await;
        let path = format!("/conversations/{room}/reminders");
        let due = chrono::DateTime::from_timestamp_millis(db::now() + 120_000)
            .unwrap()
            .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap());
        let request = json!({"title":"Check result","due_at":due.to_rfc3339()});
        let first = propose(
            &s,
            &turn,
            &turn.lease_owner,
            "reminder",
            &path,
            request.clone(),
        )
        .await
        .unwrap();
        let repeat = propose(&s, &turn, &turn.lease_owner, "reminder", &path, request)
            .await
            .unwrap();
        assert_eq!(first, repeat);
        assert_eq!(first["due_at"], due.timestamp_millis());
        let id: Id = serde_json::from_value(first["id"].clone()).unwrap();
        let attempt = |scope, operation, version| {
            change(
                State(s.clone()),
                scope,
                Path(("1".into(), room, id)),
                Json(ChangeBody { operation, version }),
            )
        };
        assert!(
            matches!(attempt(member.clone(), Operation::Cancel, 1).await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        assert!(list(&s.db, &member, room).await.unwrap().is_empty());
        let mut row = reminders::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        row.due_at = db::now() - 1;
        row.into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let (one, two) = tokio::join!(sweep(&s), sweep(&s));
        one.unwrap();
        two.unwrap();
        let state = list(&s.db, &owner, room).await.unwrap();
        assert_eq!(state[0]["state"], "due");
        assert_eq!(state[0]["version"], 2);
        assert!(state[0]["triggered_at"].as_i64().unwrap() > 0);
        let Json(snoozed) = attempt(owner.clone(), Operation::Snooze, 2).await.unwrap();
        assert_eq!(snoozed["state"], "scheduled");
        assert!(snoozed["due_at"].as_i64().unwrap() > db::now());
        assert!(
            matches!(attempt(owner.clone(), Operation::Cancel, 2).await, Err(error) if error.0 == StatusCode::CONFLICT)
        );
        let Json(cancelled) = attempt(owner, Operation::Cancel, 3).await.unwrap();
        assert_eq!(cancelled["state"], "cancelled");
    }

    #[tokio::test]
    async fn sweep_skips_a_broken_reminder_and_cancels_one_nobody_can_open() {
        let (_dir, s, room, owner, _member, turn, _) =
            super::super::tests::running_caller_and_target().await;
        let path = format!("/conversations/{room}/reminders");
        let due = chrono::DateTime::from_timestamp_millis(db::now() + 120_000)
            .unwrap()
            .with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
        let mut ids = vec![];
        for title in ["Lost room", "Kept room"] {
            let made = propose(
                &s,
                &turn,
                &turn.lease_owner,
                title,
                &path,
                json!({"title":title,"due_at":due.to_rfc3339()}),
            )
            .await
            .unwrap();
            ids.push(serde_json::from_value::<Id>(made["id"].clone()).unwrap());
        }
        for (index, id) in ids.iter().enumerate() {
            let mut row = reminders::Entity::find_by_id(*id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            row.due_at = db::now() - 10 + index as i64;
            if index == 0 {
                // Its conversation no longer exists.
                row.conversation_id = 424242;
            }
            row.into_active_model()
                .reset_all()
                .update(&s.db)
                .await
                .unwrap();
        }
        sweep(&s).await.unwrap();
        let lost = reminders::Entity::find_by_id(ids[0])
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lost.state, "cancelled");
        assert_eq!(lost.triggered_at, 0);
        let state = list(&s.db, &owner, room).await.unwrap();
        assert_eq!(state[0]["state"], "due", "{state:?}");
    }
}
