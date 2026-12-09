//! Test management end to end: the case library, plans with results and
//! progress, linking a defect, coverage of a requirement, drafting cases and
//! handing the writing to an Agent; with permissions and limits.
use super::planning;
use super::testing;
use super::tests::{create_item, id_of, test_agent, viewer};
use crate::agents::tests::{admin, setup};
use crate::error::{Json, Path, Query};
use crate::snowflake::Id;
use crate::state::AppState;
use axum::extract::State;
use serde_json::{Value, json};

fn body<T: serde::de::DeserializeOwned>(value: Value) -> Json<T> {
    Json(serde_json::from_value(value).unwrap())
}

async fn new_case(s: &AppState, value: Value) -> crate::error::Result<Value> {
    testing::create_case(State(s.clone()), admin(1), body(value))
        .await
        .map(|(_, Json(v))| v)
}

async fn record(s: &AppState, plan: Id, case: &Value, result: &str, note: &str) -> Value {
    let (_, Json(v)) = testing::record_result(
        State(s.clone()),
        admin(1),
        Path(("1".into(), plan)),
        body(json!({"case_id": case["id"], "result": result, "note": note})),
    )
    .await
    .unwrap();
    v
}

async fn sprint(s: &AppState) -> Value {
    let (_, Json(it)) = planning::create_iteration(
        State(s.clone()),
        admin(1),
        body(json!({"name":"S1","start_date":"2026-12-01","due_date":"2026-12-14"})),
    )
    .await
    .unwrap();
    it
}

#[tokio::test]
async fn cases_are_filed_by_module_and_linked_to_requirements() {
    let (_dir, s) = setup().await;
    let req = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Sign in"}),
    )
    .await;
    let task = create_item(&s, admin(1), json!({"kind":"task","title":"Build it"})).await;
    let case = new_case(
        &s,
        json!({"title":"Wrong password","module":"Auth","preconditions":"A member exists",
            "steps":[{"step":"Enter a wrong password","expected":"An error shows"}],
            "priority":"high","requirement_id":req["id"],"tags":["login","Login","smoke"]}),
    )
    .await
    .unwrap();
    assert_eq!(case["module"], "Auth");
    assert_eq!(case["requirement"]["title"], "Sign in");
    assert_eq!(case["tags"], json!(["login", "smoke"]));
    assert_eq!(case["steps"][0]["expected"], "An error shows");
    assert_eq!(case["latest"], Value::Null);
    new_case(&s, json!({"title":"Export"})).await.unwrap();

    // Only requirements can be linked; limits are enforced.
    for bad in [
        json!({"title":"x","requirement_id":task["id"]}),
        json!({"title":"x","requirement_id":"999"}),
        json!({"title":""}),
        json!({"title":"x","module":"m".repeat(65)}),
        json!({"title":"x","steps":[{"step":"","expected":"y"}]}),
        json!({"title":"x","priority":"p1"}),
    ] {
        assert_eq!(new_case(&s, bad.clone()).await.unwrap_err().0, 400, "{bad}");
    }
    // Readers cannot write.
    assert!(
        testing::create_case(State(s.clone()), viewer(1), body(json!({"title":"x"})))
            .await
            .is_err()
    );

    let list = |query: Value| {
        let s = s.clone();
        async move {
            testing::list_cases(
                State(s),
                viewer(1),
                Query(serde_json::from_value(query).unwrap()),
            )
            .await
            .unwrap()
            .0
        }
    };
    let all = list(json!({})).await;
    assert_eq!(all["total"], 2);
    assert_eq!(
        all["modules"],
        json!([{"name":"","count":1},{"name":"Auth","count":1}])
    );
    assert_eq!(list(json!({"module":"Auth"})).await["total"], 1);
    assert_eq!(list(json!({"requirement_id":req["id"]})).await["total"], 1);
    assert_eq!(list(json!({"q":"EXPO"})).await["total"], 1);
    assert_eq!(list(json!({"tag":"SMOKE"})).await["total"], 1);

    let Json(changed) = testing::update_case(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id_of(&case))),
        body(json!({"module":"Accounts","requirement_id":"0"})),
    )
    .await
    .unwrap();
    assert_eq!(changed["module"], "Accounts");
    assert_eq!(changed["requirement"], Value::Null);
    assert_eq!(changed["title"], "Wrong password");

    testing::remove_case(State(s.clone()), admin(1), Path(("1".into(), id_of(&case))))
        .await
        .unwrap();
    assert_eq!(list(json!({})).await["total"], 1);
    assert!(
        testing::get_case(
            State(s.clone()),
            viewer(1),
            Path(("1".into(), id_of(&case)))
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_plan_records_results_and_shows_progress() {
    let (_dir, s) = setup().await;
    let it = sprint(&s).await;
    let req = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Checkout"}),
    )
    .await;
    let a = new_case(
        &s,
        json!({"title":"Pay by card","requirement_id":req["id"]}),
    )
    .await
    .unwrap();
    let b = new_case(
        &s,
        json!({"title":"Pay by wallet","requirement_id":req["id"]}),
    )
    .await
    .unwrap();
    let c = new_case(&s, json!({"title":"Refund"})).await.unwrap();

    // A plan needs exactly one existing iteration or milestone.
    for bad in [
        json!({"name":"P"}),
        json!({"name":"","iteration_id":it["id"]}),
        json!({"name":"P","iteration_id":"999"}),
        json!({"name":"P","iteration_id":it["id"],"milestone_id":"1"}),
        json!({"name":"P","iteration_id":it["id"],"case_ids":["999"]}),
    ] {
        assert!(
            testing::create_plan(State(s.clone()), admin(1), body(bad.clone()))
                .await
                .is_err(),
            "{bad}"
        );
    }
    let (_, Json(plan)) = testing::create_plan(
        State(s.clone()),
        admin(1),
        body(json!({"name":"Regression","iteration_id":it["id"],"case_ids":[a["id"],b["id"],a["id"]]})),
    )
    .await
    .unwrap();
    assert_eq!(plan["cases"].as_array().unwrap().len(), 2);
    assert_eq!(plan["progress"]["total"], 2);
    assert_eq!(plan["progress"]["untested"], 2);
    let pid = id_of(&plan);

    // Only the plan's cases take results; results are one of four.
    assert!(
        testing::record_result(
            State(s.clone()),
            admin(1),
            Path(("1".into(), pid)),
            body(json!({"case_id": c["id"], "result": "passed"})),
        )
        .await
        .is_err()
    );
    assert!(
        testing::record_result(
            State(s.clone()),
            admin(1),
            Path(("1".into(), pid)),
            body(json!({"case_id": a["id"], "result": "ok"})),
        )
        .await
        .is_err()
    );
    assert!(
        testing::record_result(
            State(s.clone()),
            viewer(1),
            Path(("1".into(), pid)),
            body(json!({"case_id": a["id"], "result": "passed"})),
        )
        .await
        .is_err()
    );
    let first = record(&s, pid, &a, "failed", "Declined").await;
    assert_eq!(first["executor_kind"], "user");
    assert_eq!(first["executor_id"], "1");
    assert_eq!(first["note"], "Declined");
    record(&s, pid, &a, "passed", "").await;
    let failed = record(&s, pid, &b, "failed", "Shows a blank page").await;

    let Json(plan) = testing::get_plan(State(s.clone()), viewer(1), Path(("1".into(), pid)))
        .await
        .unwrap();
    assert_eq!(plan["progress"]["passed"], 1);
    assert_eq!(plan["progress"]["failed"], 1);
    assert_eq!(plan["progress"]["executed"], 2);
    assert_eq!(plan["progress"]["percent"], 100);
    assert_eq!(plan["progress"]["pass_rate"], 50);
    assert_eq!(plan["cases"][0]["latest"]["result"], "passed");

    let Json(history) = testing::list_results(
        State(s.clone()),
        viewer(1),
        Path(("1".into(), pid)),
        Query(serde_json::from_value(json!({"case_id": a["id"]})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(
        history["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["result"].clone())
            .collect::<Vec<_>>(),
        [json!("passed"), json!("failed")]
    );

    // A defect raised from the failure is linked back to the result.
    let defect = create_item(
        &s,
        admin(1),
        json!({"kind":"defect","title":"Wallet fails","severity":"major","parent_id":req["id"],"iteration_id":it["id"]}),
    )
    .await;
    let link = |target: Value| {
        let s = s.clone();
        let result: Id = serde_json::from_value(failed["id"].clone()).unwrap();
        async move {
            testing::link_defect(
                State(s),
                admin(1),
                Path(("1".into(), pid, result)),
                body(json!({ "defect_id": target })),
            )
            .await
        }
    };
    assert!(link(req["id"].clone()).await.is_err());
    let Json(linked) = link(defect["id"].clone()).await.unwrap();
    assert_eq!(linked["defect_id"], defect["id"]);

    // The requirement's coverage: its cases, each with its latest result.
    let Json(coverage) = testing::list_cases(
        State(s.clone()),
        viewer(1),
        Query(serde_json::from_value(json!({"requirement_id": req["id"]})).unwrap()),
    )
    .await
    .unwrap();
    let latest: Vec<(Value, Value)> = coverage["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["title"].clone(), c["latest"]["result"].clone()))
        .collect();
    assert_eq!(
        latest,
        [
            (json!("Pay by card"), json!("passed")),
            (json!("Pay by wallet"), json!("failed"))
        ]
    );
    assert_eq!(coverage["items"][1]["latest"]["defect_id"], defect["id"]);
    assert_eq!(coverage["items"][1]["latest"]["plan_name"], "Regression");

    // Reselecting keeps results; a plan's list shows its progress.
    let Json(plan) = testing::set_cases(
        State(s.clone()),
        admin(1),
        Path(("1".into(), pid)),
        body(json!({"case_ids":[c["id"], a["id"]]})),
    )
    .await
    .unwrap();
    assert_eq!(plan["progress"]["total"], 2);
    assert_eq!(plan["progress"]["passed"], 1);
    assert_eq!(plan["cases"][1]["title"], "Refund");
    let Json(plans) = testing::list_plans(
        State(s.clone()),
        viewer(1),
        Query(serde_json::from_value(json!({"iteration_id": it["id"]})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(plans["items"][0]["progress"]["untested"], 1);

    // Renamed, then deleted: its results no longer count as latest.
    let Json(renamed) = testing::update_plan(
        State(s.clone()),
        admin(1),
        Path(("1".into(), pid)),
        body(json!({"name":"Release check"})),
    )
    .await
    .unwrap();
    assert_eq!(renamed["name"], "Release check");
    testing::remove_plan(State(s.clone()), admin(1), Path(("1".into(), pid)))
        .await
        .unwrap();
    let Json(case) = testing::get_case(State(s.clone()), viewer(1), Path(("1".into(), id_of(&a))))
        .await
        .unwrap();
    assert_eq!(case["latest"], Value::Null);
}

#[tokio::test]
async fn cases_are_drafted_from_acceptance_criteria() {
    let (_dir, s) = setup().await;
    let req = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Export","priority":"high",
            "description":"Users export the list.\n\n## Acceptance criteria\n- CSV has every column\n- PDF fits one page\n\n## Notes\n- later: XLSX"}),
    )
    .await;
    let Json(draft) = testing::draft(State(s.clone()), viewer(1), Path(("1".into(), id_of(&req))))
        .await
        .unwrap();
    let items = draft["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["title"], "CSV has every column");
    assert_eq!(items[0]["steps"][0]["expected"], "CSV has every column");
    assert_eq!(items[0]["module"], "Export");
    assert_eq!(items[0]["priority"], "high");
    assert_eq!(items[0]["requirement_id"], req["id"]);
    // Each draft saves as it is.
    for item in items {
        new_case(&s, item.clone()).await.unwrap();
    }
    // Without a list, one case for the requirement itself.
    let bare = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Dark mode"}),
    )
    .await;
    let Json(one) = testing::draft(
        State(s.clone()),
        viewer(1),
        Path(("1".into(), id_of(&bare))),
    )
    .await
    .unwrap();
    assert_eq!(one["items"][0]["title"], "Dark mode");
    // Only requirements are drafted from.
    let task = create_item(&s, admin(1), json!({"kind":"task","title":"t"})).await;
    assert!(
        testing::draft(
            State(s.clone()),
            viewer(1),
            Path(("1".into(), id_of(&task)))
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn an_agent_writes_the_cases_of_a_requirement() {
    let (dir, s) = setup().await;
    let agent = test_agent(&s, dir.path()).await;
    let req = create_item(
        &s,
        admin(1),
        json!({"kind":"requirement","title":"Search","description":"Acceptance:\n- Finds by title"}),
    )
    .await;
    new_case(
        &s,
        json!({"title":"Empty query","requirement_id":req["id"]}),
    )
    .await
    .unwrap();
    assert!(
        testing::hand_to_agent(
            State(s.clone()),
            viewer(1),
            Path(("1".into(), id_of(&req))),
            body(json!({"agent_id": agent})),
        )
        .await
        .is_err()
    );
    let Json(started) = testing::hand_to_agent(
        State(s.clone()),
        admin(1),
        Path(("1".into(), id_of(&req))),
        body(json!({"agent_id": agent, "note": "Cover mobile too"})),
    )
    .await
    .unwrap();
    let task = &started["item"];
    assert_eq!(task["kind"], "task");
    assert_eq!(task["parent_id"], req["id"]);
    assert_eq!(task["assignee_kind"], "agent");
    let description = task["description"].as_str().unwrap();
    for part in [
        "/test-cases",
        "Finds by title",
        "Empty query",
        "Cover mobile too",
    ] {
        assert!(description.contains(part), "{part}");
    }
    let Json(item) = super::api::get(State(s.clone()), admin(1), Path(("1".into(), id_of(task))))
        .await
        .unwrap();
    assert_eq!(item["status"], "in_progress");
}
