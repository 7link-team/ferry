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

fn summary(d: &docs::Model) -> Value {
    json!({
        "id": Id::from(d.id), "parent_id": Id::from(d.parent_id), "kind": d.kind,
        "title": d.title, "updated_at": d.updated_at, "updated_by": Id::from(d.updated_by),
    })
}

/// A short piece of the body around the first match, for search results.
fn snippet(body: &str, needle: &str) -> String {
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
    if q.is_empty() {
        let rows = live(scope.workspace_id)
            .order_by_asc(docs::Column::Kind)
            .order_by_asc(docs::Column::Title)
            .all(&s.db)
            .await?;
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
        .filter(matches)
        .order_by_desc(docs::Column::UpdatedAt)
        .limit(SEARCH_SCAN)
        .all(&s.db)
        .await?;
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
    let d = find(&s.db, scope.workspace_id, id).await?;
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
    let children = live(scope.workspace_id)
        .filter(docs::Column::ParentId.eq(d.id))
        .order_by_asc(docs::Column::Kind)
        .order_by_asc(docs::Column::Title)
        .all(&s.db)
        .await?;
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
    let kind = body.kind.unwrap_or_else(|| "doc".to_owned());
    if !KINDS.contains(&kind.as_str()) {
        return Err(doc_invalid());
    }
    let title = body.title.unwrap_or_default().trim().to_owned();
    let text = if kind == "doc" {
        body.body.unwrap_or_default()
    } else {
        String::new()
    };
    check_text(&title, &text)?;
    let parent = body.parent_id.map(i64::from).unwrap_or(0);
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    check_parent(&tx, scope.workspace_id, None, parent).await?;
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
    let row = find(&tx, scope.workspace_id, id).await?;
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
    }
    if title != row.title || text != row.body {
        keep_version(&s, &tx, &row).await?;
    }
    let mut active = row.clone().into_active_model();
    active.title = Set(title);
    active.body = Set(text);
    active.parent_id = Set(parent);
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
    let d = find(&s.db, scope.workspace_id, id).await?;
    let rows = versions::Entity::find()
        .filter(versions::Column::DocId.eq(d.id))
        .filter(versions::Column::WorkspaceId.eq(scope.workspace_id))
        .order_by_desc(versions::Column::CreatedAt)
        .order_by_desc(versions::Column::Id)
        .all(&s.db)
        .await?;
    let people: std::collections::HashMap<i64, String> = users::Entity::find()
        .filter(users::Column::Id.is_in(rows.iter().map(|v| v.created_by).collect::<Vec<_>>()))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|u| (u.id, u.name))
        .collect();
    Ok(Json(json!({
        "items": rows.iter().map(|v| json!({
            "id": Id::from(v.id), "title": v.title, "created_at": v.created_at,
            "created_by": Id::from(v.created_by), "created_by_name": people.get(&v.created_by),
            "length": v.body.chars().count(),
        })).collect::<Vec<_>>(),
    })))
}

/// One earlier version with its body. Restoring is saving it as the document.
pub async fn version(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, version)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let d = find(&s.db, scope.workspace_id, id).await?;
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
    let row = find(&tx, scope.workspace_id, id).await?;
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
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- files

fn store<'a>(s: &'a AppState, backend: &'a ArtifactStore) -> Store<'a> {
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
pub async fn upload(
    State(s): State<AppState>,
    scope: Scope,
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
    let name = field
        .file_name()
        .unwrap_or("file")
        .replace(['/', '\\', '\r', '\n', '\0'], "_");
    if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    let mime = file_mime(&name);
    let backend = ArtifactStore::for_state(&s).await?;
    let storage = store(&s, &backend);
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
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let file = files::Model {
        id: s.next_id()?.into(),
        workspace_id: workspace,
        owner_id: scope.user.id.into(),
        asset_id: asset.id,
        size: asset.size,
        name,
        mime,
        created_at: db::now(),
    };
    prepared
        .attach(&storage, &tx, "collab_file", file.id)
        .await?;
    files::Entity::insert(file.clone().into_active_model())
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(file_view(scope.workspace_id, &file)),
    ))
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

/// Removes uploads that no live description, document or saved version
/// has used for a day (a step of `retention.prune`).
pub(crate) async fn prune_unused_files(s: &AppState) -> Result<()> {
    prune_unused_files_at(s, db::now()).await
}

pub(crate) async fn prune_unused_files_at(s: &AppState, now: i64) -> Result<()> {
    let old = files::Entity::find()
        .filter(files::Column::CreatedAt.lt(now - UNUSED_FILE_MS))
        .order_by_asc(files::Column::CreatedAt)
        .limit(500)
        .all(&s.db)
        .await?;
    for f in old {
        let needle = format!("/collaboration-files/{}", f.id);
        // `…/files/12` must not count as a use of `…/files/1`.
        let uses = |text: &str| {
            text.match_indices(&needle)
                .any(|(at, _)| !text[at + needle.len()..].starts_with(|c: char| c.is_ascii_digit()))
        };
        let in_items = items::Entity::find()
            .filter(items::Column::WorkspaceId.eq(f.workspace_id))
            .filter(items::Column::DeletedAt.eq(0))
            .filter(items::Column::Description.contains(needle.as_str()))
            .all(&s.db)
            .await?
            .iter()
            .any(|i| uses(&i.description));
        let in_docs = in_items
            || docs::Entity::find()
                .filter(docs::Column::WorkspaceId.eq(f.workspace_id))
                .filter(docs::Column::DeletedAt.eq(0))
                .filter(docs::Column::Body.contains(needle.as_str()))
                .all(&s.db)
                .await?
                .iter()
                .any(|d| uses(&d.body));
        let used = in_docs
            || versions::Entity::find()
                .filter(versions::Column::WorkspaceId.eq(f.workspace_id))
                .filter(versions::Column::Body.contains(needle.as_str()))
                .all(&s.db)
                .await?
                .iter()
                .any(|v| uses(&v.body));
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
