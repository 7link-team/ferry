//! Session-only HTTP handlers. The workspace router registers these after the
//! review migration and delivery handlers are ready.
use super::{comments, decisions, detail, revisions, service, snapshot};
use crate::{
    accounts::{auth::Account, workspace::Scope},
    artifact_store::ArtifactStore,
    definitions::access,
    error::{ApiError, Json, Path, Query, Result},
    platform_tools::{DelegatedScope, current_agent},
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{FromRequestParts, State},
    http::{StatusCode, request::Parts},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) struct ReviewerScope(pub(super) Scope);

impl FromRequestParts<AppState> for ReviewerScope {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self> {
        if parts.extensions.get::<DelegatedScope>().is_some() || current_agent().is_some() {
            return Err(ApiError::forbidden());
        }
        let account = Account::from_request_parts(parts, s).await?;
        let scope = Scope::from_request_parts(parts, s).await?;
        if account.user.id != scope.user.id {
            return Err(ApiError::forbidden());
        }
        Ok(Self(scope))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateBody {
    subject_kind: String,
    subject_id: Id,
    work_item_id: Option<Id>,
    #[serde(default)]
    start_new: bool,
}

pub(super) async fn create(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<Value>)> {
    let (review, created) = match body.subject_kind.as_str() {
        service::KNOWLEDGE_DOC if !body.start_new => {
            snapshot::when_free(|| service::create(&s, &scope, body.subject_id, body.work_item_id))
                .await?
        }
        service::WORKTREE if !body.start_new => {
            snapshot::when_free(|| {
                service::create_worktree(&s, &scope, body.subject_id, body.work_item_id)
            })
            .await?
        }
        service::CHAT_FILE => match snapshot::when_free(|| {
            service::create_file(
                &s,
                &scope,
                body.subject_id,
                body.work_item_id,
                body.start_new,
            )
        })
        .await?
        {
            service::FileOpening::Found(review, created) => (review, created),
            service::FileOpening::SameName(id) => {
                return Ok((
                    StatusCode::CONFLICT,
                    Json(json!({
                        "code": "same_name",
                        "id": id,
                        "error": crate::i18n::render(crate::i18n::current_locale(), &crate::i18n::Message::new("resultReview.sameName")),
                    })),
                ));
            }
        },
        _ => return Err(super::super::api::invalid()),
    };
    let id = Id::from(review.id);
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(json!({"id": id})),
    ))
}

#[derive(Deserialize)]
pub(super) struct GetQuery {
    known_version: Option<i64>,
}

pub(super) async fn get(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Query(query): Query<GetQuery>,
) -> Result<Json<Value>> {
    let tx = access::snapshot(&s.db).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let (review, doc) = service::subject_review(&tx, &scope, id).await?;
    let view = detail::detail(&tx, &scope, &review, &doc, query.known_version).await?;
    tx.commit().await?;
    Ok(Json(view))
}

pub(super) async fn text(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id, number)): Path<(Id, Id, i32)>,
) -> Result<Json<Value>> {
    let tx = access::snapshot(&s.db).await?;
    let current = service::current_scope(&tx, &scope).await?;
    let (review, subject) = service::subject_review(&tx, &current, id).await?;
    let revision = service::revision(&tx, &review, number).await?;
    if service::hidden(&tx, &review, &revision).await? {
        return Err(ApiError::missing());
    }
    tx.commit().await?;

    let backend = ArtifactStore::for_state(&s).await?;
    let text = snapshot::read_revision(&s, &backend, &current, id, &revision).await?;
    Ok(Json(if matches!(subject, service::Subject::Worktree(_)) {
        json!(snapshot::parse_diff(&text)?)
    } else {
        json!({ "text": text })
    }))
}

pub(super) async fn load_revision(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<revisions::LoadRevision>,
) -> Result<(StatusCode, Json<Value>)> {
    let (status, value) = snapshot::when_free(|| revisions::load(&s, &scope, id, &body)).await?;
    Ok((status, Json(value)))
}

pub(super) async fn add_comment(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<comments::CreateComment>,
) -> Result<(StatusCode, Json<Value>)> {
    let (comment, created) = comments::create(&s, &scope, id, body).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(comment),
    ))
}

pub(super) async fn change_comment(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id, comment)): Path<(Id, Id, Id)>,
    Json(body): Json<comments::ChangeComment>,
) -> Result<Json<Value>> {
    let row = comments::change(&s, &scope, id, comment, body).await?;
    Ok(Json(row))
}

pub(super) async fn remove_comment(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id, comment)): Path<(Id, Id, Id)>,
    Json(body): Json<service::Versioned>,
) -> Result<StatusCode> {
    comments::remove(&s, &scope, id, comment, body).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn list(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Query(query): Query<service::ListQuery>,
) -> Result<Json<Value>> {
    let tx = access::snapshot(&s.db).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let found = service::list(&tx, &scope, query).await?;
    tx.commit().await?;
    Ok(Json(found))
}

pub(super) async fn link(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<service::Link>,
) -> Result<Json<Value>> {
    Ok(Json(service::link(&s, &scope, id, body).await?))
}

pub(super) async fn remove(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<service::Versioned>,
) -> Result<StatusCode> {
    service::remove(&s, &scope, id, body).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn decide(
    State(s): State<AppState>,
    ReviewerScope(scope): ReviewerScope,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<decisions::Decision>,
) -> Result<Json<Value>> {
    Ok(Json(decisions::decide(&s, &scope, id, body).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::tests::{admin, setup},
        collaboration::{knowledge, tests::id_of},
        entities::workspace_roles,
    };
    use sea_orm::{EntityTrait, Set};

    #[tokio::test]
    async fn result_review_creates_one_readable_immutable_document_snapshot() {
        let (_dir, s) = setup().await;
        workspace_roles::Entity::insert(workspace_roles::ActiveModel {
            id: Set(1),
            workspace_id: Set(1),
            name: Set("Review editor".into()),
            builtin: Set(0),
            permissions: Set(json!(["collaboration.read", "collaboration.update"]).to_string()),
            created_at: Set(0),
            updated_at: Set(0),
            version: Set(1),
        })
        .exec(&s.db)
        .await
        .unwrap();
        let (_, Json(doc)) = knowledge::create(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(json!({"title":"Plan","body":"Old\r\ntext"})).unwrap()),
        )
        .await
        .unwrap();
        let subject = id_of(&doc);
        let open = || {
            create(
                State(s.clone()),
                ReviewerScope(admin(1)),
                Json(CreateBody {
                    subject_kind: service::KNOWLEDGE_DOC.into(),
                    subject_id: subject,
                    work_item_id: None,
                    start_new: false,
                }),
            )
        };
        let (one, two) = tokio::join!(open(), open());
        let (one_status, Json(one)) = one.unwrap();
        let (two_status, Json(two)) = two.unwrap();
        assert!(matches!(
            (one_status, two_status),
            (StatusCode::CREATED, StatusCode::OK) | (StatusCode::OK, StatusCode::CREATED)
        ));
        assert_eq!(one, two);
        let id = id_of(&one);

        knowledge::update(
            State(s.clone()),
            admin(1),
            Path(("1".into(), subject)),
            Json(serde_json::from_value(json!({"body":"New text"})).unwrap()),
        )
        .await
        .unwrap();
        let Json(view) = get(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id)),
            Query(GetQuery {
                known_version: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(view["revisions"].as_array().unwrap().len(), 1);
        assert_eq!(view["source_changed"], true);
        let Json(short) = get(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id)),
            Query(GetQuery {
                known_version: Some(1),
            }),
        )
        .await
        .unwrap();
        assert_eq!(short["unchanged"], true);
        assert!(short.get("revisions").is_none());
        let anchor_revision = view["revisions"][0]["id"].clone();
        let comment = |key: &str, body: &str| {
            add_comment(
                State(s.clone()),
                ReviewerScope(admin(1)),
                Path((1.into(), id)),
                Json(
                    serde_json::from_value(json!({
                        "client_key": key, "revision_id": anchor_revision, "body": body,
                        "anchor": {"path": "", "side": "new", "start": 2, "end": 2}
                    }))
                    .unwrap(),
                ),
            )
        };
        let (status, Json(created)) = comment("same", "Check the text").await.unwrap();
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["anchor"]["quote"], "text");
        let (status, Json(replay)) = comment("same", "Check the text").await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(replay, created);
        let different = comment("same", "Different").await.unwrap_err();
        assert_eq!(different.0, StatusCode::CONFLICT);

        let Json(first) = text(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id, 1)),
        )
        .await
        .unwrap();
        assert_eq!(first["text"], "Old\ntext");
        let (status, Json(next)) = load_revision(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id)),
            Json(serde_json::from_value(json!({"version": 2})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(next["revision"]["number"], 2);
        assert_eq!(next["comments"][0]["position_state"], "lost");
        assert_eq!(
            next["comments"][0]["position_revision_id"],
            next["revision"]["id"]
        );
        assert_eq!(next["comments"][0]["version"], 2);
        assert_eq!(next["comments"][0]["anchor"], created["anchor"]);
        let stale_comment = comment("different", "New draft").await.unwrap_err();
        assert_eq!(stale_comment.0, StatusCode::CONFLICT);
        let stale = load_revision(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id)),
            Json(serde_json::from_value(json!({"version": 1})).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(stale.0, StatusCode::CONFLICT);
        let (status, Json(same)) = load_revision(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id)),
            Json(serde_json::from_value(json!({"version": 3})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(same, json!({"unchanged": true}));
        let Json(second) = text(
            State(s.clone()),
            ReviewerScope(admin(1)),
            Path((1.into(), id, 2)),
        )
        .await
        .unwrap();
        assert_eq!(second["text"], "New text");
        let denied = text(State(s), ReviewerScope(admin(2)), Path((2.into(), id, 1)))
            .await
            .unwrap_err();
        assert_eq!(denied.0, StatusCode::NOT_FOUND);
    }
}
