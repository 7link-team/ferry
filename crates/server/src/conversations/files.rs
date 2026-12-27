use super::*;
use crate::{
    artifact_store::ArtifactStore,
    content_assets::{DEFAULT_QUOTA, Store},
    entities::ai_chat_files as files,
};
use axum::{
    extract::{DefaultBodyLimit, Multipart},
    http::HeaderMap,
    response::Response,
};
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/{workspace}/conversations/{id}/files",
            post(upload).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/conversations/{id}/files/{file}",
            get(download).delete(remove),
        )
}
fn store<'a>(s: &'a AppState, backend: &'a ArtifactStore) -> Store<'a> {
    Store {
        db: &s.db,
        backend,
        vault: &s.vault,
        ids: &s.ids,
        quota: DEFAULT_QUOTA,
    }
}
pub(super) fn view(f: &files::Model) -> Value {
    json!({"file_id":Id::from(f.id),"name":f.name,"mime":f.mime,"size":f.size})
}
async fn upload(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    data: Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.run")?;
    let c = find(&s.db, &scope, id).await?;
    upload_room(s, scope, c, None, data).await
}

pub(super) async fn upload_room(
    s: AppState,
    scope: Scope,
    c: conversations::Model,
    share: Option<Id>,
    mut data: Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    if c.state != "active" {
        return Err(conflict());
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
    let declared_audio = field
        .content_type()
        .is_some_and(|mime| mime.split(';').next() == Some("audio/webm"));
    if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    // MIME comes from a bounded extension mapping, never arbitrary browser headers.
    let guessed = mime_guess::from_path(&name)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    let mime = match guessed.as_str() {
        "video/webm" if declared_audio => "audio/webm".to_owned(),
        "image/svg+xml" | "text/html" | "application/xhtml+xml" => {
            "application/octet-stream".to_owned()
        }
        _ => guessed,
    };
    let backend = ArtifactStore::for_state(&s).await?;
    let storage = store(&s, &backend);
    use futures::TryStreamExt;
    let reader = Box::pin(field.map_err(|_| invalid()));
    let asset = storage
        .stage_stream(
            c.workspace_id,
            reader,
            &mime,
            0,
            "conversation-upload",
            scope.user.id.into(),
        )
        .await?;
    let prepared = storage.prepare(c.workspace_id, asset.id).await?;
    let tx = crate::variables::transaction(&s, c.workspace_id.into()).await?;
    let c = match share {
        Some(share) => super::shared::access(&tx, &scope, share).await?.1,
        None => find(&tx, &scope, c.id.into()).await?,
    };
    if c.state != "active" {
        return Err(conflict());
    }
    let file = files::Model {
        id: s.next_id()?.into(),
        workspace_id: c.workspace_id,
        conversation_id: c.id,
        owner_id: scope.user.id.into(),
        asset_id: asset.id,
        size: asset.size,
        name,
        mime,
        created_at: db::now(),
    };
    prepared
        .attach(&storage, &tx, "conversation_file", file.id)
        .await?;
    files::Entity::insert(file.clone().into_active_model())
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view(&file))))
}
/// A file an Agent produced in a turn, stored as a conversation file owned by
/// the turn's sender. Active document types download instead of rendering.
pub(crate) async fn produced(
    s: &AppState,
    turn: &turns::Model,
    file: &crate::workflows::agent_files::Collected,
) -> Result<Attachment> {
    let mime = match file.mime {
        "image/svg+xml" | "text/html" | "application/xhtml+xml" => "application/octet-stream",
        mime => mime,
    };
    let backend = ArtifactStore::for_state(s).await?;
    let storage = store(s, &backend);
    let asset = storage
        .stage_file(
            turn.workspace_id,
            file.content.as_ref(),
            mime,
            0,
            "conversation-agent-file",
            turn.owner_id,
        )
        .await?;
    let row = files::Model {
        id: s.next_id()?.into(),
        workspace_id: turn.workspace_id,
        conversation_id: turn.conversation_id,
        owner_id: turn.owner_id,
        asset_id: asset.id,
        size: asset.size,
        name: file.name.clone(),
        mime: mime.to_owned(),
        created_at: db::now(),
    };
    let prepared = storage.prepare(row.workspace_id, row.asset_id).await?;
    let tx = sea_orm::TransactionTrait::begin(&s.db).await?;
    prepared
        .attach(&storage, &tx, "conversation_file", row.id)
        .await?;
    files::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(Attachment {
        name: row.name,
        text: String::new(),
        file_id: Some(row.id.into()),
        mime: row.mime,
        size: row.size as u64,
    })
}
pub(crate) async fn resolve(
    conn: &impl ConnectionTrait,
    workspace: Id,
    conversation: Id,
    file: Id,
) -> Result<files::Model> {
    files::Entity::find_by_id(file)
        .filter(files::Column::WorkspaceId.eq(workspace))
        .filter(files::Column::ConversationId.eq(conversation))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
#[derive(Deserialize)]
pub(super) struct Download {
    #[serde(default)]
    download: bool,
}
async fn download(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, file)): Path<(String, Id, Id)>,
    Query(query): Query<Download>,
    headers: HeaderMap,
) -> Result<Response> {
    find(&s.db, &scope, id).await?;
    let f = resolve(&s.db, scope.workspace_id, id, file).await?;
    // Keep asset references for retention/cleanup, but a withdrawn message must
    // not leave an otherwise unshared attachment downloadable by its old URL.
    if withdrawn(&s.db, id, file).await? {
        return Err(ApiError::missing());
    }
    respond(&s, f, query, headers).await
}

pub(crate) async fn withdrawn(conn: &impl ConnectionTrait, id: Id, file: Id) -> Result<bool> {
    let messages = references(conn, id, file).await?;
    Ok(!messages.is_empty()
        && messages
            .iter()
            .all(|message| message.retracted_at.is_some()))
}

/// The same for several files at once, with one read of the conversation's attachments.
pub(crate) async fn withdrawn_among(
    conn: &impl ConnectionTrait,
    id: Id,
    wanted: &std::collections::HashSet<i64>,
) -> Result<std::collections::HashSet<i64>> {
    use crate::entities::ai_chat_messages as chat;
    if wanted.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<(String, Option<i64>)> = chat::Entity::find()
        .select_only()
        .columns([chat::Column::Attachments, chat::Column::RetractedAt])
        .filter(chat::Column::ConversationId.eq(id))
        .filter(if wanted.len() <= 20 {
            // Few files, as for almost every review: only their messages leave the database.
            wanted.iter().fold(sea_orm::Condition::any(), |any, file| {
                any.add(
                    chat::Column::Attachments
                        .contains(format!("\"file_id\":\"{}\"", Id::from(*file))),
                )
            })
        } else {
            sea_orm::Condition::all().add(chat::Column::Attachments.contains("\"file_id\""))
        })
        .into_tuple()
        .all(conn)
        .await?;
    let (mut withdrawn, mut shown) = (
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    );
    for (attachments, retracted) in rows {
        let attachments: Vec<super::Attachment> =
            serde_json::from_str(&attachments).map_err(|_| super::invalid())?;
        for file in attachments.into_iter().filter_map(|item| item.file_id) {
            let file = i64::from(file);
            if wanted.contains(&file) {
                if retracted.is_some() {
                    withdrawn.insert(file);
                } else {
                    shown.insert(file);
                }
            }
        }
    }
    withdrawn.retain(|file| !shown.contains(file));
    Ok(withdrawn)
}

pub(crate) async fn references(
    conn: &impl ConnectionTrait,
    id: Id,
    file: Id,
) -> Result<Vec<crate::entities::ai_chat_messages::Model>> {
    use crate::entities::ai_chat_messages as chat;
    Ok(chat::Entity::find()
        .filter(chat::Column::ConversationId.eq(id))
        .filter(chat::Column::Attachments.contains(format!("\"file_id\":\"{file}\"")))
        .all(conn)
        .await?)
}

pub(super) async fn respond(
    s: &AppState,
    f: files::Model,
    query: Download,
    headers: HeaderMap,
) -> Result<Response> {
    let backend = ArtifactStore::for_state(s).await?;
    let content = store(s, &backend)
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
async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, file)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let conversation = find(&tx, &scope, id).await?;
    if serde_json::from_str::<Value>(&conversation.config)
        .ok()
        .and_then(|v| v["appearance"]["image"].as_str().map(str::to_owned))
        .as_deref()
        == Some(file.to_string().as_str())
    {
        return Err(conflict());
    }
    let f = resolve(&tx, scope.workspace_id, id, file).await?;
    if f.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    // Only unsent draft uploads can be removed independently of their conversation.
    let needle = format!("\"file_id\":\"{}\"", file);
    if super::queue::references_file(&tx, id, &needle).await?
        || turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .filter(turns::Column::Attachments.contains(&needle))
            .count(&tx)
            .await?
            > 0
        || crate::entities::ai_chat_messages::Entity::find()
            .filter(crate::entities::ai_chat_messages::Column::ConversationId.eq(id))
            .filter(crate::entities::ai_chat_messages::Column::Attachments.contains(&needle))
            .count(&tx)
            .await?
            > 0
    {
        return Err(conflict());
    }
    crate::content_assets::detach_reference(
        &tx,
        f.workspace_id,
        f.asset_id,
        "conversation_file",
        f.id,
    )
    .await?;
    files::Entity::delete_by_id(file).exec(&tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
pub(super) async fn canonicalize(
    s: &AppState,
    scope: &Scope,
    id: Id,
    attachments: &mut [Attachment],
) -> Result<()> {
    // Plain messages never touch file storage, so they work even while it is unavailable.
    if attachments.iter().all(|a| a.file_id.is_none()) {
        for a in attachments.iter_mut() {
            a.mime.clear();
            a.size = 0;
        }
        return Ok(());
    }
    let backend = ArtifactStore::for_state(s).await?;
    let mut text_budget = ferry_protocol::resources::byte_limit(
        crate::accounts::resource_policy::load(&s.db)
            .await?
            .agent_prompt_bytes,
    );
    for a in attachments {
        if let Some(file) = a.file_id {
            let f = resolve(&s.db, scope.workspace_id, id, file).await?;
            a.name = f.name;
            a.mime = f.mime;
            a.size = f.size as u64;
            a.text.clear();
            if u64::try_from(f.size).is_ok_and(|size| size <= text_budget as u64)
                && (a.mime.starts_with("text/")
                    || matches!(
                        a.mime.as_str(),
                        "application/json" | "application/yaml" | "application/toml"
                    ))
            {
                let bytes = store(s, &backend)
                    .read_bytes(&s.db, f.workspace_id, f.asset_id)
                    .await?;
                if let Ok(text) = String::from_utf8(bytes) {
                    if !text.contains('\0') {
                        text_budget -= text.len();
                        a.text = text;
                    }
                }
            }
        } else {
            a.mime.clear();
            a.size = 0;
        }
    }
    Ok(())
}
pub(super) async fn validate_refs(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
    attachments: &[Attachment],
) -> Result<()> {
    for a in attachments {
        if let Some(file) = a.file_id {
            resolve(conn, scope.workspace_id, id, file).await?;
        }
    }
    Ok(())
}
/// Removes a conversation's file references (database only; the bytes are
/// cleaned up later), so deleting a conversation never needs file storage.
pub(super) async fn detach_all(tx: &sea_orm::DatabaseTransaction, id: Id) -> Result<()> {
    for f in files::Entity::find()
        .filter(files::Column::ConversationId.eq(id))
        .all(tx)
        .await?
    {
        crate::content_assets::detach_reference(
            tx,
            f.workspace_id,
            f.asset_id,
            "conversation_file",
            f.id,
        )
        .await?;
    }
    files::Entity::delete_many()
        .filter(files::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}
