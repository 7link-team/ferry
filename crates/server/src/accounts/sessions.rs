//! The signed-in user's own login sessions: list devices, sign one out, or
//! sign out every other device. Revoking a session also revokes its refresh
//! token, so the device cannot renew itself back in.
#[path = "client_info.rs"]
pub(super) mod client_info;
use super::auth::Account;
use crate::{
    db,
    entities::{session_refresh_tokens, sessions},
    error::{ApiError, Json, Result},
    notifications::ID_BATCH,
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
};
use serde_json::{Value, json};

// The two password-reset entry points share the legacy three-argument helper.
// Keep the generator scoped to this request or CLI operation.
tokio::task_local! {pub(crate) static RESET: (AppState,bool);}
pub(crate) async fn revoke_all(
    conn: &impl ConnectionTrait,
    user_id: Id,
    keep: Option<Id>,
) -> Result<u64> {
    let context = RESET.try_with(Clone::clone).ok();
    let actor = if context.as_ref().is_some_and(|(_, cli)| *cli) {
        0.into()
    } else {
        user_id
    };
    revoke_in(context.as_ref().map(|(s, _)| s), conn, user_id, keep, actor).await
}
pub(crate) async fn revoke_ids(
    s: &AppState,
    conn: &impl ConnectionTrait,
    ids: &[i64],
    actor: i64,
) -> Result<()> {
    use crate::entities::push_devices::Column;
    crate::notifications::devices::revoke_matching(
        s,
        conn,
        sea_orm::Condition::all().add(Column::SessionId.is_in(ids.iter().copied())),
        actor,
    )
    .await
}

/// Deletes the user's sessions (all, or all but `keep`) with their refresh
/// tokens. Returns how many sessions were removed.
pub(crate) async fn revoke_in(
    state: Option<&AppState>,
    conn: &impl ConnectionTrait,
    user_id: Id,
    keep: Option<Id>,
    actor: Id,
) -> Result<u64> {
    let mut query =
        sessions::Entity::find().filter(sessions::Column::UserId.eq(i64::from(user_id)));
    if let Some(keep) = keep {
        query = query.filter(sessions::Column::Id.ne(i64::from(keep)));
    }
    let ids: Vec<i64> = query
        .clone()
        .select_only()
        .column(sessions::Column::Id)
        .order_by_asc(sessions::Column::Id)
        .lock_exclusive()
        .into_tuple::<i64>()
        .all(conn)
        .await?;
    use crate::entities::push_devices as d;
    let filter = sea_orm::Condition::all().add(d::Column::UserId.eq(user_id));
    let filter = if keep.is_some() {
        filter.add(
            d::Column::SessionId.in_subquery(
                query
                    .select_only()
                    .column(sessions::Column::Id)
                    .into_query(),
            ),
        )
    } else {
        filter
    };
    if let Some(s) = state {
        crate::notifications::devices::revoke_matching(s, conn, filter, actor.into()).await?;
    } else if d::Entity::find()
        .filter(filter)
        .filter(d::Column::State.eq("active"))
        .one(conn)
        .await?
        .is_some()
    {
        return Err(crate::notifications::settings::unavailable());
    }
    if ids.is_empty() {
        return Ok(0);
    }
    // The foreign key cascades too; deleting explicitly does not depend on it.
    let mut removed = 0;
    for batch in ids.chunks(ID_BATCH) {
        session_refresh_tokens::Entity::delete_many()
            .filter(session_refresh_tokens::Column::SessionId.is_in(batch.iter().copied()))
            .exec(conn)
            .await?;
        removed += sessions::Entity::delete_many()
            .filter(sessions::Column::Id.is_in(batch.iter().copied()))
            .exec(conn)
            .await?
            .rows_affected;
    }
    Ok(removed)
}

/// Sessions still able to act: access not expired, or a live refresh grant.
pub(crate) async fn active(s: &AppState, user_id: Id, current: Id) -> Result<Vec<Value>> {
    let now = db::now();
    let rows = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(i64::from(user_id)))
        .order_by_desc(sessions::Column::SeenAt)
        .all(&s.db)
        .await?;
    let mut renewable = std::collections::HashSet::new();
    for batch in rows.chunks(ID_BATCH) {
        renewable.extend(
            session_refresh_tokens::Entity::find()
                .filter(
                    session_refresh_tokens::Column::SessionId.is_in(batch.iter().map(|row| row.id)),
                )
                .filter(session_refresh_tokens::Column::ExpiresAt.gt(now))
                .select_only()
                .column(session_refresh_tokens::Column::SessionId)
                .into_tuple::<i64>()
                .all(&s.db)
                .await?,
        );
    }
    Ok(rows
        .into_iter()
        .filter(|row| row.expires_at > now || renewable.contains(&row.id))
        .map(|row| view(s, &row, current))
        .collect())
}

fn view(s: &AppState, row: &sessions::Model, current: Id) -> Value {
    json!({
        "id": Id::from(row.id),
        "client":client_info::view(row),
        "location": s.geoip.locate_text(&row.ip),
        "ip": row.ip,
        "user_agent": row.user_agent,
        "created_at": row.created_at,
        "seen_at": row.seen_at,
        "current": row.id == i64::from(current),
    })
}
pub async fn list(State(s): State<AppState>, account: Account) -> Result<Json<Value>> {
    let items = active(&s, account.user.id, account.session_id).await?;
    Ok(Json(
        json!({ "items": items, "location_sources": s.geoip.sources() }),
    ))
}

/// Signs one device out; the caller's own session is refused.
pub(crate) async fn revoke_one(
    s: &AppState,
    actor: Id,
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
        .lock_exclusive()
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    revoke_ids(s, conn, &[row.id], actor.into()).await?;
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
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    super::platform::lock(&tx).await?;
    revoke_one(
        &s,
        account.user.id,
        &tx,
        account.user.id,
        id,
        account.session_id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn revoke_others(State(s): State<AppState>, account: Account) -> Result<Json<Value>> {
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    super::platform::lock(&tx).await?;
    let revoked = revoke_in(
        Some(&s),
        &tx,
        account.user.id,
        Some(account.session_id),
        account.user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "revoked": revoked })))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filters {
    kind: Option<String>,
    version: Option<String>,
    page: Option<u64>,
    page_size: Option<u64>,
}

pub async fn monitor(
    State(s): State<AppState>,
    admin: super::platform::Admin,
    crate::error::Query(filters): crate::error::Query<Filters>,
) -> Result<Json<Value>> {
    use crate::entities::{session_refresh_tokens as grants, sessions::Column as C, users};
    use sea_orm::{Condition, PaginatorTrait};
    let invalid = || {
        ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("request.query"),
        )
    };
    let page = filters.page.unwrap_or(1);
    let page_size = filters
        .page_size
        .unwrap_or(crate::resources::resource::DEFAULT_PAGE_SIZE);
    if !(1..=100).contains(&page_size) {
        return Err(invalid());
    }
    let offset = page
        .checked_sub(1)
        .and_then(|p| p.checked_mul(page_size))
        .filter(|n| *n <= i64::MAX as u64)
        .ok_or_else(invalid)?;
    let now = db::now();
    let renewable = grants::Entity::find()
        .select_only()
        .column(grants::Column::SessionId)
        .filter(grants::Column::ExpiresAt.gt(now))
        .into_query();
    let mut query = sessions::Entity::find().filter(
        Condition::any()
            .add(C::ExpiresAt.gt(now))
            .add(C::Id.in_subquery(renewable)),
    );
    if let Some(kind) = filters.kind {
        query = query.filter(match kind.as_str() {
            "unknown" => C::ClientKind.is_null(),
            k if client_info::valid_kind(k) => C::ClientKind.eq(kind),
            _ => return Err(invalid()),
        });
    }
    if let Some(version) = filters.version {
        query = query.filter(if version == "unknown" {
            C::ClientVersion.is_null()
        } else {
            C::ClientVersion.eq(crate::client_updates::Version::parse(&version)
                .ok_or_else(invalid)?
                .to_string())
        });
    }
    let total = query.clone().count(&s.db).await?;
    let rows = query
        .order_by_desc(C::SeenAt)
        .order_by_desc(C::Id)
        .offset(offset)
        .limit(page_size)
        .all(&s.db)
        .await?;
    let names: std::collections::HashMap<_, _> = users::Entity::find()
        .select_only()
        .columns([users::Column::Id, users::Column::Name, users::Column::Email])
        .filter(users::Column::Id.is_in(rows.iter().map(|r| r.user_id)))
        .into_tuple::<(i64, String, String)>()
        .all(&s.db)
        .await?
        .into_iter()
        .map(|(id, name, email)| (id, (name, email)))
        .collect();
    let items: Vec<_> = rows
        .iter()
        .map(|row| {
            let mut item = view(&s, row, admin.0.session_id);
            item["user_id"] = json!(Id::from(row.user_id));
            item["name"] = json!(names.get(&row.user_id).map(|u| &u.0));
            item["email"] = json!(names.get(&row.user_id).map(|u| &u.1));
            item
        })
        .collect();
    Ok(Json(
        json!({"items":items,"total":total,"page":page,"page_size":page_size,"location_sources":s.geoip.sources()}),
    ))
}
