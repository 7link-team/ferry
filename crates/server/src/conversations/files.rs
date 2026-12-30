use super::*;
use crate::{
    artifact_store::ArtifactStore,
    content_assets::{DEFAULT_QUOTA, PreparedAsset, Store},
    entities::{ai_chat_files as files, content_assets as assets},
};
use axum::{
    extract::{DefaultBodyLimit, Multipart, multipart::Field},
    http::HeaderMap,
    response::Response,
};
use std::collections::BTreeMap;

mod receipts;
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
        .merge(receipts::routes())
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
    data: Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    upload_with_receipt(s, scope, c, share, None, data).await
}

async fn upload_with_receipt(
    s: AppState,
    scope: Scope,
    c: conversations::Model,
    share: Option<Id>,
    receipt: Option<uuid::Uuid>,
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
    let backend = ArtifactStore::for_state(&s).await?;
    let storage = store(&s, &backend);
    let (name, mime, asset) =
        stage_upload(&storage, c.workspace_id, scope.user.id.into(), field).await?;
    let prepared = storage.prepare(c.workspace_id, asset.id).await?;
    let tx = crate::variables::transaction(&s, c.workspace_id.into()).await?;
    let scope = if receipt.is_some() {
        crate::accounts::workspace_admin::authorize(&tx, &scope, "conversations.run").await?
    } else {
        scope
    };
    let c = match share {
        Some(share) => super::shared::access(&tx, &scope, share).await?.1,
        None => find(&tx, &scope, c.id.into()).await?,
    };
    if c.state != "active" {
        return Err(conflict());
    }
    let receipt = receipt.map(|id| receipts::key(&c, scope.user.id, share, id));
    if let Some(key) = &receipt {
        if let Some(existing) = receipts::lookup(&tx, key).await? {
            let file = existing.ok_or_else(conflict)?;
            if file.asset_id != asset.id || file.name != name || file.mime != mime {
                return Err(conflict());
            }
            return Ok((StatusCode::OK, Json(view(&file))));
        }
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
    if let Some(key) = receipt {
        receipts::record(&tx, key, Some(file.id)).await?;
    }
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view(&file))))
}
async fn stage_upload(
    storage: &Store<'_>,
    workspace: i64,
    actor: i64,
    field: Field<'_>,
) -> Result<(String, String, assets::Model)> {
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
    use futures::TryStreamExt;
    let reader = Box::pin(field.map_err(|_| invalid()));
    let asset = storage
        .stage_stream(workspace, reader, &mime, 0, "conversation-upload", actor)
        .await?;
    Ok((name, mime, asset))
}

pub(super) struct ExternalUpload {
    backend: ArtifactStore,
    row: files::Model,
}

impl ExternalUpload {
    pub(super) async fn stage(
        s: &AppState,
        room: &conversations::Model,
        field: Field<'_>,
    ) -> Result<Self> {
        let backend = ArtifactStore::for_state(s).await?;
        let (name, mime, asset) =
            stage_upload(&store(s, &backend), room.workspace_id, 0, field).await?;
        Ok(Self {
            backend,
            row: files::Model {
                id: s.next_id()?.into(),
                workspace_id: room.workspace_id,
                conversation_id: room.id,
                owner_id: 0,
                asset_id: asset.id,
                size: asset.size,
                name,
                mime,
                created_at: db::now(),
            },
        })
    }

    pub(super) async fn prepare(&self, s: &AppState) -> Result<PreparedAsset> {
        store(s, &self.backend)
            .prepare(self.row.workspace_id, self.row.asset_id)
            .await
    }

    pub(super) fn attachment(&self) -> Attachment {
        Attachment {
            name: self.row.name.clone(),
            file_id: Some(self.row.id.into()),
            mime: self.row.mime.clone(),
            size: self.row.size as u64,
            ..Attachment::default()
        }
    }

    pub(super) async fn matches(
        &self,
        conn: &impl ConnectionTrait,
        previous: &[Attachment],
    ) -> Result<bool> {
        let [attachment] = previous else {
            return Ok(false);
        };
        let Some(file_id) = attachment.file_id else {
            return Ok(false);
        };
        let file = files::Entity::find_by_id(file_id)
            .filter(files::Column::ConversationId.eq(self.row.conversation_id))
            .one(conn)
            .await?;
        Ok(file.is_some_and(|file| {
            file.asset_id == self.row.asset_id
                && file.name == self.row.name
                && file.mime == self.row.mime
        }))
    }

    pub(super) async fn attach(
        &self,
        s: &AppState,
        tx: &sea_orm::DatabaseTransaction,
        prepared: &PreparedAsset,
    ) -> Result<()> {
        prepared
            .attach(
                &store(s, &self.backend),
                tx,
                "conversation_file",
                self.row.id,
            )
            .await?;
        files::Entity::insert(self.row.clone().into_active_model())
            .exec(tx)
            .await?;
        Ok(())
    }
}

pub(super) struct PreparedFiles {
    backend: ArtifactStore,
    rows: Vec<files::Model>,
    assets: Vec<(PreparedAsset, Vec<i64>)>,
}

impl PreparedFiles {
    pub(super) async fn attach(
        &self,
        s: &AppState,
        tx: &sea_orm::DatabaseTransaction,
    ) -> Result<Vec<Attachment>> {
        let storage = store(s, &self.backend);
        for (asset, ids) in &self.assets {
            asset
                .attach_many(&storage, tx, "conversation_file", ids)
                .await?;
        }
        let mut attachments = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            files::Entity::insert(row.clone().into_active_model())
                .exec(tx)
                .await?;
            attachments.push(Attachment {
                name: row.name.clone(),
                text: String::new(),
                file_id: Some(row.id.into()),
                mime: row.mime.clone(),
                size: row.size as u64,
            });
        }
        Ok(attachments)
    }
}

/// Stages and verifies an Agent's output before taking the workspace write lock.
pub(super) async fn prepare_produced(
    s: &AppState,
    turn: &turns::Model,
    produced: &[crate::workflows::agent_files::Collected],
) -> Result<PreparedFiles> {
    let backend = ArtifactStore::for_state(s).await?;
    let storage = store(s, &backend);
    let mut rows = Vec::with_capacity(produced.len());
    let mut files_by_asset = BTreeMap::<i64, Vec<i64>>::new();
    for file in produced {
        let mime = match file.mime {
            "image/svg+xml" | "text/html" | "application/xhtml+xml" => "application/octet-stream",
            mime => mime,
        };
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
        let id = s.next_id()?.into();
        rows.push(files::Model {
            id,
            workspace_id: turn.workspace_id,
            conversation_id: turn.conversation_id,
            owner_id: turn.owner_id,
            asset_id: asset.id,
            size: asset.size,
            name: file.name.clone(),
            mime: mime.to_owned(),
            created_at: db::now(),
        });
        files_by_asset.entry(asset.id).or_default().push(id);
    }
    // Equal contents share a lease. Prepare assets in ID order so overlapping
    // batches acquire their leases in the same order.
    let mut assets = Vec::with_capacity(files_by_asset.len());
    for (asset_id, ids) in files_by_asset {
        assets.push((storage.prepare(turn.workspace_id, asset_id).await?, ids));
    }
    Ok(PreparedFiles {
        backend,
        rows,
        assets,
    })
}

#[cfg(test)]
pub(crate) async fn produced(
    s: &AppState,
    turn: &turns::Model,
    file: &crate::workflows::agent_files::Collected,
) -> Result<Attachment> {
    let prepared = prepare_produced(s, turn, std::slice::from_ref(file)).await?;
    let tx = sea_orm::TransactionTrait::begin(&s.db).await?;
    let mut attachments = prepared.attach(s, &tx).await?;
    tx.commit().await?;
    Ok(attachments.remove(0))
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
    remove_in(&tx, &conversation, scope.user.id, file).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn remove_in(
    tx: &sea_orm::DatabaseTransaction,
    conversation: &conversations::Model,
    user: Id,
    file: Id,
) -> Result<()> {
    if serde_json::from_str::<Value>(&conversation.config)
        .ok()
        .and_then(|v| v["appearance"]["image"].as_str().map(str::to_owned))
        .as_deref()
        == Some(file.to_string().as_str())
    {
        return Err(conflict());
    }
    let id = Id::from(conversation.id);
    let f = resolve(tx, conversation.workspace_id.into(), id, file).await?;
    if f.owner_id != i64::from(user) {
        return Err(ApiError::missing());
    }
    // Only unsent draft uploads can be removed independently of their conversation.
    let needle = format!("\"file_id\":\"{}\"", file);
    if super::queue::references_file(tx, id, &needle).await?
        || turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .filter(turns::Column::Attachments.contains(&needle))
            .count(tx)
            .await?
            > 0
        || crate::entities::ai_chat_messages::Entity::find()
            .filter(crate::entities::ai_chat_messages::Column::ConversationId.eq(id))
            .filter(crate::entities::ai_chat_messages::Column::Attachments.contains(&needle))
            .count(tx)
            .await?
            > 0
    {
        return Err(conflict());
    }
    crate::content_assets::detach_reference(
        tx,
        f.workspace_id,
        f.asset_id,
        "conversation_file",
        f.id,
    )
    .await?;
    files::Entity::delete_by_id(file).exec(tx).await?;
    Ok(())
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
pub(super) async fn detach_all(
    tx: &sea_orm::DatabaseTransaction,
    workspace: Id,
    id: Id,
) -> Result<()> {
    receipts::forget(tx, workspace, id).await?;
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
