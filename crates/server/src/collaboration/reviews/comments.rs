use super::{
    anchor::{self, Anchor, Side, Text},
    detail,
    entities::{
        result_review_comments as comments, result_review_revisions as revisions,
        result_reviews as reviews,
    },
    rounds, service, snapshot,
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
use serde_json::{Value, json};

const MAX_COMMENTS: usize = 200;

#[derive(Deserialize)]
pub(super) struct CreateComment {
    client_key: String,
    revision_id: Id,
    anchor: Option<CommentRange>,
    body: String,
}

#[derive(Deserialize)]
struct CommentRange {
    path: String,
    side: Side,
    start: u32,
    end: u32,
}

impl CommentRange {
    fn cut(&self, kind: &str, text: &str) -> Result<Anchor> {
        if kind == service::WORKTREE {
            if !anchor::relative_path(&self.path) {
                return Err(invalid_anchor());
            }
            let diff = snapshot::parse_diff(text)?;
            let patch =
                anchor::file_patch(&diff, &self.path, self.side).map_err(|_| invalid_anchor())?;
            Text::patch(patch, self.side).cut(&self.path, self.start, self.end)
        } else if self.path.is_empty() && self.side == Side::New {
            Text::markdown(text).cut("", self.start, self.end)
        } else {
            return Err(invalid_anchor());
        }
        .map_err(|_| invalid_anchor())
    }
}

#[derive(Deserialize, Serialize)]
struct OriginalAnchor {
    #[serde(flatten)]
    anchor: Anchor,
    // The comment's current body can be edited independently of the create request.
    body_hash: String,
}

#[derive(Deserialize, Serialize)]
struct ReviewAnchor {
    body_hash: String,
}

pub(super) fn conflict() -> ApiError {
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

/// A comment's text without the space around it.
fn checked(body: &str) -> Result<&str> {
    let body = body.trim();
    if body.is_empty() || body.chars().count() > 2_000 || body.contains('\0') {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("resultReview.commentInvalid"),
        ));
    }
    Ok(body)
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
    if row.client_key != input.client_key || row.anchor_revision_id != i64::from(input.revision_id)
    {
        return Err(conflict());
    }
    let Some(range) = &input.anchor else {
        let saved = serde_json::from_str::<ReviewAnchor>(&row.anchor_json).ok();
        return match saved {
            Some(saved) if row.anchor_kind == "review" && saved.body_hash == body_hash => {
                Ok(Some(row))
            }
            _ => Err(conflict()),
        };
    };
    if row.anchor_kind != "lines" {
        return Err(conflict());
    }
    let original = serde_json::from_str::<OriginalAnchor>(&row.anchor_json)
        .map_err(|_| internal_fault("invalid result review original comment anchor"))?;
    if original.body_hash != body_hash
        || original.anchor.path != range.path
        || original.anchor.side != range.side
        || original.anchor.start != range.start
        || original.anchor.end != range.end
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
    let revision = revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(review.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .order_by_desc(revisions::Column::Number)
        .one(conn)
        .await?
        .filter(|row| row.id == i64::from(requested))
        .ok_or_else(conflict)?;
    service::require_visible(conn, review, &revision).await?;
    Ok(revision)
}

pub(super) async fn create(
    s: &AppState,
    original_scope: &Scope,
    review_id: Id,
    input: CreateComment,
) -> Result<(Value, bool)> {
    let scope = service::current_scope(&s.db, original_scope).await?;
    let (review, _) = service::subject_review(&s.db, &scope, review_id).await?;
    service::writable(&scope, &review.subject_kind)?;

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
        checked(body)?;
        let revision = latest_open_revision(&s.db, &review, input.revision_id).await?;
        let anchor = if let Some(range) = &input.anchor {
            let backend = ArtifactStore::for_state(s).await?;
            let text = snapshot::read_revision(s, &backend, &scope, review_id, &revision).await?;
            Some(range.cut(&review.subject_kind, &text)?)
        } else {
            None
        };
        Some((revision, anchor))
    };

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let (review, _) = service::subject_review(&tx, &scope, review_id).await?;
    service::writable(&scope, &review.subject_kind)?;
    if review.subject_kind == service::CHAT_FILE {
        let newest = service::newest_revision(&tx, &review).await?;
        service::require_visible(&tx, &review, &newest).await?;
    }
    if let Some(row) = replay(&tx, &review, scope.user.id, &input, &body_hash).await? {
        return Ok((detail::visible_comment(&tx, &review, &row).await?, false));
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
    let (anchor_kind, position_state, anchor_json) = match anchor {
        Some(anchor) => (
            "lines",
            "exact",
            serde_json::to_string(&OriginalAnchor { anchor, body_hash }),
        ),
        None => (
            "review",
            "none",
            serde_json::to_string(&ReviewAnchor { body_hash }),
        ),
    };
    let anchor_json = anchor_json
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
        body: crate::conversations::review_delivery::public_comment(
            &tx,
            review.conversation_id,
            body,
        )
        .await?,
        body_by: actor,
        anchor_kind: anchor_kind.into(),
        anchor_revision_id: revision.id,
        anchor_json,
        position_revision_id: revision.id,
        position_state: position_state.into(),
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
    let view = detail::visible_comment(&tx, &review, &row).await?;
    service::touch(&tx, review, actor, now).await?;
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
    Ok((view, true))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChangeComment {
    version: i64,
    body: Option<String>,
    state: Option<String>,
    revision_id: Option<Id>,
    anchor: Option<CommentRange>,
}

/// One change at a time: each has its own actors and conditions.
enum Change {
    Text(String),
    Resolve,
    Reopen(Option<String>),
    Move(Id, CommentRange),
}

impl ChangeComment {
    fn change(self) -> Result<Change> {
        match (
            self.body,
            self.state.as_deref(),
            self.revision_id,
            self.anchor,
        ) {
            (Some(body), None, None, None) => Ok(Change::Text(checked(&body)?.into())),
            (None, Some("resolved"), None, None) => Ok(Change::Resolve),
            (body, Some("open"), None, None) => Ok(Change::Reopen(
                body.map(|body| checked(&body).map(str::to_owned))
                    .transpose()?,
            )),
            (None, None, Some(revision), Some(anchor)) => Ok(Change::Move(revision, anchor)),
            _ => Err(super::super::api::invalid()),
        }
    }
}

async fn find(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    id: Id,
) -> Result<comments::Model> {
    comments::Entity::find_by_id(i64::from(id))
        .filter(comments::Column::WorkspaceId.eq(review.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// Cuts the newly chosen range from the stored snapshot, before the transaction.
async fn chosen(
    s: &AppState,
    scope: &Scope,
    review_id: Id,
    requested: Id,
    range: &CommentRange,
) -> Result<Anchor> {
    let scope = service::current_scope(&s.db, scope).await?;
    let (review, _) = service::subject_review(&s.db, &scope, review_id).await?;
    service::writable(&scope, &review.subject_kind)?;
    let revision = latest_open_revision(&s.db, &review, requested).await?;
    let backend = ArtifactStore::for_state(s).await?;
    let text = snapshot::read_revision(s, &backend, &scope, review_id, &revision).await?;
    range.cut(&review.subject_kind, &text)
}

pub(super) async fn change(
    s: &AppState,
    scope: &Scope,
    review_id: Id,
    id: Id,
    input: ChangeComment,
) -> Result<Value> {
    let version = input.version;
    let change = input.change()?;
    let anchor = match &change {
        Change::Move(revision, range) => Some(chosen(s, scope, review_id, *revision, range).await?),
        _ => None,
    };

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, scope).await?;
    let (review, _) = service::subject_review(&tx, &scope, review_id).await?;
    service::writable(&scope, &review.subject_kind)?;
    let row = find(&tx, &review, id).await?;
    let actor = i64::from(scope.user.id);
    let author = row.created_by == actor;
    if !author && (matches!(change, Change::Text(_)) || review.created_by != actor) {
        return Err(ApiError::forbidden());
    }
    if review.state != "open" || row.version != version {
        return Err(conflict());
    }
    if matches!(change, Change::Resolve | Change::Reopen(_))
        && rounds::holds(&tx, &review, row.id).await?
    {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("resultReview.roundActive"),
        ));
    }

    let now = db::now();
    let state = row.state.clone();
    let (number, comment) = (row.number, row.id);
    let mut changed = row.into_active_model();
    let action = match change {
        Change::Text(body) if state == "open" => {
            changed.body = Set(crate::conversations::review_delivery::public_comment(
                &tx,
                review.conversation_id,
                &body,
            )
            .await?);
            changed.body_by = Set(actor);
            "edit"
        }
        Change::Resolve if matches!(state.as_str(), "open" | "sent" | "replied") => {
            changed.state = Set("resolved".into());
            changed.resolved_at = Set(now);
            changed.resolved_by = Set(actor);
            "resolve"
        }
        Change::Reopen(body) if matches!(state.as_str(), "sent" | "replied" | "resolved") => {
            // An answered comment sent again unchanged would only repeat the question.
            let was_sent = state != "resolved" || rounds::sent(&tx, comment).await?;
            let needs_text = was_sent && state != "sent";
            // The rounds keep every text that was sent; one that never was has no other copy.
            if body.is_some() && !author && !was_sent {
                return Err(ApiError::localized(
                    StatusCode::FORBIDDEN,
                    Message::new("resultReview.authorText"),
                ));
            }
            if needs_text && body.is_none() {
                return Err(ApiError::localized(
                    StatusCode::BAD_REQUEST,
                    Message::new("resultReview.reopenNeedsText"),
                ));
            }
            if let Some(body) = body {
                changed.body = Set(crate::conversations::review_delivery::public_comment(
                    &tx,
                    review.conversation_id,
                    &body,
                )
                .await?);
                changed.body_by = Set(actor);
            }
            changed.state = Set("open".into());
            changed.resolved_at = Set(0);
            changed.resolved_by = Set(0);
            "reopen"
        }
        Change::Move(requested, _) if changed.anchor_kind.as_ref() == "lines" => {
            let revision = latest_open_revision(&tx, &review, requested).await?;
            let anchor = anchor.ok_or_else(conflict)?;
            changed.position_revision_id = Set(revision.id);
            changed.position_state = Set("manual".into());
            changed.position_json = Set(serde_json::to_string(&anchor)
                .map_err(|_| internal_fault("serialize result review comment position"))?);
            "move"
        }
        _ => return Err(conflict()),
    };
    changed.version = Set(version + 1);
    changed.updated_at = Set(now);
    changed.updated_by = Set(actor);
    let row = changed.update(&tx).await?;
    let view = detail::visible_comment(&tx, &review, &row).await?;
    service::touch(&tx, review, actor, now).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "update",
        "result-reviews",
        &review_id,
        json!({ "comment": number, "change": action }),
    )
    .await?;
    tx.commit().await?;
    Ok(view)
}

pub(super) async fn remove(
    s: &AppState,
    scope: &Scope,
    review_id: Id,
    id: Id,
    input: service::Versioned,
) -> Result<()> {
    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, scope).await?;
    let (review, _) = service::subject_review(&tx, &scope, review_id).await?;
    service::writable(&scope, &review.subject_kind)?;
    let row = find(&tx, &review, id).await?;
    let actor = i64::from(scope.user.id);
    if row.created_by != actor {
        return Err(ApiError::forbidden());
    }
    if review.state != "open" || row.version != input.version || rounds::sent(&tx, row.id).await? {
        return Err(conflict());
    }
    comments::Entity::delete_by_id(row.id).exec(&tx).await?;
    service::touch(&tx, review, actor, db::now()).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "delete",
        "result-reviews",
        &review_id,
        json!({ "comment": row.number }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
