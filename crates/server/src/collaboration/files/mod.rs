//! The workspace file manager: folders and files under the workspace root and
//! each member's own root, with versions, a recycle bin and conflict-aware
//! copy and move. Attachments and conversation uploads show as read-only
//! roots beside them.
//!
//! - `GET /files?state=active|trashed`: roots, or what the bin holds.
//! - `POST /files` (multipart `parent_id`, `kind`, `name` or `file`).
//! - `GET|PATCH|DELETE /files/{id}`: an entry; rename or restore; trash.
//! - `GET /files/{id}/items`: a directory's place and children.
//! - `GET /files/{id}/content`: the bytes (ranges supported).
//! - `GET /files/{id}/versions`, version content and restore (see [`history`]).
//! - `GET /files/{root}/-/{path}`: an entry by path.
//! - `POST /file-operations`: copy or move (see [`ops`]).
//!
//! Failures that clients branch on carry a `code`: 102001 (restore name
//! taken), 102002 (tree changed since read), 102003 (conflicts to decide).
pub(crate) mod history;
pub(crate) mod name;
pub(crate) mod ops;
pub(crate) mod sources;
#[cfg(test)]
mod tests;
pub(crate) mod tree;

use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    collaboration::knowledge::{file_mime, store},
    entities::{collab_files as files, file_nodes as nodes, file_versions as versions},
    error::{ApiError, Json, Path, Query},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{Multipart, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder, QuerySelect};
use serde::Deserialize;
use serde_json::{Value, json};
use tree::Action;

/// An API error, or one with a business code and data clients act on.
pub(crate) enum Failure {
    Api(ApiError),
    Coded {
        status: StatusCode,
        code: u32,
        message: Message,
        data: Option<Value>,
    },
}
pub(crate) type FResult<T> = std::result::Result<T, Failure>;

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}
impl From<sea_orm::DbErr> for Failure {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Api(error.into())
    }
}
impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Api(e) => write!(f, "{} {}", e.0, e.1),
            Self::Coded { status, code, .. } => write!(f, "{status} code {code}"),
        }
    }
}

impl From<Failure> for ApiError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Api(error) => error,
            Failure::Coded {
                status, message, ..
            } => ApiError::localized(status, message),
        }
    }
}

/// Library `collab_files` ids that are an old version or in the recycle bin
/// (not searched). Uploads not in the tree yet still are.
pub(crate) async fn stale_library_files(
    conn: &impl sea_orm::ConnectionTrait,
    ws: i64,
) -> FResult<std::collections::HashSet<i64>> {
    let current = current_library_files(conn, ws).await?;
    let all: Vec<i64> = versions::Entity::find()
        .filter(versions::Column::WorkspaceId.eq(ws))
        .select_only()
        .column(versions::Column::FileId)
        .into_tuple::<i64>()
        .all(conn)
        .await?;
    Ok(all.into_iter().filter(|f| !current.contains(f)).collect())
}

/// `collab_files` ids that are the current version of a live node.
pub(crate) async fn current_library_files(
    conn: &impl sea_orm::ConnectionTrait,
    ws: i64,
) -> FResult<std::collections::HashSet<i64>> {
    let current: Vec<i64> = nodes::Entity::find()
        .filter(nodes::Column::WorkspaceId.eq(ws))
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::CurrentVersionId.ne(0))
        .select_only()
        .column(nodes::Column::CurrentVersionId)
        .into_tuple::<i64>()
        .all(conn)
        .await?;
    let mut out = std::collections::HashSet::new();
    for chunk in current.chunks(500) {
        out.extend(
            versions::Entity::find()
                .filter(versions::Column::Id.is_in(chunk.to_vec()))
                .select_only()
                .column(versions::Column::FileId)
                .into_tuple::<i64>()
                .all(conn)
                .await?,
        );
    }
    Ok(out)
}

pub(crate) fn code(
    status: StatusCode,
    code: u32,
    key: &'static str,
    data: Option<Value>,
) -> Failure {
    Failure::Coded {
        status,
        code,
        message: Message::new(key),
        data,
    }
}

pub(crate) fn readonly() -> Failure {
    ApiError::localized(StatusCode::FORBIDDEN, Message::new("files.readonly")).into()
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Coded {
                status,
                code,
                message,
                data,
            } => {
                let text = crate::i18n::render(crate::i18n::current_locale(), &message);
                let mut body = json!({"error": text, "code": code});
                if let Some(data) = data {
                    body["data"] = data;
                }
                (status, axum::Json(body)).into_response()
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    after: Option<Id>,
    #[serde(default)]
    limit: Option<u64>,
}

fn limit(page: &Page) -> FResult<u64> {
    match page.limit {
        None => Ok(50),
        Some(n) if (1..=100).contains(&n) => Ok(n),
        _ => Err(tree::invalid()),
    }
}

/// Roots (one page), or the recycle bin's entries under the caller's roots.
pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(page): Query<Page>,
) -> FResult<Json<Value>> {
    scope.require("collaboration.read")?;
    let size = limit(&page)?;
    let after = page.after.map_or(0, i64::from);
    let roots = tree::roots(&s, &scope).await?;
    match page.state.as_deref().unwrap_or("active") {
        "active" => {
            let mut items = tree::views(&s.db, &roots).await?;
            items.extend(sources::roots(&s, &scope).await?);
            let ws = i64::from(scope.workspace_id);
            let policy = crate::accounts::resource_policy::for_workspace(&s.db, ws).await?;
            let used = crate::content_assets::used_bytes(&s.db, ws).await?;
            Ok(Json(json!({"items": items, "usage": {
                "used_bytes": used,
                "total_bytes": policy.file_total_bytes,
                "upload_bytes": policy.file_upload_bytes,
            }})))
        }
        "trashed" => {
            let ws = i64::from(scope.workspace_id);
            let rows = nodes::Entity::find()
                .filter(nodes::Column::WorkspaceId.eq(ws))
                .filter(nodes::Column::RootId.is_in(roots.iter().map(|r| r.id).collect::<Vec<_>>()))
                .filter(nodes::Column::TrashRoot.eq(1))
                .filter(nodes::Column::State.eq("trashed"))
                .filter(nodes::Column::Id.gt(after))
                .order_by_asc(nodes::Column::Id)
                .limit(size + 1)
                .all(&s.db)
                .await?;
            let next = (rows.len() as u64 > size).then(|| Id::from(rows[size as usize - 1].id));
            let rows: Vec<_> = rows.into_iter().take(size as usize).collect();
            let mut items = tree::views(&s.db, &rows).await?;
            for (view, row) in items.iter_mut().zip(&rows) {
                // Where it goes back to, while that place is still there.
                if let Ok(path) = tree::path(&s.db, ws, row.parent_id).await
                    && path.iter().all(|n| n.state == "active")
                {
                    view["restore_path"] = json!(
                        path.iter()
                            .map(|n| json!({"id": Id::from(n.id), "name": tree::display_name(n)}))
                            .collect::<Vec<_>>()
                    );
                }
            }
            let mut body = json!({"items": items});
            if let Some(next) = next {
                body["next_after"] = json!(next);
            }
            Ok(Json(body))
        }
        _ => Err(tree::invalid()),
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// The directory to create in (or the multipart `parent_id` field).
    #[serde(default)]
    parent_id: Option<Id>,
    /// `directory` or `file` (or the multipart `kind` field).
    #[serde(default)]
    kind: Option<String>,
    /// A new directory's name (or the multipart `name` field).
    #[serde(default)]
    name: Option<String>,
}

/// A directory, or a file uploaded as the multipart `file` field. Agents can
/// name the directory and kind in the query when they upload a single field.
pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Query(target): Query<Target>,
    request: axum::extract::Request,
) -> FResult<(StatusCode, Json<Value>)> {
    let (mut parent, mut kind, mut name) = (
        target.parent_id.map(i64::from),
        target.kind.unwrap_or_default(),
        target.name.unwrap_or_default(),
    );
    let multipart = request
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));
    let mut data = if multipart {
        use axum::extract::FromRequest;
        Some(
            Multipart::from_request(request, &s)
                .await
                .map_err(|_| tree::invalid())?,
        )
    } else {
        None
    };
    while let Some(data) = data.as_mut()
        && let Some(field) = data.next_field().await.map_err(|_| tree::invalid())?
    {
        match field.name().unwrap_or("") {
            "parent_id" => {
                parent = field.text().await.ok().and_then(|t| t.parse().ok());
            }
            "kind" => kind = field.text().await.map_err(|_| tree::invalid())?,
            "name" => name = field.text().await.map_err(|_| tree::invalid())?,
            "file" if kind == "file" => {
                let parent = parent.ok_or_else(tree::invalid)?;
                let raw = field.file_name().unwrap_or("").to_owned();
                let (row, root) = tree::authorized(&s.db, &scope, parent, Action::Create).await?;
                let (display, key) = name::portable(&raw).ok_or_else(tree::bad_name)?;
                if row.kind != "directory" || row.state != "active" || root.id == 0 {
                    return Err(ApiError::missing().into());
                }
                if tree::live_named(&s.db, row.workspace_id, row.id, &key)
                    .await?
                    .is_some()
                {
                    return Err(tree::exists());
                }
                let mime = file_mime(&display);
                let backend = ArtifactStore::for_state(&s).await?;
                let storage = store(&s, &backend);
                use futures::TryStreamExt;
                let reader = Box::pin(field.map_err(|_| ApiError::from(tree::invalid())));
                let ws = i64::from(scope.workspace_id);
                let user = i64::from(scope.user.id);
                let asset = storage
                    .stage_stream(ws, reader, &mime, 0, "collaboration-upload", user)
                    .await?;
                let prepared = storage.prepare(ws, asset.id).await?;
                let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
                let parent_row = tree::node(&tx, ws, parent)
                    .await?
                    .ok_or_else(|| Failure::from(ApiError::missing()))?;
                let created = tree::create(&s, &tx, &parent_row, "file", &display, user).await?;
                let file = files::Model {
                    id: s.next_id()?.into(),
                    workspace_id: ws,
                    owner_id: user,
                    asset_id: asset.id,
                    size: asset.size,
                    name: display,
                    mime,
                    created_at: crate::db::now(),
                    origin: "library".into(),
                };
                prepared
                    .attach(&storage, &tx, "collab_file", file.id)
                    .await?;
                files::Entity::insert(file.clone().into_active_model())
                    .exec(&tx)
                    .await?;
                let created = tree::add_version(&s, &tx, &created, &file, 0, user).await?;
                tx.commit().await?;
                let view = tree::views(&s.db, &[created]).await?.remove(0);
                return Ok((StatusCode::CREATED, Json(view)));
            }
            _ => return Err(tree::invalid()),
        }
    }
    let parent = parent.ok_or_else(tree::invalid)?;
    if !["directory", "file"].contains(&kind.as_str()) {
        return Err(tree::invalid());
    }
    let (row, _) = tree::authorized(&s.db, &scope, parent, Action::Create).await?;
    if row.kind != "directory" || row.state != "active" {
        return Err(ApiError::missing().into());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let created = tree::create(&s, &tx, &row, &kind, &name, scope.user.id.into()).await?;
    tx.commit().await?;
    let view = tree::views(&s.db, &[created]).await?.remove(0);
    Ok((StatusCode::CREATED, Json(view)))
}

async fn entry_view(s: &AppState, scope: &Scope, id: i64) -> FResult<Value> {
    match tree::node(&s.db, scope.workspace_id.into(), id).await? {
        Some(_) => {
            let (row, _) = tree::authorized(&s.db, scope, id, Action::Read).await?;
            Ok(tree::views(&s.db, &[row]).await?.remove(0))
        }
        None => sources::entry(s, scope, id).await,
    }
}

pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> FResult<Json<Value>> {
    Ok(Json(entry_view(&s, &scope, id.into()).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    revision: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

/// Renames (`name`) or restores (`state: active`, optionally under `name`).
pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Patch>,
) -> FResult<Json<Value>> {
    let ws = i64::from(scope.workspace_id);
    if tree::node(&s.db, ws, id.into()).await?.is_none() {
        sources::entry(&s, &scope, id.into()).await?;
        return Err(readonly());
    }
    let user = i64::from(scope.user.id);
    let row = match body.state.as_deref() {
        Some("active") => {
            tree::authorized(&s.db, &scope, id.into(), Action::Delete).await?;
            let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
            let row = tree::node(&tx, ws, id.into())
                .await?
                .ok_or_else(tree::changed)?;
            let row = tree::restore(&tx, &row, body.revision, body.name.as_deref(), user).await?;
            tx.commit().await?;
            row
        }
        None => {
            let name = body.name.as_deref().ok_or_else(tree::invalid)?;
            tree::authorized(&s.db, &scope, id.into(), Action::Update).await?;
            let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
            let row = tree::node(&tx, ws, id.into())
                .await?
                .ok_or_else(tree::changed)?;
            let row = tree::rename(&tx, &row, body.revision, name, user).await?;
            tx.commit().await?;
            row
        }
        Some(_) => return Err(tree::invalid()),
    };
    Ok(Json(tree::views(&s.db, &[row]).await?.remove(0)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    revision: i64,
}

/// Moves a node and what is under it to the recycle bin.
pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(q): Query<Revision>,
) -> FResult<Json<Value>> {
    let ws = i64::from(scope.workspace_id);
    if tree::node(&s.db, ws, id.into()).await?.is_none() {
        sources::entry(&s, &scope, id.into()).await?;
        return Err(readonly());
    }
    tree::authorized(&s.db, &scope, id.into(), Action::Delete).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = tree::node(&tx, ws, id.into())
        .await?
        .ok_or_else(tree::changed)?;
    if row.parent_id == 0 {
        return Err(tree::root_fixed());
    }
    if row.revision != q.revision || row.state != "active" {
        return Err(tree::changed());
    }
    let (batch, _) = tree::trash(&s, &tx, &[row], "trash", scope.user.id.into()).await?;
    tx.commit().await?;
    Ok(Json(json!({"batch_id": Id::from(batch)})))
}

pub async fn items(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(page): Query<Page>,
) -> FResult<Json<Value>> {
    scope.require("collaboration.read")?;
    let size = limit(&page)?;
    let after = page.after.map_or(0, i64::from);
    let ws = i64::from(scope.workspace_id);
    let id = i64::from(id);
    if tree::node(&s.db, ws, id).await?.is_none() {
        let (path, items, next) = sources::children(&s, &scope, id, after, size)
            .await?
            .ok_or_else(|| Failure::from(ApiError::missing()))?;
        let mut body = json!({"path": path, "items": items});
        if let Some(next) = next {
            body["next_after"] = json!(Id::from(next));
        }
        return Ok(Json(body));
    }
    let (row, _) = tree::authorized(&s.db, &scope, id, Action::Read).await?;
    if row.kind != "directory" || row.state != "active" {
        return Err(ApiError::missing().into());
    }
    let path = tree::path(&s.db, ws, id).await?;
    let rows = tree::children(&s.db, ws, id, after, size + 1).await?;
    let next = (rows.len() as u64 > size).then(|| Id::from(rows[size as usize - 1].id));
    let rows: Vec<_> = rows.into_iter().take(size as usize).collect();
    let mut body = json!({
        "path": path.iter().map(|n| json!({"id": Id::from(n.id), "name": tree::display_name(n)})).collect::<Vec<_>>(),
        "items": tree::views(&s.db, &rows).await?,
    });
    if let Some(next) = next {
        body["next_after"] = json!(next);
    }
    Ok(Json(body))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disposition {
    #[serde(default)]
    disposition: Option<String>,
}

impl Disposition {
    /// Whether the bytes download rather than show.
    pub(crate) fn attachment(&self) -> FResult<bool> {
        match self.disposition.as_deref() {
            None | Some("attachment") => Ok(true),
            Some("inline") => Ok(false),
            _ => Err(tree::invalid()),
        }
    }
}

/// The current content of a file (or a read-only file's bytes).
pub async fn content(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(q): Query<Disposition>,
    headers: HeaderMap,
) -> FResult<Response> {
    let ws = i64::from(scope.workspace_id);
    let attachment = q.attachment()?;
    let (name, asset, mime) = match tree::node(&s.db, ws, id.into()).await? {
        Some(_) => {
            let (row, _) = tree::authorized(&s.db, &scope, id.into(), Action::Read).await?;
            if row.kind != "file" || row.state != "active" {
                return Err(ApiError::missing().into());
            }
            let version = versions::Entity::find_by_id(row.current_version_id)
                .one(&s.db)
                .await?;
            let file = match version {
                Some(v) => files::Entity::find_by_id(v.file_id).one(&s.db).await?,
                None => None,
            };
            match file {
                Some(f) => (row.name, f.asset_id, f.mime),
                // A new empty file has no content yet.
                None => {
                    return Ok((
                        [
                            (
                                axum::http::header::CONTENT_TYPE,
                                "application/octet-stream".to_owned(),
                            ),
                            (axum::http::header::CONTENT_LENGTH, "0".to_owned()),
                            (
                                axum::http::header::CONTENT_DISPOSITION,
                                disposition(attachment, &row.name),
                            ),
                            (
                                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                                "nosniff".to_owned(),
                            ),
                        ],
                        Vec::<u8>::new(),
                    )
                        .into_response());
                }
            }
        }
        None => {
            let v = sources::virtual_file(&s, &scope, id.into())
                .await?
                .ok_or_else(|| Failure::from(ApiError::missing()))?;
            if v.source != sources::Source::Asset {
                let content = virtual_content(&s, &scope, &v).await?;
                return respond(content, &v.name, &v.mime, &headers, attachment).await;
            }
            (v.name, v.asset_id, v.mime)
        }
    };
    let backend = ArtifactStore::for_state(&s).await?;
    let content = store(&s, &backend).read_file(&s.db, ws, asset).await?;
    respond(content, &name, &mime, &headers, attachment).await
}

/// The bytes of a read-only file not kept as an asset: a pipeline
/// artifact out of the artifact store, or a document's Markdown.
pub(crate) async fn virtual_content(
    s: &AppState,
    scope: &Scope,
    v: &sources::Virtual,
) -> FResult<tempfile::NamedTempFile> {
    let ws = i64::from(scope.workspace_id);
    if v.source == sources::Source::Doc {
        let doc = sources::knowledge_doc(&s.db, scope, v.id)
            .await?
            .ok_or_else(|| Failure::from(ApiError::missing()))?;
        let copy =
            tempfile::NamedTempFile::new().map_err(|_| Failure::from(ApiError::missing()))?;
        tokio::fs::write(copy.path(), doc.body.as_bytes())
            .await
            .map_err(|_| Failure::from(ApiError::missing()))?;
        return Ok(copy);
    }
    artifact_content(s, ws, v.id).await
}

async fn artifact_content(s: &AppState, ws: i64, id: i64) -> FResult<tempfile::NamedTempFile> {
    use crate::entities::pipeline_artifacts as artifacts;
    let row = artifacts::Entity::find_by_id(id)
        .filter(artifacts::Column::WorkspaceId.eq(ws))
        .one(&s.db)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    let path = crate::pipelines::artifacts::available_path(s, &row).await?;
    let copy = tempfile::NamedTempFile::new().map_err(|_| Failure::from(ApiError::missing()))?;
    tokio::fs::copy(&path, copy.path())
        .await
        .map_err(|_| Failure::from(ApiError::missing()))?;
    Ok(copy)
}

/// A read-only file's current bytes, wherever they are kept.
pub(crate) async fn virtual_or_asset(
    s: &AppState,
    scope: &Scope,
    v: &sources::Virtual,
) -> FResult<tempfile::NamedTempFile> {
    if v.source != sources::Source::Asset {
        return virtual_content(s, scope, v).await;
    }
    let backend = ArtifactStore::for_state(s).await?;
    Ok(store(s, &backend)
        .read_file(&s.db, i64::from(scope.workspace_id), v.asset_id)
        .await?)
}

pub(crate) async fn respond(
    content: tempfile::NamedTempFile,
    name: &str,
    mime: &str,
    headers: &HeaderMap,
    attachment: bool,
) -> FResult<Response> {
    let name = name.to_owned();
    let mut response = crate::workflows::media::media_file_response(
        content,
        mime,
        headers,
        attachment.then_some(name.as_str()),
    )
    .await?;
    response.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    if !attachment && let Ok(value) = disposition(false, &name).parse() {
        response
            .headers_mut()
            .insert(axum::http::header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

fn disposition(attachment: bool, name: &str) -> String {
    let encoded: String = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "{}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}",
        if attachment { "attachment" } else { "inline" }
    )
}

/// An entry by path from a root (`a/b/c.txt`, names compared case-blind).
pub async fn by_path(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, root, raw)): Path<(String, Id, String)>,
) -> FResult<Json<Value>> {
    let ws = i64::from(scope.workspace_id);
    let (mut row, _) = tree::authorized(&s.db, &scope, root.into(), Action::Read).await?;
    if row.state != "active" {
        return Err(ApiError::missing().into());
    }
    if !raw.is_empty() {
        if row.kind != "directory"
            || row.parent_id != 0
            || raw.starts_with('/')
            || raw.ends_with('/')
            || raw.contains('\\')
        {
            return Err(tree::invalid());
        }
        let parts: Vec<&str> = raw.split('/').collect();
        if parts.len() > tree::MAX_DEPTH {
            return Err(tree::invalid());
        }
        for part in parts {
            let (_, key) = name::portable(part).ok_or_else(tree::invalid)?;
            if row.kind != "directory" {
                return Err(ApiError::missing().into());
            }
            row = tree::live_named(&s.db, ws, row.id, &key)
                .await?
                .ok_or_else(|| Failure::from(ApiError::missing()))?;
        }
    }
    Ok(Json(tree::views(&s.db, &[row]).await?.remove(0)))
}

/// Copy or move; the `Idempotency-Key` header makes a retry replay the result.
pub async fn operate(
    State(s): State<AppState>,
    scope: Scope,
    headers: HeaderMap,
    Json(request): Json<ops::Request>,
) -> FResult<Json<Value>> {
    scope.require("collaboration.read")?;
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        // Without a key a retry is a new operation.
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    Ok(Json(ops::run(&s, &scope, &key, request).await?))
}

/// Whether a `collab_files` row is a version in the tree the caller may not
/// read (another member's own files, or no longer current and live).
pub(crate) async fn hidden_version(
    conn: &impl sea_orm::ConnectionTrait,
    scope: &Scope,
    file: i64,
) -> FResult<Option<bool>> {
    let Some(version) = versions::Entity::find()
        .filter(versions::Column::FileId.eq(file))
        .one(conn)
        .await?
    else {
        return Ok(None);
    };
    let Some(row) = tree::node(conn, scope.workspace_id.into(), version.node_id).await? else {
        return Ok(Some(true));
    };
    let root = tree::root_of(conn, &row).await?;
    Ok(Some(!tree::allowed(scope, &root, Action::Read)))
}

/// Names of library files that are the current version of a live node the
/// caller reads, by `collab_files` id (for search hits).
pub(crate) async fn live_names(
    conn: &impl sea_orm::ConnectionTrait,
    scope: &Scope,
    ids: &[i64],
) -> FResult<std::collections::HashMap<i64, String>> {
    let mut out = std::collections::HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let found = versions::Entity::find()
        .filter(versions::Column::FileId.is_in(ids.to_vec()))
        .all(conn)
        .await?;
    // Library uploads not in the tree yet read like the workspace's files.
    let versioned: std::collections::HashSet<i64> = found.iter().map(|v| v.file_id).collect();
    if scope.require("collaboration.read").is_ok() {
        for f in files::Entity::find()
            .filter(files::Column::WorkspaceId.eq(i64::from(scope.workspace_id)))
            .filter(files::Column::Origin.eq("library"))
            .filter(
                files::Column::Id.is_in(
                    ids.iter()
                        .copied()
                        .filter(|id| !versioned.contains(id))
                        .collect::<Vec<_>>(),
                ),
            )
            .all(conn)
            .await?
        {
            out.insert(f.id, f.name);
        }
    }
    for v in found {
        let Some(row) = tree::node(conn, scope.workspace_id.into(), v.node_id).await? else {
            continue;
        };
        if row.state != "active" || row.current_version_id != v.id {
            continue;
        }
        let root = tree::root_of(conn, &row).await?;
        if tree::allowed(scope, &root, Action::Read) {
            out.insert(v.file_id, row.name);
        }
    }
    Ok(out)
}

/// Live library node names matching every word, as `collab_files` ids.
pub(crate) async fn named(
    conn: &impl sea_orm::ConnectionTrait,
    scope: &Scope,
    words: &[String],
) -> FResult<std::collections::HashMap<i64, String>> {
    let mut found = nodes::Entity::find()
        .filter(nodes::Column::WorkspaceId.eq(i64::from(scope.workspace_id)))
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::Kind.eq("file"))
        .filter(nodes::Column::CurrentVersionId.ne(0));
    for word in words {
        found = found.filter(nodes::Column::Name.like(format!("%{word}%")));
    }
    let rows = found.limit(50).all(conn).await?;
    let versions: Vec<i64> = rows.iter().map(|r| r.current_version_id).collect();
    let files: std::collections::HashMap<i64, i64> = versions::Entity::find()
        .filter(versions::Column::Id.is_in(versions))
        .all(conn)
        .await?
        .into_iter()
        .map(|v| (v.id, v.file_id))
        .collect();
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let root = tree::root_of(conn, &row).await?;
        if tree::allowed(scope, &root, Action::Read)
            && let Some(file) = files.get(&row.current_version_id)
        {
            out.insert(*file, row.name);
        }
    }
    Ok(out)
}
