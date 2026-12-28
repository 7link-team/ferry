//! Transitions, permissions, races and the work item, called through the handlers.
use super::{
    api::{self, CreateBody, ReviewerScope},
    entities::*,
    service::KNOWLEDGE_DOC,
};
use crate::{
    accounts::workspace::Scope,
    agents::tests::{admin, setup},
    collaboration::{
        api as items, knowledge,
        tests::{create_item, id_of},
    },
    entities::{ai_turns, asset_refs, work_item_events, workspace_members, workspace_roles},
    error::{ApiError, Json, Path, Query, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, Set,
};
use serde_json::{Value, json};

const TEXT: &str = "# Plan\n\nFirst\n\nSecond\n\nThird";

/// User 1 owns workspace 1; user 2 is a second member with the same role.
async fn workspace() -> (tempfile::TempDir, AppState) {
    let (dir, s) = setup().await;
    let permissions = json!([
        "collaboration.read",
        "collaboration.create",
        "collaboration.update",
        "collaboration.delete"
    ]);
    workspace_roles::Entity::insert(workspace_roles::ActiveModel {
        id: Set(1),
        workspace_id: Set(1),
        name: Set("Editor".into()),
        builtin: Set(0),
        permissions: Set(permissions.to_string()),
        created_at: Set(0),
        updated_at: Set(0),
        version: Set(1),
    })
    .exec(&s.db)
    .await
    .unwrap();
    workspace_members::Entity::insert(workspace_members::ActiveModel {
        id: Set(12),
        workspace_id: Set(1),
        user_id: Set(2),
        role_id: Set(1),
        state: Set("active".into()),
        created_at: Set(0),
        updated_at: Set(0),
        version: Set(1),
    })
    .exec(&s.db)
    .await
    .unwrap();
    (dir, s)
}

fn colleague() -> Scope {
    let mut scope = admin(1);
    scope.user.id = 2.into();
    scope
}

struct Fixture {
    s: AppState,
    doc: Id,
    id: Id,
}

impl Fixture {
    async fn new(s: &AppState, item: Option<Id>) -> Self {
        let (_, Json(doc)) = knowledge::create(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(json!({"title": "Plan", "body": TEXT})).unwrap()),
        )
        .await
        .unwrap();
        let doc = id_of(&doc);
        let id = open(s, doc, item).await.unwrap();
        Self {
            s: s.clone(),
            doc,
            id,
        }
    }
    async fn view(&self) -> Value {
        self.read(admin(1)).await.unwrap()
    }
    async fn read(&self, scope: Scope) -> Result<Value> {
        api::get(
            State(self.s.clone()),
            ReviewerScope(scope),
            Path((1.into(), self.id)),
            Query(serde_json::from_value(json!({})).unwrap()),
        )
        .await
        .map(|Json(view)| view)
    }
    async fn comment(&self, scope: Scope, key: &str, line: u32) -> Result<Value> {
        let revision = self.view().await["revisions"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["id"]
            .clone();
        api::add_comment(
            State(self.s.clone()),
            ReviewerScope(scope),
            Path((1.into(), self.id)),
            Json(
                serde_json::from_value(json!({
                    "client_key": key, "revision_id": revision, "body": "Please change",
                    "anchor": {"path": "", "side": "new", "start": line, "end": line}
                }))
                .unwrap(),
            ),
        )
        .await
        .map(|(_, Json(comment))| comment)
    }
    async fn change(&self, scope: Scope, comment: Id, body: Value) -> Result<Value> {
        api::change_comment(
            State(self.s.clone()),
            ReviewerScope(scope),
            Path((1.into(), self.id, comment)),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|Json(comment)| comment)
    }
    async fn delete(&self, scope: Scope, comment: Id, version: i64) -> Result<StatusCode> {
        api::remove_comment(
            State(self.s.clone()),
            ReviewerScope(scope),
            Path((1.into(), self.id, comment)),
            Json(serde_json::from_value(json!({"version": version})).unwrap()),
        )
        .await
    }
    async fn decide(&self, scope: Scope, body: Value) -> Result<Value> {
        api::decide(
            State(self.s.clone()),
            ReviewerScope(scope),
            Path((1.into(), self.id)),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|Json(value)| value)
    }
    /// Accepts the newest version as the page would, with `extra` on top.
    async fn accept(&self, extra: Value) -> Result<Value> {
        let view = self.view().await;
        let newest = view["revisions"].as_array().unwrap().last().unwrap()["id"].clone();
        let mut body =
            json!({"decision": "accept", "version": view["version"], "revision_id": newest});
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        self.decide(admin(1), body).await
    }
    async fn save(&self, text: &str) {
        knowledge::update(
            State(self.s.clone()),
            admin(1),
            Path(("1".into(), self.doc)),
            Json(serde_json::from_value(json!({"body": text})).unwrap()),
        )
        .await
        .unwrap();
    }
    async fn load(&self) -> Result<Value> {
        let version = self.view().await["version"].clone();
        api::load_revision(
            State(self.s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), self.id)),
            Json(serde_json::from_value(json!({"version": version})).unwrap()),
        )
        .await
        .map(|(_, Json(value))| value)
    }
    /// Puts a comment where sending or an Agent's reply leaves it.
    async fn put(&self, comment: Id, state: &str) -> i64 {
        let mut row = result_review_comments::Entity::find_by_id(i64::from(comment))
            .one(&self.s.db)
            .await
            .unwrap()
            .unwrap()
            .into_active_model();
        row.state = Set(state.into());
        row.update(&self.s.db).await.unwrap().version
    }
    /// A round that sent `comment` in a turn that is now in `turn_state`.
    async fn round(&self, comment: Id, turn_state: &str) -> i64 {
        let turn = i64::from(self.s.next_id().unwrap());
        ai_turns::Entity::insert(
            ai_turns::Model {
                id: turn,
                workspace_id: 1,
                conversation_id: 77,
                owner_id: 1,
                expires_at: 0,
                version: 1,
                created_at: 1,
                updated_at: 1,
                state: turn_state.into(),
                lease_owner: String::new(),
                client_id: format!("turn-{turn}"),
                prompt: String::new(),
                attachments: "[]".into(),
                native_session_id: String::new(),
                candidate_session: String::new(),
                error: String::new(),
                api_token_origin: 0,
                usage: "null".into(),
                decisions: "{}".into(),
                purpose: "message".into(),
                introduction_id: 0,
                introduction_locale: String::new(),
            }
            .into_active_model(),
        )
        .exec(&self.s.db)
        .await
        .unwrap();
        let revision = result_review_revisions::Entity::find()
            .filter(result_review_revisions::Column::ReviewId.eq(self.id))
            .one(&self.s.db)
            .await
            .unwrap()
            .unwrap();
        let number = result_review_rounds::Entity::find()
            .count(&self.s.db)
            .await
            .unwrap() as i32
            + 1;
        let round = i64::from(self.s.next_id().unwrap());
        result_review_rounds::Entity::insert(
            result_review_rounds::Model {
                id: round,
                workspace_id: 1,
                review_id: self.id.into(),
                number,
                request_id: format!("request-{round}"),
                revision_id: revision.id,
                conversation_id: 77,
                chat_agent_id: 0,
                agent_id: 5,
                message_id: turn,
                turn_id: turn,
                created_at: 1,
                created_by: 1,
            }
            .into_active_model(),
        )
        .exec(&self.s.db)
        .await
        .unwrap();
        result_review_round_items::Entity::insert(
            result_review_round_items::Model {
                id: self.s.next_id().unwrap().into(),
                workspace_id: 1,
                round_id: round,
                comment_id: comment.into(),
                body: "Please change".into(),
                outcome: String::new(),
                reply: String::new(),
                replied_at: 0,
                replied_by: 0,
            }
            .into_active_model(),
        )
        .exec(&self.s.db)
        .await
        .unwrap();
        turn
    }
    async fn end(&self, turn: i64) {
        ai_turns::Entity::update_many()
            .col_expr(
                ai_turns::Column::State,
                sea_orm::sea_query::Expr::value("completed"),
            )
            .filter(ai_turns::Column::Id.eq(turn))
            .exec(&self.s.db)
            .await
            .unwrap();
    }
}

async fn open(s: &AppState, doc: Id, item: Option<Id>) -> Result<Id> {
    api::create(
        State(s.clone()),
        ReviewerScope(admin(1)),
        Json(
            serde_json::from_value::<CreateBody>(json!({
                "subject_kind": KNOWLEDGE_DOC, "subject_id": doc, "work_item_id": item
            }))
            .unwrap(),
        ),
    )
    .await
    .map(|(_, Json(value))| id_of(&value))
}

async fn find(s: &AppState, query: Value) -> Result<Value> {
    api::list(
        State(s.clone()),
        ReviewerScope(colleague()),
        Query(serde_json::from_value(query).unwrap()),
    )
    .await
    .map(|Json(value)| value)
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T>, status: StatusCode) -> ApiError {
    let error = result.unwrap_err();
    assert_eq!(error.0, status, "{error:?}");
    error
}
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const BAD: StatusCode = StatusCode::BAD_REQUEST;

#[tokio::test]
async fn whole_result_feedback_replays_and_requires_resolution_before_acceptance() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let revision = f.view().await["revisions"][0]["id"].clone();
    let submit = |body: &'static str| {
        api::add_comment(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), f.id)),
            Json(
                serde_json::from_value(json!({
                    "client_key": "overall",
                    "revision_id": revision,
                    "anchor": null,
                    "body": body,
                }))
                .unwrap(),
            ),
        )
    };
    let (status, Json(added)) = submit("  Explain the main tradeoffs.  ").await.unwrap();
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(added["anchor_kind"], "review");
    assert_eq!(added["anchor"], Value::Null);
    assert_eq!(added["body"], "Explain the main tradeoffs.");
    let (status, Json(repeated)) = submit("Explain the main tradeoffs.").await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(repeated["id"], added["id"]);
    refused(submit("Different feedback").await, StatusCode::CONFLICT);
    refused(f.accept(json!({})).await, StatusCode::CONFLICT);
    f.change(
        admin(1),
        serde_json::from_value(added["id"].clone()).unwrap(),
        json!({"version": added["version"], "state": "resolved"}),
    )
    .await
    .unwrap();
    assert_eq!(f.accept(json!({})).await.unwrap()["state"], "accepted");
}

#[tokio::test]
async fn result_review_comment_follows_only_the_allowed_transitions() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let c = id_of(&f.comment(admin(1), "a", 3).await.unwrap());

    // Text is edited only while the comment is waiting to be sent.
    let edited = f
        .change(admin(1), c, json!({"version": 1, "body": "  Shorter  "}))
        .await
        .unwrap();
    assert_eq!(
        (&edited["body"], &edited["version"]),
        (&json!("Shorter"), &json!(2))
    );
    refused(
        f.change(admin(1), c, json!({"version": 1, "body": "Old tab"}))
            .await,
        CONFLICT,
    );
    refused(
        f.change(admin(1), c, json!({"version": 2, "body": " "}))
            .await,
        BAD,
    );
    refused(
        f.change(admin(1), c, json!({"version": 2, "state": "open"}))
            .await,
        CONFLICT,
    );
    for mixed in [
        json!({"version": 2}),
        json!({"version": 2, "state": "sent"}),
        json!({"version": 2, "state": "resolved", "body": "x"}),
        json!({"version": 2, "revision_id": "1"}),
    ] {
        refused(f.change(admin(1), c, mixed).await, BAD);
    }

    // Never sent: it can be resolved, and reopened with the same text.
    let resolved = f
        .change(admin(1), c, json!({"version": 2, "state": "resolved"}))
        .await
        .unwrap();
    assert_eq!(resolved["state"], "resolved");
    refused(
        f.change(admin(1), c, json!({"version": 3, "body": "x"}))
            .await,
        CONFLICT,
    );
    refused(
        f.change(admin(1), c, json!({"version": 3, "state": "resolved"}))
            .await,
        CONFLICT,
    );
    let reopened = f
        .change(admin(1), c, json!({"version": 3, "state": "open"}))
        .await
        .unwrap();
    assert_eq!(
        (&reopened["state"], &reopened["body"]),
        (&json!("open"), &json!("Shorter"))
    );

    // While its round runs, the state is fixed.
    let turn = f.round(c, "running").await;
    let version = f.put(c, "sent").await;
    for state in ["open", "resolved"] {
        refused(
            f.change(admin(1), c, json!({"version": version, "state": state}))
                .await,
            CONFLICT,
        );
    }
    refused(f.delete(admin(1), c, version).await, CONFLICT);
    f.end(turn).await;
    // Sent and never answered: the same text may go out again.
    f.change(admin(1), c, json!({"version": version, "state": "open"}))
        .await
        .unwrap();
    refused(f.delete(admin(1), c, version + 1).await, CONFLICT);

    // Answered: reopening needs a new text, also after resolving.
    let version = f.put(c, "replied").await;
    refused(
        f.change(admin(1), c, json!({"version": version, "state": "open"}))
            .await,
        BAD,
    );
    f.change(
        admin(1),
        c,
        json!({"version": version, "state": "resolved"}),
    )
    .await
    .unwrap();
    refused(
        f.change(
            admin(1),
            c,
            json!({"version": version + 1, "state": "open"}),
        )
        .await,
        BAD,
    );
    let again = f
        .change(
            admin(1),
            c,
            json!({"version": version + 1, "state": "open", "body": "Still missing"}),
        )
        .await
        .unwrap();
    assert_eq!(
        (&again["state"], &again["body"]),
        (&json!("open"), &json!("Still missing"))
    );

    let version = f.put(c, "future").await;
    for body in [
        json!({"state": "open"}),
        json!({"state": "resolved"}),
        json!({"body": "x"}),
    ] {
        let mut body = body;
        body["version"] = json!(version);
        refused(f.change(admin(1), c, body).await, CONFLICT);
    }
}

#[tokio::test]
async fn result_review_limits_changes_to_the_author_and_the_starter() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let theirs = id_of(&f.comment(colleague(), "a", 3).await.unwrap());
    let mine = id_of(&f.comment(admin(1), "b", 5).await.unwrap());
    let forbidden = StatusCode::FORBIDDEN;
    // The starter may resolve and reopen, not rewrite or delete.
    refused(
        f.change(admin(1), theirs, json!({"version": 1, "body": "x"}))
            .await,
        forbidden,
    );
    refused(f.delete(admin(1), theirs, 1).await, forbidden);
    f.change(admin(1), theirs, json!({"version": 1, "state": "resolved"}))
        .await
        .unwrap();
    f.change(colleague(), theirs, json!({"version": 2, "state": "open"}))
        .await
        .unwrap();
    // Until a comment was sent, its author's text exists nowhere else.
    f.change(admin(1), theirs, json!({"version": 3, "state": "resolved"}))
        .await
        .unwrap();
    let own_text = json!({"version": 4, "state": "open", "body": "My words"});
    refused(f.change(admin(1), theirs, own_text).await, forbidden);
    f.change(admin(1), theirs, json!({"version": 4, "state": "open"}))
        .await
        .unwrap();
    // Someone who neither wrote it nor started the review changes nothing.
    refused(
        f.change(
            colleague(),
            mine,
            json!({"version": 1, "state": "resolved"}),
        )
        .await,
        forbidden,
    );
    assert_eq!(
        f.delete(colleague(), theirs, 5).await.unwrap(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(f.view().await["comments"].as_array().unwrap().len(), 1);

    let mut reader = admin(1);
    reader.permissions.retain(|p| p.ends_with(".read"));
    let missing = StatusCode::NOT_FOUND;
    refused(
        f.change(
            reader.clone(),
            mine,
            json!({"version": 1, "state": "resolved"}),
        )
        .await,
        missing,
    );
    refused(
        f.decide(reader.clone(), json!({"decision": "reopen", "version": 1}))
            .await,
        missing,
    );
    assert_eq!(
        f.read(reader).await.unwrap()["capabilities"]["write"],
        false
    );
}

#[tokio::test]
async fn result_review_places_a_comment_again_only_on_the_newest_version() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let c = id_of(&f.comment(admin(1), "a", 3).await.unwrap());
    let place = |revision: Value, version: i64, line: u32| {
        json!({"version": version, "revision_id": revision,
            "anchor": {"path": "", "side": "new", "start": line, "end": line}})
    };
    let first = f.view().await["revisions"][0]["id"].clone();
    f.change(admin(1), c, json!({"version": 1, "state": "resolved"}))
        .await
        .unwrap();
    f.save("Everything is different\n\nNow").await;
    let loaded = f.load().await.unwrap();
    // Resolved comments are relocated too, so an old version number is refused.
    assert_eq!(loaded["comments"][0]["position_state"], "lost");
    let newest = loaded["revision"]["id"].clone();
    refused(
        f.change(admin(1), c, place(newest.clone(), 2, 3)).await,
        CONFLICT,
    );
    refused(f.change(admin(1), c, place(first, 3, 3)).await, CONFLICT);
    refused(
        f.change(admin(1), c, place(newest.clone(), 3, 99)).await,
        BAD,
    );
    let moved = f
        .change(admin(1), c, place(newest.clone(), 3, 3))
        .await
        .unwrap();
    assert_eq!(moved["position_state"], "manual");
    assert_eq!(moved["position"]["quote"], "Now");
    assert_eq!(moved["position_revision_id"], newest);
    assert_eq!(moved["anchor"]["quote"], "First");
    let open = f
        .change(admin(1), c, json!({"version": 4, "state": "open"}))
        .await
        .unwrap();
    assert_eq!(open["position"]["quote"], "Now");
}

#[tokio::test]
async fn result_review_accepts_only_a_finished_review_of_the_current_text() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let c = id_of(&f.comment(admin(1), "a", 3).await.unwrap());
    let key = |error: ApiError| error.1;
    assert!(key(refused(f.accept(json!({})).await, CONFLICT)).contains("Resolve every comment"));
    let turn = f.round(c, "waiting").await;
    f.put(c, "sent").await;
    assert!(key(refused(f.accept(json!({})).await, CONFLICT)).contains("still working"));
    f.end(turn).await;
    let version = f.put(c, "replied").await;
    f.change(
        admin(1),
        c,
        json!({"version": version, "state": "resolved"}),
    )
    .await
    .unwrap();

    // Someone saved the document while it was being read.
    f.save("# Plan\n\nChanged").await;
    let before = f.view().await["version"].clone();
    assert!(key(refused(f.accept(json!({})).await, CONFLICT)).contains("Load the new version"));
    assert_eq!(f.view().await["version"], before);
    let old = f.view().await["revisions"][0]["id"].clone();
    f.load().await.unwrap();
    refused(f.accept(json!({"revision_id": old})).await, CONFLICT);
    refused(f.accept(json!({"version": 1})).await, CONFLICT);
    f.accept(json!({})).await.unwrap();

    let accepted = f.view().await;
    assert_eq!(accepted["state"], "accepted");
    assert_eq!(
        accepted["accepted_revision_id"],
        accepted["revisions"][1]["id"]
    );
    // Nothing changes in an accepted review.
    refused(f.accept(json!({})).await, CONFLICT);
    refused(f.comment(admin(1), "b", 1).await, CONFLICT);
    let version = accepted["comments"][0]["version"].clone();
    refused(
        f.change(
            admin(1),
            c,
            json!({"version": version, "state": "open", "body": "x"}),
        )
        .await,
        CONFLICT,
    );
    refused(f.load().await, CONFLICT);

    // Another review started meanwhile blocks reopening and is named.
    let other = open(&s, f.doc, None).await.unwrap();
    assert_ne!(other, f.id);
    let reopen = json!({"decision": "reopen", "version": accepted["version"]});
    assert!(
        key(refused(f.decide(admin(1), reopen.clone()).await, CONFLICT))
            .contains(&other.to_string())
    );
    let removed = api::remove(
        State(s.clone()),
        ReviewerScope(admin(1)),
        Path((1.into(), other)),
        Json(serde_json::from_value(json!({"version": 1})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(removed, StatusCode::NO_CONTENT);
    f.decide(admin(1), reopen).await.unwrap();
    assert_eq!(f.view().await["state"], "open");
}

#[tokio::test]
async fn result_review_acceptance_and_its_work_item_change_together() {
    let (_dir, s) = workspace().await;
    let item = id_of(&create_item(&s, admin(1), json!({"kind": "task", "title": "Write"})).await);
    let f = Fixture::new(&s, Some(item)).await;
    let status = async || items::find(&s.db, 1.into(), item).await.unwrap().status;
    let events = async |action: &str| {
        work_item_events::Entity::find()
            .filter(work_item_events::Column::WorkItemId.eq(item))
            .filter(work_item_events::Column::Action.eq(action))
            .all(&s.db)
            .await
            .unwrap()
    };
    // Not waiting for review: the whole decision is refused.
    refused(f.accept(json!({"complete_item": true})).await, CONFLICT);
    assert_eq!(f.view().await["state"], "open");
    assert!(events("review_accepted").await.is_empty());

    for to in ["in_progress", "review"] {
        items::transition(
            State(s.clone()),
            admin(1),
            Path(("1".into(), item)),
            Json(serde_json::from_value(json!({"to": to})).unwrap()),
        )
        .await
        .unwrap();
    }
    assert_eq!(f.view().await["capabilities"]["complete_item"], true);
    f.accept(json!({"complete_item": true})).await.unwrap();
    assert_eq!(status().await, "done");
    let recorded = events("review_accepted").await;
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&recorded[0].detail).unwrap(),
        json!({"review_id": f.id, "revision": 1, "rounds": 0, "comments": 0})
    );
    let version = f.view().await["version"].clone();
    f.decide(admin(1), json!({"decision": "reopen", "version": version}))
        .await
        .unwrap();
    assert_eq!(status().await, "done");
    assert_eq!(events("review_reopened").await.len(), 1);
}

#[tokio::test]
async fn result_review_lists_links_and_hides_restricted_documents() {
    let (_dir, s) = workspace().await;
    let item = id_of(&create_item(&s, admin(1), json!({"kind": "task", "title": "Write"})).await);
    let f = Fixture::new(&s, None).await;
    let by_doc = json!({"subject_kind": KNOWLEDGE_DOC, "subject_id": f.doc});
    let found = find(&s, by_doc.clone()).await.unwrap();
    assert_eq!(
        (&found["total"], &found["items"][0]["title"]),
        (&json!(1), &json!("Plan"))
    );
    for bad in [
        json!({}),
        json!({"subject_id": f.doc}),
        json!({"work_item_id": item, "conversation_id": "4"}),
        json!({"work_item_id": "0"}),
    ] {
        refused(find(&s, bad).await, BAD);
    }
    let link = async |version: i64, item: Value| {
        api::link(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), f.id)),
            Json(
                serde_json::from_value(json!({"version": version, "work_item_id": item})).unwrap(),
            ),
        )
        .await
    };
    let by_item = json!({"work_item_id": item});
    assert_eq!(find(&s, by_item.clone()).await.unwrap()["total"], 0);
    refused(link(1, json!("999")).await, StatusCode::NOT_FOUND);
    link(1, json!(item)).await.unwrap();
    refused(link(1, json!("0")).await, CONFLICT);
    assert_eq!(find(&s, by_item.clone()).await.unwrap()["total"], 1);

    // Restricting the document takes the review and its quotes away at once.
    knowledge::update(
        State(s.clone()),
        admin(1),
        Path(("1".into(), f.doc)),
        Json(serde_json::from_value(json!({"access": "members"})).unwrap()),
    )
    .await
    .unwrap();
    refused(f.read(colleague()).await, StatusCode::NOT_FOUND);
    for query in [by_doc, by_item] {
        let found = find(&s, query).await.unwrap();
        assert_eq!((&found["total"], &found["items"]), (&json!(0), &json!([])));
    }
    link(2, json!("0")).await.unwrap();
}

#[tokio::test]
async fn result_review_goes_with_its_document_and_releases_snapshots() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let c = id_of(&f.comment(admin(1), "a", 3).await.unwrap());
    f.round(c, "completed").await;
    f.save("# Plan\n\nSecond version").await;
    f.load().await.unwrap();
    let version = f.view().await["version"].clone();
    let remove = |scope: Scope| {
        api::remove(
            State(s.clone()),
            ReviewerScope(scope),
            Path((1.into(), f.id)),
            Json(serde_json::from_value(json!({"version": version})).unwrap()),
        )
    };
    refused(remove(colleague()).await, StatusCode::FORBIDDEN);
    refused(remove(admin(1)).await, CONFLICT);
    let held = || {
        asset_refs::Entity::find()
            .filter(asset_refs::Column::OwnerKind.eq("result_review"))
            .count(&s.db)
    };
    assert_eq!(held().await.unwrap(), 2);

    let other = Fixture::new(&s, None).await;
    knowledge::remove(State(s.clone()), admin(1), Path(("1".into(), f.doc)))
        .await
        .unwrap();
    assert_eq!(held().await.unwrap(), 1);
    assert_eq!(
        result_reviews::Entity::find().count(&s.db).await.unwrap(),
        1
    );
    assert_eq!(
        result_review_revisions::Entity::find()
            .count(&s.db)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        result_review_comments::Entity::find()
            .count(&s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_rounds::Entity::find()
            .count(&s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_round_items::Entity::find()
            .count(&s.db)
            .await
            .unwrap(),
        0
    );
    refused(f.read(admin(1)).await, StatusCode::NOT_FOUND);
    other.view().await;
}

#[tokio::test]
async fn result_review_concurrent_changes_have_one_winner() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let (one, two) = tokio::join!(f.comment(admin(1), "a", 3), f.comment(colleague(), "a", 5));
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_ne!(one["number"], two["number"]);
    let c = id_of(&one);
    let (a, b) = tokio::join!(
        f.change(admin(1), c, json!({"version": 1, "body": "Tab one"})),
        f.change(admin(1), c, json!({"version": 1, "body": "Tab two"}))
    );
    let (won, lost) = if a.is_ok() { (a, b) } else { (b, a) };
    refused(lost, CONFLICT);
    let kept = f.view().await;
    let kept = kept["comments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == one["id"])
        .unwrap();
    assert_eq!(kept["body"], won.unwrap()["body"]);

    // Two pages load the same new version: one stores it, the other reads again.
    f.save("# Plan\n\nNew text").await;
    let (a, b) = tokio::join!(f.load(), f.load());
    let lost = if a.is_ok() { b } else { a };
    match lost {
        Ok(value) => assert_eq!(value["unchanged"], true),
        Err(error) => assert_eq!(error.2.unwrap().key, "execution.versionConflict"),
    }
    assert_eq!(f.view().await["revisions"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn result_review_shows_who_wrote_a_replaced_text() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let c = id_of(&f.comment(colleague(), "a", 3).await.unwrap());
    assert_eq!(f.view().await["comments"][0]["body_by"], json!(Id::from(2)));
    f.round(c, "completed").await;
    let version = f.put(c, "replied").await;
    let reopen = json!({"version": version, "state": "open", "body": "Shorter, please"});
    f.change(admin(1), c, reopen).await.unwrap();
    let view = f.view().await;
    let comment = &view["comments"][0];
    assert_eq!(comment["body"], "Shorter, please");
    assert_eq!(comment["created_by"], json!(Id::from(2)));
    assert_eq!(comment["body_by"], json!(Id::from(1)));
    assert_eq!(comment["body_by_name"], "Owner 1");
    // The text that was sent stays with its round.
    assert_eq!(view["rounds"][0]["items"][0]["body"], "Please change");
}

#[tokio::test]
async fn result_review_snapshots_are_not_downloaded_from_the_file_catalog() {
    let (_dir, s) = workspace().await;
    let f = Fixture::new(&s, None).await;
    let revision = result_review_revisions::Entity::find()
        .filter(result_review_revisions::Column::ReviewId.eq(f.id))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let download = || {
        crate::platform_monitor::catalog::content(
            State(s.clone()),
            crate::accounts::platform::Admin(crate::accounts::auth::Account {
                user: admin(1).user,
                session_id: 0.into(),
                token_id: None,
                token_workspace: None,
            }),
            Path(revision.asset_id.into()),
            Default::default(),
        )
    };
    refused(download().await, StatusCode::FORBIDDEN);
    // Deleted, but not collected yet.
    knowledge::remove(State(s.clone()), admin(1), Path(("1".into(), f.doc)))
        .await
        .unwrap();
    refused(download().await, StatusCode::FORBIDDEN);
}
