use super::{
    api::{self, ReviewerScope},
    entities::*,
    file_tests::Fixture,
    rounds::testing as page,
};
use crate::{
    accounts::workspace::Scope,
    agents::tests::admin,
    artifact_store::ArtifactStore,
    collaboration::{knowledge, tests::id_of},
    conversations::{
        self,
        worktrees::{
            TEST_DIFF_RESPONSE,
            tests::{registered_tree, reply_and_finish_review},
        },
    },
    entities::{
        ai_chat_members, ai_chat_worktrees as trees, ai_turns, asset_refs, hosts, workspace_roles,
    },
    error::{Json, Path, Query, Result},
    snowflake::Id,
};
use axum::{extract::State, http::StatusCode};
use ferry_protocol::worktree::{FileStatus, Response, ResultDiff, ResultFile, ResultOmission};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, Set,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const PATCH: &str = "@@ -9,3 +9,3 @@\n before\n-old\n+new\n after\n";

fn input<T: DeserializeOwned>(value: Value) -> Json<T> {
    Json(serde_json::from_value(value).unwrap())
}

fn response(head: char, oid: char, files: Vec<ResultFile>, truncated: bool) -> Response {
    Response {
        status: "ok".into(),
        head_oid: Some(head.to_string().repeat(40)),
        result_diff: Some(ResultDiff {
            base_oid: "b".repeat(40),
            result_oid: oid.to_string().repeat(40),
            files,
            truncated,
        }),
        ..Default::default()
    }
}

fn file(path: &str, patch: &str) -> ResultFile {
    ResultFile {
        path: path.into(),
        status: FileStatus::Modified,
        binary: false,
        patch: Some(patch.into()),
        omitted: None,
    }
}

async fn host_connection(f: &Fixture, connection: &str) {
    let mut host = hosts::Entity::find_by_id(1)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap()
        .into_active_model();
    host.connection = Set(connection.into());
    host.update(&f.s.db).await.unwrap();
}

async fn setup() -> (Fixture, trees::Model) {
    let f = Fixture::new().await;
    let tree = registered_tree(&f.s, f.room).await;
    (f, tree)
}

async fn create(
    f: &Fixture,
    tree: &trees::Model,
    scope: Scope,
) -> Result<(StatusCode, Json<Value>)> {
    api::create(
        State(f.s.clone()),
        ReviewerScope(scope),
        input(json!({"subject_kind": "worktree", "subject_id": Id::from(tree.id)})),
    )
    .await
}

async fn open(f: &Fixture, tree: &trees::Model, answer: Response) -> Id {
    let (status, Json(view)) = TEST_DIFF_RESPONSE
        .scope(answer, create(f, tree, admin(1)))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    id_of(&view)
}

async fn view(f: &Fixture, review: Id) -> Value {
    page::view(&f.s, &admin(1), review, None).await.unwrap()
}

async fn read(f: &Fixture, scope: Scope, review: Id, number: i32) -> Result<Value> {
    let workspace = scope.workspace_id;
    api::text(
        State(f.s.clone()),
        ReviewerScope(scope),
        Path((workspace, review, number)),
    )
    .await
    .map(|Json(value)| value)
}

async fn load(f: &Fixture, review: Id) -> Result<(StatusCode, Json<Value>)> {
    api::load_revision(
        State(f.s.clone()),
        ReviewerScope(admin(1)),
        Path((1.into(), review)),
        input(json!({"version": view(f, review).await["version"]})),
    )
    .await
}

async fn comment(f: &Fixture, review: Id, key: &str, anchor: Value, body: &str) -> Result<Value> {
    let current = view(f, review).await;
    api::add_comment(
        State(f.s.clone()), ReviewerScope(admin(1)), Path((1.into(), review)),
        input(json!({
            "client_key": key, "revision_id": current["revisions"].as_array().unwrap().last().unwrap()["id"],
            "anchor": anchor, "body": body,
        })),
    ).await.map(|(_, Json(comment))| comment)
}

fn at(path: &str, side: &str, line: u32) -> Value {
    json!({"path": path, "side": side, "start": line, "end": line})
}

#[tokio::test]
async fn result_review_diff_anchors_snapshots_and_unchanged_commit() {
    let (f, tree) = setup().await;
    let added = ResultFile {
        status: FileStatus::Added,
        ..file("untracked.txt", "@@ -0,0 +1 @@\n+fresh\n")
    };
    let binary = ResultFile {
        binary: true,
        patch: None,
        omitted: Some(ResultOmission::Binary),
        ..file("binary.dat", "")
    };
    let capped = ResultFile {
        patch: None,
        omitted: Some(ResultOmission::ResponseLimit),
        ..file("capped.txt", "")
    };
    let files = vec![file("code.rs", PATCH), added, binary, capped];
    let review = open(&f, &tree, response('b', 'c', files.clone(), true)).await;
    let snapshot = read(&f, admin(1), review, 1).await.unwrap();
    assert_eq!(
        snapshot,
        json!({"base_oid": "b".repeat(40), "result_oid": "c".repeat(40), "files": files, "truncated": true})
    );
    let before = view(&f, review).await;
    assert_eq!(before["source_changed"], Value::Null);
    assert_eq!(before["revisions"][0]["truncated"], true);

    for (path, side, line, quote) in [
        ("code.rs", "old", 10, "old"),
        ("code.rs", "new", 10, "new"),
        ("untracked.txt", "new", 1, "fresh"),
    ] {
        let saved = comment(&f, review, quote, at(path, side, line), "Change this")
            .await
            .unwrap();
        assert_eq!(saved["anchor"]["quote"], quote);
        assert_eq!(saved["anchor"]["side"], side);
    }
    for (path, side, line) in [
        ("code.rs", "new", 8),
        ("untracked.txt", "old", 1),
        ("binary.dat", "new", 1),
        ("capped.txt", "new", 1),
        ("/code.rs", "new", 10),
    ] {
        let error = comment(&f, review, "bad", at(path, side, line), "Change this")
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
    }

    let (status, Json(same)) = TEST_DIFF_RESPONSE
        .scope(response('d', 'c', files, true), load(&f, review))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(same, json!({"unchanged": true}));
    let revisions = result_review_revisions::Entity::find()
        .all(&f.s.db)
        .await
        .unwrap();
    assert_eq!(revisions.len(), 1);
    assert_eq!(
        revisions[0].source_key,
        format!("{}:{}", "b".repeat(40), "c".repeat(40))
    );
}

#[tokio::test]
async fn result_review_diff_relocation_uses_visible_hunks_and_paths() {
    let (f, tree) = setup().await;
    let review = open(
        &f,
        &tree,
        response(
            'b',
            'c',
            vec![
                file("duplicate.rs", PATCH),
                file("renamed.rs", PATCH),
                file("same.rs", PATCH),
            ],
            false,
        ),
    )
    .await;
    for (path, side, line) in [
        ("duplicate.rs", "new", 10),
        ("renamed.rs", "new", 10),
        ("same.rs", "old", 9),
        ("same.rs", "new", 9),
        ("same.rs", "new", 10),
    ] {
        let key = format!("{path}:{side}:{line}");
        comment(&f, review, &key, at(path, side, line), "Change this")
            .await
            .unwrap();
    }
    let duplicate = format!("{PATCH}{}", PATCH.replace("-9,3 +9,3", "-13,3 +13,3"));
    let (status, Json(loaded)) = TEST_DIFF_RESPONSE
        .scope(
            response(
                'b',
                'd',
                vec![
                    file("duplicate.rs", &duplicate),
                    ResultFile {
                        status: FileStatus::Deleted,
                        ..file("renamed.rs", "@@ -9,3 +0,0 @@\n-before\n-old\n-after\n")
                    },
                    ResultFile {
                        status: FileStatus::Added,
                        ..file("new-name.rs", "@@ -0,0 +1,3 @@\n+before\n+new\n+after\n")
                    },
                    file("same.rs", &PATCH.replace("+new", "+replacement")),
                ],
                false,
            ),
            load(&f, review),
        )
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    let mut comments = loaded["comments"].as_array().unwrap().clone();
    comments.sort_by_key(|row| row["number"].as_i64().unwrap());
    for (row, state, reason) in [
        (&comments[0], "lost", json!("repeated")),
        (&comments[1], "lost", json!("removed")),
        (&comments[2], "exact", Value::Null),
        (&comments[3], "lost", json!("neighbors")),
        (&comments[4], "changed", Value::Null),
    ] {
        assert_eq!(row["position_state"], state, "{row}");
        assert_eq!(row["position"]["reason"], reason);
    }
    assert_eq!(comments[4]["position"]["quote"], "replacement");
    let across = json!({"path": "duplicate.rs", "side": "new", "start": 11, "end": 13});
    assert_eq!(
        comment(&f, review, "across", across, "Change this")
            .await
            .unwrap_err()
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn result_review_diff_access_offline_unsupported_host_and_retired_tree() {
    let (f, tree) = setup().await;
    let review = open(
        &f,
        &tree,
        response('b', 'c', vec![file("code.rs", PATCH)], false),
    )
    .await;
    let offline = load(&f, review).await.unwrap_err();
    assert_eq!(offline.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(offline.2.unwrap().key, "resultReview.worktreeHostOffline");
    assert!(read(&f, admin(1), review, 1).await.is_ok());
    host_connection(&f, "ssh").await;
    assert_eq!(
        load(&f, review).await.unwrap_err().2.unwrap().key,
        "conversationExecution.resultDiffUpgrade"
    );
    host_connection(&f, "runner").await;

    ai_chat_members::Entity::insert(
        ai_chat_members::Model {
            id: f.s.next_id().unwrap().into(),
            conversation_id: f.room.into(),
            workspace_id: 1,
            user_id: 2,
        }
        .into_active_model(),
    )
    .exec(&f.s.db)
    .await
    .unwrap();
    let mut other = admin(1);
    other.user.id = 2.into();
    assert!(conversations::find(&f.s.db, &other, f.room).await.is_ok());
    for scope in [other, admin(2)] {
        assert_eq!(
            create(&f, &tree, scope.clone()).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            read(&f, scope, review, 1).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
    }
    for state in ["recycled", "removed"] {
        let mut update = tree.clone().into_active_model();
        update.state = Set(state.into());
        update.update(&f.s.db).await.unwrap();
        assert!(read(&f, admin(1), review, 1).await.is_ok());
        assert_eq!(
            load(&f, review).await.unwrap_err().2.unwrap().key,
            "resultReview.worktreeNotReady"
        );
    }
}

#[tokio::test]
async fn result_review_diff_rechecks_sponsor_permission_on_the_next_request() {
    let (f, tree) = setup().await;
    let answer = response('b', 'c', vec![file("code.rs", PATCH)], false);
    let review = open(&f, &tree, answer.clone()).await;
    let cached = admin(1);
    let current = view(&f, review).await;
    assert!(read(&f, cached.clone(), review, 1).await.is_ok());

    let mut permissions = cached.permissions.clone();
    assert!(permissions.remove("hosts.files"));
    let mut role = workspace_roles::Entity::find_by_id(1)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap()
        .into_active_model();
    role.permissions = Set(serde_json::to_string(&permissions).unwrap());
    role.update(&f.s.db).await.unwrap();
    assert_eq!(
        read(&f, cached.clone(), review, 1).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        page::view(&f.s, &cached, review, current["version"].as_i64())
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        TEST_DIFF_RESPONSE
            .scope(answer, create(&f, &tree, cached.clone()))
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api::load_revision(
            State(f.s.clone()),
            ReviewerScope(cached.clone()),
            Path((1.into(), review)),
            input(json!({"version": current["version"]})),
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api::add_comment(
            State(f.s.clone()),
            ReviewerScope(cached.clone()),
            Path((1.into(), review)),
            input(json!({
                "client_key": "revoked", "revision_id": current["revisions"][0]["id"],
                "anchor": at("code.rs", "new", 10), "body": "Change this",
            })),
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::NOT_FOUND
    );
    let Json(list) = api::list(
        State(f.s.clone()),
        ReviewerScope(cached),
        Query(serde_json::from_value(json!({"conversation_id": f.room})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(list["total"], 0);
    assert_eq!(
        result_review_comments::Entity::find()
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_revisions::Entity::find()
            .count(&f.s.db)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
#[ignore = "requires CONVERSATION_WORKTREES=1"]
async fn result_review_diff_round_redacts_accepts_and_deletes() {
    let (f, tree) = setup().await;
    let root = format!("/state/worktrees/1/{}", tree.id);
    let directory = format!("{root}/sub");
    let patch = PATCH.replace("+new", &format!("+new {directory}/code.rs"));
    let review = open(
        &f,
        &tree,
        response('b', 'c', vec![file("code.rs", &patch)], false),
    )
    .await;
    let stored = comment(
        &f,
        review,
        "first",
        at("code.rs", "new", 10),
        &format!("Edit {directory}/code.rs"),
    )
    .await
    .unwrap();
    let snapshot = read(&f, admin(1), review, 1).await.unwrap();
    let revision = result_review_revisions::Entity::find()
        .filter(result_review_revisions::Column::ReviewId.eq(review))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    let backend = ArtifactStore::for_state(&f.s).await.unwrap();
    let asset = knowledge::store(&f.s, &backend)
        .read(&f.s.db, 1, revision.asset_id)
        .await
        .unwrap();
    let stored_snapshot: Value = serde_json::from_str(&asset).unwrap();
    assert_eq!(snapshot, stored_snapshot);
    for value in [&stored, &stored_snapshot] {
        assert!(!value.to_string().contains(&root), "{value}");
    }
    assert!(
        snapshot["files"][0]["patch"]
            .as_str()
            .unwrap()
            .contains("+new ")
    );
    let comment_id = id_of(&stored);
    let wanted = json!({
        "version": view(&f, review).await["version"], "comment_ids": [comment_id],
        "conversation_id": f.room, "chat_agent_id": "0",
    });
    let preview = page::preview(&f.s, &admin(1), review, wanted.clone())
        .await
        .unwrap();
    assert_eq!(preview["blocked"], json!([]));
    let message = preview["message"].as_str().unwrap();
    assert!(message.contains("code.rs, new side, lines 10"), "{message}");
    assert!(!message.contains(&root), "{message}");
    let mut send = wanted;
    send["request_id"] = json!("diff-round");
    let (status, round) = page::send(&f.s, &admin(1), review, send).await.unwrap();
    assert_eq!(status, StatusCode::CREATED);
    let turn: Id = serde_json::from_value(round["turn_id"].clone()).unwrap();
    let replies = reply_and_finish_review(&f.s, turn, json!({
        "round_id": round["id"], "replies": [{"comment": 1, "outcome": "fixed", "note": format!("Edited {directory}/code.rs")}],
    })).await;
    assert_eq!(replies["saved"], 1);
    assert!(!round.to_string().contains(&root), "{round}");
    assert!(!replies.to_string().contains(&root), "{replies}");
    let prompt = ai_turns::Entity::find_by_id(turn)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap()
        .prompt;
    let item = result_review_round_items::Entity::find()
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    let row = result_review_comments::Entity::find_by_id(comment_id)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.outcome, "fixed");
    assert!(item.reply.contains("Edited") && item.reply.contains("/code.rs"));
    let after_reply = view(&f, review).await;
    assert_ne!(after_reply["comments"][0]["state"], "resolved");
    assert_eq!(after_reply["rounds"][0]["items"][0]["reply"], item.reply);
    for text in [
        prompt,
        item.body,
        item.reply,
        row.body,
        row.anchor_json,
        row.position_json,
        after_reply.to_string(),
    ] {
        assert!(!text.contains(&root), "{text}");
    }
    let (status, Json(new)) = TEST_DIFF_RESPONSE
        .scope(
            response(
                'b',
                'd',
                vec![file("code.rs", &PATCH.replace("+new", "+fixed"))],
                false,
            ),
            load(&f, review),
        )
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(new["revision"]["number"], 2);
    assert_eq!(read(&f, admin(1), review, 1).await.unwrap(), snapshot);
    let Json(resolved) = api::change_comment(
        State(f.s.clone()),
        ReviewerScope(admin(1)),
        Path((1.into(), review, comment_id)),
        input(json!({"version": new["comments"][0]["version"], "state": "resolved"})),
    )
    .await
    .unwrap();
    assert_eq!(resolved["state"], "resolved");
    let current = view(&f, review).await;
    api::decide(
        State(f.s.clone()), ReviewerScope(admin(1)), Path((1.into(), review)),
        input(json!({"version": current["version"], "decision": "accept", "revision_id": new["revision"]["id"]})),
    ).await.unwrap();
    assert_eq!(view(&f, review).await["state"], "accepted");
    assert_eq!(
        asset_refs::Entity::find()
            .filter(asset_refs::Column::OwnerKind.eq("result_review"))
            .count(&f.s.db)
            .await
            .unwrap(),
        2
    );
    let mut retired = trees::Entity::find_by_id(tree.id)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap()
        .into_active_model();
    retired.state = Set("removed".into());
    retired.update(&f.s.db).await.unwrap();
    conversations::remove(State(f.s.clone()), admin(1), Path(("1".into(), f.room)))
        .await
        .unwrap();
    assert_eq!(
        result_reviews::Entity::find().count(&f.s.db).await.unwrap(),
        0
    );
    assert_eq!(
        result_review_revisions::Entity::find()
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_comments::Entity::find()
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_rounds::Entity::find()
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_round_items::Entity::find()
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        asset_refs::Entity::find()
            .filter(asset_refs::Column::OwnerKind.eq("result_review"))
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
}
