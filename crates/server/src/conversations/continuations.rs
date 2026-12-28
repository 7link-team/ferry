//! Manual recovery after the Runner proved that the native session rejected resume.
use super::*;

pub(super) fn native_session_missing(turn: &turns::Model) -> bool {
    turn.purpose == "message"
        && turn.state == "failed"
        && !turn.native_session_id.is_empty()
        && turn.candidate_session.is_empty()
        && crate::i18n::decode_stored(&turn.error).is_some_and(|message| {
            message.key == "execution.cliFailed"
                && message
                    .children
                    .get("cause")
                    .is_some_and(|cause| cause.key == "workflow.agentCause.native_session_missing")
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Continue {
    client_id: String,
}

pub(super) async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, stop)): Path<(String, Id, Id)>,
    Json(body): Json<Continue>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.run")?;
    scope.require("conversations.update")?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let actor = i64::from(scope.user.id);
    if c.owner_id != actor || groups::is_group(&tx, id).await? {
        return Err(ApiError::missing());
    }
    let source = find_turn(&tx, &c, stop).await?;
    if source.owner_id != actor || !native_session_missing(&source) {
        return Err(conflict());
    }
    let attachments = serde_json::from_str(&source.attachments).map_err(|_| invalid())?;
    let send = Send {
        draft_version: None,
        prompt: source.prompt,
        client_id: body.client_id,
        attachments,
        reply_to: Some(stop),
    };
    check_message(&send.prompt, &send.client_id, &send.attachments)?;
    check_message_resources(&send.prompt, &send.attachments, &resources)?;
    let duplicate = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::ClientId.eq(&send.client_id))
        .one(&tx)
        .await?
        .is_some();
    if duplicate {
        let receipt = send_in(&s, &tx, &scope, id, send, &resources).await?;
        return Ok((StatusCode::OK, Json(json!({"id":receipt.message}))));
    }
    let newer = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::Id.gt(stop))
        .count(&tx)
        .await?;
    if newer != 0 || c.state != "interrupted" {
        return Err(conflict());
    }
    let cursor = events::Entity::find()
        .filter(events::Column::ConversationId.eq(id))
        .filter(events::Column::TurnId.eq(stop))
        .order_by_desc(events::Column::Sequence)
        .one(&tx)
        .await?
        .map(|event| event.sequence);
    recover_in(&tx, &scope, id).await?;
    let receipt = send_in(&s, &tx, &scope, id, send, &resources).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "continue",
        "conversations",
        &id,
        json!({"stop_turn_id": stop, "stop_sequence": cursor, "turn_id": receipt.message}),
    )
    .await?;
    tx.commit().await?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    Ok((StatusCode::ACCEPTED, Json(json!({"id":receipt.message}))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::admin;
    use crate::conversations::tests::{seeded, sent};
    use ferry_protocol::agent::Outcome;

    #[tokio::test]
    async fn confirmed_missing_session_continues_once_from_its_latest_stop() {
        let (_dir, s, room) = seeded().await;
        let mut conversation = find(&s.db, &admin(1), room).await.unwrap();
        conversation.native_session_id = "missing-test-session".into();
        conversation
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let stop = sent(&s, room, "first").await;
        let (row, _, worker) = run::claim(&s, stop).await.unwrap().unwrap();
        let request = |client: &str| {
            create(
                State(s.clone()),
                admin(1),
                Path(("1".to_string(), room, stop)),
                Json(Continue {
                    client_id: client.to_owned(),
                }),
            )
        };
        assert!(request("continue").await.is_err());
        let failure =
            crate::i18n::store_message(&Message::new("execution.cliFailed").with_message(
                "cause",
                Message::new("workflow.agentCause.native_session_missing"),
            ));
        run::finish(&s, &row, &worker, Some(Outcome::Failed), &failure, true)
            .await
            .unwrap();
        let (status, Json(first)) = request("continue").await.unwrap();
        assert_eq!(status, StatusCode::ACCEPTED);
        let (status, Json(second)) = request("continue").await.unwrap();
        assert_eq!((status, second), (StatusCode::OK, first.clone()));
        assert!(request("another").await.is_err());

        let next: Id = serde_json::from_value(first["id"].clone()).unwrap();
        let turn = turns::Entity::find_by_id(next)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(turn.prompt, row.prompt);
        assert_eq!(turn.state, "queued");
        assert!(turn.native_session_id.is_empty());
        let message = crate::entities::ai_chat_messages::Entity::find_by_id(next)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.reply_to, Some(i64::from(stop)));
    }
}
