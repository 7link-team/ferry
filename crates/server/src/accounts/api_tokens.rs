//! Personal API tokens. A token acts as its owner, with the owner's current
//! permissions, in exactly one workspace. The secret is shown once at
//! creation; only its fingerprint is stored.
use super::auth::{Account, User};
use crate::{
    db,
    entities::{api_tokens, users, workspace_members},
    error::{ApiError, Json, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set, TransactionTrait,
    sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const PREFIX: &str = "fy_pat_";
/// Characters of the secret kept in clear so the owner can tell tokens apart.
const SHOWN: usize = 12;
const NAME_CHARS: usize = 80;
const MAX_DAYS: u32 = 365;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How often `last_used_at` is written at most.
const USED_EVERY_MS: i64 = 60_000;

fn invalid(key: &str) -> ApiError {
    ApiError::localized(StatusCode::BAD_REQUEST, crate::i18n::Message::new(key))
}

pub(super) async fn is_member(
    conn: &impl ConnectionTrait,
    user: Id,
    workspace: Id,
) -> Result<bool> {
    Ok(workspace_members::Entity::find()
        .filter(workspace_members::Column::UserId.eq(i64::from(user)))
        .filter(workspace_members::Column::WorkspaceId.eq(i64::from(workspace)))
        .filter(workspace_members::Column::State.eq("active"))
        .one(conn)
        .await?
        .is_some())
}

/// Resolves `Authorization: Bearer fy_pat_…`. Revoked, expired, disabled-user
/// and lost-membership tokens are all plain 401s.
pub(crate) async fn authenticate(s: &AppState, headers: &HeaderMap) -> Result<Account> {
    let secret = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| value.starts_with(PREFIX) && value.len() <= 128)
        .ok_or_else(ApiError::unauthorized)?;
    let now = db::now();
    let token = api_tokens::Entity::find()
        .filter(api_tokens::Column::TokenHash.eq(crate::tokens::fingerprint(secret)))
        .filter(api_tokens::Column::RevokedAt.eq(0))
        .one(&s.db)
        .await?
        .filter(|token| token.expires_at == 0 || token.expires_at > now)
        .ok_or_else(ApiError::unauthorized)?;
    let user = users::Entity::find_by_id(token.user_id)
        .filter(users::Column::Active.eq(1))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let workspace = Id::from(token.workspace_id);
    if !is_member(&s.db, user.id.into(), workspace).await? {
        return Err(ApiError::unauthorized());
    }
    if now - token.last_used_at >= USED_EVERY_MS {
        api_tokens::Entity::update_many()
            .col_expr(api_tokens::Column::LastUsedAt, Expr::value(now))
            .filter(api_tokens::Column::Id.eq(token.id))
            .filter(api_tokens::Column::LastUsedAt.lte(now - USED_EVERY_MS))
            .exec(&s.db)
            .await?;
    }
    Ok(Account {
        user: User {
            id: user.id.into(),
            email: user.email,
            name: user.name,
            is_superadmin: user.is_superadmin != 0,
        },
        session_id: Id::from(0),
        token_id: Some(token.id.into()),
        token_workspace: Some(workspace),
    })
}

fn view(row: &api_tokens::Model) -> Value {
    json!({
        "id": Id::from(row.id),
        "name": row.name,
        "workspace_id": Id::from(row.workspace_id),
        "prefix": row.prefix,
        "expires_at": row.expires_at,
        "last_used_at": row.last_used_at,
        "created_at": row.created_at,
    })
}

pub(crate) async fn active(conn: &impl ConnectionTrait, user: Id) -> Result<Vec<Value>> {
    let rows = api_tokens::Entity::find()
        .filter(api_tokens::Column::UserId.eq(i64::from(user)))
        .filter(api_tokens::Column::RevokedAt.eq(0))
        .order_by_desc(api_tokens::Column::CreatedAt)
        .order_by_desc(api_tokens::Column::Id)
        .all(conn)
        .await?;
    Ok(rows.iter().map(view).collect())
}

pub async fn list(State(s): State<AppState>, account: Account) -> Result<Json<Value>> {
    Ok(Json(
        json!({ "items": active(&s.db, account.user.id).await? }),
    ))
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
    workspace_id: Id,
    #[serde(default)]
    expires_in_days: Option<u32>,
}

pub async fn create(
    State(s): State<AppState>,
    account: Account,
    Json(body): Json<NewToken>,
) -> Result<Json<Value>> {
    let name = body.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > NAME_CHARS {
        return Err(invalid("auth.token_name_invalid"));
    }
    if body
        .expires_in_days
        .is_some_and(|days| !(1..=MAX_DAYS).contains(&days))
    {
        return Err(invalid("auth.token_expiry_invalid"));
    }
    let tx = s.db.begin().await?;
    if !is_member(&tx, account.user.id, body.workspace_id).await? {
        return Err(ApiError::missing());
    }
    let (id, now) = (s.next_id()?, db::now());
    let secret = format!("{PREFIX}{}", crate::tokens::secret());
    let row = api_tokens::Model {
        id: id.into(),
        user_id: account.user.id.into(),
        workspace_id: body.workspace_id.into(),
        name,
        token_hash: crate::tokens::fingerprint(&secret),
        prefix: secret.chars().take(SHOWN).collect(),
        expires_at: body
            .expires_in_days
            .map_or(0, |days| now + i64::from(days) * DAY_MS),
        last_used_at: 0,
        created_at: now,
        created_by: account.user.id.into(),
        revoked_at: 0,
        revoked_by: 0,
    };
    api_tokens::Entity::insert(api_tokens::ActiveModel {
        id: Set(row.id),
        user_id: Set(row.user_id),
        workspace_id: Set(row.workspace_id),
        name: Set(row.name.clone()),
        token_hash: Set(row.token_hash.clone()),
        prefix: Set(row.prefix.clone()),
        expires_at: Set(row.expires_at),
        last_used_at: Set(0),
        created_at: Set(now),
        created_by: Set(row.created_by),
        revoked_at: Set(0),
        revoked_by: Set(0),
    })
    .exec(&tx)
    .await?;
    super::platform::audit(
        &s,
        &tx,
        &account.user,
        "create",
        "api-tokens",
        id,
        json!({"name": row.name, "workspace_id": body.workspace_id, "expires_at": row.expires_at}),
    )
    .await?;
    tx.commit().await?;
    let mut value = view(&row);
    value["token"] = json!(secret);
    Ok(Json(value))
}

/// Account recovery (password reset by email code or by the admin command)
/// must also cut off every token, or a token an intruder minted would survive.
pub(crate) async fn revoke_all(conn: &impl ConnectionTrait, user: Id, by: Id) -> Result<u64> {
    Ok(api_tokens::Entity::update_many()
        .col_expr(api_tokens::Column::RevokedAt, Expr::value(db::now()))
        .col_expr(api_tokens::Column::RevokedBy, Expr::value(i64::from(by)))
        .filter(api_tokens::Column::UserId.eq(i64::from(user)))
        .filter(api_tokens::Column::RevokedAt.eq(0))
        .exec(conn)
        .await?
        .rows_affected)
}

pub(crate) async fn revoke_one(
    conn: &impl ConnectionTrait,
    user: Id,
    id: Id,
    by: Id,
) -> Result<()> {
    let changed = api_tokens::Entity::update_many()
        .col_expr(api_tokens::Column::RevokedAt, Expr::value(db::now()))
        .col_expr(api_tokens::Column::RevokedBy, Expr::value(i64::from(by)))
        .filter(api_tokens::Column::Id.eq(i64::from(id)))
        .filter(api_tokens::Column::UserId.eq(i64::from(user)))
        .filter(api_tokens::Column::RevokedAt.eq(0))
        .exec(conn)
        .await?;
    if changed.rows_affected != 1 {
        return Err(ApiError::missing());
    }
    Ok(())
}

pub async fn revoke(
    State(s): State<AppState>,
    account: Account,
    Path(id): Path<Id>,
) -> Result<StatusCode> {
    let tx = s.db.begin().await?;
    revoke_one(&tx, account.user.id, id, account.user.id).await?;
    super::platform::audit(
        &s,
        &tx,
        &account.user,
        "revoke",
        "api-tokens",
        id,
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
