use super::{
    api::{self, ReviewerScope},
    entities::*,
    rounds::testing as page,
};
use crate::{
    accounts::workspace::Scope,
    agents::tests::{admin, setup, test_cli_model},
    collaboration::tests::id_of,
    conversations::{self, Configuration, Runtime, files},
    db,
    entities::{
        ai_agents, ai_chat_files, ai_chat_messages as messages, ai_conversations as rooms,
        ai_turns, asset_refs, definition_revisions, workspace_members, workspace_roles,
    },
    error::{Json, Path, Result},
    snowflake::Id,
    state::AppState,
    workflows::agent_files::Collected,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, Set,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::io::Write;

fn input<T: DeserializeOwned>(value: Value) -> Json<T> {
    Json(serde_json::from_value(value).unwrap())
}

fn id(value: &Value) -> Id {
    serde_json::from_value(value.clone()).unwrap()
}

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub(super) s: AppState,
    pub(super) room: Id,
    agent: ai_agents::Model,
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let (dir, s) = setup().await;
        workspace_roles::Entity::insert(workspace_roles::ActiveModel {
            id: Set(1),
            workspace_id: Set(1),
            name: Set("Review test role".into()),
            builtin: Set(0),
            permissions: Set(serde_json::to_string(&admin(1).permissions).unwrap()),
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
        let (_, Json(agent)) = crate::agents::create(
            State(s.clone()),
            admin(1),
            input(json!({
                "name": "Test Agent", "runtime": "claude", "host_id": "1",
                "model_profile_id": test_cli_model(1, "claude").to_string(),
                "owner_id": "1", "state": "enabled", "visibility": "workspace",
                "cwd": dir.path().to_string_lossy(), "permission": "on_request",
            })),
        )
        .await
        .unwrap();
        let agent = ai_agents::Entity::find_by_id(id_of(&agent))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let revision = definition_revisions::Entity::find_by_id(agent.revision_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let mut definition: Value = serde_json::from_str(&revision.definition).unwrap();
        definition["platform_role_id"] = json!("1");
        let mut revision = revision.into_active_model();
        revision.definition = Set(definition.to_string());
        revision.update(&s.db).await.unwrap();
        let mut fixture = Self {
            _dir: dir,
            s,
            room: 0.into(),
            agent,
        };
        fixture.room = fixture.new_room().await;
        fixture
    }

    async fn new_room(&self) -> Id {
        let room = self.s.next_id().unwrap();
        let mut config = Configuration::from_agent(&self.agent).unwrap();
        config.cwd.clear();
        config.pinned_directory = Some(false);
        rooms::Entity::insert(
            rooms::Model {
                id: room.into(),
                workspace_id: 1,
                owner_id: 1,
                agent_id: self.agent.id,
                revision_id: self.agent.revision_id,
                title: "Review room".into(),
                state: "active".into(),
                config: serde_json::to_string(&config).unwrap(),
                binding: "{}".into(),
                native_session_id: String::new(),
                next_sequence: 0,
                version: 1,
                created_at: db::now(),
                updated_at: db::now(),
            }
            .into_active_model(),
        )
        .exec(&self.s.db)
        .await
        .unwrap();
        room
    }

    async fn deliver(
        &self,
        room: Id,
        turn: Option<Id>,
        name: &str,
        bytes: &[u8],
        role: &str,
    ) -> (Id, Id) {
        let turn_id = turn.unwrap_or_else(|| self.s.next_id().unwrap());
        let mut content = tempfile::NamedTempFile::new_in(self._dir.path()).unwrap();
        content.write_all(bytes).unwrap();
        let turn = ai_turns::Model {
            id: turn_id.into(),
            workspace_id: 1,
            conversation_id: room.into(),
            owner_id: 1,
            expires_at: 0,
            version: 1,
            created_at: db::now(),
            updated_at: db::now(),
            state: "completed".into(),
            lease_owner: String::new(),
            client_id: String::new(),
            prompt: String::new(),
            attachments: "[]".into(),
            native_session_id: String::new(),
            candidate_session: String::new(),
            error: String::new(),
            api_token_origin: 0,
            usage: "{}".into(),
            decisions: "{}".into(),
            purpose: String::new(),
            introduction_id: 0,
            introduction_locale: String::new(),
        };
        let attachment = files::produced(
            &self.s,
            &turn,
            &Collected {
                path: name.into(),
                name: name.into(),
                mime: "text/markdown",
                content: content.into_temp_path(),
                size: bytes.len() as u64,
            },
        )
        .await
        .unwrap();
        let file = attachment.file_id.unwrap();
        if let Some(row) = messages::Entity::find()
            .filter(messages::Column::ConversationId.eq(room))
            .filter(messages::Column::TurnId.eq(turn_id))
            .filter(messages::Column::Role.eq(role))
            .one(&self.s.db)
            .await
            .unwrap()
        {
            let message = Id::from(row.id);
            let mut attachments: Vec<conversations::Attachment> =
                serde_json::from_str(&row.attachments).unwrap();
            attachments.push(attachment);
            let mut row = row.into_active_model();
            row.attachments = Set(serde_json::to_string(&attachments).unwrap());
            row.update(&self.s.db).await.unwrap();
            return (file, message);
        }
        let message = self.s.next_id().unwrap();
        messages::Entity::insert(
            messages::Model {
                id: message.into(),
                workspace_id: 1,
                conversation_id: room.into(),
                owner_id: 1,
                created_at: db::now(),
                client_id: message.to_string(),
                prompt: String::new(),
                attachments: serde_json::to_string(&[attachment]).unwrap(),
                targets: "[]".into(),
                role: role.into(),
                agent_id: self.agent.id,
                turn_id: Some(turn_id.into()),
                reply_to: None,
                sender_name: String::new(),
                text_items: None,
                version: 1,
                edited_at: None,
                retracted_at: None,
                mentions: "[]".into(),
            }
            .into_active_model(),
        )
        .exec(&self.s.db)
        .await
        .unwrap();
        (file, message)
    }

    async fn file(&self, name: &str, bytes: &[u8]) -> Id {
        self.deliver(self.room, None, name, bytes, "assistant")
            .await
            .0
    }

    async fn open_as(
        &self,
        scope: Scope,
        file: Id,
        start_new: bool,
    ) -> Result<(StatusCode, Json<Value>)> {
        api::create(
            State(self.s.clone()),
            ReviewerScope(scope),
            input(json!({
                "subject_kind": "chat_file", "subject_id": file, "start_new": start_new,
            })),
        )
        .await
    }

    async fn open(&self, file: Id) -> Id {
        let (status, Json(body)) = self.open_as(admin(1), file, false).await.unwrap();
        assert_eq!(status, StatusCode::CREATED);
        id_of(&body)
    }

    async fn view(&self, review: Id) -> Value {
        page::view(&self.s, &admin(1), review, None).await.unwrap()
    }

    async fn text(&self, review: Id, number: i32) -> Result<Json<Value>> {
        api::text(
            State(self.s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), review, number)),
        )
        .await
    }

    async fn load(&self, review: Id, source: Option<Id>) -> Result<(StatusCode, Json<Value>)> {
        let view = self.view(review).await;
        api::load_revision(
            State(self.s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), review)),
            input(json!({
                "version": view["version"], "source_id": source,
            })),
        )
        .await
    }

    async fn comment(
        &self,
        scope: Scope,
        review: Id,
        key: &str,
        revision: &Value,
    ) -> Result<(StatusCode, Json<Value>)> {
        api::add_comment(
            State(self.s.clone()),
            ReviewerScope(scope),
            Path((1.into(), review)),
            input(json!({
                "client_key": key, "revision_id": revision, "body": "Update the result",
                "anchor": {"path": "", "side": "new", "start": 1, "end": 1},
            })),
        )
        .await
    }

    async fn config(&self, edit: impl FnOnce(&mut Configuration)) {
        let room = rooms::Entity::find_by_id(self.room)
            .one(&self.s.db)
            .await
            .unwrap()
            .unwrap();
        let mut config: Configuration = serde_json::from_str(&room.config).unwrap();
        edit(&mut config);
        let mut room = room.into_active_model();
        room.config = Set(serde_json::to_string(&config).unwrap());
        room.update(&self.s.db).await.unwrap();
    }

    async fn finish(&self, round: &Value) {
        let turn = ai_turns::Entity::find_by_id(id(&round["turn_id"]))
            .one(&self.s.db)
            .await
            .unwrap()
            .unwrap();
        let mut turn = turn.into_active_model();
        turn.state = Set("completed".into());
        turn.update(&self.s.db).await.unwrap();
    }

    async fn target(&self, review: Id, comment: &Value, key: &str) -> Value {
        json!({
            "version": self.view(review).await["version"], "comment_ids": [comment["id"]],
            "conversation_id": self.room, "chat_agent_id": "0", "request_id": key,
        })
    }

    async fn accept(&self, review: Id, view: &Value, revision: &Value) -> Result<Json<Value>> {
        api::decide(
            State(self.s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), review)),
            input(json!({
                "decision": "accept", "version": view["version"], "revision_id": revision,
            })),
        )
        .await
    }
}

#[tokio::test]
async fn result_review_file_checks_eligibility_membership_workspace_and_write_access() {
    let f = Fixture::new().await;
    let file = f.file("Report.MD", b"First\r\nSecond\rThird").await;
    let review = f.open(file).await;
    assert_eq!(
        f.text(review, 1).await.unwrap().0["text"],
        "First\nSecond\nThird"
    );
    assert_eq!(
        f.view(review).await["revisions"][0]["source_id"],
        json!(file)
    );
    let mut other = admin(1);
    other.user.id = 2.into();
    assert_eq!(
        f.open_as(other.clone(), file, false).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        page::view(&f.s, &other, review, None).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.open_as(admin(2), file, false).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        page::view(&f.s, &admin(2), review, None)
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );

    let mut reader = admin(1);
    reader
        .permissions
        .retain(|permission| permission != "conversations.run");
    let view = page::view(&f.s, &reader, review, None).await.unwrap();
    assert_eq!(view["capabilities"]["write"], false);
    assert_eq!(
        f.comment(reader, review, "read-only", &view["revisions"][0]["id"])
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );
    let upload = f
        .deliver(f.room, None, "User.md", b"Uploaded", "user")
        .await
        .0;
    let other_type = f.file("Report.txt", b"plain text").await;
    for ineligible in [upload, other_type] {
        assert_eq!(
            f.open_as(admin(1), ineligible, false).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
    }
    let invalid = f.file("Invalid.md", &[0xff]).await;
    assert_eq!(
        f.open_as(admin(1), invalid, false).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    let too_large = f.file("Large.md", &vec![b'a'; 1024 * 1024 + 1]).await;
    assert_eq!(
        f.open_as(admin(1), too_large, false).await.unwrap_err().0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn result_review_file_conflict_can_open_existing_or_start_new() {
    let f = Fixture::new().await;
    let old = f.file("Notes.md", b"First").await;
    let review = f.open(old).await;
    let new = f.file("Notes.md", b"Second").await;
    let (status, Json(body)) = f.open_as(admin(1), new, false).await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        (body["code"].clone(), id_of(&body)),
        (json!("same_name"), review)
    );
    let (status, Json(second)) = f.open_as(admin(1), new, true).await.unwrap();
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(id_of(&second), review);
    let (status, Json(reopened)) = f.open_as(admin(1), old, true).await.unwrap();
    assert_eq!((status, id_of(&reopened)), (StatusCode::OK, review));
}

#[tokio::test]
async fn result_review_file_candidates_are_scoped_and_an_agent_reply_card_starts_round_two() {
    let f = Fixture::new().await;
    let original = f.file("Notes.md", b"First").await;
    let review = f.open(original).await;
    let initial = f.view(review).await;
    assert_eq!(
        f.load(review, None).await.unwrap().1.0,
        json!({"unchanged": true})
    );
    let other_room = f.new_room().await;
    let foreign = f
        .deliver(other_room, None, "Notes.md", b"Other room", "assistant")
        .await
        .0;
    assert_eq!(
        f.load(review, Some(foreign)).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    let mut foreign_workspace = ai_chat_files::Entity::find_by_id(foreign)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    let outside = f.s.next_id().unwrap();
    foreign_workspace.id = outside.into();
    foreign_workspace.workspace_id = 2;
    ai_chat_files::Entity::insert(foreign_workspace.into_active_model())
        .exec(&f.s.db)
        .await
        .unwrap();
    assert_eq!(
        f.load(review, Some(outside)).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    let wrong_name = f.file("Other.md", b"Other name").await;
    for wrong in [original, wrong_name] {
        assert_eq!(
            f.load(review, Some(wrong)).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
    }

    let (_, Json(comment)) = f
        .comment(admin(1), review, "one", &initial["revisions"][0]["id"])
        .await
        .unwrap();
    let mut target = f.target(review, &comment, "round-one").await;
    let request = target
        .as_object_mut()
        .unwrap()
        .remove("request_id")
        .unwrap();
    let preview = page::preview(&f.s, &admin(1), review, target.clone())
        .await
        .unwrap();
    assert_eq!(preview["blocked"], json!([]));
    let prompt = preview["message"].as_str().unwrap();
    assert!(prompt.contains(&format!("GET /conversations/{}/files/{original}", f.room)));
    assert!(prompt.contains("Notes.md") && prompt.contains("./output/"));
    assert!(!prompt.contains(&*f._dir.path().to_string_lossy()));
    let mut wrong = target.clone();
    wrong["conversation_id"] = json!(other_room);
    assert_eq!(
        page::preview(&f.s, &admin(1), review, wrong)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    f.config(|config| config.pinned_directory = Some(true))
        .await;
    assert!(
        page::preview(&f.s, &admin(1), review, target.clone())
            .await
            .unwrap()["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "fixed_directory")
    );
    let runtime = Configuration::from_agent(&f.agent).unwrap().runtime;
    f.config(|config| {
        config.pinned_directory = Some(false);
        config.runtime = Runtime::Api;
    })
    .await;
    assert!(
        page::preview(&f.s, &admin(1), review, target.clone())
            .await
            .unwrap()["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "file_runtime")
    );
    f.config(|config| config.runtime = runtime).await;
    target["request_id"] = request;
    let (_, round) = page::send(&f.s, &admin(1), review, target.clone())
        .await
        .unwrap();
    assert_eq!(
        page::send(&f.s, &admin(1), review, target).await.unwrap().0,
        StatusCode::OK
    );
    f.finish(&round).await;

    let turn = Some(id(&round["turn_id"]));
    let second = f
        .deliver(f.room, turn, "Notes.md", b"Second", "assistant")
        .await
        .0;
    let third = f
        .deliver(f.room, turn, "Notes.md", b"Third", "assistant")
        .await
        .0;
    let choices = f.load(review, None).await.unwrap().1.0;
    assert_eq!(
        choices["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(id_of)
            .collect::<Vec<_>>(),
        [second, third]
    );
    // Someone who may only read gets to the same review, which stays at its version.
    let mut reader = admin(1);
    reader
        .permissions
        .retain(|permission| permission != "conversations.run");
    let (status, Json(read)) = f.open_as(reader, third, false).await.unwrap();
    assert_eq!((status, id_of(&read)), (StatusCode::OK, review));
    assert_eq!(
        f.view(review).await["revisions"].as_array().unwrap().len(),
        1
    );
    let (status, Json(opened)) = f.open_as(admin(1), third, false).await.unwrap();
    assert_eq!((status, id_of(&opened)), (StatusCode::OK, review));
    let current = f.view(review).await;
    assert_eq!(current["revisions"][1]["source_id"], json!(third));
    let (_, Json(new_comment)) = f
        .comment(admin(1), review, "two", &current["revisions"][1]["id"])
        .await
        .unwrap();
    let (_, round_two) = page::send(
        &f.s,
        &admin(1),
        review,
        f.target(review, &new_comment, "round-two").await,
    )
    .await
    .unwrap();
    assert_eq!(round_two["number"], 2);
    assert_eq!(round_two["revision_id"], current["revisions"][1]["id"]);
    f.finish(&round_two).await;
    let continuation = f.s.next_id().unwrap();
    let mut first = ai_turns::Entity::find_by_id(id(&round_two["turn_id"]))
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap();
    let mut followup = first.clone();
    followup.id = continuation.into();
    followup.client_id = "continued-from-question".into();
    ai_turns::Entity::insert(followup.into_active_model())
        .exec(&f.s.db)
        .await
        .unwrap();
    first.decisions =
        json!({"question": {"tool": "ferry_ask_user", "receipt": {"id": continuation}}})
            .to_string();
    let decisions = first.decisions.clone();
    let mut first = first.into_active_model();
    first.decisions = Set(decisions);
    first.update(&f.s.db).await.unwrap();
    let fourth = f
        .deliver(
            f.room,
            Some(continuation),
            "Notes.md",
            b"Fourth",
            "assistant",
        )
        .await
        .0;
    assert_eq!(f.load(review, None).await.unwrap().0, StatusCode::CREATED);
    assert_eq!(
        f.view(review).await["revisions"][2]["source_id"],
        json!(fourth)
    );
}

#[tokio::test]
async fn result_review_file_withdrawal_redacts_only_the_second_version_while_open() {
    let f = Fixture::new().await;
    let original = f.file("Notes.md", b"Visible first").await;
    let review = f.open(original).await;
    let first = f.view(review).await;
    let (_, Json(first_comment)) = f
        .comment(admin(1), review, "one", &first["revisions"][0]["id"])
        .await
        .unwrap();
    let (_, round_one) = page::send(
        &f.s,
        &admin(1),
        review,
        f.target(review, &first_comment, "round-one").await,
    )
    .await
    .unwrap();
    f.finish(&round_one).await;
    let (file, message) = f
        .deliver(
            f.room,
            Some(id(&round_one["turn_id"])),
            "Notes.md",
            b"Private second",
            "assistant",
        )
        .await;
    assert_eq!(
        f.load(review, Some(file)).await.unwrap().0,
        StatusCode::CREATED
    );
    let second = f.view(review).await;
    let latest = &second["revisions"][1]["id"];
    let (_, Json(comment)) = f.comment(admin(1), review, "two", latest).await.unwrap();
    let send = f.target(review, &comment, "round-two").await;
    let (_, round_two) = page::send(&f.s, &admin(1), review, send.clone())
        .await
        .unwrap();
    f.finish(&round_two).await;
    let open = f.view(review).await;
    assert_eq!(f.text(review, 2).await.unwrap().0["text"], "Private second");
    let mut row = messages::Entity::find_by_id(message)
        .one(&f.s.db)
        .await
        .unwrap()
        .unwrap()
        .into_active_model();
    row.retracted_at = Set(Some(db::now()));
    row.update(&f.s.db).await.unwrap();
    let short = page::view(&f.s, &admin(1), review, open["version"].as_i64())
        .await
        .unwrap();
    assert_eq!(short["unchanged"], true);
    assert_eq!(short["hidden_revisions"], json!([2]));
    let full = f.view(review).await;
    assert_eq!(full["hidden_revisions"], json!([2]));
    assert_eq!(full["comments"][0]["anchor"]["quote"], "Visible first");
    assert!(full["comments"][0]["position"].is_null());
    assert!(full["comments"][1]["anchor"].is_null() && full["comments"][1]["position"].is_null());
    assert_eq!(full["rounds"][0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(full["rounds"][1]["items"], json!([]));
    assert_eq!(f.text(review, 1).await.unwrap().0["text"], "Visible first");
    assert_eq!(
        f.text(review, 2).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.comment(admin(1), review, "three", latest)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.accept(review, &full, latest).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        page::send(&f.s, &admin(1), review, send).await.unwrap().1["items"],
        json!([])
    );
    let fresh = f.target(review, &comment, "round-three").await;
    assert_eq!(
        page::send(&f.s, &admin(1), review, fresh)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn result_review_file_accepts_a_visible_snapshot_and_conversation_delete_erases_file_reviews()
{
    let f = Fixture::new().await;
    let source = f.file("Notes.md", b"Accepted text").await;
    let review = f.open(source).await;
    let first = f.view(review).await;
    let later = f.file("Notes.md", b"Updated text").await;
    assert_eq!(
        f.load(review, Some(later)).await.unwrap().0,
        StatusCode::CREATED
    );
    let latest = f.view(review).await;
    assert_eq!(
        f.accept(review, &latest, &first["revisions"][0]["id"])
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.accept(review, &latest, &latest["revisions"][1]["id"])
            .await
            .unwrap()
            .0["state"],
        "accepted"
    );

    let (_, doc_review, comments) =
        page::review(&f.s, &admin(1), "Knowledge text", &[(1, "Change it")], None).await;
    let doc = f.view(doc_review).await;
    let (_, round) = page::send(
        &f.s,
        &admin(1),
        doc_review,
        json!({
            "version": doc["version"], "comment_ids": comments, "conversation_id": f.room,
            "chat_agent_id": "0", "request_id": "document-round",
        }),
    )
    .await
    .unwrap();
    f.finish(&round).await;
    // Give the file review a round and comment so cascade checks cover all child tables.
    api::decide(
        State(f.s.clone()),
        ReviewerScope(admin(1)),
        Path((1.into(), review)),
        input(json!({
            "decision": "reopen", "version": f.view(review).await["version"],
        })),
    )
    .await
    .unwrap();
    let current = f.view(review).await;
    let (_, Json(comment)) = f
        .comment(admin(1), review, "cleanup", &current["revisions"][1]["id"])
        .await
        .unwrap();
    let (_, round) = page::send(
        &f.s,
        &admin(1),
        review,
        f.target(review, &comment, "cleanup-round").await,
    )
    .await
    .unwrap();
    f.finish(&round).await;
    let revision_ids = current["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(id_of)
        .collect::<Vec<_>>();

    conversations::remove(State(f.s.clone()), admin(1), Path(("1".into(), f.room)))
        .await
        .unwrap();
    assert!(
        result_reviews::Entity::find_by_id(review)
            .one(&f.s.db)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        result_review_revisions::Entity::find()
            .filter(result_review_revisions::Column::ReviewId.eq(review))
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_comments::Entity::find()
            .filter(result_review_comments::Column::ReviewId.eq(review))
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_rounds::Entity::find()
            .filter(result_review_rounds::Column::ReviewId.eq(review))
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        result_review_round_items::Entity::find()
            .filter(result_review_round_items::Column::RoundId.eq(id(&round["id"])))
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        asset_refs::Entity::find()
            .filter(asset_refs::Column::OwnerKind.eq("result_review"))
            .filter(asset_refs::Column::OwnerId.is_in(revision_ids))
            .count(&f.s.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        f.view(doc_review).await["rounds"][0]["conversation_deleted"],
        true
    );
}
