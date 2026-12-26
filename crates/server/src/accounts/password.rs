//! Forgotten passwords (a six-digit code sent by platform mail) and password
//! history (the five most recent passwords cannot be chosen again).
use super::{auth, mail, platform};
use crate::{
    db,
    entities::{password_history, users},
    error::{ApiError, Json, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    Extension,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait, sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// Recent passwords that cannot be reused, counting the current one.
const RECENT: u64 = 5;
const RESET_MINUTES: u32 = 30;
/// Wrong reset codes allowed per address in one window, across all codes.
const RESET_FAILURES: i64 = 10;
const RESET_FAILURE_WINDOW: i64 = 24 * 60 * 60 * 1000;

/// 422 rather than 400: the request was valid (a bad reset code is the 400),
/// only the chosen password is refused, so forms can attach it to that field.
fn reused() -> ApiError {
    ApiError::localized(
        StatusCode::UNPROCESSABLE_ENTITY,
        crate::i18n::Message::new("auth.password_reused"),
    )
}

/// Refuses the current password and the previous ones kept in history.
pub(crate) async fn ensure_not_reused(
    conn: &impl ConnectionTrait,
    user_id: Id,
    new_password: &str,
) -> Result<()> {
    let user = users::Entity::find_by_id(i64::from(user_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if auth::verify(new_password, &user.password_hash) {
        return Err(reused());
    }
    let previous = password_history::Entity::find()
        .filter(password_history::Column::UserId.eq(i64::from(user_id)))
        .order_by_desc(password_history::Column::CreatedAt)
        .order_by_desc(password_history::Column::Id)
        .limit(RECENT - 1)
        .all(conn)
        .await?;
    if previous
        .iter()
        .any(|row| auth::verify(new_password, &row.password_hash))
    {
        return Err(reused());
    }
    Ok(())
}

/// Records the password being replaced and forgets older ones.
pub(crate) async fn remember(
    s: &AppState,
    conn: &impl ConnectionTrait,
    user_id: Id,
    old_hash: &str,
    by: Id,
) -> Result<()> {
    password_history::Entity::insert(password_history::ActiveModel {
        id: Set(s.next_id()?.into()),
        user_id: Set(user_id.into()),
        password_hash: Set(old_hash.to_owned()),
        created_at: Set(db::now()),
        created_by: Set(by.into()),
    })
    .exec(conn)
    .await?;
    // Few rows per user; skipping here avoids OFFSET-without-LIMIT dialects.
    let stale: Vec<i64> = password_history::Entity::find()
        .filter(password_history::Column::UserId.eq(i64::from(user_id)))
        .order_by_desc(password_history::Column::CreatedAt)
        .order_by_desc(password_history::Column::Id)
        .all(conn)
        .await?
        .into_iter()
        .skip((RECENT - 1) as usize)
        .map(|row| row.id)
        .collect();
    if !stale.is_empty() {
        password_history::Entity::delete_many()
            .filter(password_history::Column::Id.is_in(stale))
            .exec(conn)
            .await?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct ResetRequest {
    pub(crate) email: String,
}

/// Always answers the same way, whether or not the address has an account,
/// so the response does not reveal which emails are registered.
pub async fn request_code(
    State(s): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Extension(proxies): Extension<auth::TrustedProxies>,
    headers: HeaderMap,
    Json(body): Json<ResetRequest>,
) -> Result<Json<Value>> {
    let email = auth::email(&body.email)?;
    let answer = json!({"retry_after": 60, "expires_in": RESET_MINUTES * 60});
    let tx = s.db.begin().await?;
    let row = platform::lock(&tx).await?;
    let config = mail::Configuration::read(&s, row.mail_config.as_deref())?;
    if !config.available() {
        return Err(ApiError::forbidden());
    }
    let policy = super::resource_policy::read(row.resource_config.as_deref())?;
    let now = db::now();
    mail::sweep(&tx, now).await?;
    let ip = auth::login_ip(peer.ip(), &headers, &proxies);
    // Counted for every address, so limits do not reveal registration either.
    if let Err(limited) = mail::limit(&tx, &ip.to_string(), &email, now).await {
        tx.commit().await?;
        return Err(limited);
    }
    let id = format!("reset:{email}");
    let user = users::Entity::find()
        .filter(users::Column::Email.eq(email.clone()))
        .filter(users::Column::Active.eq(1))
        .one(&tx)
        .await?;
    if user.is_none() || mail::cooling(&tx, &id, now).await? {
        tx.commit().await?;
        mail::decoy_store();
        return Ok(Json(answer));
    }
    let (code, _) = mail::store_code(&tx, &id, RESET_MINUTES, config.tag(), now).await?;
    tx.commit().await?;
    // Delivered in the background: waiting for SMTP would make an existing
    // account measurably slower to answer than a missing one.
    let locale = crate::i18n::current_locale();
    tokio::spawn(crate::i18n::with_locale(locale, async move {
        if config
            .send_password_reset(&email, &code, RESET_MINUTES, &policy)
            .await
            .is_err()
        {
            tracing::warn!("password reset email could not be delivered");
        }
    }));
    Ok(Json(answer))
}

#[derive(Deserialize)]
pub struct Reset {
    pub(crate) email: String,
    pub(crate) code: String,
    pub(crate) new_password: String,
}

/// Sets a new password with an emailed code and signs out every session.
pub async fn reset(State(s): State<AppState>, Json(body): Json<Reset>) -> Result<StatusCode> {
    let invalid = || {
        ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("auth.reset_code_invalid"),
        )
    };
    let email = auth::email(&body.email)?;
    auth::password(&body.new_password)?;
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    let row = platform::lock(&tx).await?;
    let config = mail::Configuration::read(&s, row.mail_config.as_deref())?;
    if !config.available() {
        return Err(ApiError::forbidden());
    }
    // Wrong codes are counted per address across re-issued codes (and for
    // addresses without an account alike): five tries per code alone would
    // allow fifty guesses an hour.
    let now = db::now();
    let guard = format!("reset-failed:{}", crate::hosts::runner::fingerprint(&email));
    let failures = super::login_guard::current(&tx, &guard, now).await?;
    if failures
        .as_ref()
        .is_some_and(|row| row.count >= RESET_FAILURES)
    {
        tx.commit().await?;
        return Err(super::login_guard::limited());
    }
    if !mail::take_code(&tx, &format!("reset:{email}"), config.tag(), &body.code).await? {
        super::login_guard::save(
            &tx,
            guard,
            failures.as_ref().map_or(1, |row| row.count + 1),
            None,
            failures.map_or(now + RESET_FAILURE_WINDOW, |row| row.expires_at),
        )
        .await?;
        // Failed attempts must survive the rejected reset.
        tx.commit().await?;
        return Err(invalid());
    }
    let user = users::Entity::find()
        .filter(users::Column::Email.eq(email))
        .filter(users::Column::Active.eq(1))
        .one(&tx)
        .await?
        .ok_or_else(invalid)?;
    let id = Id::from(user.id);
    // Rolling back on reuse keeps the code valid for another choice.
    ensure_not_reused(&tx, id, &body.new_password).await?;
    users::Entity::update_many()
        .col_expr(
            users::Column::PasswordHash,
            Expr::value(auth::hash(&body.new_password)?),
        )
        .col_expr(users::Column::Version, Expr::value(user.version + 1))
        .col_expr(users::Column::UpdatedAt, Expr::value(db::now()))
        .filter(users::Column::Id.eq(user.id))
        .exec(&tx)
        .await?;
    remember(&s, &tx, id, &user.password_hash, id).await?;
    super::sessions::revoke_all(&tx, id, None).await?;
    super::api_tokens::revoke_all(&tx, id, id).await?;
    platform::audit(
        &s,
        &tx,
        &auth::User {
            id,
            email: user.email,
            name: user.name,
            is_superadmin: user.is_superadmin != 0,
        },
        "reset-password",
        "users",
        id,
        json!({"via": "email"}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
