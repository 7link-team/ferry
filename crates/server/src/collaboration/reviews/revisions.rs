use super::{
    anchor::{Anchor, Comparison, Lost, Position, State, Text},
    detail,
    entities::{result_review_comments as comments, result_review_revisions as revisions},
    service, snapshot,
};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    db,
    definitions::access,
    error::{ApiError, Result, internal_fault},
    i18n::Message,
    snowflake::Id,
    state::AppState,
    variables,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REVISIONS: i32 = 100;

pub(super) fn conflict() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        Message::new("execution.versionConflict"),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoadRevision {
    version: i64,
    source_id: Option<Id>,
}

pub(super) async fn load(
    s: &AppState,
    scope: &Scope,
    id: Id,
    input: &LoadRevision,
) -> Result<(StatusCode, Value)> {
    if input.source_id.is_some() {
        return Err(super::super::api::invalid());
    }
    let read = access::snapshot(&s.db).await?;
    let scope = service::current_scope(&read, scope).await?;
    let (review, doc) = service::document_review(&read, &scope, id).await?;
    scope
        .require("collaboration.update")
        .map_err(|_| ApiError::missing())?;
    if review.state != "open" || review.version != input.version {
        return Err(conflict());
    }
    let previous = revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .order_by_desc(revisions::Column::Number)
        .one(&read)
        .await?
        .ok_or_else(|| internal_fault("result review without a revision"))?;
    let rows = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .all(&read)
        .await?;
    read.commit().await?;

    let current = snapshot::markdown(&doc.body)?;
    if previous.content_hash == current.hash {
        return Ok((StatusCode::OK, json!({"unchanged": true})));
    }
    if previous.number >= MAX_REVISIONS {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("resultReview.revisionLimit"),
        ));
    }
    let backend = ArtifactStore::for_state(s).await?;
    let positions = if rows.is_empty() {
        Vec::new()
    } else {
        let old = snapshot::read(
            s,
            &backend,
            &scope,
            Id::from(doc.id),
            Id::from(previous.asset_id),
        )
        .await?;
        let new = current.text.clone();
        tokio::task::spawn_blocking(move || relocate(&old, &new, rows, previous.id))
            .await
            .map_err(|_| internal_fault("result review relocation task failed"))??
    };
    let asset = snapshot::stage(s, &backend, &scope, &current).await?;

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let (review, doc) = service::document_review(&tx, &scope, id).await?;
    scope
        .require("collaboration.update")
        .map_err(|_| ApiError::missing())?;
    if review.state != "open"
        || review.version != input.version
        || snapshot::markdown(&doc.body)?.hash != current.hash
    {
        return Err(conflict());
    }
    let now = db::now();
    let actor = i64::from(scope.user.id);
    let revision_id = s.next_id()?;
    let revision = revisions::Model {
        id: revision_id.into(),
        workspace_id: review.workspace_id,
        review_id: review.id,
        number: previous.number + 1,
        source_id: 0,
        source_key: String::new(),
        content_hash: current.hash,
        asset_id: asset.into(),
        truncated: 0,
        created_at: now,
        created_by: actor,
    };
    revisions::Entity::insert(revision.clone().into_active_model())
        .exec(&tx)
        .await?;
    snapshot::attach(s, &backend, &tx, scope.workspace_id, asset, revision_id).await?;
    let mut relocated = Vec::with_capacity(positions.len());
    for (row, state, payload) in positions {
        let version = row.version + 1;
        let mut update = row.into_active_model();
        update.position_revision_id = Set(revision.id);
        update.position_state = Set(state.into());
        update.position_json = Set(payload);
        update.version = Set(version);
        update.updated_at = Set(now);
        update.updated_by = Set(actor);
        relocated.push(detail::comment(&update.update(&tx).await?)?);
    }
    let mut update = review.into_active_model();
    update.version = Set(input.version + 1);
    update.updated_at = Set(now);
    update.updated_by = Set(actor);
    update.update(&tx).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "update",
        "result-reviews",
        &id,
        json!({"revision": revision.number}),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        json!({"revision": detail::revision(&revision), "comments": relocated}),
    ))
}

fn relocate(
    old: &str,
    new: &str,
    rows: Vec<comments::Model>,
    previous_id: i64,
) -> Result<Vec<(comments::Model, &'static str, String)>> {
    let old = Text::markdown(old);
    let new = Text::markdown(new);
    let comparison = Comparison::new(&old, &new, false);
    rows.into_iter()
        .map(|row| {
            if row.anchor_kind != "lines" || row.position_revision_id != previous_id {
                return Err(internal_fault("invalid result review position revision"));
            }
            let previous = match row.position_state.as_str() {
                "lost" => {
                    #[derive(Deserialize)]
                    struct LostPosition {
                        reason: Lost,
                    }
                    let stored: LostPosition = serde_json::from_str(&row.position_json)
                        .map_err(|_| internal_fault("invalid result review lost position"))?;
                    Position::Lost(stored.reason)
                }
                state => {
                    let state = match state {
                        "exact" => State::Exact,
                        "moved" => State::Moved,
                        "changed" => State::Changed,
                        "manual" => State::Manual,
                        _ => return Err(internal_fault("invalid result review position state")),
                    };
                    let anchor: Anchor = serde_json::from_str(&row.position_json)
                        .map_err(|_| internal_fault("invalid result review line anchor"))?;
                    Position::At(state, anchor.start, anchor.end)
                }
            };
            let (state, payload) = match comparison.place(previous) {
                Position::Lost(reason) => ("lost", json!({"reason": reason})),
                Position::At(state, start, end) => {
                    let anchor = new
                        .cut("", start, end)
                        .map_err(|_| internal_fault("invalid result review relocated range"))?;
                    let state = match state {
                        State::Exact => "exact",
                        State::Moved => "moved",
                        State::Changed => "changed",
                        State::Manual => "manual",
                    };
                    (state, json!(anchor))
                }
            };
            Ok((row, state, payload.to_string()))
        })
        .collect()
}
