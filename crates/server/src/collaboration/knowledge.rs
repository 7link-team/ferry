//! The knowledge base and collaboration files.
//!
//! Documents are Markdown kept in a folder tree. Work item descriptions and
//! documents point at each other with `doc:{id}` links and embed uploaded
//! files by their URL, so people and Agents read the same text: Agents list,
//! search and read documents through these routes as platform tools.
use super::api::invalid;
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    content_assets::{DEFAULT_QUOTA, Store},
    db,
    entities::{
        collab_files as files, knowledge_doc_versions as versions, knowledge_docs as docs, users,
        work_items as items,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{Multipart, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Set, sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};

const KINDS: [&str; 2] = ["folder", "doc"];
const MAX_BODY: usize = 200_000;
const MAX_DEPTH: usize = 6;
const SEARCH_LIMIT: usize = 50;
/// Matches considered before ranking; titles that match come first.
const SEARCH_SCAN: u64 = 200;
/// Earlier versions kept per document.
const MAX_VERSIONS: usize = 50;
/// An upload no description or document has used for a day is removed.
const UNUSED_FILE_MS: i64 = 24 * 60 * 60 * 1000;

fn doc_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.doc_invalid"),
    )
}

fn live(workspace: Id) -> sea_orm::Select<docs::Entity> {
    docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(workspace))
        .filter(docs::Column::DeletedAt.eq(0))
}

async fn find(conn: &impl ConnectionTrait, workspace: Id, id: Id) -> Result<docs::Model> {
    live(workspace)
        .filter(docs::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

fn members_of(d: &docs::Model) -> Vec<i64> {
    serde_json::from_str(&d.members).unwrap_or_default()
}

fn summary(d: &docs::Model) -> Value {
    json!({
        "id": Id::from(d.id), "parent_id": Id::from(d.parent_id), "kind": d.kind,
        "title": d.title, "updated_at": d.updated_at, "updated_by": Id::from(d.updated_by),
        "access": if d.access.is_empty() { "workspace" } else { d.access.as_str() },
        "members": members_of(d).into_iter().map(Id::from).collect::<Vec<_>>(),
        "created_by": Id::from(d.created_by),
        "status": if d.status.is_empty() { "published" } else { d.status.as_str() },
        "source_item_id": Id::from(d.source_item_id),
    })
}

/// Who reads a node: a restricted node (and everything below it) is read by
/// its listed members, its creator and workspace managers only. Each
/// restricted folder on the way down must let the reader in.
pub(crate) struct Access {
    /// id → (parent, restricted, members, creator)
    nodes: std::collections::HashMap<i64, (i64, bool, Vec<i64>, i64)>,
    user: i64,
    manager: bool,
}

impl Access {
    pub(crate) async fn load(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Self> {
        let rows: Vec<(i64, i64, String, String, i64)> = live(scope.workspace_id)
            .select_only()
            .columns([
                docs::Column::Id,
                docs::Column::ParentId,
                docs::Column::Access,
                docs::Column::Members,
                docs::Column::CreatedBy,
            ])
            .into_tuple()
            .all(conn)
            .await?;
        Ok(Self {
            nodes: rows
                .into_iter()
                .map(|(id, parent, access, members, creator)| {
                    let list: Vec<i64> = serde_json::from_str(&members).unwrap_or_default();
                    (id, (parent, access == "members", list, creator))
                })
                .collect(),
            user: i64::from(scope.user.id),
            manager: scope.require("workspace.manage").is_ok(),
        })
    }

    pub(crate) fn reads(&self, id: i64) -> bool {
        if self.manager {
            return true;
        }
        let mut at = id;
        for _ in 0..=MAX_DEPTH + 1 {
            let Some((parent, restricted, members, creator)) = self.nodes.get(&at) else {
                break;
            };
            if *restricted && *creator != self.user && !members.contains(&self.user) {
                return false;
            }
            at = *parent;
            if at == 0 {
                break;
            }
        }
        true
    }

    /// Changing who reads a node is for its creator and managers.
    fn governs(&self, d: &docs::Model) -> bool {
        self.manager || d.created_by == self.user
    }
}

/// A node the caller may read, or "not found" (a restricted node's existence
/// is not revealed).
pub(super) async fn readable(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<(docs::Model, Access)> {
    let d = find(conn, scope.workspace_id, id).await?;
    let access = Access::load(conn, scope).await?;
    if !access.reads(d.id) {
        return Err(ApiError::missing());
    }
    Ok((d, access))
}

/// A short piece of the body around the first match, for search results.
pub(crate) fn snippet(body: &str, needle: &str) -> String {
    let lower = body.to_lowercase();
    let chars: Vec<char> = body.chars().collect();
    let at = lower
        .find(&needle.to_lowercase())
        .map(|byte| lower[..byte].chars().count())
        .unwrap_or(0);
    let start = at.saturating_sub(40);
    let end = (at + 120).min(chars.len());
    let mut text: String = chars[start..end].iter().collect();
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        text.insert(0, '…');
    }
    if end < chars.len() {
        text.push('…');
    }
    text
}

#[derive(Deserialize)]
pub struct ListParams {
    /// Words in a title or body; without it the whole tree comes back.
    #[serde(default)]
    q: String,
    /// Only the drafts waiting to be reviewed (Agents' finished work).
    #[serde(default)]
    drafts: bool,
}

/// The folder/document tree (without bodies), or documents matching `q`
/// with a snippet of where they match.
pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<ListParams>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let q = params.q.trim();
    let access = Access::load(&s.db, &scope).await?;
    if params.drafts {
        let mut rows = live(scope.workspace_id)
            .filter(docs::Column::Status.eq("draft"))
            .order_by_desc(docs::Column::CreatedAt)
            .all(&s.db)
            .await?;
        rows.retain(|d| access.reads(d.id));
        return Ok(Json(json!({
            "items": rows.iter().map(summary).collect::<Vec<_>>(),
            "total": rows.len(),
        })));
    }
    if q.is_empty() {
        let mut rows = live(scope.workspace_id)
            .filter(docs::Column::Status.eq(""))
            .order_by_asc(docs::Column::Kind)
            .order_by_asc(docs::Column::Title)
            .all(&s.db)
            .await?;
        rows.retain(|d| access.reads(d.id));
        return Ok(Json(json!({
            "items": rows.iter().map(summary).collect::<Vec<_>>(),
            "total": rows.len(),
        })));
    }
    if q.chars().count() > 200 {
        return Err(doc_invalid());
    }
    let mut matches = Condition::all();
    for word in q.split_whitespace().take(8) {
        let pattern = format!("%{word}%");
        matches = matches.add(
            Condition::any()
                .add(docs::Column::Title.like(pattern.clone()))
                .add(docs::Column::Body.like(pattern)),
        );
    }
    let mut rows = live(scope.workspace_id)
        .filter(docs::Column::Kind.eq("doc"))
        .filter(docs::Column::Status.eq(""))
        .filter(matches)
        .order_by_desc(docs::Column::UpdatedAt)
        .limit(SEARCH_SCAN)
        .all(&s.db)
        .await?;
    rows.retain(|d| access.reads(d.id));
    let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    // More words in the title rank higher; ties keep the latest first.
    rows.sort_by_key(|d| {
        let title = d.title.to_lowercase();
        std::cmp::Reverse(words.iter().filter(|w| title.contains(w.as_str())).count())
    });
    rows.truncate(SEARCH_LIMIT);
    let first = q.split_whitespace().next().unwrap_or(q);
    Ok(Json(json!({
        "items": rows.iter().map(|d| {
            let mut v = summary(d);
            v["snippet"] = json!(snippet(&d.body, first));
            v
        }).collect::<Vec<_>>(),
        "total": rows.len(),
    })))
}

/// One document or folder: the body, the folders above it, what it holds
/// and the work items that link to it.
pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let (d, access) = readable(&s.db, &scope, id).await?;
    let mut path = Vec::new();
    let mut parent = d.parent_id;
    while parent != 0 && path.len() < MAX_DEPTH + 1 {
        let Some(p) = live(scope.workspace_id)
            .filter(docs::Column::Id.eq(parent))
            .one(&s.db)
            .await?
        else {
            break;
        };
        parent = p.parent_id;
        path.insert(0, json!({"id": Id::from(p.id), "title": p.title}));
    }
    let mut children = live(scope.workspace_id)
        .filter(docs::Column::ParentId.eq(d.id))
        .order_by_asc(docs::Column::Kind)
        .order_by_asc(docs::Column::Title)
        .all(&s.db)
        .await?;
    children.retain(|c| access.reads(c.id));
    let referenced = items::Entity::find()
        .filter(items::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(items::Column::DeletedAt.eq(0))
        .filter(items::Column::Description.contains(format!("(doc:{})", d.id)))
        .order_by_desc(items::Column::Number)
        .limit(50)
        .all(&s.db)
        .await?;
    let mut v = summary(&d);
    v["body"] = json!(d.body);
    v["created_at"] = json!(d.created_at);
    v["created_by"] = json!(Id::from(d.created_by));
    v["path"] = json!(path);
    v["can_govern"] = json!(access.governs(&d));
    v["children"] = json!(children.iter().map(summary).collect::<Vec<_>>());
    v["referenced_by"] = json!(
        referenced
            .iter()
            .map(|i| json!({"id": Id::from(i.id), "number": i.number, "kind": i.kind, "title": i.title, "status": i.status}))
            .collect::<Vec<_>>()
    );
    Ok(Json(v))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocBody {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    parent_id: Option<Id>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    /// `workspace` or `members`.
    #[serde(default)]
    access: Option<String>,
    #[serde(default)]
    members: Option<Vec<Id>>,
    /// `published` publishes a draft.
    #[serde(default)]
    status: Option<String>,
}

/// The stored `access` and `members` for a request, keeping `current` for
/// what it leaves out. Members must be active members of the workspace.
async fn access_of(
    conn: &impl ConnectionTrait,
    workspace: Id,
    body: &DocBody,
    current: (&str, &str),
) -> Result<(String, String)> {
    let access = match body.access.as_deref() {
        None => current.0.to_owned(),
        Some("workspace") | Some("") => String::new(),
        Some("members") => "members".to_owned(),
        Some(_) => return Err(doc_invalid()),
    };
    let Some(list) = &body.members else {
        return Ok((access, current.1.to_owned()));
    };
    let mut ids: Vec<i64> = list.iter().map(|id| i64::from(*id)).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > 200 {
        return Err(doc_invalid());
    }
    if !ids.is_empty() {
        let found = crate::entities::workspace_members::Entity::find()
            .filter(crate::entities::workspace_members::Column::WorkspaceId.eq(workspace))
            .filter(crate::entities::workspace_members::Column::UserId.is_in(ids.clone()))
            .filter(crate::entities::workspace_members::Column::State.eq("active"))
            .count(conn)
            .await?;
        if found != ids.len() as u64 {
            return Err(doc_invalid());
        }
    }
    Ok((
        access,
        serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
    ))
}

fn check_text(title: &str, body: &str) -> Result<()> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 || body.chars().count() > MAX_BODY {
        return Err(doc_invalid());
    }
    Ok(())
}

/// A new parent must be a live folder that is not the node itself or below it.
async fn check_parent(
    conn: &impl ConnectionTrait,
    workspace: Id,
    node: Option<i64>,
    parent: i64,
) -> Result<()> {
    let mut depth = 0;
    let mut at = parent;
    while at != 0 {
        if Some(at) == node || depth >= MAX_DEPTH {
            return Err(doc_invalid());
        }
        let p = live(workspace)
            .filter(docs::Column::Id.eq(at))
            .one(conn)
            .await?
            .ok_or_else(doc_invalid)?;
        if depth == 0 && p.kind != "folder" {
            return Err(doc_invalid());
        }
        at = p.parent_id;
        depth += 1;
    }
    Ok(())
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<DocBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    let kind = body.kind.clone().unwrap_or_else(|| "doc".to_owned());
    if !KINDS.contains(&kind.as_str()) {
        return Err(doc_invalid());
    }
    let title = body.title.clone().unwrap_or_default().trim().to_owned();
    let text = if kind == "doc" {
        body.body.clone().unwrap_or_default()
    } else {
        String::new()
    };
    check_text(&title, &text)?;
    let parent = body.parent_id.map(i64::from).unwrap_or(0);
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    check_parent(&tx, scope.workspace_id, None, parent).await?;
    if parent != 0 && !Access::load(&tx, &scope).await?.reads(parent) {
        return Err(doc_invalid());
    }
    let (access, members) = access_of(&tx, scope.workspace_id, &body, ("", "[]")).await?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let row = docs::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        parent_id: parent,
        kind,
        title,
        body: text,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        deleted_at: 0,
        deleted_by: 0,
        access,
        members,
        status: String::new(),
        source_item_id: 0,
    };
    docs::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    tx.commit().await?;
    let mut v = summary(&row);
    v["body"] = json!(row.body);
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<DocBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let (row, access) = readable(&tx, &scope, id).await?;
    let restricts = body.access.is_some() || body.members.is_some();
    if restricts && !access.governs(&row) {
        return Err(ApiError::localized(
            StatusCode::FORBIDDEN,
            Message::new("collaboration.doc_access_owner"),
        ));
    }
    let (new_access, new_members) =
        access_of(&tx, scope.workspace_id, &body, (&row.access, &row.members)).await?;
    if body.kind.as_ref().is_some_and(|k| *k != row.kind)
        || (row.kind == "folder" && body.body.as_ref().is_some_and(|b| !b.is_empty()))
    {
        return Err(doc_invalid());
    }
    let title = body
        .title
        .map(|t| t.trim().to_owned())
        .unwrap_or_else(|| row.title.clone());
    let text = body.body.unwrap_or_else(|| row.body.clone());
    check_text(&title, &text)?;
    let parent = body.parent_id.map(i64::from).unwrap_or(row.parent_id);
    if parent != row.parent_id {
        check_parent(&tx, scope.workspace_id, Some(row.id), parent).await?;
        if parent != 0 && !access.reads(parent) {
            return Err(doc_invalid());
        }
    }
    if title != row.title || text != row.body {
        keep_version(&s, &tx, &row).await?;
    }
    let mut active = row.clone().into_active_model();
    active.title = Set(title);
    active.body = Set(text);
    active.parent_id = Set(parent);
    match body.status.as_deref() {
        None => {}
        Some("published") => active.status = Set(String::new()),
        Some(_) => return Err(doc_invalid()),
    }
    active.access = Set(new_access);
    active.members = Set(new_members);
    active.updated_at = Set(db::now());
    active.updated_by = Set(i64::from(scope.user.id));
    let saved = docs::Entity::update(active).exec(&tx).await?;
    tx.commit().await?;
    let mut v = summary(&saved);
    v["body"] = json!(saved.body);
    Ok(Json(v))
}

/// Saves the document as it was before a change, keeping the latest
/// `MAX_VERSIONS`.
async fn keep_version(s: &AppState, conn: &impl ConnectionTrait, row: &docs::Model) -> Result<()> {
    versions::Entity::insert(
        versions::Model {
            id: i64::from(s.next_id()?),
            workspace_id: row.workspace_id,
            doc_id: row.id,
            title: row.title.clone(),
            body: row.body.clone(),
            created_at: row.updated_at,
            created_by: row.updated_by,
        }
        .into_active_model(),
    )
    .exec(conn)
    .await?;
    let old: Vec<i64> = versions::Entity::find()
        .select_only()
        .column(versions::Column::Id)
        .filter(versions::Column::DocId.eq(row.id))
        .order_by_desc(versions::Column::CreatedAt)
        .order_by_desc(versions::Column::Id)
        .into_tuple::<i64>()
        .all(conn)
        .await?
        .into_iter()
        .skip(MAX_VERSIONS)
        .collect();
    if !old.is_empty() {
        versions::Entity::delete_many()
            .filter(versions::Column::Id.is_in(old))
            .exec(conn)
            .await?;
    }
    Ok(())
}

/// Earlier versions of a document, newest first, without their bodies.
pub async fn versions(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let (d, _) = readable(&s.db, &scope, id).await?;
    let rows = versions::Entity::find()
        .filter(versions::Column::DocId.eq(d.id))
        .filter(versions::Column::WorkspaceId.eq(scope.workspace_id))
        .order_by_desc(versions::Column::CreatedAt)
        .order_by_desc(versions::Column::Id)
        .all(&s.db)
        .await?
        .into_iter()
        // The blank state a new document starts from is no version to go back to.
        .filter(|v| !v.body.trim().is_empty())
        .collect::<Vec<_>>();
    let people: std::collections::HashMap<i64, String> = users::Entity::find()
        .filter(
            users::Column::Id.is_in(
                rows.iter()
                    .map(|v| v.created_by)
                    .chain([d.updated_by])
                    .collect::<Vec<_>>(),
            ),
        )
        .all(&s.db)
        .await?
        .into_iter()
        .map(|u| (u.id, u.name))
        .collect();
    // The document as it is now heads the list, so each entry is the text
    // as it stood from that time on.
    let current = json!({
        "id": Id::from(d.id), "current": true, "title": d.title, "created_at": d.updated_at,
        "created_by": Id::from(d.updated_by), "created_by_name": people.get(&d.updated_by),
        "length": d.body.chars().count(),
    });
    Ok(Json(json!({
        "items": std::iter::once(current).chain(rows.iter().map(|v| json!({
            "id": Id::from(v.id), "title": v.title, "created_at": v.created_at,
            "created_by": Id::from(v.created_by), "created_by_name": people.get(&v.created_by),
            "length": v.body.chars().count(),
        }))).collect::<Vec<_>>(),
    })))
}

/// One earlier version with its body. Restoring is saving it as the document.
pub async fn version(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, version)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let (d, _) = readable(&s.db, &scope, id).await?;
    let v = versions::Entity::find_by_id(version)
        .filter(versions::Column::DocId.eq(d.id))
        .filter(versions::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(json!({
        "id": Id::from(v.id), "title": v.title, "body": v.body,
        "created_at": v.created_at, "created_by": Id::from(v.created_by),
    })))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let (row, _) = readable(&tx, &scope, id).await?;
    let children = live(scope.workspace_id)
        .filter(docs::Column::ParentId.eq(row.id))
        .count(&tx)
        .await?;
    if children > 0 {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("collaboration.folder_not_empty").with("count", children.to_string()),
        ));
    }
    docs::Entity::update_many()
        .col_expr(docs::Column::DeletedAt, Expr::value(db::now()))
        .col_expr(
            docs::Column::DeletedBy,
            Expr::value(i64::from(scope.user.id)),
        )
        .filter(docs::Column::Id.eq(row.id))
        .exec(&tx)
        .await?;
    super::search::forget(&tx, row.workspace_id, "doc", row.id).await?;
    super::reviews::forget(&tx, row.workspace_id, super::reviews::KNOWLEDGE_DOC, row.id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A draft document from an item an Agent worked on and that was accepted:
/// what was asked and the Agent's last answer, for someone to review and
/// publish. One draft per item.
pub(crate) async fn propose_from(
    s: &AppState,
    conn: &impl ConnectionTrait,
    item: &items::Model,
    by: i64,
) -> Result<()> {
    if docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(item.workspace_id))
        .filter(docs::Column::SourceItemId.eq(item.id))
        .count(conn)
        .await?
        > 0
    {
        return Ok(());
    }
    let answer = crate::entities::ai_chat_messages::Entity::find()
        .filter(crate::entities::ai_chat_messages::Column::ConversationId.eq(item.conversation_id))
        .filter(crate::entities::ai_chat_messages::Column::Role.eq("assistant"))
        .filter(crate::entities::ai_chat_messages::Column::RetractedAt.is_null())
        .order_by_desc(crate::entities::ai_chat_messages::Column::CreatedAt)
        .one(conn)
        .await?
        .map(|m| m.prompt)
        .unwrap_or_default();
    let locale = crate::i18n::current_locale();
    let text = |key: &str| crate::i18n::render(locale, &Message::new(key));
    let clip = |t: &str, n: usize| -> String {
        let t = t.trim();
        if t.chars().count() > n {
            format!("{}…", t.chars().take(n).collect::<String>())
        } else {
            t.to_owned()
        }
    };
    let mut body = format!(
        "> {} #{} {}

## {}

{}
",
        text("collaboration.draft.from"),
        item.number,
        item.title,
        text("collaboration.draft.asked"),
        if item.description.trim().is_empty() {
            text("collaboration.prompt.none")
        } else {
            clip(&item.description, 20_000)
        },
    );
    if !answer.trim().is_empty() {
        body.push_str(&format!(
            "
## {}

{}
",
            text("collaboration.draft.answer"),
            clip(&answer, 100_000)
        ));
    }
    let now = db::now();
    let title: String = format!("#{} {}", item.number, item.title)
        .chars()
        .take(200)
        .collect();
    docs::Entity::insert(
        docs::Model {
            id: s.next_id()?.into(),
            workspace_id: item.workspace_id,
            parent_id: 0,
            kind: "doc".into(),
            title,
            body,
            created_at: now,
            created_by: by,
            updated_at: now,
            updated_by: by,
            deleted_at: 0,
            deleted_by: 0,
            access: String::new(),
            members: "[]".into(),
            status: "draft".into(),
            source_item_id: item.id,
        }
        .into_active_model(),
    )
    .exec(conn)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- files

pub(crate) fn store<'a>(s: &'a AppState, backend: &'a ArtifactStore) -> Store<'a> {
    Store {
        db: &s.db,
        backend,
        vault: &s.vault,
        ids: &s.ids,
        quota: DEFAULT_QUOTA,
    }
}

fn file_view(workspace: Id, f: &files::Model) -> Value {
    json!({
        "file_id": Id::from(f.id), "name": f.name, "mime": f.mime, "size": f.size,
        "url": format!("/api/workspaces/{workspace}/collaboration-files/{}", f.id),
    })
}

/// The MIME type comes from the name's extension, never the browser's header.
/// Types that run script when opened in the browser download as plain bytes.
pub(crate) fn file_mime(name: &str) -> String {
    let guessed = mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    match guessed.as_str() {
        "image/svg+xml"
        | "text/html"
        | "application/xhtml+xml"
        | "text/javascript"
        | "application/javascript" => "application/octet-stream".to_owned(),
        _ => guessed,
    }
}

/// Uploads one image, video or attachment for a description or document.
/// Send the file as the multipart field `file`.
#[derive(Deserialize, Default)]
pub struct UploadParams {
    /// Straight to the file library: kept until deleted, not only while a
    /// description or document uses it.
    #[serde(default)]
    library: bool,
}

pub async fn upload(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<UploadParams>,
    mut data: Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    if scope.require("collaboration.create").is_err() {
        scope.require("collaboration.update")?;
    }
    let field = data
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if field.name() != Some("file") {
        return Err(invalid());
    }
    let file = save_field(
        &s,
        &scope,
        field,
        if params.library { "library" } else { "" },
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(file_view(scope.workspace_id, &file)),
    ))
}

/// Stores one multipart `file` field as an upload.
async fn save_field(
    s: &AppState,
    scope: &Scope,
    field: axum::extract::multipart::Field<'_>,
    origin: &str,
) -> Result<files::Model> {
    let name = field
        .file_name()
        .unwrap_or("file")
        .replace(['/', '\\', '\r', '\n', '\0'], "_");
    if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    let mime = file_mime(&name);
    let backend = ArtifactStore::for_state(s).await?;
    let storage = store(s, &backend);
    use futures::TryStreamExt;
    let reader = Box::pin(field.map_err(|_| invalid()));
    let workspace = i64::from(scope.workspace_id);
    let asset = storage
        .stage_stream(
            workspace,
            reader,
            &mime,
            0,
            "collaboration-upload",
            scope.user.id.into(),
        )
        .await?;
    let prepared = storage.prepare(workspace, asset.id).await?;
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let file = files::Model {
        id: s.next_id()?.into(),
        workspace_id: workspace,
        owner_id: scope.user.id.into(),
        asset_id: asset.id,
        size: asset.size,
        name,
        mime,
        created_at: db::now(),
        origin: origin.into(),
    };
    prepared
        .attach(&storage, &tx, "collab_file", file.id)
        .await?;
    files::Entity::insert(file.clone().into_active_model())
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(file)
}

#[derive(Deserialize, Default)]
pub struct ImportParams {
    /// The folder the new document goes into (none: the top).
    #[serde(default)]
    parent_id: Option<Id>,
}

/// Documents bigger than this are kept as a linked file only.
const IMPORT_TEXT_BYTES: i64 = 30 * 1024 * 1024;

/// `POST /knowledge-docs/import` (multipart `file`): a document made from a
/// file. Markdown and text become its body as they are; Word, PowerPoint,
/// Excel and PDF files their text under a link to the original, which stays
/// with the document; anything else just the link (images show inline).
pub async fn import(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<ImportParams>,
    mut data: Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    let field = data
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if field.name() != Some("file") {
        return Err(invalid());
    }
    let file = save_field(&s, &scope, field, "").await?;
    let format = super::extract::format(&file.name, &file.mime);
    let text = match format {
        Some(format) if file.size <= IMPORT_TEXT_BYTES => {
            let backend = ArtifactStore::for_state(&s).await?;
            let content = store(&s, &backend)
                .read_file(&s.db, file.workspace_id, file.asset_id)
                .await?;
            tokio::task::spawn_blocking(move || {
                std::fs::read(content.path())
                    .ok()
                    .and_then(|bytes| super::extract::text(format, &bytes))
            })
            .await
            .map_err(|_| invalid())?
        }
        _ => None,
    };
    let url = format!(
        "/api/workspaces/{}/collaboration-files/{}",
        scope.workspace_id, file.id
    );
    let label = file.name.replace(['[', ']'], "");
    let link = if file.mime.starts_with("image/") {
        format!("![{label}]({url})")
    } else {
        format!("[{label}]({url})")
    };
    let body = match (format, text) {
        (Some(super::extract::Format::Text), Some(text)) => text,
        // Spreadsheet rows keep their columns in a block.
        (Some(super::extract::Format::Xlsx), Some(text)) => format!(
            "{link}

```
{text}
```"
        ),
        // One paragraph per extracted line.
        (_, Some(text)) => format!(
            "{link}

{}",
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(
                    "

"
                )
        ),
        (_, None) => link,
    };
    let body: String = body.chars().take(MAX_BODY).collect();
    let stem = file
        .name
        .rsplit_once('.')
        .map_or(file.name.as_str(), |(stem, _)| stem)
        .trim();
    let title: String = if stem.is_empty() {
        file.name.clone()
    } else {
        stem.to_owned()
    }
    .chars()
    .take(200)
    .collect();
    let request: DocBody = serde_json::from_value(json!({
        "kind": "doc",
        "title": title,
        "body": body,
        "parent_id": params.parent_id.unwrap_or(Id::from(0)),
    }))
    .map_err(|_| invalid())?;
    create(State(s), scope, Json(request)).await
}

#[derive(Deserialize)]
pub struct Download {
    #[serde(default)]
    download: bool,
}

/// The file's bytes (ranges supported, so videos seek); `download=true`
/// asks the browser to save it under its name.
pub async fn download(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, file)): Path<(String, Id)>,
    Query(query): Query<Download>,
    headers: HeaderMap,
) -> Result<Response> {
    scope.require("collaboration.read")?;
    let f = files::Entity::find_by_id(file)
        .filter(files::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    // A version in someone else's own files stays theirs.
    if super::files::hidden_version(&s.db, &scope, f.id).await? == Some(true) {
        return Err(ApiError::missing());
    }
    let backend = ArtifactStore::for_state(&s).await?;
    let content = store(&s, &backend)
        .read_file(&s.db, f.workspace_id, f.asset_id)
        .await?;
    crate::workflows::media::media_file_response(
        content,
        &f.mime,
        &headers,
        query.download.then_some(f.name.as_str()),
    )
    .await
}

/// Whether a live description, document or saved version embeds or links
/// the file.
pub(crate) async fn file_used(conn: &impl ConnectionTrait, f: &files::Model) -> Result<bool> {
    let needle = format!("/collaboration-files/{}", f.id);
    // `…/files/12` must not count as a use of `…/files/1`.
    let uses = |text: &str| {
        text.match_indices(&needle)
            .any(|(at, _)| !text[at + needle.len()..].starts_with(|c: char| c.is_ascii_digit()))
    };
    if items::Entity::find()
        .filter(items::Column::WorkspaceId.eq(f.workspace_id))
        .filter(items::Column::DeletedAt.eq(0))
        .filter(items::Column::Description.contains(needle.as_str()))
        .all(conn)
        .await?
        .iter()
        .any(|i| uses(&i.description))
    {
        return Ok(true);
    }
    if docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(f.workspace_id))
        .filter(docs::Column::DeletedAt.eq(0))
        .filter(docs::Column::Body.contains(needle.as_str()))
        .all(conn)
        .await?
        .iter()
        .any(|d| uses(&d.body))
    {
        return Ok(true);
    }
    Ok(versions::Entity::find()
        .filter(versions::Column::WorkspaceId.eq(f.workspace_id))
        .filter(versions::Column::Body.contains(needle.as_str()))
        .all(conn)
        .await?
        .iter()
        .any(|v| uses(&v.body)))
}

/// Removes uploads that no live description, document or saved version
/// has used for a day (a step of `retention.prune`).
pub(crate) async fn prune_unused_files(s: &AppState) -> Result<()> {
    prune_unused_files_at(s, db::now()).await
}

pub(crate) async fn prune_unused_files_at(s: &AppState, now: i64) -> Result<()> {
    let old = files::Entity::find()
        .filter(files::Column::CreatedAt.lt(now - UNUSED_FILE_MS))
        .filter(files::Column::Origin.ne("library"))
        .order_by_asc(files::Column::CreatedAt)
        .limit(500)
        .all(&s.db)
        .await?;
    for f in old {
        let used = file_used(&s.db, &f).await?;
        if used {
            continue;
        }
        let tx = crate::variables::transaction(s, f.workspace_id.into()).await?;
        crate::content_assets::detach_reference(
            &tx,
            f.workspace_id,
            f.asset_id,
            "collab_file",
            f.id,
        )
        .await?;
        files::Entity::delete_by_id(f.id).exec(&tx).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Ids of documents a text links to with `doc:{id}`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn doc_links(text: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("(doc:") {
        rest = &rest[at + 5..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(id) = digits.parse::<i64>()
            && rest[digits.len()..].starts_with(')')
            && !out.contains(&id)
        {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn links_and_snippets() {
        assert_eq!(
            doc_links("see [a](doc:12) and [b](doc:7x) [c](doc:12)"),
            vec![12]
        );
        assert_eq!(snippet("short body", "body"), "short body");
        let long = format!("{}needle{}", "a ".repeat(60), "b ".repeat(100));
        let s = snippet(&long, "NEEDLE");
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"));
        assert_eq!(file_mime("x.svg"), "application/octet-stream");
        assert_eq!(file_mime("clip.mp4"), "video/mp4");
    }
}
