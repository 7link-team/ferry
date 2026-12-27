use super::{otp, platform};
use crate::{
    db,
    error::{ApiError, Json, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{FromRequestParts, State},
    http::request::Parts,
};
use sea_orm::TransactionTrait;
use serde::{Deserialize, Serialize};

const LIFETIME_MS: i64 = 5 * 60_000;
const AAD: &str = "platform/reauth";

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
    JoinCredential,
    ShareMachine,
    UnshareMachine,
    RemoveMachine,
    BackupRecovery,
    ChangeDomainCertificate,
    ProtectDatabase,
    SwitchDatabase,
    GrantPlatformAdministrator,
}

#[derive(Deserialize, Serialize)]
struct Proof {
    session: Id,
    operation: Operation,
    target_id: Option<Id>,
    expires_at: i64,
}

pub(crate) struct Reauthenticated {
    pub admin: platform::Admin,
    proof: Proof,
}

impl FromRequestParts<AppState> for Reauthenticated {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self> {
        let admin = platform::Admin::from_request_parts(parts, s).await?;
        let proof = read(s, admin.0.session_id, &parts.headers)?;
        Ok(Self { admin, proof })
    }
}

fn read(s: &AppState, session: Id, headers: &axum::http::HeaderMap) -> Result<Proof> {
    headers
        .get("x-ferry-reauth")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| s.vault.open_proof(value, AAD).ok())
        .and_then(|plain| serde_json::from_str::<Proof>(&plain).ok())
        .filter(|proof| proof.session == session && proof.expires_at > db::now())
        .ok_or_else(ApiError::forbidden)
}

pub(super) fn require_header(
    s: &AppState,
    session: Id,
    headers: &axum::http::HeaderMap,
    operation: Operation,
    target_id: Option<Id>,
) -> Result<()> {
    let proof = read(s, session, headers)?;
    if proof.operation != operation || proof.target_id != target_id {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

impl Reauthenticated {
    pub fn require(&self, operation: Operation, target_id: Option<Id>) -> Result<()> {
        if self.proof.operation != operation
            || self.proof.target_id != target_id
            || self.proof.expires_at <= db::now()
        {
            return Err(ApiError::forbidden());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub(crate) struct Credentials {
    operation: Operation,
    target_id: Option<Id>,
    password: String,
    #[serde(default)]
    otp: String,
}

pub(crate) async fn issue(
    State(s): State<AppState>,
    admin: platform::Admin,
    Json(body): Json<Credentials>,
) -> Result<(
    [(axum::http::HeaderName, &'static str); 1],
    Json<serde_json::Value>,
)> {
    otp::management_rate(&s, admin.0.user.id.into()).await?;
    let tx = s.db.begin().await?;
    platform::lock(&tx).await?;
    platform::check_admin(&tx, &admin).await?;
    platform::confirm_admin(&tx, &admin, &body.password).await?;
    otp::confirm_management(&s, &tx, admin.0.user.id.into(), &body.otp).await?;
    let proof = Proof {
        session: admin.0.session_id,
        operation: body.operation,
        target_id: body.target_id,
        expires_at: db::now() + LIFETIME_MS,
    };
    let token = s.vault.seal(
        &serde_json::to_string(&proof).map_err(std::io::Error::other)?,
        AAD,
    )?;
    tx.commit().await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({"proof": token, "expires_at": proof.expires_at})),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn proof_is_bound_to_session_operation_target_and_expiry() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let mut proof = Proof {
            session: 17.into(),
            operation: Operation::ShareMachine,
            target_id: Some(23.into()),
            expires_at: db::now() + LIFETIME_MS,
        };
        let header = |proof: &Proof| {
            let mut headers = axum::http::HeaderMap::new();
            let token = s
                .vault
                .seal(&serde_json::to_string(proof).unwrap(), AAD)
                .unwrap();
            headers.insert("x-ferry-reauth", token.parse().unwrap());
            headers
        };
        let headers = header(&proof);
        require_header(
            &s,
            17.into(),
            &headers,
            Operation::ShareMachine,
            Some(23.into()),
        )
        .unwrap();
        assert!(
            require_header(
                &s,
                18.into(),
                &headers,
                Operation::ShareMachine,
                Some(23.into())
            )
            .is_err()
        );
        assert!(
            require_header(
                &s,
                17.into(),
                &headers,
                Operation::RemoveMachine,
                Some(23.into())
            )
            .is_err()
        );
        assert!(
            require_header(
                &s,
                17.into(),
                &headers,
                Operation::ShareMachine,
                Some(24.into())
            )
            .is_err()
        );
        proof.expires_at = db::now();
        assert!(read(&s, 17.into(), &header(&proof)).is_err());
    }
}
