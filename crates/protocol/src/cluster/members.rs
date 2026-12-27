//! What node programs say to the server and to a host that wants to join.
//! None of it is for browsers: the web entry does not let these paths in.

use super::Secret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};

/// Paths of the server that only node programs may use.
pub const INTERNAL: &str = "/api/internal/cluster";

/// What a node program shows the server. Every host of a cluster has the
/// master key, and nobody else does.
pub fn internal_secret(master_key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"ferry node program\0");
    digest.update(master_key.trim().as_bytes());
    format!("{:x}", digest.finalize())
}

/// How others reach a host. Internal addresses are tried first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    #[serde(default)]
    pub private: Vec<IpAddr>,
    #[serde(default)]
    pub public: Vec<IpAddr>,
    /// Of the web interface.
    pub port: u16,
    pub cluster_port: u16,
}

impl Place {
    pub fn addresses(&self) -> impl Iterator<Item = SocketAddr> {
        let all = self.private.iter().chain(&self.public);
        all.map(|ip| SocketAddr::new(*ip, self.cluster_port))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    /// Has the database.
    Database,
    Server,
}

/// Once there are three members, the first two server members host database copies.
pub fn replica_members(members: impl IntoIterator<Item = (u64, MemberRole)>) -> Vec<u64> {
    let mut servers = Vec::new();
    let mut database = false;
    for (id, role) in members {
        match role {
            MemberRole::Database => database = true,
            MemberRole::Server => servers.push(id),
        }
    }
    if !database || servers.len() < 2 {
        return Vec::new();
    }
    servers.sort_unstable();
    servers.truncate(2);
    servers
}

/// One attempt of a host to reach another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Path {
    pub to: String,
    pub address: SocketAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub place: Place,
    pub role: MemberRole,
    pub serial: String,
    pub public_key: String,
    pub host_id: Option<String>,
    #[serde(default)]
    pub online: bool,
    /// From this host to the others, as it last found them.
    #[serde(default)]
    pub paths: Vec<Path>,
}

/// A certificate, and what must be known about it without reading it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issued {
    pub certificate: String,
    pub serial: String,
    /// Unix milliseconds.
    pub valid_until: i64,
}

/// The first host tells the server about the cluster it has created.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Register {
    pub cluster_id: String,
    pub ca: String,
    pub ca_key: Secret,
    pub node: Applicant,
}

/// A host as it describes itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Applicant {
    pub name: String,
    #[serde(flatten)]
    pub place: Place,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Hex of the uncompressed P-256 point.
    pub public_key: String,
    /// With which its runner will enrol.
    pub host_token: Secret,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Join {
    pub token: Secret,
    /// The host's own time, in Unix milliseconds.
    pub clock: i64,
    pub node: Applicant,
}

/// A `Join` exactly as it was signed, for the nonce of this very attempt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedJoin {
    pub nonce: String,
    pub request: Secret,
    pub signature: String,
}

impl SignedJoin {
    /// What the signature covers.
    pub fn message(nonce: &str, request: &str) -> Vec<u8> {
        format!("ferry join\0{nonce}\0{request}").into_bytes()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub id: String,
    pub issued: Issued,
}

/// Why a host was not taken in. The words are up to the program that shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Refused {
    UnknownToken,
    ExpiredToken,
    /// Another host has used this token.
    UsedToken,
    /// The host behind this token was removed again.
    Removed,
    BadSignature,
    /// By how many milliseconds the host is ahead.
    Clock {
        ahead: i64,
    },
    /// Another member already has one of these addresses.
    AddressTaken {
        address: String,
    },
    Invalid {
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum JoinAnswer {
    Accepted(Identity),
    Refused(Refused),
}

/// First frame to a host that opened the enrolment purpose.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Challenge {
    pub nonce: String,
}

/// Everything a new member needs to start its own server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Welcome {
    pub cluster_id: String,
    pub identity: Identity,
    pub ca: String,
    pub master_key: Secret,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_master_keys: Vec<Secret>,
    pub database_password: Secret,
    /// By digest.
    pub image: String,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Enrolled {
    Welcome(Box<Welcome>),
    Refused(Refused),
    /// Nobody could decide; the same request may be sent again.
    Unavailable {
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineTelemetry {
    pub version: String,
    pub disk_total: Option<u64>,
    pub disk_available: Option<u64>,
    pub installation: Option<String>,
}

/// A member reports and waits for news.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sync {
    pub id: String,
    pub paths: Vec<Path>,
    #[serde(default)]
    pub telemetry: Option<MachineTelemetry>,
    #[serde(default)]
    pub replicas: Option<Vec<super::replica::Status>>,
    #[serde(default)]
    pub failover: Option<serde_json::Value>,
    /// Of the list it has; the answer waits a little for a newer one.
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupStatus {
    pub target: String,
    pub last_backup: Option<u64>,
    pub last_test_restore: Option<u64>,
    pub outside_machine: bool,
    pub test_restore_overdue: bool,
    pub last_backup_location: Option<String>,
    pub configured_s3: bool,
}

/// Private commands exchanged with the signed database member.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BackupAction {
    Run,
    Target {
        target: String,
        credentials: Option<Secret>,
    },
    Recovery {
        passphrase: Secret,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupWork {
    pub id: String,
    pub action: BackupAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum BackupResult {
    Succeeded,
    Failed,
    Recovery { encrypted: Secret },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupCompletion {
    pub id: String,
    pub result: BackupResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Members {
    pub version: i64,
    pub active: Vec<Member>,
    /// Removed member IDs and their registered public keys.
    #[serde(default)]
    pub removed: std::collections::BTreeMap<String, String>,
    /// Certificates of removed members.
    #[serde(default)]
    pub denied: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Synced {
    Members(Members),
    /// This host is not a member any more.
    Removed,
}

/// Grant a standby server permission to take work or report how its plan applied.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivationRequest {
    pub id: String,
    pub ready: Option<bool>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivationReply {
    pub allowed: bool,
    pub reason: Option<String>,
    pub files: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveRequest {
    pub id: String,
    pub confirm_lost: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewToken {
    pub minutes: u32,
}

/// The part of a token that is secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatedToken {
    pub secret: Secret,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Renew {
    pub id: String,
    pub public_key: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SignedCall {
    pub id: String,
    pub sent_at: i64,
    pub payload: Secret,
    pub signature: String,
}

impl SignedCall {
    pub fn message(&self, operation: &str) -> Vec<u8> {
        format!(
            "ferry-node-call\n{operation}\n{}\n{}\n{}",
            self.id, self.sent_at, self.payload.0
        )
        .into_bytes()
    }
}
