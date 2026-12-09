//! Saved views (personal / shared, default per member) and the
//! plain-language filter endpoint.
use super::tests::{create_item, viewer};
use super::views;
use crate::accounts::workspace::Scope;
use crate::agents::tests::{admin, setup};
use crate::error::{Json, Path, Query};
use crate::snowflake::Id;
use crate::state::AppState;
use axum::extract::State;
use serde_json::{Value, json};
use std::collections::HashMap;

fn as_user(id: i64, permissions: Scope) -> Scope {
    let mut scope = permissions;
    scope.user.id = id.into();
    scope
}

async fn save(s: &AppState, scope: Scope, body: Value) -> crate::error::Result<Value> {
    views::create(
        State(s.clone()),
        scope,
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|(_, Json(v))| v)
}

async fn edit(s: &AppState, scope: Scope, id: &Value, body: Value) -> crate::error::Result<Value> {
    views::update(
        State(s.clone()),
        scope,
        Path((
            "1".into(),
            serde_json::from_value::<Id>(id.clone()).unwrap(),
        )),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(v)| v)
}

async fn names(s: &AppState, scope: Scope) -> (Vec<String>, Value) {
    let Json(v) = views::list(State(s.clone()), scope).await.unwrap();
    (
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_owned())
            .collect(),
        v["default_id"].clone(),
    )
}

#[tokio::test]
async fn personal_and_shared_views_with_a_default_each() {
    let (_dir, s) = setup().await;
    // Anyone who reads may keep personal views; filters are validated and trimmed.
    let mine = save(
        &s,
        viewer(1),
        json!({"name":"  My open bugs ","filters":{"kind":"defect","status":"todo,in_progress","assignee":"me","due":"this_week","q":"","iteration_id":"12"}}),
    )
    .await
    .unwrap();
    assert_eq!(mine["name"], "My open bugs");
    assert_eq!(
        mine["filters"],
        json!({"kind":"defect","status":"todo,in_progress","assignee":"me","due":"this_week","iteration_id":"12"})
    );
    assert_eq!(
        (mine["shared"].as_bool(), mine["editable"].as_bool()),
        (Some(false), Some(true))
    );
    for bad in [
        json!({"name":"","filters":{}}),
        json!({"name":"x".repeat(65),"filters":{}}),
        json!({"name":"a","filters":{"status":"todo,sleeping"}}),
        json!({"name":"a","filters":{"assignee":"robot:1"}}),
        json!({"name":"a","filters":{"due":"yesterday"}}),
        json!({"name":"a","filters":{"color":"red"}}),
    ] {
        assert_eq!(save(&s, viewer(1), bad).await.unwrap_err().0, 400);
    }
    // Sharing needs collaboration.update.
    assert_eq!(
        save(
            &s,
            viewer(1),
            json!({"name":"Team","shared":true,"filters":{}})
        )
        .await
        .unwrap_err()
        .0,
        403
    );
    let team = save(
        &s,
        admin(1),
        json!({"name":"Team urgent","shared":true,"filters":{"priority":"urgent"}}),
    )
    .await
    .unwrap();

    // User 2 sees the shared view, not user 1's personal one.
    let other = as_user(2, viewer(1));
    assert_eq!(names(&s, other.clone()).await.0, ["Team urgent"]);
    assert_eq!(
        names(&s, viewer(1)).await.0,
        ["My open bugs", "Team urgent"]
    );
    // A reader cannot change a shared view, nor see someone's personal one.
    assert_eq!(
        edit(&s, other.clone(), &team["id"], json!({"name":"Mine now"}))
            .await
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        edit(&s, other.clone(), &mine["id"], json!({"name":"x"}))
            .await
            .unwrap_err()
            .0,
        404
    );
    let renamed = edit(
        &s,
        viewer(1),
        &mine["id"],
        json!({"name":"Bugs","filters":{"kind":"defect"}}),
    )
    .await
    .unwrap();
    assert_eq!(
        (renamed["name"].clone(), renamed["filters"].clone()),
        (json!("Bugs"), json!({"kind":"defect"}))
    );
    // Sharing an existing view also needs collaboration.update.
    assert_eq!(
        edit(&s, viewer(1), &mine["id"], json!({"shared":true}))
            .await
            .unwrap_err()
            .0,
        403
    );

    // Each member has their own default, among the views they see.
    let set = |scope: Scope, id: Value| {
        let s = s.clone();
        async move {
            views::set_default(
                State(s),
                scope,
                Json(serde_json::from_value(json!({"view_id": id})).unwrap()),
            )
            .await
        }
    };
    set(other.clone(), team["id"].clone()).await.unwrap();
    assert_eq!(
        set(other.clone(), mine["id"].clone()).await.unwrap_err().0,
        404
    );
    set(viewer(1), mine["id"].clone()).await.unwrap();
    assert_eq!(names(&s, other.clone()).await.1, team["id"]);
    assert_eq!(names(&s, viewer(1)).await.1, mine["id"]);
    set(viewer(1), Value::Null).await.unwrap();
    assert_eq!(names(&s, viewer(1)).await.1, Value::Null);

    // Deleting a shared view needs collaboration.update and clears defaults on it.
    let remove = |scope: Scope, id: &Value| {
        views::remove(
            State(s.clone()),
            scope,
            Path((
                "1".into(),
                serde_json::from_value::<Id>(id.clone()).unwrap(),
            )),
        )
    };
    assert_eq!(remove(other.clone(), &team["id"]).await.unwrap_err().0, 403);
    remove(admin(1), &team["id"]).await.unwrap();
    assert_eq!(names(&s, other.clone()).await, (vec![], Value::Null));
    remove(viewer(1), &mine["id"]).await.unwrap();
    assert!(names(&s, viewer(1)).await.0.is_empty());

    // Another workspace sees nothing.
    assert!(names(&s, admin(2)).await.0.is_empty());
}

#[tokio::test]
async fn reading_views_needs_collaboration_read() {
    let (_dir, s) = setup().await;
    let mut nobody = admin(1);
    nobody.permissions.clear();
    assert_eq!(
        views::list(State(s.clone()), nobody.clone())
            .await
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        views::interpret(
            State(s.clone()),
            nobody,
            Query(serde_json::from_value(json!({"text":"bugs"})).unwrap())
        )
        .await
        .unwrap_err()
        .0,
        403
    );
}

#[tokio::test]
async fn a_sentence_becomes_filters_with_workspace_names() {
    let (_dir, s) = setup().await;
    super::planning::create_iteration(
        State(s.clone()),
        admin(1),
        Json(
            serde_json::from_value(
                json!({"name":"Sprint 3","start_date":"2026-12-01","due_date":"2026-12-14"}),
            )
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let ask = |text: &str| {
        views::interpret(
            State(s.clone()),
            viewer(1),
            Query(serde_json::from_value(json!({ "text": text })).unwrap()),
        )
    };
    let Json(v) = ask("迭代 Sprint 3 里 Owner 1 负责的高优先级任务 登录")
        .await
        .unwrap();
    assert_eq!(v["filters"]["kind"], "task");
    assert_eq!(v["filters"]["priority"], "high");
    assert_eq!(v["filters"]["assignee"], "user:1");
    assert!(
        v["filters"]["iteration_id"]
            .as_str()
            .is_some_and(|id| id != "0")
    );
    assert_eq!(v["remainder"], "登录");
    assert_eq!(v["filters"]["q"], "登录");
    let iteration = v["terms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["field"] == "iteration_id")
        .unwrap();
    assert_eq!(iteration["label"], "Sprint 3");
    let Json(v) = ask("open bugs assigned to me overdue").await.unwrap();
    assert_eq!(
        v["filters"],
        json!({"assignee":"me","due":"overdue","kind":"defect","status":"todo,in_progress,review"})
    );
    let Json(v) = ask("").await.unwrap();
    assert_eq!(v, json!({"filters": {}, "terms": [], "remainder": ""}));
}

#[tokio::test]
async fn the_list_filters_by_named_due_ranges() {
    let (_dir, s) = setup().await;
    let ctx = super::api::Ctx::load(&s.db, 1.into(), &[]).await.unwrap();
    let today = ctx.today.clone();
    let day = |offset: i64| {
        (crate::collaboration::model::parse_date(&today).unwrap() + chrono::Duration::days(offset))
            .format("%Y-%m-%d")
            .to_string()
    };
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"late","due_date":day(-30)}),
    )
    .await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"now","due_date":today}),
    )
    .await;
    create_item(
        &s,
        admin(1),
        json!({"kind":"task","title":"later","due_date":day(30)}),
    )
    .await;
    create_item(&s, admin(1), json!({"kind":"task","title":"none"})).await;
    let titles = |due: &str| {
        let s = s.clone();
        let due = due.to_owned();
        async move {
            let Json(v) = super::api::list(
                State(s),
                admin(1),
                Query(HashMap::from([
                    ("due".to_owned(), due),
                    ("sort".to_owned(), "number".to_owned()),
                ])),
            )
            .await?;
            Ok::<Vec<String>, crate::error::ApiError>(
                v["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["title"].as_str().unwrap().to_owned())
                    .collect(),
            )
        }
    };
    assert_eq!(titles("today").await.unwrap(), ["now"]);
    assert_eq!(titles("overdue").await.unwrap(), ["late"]);
    assert!(
        titles("this_week")
            .await
            .unwrap()
            .contains(&"now".to_owned())
    );
    assert!(
        titles("next_week")
            .await
            .unwrap()
            .iter()
            .all(|t| t != "now")
    );
    assert_eq!(titles("someday").await.unwrap_err().0, 400);
}
