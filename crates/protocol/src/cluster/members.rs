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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    pub role: MemberRole,
    pub serial: String,
    pub public_key: String,
    pub host_id: Option<String>,
    #[serde(default)]
    pub online: bool,
    /// From this host to the others, as it last found them.
    #[serde(default)]
    pub paths: Vec<Path>,
    #[serde(default)]
    pub health: Health,
}

pub const MAX_CLOCK_OFFSET_MS: u64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filesystem {
    Docker,
    State,
    Database,
    Backup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub available: u64,
    pub total: u64,
}

impl Space {
    pub fn valid(self) -> bool {
        self.total > 0 && self.available <= self.total
    }

    pub fn below(self, percent: u8) -> bool {
        self.valid()
            && u128::from(self.available) * 100 < u128::from(self.total) * u128::from(percent)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub clock_offset_ms: Option<i64>,
    pub disks: std::collections::BTreeMap<Filesystem, Space>,
}

impl Health {
    pub fn clock_skewed(&self) -> bool {
        self.clock_offset_ms
            .is_some_and(|offset| offset.unsigned_abs() > MAX_CLOCK_OFFSET_MS)
    }

    pub fn disk_warning(&self) -> bool {
        self.disks.values().any(|space| space.below(15))
    }

    pub fn disk_blocked(&self) -> bool {
        self.disks.values().any(|space| space.below(10))
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<String>,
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
    ReplacementUnavailable,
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
    pub installation: Option<String>,
}

/// A member reports and waits for news.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Sync {
    pub id: String,
    pub paths: Vec<Path>,
    #[serde(default)]
    pub telemetry: Option<MachineTelemetry>,
    #[serde(default)]
    pub replicas: Option<Vec<super::replica::Status>>,
    #[serde(default)]
    pub failover: Option<serde_json::Value>,
    #[serde(default)]
    pub replica_epoch: Option<u64>,
    #[serde(default)]
    pub upgrade: Option<super::verdict::UpgradeSummary>,
    #[serde(default)]
    pub clock: Option<i64>,
    #[serde(default)]
    pub clock_offset_ms: Option<i64>,
    #[serde(default)]
    pub disks: std::collections::BTreeMap<Filesystem, Space>,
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
    pub generation: String,
    pub action: BackupAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum BackupResult {
    Succeeded,
    Failed,
    PrimaryChanged,
    Recovery { encrypted: Secret },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupCompletion {
    pub id: String,
    pub result: BackupResult,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ClockSample {
    pub server_ms: i64,
    pub reference_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Members {
    pub version: i64,
    pub active: Vec<Member>,
    #[serde(default)]
    pub replicas: ReplicaPlacement,
    /// Removed member IDs and their registered public keys.
    #[serde(default)]
    pub removed: std::collections::BTreeMap<String, String>,
    /// Certificates of removed members.
    #[serde(default)]
    pub denied: Vec<String>,
}

pub const REPLACEMENT_READY: &str = "/replacement-ready";

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReplicaPlacement {
    pub assigned: Vec<String>,
    pub replacing: Option<Replacement>,
}

impl ReplicaPlacement {
    pub fn blocks_removal(&self, id: &str) -> bool {
        self.replacing.as_ref().is_some_and(|replacement| {
            replacement.new == id || self.assigned.iter().any(|assigned| assigned == id)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    pub old: String,
    pub new: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<String>,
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

/// An advertised address configuration, independent of local listener bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Address {
    pub place: Place,
    #[serde(default)]
    pub domain: Option<String>,
}

impl Address {
    pub fn valid(&self) -> bool {
        let place = &self.place;
        let ips: std::collections::BTreeSet<_> =
            place.private.iter().chain(&place.public).collect();
        (1..=16).contains(&ips.len())
            && ips.len() == place.private.len() + place.public.len()
            && ips.iter().all(|ip| {
                let usable = match ip.to_canonical() {
                    IpAddr::V4(ip) => !ip.is_broadcast() && !ip.is_link_local(),
                    IpAddr::V6(ip) => !ip.is_unicast_link_local(),
                };
                usable
                    && ip.to_canonical() == **ip
                    && !ip.is_unspecified()
                    && !ip.is_loopback()
                    && !ip.is_multicast()
            })
            && place.port != 0
            && place.cluster_port != 0
            && place.port != 80
            && place.cluster_port != 80
            && place.port != place.cluster_port
            && self.domain.as_deref().is_none_or(|domain| {
                domain.len() <= 253
                    && domain.contains('.')
                    && domain.parse::<IpAddr>().is_err()
                    && domain.split('.').all(|label| {
                        (1..=63).contains(&label.len())
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
            })
    }
}

impl From<&Member> for Address {
    fn from(member: &Member) -> Self {
        Self {
            place: member.place.clone(),
            domain: member.domain.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddressChange {
    pub old: Address,
    pub new: Address,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddressMap {
    pub cluster_id: String,
    pub members: std::collections::BTreeMap<String, AddressChange>,
}

pub const ADDRESSES: &str = "/addresses";

impl AddressMap {
    pub fn message(&self) -> serde_json::Result<Vec<u8>> {
        let mut message = b"ferry-recover-addresses\n".to_vec();
        serde_json::to_writer(&mut message, self)?;
        Ok(message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveredAddresses {
    pub map: AddressMap,
    pub signature: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum AddressRequest {
    Prepare {
        operation: String,
        serial: String,
        change: AddressChange,
    },
    Publish {
        operation: String,
    },
    Confirm {
        operation: String,
    },
    Recover {
        recovery: RecoveredAddresses,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum AddressReply {
    Prepared { issued: Issued },
    Published,
    Recovered { issued: Issued },
    Confirmed,
    Awaiting { members: Vec<String> },
    Busy { member: String },
    Conflict,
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
