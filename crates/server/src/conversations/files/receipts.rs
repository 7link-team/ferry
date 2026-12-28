use super::*;
use crate::entities::{ai_chat_drafts as drafts, ai_chat_upload_receipts as receipts};
use axum::Extension;
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Route {
    Owned,
    Shared,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/{workspace}/conversations/{id}/file-uploads/{upload}",
            get(status)
                .post(upload)
                .delete(cancel)
                .layer(Extension(Route::Owned)),
        )
        .route(
            "/{workspace}/shared-channels/{id}/file-uploads/{upload}",
            get(status)
                .post(upload)
                .delete(cancel)
                .layer(Extension(Route::Shared)),
        )
        .layer(DefaultBodyLimit::disable())
}

impl Route {
    async fn room(
        self,
        conn: &impl ConnectionTrait,
        scope: &Scope,
        id: Id,
    ) -> Result<conversations::Model> {
        scope.require("conversations.run")?;
        match self {
            Self::Owned => find(conn, scope, id).await,
            Self::Shared => Ok(super::super::shared::access(conn, scope, id).await?.1),
        }
    }

    fn share(self, id: Id) -> Option<Id> {
        match self {
            Self::Owned => None,
            Self::Shared => Some(id),
        }
    }
}

fn upload_id(raw: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(raw).map_err(|_| invalid())?;
    if id.get_version_num() != 4 || id.hyphenated().to_string() != raw {
        return Err(invalid());
    }
    Ok(id)
}

pub(super) type Key = (i64, i64, i64, i64, String);

pub(super) fn key(room: &conversations::Model, owner: Id, share: Option<Id>, upload: Uuid) -> Key {
    (
        room.workspace_id,
        room.id,
        owner.into(),
        share.map(i64::from).unwrap_or(0),
        upload.to_string(),
    )
}

/// None means the request has never been recorded, Some(None) is terminal.
pub(super) async fn lookup(
    tx: &DatabaseTransaction,
    key: &Key,
) -> Result<Option<Option<files::Model>>> {
    let Some(receipt) = receipts::Entity::find_by_id(key.clone()).one(tx).await? else {
        return Ok(None);
    };
    let file = match receipt.file_id {
        Some(id) => {
            files::Entity::find_by_id(id)
                .filter(files::Column::WorkspaceId.eq(key.0))
                .filter(files::Column::ConversationId.eq(key.1))
                .filter(files::Column::OwnerId.eq(key.2))
                .one(tx)
                .await?
        }
        None => None,
    };
    Ok(Some(file))
}

pub(super) async fn record(tx: &DatabaseTransaction, key: Key, file_id: Option<i64>) -> Result<()> {
    let (workspace_id, conversation_id, owner_id, share_id, upload_id) = key;
    receipts::Entity::insert(
        receipts::Model {
            workspace_id,
            conversation_id,
            owner_id,
            share_id,
            upload_id,
            file_id,
            created_at: db::now(),
            created_by: owner_id,
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    Ok(())
}

async fn upload(
    State(s): State<AppState>,
    scope: Scope,
    Extension(route): Extension<Route>,
    Path((_, id, raw)): Path<(String, Id, String)>,
    data: Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    let upload = upload_id(&raw)?;
    let room = route.room(&s.db, &scope, id).await?;
    upload_with_receipt(s, scope, room, route.share(id), Some(upload), data).await
}

async fn status(
    State(s): State<AppState>,
    scope: Scope,
    Extension(route): Extension<Route>,
    Path((_, id, raw)): Path<(String, Id, String)>,
) -> Result<Json<Value>> {
    let upload = upload_id(&raw)?;
    let initial = route.room(&s.db, &scope, id).await?;
    let tx = crate::variables::transaction(&s, initial.workspace_id.into()).await?;
    let scope =
        crate::accounts::workspace_admin::authorize(&tx, &scope, "conversations.run").await?;
    let room = route.room(&tx, &scope, id).await?;
    let key = key(&room, scope.user.id, route.share(id), upload);
    let result = match lookup(&tx, &key).await? {
        None => json!({"state":"missing"}),
        Some(None) => json!({"state":"cancelled"}),
        Some(Some(file)) => json!({"state":"uploaded","attachment":view(&file)}),
    };
    tx.commit().await?;
    Ok(Json(result))
}

async fn cancel(
    State(s): State<AppState>,
    scope: Scope,
    Extension(route): Extension<Route>,
    Path((_, id, raw)): Path<(String, Id, String)>,
) -> Result<Json<Value>> {
    let upload = upload_id(&raw)?;
    let initial = route.room(&s.db, &scope, id).await?;
    let tx = crate::variables::transaction(&s, initial.workspace_id.into()).await?;
    let scope =
        crate::accounts::workspace_admin::authorize(&tx, &scope, "conversations.run").await?;
    let room = route.room(&tx, &scope, id).await?;
    let key = key(&room, scope.user.id, route.share(id), upload);
    match lookup(&tx, &key).await? {
        None => record(&tx, key, None).await?,
        Some(None) => {}
        Some(Some(file)) => {
            let needle = format!("\"file_id\":\"{}\"", file.id);
            if drafts::Entity::find()
                .filter(drafts::Column::ConversationId.eq(room.id))
                .filter(drafts::Column::Body.contains(&needle))
                .count(&tx)
                .await?
                > 0
            {
                return Err(conflict());
            }
            remove_in(&tx, &room, scope.user.id, file.id.into()).await?;
            // The durable receipt now resolves to a missing file, which is terminal.
        }
    }
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn forget(tx: &DatabaseTransaction, workspace: Id, id: Id) -> Result<()> {
    receipts::Entity::delete_many()
        .filter(receipts::Column::WorkspaceId.eq(workspace))
        .filter(receipts::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}
