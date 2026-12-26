//! A single lock set covers all events produced by one business transition.
use super::{
    access,
    events::{Batch, Failure},
    settings::{Config, database},
};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        notification_preferences as prefs, notification_recipients as inbox,
        notification_requests as requests, platform_state, push_devices as devices,
        push_outbox as tasks, sessions, users, workspace_members as members,
    },
    error::{ApiError, Result},
    state::AppState,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, IntoActiveModel, QueryFilter,
    QueryOrder, QuerySelect,
    sea_query::{Alias, Query},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) async fn now(tx: &impl ConnectionTrait) -> Result<i64> {
    let q = Query::select()
        .expr_as(db::now_expr(tx.get_database_backend()), Alias::new("ts"))
        .to_owned();
    tx.query_one(&q)
        .await
        .map_err(database)?
        .ok_or_else(ApiError::missing)?
        .try_get("", "ts")
        .map_err(database)
}

pub(super) fn valid_device(d: &devices::Model) -> bool {
    d.state == "active"
        && d.revoked_at.is_none()
        && d.version > 0
        && d.token_version > 0
        && d.token_sealed
            .as_ref()
            .is_some_and(|v| !v.is_empty() && v.len() <= 65535)
        && d.token_hash.as_ref().is_some_and(|v| v.len() == 64)
        && d.binding_id.len() == 32
        && d.binding_id
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        && (1..=127).contains(&d.categories)
        && matches!(
            (d.platform.as_deref(), d.provider.as_deref()),
            (Some("android"), Some("fcm")) | (Some("ios"), Some("apns"))
        )
        && matches!(
            d.locale.as_str(),
            "zh-CN" | "zh-TW" | "ms-MY" | "en-US" | "ko-KR" | "ja-JP"
        )
        && d.timezone.len() <= 64
        && d.timezone.parse::<chrono_tz::Tz>().is_ok()
        && match (d.quiet_start, d.quiet_end) {
            (None, None) => true,
            (Some(a @ 0..=1439), Some(b @ 0..=1439)) => a != b,
            _ => false,
        }
}

pub(super) async fn materialize(
    s: &AppState,
    tx: &DatabaseTransaction,
    w: i64,
    mut parents: Vec<requests::Model>,
) -> Batch<()> {
    // The outer business transaction already serializes this workspace.
    let cfg = platform_state::Entity::find_by_id(1)
        .one(tx)
        .await?
        .map(|p| Config::read(s, p.push_config.as_deref()))
        .unwrap_or_default();
    let bits = parents
        .iter()
        .filter_map(|p| super::kind_bit(&p.kind))
        .fold(0, |a, b| a | b);
    let preferences = || {
        prefs::Entity::find()
            .filter(prefs::Column::WorkspaceId.eq(w))
            .filter(prefs::Column::Categories.gt(0))
            .order_by_asc(prefs::Column::MemberId)
    };
    let subscriptions = || {
        devices::Entity::find()
            .filter(devices::Column::WorkspaceId.eq(w))
            .filter(devices::Column::State.eq("active"))
            .filter(devices::Column::Categories.gt(0))
            .order_by_asc(devices::Column::Id)
    };
    let mut ids: BTreeSet<i64> = preferences()
        .all(tx)
        .await?
        .into_iter()
        .filter(|p| p.categories & bits != 0)
        .map(|p| p.user_id)
        .collect();
    let mut session_ids = BTreeSet::new();
    if !cfg.providers().is_empty() {
        for d in subscriptions().all(tx).await? {
            if d.categories & bits != 0
                && d.provider
                    .as_deref()
                    .and_then(|p| cfg.available(p))
                    .is_some()
            {
                ids.insert(d.user_id);
                session_ids.insert(d.session_id);
            }
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let users = users::Entity::find()
        .filter(users::Column::Id.is_in(ids))
        .order_by_asc(users::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?
        .into_iter()
        .filter(|u| u.active == 1 && u.id > 0)
        .map(|u| u.id)
        .collect::<BTreeSet<_>>();
    if users.is_empty() {
        return Ok(());
    }
    if !session_ids.is_empty() {
        sessions::Entity::find()
            .filter(sessions::Column::Id.is_in(session_ids.iter().copied()))
            .order_by_asc(sessions::Column::Id)
            .lock_exclusive()
            .all(tx)
            .await?;
    }
    let members = members::Entity::find()
        .filter(members::Column::WorkspaceId.eq(w))
        .filter(members::Column::UserId.is_in(users))
        .order_by_asc(members::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    let prefs = preferences()
        .lock_exclusive()
        .all(tx)
        .await?
        .into_iter()
        .map(|p| (p.member_id, p))
        .collect::<BTreeMap<_, _>>();
    let devices = if session_ids.is_empty() {
        Vec::new()
    } else {
        subscriptions().lock_exclusive().all(tx).await?
    };
    // No platform lock after the workspace. Drop routes that changed epoch
    // while we acquired the account, member and device locks.
    let current = if devices.is_empty() {
        Config::default()
    } else {
        platform_state::Entity::find_by_id(1)
            .one(tx)
            .await?
            .map(|p| Config::read(s, p.push_config.as_deref()))
            .unwrap_or_default()
    };
    let existing = requests::Entity::find()
        .filter(requests::Column::WorkspaceId.eq(w))
        .filter(requests::Column::DedupKey.is_in(parents.iter().map(|p| p.dedup_key.clone())))
        .order_by_asc(requests::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?
        .into_iter()
        .map(|p| p.dedup_key)
        .collect::<BTreeSet<_>>();
    let ts = now(tx).await?;
    let mut routes = Vec::new();
    for parent in &mut parents {
        if existing.contains(&parent.dedup_key) {
            continue;
        }
        let bit = super::kind_bit(&parent.kind).ok_or(Failure::Ordinary)?;
        let mut recipients = Vec::new();
        let mut tasks = Vec::new();
        for m in &members {
            if m.state != "active" || m.id <= 0 {
                continue;
            }
            let receive = prefs.get(&m.id).is_some_and(|p| {
                p.user_id == m.user_id
                    && (1..=127).contains(&p.categories)
                    && p.categories & bit != 0
            });
            let mut send = Vec::new();
            for d in &devices {
                if d.member_id != m.id
                    || d.user_id != m.user_id
                    || d.categories & bit == 0
                    || !session_ids.contains(&d.session_id)
                    || !valid_device(d)
                {
                    continue;
                }
                if let Some(epoch) = d.provider.as_deref().and_then(|p| cfg.available(p))
                    && d.provider.as_deref().and_then(|p| current.available(p)) == Some(epoch)
                    && access::session(tx, m.user_id, d.session_id, ts).await?
                {
                    send.push((d, epoch));
                }
            }
            if !receive && send.is_empty() {
                continue;
            }
            let authorized = async {
                let scope = Scope::for_actor_in(tx, w.into(), m.user_id.into()).await?;
                access::target(tx, &scope, parent).await
            }
            .await;
            match authorized {
                Ok(_) => {}
                Err(e) if e.0.is_client_error() => continue,
                Err(e) => return Err(e.into()),
            }
            if receive {
                recipients.push(m)
            }
            tasks.extend(send);
        }
        if recipients.is_empty() && tasks.is_empty() {
            continue;
        }
        parent.id = s.next_id()?.into();
        parent.created_at = now(tx).await?;
        parent.finished_at = tasks.is_empty().then_some(parent.created_at);
        requests::Entity::insert(parent.clone().into_active_model())
            .exec(tx)
            .await
            .map_err(|e| Failure::Duplicate(e, w, parent.dedup_key.clone(), None))?;
        routes.push((parent, recipients, tasks));
    }
    for (p, recipients, _) in &routes {
        for m in recipients {
            inbox::Entity::insert(
                inbox::Model {
                    workspace_id: w,
                    notification_id: p.id,
                    member_id: m.id,
                    user_id: m.user_id,
                    created_at: p.created_at,
                    created_by: 0,
                    read_at: None,
                    read_by: 0,
                    deleted_at: None,
                    deleted_by: 0,
                }
                .into_active_model(),
            )
            .exec(tx)
            .await
            .map_err(|e| {
                Failure::Duplicate(e, w, p.dedup_key.clone(), Some((p.id, m.id, String::new())))
            })?;
        }
    }
    for (p, _, jobs) in routes {
        for (d, epoch) in jobs {
            let expires = p.created_at + 86400000;
            if now(tx).await? >= expires {
                return Err(Failure::Ordinary);
            }
            tasks::Entity::insert(
                tasks::Model {
                    id: s.next_id()?.into(),
                    workspace_id: w,
                    device_id: d.id,
                    binding_id: d.binding_id.clone(),
                    channel_epoch: epoch,
                    event_id: hex::encode(rand::random::<[u8; 16]>()),
                    notification_id: p.id,
                    member_id: d.member_id,
                    user_id: d.user_id,
                    provider: d.provider.clone().ok_or(Failure::Ordinary)?,
                    state: "pending".into(),
                    attempts: 0,
                    next_at: p.created_at,
                    next_by: 0,
                    expires_at: expires,
                    expires_by: 0,
                    lease_owner: None,
                    lease_until: 0,
                    version: 0,
                    last_code: None,
                    created_at: p.created_at,
                    created_by: 0,
                    updated_at: p.created_at,
                    updated_by: 0,
                    sent_at: None,
                    sent_by: 0,
                }
                .into_active_model(),
            )
            .exec(tx)
            .await
            .map_err(|e| {
                Failure::Duplicate(
                    e,
                    w,
                    p.dedup_key.clone(),
                    Some((p.id, d.member_id, d.binding_id.clone())),
                )
            })?;
        }
    }
    Ok(())
}
