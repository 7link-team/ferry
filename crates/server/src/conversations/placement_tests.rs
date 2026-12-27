use super::*;
use crate::{
    agents::tests::admin,
    conversations::tests::{seeded, sent},
    hosts::fake::{self, AgentStep, FakeHost},
    i18n::{Locale, render_stored},
};
use ferry_protocol::agent::{Event, Outcome};
use std::sync::{Arc, atomic::Ordering};

/// An online Runner served by a fake channel. Fakes are registered process-wide,
/// so ids are random rather than from this test's own id generator.
async fn runner(s: &AppState, name: &str) -> (i64, Arc<FakeHost>) {
    let id = i64::from(rand::random::<u32>()) + 10_000_000;
    hosts::Entity::insert(fake::host_row(1, id, name, "online").into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    (id, fake::register(id))
}

/// A shared Agent on the Claude test model, pinned to no host.
async fn floating_agent(s: &AppState) -> ai_agents::Model {
    let data = json!({"name":"Floating","runtime":"claude",
        "model_profile_id":crate::agents::tests::test_cli_model(1,"claude").to_string(),
        "owner_id":"1","system_prompt":"","visibility":"workspace","state":"enabled"});
    let (_, Json(created)) = crate::agents::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(data).unwrap()),
    )
    .await
    .unwrap();
    ai_agents::Entity::find_by_id(created["id"].as_str().unwrap().parse::<i64>().unwrap())
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}

async fn conversation(s: &AppState, agent: &ai_agents::Model, extra: Value) -> Id {
    let mut body = json!({"agent_id":Id::from(agent.id)});
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        body[key] = value;
    }
    let (status, Json(value)) = super::super::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    serde_json::from_value(value["id"].clone()).unwrap()
}

fn reply(session: &str, text: &str) -> Vec<AgentStep> {
    vec![
        AgentStep::Event(Event::Session {
            live_output: false,
            native_session_id: session.into(),
        }),
        AgentStep::Event(Event::Text {
            item_id: "answer".into(),
            text: text.into(),
            replace: true,
            parent_item_id: None,
        }),
        AgentStep::Event(Event::Finished {
            outcome: Outcome::Completed,
            usage: None,
            cause: None,
            resets_at: None,
        }),
    ]
}

/// Sends a message and runs its turn to the end, as the scheduler would.
async fn turn(s: &AppState, id: Id, client: &str) -> turns::Model {
    let turn = sent(s, id, client).await;
    let (_stop, stop) = tokio::sync::watch::channel(false);
    super::super::run::execute(s.clone(), turn, stop)
        .await
        .unwrap();
    turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}

async fn stored(s: &AppState, id: Id) -> (Configuration, String) {
    let c = conversations::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    (serde_json::from_str(&c.config).unwrap(), c.binding)
}

async fn notices(s: &AppState, id: Id) -> Vec<String> {
    chat::Entity::find()
        .filter(chat::Column::ConversationId.eq(id))
        .filter(chat::Column::Role.eq("notice"))
        .order_by_asc(chat::Column::Id)
        .all(&s.db)
        .await
        .unwrap()
        .iter()
        .map(|m| render_stored(Locale::EnUs, &m.prompt))
        .collect()
}

fn requests(fake: &FakeHost) -> Vec<ferry_protocol::agent::Request> {
    fake.agent_requests.lock().unwrap().clone()
}

#[tokio::test]
async fn creating_needs_no_runner_and_the_first_message_names_why_none_runs() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let id = conversation(&s, &agent, json!({})).await;
    let (config, binding) = stored(&s, id).await;
    assert_eq!(binding, UNBOUND);
    assert_eq!(i64::from(config.host_id), 0);
    let Json(detail) = super::super::detail(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert!(detail["host"].is_null());
    let failed = turn(&s, id, "no-runner").await;
    assert_eq!(failed.state, "failed");
    assert!(failed.error.contains("models.noRunner"), "{}", failed.error);
    assert_eq!(stored(&s, id).await.1, UNBOUND);
}

#[tokio::test]
async fn introduction_cli_real_turn_preserves_native_session_for_first_human_message() {
    let (_dir, s, _) = seeded().await;
    crate::entities::platform_state::Entity::update_many()
        .col_expr(crate::entities::platform_state::Column::ConversationConfig,sea_orm::sea_query::Expr::value(json!({"introduction_enabled":true,"introduction_instructions":"PRIVATE CLI INTRO"}).to_string()))
        .exec(&s.db).await.unwrap();
    let agent = floating_agent(&s).await;
    let (_, fake) = runner(&s, "introduction-runner").await;
    fake.agent_scripts.lock().unwrap().push_back(reply(
        "intro-native-session",
        "Generated native introduction",
    ));
    let id = conversation(&s, &agent, json!({})).await;
    let intro = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let (_stop, signal) = tokio::sync::watch::channel(false);
    super::super::run::execute(s.clone(), intro.id.into(), signal)
        .await
        .unwrap();
    let first = turns::Entity::find_by_id(intro.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.state, "completed", "{}", first.error);
    fake.agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("intro-native-session", "First human answer"));
    assert_eq!(
        turn(&s, id, "human-after-native-intro").await.state,
        "completed"
    );
    let sent = requests(&fake);
    assert_eq!(sent.len(), 2);
    assert!(sent[0].prompt.contains("<automatic_task"));
    assert!(sent[0].prompt.contains("PRIVATE CLI INTRO"));
    assert!(!sent[0].prompt.contains("<user_message>"));
    assert_eq!(
        sent[1].native_session_id.as_deref(),
        Some("intro-native-session")
    );
    let Json(public) = super::super::detail(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert!(!public.to_string().contains("PRIVATE CLI INTRO"));
    assert_eq!(
        public["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "user")
            .count(),
        1
    );
}

#[tokio::test]
async fn the_first_message_binds_a_host_that_later_messages_keep() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    let id = conversation(&s, &agent, json!({})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "first answer"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    let (config, binding) = stored(&s, id).await;
    assert_eq!(i64::from(config.host_id), alpha);
    assert_eq!(config.cwd, format!("/fake/workspaces/{id}-{}", agent.id));
    assert_ne!(binding, UNBOUND);
    let Json(detail) = super::super::detail(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert_eq!(detail["host"]["name"], "alpha");
    // Another Runner appearing does not move a working conversation.
    let (_, beta_fake) = runner(&s, "beta").await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "second answer"));
    assert_eq!(turn(&s, id, "two").await.state, "completed");
    let sent = requests(&alpha_fake);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].native_session_id.as_deref(), Some("s1"));
    assert!(requests(&beta_fake).is_empty());
    assert!(notices(&s, id).await.is_empty());
}

#[tokio::test]
async fn same_agent_keeps_two_rooms_native_sessions_directories_and_history_separate() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (_, host) = runner(&s, "shared-runner").await;
    let a = conversation(&s, &agent, json!({})).await;
    let b = conversation(&s, &agent, json!({})).await;
    for (room, session, marker) in [
        (a, "native-room-a", "ROOM_A_ONLY"),
        (b, "native-room-b", "ROOM_B_ONLY"),
        (a, "native-room-a", "ROOM_A_NEXT"),
        (b, "native-room-b", "ROOM_B_NEXT"),
    ] {
        host.agent_scripts
            .lock()
            .unwrap()
            .push_back(reply(session, marker));
        let (_, Json(value)) = super::super::send(
            State(s.clone()),
            admin(1),
            Path(("1".into(), room)),
            Json(super::super::Send {
                draft_version: None,
                reply_to: None,
                prompt: marker.into(),
                client_id: marker.into(),
                attachments: vec![],
            }),
        )
        .await
        .unwrap();
        let id: Id = serde_json::from_value(value["id"].clone()).unwrap();
        let (_stop, stop) = tokio::sync::watch::channel(false);
        super::super::run::execute(s.clone(), id, stop)
            .await
            .unwrap();
        assert_eq!(
            turns::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "completed"
        );
    }
    let calls = requests(&host);
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0].native_session_id, None);
    assert_eq!(calls[1].native_session_id, None);
    assert_eq!(calls[2].native_session_id.as_deref(), Some("native-room-a"));
    assert_eq!(calls[3].native_session_id.as_deref(), Some("native-room-b"));
    assert_ne!(calls[0].cwd, calls[1].cwd);
    assert_eq!(calls[0].cwd, calls[2].cwd);
    assert_eq!(calls[1].cwd, calls[3].cwd);
    for (index, own, other) in [
        (0, "ROOM_A_ONLY", "ROOM_B"),
        (1, "ROOM_B_ONLY", "ROOM_A"),
        (2, "ROOM_A_NEXT", "ROOM_B"),
        (3, "ROOM_B_NEXT", "ROOM_A"),
    ] {
        assert!(calls[index].prompt.contains(own));
        assert!(!calls[index].prompt.contains(other));
    }
    for (room, other) in [(a, "ROOM_B"), (b, "ROOM_A")] {
        let history = chat::Entity::find()
            .filter(chat::Column::ConversationId.eq(room))
            .all(&s.db)
            .await
            .unwrap();
        assert!(!history.is_empty());
        assert!(
            history
                .iter()
                .all(|message| !message.prompt.contains(other))
        );
    }
}

#[tokio::test]
async fn concurrent_first_turns_bind_one_host_once() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, _alpha_fake) = runner(&s, "alpha").await;
    let id = conversation(&s, &agent, json!({})).await;
    let turn = sent(&s, id, "race").await;
    let row = turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let c = conversations::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let scope = admin(1);
    let usable = |_: &str| true;
    let (first, second) = tokio::join!(
        place(&s, &scope, &row, &c, &agent, usable, false),
        place(&s, &scope, &row, &c, &agent, usable, false)
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.host.id, alpha);
    assert_eq!(second.host.id, alpha);
    // Exactly one of them bound it; the other used that binding.
    assert!(first.fresh != second.fresh);
    let (_, binding) = stored(&s, id).await;
    assert_eq!(
        serde_json::from_str::<Binding>(&binding)
            .unwrap()
            .canonical_directory,
        first.binding.canonical_directory
    );
    assert!(notices(&s, id).await.is_empty());
}

#[tokio::test]
async fn an_unusable_host_is_replaced_with_history_and_a_notice() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (_, alpha_fake) = runner(&s, "alpha").await;
    let id = conversation(&s, &agent, json!({})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "first answer"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    let (beta, beta_fake) = runner(&s, "beta").await;
    alpha_fake.unreachable.store(true, Ordering::SeqCst);
    beta_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s2", "moved answer"));
    assert_eq!(turn(&s, id, "two").await.state, "completed");
    let (config, _) = stored(&s, id).await;
    assert_eq!(i64::from(config.host_id), beta);
    let moved = requests(&beta_fake);
    assert_eq!(moved.len(), 1);
    // The old native session lives on alpha; Ferry's history goes along instead.
    assert_eq!(moved[0].native_session_id, None);
    assert!(
        moved[0].prompt.contains("first answer"),
        "{}",
        moved[0].prompt
    );
    let notices = notices(&s, id).await;
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].contains("alpha") && notices[0].contains("beta"),
        "{}",
        notices[0]
    );
    // The notice is part of the conversation as read by its members.
    let Json(detail) = super::super::detail(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    let shown = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "notice")
        .unwrap();
    assert!(
        !shown["prompt"]
            .as_str()
            .unwrap()
            .contains("$system_message")
    );
    assert_eq!(detail["host"]["name"], "beta");
}

#[tokio::test]
async fn a_bound_host_that_is_only_reconnecting_keeps_its_conversation() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    let id = conversation(&s, &agent, json!({})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "first answer"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    // Another host is available, but alpha is only gone for a moment: it was
    // seen just now (a real Runner's heartbeats keep this current).
    hosts::Entity::update_many()
        .col_expr(
            hosts::Column::SeenAt,
            sea_orm::sea_query::Expr::value(crate::db::now()),
        )
        .filter(hosts::Column::Id.eq(alpha))
        .exec(&s.db)
        .await
        .unwrap();
    let (_, beta_fake) = runner(&s, "beta").await;
    alpha_fake.unreachable.store(true, Ordering::SeqCst);
    let back = alpha_fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        back.unreachable.store(false, Ordering::SeqCst);
    });
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "same host answer"));
    assert_eq!(turn(&s, id, "two").await.state, "completed");
    let (config, _) = stored(&s, id).await;
    assert_eq!(i64::from(config.host_id), alpha, "stayed on its host");
    assert!(requests(&beta_fake).is_empty(), "never moved to beta");
    // Its CLI session continues; no "switched host" notice.
    assert_eq!(
        requests(&alpha_fake)
            .last()
            .unwrap()
            .native_session_id
            .as_deref(),
        Some("s1")
    );
    assert!(notices(&s, id).await.is_empty());
}

#[tokio::test]
async fn a_chosen_directory_never_moves_by_itself_and_can_be_released() {
    let (dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    let cwd = dir.path().to_string_lossy().replace('\\', "/");
    let id = conversation(&s, &agent, json!({"cwd":cwd})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "first answer"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    assert_eq!(i64::from(stored(&s, id).await.0.host_id), alpha);
    let (beta, beta_fake) = runner(&s, "beta").await;
    alpha_fake.unreachable.store(true, Ordering::SeqCst);
    let failed = turn(&s, id, "two").await;
    assert_eq!(failed.state, "failed");
    assert!(requests(&beta_fake).is_empty());
    assert_eq!(i64::from(stored(&s, id).await.0.host_id), alpha);
    assert_eq!(
        super::super::view_turn(&failed)["error_key"],
        "conversations.hostUnavailable"
    );
    let text = render_stored(Locale::EnUs, &failed.error);
    assert!(text.contains("alpha"), "{text}");
    // The user releases the host; the next message runs elsewhere, in a
    // Runner-managed directory, even once the old host is back.
    rebind(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id)),
        Json(Rebind {
            agent_id: None,
            room_agent_id: None,
        }),
    )
    .await
    .unwrap();
    let (released, binding) = stored(&s, id).await;
    assert_eq!(binding, UNBOUND);
    assert_eq!(released.pinned_directory, Some(false));
    assert!(
        rebind(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id)),
            Json(Rebind {
                agent_id: None,
                room_agent_id: None
            }),
        )
        .await
        .is_err()
    );
    alpha_fake.unreachable.store(false, Ordering::SeqCst);
    beta_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s2", "elsewhere"));
    assert_eq!(turn(&s, id, "three").await.state, "completed");
    let (config, _) = stored(&s, id).await;
    assert_eq!(i64::from(config.host_id), beta);
    assert_eq!(config.cwd, format!("/fake/workspaces/{id}-{}", agent.id));
    assert_eq!(requests(&alpha_fake).len(), 1);
    let notices = notices(&s, id).await;
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0].contains("alpha"), "{}", notices[0]);
    assert!(
        notices[1].contains("alpha") && notices[1].contains("beta"),
        "{}",
        notices[1]
    );
}

#[tokio::test]
async fn candidates_follow_request_pin_and_model_order() {
    let (_dir, s, _) = seeded().await;
    let mut agent = floating_agent(&s).await;
    let (a, _) = runner(&s, "a").await;
    let (b, _) = runner(&s, "b").await;
    let (c, _) = runner(&s, "c").await;
    let (offline, _) = runner(&s, "offline").await;
    hosts::Entity::update_many()
        .col_expr(
            hosts::Column::State,
            sea_orm::sea_query::Expr::value("offline"),
        )
        .filter(hosts::Column::Id.eq(offline))
        .exec(&s.db)
        .await
        .unwrap();
    let ids = |rows: Vec<hosts::Model>| rows.iter().map(|h| h.id).collect::<Vec<_>>();
    let ws = Id::from(1);
    // No model hosts: every online Runner by id.
    let mut online = vec![a, b, c];
    online.sort();
    assert_eq!(
        ids(agent_hosts::candidates(&s.db, ws, None, &agent, &[])
            .await
            .unwrap()),
        online
    );
    // Model hosts, in order and named even when offline, and nothing else.
    crate::entities::ai_model_profiles::Entity::update_many()
        .col_expr(
            crate::entities::ai_model_profiles::Column::Hosts,
            sea_orm::sea_query::Expr::value(
                json!([offline.to_string(), c.to_string(), a.to_string()]).to_string(),
            ),
        )
        .filter(crate::entities::ai_model_profiles::Column::Id.eq(agent.model_profile_id))
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(
        ids(agent_hosts::candidates(&s.db, ws, None, &agent, &[])
            .await
            .unwrap()),
        vec![offline, c, a]
    );
    // A legacy pin comes first, a requested host before it; exclusions apply.
    agent.host_id = b;
    assert_eq!(
        ids(agent_hosts::candidates(&s.db, ws, Some(a), &agent, &[c])
            .await
            .unwrap()),
        vec![a, b, offline]
    );
}

fn producing(session: &str, writes: &[(&str, &str)], text: &str) -> Vec<AgentStep> {
    let mut steps = vec![AgentStep::Event(Event::Session {
        live_output: false,
        native_session_id: session.into(),
    })];
    for (path, content) in writes {
        steps.push(AgentStep::Write((*path).into(), (*content).into()));
    }
    steps.push(AgentStep::Event(Event::Text {
        item_id: "answer".into(),
        text: text.into(),
        replace: true,
        parent_item_id: None,
    }));
    steps.push(AgentStep::Event(Event::Finished {
        outcome: Outcome::Completed,
        usage: None,
        cause: None,
        resets_at: None,
    }));
    steps
}

async fn reply_attachments(s: &AppState, id: Id) -> Vec<Value> {
    let reply = chat::Entity::find()
        .filter(chat::Column::ConversationId.eq(id))
        .filter(chat::Column::Role.eq("assistant"))
        .order_by_desc(chat::Column::Id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&reply.attachments).unwrap()
}

#[tokio::test]
async fn files_an_agent_writes_to_output_are_attached_to_its_reply_and_removed_from_the_host() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (_, alpha_fake) = runner(&s, "alpha").await;
    alpha_fake.browsable.store(true, Ordering::SeqCst);
    let id = conversation(&s, &agent, json!({})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(producing(
            "s1",
            &[
                ("output/计划.md", "# 本周计划"),
                ("output/data.csv", "名称,值\nA,1\n"),
                ("notes/draft.txt", "not delivered"),
            ],
            "Wrote 计划.md and data.csv.",
        ));
    assert_eq!(turn(&s, id, "make-files").await.state, "completed");
    // A read-only conversation writes only inside its managed directory.
    let request = &requests(&alpha_fake)[0];
    assert!(request.write_workdir);
    assert!(request.prompt.contains("./output/"));
    assert!(
        request
            .prompt
            .contains("You may write only inside your working directory")
    );
    // The files are downloadable conversation files on the Agent's reply.
    let attachments = reply_attachments(&s, id).await;
    let names: Vec<_> = attachments
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["data.csv", "计划.md"]);
    assert_eq!(attachments[0]["mime"], "text/csv");
    assert_eq!(attachments[1]["size"], "# 本周计划".len());
    let file: Id = serde_json::from_value(attachments[1]["file_id"].clone()).unwrap();
    let stored_file = super::super::files::resolve(&s.db, 1.into(), id, file)
        .await
        .unwrap();
    assert_eq!(stored_file.name, "计划.md");
    // Delivered files leave the host; other working files stay for later turns.
    let dir = format!("/fake/workspaces/{id}-{}", agent.id);
    let left: Vec<String> = alpha_fake.files.lock().unwrap().keys().cloned().collect();
    assert_eq!(left, [format!("{dir}/notes/draft.txt")]);
    // A turn that produces nothing adds nothing.
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "just text"));
    assert_eq!(turn(&s, id, "text-only").await.state, "completed");
    assert!(reply_attachments(&s, id).await.is_empty());
}

#[tokio::test]
async fn file_limits_become_a_notice_and_unconfinable_or_chosen_directories_never_collect() {
    let (dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (_, alpha_fake) = runner(&s, "alpha").await;
    alpha_fake.browsable.store(true, Ordering::SeqCst);
    let id = conversation(&s, &agent, json!({})).await;
    let many: Vec<(String, String)> = (0..11)
        .map(|i| (format!("output/{i}.md"), format!("# {i}")))
        .collect();
    let writes: Vec<(&str, &str)> = many.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let unlimited = conversation(&s, &agent, json!({})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(producing("unlimited", &writes, "made eleven"));
    assert_eq!(
        turn(&s, unlimited, "default-eleven").await.state,
        "completed"
    );
    assert_eq!(reply_attachments(&s, unlimited).await.len(), 11);
    alpha_fake.files.lock().unwrap().clear();
    crate::entities::platform_state::Entity::update_many()
        .col_expr(
            crate::entities::platform_state::Column::ResourceConfig,
            sea_orm::sea_query::Expr::value(json!({"file_count":10}).to_string()),
        )
        .exec(&s.db)
        .await
        .unwrap();
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(producing("s1", &writes, "made eleven"));
    assert_eq!(turn(&s, id, "too-many").await.state, "completed");
    assert!(reply_attachments(&s, id).await.is_empty());
    let notes = notices(&s, id).await;
    assert!(
        notes.iter().any(|n| n.contains("more files than allowed")),
        "{notes:?}"
    );
    // Content that does not match its extension is refused the same way.
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(producing(
            "s1",
            &[("output/deck.pptx", "slides as text")],
            "made a deck",
        ));
    alpha_fake.files.lock().unwrap().clear();
    assert_eq!(turn(&s, id, "fake-deck").await.state, "completed");
    assert!(
        notices(&s, id)
            .await
            .iter()
            .any(|n| n.contains("does not match its file type"))
    );
    // A chosen directory is never written to or collected from by this mode.
    let cwd = dir.path().to_string_lossy().replace('\\', "/");
    let chosen = conversation(&s, &agent, json!({"cwd":cwd})).await;
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(producing("s2", &[("output/x.md", "# x")], "wrote x"));
    assert_eq!(turn(&s, chosen, "chosen").await.state, "completed");
    let last = requests(&alpha_fake).last().cloned().unwrap();
    assert!(!last.write_workdir);
    assert!(last.prompt.contains("cannot deliver files"));
    assert!(reply_attachments(&s, chosen).await.is_empty());
    // A Runner that cannot confine writes gets the same explanation.
    let other = conversation(&s, &agent, json!({})).await;
    alpha_fake.agent_probe.lock().unwrap().replace({
        let mut probe = fake::probe_answer(
            ferry_protocol::agent::Runtime::Claude,
            &format!("/fake/workspaces/{other}-{}", agent.id),
        );
        probe.write_workdir = false;
        probe
    });
    alpha_fake
        .agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s3", "cannot"));
    assert_eq!(turn(&s, other, "old-runner").await.state, "completed");
    let last = requests(&alpha_fake).last().cloned().unwrap();
    assert!(!last.write_workdir);
    assert!(last.prompt.contains("too old to deliver files"));
}

#[tokio::test]
async fn resource_policy_checks_final_queued_events_before_persisting_them() {
    for (name, limits, script) in [
        (
            "turn",
            json!({"agent_turn_output_bytes":192}),
            vec![
                AgentStep::Event(Event::Session {
                    live_output: false,
                    native_session_id: "budget-session".into(),
                }),
                AgentStep::Event(Event::Text {
                    item_id: "first".into(),
                    text: "a".repeat(64),
                    replace: true,
                    parent_item_id: None,
                }),
                AgentStep::Event(Event::Text {
                    item_id: "second".into(),
                    text: "must-not-store".repeat(5),
                    replace: true,
                    parent_item_id: None,
                }),
                AgentStep::Event(Event::Finished {
                    outcome: Outcome::Completed,
                    usage: None,
                    cause: None,
                    resets_at: None,
                }),
            ],
        ),
        (
            "event",
            json!({"agent_event_bytes":100}),
            reply("budget-session", &"must-not-store".repeat(20)),
        ),
    ] {
        let (_dir, s, _) = seeded().await;
        let agent = floating_agent(&s).await;
        let (_, fake) = runner(&s, "budget-runner").await;
        crate::entities::platform_state::Entity::update_many()
            .col_expr(
                crate::entities::platform_state::Column::ResourceConfig,
                sea_orm::sea_query::Expr::value(limits.to_string()),
            )
            .exec(&s.db)
            .await
            .unwrap();
        let id = conversation(&s, &agent, json!({})).await;
        fake.agent_scripts.lock().unwrap().push_back(script);
        let result = turn(&s, id, name).await;
        assert_eq!(result.state, "failed", "{name}: {}", result.error);
        assert!(
            result.error.contains("conversations.outputLimit"),
            "{name}: {}",
            result.error
        );
        let persisted = events::Entity::find()
            .filter(events::Column::TurnId.eq(result.id))
            .all(&s.db)
            .await
            .unwrap();
        assert!(
            persisted
                .iter()
                .all(|event| !event.payload.contains("must-not-store")),
            "{name}"
        );
    }
}

// ---- Fixed-host models and imported CLI sessions

/// Makes the test Claude model run only on `host`, in `cwd` if given.
async fn fix_model(s: &AppState, host: i64, cwd: &str) {
    use crate::entities::ai_model_profiles as profiles;
    profiles::Entity::update_many()
        .col_expr(
            profiles::Column::HostMode,
            sea_orm::sea_query::Expr::value("fixed"),
        )
        .col_expr(
            profiles::Column::Hosts,
            sea_orm::sea_query::Expr::value(serde_json::to_string(&[Id::from(host)]).unwrap()),
        )
        .col_expr(profiles::Column::Cwd, sea_orm::sea_query::Expr::value(cwd))
        .filter(profiles::Column::Id.eq(crate::agents::tests::test_cli_model(1, "claude")))
        .exec(&s.db)
        .await
        .unwrap();
}

async fn reload(s: &AppState, turn: i64) -> turns::Model {
    turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}

fn script(fake: &FakeHost, steps: Vec<AgentStep>) {
    fake.agent_scripts.lock().unwrap().push_back(steps);
}

#[tokio::test]
async fn a_fixed_host_model_runs_only_there_and_waits_while_it_is_away() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (_, alpha_fake) = runner(&s, "alpha").await;
    let (beta, beta_fake) = runner(&s, "beta").await;
    fix_model(&s, beta, "").await;
    let id = conversation(&s, &agent, json!({})).await;
    script(&beta_fake, reply("s1", "first"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    assert_eq!(i64::from(stored(&s, id).await.0.host_id), beta);
    // Away: the message waits instead of failing over to alpha.
    beta_fake.unreachable.store(true, Ordering::SeqCst);
    let waiting = turn(&s, id, "two").await;
    assert_eq!(waiting.state, "waiting");
    assert!(
        render_stored(Locale::EnUs, &waiting.error).contains("Waiting for host beta"),
        "{}",
        waiting.error
    );
    assert!(requests(&alpha_fake).is_empty());
    // The conversation is busy meanwhile.
    assert!(super::super::has_active(&s.db, id).await.unwrap());
    // Back online: it is queued again and continues the native session there.
    beta_fake.unreachable.store(false, Ordering::SeqCst);
    assert_eq!(super::super::run::resume_waiting(&s).await.unwrap(), 1);
    let queued = reload(&s, waiting.id).await;
    assert_eq!(
        (queued.state.as_str(), queued.error.as_str()),
        ("queued", "")
    );
    script(&beta_fake, reply("s1", "second"));
    let (_stop, stop) = tokio::sync::watch::channel(false);
    super::super::run::execute(s.clone(), waiting.id.into(), stop)
        .await
        .unwrap();
    assert_eq!(reload(&s, waiting.id).await.state, "completed");
    let sent = requests(&beta_fake);
    assert_eq!(
        sent.last().unwrap().native_session_id.as_deref(),
        Some("s1")
    );
    assert!(requests(&alpha_fake).is_empty());
    assert!(notices(&s, id).await.is_empty());
}

#[tokio::test]
async fn a_turn_waiting_for_its_host_can_be_cancelled() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (beta, beta_fake) = runner(&s, "beta").await;
    fix_model(&s, beta, "").await;
    beta_fake.unreachable.store(true, Ordering::SeqCst);
    let id = conversation(&s, &agent, json!({})).await;
    let waiting = turn(&s, id, "one").await;
    assert_eq!(waiting.state, "waiting");
    super::super::cancel(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id, waiting.id.into())),
    )
    .await
    .unwrap();
    let cancelled = reload(&s, waiting.id).await;
    assert_eq!(
        (cancelled.state.as_str(), cancelled.error.as_str()),
        ("cancelled", "")
    );
    assert_eq!(super::super::run::resume_waiting(&s).await.unwrap(), 0);
}

#[tokio::test]
async fn moving_the_fixed_host_moves_its_conversations_with_their_history() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    let (beta, beta_fake) = runner(&s, "beta").await;
    fix_model(&s, alpha, "").await;
    let id = conversation(&s, &agent, json!({})).await;
    script(&alpha_fake, reply("s1", "on alpha"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    fix_model(&s, beta, "").await;
    script(&beta_fake, reply("s2", "on beta"));
    assert_eq!(turn(&s, id, "two").await.state, "completed");
    assert_eq!(i64::from(stored(&s, id).await.0.host_id), beta);
    let moved = requests(&beta_fake);
    assert_eq!(moved[0].native_session_id, None);
    assert!(moved[0].prompt.contains("on alpha"), "{}", moved[0].prompt);
    let notices = notices(&s, id).await;
    assert!(
        notices.len() == 1 && notices[0].contains("alpha") && notices[0].contains("beta"),
        "{notices:?}"
    );
}

#[tokio::test]
async fn a_fixed_hosts_directory_is_where_new_conversations_work() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    fix_model(&s, alpha, "/work/repo").await;
    let id = conversation(&s, &agent, json!({})).await;
    let (config, _) = stored(&s, id).await;
    assert_eq!(config.cwd, "/work/repo");
    assert!(config.directory_pinned(id.into(), agent.id));
    script(&alpha_fake, reply("s1", "done"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    assert_eq!(requests(&alpha_fake)[0].cwd, "/work/repo");
}

fn native(
    id: &str,
    cwd: &str,
    messages: &[(&str, &str)],
    truncated: bool,
) -> ferry_protocol::agent::NativeTranscript {
    use ferry_protocol::agent::{NativeMessage, NativeSession, NativeTranscript};
    NativeTranscript {
        session: NativeSession {
            id: id.into(),
            title: format!("Session {id}"),
            cwd: cwd.into(),
            updated_at: 1_700_000_000_000,
        },
        messages: messages
            .iter()
            .enumerate()
            .map(|(i, (role, text))| NativeMessage {
                role: (*role).into(),
                text: (*text).into(),
                at: 1_700_000_000_000 + i as i64,
            })
            .collect(),
        truncated,
    }
}

async fn listed(s: &AppState, agent: &ai_agents::Model) -> Result<Value> {
    super::super::imports::list(
        State(s.clone()),
        admin(1),
        Query(serde_json::from_value(json!({"agent_id": Id::from(agent.id)})).unwrap()),
    )
    .await
    .map(|Json(value)| value)
}

#[tokio::test]
async fn a_cli_session_on_the_fixed_host_is_imported_and_continued_there() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    fix_model(&s, alpha, "").await;
    alpha_fake.native.lock().unwrap().extend([
        native(
            "ses-new",
            "/home/me/app",
            &[("user", "fix the login"), ("assistant", "Fixed it.")],
            false,
        ),
        native("ses-old", "/home/me/old", &[("user", "hi")], true),
    ]);
    let list = listed(&s, &agent).await.unwrap();
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "ses-new");
    assert_eq!(items[0]["cwd"], "/home/me/app");
    assert!(items[0]["conversation_id"].is_null());
    assert_eq!(list["host"]["name"], "alpha");

    let id = conversation(&s, &agent, json!({"native_session_id": "ses-new"})).await;
    let c = conversations::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.title, "Session ses-new");
    assert_eq!(c.native_session_id, "ses-new");
    assert_ne!(c.binding, UNBOUND);
    let (config, _) = stored(&s, id).await;
    assert_eq!(
        (i64::from(config.host_id), config.cwd.as_str()),
        (alpha, "/home/me/app")
    );
    // History is read-only: no turn, no introduction.
    assert_eq!(
        turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .count(&s.db)
            .await
            .unwrap(),
        0
    );
    let Json(detail) = super::super::detail(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    let shown: Vec<(String, String)> = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["role"].as_str().unwrap().to_owned(),
                m["prompt"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(shown[0], ("user".into(), "fix the login".into()));
    assert_eq!(shown[1], ("assistant".into(), "Fixed it.".into()));
    assert_eq!(shown[2].0, "notice");
    assert!(notices(&s, id).await[0].contains("Imported 2 messages from the CLI session on alpha"));

    // The next message resumes that session in its directory, without replaying history.
    script(&alpha_fake, reply("ses-new", "continued"));
    assert_eq!(turn(&s, id, "next").await.state, "completed");
    let request = requests(&alpha_fake).pop().unwrap();
    assert_eq!(request.native_session_id.as_deref(), Some("ses-new"));
    assert_eq!(request.cwd, "/home/me/app");
    assert!(
        !request.prompt.contains("fix the login"),
        "{}",
        request.prompt
    );

    // Listing again names the conversation continuing it.
    let list = listed(&s, &agent).await.unwrap();
    assert_eq!(list["items"][0]["conversation_id"], json!(id));

    // A long session says only its latest messages came along.
    let older = conversation(
        &s,
        &agent,
        json!({"native_session_id": "ses-old", "title": "Mine"}),
    )
    .await;
    let older_row = conversations::Entity::find_by_id(older)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(older_row.title, "Mine");
    assert!(notices(&s, older).await[0].contains("latest 1 messages"));
}

#[tokio::test]
async fn importing_needs_a_fixed_host_model_and_an_existing_session() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, _) = runner(&s, "alpha").await;
    let refused = listed(&s, &agent).await.unwrap_err();
    assert_eq!(refused.2.unwrap().key, "conversations.importNeedsFixedHost");
    fix_model(&s, alpha, "").await;
    let body = json!({"agent_id": Id::from(agent.id), "native_session_id": "missing"});
    let missing = super::super::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.2.unwrap().key, "agents.nativeSessionMissing");
    let room = json!({"agent_id": Id::from(agent.id), "kind": "group", "native_session_id": "x"});
    let group = super::super::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(room).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(group.2.unwrap().key, "conversations.importPrivateOnly");
}

#[tokio::test]
async fn a_host_requested_at_creation_does_not_override_the_fixed_host() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (alpha, alpha_fake) = runner(&s, "alpha").await;
    let (beta, beta_fake) = runner(&s, "beta").await;
    fix_model(&s, beta, "").await;
    let id = conversation(&s, &agent, json!({"host_id": Id::from(alpha)})).await;
    script(&beta_fake, reply("s1", "done"));
    assert_eq!(turn(&s, id, "one").await.state, "completed");
    assert_eq!(i64::from(stored(&s, id).await.0.host_id), beta);
    assert!(requests(&alpha_fake).is_empty());
}

#[tokio::test]
async fn worktrees_r8_native_import_needs_recycle_capability_even_for_another_registration() {
    let (_dir, s, room) = seeded().await;
    let mut tree = super::super::worktrees::tests::protected(&s, room).await;
    assert!(!admission::native_requires_recycle(&s.db).await.unwrap());
    for state in ["recycling", "recycled", "restoring"] {
        tree.state = state.into();
        tree.clone()
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        assert!(admission::native_requires_recycle(&s.db).await.unwrap());
        let other = fake::host_row(2, 2, "other", "online");
        assert!(admission::native_host(&s, &other).await.is_err());
    }
}

#[tokio::test]
async fn worktrees_r8_unbound_tree_reserves_both_native_namespaces() {
    let (_dir, s, room) = seeded().await;
    let mut tree = super::super::worktrees::tests::protected(&s, room).await;
    let host = fake::host_row(2, 2, "other", "online");
    tree.binding_json = None;
    tree.state = "failed".into();
    let id = tree.id;
    tree.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    for name in ["worktrees", "worktree-recycle"] {
        let path = format!("/state/{name}/1/{id}");
        for cwd in [&path, &format!("{path}/nested")] {
            assert!(
                admission::protected_native(&s.db, &host, "", cwd)
                    .await
                    .unwrap()
            );
        }
        assert!(
            !admission::protected_native(&s.db, &host, "", &format!("{path}0"))
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn worktrees_wg9_other_installation_cannot_list_or_import_from_shared_login() {
    let (_dir, s, room) = seeded().await;
    let agent = floating_agent(&s).await;
    let (other, peer) = runner(&s, "other-installation").await;
    fix_model(&s, other, "").await;
    let tree = super::super::worktrees::tests::protected(&s, room).await;
    let cwd = format!("/state/worktrees/1/{}/sub", tree.id);
    peer.native.lock().unwrap().push(native(
        "shared-id",
        &cwd,
        &[("user", "sensitive body")],
        false,
    ));
    assert!(listed(&s, &agent).await.is_err());
    let mut config = Configuration::from_agent(&agent).unwrap();
    assert!(
        super::super::imports::prepare(&s, &admin(1), &agent, &mut config, "shared-id")
            .await
            .is_err()
    );
    assert_ne!(config.cwd, cwd);
}

#[tokio::test]
async fn a_chosen_effort_skips_hosts_that_cannot_apply_it() {
    let (_dir, s, _) = seeded().await;
    let agent = floating_agent(&s).await;
    let (_, old) = runner(&s, "alpha").await;
    old.agent_probe.lock().unwrap().replace({
        let mut probe = fake::probe_answer(
            ferry_protocol::agent::Runtime::Claude,
            "/fake/workspaces/old",
        );
        probe.effort = false;
        probe
    });
    let id = conversation(&s, &agent, json!({})).await;
    // Without a chosen effort the older Runner is used as before.
    old.agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s1", "one"));
    assert_eq!(turn(&s, id, "default").await.state, "completed");
    assert_eq!(requests(&old).last().unwrap().effort, None);

    crate::entities::ai_model_profiles::Entity::update_many()
        .col_expr(
            crate::entities::ai_model_profiles::Column::CliOptions,
            sea_orm::sea_query::Expr::value(r#"{"reasoning_effort":"low"}"#),
        )
        .filter(crate::entities::ai_model_profiles::Column::Id.eq(agent.model_profile_id))
        .exec(&s.db)
        .await
        .unwrap();
    let before = requests(&old).len();
    let refused = turn(&s, id, "refused").await;
    assert_eq!(refused.state, "failed");
    assert!(
        refused.error.contains("models.reasonEffort"),
        "{}",
        refused.error
    );
    assert_eq!(requests(&old).len(), before);

    let (_, new) = runner(&s, "beta").await;
    new.agent_scripts
        .lock()
        .unwrap()
        .push_back(reply("s2", "two"));
    assert_eq!(turn(&s, id, "moved").await.state, "completed");
    assert_eq!(
        requests(&new).last().unwrap().effort.as_deref(),
        Some("low")
    );
}
