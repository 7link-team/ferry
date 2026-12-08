//! Files that live elsewhere and show read-only in the tree: attachments in
//! work item descriptions (root id 1), conversation uploads grouped by
//! conversation (root id 2, a folder per conversation the caller reads), and
//! the files knowledge base documents use, in the knowledge base's own
//! folders (root id 3). They open, download and copy into folders; they
//! change where they came from.
use super::FResult;
use crate::{
    accounts::workspace::Scope,
    entities::{ai_chat_files as chat_files, ai_conversations as conversations, collab_files as files},
    error::ApiError,
    snowflake::Id,
    state::AppState,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

pub(crate) const ATTACHMENTS: i64 = 1;
pub(crate) const CONVERSATIONS: i64 = 2;
pub(crate) const KNOWLEDGE: i64 = 3;

/// Uploaded files a Markdown text links or embeds (`…/collaboration-files/{id}`).
pub(crate) fn linked_files(text: &str) -> Vec<i64> {
    const NEEDLE: &str = "/collaboration-files/";
    text.match_indices(NEEDLE)
        .filter_map(|(at, _)| {
            let digits: String = text[at + NEEDLE.len()..].chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

/// A live knowledge base node: id, parent, folder or not, title, files its body uses.
struct KnowledgeNode {
    id: i64,
    parent: i64,
    folder: bool,
    title: String,
    files: Vec<i64>,
}

async fn knowledge_nodes(db: &impl sea_orm::ConnectionTrait, ws: i64) -> FResult<Vec<KnowledgeNode>> {
    use crate::entities::knowledge_docs as docs;
    let rows: Vec<(i64, i64, String, String, String)> = docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(ws))
        .filter(docs::Column::DeletedAt.eq(0))
        .select_only()
        .columns([docs::Column::Id, docs::Column::ParentId, docs::Column::Kind, docs::Column::Title, docs::Column::Body])
        .into_tuple()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, parent, kind, title, body)| KnowledgeNode { id, parent, folder: kind == "folder", title, files: linked_files(&body) })
        .collect())
}

/// Files that only knowledge base documents use: they show under the
/// knowledge base, not among work item attachments.
async fn knowledge_only_files(db: &impl sea_orm::ConnectionTrait, ws: i64) -> FResult<HashSet<i64>> {
    use crate::entities::work_items as items;
    let mut used: HashSet<i64> = knowledge_nodes(db, ws).await?.into_iter().flat_map(|n| n.files).collect();
    if used.is_empty() {
        return Ok(used);
    }
    let descriptions: Vec<String> = items::Entity::find()
        .filter(items::Column::WorkspaceId.eq(ws))
        .filter(items::Column::DeletedAt.eq(0))
        .filter(items::Column::Description.contains("/collaboration-files/"))
        .select_only()
        .column(items::Column::Description)
        .into_tuple()
        .all(db)
        .await?;
    for text in descriptions {
        for id in linked_files(&text) {
            used.remove(&id);
        }
    }
    Ok(used)
}

#[derive(Clone)]
pub(crate) struct Virtual {
    pub id: i64,
    pub name: String,
    pub asset_id: i64,
    pub size: i64,
    pub mime: String,
    pub created_at: i64,
}

impl From<files::Model> for Virtual {
    fn from(f: files::Model) -> Self {
        Self { id: f.id, name: f.name, asset_id: f.asset_id, size: f.size, mime: f.mime, created_at: f.created_at }
    }
}
impl From<chat_files::Model> for Virtual {
    fn from(f: chat_files::Model) -> Self {
        Self { id: f.id, name: f.name, asset_id: f.asset_id, size: f.size, mime: f.mime, created_at: f.created_at }
    }
}

fn read(scope: &Scope) -> bool {
    scope.require("collaboration.read").is_ok()
}

/// The read-only roots the caller sees.
pub(crate) async fn roots(s: &AppState, scope: &Scope) -> FResult<Vec<Value>> {
    let mut out = Vec::new();
    if read(scope) {
        out.push(directory(ATTACHMENTS, "attachments", Some("attachments")));
        out.push(directory(KNOWLEDGE, "knowledge", Some("knowledge")));
    }
    if read(scope) && !crate::conversations::readable_ids(&s.db, scope).await?.is_empty() {
        out.push(directory(CONVERSATIONS, "conversations", Some("conversations")));
    }
    Ok(out)
}

fn directory(id: i64, name: &str, scope: Option<&str>) -> Value {
    let mut view = json!({
        "id": Id::from(id), "name": name, "kind": "directory",
        "updated_at": super::tree::iso(0), "revision": 1, "readonly": true,
    });
    if let Some(scope) = scope {
        view["scope"] = json!(scope);
    }
    view
}

fn file(v: &Virtual) -> Value {
    let ext = super::name::extension(&v.name);
    let mut view = json!({
        "id": Id::from(v.id), "name": v.name, "kind": "file", "size": v.size,
        "updated_at": super::tree::iso(v.created_at), "revision": 1, "readonly": true,
        "detected_type": v.mime,
    });
    if !ext.is_empty() {
        view["extension"] = json!(ext);
    }
    view
}

fn title(c: &conversations::Model) -> String {
    let t = super::name::sanitized(c.title.trim());
    if t.is_empty() { format!("{}", c.id) } else { t }
}

/// A virtual directory's place and children: `(path, items, next_after)`, or
/// `None` when `id` is no virtual directory the caller reads.
pub(crate) async fn children(
    s: &AppState,
    scope: &Scope,
    id: i64,
    after: i64,
    limit: u64,
) -> FResult<Option<(Vec<Value>, Vec<Value>, Option<i64>)>> {
    if !read(scope) {
        return Ok(None);
    }
    let ws = i64::from(scope.workspace_id);
    let page = |mut rows: Vec<(i64, Value)>| {
        let next = (rows.len() as u64 > limit).then(|| rows[limit as usize - 1].0);
        rows.truncate(limit as usize);
        (rows.into_iter().map(|r| r.1).collect::<Vec<_>>(), next)
    };
    let crumb = |id: i64, name: String| json!({"id": Id::from(id), "name": name});
    if id == ATTACHMENTS {
        let knowledge = knowledge_only_files(&s.db, ws).await?;
        let rows = files::Entity::find()
            .filter(files::Column::WorkspaceId.eq(ws))
            .filter(files::Column::Origin.ne("library"))
            .filter(files::Column::Id.gt(after))
            .order_by_asc(files::Column::Id)
            .all(&s.db)
            .await?;
        let (items, next) = page(
            rows.into_iter()
                .filter(|f| !knowledge.contains(&f.id))
                .take(limit as usize + 1)
                .map(|f| (f.id, file(&f.into())))
                .collect(),
        );
        return Ok(Some((vec![crumb(ATTACHMENTS, "attachments".into())], items, next)));
    }
    if let Some((path, rows)) = knowledge_folder(s, scope, id).await? {
        let (items, next) = page(rows.into_iter().filter(|r| r.0 > after).take(limit as usize + 1).collect());
        return Ok(Some((path, items, next)));
    }
    let rooms = crate::conversations::readable_ids(&s.db, scope).await?;
    if id == CONVERSATIONS {
        if rooms.is_empty() {
            return Ok(None);
        }
        let with_files: Vec<i64> = chat_files::Entity::find()
            .filter(chat_files::Column::WorkspaceId.eq(ws))
            .filter(chat_files::Column::ConversationId.is_in(rooms.clone()))
            .filter(chat_files::Column::ConversationId.gt(after))
            .select_only()
            .column(chat_files::Column::ConversationId)
            .distinct()
            .into_tuple::<i64>()
            .all(&s.db)
            .await?;
        let rows = conversations::Entity::find()
            .filter(conversations::Column::Id.is_in(with_files))
            .order_by_asc(conversations::Column::Id)
            .limit(limit + 1)
            .all(&s.db)
            .await?;
        let (items, next) = page(
            rows.iter()
                .map(|c| {
                    let mut view = directory(c.id, &title(c), None);
                    view["updated_at"] = json!(super::tree::iso(c.updated_at));
                    (c.id, view)
                })
                .collect(),
        );
        return Ok(Some((vec![crumb(CONVERSATIONS, "conversations".into())], items, next)));
    }
    if !rooms.contains(&id) {
        return Ok(None);
    }
    let Some(room) = conversations::Entity::find_by_id(id).one(&s.db).await? else {
        return Ok(None);
    };
    let rows = chat_files::Entity::find()
        .filter(chat_files::Column::WorkspaceId.eq(ws))
        .filter(chat_files::Column::ConversationId.eq(id))
        .filter(chat_files::Column::Id.gt(after))
        .order_by_asc(chat_files::Column::Id)
        .limit(limit + 1)
        .all(&s.db)
        .await?;
    let (items, next) = page(rows.into_iter().map(|f| (f.id, file(&f.into()))).collect());
    Ok(Some((
        vec![crumb(CONVERSATIONS, "conversations".into()), crumb(room.id, title(&room))],
        items,
        next,
    )))
}

/// The knowledge base root (or one of its folders the caller reads): its
/// path and its entries, subfolders and the files its documents use, by id.
async fn knowledge_folder(s: &AppState, scope: &Scope, id: i64) -> FResult<Option<(Vec<Value>, Vec<(i64, Value)>)>> {
    let ws = i64::from(scope.workspace_id);
    let nodes = knowledge_nodes(&s.db, ws).await?;
    let access = super::super::knowledge::Access::load(&s.db, scope).await?;
    let folder = |id: i64| nodes.iter().find(|n| n.id == id && n.folder && access.reads(n.id));
    if id != KNOWLEDGE && folder(id).is_none() {
        return Ok(None);
    }
    let parent = if id == KNOWLEDGE { 0 } else { id };
    let mut chain = Vec::new();
    let mut at = parent;
    while let Some(n) = folder(at) {
        chain.push(json!({"id": Id::from(n.id), "name": folder_name(&n.title, n.id)}));
        at = n.parent;
        if chain.len() > 64 {
            break;
        }
    }
    chain.push(json!({"id": Id::from(KNOWLEDGE), "name": "knowledge"}));
    chain.reverse();
    let mut rows: Vec<(i64, Value)> = nodes
        .iter()
        .filter(|n| n.parent == parent && n.folder && access.reads(n.id))
        .map(|n| (n.id, directory(n.id, &folder_name(&n.title, n.id), None)))
        .collect();
    let used: BTreeSet<i64> = nodes
        .iter()
        .filter(|n| n.parent == parent && !n.folder && access.reads(n.id))
        .flat_map(|n| n.files.iter().copied())
        .collect();
    if !used.is_empty() {
        let found = files::Entity::find()
            .filter(files::Column::WorkspaceId.eq(ws))
            .filter(files::Column::Origin.ne("library"))
            .filter(files::Column::Id.is_in(used))
            .all(&s.db)
            .await?;
        rows.extend(found.into_iter().map(|f| (f.id, file(&f.into()))));
    }
    rows.sort_by_key(|r| r.0);
    Ok(Some((chain, rows)))
}

fn folder_name(title: &str, id: i64) -> String {
    let t = super::name::sanitized(title.trim());
    if t.is_empty() { format!("{id}") } else { t }
}

/// A read-only file the caller may open.
pub(crate) async fn virtual_file(s: &AppState, scope: &Scope, id: i64) -> FResult<Option<Virtual>> {
    virtual_file_in(&s.db, scope, id).await
}

/// [`virtual_file`] inside a transaction.
pub(crate) async fn virtual_file_in(db: &impl sea_orm::ConnectionTrait, scope: &Scope, id: i64) -> FResult<Option<Virtual>> {
    if !read(scope) {
        return Ok(None);
    }
    let ws = i64::from(scope.workspace_id);
    if let Some(f) = files::Entity::find_by_id(id)
        .filter(files::Column::WorkspaceId.eq(ws))
        .filter(files::Column::Origin.ne("library"))
        .one(db)
        .await?
    {
        return Ok(Some(f.into()));
    }
    let Some(f) = chat_files::Entity::find_by_id(id)
        .filter(chat_files::Column::WorkspaceId.eq(ws))
        .one(db)
        .await?
    else {
        return Ok(None);
    };
    if !crate::conversations::readable_ids(db, scope).await?.contains(&f.conversation_id) {
        return Ok(None);
    }
    Ok(Some(f.into()))
}

/// A read-only entry (file, conversation folder or root) by id.
pub(crate) async fn entry(s: &AppState, scope: &Scope, id: i64) -> FResult<Value> {
    if let Some(v) = virtual_file(s, scope, id).await? {
        return Ok(file(&v));
    }
    if let Some(root) = roots(s, scope).await?.into_iter().find(|r| r["id"] == json!(Id::from(id))) {
        return Ok(root);
    }
    if read(scope)
        && let Some((path, _)) = knowledge_folder(s, scope, id).await?
        && let Some(last) = path.last()
    {
        return Ok(directory(id, last["name"].as_str().unwrap_or_default(), None));
    }
    if read(scope)
        && crate::conversations::readable_ids(&s.db, scope).await?.contains(&id)
        && let Some(c) = conversations::Entity::find_by_id(id).one(&s.db).await?
    {
        return Ok(directory(c.id, &title(&c), None));
    }
    Err(ApiError::missing().into())
}
