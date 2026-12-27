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
        steers_rows::Entity::find()
            .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
            .count(&s.db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn heartbeat_leaves_steers_for_the_dispatch_loop() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "admission").await;
    let (row, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    steer(&s, admin(1), id, turn, "early").await.unwrap();
    // Admission and lease renewal heartbeats must not consume a steer.
    let (_, inputs) = run::heartbeat(&s, &row, &owner).await.unwrap();
    assert!(
        !inputs.iter().any(|i| matches!(i, Input::Steer { .. })),
        "{inputs:?}"
    );
    let stored = steers_rows::Entity::find()
        .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "pending");
    assert!(steer_events(&s, id).await.is_empty());
}

#[tokio::test]
async fn a_token_steer_is_rejected_when_the_turn_is_on_a_member() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "machine").await;
    let (_, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    crate::members::ownership::with_token_origin(
        true,
        steer(&s, admin(1), id, turn, "token input"),
    )
    .await
    .unwrap();
    steer(&s, admin(1), id, turn, "session input")
        .await
        .unwrap();
    let taken = steers::take(&s, turn.into(), &owner, true).await.unwrap();
    assert_eq!(
        taken
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        ["session input"]
    );
    let refused = steers_rows::Entity::find()
        .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
        .filter(steers_rows::Column::ApiTokenOrigin.eq(1))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refused.state, "failed");
}

#[tokio::test]
async fn steer_is_delivered_only_after_handover() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "deliver").await;
    let (_, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    let created = steer(&s, admin(1), id, turn, "also check the tests")
        .await
        .unwrap();
    let taken = steers::take(&s, i64::from(turn), &owner, false)
        .await
        .unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].1, "also check the tests");
    let row = |s: AppState| async move {
        steers_rows::Entity::find()
            .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(row(s.clone()).await.state, "sending");
    assert!(
        steer_events(&s, id).await.is_empty(),
        "not delivered before handover"
    );
    assert!(
        steers::take(&s, i64::from(turn), &owner, false)
            .await
            .unwrap()
            .is_empty(),
        "taken once"
    );
    steers::delivered(&s, taken[0].0).await.unwrap();
    assert_eq!(row(s.clone()).await.state, "delivered");
    let events = steer_events(&s, id).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["state"], "delivered");
    assert_eq!(events[0]["text"], "also check the tests");
    assert_eq!(events[0]["steer_id"], created["id"]);
}

#[tokio::test]
async fn q8_released_legacy_steer_falls_back() {
    ended_legacy_steer(true).await;
}

#[tokio::test]
async fn q8_unconfirmed_legacy_steer_is_never_retried() {
    ended_legacy_steer(false).await;
}

async fn ended_legacy_steer(released: bool) {
    steerable_host();
    {
        let (_dir, s, id) = seeded().await;
        let turn = sent(&s, id, "ending").await;
        let (_, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
        steer(&s, admin(1), id, turn, "one more thing")
            .await
            .unwrap();
        let taken = steers::take(&s, i64::from(turn), &owner, false)
            .await
            .unwrap();
        assert_eq!(taken.len(), 1);
        // The loop ends before sending it; a crash skips the release.
        if released {
            steers::release(&s, i64::from(turn), &owner, &[taken[0].0])
                .await
                .unwrap();
        }
        turns::Entity::update_many()
            .col_expr(
                turns::Column::State,
                sea_orm::sea_query::Expr::value("completed"),
            )
            .filter(turns::Column::Id.eq(i64::from(turn)))
            .exec(&s.db)
            .await
            .unwrap();
        steers::settle(&s).await.unwrap();
        let stored = steers_rows::Entity::find()
            .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let expected = if released { "queued" } else { "unconfirmed" };
        assert_eq!(stored.state, expected);
        assert_eq!(
            turns::Entity::find()
                .filter(turns::Column::ConversationId.eq(id))
                .count(&s.db)
                .await
                .unwrap(),
            if released { 2 } else { 1 }
        );
        let events = steer_events(&s, id).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["state"], expected);
    }
}

#[tokio::test]
async fn steer_pending_when_turn_ends_becomes_queued_message() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "late").await;
    run::claim(&s, turn).await.unwrap().unwrap();
    steer(&s, admin(1), id, turn, "one more thing")
        .await
        .unwrap();
    turns::Entity::update_many()
        .col_expr(
            turns::Column::State,
            sea_orm::sea_query::Expr::value("completed"),
        )
        .filter(turns::Column::Id.eq(i64::from(turn)))
        .exec(&s.db)
        .await
        .unwrap();
    steers::settle(&s).await.unwrap();
    let stored = steers_rows::Entity::find()
        .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "queued");
    let queued = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(i64::from(id)))
        .filter(turns::Column::State.eq("queued"))
        .all(&s.db)
        .await
        .unwrap();
    assert_eq!(queued.len(), 1);
    assert!(
        queued[0].prompt.contains("one more thing"),
        "{}",
        queued[0].prompt
    );
    let events = steer_events(&s, id).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["state"], "queued");
    // Settling again does nothing.
    steers::settle(&s).await.unwrap();
    assert_eq!(steer_events(&s, id).await.len(), 1);
}

#[tokio::test]
async fn a_turn_takes_a_bounded_number_of_steers() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "chatty").await;
    run::claim(&s, turn).await.unwrap().unwrap();
    for n in 0..steers::STEER_LIMIT {
        steer(&s, admin(1), id, turn, &format!("note {n}"))
            .await
            .unwrap();
    }
    let error = steer(&s, admin(1), id, turn, "one too many")
        .await
        .unwrap_err();
    assert_eq!(error.0, StatusCode::CONFLICT);
    assert_eq!(error.2.unwrap().key, "conversations.steerLimit");
}

#[tokio::test]
async fn settle_queues_first_then_marks_so_a_crash_cannot_strand_a_steer() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "crash").await;
    run::claim(&s, turn).await.unwrap().unwrap();
    steer(&s, admin(1), id, turn, "after the crash")
        .await
        .unwrap();
    turns::Entity::update_many()
        .col_expr(
            turns::Column::State,
            sea_orm::sea_query::Expr::value("completed"),
        )
        .filter(turns::Column::Id.eq(i64::from(turn)))
        .exec(&s.db)
        .await
        .unwrap();
    // A settler that queued the message and died before marking the steer.
    let row = steers_rows::Entity::find()
        .filter(steers_rows::Column::TurnId.eq(i64::from(turn)))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    steers::enqueue(
        &s,
        &turns::Entity::find_by_id(i64::from(turn))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap(),
        &row,
    )
    .await
    .unwrap();
    steers::settle(&s).await.unwrap();
    let stored = steers_rows::Entity::find_by_id(row.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "queued");
    let queued = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(i64::from(id)))
        .filter(turns::Column::State.eq("queued"))
        .count(&s.db)
        .await
        .unwrap();
    assert_eq!(queued, 1, "the retry reuses the same message");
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
    steer(&s, admin(1), id, turn, &"x".repeat(63 * 1024))
        .await
        .unwrap();
}

#[tokio::test]
async fn room_steer_after_turn_ends_goes_to_the_same_agent() {
    use crate::entities::ai_chat_turns as links;
    steerable_host();
    let (_dir, s, id, owner, _member, running, _target) =
        super::tests::running_caller_and_target().await;
    steer(&s, owner, id, running.id.into(), "and the docs")
        .await
        .unwrap();
    turns::Entity::update_many()
        .col_expr(
            turns::Column::State,
            sea_orm::sea_query::Expr::value("completed"),
        )
        .filter(turns::Column::Id.eq(running.id))
        .exec(&s.db)
        .await
        .unwrap();
    steers::settle(&s).await.unwrap();
    let agent = links::Entity::find_by_id(running.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
        .chat_agent_id;
    let queued = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(i64::from(id)))
        .filter(turns::Column::State.eq("queued"))
        .all(&s.db)
        .await
        .unwrap();
    let mut found = false;
    for turn in queued {
        let link = links::Entity::find_by_id(turn.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        if turn.prompt.contains("and the docs") {
            assert_eq!(link.chat_agent_id, agent, "same room Agent");
            found = true;
        }
    }
    assert!(found);
    assert_eq!(steer_events(&s, id).await[0]["state"], "queued");
}

#[tokio::test]
async fn q15_group_unconfirmed_steer_is_never_retried() {
    steerable_host();
    let (_dir, s, id, owner, _member, running, _target) =
        super::tests::running_caller_and_target().await;
    steer(&s, owner, id, running.id.into(), "possible duplicate")
        .await
        .unwrap();
    let taken = steers::take(&s, running.id, &running.lease_owner, false)
        .await
        .unwrap();
    assert_eq!(taken.len(), 1);
    let before = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .count(&s.db)
        .await
        .unwrap();
    let mut ended = running.into_active_model();
    ended.state = sea_orm::Set("failed".into());
    ended.update(&s.db).await.unwrap();
    steers::settle(&s).await.unwrap();
    assert_eq!(
        turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .count(&s.db)
            .await
            .unwrap(),
        before
    );
    let events = steer_events(&s, id).await;
    assert_eq!(events[0]["state"], "unconfirmed");
    steers::delivered(&s, taken[0].0).await.unwrap();
    let events = steer_events(&s, id).await;
    assert_eq!(events[1]["state"], "delivered");
    assert_eq!(events[1]["late"], true);
}

#[tokio::test]
async fn q8_lost_lease_cannot_take_release_or_handover() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "lease").await;
    let (running, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    steer(&s, admin(1), id, turn, "already claimed")
        .await
        .unwrap();
    let taken = steers::take(&s, running.id, &owner, false).await.unwrap();
    let first = taken[0].0;
    steer(&s, admin(1), id, turn, "still pending")
        .await
        .unwrap();
    let mut current = running.into_active_model();
    current.expires_at = sea_orm::Set(0);
    let running = current.update(&s.db).await.unwrap();
    assert!(
        steers::take(&s, running.id, &owner, false)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        steers::handover(&s, running.id, &owner, first)
            .await
            .unwrap()
            .is_none()
    );
    steers::release(&s, running.id, &owner, &[first])
        .await
        .unwrap();
    assert_eq!(
        steers_rows::Entity::find_by_id(first)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "sending"
    );
}

#[tokio::test]
async fn q8_stop_between_renewal_and_take_does_not_claim_pending_input() {
    steerable_host();
    let (_dir, s, id) = seeded().await;
    let turn = sent(&s, id, "turn").await;
    let (row, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    steer(&s, admin(1), id, turn, "waiting").await.unwrap();
    for _ in 0..200 {
        s.ids.heartbeat(std::time::Instant::now());
        let (cancelled, _) = run::heartbeat(&s, &row, &owner).await.unwrap();
        assert!(!cancelled);
        super::cancel(State(s.clone()), admin(1), Path(("w1".into(), id, turn)))
            .await
            .unwrap();
        assert!(
            steers::take(&s, row.id, &owner, false)
                .await
                .unwrap()
                .is_empty()
        );
        // Reuse this fixture to exercise the interleaving without a Runner.
        turns::Entity::update_many()
            .col_expr(
                turns::Column::State,
                sea_orm::sea_query::Expr::value("running"),
            )
            .filter(turns::Column::Id.eq(turn))
            .exec(&s.db)
            .await
            .unwrap();
    }
    let stored = steers_rows::Entity::find()
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "pending");
}
