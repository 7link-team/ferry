//! The signed-in user's own login sessions: list devices, sign one out, or
//! sign out every other device. Revoking a session also revokes its refresh
//! token, so the device cannot renew itself back in.
use super::auth::Account;
use crate::{
    db,
    entities::{session_refresh_tokens, sessions},
    error::{ApiError, Json, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder};
use serde_json::{Value, json};

/// Deletes the user's sessions (all, or all but `keep`) with their refresh
/// tokens. Returns how many sessions were removed.
pub(crate) async fn revoke_all(
    conn: &impl ConnectionTrait,
    user_id: Id,
    keep: Option<Id>,
) -> Result<u64> {
    let mut query =
        sessions::Entity::find().filter(sessions::Column::UserId.eq(i64::from(user_id)));
    if let Some(keep) = keep {
        query = query.filter(sessions::Column::Id.ne(i64::from(keep)));
    }
    let ids: Vec<i64> = query
        .all(conn)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    if ids.is_empty() {
        return Ok(0);
    }
    // The foreign key cascades too; deleting explicitly does not depend on it.
    session_refresh_tokens::Entity::delete_many()
        .filter(session_refresh_tokens::Column::SessionId.is_in(ids.clone()))
        .exec(conn)
        .await?;
    let removed = sessions::Entity::delete_many()
        .filter(sessions::Column::Id.is_in(ids))
        .exec(conn)
        .await?;
    Ok(removed.rows_affected)
}

/// Sessions still able to act: access not expired, or a live refresh grant.
pub(crate) async fn active(s: &AppState, user_id: Id, current: Id) -> Result<Vec<Value>> {
    let now = db::now();
    let rows = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(i64::from(user_id)))
        .order_by_desc(sessions::Column::SeenAt)
        .all(&s.db)
        .await?;
    let renewable: std::collections::HashSet<i64> = session_refresh_tokens::Entity::find()
        .filter(
            session_refresh_tokens::Column::SessionId
                .is_in(rows.iter().map(|row| row.id).collect::<Vec<_>>()),
        )
        .filter(session_refresh_tokens::Column::ExpiresAt.gt(now))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|grant| grant.session_id)
        .collect();
    Ok(rows
        .into_iter()
        .filter(|row| row.expires_at > now || renewable.contains(&row.id))
        .map(|row| {
            json!({
                "id": Id::from(row.id),
                "location": s.geoip.locate_text(&row.ip),
                "ip": row.ip,
                "user_agent": row.user_agent,
                "created_at": row.created_at,
                "seen_at": row.seen_at,
                "current": row.id == i64::from(current),
            })
        })
        .collect())
}

pub async fn list(State(s): State<AppState>, account: Account) -> Result<Json<Value>> {
    let items = active(&s, account.user.id, account.session_id).await?;
    Ok(Json(
        json!({ "items": items, "location_sources": s.geoip.sources() }),
    ))
}

/// Signs one device out; the caller's own session is refused.
pub(crate) async fn revoke_one(
    conn: &impl ConnectionTrait,
    user_id: Id,
    id: Id,
    current: Id,
) -> Result<()> {
    if id == current {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("auth.session_current"),
        ));
    }
    let row = sessions::Entity::find_by_id(i64::from(id))
        .filter(sessions::Column::UserId.eq(i64::from(user_id)))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    session_refresh_tokens::Entity::delete_by_id(row.id)
        .exec(conn)
        .await?;
    sessions::Entity::delete_by_id(row.id).exec(conn).await?;
    Ok(())
}

pub async fn revoke(
    State(s): State<AppState>,
    account: Account,
    Path(id): Path<Id>,
) -> Result<StatusCode> {
    revoke_one(&s.db, account.user.id, id, account.session_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn revoke_others(State(s): State<AppState>, account: Account) -> Result<Json<Value>> {
    let revoked = revoke_all(&s.db, account.user.id, Some(account.session_id)).await?;
    Ok(Json(json!({ "revoked": revoked })))
}
