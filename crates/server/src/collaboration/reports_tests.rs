//! Reports: history rebuilt from fixed events, each computation on known
//! numbers, and the endpoints end to end with their permission.
use super::api::transition;
use super::model::Status;
use super::reports::{self, Track};
use super::tests::{create_item, id_of};
use super::{planning, worklog};
use crate::agents::tests::{admin, setup};
use crate::entities::{work_item_events as events, work_items as items};
use crate::error::{Json, Path, Query};
use crate::snowflake::Id;
use axum::extract::State;
use chrono::{NaiveDate, TimeZone};
use serde_json::{Value, json};

fn ms(month: u32, day: u32, hour: u32) -> i64 {
    chrono::Utc
        .with_ymd_and_hms(2026, month, day, hour, 0, 0)
        .unwrap()
        .timestamp_millis()
}

fn day(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

fn row(id: i64, kind: &str, created: i64, status: &str, iteration: i64) -> items::Model {
    items::Model {
        id,
        workspace_id: 1,
        stage: String::new(),
        number: id,
        kind: kind.into(),
        parent_id: 0,
        title: format!("item {id}"),
        description: String::new(),
        status: status.into(),
        priority: "medium".into(),
        severity: String::new(),
        assignee_kind: String::new(),
        assignee_id: 0,
        start_date: String::new(),
        due_date: String::new(),
        api_token_origin: 0,
        estimate_minutes: 0,
        blocked_reason: String::new(),
        conversation_id: 0,
        rank: String::new(),
        iteration_id: iteration,
        milestone_id: 0,
        attention: String::new(),
        attention_note: String::new(),
        attention_at: 0,
        attention_agent_id: 0,
        origin_conversation_id: 0,
        created_at: created,
        created_by: 1,
        updated_at: created,
        updated_by: 1,
        closed_at: 0,
        closed_by: 0,
        deleted_at: 0,
        deleted_by: 0,
    }
}

struct Log(Vec<events::Model>);

impl Log {
    fn push(&mut self, item: i64, at: i64, action: &str, detail: Value) {
        let id = self.0.len() as i64 + 1;
        self.0.push(events::Model {
            id,
            workspace_id: 1,
            work_item_id: item,
            action: action.into(),
            detail: detail.to_string(),
            created_at: at,
            created_by: 1,
        });
    }
    fn status(&mut self, item: i64, at: i64, before: &str, after: &str) {
        self.push(
            item,
            at,
            "status",
            json!({"before": before, "after": after}),
        );
    }
    fn plan(&mut self, item: i64, at: i64, before: i64, after: i64) {
        self.push(
            item,
            at,
            "updated",
            json!({"iteration_id": {"before": Id::from(before), "after": Id::from(after)}}),
        );
    }
}

/// Iteration 10 runs 2026-12-01 – 12-10:
/// A committed and done; B planned on day one, started, moved on to 11 on the
/// last day; C a defect created inside it and done; D planned in on day 3 and
/// moved out on day 5; E committed and closed without starting; F unrelated.
fn fixture() -> Vec<Track> {
    let mut rows = vec![
        row(1, "task", ms(11, 28, 10), "done", 10),
        row(2, "task", ms(11, 29, 10), "in_progress", 11),
        row(3, "defect", ms(12, 4, 10), "done", 10),
        row(4, "task", ms(11, 25, 10), "todo", 0),
        row(5, "task", ms(11, 20, 10), "closed", 10),
        row(6, "task", ms(11, 1, 10), "done", 0),
    ];
    for r in &mut rows {
        r.updated_at = ms(12, 10, 12);
    }
    let mut log = Log(Vec::new());
    log.status(1, ms(12, 2, 10), "todo", "in_progress");
    log.status(1, ms(12, 4, 10), "in_progress", "review");
    log.status(1, ms(12, 5, 10), "review", "done");
    log.plan(2, ms(12, 1, 9), 0, 10);
    log.status(2, ms(12, 3, 10), "todo", "in_progress");
    log.plan(2, ms(12, 10, 18), 10, 11);
    log.status(3, ms(12, 4, 11), "todo", "in_progress");
    log.status(3, ms(12, 6, 10), "in_progress", "review");
    log.status(3, ms(12, 7, 10), "review", "done");
    log.plan(4, ms(12, 3, 10), 0, 10);
    log.plan(4, ms(12, 5, 10), 10, 0);
    log.status(5, ms(12, 2, 10), "todo", "closed");
    log.status(6, ms(11, 2, 10), "todo", "in_progress");
    log.status(6, ms(11, 3, 10), "in_progress", "review");
    log.status(6, ms(11, 3, 12), "review", "done");
    // Other actions and other items' events are ignored.
    log.push(1, ms(12, 2, 11), "assigned", json!({}));
    reports::tracks(&rows, &log.0, "UTC")
}

fn numbers(list: &[&Track]) -> Vec<i64> {
    let mut out: Vec<i64> = list.iter().map(|t| t.number).collect();
    out.sort();
    out
}

#[test]
fn history_is_rebuilt_from_events_and_the_row_fills_gaps() {
    let tracks = fixture();
    let b = &tracks[1];
    assert_eq!(b.iteration_on(day(11, 30)), Some(0));
    assert_eq!(b.iteration_on(day(12, 1)), Some(10));
    assert_eq!(b.iteration_on(day(12, 10)), Some(11));
    assert_eq!(b.status_on(day(11, 28)), None);
    assert_eq!(b.status_on(day(12, 2)), Some(Status::Todo));
    assert_eq!(b.status_on(day(12, 3)), Some(Status::InProgress));
    // A finished row without events finishes when it was closed.
    let mut silent = row(9, "task", ms(12, 1, 8), "done", 0);
    silent.closed_at = ms(12, 3, 8);
    let rebuilt = &reports::tracks(&[silent], &[], "UTC")[0];
    assert_eq!(rebuilt.status_on(day(12, 2)), Some(Status::Todo));
    assert_eq!(rebuilt.status_on(day(12, 3)), Some(Status::Done));
    // Days follow the workspace's time zone: 18:00 UTC is the next day in UTC+8.
    let late = row(8, "task", ms(12, 1, 18), "todo", 0);
    let east = &reports::tracks(&[late], &[], "Asia/Kuala_Lumpur")[0];
    assert_eq!(east.created, day(12, 2));
}

#[test]
fn a_sprint_splits_into_committed_added_removed_completed_and_carried() {
    let tracks = fixture();
    let sp = reports::sprint(&tracks, 10, day(12, 1), day(12, 10));
    assert_eq!(numbers(&sp.committed), [1, 2, 5]);
    assert_eq!(numbers(&sp.added), [3, 4]);
    assert_eq!(numbers(&sp.removed), [4]);
    // Closed counts as finished.
    assert_eq!(numbers(&sp.completed), [1, 3, 5]);
    // Moved on to the next iteration on the last day: still carried over.
    assert_eq!(numbers(&sp.carried_over), [2]);
    assert_eq!(numbers(&sp.defects_found), [3]);
    assert_eq!((sp.planned(), sp.percent()), (4, 75));
    // Halfway (end of day 5) only A and E are finished; D leaving that very
    // day still counts as unfinished work of the iteration.
    let mid = reports::sprint(&tracks, 10, day(12, 1), day(12, 5));
    assert_eq!(numbers(&mid.completed), [1, 5]);
    assert_eq!(numbers(&mid.carried_over), [2, 3, 4]);
    assert!(mid.removed.is_empty());
}

#[test]
fn cumulative_flow_counts_each_status_at_the_end_of_each_day() {
    let tracks = fixture();
    let days = reports::flow(&tracks, day(12, 1), day(12, 7));
    assert_eq!(days.len(), 7);
    let pick = |v: &Value| {
        ["todo", "in_progress", "review", "done", "closed"]
            .map(|k| v[k].as_u64().unwrap())
            .to_vec()
    };
    assert_eq!(days[0]["day"], "2026-12-01");
    assert_eq!(pick(&days[0]), [4, 0, 0, 1, 0]);
    assert_eq!(pick(&days[4]), [1, 2, 0, 2, 1]);
    assert_eq!(pick(&days[5]), [1, 1, 1, 2, 1]);
    assert_eq!(pick(&days[6]), [1, 1, 0, 3, 1]);
}

#[test]
fn cycle_and_lead_time_take_the_last_finish_in_range() {
    let tracks = fixture();
    let done = reports::finishes(&tracks, day(12, 1), day(12, 10));
    // A and C; E closed without starting and F finished before the range.
    assert_eq!(done.len(), 2);
    let stats = reports::cycle_time(&done);
    assert_eq!(stats["all"]["count"], 2);
    assert_eq!(stats["all"]["lead"]["median_hours"], 120.0);
    assert_eq!(stats["all"]["lead"]["p85_hours"], 153.6);
    assert_eq!(stats["all"]["cycle"]["median_hours"], 71.5);
    assert_eq!(stats["task"]["lead"]["median_hours"], 168.0);
    assert_eq!(stats["defect"]["cycle"]["count"], 1);
    // 7 days lands in the 7–14 bucket, ~3 days in 2–4.
    assert_eq!(
        stats["all"]["lead"]["buckets"],
        json!([0, 0, 1, 0, 1, 0, 0])
    );
    // November: only F.
    assert_eq!(reports::finishes(&tracks, day(11, 1), day(11, 30)).len(), 1);
}

#[test]
fn percentiles_interpolate() {
    let v = [1.0, 2.0, 3.0, 4.0];
    assert_eq!(reports::percentile(&v, 0.5), Some(2.5));
    assert!((reports::percentile(&v, 0.85).unwrap() - 3.55).abs() < 1e-9);
    assert_eq!(reports::percentile(&[], 0.5), None);
    assert_eq!(reports::percentile(&[7.0], 0.85), Some(7.0));
}

#[tokio::test]
async fn reports_need_read_permission() {
    let (_dir, s) = setup().await;
    let mut scope = admin(1);
    scope.permissions.clear();
    let error = reports::report(State(s.clone()), scope.clone(), Query(Default::default()))
        .await
        .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::FORBIDDEN);
    let error = reports::iteration_report(State(s.clone()), scope, Path(("1".into(), Id::from(1))))
        .await
        .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn reports_end_to_end_count_finished_work() {
    let (_dir, s) = setup().await;
    let Json(empty) = reports::report(State(s.clone()), admin(1), Query(Default::default()))
        .await
        .unwrap();
    let today = empty["today"].as_str().unwrap().to_owned();
    assert_eq!(empty["to"], today);
    assert_eq!(empty["flow"].as_array().unwrap().len(), 30);
    assert!(!empty["summary"].as_str().unwrap().is_empty());
    let due = (chrono::NaiveDate::parse_from_str(&today, "%Y-%m-%d").unwrap()
        + chrono::Duration::days(6))
    .format("%Y-%m-%d")
    .to_string();
    let (_, Json(it)) = planning::create_iteration(
        State(s.clone()),
        admin(1),
        Json(
            serde_json::from_value(json!({"name":"S1","start_date":today,"due_date":due})).unwrap(),
        ),
    )
    .await
    .unwrap();
    let task = create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"ship","iteration_id":it["id"]}),
    )
    .await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"bug","severity":"major","iteration_id":it["id"]}),
    )
    .await;
    worklog::create(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id_of(&task))),
        Json(serde_json::from_value(json!({"hours": 2})).unwrap()),
    )
    .await
    .unwrap();
    for to in ["in_progress", "review", "done"] {
        transition(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id_of(&task))),
            Json(serde_json::from_value(json!({"to": to})).unwrap()),
        )
        .await
        .unwrap();
    }
    let Json(report) = reports::report(State(s.clone()), admin(1), Query(Default::default()))
        .await
        .unwrap();
    assert_eq!(report["totals"]["finished"], 1);
    assert_eq!(report["totals"]["created"], 2);
    assert_eq!(report["totals"]["defects_found"], 1);
    assert_eq!(report["totals"]["logged_minutes"], 120);
    assert_eq!(report["cycle_time"]["all"]["count"], 1);
    let last = report["flow"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (last["done"].clone(), last["todo"].clone()),
        (json!(1), json!(1))
    );
    // Only finished iterations have a velocity.
    assert_eq!(report["velocity"], json!([]));
    let Json(defects) = reports::report(
        State(s.clone()),
        admin(1),
        Query(serde_json::from_value(json!({"kind":"defect"})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(defects["totals"]["finished"], 0);

    let Json(sprint) =
        reports::iteration_report(State(s.clone()), admin(1), Path(("1".into(), id_of(&it))))
            .await
            .unwrap();
    assert_eq!(sprint["counts"]["committed"], 2);
    assert_eq!(sprint["counts"]["completed"], 1);
    assert_eq!(sprint["counts"]["carried_over"], 1);
    assert_eq!(sprint["counts"]["defects_found"], 1);
    assert_eq!(sprint["completion_percent"], 50);
    assert_eq!(sprint["logged_minutes"], 120);
    assert_eq!(sprint["burndown"]["total"], 2);
    assert!(sprint["summary"].as_str().unwrap().contains("S1"));

    // Bad ranges are refused.
    for bad in [
        json!({"from":"2026-12-10","to":"2026-12-01"}),
        json!({"from":"2026-01-01","to":"2026-12-01"}),
        json!({"kind":"goal"}),
        json!({"iterations": 0}),
    ] {
        let query = serde_json::from_value(bad.clone()).unwrap();
        assert!(
            reports::report(State(s.clone()), admin(1), Query(query))
                .await
                .is_err(),
            "{bad}"
        );
    }
}
