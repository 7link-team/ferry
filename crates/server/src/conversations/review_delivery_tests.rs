//! Rounds of a review from sending to the replies, through the same calls as the page and the
//! Agent use.
use super::super::tests::{running_caller_and_target, seeded, sent as say, sponsored_room};
use super::super::worktrees::tests::registered_tree;
use super::*;
use crate::agents::tests::admin;
use crate::collaboration::reviews::rounds::testing as page;
use crate::entities::{
    activity, ai_chat_messages as messages, definition_revisions, work_item_events, work_items,
    workspace_roles,
};
use crate::i18n::{Locale, with_locale};
use ferry_protocol::agent::{Event, Outcome};

const TEXT: &str = "# Notes\n\nFirst line\n\nSecond line\n\nThird line";

/// The Agent of the conversation gets the role its owner holds.
async fn give_role(s: &AppState, agent: i64, role: &str) {
    let agent = ai_agents::Entity::find_by_id(agent)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut row = definition_revisions::Entity::find_by_id(agent.revision_id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut definition: Value = serde_json::from_str(&row.definition).unwrap();
    definition["platform_role_id"] = json!(role);
    row.definition = definition.to_string();
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
}

struct Fixture {
    _dir: tempfile::TempDir,
    s: AppState,
    room: Id,
    chat_agent: Id,
    doc: Id,
    review: Id,
    comments: Vec<Id>,
}

impl Fixture {
    async fn private() -> Self {
        let (dir, s, room) = seeded().await;
        Self::new(dir, s, room, 0.into(), None).await
    }

    async fn new(
        dir: tempfile::TempDir,
        s: AppState,
        room: Id,
        chat_agent: Id,
        item: Option<Id>,
    ) -> Self {
        let agent = conversation(&s, room).await.agent_id;
        give_role(&s, agent, "1").await;
        let (doc, review, comments) = page::review(
            &s,
            &admin(1),
            TEXT,
            &[(3, "Say it shorter"), (5, "Is this still true?")],
            item,
        )
        .await;
        Self {
            _dir: dir,
            s,
            room,
            chat_agent,
            doc,
            review,
            comments,
        }
    }

    async fn view(&self) -> Value {
        page::view(&self.s, &admin(1), self.review, None)
            .await
            .unwrap()
    }

    async fn body(&self) -> Value {
        json!({
            "version": self.view().await["version"], "comment_ids": self.comments,
            "conversation_id": self.room, "chat_agent_id": self.chat_agent,
        })
    }

    async fn request(&self, key: &str) -> Value {
        let mut body = self.body().await;
        body["request_id"] = json!(key);
        body
    }

    async fn send(&self, key: &str) -> Result<(StatusCode, Value)> {
        page::send(&self.s, &admin(1), self.review, self.request(key).await).await
    }

    async fn blocked(&self) -> Vec<String> {
        page::preview(&self.s, &admin(1), self.review, self.body().await)
            .await
            .unwrap()["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reason| {
                assert!(
                    !reason["message"]
                        .as_str()
                        .unwrap()
                        .contains("resultReview.")
                );
                reason["code"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// Sends a round and starts its turn.
    async fn running(&self, key: &str) -> (Value, turns::Model, String) {
        let (status, round) = self.send(key).await.unwrap();
        assert_eq!(status, StatusCode::CREATED);
        let (turn, owner) = start(&self.s, id(&round["turn_id"])).await;
        (round, turn, owner)
    }

    async fn request_as(
        &self,
        turn: &turns::Model,
        owner: &str,
        path: String,
        body: Value,
    ) -> Value {
        run::platform_call(
            self.s.clone(),
            turn.clone(),
            owner.into(),
            self.s.next_id().unwrap().to_string(),
            "ferry_request".into(),
            json!({"method": "POST", "path": path, "body": body}),
            None,
        )
        .await
        .1
    }

    async fn reply(
        &self,
        turn: &turns::Model,
        owner: &str,
        round: &Value,
        replies: Value,
    ) -> Value {
        self.request_as(
            turn,
            owner,
            format!("/conversations/{}/review-replies", self.room),
            json!({"round_id": round["id"], "replies": replies}),
        )
        .await
    }

    /// Outcome and note of every item of the newest round.
    async fn replies(&self) -> Vec<(String, String)> {
        self.view().await["rounds"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (text(&item["outcome"]), text(&item["reply"])))
            .collect()
    }

    async fn turn_state(&self) -> String {
        let view = self.view().await;
        let short = page::view(&self.s, &admin(1), self.review, view["version"].as_i64())
            .await
            .unwrap();
        assert_eq!(short["unchanged"], true);
        assert_eq!(short["turn_state"], view["turn_state"]);
        text(&view["turn_state"])
    }

    /// Every row a round may touch.
    async fn rows(&self) -> Vec<String> {
        let mut all = Vec::new();
        macro_rules! dump {
            ($($table:path),* $(,)?) => {$(
                all.push(format!("{:?}", <$table>::find().all(&self.s.db).await.unwrap()));
            )*};
        }
        dump!(
            messages::Entity,
            turns::Entity,
            links::Entity,
            conversations::Entity,
            activity::Entity,
            rounds::Entity,
            round_items::Entity,
            comments::Entity,
            reviews::Entity,
            work_items::Entity,
            work_item_events::Entity,
        );
        all
    }
}

fn id(value: &Value) -> Id {
    serde_json::from_value(value.clone()).unwrap()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn key(error: ApiError) -> (StatusCode, String) {
    (
        error.0,
        error.2.map(|message| message.key).unwrap_or_default(),
    )
}

async fn conversation(s: &AppState, room: Id) -> conversations::Model {
    conversations::Entity::find_by_id(room)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}

async fn turn(s: &AppState, id: Id) -> turns::Model {
    turns::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}

async fn start(s: &AppState, id: Id) -> (turns::Model, String) {
    let (row, _, owner) = run::claim(s, id).await.unwrap().unwrap();
    let native_session_id = format!("session-{id}");
    run::append(
        s,
        &row,
        &owner,
        Event::Session {
            native_session_id,
            live_output: false,
        },
    )
    .await
    .unwrap();
    (row, owner)
}

async fn finish(s: &AppState, row: &turns::Model, owner: &str) {
    run::finish(s, row, owner, Some(Outcome::Completed), "", true)
        .await
        .unwrap();
}

async fn ask(s: &AppState, row: &turns::Model, owner: &str) {
    questions::record(
        s,
        row,
        owner,
        "ask",
        json!({"title": "Scope", "question": "Which part?"}),
    )
    .await
    .unwrap();
    finish(s, row, owner).await;
}

/// Answers the question of a turn; the receipt is the message or turn that continues it.
async fn answer(s: &AppState, room: Id, turn: Id, action: &str) -> Value {
    answer_as(s, admin(1), room, turn, action).await.unwrap()
}

async fn answer_as(s: &AppState, scope: Scope, room: Id, turn: Id, action: &str) -> Result<Value> {
    questions::answer(
        State(s.clone()),
        scope,
        Path(("1".into(), room, turn)),
        Json(
            serde_json::from_value(
                json!({"request_id": "ask", "action": action, "answer": "The first"}),
            )
            .unwrap(),
        ),
    )
    .await
    .map(|Json(receipt)| receipt)
}

/// The answer is saved, but where it went is not: what a failed or interrupted send leaves.
async fn forget_receipt(s: &AppState, id: Id) {
    let mut row = turn(s, id).await;
    let mut decisions: Value = serde_json::from_str(&row.decisions).unwrap();
    decisions["ask"].as_object_mut().unwrap().remove("receipt");
    decisions["ask"]["resolved"] = Value::Null;
    row.decisions = decisions.to_string();
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
}

/// The exact answer of `answer`, saved by a server that stopped before sending it.
async fn save_unsent_answer(s: &AppState, asked: Id) -> Value {
    let saved = json!({
        "request_id": "ask", "action": "continue", "answer": "The first", "option_id": null,
    });
    let mut row = turn(s, asked).await;
    let mut decisions: Value = serde_json::from_str(&row.decisions).unwrap();
    decisions["ask"]["response"] = saved.clone();
    decisions["ask"]["decided_by"] = json!("1");
    row.decisions = decisions.to_string();
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    saved
}

async fn update_conversation(
    s: &AppState,
    room: Id,
    change: impl FnOnce(&mut conversations::Model),
) {
    let mut c = conversation(s, room).await;
    change(&mut c);
    c.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn result_review_round_is_previewed_sent_answered_and_sent_again() {
    let f = Fixture::private().await;
    let before = f.rows().await;
    let preview = with_locale(
        Locale::ZhCn,
        page::preview(&f.s, &admin(1), f.review, f.body().await),
    )
    .await
    .unwrap();
    assert_eq!(before, f.rows().await);
    let message = text(&preview["message"]);
    assert_eq!(preview["bytes"], message.len());
    assert_eq!(preview["blocked"], json!([]));
    assert_eq!(preview["notices"], json!(["visible"]));
    for part in [
        "《Release notes》（第 1 版）",
        "### 批注 1 · 第 3 行\n```\nFirst line\n```\n意见：\nSay it shorter",
        "### 批注 2 · 第 5 行",
        &format!("PATCH /knowledge-docs/{}", f.doc),
        &format!("POST /conversations/{}/review-replies", f.room),
    ] {
        assert!(message.contains(part), "{part}\n{message}");
    }
    assert!(!message.contains("resultReview."), "{message}");

    let request = f.request("one").await;
    let mut wakes = f.s.subscribe_conversation(f.room.into());
    let (status, round) = page::send(&f.s, &admin(1), f.review, request.clone())
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    super::super::tests::assert_wakes(&mut wakes, 1);
    let sent = turn(&f.s, id(&round["turn_id"])).await;
    assert_eq!(
        sent.client_id,
        format!("result-review-{}", text(&round["id"]))
    );
    assert_eq!(round["message_id"], round["turn_id"]);
    assert!(sent.prompt.contains(&text(&round["id"])));
    assert_eq!(f.turn_state().await, "queued");
    let view = f.view().await;
    assert_eq!(view["capabilities"]["send"], true);
    assert!(
        view["comments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["state"] == "sent")
    );
    assert_eq!(view["rounds"][0]["agent_name"], "Test Agent");
    assert_eq!(view["rounds"][0]["conversation_deleted"], false);

    // A lost response: the same request returns the round, whatever version it names.
    let (status, again) = page::send(&f.s, &admin(1), f.review, request.clone())
        .await
        .unwrap();
    assert_eq!((status, &again["id"]), (StatusCode::OK, &round["id"]));
    let mut other = request;
    other["comment_ids"] = json!([f.comments[0]]);
    let error = page::send(&f.s, &admin(1), f.review, other)
        .await
        .unwrap_err();
    assert_eq!(error.0, StatusCode::CONFLICT);
    assert!(f.blocked().await.contains(&"round_active".to_owned()));
    assert_eq!(f.send("two").await.unwrap_err().0, StatusCode::CONFLICT);

    let (row, owner) = start(&f.s, sent.id.into()).await;
    let discovered = run::platform_call(
        f.s.clone(),
        row.clone(),
        owner.clone(),
        "discover".into(),
        "ferry_discover".into(),
        json!({}),
        None,
    )
    .await
    .1;
    assert!(
        discovered["conversation_actions"]
            .to_string()
            .contains("review-replies")
    );
    let good = json!({"comment": 1, "outcome": "fixed", "note": " Shortened "});
    for bad in [
        json!({"comment": 3, "outcome": "fixed", "note": "No such comment"}),
        json!({"comment": 1, "outcome": "fixed", "note": "Twice"}),
        json!({"comment": 2, "outcome": "resolved", "note": "Not for Agents"}),
        json!({"comment": 2, "outcome": "fixed", "note": "  "}),
        json!({"comment": 2, "outcome": "fixed", "note": "x".repeat(2001)}),
    ] {
        let refused = f.reply(&row, &owner, &round, json!([good, bad])).await;
        assert_eq!(refused["status"], 400, "{refused}");
        assert_eq!(f.replies().await, vec![(String::new(), String::new()); 2]);
    }
    let elsewhere = f
        .request_as(
            &row,
            &owner,
            format!("/conversations/{}/review-replies", f.doc),
            json!({"round_id": round["id"], "replies": [good]}),
        )
        .await;
    assert_eq!(elsewhere["status"], 403);
    let first = json!([{"comment": 1, "outcome": "question", "note": "Which part?"}]);
    let saved = f.reply(&row, &owner, &round, first).await;
    assert_eq!(saved["data"]["unanswered"], json!([2]), "{saved}");
    // The last submission of the turn counts, and nothing waited for approval.
    assert_eq!(
        f.reply(&row, &owner, &round, json!([good])).await["ok"],
        true
    );
    assert_eq!(f.replies().await[0], ("fixed".into(), "Shortened".into()));
    assert_eq!(turn(&f.s, row.id.into()).await.decisions, "{}");
    let view = f.view().await;
    assert_eq!(view["comments"][0]["state"], "replied");
    assert_eq!(view["comments"][1]["state"], "sent");

    finish(&f.s, &row, &owner).await;
    assert_eq!(f.turn_state().await, "completed");
    let late = f.reply(&row, &owner, &round, json!([good])).await;
    assert_eq!(late["status"], 409, "{late}");
    // An answered comment is reopened first; one without a reply is sent again as it is.
    assert_eq!(f.blocked().await, ["comments"]);
    let mut request = f.request("three").await;
    request["comment_ids"] = json!([f.comments[1]]);
    let (status, second) = page::send(&f.s, &admin(1), f.review, request)
        .await
        .unwrap();
    assert_eq!(
        (status, &second["number"]),
        (StatusCode::CREATED, &json!(2))
    );
    let recorded = activity::Entity::find()
        .filter(activity::Column::Resource.eq("result-reviews"))
        .all(&f.s.db)
        .await
        .unwrap();
    assert!(recorded.iter().any(|row| row.action == "reply"));
    for row in recorded {
        for secret in ["Shortened", "First line", "Say it shorter", "Release notes"] {
            assert!(!row.details.contains(secret), "{}", row.details);
        }
    }

    // A deleted conversation keeps the round and ends it.
    turns::Entity::delete_many().exec(&f.s.db).await.unwrap();
    conversations::Entity::delete_many()
        .exec(&f.s.db)
        .await
        .unwrap();
    let view = f.view().await;
    assert_eq!(view["rounds"][1]["conversation_deleted"], true);
    assert_eq!(view["turn_state"], "");
}

#[tokio::test]
async fn result_review_send_leaves_nothing_behind_after_a_failure_at_any_write() {
    let (dir, s, room) = seeded().await;
    let item = crate::collaboration::tests::create_item(
        &s,
        admin(1),
        json!({"kind": "task", "title": "Write notes"}),
    )
    .await;
    let mut row = work_items::Entity::find_by_id(id(&item["id"]))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    row.status = "review".into();
    row.conversation_id = room.into();
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let f = Fixture::new(dir, s, room, 0.into(), Some(id(&item["id"]))).await;
    // The recovery of the conversation is part of the same transaction.
    update_conversation(&f.s, room, |c| c.state = "interrupted".into()).await;
    let before = f.rows().await;
    let request = f.request("one").await;
    for (write, table) in [
        ("UPDATE", "ai_conversations"),
        ("INSERT", "ai_chat_messages"),
        ("INSERT", "ai_turns"),
        ("INSERT", "result_review_rounds"),
        ("INSERT", "result_review_round_items"),
        ("UPDATE", "result_review_comments"),
        ("INSERT", "work_item_events"),
        ("UPDATE", "work_items"),
        ("UPDATE", "result_reviews"),
        ("INSERT", "activity"),
    ] {
        // `activity` is also written last, after everything else.
        let when = if table == "activity" {
            "WHEN NEW.resource='result-reviews'"
        } else {
            ""
        };
        f.s.db
            .execute_unprepared(&format!(
                "CREATE TRIGGER broken BEFORE {write} ON {table} {when} BEGIN SELECT RAISE(ABORT,'broken'); END"
            ))
            .await
            .unwrap();
        let failed = page::send(&f.s, &admin(1), f.review, request.clone()).await;
        f.s.db
            .execute_unprepared("DROP TRIGGER broken")
            .await
            .unwrap();
        assert!(failed.is_err(), "{table}");
        assert_eq!(before, f.rows().await, "{table}");
    }
    let (status, _) = page::send(&f.s, &admin(1), f.review, request)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(conversation(&f.s, room).await.state, "active");
    assert_eq!(f.view().await["work_item"]["status"], "in_progress");
}

#[tokio::test]
async fn result_review_send_moves_only_work_the_agent_will_hand_back() {
    for (case, moved) in [
        ("agent", true),
        ("person", false),
        ("attention", false),
        ("elsewhere", false),
        ("todo", false),
    ] {
        let (dir, s, room) = seeded().await;
        let item = crate::collaboration::tests::create_item(
            &s,
            admin(1),
            json!({"kind": "task", "title": "Write notes"}),
        )
        .await;
        let item = id(&item["id"]);
        let mut row = work_items::Entity::find_by_id(item)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        row.status = if case == "todo" { "todo" } else { "review" }.into();
        row.conversation_id = if case == "elsewhere" { 5 } else { room.into() };
        if case == "person" {
            row.assignee_kind = "user".into();
            row.assignee_id = 1;
        }
        if case == "attention" {
            row.attention = "human".into();
        }
        let status = row.status.clone();
        row.into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let f = Fixture::new(dir, s, room, 0.into(), Some(item)).await;
        let (round, row, owner) = f.running("one").await;
        let now = f.view().await["work_item"]["status"].clone();
        assert_eq!(
            now,
            if moved {
                "in_progress"
            } else {
                status.as_str()
            },
            "{case}"
        );
        let events = work_item_events::Entity::find()
            .filter(work_item_events::Column::Action.eq("review_sent"))
            .all(&f.s.db)
            .await
            .unwrap();
        assert_eq!(events.len(), 1, "{case}");
        // The numbers are what the history of the item shows.
        let detail: Value = serde_json::from_str(&events[0].detail).unwrap();
        for (field, value) in [
            ("round", json!(1)),
            ("revision", json!(1)),
            ("comments", json!(2)),
            ("review_id", json!(f.review)),
            ("round_id", round["id"].clone()),
            ("conversation_id", json!(f.room)),
        ] {
            assert_eq!(detail[field], value, "{case} {field}");
        }
        finish(&f.s, &row, &owner).await;
        assert_eq!(f.view().await["work_item"]["status"], status, "{case}");
    }
}

#[tokio::test]
async fn result_review_slow_send_and_its_retry_make_one_message() {
    let f = Fixture::private().await;
    let request = f.request("same").await;
    // Both requests wait for the workspace while the first is slow.
    let hold = crate::variables::transaction(&f.s, 1.into()).await.unwrap();
    let send = || {
        let (s, review, request) = (f.s.clone(), f.review, request.clone());
        tokio::spawn(async move { page::send(&s, &admin(1), review, request).await })
    };
    let (first, retry) = (send(), send());
    tokio::time::sleep(Duration::from_millis(100)).await;
    hold.rollback().await.unwrap();
    let (first, retry) = (first.await.unwrap().unwrap(), retry.await.unwrap().unwrap());
    assert_eq!(first.1["id"], retry.1["id"]);
    let mut statuses = [first.0, retry.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CREATED]);
    assert_eq!(turns::Entity::find().count(&f.s.db).await.unwrap(), 1);
    assert_eq!(rounds::Entity::find().count(&f.s.db).await.unwrap(), 1);
}

#[tokio::test]
async fn result_review_send_refuses_a_client_id_someone_used() {
    let f = Fixture::private().await;
    let round = f.s.next_id().unwrap();
    let request = f.request("one").await;
    let taken = f.request("two").await;
    // The exact message of the round, already in the conversation.
    page::send_as(&f.s, &admin(1), f.review, request, round)
        .await
        .unwrap();
    turns::Entity::update_many()
        .col_expr(
            turns::Column::State,
            sea_orm::sea_query::Expr::value("cancelled"),
        )
        .exec(&f.s.db)
        .await
        .unwrap();
    rounds::Entity::delete_many().exec(&f.s.db).await.unwrap();
    round_items::Entity::delete_many()
        .exec(&f.s.db)
        .await
        .unwrap();
    let mut taken = taken;
    taken["version"] = f.view().await["version"].clone();
    let before = f.rows().await;
    let error = page::send_as(&f.s, &admin(1), f.review, taken, round)
        .await
        .unwrap_err();
    assert_eq!(error.0, StatusCode::CONFLICT);
    assert_eq!(before, f.rows().await);
}

#[tokio::test]
async fn result_review_send_explains_every_obstacle() {
    let f = Fixture::private().await;
    let busy = say(&f.s, f.room, "other").await;
    assert_eq!(f.blocked().await, ["busy"]);
    let before = f.rows().await;
    assert_eq!(
        key(f.send("one").await.unwrap_err()),
        (StatusCode::CONFLICT, "conversations.busy".into())
    );
    assert_eq!(before, f.rows().await);
    turns::Entity::delete_by_id(busy)
        .exec(&f.s.db)
        .await
        .unwrap();

    update_conversation(&f.s, f.room, |c| c.state = "archived".into()).await;
    assert_eq!(f.blocked().await, ["archived"]);
    update_conversation(&f.s, f.room, |c| c.state = "interrupted".into()).await;
    assert!(f.blocked().await.is_empty());
    let mut limited = admin(1);
    limited.permissions.remove("conversations.update");
    let refused = page::send(&f.s, &limited, f.review, f.request("one").await)
        .await
        .unwrap_err();
    assert_eq!(key(refused).1, "resultReview.recoverFirst");
    assert_eq!(conversation(&f.s, f.room).await.state, "interrupted");
    update_conversation(&f.s, f.room, |c| c.state = "active".into()).await;

    let agent = conversation(&f.s, f.room).await.agent_id;
    give_role(&f.s, agent, "0").await;
    assert_eq!(f.blocked().await, ["no_role"]);
    assert_eq!(
        key(f.send("one").await.unwrap_err()).1,
        "resultReview.noRole"
    );
    workspace_roles::Entity::insert(
        workspace_roles::Model {
            id: 77,
            workspace_id: 1,
            name: "Reads".into(),
            permissions: json!(["collaboration.read"]).to_string(),
            builtin: 0,
            created_at: 0,
            updated_at: 0,
            version: 1,
        }
        .into_active_model(),
    )
    .exec(&f.s.db)
    .await
    .unwrap();
    give_role(&f.s, agent, "77").await;
    assert_eq!(f.blocked().await, ["no_access"]);
    give_role(&f.s, agent, "1").await;
    let mut row = ai_agents::Entity::find_by_id(agent)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    row.state = "disabled".into();
    row.clone()
        .into_active_model()
        .reset_all()
        .update(&f.s.db)
        .await
        .unwrap();
    assert_eq!(f.blocked().await, ["agent_disabled"]);
    row.state = "enabled".into();
    row.into_active_model()
        .reset_all()
        .update(&f.s.db)
        .await
        .unwrap();

    // Not a member of the conversation, or not allowed to run it: it does not exist.
    for (permission, id) in [("conversations.run", f.room), ("", f.doc)] {
        let mut scope = admin(1);
        scope.permissions.remove(permission);
        let mut body = f.body().await;
        body["conversation_id"] = json!(id);
        let error = page::preview(&f.s, &scope, f.review, body)
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::NOT_FOUND);
    }
    let mut stale = f.request("one").await;
    stale["version"] = json!(1);
    assert_eq!(
        key(page::send(&f.s, &admin(1), f.review, stale)
            .await
            .unwrap_err())
        .1,
        "execution.versionConflict"
    );
    for ids in [json!([]), json!([f.comments[0], f.comments[0]])] {
        let mut body = f.request("one").await;
        body["comment_ids"] = ids;
        let error = page::send(&f.s, &admin(1), f.review, body)
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(turns::Entity::find().count(&f.s.db).await.unwrap(), 0);
    assert!(f.blocked().await.is_empty());
}

#[tokio::test]
async fn result_review_message_is_bounded_and_quotes_cannot_end_their_fence() {
    let (_dir, s, room) = seeded().await;
    give_role(&s, conversation(&s, room).await.agent_id, "1").await;
    // Each quote has 7 KiB, so seven of them are too much.
    let line = format!("`````js {}", "x".repeat(7 * 1024));
    let text = vec![line; 7].join("\n\n");
    let lines: Vec<(u32, &str)> = (0..7).map(|n| (n * 2 + 1, "Shorter")).collect();
    let (_, review, comments) = page::review(&s, &admin(1), &text, &lines, None).await;
    let version = page::view(&s, &admin(1), review, None).await.unwrap()["version"].clone();
    let body = |ids: &[Id]| json!({"version": version, "comment_ids": ids, "conversation_id": room, "chat_agent_id": "0"});
    let all = page::preview(&s, &admin(1), review, body(&comments))
        .await
        .unwrap();
    assert!(all["bytes"].as_u64().unwrap() > 48 * 1024);
    assert_eq!(all["blocked"][0]["code"], "too_long");
    let mut request = body(&comments);
    request["request_id"] = json!("one");
    let error = page::send(&s, &admin(1), review, request)
        .await
        .unwrap_err();
    assert_eq!(key(error).1, "resultReview.messageTooLong");
    let few = page::preview(&s, &admin(1), review, body(&comments[..2]))
        .await
        .unwrap();
    assert_eq!(few["blocked"], json!([]));
    assert!(
        few["message"]
            .as_str()
            .unwrap()
            .contains("\n``````\n`````js x")
    );
}

#[tokio::test]
async fn result_review_goes_to_the_chosen_copy_of_an_agent() {
    let (dir, s, room, owner, member) = sponsored_room().await;
    let agent = conversation(&s, room).await.agent_id;
    let (_, Json(added)) = room_agents::add(
        State(s.clone()),
        member,
        Path(("1".into(), room)),
        Json(serde_json::from_value(json!({"agent_id": Id::from(agent)})).unwrap()),
    )
    .await
    .unwrap();
    let copy = id(&added["id"]);
    let f = Fixture::new(dir, s, room, copy, None).await;
    // The other member's copy of the same Agent is at work, and cannot answer for this one.
    let other = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(room))
        .filter(agents::Column::AddedBy.eq(owner.user.id))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    groups::send_message(
        State(f.s.clone()),
        owner,
        Path(("1".into(), room)),
        Json(
            serde_json::from_value(
                json!({"prompt": "Hi", "client_id": "hi", "agents": [Id::from(other.id)]}),
            )
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let stranger = links::Entity::find()
        .filter(links::Column::ChatAgentId.eq(other.id))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    let (row, lease) = start(&f.s, stranger.id.into()).await;
    let (status, round) = f.send("one").await.unwrap();
    assert_eq!(status, StatusCode::CREATED);
    let link = links::Entity::find_by_id(id(&round["turn_id"]))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.chat_agent_id, i64::from(copy));
    assert_eq!(link.message_id, i64::from(id(&round["message_id"])));
    // It works as the member who brought it.
    assert_eq!(turn(&f.s, link.id.into()).await.owner_id, 2);
    assert_eq!(turns::Entity::find().count(&f.s.db).await.unwrap(), 2);

    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);
    let refused = f.reply(&row, &lease, &round, good).await;
    assert_eq!(refused["status"], 409, "{refused}");
    assert!(!answers_round(&f.s.db, &row).await.unwrap());
    assert_eq!(f.replies().await[0].0, "");

    // A removed copy, and a group that readers of the document are only part of.
    let mut row = agents::Entity::find_by_id(copy)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    row.state = "removed".into();
    row.into_active_model()
        .reset_all()
        .update(&f.s.db)
        .await
        .unwrap();
    assert!(f.blocked().await.contains(&"agent_removed".to_owned()));
    crate::entities::knowledge_docs::Entity::update_many()
        .col_expr(
            crate::entities::knowledge_docs::Column::Access,
            sea_orm::sea_query::Expr::value("members"),
        )
        .exec(&f.s.db)
        .await
        .unwrap();
    let preview = page::preview(&f.s, &admin(1), f.review, f.body().await)
        .await
        .unwrap();
    assert_eq!(preview["notices"], json!(["visible", "restricted"]));
}

#[tokio::test]
async fn result_review_reply_is_refused_from_a_relayed_turn() {
    let (dir, s, room, _, _, caller, target) = running_caller_and_target().await;
    let mut done = caller.clone();
    done.state = "completed".into();
    done.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let chat_agent = links::Entity::find_by_id(caller.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
        .chat_agent_id;
    let f = Fixture::new(dir, s, room, chat_agent.into(), None).await;
    let (round, row, owner) = f.running("one").await;
    let relayed = f
        .request_as(
            &row,
            &owner,
            format!("/conversations/{room}/relay"),
            json!({"agents": [target], "text": "Please do this"}),
        )
        .await;
    assert_eq!(relayed["ok"], true, "{relayed}");
    let child = links::Entity::find()
        .filter(links::Column::CallerTurnId.eq(row.id))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    // The caller releases the directory both use; its round is then over.
    finish(&f.s, &row, &owner).await;
    let (child, lease) = start(&f.s, child.id.into()).await;
    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);
    let refused = f.reply(&child, &lease, &round, good).await;
    assert!(
        [json!(403), json!(409)].contains(&refused["status"]),
        "{refused}"
    );
    assert!(!answers_round(&f.s.db, &child).await.unwrap());
    assert_eq!(f.replies().await[0].0, "");
}

#[tokio::test]
async fn result_review_reply_continues_after_questions_in_a_private_conversation() {
    let f = Fixture::private().await;
    let (round, row, owner) = f.running("one").await;
    ask(&f.s, &row, &owner).await;
    assert_eq!(f.turn_state().await, "waiting");
    assert_eq!(f.send("two").await.unwrap_err().0, StatusCode::CONFLICT);
    answer(&f.s, f.room, row.id.into(), "pause").await;
    assert_eq!(f.turn_state().await, "waiting");

    // Two questions in a row.
    let receipt = answer(&f.s, f.room, row.id.into(), "continue").await;
    let (second, owner) = start(&f.s, id(&receipt["id"])).await;
    assert_eq!(f.turn_state().await, "running");
    ask(&f.s, &second, &owner).await;
    let receipt = answer(&f.s, f.room, second.id.into(), "continue").await;
    let (third, owner) = start(&f.s, id(&receipt["id"])).await;
    assert!(answers_round(&f.s.db, &third).await.unwrap());
    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);

    // The receipt is written only after the answer was sent; the follow-up does not need it.
    forget_receipt(&f.s, second.id.into()).await;
    let saved = f.reply(&third, &owner, &round, good).await;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(f.replies().await[0], ("fixed".into(), "Done".into()));
    finish(&f.s, &third, &owner).await;
    assert_eq!(f.turn_state().await, "completed");
}

#[tokio::test]
async fn result_review_abandoned_question_ends_the_round() {
    let f = Fixture::private().await;
    let (_, row, owner) = f.running("one").await;
    ask(&f.s, &row, &owner).await;
    answer(&f.s, f.room, row.id.into(), "abandon").await;
    assert_eq!(f.turn_state().await, "completed");
    assert_eq!(f.send("two").await.unwrap().0, StatusCode::CREATED);
}

#[tokio::test]
async fn result_review_reply_continues_after_a_question_in_a_group() {
    let (dir, s, room, _, _) = sponsored_room().await;
    let chat_agent = agents::Entity::find().one(&s.db).await.unwrap().unwrap().id;
    let f = Fixture::new(dir, s, room, chat_agent.into(), None).await;
    let (round, row, owner) = f.running("one").await;
    ask(&f.s, &row, &owner).await;
    assert_eq!(f.turn_state().await, "waiting");
    let receipt = answer(&f.s, room, row.id.into(), "continue").await;
    let link = links::Entity::find()
        .filter(links::Column::MessageId.eq(id(&receipt["id"])))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(f.turn_state().await, "queued");
    let (next, owner) = start(&f.s, link.id.into()).await;
    assert!(answers_round(&f.s.db, &next).await.unwrap());
    let good = json!([{"comment": 2, "outcome": "not_fixed", "note": "Still true"}]);
    let saved = f.reply(&next, &owner, &round, good).await;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(
        f.replies().await[1],
        ("not_fixed".into(), "Still true".into())
    );
}

#[tokio::test]
async fn result_review_answer_reaches_the_copy_that_asked() {
    let (dir, s, room, _, member) = sponsored_room().await;
    let agent = conversation(&s, room).await.agent_id;
    let (_, Json(added)) = room_agents::add(
        State(s.clone()),
        member.clone(),
        Path(("1".into(), room)),
        Json(serde_json::from_value(json!({"agent_id": Id::from(agent)})).unwrap()),
    )
    .await
    .unwrap();
    let copy = id(&added["id"]);
    let f = Fixture::new(dir, s, room, copy, None).await;
    let (round, row, owner) = f.running("one").await;
    ask(&f.s, &row, &owner).await;
    let asked = Id::from(row.id);
    let receipt = answer_as(&f.s, member.clone(), room, asked, "continue").await;
    if let Err(error) = &receipt {
        let saved = turn(&f.s, asked).await.decisions;
        panic!("{error:?}\nsaved: {saved}");
    }
    let receipt = receipt.unwrap();
    let continued = || async {
        links::Entity::find()
            .filter(links::Column::MessageId.eq(id(&receipt["id"])))
            .all(&f.s.db)
            .await
            .unwrap()
    };
    let started = continued().await;
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].chat_agent_id, i64::from(copy));
    assert_eq!(f.turn_state().await, "queued");

    // The same answer again, also when its receipt was lost, sends nothing more.
    let count = messages::Entity::find().count(&f.s.db).await.unwrap();
    forget_receipt(&f.s, asked).await;
    assert_eq!(f.turn_state().await, "queued");
    let again = answer_as(&f.s, member, room, asked, "continue")
        .await
        .unwrap();
    assert_eq!(again, receipt);
    assert_eq!(
        messages::Entity::find().count(&f.s.db).await.unwrap(),
        count
    );
    assert_eq!(continued().await.len(), 1);

    let (next, owner) = start(&f.s, started[0].id.into()).await;
    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);
    let saved = f.reply(&next, &owner, &round, good).await;
    assert_eq!(saved["ok"], true, "{saved}");
    finish(&f.s, &next, &owner).await;
    assert_eq!(f.turn_state().await, "completed");
    let mut request = f.request("two").await;
    request["comment_ids"] = json!([f.comments[1]]);
    let (status, _) = page::send(&f.s, &admin(1), f.review, request)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
}

/// An older server sent answers by Agent (`targets`) and could stop before the receipt, or be
/// refused where two members had brought the same Agent.
#[tokio::test]
async fn result_review_answers_saved_by_an_older_server_continue() {
    for sent_before in [true, false] {
        let (dir, s, room, _, member) = sponsored_room().await;
        let chat_agent = agents::Entity::find().one(&s.db).await.unwrap().unwrap();
        if !sent_before {
            room_agents::add(
                State(s.clone()),
                member,
                Path(("1".into(), room)),
                Json(
                    serde_json::from_value(json!({"agent_id": Id::from(chat_agent.agent_id)}))
                        .unwrap(),
                ),
            )
            .await
            .unwrap();
        }
        let f = Fixture::new(dir, s, room, chat_agent.id.into(), None).await;
        let (_, row, owner) = f.running("one").await;
        ask(&f.s, &row, &owner).await;
        let asked = Id::from(row.id);

        let saved = save_unsent_answer(&f.s, asked).await;
        let mut earlier = Value::Null;
        if sent_before {
            let client_id = format!(
                "question-{}",
                crate::hosts::runner::fingerprint(&format!("1:{asked}:ask:{saved}"))
            );
            let body = json!({
                "prompt": "Which part?\n\nThe first", "client_id": client_id,
                "targets": [Id::from(chat_agent.agent_id)],
            });
            let (_, Json(message)) = groups::send_message(
                State(f.s.clone()),
                admin(1),
                Path(("1".into(), room)),
                Json(serde_json::from_value(body).unwrap()),
            )
            .await
            .unwrap();
            earlier = message;
        }
        let state = if sent_before { "queued" } else { "waiting" };
        assert_eq!(f.turn_state().await, state);

        let receipt = answer(&f.s, room, asked, "continue").await;
        if sent_before {
            assert_eq!(receipt, earlier);
        }
        // The round's message and one answer.
        assert_eq!(messages::Entity::find().count(&f.s.db).await.unwrap(), 2);
        let started = links::Entity::find()
            .filter(links::Column::MessageId.eq(id(&receipt["id"])))
            .all(&f.s.db)
            .await
            .unwrap();
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].chat_agent_id, chat_agent.id);
        assert_eq!(f.turn_state().await, "queued");
    }
}

async fn group() -> Fixture {
    let (dir, s, room, _, _) = sponsored_room().await;
    let chat_agent = agents::Entity::find().one(&s.db).await.unwrap().unwrap().id;
    Fixture::new(dir, s, room, chat_agent.into(), None).await
}

/// The server stopped after the answer started its turn, and nobody answers again.
async fn follow_up_without_receipt(f: Fixture) {
    let (round, row, owner) = f.running("one").await;
    ask(&f.s, &row, &owner).await;
    let asked = Id::from(row.id);
    let receipt = answer(&f.s, f.room, asked, "continue").await;
    let follow_up = if i64::from(f.chat_agent) == 0 {
        id(&receipt["id"])
    } else {
        links::Entity::find()
            .filter(links::Column::MessageId.eq(id(&receipt["id"])))
            .one(&f.s.db)
            .await
            .unwrap()
            .unwrap()
            .id
            .into()
    };
    forget_receipt(&f.s, asked).await;
    assert_eq!(f.turn_state().await, "queued");

    let (next, owner) = start(&f.s, follow_up).await;
    assert_eq!(f.turn_state().await, "running");
    assert!(answers_round(&f.s.db, &next).await.unwrap());
    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);
    let saved = f.reply(&next, &owner, &round, good).await;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(f.replies().await[0], ("fixed".into(), "Done".into()));
    assert!(f.blocked().await.contains(&"round_active".to_owned()));
    finish(&f.s, &next, &owner).await;
    assert_eq!(f.turn_state().await, "completed");

    // All of this without a receipt, and with the one answer.
    let decisions: Value = serde_json::from_str(&turn(&f.s, asked).await.decisions).unwrap();
    assert!(decisions["ask"]["receipt"].is_null() && decisions["ask"]["resolved"].is_null());
    assert_eq!(messages::Entity::find().count(&f.s.db).await.unwrap(), 2);
    let mut request = f.request("two").await;
    request["comment_ids"] = json!([f.comments[1]]);
    let (status, _) = page::send(&f.s, &admin(1), f.review, request)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn result_review_follow_up_without_receipt_continues_a_private_round() {
    follow_up_without_receipt(Fixture::private().await).await;
}

#[tokio::test]
async fn result_review_follow_up_without_receipt_continues_a_group_round() {
    follow_up_without_receipt(group().await).await;
}

/// The server stopped before sending the answer: the round waits, whatever else the Agent does.
async fn unsent_answer(f: Fixture) {
    let (round, row, owner) = f.running("one").await;
    ask(&f.s, &row, &owner).await;
    save_unsent_answer(&f.s, row.id.into()).await;
    assert_eq!(f.turn_state().await, "waiting");

    let other = if i64::from(f.chat_agent) == 0 {
        say(&f.s, f.room, "other").await
    } else {
        let (_, Json(message)) = groups::send_message(
            State(f.s.clone()),
            admin(1),
            Path(("1".into(), f.room)),
            Json(
                serde_json::from_value(
                    json!({"prompt": "Hi", "client_id": "other", "agents": [f.chat_agent]}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        links::Entity::find()
            .filter(links::Column::MessageId.eq(id(&message["id"])))
            .one(&f.s.db)
            .await
            .unwrap()
            .unwrap()
            .id
            .into()
    };
    let (other, owner) = start(&f.s, other).await;
    assert_eq!(f.turn_state().await, "waiting");
    assert!(!answers_round(&f.s.db, &other).await.unwrap());
    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);
    let refused = f.reply(&other, &owner, &round, good).await;
    assert_eq!(refused["status"], 409, "{refused}");
    assert_eq!(f.replies().await[0].0, "");
    finish(&f.s, &other, &owner).await;

    assert_eq!(f.turn_state().await, "waiting");
    assert_eq!(f.blocked().await, ["round_active"]);
    assert_eq!(
        key(f.send("two").await.unwrap_err()),
        (StatusCode::CONFLICT, "resultReview.roundActive".into())
    );
}

#[tokio::test]
async fn result_review_unsent_answer_keeps_a_private_round_waiting() {
    unsent_answer(Fixture::private().await).await;
}

#[tokio::test]
async fn result_review_unsent_answer_keeps_a_group_round_waiting() {
    unsent_answer(group().await).await;
}

#[tokio::test]
async fn result_review_reply_needs_the_agents_platform_role() {
    let f = Fixture::private().await;
    let (round, row, owner) = f.running("one").await;
    give_role(&f.s, conversation(&f.s, f.room).await.agent_id, "0").await;
    let good = json!([{"comment": 1, "outcome": "fixed", "note": "Done"}]);
    let refused = f.reply(&row, &owner, &round, good).await;
    assert_eq!(refused["status"], 403, "{refused}");
    assert_eq!(f.replies().await[0].0, "");
}

#[tokio::test]
async fn result_review_endpoints_refuse_agents() {
    let f = Fixture::private().await;
    let parts = |delegated: bool| {
        let (mut parts, ()) = axum::http::Request::builder()
            .uri("/api/workspaces/1/result-reviews")
            .body(())
            .unwrap()
            .into_parts();
        if delegated {
            parts
                .extensions
                .insert(crate::platform_tools::DelegatedScope(admin(1)));
        }
        parts
    };
    assert_eq!(
        page::admitted(&f.s, parts(true)).await,
        StatusCode::FORBIDDEN
    );
    let agent = crate::platform_tools::as_agent(5.into(), page::admitted(&f.s, parts(false)));
    assert_eq!(agent.await, StatusCode::FORBIDDEN);
    // Nor is there a way around: the platform tool finds no such operation for an Agent.
    let (_, row, owner) = f.running("one").await;
    let discovered = run::platform_call(
        f.s.clone(),
        row,
        owner,
        "discover".into(),
        "ferry_discover".into(),
        json!({"search": "result-reviews"}),
        None,
    )
    .await
    .1;
    assert!(!discovered.to_string().contains("/result-reviews"));
}

const HIDDEN: [&str; 3] = ["/state/worktrees/1/", "/source", "cccccccccccccccc"];

fn hides(text: &str) {
    for secret in HIDDEN {
        assert!(!text.contains(secret), "{secret}\n{text}");
    }
}

/// A comment and quote that name the directories of the conversation's worktree.
async fn exposed() -> (Fixture, String) {
    let (dir, s, room) = seeded().await;
    give_role(&s, conversation(&s, room).await.agent_id, "1").await;
    registered_tree(&s, room).await;
    let tree = trees::Entity::find().one(&s.db).await.unwrap().unwrap();
    let real = format!("/state/worktrees/1/{}/sub/notes.md", tree.id);
    let body = format!("See {real}\nand /source/sub");
    let text = format!("# Notes\n\nPath {real} here");
    let (doc, review, comments) =
        page::review(&s, &admin(1), &text, &[(3, body.as_str())], None).await;
    let f = Fixture {
        _dir: dir,
        s,
        room,
        chat_agent: 0.into(),
        doc,
        review,
        comments,
    };
    (f, real)
}

#[tokio::test]
async fn result_review_message_hides_worktree_directories() {
    let (f, real) = exposed().await;
    let preview = page::preview(&f.s, &admin(1), f.review, f.body().await)
        .await
        .unwrap();
    let message = text(&preview["message"]);
    assert!(message.contains("/notes.md\nand "), "{message}");
    hides(&message);
    // A tree without a directory yet hides the one it is created from.
    let mut tree = trees::Entity::find().one(&f.s.db).await.unwrap().unwrap();
    let row = turns::Model {
        native_session_id: "native-1".into(),
        ..blank_turn()
    };
    let note = worktrees::public_text(&tree, Some(&row), &format!("{real}\nnative-1")).unwrap();
    assert_eq!(note, "…/notes.md\n…");
    tree.state = "pending".into();
    tree.binding_json = None;
    assert_eq!(
        worktrees::public_text(&tree, None, "in /source").unwrap(),
        "in …"
    );
}

fn blank_turn() -> turns::Model {
    turns::Model {
        purpose: "message".into(),
        introduction_id: 0,
        introduction_locale: String::new(),
        id: 1,
        workspace_id: 1,
        conversation_id: 1,
        owner_id: 1,
        state: "running".into(),
        lease_owner: String::new(),
        expires_at: 0,
        version: 1,
        client_id: String::new(),
        prompt: String::new(),
        attachments: "[]".into(),
        native_session_id: String::new(),
        candidate_session: String::new(),
        error: String::new(),
        api_token_origin: 0,
        usage: "null".into(),
        decisions: "{}".into(),
        created_at: 0,
        updated_at: 0,
    }
}

#[tokio::test]
#[ignore = "requires CONVERSATION_WORKTREES=1"]
async fn result_review_round_in_a_worktree_stores_no_directory() {
    let (f, real) = exposed().await;
    assert!(f.blocked().await.is_empty());
    let (status, round) = f.send("one").await.unwrap();
    assert_eq!(status, StatusCode::CREATED);
    let (row, _, owner) = run::claim(&f.s, id(&round["turn_id"]))
        .await
        .unwrap()
        .unwrap();
    let note = format!("Changed {real}");
    let saved = f
        .reply(
            &row,
            &owner,
            &round,
            json!([{"comment": 1, "outcome": "fixed", "note": note}]),
        )
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(f.replies().await[0].1, "Changed …/notes.md");
    hides(&turn(&f.s, row.id.into()).await.prompt);
    hides(&format!(
        "{:?}",
        messages::Entity::find().all(&f.s.db).await.unwrap()
    ));
    hides(&format!(
        "{:?}",
        round_items::Entity::find().all(&f.s.db).await.unwrap()
    ));
    hides(&format!(
        "{:?}",
        activity::Entity::find().all(&f.s.db).await.unwrap()
    ));
    let stored = comments::Entity::find()
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    hides(&stored.body);
}
