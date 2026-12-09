//! Breakdown, defect triage and the standup digest: the deterministic drafts
//! on known text, and the endpoints end to end with their permissions.
use super::api::transition;
use super::assist::{self, Entry, Proposal};
use super::model::{Blocked, Status};
use super::tests::{create_item, id_of, patch, test_agent, viewer};
use crate::agents::tests::{admin, setup};
use crate::entities::work_items as items;
use crate::error::{Json, Path, Query};
use crate::snowflake::Id;
use crate::state::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
use serde_json::{Value, json};

fn p(title: &str, description: &str) -> Proposal {
    Proposal {
        title: title.into(),
        description: description.into(),
    }
}

#[test]
fn a_list_becomes_children_with_nested_lines_as_their_description() {
    let text = "Login for the app.\n\n- [ ] **Scan** to log in:\n  - show a QR code\n  - poll for the scan\n- Password login\n\n  With [rate limits](https://x.invalid).\n1. Remember me\n- Password login\n\nAfter the list.\n```\n- not a child\n```";
    assert_eq!(
        assist::proposals(text),
        [
            p("Scan to log in", "- show a QR code\n- poll for the scan"),
            p("Password login", "With rate limits."),
            p("Remember me", ""),
        ]
    );
}

#[test]
fn without_a_list_headings_become_children() {
    let text = "# Plan\n\nIntro.\n\n## 扫码登录\n\n展示二维码。\n\n### Notes\n\n轮询\n\n## 密码登录 ##\n\n限流。";
    assert_eq!(
        assist::proposals(text),
        [
            p("扫码登录", "展示二维码。\nNotes\n轮询"),
            p("密码登录", "限流。")
        ]
    );
    assert_eq!(assist::proposals("# Only one"), [p("Only one", "")]);
    assert!(assist::proposals("Just a paragraph.").is_empty());
    assert!(assist::proposals("").is_empty());
    let many: String = (0..80).map(|i| format!("- item {i}\n")).collect();
    assert_eq!(assist::proposals(&many).len(), 50);
}

#[test]
fn severity_and_priority_follow_the_words() {
    assert_eq!(
        assist::suggest_severity("App crashes on start", ""),
        ("critical", "high")
    );
    assert_eq!(
        assist::suggest_severity("导出", "导致数据丢失"),
        ("critical", "high")
    );
    assert_eq!(
        assist::suggest_severity("登录接口安全问题", ""),
        ("critical", "high")
    );
    assert_eq!(
        assist::suggest_severity("Save fails with an error", ""),
        ("major", "medium")
    );
    assert_eq!(
        assist::suggest_severity("无法上传头像", ""),
        ("major", "medium")
    );
    assert_eq!(
        assist::suggest_severity("Button is misaligned", ""),
        ("minor", "low")
    );
}

fn entry(number: i64, status: Status, updated_at: i64, closed_at: i64, due: &str) -> Entry {
    Entry {
        number,
        title: format!("item {number}"),
        assignee: String::new(),
        status,
        due: due.into(),
        updated_at,
        closed_at,
        blocked: None,
    }
}

#[test]
fn the_digest_sorts_work_into_done_moving_stale_blocked_and_overdue() {
    let since = 1_000;
    let stale_before = 5_000;
    let mut blocked = entry(5, Status::InProgress, 9_000, 0, "");
    blocked.blocked = Some(Blocked::Manual("needs keys".into()));
    let d = assist::digest(
        vec![
            entry(1, Status::Done, 2_000, 2_000, ""),
            entry(2, Status::Done, 500, 500, ""),
            entry(3, Status::InProgress, 6_000, 0, "2026-12-01"),
            entry(4, Status::Review, 4_000, 0, ""),
            blocked,
            entry(6, Status::Todo, 0, 0, "2026-12-08"),
            entry(7, Status::Closed, 2_000, 2_000, "2026-12-01"),
        ],
        "2026-12-09",
        since,
        stale_before,
    );
    let numbers = |list: &[Entry]| list.iter().map(|e| e.number).collect::<Vec<_>>();
    assert_eq!(
        numbers(&d.done),
        [1],
        "closed work and earlier finishes stay out"
    );
    assert_eq!(numbers(&d.in_progress), [3]);
    assert_eq!(numbers(&d.stale), [4]);
    assert_eq!(numbers(&d.blocked), [5]);
    assert_eq!(numbers(&d.overdue), [3, 6]);
    let md = assist::digest_markdown(
        &d,
        "S1",
        "2026-12-09",
        "2026-12-08",
        3,
        4_000 + 2 * 86_400_000,
    );
    assert!(md.contains("S1") && md.contains("2026-12-09"), "{md}");
    assert!(md.contains("#5 item 5: needs keys"), "{md}");
    assert!(md.contains("2026-12-08"), "{md}");
}

async fn move_to(s: &AppState, id: Id, to: &str) {
    transition(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id)),
        Json(serde_json::from_value(json!({ "to": to })).unwrap()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_requirement_is_broken_down_into_the_tasks_ticked() {
    let (_dir, s) = setup().await;
    let req = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"扫码登录","description":"- 展示二维码\n  - 每分钟刷新\n- 轮询扫码结果\n- 登录成功跳转"}),
    )
    .await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"轮询扫码结果","parent_id":req["id"]}),
    )
    .await;
    let path = || Path(("1".into(), id_of(&req)));
    let Json(draft) = assist::breakdown_draft(State(s.clone()), viewer(1), path())
        .await
        .unwrap();
    assert_eq!(draft["kind"], "task");
    let items = draft["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["title"], "展示二维码");
    assert_eq!(items[0]["description"], "- 每分钟刷新");
    assert_eq!(items[1]["exists"], true, "an existing child is marked");
    assert_eq!(items[0]["exists"], false);

    let body = |list: Value| Json(serde_json::from_value(json!({ "items": list })).unwrap());
    let chosen =
        json!([{"title":"展示二维码","description":"- 每分钟刷新"},{"title":" 登录成功跳转 "}]);
    let refused = assist::break_down(State(s.clone()), viewer(1), path(), body(chosen.clone()))
        .await
        .unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    for bad in [
        json!([]),
        json!([{"title":"  "}]),
        json!([{"title":"x".repeat(201)}]),
    ] {
        assert!(
            assist::break_down(State(s.clone()), admin(1), path(), body(bad))
                .await
                .is_err()
        );
    }
    let (status, Json(made)) = assist::break_down(State(s.clone()), admin(1), path(), body(chosen))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    let made = made["items"].as_array().unwrap();
    assert_eq!(made.len(), 2);
    for item in made {
        assert_eq!(item["kind"], "task");
        assert_eq!(item["parent_id"], req["id"]);
    }
    assert_eq!(made[1]["title"], "登录成功跳转");
    let children = items::Entity::find()
        .filter(items::Column::ParentId.eq(i64::from(id_of(&req))))
        .all(&s.db)
        .await
        .unwrap();
    assert_eq!(children.len(), 3);

    // Goals break into requirements; tasks do not break down here.
    let goal = create_item(
        &s,
        admin(1),
        json!({"kind":"goal","title":"Q1","description":"## A\n## B"}),
    )
    .await;
    let Json(draft) = assist::breakdown_draft(
        State(s.clone()),
        viewer(1),
        Path(("1".into(), id_of(&goal))),
    )
    .await
    .unwrap();
    assert_eq!(draft["kind"], "requirement");
    assert_eq!(draft["items"].as_array().unwrap().len(), 2);
    let task = id_of(&made[0]);
    assert!(
        assist::breakdown_draft(State(s.clone()), viewer(1), Path(("1".into(), task)))
            .await
            .is_err()
    );
    let refused = assist::breakdown_by_agent(
        State(s.clone()),
        viewer(1),
        path(),
        Json(serde_json::from_value(json!({"agent_id":"9"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_agent_breaks_an_item_down_from_a_started_task() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let goal = create_item(
        &s,
        admin(1),
        json!({"kind":"goal","title":"Launch","description":"- Pricing page\n- Signup"}),
    )
    .await;
    let Json(out) = assist::breakdown_by_agent(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id_of(&goal))),
        Json(serde_json::from_value(json!({"agent_id":agent,"note":"Keep it small"})).unwrap()),
    )
    .await
    .unwrap();
    let item = &out["item"];
    assert_eq!(item["kind"], "task");
    assert_eq!(item["assignee_kind"], "agent");
    let description = item["description"].as_str().unwrap();
    assert!(description.contains("- Pricing page"), "{description}");
    assert!(
        description.contains(&format!("\"{}\"", id_of(&goal))),
        "{description}"
    );
    assert!(description.ends_with("Keep it small"), "{description}");
    assert_ne!(out["run"]["conversation_id"], "0");
}

#[tokio::test]
async fn open_defects_without_an_owner_get_suggestions_to_accept() {
    let (dir, s) = setup().await;
    let req = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Checkout","assignee_kind":"user","assignee_id":"1"}),
    )
    .await;
    // A fixed defect like the new one: its fixer is suggested.
    let fixed = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Upload avatar fails on Safari","severity":"major","assignee_kind":"user","assignee_id":"1"}),
    )
    .await;
    for to in ["in_progress", "review", "done"] {
        move_to(&s, id_of(&fixed), to).await;
    }
    let avatar = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Upload avatar fails on Chrome","severity":"minor"}),
    )
    .await;
    let crash = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"App crashes at checkout","severity":"minor","parent_id":req["id"]}),
    )
    .await;
    let twin = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"App crashes at checkout page","severity":"minor"}),
    )
    .await;
    // Owned defects are triaged already.
    create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Owned","severity":"minor","assignee_kind":"user","assignee_id":"1"}),
    )
    .await;

    let Json(queue) = assist::triage(State(s.clone()), viewer(1)).await.unwrap();
    let rows = queue["items"].as_array().unwrap();
    let numbers: Vec<i64> = rows
        .iter()
        .map(|r| r["item"]["number"].as_i64().unwrap())
        .collect();
    assert_eq!(
        numbers,
        [
            avatar["number"].as_i64().unwrap(),
            crash["number"].as_i64().unwrap(),
            twin["number"].as_i64().unwrap()
        ]
    );
    let first = &rows[0]["suggestion"];
    assert_eq!(first["severity"], "major");
    assert_eq!(first["assignee"]["id"], "1");
    assert_eq!(first["assignee_reason"], "similar");
    let second = &rows[1]["suggestion"];
    assert_eq!(second["severity"], "critical");
    assert_eq!(second["priority"], "high");
    assert_eq!(second["assignee_reason"], "parent");
    assert_eq!(second["duplicate"]["id"], twin["id"]);

    // Linked as duplicates, the pair is not suggested again; accepted, a row leaves.
    super::links::create(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id_of(&twin))),
        Json(serde_json::from_value(json!({"kind":"duplicates","target_id":crash["id"]})).unwrap()),
    )
    .await
    .unwrap();
    patch(
        &s,
        admin(1),
        id_of(&avatar),
        json!({"severity":"major","priority":"medium","assignee_kind":"user","assignee_id":"1"}),
    )
    .await
    .unwrap();
    let Json(queue) = assist::triage(State(s.clone()), viewer(1)).await.unwrap();
    let rows = queue["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0]["suggestion"]["duplicate"].is_null());

    let agent = test_agent(&s, dir.path()).await;
    let refused = assist::triage_by_agent(
        State(s.clone()),
        viewer(1),
        Path("1".into()),
        Json(serde_json::from_value(json!({"agent_id":agent})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let Json(out) = assist::triage_by_agent(
        State(s.clone()),
        admin(1),
        Path("1".into()),
        Json(serde_json::from_value(json!({"agent_id":agent})).unwrap()),
    )
    .await
    .unwrap();
    let description = out["item"]["description"].as_str().unwrap();
    assert!(
        description.contains("App crashes at checkout") && description.contains("critical"),
        "{description}"
    );
}

#[tokio::test]
async fn the_standup_digest_reads_an_iteration() {
    let (_dir, s) = setup().await;
    let (_, Json(sprint)) = super::planning::create_iteration(
        State(s.clone()),
        admin(1),
        Json(
            serde_json::from_value(
                json!({"name":"S1","start_date":"2026-12-01","due_date":"2026-12-14"}),
            )
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let new = |title: &str, extra: Value| {
        let mut body = json!({"kind":"task","title":title,"iteration_id":sprint["id"]});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        body
    };
    let shipped = create_item(&s, admin(1), new("Ship login", json!({}))).await;
    for to in ["in_progress", "review", "done"] {
        move_to(&s, id_of(&shipped), to).await;
    }
    let moving = create_item(&s, admin(1), new("Build export", json!({}))).await;
    move_to(&s, id_of(&moving), "in_progress").await;
    let idle = create_item(&s, admin(1), new("Dark theme", json!({}))).await;
    move_to(&s, id_of(&idle), "in_progress").await;
    items::Entity::update_many()
        .col_expr(
            items::Column::UpdatedAt,
            Expr::value(crate::db::now() - 5 * 86_400_000),
        )
        .filter(items::Column::Id.eq(i64::from(id_of(&idle))))
        .exec(&s.db)
        .await
        .unwrap();
    create_item(
        &s,
        admin(1),
        new("Payments", json!({"blocked_reason":"waiting for API keys"})),
    )
    .await;
    create_item(
        &s,
        admin(1),
        new("Old report", json!({"due_date":"2020-01-01"})),
    )
    .await;
    create_item(&s, admin(1), json!({"kind":"task","title":"Elsewhere"})).await;

    let query = |v: Value| Query(serde_json::from_value(v).unwrap());
    let Json(out) = assist::standup(
        State(s.clone()),
        viewer(1),
        query(json!({"iteration_id":sprint["id"]})),
    )
    .await
    .unwrap();
    let md = out["markdown"].as_str().unwrap();
    assert_eq!(
        out["counts"],
        json!({"done":1,"in_progress":1,"stale":1,"blocked":1,"overdue":1})
    );
    assert!(md.contains("S1"), "{md}");
    assert!(
        md.contains("Ship login") && md.contains("Build export"),
        "{md}"
    );
    assert!(
        md.contains("Dark theme") && md.contains("waiting for API keys"),
        "{md}"
    );
    assert!(
        md.contains("2020-01-01") && !md.contains("Elsewhere"),
        "{md}"
    );
    let Json(all) = assist::standup(State(s.clone()), viewer(1), query(json!({})))
        .await
        .unwrap();
    assert_eq!(all["counts"]["done"], 1, "{all}");
    for bad in [
        json!({"days":0}),
        json!({"stale_days":31}),
        json!({"iteration_id":"12345"}),
    ] {
        assert!(
            assist::standup(State(s.clone()), viewer(1), query(bad))
                .await
                .is_err()
        );
    }
    let refused = assist::standup_by_agent(
        State(s.clone()),
        viewer(1),
        Path("1".into()),
        Json(serde_json::from_value(json!({"agent_id":"9"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
}
