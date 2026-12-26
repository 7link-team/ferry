use super::{
    entities::{result_review_revisions as revisions, result_reviews as reviews},
    snapshot,
};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    db,
    entities::{knowledge_docs as documents, work_items},
    error::{ApiError, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
    variables,
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter};
use serde_json::json;

pub(super) const KNOWLEDGE_DOC: &str = "knowledge_doc";

pub(super) async fn current_scope(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Scope> {
    let mut current = Scope::for_actor_in(conn, scope.workspace_id, scope.user.id).await?;
    current
        .permissions
        .retain(|permission| scope.permissions.contains(permission));
    Ok(current)
}

pub(super) async fn document_review(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<(reviews::Model, documents::Model)> {
    let review = reviews::Entity::find_by_id(i64::from(id))
        .filter(reviews::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(reviews::Column::SubjectKind.eq(KNOWLEDGE_DOC))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    let doc = snapshot::document(conn, scope, Id::from(review.subject_id)).await?;
    Ok((review, doc))
}

pub(super) async fn revision(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    number: i32,
) -> Result<revisions::Model> {
    revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(review.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .filter(revisions::Column::Number.eq(number))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

async fn open_review(
    conn: &impl ConnectionTrait,
    workspace: Id,
    subject: Id,
) -> Result<Option<reviews::Model>> {
    Ok(reviews::Entity::find()
        .filter(reviews::Column::WorkspaceId.eq(workspace))
        .filter(reviews::Column::SubjectKind.eq(KNOWLEDGE_DOC))
        .filter(reviews::Column::SubjectId.eq(subject))
        .filter(reviews::Column::LiveSlot.eq(1_i16))
        .one(conn)
        .await?)
}

async fn work_item(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    requested: Option<Id>,
    suggested: i64,
) -> Result<i64> {
    let id = requested.map_or(suggested, i64::from);
    let item = work_items::Entity::find_by_id(id)
        .filter(work_items::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(work_items::Column::DeletedAt.eq(0))
        .one(conn)
        .await?;
    match item {
        Some(item) => Ok(item.id),
        None if requested.is_some() => Err(ApiError::missing()),
        None => Ok(0),
    }
}

pub(super) async fn create(
    s: &AppState,
    original_scope: &Scope,
    subject: Id,
    work_item_id: Option<Id>,
) -> Result<(reviews::Model, bool)> {
    let scope = current_scope(&s.db, original_scope).await?;
    let doc = snapshot::document(&s.db, &scope, subject).await?;
    if let Some(review) = open_review(&s.db, scope.workspace_id, subject).await? {
        return Ok((review, false));
    }
    scope.require("collaboration.update")?;
    let markdown = snapshot::markdown(&doc.body)?;
    let backend = ArtifactStore::for_state(s).await?;
    let asset = snapshot::stage(s, &backend, &scope, &markdown).await?;

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = current_scope(&tx, &scope).await?;
    let current_doc = snapshot::document(&tx, &scope, subject).await?;
    if let Some(review) = open_review(&tx, scope.workspace_id, subject).await? {
        return Ok((review, false));
    }
    scope.require("collaboration.update")?;
    if snapshot::markdown(&current_doc.body)?.hash != markdown.hash {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            Message::new("execution.versionConflict"),
        ));
    }
    let work_item_id = work_item(&tx, &scope, work_item_id, current_doc.source_item_id).await?;
    let now = db::now();
    let id = s.next_id()?;
    let revision_id = s.next_id()?;
    let workspace_id = i64::from(scope.workspace_id);
    let actor = i64::from(scope.user.id);
    let review = reviews::Model {
        id: id.into(),
        workspace_id,
        subject_kind: KNOWLEDGE_DOC.into(),
        subject_id: subject.into(),
        conversation_id: 0,
        work_item_id,
        live_slot: Some(1),
        state: "open".into(),
        accepted_revision_id: 0,
        version: 1,
        created_at: now,
        created_by: actor,
        updated_at: now,
        updated_by: actor,
        accepted_at: 0,
        accepted_by: 0,
    };
    reviews::Entity::insert(review.clone().into_active_model())
        .exec(&tx)
        .await?;
    revisions::Entity::insert(
        revisions::Model {
            id: revision_id.into(),
            workspace_id,
            review_id: review.id,
            number: 1,
            source_id: 0,
            source_key: String::new(),
            content_hash: markdown.hash,
            asset_id: asset.into(),
            truncated: 0,
            created_at: now,
            created_by: actor,
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    snapshot::attach(s, &backend, &tx, scope.workspace_id, asset, revision_id).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "create",
        "result-reviews",
        &id,
        json!({ "revision": 1 }),
    )
    .await?;
    tx.commit().await?;
    Ok((review, true))
}
