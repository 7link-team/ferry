use super::system::{SystemAdmin, fresh};
use super::{NodeProgram, active, authenticate_call, lock_report, machine_report, save_report};
use crate::{
    accounts::{
        platform::{self, Admin},
        reauth::{Operation, Reauthenticated},
    },
    db,
    error::{ApiError, Json, Result, internal_fault},
    state::AppState,
};
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ferry_protocol::cluster::{
    Secret,
    members::{BackupAction, BackupCompletion, BackupResult, BackupWork, SignedCall},
};
use sea_orm::{EntityTrait, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

const BACKUP_MS: i64 = 60 * 60_000;
const RECOVERY_MS: i64 = 30_000;

#[derive(Deserialize, Serialize)]
struct Mailbox {
    id: String,
    requested_at: i64,
    expires: i64,
    generation: String,
    action: Option<BackupAction>,
    result: Option<BackupResult>,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/platform/ferry-system/backups", get(status))
        .route("/api/platform/ferry-system/backups/target", put(set_target))
        .route("/api/platform/ferry-system/backups/run", post(run))
        .route(
            "/api/platform/ferry-system/backups/recovery",
            post(recovery),
        )
}

fn aad(member: i64) -> String {
    format!("cluster/backup/{member}")
}

fn mailbox(s: &AppState, member: i64, stored: Option<&str>) -> Result<Option<Mailbox>> {
    stored
        .map(|stored| {
            let encoded = s.vault.open_secret(stored, &aad(member))?;
            serde_json::from_str(&encoded).map_err(internal_fault)
        })
        .transpose()
}

fn seal(s: &AppState, member: i64, mailbox: &Mailbox) -> Result<String> {
    s.vault.seal(
        &serde_json::to_string(mailbox).map_err(internal_fault)?,
        &aad(member),
    )
}

fn unavailable() -> ApiError {
    ApiError::localized(
        StatusCode::SERVICE_UNAVAILABLE,
        crate::i18n::Message::new("error.missing"),
    )
}

fn invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        crate::i18n::Message::new("error.missing"),
    )
}

fn generation(s: &AppState, member: i64) -> Option<String> {
    let decision = super::database_route(s)?.decision()?;
    (decision.primary.as_deref() == Some(member.to_string().as_str()))
        .then_some(decision.generation)
        .flatten()
}

fn primary_changed(entry: &Mailbox, current: Option<&str>) -> bool {
    matches!(entry.result, Some(BackupResult::PrimaryChanged))
        || (entry.result.is_none() && current != Some(entry.generation.as_str()))
}

async fn status(State(s): State<AppState>, _: SystemAdmin) -> Result<Json<Value>> {
    let members = active(&s.db).await?;
    let primary = super::database_primary(&s, &members);
    let node = members.iter().find(|node| Some(node.id) == primary);
    let now = db::now();
    let backup = node.and_then(|node| machine_report(node).backup);
    let available = node.is_some_and(|node| fresh(node, now) && generation(&s, node.id).is_some())
        && backup.is_some();
    let mut state = backup
        .map(|value| serde_json::to_value(value).unwrap_or_default())
        .unwrap_or_else(|| json!({}));
    // A request belongs to its original primary even if another machine now serves this page.
    let mut latest = None;
    for node in super::nodes::Entity::find().all(&s.db).await? {
        let report = machine_report(&node);
        if let Some(entry) = mailbox(&s, node.id, report.mailbox.as_deref())?
            && latest
                .as_ref()
                .is_none_or(|(_, prior): &(i64, Mailbox)| entry.requested_at > prior.requested_at)
        {
            latest = Some((node.id, entry));
        }
    }
    let changed = latest
        .as_ref()
        .is_some_and(|(member, entry)| primary_changed(entry, generation(&s, *member).as_deref()));
    state["available"] = json!(available);
    state["pending"] = json!(
        !changed
            && latest
                .as_ref()
                .is_some_and(|(_, entry)| { entry.expires > now && entry.result.is_none() })
    );
    state["failed"] = json!(
        changed
            || latest.as_ref().is_some_and(|(_, entry)| {
                matches!(entry.result, Some(BackupResult::Failed))
                    || (entry.result.is_none() && entry.expires <= now)
            })
    );
    state["primary_changed"] = json!(changed);
    Ok(Json(state))
}

async fn queue(
    s: &AppState,
    admin: &Admin,
    action: BackupAction,
    lifetime: i64,
) -> Result<(i64, String)> {
    let member = super::database_primary(s, &active(&s.db).await?).ok_or_else(unavailable)?;
    let tx = s.db.begin().await?;
    platform::lock(&tx).await?;
    platform::check_admin(&tx, admin).await?;
    let node = lock_report(&tx, member).await?.ok_or_else(unavailable)?;
    let generation = generation(s, node.id).ok_or_else(unavailable)?;
    let now = db::now();
    let mut report = machine_report(&node);
    if !fresh(&node, now) || report.backup.is_none() {
        return Err(unavailable());
    }
    if mailbox(s, node.id, report.mailbox.as_deref())?.is_some_and(|entry| {
        entry.expires > now
            && entry.generation == generation
            && (entry.result.is_none()
                || matches!(entry.result, Some(BackupResult::Recovery { .. })))
    }) {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("error.conflict"),
        ));
    }
    let audit = match &action {
        BackupAction::Target { .. } => "set-target",
        BackupAction::Run => "backup",
        BackupAction::Recovery { .. } => "export-recovery",
    };
    let entry = Mailbox {
        id: uuid::Uuid::new_v4().to_string(),
        requested_at: now,
        expires: now + lifetime,
        generation,
        action: Some(action),
        result: None,
    };
    report.mailbox = Some(seal(s, node.id, &entry)?);
    save_report(&tx, node.id, &report, None).await?;
    platform::audit(
        s,
        &tx,
        &admin.0.user,
        audit,
        "cluster-backups",
        node.id.into(),
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok((node.id, entry.id))
}

#[derive(Deserialize)]
struct Target {
    target: String,
    credentials: Option<S3Credentials>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct S3Credentials {
    region: String,
    access_key: Secret,
    secret_key: Secret,
    endpoint: Option<String>,
    session_token: Option<Secret>,
}

fn target_action(body: Target) -> Result<BackupAction> {
    let target = body.target;
    let s3 = target.starts_with("s3://");
    let valid_s3 = s3
        && reqwest::Url::parse(&target).is_ok_and(|url| {
            url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        });
    if target.len() > 4096
        || target.chars().any(char::is_control)
        || !(target.starts_with('/') || valid_s3)
    {
        return Err(invalid());
    }
    let credentials = body
        .credentials
        .map(|credentials| {
            if !s3
                || credentials.region.trim().is_empty()
                || credentials.access_key.0.is_empty()
                || credentials.secret_key.0.is_empty()
            {
                return Err(invalid());
            }
            let encoded = serde_json::to_string(&credentials).map_err(internal_fault)?;
            if encoded.len() > 8192 {
                return Err(invalid());
            }
            Ok(Secret(encoded))
        })
        .transpose()?;
    Ok(BackupAction::Target {
        target,
        credentials,
    })
}

async fn set_target(
    State(s): State<AppState>,
    SystemAdmin(account): SystemAdmin,
    Json(body): Json<Target>,
) -> Result<(StatusCode, Json<Value>)> {
    let action = target_action(body)?;
    queue(&s, &Admin(account), action, BACKUP_MS).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))))
}

async fn run(
    State(s): State<AppState>,
    SystemAdmin(account): SystemAdmin,
) -> Result<(StatusCode, Json<Value>)> {
    queue(&s, &Admin(account), BackupAction::Run, BACKUP_MS).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))))
}

#[derive(Deserialize)]
struct Passphrase {
    passphrase: Secret,
    confirm_passphrase: Secret,
}

async fn recovery(
    State(s): State<AppState>,
    _: SystemAdmin,
    proof: Reauthenticated,
    Json(body): Json<Passphrase>,
) -> Result<Response> {
    proof.require(Operation::BackupRecovery, None)?;
    if body.passphrase.0 != body.confirm_passphrase.0
        || body.passphrase.0.is_empty()
        || body.passphrase.0.len() > 4096
    {
        return Err(invalid());
    }
    let (member, id) = queue(
        &s,
        &proof.admin,
        BackupAction::Recovery {
            passphrase: body.passphrase,
        },
        RECOVERY_MS,
    )
    .await?;
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let tx = s.db.begin().await?;
        let node = lock_report(&tx, member).await?.ok_or_else(unavailable)?;
        let mut report = machine_report(&node);
        let Some(entry) =
            mailbox(&s, member, report.mailbox.as_deref())?.filter(|entry| entry.id == id)
        else {
            return Err(unavailable());
        };
        if primary_changed(&entry, generation(&s, member).as_deref()) {
            return Err(ApiError::localized(
                StatusCode::CONFLICT,
                crate::i18n::Message::new("deployment.clusterBackupPrimaryChanged"),
            ));
        }
        if let Some(result) = entry.result {
            report.mailbox = None;
            save_report(&tx, member, &report, None).await?;
            tx.commit().await?;
            let BackupResult::Recovery { encrypted } = result else {
                return Err(unavailable());
            };
            let file = STANDARD.decode(encrypted.0).map_err(internal_fault)?;
            return Ok((
                [
                    (header::CONTENT_TYPE, "application/octet-stream"),
                    (
                        header::CONTENT_DISPOSITION,
                        "attachment; filename=\"recovery.json\"",
                    ),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                file,
            )
                .into_response());
        }
        tx.commit().await?;
    }
    Err(unavailable())
}

pub(super) async fn work(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<Option<BackupWork>>> {
    let node = authenticate_call(&s.db, "/backup-work", &proof).await?;
    let completion: Option<BackupCompletion> =
        serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let tx = s.db.begin().await?;
    let node = lock_report(&tx, node.id)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut report = machine_report(&node);
    let Some(mut entry) = mailbox(&s, node.id, report.mailbox.as_deref())? else {
        return Ok(Json(None));
    };
    let now = db::now();
    if entry.result.is_none()
        && generation(&s, node.id).as_deref() != Some(entry.generation.as_str())
    {
        entry.action = None;
        entry.result = Some(BackupResult::PrimaryChanged);
        report.mailbox = Some(seal(&s, node.id, &entry)?);
        save_report(&tx, node.id, &report, None).await?;
        tx.commit().await?;
        return Ok(Json(None));
    }
    if entry.expires <= now {
        if !matches!(
            entry.result,
            Some(BackupResult::Failed | BackupResult::PrimaryChanged | BackupResult::Succeeded)
        ) {
            entry.action = None;
            entry.result = Some(BackupResult::Failed);
            report.mailbox = Some(seal(&s, node.id, &entry)?);
            save_report(&tx, node.id, &report, None).await?;
            tx.commit().await?;
        }
        return Ok(Json(None));
    }
    if let Some(completion) = completion {
        if entry.id == completion.id && entry.action.is_none() && entry.result.is_none() {
            if matches!(&completion.result, BackupResult::Recovery { encrypted } if encrypted.0.len() > 24_000)
            {
                return Err(invalid());
            }
            entry.result = Some(completion.result);
            report.mailbox = Some(seal(&s, node.id, &entry)?);
            save_report(&tx, node.id, &report, None).await?;
        }
        tx.commit().await?;
        return Ok(Json(None));
    }
    let Some(action) = entry.action.take() else {
        return Ok(Json(None));
    };
    report.mailbox = Some(seal(&s, node.id, &entry)?);
    save_report(&tx, node.id, &report, None).await?;
    tx.commit().await?;
    Ok(Json(Some(BackupWork {
        id: entry.id,
        generation: entry.generation,
        action,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_remains_bound_to_the_original_database_route() {
        let mut entry = Mailbox {
            id: "request".into(),
            requested_at: 1,
            expires: 2,
            generation: "first".into(),
            action: Some(BackupAction::Run),
            result: None,
        };
        assert!(!primary_changed(&entry, Some("first")));
        assert!(primary_changed(&entry, None));
        assert!(primary_changed(&entry, Some("second")));
        entry.result = Some(BackupResult::PrimaryChanged);
        assert!(primary_changed(&entry, Some("first")));
        entry.result = Some(BackupResult::Succeeded);
        assert!(!primary_changed(&entry, Some("second")));
    }

    #[test]
    fn backup_targets_reject_inline_and_misplaced_secrets() {
        for target in [
            "relative",
            "s3://access:secret@bucket",
            "s3://bucket?key=secret",
            "/a\n",
        ] {
            assert!(
                target_action(Target {
                    target: target.into(),
                    credentials: None
                })
                .is_err()
            );
        }
        for target in ["/var/backups", "s3://bucket/path"] {
            assert!(
                target_action(Target {
                    target: target.into(),
                    credentials: None
                })
                .is_ok()
            );
        }
        let credentials = S3Credentials {
            region: "region".into(),
            access_key: Secret("access".into()),
            secret_key: Secret("secret".into()),
            endpoint: None,
            session_token: None,
        };
        assert!(
            target_action(Target {
                target: "/backup".into(),
                credentials: Some(credentials)
            })
            .is_err()
        );
    }
}
