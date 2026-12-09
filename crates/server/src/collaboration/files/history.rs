//! A file's versions: every saved content of a file in the tree, newest
//! first, to look at, download, or restore as a new current version. A
//! knowledge base document listed in the tree shows its document history
//! (read-only here; it is restored in the knowledge base).
//!
//! - `GET /files/{id}/versions`
//! - `GET /files/{id}/versions/{version}/content`
//! - `POST /files/{id}/versions/{version}/restore` (`{"revision": n}`)
use super::{Disposition, FResult, Failure, respond, sources, tree};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    collaboration::knowledge::store,
    entities::{
        collab_files as files, file_versions as versions, knowledge_doc_versions as doc_versions,
        users,
    },
    error::{ApiError, Json, Path, Query},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::HeaderMap, response::Response};
use sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use tree::Action;

async fn names(db: &impl sea_orm::ConnectionTrait, ids: Vec<i64>) -> FResult<HashMap<i64, String>> {
    Ok(users::Entity::find()
        .filter(users::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|u| (u.id, u.name))
        .collect())
}

/// Versions of a file, newest first; `restorable` when the caller may restore one.
pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> FResult<Json<Value>> {
    let ws = i64::from(scope.workspace_id);
    let id = i64::from(id);
    if tree::node(&s.db, ws, id).await?.is_some() {
        let (row, _) = tree::authorized(&s.db, &scope, id, Action::Read).await?;
        if row.kind != "file" {
            return Err(tree::invalid());
        }
        let rows = versions::Entity::find()
            .filter(versions::Column::WorkspaceId.eq(ws))
            .filter(versions::Column::NodeId.eq(row.id))
            .order_by_desc(versions::Column::Number)
            .all(&s.db)
            .await?;
        let sizes: HashMap<i64, (i64, String)> = files::Entity::find()
            .filter(files::Column::Id.is_in(rows.iter().map(|v| v.file_id).collect::<Vec<_>>()))
            .all(&s.db)
            .await?
            .into_iter()
            .map(|f| (f.id, (f.size, f.mime)))
            .collect();
        let people = names(&s.db, rows.iter().map(|v| v.created_by).collect()).await?;
        let restorable = tree::authorized(&s.db, &scope, id, Action::Update)
            .await
            .is_ok();
        let items: Vec<Value> = rows
            .iter()
            .map(|v| {
                let (size, mime) = sizes.get(&v.file_id).cloned().unwrap_or_default();
                json!({
                    "id": Id::from(v.id), "number": v.number, "current": v.id == row.current_version_id,
                    "created_at": tree::iso(v.created_at), "created_by_name": people.get(&v.created_by),
                    "size": size, "mime": mime,
                })
            })
            .collect();
        return Ok(Json(
            json!({"items": items, "restorable": restorable, "revision": row.revision}),
        ));
    }
    let file = sources::virtual_file(&s, &scope, id)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    if file.source != sources::Source::Doc {
        // Read-only files elsewhere keep only what they are now.
        return Ok(Json(json!({"items": [{
            "id": Id::from(file.id), "number": 1, "current": true, "created_at": tree::iso(file.created_at),
            "size": file.size, "mime": file.mime,
        }], "restorable": false})));
    }
    let doc = sources::knowledge_doc(&s.db, &scope, id)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    let rows: Vec<doc_versions::Model> = doc_versions::Entity::find()
        .filter(doc_versions::Column::WorkspaceId.eq(ws))
        .filter(doc_versions::Column::DocId.eq(doc.id))
        .order_by_desc(doc_versions::Column::CreatedAt)
        .order_by_desc(doc_versions::Column::Id)
        .all(&s.db)
        .await?
        .into_iter()
        .filter(|v| !v.body.trim().is_empty())
        .collect();
    let people = names(
        &s.db,
        rows.iter()
            .map(|v| v.created_by)
            .chain([doc.updated_by])
            .collect(),
    )
    .await?;
    let count = rows.len() as i64 + 1;
    let mut items = vec![json!({
        "id": Id::from(doc.id), "number": count, "current": true, "created_at": tree::iso(doc.updated_at),
        "created_by_name": people.get(&doc.updated_by), "size": doc.body.len(), "mime": "text/markdown",
    })];
    items.extend(rows.iter().enumerate().map(|(n, v)| json!({
        "id": Id::from(v.id), "number": count - 1 - n as i64, "current": false, "created_at": tree::iso(v.created_at),
        "created_by_name": people.get(&v.created_by), "size": v.body.len(), "mime": "text/markdown",
    })));
    Ok(Json(json!({"items": items, "restorable": false})))
}

/// The bytes of one version.
pub async fn content(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, version)): Path<(String, Id, Id)>,
    Query(q): Query<Disposition>,
    headers: HeaderMap,
) -> FResult<Response> {
    let ws = i64::from(scope.workspace_id);
    let (id, version) = (i64::from(id), i64::from(version));
    let attachment = q.attachment()?;
    if tree::node(&s.db, ws, id).await?.is_some() {
        let (row, _) = tree::authorized(&s.db, &scope, id, Action::Read).await?;
        let v = versions::Entity::find_by_id(version)
            .filter(versions::Column::WorkspaceId.eq(ws))
            .filter(versions::Column::NodeId.eq(row.id))
            .one(&s.db)
            .await?
            .ok_or_else(|| Failure::from(ApiError::missing()))?;
        let f = files::Entity::find_by_id(v.file_id)
            .one(&s.db)
            .await?
            .ok_or_else(|| Failure::from(ApiError::missing()))?;
        let backend = ArtifactStore::for_state(&s).await?;
        let bytes = store(&s, &backend).read_file(&s.db, ws, f.asset_id).await?;
        return respond(bytes, &row.name, &f.mime, &headers, attachment).await;
    }
    let file = sources::virtual_file(&s, &scope, id)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    if version == file.id {
        let bytes = super::virtual_or_asset(&s, &scope, &file).await?;
        return respond(bytes, &file.name, &file.mime, &headers, attachment).await;
    }
    if file.source != sources::Source::Doc {
        return Err(ApiError::missing().into());
    }
    let v = doc_versions::Entity::find_by_id(version)
        .filter(doc_versions::Column::WorkspaceId.eq(ws))
        .filter(doc_versions::Column::DocId.eq(file.id))
        .one(&s.db)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    let copy = tempfile::NamedTempFile::new().map_err(|_| Failure::from(ApiError::missing()))?;
    tokio::fs::write(copy.path(), v.body.as_bytes())
        .await
        .map_err(|_| Failure::from(ApiError::missing()))?;
    respond(copy, &file.name, "text/markdown", &headers, attachment).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restore {
    revision: i64,
}

/// Makes an earlier version's content the file's new current version; the
/// versions in between stay.
pub async fn restore(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, version)): Path<(String, Id, Id)>,
    Json(body): Json<Restore>,
) -> FResult<Json<Value>> {
    let ws = i64::from(scope.workspace_id);
    let (id, version) = (i64::from(id), i64::from(version));
    if tree::node(&s.db, ws, id).await?.is_none() {
        sources::entry(&s, &scope, id).await?;
        return Err(super::readonly());
    }
    tree::authorized(&s.db, &scope, id, Action::Update).await?;
    let backend = ArtifactStore::for_state(&s).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = tree::node(&tx, ws, id).await?.ok_or_else(tree::changed)?;
    if row.revision != body.revision || row.state != "active" || row.kind != "file" {
        return Err(tree::changed());
    }
    let v = versions::Entity::find_by_id(version)
        .filter(versions::Column::WorkspaceId.eq(ws))
        .filter(versions::Column::NodeId.eq(row.id))
        .one(&tx)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    if v.id == row.current_version_id {
        tx.commit().await?;
        return Ok(Json(tree::views(&s.db, &[row]).await?.remove(0)));
    }
    let old = files::Entity::find_by_id(v.file_id)
        .one(&tx)
        .await?
        .ok_or_else(tree::changed)?;
    let user = i64::from(scope.user.id);
    let file = files::Model {
        id: s.next_id()?.into(),
        workspace_id: ws,
        owner_id: user,
        asset_id: old.asset_id,
        size: old.size,
        name: row.name.clone(),
        mime: old.mime,
        created_at: crate::db::now(),
        origin: "library".into(),
    };
    store(&s, &backend)
        .attach(&tx, ws, old.asset_id, "collab_file", file.id)
        .await?;
    files::Entity::insert(file.clone().into_active_model())
        .exec(&tx)
        .await?;
    let row = tree::add_version(&s, &tx, &row, &file, v.id, user).await?;
    tx.commit().await?;
    Ok(Json(tree::views(&s.db, &[row]).await?.remove(0)))
}
