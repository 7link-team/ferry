use super::{
    anchor::{Anchor, Side, Text},
    entities::{
        result_review_comments as comments, result_review_revisions as revisions,
        result_reviews as reviews,
    },
    service, snapshot,
};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    db,
    error::{ApiError, Result, internal_fault},
    i18n::Message,
    snowflake::Id,
    state::AppState,
    variables,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter,
    QueryOrder, QuerySelect, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_COMMENTS: usize = 200;

#[derive(Deserialize)]
pub(super) struct CreateComment {
    client_key: String,
    revision_id: Id,
    anchor: CommentRange,
    body: String,
}

#[derive(Deserialize)]
struct CommentRange {
    path: String,
    side: Side,
    start: u32,
    end: u32,
}

#[derive(Deserialize, Serialize)]
struct OriginalAnchor {
    #[serde(flatten)]
    anchor: Anchor,
    // The comment's current body can be edited independently of the create request.
    body_hash: String,
}

fn conflict() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        Message::new("execution.versionConflict"),
    )
}

fn invalid_anchor() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("resultReview.anchorInvalid"),
    )
}

async fn replay(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    actor: Id,
    input: &CreateComment,
    body_hash: &str,
) -> Result<Option<comments::Model>> {
    let existing = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(review.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .filter(comments::Column::CreatedBy.eq(actor))
        .filter(comments::Column::ClientKey.eq(&input.client_key))
        .one(conn)
        .await?;
    let Some(row) = existing else {
        return Ok(None);
    };
    if row.client_key != input.client_key
        || row.anchor_revision_id != i64::from(input.revision_id)
        || row.anchor_kind != "lines"
    {
        return Err(conflict());
    }
    let original = serde_json::from_str::<OriginalAnchor>(&row.anchor_json)
        .map_err(|_| internal_fault("invalid result review original comment anchor"))?;
    if original.body_hash != body_hash
        || original.anchor.path != input.anchor.path
        || original.anchor.side != input.anchor.side
        || original.anchor.start != input.anchor.start
        || original.anchor.end != input.anchor.end
    {
        return Err(conflict());
    }
    Ok(Some(row))
}

async fn latest_open_revision(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    requested: Id,
) -> Result<revisions::Model> {
    if review.state != "open" {
        return Err(conflict());
    }
    revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(review.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .order_by_desc(revisions::Column::Number)
        .one(conn)
        .await?
        .filter(|row| row.id == i64::from(requested))
        .ok_or_else(conflict)
}

pub(super) async fn create(
    s: &AppState,
    original_scope: &Scope,
    review_id: Id,
    input: CreateComment,
) -> Result<(comments::Model, bool)> {
    let scope = service::current_scope(&s.db, original_scope).await?;
    let (review, doc) = service::document_review(&s.db, &scope, review_id).await?;
    scope
        .require("collaboration.update")
        .map_err(|_| ApiError::missing())?;

    if input.client_key.is_empty()
        || input.client_key.trim() != input.client_key
        || input.client_key.chars().count() > 36
        || input.client_key.chars().any(char::is_control)
    {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("resultReview.commentInvalid"),
        ));
    }
    let body = input.body.trim();
    let body_hash = snapshot::content_hash(body);
    let prepared = if replay(&s.db, &review, scope.user.id, &input, &body_hash)
        .await?
        .is_some()
    {
        None
    } else {
        if body.is_empty() || body.chars().count() > 2_000 || body.contains('\0') {
            return Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                Message::new("resultReview.commentInvalid"),
            ));
        }
        if !input.anchor.path.is_empty() || input.anchor.side != Side::New {
            return Err(invalid_anchor());
        }
        let revision = latest_open_revision(&s.db, &review, input.revision_id).await?;
        let backend = ArtifactStore::for_state(s).await?;
        let text =
            snapshot::read(s, &backend, &scope, doc.id.into(), revision.asset_id.into()).await?;
        let anchor = Text::markdown(&text)
            .cut("", input.anchor.start, input.anchor.end)
            .map_err(|_| invalid_anchor())?;
        Some((revision, anchor))
    };

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let (review, _) = service::document_review(&tx, &scope, review_id).await?;
    scope
        .require("collaboration.update")
        .map_err(|_| ApiError::missing())?;
    if let Some(row) = replay(&tx, &review, scope.user.id, &input, &body_hash).await? {
        return Ok((row, false));
    }
    let (prepared_revision, anchor) = prepared.ok_or_else(conflict)?;
    let revision = latest_open_revision(&tx, &review, input.revision_id).await?;
    if revision.asset_id != prepared_revision.asset_id {
        return Err(conflict());
    }

    let numbers = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(review.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .select_only()
        .column(comments::Column::Number)
        .order_by_desc(comments::Column::Number)
        .limit(MAX_COMMENTS as u64)
        .into_tuple::<i32>()
        .all(&tx)
        .await?;
    if numbers.len() == MAX_COMMENTS {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("resultReview.commentLimit"),
        ));
    }
    let number = numbers.first().copied().unwrap_or(0) + 1;
    let position_json = serde_json::to_string(&anchor)
        .map_err(|_| internal_fault("serialize result review comment position"))?;
    let anchor_json = serde_json::to_string(&OriginalAnchor { anchor, body_hash })
        .map_err(|_| internal_fault("serialize result review original comment anchor"))?;
    let now = db::now();
    let actor = i64::from(scope.user.id);
    let row = comments::Model {
        id: s.next_id()?.into(),
        workspace_id: review.workspace_id,
        review_id: review.id,
        number,
        client_key: input.client_key,
        state: "open".into(),
        body: body.into(),
        anchor_kind: "lines".into(),
        anchor_revision_id: revision.id,
        anchor_json,
        position_revision_id: revision.id,
        position_state: "exact".into(),
        position_json,
        version: 1,
        created_at: now,
        created_by: actor,
        updated_at: now,
        updated_by: actor,
        resolved_at: 0,
        resolved_by: 0,
    };
    comments::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    let version = review.version + 1;
    let mut changed = review.into_active_model();
    changed.version = Set(version);
    changed.updated_at = Set(now);
    changed.updated_by = Set(actor);
    changed.update(&tx).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "create",
        "result-reviews",
        &review_id,
        json!({ "comment": number, "revision": revision.number }),
    )
    .await?;
    tx.commit().await?;
    Ok((row, true))
}
