//! Automation rules: each trigger and action, the loop guard, permissions,
//! the run log, and drafting a rule from a sentence.
use super::automation;
use super::tests::{create_item, id_of, patch, test_agent, viewer};
use crate::accounts::workspace::Scope;
use crate::agents::tests::{admin, setup};
use crate::entities::{work_item_events, work_items, workspace_roles};
use crate::error::{Json, Path, Query};
use crate::snowflake::Id;
use crate::state::AppState;
use axum::extract::State;
use sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder};
use serde_json::{Value, json};

/// The role member 1 has in workspace 1, which rules run as.
async fn grant(s: &AppState, permissions: &[&str]) {
    let permissions: Vec<String> = if permissions.is_empty() {
        admin(1).permissions.into_iter().collect()
    } else {
        permissions.iter().map(|p| p.to_string()).collect()
    };
    let role = workspace_roles::Model {
        id: 1,
        workspace_id: 1,
        name: "Automation test role".into(),
        permissions: serde_json::to_string(&permissions).unwrap(),
        builtin: 0,
        created_at: 0,
        updated_at: 0,
        version: 1,
    };
    if workspace_roles::Entity::find_by_id(1)
        .one(&s.db)
        .await
        .unwrap()
        .is_some()
    {
        workspace_roles::Entity::update(sea_orm::ActiveModelTrait::reset_all(
            role.into_active_model(),
        ))
        .exec(&s.db)
        .await
        .unwrap();
    } else {
        workspace_roles::Entity::insert(role.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
    }
}

async fn rule(s: &AppState, scope: Scope, body: Value) -> crate::error::Result<Value> {
    automation::create(
        State(s.clone()),
        scope,
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|(_, Json(v))| v)
}

async fn edit_rule(s: &AppState, id: &Value, body: Value) -> crate::error::Result<Value> {
    automation::update(
        State(s.clone()),
        admin(1),
        Path(("1".into(), serde_json::from_value(id.clone()).unwrap())),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(v)| v)
}

#[tokio::test]
async fn timed_work_keeps_the_origin_of_the_rule_and_due_date() {
    let (_dir, s) = setup().await;
    let trigger = json!({"type":"due","when":"today"});
    let created = crate::members::ownership::with_token_origin(
        true,
        rule(
            &s,
            admin(1),
            json!({"name":"Due","trigger":trigger,"actions":[{"type":"note","text":"Due today"}]}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(created["trigger"], trigger);
    let stored = crate::entities::work_item_rules::Entity::find_by_id(i64::from(id_of(&created)))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&stored.trigger_config).unwrap()["api_token"],
        true
    );

    let item = crate::members::ownership::with_token_origin(
        true,
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Timed work","due_date":"2026-01-10"}),
        ),
    )
    .await;
    let saved = work_items::Entity::find_by_id(i64::from(id_of(&item)))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.api_token_origin, 1);
}

async fn runs(s: &AppState) -> Vec<Value> {
    let Json(v) = automation::runs(
        State(s.clone()),
        viewer(1),
        Query(serde_json::from_value(json!({})).unwrap()),
    )
    .await
    .unwrap();
    let mut items = v["items"].as_array().unwrap().clone();
    items.reverse();
    items
}

/// (rule name, item number, result) of every run, oldest first.
async fn log(s: &AppState) -> Vec<(String, i64, String)> {
    runs(s)
        .await
        .iter()
        .map(|r| {
            (
                r["rule_name"].as_str().unwrap().to_owned(),
                r["work_item_number"].as_i64().unwrap(),
                r["result"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

async fn read(s: &AppState, id: Id) -> Value {
    super::api::get(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap()
        .0
}

async fn go(s: &AppState, id: Id, to: &str) -> Value {
    super::api::transition(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id)),
        Json(serde_json::from_value(json!({ "to": to })).unwrap()),
    )
    .await
    .unwrap()
    .0
}

async fn finish(s: &AppState, id: Id) -> Value {
    go(s, id, "in_progress").await;
    go(s, id, "review").await;
    go(s, id, "done").await
}

async fn actions_of(s: &AppState, id: Id) -> Vec<work_item_events::Model> {
    work_item_events::Entity::find()
        .filter(work_item_events::Column::WorkItemId.eq(i64::from(id)))
        .order_by_asc(work_item_events::Column::Id)
        .all(&s.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn rules_are_validated_and_managed_with_collaboration_update() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    let good = json!({"name":"Urgent bugs","trigger":{"type":"created"},"conditions":{"kind":"defect"},"actions":[{"type":"set_priority","priority":"urgent"}]});
    // Readers see rules and runs but cannot write them.
    assert_eq!(rule(&s, viewer(1), good.clone()).await.unwrap_err().0, 403);
    for bad in [
        json!({"name":"","trigger":{"type":"created"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"x".repeat(65),"trigger":{"type":"created"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"a","trigger":{"type":"sometimes"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"a","trigger":{"type":"due","when":"tomorrow"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"a","trigger":{"type":"status_changed","from":"done","to":"done"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[]}),
        json!({"name":"a","trigger":{"type":"created"},"conditions":{"kind":"epic"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"a","trigger":{"type":"created"},"conditions":{"color":"red"},"actions":[{"type":"note","text":"x"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"set_status","status":"sleeping"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"note","text":" "}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"set_assignee","assignee":"user:999"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"hand_to_agent","agent_id":"999"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"notify","channel_id":"999"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"set_iteration","iteration_id":"999"}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"create_child","kind":"task","title":""}]}),
        json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"close_parent","status":"review"}]}),
    ] {
        assert_eq!(
            rule(&s, admin(1), bad.clone()).await.unwrap_err().0,
            400,
            "{bad}"
        );
    }
    // Handing work to an Agent needs the right to run conversations.
    let mut no_run = admin(1);
    no_run.permissions.remove("conversations.run");
    assert_eq!(
        rule(
            &s,
            no_run,
            json!({"name":"a","trigger":{"type":"created"},"actions":[{"type":"hand_to_agent","agent_id":"5"}]})
        )
        .await
        .unwrap_err()
        .0,
        403
    );

    let saved = rule(&s, admin(1), good).await.unwrap();
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["runs_as"], "1");
    assert_eq!(saved["conditions"]["kind"], "defect");
    let Json(listed) = automation::list(State(s.clone()), viewer(1)).await.unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    // Another workspace sees none of it.
    let Json(other) = automation::list(State(s.clone()), admin(2)).await.unwrap();
    assert!(other["items"].as_array().unwrap().is_empty());

    // Disabled rules keep their settings and never run.
    let off = edit_rule(&s, &saved["id"], json!({"enabled": false}))
        .await
        .unwrap();
    assert_eq!(off["enabled"], false);
    assert_eq!(off["name"], "Urgent bugs");
    let bug = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Crash","severity":"major"}),
    )
    .await;
    assert_eq!(bug["priority"], "medium");
    assert!(log(&s).await.is_empty());
    edit_rule(&s, &saved["id"], json!({"enabled": true}))
        .await
        .unwrap();
    let bug = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Crash again","severity":"major"}),
    )
    .await;
    // The response already shows what the rule did.
    assert_eq!(bug["priority"], "urgent");

    // Deleting a rule keeps its runs in the log.
    let id: Id = serde_json::from_value(saved["id"].clone()).unwrap();
    assert_eq!(
        automation::remove(State(s.clone()), viewer(1), Path(("1".into(), id)))
            .await
            .unwrap_err()
            .0,
        403
    );
    automation::remove(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert_eq!(
        log(&s).await,
        [("Urgent bugs".to_owned(), 2, "succeeded".to_owned())]
    );
}

#[tokio::test]
async fn created_assignee_and_status_triggers_with_conditions() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Triage","trigger":{"type":"created"},
            "conditions":{"kind":"defect,task","priority":"high","title":"login"},
            "actions":[{"type":"set_assignee","assignee":"user:1"},{"type":"note","text":"Triaged automatically"}]}),
    )
    .await
    .unwrap();
    rule(
        &s,
        admin(1),
        json!({"name":"Owned","trigger":{"type":"assignee_changed"},"conditions":{"assignee":"user:1"},
            "actions":[{"type":"set_priority","priority":"urgent"}]}),
    )
    .await
    .unwrap();
    rule(
        &s,
        admin(1),
        json!({"name":"Reviewing","trigger":{"type":"status_changed","from":"in_progress","to":"review"},
            "actions":[{"type":"note","text":"Ready for review"}]}),
    )
    .await
    .unwrap();

    // Conditions: neither a medium-priority task nor one without "login" in the title.
    create_item(&s, admin(1), json!({"kind":"task","title":"Login page"})).await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Signup","priority":"high"}),
    )
    .await;
    assert!(log(&s).await.is_empty());

    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Fix LOGIN timeout","priority":"high"}),
    )
    .await;
    // Created → assigned → (assignee changed) → urgent, in one chain.
    assert_eq!(item["assignee_id"], "1");
    assert_eq!(item["priority"], "urgent");
    let id = id_of(&item);
    let history = actions_of(&s, id).await;
    let note = history
        .iter()
        .find(|e| e.action == "automation_note")
        .unwrap();
    assert_eq!(note.created_by, 0);
    assert!(note.detail.contains("Triaged automatically") && note.detail.contains("Triage"));
    assert_eq!(
        history.iter().filter(|e| e.action == "automation").count(),
        2
    );
    let all = runs(&s).await;
    assert_eq!(
        all.iter()
            .map(|r| (
                r["rule_name"].as_str().unwrap(),
                r["depth"].as_i64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [("Triage", 0), ("Owned", 1)]
    );
    assert_eq!(all[0]["trigger"], "created");
    assert_eq!(
        all[0]["detail"],
        json!([{"type":"set_assignee","changed":true},{"type":"note","changed":true}])
    );
    assert_eq!(all[0]["runs_as_name"], "Owner 1");

    // Status: only in_progress → review matches.
    go(&s, id, "in_progress").await;
    assert_eq!(log(&s).await.len(), 2);
    go(&s, id, "review").await;
    assert_eq!(
        log(&s).await.last().unwrap(),
        &("Reviewing".to_owned(), 3, "succeeded".to_owned())
    );
}

#[tokio::test]
async fn sub_items_done_blockers_done_and_closing_the_parent() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Accept story","trigger":{"type":"children_done"},"conditions":{"kind":"requirement","status":"todo,in_progress"},
            "actions":[{"type":"set_status","status":"review"}]}),
    )
    .await
    .unwrap();
    let story = create_item(&s, admin(1), json!({"kind":"requirement","title":"Story"})).await;
    let a = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"A","parent_id":story["id"]}),
    )
    .await;
    let b = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"B","parent_id":story["id"]}),
    )
    .await;
    finish(&s, id_of(&a)).await;
    assert_eq!(read(&s, id_of(&story)).await["status"], "todo");
    // The last sub-item closing finishes them all: todo → in progress → review.
    go(&s, id_of(&b), "closed").await;
    assert_eq!(read(&s, id_of(&story)).await["status"], "review");
    let statuses: Vec<String> = actions_of(&s, id_of(&story))
        .await
        .into_iter()
        .filter(|e| e.action == "status")
        .map(|e| e.detail)
        .collect();
    assert_eq!(statuses.len(), 2);

    // close_parent: a task done moves its finished siblings' parent to done.
    rule(
        &s,
        admin(1),
        json!({"name":"Close goal","trigger":{"type":"status_changed","to":"done"},"conditions":{"kind":"task"},
            "actions":[{"type":"close_parent","status":"done"}]}),
    )
    .await
    .unwrap();
    let goal = create_item(&s, admin(1), json!({"kind":"requirement","title":"Epic"})).await;
    let one = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"One","parent_id":goal["id"]}),
    )
    .await;
    let two = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Two","parent_id":goal["id"]}),
    )
    .await;
    finish(&s, id_of(&one)).await;
    // Two is still open: nothing to close yet, and the run says so.
    assert_eq!(read(&s, id_of(&goal)).await["status"], "todo");
    let last = runs(&s).await.pop().unwrap();
    assert_eq!(last["rule_name"], "Close goal");
    assert_eq!(
        last["detail"],
        json!([{"type":"close_parent","changed":false}])
    );
    finish(&s, id_of(&two)).await;
    // Close goal moves it to done; Accept story then no longer matches it.
    assert_eq!(read(&s, id_of(&goal)).await["status"], "done");

    // Blockers: when the last item blocking another is finished.
    rule(
        &s,
        admin(1),
        json!({"name":"Unblocked","trigger":{"type":"blocker_done"},
            "actions":[{"type":"set_priority","priority":"high"},{"type":"note","text":"Unblocked, go"}]}),
    )
    .await
    .unwrap();
    let first = create_item(&s, admin(1), json!({"kind":"task","title":"First"})).await;
    let second = create_item(&s, admin(1), json!({"kind":"task","title":"Second"})).await;
    let waiting = create_item(&s, admin(1), json!({"kind":"task","title":"Waiting"})).await;
    for blocker in [&first, &second] {
        super::links::create(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id_of(blocker))),
            Json(
                serde_json::from_value(json!({"kind":"blocks","target_id":waiting["id"]})).unwrap(),
            ),
        )
        .await
        .unwrap();
    }
    go(&s, id_of(&first), "closed").await;
    assert_eq!(read(&s, id_of(&waiting)).await["priority"], "medium");
    go(&s, id_of(&second), "closed").await;
    assert_eq!(read(&s, id_of(&waiting)).await["priority"], "high");
}

#[tokio::test]
async fn not_needed_and_due_dates() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Drop","trigger":{"type":"not_needed"},"actions":[{"type":"set_status","status":"closed"}]}),
    )
    .await
    .unwrap();
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Maybe","description":"Export to PDF"}),
    )
    .await;
    assert_eq!(item["status"], "todo");
    let closed = patch(
        &s,
        admin(1),
        id_of(&item),
        json!({"description":"Export to PDF - 客户说不需要了"}),
    )
    .await
    .unwrap();
    assert_eq!(closed["status"], "closed");
    // Created saying so, too.
    let born = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Old ask","description":"This is no longer needed."}),
    )
    .await;
    assert_eq!(born["status"], "closed");

    rule(
        &s,
        admin(1),
        json!({"name":"Late","trigger":{"type":"due","when":"overdue"},"conditions":{"priority":"high"},
            "actions":[{"type":"set_priority","priority":"urgent"},{"type":"note","text":"Overdue"}]}),
    )
    .await
    .unwrap();
    rule(
        &s,
        admin(1),
        json!({"name":"Today","trigger":{"type":"due","when":"today"},"actions":[{"type":"note","text":"Due today"}]}),
    )
    .await
    .unwrap();
    let late = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Late","priority":"high","due_date":"2026-01-05"}),
    )
    .await;
    let today = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Today","due_date":"2026-01-10"}),
    )
    .await;
    let finished = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Done late","priority":"high","due_date":"2026-01-01"}),
    )
    .await;
    finish(&s, id_of(&finished)).await;
    // 2026-01-10 12:00 UTC.
    let noon = 1_768_046_400_000;
    let before = log(&s).await.len();
    automation::scan_workspace(&s, 1, noon).await.unwrap();
    // Each rule fires once per item and due date; finished items never.
    automation::scan_workspace(&s, 1, noon).await.unwrap();
    let fired: Vec<(String, i64, String)> = log(&s).await.split_off(before);
    assert_eq!(
        fired,
        [
            ("Today".to_owned(), 4, "succeeded".to_owned()),
            ("Late".to_owned(), 3, "succeeded".to_owned()),
        ]
    );
    assert_eq!(read(&s, id_of(&late)).await["priority"], "urgent");
    assert!(
        actions_of(&s, id_of(&today))
            .await
            .iter()
            .any(|e| e.action == "automation_note")
    );
    // A new due date fires again.
    patch(
        &s,
        admin(1),
        id_of(&late),
        json!({"due_date":"2026-01-06","priority":"high"}),
    )
    .await
    .unwrap();
    automation::scan_workspace(&s, 1, noon).await.unwrap();
    assert_eq!(log(&s).await.len(), before + 3);
}

#[tokio::test]
async fn rules_cannot_loop_and_chains_stop_at_five() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Back","trigger":{"type":"status_changed","to":"in_progress"},"actions":[{"type":"set_status","status":"todo"}]}),
    )
    .await
    .unwrap();
    rule(
        &s,
        admin(1),
        json!({"name":"Forth","trigger":{"type":"status_changed","to":"todo"},"actions":[{"type":"set_status","status":"in_progress"}]}),
    )
    .await
    .unwrap();
    let item = create_item(&s, admin(1), json!({"kind":"task","title":"Ping"})).await;
    let moved = go(&s, id_of(&item), "in_progress").await;
    // Back → Forth → Back again would loop: held back and logged.
    assert_eq!(moved["status"], "in_progress");
    assert_eq!(
        log(&s).await,
        [
            ("Back".to_owned(), 1, "succeeded".to_owned()),
            ("Forth".to_owned(), 1, "succeeded".to_owned()),
            ("Back".to_owned(), 1, "skipped".to_owned()),
        ]
    );
    let skipped = runs(&s)
        .await
        .into_iter()
        .find(|r| r["result"] == "skipped")
        .unwrap();
    assert!(!skipped["error"].as_str().unwrap().is_empty());
    assert_eq!(skipped["depth"], 2);

    // Each new sub-item is a new (rule, item) pair: only the depth stops it.
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Split","trigger":{"type":"created"},"conditions":{"kind":"requirement"},
            "actions":[{"type":"create_child","kind":"requirement","title":"{title}+"}]}),
    )
    .await
    .unwrap();
    create_item(&s, admin(1), json!({"kind":"requirement","title":"R"})).await;
    let titles: Vec<String> = work_items::Entity::find()
        .order_by_asc(work_items::Column::Number)
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.title)
        .collect();
    assert_eq!(titles, ["R", "R+", "R++", "R+++", "R++++", "R+++++"]);
    let results: Vec<String> = log(&s).await.into_iter().map(|r| r.2).collect();
    assert_eq!(results.iter().filter(|r| *r == "succeeded").count(), 5);
    assert_eq!(results.iter().filter(|r| *r == "skipped").count(), 1);
}

#[tokio::test]
async fn failures_are_logged_and_never_block_the_change() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Assign","trigger":{"type":"created"},"actions":[{"type":"set_priority","priority":"low"}]}),
    )
    .await
    .unwrap();
    // The member the rule runs as no longer may change items.
    grant(&s, &["collaboration.read"]).await;
    let item = create_item(&s, admin(1), json!({"kind":"task","title":"Still saved"})).await;
    assert_eq!(item["title"], "Still saved");
    assert_eq!(item["priority"], "medium");
    let failed = runs(&s).await.pop().unwrap();
    assert_eq!(failed["result"], "failed");
    assert!(!failed["error"].as_str().unwrap().is_empty());

    // An action that cannot apply fails its run, after the actions before it.
    grant(&s, &[]).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Broken","trigger":{"type":"created"},"conditions":{"kind":"defect"},
            "actions":[{"type":"note","text":"first"},{"type":"create_child","kind":"goal","title":"No goal under a defect"},{"type":"note","text":"never"}]}),
    )
    .await
    .unwrap();
    let bug = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Bug","severity":"minor"}),
    )
    .await;
    assert_eq!(bug["title"], "Bug");
    let broken = runs(&s)
        .await
        .into_iter()
        .find(|r| r["rule_name"] == "Broken")
        .unwrap();
    assert_eq!(broken["result"], "failed");
    assert_eq!(broken["detail"], json!([{"type":"note","changed":true}]));
    let notes: Vec<String> = actions_of(&s, id_of(&bug))
        .await
        .into_iter()
        .filter(|e| e.action == "automation_note")
        .map(|e| e.detail)
        .collect();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("first"));
    assert_eq!(
        work_items::Entity::find()
            .filter(work_items::Column::Kind.eq("goal"))
            .all(&s.db)
            .await
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn handing_work_to_an_agent_executes_it() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    rule(
        &s,
        admin(1),
        json!({"name":"QA","trigger":{"type":"created"},"conditions":{"kind":"defect","priority":"high"},
            "actions":[{"type":"hand_to_agent","agent_id":agent,"note":"Reproduce it first"}]}),
    )
    .await
    .unwrap();
    let bug = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Checkout fails","severity":"major","priority":"high"}),
    )
    .await;
    assert_eq!(bug["assignee_kind"], "agent");
    assert_eq!(bug["assignee_id"], json!(agent));
    assert_eq!(bug["status"], "in_progress");
    let conversation: i64 = bug["conversation_id"].as_str().unwrap().parse().unwrap();
    assert_ne!(conversation, 0);
    let turns = crate::entities::ai_turns::Entity::find()
        .filter(crate::entities::ai_turns::Column::ConversationId.eq(conversation))
        .all(&s.db)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1);
    assert!(
        turns[0].prompt.contains("Checkout fails")
            && turns[0].prompt.contains("Reproduce it first")
    );
    assert_eq!(
        log(&s).await,
        [("QA".to_owned(), 1, "succeeded".to_owned())]
    );
    // Reassigned to a person, a rule hands it straight back to the Agent.
    let mut item = read(&s, id_of(&bug)).await;
    rule(
        &s,
        admin(1),
        json!({"name":"Again","trigger":{"type":"assignee_changed"},
            "actions":[{"type":"hand_to_agent","agent_id":agent}]}),
    )
    .await
    .unwrap();
    item = patch(
        &s,
        admin(1),
        id_of(&item),
        json!({"assignee_kind":"user","assignee_id":"1"}),
    )
    .await
    .unwrap();
    assert_eq!(item["assignee_kind"], "agent");
}

#[tokio::test]
async fn a_sentence_becomes_a_draft_rule() {
    let (dir, s) = setup().await;
    test_agent(&s, dir.path()).await;
    let draft = |text: &str| {
        let s = s.clone();
        let text = text.to_owned();
        async move {
            automation::draft(
                State(s),
                viewer(1),
                Query(serde_json::from_value(json!({ "text": text })).unwrap()),
            )
            .await
            .unwrap()
            .0
        }
    };
    let built = draft("缺陷创建时如果是高优先级就交给 Builder 处理").await;
    assert_eq!(built["trigger"], json!({"type":"created"}));
    assert_eq!(built["conditions"]["kind"], "defect");
    assert_eq!(built["conditions"]["priority"], "high");
    assert_eq!(built["actions"][0]["type"], "hand_to_agent");
    assert_eq!(built["remainder"], "");
    assert_eq!(built["name"], "缺陷创建时如果是高优先级就交给 Builder 处理");
    // Saved as drafted, it is a valid rule.
    let saved = rule(
        &s,
        admin(1),
        json!({"name": built["name"], "trigger": built["trigger"], "conditions": built["conditions"],
            "actions": built["actions"], "source_text": "缺陷创建时如果是高优先级就交给 Builder 处理"}),
    )
    .await
    .unwrap();
    assert_eq!(
        saved["source_text"],
        "缺陷创建时如果是高优先级就交给 Builder 处理"
    );
    let parent = draft("所有子任务完成后把父需求设为待验收").await;
    assert_eq!(parent["trigger"], json!({"type":"children_done"}));
    assert_eq!(
        parent["actions"],
        json!([{"type":"set_status","status":"review"}])
    );
    let unknown = draft("每周一提醒大家开会").await;
    assert_eq!(unknown["trigger"], Value::Null);
    assert!(!unknown["remainder"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn rules_an_agent_writes_wait_for_a_member_and_then_run_without_it() {
    let (_dir, s) = setup().await;
    grant(&s, &[]).await;
    let body = json!({"name":"Agent triage","trigger":{"type":"created"},"conditions":{"title":"crash"},
        "actions":[{"type":"set_priority","priority":"urgent"}]});
    let proposed = crate::platform_tools::as_agent(Id::from(7), rule(&s, admin(1), body.clone()))
        .await
        .unwrap();
    assert_eq!(proposed["proposed"], true);
    assert_eq!(proposed["enabled"], false);
    // Even asking for it, an Agent cannot switch a rule on.
    let mut asked = body.clone();
    asked["enabled"] = json!(true);
    let still = crate::platform_tools::as_agent(Id::from(7), rule(&s, admin(1), asked))
        .await
        .unwrap();
    assert_eq!(still["proposed"], true);

    let quiet = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"crash on login","severity":"major"}),
    )
    .await;
    assert_ne!(
        read(&s, id_of(&quiet)).await["priority"],
        "urgent",
        "a proposal never runs"
    );

    // A member's edit that does not switch it on leaves it a proposal.
    let kept = edit_rule(
        &s,
        &proposed["id"],
        json!({"name":"Agent triage (checked)"}),
    )
    .await
    .unwrap();
    assert_eq!(kept["proposed"], true);
    let on = edit_rule(&s, &proposed["id"], json!({"enabled": true}))
        .await
        .unwrap();
    assert_eq!(
        (on["enabled"].clone(), on["proposed"].clone()),
        (json!(true), json!(false))
    );
    let loud = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"crash on save","severity":"major"}),
    )
    .await;
    assert_eq!(
        read(&s, id_of(&loud)).await["priority"],
        "urgent",
        "enabled, it runs with no Agent"
    );

    // An Agent changing a live rule turns it back into a proposal.
    let changed = crate::platform_tools::as_agent(
        Id::from(7),
        automation::update(
            State(s.clone()),
            admin(1),
            Path((
                "1".into(),
                serde_json::from_value(proposed["id"].clone()).unwrap(),
            )),
            Json(serde_json::from_value(json!({"conditions":{"title":"crash,hang"}})).unwrap()),
        ),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(changed["proposed"], true);
}
