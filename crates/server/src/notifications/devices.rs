use super::{
    ID_BATCH,
    preferences::{Personal, categories, mask},
    settings::{Config, conflict, database, device_aad, invalid, present, unavailable},
};
use crate::{
    accounts::platform,
    db,
    entities::{
        notification_attempts as attempt, notification_requests as parent, platform_state,
        push_devices as device, push_outbox as task,
    },
    error::{ApiError, Json, Path, Result},
    state::AppState,
};
use axum::extract::State;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter,
    QueryOrder, QuerySelect, TransactionTrait,
    sea_query::{Expr, ExprTrait},
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_boundaries() {
        let body = json!({"platform":"ios","provider":"apns","token":"AB12","locale":"zh-CN","timezone":"Asia/Kuala_Lumpur","categories":["alert"],"quiet_start":1439,"quiet_end":0,"version":"1"});
        let parse = |v: Value| {
            serde_json::from_value::<Input>(v)
                .ok()
                .and_then(|v| v.validate().ok())
        };
        assert_eq!(parse(body.clone()).unwrap(), ("ab12".into(), 64, 1));
        for (key, bad) in [
            ("version", json!(1)),
            ("version", json!("0")),
            ("quiet_start", json!(1440)),
            ("quiet_start", json!(-1)),
            ("quiet_start", json!(0)),
            ("quiet_end", Value::Null),
            ("token", json!("fff")),
            ("token", json!("a ".repeat(2))),
            ("binding_id", Value::Null),
            ("user_id", json!("1")),
            ("categories", json!([])),
            ("locale", json!("en")),
            ("timezone", json!("System")),
        ] {
            let mut v = body.clone();
            v[key] = bad;
            assert!(parse(v).is_none(), "{key}");
        }
        let mut v = body.clone();
        v.as_object_mut().unwrap().remove("quiet_start");
        assert!(parse(v).is_none());
        let mut v = body;
        v["token"] = json!("A".repeat(4096));
        assert!(parse(v.clone()).is_some());
        v["token"] = json!("A".repeat(4097));
        assert!(parse(v).is_none());
    }
    #[test]
    fn canonical_ids_only() {
        assert!(installation("2ca14332-9f88-41ba-81fc-4ca94a833838").is_ok());
        assert!(installation("2CA14332-9F88-41BA-81FC-4CA94A833838").is_err());
        assert!(installation("2ca14332-9f88-11ba-81fc-4ca94a833838").is_err());
        assert!(positive("+1").is_err());
    }
}

pub(super) fn positive(v: &str) -> Result<i64> {
    v.parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == v)
        .ok_or_else(invalid)
}
fn installation(id: &str) -> Result<()> {
    uuid::Uuid::parse_str(id)
        .ok()
        .filter(|v| {
            v.get_version_num() == 4
                && v.get_variant() == uuid::Variant::RFC4122
                && v.to_string() == id
        })
        .map(|_| ())
        .ok_or_else(invalid)
}
fn random_id() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}
fn random_valid(v: &str) -> bool {
    v.len() == 32
        && v.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn required_minute<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<i32>, D::Error> {
    Option::deserialize(d)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    version: String,
    #[serde(default, deserialize_with = "present")]
    binding_id: Option<String>,
    platform: String,
    provider: String,
    token: String,
    locale: String,
    timezone: String,
    categories: Vec<String>,
    #[serde(deserialize_with = "required_minute")]
    quiet_start: Option<i32>,
    #[serde(deserialize_with = "required_minute")]
    quiet_end: Option<i32>,
}
impl Input {
    fn validate(&self) -> Result<(String, i32, i64)> {
        let version = positive(&self.version)?;
        let bits = mask(&self.categories)?;
        if (bits == 0 && self.binding_id.is_none())
            || self.binding_id.as_deref().is_some_and(|b| !random_valid(b))
            || !matches!(
                self.locale.as_str(),
                "zh-CN" | "zh-TW" | "en-US" | "ja-JP" | "ko-KR" | "ms-MY"
            )
            || self.timezone.len() > 64
            || self.timezone.parse::<chrono_tz::Tz>().is_err()
            || !(1..=4096).contains(&self.token.len())
            || self
                .token
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(invalid());
        }
        match (self.quiet_start, self.quiet_end) {
            (None, None) => {}
            (Some(a @ 0..=1439), Some(b @ 0..=1439)) if a != b => {}
            _ => return Err(invalid()),
        }
        let token = match (self.platform.as_str(), self.provider.as_str()) {
            ("android", "fcm") => self.token.clone(),
            ("ios", "apns")
                if self.token.len() % 2 == 0
                    && self.token.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                self.token.to_ascii_lowercase()
            }
            ("android", "unifiedpush") => return Err(unavailable()),
            _ => return Err(invalid()),
        };
        Ok((token, bits, version))
    }
}

async fn config(s: &AppState, db: &impl ConnectionTrait) -> Result<Config> {
    let row = platform_state::Entity::find_by_id(1)
        .one(db)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?;
    Ok(Config::read(s, row.push_config.as_deref()))
}
pub(crate) async fn capabilities(
    State(s): State<AppState>,
    mut p: Personal,
) -> Result<Json<Value>> {
    let tx = p.snapshot(&s).await?;
    let providers = config(&s, &tx).await?.providers();
    tx.commit().await?;
    Ok(Json(
        json!({"enabled":!providers.is_empty(),"providers":providers}),
    ))
}
fn own(d: &device::Model, p: &Personal) -> bool {
    d.state == "active"
        && d.workspace_id == p.workspace()
        && d.member_id == p.member
        && d.user_id == p.user()
        && d.session_id == p.session
}
fn none(version: i64) -> Json<Value> {
    Json(json!({"state":"none","version":version.to_string()}))
}
fn view(d: &device::Model, p: &Personal) -> Json<Value> {
    if !own(d, p) {
        return none(d.version);
    }
    Json(
        json!({"state":"active","binding_id":d.binding_id,"version":d.version.to_string(),"platform":d.platform,"provider":d.provider,"locale":d.locale,"timezone":d.timezone,"categories":categories(d.categories),"quiet_start":d.quiet_start,"quiet_end":d.quiet_end}),
    )
}
async fn find(tx: &impl ConnectionTrait, p: &Personal, id: &str) -> Result<Option<device::Model>> {
    device::Entity::find()
        .filter(device::Column::WorkspaceId.eq(p.workspace()))
        .filter(device::Column::InstallationId.eq(id))
        .lock_exclusive()
        .one(tx)
        .await
        .map_err(database)
}
fn write_error(e: sea_orm::DbErr) -> ApiError {
    if matches!(
        e.sql_err(),
        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
    ) {
        conflict()
    } else {
        database(e)
    }
}
pub(crate) async fn get(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    installation(&id)?;
    let tx = s.db.begin().await?;
    p.lock(&tx).await?;
    let result = if let Some(d) = find(&tx, &p, &id).await? {
        view(&d, &p)
    } else {
        let now = db::now();
        let d = device::Model {
            id: s.next_id()?.into(),
            workspace_id: p.workspace(),
            member_id: p.member,
            user_id: p.user(),
            session_id: p.session,
            installation_id: id.clone(),
            binding_id: random_id(),
            platform: None,
            provider: None,
            token_sealed: None,
            token_hash: None,
            token_version: 1,
            version: s.next_id()?.into(),
            locale: "en-US".into(),
            timezone: "UTC".into(),
            categories: 0,
            quiet_start: None,
            quiet_end: None,
            state: "revoked".into(),
            created_at: now,
            created_by: p.user(),
            updated_at: now,
            updated_by: p.user(),
            revoked_at: Some(now),
            revoked_by: p.user(),
        };
        let inserted_id = d.id;
        device::Entity::insert(d.into_active_model())
            .on_conflict_do_nothing_on([
                device::Column::WorkspaceId,
                device::Column::InstallationId,
            ])
            .exec_without_returning(&tx)
            .await
            .map_err(database)?;
        let current = find(&tx, &p, &id).await?.ok_or_else(conflict)?;
        if current.id == inserted_id {
            p.activity(
                &s,
                &tx,
                "create",
                "push-devices",
                current.id,
                json!({"state":"revoked"}),
            )
            .await?;
        }
        view(&current, &p)
    };
    tx.commit().await.map_err(database)?;
    Ok(result)
}

// A platform read precedes the workspace lock. Under MySQL REPEATABLE READ
// it would hide tasks committed by the publisher we waited for.
pub(crate) async fn begin_change(
    db: &sea_orm::DatabaseConnection,
) -> Result<sea_orm::DatabaseTransaction> {
    if db.get_database_backend() == sea_orm::DbBackend::MySql {
        db.begin_with_config(Some(sea_orm::IsolationLevel::ReadCommitted), None)
            .await
            .map_err(database)
    } else {
        db.begin().await.map_err(database)
    }
}

pub(crate) async fn put(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
    super::Sensitive(input): super::Sensitive<Input>,
) -> Result<Json<Value>> {
    installation(&id)?;

    let (token, bits, version) = input.validate()?;
    let epoch = config(&s, &s.db)
        .await?
        .available(&input.provider)
        .ok_or_else(unavailable)?;
    let tx = begin_change(&s.db).await?;
    let row = platform::lock(&tx).await?;
    if Config::read(&s, row.push_config.as_deref()).available(&input.provider) != Some(epoch) {
        return Err(conflict());
    }
    p.lock(&tx).await?;
    let mut d = find(&tx, &p, &id).await?.ok_or_else(conflict)?;
    if d.version != version {
        return Err(conflict());
    }
    match input.binding_id {
        Some(binding)
            if own(&d, &p)
                && binding == d.binding_id
                && d.provider.as_ref() == Some(&input.provider) => {}
        None if matches!(d.state.as_str(), "revoked" | "invalid") => {
            d.binding_id = random_id();
            d.user_id = p.user();
            d.member_id = p.member;
            d.session_id = p.session;
            d.state = "active".into();
            d.revoked_at = None;
            d.revoked_by = 0;
        }
        _ => return Err(conflict()),
    }
    let hash = crate::tokens::fingerprint(&token);
    if d.token_hash.as_ref() != Some(&hash) {
        let sealed = s.vault.seal(&token, &device_aad(d.workspace_id, d.id))?;
        if sealed.len() > 65535 {
            return Err(invalid());
        }
        d.token_hash = Some(hash);
        d.token_sealed = Some(sealed);
        d.token_version = d.token_version.checked_add(1).ok_or_else(conflict)?;
    }
    let removed = d.categories & !bits;
    d.categories = bits;
    d.timezone = input.timezone;
    d.locale = input.locale;
    d.provider = Some(input.provider);
    d.platform = Some(input.platform);
    d.quiet_start = input.quiet_start;
    d.quiet_end = input.quiet_end;
    d.updated_at = db::now();
    d.updated_by = p.user();
    d.version = s.next_id()?.into();
    let model = d.clone().into_active_model().reset_all();
    let changed = device::Entity::update(model)
        .validate()
        .map_err(database)?
        .filter(device::Column::WorkspaceId.eq(p.workspace()))
        .filter(device::Column::Version.eq(version))
        .exec_without_returning(&tx)
        .await
        .map_err(write_error)?;
    if changed.rows_affected != 1 {
        return Err(conflict());
    }
    if removed != 0 {
        cancel(
            &tx,
            vec![task::Column::BindingId.eq(&d.binding_id)],
            removed,
            p.user(),
            "revoked",
            None,
        )
        .await?
    }
    p.activity(
        &s,
        &tx,
        "update",
        "push-devices",
        d.id,
        json!({"state":"active"}),
    )
    .await?;
    tx.commit().await.map_err(write_error)?;
    Ok(view(&d, &p))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delete {
    version: String,
}
pub(crate) async fn delete(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
    query: std::result::Result<
        axum::extract::Query<Delete>,
        axum::extract::rejection::QueryRejection,
    >,
) -> Result<Json<Value>> {
    installation(&id)?;
    let version = positive(&query.map_err(|_| invalid())?.0.version)?;
    let tx = s.db.begin().await?;
    p.lock(&tx).await?;
    let d = find(&tx, &p, &id)
        .await?
        .filter(|d| {
            d.version == version
                && (own(d, &p) || matches!(d.state.as_str(), "revoked" | "invalid"))
        })
        .ok_or_else(conflict)?;
    let next = revoke(&s, &tx, &d, p.user(), Some(&p)).await?;
    cancel(
        &tx,
        vec![task::Column::BindingId.eq(d.binding_id)],
        127,
        p.user(),
        "revoked",
        None,
    )
    .await?;
    tx.commit().await.map_err(database)?;
    Ok(none(next))
}

async fn revoke(
    s: &AppState,
    tx: &impl ConnectionTrait,
    d: &device::Model,
    actor: i64,
    caller: Option<&Personal>,
) -> Result<i64> {
    let next = i64::from(s.next_id()?);
    let now = db::now_expr(tx.get_database_backend());
    let state = if d.state == "active" {
        "revoked"
    } else {
        d.state.as_str()
    };
    let mut update = device::Entity::update_many();
    if d.state == "active" {
        update = update
            .col_expr(device::Column::RevokedAt, now.clone())
            .col_expr(device::Column::RevokedBy, Expr::value(actor));
    }
    let changed = update
        .col_expr(device::Column::Version, Expr::value(next))
        .col_expr(device::Column::State, Expr::value(state))
        .col_expr(device::Column::TokenHash, Expr::value(None::<String>))
        .col_expr(device::Column::TokenSealed, Expr::value(None::<String>))
        .col_expr(device::Column::UpdatedAt, now)
        .col_expr(device::Column::UpdatedBy, Expr::value(actor))
        .filter(device::Column::Id.eq(d.id))
        .filter(device::Column::Version.eq(d.version))
        .filter(device::Column::State.eq(&d.state))
        .exec(tx)
        .await
        .map_err(database)?;
    if changed.rows_affected != 1 {
        return Err(conflict());
    }
    if let Some(p) = caller {
        p.activity(
            s,
            tx,
            "update",
            "push-devices",
            d.id,
            json!({"state":state}),
        )
        .await?;
    } else {
        crate::hosts::activity_record(
            s,
            tx,
            d.workspace_id.into(),
            (actor.into(), ""),
            "update",
            "push-devices",
            d.id.into(),
            json!({"state":state}),
        )
        .await?;
    }
    Ok(next)
}
async fn active_rows(
    tx: &impl ConnectionTrait,
    filter: sea_orm::Condition,
) -> Result<Vec<device::Model>> {
    device::Entity::find()
        .filter(filter)
        .filter(device::Column::State.eq("active"))
        .order_by_asc(device::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await
        .map_err(database)
}
pub(crate) async fn revoke_matching(
    s: &AppState,
    tx: &impl ConnectionTrait,
    filter: sea_orm::Condition,
    actor: i64,
) -> Result<()> {
    let rows = active_rows(tx, filter).await?;
    if rows.is_empty() {
        return Ok(());
    }
    for d in &rows {
        revoke(s, tx, d, actor, None).await?;
    }
    cancel(
        tx,
        rows.chunks(ID_BATCH)
            .map(|batch| task::Column::BindingId.is_in(batch.iter().map(|d| d.binding_id.as_str())))
            .collect(),
        127,
        actor,
        "revoked",
        None,
    )
    .await
}

pub(crate) async fn depart(
    s: &AppState,
    tx: &impl ConnectionTrait,
    member: &crate::entities::workspace_members::Model,
    actor: i64,
) -> Result<()> {
    let filter = sea_orm::Condition::all()
        .add(device::Column::WorkspaceId.eq(member.workspace_id))
        .add(device::Column::UserId.eq(member.user_id));
    let rows = active_rows(tx, filter).await?;
    for d in &rows {
        revoke(s, tx, d, actor, None).await?;
    }
    cancel(
        tx,
        rows.chunks(ID_BATCH)
            .map(|batch| task::Column::BindingId.is_in(batch.iter().map(|d| d.binding_id.as_str())))
            .collect(),
        127,
        actor,
        "revoked",
        Some(member),
    )
    .await
}
pub(super) async fn change_channels(
    s: &AppState,
    tx: &impl ConnectionTrait,
    revoke_channels: &[&str],
    channels: &[&str],
    actor: i64,
) -> Result<()> {
    // Even switch-only changes must serialize with materialization on the device.
    if !channels.is_empty() || !revoke_channels.is_empty() {
        for d in active_rows(
            tx,
            sea_orm::Condition::all().add(
                device::Column::Provider.is_in(channels.iter().chain(revoke_channels).copied()),
            ),
        )
        .await?
        {
            if d.provider
                .as_deref()
                .is_some_and(|provider| revoke_channels.contains(&provider))
            {
                revoke(s, tx, &d, actor, None).await?;
            }
        }
    }
    if channels.is_empty() {
        return Ok(());
    }
    cancel(
        tx,
        vec![task::Column::Provider.is_in(channels.iter().copied())],
        127,
        actor,
        "disabled",
        None,
    )
    .await
}

// Discover parents without task locks. Lock the entire parent set before touching
// tasks and finish all task CAS operations before taking attempt locks.
async fn cancel(
    tx: &impl ConnectionTrait,
    filters: Vec<Expr>,
    removed: i32,
    actor: i64,
    reason: &str,
    departed: Option<&crate::entities::workspace_members::Model>,
) -> Result<()> {
    use std::collections::BTreeSet;
    let mut ids = BTreeSet::new();
    let mut selected = BTreeSet::new();
    for filter in filters {
        let candidates = task::Entity::find()
            .filter(filter)
            .filter(task::Column::State.is_in(["pending", "leased"]))
            .select_only()
            .columns([task::Column::Id, task::Column::NotificationId])
            .into_tuple::<(i64, i64)>()
            .all(tx)
            .await
            .map_err(database)?;
        for (id, parent) in candidates {
            ids.insert(parent);
            selected.insert(id);
        }
    }
    let mut keys = Vec::new();
    for batch in ids.into_iter().collect::<Vec<_>>().chunks(ID_BATCH) {
        let parents = parent::Entity::find()
            .filter(parent::Column::Id.is_in(batch.iter().copied()))
            .order_by_asc(parent::Column::Id)
            .lock_exclusive()
            .all(tx)
            .await
            .map_err(database)?;
        keys.extend(
            parents
                .into_iter()
                .filter(|n| {
                    removed == 127 || super::kind_bit(&n.kind).is_none_or(|bit| bit & removed != 0)
                })
                .map(|n| n.id),
        );
    }
    if let Some(member) = departed {
        use crate::entities::notification_recipients as inbox;
        inbox::Entity::find()
            .filter(inbox::Column::WorkspaceId.eq(member.workspace_id))
            .filter(inbox::Column::MemberId.eq(member.id))
            .filter(inbox::Column::DeletedAt.is_null())
            .order_by_asc(inbox::Column::NotificationId)
            .lock_exclusive()
            .all(tx)
            .await
            .map_err(database)?;
        inbox::Entity::update_many()
            .col_expr(inbox::Column::DeletedAt, Expr::value(db::now()))
            .col_expr(inbox::Column::DeletedBy, Expr::value(actor))
            .filter(inbox::Column::WorkspaceId.eq(member.workspace_id))
            .filter(inbox::Column::MemberId.eq(member.id))
            .filter(inbox::Column::UserId.eq(member.user_id))
            .filter(inbox::Column::DeletedAt.is_null())
            .exec(tx)
            .await?;
    }
    if keys.is_empty() {
        return Ok(());
    }
    // Siblings can interleave across parent batches. Discover all their IDs
    // first, then lock by task primary key globally before modifying any row.
    let mut job_ids = BTreeSet::new();
    for batch in keys.chunks(ID_BATCH) {
        job_ids.extend(
            task::Entity::find()
                .filter(task::Column::NotificationId.is_in(batch.iter().copied()))
                .filter(task::Column::State.is_in(["pending", "leased"]))
                .select_only()
                .column(task::Column::Id)
                .into_tuple::<i64>()
                .all(tx)
                .await
                .map_err(database)?,
        );
    }
    let mut remaining = BTreeSet::new();
    let mut rows = Vec::new();
    for batch in job_ids.into_iter().collect::<Vec<_>>().chunks(ID_BATCH) {
        for t in task::Entity::find()
            .filter(task::Column::Id.is_in(batch.iter().copied()))
            .filter(task::Column::State.is_in(["pending", "leased"]))
            .order_by_asc(task::Column::Id)
            .lock_exclusive()
            .all(tx)
            .await
            .map_err(database)?
        {
            if selected.contains(&t.id) {
                rows.push(t)
            } else {
                remaining.insert(t.notification_id);
            }
        }
    }
    let now = db::now_expr(tx.get_database_backend());
    // Each batch shares one original state/version, so the per-row CAS is unchanged.
    for group in rows.chunk_by(|a, b| a.state == b.state && a.version == b.version) {
        for batch in group.chunks(ID_BATCH) {
            let t = &batch[0];
            let r = task::Entity::update_many()
                .col_expr(task::Column::State, Expr::value("cancelled"))
                .col_expr(task::Column::LastCode, Expr::value(reason))
                .col_expr(task::Column::LeaseUntil, Expr::value(0i64))
                .col_expr(task::Column::LeaseOwner, Expr::value(None::<String>))
                .col_expr(task::Column::UpdatedAt, now.clone())
                .col_expr(task::Column::UpdatedBy, Expr::value(actor))
                .col_expr(
                    task::Column::Version,
                    Expr::col(task::Column::Version).add(1),
                )
                .filter(task::Column::Id.is_in(batch.iter().map(|t| t.id)))
                .filter(task::Column::Version.eq(t.version))
                .filter(task::Column::State.eq(&t.state))
                .exec(tx)
                .await
                .map_err(database)?;
            if r.rows_affected != batch.len() as u64 {
                return Err(conflict());
            }
        }
    }
    keys.retain(|id| !remaining.contains(id));
    for batch in keys.chunks(ID_BATCH) {
        parent::Entity::update_many()
            .col_expr(parent::Column::FinishedAt, now.clone())
            .col_expr(parent::Column::FinishedBy, Expr::value(actor))
            .filter(parent::Column::Id.is_in(batch.iter().copied()))
            .filter(parent::Column::FinishedAt.is_null())
            .exec(tx)
            .await
            .map_err(database)?;
    }
    for batch in rows.chunks(ID_BATCH) {
        attempt::Entity::find()
            .filter(attempt::Column::OutboxId.is_in(batch.iter().map(|t| t.id)))
            .filter(attempt::Column::Outcome.eq("started"))
            .order_by_asc(attempt::Column::OutboxId)
            .order_by_asc(attempt::Column::AttemptNo)
            .lock_exclusive()
            .all(tx)
            .await
            .map_err(database)?;
        attempt::Entity::update_many()
            .col_expr(attempt::Column::FinishedAt, now.clone())
            .col_expr(attempt::Column::FinishedBy, Expr::value(actor))
            .col_expr(attempt::Column::Outcome, Expr::value("unknown"))
            .col_expr(attempt::Column::ReasonCode, Expr::value(reason))
            .filter(attempt::Column::OutboxId.is_in(batch.iter().map(|t| t.id)))
            .filter(attempt::Column::Outcome.eq("started"))
            .exec(tx)
            .await
            .map_err(database)?;
    }
    Ok(())
}
pub(crate) async fn event(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    if !random_valid(&id) {
        return Err(invalid());
    }
    let tx = begin_change(&s.db).await?;
    let settings = platform::lock(&tx).await?;
    p.lock(&tx).await?;
    let t = task::Entity::find()
        .filter(task::Column::WorkspaceId.eq(p.workspace()))
        .filter(task::Column::UserId.eq(p.user()))
        .filter(task::Column::MemberId.eq(p.member))
        .filter(task::Column::EventId.eq(&id))
        .one(&tx)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?;
    let cfg = Config::read(&s, settings.push_config.as_deref());
    if t.event_id != id
        || t.attempts <= 0
        || !matches!(t.state.as_str(), "leased" | "pending" | "sent")
        || !cfg.enabled
        || !cfg
            .channel(&t.provider)
            .is_some_and(|c| c.enabled && c.epoch == t.channel_epoch)
    {
        return Err(ApiError::missing());
    }
    let d = device::Entity::find_by_id(t.device_id)
        .filter(device::Column::WorkspaceId.eq(p.workspace()))
        .lock_exclusive()
        .one(&tx)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?;
    if !super::outbox::valid_device(&d)
        || !own(&d, &p)
        || d.binding_id != t.binding_id
        || d.provider.as_deref() != Some(t.provider.as_str())
    {
        return Err(ApiError::missing());
    }
    let n = parent::Entity::find_by_id(t.notification_id)
        .filter(parent::Column::WorkspaceId.eq(p.workspace()))
        .lock_exclusive()
        .one(&tx)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?;
    if !super::kind_bit(&n.kind).is_some_and(|b| b & d.categories != 0)
        || n.created_at.checked_add(86400000) != Some(t.expires_at)
    {
        return Err(ApiError::missing());
    }
    task::Entity::find_by_id(t.id)
        .filter(task::Column::WorkspaceId.eq(p.workspace()))
        .filter(task::Column::State.is_in(["pending", "leased", "sent"]))
        .filter(Expr::col(task::Column::ExpiresAt).gt(db::now_expr(tx.get_database_backend())))
        .lock_exclusive()
        .one(&tx)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?;
    attempt::Entity::find()
        .filter(attempt::Column::OutboxId.eq(t.id))
        .one(&tx)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?;
    let target = super::access::target(&tx, &p.scope, &n)
        .await
        .map_err(|e| {
            if e.0.is_client_error() {
                ApiError::missing()
            } else {
                e
            }
        })?;
    tx.commit().await.map_err(database)?;
    Ok(Json(json!({"kind":n.kind,"target":target})))
}

#[tokio::test]
async fn delete_none_fences_delayed_registration_and_stale_unsubscribe() {
    use crate::{
        accounts::auth,
        agents::tests::{admin, setup},
        entities::{sessions, users},
        notifications::{Sensitive, settings},
    };
    use base64::Engine;
    let (_dir, s) = setup().await;
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    auth::start_session(&s, &1.into(), &s.db).await.unwrap();
    let session = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(1))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
        .id;
    let caller = || Personal {
        scope: admin(1),
        member: 1,
        session,
    };
    let path = || {
        Path((
            "1".to_owned(),
            "2ca14332-9f88-41ba-81fc-4ca94a833838".to_owned(),
        ))
    };
    let first = get(State(s.clone()), caller(), path()).await.unwrap().0;
    assert_eq!(first["state"], "none");
    let query = |v: &Value| {
        Ok(axum::extract::Query(Delete {
            version: v["version"].as_str().unwrap().into(),
        }))
    };
    let second = delete(State(s.clone()), caller(), path(), query(&first))
        .await
        .unwrap()
        .0;
    assert_eq!(second["state"], "none");
    assert_ne!(first["version"], second["version"]);
    let der = ring::signature::EcdsaKeyPair::generate_pkcs8(
        &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        &ring::rand::SystemRandom::new(),
    )
    .unwrap();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    let patch=serde_json::from_value(json!({"enabled":true,"apns":{"enabled":true,"key":pem,"key_id":"0123456789","team_id":"ABCDEFGHIJ","bundle_id":"org.example.app","environment":"sandbox"}})).unwrap();
    let tx = s.db.begin().await.unwrap();
    let (raw, audit) = settings::update(&s, &tx, None, patch, 1).await.unwrap();
    assert!(!raw.contains("PRIVATE KEY") && !audit.to_string().contains("PRIVATE KEY"));
    platform_state::Entity::update_many()
        .col_expr(platform_state::Column::PushConfig, Expr::value(raw))
        .exec(&tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let body = |v: &Value| {
        Sensitive(serde_json::from_value(json!({"platform":"ios","provider":"apns","token":"AABB","categories":["approval"],"locale":"en-US","timezone":"UTC","quiet_start":null,"quiet_end":null,"version":v["version"]})).unwrap())
    };
    assert_eq!(
        put(State(s.clone()), caller(), path(), body(&first))
            .await
            .unwrap_err()
            .0,
        axum::http::StatusCode::CONFLICT
    );
    let active = put(State(s.clone()), caller(), path(), body(&second))
        .await
        .unwrap()
        .0;
    assert_eq!(active["state"], "active");
    assert!(
        active.get("token").is_none()
            && active.get("token_hash").is_none()
            && active.get("token_sealed").is_none()
    );
    assert_eq!(
        delete(State(s.clone()), caller(), path(), query(&second))
            .await
            .unwrap_err()
            .0,
        axum::http::StatusCode::CONFLICT
    );
    let cleared = delete(State(s.clone()), caller(), path(), query(&active))
        .await
        .unwrap()
        .0;
    assert_eq!(cleared["state"], "none");
    let row = device::Entity::find().one(&s.db).await.unwrap().unwrap();
    assert!(row.token_hash.is_none() && row.token_sealed.is_none());
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use crate::entities::{session_refresh_tokens as grants, sessions};
    use sea_orm::{Database, DbBackend, PaginatorTrait};

    #[tokio::test]
    #[ignore = "requires NOTIFICATION_MYSQL_TEST_URL pointing to a fresh dedicated MySQL database"]
    async fn mysql_closing_then_reopening_never_revives_concurrent_task() {
        use sea_orm_migration::MigratorTrait;
        let db = Database::connect(
            std::env::var("NOTIFICATION_MYSQL_TEST_URL").expect("dedicated empty MySQL database"),
        )
        .await
        .expect("test database");
        assert_eq!(db.get_database_backend(), DbBackend::MySql);
        assert!(
            !sea_orm_migration::SchemaManager::new(&db)
                .has_table("platform_state")
                .await
                .unwrap()
        );
        crate::migration::Migrator::up(&db, None).await.unwrap();
        let isolation = db
            .query_one_raw(sea_orm::Statement::from_string(
                DbBackend::MySql,
                "SELECT @@transaction_isolation AS isolation_level",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<String>("", "isolation_level")
            .unwrap();
        assert_eq!(isolation, "REPEATABLE-READ");
        db.execute_unprepared("INSERT INTO push_devices(id,workspace_id,member_id,user_id,session_id,installation_id,binding_id,platform,provider,token_sealed,token_hash,version,locale,timezone,categories,state,created_at,updated_at) VALUES(11,1,1,1,1,'install','binding','android','fcm','fixture','fixture',1,'en-US','UTC',1,'active',1,1)").await.unwrap();
        let (_dir, state) = crate::agents::tests::setup().await;
        // The same interleaving on channel close must see the committed task,
        // including when the switch leaves the device itself active.
        let channel = begin_change(&db).await.unwrap();
        platform::lock(&channel).await.unwrap();
        let publisher = db.begin().await.unwrap();
        device::Entity::find_by_id(11)
            .lock_exclusive()
            .one(&publisher)
            .await
            .unwrap()
            .unwrap();
        publisher.execute_unprepared("INSERT INTO notification_requests(id,workspace_id,kind,source_id,dedup_key,created_at) VALUES(14,1,'conversation',1,'second',1)").await.unwrap();
        publisher.execute_unprepared("INSERT INTO push_outbox(id,workspace_id,device_id,binding_id,channel_epoch,event_id,notification_id,member_id,user_id,provider,state,next_at,expires_at,created_at,updated_at) VALUES(15,1,11,'binding',1,'second',14,1,1,'fcm','pending',1,86400001,1,1)").await.unwrap();
        publisher.commit().await.unwrap();
        change_channels(&state, &channel, &[], &["fcm"], 1)
            .await
            .unwrap();
        assert_eq!(
            task::Entity::find_by_id(15)
                .one(&channel)
                .await
                .unwrap()
                .unwrap()
                .state,
            "cancelled"
        );
        channel.commit().await.unwrap();

        let enqueue = db.begin().await.unwrap();
        device::Entity::find_by_id(11)
            .lock_exclusive()
            .one(&enqueue)
            .await
            .unwrap()
            .unwrap();
        // Open the settings snapshot before the event commits, just as PUT does.
        let close = begin_change(&db).await.unwrap();
        platform::lock(&close).await.unwrap();
        enqueue.execute_unprepared("INSERT INTO notification_requests(id,workspace_id,kind,source_id,source_ref,dedup_key,created_at) VALUES(12,1,'approval',1,'request','key',1)").await.unwrap();
        enqueue.execute_unprepared("INSERT INTO push_outbox(id,workspace_id,device_id,binding_id,channel_epoch,event_id,notification_id,member_id,user_id,provider,state,next_at,expires_at,created_at,updated_at) VALUES(13,1,11,'binding',1,'event',12,1,1,'fcm','pending',1,86400001,1,1)").await.unwrap();
        enqueue.commit().await.unwrap();
        device::Entity::update_many()
            .col_expr(device::Column::Categories, Expr::value(0))
            .filter(device::Column::Id.eq(11))
            .exec(&close)
            .await
            .unwrap();
        cancel(
            &close,
            vec![task::Column::BindingId.eq("binding")],
            1,
            1,
            "revoked",
            None,
        )
        .await
        .unwrap();
        close.commit().await.unwrap();
        device::Entity::update_many()
            .col_expr(device::Column::Categories, Expr::value(1))
            .filter(device::Column::Id.eq(11))
            .exec(&db)
            .await
            .unwrap();
        let job = task::Entity::find_by_id(13)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.state, "cancelled");
        assert_eq!(job.version, 1);
        assert!(
            parent::Entity::find_by_id(12)
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .finished_at
                .is_some()
        );
    }

    #[tokio::test]
    async fn channel_close_and_session_revocation_above_bind_limit() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let size = 65537u64;
        s.db.execute_unprepared("CREATE TEMP TABLE numbers AS WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<65537) SELECT n FROM seq;
 INSERT INTO notification_requests(id,workspace_id,kind,source_id,dedup_key,created_at) SELECT n,1,'conversation',n,printf('%064x',n),1 FROM numbers;
 INSERT INTO push_outbox(id,workspace_id,device_id,binding_id,channel_epoch,event_id,notification_id,member_id,user_id,provider,state,next_at,expires_at,created_at,updated_at) SELECT 65538-n,1,1,'binding',1,printf('%032x',n),n,1,1,'fcm','pending',1,86400001,1,1 FROM numbers;
 INSERT INTO sessions(id,user_id,workspace_id,token_hash,created_at,seen_at,expires_at,ip,user_agent) SELECT n,1,1,printf('%064x',n),1,1,2,'','' FROM numbers;
 INSERT INTO session_refresh_tokens(session_id,token_hash) SELECT n,printf('%064x',n) FROM numbers;
 UPDATE push_outbox SET state='leased',attempts=1,lease_owner='worker',lease_until=2 WHERE id IN (1,501,65537);
 INSERT INTO notification_attempts(outbox_id,attempt_no,token_version,outcome,started_at) SELECT id,1,1,'started',1 FROM push_outbox WHERE state='leased';
 INSERT INTO push_devices(id,workspace_id,member_id,user_id,session_id,installation_id,binding_id,platform,provider,token_sealed,token_hash,version,locale,timezone,categories,state,created_at,updated_at) VALUES(1,1,1,1,65537,'install','binding','android','fcm','fixture','fixture',1,'en-US','UTC',1,'active',1,1)").await.unwrap();
        let tx = s.db.begin().await.unwrap();
        change_channels(&s, &tx, &[], &["fcm"], 1).await.unwrap();
        assert_eq!(
            task::Entity::find()
                .filter(task::Column::State.eq("cancelled"))
                .count(&tx)
                .await
                .unwrap(),
            size
        );
        assert_eq!(
            parent::Entity::find()
                .filter(parent::Column::FinishedAt.is_not_null())
                .count(&tx)
                .await
                .unwrap(),
            size
        );
        assert_eq!(
            attempt::Entity::find()
                .filter(attempt::Column::Outcome.eq("unknown"))
                .filter(attempt::Column::FinishedAt.is_not_null())
                .count(&tx)
                .await
                .unwrap(),
            3
        );
        tx.rollback().await.unwrap();
        assert_eq!(
            task::Entity::find()
                .filter(task::Column::State.is_in(["pending", "leased"]))
                .count(&s.db)
                .await
                .unwrap(),
            size
        );
        for keep in [Some(1.into()), None] {
            let tx = s.db.begin().await.unwrap();
            if keep.is_none() {
                crate::entities::users::Entity::update_many()
                    .col_expr(crate::entities::users::Column::Active, Expr::value(0))
                    .filter(crate::entities::users::Column::Id.eq(1))
                    .exec(&tx)
                    .await
                    .unwrap();
            }
            let left = u64::from(keep.is_some());
            assert_eq!(
                crate::accounts::sessions::revoke_in(Some(&s), &tx, 1.into(), keep, 1.into())
                    .await
                    .unwrap(),
                size - left
            );
            assert_eq!(sessions::Entity::find().count(&tx).await.unwrap(), left);
            assert_eq!(grants::Entity::find().count(&tx).await.unwrap(), left);
            let d = device::Entity::find_by_id(1)
                .one(&tx)
                .await
                .unwrap()
                .unwrap();
            assert!(d.token_hash.is_none() && d.token_sealed.is_none() && d.state == "revoked");
            assert_eq!(
                task::Entity::find()
                    .filter(task::Column::State.eq("cancelled"))
                    .count(&tx)
                    .await
                    .unwrap(),
                size
            );
            if keep.is_some() {
                tx.rollback().await.unwrap()
            } else {
                tx.commit().await.unwrap()
            }
        }
    }
}
