use super::api::*;
use crate::accounts::workspace::Scope;
use crate::agents::tests::{admin, setup};
use crate::entities::{work_item_events, work_items};
use crate::error::{Json, Path, Query};
use crate::snowflake::Id;
use crate::state::AppState;
use axum::extract::State;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) fn viewer(workspace: i64) -> Scope {
    let mut scope = admin(workspace);
    scope.permissions.retain(|p| p.ends_with(".read"));
    scope
}

pub(crate) async fn create_item(s: &AppState, scope: Scope, body: Value) -> Value {
    let (_, Json(item)) = create(
        State(s.clone()),
        scope,
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .unwrap();
    item
}

pub(crate) fn id_of(item: &Value) -> Id {
    serde_json::from_value(item["id"].clone()).unwrap()
}

pub(crate) async fn patch(
    s: &AppState,
    scope: Scope,
    id: Id,
    body: Value,
) -> crate::error::Result<Value> {
    update(
        State(s.clone()),
        scope,
        Path(("1".into(), id)),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(v)| v)
}

async fn events_of(s: &AppState, id: Id) -> Vec<work_item_events::Model> {
    work_item_events::Entity::find()
        .filter(work_item_events::Column::WorkItemId.eq(i64::from(id)))
        .order_by_asc(work_item_events::Column::Id)
        .all(&s.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn work_items_are_created_read_updated_deleted_with_history() {
    let (_dir, s) = setup().await;
    let goal = create_item(&s, admin(1), json!({"kind":"goal","title":"  Launch  "})).await;
    assert_eq!(goal["title"], "Launch");
    assert_eq!(goal["number"], 1);
    assert_eq!(goal["status"], "todo");
    assert_eq!(goal["priority"], "medium");
    assert_eq!(goal["progress"], 0);
    let task = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Write docs","parent_id":goal["id"],"assignee_kind":"user","assignee_id":"1","due_date":"2026-12-10","estimate_minutes":120}),
    )
    .await;
    assert_eq!(task["number"], 2);
    assert_eq!(task["assignee"]["name"], "Owner 1");
    assert_eq!(task["progress"], Value::Null);
    let id = id_of(&task);
    let Json(read) = get(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert_eq!(read["title"], "Write docs");
    let updated = patch(
        &s,
        admin(1),
        id,
        json!({"title":"Write the docs","priority":"high"}),
    )
    .await
    .unwrap();
    assert_eq!(updated["title"], "Write the docs");
    assert_eq!(updated["priority"], "high");
    let Json(history) = events(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert_eq!(history["items"][0]["action"], "updated");
    assert_eq!(history["items"][1]["action"], "created");
    assert_eq!(history["items"][0]["created_by_name"], "Owner 1");
    let Json(list) = list(
        State(s.clone()),
        admin(1),
        Query(HashMap::from([("kind".to_string(), "task".to_string())])),
    )
    .await
    .unwrap();
    assert_eq!(list["total"], 1);
    // A goal with live children cannot be deleted.
    let refused = remove(State(s.clone()), admin(1), Path(("1".into(), id_of(&goal))))
        .await
        .unwrap_err();
    assert_eq!(refused.0, axum::http::StatusCode::CONFLICT);
    remove(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    let gone = get(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap_err();
    assert_eq!(gone.0, axum::http::StatusCode::NOT_FOUND);
    remove(State(s.clone()), admin(1), Path(("1".into(), id_of(&goal))))
        .await
        .unwrap();
    // Numbers are never reused.
    let next = create_item(&s, admin(1), json!({"kind":"task","title":"After"})).await;
    assert_eq!(next["number"], 3);
    let actions: Vec<String> = events_of(&s, id)
        .await
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert_eq!(actions, ["created", "updated", "deleted"]);
    // Deleted items are invisible to every endpoint, history included.
    let hidden = events(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap_err();
    assert_eq!(hidden.0, 404);
    let detail: Value = serde_json::from_str(&events_of(&s, id).await[1].detail).unwrap();
    assert_eq!(detail["title"]["before"], "Write docs");
    assert_eq!(detail["title"]["after"], "Write the docs");
}

#[tokio::test]
async fn viewers_cannot_write() {
    let (_dir, s) = setup().await;
    let error = create(
        State(s.clone()),
        viewer(1),
        Json(serde_json::from_value(json!({"kind":"task","title":"x"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::FORBIDDEN);
    let item = create_item(&s, admin(1), json!({"kind":"task","title":"x"})).await;
    let error = patch(&s, viewer(1), id_of(&item), json!({"title":"y"}))
        .await
        .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::FORBIDDEN);
    let error = remove(
        State(s.clone()),
        viewer(1),
        Path(("1".into(), id_of(&item))),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::FORBIDDEN);
    get(
        State(s.clone()),
        viewer(1),
        Path(("1".into(), id_of(&item))),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn another_workspace_cannot_see_or_touch_an_item() {
    let (_dir, s) = setup().await;
    let item = create_item(&s, admin(1), json!({"kind":"task","title":"Private"})).await;
    let id = id_of(&item);
    let path = || Path(("2".into(), id));
    assert_eq!(
        get(State(s.clone()), admin(2), path()).await.unwrap_err().0,
        404
    );
    assert_eq!(
        patch(&s, admin(2), id, json!({"title":"x"}))
            .await
            .unwrap_err()
            .0,
        404
    );
    assert_eq!(
        remove(State(s.clone()), admin(2), path())
            .await
            .unwrap_err()
            .0,
        404
    );
    assert_eq!(
        events(State(s.clone()), admin(2), path())
            .await
            .unwrap_err()
            .0,
        404
    );
    let Json(list) = list(State(s.clone()), admin(2), Query(HashMap::new()))
        .await
        .unwrap();
    assert_eq!(list["total"], 0);
    // Not a parent either.
    let error = create(
        State(s.clone()),
        admin(2),
        Json(
            serde_json::from_value(json!({"kind":"task","title":"x","parent_id":item["id"]}))
                .unwrap(),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, 400);
}

#[tokio::test]
async fn concurrent_creates_get_consecutive_numbers() {
    let (_dir, s) = setup().await;
    let mut handles = Vec::new();
    for i in 0..20 {
        let s = s.clone();
        handles.push(tokio::spawn(async move {
            create_item(
                &s,
                admin(1),
                json!({"kind":"task","title":format!("Task {i}")}),
            )
            .await
        }));
    }
    let mut numbers = Vec::new();
    for handle in handles {
        numbers.push(handle.await.unwrap()["number"].as_i64().unwrap());
    }
    numbers.sort();
    assert_eq!(numbers, (1..=20).collect::<Vec<_>>());
}

#[tokio::test]
async fn the_breakdown_tree_has_any_depth_but_no_cycles_or_misplaced_kinds() {
    let (_dir, s) = setup().await;
    let try_create = |body: Value| {
        let s = s.clone();
        async move {
            create(
                State(s),
                admin(1),
                Json(serde_json::from_value(body).unwrap()),
            )
            .await
            .map(|(_, Json(v))| v)
        }
    };
    // Goals, requirements and tasks each nest as deep as the work needs.
    let mut goal = create_item(&s, admin(1), json!({"kind":"goal","title":"G0"})).await;
    let top = goal.clone();
    for level in 1..6 {
        goal = create_item(
            &s,
            admin(1),
            json!({"kind":"goal","title":format!("G{level}"),"parent_id":goal["id"]}),
        )
        .await;
    }
    let need = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"R","parent_id":goal["id"]}),
    )
    .await;
    let sub_need = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"R2","parent_id":need["id"]}),
    )
    .await;
    let mut task = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"T0","parent_id":sub_need["id"],"estimate_minutes":60}),
    )
    .await;
    let first_task = task.clone();
    let mut chain = vec![id_of(&task)];
    for level in 1..8 {
        task = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":format!("T{level}"),"parent_id":task["id"]}),
        )
        .await;
        chain.push(id_of(&task));
    }
    let bug = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"B","severity":"minor","parent_id":task["id"]}),
    )
    .await;
    // Misplaced kinds: nothing but tasks and defects under a task or defect,
    // requirements only under goals or requirements, goals only under goals.
    for body in [
        json!({"kind":"requirement","title":"x","parent_id":task["id"]}),
        json!({"kind":"goal","title":"x","parent_id":need["id"]}),
        json!({"kind":"goal","title":"x","parent_id":bug["id"]}),
    ] {
        assert_eq!(try_create(body.clone()).await.unwrap_err().0, 400, "{body}");
    }
    assert!(
        try_create(json!({"kind":"task","title":"under a bug","parent_id":bug["id"]}))
            .await
            .is_ok()
    );
    // Never under itself or anything below it.
    for (node, parent) in [
        (id_of(&top), &goal),
        (id_of(&top), &top),
        (chain[0], &task),
        (id_of(&need), &sub_need),
    ] {
        assert_eq!(
            patch(&s, admin(1), node, json!({"parent_id":parent["id"]}))
                .await
                .unwrap_err()
                .0,
            400,
            "{parent}"
        );
    }
    // A goal holding a requirement cannot become a task; a task holding
    // tasks can become a defect.
    assert_eq!(
        patch(&s, admin(1), id_of(&goal), json!({"kind":"task"}))
            .await
            .unwrap_err()
            .0,
        400
    );
    patch(
        &s,
        admin(1),
        chain[1],
        json!({"kind":"defect","severity":"major"}),
    )
    .await
    .unwrap();
    // A broken-down task reports progress from what it was broken into.
    let read = |id: Id| {
        let s = s.clone();
        async move {
            let Json(v) = get(State(s), admin(1), Path(("1".into(), id)))
                .await
                .unwrap();
            v
        }
    };
    let parent = read(id_of(&first_task)).await;
    assert_eq!(parent["children_count"], 1);
    assert_eq!(parent["progress"], 0);
    // The defect was broken down too (the task under it); a plain task has none.
    assert_eq!(read(id_of(&bug)).await["progress"], 0);
    let plain = create_item(&s, admin(1), json!({"kind":"task","title":"Plain"})).await;
    assert_eq!(plain["progress"], Value::Null);
    // Deleting needs the sub-items gone first.
    let err = remove(State(s.clone()), admin(1), Path(("1".into(), chain[0])))
        .await
        .unwrap_err();
    assert_eq!(err.0, 409);
}

#[tokio::test]
async fn severity_belongs_to_defects_and_kind_changes_clear_fields() {
    let (_dir, s) = setup().await;
    let bad = |body: Value| {
        let s = s.clone();
        async move {
            create(
                State(s),
                admin(1),
                Json(serde_json::from_value(body).unwrap()),
            )
            .await
            .unwrap_err()
            .0
        }
    };
    assert_eq!(bad(json!({"kind":"defect","title":"x"})).await, 400);
    assert_eq!(
        bad(json!({"kind":"task","title":"x","severity":"major"})).await,
        400
    );
    assert_eq!(bad(json!({"kind":"task","title":" "})).await, 400);
    assert_eq!(
        bad(json!({"kind":"task","title":"x".repeat(201)})).await,
        400
    );
    assert_eq!(bad(json!({"kind":"epic","title":"x"})).await, 400);
    assert_eq!(
        bad(json!({"kind":"task","title":"x","priority":"now"})).await,
        400
    );
    assert_eq!(
        bad(json!({"kind":"task","title":"x","start_date":"2026-12-10","due_date":"2026-12-09"}))
            .await,
        400
    );
    assert_eq!(
        bad(json!({"kind":"task","title":"x","due_date":"2026-13-01"})).await,
        400
    );
    assert_eq!(
        bad(json!({"kind":"task","title":"x","estimate_minutes":100001})).await,
        400
    );
    assert_eq!(
        bad(json!({"kind":"task","title":"x","assignee_kind":"user","assignee_id":"2"})).await,
        400
    );
    assert_eq!(
        bad(json!({"kind":"goal","title":"x","assignee_kind":"agent","assignee_id":"1"})).await,
        400
    );
    let defect = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Crash","severity":"critical","estimate_minutes":30}),
    )
    .await;
    assert_eq!(defect["severity"], "critical");
    let task = patch(&s, admin(1), id_of(&defect), json!({"kind":"task"}))
        .await
        .unwrap();
    assert_eq!(task["severity"], "");
    let goal = patch(&s, admin(1), id_of(&defect), json!({"kind":"goal"}))
        .await
        .unwrap();
    assert_eq!(goal["estimate_minutes"], 0);
    assert_eq!(
        patch(&s, admin(1), id_of(&defect), json!({"kind":"defect"}))
            .await
            .unwrap_err()
            .0,
        400
    );
}

#[tokio::test]
async fn reassignment_clears_the_conversation_and_records_it() {
    let (_dir, s) = setup().await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"x","assignee_kind":"user","assignee_id":"1"}),
    )
    .await;
    let id = id_of(&item);
    work_items::Entity::update_many()
        .col_expr(
            work_items::Column::ConversationId,
            sea_orm::sea_query::Expr::value(777i64),
        )
        .filter(work_items::Column::Id.eq(i64::from(id)))
        .exec(&s.db)
        .await
        .unwrap();
    let cleared = patch(
        &s,
        admin(1),
        id,
        json!({"assignee_kind":"","assignee_id":"0"}),
    )
    .await
    .unwrap();
    assert_eq!(cleared["conversation_id"], "0");
    assert_eq!(cleared["assignee"], Value::Null);
    let assigned = events_of(&s, id)
        .await
        .into_iter()
        .find(|e| e.action == "assigned")
        .unwrap();
    let detail: Value = serde_json::from_str(&assigned.detail).unwrap();
    assert_eq!(detail["conversation_id"], "777");
    assert_eq!(detail["assignee_kind"]["before"], "user");
    let blocked = patch(
        &s,
        admin(1),
        id,
        json!({"blocked_reason":"Waiting for keys"}),
    )
    .await
    .unwrap();
    assert_eq!(blocked["blocked"]["kind"], "manual");
    assert_eq!(blocked["blocked"]["reason"], "Waiting for keys");
    patch(&s, admin(1), id, json!({"blocked_reason":""}))
        .await
        .unwrap();
    let actions: Vec<String> = events_of(&s, id)
        .await
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert_eq!(actions, ["created", "assigned", "blocked", "unblocked"]);
}

async fn move_to(s: &AppState, id: Id, to: &str) -> crate::error::Result<Value> {
    transition(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id)),
        Json(serde_json::from_value(json!({ "to": to })).unwrap()),
    )
    .await
    .map(|Json(v)| v)
}

#[tokio::test]
async fn transitions_follow_the_table_and_track_closing() {
    let (_dir, s) = setup().await;
    let item = create_item(&s, admin(1), json!({"kind":"task","title":"Flow"})).await;
    let id = id_of(&item);
    let refused = move_to(&s, id, "done").await.unwrap_err();
    assert_eq!(refused.0, 409);
    assert_eq!(refused.2.unwrap().key, "collaboration.transition_invalid");
    assert_eq!(move_to(&s, id, "finished").await.unwrap_err().0, 400);
    assert_eq!(
        move_to(&s, id, "in_progress").await.unwrap()["status"],
        "in_progress"
    );
    assert_eq!(move_to(&s, id, "review").await.unwrap()["status"], "review");
    let done = move_to(&s, id, "done").await.unwrap();
    assert_eq!(done["status"], "done");
    assert!(done["closed_at"].as_i64().unwrap() > 0);
    assert_eq!(done["closed_by"], "1");
    let reopened = move_to(&s, id, "in_progress").await.unwrap();
    assert_eq!(reopened["closed_at"], 0);
    assert_eq!(reopened["closed_by"], "0");
    let closed = move_to(&s, id, "closed").await.unwrap();
    assert!(closed["closed_at"].as_i64().unwrap() > 0);
    assert_eq!(move_to(&s, id, "todo").await.unwrap()["closed_at"], 0);
    let error = transition(
        State(s.clone()),
        viewer(1),
        Path(("1".into(), id)),
        Json(serde_json::from_value(json!({"to":"in_progress"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, 403);
    let statuses: Vec<Value> = events_of(&s, id)
        .await
        .into_iter()
        .filter(|e| e.action == "status")
        .map(|e| serde_json::from_str::<Value>(&e.detail).unwrap()["after"].clone())
        .collect();
    assert_eq!(
        statuses,
        [
            "in_progress",
            "review",
            "done",
            "in_progress",
            "closed",
            "todo"
        ]
    );
}

#[tokio::test]
async fn repeated_inserts_at_one_board_position_keep_their_order() {
    let (_dir, s) = setup().await;
    let a = create_item(&s, admin(1), json!({"kind":"task","title":"A"})).await;
    let b = create_item(&s, admin(1), json!({"kind":"task","title":"B"})).await;
    let mut inserted: Vec<Value> = Vec::new();
    for i in 0..50 {
        let item = create_item(&s, admin(1), json!({"kind":"task","title":format!("N{i}")})).await;
        // Always straight after A, i.e. before the previously inserted card.
        let next = inserted.last().unwrap_or(&b).clone();
        rank(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id_of(&item))),
            Json(
                serde_json::from_value(json!({"before_id":a["id"],"after_id":next["id"]})).unwrap(),
            ),
        )
        .await
        .unwrap();
        inserted.push(item);
    }
    let Json(list) = list(
        State(s.clone()),
        admin(1),
        Query(HashMap::from([
            ("status".to_string(), "todo".to_string()),
            ("sort".to_string(), "rank".to_string()),
            ("page_size".to_string(), "100".to_string()),
        ])),
    )
    .await
    .unwrap();
    let titles: Vec<String> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_owned())
        .collect();
    let mut expected = vec!["A".to_string()];
    expected.extend((0..50).rev().map(|i| format!("N{i}")));
    expected.push("B".into());
    assert_eq!(titles, expected);
    // A neighbour from another column is refused.
    move_to(&s, id_of(&b), "in_progress").await.unwrap();
    let error = rank(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id_of(&a))),
        Json(serde_json::from_value(json!({"after_id":b["id"]})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, 400);
}

#[tokio::test]
async fn long_columns_are_renumbered_without_losing_order() {
    let (_dir, s) = setup().await;
    for i in 0..260 {
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":format!("{i:03}")}),
        )
        .await;
    }
    let rows = crate::collaboration::rank::column(1.into(), super::model::Status::Todo)
        .all(&s.db)
        .await
        .unwrap();
    assert!(
        rows.iter()
            .all(|r| r.rank.len() <= crate::collaboration::rank::MAX_LEN)
    );
    let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
    let expected: Vec<String> = (0..260).map(|i| format!("{i:03}")).collect();
    assert_eq!(titles, expected);
}

/// A workspace-1 Agent usable by the admin scope, as the conversation tests set it up.
pub(crate) async fn test_agent(s: &AppState, cwd: &std::path::Path) -> Id {
    use sea_orm::IntoActiveModel;
    crate::entities::workspace_roles::Entity::insert(
        crate::entities::workspace_roles::Model {
            id: 1,
            workspace_id: 1,
            name: "Collaboration test role".into(),
            permissions: serde_json::to_string(&admin(1).permissions).unwrap(),
            builtin: 0,
            created_at: 0,
            updated_at: 0,
            version: 1,
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    let data = json!({"name":"Builder","runtime":"claude","model_profile_id":crate::agents::tests::test_cli_model(1,"claude").to_string(),"host_id":"1","owner_id":"1","cwd":cwd.to_string_lossy(),"system_prompt":"Build things","permission":"on_request","visibility":"workspace","state":"enabled"});
    let (_, Json(created)) = crate::agents::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(data).unwrap()),
    )
    .await
    .unwrap();
    serde_json::from_value(created["id"].clone()).unwrap()
}

pub(crate) async fn insert_turn(
    s: &AppState,
    conversation: i64,
    state: &str,
    created: i64,
    updated: i64,
) -> i64 {
    use sea_orm::IntoActiveModel;
    let id = i64::from(s.next_id().unwrap());
    crate::entities::ai_turns::Entity::insert(
        crate::entities::ai_turns::Model {
            id,
            workspace_id: 1,
            conversation_id: conversation,
            owner_id: 1,
            expires_at: 0,
            version: 1,
            created_at: created,
            updated_at: updated,
            state: state.into(),
            lease_owner: String::new(),
            client_id: format!("c{id}"),
            prompt: "work".into(),
            attachments: "[]".into(),
            native_session_id: String::new(),
            candidate_session: String::new(),
            error: String::new(),
            api_token_origin: 0,
            usage: String::new(),
            decisions: "{}".into(),
            purpose: "message".into(),
            introduction_id: 0,
            introduction_locale: String::new(),
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    id
}

fn utc(day: u32, hour: u32, minute: u32) -> i64 {
    use chrono::TimeZone;
    chrono::Utc
        .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
        .unwrap()
        .timestamp_millis()
}

#[tokio::test]
async fn overview_counts_timeline_and_workload_exactly() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let g1 = create_item(&s, admin(1), json!({"kind":"goal","title":"G1"})).await;
    let g2 = create_item(&s, admin(1), json!({"kind":"goal","title":"G2"})).await;
    let item = |body: Value| create_item(&s, admin(1), body);
    let t1 = item(json!({"kind":"task","title":"t1","parent_id":g1["id"],"assignee_kind":"user","assignee_id":"1","start_date":"2026-12-07","due_date":"2026-12-08","estimate_minutes":240})).await;
    let t2 = item(json!({"kind":"task","title":"t2","parent_id":g1["id"],"assignee_kind":"user","assignee_id":"1","due_date":"2026-12-10","estimate_minutes":60})).await;
    let t3 = item(json!({"kind":"defect","title":"t3","severity":"minor","parent_id":g1["id"],"assignee_kind":"user","assignee_id":"1","estimate_minutes":30})).await;
    let t4 = item(json!({"kind":"task","title":"t4","parent_id":g2["id"],"assignee_kind":"agent","assignee_id":agent,"due_date":"2026-12-11"})).await;
    let t5 = item(json!({"kind":"task","title":"t5","parent_id":g2["id"],"assignee_kind":"user","assignee_id":"1","start_date":"2026-12-09","due_date":"2026-12-09","estimate_minutes":90,"blocked_reason":"keys"})).await;
    let t6 = item(json!({"kind":"task","title":"t6","parent_id":g2["id"],"due_date":"2026-12-01"}))
        .await;
    for (it, path) in [
        (&t1, &["in_progress"][..]),
        (&t2, &["in_progress", "review", "done"][..]),
        (&t4, &["in_progress"][..]),
        (&t6, &["closed"][..]),
    ] {
        for to in path {
            move_to(&s, id_of(it), to).await.unwrap();
        }
    }
    let conversation = i64::from(s.next_id().unwrap());
    work_items::Entity::update_many()
        .col_expr(
            work_items::Column::ConversationId,
            sea_orm::sea_query::Expr::value(conversation),
        )
        .filter(work_items::Column::Id.eq(i64::from(id_of(&t4))))
        .exec(&s.db)
        .await
        .unwrap();
    insert_turn(&s, conversation, "completed", utc(1, 9, 0), utc(1, 9, 40)).await;
    insert_turn(&s, conversation, "completed", utc(8, 10, 0), utc(8, 10, 30)).await;
    insert_turn(&s, conversation, "failed", utc(9, 1, 0), utc(9, 1, 15)).await;

    let now = utc(9, 4, 0); // Wednesday
    let value = super::overview::overview_at(&s.db, 1.into(), Default::default(), now)
        .await
        .unwrap();
    assert_eq!(value["from"], "2026-12-07");
    assert_eq!(value["to"], "2026-12-13");
    let stats = &value["stats"];
    for (key, expected) in [
        ("done_percent", 14),
        ("total", 6),
        ("in_progress", 2),
        ("blocked", 2),
        ("overdue", 1),
        ("due_this_week", 3),
    ] {
        assert_eq!(stats[key], expected, "{key}: {stats}");
    }
    // Each key number splits exactly into tasks and defects.
    for key in [
        "total",
        "done",
        "in_progress",
        "blocked",
        "overdue",
        "due_this_week",
    ] {
        assert_eq!(
            stats["by_kind"]["task"][key].as_u64().unwrap()
                + stats["by_kind"]["defect"][key].as_u64().unwrap(),
            stats[key].as_u64().unwrap(),
            "{key}: {stats}"
        );
    }
    let titles = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|i| i["title"].as_str().unwrap().to_owned())
            .collect()
    };
    let timeline = value["timeline"].as_array().unwrap();
    assert_eq!(timeline.len(), 2);
    assert_eq!(timeline[0]["goal"]["title"], "G1");
    assert_eq!(titles(&timeline[0]["items"]), ["t1", "t2"]);
    assert_eq!(timeline[1]["goal"]["progress"], 0);
    assert_eq!(titles(&timeline[1]["items"]), ["t6", "t5", "t4"]);
    assert_eq!(timeline[1]["items"][2]["blocked"]["kind"], "failed");
    assert_eq!(timeline[1]["items"][1]["blocked"]["kind"], "manual");
    assert_eq!(titles(&value["unscheduled"]), ["t3"]);
    let minutes = |row: &Value| -> Vec<i64> {
        row["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["minutes"].as_i64().unwrap())
            .collect()
    };
    let workload = value["workload"].as_array().unwrap();
    assert_eq!(workload.len(), 2);
    let person = workload
        .iter()
        .find(|w| w["assignee"]["kind"] == "user")
        .unwrap();
    assert_eq!(person["assignee"]["name"], "Owner 1");
    assert_eq!(minutes(person), [120, 120, 90, 0, 0, 0, 0]);
    assert_eq!(person["unscheduled_count"], 1);
    let robot = workload
        .iter()
        .find(|w| w["assignee"]["kind"] == "agent")
        .unwrap();
    assert_eq!(robot["assignee"]["name"], "Builder");
    assert_eq!(minutes(robot), [0, 30, 15, 0, 0, 0, 0]);

    // Each key number's list shows exactly the items it counted.
    let focus = |name: &'static str| super::overview::focus_ids_at(&s.db, 1.into(), name, now);
    let title_of = |id: &i64| -> String {
        [&t1, &t2, &t3, &t4, &t5, &t6]
            .iter()
            .find(|v| i64::from(id_of(v)) == *id)
            .map(|v| v["title"].as_str().unwrap().to_owned())
            .unwrap()
    };
    let named = |ids: Vec<i64>| -> Vec<String> {
        let mut out: Vec<String> = ids.iter().map(title_of).collect();
        out.sort();
        out
    };
    assert_eq!(named(focus("blocked").await.unwrap()), ["t4", "t5"]);
    assert_eq!(named(focus("overdue").await.unwrap()), ["t1"]);
    assert_eq!(
        named(focus("due_this_week").await.unwrap()),
        ["t1", "t4", "t5"]
    );
    assert_eq!(focus("everything").await.unwrap_err().0, 400);
    // Status and total tiles count tasks/defects only, never goals.
    assert_eq!(named(focus("in_progress").await.unwrap()), ["t1", "t4"]);
    assert_eq!(named(focus("done").await.unwrap()), ["t2"]);
    assert_eq!(focus("total").await.unwrap().len(), 6);
    let Json(blocked) = list(
        State(s.clone()),
        admin(1),
        Query(HashMap::from([("focus".to_owned(), "blocked".to_owned())])),
    )
    .await
    .unwrap();
    assert_eq!(blocked["total"], 2);

    // Goal filter keeps one subtree; a reversed range is refused.
    let only = super::overview::overview_at(
        &s.db,
        1.into(),
        serde_json::from_value(json!({"goal": g2["id"]})).unwrap(),
        now,
    )
    .await
    .unwrap();
    assert_eq!(only["stats"]["total"], 3);
    let error = super::overview::overview_at(
        &s.db,
        1.into(),
        serde_json::from_value(json!({"from":"2026-12-10","to":"2026-12-01"})).unwrap(),
        now,
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, 400);

    // The list's goal filter takes the same subtree, sub-goals included.
    let g3 = create_item(
        &s,
        admin(1),
        json!({"kind":"goal","title":"G3","parent_id":g2["id"]}),
    )
    .await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"t7","parent_id":g3["id"]}),
    )
    .await;
    let goal = |id: &Value| {
        Query(HashMap::from([
            ("goal".to_owned(), id.as_str().unwrap().to_owned()),
            ("kind".to_owned(), "task,defect".to_owned()),
            ("sort".to_owned(), "number".to_owned()),
        ]))
    };
    let Json(subtree) = list(State(s.clone()), admin(1), goal(&g2["id"]))
        .await
        .unwrap();
    let titles: Vec<&str> = subtree["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["t4", "t5", "t6", "t7"]);
}

/// User 2 as an active member of workspace 1 with every permission.
async fn second_member(s: &AppState) -> Scope {
    use sea_orm::Set;
    crate::entities::workspace_members::Entity::insert(
        crate::entities::workspace_members::ActiveModel {
            id: Set(50),
            workspace_id: Set(1),
            user_id: Set(2),
            role_id: Set(1),
            state: Set("active".into()),
            created_at: Set(0),
            updated_at: Set(0),
            version: Set(1),
        },
    )
    .exec(&s.db)
    .await
    .unwrap();
    let mut scope = admin(1);
    scope.user.id = 2.into();
    scope.user.name = "Owner 2".into();
    scope
}

async fn execute_as(s: &AppState, scope: Scope, id: Id, note: &str) -> crate::error::Result<Value> {
    super::agent::execute(
        State(s.clone()),
        scope,
        Path(("1".into(), id)),
        Json(serde_json::from_value(json!({ "note": note })).unwrap()),
    )
    .await
    .map(|Json(v)| v)
}

async fn turns_of(s: &AppState, conversation: i64) -> Vec<crate::entities::ai_turns::Model> {
    crate::entities::ai_turns::Entity::find()
        .filter(crate::entities::ai_turns::Column::ConversationId.eq(conversation))
        .filter(crate::entities::ai_turns::Column::Purpose.ne("introduction"))
        .order_by_asc(crate::entities::ai_turns::Column::Id)
        .all(&s.db)
        .await
        .unwrap()
}

async fn end_latest(s: &AppState, conversation: i64, state: &str) {
    let latest = turns_of(s, conversation).await.pop().unwrap();
    crate::entities::ai_turns::Entity::update_many()
        .col_expr(
            crate::entities::ai_turns::Column::State,
            sea_orm::sea_query::Expr::value(state),
        )
        .filter(crate::entities::ai_turns::Column::Id.eq(latest.id))
        .exec(&s.db)
        .await
        .unwrap();
    super::agent::on_turn_finished(s, conversation.into(), latest.id, state)
        .await
        .unwrap();
}

async fn read(s: &AppState, id: Id) -> Value {
    get(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap()
        .0
}

#[tokio::test]
async fn unsharing_stops_a_work_item_agent_turn() {
    use crate::entities::{ai_chat_agents, ai_chat_turns};
    use sea_orm::{ActiveModelTrait, IntoActiveModel, Set, TransactionTrait};
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let item = create_item(&s, admin(1), json!({
        "kind": "task", "title": "Work on the shared host", "assignee_kind": "agent", "assignee_id": agent,
    })).await;
    let id = id_of(&item);
    let started = execute_as(&s, admin(1), id, "").await.unwrap();
    let room: Id = serde_json::from_value(started["conversation_id"].clone()).unwrap();
    let turn = turns_of(&s, room.into()).await.pop().unwrap();
    // Claiming only takes the turn lease. Record the placement a Runner launch would save.
    let link = ai_chat_turns::Entity::find_by_id(turn.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let placed = ai_chat_agents::Entity::find_by_id(link.chat_agent_id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut config: crate::conversations::Configuration =
        serde_json::from_str(&placed.config).unwrap();
    config.host_id = 1.into();
    let mut placed = placed.into_active_model();
    placed.config = Set(serde_json::to_string(&config).unwrap());
    placed.update(&s.db).await.unwrap();
    let (running, _, _) = crate::conversations::run::claim(&s, turn.id.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(running.state, "running");

    let tx = s.db.begin().await.unwrap();
    crate::conversations::cancel_machine_turns(&s, &tx, 1, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let item = read(&s, id).await;
    assert_eq!(item["status"], "in_progress");
    assert_eq!(item["blocked"]["kind"], "stopped");
    let stopped = turns_of(&s, room.into()).await.pop().unwrap();
    assert_eq!(
        crate::i18n::decode_stored(&stopped.error).unwrap().key,
        "execution.machinePermissionRevoked"
    );
}

#[tokio::test]
async fn agents_work_items_in_a_shared_room_and_their_turns_move_the_item() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let clicker = second_member(&s).await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Ship it","description":"Do the thing","due_date":"2026-12-24","assignee_kind":"agent","assignee_id":agent}),
    )
    .await;
    let id = id_of(&item);

    // First run: a group room with the clicker and the creator, linked at once.
    let started = execute_as(&s, clicker.clone(), id, "").await.unwrap();
    assert_eq!(started["status"], "in_progress");
    assert_eq!(started["conversation_state"], "active");
    let conversation: i64 = started["conversation_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(conversation, 0);
    let room = crate::entities::ai_conversations::Entity::find_by_id(conversation)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(room.owner_id, 2);
    assert!(room.title.starts_with("#1 Ship it"));
    let mut members: Vec<i64> = crate::entities::ai_chat_members::Entity::find()
        .filter(crate::entities::ai_chat_members::Column::ConversationId.eq(conversation))
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.user_id)
        .collect();
    members.sort();
    assert_eq!(members, [1, 2]);
    let sent = turns_of(&s, conversation).await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].prompt.contains("#1 Ship it") && sent[0].prompt.contains("Do the thing"));
    assert!(sent[0].prompt.contains("2026-12-24"));

    // Busy: not queued behind the running turn.
    let busy = execute_as(&s, admin(1), id, "").await.unwrap_err();
    assert_eq!(busy.0, 409);
    assert_eq!(busy.2.unwrap().key, "collaboration.agent_busy");

    // Completed → review, recorded as the Agent's.
    end_latest(&s, conversation, "completed").await;
    let reviewed = read(&s, id).await;
    assert_eq!(reviewed["status"], "review");
    assert_eq!(reviewed["blocked"], Value::Null);
    let finished = events_of(&s, id)
        .await
        .into_iter()
        .find(|e| e.action == "agent_finished")
        .unwrap();
    assert_eq!(finished.created_by, 0);

    // Rework from review reuses the room and continues.
    let again = execute_as(&s, admin(1), id, "Please add tests")
        .await
        .unwrap();
    assert_eq!(again["status"], "in_progress");
    assert_eq!(again["conversation_id"], started["conversation_id"]);
    let latest = turns_of(&s, conversation).await.pop().unwrap();
    assert!(
        latest.prompt.contains("Continue working on #1")
            && latest.prompt.contains("Please add tests")
    );

    // Failure and stop leave the status and show why it is stuck.
    end_latest(&s, conversation, "failed").await;
    let failed = read(&s, id).await;
    assert_eq!(failed["status"], "in_progress");
    assert_eq!(failed["blocked"]["kind"], "failed");
    end_latest(&s, conversation, "cancelled").await;
    assert_eq!(read(&s, id).await["blocked"]["kind"], "stopped");

    // Continuing after each failure sends a new message every time.
    for round in 0..2 {
        let before = turns_of(&s, conversation).await.len();
        execute_as(&s, admin(1), id, "").await.unwrap();
        assert_eq!(
            turns_of(&s, conversation).await.len(),
            before + 1,
            "round {round}"
        );
        end_latest(&s, conversation, "failed").await;
    }
}

#[tokio::test]
async fn a_failed_send_keeps_the_room_and_a_retry_reuses_it() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Bug","severity":"major","assignee_kind":"agent","assignee_id":agent}),
    )
    .await;
    let id = id_of(&item);
    let started = execute_as(&s, admin(1), id, "").await.unwrap();
    let conversation: i64 = started["conversation_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    end_latest(&s, conversation, "completed").await;
    // The room's Agent row is gone: sending fails, nothing else changes.
    let set_state = |state: &'static str| {
        let s = s.clone();
        async move {
            crate::entities::ai_chat_agents::Entity::update_many()
                .col_expr(
                    crate::entities::ai_chat_agents::Column::State,
                    sea_orm::sea_query::Expr::value(state),
                )
                .filter(crate::entities::ai_chat_agents::Column::ConversationId.eq(conversation))
                .exec(&s.db)
                .await
                .unwrap();
        }
    };
    set_state("removed").await;
    assert!(execute_as(&s, admin(1), id, "").await.is_err());
    let kept = read(&s, id).await;
    assert_eq!(kept["status"], "review");
    assert_eq!(kept["conversation_id"], started["conversation_id"]);
    set_state("active").await;
    let retried = execute_as(&s, admin(1), id, "").await.unwrap();
    assert_eq!(retried["conversation_id"], started["conversation_id"]);
    assert_eq!(retried["status"], "in_progress");

    // Only Agent-assigned, unfinished tasks/defects can be handed over.
    let human = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Mine","assignee_kind":"user","assignee_id":"1"}),
    )
    .await;
    let error = execute_as(&s, admin(1), id_of(&human), "")
        .await
        .unwrap_err();
    assert_eq!(error.2.unwrap().key, "collaboration.not_executable");
}

#[tokio::test]
async fn a_reassigned_item_ignores_its_old_room() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Moved","assignee_kind":"agent","assignee_id":agent}),
    )
    .await;
    let id = id_of(&item);
    let started = execute_as(&s, admin(1), id, "").await.unwrap();
    let conversation: i64 = started["conversation_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let moved = patch(
        &s,
        admin(1),
        id,
        json!({"assignee_kind":"user","assignee_id":"1"}),
    )
    .await
    .unwrap();
    assert_eq!(moved["conversation_id"], "0");
    end_latest(&s, conversation, "completed").await;
    let after = read(&s, id).await;
    assert_eq!(after["status"], "in_progress");
    assert_eq!(after["blocked"], Value::Null);
}

#[tokio::test]
async fn collaborators_work_beside_the_assignee_and_share_its_room() {
    let (dir, s) = setup().await;
    let lead = test_agent(&s, dir.path()).await;
    let data = json!({"name":"Tester","runtime":"claude","model_profile_id":crate::agents::tests::test_cli_model(1,"claude").to_string(),"host_id":"1","owner_id":"1","cwd":dir.path().to_string_lossy(),"system_prompt":"Test things","permission":"on_request","visibility":"workspace","state":"enabled"});
    let (_, Json(helper)) = crate::agents::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(data).unwrap()),
    )
    .await
    .unwrap();
    second_member(&s).await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Pair","assignee_kind":"agent","assignee_id":lead,
               "collaborators":[{"kind":"user","id":"2"},{"kind":"agent","id":helper["id"]},{"kind":"agent","id":lead}]}),
    )
    .await;
    // The assignee is not repeated as a collaborator.
    let names: Vec<&str> = item["collaborators"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Tester", "Owner 2"]);
    let id = id_of(&item);
    // A collaborator finds it among their items.
    let Json(theirs) = list(
        State(s.clone()),
        admin(1),
        Query(HashMap::from([
            ("assignee_kind".to_owned(), "user".to_owned()),
            ("assignee_id".to_owned(), "2".to_owned()),
        ])),
    )
    .await
    .unwrap();
    assert_eq!(theirs["total"], 1);
    // Handing it to the Agent brings the collaborators into its room.
    let started = execute_as(&s, admin(1), id, "").await.unwrap();
    let room: i64 = started["conversation_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut agents: Vec<i64> = crate::entities::ai_chat_agents::Entity::find()
        .filter(crate::entities::ai_chat_agents::Column::ConversationId.eq(room))
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.agent_id)
        .collect();
    agents.sort();
    let mut expected = vec![
        i64::from(lead),
        helper["id"].as_str().unwrap().parse().unwrap(),
    ];
    expected.sort();
    assert_eq!(agents, expected);
    let members: Vec<i64> = crate::entities::ai_chat_members::Entity::find()
        .filter(crate::entities::ai_chat_members::Column::ConversationId.eq(room))
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.user_id)
        .collect();
    assert!(members.contains(&2), "{members:?}");
    // Changes are kept in the history; goals take people only.
    patch(&s, admin(1), id, json!({"collaborators":[]}))
        .await
        .unwrap();
    let event = events_of(&s, id)
        .await
        .into_iter()
        .find(|e| e.action == "collaborators")
        .unwrap();
    let detail: Value = serde_json::from_str(&event.detail).unwrap();
    assert_eq!(detail["before"].as_array().unwrap().len(), 2);
    assert_eq!(detail["after"], json!([]));
    let refused = create(
        State(s.clone()),
        admin(1),
        Json(
            serde_json::from_value(json!({"kind":"goal","title":"G","collaborators":[{"kind":"agent","id":helper["id"]}]}))
                .unwrap(),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, 400);
}

#[tokio::test]
async fn agent_time_stays_with_the_agent_after_reassignment() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Handed over","assignee_kind":"agent","assignee_id":agent}),
    )
    .await;
    let id = id_of(&item);
    let started = execute_as(&s, admin(1), id, "").await.unwrap();
    let conversation: i64 = started["conversation_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    end_latest(&s, conversation, "completed").await;
    insert_turn(&s, conversation, "completed", utc(8, 10, 0), utc(8, 10, 30)).await;
    patch(
        &s,
        admin(1),
        id,
        json!({"assignee_kind":"user","assignee_id":"1"}),
    )
    .await
    .unwrap();
    // Only a start date: the estimate lands on that day.
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Starts","assignee_kind":"user","assignee_id":"1","start_date":"2026-12-09","estimate_minutes":45}),
    )
    .await;
    let now = utc(9, 4, 0);
    let value = super::overview::overview_at(&s.db, 1.into(), Default::default(), now)
        .await
        .unwrap();
    let minutes_of = |kind: &str| -> Vec<i64> {
        value["workload"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["assignee"]["kind"] == kind)
            .unwrap()["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["minutes"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(minutes_of("agent")[1], 30, "{value}");
    assert_eq!(minutes_of("user")[2], 45, "{value}");
    let person = value["workload"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["assignee"]["kind"] == "user")
        .unwrap()
        .clone();
    assert_eq!(person["unscheduled_count"], 1);
    // Filtered to the Agent, its earlier work still shows.
    let params: super::overview::Params =
        serde_json::from_value(json!({"assignee_kind":"agent","assignee_id": agent})).unwrap();
    let only = super::overview::overview_at(&s.db, 1.into(), params, now)
        .await
        .unwrap();
    let rows = only["workload"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{only}");
    assert_eq!(rows[0]["days"][1]["minutes"], 30);
}

#[tokio::test]
async fn another_members_private_agent_cannot_be_assigned() {
    let (dir, s) = setup().await;
    test_agent(&s, dir.path()).await;
    let data = json!({"name":"Mine","runtime":"claude","model_profile_id":crate::agents::tests::test_cli_model(1,"claude").to_string(),"host_id":"1","owner_id":"1","cwd":dir.path().to_string_lossy(),"system_prompt":"Mine","permission":"on_request","visibility":"owner","state":"enabled"});
    let (_, Json(private)) = crate::agents::create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(data).unwrap()),
    )
    .await
    .unwrap();
    let other = second_member(&s).await;
    let body = json!({"kind":"task","title":"Private","assignee_kind":"agent","assignee_id":private["id"]});
    let refused = create(
        State(s.clone()),
        other.clone(),
        Json(serde_json::from_value(body.clone()).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, 400);
    let mine = create_item(&s, admin(1), body).await;
    // Its owner may assign it; another member cannot reassign an item to it.
    let plain = create_item(&s, other.clone(), json!({"kind":"task","title":"Plain"})).await;
    let err = patch(
        &s,
        other,
        id_of(&plain),
        json!({"assignee_kind":"agent","assignee_id":private["id"]}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, 400);
    assert_eq!(mine["assignee_kind"], "agent");
}

#[tokio::test]
async fn joining_lets_a_non_member_read_the_room() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let item = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Watch","assignee_kind":"agent","assignee_id":agent}),
    )
    .await;
    let id = id_of(&item);
    let outsider = second_member(&s).await;
    let error = super::agent::join(State(s.clone()), outsider.clone(), Path(("1".into(), id)))
        .await
        .unwrap_err();
    assert_eq!(error.2.unwrap().key, "collaboration.no_conversation");
    let started = execute_as(&s, admin(1), id, "").await.unwrap();
    let conversation: Id = serde_json::from_value(started["conversation_id"].clone()).unwrap();
    let call = || crate::platform_tools::Call {
        method: "GET".into(),
        path: format!("/conversations/{conversation}"),
        ..Default::default()
    };
    let hidden = crate::platform_tools::dispatch(&s, outsider.clone(), call())
        .await
        .unwrap();
    assert_eq!(hidden["status"], 404);
    super::agent::join(State(s.clone()), outsider.clone(), Path(("1".into(), id)))
        .await
        .unwrap();
    let visible = crate::platform_tools::dispatch(&s, outsider.clone(), call())
        .await
        .unwrap();
    assert_eq!(visible["status"], 200, "{visible}");
    // Joining twice is harmless.
    super::agent::join(State(s.clone()), outsider, Path(("1".into(), id)))
        .await
        .unwrap();
}

#[tokio::test]
async fn assignees_list_members_and_enabled_agents_to_readers() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let Json(value) = assignee_options(State(s.clone()), viewer(1)).await.unwrap();
    let items = value["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["kind"], "user");
    assert_eq!(items[0]["name"], "Owner 1");
    assert_eq!(items[1]["kind"], "agent");
    assert_eq!(items[1]["id"], json!(agent));
    let Json(other) = assignee_options(State(s.clone()), admin(2)).await.unwrap();
    assert_eq!(other["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn lists_items_due_within_a_calendar_range() {
    let (_dir, s) = setup().await;
    for (title, due) in [
        ("a", "2026-11-30"),
        ("b", "2026-12-01"),
        ("c", "2026-12-31"),
        ("d", "2027-01-01"),
        ("e", ""),
    ] {
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":title,"due_date":due}),
        )
        .await;
    }
    let query = |pairs: &[(&str, &str)]| {
        Query(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<HashMap<_, _>>(),
        )
    };
    let Json(month) = list(
        State(s.clone()),
        admin(1),
        query(&[
            ("due_from", "2026-12-01"),
            ("due_to", "2026-12-31"),
            ("sort", "due_date"),
        ]),
    )
    .await
    .unwrap();
    let titles: Vec<&str> = month["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["b", "c"]);
    let error = list(State(s.clone()), admin(1), query(&[("due_from", "12/01")]))
        .await
        .unwrap_err();
    assert_eq!(error.0, 400);
}

#[tokio::test]
async fn requirements_sit_under_goals_and_hold_tasks_and_defects() {
    let (_dir, s) = setup().await;
    let try_create = |body: Value| {
        let s = s.clone();
        async move {
            create(
                State(s),
                admin(1),
                Json(serde_json::from_value(body).unwrap()),
            )
            .await
            .map(|(_, Json(v))| v)
        }
    };
    let goal = create_item(&s, admin(1), json!({"kind":"goal","title":"Launch"})).await;
    let need = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Sign-in","parent_id":goal["id"]}),
    )
    .await;
    let task = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Form","parent_id":need["id"],"due_date":"2026-12-09"}),
    )
    .await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Typo","severity":"minor","parent_id":need["id"]}),
    )
    .await;
    // Requirements go under goals or requirements, never under tasks, and
    // hold no goals.
    for body in [
        json!({"kind":"requirement","title":"x","parent_id":task["id"]}),
        json!({"kind":"goal","title":"x","parent_id":need["id"]}),
    ] {
        assert_eq!(try_create(body.clone()).await.unwrap_err().0, 400, "{body}");
    }
    // Like goals, a requirement has no estimate and no Agent assignee.
    assert_eq!(
        try_create(json!({"kind":"requirement","title":"x","estimate_minutes":30}))
            .await
            .unwrap_err()
            .0,
        400
    );
    // A goal holding a requirement cannot become a task.
    assert_eq!(
        patch(&s, admin(1), id_of(&goal), json!({"kind":"task"}))
            .await
            .unwrap_err()
            .0,
        400
    );
    // Progress rolls up from tasks and defects through the requirement.
    let item = |id: Id| {
        let s = s.clone();
        async move {
            let Json(v) = get(State(s), admin(1), Path(("1".into(), id)))
                .await
                .unwrap();
            v
        }
    };
    for to in ["in_progress", "review", "done"] {
        move_to(&s, id_of(&task), to).await.unwrap();
    }
    assert_eq!(item(id_of(&need)).await["progress"], 50);
    assert_eq!(item(id_of(&goal)).await["progress"], 50);
    // The overview counts tasks and defects only, and files the task under the goal.
    let overview =
        super::overview::overview_at(&s.db, 1.into(), Default::default(), crate::db::now())
            .await
            .unwrap();
    assert_eq!(overview["stats"]["total"], 2, "{}", overview["stats"]);
    let launch = overview["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["goal"]["title"] == "Launch")
        .unwrap();
    assert_eq!(launch["items"][0]["title"], "Form");
}

mod knowledge_base {
    use super::*;
    use crate::collaboration::knowledge;

    async fn doc(s: &AppState, scope: Scope, body: Value) -> crate::error::Result<Value> {
        knowledge::create(
            State(s.clone()),
            scope,
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|(_, Json(v))| v)
    }
    async fn search(s: &AppState, scope: Scope, q: &str) -> Value {
        let Json(v) = knowledge::list(
            State(s.clone()),
            scope,
            Query(serde_json::from_value(json!({"q": q})).unwrap()),
        )
        .await
        .unwrap();
        v
    }
    async fn read_doc(s: &AppState, scope: Scope, id: Id) -> crate::error::Result<Value> {
        knowledge::get(State(s.clone()), scope, Path(("1".into(), id)))
            .await
            .map(|Json(v)| v)
    }

    async fn edit_doc(
        s: &AppState,
        scope: Scope,
        id: Id,
        body: Value,
    ) -> crate::error::Result<Value> {
        knowledge::update(
            State(s.clone()),
            scope,
            Path(("1".into(), id)),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|Json(v)| v)
    }

    #[tokio::test]
    async fn restricted_folders_hide_what_they_hold_from_everyone_else() {
        let (_dir, s) = setup().await;
        let mut other = second_member(&s).await;
        other.permissions.retain(|p| p != "workspace.manage");
        let folder = doc(
            &s,
            admin(1),
            json!({"kind":"folder","title":"HR","access":"members"}),
        )
        .await
        .unwrap();
        assert_eq!(folder["access"], "members");
        let inside = doc(
            &s,
            admin(1),
            json!({"title":"Salaries","body":"secret numbers","parent_id":folder["id"]}),
        )
        .await
        .unwrap();
        let open = doc(
            &s,
            admin(1),
            json!({"title":"Handbook","body":"open numbers"}),
        )
        .await
        .unwrap();
        let tree = |scope: Scope| {
            let s = s.clone();
            async move {
                let Json(v) = knowledge::list(
                    State(s),
                    scope,
                    Query(serde_json::from_value(json!({})).unwrap()),
                )
                .await
                .unwrap();
                v["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| d["title"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            }
        };
        // Not listed, not found, not searchable, not writable into.
        assert_eq!(tree(other.clone()).await, ["Handbook"]);
        assert_eq!(
            read_doc(&s, other.clone(), id_of(&inside))
                .await
                .unwrap_err()
                .0,
            404
        );
        assert_eq!(
            read_doc(&s, other.clone(), id_of(&folder))
                .await
                .unwrap_err()
                .0,
            404
        );
        let found = search(&s, other.clone(), "numbers").await;
        assert_eq!(found["total"], 1, "{found}");
        assert_eq!(
            doc(
                &s,
                other.clone(),
                json!({"title":"Sneak","parent_id":folder["id"]})
            )
            .await
            .unwrap_err()
            .0,
            400
        );
        assert_eq!(
            edit_doc(&s, other.clone(), id_of(&inside), json!({"body":"x"}))
                .await
                .unwrap_err()
                .0,
            404
        );
        // Moving an open document into the folder needs access too.
        assert_eq!(
            edit_doc(
                &s,
                other.clone(),
                id_of(&open),
                json!({"parent_id":folder["id"]})
            )
            .await
            .unwrap_err()
            .0,
            400
        );
        // Members must belong to the workspace.
        assert_eq!(
            edit_doc(&s, admin(1), id_of(&folder), json!({"members":["999"]}))
                .await
                .unwrap_err()
                .0,
            400
        );
        // Listed: the folder and what it holds open up.
        let shared = edit_doc(&s, admin(1), id_of(&folder), json!({"members":["2"]}))
            .await
            .unwrap();
        assert_eq!(shared["members"], json!(["2"]));
        assert_eq!(tree(other.clone()).await.len(), 3);
        assert_eq!(
            read_doc(&s, other.clone(), id_of(&inside)).await.unwrap()["body"],
            "secret numbers"
        );
        // Only the creator or a manager changes who reads it.
        assert_eq!(
            edit_doc(
                &s,
                other.clone(),
                id_of(&folder),
                json!({"access":"workspace"})
            )
            .await
            .unwrap_err()
            .0,
            403
        );
        // A manager reads everything.
        let mut boss = admin(1);
        boss.user.id = 3.into();
        edit_doc(&s, admin(1), id_of(&folder), json!({"members":[]}))
            .await
            .unwrap();
        assert!(read_doc(&s, boss, id_of(&inside)).await.is_ok());
        assert_eq!(
            read_doc(&s, other, id_of(&inside)).await.unwrap_err().0,
            404
        );
    }

    #[tokio::test]
    async fn documents_live_in_folders_are_searched_and_linked_from_items() {
        let (_dir, s) = setup().await;
        let space = doc(&s, admin(1), json!({"kind":"folder","title":"Testing"}))
            .await
            .unwrap();
        let guide = doc(
            &s,
            admin(1),
            json!({"title":"Acceptance guide","parent_id":space["id"],"body":"# Steps\n\nRun the **smoke** suite, then sign off."}),
        )
        .await
        .unwrap();
        // A document cannot hold another node, and a folder has no body.
        assert!(
            doc(&s, admin(1), json!({"title":"x","parent_id":guide["id"]}))
                .await
                .is_err()
        );
        assert!(
            doc(&s, admin(1), json!({"kind":"folder","title":""}))
                .await
                .is_err()
        );

        let tree = search(&s, admin(1), "").await;
        assert_eq!(tree["total"], 2);
        assert!(tree["items"][0].get("body").is_none());
        let hits = search(&s, viewer(1), "smoke suite").await;
        assert_eq!(hits["total"], 1);
        assert_eq!(hits["items"][0]["title"], "Acceptance guide");
        assert!(
            hits["items"][0]["snippet"]
                .as_str()
                .unwrap()
                .contains("smoke")
        );
        assert_eq!(search(&s, admin(1), "nothing-here").await["total"], 0);
        assert_eq!(search(&s, admin(2), "smoke").await["total"], 0);

        let id = id_of(&guide);
        let task = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Ship","description":format!("Follow [the guide](doc:{id}).")}),
        )
        .await;
        let read = read_doc(&s, viewer(1), id).await.unwrap();
        assert_eq!(read["path"][0]["title"], "Testing");
        assert_eq!(read["referenced_by"][0]["number"], task["number"]);
        assert!(read["body"].as_str().unwrap().contains("smoke"));
        assert!(read_doc(&s, admin(2), id).await.is_err());

        // Moving a folder under itself is refused; a non-empty folder stays.
        let space_id = id_of(&space);
        let moved = knowledge::update(
            State(s.clone()),
            admin(1),
            Path(("1".into(), space_id)),
            Json(serde_json::from_value(json!({"parent_id": space["id"]})).unwrap()),
        )
        .await;
        assert!(moved.is_err());
        assert!(
            knowledge::remove(State(s.clone()), admin(1), Path(("1".into(), space_id)))
                .await
                .is_err()
        );
        assert!(
            knowledge::remove(State(s.clone()), viewer(1), Path(("1".into(), id)))
                .await
                .is_err()
        );
        knowledge::remove(State(s.clone()), admin(1), Path(("1".into(), id)))
            .await
            .unwrap();
        knowledge::remove(State(s.clone()), admin(1), Path(("1".into(), space_id)))
            .await
            .unwrap();
        assert_eq!(search(&s, admin(1), "").await["total"], 0);
    }

    async fn stored_file(s: &AppState, created_at: i64) -> i64 {
        use crate::content_assets::{DEFAULT_QUOTA, Store};
        use crate::entities::collab_files;
        use sea_orm::IntoActiveModel;
        let backend = crate::artifact_store::ArtifactStore::for_state(s)
            .await
            .unwrap();
        let storage = Store {
            db: &s.db,
            backend: &backend,
            vault: &s.vault,
            ids: &s.ids,
            quota: DEFAULT_QUOTA,
        };
        let asset = storage
            .stage_bytes(1, b"png", "image/png", 0, "test", 1)
            .await
            .unwrap();
        let file = collab_files::Model {
            id: s.next_id().unwrap().into(),
            workspace_id: 1,
            owner_id: 1,
            asset_id: asset.id,
            size: 3,
            name: "a.png".into(),
            mime: "image/png".into(),
            created_at,
            origin: String::new(),
        };
        let tx = crate::variables::transaction(s, 1.into()).await.unwrap();
        storage
            .attach(&tx, 1, asset.id, "collab_file", file.id)
            .await
            .unwrap();
        collab_files::Entity::insert(file.clone().into_active_model())
            .exec(&tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        file.id
    }

    #[tokio::test]
    async fn edits_keep_versions_titles_rank_first_and_unused_uploads_go() {
        use crate::entities::collab_files;
        let (_dir, s) = setup().await;
        let notes = doc(
            &s,
            admin(1),
            json!({"title":"Notes","body":"release checklist inside"}),
        )
        .await
        .unwrap();
        doc(
            &s,
            admin(1),
            json!({"title":"Release checklist","body":"steps"}),
        )
        .await
        .unwrap();
        // The title match ranks first although the other document is older.
        let hits = search(&s, admin(1), "checklist").await;
        assert_eq!(hits["items"][0]["title"], "Release checklist");
        assert_eq!(hits["total"], 2);

        let id = id_of(&notes);
        for body in ["second", "third"] {
            knowledge::update(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id)),
                Json(serde_json::from_value(json!({"body": body})).unwrap()),
            )
            .await
            .unwrap();
        }
        // Saving the same text again does not add a version.
        knowledge::update(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id)),
            Json(serde_json::from_value(json!({"body": "third"})).unwrap()),
        )
        .await
        .unwrap();
        let Json(list) = knowledge::versions(State(s.clone()), viewer(1), Path(("1".into(), id)))
            .await
            .unwrap();
        let items = list["items"].as_array().unwrap();
        // The document as it is now first, then each earlier text.
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["current"], true);
        assert_eq!(items[0]["length"], "third".len());
        assert_eq!(items[1]["created_by_name"], "Owner 1");
        let newest: Id = serde_json::from_value(items[1]["id"].clone()).unwrap();
        let oldest: Id = serde_json::from_value(items[2]["id"].clone()).unwrap();
        let Json(v) =
            knowledge::version(State(s.clone()), viewer(1), Path(("1".into(), id, newest)))
                .await
                .unwrap();
        assert_eq!(v["body"], "second");
        let Json(v) =
            knowledge::version(State(s.clone()), viewer(1), Path(("1".into(), id, oldest)))
                .await
                .unwrap();
        assert_eq!(v["body"], "release checklist inside");
        assert!(
            knowledge::version(State(s.clone()), admin(2), Path(("1".into(), id, oldest)))
                .await
                .is_err()
        );

        // Uploads: used in a description, used only by a saved version, unused, and too new to judge.
        let day = 24 * 60 * 60 * 1000;
        let now = crate::db::now();
        let in_item = stored_file(&s, now - 2 * day).await;
        let in_version = stored_file(&s, now - 2 * day).await;
        let unused = stored_file(&s, now - 2 * day).await;
        let fresh = stored_file(&s, now).await;
        let url = |f: i64| format!("/api/workspaces/1/collaboration-files/{f}");
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Uses","description":format!("![a]({})", url(in_item))}),
        )
        .await;
        knowledge::update(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id)),
            Json(
                serde_json::from_value(json!({"body": format!("![b]({})", url(in_version))}))
                    .unwrap(),
            ),
        )
        .await
        .unwrap();
        knowledge::update(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id)),
            Json(serde_json::from_value(json!({"body": "dropped the image"})).unwrap()),
        )
        .await
        .unwrap();
        // `…/files/{unused}0` style prefixes must not keep `unused` alive.
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Near miss","description":format!("{}0", url(unused))}),
        )
        .await;
        knowledge::prune_unused_files_at(&s, now).await.unwrap();
        let left: Vec<i64> = collab_files::Entity::find()
            .all(&s.db)
            .await
            .unwrap()
            .iter()
            .map(|f| f.id)
            .collect();
        assert!(left.contains(&in_item) && left.contains(&in_version) && left.contains(&fresh));
        assert!(!left.contains(&unused));
    }
}

mod planning_flow {
    use super::*;
    use crate::collaboration::planning;

    async fn plan(
        s: &AppState,
        scope: Scope,
        path: &str,
        body: Value,
    ) -> crate::error::Result<Value> {
        let body = serde_json::from_value(body).unwrap();
        let result = if path == "milestones" {
            planning::create_milestone(State(s.clone()), scope, Json(body)).await
        } else {
            planning::create_iteration(State(s.clone()), scope, Json(body)).await
        };
        result.map(|(_, Json(v))| v)
    }

    #[tokio::test]
    async fn milestones_hold_iterations_that_hold_tasks() {
        let (_dir, s) = setup().await;
        let v1 = plan(
            &s,
            admin(1),
            "milestones",
            json!({"name":"v1.0","version":" 1.0.0 ","due_date":"2026-12-31"}),
        )
        .await
        .unwrap();
        // The version label is optional, trimmed and short.
        assert_eq!(v1["version"], "1.0.0");
        assert!(
            plan(
                &s,
                admin(1),
                "milestones",
                json!({"name":"x","version":"9".repeat(41)})
            )
            .await
            .is_err()
        );
        // An iteration needs both dates and a live milestone.
        assert!(
            plan(
                &s,
                admin(1),
                "iterations",
                json!({"name":"S1","milestone_id":v1["id"],"start_date":"2026-12-01"})
            )
            .await
            .is_err()
        );
        assert!(plan(&s, admin(1), "iterations", json!({"name":"S1","milestone_id":"999","start_date":"2026-12-01","due_date":"2026-12-14"})).await.is_err());
        let s1 = plan(&s, admin(1), "iterations", json!({"name":"S1","version":"0.1","milestone_id":v1["id"],"start_date":"2026-12-01","due_date":"2026-12-14"})).await.unwrap();
        assert_eq!(s1["version"], "0.1");
        let s2 = plan(&s, admin(1), "iterations", json!({"name":"S2","milestone_id":v1["id"],"start_date":"2026-12-15","due_date":"2026-12-28"})).await.unwrap();
        assert!(
            plan(&s, viewer(1), "milestones", json!({"name":"x"}))
                .await
                .is_err()
        );

        let goal = create_item(
            &s,
            admin(1),
            json!({"kind":"goal","title":"Launch","milestone_id":v1["id"]}),
        )
        .await;
        let req = create_item(&s, admin(1), json!({"kind":"requirement","title":"Login","parent_id":goal["id"],"milestone_id":v1["id"]})).await;
        let a = create_item(&s, admin(1), json!({"kind":"task","title":"A","parent_id":req["id"],"iteration_id":s1["id"],"estimate_minutes":60})).await;
        let b = create_item(
            &s,
            admin(1),
            json!({"kind":"defect","title":"B","severity":"major","iteration_id":s1["id"]}),
        )
        .await;
        assert_eq!(a["iteration_id"], s1["id"]);
        // Tasks do not target milestones directly, and goals do not go into iterations.
        assert!(
            create(
                State(s.clone()),
                admin(1),
                Json(
                    serde_json::from_value(
                        json!({"kind":"task","title":"x","milestone_id":v1["id"]})
                    )
                    .unwrap()
                )
            )
            .await
            .is_err()
        );
        assert!(
            create(
                State(s.clone()),
                admin(1),
                Json(
                    serde_json::from_value(
                        json!({"kind":"goal","title":"x","iteration_id":s1["id"]})
                    )
                    .unwrap()
                )
            )
            .await
            .is_err()
        );
        // Turning a task into a requirement drops its iteration.
        let switched = patch(
            &s,
            admin(1),
            id_of(&b),
            json!({"kind":"requirement","severity":""}),
        )
        .await
        .unwrap();
        assert_eq!(switched["iteration_id"], "0");
        patch(
            &s,
            admin(1),
            id_of(&b),
            json!({"kind":"defect","severity":"major","iteration_id":s1["id"]}),
        )
        .await
        .unwrap();

        // Finish A, then carry the rest into S2.
        move_to(&s, id_of(&a), "in_progress").await.unwrap();
        move_to(&s, id_of(&a), "review").await.unwrap();
        move_to(&s, id_of(&a), "done").await.unwrap();
        let Json(read) =
            planning::get_iteration(State(s.clone()), viewer(1), Path(("1".into(), id_of(&s1))))
                .await
                .unwrap();
        assert_eq!(
            (
                read["stats"]["total"].as_u64(),
                read["stats"]["done"].as_u64(),
                read["stats"]["progress"].as_i64()
            ),
            (Some(2), Some(1), Some(50))
        );
        assert_eq!(read["milestone_name"], "v1.0");
        let Json(moved) = planning::carry_over(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id_of(&s1))),
            Json(serde_json::from_value(json!({"to_iteration_id": s2["id"]})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(moved["moved"], 1);
        let Json(b_now) = get(State(s.clone()), admin(1), Path(("1".into(), id_of(&b))))
            .await
            .unwrap();
        assert_eq!(b_now["iteration_id"], s2["id"]);
        assert!(
            events_of(&s, id_of(&b))
                .await
                .iter()
                .any(|e| e.detail.contains("iteration_id"))
        );
        let Json(listed) = list(
            State(s.clone()),
            admin(1),
            Query(HashMap::from([(
                "iteration_id".into(),
                s2["id"].as_str().unwrap().to_owned(),
            )])),
        )
        .await
        .unwrap();
        assert_eq!(listed["total"], 1);

        // Burndown: one item per day line, remaining counted only up to today.
        let Json(burn) =
            planning::burndown(State(s.clone()), viewer(1), Path(("1".into(), id_of(&s1))))
                .await
                .unwrap();
        assert_eq!(burn["days"].as_array().unwrap().len(), 14);
        assert_eq!(burn["total"], 1);
        assert_eq!(burn["days"][0]["ideal"], 1.0);

        // Roadmap: the milestone with both iterations and its goal and requirement.
        let Json(map) = planning::roadmap(State(s.clone()), viewer(1))
            .await
            .unwrap();
        let m = &map["milestones"][0];
        assert_eq!(m["name"], "v1.0");
        assert_eq!(m["iterations"].as_array().unwrap().len(), 2);
        assert_eq!(m["items"].as_array().unwrap().len(), 2);
        assert_eq!(map["unscheduled"].as_array().unwrap().len(), 0);

        // A milestone with iterations stays; deleting an iteration frees its items.
        assert!(
            planning::remove_milestone(State(s.clone()), admin(1), Path(("1".into(), id_of(&v1))))
                .await
                .is_err()
        );
        planning::remove_iteration(State(s.clone()), admin(1), Path(("1".into(), id_of(&s2))))
            .await
            .unwrap();
        let Json(b_now) = get(State(s.clone()), admin(1), Path(("1".into(), id_of(&b))))
            .await
            .unwrap();
        assert_eq!(b_now["iteration_id"], "0");
        planning::remove_iteration(State(s.clone()), admin(1), Path(("1".into(), id_of(&s1))))
            .await
            .unwrap();
        planning::remove_milestone(State(s.clone()), admin(1), Path(("1".into(), id_of(&v1))))
            .await
            .unwrap();
        let Json(g) = get(State(s.clone()), admin(1), Path(("1".into(), id_of(&goal))))
            .await
            .unwrap();
        assert_eq!(g["milestone_id"], "0");
        // Another workspace sees none of it.
        let Json(other) = planning::roadmap(State(s.clone()), admin(2)).await.unwrap();
        assert_eq!(other["milestones"].as_array().unwrap().len(), 0);
    }
}

pub(crate) mod knowledge_library {
    use super::*;
    use crate::collaboration::{knowledge, library, search};
    use crate::platform_tools::{Call, dispatch};

    async fn call(s: &AppState, method: &str, path: &str, body: Value) -> Value {
        dispatch(
            s,
            admin(1),
            Call {
                method: method.into(),
                path: path.into(),
                body,
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }

    /// A text file in the library (or, with `library = false`, in a description).
    pub(crate) async fn text_file(
        s: &AppState,
        name: &str,
        text: &str,
        library: bool,
        created_at: i64,
    ) -> i64 {
        use crate::content_assets::{DEFAULT_QUOTA, Store};
        use sea_orm::IntoActiveModel;
        let backend = crate::artifact_store::ArtifactStore::for_state(s)
            .await
            .unwrap();
        let storage = Store {
            db: &s.db,
            backend: &backend,
            vault: &s.vault,
            ids: &s.ids,
            quota: DEFAULT_QUOTA,
        };
        let asset = storage
            .stage_bytes(1, text.as_bytes(), "text/plain", 0, "test", 1)
            .await
            .unwrap();
        let file = crate::entities::collab_files::Model {
            id: s.next_id().unwrap().into(),
            workspace_id: 1,
            owner_id: 1,
            asset_id: asset.id,
            size: text.len() as i64,
            name: name.into(),
            mime: knowledge::file_mime(name),
            created_at,
            origin: if library {
                "library".into()
            } else {
                String::new()
            },
        };
        let tx = crate::variables::transaction(s, 1.into()).await.unwrap();
        storage
            .attach(&tx, 1, asset.id, "collab_file", file.id)
            .await
            .unwrap();
        crate::entities::collab_files::Entity::insert(file.clone().into_active_model())
            .exec(&tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        file.id
    }

    #[tokio::test]
    async fn retention_keeps_library_files_and_used_attachments() {
        let (_dir, s) = setup().await;
        let old = crate::db::now() - 3 * 24 * 60 * 60 * 1000;
        text_file(&s, "handbook.md", "rules", true, old).await;
        let loose = text_file(&s, "scratch.txt", "tmp", false, old).await;
        let used = text_file(&s, "spec.txt", "spec", false, old).await;
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Uses it","description":format!("[spec](/api/workspaces/1/collaboration-files/{used})")}),
        )
        .await;
        // Retention removes unused description uploads, never library files.
        knowledge::prune_unused_files_at(&s, crate::db::now())
            .await
            .unwrap();
        let attachments: Vec<String> = call(&s, "GET", "/files/1/items", Value::Null).await["data"]
            ["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(attachments, ["spec.txt"]);
        let root = call(&s, "GET", "/files", Value::Null).await["data"]["items"][0]["id"].clone();
        let library = call(
            &s,
            "GET",
            &format!("/files/{}/items", root.as_str().unwrap()),
            Value::Null,
        )
        .await;
        assert_eq!(
            library["data"]["items"][0]["name"], "handbook.md",
            "{library}"
        );
        let _ = loose;
        // A file still linked is not deleted.
        let refused = library::remove(State(s.clone()), admin(1), Path(("1".into(), used.into())))
            .await
            .unwrap_err();
        assert_eq!(refused.0, 409);
    }

    #[tokio::test]
    async fn accepted_agent_work_becomes_a_draft_to_publish() {
        let (_dir, s) = setup().await;
        let item = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Fix login","description":"The login page loops."}),
        )
        .await;
        let id = id_of(&item);
        work_items::Entity::update_many()
            .col_expr(
                work_items::Column::ConversationId,
                sea_orm::sea_query::Expr::value(424242_i64),
            )
            .filter(work_items::Column::Id.eq(i64::from(id)))
            .exec(&s.db)
            .await
            .unwrap();
        for to in ["in_progress", "review", "done"] {
            move_to(&s, id, to).await.unwrap();
        }
        // Reopened and accepted again: still one draft.
        for to in ["in_progress", "review", "done"] {
            move_to(&s, id, to).await.unwrap();
        }
        let drafts = call(&s, "GET", "/knowledge-docs?drafts=true", Value::Null).await;
        let items = drafts["data"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{drafts}");
        assert_eq!(items[0]["status"], "draft");
        assert_eq!(items[0]["source_item_id"], item["id"]);
        let draft: Id = serde_json::from_value(items[0]["id"].clone()).unwrap();
        let body = call(&s, "GET", &format!("/knowledge-docs/{draft}"), Value::Null).await;
        assert!(
            body["data"]["body"]
                .as_str()
                .unwrap()
                .contains("The login page loops.")
        );
        // Drafts stay out of the tree and search until published.
        let tree = call(&s, "GET", "/knowledge-docs", Value::Null).await;
        assert_eq!(tree["data"]["total"], 0);
        let found = call(&s, "GET", "/knowledge-search?q=login", Value::Null).await;
        assert_eq!(found["data"]["items"], json!([]));
        let published = call(
            &s,
            "PATCH",
            &format!("/knowledge-docs/{draft}"),
            json!({"status":"published"}),
        )
        .await;
        assert_eq!(published["data"]["status"], "published", "{published}");
        assert_eq!(
            call(&s, "GET", "/knowledge-docs", Value::Null).await["data"]["total"],
            1
        );
        let found = call(&s, "GET", "/knowledge-search?q=login", Value::Null).await;
        assert_eq!(found["data"]["mode"], "keyword");
        assert_eq!(found["data"]["items"][0]["kind"], "doc");
    }

    /// An embeddings endpoint whose vectors say which of cat/dog/boat a text is about.
    async fn embeddings_server() -> String {
        use axum::{Router, routing::post};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/embeddings",
                    post(|axum::Json(body): axum::Json<Value>| async move {
                        let inputs = body["input"].as_array().cloned().unwrap_or_default();
                        let data: Vec<Value> = inputs
                            .iter()
                            .enumerate()
                            .map(|(i, text)| {
                                let t = text.as_str().unwrap_or("").to_lowercase();
                                let has = |w: &str| if t.contains(w) { 1.0 } else { 0.0 };
                                json!({"index": i, "embedding": [
                                    has("cat") + has("kitten"), has("dog") + has("puppy"), has("boat") + has("sail"), 0.05
                                ]})
                            })
                            .collect();
                        axum::Json(json!({"data": data}))
                    }),
                ),
            )
            .await
            .unwrap();
        });
        url
    }

    #[tokio::test]
    async fn semantic_search_finds_meaning_beyond_the_words() {
        let (dir, s) = setup().await;
        // The role platform calls run under, as in the other Agent tests.
        test_agent(&s, dir.path()).await;
        let url = embeddings_server().await;
        let model = call(
            &s,
            "POST",
            "/ai-models",
            json!({"name":"Embedder","kind":"api","skip_check":true,"state":"enabled","default_model":"e",
                   "connection":{"name":"Embeddings","api_key":"k","protocol":"openai","base_url":url,
                                 "qps":1000,"concurrency":10,"monthly_limit_micros":0,"prices":[]}}),
        )
        .await;
        assert_eq!(model["status"], 201, "{model}");
        let provider = model["data"]["provider_id"].clone();
        let saved = call(
            &s,
            "PUT",
            "/knowledge-settings",
            json!({"provider_id": provider, "model": "e"}),
        )
        .await;
        assert_eq!(saved["data"]["enabled"], true, "{saved}");
        for (title, body) in [
            ("Pets", "Our office kitten sleeps by the window."),
            ("Weekend", "We went to sail on the lake."),
        ] {
            call(
                &s,
                "POST",
                "/knowledge-docs",
                json!({"title": title, "body": body}),
            )
            .await;
        }
        text_file(
            &s,
            "kennel.txt",
            "The puppy needs a walk at noon.",
            true,
            crate::db::now(),
        )
        .await;
        text_file(&s, "photo.png", "binary", true, crate::db::now()).await;
        search::index_pass(&s).await.unwrap();
        let stats = call(&s, "GET", "/knowledge-settings", Value::Null).await;
        assert_eq!(stats["data"]["stats"]["ready"], 3, "{stats}");
        // The picture is recorded as unreadable, not embedded.
        assert_eq!(stats["data"]["stats"]["unsupported"], 1);
        // "cat" is in no text, yet the kitten document comes first.
        let found = call(&s, "GET", "/knowledge-search?q=cat", Value::Null).await;
        assert_eq!(found["data"]["mode"], "hybrid", "{found}");
        assert_eq!(found["data"]["items"][0]["title"], "Pets", "{found}");
        assert_eq!(found["data"]["items"][0]["matched"], json!(["meaning"]));
        let found = call(&s, "GET", "/knowledge-search?q=dog", Value::Null).await;
        assert_eq!(found["data"]["items"][0]["kind"], "file", "{found}");
        // An edit is re-indexed; nothing changed is not.
        search::index_pass(&s).await.unwrap();
        let again = call(&s, "GET", "/knowledge-settings", Value::Null).await;
        assert_eq!(again["data"]["stats"]["ready"], 3);
    }
}

mod conversation_work {
    use super::*;
    use crate::collaboration::agent::{track, tracking_context};

    async fn waiting(s: &AppState) -> Vec<Value> {
        let Json(page) = list(
            State(s.clone()),
            admin(1),
            Query(HashMap::from([("attention".into(), "human".into())])),
        )
        .await
        .unwrap();
        page["items"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn an_agent_tracks_its_work_and_asks_for_a_person() {
        let (dir, s) = setup().await;
        let agent = test_agent(&s, dir.path()).await;
        // A conversation with the Agent: the room of another item it works on.
        let other = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Warm up","assignee_kind":"agent","assignee_id":agent}),
        )
        .await;
        let started = execute_as(&s, admin(1), id_of(&other), "").await.unwrap();
        let room: Id = serde_json::from_value(started["conversation_id"].clone()).unwrap();

        // Created from the conversation: the Agent's task, in progress, linked.
        let item = track(
            &s,
            admin(1),
            room,
            agent,
            json!({"title":"Fix login","description":"Users see 500"}),
        )
        .await
        .unwrap();
        let id = id_of(&item);
        assert_eq!(item["kind"], "task");
        assert_eq!(item["status"], "in_progress");
        assert_eq!(item["assignee_kind"], "agent");
        assert_eq!(item["assignee_id"], json!(agent));
        assert_eq!(item["origin_conversation_id"], json!(room));
        assert_eq!(item["conversation_id"], json!(room));
        assert!(
            events_of(&s, id)
                .await
                .iter()
                .any(|e| e.action == "tracked")
        );
        let context = tracking_context(&s.db, 1.into(), room).await.unwrap();
        assert!(context.contains(&format!(
            "id {id} #{} [in_progress] Fix login",
            item["number"]
        )));

        // Asking for a person names the Agent and keeps the item in progress
        // when the turn ends; the other item still moves on to review.
        let asked = track(
            &s,
            admin(1),
            room,
            agent,
            json!({"id":id,"attention":"human","attention_note":"Approve the schema change"}),
        )
        .await
        .unwrap();
        assert_eq!(asked["attention"], "human");
        assert_eq!(asked["attention_note"], "Approve the schema change");
        assert_eq!(asked["attention_agent"]["name"], "Builder");
        assert!(
            tracking_context(&s.db, 1.into(), room)
                .await
                .unwrap()
                .contains("(waiting for a person)")
        );
        end_latest(&s, i64::from(room), "completed").await;
        assert_eq!(read(&s, id).await["status"], "in_progress");
        assert_eq!(read(&s, id_of(&other)).await["status"], "review");
        let listed = waiting(&s).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], json!(id));

        // Agents do not accept their own work, nor touch other conversations' items.
        let done = track(&s, admin(1), room, agent, json!({"id":id,"status":"done"}))
            .await
            .unwrap_err();
        assert_eq!(done.2.unwrap().key, "collaboration.agent_status");
        let elsewhere = track(
            &s,
            admin(1),
            Id::from(424242),
            agent,
            json!({"id":id,"title":"Hijack"}),
        )
        .await
        .unwrap_err();
        assert_eq!(elsewhere.2.unwrap().key, "collaboration.not_tracked_here");

        // Sending it back to the Agent answers the request and passes the note on.
        execute_as(&s, admin(1), id, "Go with plan B")
            .await
            .unwrap();
        let answered = read(&s, id).await;
        assert_eq!(answered["attention"], "");
        assert_eq!(answered["attention_agent"], Value::Null);
        assert!(
            turns_of(&s, i64::from(room))
                .await
                .last()
                .unwrap()
                .prompt
                .contains("Go with plan B")
        );

        // Claiming answers it too; the item keeps where it came from.
        track(
            &s,
            admin(1),
            room,
            agent,
            json!({"id":id,"attention":"human","attention_note":"Take over"}),
        )
        .await
        .unwrap();
        let claimed = patch(
            &s,
            admin(1),
            id,
            json!({"assignee_kind":"user","assignee_id":"1"}),
        )
        .await
        .unwrap();
        assert_eq!(claimed["attention"], "");
        assert_eq!(claimed["conversation_id"], "0");
        assert_eq!(claimed["origin_conversation_id"], json!(room));
        assert!(waiting(&s).await.is_empty());
        let actions: Vec<String> = events_of(&s, id)
            .await
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert_eq!(actions.iter().filter(|a| *a == "attention").count(), 4);
    }

    #[tokio::test]
    async fn sending_back_work_tracked_in_a_direct_conversation_continues_there() {
        let (dir, s) = setup().await;
        let agent = test_agent(&s, dir.path()).await;
        let room = crate::conversations::create_private_for(&s, &admin(1), agent)
            .await
            .unwrap();
        let item = track(&s, admin(1), room, agent, json!({"title":"Fix login"}))
            .await
            .unwrap();
        let id = id_of(&item);
        track(
            &s,
            admin(1),
            room,
            agent,
            json!({"id":id,"attention":"human","attention_note":"Restart the pool?"}),
        )
        .await
        .unwrap();
        // Answered from the card: a turn in the same conversation, not a new room.
        let sent = super::execute_as(&s, admin(1), id, "Yes, plan B")
            .await
            .unwrap();
        assert_eq!(sent["conversation_id"], json!(room));
        assert_eq!(sent["attention"], "");
        let turns = super::turns_of(&s, i64::from(room)).await;
        assert_eq!(turns.len(), 1);
        assert!(
            turns[0].prompt.contains("Yes, plan B"),
            "{}",
            turns[0].prompt
        );
    }

    #[tokio::test]
    async fn runs_started_in_a_conversation_land_on_its_open_item() {
        let (dir, s) = setup().await;
        let agent = test_agent(&s, dir.path()).await;
        let room = Id::from(9001);
        let older = track(&s, admin(1), room, agent, json!({"title":"Older"}))
            .await
            .unwrap();
        move_to(&s, id_of(&older), "review").await.unwrap();
        move_to(&s, id_of(&older), "done").await.unwrap();
        let open = track(&s, admin(1), room, agent, json!({"title":"Deploy"}))
            .await
            .unwrap();
        crate::collaboration::agent::note_run(&s, 1, 9001, "workflow", 77, Some(78))
            .await
            .unwrap();
        crate::collaboration::agent::note_run(&s, 1, 9001, "pipeline", 55, None)
            .await
            .unwrap();
        // Another conversation's runs stay away.
        crate::collaboration::agent::note_run(&s, 1, 9002, "pipeline", 56, None)
            .await
            .unwrap();
        let detail = read(&s, id_of(&open)).await;
        let runs = detail["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["kind"], "pipeline");
        assert_eq!(runs[0]["run_id"], Value::Null);
        assert_eq!(runs[1]["kind"], "workflow");
        assert_eq!(runs[1]["resource_id"], "77");
        assert_eq!(runs[1]["run_id"], "78");
        // Neither exists here, so both show as deleted rather than failing.
        assert_eq!(runs[1]["deleted"], true);
        assert!(
            read(&s, id_of(&older)).await["runs"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn people_flag_items_too_and_finishing_clears_the_request() {
        let (_dir, s) = setup().await;
        let item = create_item(&s, admin(1), json!({"kind":"task","title":"Sign off"})).await;
        let id = id_of(&item);
        for bad in [
            json!({"attention_note":"no request"}),
            json!({"attention":"robot"}),
            json!({"attention":"human","attention_note":"x".repeat(501)}),
        ] {
            assert_eq!(patch(&s, admin(1), id, bad).await.unwrap_err().0, 400);
        }
        let flagged = patch(
            &s,
            admin(1),
            id,
            json!({"attention":"human","attention_note":"Legal must read it"}),
        )
        .await
        .unwrap();
        assert_eq!(flagged["attention"], "human");
        assert_eq!(flagged["attention_agent"], Value::Null);
        assert!(flagged["attention_at"].as_i64().unwrap() > 0);
        // Assigning someone else keeps it waiting, for them now.
        let member = second_member(&s).await;
        let assigned = patch(
            &s,
            admin(1),
            id,
            json!({"assignee_kind":"user","assignee_id":member.user.id}),
        )
        .await
        .unwrap();
        assert_eq!(assigned["attention"], "human");
        move_to(&s, id, "in_progress").await.unwrap();
        move_to(&s, id, "review").await.unwrap();
        let done = move_to(&s, id, "done").await.unwrap();
        assert_eq!(done["attention"], "");
        assert_eq!(done["attention_note"], "");
        assert!(waiting(&s).await.is_empty());
    }
}

mod links_flow {
    use super::*;
    use crate::collaboration::{links, planning};

    async fn link(
        s: &AppState,
        scope: Scope,
        from: &Value,
        body: Value,
    ) -> crate::error::Result<Value> {
        links::create(
            State(s.clone()),
            scope,
            Path(("1".into(), id_of(from))),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|(_, Json(v))| v)
    }

    async fn links_of(s: &AppState, item: &Value) -> Vec<Value> {
        let Json(v) = links::list(State(s.clone()), admin(1), Path(("1".into(), id_of(item))))
            .await
            .unwrap();
        v["items"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn items_block_relate_and_duplicate_without_loops() {
        let (_dir, s) = setup().await;
        let a = create_item(&s, admin(1), json!({"kind":"task","title":"登录接口"})).await;
        let b = create_item(&s, admin(1), json!({"kind":"task","title":"登录页面"})).await;
        let c = create_item(&s, admin(1), json!({"kind":"task","title":"联调"})).await;

        // a blocks b; b blocks c. Each side sees the link from its end.
        let ab = link(
            &s,
            admin(1),
            &a,
            json!({"kind":"blocks","target_id":b["id"]}),
        )
        .await
        .unwrap();
        assert_eq!(
            (ab["direction"].as_str(), ab["item"]["id"].clone()),
            (Some("outgoing"), b["id"].clone())
        );
        // "c is blocked by b", recorded from c's side.
        link(
            &s,
            admin(1),
            &c,
            json!({"kind":"blocks","target_id":b["id"],"incoming":true}),
        )
        .await
        .unwrap();
        let seen = links_of(&s, &b).await;
        let mut sides: Vec<(String, String)> = seen
            .iter()
            .map(|l| {
                (
                    l["direction"].as_str().unwrap().into(),
                    l["item"]["title"].as_str().unwrap().into(),
                )
            })
            .collect();
        sides.sort();
        assert_eq!(
            sides,
            [
                ("incoming".into(), "登录接口".into()),
                ("outgoing".into(), "联调".into())
            ]
        );

        // No loops (c → a would close a → b → c), no repeats, no self links,
        // and relates has no direction.
        assert!(
            link(
                &s,
                admin(1),
                &c,
                json!({"kind":"blocks","target_id":a["id"]})
            )
            .await
            .is_err()
        );
        assert!(
            link(
                &s,
                admin(1),
                &a,
                json!({"kind":"blocks","target_id":b["id"]})
            )
            .await
            .is_err()
        );
        assert!(
            link(
                &s,
                admin(1),
                &a,
                json!({"kind":"blocks","target_id":a["id"]})
            )
            .await
            .is_err()
        );
        assert!(
            link(
                &s,
                admin(1),
                &a,
                json!({"kind":"follows","target_id":c["id"]})
            )
            .await
            .is_err()
        );
        link(
            &s,
            admin(1),
            &a,
            json!({"kind":"relates","target_id":c["id"]}),
        )
        .await
        .unwrap();
        assert!(
            link(
                &s,
                admin(1),
                &c,
                json!({"kind":"relates","target_id":a["id"]})
            )
            .await
            .is_err()
        );
        // Viewers cannot link.
        assert!(
            link(
                &s,
                viewer(1),
                &a,
                json!({"kind":"duplicates","target_id":c["id"]})
            )
            .await
            .is_err()
        );

        // Both items record the link; removing it from either side works once.
        let Json(history) = events(State(s.clone()), admin(1), Path(("1".into(), id_of(&b))))
            .await
            .unwrap();
        assert!(
            history["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["action"] == "linked")
        );
        let id: Id = serde_json::from_value(ab["id"].clone()).unwrap();
        links::remove(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id_of(&b), id)),
        )
        .await
        .unwrap();
        assert!(
            links::remove(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id_of(&a), id))
            )
            .await
            .is_err()
        );
        assert_eq!(links_of(&s, &a).await.len(), 1);
        // A deleted item drops out of its partners' links.
        remove(State(s.clone()), admin(1), Path(("1".into(), id_of(&c))))
            .await
            .unwrap();
        assert!(links_of(&s, &a).await.is_empty());
    }

    #[tokio::test]
    async fn similar_titles_suggest_duplicates() {
        assert!(links::similarity("登录页面报错", "登录页面报错了") > 0.8);
        assert!(links::similarity("Login page crash", "login-page crash!") > 0.9);
        assert!(links::similarity("导出报表", "登录页面") < 0.2);
        let (_dir, s) = setup().await;
        let a = create_item(
            &s,
            admin(1),
            json!({"kind":"defect","title":"登录页面报错","severity":"major"}),
        )
        .await;
        create_item(&s, admin(1), json!({"kind":"task","title":"导出报表"})).await;
        let ask = |q: &str, exclude: Option<Value>| {
            let s = s.clone();
            let q = q.to_owned();
            async move {
                let mut query = json!({"q": q});
                if let Some(id) = exclude {
                    query["exclude"] = id;
                }
                let Json(v) = links::similar(
                    State(s),
                    admin(1),
                    Query(serde_json::from_value(query).unwrap()),
                )
                .await
                .unwrap();
                v["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["title"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(ask("登录页面报错了", None).await, ["登录页面报错"]);
        assert!(ask("登录页面报错", Some(a["id"].clone())).await.is_empty());
        assert!(ask("x", None).await.is_empty());
    }

    #[tokio::test]
    async fn roadmap_shows_blocking_between_iterations() {
        let (_dir, s) = setup().await;
        let plan = |path: &'static str, body: Value| {
            let s = s.clone();
            async move {
                let body = serde_json::from_value(body).unwrap();
                let (_, Json(v)) = if path == "milestones" {
                    planning::create_milestone(State(s), admin(1), Json(body))
                        .await
                        .unwrap()
                } else {
                    planning::create_iteration(State(s), admin(1), Json(body))
                        .await
                        .unwrap()
                };
                v
            }
        };
        let m = plan("milestones", json!({"name":"v1"})).await;
        let s1 = plan("iterations", json!({"name":"S1","milestone_id":m["id"],"start_date":"2026-12-01","due_date":"2026-12-14"})).await;
        let s2 = plan("iterations", json!({"name":"S2","milestone_id":m["id"],"start_date":"2026-12-10","due_date":"2026-12-24"})).await;
        let api = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"API","iteration_id":s1["id"]}),
        )
        .await;
        let ui = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"UI","iteration_id":s2["id"]}),
        )
        .await;
        link(
            &s,
            admin(1),
            &api,
            json!({"kind":"blocks","target_id":ui["id"]}),
        )
        .await
        .unwrap();
        let Json(map) = planning::roadmap(State(s.clone()), admin(1)).await.unwrap();
        // S2 starts before S1 ends while the blocker is open: a conflict.
        assert_eq!(
            map["dependencies"],
            json!([{"from": s1["id"], "to": s2["id"], "count": 1, "conflict": true}])
        );
        for to in ["in_progress", "review", "done"] {
            transition(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id_of(&api))),
                Json(serde_json::from_value(json!({"to": to})).unwrap()),
            )
            .await
            .unwrap();
        }
        let Json(map) = planning::roadmap(State(s.clone()), admin(1)).await.unwrap();
        assert_eq!(map["dependencies"][0]["conflict"], false);
    }
}

mod worklog_flow {
    use super::*;
    use crate::collaboration::{planning, worklog};
    use crate::entities::work_item_worklogs as logs;

    async fn log(
        s: &AppState,
        scope: Scope,
        item: &Value,
        body: Value,
    ) -> crate::error::Result<Value> {
        worklog::create(
            State(s.clone()),
            scope,
            Path(("1".into(), id_of(item))),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|(_, Json(v))| v)
    }

    async fn edit(
        s: &AppState,
        scope: Scope,
        item: &Value,
        entry: &Value,
        body: Value,
    ) -> crate::error::Result<Value> {
        worklog::update(
            State(s.clone()),
            scope,
            Path(("1".into(), id_of(item), id_of(entry))),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|Json(v)| v)
    }

    async fn drop_entry(
        s: &AppState,
        scope: Scope,
        item: &Value,
        entry: &Value,
    ) -> crate::error::Result<()> {
        worklog::remove(
            State(s.clone()),
            scope,
            Path(("1".into(), id_of(item), id_of(entry))),
        )
        .await
        .map(|_| ())
    }

    async fn time_of(s: &AppState, scope: Scope, item: &Value) -> Value {
        worklog::list(State(s.clone()), scope, Path(("1".into(), id_of(item))))
            .await
            .unwrap()
            .0
    }

    /// User 2 as a member without workspace management.
    fn member() -> Scope {
        let mut scope = admin(1);
        scope.user.id = 2.into();
        scope.permissions.remove("workspace.manage");
        scope
    }

    #[tokio::test]
    async fn people_log_edit_and_delete_their_own_time() {
        let (_dir, s) = setup().await;
        let task = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Login","estimate_minutes":120}),
        )
        .await;

        let mine = log(
            &s,
            admin(1),
            &task,
            json!({"hours":1.5,"date":"2026-12-08","note":"API"}),
        )
        .await
        .unwrap();
        assert_eq!(
            (mine["minutes"].as_i64(), mine["date"].as_str()),
            (Some(90), Some("2026-12-08"))
        );
        assert_eq!(mine["author_kind"], "user");
        let time = time_of(&s, admin(1), &task).await;
        assert_eq!(
            (
                time["logged_minutes"].as_i64(),
                time["remaining_minutes"].as_i64()
            ),
            (Some(90), Some(30))
        );
        assert_eq!(time["items"][0]["editable"], true);
        let read_back = get(State(s.clone()), admin(1), Path(("1".into(), id_of(&task))))
            .await
            .unwrap()
            .0;
        assert_eq!(read_back["logged_minutes"], 90);

        // Without a date, today in the workspace calendar.
        let theirs = log(&s, member(), &task, json!({"hours":2})).await.unwrap();
        assert_eq!(theirs["date"].as_str().unwrap().len(), 10);
        // Over the estimate: nothing remains.
        let time = time_of(&s, member(), &task).await;
        assert_eq!(
            (
                time["logged_minutes"].as_i64(),
                time["remaining_minutes"].as_i64()
            ),
            (Some(210), Some(0))
        );
        let editable: Vec<bool> = time["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["editable"].as_bool().unwrap())
            .collect();
        assert_eq!(editable.iter().filter(|e| **e).count(), 1);

        // Only one's own entries, unless managing the workspace.
        assert_eq!(
            edit(&s, member(), &task, &mine, json!({"hours":1}))
                .await
                .unwrap_err()
                .0,
            403
        );
        assert_eq!(
            drop_entry(&s, member(), &task, &mine).await.unwrap_err().0,
            403
        );
        let changed = edit(
            &s,
            member(),
            &task,
            &theirs,
            json!({"hours":0.5,"note":"less"}),
        )
        .await
        .unwrap();
        assert_eq!(
            (changed["minutes"].as_i64(), changed["note"].as_str()),
            (Some(30), Some("less"))
        );
        edit(&s, admin(1), &task, &theirs, json!({"date":"2026-12-07"}))
            .await
            .unwrap();
        drop_entry(&s, admin(1), &task, &theirs).await.unwrap();
        assert_eq!(time_of(&s, admin(1), &task).await["logged_minutes"], 90);

        // Reading is not logging.
        assert_eq!(
            log(&s, viewer(1), &task, json!({"hours":1}))
                .await
                .unwrap_err()
                .0,
            403
        );

        // More than 0 and at most 24 hours, a real date, a short note; goals take none.
        for bad in [
            json!({"hours":0}),
            json!({"hours":-1}),
            json!({"hours":24.5}),
            json!({"hours":1,"date":"2026-13-01"}),
            json!({"hours":1,"note":"x".repeat(2001)}),
        ] {
            let error = log(&s, admin(1), &task, bad.clone()).await.unwrap_err();
            assert_eq!(error.0, 400, "{bad}");
            assert_eq!(error.2.unwrap().key, "collaboration.worklog_invalid");
        }
        assert_eq!(
            edit(&s, admin(1), &task, &mine, json!({"hours":30}))
                .await
                .unwrap_err()
                .0,
            400
        );
        let goal = create_item(&s, admin(1), json!({"kind":"goal","title":"G"})).await;
        assert_eq!(
            log(&s, admin(1), &goal, json!({"hours":1}))
                .await
                .unwrap_err()
                .0,
            400
        );
        assert_eq!(time_of(&s, admin(1), &goal).await["loggable"], false);

        // Every change is in the history.
        let ops: Vec<String> = events_of(&s, id_of(&task))
            .await
            .into_iter()
            .filter(|e| e.action == "worklog")
            .map(|e| {
                serde_json::from_str::<Value>(&e.detail).unwrap()["op"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(ops, ["added", "added", "updated", "updated", "deleted"]);
    }

    #[tokio::test]
    async fn iterations_and_milestones_show_hours_beside_count_progress() {
        let (_dir, s) = setup().await;
        let (_, Json(m)) = planning::create_milestone(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(json!({"name":"v1"})).unwrap()),
        )
        .await
        .unwrap();
        let (_, Json(it)) = planning::create_iteration(State(s.clone()), admin(1), Json(serde_json::from_value(json!({"name":"S1","milestone_id":m["id"],"start_date":"2026-12-01","due_date":"2026-12-14"})).unwrap())).await.unwrap();
        let a = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"a","iteration_id":it["id"],"estimate_minutes":600}),
        )
        .await;
        let b = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"b","iteration_id":it["id"],"estimate_minutes":600}),
        )
        .await;
        log(&s, admin(1), &a, json!({"hours":3})).await.unwrap();
        log(&s, admin(1), &b, json!({"hours":4.5})).await.unwrap();
        for to in ["in_progress", "review", "done"] {
            transition(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id_of(&b))),
                Json(serde_json::from_value(json!({"to": to})).unwrap()),
            )
            .await
            .unwrap();
        }
        let Json(view) =
            planning::get_iteration(State(s.clone()), admin(1), Path(("1".into(), id_of(&it))))
                .await
                .unwrap();
        let stats = &view["stats"];
        assert_eq!(
            (
                stats["logged_minutes"].as_i64(),
                stats["estimate_minutes"].as_i64()
            ),
            (Some(450), Some(1200))
        );
        // Progress counts items, not hours.
        assert_eq!(
            (
                stats["done"].as_i64(),
                stats["total"].as_i64(),
                stats["progress"].as_i64()
            ),
            (Some(1), Some(2), Some(50))
        );
        let Json(list) =
            planning::list_milestones(State(s.clone()), admin(1), Query(HashMap::new()))
                .await
                .unwrap();
        assert_eq!(list["items"][0]["stats"]["logged_minutes"], 450);
    }

    #[tokio::test]
    async fn an_agents_turn_logs_its_time_once() {
        let (dir, s) = setup().await;
        let agent = test_agent(&s, dir.path()).await;
        let item = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"Ship it","assignee_kind":"agent","assignee_id":agent}),
        )
        .await;
        let started = execute_as(&s, admin(1), id_of(&item), "").await.unwrap();
        let conversation: i64 = started["conversation_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        // The turn ran 25 minutes: 0.4 h.
        let turn = turns_of(&s, conversation).await.pop().unwrap();
        crate::entities::ai_turns::Entity::update_many()
            .col_expr(
                crate::entities::ai_turns::Column::CreatedAt,
                sea_orm::sea_query::Expr::value(turn.updated_at - 25 * 60_000),
            )
            .filter(crate::entities::ai_turns::Column::Id.eq(turn.id))
            .exec(&s.db)
            .await
            .unwrap();
        end_latest(&s, conversation, "completed").await;
        // Retried: still one entry.
        super::super::agent::on_turn_finished(&s, conversation.into(), turn.id, "completed")
            .await
            .unwrap();
        worklog::log_turn(&s, turn.id).await.unwrap();

        let entries = logs::Entity::find()
            .filter(logs::Column::WorkItemId.eq(i64::from(id_of(&item))))
            .all(&s.db)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(
            (entry.author_kind.as_str(), entry.author_id),
            ("agent", i64::from(agent))
        );
        assert_eq!((entry.minutes, entry.turn_id), (24, Some(turn.id)));
        let time = time_of(&s, admin(1), &item).await;
        assert_eq!(time["items"][0]["author"]["name"], "Builder");
        // An Agent's entry is a manager's to correct, not any member's.
        assert_eq!(time["items"][0]["editable"], true);
        assert_eq!(
            time_of(&s, member(), &item).await["items"][0]["editable"],
            false
        );
        let logged: Vec<Value> = events_of(&s, id_of(&item))
            .await
            .into_iter()
            .filter(|e| e.action == "worklog")
            .map(|e| serde_json::from_str(&e.detail).unwrap())
            .collect();
        assert_eq!(logged.len(), 1);
        assert_eq!(
            (
                logged[0]["author_kind"].as_str(),
                logged[0]["author_name"].as_str()
            ),
            (Some("agent"), Some("Builder"))
        );

        // Every finished turn logs, failures included.
        execute_as(&s, admin(1), id_of(&item), "again")
            .await
            .unwrap();
        end_latest(&s, conversation, "failed").await;
        assert_eq!(
            time_of(&s, admin(1), &item).await["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}

mod release_flow {
    use super::*;
    use crate::collaboration::{planning, release};
    use axum::http::StatusCode;

    #[tokio::test]
    async fn a_milestone_drafts_and_keeps_its_release_notes() {
        let (_dir, s) = setup().await;
        let (_, Json(m)) = planning::create_milestone(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(json!({"name":"MVP","version":"1.0.0"})).unwrap()),
        )
        .await
        .unwrap();
        let (_, Json(sprint)) = planning::create_iteration(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(json!({"name":"S1","milestone_id":m["id"],"start_date":"2026-12-01","due_date":"2026-12-14"})).unwrap()),
        )
        .await
        .unwrap();
        let req = create_item(
            &s,
            admin(1),
            json!({"kind":"requirement","title":"扫码登录","milestone_id":m["id"]}),
        )
        .await;
        let under = create_item(&s, admin(1), json!({"kind":"task","title":"登录接口","parent_id":req["id"],"iteration_id":sprint["id"]})).await;
        let alone = create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"导出报表","iteration_id":sprint["id"]}),
        )
        .await;
        let fix = create_item(&s, admin(1), json!({"kind":"defect","title":"验证码错位","severity":"major","iteration_id":sprint["id"]})).await;
        create_item(
            &s,
            admin(1),
            json!({"kind":"task","title":"暗色主题","iteration_id":sprint["id"]}),
        )
        .await;
        create_item(&s, admin(1), json!({"kind":"task","title":"别的版本"})).await;
        for item in [&under, &alone, &fix] {
            for to in ["in_progress", "review", "done"] {
                move_to(&s, id_of(item), to).await.unwrap();
            }
        }
        for to in ["in_progress", "review", "done"] {
            move_to(&s, id_of(&req), to).await.unwrap();
        }
        let path = || Path(("1".into(), id_of(&m)));
        let Json(draft) = release::get_draft(State(s.clone()), viewer(1), path())
            .await
            .unwrap();
        let md = draft["markdown"].as_str().unwrap();
        assert!(md.starts_with("# MVP 1.0.0\n"), "{md}");
        let features = md.find("扫码登录").unwrap();
        assert!(md.contains("导出报表") && md.contains("验证码错位"), "{md}");
        assert!(
            !md.contains("登录接口"),
            "a task under a listed requirement is not repeated: {md}"
        );
        assert!(
            !md.contains("别的版本"),
            "work outside the milestone stays out: {md}"
        );
        let open = md.find("暗色主题").expect("unfinished work is listed");
        assert!(
            features < md.find("验证码错位").unwrap() && md.find("验证码错位").unwrap() < open,
            "{md}"
        );

        let body =
            |text: String| Json(serde_json::from_value(json!({"release_notes": text})).unwrap());
        assert_eq!(
            release::save(State(s.clone()), viewer(1), path(), body("x".into()))
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert!(
            release::save(State(s.clone()), admin(1), path(), body("x".repeat(50_001)))
                .await
                .is_err()
        );
        release::save(
            State(s.clone()),
            admin(1),
            path(),
            body("# MVP\n\n- 扫码登录".into()),
        )
        .await
        .unwrap();
        let Json(saved) = planning::get_milestone(State(s.clone()), viewer(1), path())
            .await
            .unwrap();
        assert_eq!(saved["release_notes"], "# MVP\n\n- 扫码登录");
        let refused = release::hand_to_agent(
            State(s.clone()),
            viewer(1),
            Path(("1".into(), id_of(&m))),
            Json(serde_json::from_value(json!({"agent_id":"9"})).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
    }
}
async fn put_scheme(
    s: &AppState,
    scope: Scope,
    kind: &str,
    body: Value,
) -> crate::error::Result<Value> {
    super::schemes::put(
        State(s.clone()),
        scope,
        Path(("1".into(), kind.into())),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(v)| v)
}

async fn refused_key(s: &AppState, body: Value) -> String {
    create(
        State(s.clone()),
        admin(1),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .unwrap_err()
    .2
    .unwrap()
    .key
    .to_string()
}

#[tokio::test]
async fn custom_fields_are_validated_stored_and_shown_per_kind() {
    let (_dir, s) = setup().await;
    let fields = json!({"fields": [
        {"key":"customer","name":"Customer","type":"text","required":true,"max_length":10},
        {"key":"budget","name":"Budget","type":"number"},
        {"key":"region","name":"Region","type":"select","options":["APAC","EMEA"]},
        {"key":"tags","name":"Tags","type":"multi_select","options":["ui","api"]},
        {"key":"reviewer","name":"Reviewer","type":"user"},
        {"key":"launch","name":"Launch","type":"date"}
    ]});
    // Changing the scheme is a workspace manager's call.
    let mut member = admin(1);
    member.permissions.retain(|p| p != "workspace.manage");
    assert_eq!(
        put_scheme(&s, member, "task", fields.clone())
            .await
            .unwrap_err()
            .0,
        403
    );
    let saved = put_scheme(&s, admin(1), "task", fields).await.unwrap();
    assert_eq!(saved["fields"][0]["max_length"], 10);
    let Json(listed) = super::schemes::list(State(s.clone()), viewer(1))
        .await
        .unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 4);
    assert_eq!(listed["items"][2]["fields"].as_array().unwrap().len(), 6);
    assert_eq!(listed["can_manage"], false);

    for (body, key) in [
        (
            json!({"kind":"task","title":"No customer"}),
            "collaboration.field_required",
        ),
        (
            json!({"kind":"task","title":"Long","custom_fields":{"customer":"x".repeat(11)}}),
            "collaboration.field_too_long",
        ),
        (
            json!({"kind":"task","title":"Bad","custom_fields":{"customer":"A","region":"LATAM"}}),
            "collaboration.field_invalid",
        ),
        (
            json!({"kind":"task","title":"Bad","custom_fields":{"customer":"A","budget":"12"}}),
            "collaboration.field_invalid",
        ),
        (
            json!({"kind":"task","title":"Bad","custom_fields":{"customer":"A","reviewer":"999"}}),
            "collaboration.field_invalid",
        ),
        (
            json!({"kind":"task","title":"Bad","custom_fields":{"customer":"A","nope":1}}),
            "collaboration.field_unknown",
        ),
    ] {
        assert_eq!(refused_key(&s, body).await, key);
    }
    // Other kinds have no fields, so nothing is required of them.
    create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Free","severity":"minor"}),
    )
    .await;

    let task = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"Deal","custom_fields":{"customer":" Acme ","budget":12.5,"tags":["api","ui","api"],"reviewer":"1","launch":"2026-12-24"}}),
    )
    .await;
    assert_eq!(
        task["custom_fields"],
        json!({"customer":"Acme","budget":12.5,"tags":["ui","api"],"reviewer":"1","launch":"2026-12-24"})
    );
    let id = id_of(&task);
    // Editing other fields does not demand values; clearing a required one is refused.
    patch(&s, admin(1), id, json!({"title":"Deal 2"}))
        .await
        .unwrap();
    let cleared = patch(&s, admin(1), id, json!({"custom_fields":{"customer":null}}))
        .await
        .unwrap_err();
    assert_eq!(cleared.2.unwrap().key, "collaboration.field_required");
    let updated = patch(
        &s,
        admin(1),
        id,
        json!({"custom_fields":{"region":"EMEA","budget":null}}),
    )
    .await
    .unwrap();
    assert_eq!(updated["custom_fields"]["region"], "EMEA");
    assert!(updated["custom_fields"].get("budget").is_none());
    let detail: Value =
        serde_json::from_str(&events_of(&s, id).await.last().unwrap().detail).unwrap();
    assert_eq!(detail["custom_fields.region"]["after"], "EMEA");
    assert_eq!(detail["custom_fields.budget"]["before"], 12.5);
    // A removed field hides its values; they are kept.
    put_scheme(
        &s,
        admin(1),
        "task",
        json!({"fields": [{"key":"region","name":"Region","type":"select","options":["APAC","EMEA"]}]}),
    )
    .await
    .unwrap();
    let Json(read) = get(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert_eq!(read["custom_fields"], json!({"region":"EMEA"}));
    // Invalid schemes are refused.
    for bad in [
        json!({"fields":[{"key":"Bad Key","name":"x","type":"text"}]}),
        json!({"fields":[{"key":"a","name":"x","type":"select"}]}),
        json!({"fields":[{"key":"a","name":"x","type":"colour"}]}),
        json!({"workflow":{"statuses":[{"key":"a","name":"A","category":"done"},{"key":"b","name":"B","category":"todo"}],"transitions":[]}}),
    ] {
        let error = put_scheme(&s, admin(1), "task", bad).await.unwrap_err();
        assert_eq!(error.2.unwrap().key, "collaboration.scheme_invalid");
    }
}

#[tokio::test]
async fn a_kind_workflow_decides_moves_and_keeps_built_in_categories() {
    let (_dir, s) = setup().await;
    let untouched = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Built in","severity":"minor"}),
    )
    .await;
    put_scheme(
        &s,
        admin(1),
        "task",
        json!({"workflow":{
        "statuses":[
            {"key":"backlog","name":"Backlog","category":"todo"},
            {"key":"dev","name":"Developing","category":"in_progress"},
            {"key":"code_review","name":"Code review","category":"in_progress"},
            {"key":"qa","name":"QA","category":"review"},
            {"key":"shipped","name":"Shipped","category":"done"}
        ],
        "transitions":[
            {"from":"backlog","to":"dev"},{"from":"dev","to":"code_review"},
            {"from":"code_review","to":"qa"},{"from":"qa","to":"dev"},{"from":"qa","to":"shipped"}
        ]}}),
    )
    .await
    .unwrap();
    let task = create_item(&s, admin(1), json!({"kind":"task","title":"Flow"})).await;
    assert_eq!(task["status"], "todo");
    assert_eq!(task["stage"]["key"], "backlog");
    assert_eq!(
        task["next"],
        json!([{"key":"dev","name":"Developing","category":"in_progress"}])
    );
    let id = id_of(&task);
    // Not allowed by the workflow, though the built-in flow would allow it.
    let refused = move_to(&s, id, "closed").await.unwrap_err();
    assert_eq!(refused.2.unwrap().key, "collaboration.transition_invalid");
    let refused = move_to(&s, id, "qa").await.unwrap_err();
    assert_eq!(refused.0, 409);
    assert_eq!(refused.2.unwrap().key, "collaboration.workflow_refused");
    assert_eq!(move_to(&s, id, "nowhere").await.unwrap_err().0, 400);
    // A built-in status picks the first allowed workflow status of it.
    let dev = move_to(&s, id, "in_progress").await.unwrap();
    assert_eq!(
        (dev["status"].as_str(), dev["stage"]["key"].as_str()),
        (Some("in_progress"), Some("dev"))
    );
    // A move inside one category keeps the built-in status.
    let review = move_to(&s, id, "code_review").await.unwrap();
    assert_eq!(
        (review["status"].as_str(), review["stage"]["name"].as_str()),
        (Some("in_progress"), Some("Code review"))
    );
    move_to(&s, id, "qa").await.unwrap();
    let shipped = move_to(&s, id, "shipped").await.unwrap();
    assert_eq!(shipped["status"], "done");
    assert!(shipped["closed_at"].as_i64().unwrap() > 0);
    assert_eq!(shipped["next"], json!([]));
    let status = events_of(&s, id)
        .await
        .into_iter()
        .rfind(|e| e.action == "status")
        .unwrap();
    let detail: Value = serde_json::from_str(&status.detail).unwrap();
    assert_eq!(
        (detail["after"].as_str(), detail["stage_after"].as_str()),
        (Some("done"), Some("Shipped"))
    );
    // Other kinds keep the built-in flow.
    let defect = id_of(&untouched);
    assert_eq!(untouched["stage"], Value::Null);
    assert_eq!(untouched["next"][0]["key"], "in_progress");
    assert!(move_to(&s, defect, "review").await.is_err());
    assert_eq!(
        move_to(&s, defect, "in_progress").await.unwrap()["status"],
        "in_progress"
    );
    // A system move (an Agent finishing) lands on the category's first status.
    let tx = crate::variables::transaction(&s, Id::from(1))
        .await
        .unwrap();
    let row = find(&tx, Id::from(1), id).await.unwrap();
    let moved = apply_transition(&s, &tx, &row, super::model::Status::Review, 0)
        .await
        .unwrap();
    assert_eq!(moved.stage, "qa");
    drop(tx);
    // Removing the workflow returns the kind to the built-in flow.
    put_scheme(&s, admin(1), "task", json!({"workflow": null}))
        .await
        .unwrap();
    let Json(read) = get(State(s.clone()), admin(1), Path(("1".into(), id)))
        .await
        .unwrap();
    assert_eq!(read["stage"], Value::Null);
    assert_eq!(read["status"], "done");
    assert_eq!(
        read["next"],
        json!([{"key":"in_progress","name":"","category":"in_progress"}])
    );
}

#[tokio::test]
async fn schemes_are_drafted_from_a_sentence_without_saving() {
    let (_dir, s) = setup().await;
    let draft = |target: &str, text: &str| {
        super::schemes::draft(
            admin(1),
            Json(serde_json::from_value(json!({"target": target, "text": text})).unwrap()),
        )
    };
    let Json(fields) = draft("fields", "Customer (text, required), Region: APAC/EMEA")
        .await
        .unwrap();
    assert_eq!(fields["fields"][0]["required"], true);
    assert_eq!(fields["fields"][1]["options"], json!(["APAC", "EMEA"]));
    let Json(flow) = draft("workflow", "Backlog -> Dev -> Done; any -> Cancelled")
        .await
        .unwrap();
    assert_eq!(flow["workflow"]["statuses"].as_array().unwrap().len(), 4);
    let error = draft("workflow", "nothing here").await.unwrap_err();
    assert_eq!(error.2.unwrap().key, "collaboration.draft_unrecognized");
    let Json(listed) = super::schemes::list(State(s.clone()), admin(1))
        .await
        .unwrap();
    assert_eq!(listed["items"][2]["workflow"], Value::Null);
}
