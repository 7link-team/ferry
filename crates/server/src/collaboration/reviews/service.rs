use super::{
    comments::conflict,
    entities::{
        result_review_comments as comments, result_review_revisions as revisions,
        result_review_round_items as round_items, result_review_rounds as rounds,
        result_reviews as reviews,
    },
    snapshot,
};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    collaboration::knowledge,
    db,
    entities::{knowledge_docs as documents, work_items},
    error::{ApiError, Result, internal_fault},
    i18n::Message,
    snowflake::Id,
    state::AppState,
    variables,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait,
    IntoActiveModel, PaginatorTrait, QueryFilter, QueryOrder, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const KNOWLEDGE_DOC: &str = "knowledge_doc";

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

pub(super) async fn open_review(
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

/// Writing needs more than reading, and its absence is reported as "not found" like the rest.
pub(super) fn writable(scope: &Scope) -> Result<()> {
    scope
        .require("collaboration.update")
        .map_err(|_| ApiError::missing())
}

pub(super) async fn newest_revision(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
) -> Result<revisions::Model> {
    revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(review.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .order_by_desc(revisions::Column::Number)
        .one(conn)
        .await?
        .ok_or_else(|| internal_fault("result review without a revision"))
}

/// The linked work item, unless it was deleted since.
pub(super) async fn linked_item(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
) -> Result<Option<work_items::Model>> {
    if review.work_item_id == 0 {
        return Ok(None);
    }
    Ok(work_items::Entity::find_by_id(review.work_item_id)
        .filter(work_items::Column::WorkspaceId.eq(review.workspace_id))
        .filter(work_items::Column::DeletedAt.eq(0))
        .one(conn)
        .await?)
}

/// Every write to a review or its comments raises the review version once.
pub(super) async fn touch(
    tx: &DatabaseTransaction,
    review: reviews::Model,
    actor: i64,
    now: i64,
) -> Result<()> {
    let version = review.version + 1;
    let mut changed = review.into_active_model();
    changed.version = Set(version);
    changed.updated_at = Set(now);
    changed.updated_by = Set(actor);
    changed.update(tx).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    subject_kind: Option<String>,
    subject_id: Option<Id>,
    work_item_id: Option<Id>,
    conversation_id: Option<Id>,
    page: Option<u64>,
    page_size: Option<u64>,
}

/// The reviews of one object, work item or conversation that the caller may read, newest first.
pub(super) async fn list(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    query: ListQuery,
) -> Result<Value> {
    scope.require("collaboration.read")?;
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let base = reviews::Entity::find()
        .filter(reviews::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(reviews::Column::SubjectKind.eq(KNOWLEDGE_DOC));
    let base = match (
        query.subject_kind,
        query.subject_id,
        query.work_item_id,
        query.conversation_id,
    ) {
        (Some(kind), Some(id), None, None) => base
            .filter(reviews::Column::SubjectKind.eq(kind))
            .filter(reviews::Column::SubjectId.eq(id)),
        (None, None, Some(id), None) if i64::from(id) > 0 => {
            base.filter(reviews::Column::WorkItemId.eq(id))
        }
        (None, None, None, Some(id)) if i64::from(id) > 0 => {
            base.filter(reviews::Column::ConversationId.eq(id))
        }
        _ => return Err(super::super::api::invalid()),
    };
    let rows = base.order_by_desc(reviews::Column::Id).all(conn).await?;
    // Restricted documents are filtered before counting, so the total reveals nothing.
    let access = knowledge::Access::load(conn, scope).await?;
    let titles: std::collections::HashMap<i64, String> = documents::Entity::find()
        .filter(documents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(documents::Column::DeletedAt.eq(0))
        .filter(documents::Column::Id.is_in(rows.iter().map(|row| row.subject_id)))
        .all(conn)
        .await?
        .into_iter()
        .map(|doc| (doc.id, doc.title))
        .collect();
    let readable: Vec<_> = rows
        .iter()
        .filter(|row| access.reads(row.subject_id))
        .filter_map(|row| Some((row, titles.get(&row.subject_id)?)))
        .collect();
    Ok(json!({
        "items": readable
            .iter()
            .skip(usize::try_from((page - 1).saturating_mul(page_size)).unwrap_or(usize::MAX))
            .take(page_size as usize)
            .map(|(row, title)| json!({
                "id": Id::from(row.id),
                "subject_kind": row.subject_kind,
                "subject_id": Id::from(row.subject_id),
                "title": title,
                "conversation_id": Id::from(row.conversation_id),
                "work_item_id": Id::from(row.work_item_id),
                "state": row.state,
                "version": row.version,
                "created_at": row.created_at,
                "created_by": Id::from(row.created_by),
                "updated_at": row.updated_at,
            }))
            .collect::<Vec<_>>(),
        "total": readable.len(), "page": page, "page_size": page_size,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    version: i64,
    /// 0 removes the link.
    work_item_id: Id,
}

pub(super) async fn link(s: &AppState, scope: &Scope, id: Id, input: Link) -> Result<Value> {
    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = current_scope(&tx, scope).await?;
    let (review, _) = document_review(&tx, &scope, id).await?;
    writable(&scope)?;
    if review.state != "open" || review.version != input.version {
        return Err(conflict());
    }
    let requested = (i64::from(input.work_item_id) != 0).then_some(input.work_item_id);
    let item = work_item(&tx, &scope, requested, 0).await?;
    let actor = i64::from(scope.user.id);
    let mut changed = review.into_active_model();
    changed.work_item_id = Set(item);
    changed.version = Set(input.version + 1);
    changed.updated_at = Set(db::now());
    changed.updated_by = Set(actor);
    changed.update(&tx).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "update",
        "result-reviews",
        &id,
        json!({ "work_item_id": Id::from(item) }),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"id": id, "work_item_id": Id::from(item), "version": input.version + 1}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Versioned {
    pub(super) version: i64,
}

/// The person who started a review may delete it until something was sent.
pub(super) async fn remove(s: &AppState, scope: &Scope, id: Id, input: Versioned) -> Result<()> {
    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = current_scope(&tx, scope).await?;
    let (review, _) = document_review(&tx, &scope, id).await?;
    writable(&scope)?;
    if review.created_by != i64::from(scope.user.id) {
        return Err(ApiError::forbidden());
    }
    let sent = rounds::Entity::find()
        .filter(rounds::Column::WorkspaceId.eq(review.workspace_id))
        .filter(rounds::Column::ReviewId.eq(review.id))
        .count(&tx)
        .await?;
    if review.version != input.version || sent > 0 {
        return Err(conflict());
    }
    erase(&tx, &review).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "delete",
        "result-reviews",
        &id,
        json!({ "version": input.version }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Deletes the reviews of an object with it, in the caller's transaction.
pub(crate) async fn forget(
    tx: &DatabaseTransaction,
    workspace: i64,
    kind: &str,
    subject: i64,
) -> Result<()> {
    let rows = reviews::Entity::find()
        .filter(reviews::Column::WorkspaceId.eq(workspace))
        .filter(reviews::Column::SubjectKind.eq(kind))
        .filter(reviews::Column::SubjectId.eq(subject))
        .all(tx)
        .await?;
    for review in rows {
        erase(tx, &review).await?;
    }
    Ok(())
}

async fn erase(tx: &DatabaseTransaction, review: &reviews::Model) -> Result<()> {
    let snapshots = revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(review.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .all(tx)
        .await?;
    for revision in &snapshots {
        crate::content_assets::detach_reference(
            tx,
            review.workspace_id,
            revision.asset_id,
            "result_review",
            revision.id,
        )
        .await?;
    }
    let sent: Vec<i64> = rounds::Entity::find()
        .filter(rounds::Column::WorkspaceId.eq(review.workspace_id))
        .filter(rounds::Column::ReviewId.eq(review.id))
        .all(tx)
        .await?
        .into_iter()
        .map(|round| round.id)
        .collect();
    round_items::Entity::delete_many()
        .filter(round_items::Column::WorkspaceId.eq(review.workspace_id))
        .filter(round_items::Column::RoundId.is_in(sent))
        .exec(tx)
        .await?;
    rounds::Entity::delete_many()
        .filter(rounds::Column::ReviewId.eq(review.id))
        .exec(tx)
        .await?;
    comments::Entity::delete_many()
        .filter(comments::Column::ReviewId.eq(review.id))
        .exec(tx)
        .await?;
    revisions::Entity::delete_many()
        .filter(revisions::Column::ReviewId.eq(review.id))
        .exec(tx)
        .await?;
    reviews::Entity::delete_by_id(review.id).exec(tx).await?;
    Ok(())
}
