//! `DELETE /collaboration-files/{id}`: removes an attachment nothing uses.
//! Files in folders are managed by the file tree (`files`) instead.
use super::knowledge::file_used;
use crate::{
    accounts::workspace::Scope,
    entities::collab_files as files,
    error::{ApiError, Path, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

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
    // Files in folders are trashed there, never deleted underneath them.
    if super::files::hidden_version(&s.db, &scope, f.id)
        .await?
        .is_some()
        || file_used(&s.db, &f).await?
    {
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
