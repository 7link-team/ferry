use super::tests::{seeded, sent};
use super::*;
use crate::agents::tests::admin;
use crate::entities::ai_turn_steers as steers_rows;
use ferry_protocol::agent::Input;

async fn steer(s: &AppState, scope: Scope, id: Id, turn: Id, text: &str) -> Result<Value> {
    steers::create(
        State(s.clone()),
        scope,
        Path(("1".into(), id, turn)),
        Json(serde_json::from_value(json!({ "text": text })).unwrap()),
    )
    .await
    .map(|(status, Json(v))| {
        assert_eq!(status, StatusCode::ACCEPTED);
        v
    })
}

fn steerable_host() {
    crate::hosts::runner::TEST_STEER_HOSTS
        .lock()
        .unwrap()
        .insert(Id::from(1));
}

async fn steer_events(s: &AppState, id: Id) -> Vec<Value> {
    events::Entity::find()
        .filter(events::Column::ConversationId.eq(i64::from(id)))
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| serde_json::from_str::<Value>(&e.payload).ok())
        .filter(|e| e["type"] == "steer")
        .collect()
}

#[tokio::test]
async fn steer_requires_turn_owner_and_running() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "owner").await;
    let queued = steer(&s, admin(1), id, turn, "faster").await.unwrap_err();
    assert_eq!(queued.0, StatusCode::CONFLICT, "not running yet");
    run::claim(&s, turn).await.unwrap().unwrap();
    let mut stranger = admin(1);
    stranger.user.id = 9.into();
    let hidden = steer(&s, stranger, id, turn, "faster").await.unwrap_err();
    assert_eq!(hidden.0, StatusCode::NOT_FOUND);
    let accepted = steer(&s, admin(1), id, turn, "faster").await.unwrap();
    assert_eq!(accepted["state"], "pending");
    assert!(accepted["id"].is_string());
}

#[tokio::test]
async fn steer_rejected_when_runner_lacks_capability() {
    let (_dir, s, id) = seeded().await;
    let c = conversations::Entity::find_by_id(i64::from(id))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut config: Value = serde_json::from_str(&c.config).unwrap();
    config["host_id"] = json!("424242");
    let mut active = c.into_active_model();
    active.config = sea_orm::Set(config.to_string());
    active.update(&s.db).await.unwrap();
    let turn = sent(&s, id, "old-runner").await;
    run::claim(&s, turn).await.unwrap().unwrap();
    let error = steer(&s, admin(1), id, turn, "faster").await.unwrap_err();
    assert_eq!(error.0, StatusCode::CONFLICT);
    assert_eq!(error.2.unwrap().key, "conversations.steerUnsupported");
    assert_eq!(
        steers_rows::Entity::find().filter(steers_rows::Column::TurnId.eq(i64::from(turn))).count(&s.db).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn pending_steer_is_delivered_as_input_and_evented() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "deliver").await;
    let (row, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    let created = steer(&s, admin(1), id, turn, "also check the tests").await.unwrap();
    let (stop, inputs) = run::heartbeat(&s, &row, &owner).await.unwrap();
    assert!(!stop);
    assert!(
        inputs.iter().any(|i| matches!(i, Input::Steer { text } if text == "also check the tests")),
        "{inputs:?}"
    );
    let stored = steers_rows::Entity::find().filter(steers_rows::Column::TurnId.eq(i64::from(turn))).one(&s.db).await.unwrap().unwrap();
    assert_eq!(stored.state, "delivered");
    let events = steer_events(&s, id).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["state"], "delivered");
    assert_eq!(events[0]["text"], "also check the tests");
    assert_eq!(events[0]["steer_id"], created["id"]);
    // Sent once.
    let (_, again) = run::heartbeat(&s, &row, &owner).await.unwrap();
    assert!(!again.iter().any(|i| matches!(i, Input::Steer { .. })));
}

#[tokio::test]
async fn steer_pending_when_turn_ends_becomes_queued_message() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "late").await;
    run::claim(&s, turn).await.unwrap().unwrap();
    steer(&s, admin(1), id, turn, "one more thing").await.unwrap();
    turns::Entity::update_many()
        .col_expr(turns::Column::State, sea_orm::sea_query::Expr::value("completed"))
        .filter(turns::Column::Id.eq(i64::from(turn)))
        .exec(&s.db)
        .await
        .unwrap();
    steers::settle(&s).await.unwrap();
    let stored = steers_rows::Entity::find().filter(steers_rows::Column::TurnId.eq(i64::from(turn))).one(&s.db).await.unwrap().unwrap();
    assert_eq!(stored.state, "queued");
    let queued = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(i64::from(id)))
        .filter(turns::Column::State.eq("queued"))
        .all(&s.db)
        .await
        .unwrap();
    assert_eq!(queued.len(), 1);
    assert!(queued[0].prompt.contains("one more thing"), "{}", queued[0].prompt);
    let events = steer_events(&s, id).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["state"], "queued");
    // Settling again does nothing.
    steers::settle(&s).await.unwrap();
    assert_eq!(steer_events(&s, id).await.len(), 1);
}

#[tokio::test]
async fn steer_text_limits() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "limits").await;
    run::claim(&s, turn).await.unwrap().unwrap();
    for text in ["", "   ", &"x".repeat(63 * 1024 + 1)] {
        let error = steer(&s, admin(1), id, turn, text).await.unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST, "{}", text.len());
    }
    steer(&s, admin(1), id, turn, &"x".repeat(63 * 1024)).await.unwrap();
}

#[tokio::test]
async fn room_steer_after_turn_ends_goes_to_the_same_agent() {
    use crate::entities::ai_chat_turns as links;
    steerable_host();
    let (_dir, s, id, owner, _member, running, _target) = super::tests::running_caller_and_target().await;
    steer(&s, owner, id, running.id.into(), "and the docs").await.unwrap();
    turns::Entity::update_many()
        .col_expr(turns::Column::State, sea_orm::sea_query::Expr::value("completed"))
        .filter(turns::Column::Id.eq(running.id))
        .exec(&s.db)
        .await
        .unwrap();
    steers::settle(&s).await.unwrap();
    let agent = links::Entity::find_by_id(running.id).one(&s.db).await.unwrap().unwrap().chat_agent_id;
    let queued = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(i64::from(id)))
        .filter(turns::Column::State.eq("queued"))
        .all(&s.db)
        .await
        .unwrap();
    let mut found = false;
    for turn in queued {
        let link = links::Entity::find_by_id(turn.id).one(&s.db).await.unwrap().unwrap();
        if turn.prompt.contains("and the docs") {
            assert_eq!(link.chat_agent_id, agent, "same room Agent");
            found = true;
        }
    }
    assert!(found);
    assert_eq!(steer_events(&s, id).await[0]["state"], "queued");
}
