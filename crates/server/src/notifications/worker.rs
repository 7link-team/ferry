#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::PaginatorTrait;

    async fn dispatch_fixture(s: &AppState) -> Dispatch {
        use base64::Engine;
        use ring::{
            rand::SystemRandom,
            signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
        };
        let der =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .unwrap();
        let key = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let patch=serde_json::from_value(serde_json::json!({"enabled":true,"apns":{"enabled":true,"key":key,"key_id":"ABCDEFGHIJ","team_id":"ABCDEFGHIJ","bundle_id":"example.test","environment":"sandbox"}})).unwrap();
        let tx = begin(s).await.unwrap();
        let (raw, _) = crate::notifications::settings::update(s, &tx, None, patch, 1)
            .await
            .unwrap();
        let epoch = Config::read(s, Some(&raw)).available("apns").unwrap();
        platform_state::Entity::update_many()
            .col_expr(platform_state::Column::PushConfig, Expr::value(raw))
            .exec(&tx)
            .await
            .unwrap();
        let ts = now(&tx).await.unwrap();
        tx.execute_unprepared(&format!("UPDATE users SET is_superadmin=1 WHERE id=1;
            INSERT INTO sessions(id,user_id,workspace_id,token_hash,created_at,seen_at,expires_at,ip,user_agent) VALUES(11,1,1,'fixture',1,1,{},'','');
            INSERT INTO alert_events(id,workspace_id,rule_id,rule_name,target_kind,target_ref,state,message,triggered_at,recovered_at,trigger_delivery,recovery_delivery,version,created_at,updated_at) VALUES(1,1,1,'rule','host',1,'firing','',1,0,'','',1,1,1);
            INSERT INTO push_devices(id,workspace_id,member_id,user_id,session_id,installation_id,binding_id,platform,provider,token_sealed,token_hash,version,locale,timezone,categories,state,created_at,updated_at) VALUES(1,1,1,1,11,'install',printf('%032x',1),'ios','apns','fixture',printf('%064x',1),1,'en-US','UTC',127,'active',1,1);
            INSERT INTO notification_requests(id,workspace_id,kind,source_id,dedup_key,created_at) VALUES(1,1,'alert_firing',1,printf('%064x',1),{ts});
            INSERT INTO push_outbox(id,workspace_id,device_id,binding_id,channel_epoch,event_id,notification_id,member_id,user_id,provider,state,next_at,expires_at,created_at,updated_at) VALUES(1,1,1,printf('%032x',1),{epoch},printf('%032x',1),1,1,1,'apns','pending',1,{},1,1)",ts+DAY,ts+DAY)).await.unwrap();
        let sealed = s.vault.seal("aa", &device_aad(1, 1)).unwrap();
        devices::Entity::update_many()
            .col_expr(devices::Column::TokenSealed, Expr::value(sealed))
            .exec(&tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let t = jobs::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let lease = claim(s, &t).await.unwrap().unwrap();
        prepare(s, lease, None).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn invalidation_above_bind_limit_closes_all_siblings() {
        // Preparing this many rows can outlast an ordinary lease on a busy computer.
        let (_dir, s) = crate::agents::tests::setup().await;
        let dispatch = dispatch_fixture(&s).await;
        s.db.execute_unprepared("CREATE TEMP TABLE numbers AS WITH RECURSIVE seq(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM seq WHERE n<65536) SELECT n FROM seq;
            INSERT INTO notification_requests(id,workspace_id,kind,source_id,dedup_key,created_at) SELECT n,1,'conversation',n,printf('%064x',n),1 FROM numbers;
            INSERT INTO push_outbox(id,workspace_id,device_id,binding_id,channel_epoch,event_id,notification_id,member_id,user_id,provider,state,next_at,expires_at,created_at,updated_at) SELECT 65538-n,1,1,printf('%032x',1),channel_epoch,printf('%032x',n),n,1,1,'apns','pending',1,expires_at,1,1 FROM numbers CROSS JOIN push_outbox WHERE id=1;
            UPDATE push_outbox SET state='leased',attempts=1,lease_owner='other',lease_until=2 WHERE id=501;
            INSERT INTO notification_attempts(outbox_id,attempt_no,token_version,outcome,started_at) VALUES(501,1,1,'started',1);
            UPDATE push_outbox SET lease_until=lease_until+3600000 WHERE id=1").await.unwrap();
        complete(&s, &dispatch, Report::new("invalid_token"), 1)
            .await
            .unwrap();
        let d = devices::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d.state, "invalid");
        assert!(d.token_hash.is_none() && d.token_sealed.is_none());
        assert_eq!(
            jobs::Entity::find_by_id(1)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "dead"
        );
        assert_eq!(
            jobs::Entity::find()
                .filter(jobs::Column::State.eq("cancelled"))
                .count(&s.db)
                .await
                .unwrap(),
            65535
        );
        assert_eq!(
            parents::Entity::find()
                .filter(parents::Column::FinishedAt.is_not_null())
                .count(&s.db)
                .await
                .unwrap(),
            65536
        );
        for (id, outcome) in [(1, "permanent"), (501, "unknown")] {
            let a = attempts::Entity::find_by_id((id, 1))
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(a.outcome, outcome);
            assert!(a.finished_at.is_some());
        }
    }

    #[tokio::test]
    async fn before_send_rechecks_without_refunding_or_counting_twice() {
        for (change, state) in [
            ("UPDATE push_devices SET token_version=2", "pending"),
            ("UPDATE push_devices SET categories=0", "cancelled"),
            ("UPDATE push_devices SET locale='zh-CN'", "pending"),
            (
                "UPDATE push_devices SET binding_id=printf('%032x',2)",
                "cancelled",
            ),
            ("UPDATE sessions SET expires_at=1", "cancelled"),
            (
                "UPDATE platform_state SET push_config=json_set(push_config,'$.apns.epoch',2)",
                "cancelled",
            ),
            ("UPDATE platform_state SET push_config=NULL", "cancelled"),
            ("UPDATE alert_events SET state='recovered'", "cancelled"),
            (
                "UPDATE push_outbox SET lease_owner='successor',version=version+1",
                "leased",
            ),
        ] {
            let (_dir, s) = crate::agents::tests::setup().await;
            let dispatch = dispatch_fixture(&s).await;
            assert!(before_send(&s, &dispatch).await.unwrap());
            s.db.execute_unprepared(change).await.unwrap();
            assert!(!before_send(&s, &dispatch).await.unwrap());
            let t = jobs::Entity::find_by_id(1)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(t.state, state);
            assert_eq!(t.attempts, 1);
            assert_eq!(attempts::Entity::find().count(&s.db).await.unwrap(), 1);
            let a = attempts::Entity::find_by_id((1, 1))
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                a.outcome,
                if state == "leased" {
                    "started"
                } else {
                    "unknown"
                }
            );
            assert_eq!(a.finished_at.is_some(), state != "leased");
        }
    }

    #[tokio::test]
    async fn rotation_before_sixth_send_keeps_the_exhausted_budget() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let mut dispatch = dispatch_fixture(&s).await;
        // Five earlier unknown attempts and the sixth reservation.
        s.db.execute_unprepared("UPDATE notification_attempts SET attempt_no=6 WHERE outbox_id=1;
            INSERT INTO notification_attempts(outbox_id,attempt_no,token_version,outcome,started_at,finished_at)
            SELECT 1,n,1,'unknown',1,2 FROM (SELECT 1 AS n UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5);
            UPDATE push_outbox SET attempts=6 WHERE id=1;
            UPDATE push_devices SET token_version=2").await.unwrap();
        dispatch.job.attempts = 6;
        assert!(!before_send(&s, &dispatch).await.unwrap());
        let job = jobs::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.state, "dead");
        assert_eq!(job.attempts, 6);
        assert_eq!(
            attempts::Entity::find()
                .filter(attempts::Column::Outcome.eq("unknown"))
                .filter(attempts::Column::FinishedAt.is_not_null())
                .count(&s.db)
                .await
                .unwrap(),
            6
        );
    }

    #[tokio::test]
    async fn lost_sixth_lease_closes_attempt_and_parent_even_with_push_off() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let ts = now(&s.db).await.unwrap();
        parents::Entity::insert(
            parents::Model {
                id: 101,
                workspace_id: 1,
                kind: "conversation".into(),
                source_id: 42,
                source_ref: None,
                dedup_key: "a".repeat(64),
                created_at: ts - 60000,
                created_by: 0,
                finished_at: None,
                finished_by: 0,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let t = jobs::Model {
            id: 102,
            workspace_id: 1,
            device_id: 1,
            binding_id: "b".repeat(32),
            channel_epoch: 1,
            event_id: "e".repeat(32),
            notification_id: 101,
            member_id: 1,
            user_id: 1,
            provider: "apns".into(),
            state: "leased".into(),
            attempts: 6,
            next_at: ts - 60000,
            next_by: 0,
            expires_at: ts - 60000 + DAY,
            expires_by: 0,
            lease_owner: Some("worker".into()),
            lease_until: ts - 1,
            version: 12,
            last_code: None,
            created_at: ts - 60000,
            created_by: 0,
            updated_at: ts - 30000,
            updated_by: 0,
            sent_at: None,
            sent_by: 0,
        };
        jobs::Entity::insert(t.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        attempts::Entity::insert(
            attempts::Model {
                outbox_id: 102,
                attempt_no: 6,
                token_version: 1,
                outcome: "started".into(),
                http_status: None,
                reason_code: None,
                duration_ms: None,
                started_at: ts - 30000,
                started_by: 0,
                finished_at: None,
                finished_by: 0,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let tx = begin(&s).await.unwrap();
        assert!(
            !transition(&tx, &t, live(&tx, &t), "sent", "accepted", ts, ts)
                .await
                .unwrap()
        );
        tx.rollback().await.unwrap();
        assert!(claim(&s, &t).await.unwrap().is_none());
        assert!(claim(&s, &t).await.unwrap().is_none());
        let after = jobs::Entity::find_by_id(102)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.state, "dead");
        assert_eq!(after.attempts, 6);
        assert_eq!(after.version, 13);
        assert_eq!(after.lease_until, 0);
        assert!(after.lease_owner.is_none());
        let attempt = attempts::Entity::find_by_id((102, 6))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(attempt.outcome, "unknown");
        assert!(attempt.finished_at.is_some());
        assert!(
            parents::Entity::find_by_id(101)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .finished_at
                .is_some()
        );
    }

    #[test]
    fn rotated_response_loses_all_side_effects() {
        for code in ["accepted", "invalid_token", "auth"] {
            let mut old = Report::new(code);
            old.status = Some(410);
            old.after_ms = 90000;
            let r = current_report(old, 1, 2);
            assert_eq!(r.outcome(), "unknown");
            assert_eq!(r.code, "rotated");
            assert_eq!(r.status, None);
            assert_eq!(r.after_ms, 0);
            assert_eq!(current_report(Report::new(code), 2, 2).code, code);
        }
    }

    #[test]
    fn rotation_pause_and_expiry_never_buy_more_attempts() {
        assert_eq!(retry_state(5, 99, 100), "pending");
        assert_eq!(retry_state(6, 99, 100), "dead");
        assert_eq!(retry_state(5, 100, 100), "cancelled");
        assert_eq!(retry_state(6, 100, 100), "dead");
    }
    #[test]
    fn quiet_uses_real_minutes() {
        let ms = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        let tz = chrono_tz::America::New_York;
        assert_eq!(
            quiet_until(tz, 60, 120, ms("2026-11-01T05:30:25Z")),
            ms("2026-11-01T07:00:00Z")
        );
        assert_eq!(
            quiet_until(tz, 1320, 150, ms("2026-03-08T06:55:00Z")),
            ms("2026-03-08T07:00:00Z")
        );
        assert_eq!(
            quiet_until(tz, 1320, 150, ms("2026-03-08T07:00:00Z")),
            ms("2026-03-08T07:00:00Z")
        );
    }
}

use super::{
    access,
    outbox::{now, valid_device},
    providers::{self, Packet, Report},
    settings::{Config, database, device_aad},
};
use crate::{
    accounts::{workspace::Scope, workspace_admin::lock_workspace},
    db,
    entities::{
        notification_attempts as attempts, notification_recipients as recipients,
        notification_requests as parents, platform_state, push_devices as devices,
        push_outbox as jobs, sessions, users, workspace_members,
    },
    error::{ApiError, Result},
    i18n::{Locale, Message, render},
    state::AppState,
};
use chrono::{TimeZone, Timelike};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DatabaseTransaction, EntityTrait, IntoActiveModel,
    QueryFilter, QueryOrder, QuerySelect, TransactionTrait,
    sea_query::{Expr, ExprTrait},
};
use std::time::{Duration, Instant};

async fn begin(s: &AppState) -> Result<DatabaseTransaction> {
    s.require_live_cluster()?;
    use sea_orm::{DbBackend, IsolationLevel, SqliteTransactionMode, TransactionOptions};
    let mut options = TransactionOptions::default();
    match s.db.get_database_backend() {
        DbBackend::Sqlite => {
            options.sqlite_transaction_mode = Some(SqliteTransactionMode::Immediate)
        }
        DbBackend::MySql => options.isolation_level = Some(IsolationLevel::ReadCommitted),
        _ => {}
    }
    s.db.begin_with_options(options).await.map_err(database)
}

const DAY: i64 = 86400000;
fn retry_state(attempts: i32, next: i64, expiry: i64) -> &'static str {
    if attempts >= 6 {
        "dead"
    } else if next >= expiry {
        "cancelled"
    } else {
        "pending"
    }
}
fn quiet_until(tz: chrono_tz::Tz, start: i32, end: i32, mut ts: i64) -> i64 {
    loop {
        let Some(local) = tz.timestamp_millis_opt(ts).single() else {
            return i64::MAX;
        };
        let minute = (local.hour() * 60 + local.minute()) as i32;
        let quiet = if start < end {
            (start..end).contains(&minute)
        } else {
            minute >= start || minute < end
        };
        if !quiet {
            return ts;
        }
        ts = (ts.div_euclid(60000) + 1) * 60000;
    }
}

fn due() -> Condition {
    // One list instead of OR: SQLite otherwise walks every open task per lookup.
    Condition::all().add(jobs::Column::State.is_in(["pending", "leased"]))
}
fn matches_version(job: &jobs::Model) -> Condition {
    Condition::all()
        .add(jobs::Column::Id.eq(job.id))
        .add(jobs::Column::WorkspaceId.eq(job.workspace_id))
        .add(jobs::Column::State.eq(&job.state))
        .add(jobs::Column::Version.eq(job.version))
}
fn live(tx: &DatabaseTransaction, t: &jobs::Model) -> Condition {
    matches_version(t)
        .add(jobs::Column::State.eq("leased"))
        .add(jobs::Column::LeaseOwner.eq(t.lease_owner.clone()))
        .add(
            Expr::col((jobs::Entity, jobs::Column::LeaseUntil))
                .gt(db::now_expr(tx.get_database_backend())),
        )
}

async fn platform(tx: &DatabaseTransaction, s: &AppState) -> Result<(Config, i64)> {
    let Some(p) = platform_state::Entity::find_by_id(1)
        .lock_exclusive()
        .one(tx)
        .await
        .map_err(database)?
    else {
        return Ok((Config::default(), 0));
    };
    Ok((Config::read(s, p.push_config.as_deref()), p.version))
}

async fn close_attempt(
    tx: &DatabaseTransaction,
    t: &jobs::Model,
    r: &Report,
    ts: i64,
    elapsed: Option<i32>,
) -> Result<()> {
    if t.attempts == 0 {
        return Ok(());
    }
    let mut update = attempts::Entity::update_many()
        .col_expr(attempts::Column::Outcome, Expr::value(r.outcome()))
        .col_expr(attempts::Column::HttpStatus, Expr::value(r.status))
        .col_expr(attempts::Column::ReasonCode, Expr::value(r.code))
        .col_expr(attempts::Column::DurationMs, Expr::value(elapsed))
        .col_expr(attempts::Column::FinishedAt, Expr::value(ts));
    update = update
        .filter(attempts::Column::OutboxId.eq(t.id))
        .filter(attempts::Column::AttemptNo.eq(t.attempts))
        .filter(attempts::Column::Outcome.eq("started"));
    let changed = update.exec(tx).await.map_err(database)?.rows_affected;
    if elapsed.is_some() && changed != 1 {
        return Err(ApiError::missing());
    }
    Ok(())
}

async fn finish_parent(tx: &DatabaseTransaction, t: &jobs::Model, ts: i64) -> Result<()> {
    if jobs::Entity::find()
        .filter(jobs::Column::WorkspaceId.eq(t.workspace_id))
        .filter(jobs::Column::NotificationId.eq(t.notification_id))
        .filter(due())
        .one(tx)
        .await
        .map_err(database)?
        .is_none()
    {
        parents::Entity::update_many()
            .col_expr(parents::Column::FinishedAt, Expr::value(ts))
            .filter(parents::Column::Id.eq(t.notification_id))
            .filter(parents::Column::WorkspaceId.eq(t.workspace_id))
            .filter(parents::Column::FinishedAt.is_null())
            .exec(tx)
            .await
            .map_err(database)?;
    }
    Ok(())
}

/// The rows are locked already, so whole batches change at once: a long backlog
/// must not keep the device and the workspace waiting for one statement per task.
async fn cancel_siblings(
    tx: &DatabaseTransaction,
    workspace: i64,
    batch: &[&jobs::Model],
    ts: i64,
) -> Result<()> {
    let ids = || batch.iter().map(|t| t.id);
    let changed = jobs::Entity::update_many()
        .col_expr(
            jobs::Column::Version,
            Expr::col(jobs::Column::Version).add(1),
        )
        .col_expr(jobs::Column::UpdatedAt, Expr::value(ts))
        .col_expr(jobs::Column::UpdatedBy, Expr::value(0_i64))
        .col_expr(jobs::Column::State, Expr::value("cancelled"))
        .col_expr(jobs::Column::LastCode, Expr::value("revoked"))
        .col_expr(jobs::Column::LeaseOwner, Expr::value(None::<String>))
        .col_expr(jobs::Column::LeaseUntil, Expr::value(0_i64))
        .filter(jobs::Column::WorkspaceId.eq(workspace))
        .filter(jobs::Column::Id.is_in(ids()))
        .filter(due())
        .exec(tx)
        .await
        .map_err(database)?
        .rows_affected;
    if changed != batch.len() as u64 {
        return Err(ApiError::missing());
    }
    let unknown = Report::new("unknown");
    attempts::Entity::update_many()
        .col_expr(attempts::Column::Outcome, Expr::value(unknown.outcome()))
        .col_expr(attempts::Column::ReasonCode, Expr::value(unknown.code))
        .col_expr(attempts::Column::FinishedAt, Expr::value(ts))
        .filter(attempts::Column::OutboxId.is_in(ids()))
        .filter(attempts::Column::Outcome.eq("started"))
        .exec(tx)
        .await
        .map_err(database)?;
    let parents = || batch.iter().map(|t| t.notification_id);
    let open = jobs::Entity::find()
        .select_only()
        .column(jobs::Column::NotificationId)
        .filter(jobs::Column::WorkspaceId.eq(workspace))
        .filter(jobs::Column::NotificationId.is_in(parents()))
        .filter(due())
        .into_tuple::<i64>()
        .all(tx)
        .await
        .map_err(database)?;
    parents::Entity::update_many()
        .col_expr(parents::Column::FinishedAt, Expr::value(ts))
        .filter(parents::Column::WorkspaceId.eq(workspace))
        .filter(parents::Column::Id.is_in(parents().filter(|id| !open.contains(id))))
        .filter(parents::Column::FinishedAt.is_null())
        .exec(tx)
        .await
        .map_err(database)?;
    Ok(())
}

async fn transition(
    tx: &DatabaseTransaction,
    t: &jobs::Model,
    guard: Condition,
    state: &str,
    code: &str,
    ts: i64,
    next: i64,
) -> Result<bool> {
    let r = jobs::Entity::update_many()
        .col_expr(jobs::Column::Version, Expr::value(t.version + 1))
        .col_expr(jobs::Column::UpdatedAt, Expr::value(ts))
        .col_expr(jobs::Column::UpdatedBy, Expr::value(0_i64))
        .col_expr(jobs::Column::State, Expr::value(state))
        .col_expr(
            jobs::Column::LastCode,
            Expr::value((!code.is_empty()).then_some(code)),
        )
        .col_expr(jobs::Column::NextAt, Expr::value(next))
        .col_expr(
            jobs::Column::SentAt,
            Expr::value((state == "sent").then_some(ts)),
        )
        .col_expr(jobs::Column::LeaseOwner, Expr::value(None::<String>))
        .col_expr(jobs::Column::LeaseUntil, Expr::value(0_i64))
        .filter(guard)
        .exec(tx)
        .await
        .map_err(database)?;
    if r.rows_affected != 1 {
        return Ok(false);
    }
    if state != "pending" {
        finish_parent(tx, t, ts).await?
    }
    Ok(true)
}

pub(crate) async fn claim(s: &AppState, t: &jobs::Model) -> Result<Option<jobs::Model>> {
    if t.state == "leased"
        && crate::scheduler::nodes::direct_owner_alive(
            s.cluster.as_deref(),
            t.lease_owner.as_deref().unwrap_or_default(),
        )
        .await?
            == Some(true)
    {
        return Ok(None);
    }
    let tx = begin(s).await?;
    let (cfg, _) = platform(&tx, s).await?;
    let clock = db::now_expr(tx.get_database_backend());
    let mut guard = matches_version(t);
    if t.state == "leased" {
        guard = guard.add(Expr::col((jobs::Entity, jobs::Column::LeaseUntil)).lte(clock.clone()))
    } else {
        guard = guard.add(Expr::col((jobs::Entity, jobs::Column::NextAt)).lte(clock.clone()))
    }
    let ts = now(&tx).await?;
    let active = cfg.enabled
        && cfg
            .channel(&t.provider)
            .is_some_and(|c| c.enabled && c.epoch == t.channel_epoch && c.sealed.is_some());
    if t.attempts >= 6 || t.expires_at <= ts || !active {
        if t.attempts >= 6 && t.state != "leased" {
            tx.rollback().await.map_err(database)?;
            return Ok(None);
        }
        parents::Entity::find_by_id(t.notification_id)
            .filter(parents::Column::WorkspaceId.eq(t.workspace_id))
            .lock_exclusive()
            .one(&tx)
            .await
            .map_err(database)?;
        let (state, code) = if t.attempts >= 6 {
            guard = guard.add(jobs::Column::Attempts.eq(6));
            ("dead", "unknown")
        } else if t.expires_at <= ts {
            ("cancelled", "expired")
        } else {
            ("cancelled", "disabled")
        };
        if transition(&tx, t, guard, state, code, ts, t.next_at).await? {
            close_attempt(&tx, t, &Report::new("unknown"), ts, None).await?
        }
        tx.commit().await.map_err(database)?;
        return Ok(None);
    }
    if cfg.available(&t.provider) != Some(t.channel_epoch) {
        tx.rollback().await.map_err(database)?;
        return Ok(None);
    }
    let owner = s
        .cluster
        .as_ref()
        .filter(|c| c.transport_name() == "direct")
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), |c| c.node.clone());
    let changed = jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value("leased"))
        .col_expr(jobs::Column::LeaseOwner, Expr::value(owner))
        .col_expr(jobs::Column::LeaseUntil, clock.clone().add(30000_i64))
        .col_expr(jobs::Column::UpdatedAt, clock.clone())
        .col_expr(jobs::Column::UpdatedBy, Expr::value(0_i64))
        .col_expr(jobs::Column::Version, Expr::value(t.version + 1))
        .filter(guard)
        .filter(jobs::Column::Attempts.lt(6))
        .filter(Expr::col((jobs::Entity, jobs::Column::ExpiresAt)).gt(clock))
        .exec(&tx)
        .await
        .map_err(database)?;
    if changed.rows_affected != 1 {
        tx.rollback().await.map_err(database)?;
        return Ok(None);
    }
    if t.state == "leased" {
        close_attempt(&tx, t, &Report::new("unknown"), ts, None).await?
    }
    let row = jobs::Entity::find_by_id(t.id)
        .filter(jobs::Column::WorkspaceId.eq(t.workspace_id))
        .one(&tx)
        .await
        .map_err(database)?;
    tx.commit().await.map_err(database)?;
    Ok(row)
}

async fn identity(
    tx: &DatabaseTransaction,
    w: i64,
    user: i64,
    session: i64,
    member: i64,
) -> Result<bool> {
    match lock_workspace(tx, w.into()).await {
        Ok(_) => {}
        Err(e) if e.0 == axum::http::StatusCode::NOT_FOUND => return Ok(false),
        Err(e) => return Err(e),
    }
    users::Entity::find_by_id(user)
        .lock_exclusive()
        .one(tx)
        .await
        .map_err(database)?;
    sessions::Entity::find_by_id(session)
        .lock_exclusive()
        .one(tx)
        .await
        .map_err(database)?;
    workspace_members::Entity::find_by_id(member)
        .filter(workspace_members::Column::WorkspaceId.eq(w))
        .lock_exclusive()
        .one(tx)
        .await
        .map_err(database)?;
    Ok(access::member(tx, w, user, member).await?
        && access::session(tx, user, session, now(tx).await?).await?)
}
fn bound(t: &jobs::Model, d: &devices::Model) -> bool {
    d.id == t.device_id
        && d.workspace_id == t.workspace_id
        && d.binding_id == t.binding_id
        && d.member_id == t.member_id
        && d.user_id == t.user_id
        && d.provider.as_deref() == Some(t.provider.as_str())
        && d.state == "active"
}

struct Dispatch {
    job: jobs::Model,
    config: Config,
    version: i64,
    token_version: i64,
    session: i64,
    token: String,
    notice: String,
    expires: i64,
}

// Repeat the same authorization after provider authentication. A repeated
// check must never reserve another attempt or refund the existing attempt.
async fn prepare(
    s: &AppState,
    mut t: jobs::Model,
    prior: Option<&Dispatch>,
) -> Result<Option<Dispatch>> {
    let tx = begin(s).await?;
    let (config, version) = platform(&tx, s).await?;
    let device = || {
        devices::Entity::find_by_id(t.device_id)
            .filter(devices::Column::WorkspaceId.eq(t.workspace_id))
    };
    let session = device()
        .one(&tx)
        .await
        .map_err(database)?
        .map_or(0, |d| d.session_id);
    let active = identity(&tx, t.workspace_id, t.user_id, session, t.member_id).await?;
    let device = device().lock_exclusive().one(&tx).await.map_err(database)?;
    let parent = parents::Entity::find_by_id(t.notification_id)
        .filter(parents::Column::WorkspaceId.eq(t.workspace_id))
        .lock_exclusive()
        .one(&tx)
        .await
        .map_err(database)?;
    let Some(locked) = jobs::Entity::find()
        .filter(live(&tx, &t))
        .lock_exclusive()
        .one(&tx)
        .await
        .map_err(database)?
    else {
        tx.rollback().await.map_err(database)?;
        return Ok(None);
    };
    if locked.lease_owner != t.lease_owner
        || locked.state != "leased"
        || locked.attempts != t.attempts
        || locked.binding_id != t.binding_id
        || locked.device_id != t.device_id
        || locked.channel_epoch != t.channel_epoch
        || locked.provider != t.provider
        || locked.notification_id != t.notification_id
        || locked.user_id != t.user_id
        || locked.member_id != t.member_id
        || locked.event_id != t.event_id
        || locked.expires_at != t.expires_at
    {
        return Ok(None);
    }
    let mut ts = now(&tx).await?;
    let mut next = ts;
    let mut reason = "stale";
    let mut state = "cancelled";
    let mut payload = None;
    if t.expires_at <= ts {
        reason = "expired"
    } else if !config.enabled
        || !config
            .channel(&t.provider)
            .is_some_and(|c| c.enabled && c.epoch == t.channel_epoch)
    {
        reason = "disabled"
    } else if !active {
        reason = "revoked"
    } else if let (Some(d), Some(p)) = (device, parent)
        && bound(&t, &d)
        && d.session_id == session
        && prior.is_none_or(|old| old.session == session)
        && valid_device(&d)
        && p.finished_at.is_none()
        && p.created_at.checked_add(DAY) == Some(t.expires_at)
        && super::kind_bit(&p.kind).is_some_and(|b| b & d.categories != 0)
    {
        let access = async {
            let scope = Scope::for_actor_in(&tx, t.workspace_id.into(), t.user_id.into()).await?;
            access::target(&tx, &scope, &p).await
        }
        .await;
        match access {
            Err(e) if e.0.is_client_error() => {}
            Err(e) => return Err(e),
            Ok(_) => {
                ts = now(&tx).await?;
                next = ts;
                if prior.is_some_and(|old| old.token_version != d.token_version) {
                    reason = "rotated";
                    state = retry_state(t.attempts, ts, t.expires_at)
                } else if config.available(&t.provider).is_none()
                    || prior.is_some_and(|old| {
                        old.config
                            .channel(&t.provider)
                            .and_then(|c| c.sealed.as_ref())
                            != config.channel(&t.provider).and_then(|c| c.sealed.as_ref())
                    })
                {
                    reason = "auth";
                    state = retry_state(t.attempts, ts, t.expires_at)
                } else if let (Some(a), Some(b), Ok(zone)) =
                    (d.quiet_start, d.quiet_end, d.timezone.parse())
                    && {
                        next = quiet_until(zone, a, b, ts);
                        next > ts
                    }
                {
                    reason = if next >= t.expires_at { "expired" } else { "" };
                    state = retry_state(t.attempts, next, t.expires_at)
                } else if let Some(blob) = d.token_sealed.as_deref()
                    && let Ok(token) = s.vault.open_secret(blob, &device_aad(d.workspace_id, d.id))
                    && (1..=4096).contains(&token.len())
                    && !token.chars().any(|c| c.is_control() || c.is_whitespace())
                    && (t.provider == "fcm"
                        || (t.provider == "apns"
                            && token.len() % 2 == 0
                            && token
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())))
                    && let Some(locale) = Locale::from_tag(&d.locale)
                {
                    let notice = render(locale, &Message::new("push.notice"));
                    if prior.is_some_and(|old| token != old.token || notice != old.notice) {
                        reason = "unknown";
                        state = retry_state(t.attempts, ts, t.expires_at);
                    } else {
                        payload = Some((token, d.token_version, notice));
                    }
                }
            }
        }
    }
    let Some((token, token_version, notice)) = payload else {
        if transition(&tx, &t, live(&tx, &t), state, reason, ts, next).await? && prior.is_some() {
            close_attempt(
                &tx,
                &t,
                &Report::new(if reason.is_empty() || reason == "auth" {
                    "unknown"
                } else {
                    reason
                }),
                ts,
                None,
            )
            .await?;
        }
        tx.commit().await.map_err(database)?;
        return Ok(None);
    };
    let clock = db::now_expr(tx.get_database_backend());
    if let Some(old) = prior {
        if attempts::Entity::find_by_id((t.id, t.attempts))
            .filter(attempts::Column::TokenVersion.eq(token_version))
            .filter(attempts::Column::Outcome.eq("started"))
            .filter(attempts::Column::FinishedAt.is_null())
            .lock_exclusive()
            .one(&tx)
            .await
            .map_err(database)?
            .is_none()
        {
            return Ok(None);
        }
        let now = now(&tx).await?;
        if locked.lease_until <= now || t.expires_at <= now {
            return Ok(None);
        }
        tx.commit().await.map_err(database)?;
        return Ok(Some(Dispatch {
            job: t,
            config,
            version,
            token_version,
            session,
            token,
            notice,
            expires: old.expires,
        }));
    }
    if t.lease_until - ts <= 10000 {
        let changed = jobs::Entity::update_many()
            .col_expr(jobs::Column::LeaseUntil, clock.clone().add(30000_i64))
            .col_expr(jobs::Column::Version, Expr::value(t.version + 1))
            .col_expr(jobs::Column::UpdatedAt, clock.clone())
            .col_expr(jobs::Column::UpdatedBy, Expr::value(0_i64))
            .filter(live(&tx, &t))
            .exec(&tx)
            .await
            .map_err(database)?;
        if changed.rows_affected != 1 {
            tx.rollback().await.map_err(database)?;
            return Ok(None);
        }
        t.version += 1;
    }
    let changed = jobs::Entity::update_many()
        .col_expr(jobs::Column::Attempts, Expr::value(t.attempts + 1))
        .col_expr(jobs::Column::Version, Expr::value(t.version + 1))
        .col_expr(jobs::Column::UpdatedAt, clock.clone())
        .col_expr(jobs::Column::UpdatedBy, Expr::value(0_i64))
        .filter(live(&tx, &t))
        .filter(jobs::Column::Attempts.lt(6))
        .filter(Expr::col((jobs::Entity, jobs::Column::ExpiresAt)).gt(clock.clone()))
        .filter(Expr::col((jobs::Entity, jobs::Column::LeaseUntil)).gt(clock.add(10000_i64)))
        .exec(&tx)
        .await
        .map_err(database)?;
    if changed.rows_affected != 1 {
        tx.rollback().await.map_err(database)?;
        return Ok(None);
    }
    t.attempts += 1;
    t.version += 1;
    let started_at = now(&tx).await?;
    attempts::Entity::insert(
        attempts::Model {
            outbox_id: t.id,
            attempt_no: t.attempts,
            token_version,
            outcome: "started".into(),
            http_status: None,
            reason_code: None,
            duration_ms: None,
            started_at,
            started_by: 0,
            finished_at: None,
            finished_by: 0,
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await
    .map_err(database)?;
    let expires = Ord::min(t.expires_at, db::now() + (t.expires_at - started_at));
    tx.commit().await.map_err(database)?;
    Ok(Some(Dispatch {
        job: t,
        config,
        version,
        token_version,
        session,
        token,
        notice,
        expires,
    }))
}

async fn before_send(s: &AppState, dispatch: &Dispatch) -> Result<bool> {
    Ok(prepare(s, dispatch.job.clone(), Some(dispatch))
        .await?
        .is_some())
}

fn current_report(report: Report, sent: i64, current: i64) -> Report {
    if sent == current {
        report
    } else {
        Report::new("rotated")
    }
}

async fn complete(s: &AppState, dispatch: &Dispatch, report: Report, elapsed: i32) -> Result<()> {
    let t = &dispatch.job;
    let tx = begin(s).await?;
    let (mut cfg, version) = platform(&tx, s).await?;
    let Some(d) = devices::Entity::find_by_id(t.device_id)
        .filter(devices::Column::WorkspaceId.eq(t.workspace_id))
        .lock_exclusive()
        .one(&tx)
        .await
        .map_err(database)?
        .filter(|d| {
            bound(t, d)
                && cfg.enabled
                && cfg
                    .channel(&t.provider)
                    .is_some_and(|c| c.enabled && c.epoch == t.channel_epoch)
        })
    else {
        tx.rollback().await.map_err(database)?;
        return Ok(());
    };
    let report = current_report(report, dispatch.token_version, d.token_version);
    let invalid = report.code == "invalid_token";
    let siblings = || {
        jobs::Entity::find()
            .filter(jobs::Column::WorkspaceId.eq(t.workspace_id))
            .filter(jobs::Column::DeviceId.eq(t.device_id))
            .filter(jobs::Column::BindingId.eq(&t.binding_id))
            .filter(due())
    };
    let mut ids = vec![t.notification_id];
    if invalid {
        ids.extend(
            siblings()
                .select_only()
                .column(jobs::Column::NotificationId)
                .into_tuple::<i64>()
                .all(&tx)
                .await
                .map_err(database)?,
        )
    }
    ids.sort_unstable();
    ids.dedup();
    // All parents precede all tasks, including across batch boundaries.
    for batch in ids.chunks(super::ID_BATCH) {
        parents::Entity::find()
            .select_only()
            .column(parents::Column::Id)
            .filter(parents::Column::WorkspaceId.eq(t.workspace_id))
            .filter(parents::Column::Id.is_in(batch.iter().copied()))
            .order_by_asc(parents::Column::Id)
            .lock_exclusive()
            .into_tuple::<i64>()
            .all(&tx)
            .await
            .map_err(database)?;
    }
    let siblings = if invalid {
        siblings()
            .order_by_asc(jobs::Column::Id)
            .lock_exclusive()
            .all(&tx)
            .await
            .map_err(database)?
    } else {
        Vec::new()
    };
    let ts = now(&tx).await?;
    let mut next = ts;
    let state = match report.code {
        "accepted" => "sent",
        "invalid_token" | "rejected" => "dead",
        "expired" => "cancelled",
        "auth" | "rotated" => retry_state(t.attempts, ts, t.expires_at),
        _ => {
            let delay = Ord::min(30000_i64 << (t.attempts - 1), 3600000)
                + i64::from(rand::random::<u32>() % 1001);
            next = ts.saturating_add(Ord::max(delay, report.after_ms));
            retry_state(t.attempts, next, t.expires_at)
        }
    };
    let code = if state == "cancelled" {
        "expired"
    } else {
        report.code
    };
    if !transition(&tx, t, live(&tx, t), state, code, ts, next).await? {
        tx.rollback().await.map_err(database)?;
        return Ok(());
    }
    if invalid {
        let changed = devices::Entity::update_many()
            .col_expr(
                devices::Column::Version,
                Expr::value(i64::from(s.next_id()?)),
            )
            .col_expr(devices::Column::State, Expr::value("invalid"))
            .col_expr(devices::Column::UpdatedAt, Expr::value(ts))
            .col_expr(devices::Column::UpdatedBy, Expr::value(0_i64))
            .col_expr(devices::Column::RevokedAt, Expr::value(ts))
            .col_expr(devices::Column::RevokedBy, Expr::value(0_i64))
            .col_expr(devices::Column::TokenHash, Expr::value(None::<String>))
            .col_expr(devices::Column::TokenSealed, Expr::value(None::<String>))
            .filter(devices::Column::WorkspaceId.eq(t.workspace_id))
            .filter(devices::Column::Id.eq(t.device_id))
            .filter(devices::Column::BindingId.eq(&t.binding_id))
            .filter(devices::Column::TokenVersion.eq(dispatch.token_version))
            .filter(devices::Column::State.eq("active"))
            .exec(&tx)
            .await
            .map_err(database)?;
        if changed.rows_affected != 1 {
            return Err(ApiError::missing());
        }
        crate::hosts::activity_record(
            s,
            &tx,
            t.workspace_id.into(),
            (0_i64.into(), ""),
            "update",
            "push-devices",
            d.id.into(),
            serde_json::json!({"state":"invalid"}),
        )
        .await?;
        close_attempt(&tx, t, &report, ts, Some(elapsed)).await?;
        let others = siblings
            .iter()
            .filter(|other| other.id != t.id)
            .collect::<Vec<_>>();
        for batch in others.chunks(super::ID_BATCH) {
            cancel_siblings(&tx, t.workspace_id, batch, ts).await?
        }
    } else {
        if report.code == "auth"
            && version == dispatch.version
            && cfg.available(&t.provider) == Some(t.channel_epoch)
        {
            match t.provider.as_str() {
                "apns" => cfg.apns.paused = true,
                "fcm" => cfg.fcm.paused = true,
                _ => return Err(ApiError::missing()),
            }
            let raw = serde_json::to_string(&cfg).map_err(|_| ApiError::missing())?;
            if raw.len() > 65535 {
                return Err(ApiError::missing());
            }
            let changed = platform_state::Entity::update_many()
                .col_expr(platform_state::Column::Version, Expr::value(version + 1))
                .col_expr(platform_state::Column::PushConfig, Expr::value(raw))
                .filter(platform_state::Column::Id.eq(1))
                .filter(platform_state::Column::Version.eq(version))
                .exec(&tx)
                .await
                .map_err(database)?;
            if changed.rows_affected != 1 {
                return Err(ApiError::missing());
            }
        }
        close_attempt(&tx, t, &report, ts, Some(elapsed)).await?;
    }
    tx.commit().await.map_err(database)?;
    Ok(())
}

async fn deliver(s: &AppState, t: jobs::Model) -> Result<()> {
    let Some(lease) = claim(s, &t).await? else {
        return Ok(());
    };
    let Some(dispatch) = prepare(s, lease, None).await? else {
        return Ok(());
    };
    let start = Instant::now();
    let packet = Packet {
        binding: &dispatch.job.binding_id,
        event: &dispatch.job.event_id,
        notice: &dispatch.notice,
        token: &dispatch.token,
        expires: dispatch.expires,
    };
    let Some(result) = providers::send(
        s,
        &dispatch.config,
        &dispatch.job.provider,
        &packet,
        before_send(s, &dispatch),
    )
    .await?
    else {
        return Ok(());
    };
    complete(
        s,
        &dispatch,
        result,
        start.elapsed().as_millis().min(i32::MAX as u128) as i32,
    )
    .await
}

pub(crate) async fn scan(s: &AppState, drain: &tokio::sync::watch::Receiver<bool>) -> Result<()> {
    let cfg = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await
        .map_err(database)?
        .map(|p| Config::read(s, p.push_config.as_deref()))
        .unwrap_or_default();
    let ts = now(&s.db).await?;
    let mut eligible = Condition::any()
        .add(jobs::Column::Attempts.gte(6))
        .add(jobs::Column::ExpiresAt.lte(ts))
        .add(jobs::Column::Provider.eq("unifiedpush"));
    for name in ["fcm", "apns"] {
        let Some(channel) = cfg.channel(name) else {
            continue;
        };
        let mut candidate = Condition::all().add(jobs::Column::Provider.eq(name));
        if cfg.enabled && channel.enabled && channel.paused {
            candidate = candidate.add(jobs::Column::ChannelEpoch.ne(channel.epoch))
        }
        eligible = eligible.add(candidate);
    }
    let candidates = jobs::Entity::find()
        .filter(eligible)
        .filter(
            Condition::any()
                .add(
                    Condition::all()
                        .add(jobs::Column::State.eq("pending"))
                        .add(jobs::Column::NextAt.lte(ts)),
                )
                .add(
                    Condition::all()
                        .add(jobs::Column::State.eq("leased"))
                        .add(jobs::Column::LeaseUntil.lte(ts)),
                ),
        )
        .order_by_asc(Expr::cust(
            "CASE WHEN state='leased' THEN lease_until ELSE next_at END",
        ))
        .order_by_asc(jobs::Column::Id)
        .limit(100)
        .all(&s.db)
        .await
        .map_err(database)?;
    use futures::StreamExt;
    futures::stream::iter(candidates)
        .for_each_concurrent(8, |candidate| async move {
            if !*drain.borrow() {
                let _ = deliver(s, candidate).await;
            }
        })
        .await;
    Ok(())
}

// Recheck active bindings in bounded, ascending batches even when delivery is off.
async fn reconcile(s: &AppState, cursor: &mut i64) -> Result<()> {
    let rows = devices::Entity::find()
        .filter(devices::Column::State.eq("active"))
        .filter(devices::Column::Id.gt(*cursor))
        .order_by_asc(devices::Column::Id)
        .limit(100)
        .all(&s.db)
        .await
        .map_err(database)?;
    let ts = now(&s.db).await?;
    let more = rows.len() == 100;
    for d in rows {
        *cursor = d.id;
        if access::member(&s.db, d.workspace_id, d.user_id, d.member_id).await?
            && access::session(&s.db, d.user_id, d.session_id, ts).await?
        {
            continue;
        }
        let tx = begin(s).await?;
        if !identity(&tx, d.workspace_id, d.user_id, d.session_id, d.member_id).await? {
            super::devices::revoke_matching(
                s,
                &tx,
                Condition::all()
                    .add(devices::Column::WorkspaceId.eq(d.workspace_id))
                    .add(devices::Column::Id.eq(d.id))
                    .add(devices::Column::BindingId.eq(d.binding_id))
                    .add(devices::Column::Version.eq(d.version)),
                0,
            )
            .await?;
        }
        tx.commit().await.map_err(database)?;
    }
    if !more {
        *cursor = 0
    }
    Ok(())
}

async fn prune(s: &AppState) -> Result<()> {
    let ts = now(&s.db).await?;
    loop {
        let tx = begin(s).await?;
        let rows = jobs::Entity::find()
            .filter(jobs::Column::State.is_in(["sent", "dead", "cancelled"]))
            .filter(jobs::Column::UpdatedAt.lte(ts - 7 * DAY))
            .order_by_asc(jobs::Column::Id)
            .limit(100)
            .lock_exclusive()
            .all(&tx)
            .await
            .map_err(database)?;
        if !rows.is_empty() {
            attempts::Entity::delete_many()
                .filter(attempts::Column::OutboxId.is_in(rows.iter().map(|r| r.id)))
                .exec(&tx)
                .await
                .map_err(database)?;
            jobs::Entity::delete_many()
                .filter(jobs::Column::Id.is_in(rows.iter().map(|r| r.id)))
                .filter(jobs::Column::State.is_in(["sent", "dead", "cancelled"]))
                .filter(jobs::Column::UpdatedAt.lte(ts - 7 * DAY))
                .exec(&tx)
                .await
                .map_err(database)?;
        }
        tx.commit().await.map_err(database)?;
        if rows.len() < 100 {
            break;
        }
    }
    loop {
        let tx = begin(s).await?;
        let rows = devices::Entity::find()
            .filter(devices::Column::State.is_in(["revoked", "invalid"]))
            .filter(devices::Column::RevokedAt.lte(ts - 30 * DAY))
            .order_by_asc(devices::Column::Id)
            .limit(100)
            .lock_exclusive()
            .all(&tx)
            .await
            .map_err(database)?;
        if !rows.is_empty() {
            devices::Entity::delete_many()
                .filter(devices::Column::Id.is_in(rows.iter().map(|r| r.id)))
                .filter(devices::Column::State.is_in(["revoked", "invalid"]))
                .filter(devices::Column::RevokedAt.lte(ts - 30 * DAY))
                .exec(&tx)
                .await
                .map_err(database)?;
        }
        tx.commit().await.map_err(database)?;
        if rows.len() < 100 {
            break;
        }
    }
    let mut cursor = 0_i64;
    loop {
        let tx = begin(s).await?;
        let rows = parents::Entity::find()
            .filter(parents::Column::Id.gt(cursor))
            .filter(parents::Column::FinishedAt.lte(ts - 30 * DAY))
            .order_by_asc(parents::Column::Id)
            .limit(100)
            .lock_exclusive()
            .all(&tx)
            .await
            .map_err(database)?;
        for p in &rows {
            cursor = p.id;
            if jobs::Entity::find()
                .filter(jobs::Column::WorkspaceId.eq(p.workspace_id))
                .filter(jobs::Column::NotificationId.eq(p.id))
                .one(&tx)
                .await
                .map_err(database)?
                .is_some()
            {
                continue;
            }
            recipients::Entity::delete_many()
                .filter(recipients::Column::WorkspaceId.eq(p.workspace_id))
                .filter(recipients::Column::NotificationId.eq(p.id))
                .exec(&tx)
                .await
                .map_err(database)?;
            parents::Entity::delete_by_id(p.id)
                .filter(parents::Column::WorkspaceId.eq(p.workspace_id))
                .filter(parents::Column::FinishedAt.lte(ts - 30 * DAY))
                .exec(&tx)
                .await
                .map_err(database)?;
        }
        tx.commit().await.map_err(database)?;
        if rows.len() < 100 {
            break;
        }
    }
    Ok(())
}

pub(crate) async fn scheduler(s: AppState, mut drain: tokio::sync::watch::Receiver<bool>) {
    let mut cleanup = Instant::now();
    let mut cursor = 0;
    while !*drain.borrow() {
        if Instant::now() >= cleanup && prune(&s).await.is_ok() {
            cleanup = Instant::now() + Duration::from_secs(86400)
        }
        let _ = reconcile(&s, &mut cursor).await;
        let _ = scan(&s, &drain).await;
        tokio::select! {
        result=drain.changed()=>if result.is_err(){break},
        _=tokio::time::sleep(Duration::from_secs(2))=>{}
        }
    }
}
