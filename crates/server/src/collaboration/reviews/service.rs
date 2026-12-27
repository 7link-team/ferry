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
    conversations::{self, files, worktrees},
    db,
    entities::{
        ai_chat_files as chat_files, ai_chat_worktrees as trees, knowledge_docs as documents,
        work_items,
    },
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
pub(super) const CHAT_FILE: &str = "chat_file";
pub(super) const WORKTREE: &str = "worktree";

pub(super) enum Subject {
    Document(documents::Model),
    File(chat_files::Model),
    Worktree(trees::Model),
}

impl Subject {
    pub(super) fn title(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Document(doc) => doc.title.as_str().into(),
            Self::File(file) => file.name.as_str().into(),
            Self::Worktree(_) => crate::i18n::render(
                crate::i18n::current_locale(),
                &Message::new("resultReview.worktreeTitle"),
            )
            .into(),
        }
    }
}

pub(super) async fn current_scope(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Scope> {
    let mut current = Scope::for_actor_in(conn, scope.workspace_id, scope.user.id).await?;
    current
        .permissions
        .retain(|permission| scope.permissions.contains(permission));
    Ok(current)
}

pub(super) async fn subject_review(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<(reviews::Model, Subject)> {
    let review = reviews::Entity::find_by_id(i64::from(id))
        .filter(reviews::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    let subject = match review.subject_kind.as_str() {
        KNOWLEDGE_DOC => {
            Subject::Document(snapshot::document(conn, scope, review.subject_id.into()).await?)
        }
        CHAT_FILE => {
            room(conn, scope, review.conversation_id.into()).await?;
            Subject::File(
                files::resolve(
                    conn,
                    scope.workspace_id,
                    review.conversation_id.into(),
                    review.subject_id.into(),
                )
                .await?,
            )
        }
        WORKTREE => Subject::Worktree(
            worktrees::review_tree(
                conn,
                scope,
                review.subject_id.into(),
                Some(review.conversation_id),
            )
            .await?,
        ),
        _ => return Err(ApiError::missing()),
    };
    Ok((review, subject))
}

async fn room(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<()> {
    scope
        .require("conversations.read")
        .map_err(|_| ApiError::missing())?;
    conversations::find(conn, scope, id).await?;
    Ok(())
}

pub(super) async fn eligible_file(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<chat_files::Model> {
    let file = chat_files::Entity::find_by_id(id)
        .filter(chat_files::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    room(conn, scope, file.conversation_id.into()).await?;
    let references = files::references(conn, file.conversation_id.into(), id).await?;
    if !file.name.to_ascii_lowercase().ends_with(".md")
        || !references
            .iter()
            .any(|message| message.role == "assistant" && message.turn_id.is_some())
        || references
            .iter()
            .all(|message| message.retracted_at.is_some())
    {
        return Err(ApiError::missing());
    }
    snapshot::file_size(file.size)?;
    Ok(file)
}

pub(super) async fn hidden(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    revision: &revisions::Model,
) -> Result<bool> {
    if review.subject_kind != CHAT_FILE {
        return Ok(false);
    }
    files::withdrawn(
        conn,
        review.conversation_id.into(),
        revision.source_id.into(),
    )
    .await
}

pub(super) async fn require_visible(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    revision: &revisions::Model,
) -> Result<()> {
    if hidden(conn, review, revision).await? {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            Message::new("resultReview.fileWithdrawn"),
        ));
    }
    Ok(())
}

pub(crate) async fn require_round_visible(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    round: &rounds::Model,
) -> Result<()> {
    if review.subject_kind == CHAT_FILE {
        let revision = revision_by_id(conn, review, round.revision_id).await?;
        require_visible(conn, review, &revision).await?;
    }
    if review.subject_kind == WORKTREE {
        let scope =
            Scope::for_actor_in(conn, review.workspace_id.into(), round.created_by.into()).await?;
        worktrees::review_tree(
            conn,
            &scope,
            review.subject_id.into(),
            Some(round.conversation_id),
        )
        .await?;
        writable(&scope, WORKTREE)?;
    }
    Ok(())
}

pub(super) async fn hidden_revisions(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    rows: &[revisions::Model],
) -> Result<std::collections::HashSet<i64>> {
    if review.subject_kind != CHAT_FILE {
        return Ok(Default::default());
    }
    let sources = rows.iter().map(|row| row.source_id).collect();
    let withdrawn = files::withdrawn_among(conn, review.conversation_id.into(), &sources).await?;
    Ok(rows
        .iter()
        .filter(|row| withdrawn.contains(&row.source_id))
        .map(|row| row.id)
        .collect())
}

pub(super) async fn revision_by_id(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    id: i64,
) -> Result<revisions::Model> {
    revisions::Entity::find_by_id(id)
        .filter(revisions::Column::WorkspaceId.eq(review.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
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
    kind: &str,
    subject: Id,
) -> Result<Option<reviews::Model>> {
    Ok(reviews::Entity::find()
        .filter(reviews::Column::WorkspaceId.eq(workspace))
        .filter(reviews::Column::SubjectKind.eq(kind))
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
    if let Some(review) = open_review(&s.db, scope.workspace_id, KNOWLEDGE_DOC, subject).await? {
        return Ok((review, false));
    }
    scope.require("collaboration.update")?;
    let markdown = snapshot::markdown(&doc.body)?;
    let backend = ArtifactStore::for_state(s).await?;
    let asset = snapshot::stage(s, &backend, &scope, &markdown).await?;

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = current_scope(&tx, &scope).await?;
    let current_doc = snapshot::document(&tx, &scope, subject).await?;
    if let Some(review) = open_review(&tx, scope.workspace_id, KNOWLEDGE_DOC, subject).await? {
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
    let review = insert(
        s,
        &tx,
        &scope,
        &backend,
        KNOWLEDGE_DOC,
        subject,
        0,
        work_item_id,
        asset,
        markdown,
    )
    .await?;
    tx.commit().await?;
    Ok((review, true))
}

pub(super) enum FileOpening {
    Found(reviews::Model, bool),
    SameName(Id),
}

enum FileMatch {
    Source(reviews::Model),
    Reply(reviews::Model),
    SameName(Id),
    New,
}

async fn match_file(
    conn: &impl ConnectionTrait,
    file: &chat_files::Model,
    start_new: bool,
) -> Result<FileMatch> {
    let open = reviews::Entity::find()
        .filter(reviews::Column::WorkspaceId.eq(file.workspace_id))
        .filter(reviews::Column::ConversationId.eq(file.conversation_id))
        .filter(reviews::Column::SubjectKind.eq(CHAT_FILE))
        .filter(reviews::Column::LiveSlot.eq(1_i16))
        .order_by_desc(reviews::Column::Id)
        .all(conn)
        .await?;
    let exact = revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(file.workspace_id))
        .filter(revisions::Column::SourceId.eq(file.id))
        .all(conn)
        .await?;
    let references = files::references(conn, file.conversation_id.into(), file.id.into()).await?;
    let reply_turns: std::collections::HashSet<_> = references
        .into_iter()
        .filter(|message| message.role == "assistant" && message.retracted_at.is_none())
        .filter_map(|message| message.turn_id)
        .collect();
    if let Some(review) = open
        .iter()
        .find(|review| exact.iter().any(|revision| revision.review_id == review.id))
    {
        return Ok(FileMatch::Source(review.clone()));
    }
    let mut same_name = None;
    for review in open {
        let subject = files::resolve(
            conn,
            file.workspace_id.into(),
            file.conversation_id.into(),
            review.subject_id.into(),
        )
        .await?;
        if subject.name != file.name {
            continue;
        }
        same_name.get_or_insert(Id::from(review.id));
        if !reply_turns.is_empty() {
            let sent = rounds::Entity::find()
                .filter(rounds::Column::ReviewId.eq(review.id))
                .filter(rounds::Column::ConversationId.eq(file.conversation_id))
                .all(conn)
                .await?;
            for round in sent {
                if super::rounds::reply_turns(conn, &round)
                    .await?
                    .iter()
                    .any(|id| reply_turns.contains(id))
                {
                    return Ok(FileMatch::Reply(review));
                }
            }
        }
    }
    Ok(match same_name {
        Some(id) if !start_new => FileMatch::SameName(id),
        _ => FileMatch::New,
    })
}

/// The review a file belongs to: an open one, or else the newest that has it as a version.
async fn review_of_file(
    conn: &impl ConnectionTrait,
    file: &chat_files::Model,
) -> Result<Option<i64>> {
    if let FileMatch::Source(review) | FileMatch::Reply(review) =
        match_file(conn, file, false).await?
    {
        return Ok(Some(review.id));
    }
    Ok(revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(file.workspace_id))
        .filter(revisions::Column::SourceId.eq(file.id))
        .order_by_desc(revisions::Column::ReviewId)
        .one(conn)
        .await?
        .map(|revision| revision.review_id))
}

pub(super) async fn create_file(
    s: &AppState,
    original_scope: &Scope,
    id: Id,
    work_item_id: Option<Id>,
    start_new: bool,
) -> Result<FileOpening> {
    let scope = current_scope(&s.db, original_scope).await?;
    let file = eligible_file(&s.db, &scope, id).await?;
    let backend = ArtifactStore::for_state(s).await?;
    let markdown = snapshot::file(s, &backend, &file).await?;
    let asset = match match_file(&s.db, &file, start_new).await? {
        FileMatch::New => {
            writable(&scope, CHAT_FILE)?;
            Some(snapshot::stage(s, &backend, &scope, &markdown).await?)
        }
        _ => None,
    };
    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = current_scope(&tx, &scope).await?;
    let current = eligible_file(&tx, &scope, id).await?;
    if current.asset_id != file.asset_id {
        return Err(conflict());
    }
    let result = match match_file(&tx, &current, start_new).await? {
        FileMatch::Source(review) => FileOpening::Found(review, false),
        FileMatch::SameName(id) => FileOpening::SameName(id),
        FileMatch::Reply(review) => {
            let newest = newest_revision(&tx, &review).await?;
            let previous = files::resolve(
                &tx,
                scope.workspace_id,
                file.conversation_id.into(),
                newest.source_id.into(),
            )
            .await?;
            tx.commit().await?;
            // Someone who may only read still gets to the review the file belongs to.
            if writable(&scope, CHAT_FILE).is_ok()
                && (file.created_at, file.id) > (previous.created_at, previous.id)
            {
                super::revisions::load(
                    s,
                    &scope,
                    review.id.into(),
                    &super::revisions::LoadRevision {
                        version: review.version,
                        source_id: Some(id),
                    },
                )
                .await?;
            }
            return Ok(FileOpening::Found(review, false));
        }
        FileMatch::New => {
            writable(&scope, CHAT_FILE)?;
            if work_item_id.is_some() {
                scope.require("collaboration.update")?;
            }
            let item = work_item(&tx, &scope, work_item_id, 0).await?;
            let asset = asset.ok_or_else(conflict)?;
            FileOpening::Found(
                insert(
                    s,
                    &tx,
                    &scope,
                    &backend,
                    CHAT_FILE,
                    id,
                    file.conversation_id,
                    item,
                    asset,
                    markdown,
                )
                .await?,
                true,
            )
        }
    };
    tx.commit().await?;
    Ok(result)
}

pub(super) async fn create_worktree(
    s: &AppState,
    original_scope: &Scope,
    id: Id,
    work_item_id: Option<Id>,
) -> Result<(reviews::Model, bool)> {
    let read = crate::definitions::access::snapshot(&s.db).await?;
    let scope = current_scope(&read, original_scope).await?;
    let tree = worktrees::review_tree(&read, &scope, id, None).await?;
    let existing = open_review(&read, scope.workspace_id, WORKTREE, id).await?;
    read.commit().await?;
    if let Some(review) = existing {
        return Ok((review, false));
    }
    writable(&scope, WORKTREE)?;
    if work_item_id.is_some() {
        scope.require("collaboration.update")?;
    }
    let (tree, diff) = worktrees::review_result_diff(s, &scope, &tree).await?;
    let content = snapshot::diff(&diff)?;
    let backend = ArtifactStore::for_state(s).await?;
    let asset = snapshot::stage(s, &backend, &scope, &content).await?;

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = current_scope(&tx, &scope).await?;
    let current = worktrees::review_tree(&tx, &scope, id, Some(tree.conversation_id)).await?;
    if let Some(review) = open_review(&tx, scope.workspace_id, WORKTREE, id).await? {
        return Ok((review, false));
    }
    writable(&scope, WORKTREE)?;
    worktrees::review_ready(&current)?;
    if current != tree {
        return Err(conflict());
    }
    let item = if scope.require("collaboration.update").is_ok() {
        let suggested = if work_item_id.is_none() {
            super::super::agent::item_of(&tx, tree.workspace_id, tree.conversation_id)
                .await?
                .map_or(0, |item| item.id)
        } else {
            0
        };
        work_item(&tx, &scope, work_item_id, suggested).await?
    } else if work_item_id.is_some() {
        return Err(ApiError::forbidden());
    } else {
        0
    };
    let review = insert(
        s,
        &tx,
        &scope,
        &backend,
        WORKTREE,
        id,
        tree.conversation_id,
        item,
        asset,
        content,
    )
    .await?;
    tx.commit().await?;
    Ok((review, true))
}

async fn insert(
    s: &AppState,
    tx: &DatabaseTransaction,
    scope: &Scope,
    backend: &ArtifactStore,
    kind: &str,
    subject: Id,
    conversation_id: i64,
    work_item_id: i64,
    asset: Id,
    content: snapshot::Content,
) -> Result<reviews::Model> {
    let now = db::now();
    let id = s.next_id()?;
    let revision_id = s.next_id()?;
    let workspace_id = i64::from(scope.workspace_id);
    let actor = i64::from(scope.user.id);
    let review = reviews::Model {
        id: id.into(),
        workspace_id,
        subject_kind: kind.into(),
        subject_id: subject.into(),
        conversation_id,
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
        .exec(tx)
        .await?;
    revisions::Entity::insert(
        revisions::Model {
            id: revision_id.into(),
            workspace_id,
            review_id: review.id,
            number: 1,
            source_id: if kind == CHAT_FILE { subject.into() } else { 0 },
            source_key: content.source_key,
            content_hash: content.hash,
            asset_id: asset.into(),
            truncated: content.truncated,
            created_at: now,
            created_by: actor,
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    snapshot::attach(s, backend, tx, scope.workspace_id, asset, revision_id).await?;
    crate::hosts::activity_in(
        s,
        tx,
        scope,
        "create",
        "result-reviews",
        &id,
        json!({ "revision": 1 }),
    )
    .await?;
    Ok(review)
}

/// Writing needs more than reading, and its absence is reported as "not found" like the rest.
pub(super) fn writable(scope: &Scope, kind: &str) -> Result<()> {
    scope
        .require(if matches!(kind, CHAT_FILE | WORKTREE) {
            "conversations.run"
        } else {
            "collaboration.update"
        })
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
    let file_subject = match (query.subject_kind.as_deref(), query.subject_id) {
        (Some(CHAT_FILE), Some(id)) => Some(eligible_file(conn, scope, id).await?),
        _ => None,
    };
    if let (Some(WORKTREE), Some(id)) = (query.subject_kind.as_deref(), query.subject_id) {
        worktrees::review_tree(conn, scope, id, None).await?;
    }
    if query.subject_kind.as_deref() == Some(KNOWLEDGE_DOC)
        || query.work_item_id.is_some()
        || (file_subject.is_none() && scope.require("conversations.read").is_err())
    {
        scope.require("collaboration.read")?;
    }
    // For the file's card: whether a review can be started, and which one can be read already.
    let file = match &file_subject {
        Some(file) => json!({
            "write": writable(scope, CHAT_FILE).is_ok(),
            "review_id": review_of_file(conn, file).await?.map(Id::from),
        }),
        None => Value::Null,
    };
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let base = reviews::Entity::find().filter(reviews::Column::WorkspaceId.eq(scope.workspace_id));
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
    let access = if scope.require("collaboration.read").is_ok() {
        Some(knowledge::Access::load(conn, scope).await?)
    } else {
        None
    };
    let titles: std::collections::HashMap<i64, String> = documents::Entity::find()
        .filter(documents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(documents::Column::DeletedAt.eq(0))
        .filter(documents::Column::Id.is_in(rows.iter().map(|row| row.subject_id)))
        .all(conn)
        .await?
        .into_iter()
        .map(|doc| (doc.id, doc.title))
        .collect();
    let mut readable = Vec::new();
    for row in &rows {
        match row.subject_kind.as_str() {
            KNOWLEDGE_DOC
                if access
                    .as_ref()
                    .is_some_and(|access| access.reads(row.subject_id)) =>
            {
                if let Some(title) = titles.get(&row.subject_id) {
                    readable.push((row, title.clone()));
                }
            }
            CHAT_FILE | WORKTREE => match subject_review(conn, scope, row.id.into()).await {
                Ok((_, subject)) => readable.push((row, subject.title().into_owned())),
                Err(error) if error.0 == axum::http::StatusCode::NOT_FOUND => {}
                Err(error) => return Err(error),
            },
            _ => {}
        }
    }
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
                "work_item_id": Id::from(if access.is_some() { row.work_item_id } else { 0 }),
                "state": row.state,
                "version": row.version,
                "created_at": row.created_at,
                "created_by": Id::from(row.created_by),
                "updated_at": row.updated_at,
            }))
            .collect::<Vec<_>>(),
        "total": readable.len(), "page": page, "page_size": page_size,
        "file": file,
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
    let (review, _) = subject_review(&tx, &scope, id).await?;
    writable(&scope, &review.subject_kind)?;
    scope
        .require("collaboration.update")
        .map_err(|_| ApiError::missing())?;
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
    let (review, _) = subject_review(&tx, &scope, id).await?;
    writable(&scope, &review.subject_kind)?;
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

pub(crate) async fn forget_conversation(
    tx: &DatabaseTransaction,
    workspace: Id,
    room: Id,
) -> Result<()> {
    let rows = reviews::Entity::find()
        .filter(reviews::Column::WorkspaceId.eq(workspace))
        .filter(reviews::Column::SubjectKind.is_in([CHAT_FILE, WORKTREE]))
        .filter(reviews::Column::ConversationId.eq(room))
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
