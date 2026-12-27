//! Offline IP location for sign-in records. Addresses never leave the server:
//! only the databases are downloaded, and not before a public address needs
//! locating, so LAN and desktop installations make no such requests.
mod feeds;
pub mod history;
mod readers;
mod resolve;
#[cfg(test)]
mod tests;
mod update;

use crate::{
    db,
    entities::platform_state,
    error::{ApiError, Json, Result},
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use readers::Database;
pub use resolve::Location;
use resolve::{Kind, Vote};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    net::IpAddr,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

pub(crate) const AAD: &str = "platform/geoip/v1";
/// How often settings, requests and due times are looked at; downloads are
/// far rarer.
const TICK: Duration = Duration::from_secs(30);

/// A request older than this is not acted on by a node that just started.
const RECENT: i64 = 10 * 60_000;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Configuration {
    pub enabled: bool,
    pub update_hours: i64,
    pub history_days: i64,
    maxmind_account: String,
    maxmind_key: String,
    ip2location_token: String,
}
impl Default for Configuration {
    fn default() -> Self {
        Self {
            enabled: true,
            // The providers publish twice a week at most; this keeps the delay
            // short without wasting requests.
            update_hours: 8,
            history_days: 90,
            maxmind_account: String::new(),
            maxmind_key: String::new(),
            ip2location_token: String::new(),
        }
    }
}
fn invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        crate::i18n::Message::new("auth.geoipInvalid"),
    )
}
impl Configuration {
    pub fn read(s: &AppState, stored: Option<&str>) -> Result<Self> {
        match stored {
            Some(value) => serde_json::from_str(&s.vault.open_secret(value, AAD)?)
                .map_err(crate::error::internal_fault),
            None => Ok(Self::default()),
        }
    }
    pub async fn load(s: &AppState, conn: &impl ConnectionTrait) -> Result<Self> {
        let row = platform_state::Entity::find_by_id(1)
            .one(conn)
            .await?
            .ok_or_else(ApiError::missing)?;
        Self::read(s, row.geoip_config.as_deref())
    }
    fn maxmind(&self) -> Option<(String, String)> {
        (!self.maxmind_account.is_empty() && !self.maxmind_key.is_empty())
            .then(|| (self.maxmind_account.clone(), self.maxmind_key.clone()))
    }
    pub fn view(&self) -> Value {
        json!({
            "geoip_enabled": self.enabled,
            "geoip_update_hours": self.update_hours,
            "login_history_days": self.history_days,
            "geoip_maxmind_account": self.maxmind_account,
            "geoip_has_maxmind_key": !self.maxmind_key.is_empty(),
            "geoip_has_ip2location_token": !self.ip2location_token.is_empty(),
        })
    }
    pub fn update(
        s: &AppState,
        stored: Option<&str>,
        patch: &Map<String, Value>,
    ) -> Result<Option<String>> {
        let before = Self::read(s, stored)?;
        let mut fields = serde_json::to_value(&before).map_err(|_| invalid())?;
        for (key, field) in [
            ("geoip_enabled", "enabled"),
            ("geoip_update_hours", "update_hours"),
            ("login_history_days", "history_days"),
            ("geoip_maxmind_account", "maxmind_account"),
            ("geoip_maxmind_key", "maxmind_key"),
            ("geoip_ip2location_token", "ip2location_token"),
        ] {
            let Some(value) = patch.get(key) else {
                continue;
            };
            let secret = matches!(field, "maxmind_key" | "ip2location_token");
            let text = value.as_str().map(str::trim);
            // An empty secret keeps the stored one.
            if !(secret && text == Some("")) {
                fields[field] = text.map_or_else(|| value.clone(), |text| json!(text));
            }
        }
        let mut after: Self = serde_json::from_value(fields).map_err(|_| invalid())?;
        // Without an account its key is unusable: clearing the account forgets it.
        if after.maxmind_account.is_empty() {
            after.maxmind_key.clear();
        }
        let texts = [
            &after.maxmind_account,
            &after.maxmind_key,
            &after.ip2location_token,
        ];
        if !(1..=720).contains(&after.update_hours)
            || !(1..=3650).contains(&after.history_days)
            || texts
                .iter()
                .any(|text| text.len() > 255 || text.chars().any(char::is_control))
        {
            return Err(invalid());
        }
        if before == after {
            return Ok(stored.map(str::to_owned));
        }
        let plain = serde_json::to_string(&after).map_err(|_| invalid())?;
        Ok(Some(s.vault.seal(&plain, AAD)?))
    }
}

#[derive(Default)]
pub struct Store {
    databases: RwLock<update::Loaded>,
    /// Set once a public address needed locating.
    wanted: AtomicBool,
    /// Asked for by an administrator: check now instead of when due.
    forced: AtomicBool,
    updating: AtomicBool,
    /// The last administrator request this node has acted on; zero after a
    /// start, when only a recent one counts.
    handled: AtomicI64,
    wake: tokio::sync::Notify,
    /// When a feed last failed, in case its state file cannot be written.
    failed: std::sync::Mutex<std::collections::HashMap<&'static str, i64>>,
}
impl Store {
    fn held(&self, name: &str, now: i64, wait: i64) -> bool {
        self.failed
            .lock()
            .is_ok_and(|all| all.get(name).is_some_and(|at| (now - at).abs() < wait))
    }
    fn hold(&self, name: &'static str, failed_at: Option<i64>) {
        if let Ok(mut all) = self.failed.lock() {
            match failed_at {
                Some(at) => all.insert(name, at),
                None => all.remove(name),
            };
        }
    }
    pub fn locate(&self, ip: IpAddr) -> Option<Location> {
        let ip = ip.to_canonical();
        if !public(ip) {
            return None;
        }
        if !self.wanted.swap(true, Ordering::Relaxed) {
            self.wake.notify_one();
        }
        // Copied out, so a lookup never holds up a replacement or the reverse.
        let databases = self.databases.read().ok()?.clone();
        let votes: Vec<Vote> = databases
            .iter()
            .filter_map(|(name, kind, database)| {
                Some(Vote {
                    name,
                    kind: *kind,
                    answer: database.lookup(ip)?,
                })
            })
            .collect();
        resolve::choose(&votes)
    }
    pub fn locate_text(&self, ip: &str) -> Option<Location> {
        self.locate(ip.parse().ok()?)
    }
    fn loaded(&self, name: &str) -> bool {
        self.databases
            .read()
            .is_ok_and(|all| all.iter().any(|item| item.0 == name))
    }
    fn install(&self, name: &'static str, kind: Kind, database: Database) {
        let Ok(mut all) = self.databases.write() else {
            return;
        };
        let database = Arc::new(database);
        match all.iter_mut().find(|item| item.0 == name) {
            Some(item) => item.2 = database,
            None => all.push((name, kind, database)),
        }
    }
    fn retain(&self, keep: impl Fn(&str) -> bool) {
        if let Ok(mut all) = self.databases.write() {
            all.retain(|item| keep(item.0));
        }
    }
    /// Database families in use, for the attribution their licences ask for.
    pub fn sources(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self
            .databases
            .read()
            .map(|all| all.iter().map(|item| item.1.name()).collect())
            .unwrap_or_default();
        names.dedup();
        names
    }
    /// Takes up an administrator's request this node has not acted on.
    fn notice(&self, asked: i64, now: i64) {
        if self.handled.swap(asked, Ordering::Relaxed) < asked && now - asked < RECENT {
            self.forced.store(true, Ordering::Relaxed);
        }
    }
    /// Applies changed settings now.
    pub fn reload(&self) {
        self.wake.notify_one();
    }
}

/// Addresses that belong to a place: not private, local, shared or reserved.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && b & 0xc0 == 64))
        }
        // 2000::/3 is all of the global unicast space in use.
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && !(a == 0x2001 && b == 0xdb8)
        }
    }
}

/// Updates the databases in the background for as long as the server runs.
pub async fn run(s: AppState, mut drain: tokio::sync::watch::Receiver<bool>) {
    while !*drain.borrow() {
        tokio::select! {
            _ = drain.changed() => return,
            result = round(&s) => if let Err(error) = result {
                tracing::warn!(%error, "IP location update failed");
            },
        }
        tokio::select! {
            _ = drain.changed() => return,
            _ = s.geoip.wake.notified() => {}
            _ = tokio::time::sleep(TICK) => {}
        }
    }
}

fn active_feeds(config: &Configuration) -> Vec<feeds::Feed> {
    feeds::feeds(config, chrono::Utc::now(), feeds::mirror)
}
fn updater(s: &AppState, config: &Configuration) -> Result<update::Updater> {
    update::Updater::new(s.data_dir.join("geoip"), config.update_hours * 3_600_000)
        .map_err(crate::error::internal_fault)
}

pub(crate) async fn round(s: &AppState) -> Result<()> {
    let store = &s.geoip;
    let row = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let config = Configuration::read(s, row.geoip_config.as_deref())?;
    let asked = row.geoip_requested_at;
    store.notice(asked, db::now());
    let forced = store.forced.swap(false, Ordering::Relaxed);
    if !config.enabled {
        store.retain(|_| false);
        return Ok(());
    }
    let feeds = active_feeds(&config);
    store.retain(|name| feeds.iter().any(|feed| feed.name == name));
    let updater = updater(s, &config)?;
    for feed in &feeds {
        updater.load(feed, store).await;
    }
    // A stored copy means a public address was seen before the restart.
    let used = store.databases.read().is_ok_and(|all| !all.is_empty());
    if !(used || forced || store.wanted.load(Ordering::Relaxed)) {
        return Ok(());
    }
    struct Updating<'a>(&'a AtomicBool);
    impl Drop for Updating<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Relaxed);
        }
    }
    store.updating.store(true, Ordering::Relaxed);
    let _updating = Updating(&store.updating);
    // One at a time keeps the load low; each failure stands alone.
    for feed in &feeds {
        let started = std::time::Instant::now();
        let result = updater.check(feed, store, chrono::Utc::now(), forced).await;
        history::note(s, feed.name, forced, started.elapsed(), &result).await;
        if let Err(error) = result {
            tracing::warn!(feed = feed.name, error = %format!("{error:#}"), "IP location database not updated; the current copy stays in use");
        }
    }
    Ok(())
}

/// What this server holds, for the monitoring page and its node report.
pub async fn report(s: &AppState) -> Result<Value> {
    let config = Configuration::load(s, &s.db).await?;
    let updater = updater(s, &config)?;
    let databases: Vec<Value> = active_feeds(&config)
        .iter()
        .map(|feed| {
            let state = updater.state(feed);
            let next_at = if state == update::State::default() {
                0
            } else {
                updater.next_at(&state)
            };
            let size = std::fs::metadata(updater.dir.join(&state.file))
                .ok()
                .filter(|file| file.is_file())
                .map(|file| file.len());
            json!({
                "name": feed.name,
                "loaded": s.geoip.loaded(feed.name),
                "built_at": state.built_at.saturating_mul(1000),
                "updated_at": state.updated_at,
                "checked_at": state.checked_at,
                "next_at": next_at,
                "size": size,
                "error": state.error,
            })
        })
        .collect();
    Ok(json!({
        "updating": s.geoip.updating.load(Ordering::Relaxed) || s.geoip.forced.load(Ordering::Relaxed),
        "reported_at": db::now(),
        "databases": databases,
    }))
}

/// Marks data that another online node has in a newer version. Nodes download
/// on their own, so their versions can differ for a while.
fn mark_outdated(nodes: &mut [Value]) {
    let mut newest = std::collections::HashMap::<String, i64>::new();
    let loaded = |item: &Value| item["loaded"] == true;
    for node in nodes.iter().filter(|node| node["online"] == true) {
        for item in node["databases"].as_array().into_iter().flatten() {
            if loaded(item) {
                let name = item["name"].as_str().unwrap_or_default().to_owned();
                let built = item["built_at"].as_i64().unwrap_or_default();
                let best = newest.entry(name).or_default();
                *best = built.max(*best);
            }
        }
    }
    for node in nodes {
        for item in node["databases"].as_array_mut().into_iter().flatten() {
            let best = newest.get(item["name"].as_str().unwrap_or_default());
            let built = item["built_at"].as_i64().unwrap_or_default();
            item["outdated"] = json!(loaded(item) && best.is_some_and(|best| built < *best));
        }
    }
}

/// Every node's databases, with nodes on an older release told apart.
pub async fn overview(
    State(s): State<AppState>,
    _: crate::accounts::platform::Admin,
) -> Result<Json<Value>> {
    use crate::entities::worker_ids;
    use sea_orm::QueryOrder;
    let row = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let config = Configuration::read(&s, row.geoip_config.as_deref())?;
    let alive = db::now() - crate::snowflake::TTL.as_millis() as i64;
    let mut nodes = Vec::new();
    for node in worker_ids::Entity::find()
        .order_by_asc(worker_ids::Column::WorkerId)
        .all(&s.db)
        .await?
    {
        let info: Value = node
            .info
            .as_deref()
            .and_then(|info| serde_json::from_str(info).ok())
            .unwrap_or_default();
        let current = node.instance_id == s.instance_id;
        // This node is read live; the others as of their last report.
        let held = if current {
            report(&s).await?
        } else {
            info["geoip"].clone()
        };
        nodes.push(json!({
            "worker_id": node.worker_id,
            "instance_id": node.instance_id,
            "hostname": info["hostname"],
            "version": info["version"],
            "online": node.heartbeat_at > alive,
            "current": current,
            "reported_at": held["reported_at"].as_i64().unwrap_or_default(),
            "updating": held["updating"] == true,
            "databases": held["databases"],
        }));
    }
    mark_outdated(&mut nodes);
    Ok(Json(json!({
        "enabled": config.enabled,
        "update_hours": config.update_hours,
        "requested_at": row.geoip_requested_at,
        "nodes": nodes,
    })))
}

/// Asks every node for a check. This one starts at once; the others notice
/// the request on their next look at the settings.
pub async fn update_now(
    State(s): State<AppState>,
    _: crate::accounts::platform::Admin,
) -> Result<StatusCode> {
    let config = Configuration::load(&s, &s.db).await?;
    if !config.enabled {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("auth.geoipDisabled"),
        ));
    }
    let now = db::now();
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::GeoipRequestedAt,
            sea_orm::sea_query::Expr::value(now),
        )
        .filter(platform_state::Column::Id.eq(1))
        .exec(&s.db)
        .await?;
    s.geoip.handled.store(now, Ordering::Relaxed);
    s.geoip.forced.store(true, Ordering::Relaxed);
    s.geoip.reload();
    Ok(StatusCode::ACCEPTED)
}

/// Start of the history that is kept.
pub fn history_start(config: &Configuration) -> i64 {
    db::now() - config.history_days * 86_400_000
}
