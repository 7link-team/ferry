use super::*;
use crate::agents::tests::{admin, setup};
use crate::collaboration::tests::viewer;
use crate::platform_tools::{Call, dispatch};
use base64::Engine;

const JIRA: &[u8] = include_bytes!("fixtures/jira.csv");
const PINGCODE_GBK: &[u8] = include_bytes!("fixtures/pingcode-gbk.csv");

async fn preview_file(s: &AppState, scope: Scope, name: &str, bytes: &[u8]) -> Value {
    let transfer = serde_json::from_value(json!({
        "data_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "filename": name,
    }))
    .unwrap();
    let out = dispatch(
        s,
        scope,
        Call {
            method: "POST".into(),
            path: "/work-items-import/preview".into(),
            transfer: Some(transfer),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    out["data"].clone()
}

async fn import_as(s: &AppState, scope: Scope, body: Value) -> crate::error::Result<Value> {
    run(s, &scope, &serde_json::from_value(body).unwrap()).await
}

/// The preview's table sent back for import, with these changes.
fn body_of(preview: &Value, extra: Value) -> Value {
    let mut body = json!({
        "source": preview["source"], "headers": preview["headers"], "rows": preview["rows"],
        "mapping": preview["mapping"], "create_plans": true,
    });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

async fn live_items(s: &AppState) -> Vec<items::Model> {
    live(Id::from(1)).all(&s.db).await.unwrap()
}

fn by_title<'a>(rows: &'a [items::Model], title: &str) -> &'a items::Model {
    rows.iter().find(|r| r.title == title).unwrap()
}

fn notes(report: &Value, line: u64) -> Vec<String> {
    report["report"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["line"] == line)
        .unwrap()["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["code"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn files_decode_from_utf8_bom_and_gbk() {
    let (text, encoding) = decode(JIRA);
    assert_eq!(encoding, "utf-8-bom");
    assert!(text.starts_with("Summary,"));
    let (text, encoding) = decode(PINGCODE_GBK);
    assert_eq!(encoding, "gbk");
    assert!(text.starts_with("编号,标题"), "{text}");
    let table = parse_file("export.csv", PINGCODE_GBK).unwrap();
    assert_eq!(table.source, "pingcode");
    assert_eq!(table.rows.len(), 3);
    assert_eq!(table.rows[2][1], "密码错误提示不对");
    let table = parse_file("jira.csv", JIRA).unwrap();
    assert_eq!(table.source, "jira");
    // The quoted description spans two lines and stays one cell.
    assert_eq!(table.rows[0][12], "Rebuild checkout.\r\nTwo lines.");
    assert_eq!(table.rows.len(), 7);
    // Tab separated works too; a file without a header row does not.
    let tsv = parse_file("a.tsv", "Summary\tStatus\nA\tDone\n".as_bytes()).unwrap();
    assert_eq!(tsv.headers, ["Summary", "Status"]);
    assert!(parse_file("empty.csv", b"\n\n").is_none());
}

#[test]
fn columns_and_values_are_guessed_in_english_and_chinese() {
    let headers: Vec<String> = [
        "Summary",
        "Issue key",
        "Issue Type",
        "Custom field (Story Points)",
        "Fix Version/s",
        "Sprint",
        "Sprint",
    ]
    .map(String::from)
    .to_vec();
    let mapping = guess_mapping(&headers);
    assert_eq!(mapping["title"], "Summary");
    assert_eq!(mapping["key"], "Issue key");
    assert_eq!(mapping["kind"], "Issue Type");
    assert_eq!(mapping["estimate"], "Custom field (Story Points)");
    assert_eq!(mapping["milestone"], "Fix Version/s");
    assert_eq!(mapping["iteration"], "Sprint");
    let chinese: Vec<String> = [
        "标题",
        "类型",
        "状态",
        "优先级",
        "负责人",
        "父工作项",
        "迭代",
        "里程碑",
        "截止日期",
        "描述",
    ]
    .map(String::from)
    .to_vec();
    let mapping = guess_mapping(&chinese);
    for field in [
        "title",
        "kind",
        "status",
        "priority",
        "assignee",
        "parent",
        "iteration",
        "milestone",
        "due_date",
        "description",
    ] {
        assert!(mapping.contains_key(field), "{field}");
    }
    assert_eq!(guess_value("kind", "Epic"), Some("goal"));
    assert_eq!(guess_value("kind", "用户故事"), Some("requirement"));
    assert_eq!(guess_value("kind", "Sub-task"), Some("task"));
    assert_eq!(guess_value("kind", "缺陷"), Some("defect"));
    assert_eq!(guess_value("status", "In Progress"), Some("in_progress"));
    assert_eq!(guess_value("status", "已完成"), Some("done"));
    assert_eq!(guess_value("status", "Won't Do"), Some("closed"));
    assert_eq!(guess_value("priority", "Highest"), Some("urgent"));
    assert_eq!(guess_value("priority", "低"), Some("low"));
    assert_eq!(guess_value("severity", "致命"), Some("critical"));
    assert_eq!(guess_value("status", "Something else"), None);
}

#[test]
fn dates_and_estimates_read_the_common_export_formats() {
    assert_eq!(parse_day("2026-12-01").as_deref(), Some("2026-12-01"));
    assert_eq!(parse_day("2026/12/01 10:00").as_deref(), Some("2026-12-01"));
    assert_eq!(parse_day("2026年12月01日").as_deref(), Some("2026-12-01"));
    assert_eq!(
        parse_day("05/Dec/26 10:30 AM").as_deref(),
        Some("2026-12-05")
    );
    assert_eq!(
        parse_day("2026-12-01T08:00:00.000+0800").as_deref(),
        Some("2026-12-01")
    );
    assert_eq!(parse_day("12/01/2026"), None);
    assert_eq!(parse_minutes("7200", "seconds"), Some(120));
    assert_eq!(parse_minutes("1.5", "hours"), Some(90));
    assert_eq!(parse_minutes("1d 2h 30m", "seconds"), Some(480 + 150));
    assert_eq!(parse_minutes("1w", "hours"), Some(2400));
    assert_eq!(parse_minutes("8小时", "hours"), Some(480));
    assert_eq!(parse_minutes("-3", "hours"), None);
    assert_eq!(parse_minutes("soon", "hours"), None);
}

#[test]
fn jira_json_reads_as_its_csv_columns() {
    let export = json!({"issues": [
        {"key": "WEB-1", "id": "1", "fields": {"summary": "Epic", "issuetype": {"name": "Epic"},
            "status": {"name": "Done"}, "priority": {"name": "High"}, "assignee": null,
            "description": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Hello"}]}]}}},
        {"key": "WEB-2", "id": "2", "fields": {"summary": "Story", "issuetype": {"name": "Story"},
            "status": {"name": "To Do"}, "parent": {"key": "WEB-1"}, "timeoriginalestimate": 3600,
            "customfield_10020": [{"id": 1, "name": "Sprint 9", "boardId": 3}],
            "fixVersions": [{"name": "2.0"}],
            "issuelinks": [{"type": {"name": "Blocks"}, "outwardIssue": {"key": "WEB-1"}}]}}
    ]});
    let table = parse_file("search.json", export.to_string().as_bytes()).unwrap();
    assert_eq!(table.source, "jira");
    let mapping = guess_mapping(&table.headers);
    let col = |field: &str| {
        table
            .headers
            .iter()
            .position(|h| *h == mapping[field])
            .unwrap()
    };
    assert_eq!(table.rows[0][col("description")], "Hello");
    assert_eq!(table.rows[1][col("parent")], "WEB-1");
    assert_eq!(table.rows[1][col("iteration")], "Sprint 9");
    assert_eq!(table.rows[1][col("milestone")], "2.0");
    assert_eq!(table.rows[1][col("estimate")], "3600");
    assert_eq!(table.rows[1][col("blocks")], "WEB-1");
}

#[tokio::test]
async fn a_jira_export_imports_with_its_tree_links_and_plans_and_reimports_in_place() {
    let (_dir, s) = setup().await;
    let preview = preview_file(&s, admin(1), "jira.csv", JIRA).await;
    assert_eq!(preview["source"], "jira", "{preview}");
    assert_eq!(preview["encoding"], "utf-8-bom");
    assert_eq!(preview["estimate_unit"], "seconds");
    assert_eq!(preview["dry_run"], true);
    // The preview writes nothing but says what would happen.
    assert!(live_items(&s).await.is_empty());
    let report = &preview["report"];
    assert_eq!(report["created"], 5, "{report}");
    assert_eq!(report["skipped"], 2);
    let rows = report["rows"].as_array().unwrap();
    assert_eq!(rows[4]["reason"], "title_missing");
    assert_eq!(rows[5]["reason"], "duplicate_key");
    let kinds = &preview["values"]["kind"];
    assert!(
        kinds
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["value"] == "Epic" && v["target"] == "goal" && v["known"] == true)
    );
    let people = preview["values"]["assignee"].as_array().unwrap();
    let unknown = people
        .iter()
        .find(|v| v["value"] == "Unknown Person")
        .unwrap();
    assert_eq!(unknown["target"], "");
    assert_eq!(unknown["known"], false);
    let owner = people.iter().find(|v| v["value"] == "Owner 1").unwrap();
    assert_eq!(owner["target"], "1");
    assert_eq!(owner["name"], "Owner 1");

    // Correct one guess (the bug is critical work → urgent stays), then import.
    let done = import_as(
        &s,
        admin(1),
        body_of(
            &preview,
            json!({"values": {"status": {"In Review": "in_progress"}}}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(done["report"]["created"], 5, "{done}");
    assert_eq!(done["report"]["links"], 2);
    let all = live_items(&s).await;
    assert_eq!(all.len(), 5);
    let epic = by_title(&all, "Checkout revamp");
    let story = by_title(&all, "Pay by card");
    let task = by_title(&all, "Card form");
    let bug = by_title(&all, "Total rounds wrong");
    let orphan = by_title(&all, "Orphan");
    assert_eq!(
        (epic.kind.as_str(), epic.status.as_str()),
        ("goal", "in_progress")
    );
    assert_eq!(epic.due_date, "2026-12-15");
    assert_eq!(epic.description, "Rebuild checkout.\r\nTwo lines.");
    assert_eq!((epic.assignee_kind.as_str(), epic.assignee_id), ("user", 1));
    // Jira's numeric parent id and a parent key both resolve.
    assert_eq!(
        (story.kind.as_str(), story.parent_id),
        ("requirement", epic.id)
    );
    assert_eq!(story.assignee_id, 1, "matched by email");
    assert_eq!((task.parent_id, bug.parent_id), (story.id, story.id));
    assert_eq!(task.status, "done");
    assert!(task.closed_at > 0);
    assert_eq!(task.estimate_minutes, 120);
    assert_eq!(task.due_date, "2026-12-05");
    assert_eq!(task.assignee_id, 0);
    assert_eq!(
        (
            bug.kind.as_str(),
            bug.severity.as_str(),
            bug.priority.as_str()
        ),
        ("defect", "major", "urgent")
    );
    assert_eq!(bug.status, "in_progress");
    assert_eq!((orphan.parent_id, orphan.priority.as_str()), (0, "low"));
    // Milestone v1.0 for the containers; the last sprint for the task.
    let plans = done["report"]["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 2, "{plans:?}");
    assert_eq!(epic.milestone_id, story.milestone_id);
    assert_ne!(epic.milestone_id, 0);
    assert_eq!(task.iteration_id, bug.iteration_id);
    let sprint = iterations::Entity::find_by_id(task.iteration_id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sprint.name, "Sprint 2");
    assert_eq!(
        (sprint.start_date.as_str(), sprint.due_date.as_str()),
        ("2026-12-05", "2026-12-12")
    );
    assert!(notes(&done, 3).contains(&"iteration_ignored".to_owned()));
    assert!(notes(&done, 4).contains(&"assignee_unmatched".to_owned()));
    let orphan_notes = notes(&done, 8);
    for code in ["parent_missing", "date_invalid", "link_missing"] {
        assert!(orphan_notes.contains(&code.to_owned()), "{orphan_notes:?}");
    }
    let all_links = links::Entity::find().all(&s.db).await.unwrap();
    assert_eq!(all_links.len(), 2);
    assert!(
        all_links
            .iter()
            .any(|l| l.kind == "blocks" && l.source_id == task.id && l.target_id == bug.id)
    );
    assert!(all_links.iter().any(|l| l.kind == "relates"));

    // The same file again updates in place: no duplicates, no new links.
    let mut rows = preview["rows"].clone();
    rows[0][0] = json!("Checkout rebuilt");
    let again = import_as(
        &s,
        admin(1),
        body_of(&preview, json!({"rows": rows, "create_plans": false})),
    )
    .await
    .unwrap();
    assert_eq!(again["report"]["created"], 0, "{again}");
    assert_eq!(again["report"]["updated"], 5);
    assert_eq!(again["report"]["links"], 0);
    let after = live_items(&s).await;
    assert_eq!(after.len(), 5);
    let epic_after = after.iter().find(|r| r.id == epic.id).unwrap();
    assert_eq!(epic_after.title, "Checkout rebuilt");
    assert_eq!(epic_after.number, epic.number);
    // "In Review" was not corrected this time, so its guess applies.
    assert_eq!(
        after.iter().find(|r| r.id == bug.id).unwrap().status,
        "review"
    );
    assert_eq!(links::Entity::find().all(&s.db).await.unwrap().len(), 2);
    assert_eq!(imports::Entity::find().all(&s.db).await.unwrap().len(), 5);
}

#[tokio::test]
async fn a_gbk_pingcode_export_imports_and_plans_are_only_made_when_asked() {
    let (_dir, s) = setup().await;
    let preview = preview_file(&s, admin(1), "导出.csv", PINGCODE_GBK).await;
    assert_eq!(preview["source"], "pingcode", "{preview}");
    assert_eq!(preview["encoding"], "gbk");
    assert_eq!(preview["estimate_unit"], "hours");
    let done = import_as(
        &s,
        admin(1),
        body_of(&preview, json!({"create_plans": false})),
    )
    .await
    .unwrap();
    assert_eq!(done["report"]["created"], 3, "{done}");
    assert!(notes(&done, 3).contains(&"plan_missing".to_owned()));
    let all = live_items(&s).await;
    let story = by_title(&all, "用户登录");
    let page = by_title(&all, "登录页面");
    let bug = by_title(&all, "密码错误提示不对");
    assert_eq!(
        (
            story.kind.as_str(),
            story.status.as_str(),
            story.priority.as_str()
        ),
        ("requirement", "in_progress", "high")
    );
    assert_eq!(story.assignee_id, 1);
    assert_eq!(
        (
            page.parent_id,
            page.estimate_minutes,
            page.due_date.as_str()
        ),
        (story.id, 480, "2026-12-18")
    );
    assert_eq!(page.iteration_id, 0);
    assert_eq!(
        (
            bug.kind.as_str(),
            bug.severity.as_str(),
            bug.status.as_str()
        ),
        ("defect", "critical", "review")
    );
    assert_eq!(
        (bug.estimate_minutes, bug.due_date.as_str()),
        (120, "2026-12-19")
    );
    assert!(
        iterations::Entity::find()
            .all(&s.db)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn import_needs_create_and_updates_need_update_permission() {
    let (_dir, s) = setup().await;
    let table = parse_file("jira.csv", JIRA).unwrap();
    let body = json!({"source": "jira", "headers": table.headers, "rows": table.rows});
    let denied = import_as(&s, viewer(1), body.clone()).await.unwrap_err();
    assert_eq!(denied.0, StatusCode::FORBIDDEN);
    import_as(&s, admin(1), body.clone()).await.unwrap();
    let mut creator = admin(1);
    creator.permissions.remove("collaboration.update");
    let report = import_as(&s, creator, body).await.unwrap();
    assert_eq!(report["report"]["updated"], 0);
    assert_eq!(
        report["report"]["rows"][0]["reason"],
        "no_update_permission"
    );
    // A mapping naming a missing column, or an unknown target, is refused.
    let bad = json!({"source": "jira", "headers": ["Summary"], "rows": [["A"]], "mapping": {"title": "Nope"}});
    assert_eq!(import_as(&s, admin(1), bad).await.unwrap_err().0, 400);
    let bad = json!({"source": "jira", "headers": ["Summary", "Type"], "rows": [["A", "Epic"]], "values": {"kind": {"Epic": "saga"}}});
    assert_eq!(import_as(&s, admin(1), bad).await.unwrap_err().0, 400);
    // Unreadable files are refused with a message.
    let transfer = serde_json::from_value(json!({
        "data_base64": base64::engine::general_purpose::STANDARD.encode(b"\n\n"),
        "filename": "empty.csv",
    }))
    .unwrap();
    let refused = dispatch(
        &s,
        admin(1),
        Call {
            method: "POST".into(),
            path: "/work-items-import/preview".into(),
            transfer: Some(transfer),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(refused.unwrap()["status"], 400);
}
