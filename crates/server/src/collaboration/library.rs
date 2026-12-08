//! `GET /files`: the workspace file library — every file people and Agents
//! uploaded, wherever it was: straight to the library, into a description or
//! document, or into a conversation the caller reads. Library uploads stay
//! until deleted; others go with what used them.
use super::api::invalid;
use super::knowledge::file_used;
use crate::{
    accounts::workspace::Scope,
    entities::{
        ai_chat_files as chat_files, ai_conversations as conversations, collab_files as files,
        knowledge_index as index, users,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const MAX_PAGE: u64 = 100;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Params {
    /// Part of the name.
    #[serde(default)]
    q: String,
    /// `library`, `item` (descriptions and documents) or `conversation`.
    #[serde(default)]
    source: String,
    #[serde(default)]
    page: Option<u64>,
    #[serde(default)]
    page_size: Option<u64>,
}

struct Row {
    id: i64,
    source: &'static str,
    name: String,
    mime: String,
    size: i64,
    created_at: i64,
    owner_id: i64,
    url: String,
    conversation_id: i64,
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let q = params.q.trim();
    if q.chars().count() > 200
        || !["", "library", "item", "conversation"].contains(&params.source.as_str())
    {
        return Err(invalid());
    }
    let page = params.page.unwrap_or(1).max(1);
    let size = params.page_size.unwrap_or(50).clamp(1, MAX_PAGE);
    // Enough of each source's newest to fill this page after merging.
    let take = page * size;
    let ws = scope.workspace_id;
    let pattern = format!("%{q}%");
    let mut rows: Vec<Row> = Vec::new();
    let mut total = 0;
    if params.source != "conversation" {
        let mut found = files::Entity::find().filter(files::Column::WorkspaceId.eq(ws));
        match params.source.as_str() {
            "library" => found = found.filter(files::Column::Origin.eq("library")),
            "item" => found = found.filter(files::Column::Origin.ne("library")),
            _ => {}
        }
        if !q.is_empty() {
            found = found.filter(files::Column::Name.like(pattern.clone()));
        }
        total += found.clone().count(&s.db).await?;
        for f in found
            .order_by_desc(files::Column::CreatedAt)
            .order_by_desc(files::Column::Id)
            .limit(take)
            .all(&s.db)
            .await?
        {
            rows.push(Row {
                id: f.id,
                source: if f.origin == "library" {
                    "library"
                } else {
                    "item"
                },
                url: format!("/api/workspaces/{ws}/collaboration-files/{}", f.id),
                name: f.name,
                mime: f.mime,
                size: f.size,
                created_at: f.created_at,
                owner_id: f.owner_id,
                conversation_id: 0,
            });
        }
    }
    if params.source.is_empty() || params.source == "conversation" {
        let rooms = crate::conversations::readable_ids(&s.db, &scope).await?;
        if !rooms.is_empty() {
            let mut found = chat_files::Entity::find()
                .filter(chat_files::Column::WorkspaceId.eq(ws))
                .filter(chat_files::Column::ConversationId.is_in(rooms));
            if !q.is_empty() {
                found = found.filter(chat_files::Column::Name.like(pattern));
            }
            total += found.clone().count(&s.db).await?;
            for f in found
                .order_by_desc(chat_files::Column::CreatedAt)
                .order_by_desc(chat_files::Column::Id)
                .limit(take)
                .all(&s.db)
                .await?
            {
                rows.push(Row {
                    id: f.id,
                    source: "conversation",
                    url: format!(
                        "/api/workspaces/{ws}/conversations/{}/files/{}",
                        f.conversation_id, f.id
                    ),
                    name: f.name,
                    mime: f.mime,
                    size: f.size,
                    created_at: f.created_at,
                    owner_id: f.owner_id,
                    conversation_id: f.conversation_id,
                });
            }
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse((r.created_at, r.id)));
    let rows: Vec<Row> = rows
        .into_iter()
        .skip(((page - 1) * size) as usize)
        .take(size as usize)
        .collect();
    let names: HashMap<i64, String> = users::Entity::find()
        .filter(users::Column::Id.is_in(rows.iter().map(|r| r.owner_id).collect::<Vec<_>>()))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|u| (u.id, u.name))
        .collect();
    let titles: HashMap<i64, String> = conversations::Entity::find()
        .filter(
            conversations::Column::Id.is_in(
                rows.iter()
                    .map(|r| r.conversation_id)
                    .filter(|c| *c != 0)
                    .collect::<Vec<_>>(),
            ),
        )
        .all(&s.db)
        .await?
        .into_iter()
        .map(|c| (c.id, c.title))
        .collect();
    // Whether semantic search has read the file (library and item files only).
    let indexed: HashMap<i64, String> = index::Entity::find()
        .filter(index::Column::WorkspaceId.eq(ws))
        .filter(index::Column::SourceKind.eq("file"))
        .filter(
            index::Column::SourceId.is_in(
                rows.iter()
                    .filter(|r| r.source != "conversation")
                    .map(|r| r.id)
                    .collect::<Vec<_>>(),
            ),
        )
        .all(&s.db)
        .await?
        .into_iter()
        .map(|i| (i.source_id, i.state))
        .collect();
    Ok(Json(json!({
        "items": rows.iter().map(|r| json!({
            "id": Id::from(r.id),
            "source": r.source,
            "name": r.name,
            "mime": r.mime,
            "size": r.size,
            "created_at": r.created_at,
            "owner_id": Id::from(r.owner_id),
            "owner_name": names.get(&r.owner_id),
            "url": r.url,
            "conversation_id": Id::from(r.conversation_id),
            "conversation_title": titles.get(&r.conversation_id),
            "index_state": (r.source != "conversation").then(|| indexed.get(&r.id).cloned()).flatten(),
        })).collect::<Vec<_>>(),
        "total": total,
        "page": page,
        "page_size": size,
    })))
}

/// Deletes a library or description file nothing uses any more. A file
/// still embedded or linked somewhere is refused, so no link breaks.
pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, file)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let f = files::Entity::find_by_id(file)
        .filter(files::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    if file_used(&s.db, &f).await? {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("collaboration.file_in_use"),
        ));
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    crate::content_assets::detach_reference(&tx, f.workspace_id, f.asset_id, "collab_file", f.id)
        .await?;
    files::Entity::delete_by_id(f.id).exec(&tx).await?;
    super::search::forget(&tx, f.workspace_id, "file", f.id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
