//! Preview holes: a public `/holes/{token}/` link to a loopback port on a
//! Runner host, for remote preview. Design: docs/design/preview-holes-design.md.
//!
//! This module is the workspace resource (list, create, edit, revoke, delete,
//! probe) and the background reachability monitor; `proxy` is the public
//! route and everything that keeps its connections bounded.

mod domain;
pub(crate) mod ingress;
mod owned;
mod proxy;
#[cfg(test)]
mod tests;
pub(crate) mod tls;

pub(crate) use domain::{dispatch, token as preview_token};
pub(crate) use owned::{OwnedRequest, open_owned, revoke_source, wait_ready, wait_review};
pub use proxy::{redact, serve, serve_root};

use crate::{
    accounts::workspace::Scope,
    db,
    entities::{holes, hosts},
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait,
    IntoActiveModel, QueryFilter, QueryOrder, QuerySelect,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/holes", get(list).post(create))
        .route("/{workspace}/preview-ingresses", get(ingress_options))
        .route(
            "/{workspace}/holes/{id}",
            get(detail).patch(update).delete(remove),
        )
        .route("/{workspace}/holes/{id}/revocations", post(revoke))
        .route("/{workspace}/holes/{id}/probes", post(probe_now))
        .route("/{workspace}/holes/{id}/reviews", post(owned::review))
}

const SPEC: Spec = Spec {
    search: &["name"],
    filters: &["host_id", "source_kind", "source_id", "source_ref"],
    sortable: &["name", "created_at", "expires_at"],
    default_sort: "-created_at",
};
async fn ingress_options(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("holes.read")?;
    let config = crate::accounts::addresses::Configuration::load(&s, &s.db).await?;
    Ok(Json(json!({"items": [
        {"id":"domain","available":!config.preview_domain.is_empty(),"public_access":false},
        {"id":"ip_port","available":config.preview.preview_ip_enabled && config.preview.preview_public_acknowledged,"public_access":true},
        {"id":"cloudflare","available":config.preview.preview_quick_enabled && config.preview.preview_public_acknowledged,"public_access":true}
    ],"total":3,"page":1,"page_size":3,"default_mode":config.preview.preview_default_mode})))
}
/// The validity periods offered; anything else is refused.
const TTL_HOURS: [i64; 4] = [1, 8, 24, 168];
const HOUR_MS: i64 = 3_600_000;
const NAME_LIMIT: usize = 128;
const ERROR_LIMIT: usize = 512;
/// How often active holes are checked for a reachable local service.
const PROBE_EVERY: Duration = Duration::from_secs(15);
const PROBE_BATCH: u64 = 200;
const PROBE_PARALLEL: usize = 16;

fn invalid() -> ApiError {
    ApiError::localized(StatusCode::BAD_REQUEST, Message::new("holes.invalid"))
}
fn changed() -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new("holes.changed"))
}
fn revoked() -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new("holes.revoked"))
}

/// Derived, never stored: see design section 7.
pub(crate) fn state(row: &holes::Model, now: i64) -> &'static str {
    if row.revoked_at > 0 {
        "revoked"
    } else if row.expires_at <= now {
        "expired"
    } else {
        "active"
    }
}

fn aad(row: &holes::Model) -> String {
    crate::vault::aad(&row.workspace_id.to_string(), "holes", &row.id.to_string())
}

async fn find(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<holes::Model> {
    scope.require("holes.read")?;
    holes::Entity::find_by_id(i64::from(id))
        .filter(holes::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

pub(crate) async fn views(
    s: &AppState,
    scope: &Scope,
    rows: Vec<holes::Model>,
) -> Result<Vec<Value>> {
    use crate::resources::names::{self, Kind, of};
    let now = db::now();
    let host_ids = rows.iter().map(|row| row.host_id).collect::<Vec<_>>();
    let online = hosts::Entity::find()
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(hosts::Column::Id.is_in(host_ids))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|host| (host.id, host.state == "online"))
        .collect::<HashMap<_, _>>();
    // Whether a separate-domain preview may keep cookies and a real origin.
    let separate = crate::accounts::addresses::Configuration::load(s, &s.db)
        .await
        .map(|config| proxy::Cookies::of(&config) != proxy::Cookies::Isolated)
        .unwrap_or(false);
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let url = link(s, &row).await?;
        let entry = ingress::Entry::read(s, &row)?;
        let mode = entry.as_ref().map_or("domain", |e| e.mode.as_str());
        let available = match &entry {
            Some(entry) => !url.is_empty() && ingress::available(s, &row, entry).await?,
            None => state(&row, now) == "active" && !url.is_empty(),
        };
        values.push(json!({
            "id": Id::from(row.id),
            "host_id": Id::from(row.host_id),
            "host_online": online.get(&row.host_id).copied().unwrap_or(false),
            "name": row.name,
            "target_port": row.target_port,
            "target_host": row.target_host,
            "target_scheme": row.target_scheme,
            "target_tls_insecure": row.target_tls_insecure,
            "strip_prefix": row.strip_prefix,
            "url": url,
            "ingress_mode": mode,
            "ingress_available": available,
            "public_access": mode != "domain",
            // "separate": its own site, cookies and script storage work;
            // "isolated": cookies are not passed and the page is sandboxed.
            "cookie_mode": if mode == "domain" && separate { "separate" } else { "isolated" },
            "state": state(&row, now),
            "expires_at": row.expires_at,
            "revoked_at": row.revoked_at,
            "probe_state": row.probe_state,
            "probe_error": explain_probe_error(crate::i18n::current_locale(), &row.probe_error),
            "source_kind": row.source_kind,
            "source_id": Id::from(row.source_id),
            "source_ref": row.source_ref,
            "review_state": row.review_state,
            "reviewed_at": row.reviewed_at,
            "reviewed_by": Id::from(row.reviewed_by),
            "probed_at": row.probed_at,
            "active_connections": proxy::active(row.id),
            "created_at": row.created_at,
            "created_by": Id::from(row.created_by),
            "updated_at": row.updated_at,
            "updated_by": Id::from(row.updated_by),
            "version": row.version,
        }));
    }
    names::attach(
        &s.db,
        scope.workspace_id,
        &mut values,
        &[
            of("host_id", "host_name", Kind::Host),
            of("created_by", "created_by_name", Kind::User),
        ],
    )
    .await?;
    Ok(values)
}

/// Root-relative: only the browser knows the external scheme and host.
pub(crate) async fn link(s: &AppState, row: &holes::Model) -> Result<String> {
    if let Some(entry) = ingress::Entry::read(s, row)? {
        if entry.mode != "domain" {
            return Ok(format!("{}/", entry.origin));
        }
    }
    let config = crate::accounts::addresses::Configuration::load(s, &s.db).await?;
    if config.preview_domain.is_empty() {
        return Ok(String::new());
    }
    let token = s.vault.open_secret(&row.token_sealed, &aad(row))?;
    Ok(format!(
        "{}/",
        config.preview_origin(&domain::label(&token)?)?
    ))
}

async fn view(s: &AppState, scope: &Scope, id: Id) -> Result<Value> {
    let row = find(&s.db, scope, id).await?;
    Ok(views(s, scope, vec![row]).await?.remove(0))
}

fn checked_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_LIMIT {
        return Err(invalid());
    }
    Ok(name.to_owned())
}

fn checked_ttl(hours: i64) -> Result<i64> {
    if TTL_HOURS.contains(&hours) {
        Ok(hours * HOUR_MS)
    } else {
        Err(invalid())
    }
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("holes.read")?;
    let now = db::now();
    // State is derived, so it is a condition rather than a column filter.
    let condition = match raw.remove("state").as_deref() {
        None | Some("") => Condition::all(),
        Some("active") => Condition::all()
            .add(holes::Column::RevokedAt.eq(0))
            .add(holes::Column::ExpiresAt.gt(now)),
        Some("expired") => Condition::all()
            .add(holes::Column::RevokedAt.eq(0))
            .add(holes::Column::ExpiresAt.lte(now)),
        Some("revoked") => Condition::all().add(holes::Column::RevokedAt.gt(0)),
        Some(_) => return Err(invalid()),
    };
    let query = ListQuery::parse(&SPEC, &raw)?;
    let (rows, total) = resource::list::<holes::Entity, holes::Model>(
        &s.db,
        &SPEC,
        holes::Entity::find().filter(condition),
        &scope.workspace_id,
        &query,
    )
    .await?;
    Ok(Json(json!({
        "items": views(&s, &scope, rows).await?,
        "total": total,
        "page": query.page,
        "page_size": query.page_size,
    })))
}

pub async fn detail(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    Ok(Json(view(&s, &scope, id).await?))
}

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    host_id: Id,
    target_port: i64,
    /// Empty: the Runner's own loopback. Otherwise a private-network IP or name.
    #[serde(default)]
    target_host: String,
    /// "http" (default) or "https".
    #[serde(default)]
    target_scheme: String,
    /// HTTPS only: skip certificate verification (self-signed devices).
    #[serde(default)]
    target_tls_insecure: bool,
    #[serde(default = "default_strip")]
    strip_prefix: bool,
    ttl_hours: i64,
    ingress_mode: Option<String>,
    #[serde(default)]
    public_access_acknowledged: bool,
}
fn default_strip() -> bool {
    true
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("holes.create")?;
    let config = crate::accounts::addresses::Configuration::load(&s, &s.db).await?;
    let mode = ingress::chosen(
        &config,
        body.ingress_mode.as_deref(),
        body.public_access_acknowledged,
        false,
    )?;
    let name = checked_name(&body.name)?;
    let ttl = checked_ttl(body.ttl_hours)?;
    if !(1..=65535).contains(&body.target_port) {
        return Err(invalid());
    }
    let target_host = checked_target_host(&body.target_host)?;
    let (target_scheme, target_tls_insecure) =
        checked_scheme(&body.target_scheme, body.target_tls_insecure)?;
    let mut row = prepare_row(
        &s,
        &scope,
        NewHole {
            host_id: body.host_id,
            name,
            target_port: body.target_port,
            target_host,
            target_scheme,
            target_tls_insecure,
            strip_prefix: body.strip_prefix,
            expires_at: db::now() + ttl,
            source: ("manual", 0, String::new()),
            review_state: "none",
        },
    )
    .await?;
    let prepared = ingress::prepare(&s, &row, &config, &mode).await?;
    row.ingress_config = Some(prepared.entry.seal(&s, &row)?);
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    insert_row(&tx, &scope, &row).await?;
    ingress::activate(&tx, &s, &row, &prepared).await?;
    let id = Id::from(row.id);
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "create",
        "holes",
        &id,
        json!({"name": row.name, "host_id": body.host_id, "target_port": row.target_port,
               "target_host": row.target_host, "target_scheme": row.target_scheme,
               "target_tls_insecure": row.target_tls_insecure,
               "strip_prefix": row.strip_prefix, "ttl_hours": body.ttl_hours,
               "ingress_mode": mode, "public_access_acknowledged":body.public_access_acknowledged}),
    )
    .await?;
    tx.commit().await?;
    ingress::publish(&s, &row, prepared);
    Ok((StatusCode::CREATED, Json(view(&s, &scope, id).await?)))
}

/// "http" (the default) or "https"; skipping certificate checks only makes
/// sense, and is only allowed, for HTTPS.
fn checked_scheme(scheme: &str, insecure: bool) -> Result<(String, bool)> {
    let scheme = match scheme.trim().to_ascii_lowercase().as_str() {
        "" | "http" => "http",
        "https" => "https",
        _ => {
            return Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                Message::new("holes.targetSchemeInvalid"),
            ));
        }
    };
    if insecure && scheme != "https" {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("holes.insecureNeedsHttps"),
        ));
    }
    Ok((scheme.to_owned(), insecure))
}

/// An IP literal or DNS name, without scheme, port or path. Public IP literals
/// are refused here; names are resolved and checked by the Runner itself.
fn checked_target_host(value: &str) -> Result<String> {
    let host = value.trim().trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return Ok(String::new());
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return if proxy::private_target(ip) {
            Ok(if ip.is_loopback() {
                String::new()
            } else {
                ip.to_string()
            })
        } else {
            Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("holes.targetNotPrivate"),
            ))
        };
    }
    let valid = host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if !valid {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("holes.targetInvalid"),
        ));
    }
    Ok(host.to_ascii_lowercase())
}

/// What differs between a manual preview and one a pipeline or workflow opens.
pub(crate) struct NewHole {
    pub host_id: Id,
    pub name: String,
    pub target_port: i64,
    pub target_host: String,
    pub target_scheme: String,
    pub target_tls_insecure: bool,
    pub strip_prefix: bool,
    pub expires_at: i64,
    /// kind, id, ref: see design section 3.
    pub source: (&'static str, i64, String),
    pub review_state: &'static str,
}

/// The one place a preview row is created: the host must be a runner host in
/// the caller's workspace, and only a hash and a sealed copy of the token are kept.
async fn prepare_row(s: &AppState, scope: &Scope, new: NewHole) -> Result<holes::Model> {
    let host = hosts::Entity::find_by_id(i64::from(new.host_id))
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(hosts::Column::Connection.eq("runner"))
        .one(&s.db)
        .await?
        .ok_or_else(invalid)?;
    crate::members::ownership::usable(&s.db, &host, scope.workspace_id).await?;
    crate::members::ownership::preview_destination(&s.db, &new.target_host, new.target_port as u16)
        .await?;
    let id = s.next_id()?;
    let now = db::now();
    let token = crate::hosts::runner::secret();
    let (source_kind, source_id, source_ref) = new.source;
    let mut row = holes::Model {
        id: id.into(),
        workspace_id: scope.workspace_id.into(),
        host_id: new.host_id.into(),
        name: new.name,
        target_port: new.target_port,
        target_host: new.target_host,
        target_scheme: new.target_scheme,
        target_tls_insecure: new.target_tls_insecure,
        strip_prefix: new.strip_prefix,
        token_hash: crate::hosts::runner::fingerprint(&token),
        token_sealed: String::new(),
        ingress_config: None,
        expires_at: new.expires_at,
        revoked_at: 0,
        revoked_by: 0,
        probe_state: "unknown".into(),
        probe_error: String::new(),
        probed_at: 0,
        probed_by: 0,
        created_at: now,
        created_by: scope.user.id.into(),
        updated_at: now,
        updated_by: scope.user.id.into(),
        version: 1,
        source_kind: source_kind.into(),
        source_id,
        source_ref,
        review_state: new.review_state.into(),
        reviewed_at: 0,
        reviewed_by: 0,
    };
    row.token_sealed = s.vault.seal(&token, &aad(&row))?;
    Ok(row)
}

async fn insert_row(conn: &impl ConnectionTrait, scope: &Scope, row: &holes::Model) -> Result<()> {
    // Recheck inside the transaction: a host may have been deleted while a tunnel started.
    hosts::Entity::find_by_id(row.host_id)
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(hosts::Column::Connection.eq("runner"))
        .one(conn)
        .await?
        .ok_or_else(invalid)?;
    holes::Entity::insert(row.clone().into_active_model())
        .exec(conn)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct UpdateBody {
    version: i64,
    name: Option<String>,
    strip_prefix: Option<bool>,
    target_scheme: Option<String>,
    target_tls_insecure: Option<bool>,
    /// Present means "extend": the new expiry counts from now.
    ttl_hours: Option<i64>,
    ingress_mode: Option<String>,
    #[serde(default)]
    public_access_acknowledged: bool,
    #[serde(default)]
    reconnect_ingress: bool,
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<UpdateBody>,
) -> Result<Json<Value>> {
    scope.require("holes.update")?;
    let mut replacement = None;
    if let Some(mode) = body.ingress_mode.as_deref() {
        let mut row = find(&s.db, &scope, id).await?;
        if row.source_kind != "manual" || row.revoked_at > 0 || row.version != body.version {
            return Err(changed());
        }
        let current_mode =
            ingress::Entry::read(&s, &row)?.map_or_else(|| "domain".into(), |entry| entry.mode);
        if body.reconnect_ingress || current_mode != mode {
            let config = crate::accounts::addresses::Configuration::load(&s, &s.db).await?;
            let mode =
                ingress::chosen(&config, Some(mode), body.public_access_acknowledged, false)?;
            if let Some(hours) = body.ttl_hours {
                row.expires_at = db::now() + checked_ttl(hours)?;
            }
            if row.expires_at <= db::now() {
                return Err(ingress::error("holes.notActive"));
            }
            let token = crate::hosts::runner::secret();
            row.token_hash = crate::hosts::runner::fingerprint(&token);
            row.token_sealed = s.vault.seal(&token, &aad(&row))?;
            let prepared = ingress::prepare(&s, &row, &config, &mode).await?;
            row.ingress_config = Some(prepared.entry.seal(&s, &row)?);
            replacement = Some((row, prepared));
        }
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let old = find(&tx, &scope, id).await?;
    if old.revoked_at > 0 {
        return Err(revoked());
    }
    // A pipeline or workflow owns its preview's lifetime; it can only be revoked.
    if old.source_kind != "manual" {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("holes.automatic"),
        ));
    }
    if old.version != body.version {
        return Err(changed());
    }
    let now = db::now();
    let mut row = old.clone().into_active_model();
    let mut details = serde_json::Map::new();
    if let Some((next, prepared)) = &replacement {
        row.token_hash = Set(next.token_hash.clone());
        row.token_sealed = Set(next.token_sealed.clone());
        row.ingress_config = Set(next.ingress_config.clone());
        ingress::activate(&tx, &s, next, prepared).await?;
        details.insert("ingress_mode".into(), json!(prepared.entry.mode));
        details.insert(
            "public_access_acknowledged".into(),
            json!(body.public_access_acknowledged),
        );
    }
    if let Some(name) = &body.name {
        let name = checked_name(name)?;
        details.insert("name".into(), json!(name));
        row.name = Set(name);
    }
    if let Some(strip) = body.strip_prefix {
        details.insert("strip_prefix".into(), json!(strip));
        row.strip_prefix = Set(strip);
    }
    // How Ferry talks to the target; live connections are cut after commit so
    // nothing keeps using the old scheme or certificate policy.
    let mut transport_changed = false;
    if body.target_scheme.is_some() || body.target_tls_insecure.is_some() {
        let scheme = body.target_scheme.as_deref().unwrap_or(&old.target_scheme);
        let insecure = body
            .target_tls_insecure
            .unwrap_or(old.target_tls_insecure && scheme == "https");
        let (scheme, insecure) = checked_scheme(scheme, insecure)?;
        if scheme != old.target_scheme || insecure != old.target_tls_insecure {
            transport_changed = true;
            details.insert("target_scheme".into(), json!(scheme));
            details.insert("target_tls_insecure".into(), json!(insecure));
            row.target_scheme = Set(scheme);
            row.target_tls_insecure = Set(insecure);
        }
    }
    if let Some(hours) = body.ttl_hours {
        details.insert("ttl_hours".into(), json!(hours));
        row.expires_at = Set(now + checked_ttl(hours)?);
    }
    row.updated_at = Set(now);
    row.updated_by = Set(scope.user.id.into());
    row.version = Set(old.version.checked_add(1).ok_or_else(changed)?);
    row.update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "update",
        "holes",
        &id,
        Value::Object(details),
    )
    .await?;
    tx.commit().await?;
    if transport_changed {
        proxy::close(old.id);
    }
    if let Some((row, prepared)) = replacement {
        proxy::close(old.id);
        ingress::stop(&s, old.id).await;
        ingress::publish(&s, &row, prepared);
    }
    Ok(Json(view(&s, &scope, id).await?))
}

pub async fn revoke(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("holes.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let old = find(&tx, &scope, id).await?;
    if old.revoked_at > 0 {
        return Err(revoked());
    }
    let now = db::now();
    let mut row = old.clone().into_active_model();
    row.revoked_at = Set(now);
    row.revoked_by = Set(scope.user.id.into());
    row.updated_at = Set(now);
    row.updated_by = Set(scope.user.id.into());
    row.version = Set(old.version.checked_add(1).ok_or_else(changed)?);
    row.update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "revoke",
        "holes",
        &id,
        json!({"name": old.name}),
    )
    .await?;
    tx.commit().await?;
    proxy::close(old.id);
    ingress::stop(&s, old.id).await;
    crate::workflows::preview::nudge(&s.db, &old).await?;
    Ok(Json(view(&s, &scope, id).await?))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("holes.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let old = find(&tx, &scope, id).await?;
    holes::Entity::delete_by_id(old.id).exec(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "delete",
        "holes",
        &id,
        json!({"name": old.name}),
    )
    .await?;
    tx.commit().await?;
    proxy::close(old.id);
    ingress::stop(&s, old.id).await;
    crate::workflows::preview::nudge(&s.db, &old).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn probe_now(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("holes.update")?;
    let row = find(&s.db, &scope, id).await?;
    if state(&row, db::now()) != "active" {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("holes.notActive"),
        ));
    }
    proxy::probe(&s, &row).await;
    crate::hosts::activity(&s, &scope, "probe", "holes", &id, json!({"name": row.name})).await?;
    Ok(Json(view(&s, &scope, id).await?))
}

/// Deleting a host deletes its holes in the same transaction. Returns the ids
/// so the caller can cut their live connections once the delete is committed.
pub(crate) async fn delete_for_host(
    s: &AppState,
    conn: &impl ConnectionTrait,
    scope: &Scope,
    host_id: Id,
) -> Result<Vec<i64>> {
    let rows = holes::Entity::find()
        .filter(holes::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(holes::Column::HostId.eq(host_id))
        .all(conn)
        .await?;
    for row in &rows {
        holes::Entity::delete_by_id(row.id).exec(conn).await?;
        crate::hosts::activity_in(
            s,
            conn,
            scope,
            "delete",
            "holes",
            &Id::from(row.id),
            json!({"name": row.name, "reason": "host-deleted"}),
        )
        .await?;
    }
    Ok(rows.into_iter().map(|row| row.id).collect())
}

/// Cuts the live connections of holes that no longer exist.
pub(crate) fn close_all(ids: &[i64]) {
    for id in ids {
        proxy::close(*id);
    }
}

/// Background reachability monitor (design section 9). One replica at a time.
pub async fn monitor(s: AppState, mut drain: tokio::sync::watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(PROBE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let owner = format!("holes-probe:{}", s.instance_id);
    loop {
        tokio::select! {
            _ = drain.changed() => { ingress::tick(&s, true).await; break; },
            _ = tick.tick() => {
                // Once the scheduler is active, `holes.probe` does this on one node.
                if !s.scheduler.active() {
                    if let Err(error) = probe_round(&s, &owner).await {
                        tracing::warn!(%error, "预览穿透探测失败");
                    }
                    if let Err(error) = owned::sweep(&s).await {
                        tracing::warn!(%error, "预览穿透来源回收失败");
                    }
                }
                proxy::forget_stale();
                ingress::tick(&s, false).await;
            }
        }
    }
}

/// The `holes.probe` task: one probe round, then reclaim orphaned sources.
pub(crate) async fn probe_task(s: &AppState) -> Result<()> {
    probe_round(s, &format!("holes-probe:{}", s.instance_id)).await?;
    owned::sweep(s).await
}

async fn probe_round(s: &AppState, owner: &str) -> Result<()> {
    use futures::StreamExt;
    let now = db::now();
    let ttl = i64::try_from(PROBE_EVERY.as_millis()).unwrap_or(i64::MAX) * 2;
    if !crate::lock::acquire(&s.db, "holes-probe", owner, now, ttl).await? {
        return Ok(());
    }
    let rows = holes::Entity::find()
        .filter(holes::Column::RevokedAt.eq(0))
        .filter(holes::Column::ExpiresAt.gt(now))
        .order_by_asc(holes::Column::ProbedAt)
        .limit(PROBE_BATCH)
        .all(&s.db)
        .await?;
    futures::stream::iter(rows)
        .for_each_concurrent(PROBE_PARALLEL, |row| async move {
            proxy::probe(s, &row).await;
        })
        .await;
    Ok(())
}

/// Stored probe error text is bounded by the column.
fn bounded(text: &str) -> String {
    text.chars().take(ERROR_LIMIT).collect()
}

/// The stored probe failure in the reader's language. macOS reports a blocked
/// LAN connection from a background service as "No route to host" (os error 65,
/// only macOS uses that number for it), so that case gets the fix next to it.
pub(crate) fn explain_probe_error(locale: crate::i18n::Locale, stored: &str) -> String {
    let text = crate::i18n::render_stored(locale, stored);
    if text.contains("(os error 65)") {
        let hint = crate::i18n::render(locale, &crate::i18n::Message::new("holes.macLocalNetwork"));
        format!(
            "{text}
{hint}"
        )
    } else {
        text
    }
}
