//! Global administration. Admin extraction is separate from tenant Scope;
//! every privileged mutation rechecks the actor under the singleton lock.
use crate::error::{Json, Path, Query};
use crate::{
    accounts::auth::{self, Account},
    db,
    entities::{
        account_email_verifications, api_tokens, platform_state, user_otp, users,
        workspace_members, workspace_roles, workspaces,
    },
    error::{ApiError, Result},
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{FromRequestParts, State},
    http::{header, request::Parts},
};
use sea_orm::sea_query::{Expr, ExprTrait};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, FromQueryResult, JoinType, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, io::Write};

pub struct Admin(pub Account);
impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self> {
        let account = Account::from_request_parts(parts, s).await?;
        if !account.user.is_superadmin {
            return Err(ApiError::forbidden());
        }
        Ok(Self(account))
    }
}

pub async fn lock(conn: &impl ConnectionTrait) -> Result<platform_state::Model> {
    // A real write serializes across SQLite, MySQL and PostgreSQL. Do not
    // inspect affected rows: MySQL may report zero for a no-op update.
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::Initialized,
            Expr::col(platform_state::Column::Initialized).into(),
        )
        .filter(platform_state::Column::Id.eq(1))
        .exec(conn)
        .await?;
    platform_state::Entity::find_by_id(1)
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
pub(crate) async fn check_admin(conn: &impl ConnectionTrait, admin: &Admin) -> Result<()> {
    let allowed = users::Entity::find_by_id(i64::from(admin.0.user.id))
        .filter(users::Column::Active.eq(1))
        .filter(users::Column::IsSuperadmin.eq(1))
        .count(conn)
        .await?;
    if allowed == 0 {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

/// Generate only while setup is pending. No token or password enters logs.
pub async fn prepare(s: &AppState) -> Result<()> {
    let row = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let path = s.data_dir.join("setup-token");
    if row.initialized != 0 || crate::node::setup_token().is_some() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            file.write_all(crate::hosts::runner::secret().as_bytes())?;
            file.sync_all()?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    tracing::info!(path = %path.display(), "platform initialization required; operator token file");
    Ok(())
}

pub async fn status(State(s): State<AppState>) -> Result<impl axum::response::IntoResponse> {
    let row = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mail = super::mail::Configuration::read(&s, row.mail_config.as_deref())?;
    let mut status = json!({
        "required": row.initialized == 0,
        "has_users": users::Entity::find().count(&s.db).await? > 0,
        "registration_enabled": row.initialized != 0 && row.registration_enabled != 0,
        "email_verification_required": mail.required(),
        "password_reset": mail.available(),
    });
    if row.initialized == 0
        && crate::node::is_cluster_machine()
        && crate::entities::cluster_info::Entity::find_by_id(1)
            .one(&s.db)
            .await?
            .is_some()
    {
        status["cluster_setup"] = json!(true);
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}
#[derive(Deserialize)]
pub struct Setup {
    token: String,
    #[serde(default)]
    run_applications_here: bool,
    #[serde(flatten)]
    credentials: auth::Credentials,
}
pub async fn initialize(
    State(s): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    axum::Extension(proxies): axum::Extension<auth::TrustedProxies>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Setup>,
) -> Result<impl axum::response::IntoResponse> {
    let email = auth::check(&body.credentials, false)?;
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    let state = lock(&tx).await?;
    if state.initialized != 0 {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("platform.initialized"),
        ));
    }
    if !setup_allowed(&s.data_dir, crate::node::setup_token(), &body.token)? {
        return Err(ApiError::forbidden());
    }
    let existing = users::Entity::find()
        .filter(users::Column::Email.eq(email.clone()))
        .one(&tx)
        .await?;
    let (id, name) = if let Some(row) = existing {
        if row.active == 0 || !auth::verify(&body.credentials.password, &row.password_hash) {
            return Err(ApiError::localized(
                axum::http::StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("platform.accountInvalid"),
            ));
        }
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1))
            .col_expr(
                users::Column::Version,
                Expr::col(users::Column::Version).add(1),
            )
            .col_expr(users::Column::UpdatedAt, Expr::value(db::now()))
            .filter(users::Column::Id.eq(row.id))
            .exec(&tx)
            .await?;
        super::sessions::revoke_in(Some(&s), &tx, row.id.into(), None, row.id.into()).await?;
        (Id::from(row.id), row.name)
    } else {
        auth::check(&body.credentials, true)?;
        let (id, now) = (s.next_id()?, db::now());
        let name = body.credentials.name.trim().to_owned();
        users::Entity::insert(users::ActiveModel {
            id: Set(i64::from(id)),
            email: Set(email.clone()),
            name: Set(name.clone()),
            password_hash: Set(auth::hash(&body.credentials.password)?),
            last_login_at: Set(None),
            last_login_ip: Set(None),
            active: Set(1),
            is_superadmin: Set(1),
            version: Set(1),
            created_at: Set(now),
            updated_at: Set(now),
        })
        .exec(&tx)
        .await?;
        (id, name)
    };
    platform_state::Entity::update_many()
        .col_expr(platform_state::Column::Initialized, Expr::value(1))
        .filter(platform_state::Column::Id.eq(1))
        .exec(&tx)
        .await?;
    let ip = auth::login_ip(peer.ip(), &headers, &proxies).to_string();
    let agent = auth::user_agent(&headers);
    let session = auth::start_session_with(&s, &id, &tx, &ip, &agent, &headers).await?;
    let actor = auth::User {
        id,
        email: email.clone(),
        name,
        is_superadmin: true,
    };
    if body.run_applications_here {
        crate::members::opt_in_at_setup(&tx, id).await?;
    }
    audit(
        &s,
        &tx,
        &actor,
        "initialize",
        "platform",
        id,
        if body.run_applications_here {
            json!({"run_applications_here": true})
        } else {
            json!({})
        },
    )
    .await?;
    tx.commit().await?;
    super::logins::succeeded(&s, auth::attempt(id.into(), "setup", &ip, &agent)).await;
    let _ = std::fs::remove_file(s.data_dir.join("setup-token"));
    Ok((session.headers(&s), Json(json!({"id": id, "email": email}))))
}

/// A token given by configuration is the only one that counts, even if this
/// server had generated one before.
fn setup_allowed(
    data_dir: &std::path::Path,
    given: Option<&std::path::Path>,
    supplied: &str,
) -> std::io::Result<bool> {
    let token = match given {
        Some(path) => std::fs::read_to_string(path)?,
        None => std::fs::read_to_string(data_dir.join("setup-token"))?,
    };
    // Compare fixed-length digests without data-dependent early exits.
    let expected = crate::hosts::runner::fingerprint(token.trim());
    let supplied = crate::hosts::runner::fingerprint(supplied.trim());
    let differs = expected
        .bytes()
        .zip(supplied.bytes())
        .fold(0u8, |n, (a, b)| n | (a ^ b));
    Ok(!token.trim().is_empty() && differs == 0)
}

#[cfg(test)]
mod setup_token_tests {
    #[test]
    fn a_configured_setup_token_replaces_the_generated_one() {
        let dir = tempfile::tempdir().unwrap();
        let given = dir.path().join("given");
        std::fs::write(dir.path().join("setup-token"), "generated\n").unwrap();
        std::fs::write(&given, "configured\n").unwrap();
        let allowed = |given, token| super::setup_allowed(dir.path(), given, token).unwrap();
        assert!(allowed(None, "generated"));
        assert!(allowed(Some(given.as_path()), " configured "));
        assert!(!allowed(Some(given.as_path()), "generated"));
        assert!(!allowed(Some(given.as_path()), ""));
        std::fs::write(&given, "\n").unwrap();
        assert!(
            !allowed(Some(given.as_path()), ""),
            "an empty file opens nothing"
        );
        let missing = dir.path().join("missing");
        assert!(super::setup_allowed(dir.path(), Some(&missing), "generated").is_err());
    }
}

pub(crate) async fn audit(
    s: &AppState,
    conn: &impl ConnectionTrait,
    actor: &auth::User,
    action: &str,
    resource: &str,
    id: Id,
    details: Value,
) -> Result<()> {
    crate::hosts::activity_in(
        s,
        conn,
        &crate::accounts::workspace::Scope {
            workspace_id: Id::from(0),
            user: actor.clone(),
            permissions: Default::default(),
        },
        action,
        resource,
        &id,
        details,
    )
    .await
}
const USER_SPEC: Spec = Spec {
    search: &["name", "email"],
    filters: &["active", "is_superadmin"],
    sortable: &["name", "email", "created_at", "last_login_at"],
    default_sort: "-created_at",
};
pub async fn list_activity(
    State(s): State<AppState>,
    admin: Admin,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    use crate::entities::activity;
    const SPEC: Spec = Spec {
        search: &["actor_name", "resource", "action"],
        filters: &["workspace_id", "actor_id", "resource", "action"],
        sortable: &["created_at"],
        default_sort: "-created_at",
    };
    let scope = raw.remove("scope").unwrap_or_default();
    let mut select = activity::Entity::find();
    match scope.as_str() {
        "" => {}
        "platform" => select = select.filter(activity::Column::WorkspaceId.eq(0_i64)),
        "workspace" => select = select.filter(activity::Column::WorkspaceId.ne(0_i64)),
        _ => {
            return Err(ApiError::localized(
                axum::http::StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("request.query"),
            ));
        }
    }
    let query = ListQuery::parse(&SPEC, &raw)?;
    let (rows, total) = resource::global_list::<activity::Entity, activity::Model>(
        &s.db, &admin, &SPEC, select, &query,
    )
    .await?;
    let ids: Vec<i64> = rows
        .iter()
        .map(|r| r.workspace_id)
        .filter(|id| *id != 0)
        .collect();
    let names: HashMap<i64, String> = if ids.is_empty() {
        HashMap::new()
    } else {
        workspaces::Entity::find()
            .select_only()
            .columns([workspaces::Column::Id, workspaces::Column::Name])
            .filter(workspaces::Column::Id.is_in(ids))
            .into_tuple::<(i64, String)>()
            .all(&s.db)
            .await?
            .into_iter()
            .collect()
    };
    let items: Vec<Value> = rows.iter().map(|r| json!({
        "id":Id::from(r.id),"workspace_id":Id::from(r.workspace_id),"workspace_name":names.get(&r.workspace_id),
        "actor_id":Id::from(r.actor_id),"actor_name":crate::hosts::activity_actor_name(r.actor_id,&r.actor_name),
        "action":r.action,"resource":r.resource,"resource_id":Id::from(r.resource_id),
        "details":serde_json::from_str::<Value>(&r.details).unwrap_or(json!({})),"created_at":r.created_at
    })).collect();
    Ok(Json(
        json!({"items":items,"total":total,"page":query.page,"page_size":query.page_size}),
    ))
}
#[derive(FromQueryResult)]
struct PublicUser {
    id: i64,
    email: String,
    name: String,
    active: i64,
    is_superadmin: i64,
    version: i64,
    created_at: i64,
    last_login_at: Option<i64>,
    last_login_ip: Option<String>,
}
impl PublicUser {
    fn json(self, s: &AppState) -> Value {
        json!({"id": Id::from(self.id), "email": self.email, "name": self.name, "active": self.active != 0, "is_superadmin": self.is_superadmin != 0, "version": self.version, "created_at": self.created_at, "last_login_at":self.last_login_at,"last_login_location":self.last_login_ip.as_deref().and_then(|ip|s.geoip.locate_text(ip)),"last_login_ip":self.last_login_ip})
    }
}
fn public_users() -> sea_orm::Select<users::Entity> {
    users::Entity::find().select_only().columns([
        users::Column::Id,
        users::Column::Email,
        users::Column::Name,
        users::Column::Active,
        users::Column::IsSuperadmin,
        users::Column::Version,
        users::Column::CreatedAt,
        users::Column::LastLoginAt,
        users::Column::LastLoginIp,
    ])
}
pub async fn list_users(
    State(s): State<AppState>,
    admin: Admin,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let mut q = ListQuery::parse(&USER_SPEC, &raw)?;
    let mut select = public_users();
    // These flags are stored as integers on all supported databases. Bind
    // integers rather than strings (PostgreSQL does not coerce text to bigint).
    for (name, values) in std::mem::take(&mut q.filters) {
        let column = match name.as_str() {
            "active" => users::Column::Active,
            "is_superadmin" => users::Column::IsSuperadmin,
            _ => unreachable!("validated by USER_SPEC"),
        };
        let flags = values
            .iter()
            .map(|value| match value.as_str() {
                "0" => Ok(0_i64),
                "1" => Ok(1_i64),
                _ => Err(ApiError::localized(
                    axum::http::StatusCode::BAD_REQUEST,
                    crate::i18n::Message::new("request.query"),
                )),
            })
            .collect::<Result<Vec<_>>>()?;
        select = select.filter(column.is_in(flags));
    }
    let (rows, total) =
        resource::global_list::<users::Entity, PublicUser>(&s.db, &admin, &USER_SPEC, select, &q)
            .await?;
    Ok(Json(
        json!({"location_sources": s.geoip.sources(), "items": rows.into_iter().map(|row| row.json(&s)).collect::<Vec<_>>(), "total": total, "page": q.page, "page_size": q.page_size}),
    ))
}
pub async fn get_user(
    State(s): State<AppState>,
    _: Admin,
    Path(id): Path<Id>,
) -> Result<Json<Value>> {
    let row = public_users()
        .filter(users::Column::Id.eq(i64::from(id)))
        .into_model::<PublicUser>()
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let user = row.id;
    let verified = account_email_verifications::Entity::find_by_id(user)
        .one(&s.db)
        .await?
        .is_some_and(|evidence| evidence.email == row.email);
    let mut value = row.json(&s);
    value["email_verified"] = json!(verified);
    value["avatar"] = json!(
        super::preferences::avatars(&s.db, vec![user])
            .await?
            .remove(&user)
    );
    // Write-only inputs, always empty like the user's own profile form.
    value["new_password"] = json!("");
    value["admin_password"] = json!("");
    Ok(Json(value))
}
/// Profile fields are optional: a caller that only switches the account on or
/// off keeps sending the two flags.
#[derive(Deserialize)]
pub struct UserUpdate {
    version: i64,
    active: bool,
    is_superadmin: bool,
    #[serde(default)]
    avatar: Option<crate::avatar::Avatar>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    new_password: String,
    #[serde(default)]
    admin_password: String,
}
/// Changing how someone else signs in needs the administrator's own password,
/// so a borrowed browser session is not enough to take accounts over.
pub(super) async fn confirm_admin(
    conn: &impl ConnectionTrait,
    admin: &Admin,
    password: &str,
) -> Result<()> {
    let row = users::Entity::find_by_id(i64::from(admin.0.user.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    if !auth::verify(password, &row.password_hash) {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("auth.current_password_invalid"),
        ));
    }
    Ok(())
}
pub async fn update_user(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
    headers: axum::http::HeaderMap,
    Json(body): Json<UserUpdate>,
) -> Result<Json<Value>> {
    if let Some(avatar) = &body.avatar {
        avatar.validate()?;
    }
    let new_name = body.name.as_deref().map(str::trim);
    if new_name.is_some_and(str::is_empty) {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("auth.name_required"),
        ));
    }
    let new_email = body.email.as_deref().map(auth::email).transpose()?;
    let password_changed = !body.new_password.is_empty();
    if password_changed {
        auth::password(&body.new_password)?;
    }
    if !body.admin_password.is_empty() {
        super::otp::management_rate(&s, admin.0.user.id.into()).await?;
    }
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    lock(&tx).await?;
    check_admin(&tx, &admin).await?;
    let old = public_users()
        .filter(users::Column::Id.eq(i64::from(id)))
        .into_model::<PublicUser>()
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if old.version != body.version {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("contexts.changed"),
        ));
    }
    let cluster = crate::node::is_cluster_machine();
    if cluster && old.is_superadmin == 0 && body.is_superadmin {
        super::reauth::require_header(
            &s,
            admin.0.session_id,
            &headers,
            super::reauth::Operation::GrantPlatformAdministrator,
            Some(id),
        )?;
    }
    let administrators = users::Entity::find()
        .filter(users::Column::Active.eq(1))
        .filter(users::Column::IsSuperadmin.eq(1));
    if old.active != 0 && old.is_superadmin != 0 && !(body.active && body.is_superadmin) {
        let remaining = administrators.filter(users::Column::Id.ne(i64::from(id)));
        let has_administrator = if cluster {
            remaining
                .all(&tx)
                .await?
                .iter()
                .any(|row| auth::has_local_password(&row.password_hash))
        } else {
            remaining.count(&tx).await? > 0
        };
        if !has_administrator {
            return Err(ApiError::localized(
                axum::http::StatusCode::CONFLICT,
                crate::i18n::Message::new("platform.adminRequired"),
            ));
        }
    }
    let name = new_name.unwrap_or(&old.name).to_owned();
    let email = new_email.unwrap_or_else(|| old.email.clone());
    let email_changed = email != old.email;
    if email_changed || password_changed {
        confirm_admin(&tx, &admin, &body.admin_password).await?;
    }
    if email_changed
        && users::Entity::find()
            .filter(users::Column::Email.eq(email.clone()))
            .one(&tx)
            .await?
            .is_some()
    {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("auth.email_used"),
        ));
    }
    let mut update = users::Entity::update_many();
    if password_changed {
        super::password::ensure_not_reused(&tx, id, &body.new_password).await?;
        let previous = users::Entity::find_by_id(i64::from(id))
            .one(&tx)
            .await?
            .ok_or_else(ApiError::missing)?;
        super::password::remember(&s, &tx, id, &previous.password_hash, admin.0.user.id).await?;
        update = update.col_expr(
            users::Column::PasswordHash,
            Expr::value(auth::hash(&body.new_password)?),
        );
    }
    if email_changed {
        account_email_verifications::Entity::delete_by_id(i64::from(id))
            .exec(&tx)
            .await?;
    }
    update
        .col_expr(users::Column::Name, Expr::value(name.clone()))
        .col_expr(users::Column::Email, Expr::value(email.clone()))
        .col_expr(users::Column::Active, Expr::value(i64::from(body.active)))
        .col_expr(
            users::Column::IsSuperadmin,
            Expr::value(i64::from(body.is_superadmin)),
        )
        .col_expr(users::Column::Version, Expr::value(old.version + 1))
        .col_expr(users::Column::UpdatedAt, Expr::value(db::now()))
        .filter(users::Column::Id.eq(i64::from(id)))
        .exec(&tx)
        .await?;
    let access_changed =
        old.active != i64::from(body.active) || old.is_superadmin != i64::from(body.is_superadmin);
    if access_changed || email_changed || password_changed {
        // An administrator editing their own account stays signed in here.
        let keep = (!access_changed && id == admin.0.user.id).then_some(admin.0.session_id);
        super::sessions::revoke_in(Some(&s), &tx, id, keep, admin.0.user.id).await?;
    }
    if password_changed {
        super::api_tokens::revoke_all(&tx, id, admin.0.user.id).await?;
    }
    let mut details = json!({"active": body.active, "is_superadmin": body.is_superadmin});
    let mut changed = Vec::new();
    if let Some(avatar) = &body.avatar {
        super::preferences::save_avatar(&tx, id.into(), avatar).await?;
        changed.push("avatar");
    }
    if name != old.name {
        changed.push("name");
    }
    if email_changed {
        changed.push("email");
        details["email"] = json!({"from": old.email, "to": email});
    }
    if password_changed {
        changed.push("password");
    }
    if !changed.is_empty() {
        details["changed"] = json!(changed);
    }
    audit(
        &s,
        &tx,
        &admin.0.user,
        "update",
        "platform-users",
        id,
        details,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"id": id, "version": old.version + 1})))
}
/// The user the security endpoints below act on.
async fn existing_user(conn: &impl ConnectionTrait, id: Id) -> Result<()> {
    users::Entity::find_by_id(i64::from(id))
        .one(conn)
        .await?
        .map(|_| ())
        .ok_or_else(ApiError::missing)
}
/// Sign-in state an administrator sees beside the profile: second factor,
/// signed-in devices and personal API tokens (never their values).
pub async fn user_security(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
) -> Result<Json<Value>> {
    existing_user(&s.db, id).await?;
    let mut tokens = super::api_tokens::active(&s.db, id).await?;
    let names: std::collections::HashMap<String, String> = workspaces::Entity::find()
        .filter(
            workspaces::Column::Id.in_subquery(
                sea_orm::QuerySelect::query(
                    &mut api_tokens::Entity::find()
                        .select_only()
                        .column(api_tokens::Column::WorkspaceId)
                        .filter(api_tokens::Column::UserId.eq(i64::from(id))),
                )
                .to_owned(),
            ),
        )
        .all(&s.db)
        .await?
        .into_iter()
        .map(|row| (row.id.to_string(), row.name))
        .collect();
    for token in &mut tokens {
        token["workspace_name"] =
            json!(token["workspace_id"].as_str().and_then(|id| names.get(id)));
    }
    Ok(Json(json!({
        "otp_enabled": super::otp::enabled(&s, id).await?,
        "sessions": super::sessions::active(&s, id, admin.0.session_id).await?,
        "location_sources": s.geoip.sources(),
        "tokens": tokens,
    })))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case", tag = "action")]
pub enum SecurityAction {
    /// Turns the second factor off for someone who lost their device.
    DisableOtp {
        admin_password: String,
    },
    /// Signs out one device, or every device without `session_id`.
    RevokeSessions {
        #[serde(default)]
        session_id: Option<Id>,
    },
    RevokeToken {
        token_id: Id,
    },
}
pub async fn update_user_security(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
    Json(body): Json<SecurityAction>,
) -> Result<axum::http::StatusCode> {
    if matches!(body, SecurityAction::DisableOtp { .. }) {
        super::otp::management_rate(&s, admin.0.user.id.into()).await?;
    }
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    lock(&tx).await?;
    check_admin(&tx, &admin).await?;
    existing_user(&tx, id).await?;
    let own = (id == admin.0.user.id).then_some(admin.0.session_id);
    let details = match body {
        SecurityAction::DisableOtp { admin_password } => {
            confirm_admin(&tx, &admin, &admin_password).await?;
            user_otp::Entity::delete_by_id(i64::from(id))
                .exec(&tx)
                .await?;
            super::sessions::revoke_in(Some(&s), &tx, id, own, admin.0.user.id).await?;
            json!({"security": "otp-disable"})
        }
        SecurityAction::RevokeSessions { session_id: None } => {
            let revoked =
                super::sessions::revoke_in(Some(&s), &tx, id, own, admin.0.user.id).await?;
            json!({"security": "sessions-revoke", "count": revoked})
        }
        SecurityAction::RevokeSessions {
            session_id: Some(session),
        } => {
            super::sessions::revoke_one(&s, admin.0.user.id, &tx, id, session, admin.0.session_id)
                .await?;
            json!({"security": "sessions-revoke", "count": 1})
        }
        SecurityAction::RevokeToken { token_id } => {
            super::api_tokens::revoke_one(&tx, id, token_id, admin.0.user.id).await?;
            json!({"security": "token-revoke", "token_id": token_id})
        }
    };
    audit(
        &s,
        &tx,
        &admin.0.user,
        "update",
        "platform-users",
        id,
        details,
    )
    .await?;
    tx.commit().await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
const WORKSPACE_SPEC: Spec = Spec {
    search: &["name", "slug"],
    filters: &[],
    sortable: &["name", "slug", "created_at"],
    default_sort: "-created_at",
};
#[derive(FromQueryResult)]
struct PublicWorkspace {
    id: i64,
    name: String,
    timezone: Option<String>,
    slug: String,
    owner_id: i64,
    updated_at: i64,
    created_at: i64,
}
impl PublicWorkspace {
    fn json(self) -> Value {
        json!({"id": Id::from(self.id), "name": self.name, "slug": self.slug, "timezone":self.timezone,"version": self.updated_at, "created_at": self.created_at})
    }
}
fn public_workspaces() -> sea_orm::Select<workspaces::Entity> {
    workspaces::Entity::find().select_only().columns([
        workspaces::Column::Id,
        workspaces::Column::Name,
        workspaces::Column::Timezone,
        workspaces::Column::Slug,
        workspaces::Column::OwnerId,
        workspaces::Column::UpdatedAt,
        workspaces::Column::CreatedAt,
    ])
}
/// The administrator's own place in each workspace: "owner" (created it; the
/// owner never changes), "member" with the role name, or "none" when they only
/// reach it as a platform administrator.
async fn relations(
    db: &impl ConnectionTrait,
    user: Id,
    rows: Vec<PublicWorkspace>,
) -> Result<Vec<Value>> {
    #[derive(FromQueryResult)]
    struct Membership {
        workspace_id: i64,
        role_name: String,
    }
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let roles: HashMap<i64, String> = workspace_members::Entity::find()
        .select_only()
        .column(workspace_members::Column::WorkspaceId)
        .column_as(workspace_roles::Column::Name, "role_name")
        .join(
            JoinType::InnerJoin,
            workspace_members::Entity::belongs_to(workspace_roles::Entity)
                .from(workspace_members::Column::RoleId)
                .to(workspace_roles::Column::Id)
                .into(),
        )
        .filter(workspace_members::Column::UserId.eq(i64::from(user)))
        .filter(workspace_members::Column::State.eq("active"))
        .filter(workspace_members::Column::WorkspaceId.is_in(ids))
        .into_model::<Membership>()
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.workspace_id, row.role_name))
        .collect();
    Ok(rows
        .into_iter()
        .map(|row| {
            let relation = if row.owner_id == i64::from(user) {
                "owner"
            } else if roles.contains_key(&row.id) {
                "member"
            } else {
                "none"
            };
            let role = roles.get(&row.id).cloned().unwrap_or_default();
            let mut value = row.json();
            value["relation"] = json!(relation);
            value["my_role"] = json!(role);
            value
        })
        .collect())
}
pub async fn list_workspaces(
    State(s): State<AppState>,
    admin: Admin,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let q = ListQuery::parse(&WORKSPACE_SPEC, &raw)?;
    let (rows, total) = resource::global_list::<workspaces::Entity, PublicWorkspace>(
        &s.db,
        &admin,
        &WORKSPACE_SPEC,
        public_workspaces(),
        &q,
    )
    .await?;
    let items = relations(&s.db, admin.0.user.id, rows).await?;
    Ok(Json(
        json!({"items": items, "total": total, "page": q.page, "page_size": q.page_size}),
    ))
}
pub async fn get_workspace(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
) -> Result<Json<Value>> {
    let row = public_workspaces()
        .filter(workspaces::Column::Id.eq(i64::from(id)))
        .into_model::<PublicWorkspace>()
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let owner = users::Entity::find_by_id(row.owner_id).one(&s.db).await?;
    let mut value = relations(&s.db, admin.0.user.id, vec![row])
        .await?
        .remove(0);
    value["owner_name"] = json!(owner.as_ref().map(|user| &user.name));
    value["owner_id"] = json!(owner.as_ref().map(|user| Id::from(user.id)));
    let mut counts = serde_json::Map::new();
    macro_rules! count {
        ($entity:ident) => {
            counts.insert(
                stringify!($entity).into(),
                json!(
                    crate::entities::$entity::Entity::find()
                        .filter(crate::entities::$entity::Column::WorkspaceId.eq(i64::from(id)))
                        .count(&s.db)
                        .await?
                ),
            );
        };
    }
    counts.insert(
        "members".into(),
        json!(
            workspace_members::Entity::find()
                .filter(workspace_members::Column::WorkspaceId.eq(i64::from(id)))
                .filter(workspace_members::Column::State.eq("active"))
                .count(&s.db)
                .await?
        ),
    );
    count!(hosts);
    count!(repository_connections);
    count!(credentials);
    count!(pipelines);
    count!(workflows);
    let assets = crate::platform_monitor::query(
        &s.db,
        "SELECT COUNT(*) AS count FROM assets WHERE workspace_id = $1",
        vec![i64::from(id).into()],
    )
    .await?;
    counts.insert(
        "assets".into(),
        assets
            .first()
            .map(|row| row["count"].clone())
            .unwrap_or(json!(0)),
    );
    value["resource_counts"] = Value::Object(counts);
    // Its own file limits beside the platform's, and what its files take.
    let platform = super::resource_policy::load(&s.db).await?;
    value["file_limits"] =
        Value::Object(super::resource_policy::workspace_overrides(&s.db, i64::from(id)).await?);
    value["platform_file_limits"] = json!({
        "file_upload_bytes": platform.file_upload_bytes,
        "file_total_bytes": platform.file_total_bytes,
    });
    value["file_used_bytes"] =
        json!(crate::content_assets::used_bytes(&s.db, i64::from(id)).await?);
    Ok(Json(value))
}
pub async fn create_workspace(
    State(s): State<AppState>,
    admin: Admin,
    Json(body): Json<crate::accounts::workspace::NewWorkspace>,
) -> Result<Json<Value>> {
    let tx = s.db.begin().await?;
    lock(&tx).await?;
    check_admin(&tx, &admin).await?;
    let value = crate::accounts::workspace::create_in(&s, admin.0.user.id, body, &tx).await?;
    let id: Id = serde_json::from_value(value["id"].clone()).map_err(|_| {
        ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("platform.workspaceInvalid"),
        )
    })?;
    audit(
        &s,
        &tx,
        &admin.0.user,
        "create",
        "platform-workspaces",
        id,
        json!({"name": value["name"], "slug": value["slug"],"timezone":value["timezone"]}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(value))
}
#[derive(Deserialize)]
pub struct WorkspaceUpdate {
    name: String,
    version: i64,
    #[serde(default)]
    timezone: Option<String>,
    /// Its own file limits; keys left out follow the platform.
    #[serde(default)]
    file_limits: Option<Value>,
}
pub async fn update_workspace(
    State(s): State<AppState>,
    admin: Admin,
    Path(id): Path<Id>,
    Json(body): Json<WorkspaceUpdate>,
) -> Result<Json<Value>> {
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("workspace.error.name_invalid"),
        ));
    }
    let tx = s.db.begin().await?;
    lock(&tx).await?;
    check_admin(&tx, &admin).await?;
    let row = super::workspace_admin::lock_workspace(&tx, id).await?;
    if row.updated_at != body.version {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("platform.recordChangedOrDeleted"),
        ));
    }
    let limits = body
        .file_limits
        .as_ref()
        .map(super::resource_policy::workspace_limits)
        .transpose()?;
    let saved =
        super::workspace::timezone::update_in(&tx, &row, name, body.timezone.as_deref()).await?;
    let version = saved.updated_at;
    let previous_limits = super::resource_policy::workspace_overrides(&tx, row.id).await?;
    if let Some(limits) = &limits {
        use crate::entities::workspace_resource_limits as wl;
        wl::Entity::delete_by_id(row.id).exec(&tx).await?;
        if !limits.is_empty() {
            wl::Entity::insert(wl::ActiveModel {
                workspace_id: sea_orm::Set(row.id),
                config: sea_orm::Set(Value::Object(limits.clone()).to_string()),
                updated_at: sea_orm::Set(crate::db::now()),
            })
            .exec(&tx)
            .await?;
        }
    }
    audit(
        &s,
        &tx,
        &admin.0.user,
        "update",
        "platform-workspaces",
        id,
        json!({"name": name,"timezone":{"from":row.timezone,"to":saved.timezone},"file_limits":{"from":previous_limits,"to":limits}}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"id": id, "version": version})))
}
pub async fn get_settings(State(s): State<AppState>, _: Admin) -> Result<Json<Value>> {
    let row = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let addresses = super::addresses::Configuration::read(&s, &row)?;
    let mut oauth =
        crate::repositories::auth::OAuthSettings::read(&s, row.repository_oauth.as_deref())?;
    oauth.public_url = addresses.public_url.clone();
    let mut view = oauth.view(&s, row.repository_oauth.is_some());
    view.as_object_mut()
        .unwrap()
        .extend(addresses.view().as_object().unwrap().clone());
    view["id"] = json!("1");
    view["push"] =
        crate::notifications::settings::Config::read(&s, row.push_config.as_deref()).view();
    view.as_object_mut().unwrap().extend(
        super::session_policy::Configuration::read(row.session_config.as_deref())?
            .view()
            .as_object()
            .unwrap()
            .clone(),
    );
    view["resource_limits"] = json!(super::resource_policy::read(
        row.resource_config.as_deref()
    )?);
    view["registration_enabled"] = json!(row.registration_enabled != 0);
    view["runner_auto_update"] = json!(row.runner_auto_update != 0);
    view.as_object_mut().unwrap().extend(
        super::conversation_policy::Configuration::read(row.conversation_config.as_deref())?
            .view()
            .as_object()
            .unwrap()
            .clone(),
    );
    view["footer_html"] = json!(row.footer_html.as_deref().unwrap_or_default());
    view.as_object_mut().unwrap().extend(
        json!(super::site::Configuration::read(
            row.site_config.as_deref()
        )?)
        .as_object()
        .unwrap()
        .clone(),
    );
    view.as_object_mut().unwrap().extend(
        crate::platform_monitor::retention::Limits::read(row.monitor_config.as_deref())?
            .view()
            .as_object()
            .unwrap()
            .clone(),
    );
    view.as_object_mut().unwrap().extend(
        super::mail::Configuration::read(&s, row.mail_config.as_deref())?
            .view()
            .as_object()
            .unwrap()
            .clone(),
    );
    view.as_object_mut().unwrap().extend(
        json!(super::platform_scripts::Configuration::read(
            row.page_scripts.as_deref()
        )?)
        .as_object()
        .unwrap()
        .clone(),
    );
    view["version"] = json!(row.version);
    view["system_version"] = json!(env!("CARGO_PKG_VERSION"));
    view["system_protocol"] = json!(ferry_protocol::VERSION.to_string());
    view["system_instance"] = json!(s.instance_id);
    view["system_runtime"] = json!(format!(
        "{} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    view["system_mode"] = json!(if s.server_mode {
        "Server"
    } else {
        "Desktop / standalone"
    });
    // Unreadable saved settings still open the page, so they can be re-entered;
    // `storage_status` says what is wrong.
    let storage = crate::artifact_store::Configuration::read(&s, row.file_storage.as_deref())
        .unwrap_or_else(|error| {
            tracing::error!(error = %format!("{error:#}"), "saved file storage settings unreadable");
            crate::artifact_store::Configuration {
                kind: "local".into(),
                ..Default::default()
            }
        });
    view.as_object_mut()
        .unwrap()
        .extend(storage.view().as_object().unwrap().clone());
    view["storage_status"] = crate::artifact_store::ArtifactStore::status(&s).await?;
    view["storage_local_path"] = json!(std::path::absolute(&s.data_dir)?.display().to_string());
    view.as_object_mut().unwrap().extend(
        super::login_guard::Configuration::read(&s, row.login_security.as_deref())?
            .view()
            .as_object()
            .unwrap()
            .clone(),
    );
    let geoip = crate::geoip::Configuration::read(&s, row.geoip_config.as_deref())?;
    view.as_object_mut()
        .unwrap()
        .extend(geoip.view().as_object().unwrap().clone());
    Ok(Json(view))
}
pub async fn server_nodes(
    State(s): State<AppState>,
    _: Admin,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let now = db::now();
    let rows = crate::entities::worker_ids::Entity::find()
        .order_by_asc(crate::entities::worker_ids::Column::WorkerId)
        .all(&s.db)
        .await?;
    let items=rows.into_iter().map(|r| {
        let info=r.info.as_deref().and_then(|v|serde_json::from_str::<Value>(v).ok()).unwrap_or(json!({}));
        json!({"worker_id":r.worker_id,"instance_id":r.instance_id,"heartbeat_at":r.heartbeat_at,"online":r.heartbeat_at>now-crate::snowflake::TTL.as_millis() as i64,"current":r.instance_id==s.instance_id,"info":info})
    }).collect::<Vec<_>>();
    let total = items.len();
    let online = items.iter().filter(|v| v["online"] == true).count();
    let size = raw
        .get("page_size")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 200);
    let page = raw
        .get("page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 1024);
    Ok(Json(
        json!({"items":items.into_iter().skip((page-1)*size).take(size).collect::<Vec<_>>(),"total":total,"page":page,"page_size":size,"coverage":{"online":online,"cluster":s.cluster.is_some()}}),
    ))
}
#[derive(Deserialize)]
pub struct SettingsUpdate {
    #[serde(default, deserialize_with = "crate::notifications::settings::present")]
    push: Option<crate::notifications::settings::Patch>,
    version: i64,
    registration_enabled: bool,
    #[serde(default)]
    runner_auto_update: Option<bool>,
    #[serde(default)]
    footer_html: Option<String>,
    #[serde(flatten)]
    oauth: serde_json::Map<String, Value>,
}
pub async fn patch_settings(
    state: State<AppState>,
    admin: Admin,
    body: crate::notifications::Sensitive<SettingsUpdate, true>,
) -> Result<Json<Value>> {
    update_settings(state, admin, Json(body.0)).await
}
pub async fn update_settings(
    State(s): State<AppState>,
    admin: Admin,
    Json(body): Json<SettingsUpdate>,
) -> Result<Json<Value>> {
    let tx = if body.push.is_some() {
        crate::notifications::devices::begin_change(&s.db).await?
    } else {
        s.db.begin().await?
    };
    let row = lock(&tx).await?;
    check_admin(&tx, &admin).await?;
    if row.version != body.version {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("platform.settingsChanged"),
        ));
    }
    if body
        .footer_html
        .as_ref()
        .is_some_and(|content| content.len() > 65536 || content.contains('\0'))
    {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("platform.footerInvalid"),
        ));
    }
    let footer_html = body
        .footer_html
        .clone()
        .or(row.footer_html.clone())
        .filter(|content| !content.trim().is_empty());
    let page_scripts =
        super::platform_scripts::Configuration::update(row.page_scripts.as_deref(), &body.oauth)?;
    let site_config = super::site::Configuration::update(row.site_config.as_deref(), &body.oauth)?;
    let conversation_before =
        super::conversation_policy::Configuration::read(row.conversation_config.as_deref())?;
    let conversation_patched = super::conversation_policy::Configuration::update(
        row.conversation_config.as_deref(),
        &body.oauth,
    )?;
    let conversation_after =
        super::conversation_policy::Configuration::read(Some(&conversation_patched))?;
    let conversation_changed = conversation_before != conversation_after;
    let conversation_config = if conversation_changed {
        Some(conversation_patched)
    } else {
        row.conversation_config.clone()
    };
    let resource_before = super::resource_policy::read(row.resource_config.as_deref())?;
    let resource_config =
        super::resource_policy::update(row.resource_config.as_deref(), &body.oauth)?;
    let resource_after = super::resource_policy::read(resource_config.as_deref())?;
    let resource_changed = resource_before != resource_after;
    let mail_config =
        super::mail::Configuration::update(&s, row.mail_config.as_deref(), &body.oauth)?;
    let session_before = super::session_policy::Configuration::read(row.session_config.as_deref())?;
    let session_config =
        super::session_policy::Configuration::update(row.session_config.as_deref(), &body.oauth)?;
    let session_after = super::session_policy::Configuration::read(session_config.as_deref())?;
    let session_changed = session_before != session_after;
    let login_security =
        super::login_guard::Configuration::update(&s, row.login_security.as_deref(), &body.oauth)?;
    let geoip_config =
        crate::geoip::Configuration::update(&s, row.geoip_config.as_deref(), &body.oauth)?;
    let geoip_changed = geoip_config != row.geoip_config;
    let monitor_limits = crate::platform_monitor::retention::Limits::update(
        row.monitor_config.as_deref(),
        &body.oauth,
    )?;
    let monitor_config = serde_json::to_string(&monitor_limits).map_err(std::io::Error::other)?;
    let runner_auto_update = body
        .runner_auto_update
        .map(i64::from)
        .unwrap_or(row.runner_auto_update);
    let mut repository_oauth = row.repository_oauth.clone();
    let mut addresses = super::addresses::Configuration::read(&s, &row)?;
    addresses.update(&body.oauth)?;
    let access_config = serde_json::to_string(&addresses).map_err(std::io::Error::other)?;
    let file_storage = crate::artifact_store::Configuration::update(
        &s,
        &tx,
        row.file_storage.as_deref(),
        &body.oauth,
    )
    .await?;
    let oauth_changed = body.oauth.keys().any(|key| {
        key == "oauth_public_url"
            || ["github", "gitlab", "gitee", "gitea"]
                .iter()
                .any(|provider| key.starts_with(&format!("oauth_{provider}_")))
    });
    if oauth_changed {
        let mut config =
            crate::repositories::auth::OAuthSettings::read(&s, repository_oauth.as_deref())?;
        // The shared public address is authoritative; a stale legacy
        // oauth_public_url sent alongside it must not overwrite it.
        config.public_url = addresses.public_url.clone();
        let mut patch = body.oauth.clone();
        patch.remove("oauth_public_url");
        config.update(&s, &patch)?;
        repository_oauth = Some(config.seal(&s)?);
    }
    // Storage may probe a remote backend. Finish that work before taking device or outbox locks.
    let push = if let Some(patch) = body.push {
        Some(
            crate::notifications::settings::update(
                &s,
                &tx,
                row.push_config.as_deref(),
                patch,
                admin.0.user.id.into(),
            )
            .await?,
        )
    } else {
        None
    };
    let mut change = platform_state::Entity::update_many();
    if let Some((raw, _)) = &push {
        change = change.col_expr(platform_state::Column::PushConfig, Expr::value(raw.clone()));
    }
    change
        .col_expr(
            platform_state::Column::AccessConfig,
            Expr::value(access_config),
        )
        .col_expr(platform_state::Column::FooterHtml, Expr::value(footer_html))
        .col_expr(platform_state::Column::SiteConfig, Expr::value(site_config))
        .col_expr(
            platform_state::Column::ConversationConfig,
            Expr::value(conversation_config),
        )
        .col_expr(
            platform_state::Column::ResourceConfig,
            Expr::value(resource_config),
        )
        .col_expr(
            platform_state::Column::SessionConfig,
            Expr::value(session_config),
        )
        .col_expr(
            platform_state::Column::LoginSecurity,
            Expr::value(login_security),
        )
        .col_expr(
            platform_state::Column::PageScripts,
            Expr::value(page_scripts),
        )
        .col_expr(
            platform_state::Column::GeoipConfig,
            Expr::value(geoip_config),
        )
        .col_expr(platform_state::Column::MailConfig, Expr::value(mail_config))
        .col_expr(
            platform_state::Column::MonitorConfig,
            Expr::value(monitor_config),
        )
        .col_expr(
            platform_state::Column::FileStorage,
            Expr::value(file_storage),
        )
        .col_expr(
            platform_state::Column::RunnerAutoUpdate,
            Expr::value(runner_auto_update),
        )
        .col_expr(
            platform_state::Column::RepositoryOauth,
            Expr::value(repository_oauth),
        )
        .col_expr(
            platform_state::Column::RegistrationEnabled,
            Expr::value(i64::from(body.registration_enabled)),
        )
        .col_expr(
            platform_state::Column::Version,
            Expr::value(row.version + 1),
        )
        .filter(platform_state::Column::Id.eq(1))
        .exec(&tx)
        .await
        .map_err(crate::notifications::settings::database)?;
    let mut details = json!({"registration_enabled": body.registration_enabled, "runner_auto_update":runner_auto_update != 0, "repository_oauth_updated": oauth_changed, "geoip_updated": geoip_changed, "footer_updated":body.footer_html.is_some(), "scripts_updated":body.oauth.keys().any(|key|key.starts_with("analytics_")), "site_updated":body.oauth.keys().any(|key|key.starts_with("site_")), "otp_settings_updated":body.oauth.contains_key("otp_enabled"), "resource_policy_updated":resource_changed, "resource_policy":if resource_changed {json!({"before":resource_before,"after":resource_after})} else {Value::Null}, "conversation_policy_updated":conversation_changed, "conversation_policy":if conversation_changed {json!({"before":conversation_before,"after":conversation_after})} else {Value::Null}, "session_policy_updated":session_changed, "session_policy":if session_changed {json!({"before":session_before,"after":session_after})} else {Value::Null}});
    if let Some((_, audit)) = push {
        details["push"] = audit;
    }
    audit(
        &s,
        &tx,
        &admin.0.user,
        "update",
        "platform-settings",
        Id::from(1),
        details,
    )
    .await?;
    tx.commit().await?;
    if geoip_changed {
        s.geoip.reload();
    }
    if let Ok(mut limits) = s.monitor.limits.lock() {
        *limits = monitor_limits;
    }
    Ok(Json(json!({"id": "1", "version": row.version + 1})))
}

/// Deployment identity is public; never expose the rest of platform settings.
pub async fn footer(State(s): State<AppState>) -> Result<impl axum::response::IntoResponse> {
    let row = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut view = json!(super::site::Configuration::read(
        row.site_config.as_deref()
    )?);
    view["content"] = json!(row.footer_html.unwrap_or_default());
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(view)))
}

#[cfg(test)]
mod user_tests;
#[cfg(test)]
mod resource_policy_tests {
    use super::*;
    #[tokio::test]
    async fn storage_failure_precedes_notification_locks() {
        let (_dir, s) = crate::agents::tests::setup().await;
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1))
            .filter(users::Column::Id.eq(1))
            .exec(&s.db)
            .await
            .unwrap();
        let admin = Admin(auth::Account {
            user: crate::agents::tests::admin(1).user,
            session_id: 0.into(),
            token_id: None,
            token_workspace: None,
        });
        let row = platform_state::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        // A device lookup would fail before storage validation if the lock order regresses.
        s.db.execute_unprepared("ALTER TABLE push_devices RENAME TO unavailable_devices")
            .await
            .unwrap();
        let body: SettingsUpdate = serde_json::from_value(json!({
            "version": row.version,
            "registration_enabled": true,
            "storage_kind": "s3",
            "storage_endpoint": false,
            "push": {"fcm":{"clear":true,"enabled":false}}
        }))
        .unwrap();
        let expected = crate::artifact_store::Configuration::update(
            &s,
            &s.db,
            row.file_storage.as_deref(),
            &body.oauth,
        )
        .await
        .unwrap_err();
        let err = update_settings(State(s.clone()), admin, Json(body))
            .await
            .unwrap_err();
        assert_eq!((err.0, err.1), (expected.0, expected.1));
        let after = platform_state::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.version, row.version);
        assert!(after.push_config == row.push_config);
    }

    #[tokio::test]
    async fn settings_extraction_keeps_legacy_errors_without_diagnostics() {
        use axum::{
            body::{Body, to_bytes},
            extract::{FromRequest, Request},
            response::IntoResponse,
        };
        let oversized = " ".repeat(2 * 1024 * 1024 + 1);
        for (mime, raw) in [
            ("application/json", oversized.as_str()),
            ("text/plain", r#"{"version":1,"registration_enabled":true}"#),
            (
                "application/json",
                r#"{"version":"private-value","registration_enabled":true}"#,
            ),
            (
                "application/json",
                r#"{"version":1,"registration_enabled":true"#,
            ),
            ("application/json", "[]"),
            ("application/problem+json", "{}"),
            ("application/json; broken", "{}"),
        ] {
            let req = || {
                Request::builder()
                    .header("content-type", mime)
                    .body(Body::from(raw.to_owned()))
                    .unwrap()
            };
            let old = Json::<SettingsUpdate>::from_request(req(), &())
                .await
                .err()
                .unwrap()
                .into_response();
            let new =
                crate::notifications::Sensitive::<SettingsUpdate, true>::from_request(req(), &())
                    .await
                    .err()
                    .unwrap()
                    .into_response();
            assert_eq!(new.status(), old.status());
            let summary: Value =
                serde_json::from_slice(&to_bytes(old.into_body(), 4096).await.unwrap()).unwrap();
            let actual: Value =
                serde_json::from_slice(&to_bytes(new.into_body(), 4096).await.unwrap()).unwrap();
            assert_eq!(actual, json!({"error":summary["error"]}));
        }
        for raw in [
            r#"{"version":1,"registration_enabled":true,"push":null}"#,
            r#"{"version":1,"registration_enabled":true,"push":{"private-value":true}}"#,
        ] {
            let req = Request::builder()
                .header("content-type", "application/json")
                .body(Body::from(raw))
                .unwrap();
            let error =
                crate::notifications::Sensitive::<SettingsUpdate, true>::from_request(req, &())
                    .await
                    .err()
                    .unwrap();
            assert_eq!(error.0, axum::http::StatusCode::BAD_REQUEST);
            assert!(!format!("{error:?}").contains("private-value"));
        }
    }

    #[test]
    fn push_is_never_forwarded_to_oauth() {
        let valid = r#"{"version":1,"registration_enabled":true,"push":{"enabled":false},"oauth_public_url":""}"#;
        let input = serde_json::from_str::<SettingsUpdate>(valid).unwrap();
        assert!(input.push.is_some());
        assert!(!input.oauth.contains_key("push"));
        assert!(input.oauth.contains_key("oauth_public_url"));
        for raw in [
            r#"{"version":1,"registration_enabled":true,"push":null}"#,
            r#"{"version":1,"registration_enabled":true,"push":{},"push":{}}"#,
            r#"{"version":1,"registration_enabled":true,"push":{"fcm":{"paused":true}}}"#,
        ] {
            assert!(serde_json::from_str::<SettingsUpdate>(raw).is_err());
        }
    }
    #[tokio::test]
    async fn resource_policy_defaults_and_admin_persistence_preserve_legacy_settings() {
        let (_dir, s) = crate::agents::tests::setup().await;
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1))
            .filter(users::Column::Id.eq(1))
            .exec(&s.db)
            .await
            .unwrap();
        let legacy = r#"{"instructions":"Keep instructions","tool_response_limit_kib":4096,"default_approval_mode":"request"}"#;
        platform_state::Entity::update_many()
            .col_expr(
                platform_state::Column::ConversationConfig,
                Expr::value(legacy),
            )
            .exec(&s.db)
            .await
            .unwrap();
        let admin = || {
            Admin(auth::Account {
                user: crate::agents::tests::admin(1).user,
                session_id: 0.into(),
                token_id: None,
                token_workspace: None,
            })
        };
        let before = get_settings(State(s.clone()), admin()).await.unwrap().0;
        assert!(before["resource_limits"].is_object());
        assert!(
            before["resource_limits"]
                .as_object()
                .unwrap()
                .values()
                .all(Value::is_null)
        );
        let body = || {
            serde_json::from_value(json!({"version":before["version"],"registration_enabled":true,"resource_limits":{"file_count":3,"tool_response_bytes":10000000}})).unwrap()
        };
        update_settings(State(s.clone()), admin(), Json(body()))
            .await
            .unwrap();
        let after = get_settings(State(s.clone()), admin()).await.unwrap().0;
        assert_eq!(after["resource_limits"]["file_count"], 3);
        assert_eq!(after["resource_limits"]["tool_response_bytes"], 10000000);
        assert_eq!(after["resource_limits"]["file_upload_bytes"], Value::Null);
        assert_eq!(
            crate::accounts::resource_policy::load(&s.db)
                .await
                .unwrap()
                .file_count,
            Some(3)
        );
        let record = crate::entities::activity::Entity::find()
            .filter(crate::entities::activity::Column::Resource.eq("platform-settings"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let details: Value = serde_json::from_str(&record.details).unwrap();
        assert_eq!(details["resource_policy_updated"], true);
        assert_eq!(
            details["resource_policy"]["before"]["file_count"],
            Value::Null
        );
        assert_eq!(details["resource_policy"]["after"]["file_count"], 3);
        let invalid = serde_json::from_value(json!({"version":after["version"],"registration_enabled":true,"resource_limits":{"file_count":0}})).unwrap();
        assert_eq!(
            update_settings(State(s.clone()), admin(), Json(invalid))
                .await
                .unwrap_err()
                .0,
            axum::http::StatusCode::BAD_REQUEST
        );
        assert_eq!(
            crate::accounts::resource_policy::load(&s.db)
                .await
                .unwrap()
                .file_count,
            Some(3)
        );
        assert_eq!(
            platform_state::Entity::find_by_id(1)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .conversation_config
                .as_deref(),
            Some(legacy)
        );
        assert_eq!(
            update_settings(State(s.clone()), admin(), Json(body()))
                .await
                .unwrap_err()
                .0,
            axum::http::StatusCode::CONFLICT
        );
        let clear = serde_json::from_value(json!({"version":after["version"],"registration_enabled":true,"resource_limits":{"file_count":null,"tool_response_bytes":null}})).unwrap();
        update_settings(State(s.clone()), admin(), Json(clear))
            .await
            .unwrap();
        let after = get_settings(State(s.clone()), admin()).await.unwrap().0;
        assert!(
            after["resource_limits"]
                .as_object()
                .unwrap()
                .values()
                .all(Value::is_null)
        );
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(0))
            .filter(users::Column::Id.eq(1))
            .exec(&s.db)
            .await
            .unwrap();
        let denied = serde_json::from_value(json!({"version":after["version"],"registration_enabled":true,"resource_limits":{"file_count":4}})).unwrap();
        assert_eq!(
            update_settings(State(s.clone()), admin(), Json(denied))
                .await
                .unwrap_err()
                .0,
            axum::http::StatusCode::FORBIDDEN
        );
    }
}
