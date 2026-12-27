//! Optional inter-server transport. JetStream stores expiring ownership only;
//! live streams use acknowledged Core NATS messages and are never replayed.
use crate::{
    error::{ApiError, Result},
    snowflake::Id,
    state::{AppState, WakeKind},
};
use async_nats::jetstream::{
    self,
    kv::{Operation, Store},
};
use axum::{
    extract::ws::{Message, WebSocket},
    http::StatusCode,
};
use bytes::Bytes;
use futures::{
    FutureExt, SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument;

const TTL: Duration = Duration::from_secs(30);
/// Host ownership is renewed this often: three chances within one TTL.
pub const RENEW_EVERY: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_FRAME: usize = 256 * 1024;
use ferry_protocol::resources::allows;

pub fn unavailable() -> ApiError {
    ApiError::localized(
        StatusCode::SERVICE_UNAVAILABLE,
        crate::i18n::Message::new("runner.clusterUnavailable"),
    )
}
fn failed(_: impl std::fmt::Display) -> ApiError {
    diagnostic("nats", "coordination", "operation_failed");
    unavailable()
}

/// Intentionally accept only static classifications: transport errors can carry
/// URLs, payloads and bearer session identifiers in their Display/Debug output.
pub(crate) fn diagnostic(transport: &'static str, phase: &'static str, reason: &'static str) {
    tracing::warn!(
        transport,
        phase,
        reason,
        "Runner transport operation failed"
    );
}

fn local_failed(phase: Option<&'static str>, _: axum::Error) -> ApiError {
    if let Some(phase) = phase {
        diagnostic("websocket", phase, "websocket_error");
    }
    ApiError::localized(
        StatusCode::BAD_GATEWAY,
        crate::i18n::Message::new("runner.transportFailed"),
    )
}

fn parse_conversation(payload: &[u8]) -> Option<(i64, WakeKind)> {
    let (kind, digits) = payload.split_last()?;
    let kind = match kind {
        b'e' => WakeKind::Event,
        b's' => WakeKind::State,
        b'o' => WakeKind::Output,
        _ => return None,
    };
    if !(1..=19).contains(&digits.len())
        || digits[0] == b'0'
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    Some((std::str::from_utf8(digits).ok()?.parse().ok()?, kind))
}

// Core NATS only needs to enqueue the hint. Drop it on backpressure rather
// than blocking a turn or accumulating tasks while the broker is down.
fn try_publish_conversation<E>(publish: impl Future<Output = std::result::Result<(), E>>) {
    if !matches!(publish.now_or_never(), Some(Ok(()))) {
        tracing::warn!("NATS conversation wake publish failed");
    }
}

#[derive(Clone)]
pub struct Cluster {
    pub client: async_nats::Client,
    owners: Store,
    sessions: Store,
    pub coordination: Store,
    prefix: String,
    pub node: String,
    db: sea_orm::DatabaseConnection,
    /// When this node last renewed each collected host's ownership.
    renewed: Arc<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>>,
    #[cfg(test)]
    pub(crate) test_terminal: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Owner {
    pub node: String,
    pub fence: String,
    pub workspace: Id,
    #[serde(default)]
    pub info: Option<RunnerInfo>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct WorktreeInfo {
    #[serde(default)]
    pub supports_agent_worktree: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_recycle: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_evidence: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_result_diff: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_search: bool,
    #[serde(default)]
    pub supports_agent: bool,
    #[serde(default)]
    pub installation_id: Option<String>,
    #[serde(default)]
    pub registration: String,
}
impl WorktreeInfo {
    fn unsupported(&self) -> bool {
        !self.supports_agent_worktree
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct RunnerInfo {
    // Keep the original flat contract for capable peers. A forwarded Owner
    // from an earlier node must also omit the entire unnegotiated extension.
    #[serde(flatten, skip_serializing_if = "WorktreeInfo::unsupported")]
    pub worktree: WorktreeInfo,
    #[serde(default)]
    pub supports_process_timezone: bool,
    #[serde(default)]
    pub supports_resource_policy: bool,
    #[serde(default)]
    pub supports_agent_steer: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_native_questions: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_claude_background: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_live_output: bool,
    pub terminal_v1: bool,
    #[serde(default)]
    pub supports_agent_reconnect: bool,
    pub managed: bool,
    #[serde(default)]
    pub installation_scope: Option<String>,
    pub ready: bool,
    pub version: String,
    pub failed_version: Option<String>,
    #[serde(default)]
    pub failed_reason: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct SessionRoute {
    pub host: String,
    pub owner: Owner,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Open {
        host: String,
        fence: String,
        session: String,
        kind: ferry_protocol::SessionKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        installation_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        require_recycle: bool,
        #[serde(default)]
        resource_policy: Option<ferry_protocol::resources::ResourcePolicy>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    Monitor {
        workspace: Id,
        host: Id,
        query: crate::hosts::monitor::MonitorQuery,
    },
    Update {
        workspace: Id,
        actor: Id,
        host: Id,
        body: crate::hosts::runner::UpdateBody,
    },
    Terminal {
        workspace: Id,
        host: Id,
        owner_fence: String,
        operation: crate::hosts::runner::TerminalOperation,
    },
}

#[derive(Serialize, Deserialize)]
struct Reply {
    value: Option<Value>,
    status: u16,
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<crate::i18n::Message>,
}

impl Reply {
    fn into_value(self) -> Result<Value> {
        if let Some(error) = self.error {
            return Err(ApiError(
                StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY),
                error,
                self.message,
            ));
        }
        Ok(self.value.unwrap_or(Value::Null))
    }
}
#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    expires_at: i64,
    #[serde(default)]
    reply_acknowledgements: bool,
    request: T,
}

struct RpcAssembly {
    bytes: Vec<u8>,
    received_at: i64,
    last_progress: tokio::time::Instant,
    limit: Option<u64>,
}

#[derive(Default, Serialize, Deserialize)]
struct Reservations {
    readers: BTreeMap<String, i64>,
    writer: Option<(String, i64)>,
    waiting: Option<(String, i64)>,
}

pub struct Reservation {
    valid: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
    cluster: Arc<Cluster>,
    key: String,
    token: String,
}
impl Reservation {
    pub fn valid(&self) -> bool {
        self.valid.load(Ordering::Acquire)
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.task.abort();
        let cluster = self.cluster.clone();
        let key = self.key.clone();
        let token = self.token.clone();
        tokio::spawn(async move {
            let _ = cluster.edit_reservation(&key, &token, None, false).await;
        });
    }
}

impl Cluster {
    /// CAS the entire small reader/writer set. Expiry never creates permission
    /// to replay an operation, and a queued writer prevents new readers.
    async fn edit_reservation(
        &self,
        key: &str,
        token: &str,
        write: Option<bool>,
        renew: bool,
    ) -> Result<bool> {
        for _ in 0..64 {
            let entry = self
                .coordination
                .entry(key)
                .await
                .map_err(failed)?
                .filter(|entry| entry.operation == Operation::Put);
            let mut locks: Reservations = match &entry {
                Some(entry) => serde_json::from_slice(&entry.value).map_err(failed)?,
                None => Reservations::default(),
            };
            let now = crate::db::now();
            let expires = now + TTL.as_millis() as i64;
            locks.readers.retain(|_, expires| *expires > now);
            if locks
                .writer
                .as_ref()
                .is_some_and(|(_, expiry)| *expiry <= now)
            {
                locks.writer = None;
            }
            if locks
                .waiting
                .as_ref()
                .is_some_and(|(_, expiry)| *expiry <= now)
            {
                locks.waiting = None;
            }
            let acquired = match write {
                None => {
                    locks.readers.remove(token);
                    if locks.writer.as_ref().is_some_and(|(who, _)| who == token) {
                        locks.writer = None;
                    }
                    if locks.waiting.as_ref().is_some_and(|(who, _)| who == token) {
                        locks.waiting = None;
                    }
                    true
                }
                Some(false) => {
                    if locks.readers.contains_key(token) {
                        locks.readers.insert(token.into(), expires);
                        true
                    } else if !renew && locks.writer.is_none() && locks.waiting.is_none() {
                        locks.readers.insert(token.into(), expires);
                        true
                    } else {
                        false
                    }
                }
                Some(true) => {
                    if locks.writer.as_ref().is_some_and(|(who, _)| who == token) {
                        locks.writer = Some((token.into(), expires));
                        true
                    } else if !renew
                        && locks.writer.is_none()
                        && locks.readers.is_empty()
                        && locks.waiting.as_ref().is_none_or(|(who, _)| who == token)
                    {
                        locks.writer = Some((token.into(), expires));
                        locks.waiting = None;
                        true
                    } else {
                        if !renew && locks.waiting.as_ref().is_none_or(|(who, _)| who == token) {
                            locks.waiting = Some((token.into(), expires));
                        }
                        false
                    }
                }
            };
            let bytes = serde_json::to_vec(&locks).map_err(failed)?.into();
            let result = match entry {
                Some(entry) => self
                    .coordination
                    .update(key, bytes, entry.revision)
                    .await
                    .map(|_| ())
                    .map_err(|_| ()),
                None => self
                    .coordination
                    .create(key, bytes)
                    .await
                    .map(|_| ())
                    .map_err(|_| ()),
            };
            if result.is_ok() {
                return Ok(acquired);
            }
            tokio::task::yield_now().await;
        }
        Err(unavailable())
    }

    pub async fn reserve(self: &Arc<Self>, host: &str, write: bool) -> Result<Reservation> {
        let key = format!("reservation.{host}");
        let token = uuid::Uuid::new_v4().simple().to_string();
        // A cancelled waiter expires without holding an execution reservation.
        loop {
            if !write {
                use sea_orm::EntityTrait;
                if let Ok(id) = host.parse::<i64>() {
                    if let Some(host) = crate::entities::hosts::Entity::find_by_id(id)
                        .one(&self.db)
                        .await?
                    {
                        if host
                            .agent_update
                            .as_deref()
                            .and_then(|value| serde_json::from_str::<Value>(value).ok())
                            .is_some_and(|job| {
                                matches!(
                                    job["state"].as_str(),
                                    Some("draining" | "updating" | "unknown")
                                )
                            })
                        {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            continue;
                        }
                    }
                }
            }
            if self
                .edit_reservation(&key, &token, Some(write), false)
                .await?
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let valid = Arc::new(AtomicBool::new(true));
        let task_valid = valid.clone();
        let cluster = self.clone();
        let task_key = key.clone();
        let task_token = token.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if !matches!(
                    cluster
                        .edit_reservation(&task_key, &task_token, Some(write), true)
                        .await,
                    Ok(true)
                ) {
                    diagnostic("nats", "lease_renew", "reservation_lost");
                    task_valid.store(false, Ordering::Release);
                    break;
                }
            }
        });
        Ok(Reservation {
            valid,
            task,
            cluster: self.clone(),
            key,
            token,
        })
    }
}

impl Cluster {
    pub async fn acquire_owner(
        &self,
        s: &AppState,
        host: &str,
        workspace: Id,
        fence: String,
    ) -> Result<(Owner, u64)> {
        let name = format!("runner-owner:{host}");
        if !crate::lock::acquire(
            &s.db,
            &name,
            &fence,
            crate::db::now(),
            TTL.as_millis() as i64,
        )
        .await?
        {
            return Err(unavailable());
        }
        let owner = Owner {
            node: self.node.clone(),
            fence: fence.clone(),
            workspace,
            info: None,
        };
        match self.claim(host, &owner).await {
            Ok(revision) => Ok((owner, revision)),
            Err(error) => {
                let _ = crate::lock::release(&s.db, &name, &fence).await;
                Err(error)
            }
        }
    }

    pub async fn renew_owner(
        &self,
        s: &AppState,
        host: &str,
        owner: &Owner,
        revision: u64,
    ) -> Result<u64> {
        use crate::entities::locks;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
        let now = crate::db::now();
        let renewed = locks::Entity::update_many()
            .col_expr(
                locks::Column::ExpiresAt,
                Expr::value(now + TTL.as_millis() as i64),
            )
            .filter(locks::Column::Name.eq(format!("runner-owner:{host}")))
            .filter(locks::Column::Owner.eq(&owner.fence))
            .filter(locks::Column::ExpiresAt.gt(now))
            .exec(&s.db)
            .await?;
        if renewed.rows_affected != 1 {
            diagnostic("nats", "ownership_renew", "lease_expired_or_owner_changed");
            return Err(unavailable());
        }
        self.renew(host, owner, revision).await
    }
    pub async fn connect(
        url: &str,
        prefix: &str,
        replicas: usize,
        db: sea_orm::DatabaseConnection,
    ) -> anyhow::Result<Arc<Self>> {
        anyhow::ensure!(
            !prefix.is_empty()
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "cluster namespace must contain only letters, numbers or underscores"
        );
        anyhow::ensure!(
            [1, 3, 5].contains(&replicas),
            "NATS replicas must be 1, 3 or 5"
        );
        // async-nats ignores credentials embedded in the URL, so pass them
        // explicitly: user:password, or a lone user as a token.
        let addr: async_nats::ServerAddr = url
            .parse()
            .map_err(|_| anyhow::anyhow!("cluster NATS URL is invalid"))?;
        let decode = |part: &str| {
            percent_encoding::percent_decode_str(part)
                .decode_utf8_lossy()
                .into_owned()
        };
        let options = match (addr.username(), addr.password()) {
            (Some(user), Some(password)) => {
                async_nats::ConnectOptions::with_user_and_password(decode(user), decode(password))
            }
            (Some(token), None) => async_nats::ConnectOptions::with_token(decode(token)),
            _ => async_nats::ConnectOptions::new(),
        };
        // The error kind never contains the URL or its credentials.
        let client = options
            .request_timeout(Some(IO_TIMEOUT))
            .connect(addr)
            .await
            .map_err(|e| anyhow::anyhow!("cannot connect to cluster NATS: {}", e.kind()))?;
        let js = jetstream::new(client.clone());
        let mut stores = Vec::new();
        for suffix in ["owners", "sessions", "coordination"] {
            let bucket = format!("{prefix}_{suffix}");
            let config = jetstream::kv::Config {
                bucket: bucket.clone(),
                history: 1,
                max_age: TTL,
                max_value_size: -1,
                num_replicas: replicas,
                ..Default::default()
            };
            let mut store = match js.create_key_value(config).await {
                Ok(store) => store,
                Err(_) => js.get_key_value(&bucket).await.map_err(|_| {
                    anyhow::anyhow!("cannot create/open cluster KV bucket {bucket}")
                })?,
            };
            let status = store.status().await?;
            if status.info.config.max_message_size == 256 * 1024 {
                // Remove the previous application default from existing buckets.
                // Keep ownership expiry, history and replica settings unchanged.
                let mut config = status.info.config.clone();
                config.max_message_size = -1;
                js.update_stream(config).await?;
                // KV status is cached by async-nats; reopen after the update.
                store = js.get_key_value(&bucket).await?;
            }
            anyhow::ensure!(
                status.max_age() == TTL
                    && status.history() == 1
                    && status.info.config.num_replicas == replicas,
                "cluster KV bucket {bucket} has incompatible expiry/history/replica configuration"
            );
            stores.push(store);
        }
        let cluster = Arc::new(Self {
            client,
            owners: stores.remove(0),
            sessions: stores.remove(0),
            coordination: stores.remove(0),
            prefix: prefix.into(),
            node: uuid::Uuid::new_v4().simple().to_string(),
            db,
            renewed: Default::default(),
            #[cfg(test)]
            test_terminal: false,
        });
        cluster
            .coordination
            .put(
                format!("node.{}", cluster.node),
                Bytes::from_static(b"alive"),
            )
            .await?;
        Ok(cluster)
    }

    pub async fn owner(&self, host: &str) -> Result<Option<Owner>> {
        self.owners
            .get(host)
            .await
            .map_err(failed)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(failed))
            .transpose()
    }

    pub async fn collector_owner(
        &self,
        s: &AppState,
        host: &crate::entities::hosts::Model,
    ) -> Result<Option<Owner>> {
        let id = host.id.to_string();
        if host.connection == "runner" {
            return Ok(self
                .owner(&id)
                .await?
                .filter(|owner| owner.node == self.node));
        }
        let entry = self
            .owners
            .entry(&id)
            .await
            .map_err(failed)?
            .filter(|entry| entry.operation == Operation::Put);
        if let Some(entry) = entry {
            let owner: Owner = serde_json::from_slice(&entry.value).map_err(failed)?;
            if owner.node != self.node {
                return Ok(None);
            }
            // Collection ticks faster than ownership needs renewing.
            let due = self
                .renewed
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&id)
                .is_none_or(|at| at.elapsed() >= RENEW_EVERY);
            if due {
                self.renew_owner(s, &id, &owner, entry.revision).await?;
                self.renewed
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(id, std::time::Instant::now());
            }
            return Ok(Some(owner));
        }
        match self
            .acquire_owner(s, &id, host.workspace_id.into(), self.node.clone())
            .await
        {
            Ok((owner, _)) => Ok(Some(owner)),
            Err(_) => Ok(None),
        }
    }

    /// Subject on which the scheduling node hands tasks to `worker`.
    pub fn scheduler_subject(&self, worker: i64) -> String {
        format!("{}.scheduler.{worker}", self.prefix)
    }

    pub async fn claim(&self, host: &str, owner: &Owner) -> Result<u64> {
        self.owners
            .create(host, serde_json::to_vec(owner).map_err(failed)?.into())
            .await
            .map_err(failed)
    }

    pub async fn renew(&self, host: &str, owner: &Owner, revision: u64) -> Result<u64> {
        self.owners
            .update(
                host,
                serde_json::to_vec(owner).map_err(failed)?.into(),
                revision,
            )
            .await
            .map_err(failed)
    }

    pub async fn release(&self, host: &str, revision: u64) {
        let _ = self
            .owners
            .delete_expect_revision(host, Some(revision))
            .await;
    }

    pub async fn rpc<T: DeserializeOwned>(&self, node: &str, request: &Request) -> Result<T> {
        let limit = crate::accounts::resource_policy::load(&self.db)
            .await?
            .cluster_message_bytes;
        if self.client.connection_state() != async_nats::connection::State::Connected {
            diagnostic("nats", "rpc", "broker_disconnected");
            return Err(unavailable());
        }
        let inbox = self.client.new_inbox();
        let mut responses = self.client.subscribe(inbox.clone()).await.map_err(failed)?;
        self.client.flush().await.map_err(failed)?;
        let bytes = serde_json::to_vec(&Envelope {
            expires_at: crate::db::now() + IO_TIMEOUT.as_millis() as i64,
            reply_acknowledgements: true,
            request,
        })
        .map_err(failed)?;
        if !allows(limit, bytes.len()) {
            return Err(unavailable());
        }
        let subject = format!("{}.rpc.{node}", self.prefix);
        if bytes.len() <= MAX_FRAME {
            // Retain the JSON request shape understood by older cluster peers.
            self.client
                .publish_with_reply(subject, inbox, bytes.into())
                .await
                .map_err(failed)?;
        } else {
            let count = bytes.chunks(MAX_FRAME).len();
            for (index, chunk) in bytes.chunks(MAX_FRAME).enumerate() {
                self.client
                    .publish_with_reply(
                        subject.clone(),
                        inbox.clone(),
                        packet(chunk, index + 1 == count),
                    )
                    .await
                    .map_err(failed)?;
                if index + 1 != count {
                    // One request fragment in flight: broker queues are a working
                    // window, not storage proportional to the request size.
                    let ack = tokio::time::timeout(IO_TIMEOUT, responses.next())
                        .await
                        .map_err(failed)?
                        .ok_or_else(unavailable)?;
                    if ack.payload.as_ref() != [5] {
                        return Err(unavailable());
                    }
                }
            }
        }
        let mut bytes = Vec::new();
        loop {
            // This is an idle deadline. Every response fragment or server pulse
            // demonstrates progress, regardless of total operation duration.
            let response = tokio::time::timeout(IO_TIMEOUT, responses.next())
                .await
                .map_err(|_| {
                    diagnostic("nats", "rpc", "response_timeout");
                    unavailable()
                })?
                .ok_or_else(unavailable)?;
            if response
                .status
                .is_some_and(|status| status.is_server_error())
            {
                return Err(unavailable());
            }
            if response.payload.as_ref() == [5] {
                if let Some(ack) = response.reply {
                    self.client
                        .publish(ack, Bytes::from_static(&[4]))
                        .await
                        .map_err(failed)?;
                }
                continue;
            }
            let complete = append_packet(&mut bytes, &response.payload, limit)?;
            if let Some(ack) = response.reply {
                self.client
                    .publish(ack, Bytes::from_static(&[4]))
                    .await
                    .map_err(failed)?;
            }
            if complete {
                break;
            }
        }
        let reply: Reply = serde_json::from_slice(&bytes).map_err(failed)?;
        serde_json::from_value(reply.into_value()?).map_err(failed)
    }

    async fn publish_rpc_reply(
        &self,
        subject: async_nats::Subject,
        answer: Result<Value>,
        limit: Option<u64>,
        acknowledged: bool,
    ) -> Result<()> {
        let reply_body = match answer {
            Ok(value) => Reply {
                value: Some(value),
                status: 200,
                error: None,
                message: None,
            },
            Err(error) => Reply {
                value: None,
                status: error.0.as_u16(),
                error: Some(error.1),
                message: error.2,
            },
        };
        let mut bytes = serde_json::to_vec(&reply_body).map_err(failed)?;
        if !allows(limit, bytes.len()) {
            let error = ApiError::localized(
                StatusCode::BAD_GATEWAY,
                crate::i18n::Message::new("runner.clusterResponse"),
            );
            bytes = serde_json::to_vec(&Reply {
                value: None,
                status: 502,
                error: Some(error.1),
                message: error.2,
            })
            .map_err(failed)?;
            if !allows(limit, bytes.len()) {
                return Err(unavailable());
            }
        }
        if !acknowledged && bytes.len() > MAX_FRAME {
            let error = ApiError::localized(
                StatusCode::CONFLICT,
                crate::i18n::Message::new("runner.clusterPolicyUpgrade"),
            );
            bytes = serde_json::to_vec(&Reply {
                value: None,
                status: 409,
                error: Some(error.1),
                message: error.2,
            })
            .map_err(failed)?;
            if !allows(limit, bytes.len()) {
                return Err(unavailable());
            }
        }
        if !acknowledged {
            return self
                .client
                .publish(subject, packet(&bytes, true))
                .await
                .map_err(failed);
        }
        let count = bytes.chunks(MAX_FRAME).len();
        let inbox = self.client.new_inbox();
        let mut acknowledgements = self.client.subscribe(inbox.clone()).await.map_err(failed)?;
        self.client.flush().await.map_err(failed)?;
        for (index, chunk) in bytes.chunks(MAX_FRAME).enumerate() {
            self.client
                .publish_with_reply(
                    subject.clone(),
                    inbox.clone(),
                    packet(chunk, index + 1 == count),
                )
                .await
                .map_err(failed)?;
            let ack = tokio::time::timeout(IO_TIMEOUT, acknowledgements.next())
                .await
                .map_err(failed)?
                .ok_or_else(unavailable)?;
            if ack.payload.as_ref() != [4] {
                return Err(unavailable());
            }
        }
        Ok(())
    }

    fn conversation_subject(&self) -> String {
        format!("{}.conversation.changed", self.prefix)
    }

    pub(crate) fn publish_conversation(&self, id: i64, kind: WakeKind) {
        if self.client.connection_state() != async_nats::connection::State::Connected {
            // The connection itself is reported once; this runs for every output.
            tracing::debug!("NATS conversation wake broker disconnected");
            return;
        }
        let suffix = match kind {
            WakeKind::Event => 'e',
            WakeKind::State => 's',
            WakeKind::Output => 'o',
        };
        try_publish_conversation(
            self.client
                .publish(self.conversation_subject(), format!("{id}{suffix}").into()),
        );
    }

    pub async fn serve_conversations(
        self: Arc<Self>,
        s: AppState,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        tokio::select! {
            _ = stop.changed() => {}
            _ = async {
                let Ok(mut changes) = self.client.subscribe(self.conversation_subject()).await else {
                    tracing::warn!("NATS conversation wake subscription failed");
                    return;
                };
                while let Some(message) = changes.next().await {
                    if let Some((id, kind)) = parse_conversation(&message.payload) {
                        s.wake_conversation_local(id, kind);
                    }
                }
                tracing::warn!("NATS conversation wake subscription closed");
            } => {}
        }
    }

    pub async fn serve(
        self: Arc<Self>,
        s: AppState,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        let mut requests = self
            .client
            .subscribe(format!("{}.rpc.{}", self.prefix, self.node))
            .await
            .map_err(failed)?;
        self.client.flush().await.map_err(failed)?;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
        let mut fragments: BTreeMap<String, RpcAssembly> = BTreeMap::new();
        loop {
            tokio::select! {
                _ = stop.changed() => break,
                _ = heartbeat.tick() => {
                    fragments.retain(|_, assembly| assembly.last_progress.elapsed() < IO_TIMEOUT);
                    if self.coordination.put(format!("node.{}", self.node), Bytes::from_static(b"alive")).await.is_err() {
                        tracing::warn!("NATS cluster heartbeat unavailable");
                    }
                },
                message = requests.next() => {
                    let Some(message) = message else { break; };
                    let Some(reply) = message.reply else { continue; };
                    let key = reply.to_string();
                    let (payload, received_at, limit) = if matches!(message.payload.first(), Some(6 | 7)) {
                        if !fragments.contains_key(&key) {
                            let policy = crate::accounts::resource_policy::load(&s.db).await?;
                            fragments.insert(key.clone(), RpcAssembly { bytes: Vec::new(), received_at: crate::db::now(), last_progress: tokio::time::Instant::now(), limit: policy.cluster_message_bytes });
                        }
                        let assembly = fragments.get_mut(&key).unwrap();
                        if assembly.last_progress.elapsed() >= IO_TIMEOUT {
                            fragments.remove(&key); continue;
                        }
                        match append_packet(&mut assembly.bytes, &message.payload, assembly.limit) {
                            Ok(false) => {
                                assembly.last_progress = tokio::time::Instant::now();
                                self.client.publish(reply, Bytes::from_static(&[5])).await.map_err(failed)?;
                                continue;
                            }
                            Ok(true) => {
                                let assembly = fragments.remove(&key).unwrap();
                                (assembly.bytes, assembly.received_at, assembly.limit)
                            }
                            Err(_) => { fragments.remove(&key); continue; }
                        }
                    } else {
                        let policy = crate::accounts::resource_policy::load(&s.db).await?;
                        if !allows(policy.cluster_message_bytes, message.payload.len()) { continue; }
                        (message.payload.to_vec(), crate::db::now(), policy.cluster_message_bytes)
                    };
                    let this = self.clone(); let s = s.clone();
                    tokio::spawn(async move {
                        let decoded = serde_json::from_slice::<Envelope<Request>>(&payload);
                        let acknowledged = decoded.as_ref().is_ok_and(|envelope| envelope.reply_acknowledgements);
                        let operation = async {
                            match decoded {
                                // A long, progressing transfer was admitted at its first
                                // fragment, so it does not expire during reassembly.
                                Ok(envelope) if envelope.expires_at >= received_at => this.dispatch(&s, envelope.request).await,
                                Ok(_) => Err(unavailable()),
                                Err(_) => Err(ApiError::localized(StatusCode::BAD_REQUEST, crate::i18n::Message::new("runner.clusterRequest"))),
                            }
                        };
                        tokio::pin!(operation);
                        let mut pulse = tokio::time::interval(Duration::from_secs(5));
                        pulse.tick().await;
                        let answer = loop {
                            tokio::select! {
                                answer = &mut operation => break answer,
                                _ = pulse.tick(), if acknowledged => {
                                    match this.client.request(reply.clone(), Bytes::from_static(&[5])).await {
                                        Ok(ack) if ack.payload.as_ref() == [4] => {},
                                        _ => return,
                                    }
                                }
                            }
                        };
                        let _ = this.publish_rpc_reply(reply, answer, limit, acknowledged).await;
                    });
                }
            }
        }
        Ok(())
    }

    pub async fn node_alive(&self, node: &str) -> Result<bool> {
        Ok(self
            .coordination
            .get(format!("node.{node}"))
            .await
            .map_err(failed)?
            .is_some())
    }

    async fn dispatch(&self, s: &AppState, request: Request) -> Result<Value> {
        match request {
            Request::Terminal {
                workspace,
                host,
                owner_fence,
                operation,
            } => {
                if !terminal_enabled(s)
                    || !servers_advertise_terminal(s).await?
                    || !self.owner(&host.to_string()).await?.is_some_and(|owner| {
                        owner.node == self.node
                            && owner.workspace == workspace
                            && owner.fence == owner_fence
                    })
                {
                    return Err(unavailable());
                }
                crate::hosts::runner::terminal_operation(
                    s,
                    workspace,
                    host,
                    Some(&owner_fence),
                    operation,
                )
                .await
            }
            Request::Open {
                host,
                fence,
                session,
                kind,
                installation_id,
                require_recycle,
                resource_policy,
                timezone,
            } => {
                let owner = self.owner(&host).await?.ok_or_else(unavailable)?;
                if owner.node != self.node || owner.fence != fence {
                    diagnostic("nats", "open", "ownership_changed");
                    return Err(unavailable());
                }
                crate::hosts::runner::cluster_open(
                    &host,
                    &session,
                    kind,
                    resource_policy,
                    timezone.as_deref(),
                    installation_id.as_deref(),
                    Some(&fence),
                    require_recycle,
                )
                .await?;
                Ok(Value::Null)
            }
            Request::Monitor {
                workspace,
                host,
                query,
            } => {
                query.validate()?;
                if !self
                    .owner(&host.to_string())
                    .await?
                    .is_some_and(|owner| owner.node == self.node && owner.workspace == workspace)
                {
                    return Err(unavailable());
                }
                use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
                crate::entities::hosts::Entity::find_by_id(i64::from(host))
                    .filter(crate::entities::hosts::Column::WorkspaceId.eq(workspace))
                    .one(&s.db)
                    .await?
                    .ok_or_else(ApiError::missing)?;
                Ok(s.host_monitor
                    .snapshot(workspace, host, &query, crate::db::now()))
            }
            Request::Update {
                workspace,
                actor,
                host,
                body,
            } => {
                let scope =
                    crate::accounts::workspace::Scope::for_actor(s, workspace, actor).await?;
                let (_, crate::error::Json(value)) = crate::hosts::runner::start_update(
                    axum::extract::State(s.clone()),
                    scope,
                    crate::error::Path((workspace.to_string(), host)),
                    crate::error::Json(body),
                )
                .await?;
                Ok(value)
            }
        }
    }

    pub async fn new_session(&self, session: &str, route: &SessionRoute) -> Result<()> {
        self.sessions
            .create(session, serde_json::to_vec(route).map_err(failed)?.into())
            .await
            .map_err(failed)?;
        Ok(())
    }

    pub async fn wait_session(&self, session: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if self
                .client
                .request(
                    format!("{}.stream.{session}.1", self.prefix),
                    Bytes::from_static(&[5]),
                )
                .await
                .is_ok()
            {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                diagnostic("nats", "wait", "session_not_ready");
                return Err(unavailable());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn claim_session(&self, session: &str, host: &str) -> Result<SessionRoute> {
        let entry = self
            .sessions
            .entry(session)
            .await
            .map_err(failed)?
            .filter(|entry| entry.operation == Operation::Put)
            .ok_or_else(unavailable)?;
        let route: SessionRoute = serde_json::from_slice(&entry.value).map_err(failed)?;
        if route.host != host {
            return Err(unavailable());
        }
        let owner = self.owner(host).await?.ok_or_else(unavailable)?;
        if owner.fence != route.owner.fence || owner.node != route.owner.node {
            diagnostic("nats", "claim", "ownership_changed");
            return Err(unavailable());
        }
        self.sessions
            .delete_expect_revision(session, Some(entry.revision))
            .await
            .map_err(failed)?;
        Ok(route)
    }

    pub async fn revoke(&self, s: &AppState, host: &str, owner: Option<&Owner>) -> Result<()> {
        // Broadcast only closes sessions. Ownership is released by its fenced owner.
        let Some(owner) = owner else {
            return Ok(());
        };
        self.client
            .publish(
                format!("{}.revoke.{host}", self.prefix),
                Bytes::copy_from_slice(owner.fence.as_bytes()),
            )
            .await
            .map_err(failed)?;
        self.client.flush().await.map_err(failed)?;
        for _ in 0..16 {
            let entry = self
                .owners
                .entry(host)
                .await
                .map_err(failed)?
                .filter(|entry| entry.operation == Operation::Put);
            let Some(entry) = entry else {
                break;
            };
            let current: Owner = serde_json::from_slice(&entry.value).map_err(failed)?;
            if current.fence != owner.fence {
                break;
            }
            if self
                .owners
                .delete_expect_revision(host, Some(entry.revision))
                .await
                .is_ok()
            {
                break;
            }
        }
        crate::lock::release(&s.db, &format!("runner-owner:{host}"), &owner.fence).await?;
        Ok(())
    }

    pub async fn subscribe_revoke(&self, host: &str) -> Result<async_nats::Subscriber> {
        self.client
            .subscribe(format!("{}.revoke.{host}", self.prefix))
            .await
            .map_err(failed)
    }

    async fn acknowledged_packet(
        &self,
        subject: &str,
        payload: Bytes,
        stopped: &mut tokio::sync::watch::Receiver<bool>,
        closing: bool,
    ) -> Result<async_nats::Message> {
        let waiting = self.client.send_request(
            subject.to_owned(),
            async_nats::Request::new().payload(payload).timeout(None),
        );
        tokio::pin!(waiting);
        let mut pulse = tokio::time::interval(Duration::from_secs(5));
        pulse.tick().await;
        loop {
            tokio::select! {
                _ = stopped.changed() => return Err(unavailable()),
                answer = &mut waiting => return answer.map_err(|error| {
                    if !closing {
                        tracing::warn!(transport = "nats", phase = "stream_send", error_kind = %error.kind(), "Runner transport request failed");
                        diagnostic("nats", "stream_send", "request_failed");
                    }
                    unavailable()
                }),
                _ = pulse.tick() => {
                    // A consumer may hold the final data acknowledgement indefinitely.
                    // Independent probes detect actual transport loss during that wait.
                    let heartbeat = tokio::select! {
                        _ = stopped.changed() => return Err(unavailable()),
                        answer = self.client.request(subject.to_owned(), Bytes::from_static(&[5])) => answer.map_err(|_| {
                            if !closing { diagnostic("nats", "stream_heartbeat", "request_failed"); }
                            unavailable()
                        })?,
                    };
                    if heartbeat.payload.as_ref() != b"ok" { return Err(unavailable()); }
                }
            }
        }
    }

    /// Each direction has at most two queued frames plus one acknowledged frame.
    /// Losing a peer closes the stream; request timeouts are never retried.
    pub async fn socket(
        self: &Arc<Self>,
        session: &str,
        side: bool,
        route: &SessionRoute,
    ) -> Result<Socket> {
        let limit = crate::accounts::resource_policy::load(&self.db)
            .await?
            .cluster_message_bytes;
        let incoming = format!("{}.stream.{session}.{}", self.prefix, u8::from(side));
        let outgoing = format!("{}.stream.{session}.{}", self.prefix, u8::from(!side));
        let mut subscriber = self.client.subscribe(incoming).await.map_err(failed)?;
        let mut revoked = self.subscribe_revoke(&route.host).await?;
        self.client.flush().await.map_err(failed)?;
        let (send, mut outgoing_rx) = mpsc::channel::<SocketSend>(2);
        let (incoming_tx, receive) = mpsc::channel(2);
        let (stop, mut stopped) = tokio::sync::watch::channel(false);
        let active = Arc::new(AtomicBool::new(false));
        let writer_active = active.clone();
        let lease = Arc::new(std::sync::Mutex::new(
            None::<crate::hosts::runner::reservations::Lease>,
        ));
        let writer_lease = lease.clone();
        let this = self.clone();
        let host = route.host.clone();
        let fence = route.owner.fence.clone();
        let writer_error = incoming_tx.clone();
        let diagnostic_span =
            tracing::info_span!("runner_stream", host_id = %route.host, node_id = %self.node);
        let writer = tokio::spawn(async move {
            let mut pulse = tokio::time::interval(Duration::from_secs(5));
            pulse.tick().await;
            loop {
                let (bytes, ack) = tokio::select! {
                    _ = stopped.changed() => break,
                    value = outgoing_rx.recv() => match value {
                        Some(SocketSend { message, ack, deadline }) => {
                            let bytes = match encode(message, limit) {
                                Ok(bytes) => bytes,
                                Err(error) => { let _ = ack.send(Err(error)); break; }
                            };
                            if deadline.is_some_and(|at| tokio::time::Instant::now() >= at) {
                                let _ = ack.send(Ok(()));
                                continue;
                            }
                            (bytes, Some(ack))
                        },
                        None => break,
                    },
                    _ = pulse.tick() => {
                        if !writer_active.load(Ordering::Acquire) {continue;}
                        if writer_lease.lock().unwrap_or_else(|error|error.into_inner()).as_ref().is_some_and(|lease|!lease.valid()) {
                            diagnostic("nats", "stream_heartbeat", "lease_invalid");
                            break;
                        }
                        match this.owner(&host).await {
                            Ok(Some(owner)) if owner.fence == fence => {},
                            Ok(_) => {diagnostic("nats", "stream_heartbeat", "ownership_changed"); break;},
                            Err(_) => {diagnostic("nats", "stream_heartbeat", "ownership_lookup_failed"); break;},
                        }
                        (Bytes::from_static(&[5]), None)
                    }
                };
                let closing = bytes.first() == Some(&2);
                let result = async {
                    if this.client.connection_state() != async_nats::connection::State::Connected {
                        if !closing { diagnostic("nats", "stream_send", "broker_disconnected"); }
                        return Err(unavailable());
                    }
                    if bytes.as_ref() == [5] {
                        this.client
                            .request(outgoing.clone(), bytes)
                            .await
                            .map_err(|error| {
                                tracing::warn!(transport = "nats", phase = "stream_heartbeat", error_kind = %error.kind(), "Runner transport request failed");
                                diagnostic("nats", "stream_heartbeat", "request_failed");
                                unavailable()
                            })?;
                        return Ok(());
                    }
                    let chunks = bytes.chunks(MAX_FRAME);
                    let count = chunks.len();
                    for (index, chunk) in chunks.enumerate() {
                        let reply = this.acknowledged_packet(&outgoing, packet(chunk, index + 1 == count), &mut stopped, closing).await?;
                        if reply.payload.as_ref() != b"ok" {
                            if !closing { diagnostic("nats", "stream_send", "invalid_acknowledgement"); }
                            return Err(unavailable());
                        }
                    }
                    Ok(())
                }
                .await;
                let broken = result.is_err();
                if !broken {
                    writer_active.store(true, Ordering::Release);
                }
                if let Some(ack) = ack {
                    let _ = ack.send(result);
                }
                if broken {
                    break;
                }
            }
            let _ = writer_error.send(Err(unavailable())).await;
        }.instrument(diagnostic_span.clone()));
        let this = self.clone();
        let mut stopped = stop.subscribe();
        let revoked_fence = route.owner.fence.clone();
        let reader = tokio::spawn(async move {
            let mut assembled = Vec::new();
            let mut pending: Option<(Result<Message>, Option<async_nats::Subject>)> = None;
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    notice = revoked.next() => {
                        if notice.is_none_or(|notice| notice.payload.as_ref() == revoked_fence.as_bytes()) {
                            diagnostic("nats", "stream_recv", "revocation_or_subscription_closed"); break;
                        }
                    },
                    permit = incoming_tx.reserve(), if pending.is_some() => {
                        let Ok(permit) = permit else { break; };
                        let (frame, reply) = pending.take().unwrap();
                        permit.send(frame);
                        if let Some(reply) = reply {
                            if this.client.publish(reply, Bytes::from_static(b"ok")).await.is_err() { break; }
                        }
                    },
                    message = subscriber.next() => {
                        let Some(message) = message else {
                            diagnostic("nats", "stream_recv", "subscription_closed"); break;
                        };
                        active.store(true, Ordering::Release);
                        if message.payload.as_ref() == [5] {
                            if let Some(reply) = message.reply {
                                if this.client.publish(reply, Bytes::from_static(b"ok")).await.is_err() { break; }
                            }
                            continue;
                        }
                        // A sender has one unacknowledged data fragment. Probes can
                        // pass a blocked consumer, but another data frame cannot.
                        if pending.is_some() { break; }
                        match append_packet(&mut assembled, &message.payload, limit) {
                            Ok(true) => {
                                let frame = decode(&assembled, limit);
                                assembled.clear();
                                pending = Some((frame, message.reply));
                            }
                            Ok(false) => {
                                if let Some(reply) = message.reply {
                                    if this.client.publish(reply, Bytes::from_static(b"ok")).await.is_err() { break; }
                                }
                            }
                            Err(_) => {
                                diagnostic("nats", "stream_recv", "invalid_or_expired_packet"); break;
                            }
                        }
                    }
                }
            }
            let _ = incoming_tx.send(Err(unavailable())).await;
        }.instrument(diagnostic_span));
        Ok(Socket::Forwarded(Forwarded {
            send,
            receive,
            _stop: stop,
            lease,
            tasks: vec![writer, reader],
        }))
    }
}

/// Every fresh worker record must affirm support, including our own.
pub(crate) async fn servers_advertise_terminal(s: &AppState) -> Result<bool> {
    use crate::entities::worker_ids;
    use sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::{Expr, ExprTrait},
    };
    let freshness = crate::db::now_expr(s.db.get_database_backend())
        .sub(crate::snowflake::TTL.as_millis() as i64);
    let live = worker_ids::Entity::find()
        .filter(Expr::col(worker_ids::Column::HeartbeatAt).gt(freshness))
        .all(&s.db)
        .await?;
    Ok(live
        .iter()
        .any(|worker| worker.instance_id == s.instance_id)
        && live.iter().all(|worker| {
            worker
                .info
                .as_deref()
                .and_then(|info| serde_json::from_str::<Value>(info).ok())
                .is_some_and(|info| info["terminal_v1"].as_bool() == Some(true))
        }))
}

pub(crate) async fn target_advertises_terminal(
    s: &AppState,
    workspace: Id,
    host: Id,
) -> Result<bool> {
    use crate::entities::hosts;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    if !servers_advertise_terminal(s).await? {
        return Ok(false);
    }
    let Some(cluster) = &s.cluster else {
        return crate::hosts::runner::local_target(s, workspace, host).await;
    };
    let Some(owner) = cluster.owner(&host.to_string()).await? else {
        return Ok(false);
    };
    let Some(info) = owner.info.as_ref() else {
        return Ok(false);
    };
    if owner.workspace != workspace
        || !info.terminal_v1
        || !info.ready
        || info
            .worktree
            .installation_id
            .as_deref()
            .is_none_or(str::is_empty)
        || info.worktree.registration.is_empty()
        || !cluster.node_alive(&owner.node).await?
    {
        return Ok(false);
    }
    Ok(hosts::Entity::find_by_id(i64::from(host))
        .filter(hosts::Column::WorkspaceId.eq(workspace))
        .filter(hosts::Column::RunnerKeyHash.eq(&info.worktree.registration))
        .filter(hosts::Column::Connection.eq("runner"))
        .filter(fence_condition(&host.to_string(), &owner.fence))
        .one(&s.db)
        .await?
        .is_some())
}

pub(crate) async fn terminal_operation(
    s: &AppState,
    workspace: Id,
    host: Id,
    operation: crate::hosts::runner::TerminalOperation,
) -> Result<Value> {
    if !terminal_enabled(s) || !target_advertises_terminal(s, workspace, host).await? {
        return Err(unavailable());
    }
    let Some(cluster) = &s.cluster else {
        return crate::hosts::runner::terminal_operation(s, workspace, host, None, operation).await;
    };
    let owner = cluster
        .owner(&host.to_string())
        .await?
        .ok_or_else(unavailable)?;
    if owner.workspace != workspace || !owner.info.as_ref().is_some_and(|info| info.terminal_v1) {
        return Err(unavailable());
    }
    cluster
        .rpc(
            &owner.node,
            &Request::Terminal {
                workspace,
                host,
                owner_fence: owner.fence,
                operation,
            },
        )
        .await
}

pub(crate) fn terminal_enabled(_s: &AppState) -> bool {
    #[cfg(test)]
    if _s
        .cluster
        .as_ref()
        .is_some_and(|cluster| cluster.test_terminal)
    {
        return true;
    }
    crate::terminal_conversations::TERMINAL_V1
}

/// Hold the current Runner ownership row through a terminal transaction.
pub(crate) async fn lock_runner_owner(
    tx: &sea_orm::DatabaseTransaction,
    host: Id,
    owner: &str,
) -> Result<()> {
    use crate::entities::locks;
    use sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect,
        sea_query::{Expr, ExprTrait},
    };
    // The caller has already written the workspace lock (also on SQLite).
    // Hold the ownership row against release or takeover through commit.
    let lease = locks::Entity::find_by_id(format!("runner-owner:{host}"))
        .filter(locks::Column::Owner.eq(owner))
        .filter(
            Expr::col(locks::Column::ExpiresAt).gt(crate::db::now_expr(tx.get_database_backend())),
        )
        .lock_exclusive()
        .one(tx)
        .await?;
    if owner.is_empty() || lease.is_none() {
        return Err(unavailable());
    }
    Ok(())
}

/// Put the ownership check in the same SQL statement as a status write. An old
/// server can never mark a newly owned connection offline after checking a lease.
pub fn fence_condition(host: &str, fence: &str) -> sea_orm::sea_query::SimpleExpr {
    use crate::entities::locks;
    use sea_orm::{
        ColumnTrait,
        sea_query::{Expr, Query},
    };
    Expr::exists(
        Query::select()
            .expr(Expr::val(1))
            .from(locks::Entity)
            .and_where(locks::Column::Name.eq(format!("runner-owner:{host}")))
            .and_where(locks::Column::Owner.eq(fence))
            .and_where(locks::Column::ExpiresAt.gt(crate::db::now()))
            .to_owned(),
    )
}

pub enum Socket {
    Local(WebSocket),
    Forwarded(Forwarded),
}
struct SocketSend {
    message: Message,
    ack: oneshot::Sender<Result<()>>,
    deadline: Option<tokio::time::Instant>,
}

pub struct Forwarded {
    send: mpsc::Sender<SocketSend>,
    receive: mpsc::Receiver<Result<Message>>,
    _stop: tokio::sync::watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    lease: Arc<std::sync::Mutex<Option<crate::hosts::runner::reservations::Lease>>>,
}
impl Drop for Forwarded {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
impl From<WebSocket> for Socket {
    fn from(value: WebSocket) -> Self {
        Self::Local(value)
    }
}
impl Socket {
    pub(crate) fn hold(&mut self, lease: crate::hosts::runner::reservations::Lease) {
        if let Self::Forwarded(socket) = self {
            *socket
                .lease
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(lease);
        }
    }
    pub(crate) fn split(&mut self) -> (SocketWriter<'_>, SocketReader<'_>) {
        match self {
            Self::Local(socket) => {
                let (send, receive) = socket.split();
                (
                    SocketWriter(WriteHalf::Local(send)),
                    SocketReader::Local(receive),
                )
            }
            Self::Forwarded(socket) => (
                SocketWriter(WriteHalf::Forwarded(&socket.send)),
                SocketReader::Forwarded(&mut socket.receive),
            ),
        }
    }
    pub async fn send(&mut self, message: Message) -> Result<()> {
        match self {
            Self::Local(socket) => {
                // The peer may already have closed after returning its result.
                let phase = (!matches!(message, Message::Close(_))).then_some("stream_send");
                socket
                    .send(message)
                    .await
                    .map_err(|error| local_failed(phase, error))
            }
            Self::Forwarded(socket) => forward_send(&socket.send, message, None).await,
        }
    }
    pub async fn recv(&mut self) -> Option<Result<Message>> {
        match self {
            Self::Local(socket) => socket
                .recv()
                .await
                .map(|value| value.map_err(|error| local_failed(Some("stream_recv"), error))),
            Self::Forwarded(socket) => socket.receive.recv().await,
        }
    }
}

pub(crate) struct SocketWriter<'a>(WriteHalf<'a>);

enum WriteHalf<'a> {
    Local(SplitSink<&'a mut WebSocket, Message>),
    Forwarded(&'a mpsc::Sender<SocketSend>),
}

pub(crate) enum SocketReader<'a> {
    Local(SplitStream<&'a mut WebSocket>),
    Forwarded(&'a mut mpsc::Receiver<Result<Message>>),
}

impl SocketWriter<'_> {
    pub(crate) async fn send(
        &mut self,
        message: Message,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<()> {
        match &mut self.0 {
            WriteHalf::Local(socket) => socket
                .send(message)
                .await
                .map_err(|error| local_failed(Some("stream_send"), error)),
            WriteHalf::Forwarded(socket) => forward_send(socket, message, deadline).await,
        }
    }
}

impl SocketReader<'_> {
    pub(crate) async fn recv(&mut self) -> Option<Result<Message>> {
        match self {
            Self::Local(socket) => socket
                .next()
                .await
                .map(|value| value.map_err(|error| local_failed(Some("stream_recv"), error))),
            Self::Forwarded(socket) => socket.recv().await,
        }
    }
}

async fn forward_send(
    send: &mpsc::Sender<SocketSend>,
    message: Message,
    deadline: Option<tokio::time::Instant>,
) -> Result<()> {
    let closing = matches!(message, Message::Close(_));
    let (tx, rx) = oneshot::channel();
    send.send(SocketSend {
        message,
        ack: tx,
        deadline,
    })
    .await
    .map_err(|_| {
        if !closing {
            diagnostic("nats", "stream_send", "writer_closed");
        }
        unavailable()
    })?;
    rx.await.map_err(|_| {
        if !closing {
            diagnostic("nats", "stream_send", "writer_acknowledgement_dropped");
        }
        unavailable()
    })?
}
pub async fn bridge(mut left: Socket, mut right: Socket) {
    loop {
        tokio::select! {
            message = left.recv() => match message { Some(Ok(message)) => {let close=matches!(message,Message::Close(_)); if right.send(message).await.is_err() || close {break;}}, _=>break },
            message = right.recv() => match message { Some(Ok(message)) => {let close=matches!(message,Message::Close(_)); if left.send(message).await.is_err() || close {break;}}, _=>break },
        }
    }
    let _ = left.send(Message::Close(None)).await;
    let _ = right.send(Message::Close(None)).await;
}

fn encode(message: Message, limit: Option<u64>) -> Result<Bytes> {
    let (tag, data): (u8, Bytes) = match message {
        Message::Text(value) => (0, Bytes::copy_from_slice(value.as_bytes())),
        Message::Binary(value) => (1, value),
        Message::Close(_) => (2, Bytes::new()),
        Message::Ping(value) => (3, value),
        Message::Pong(value) => (4, value),
    };
    if !allows(limit, data.len().saturating_add(1)) {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("runner.clusterFrame"),
        ));
    }
    let mut output = Vec::with_capacity(data.len() + 1);
    output.push(tag);
    output.extend_from_slice(&data);
    Ok(output.into())
}
fn decode(bytes: &[u8], limit: Option<u64>) -> Result<Message> {
    if !allows(limit, bytes.len()) {
        return Err(unavailable());
    }
    let (&tag, data) = bytes.split_first().ok_or_else(unavailable)?;
    Ok(match tag {
        0 => Message::Text(std::str::from_utf8(data).map_err(failed)?.to_owned().into()),
        1 => Message::Binary(Bytes::copy_from_slice(data)),
        2 => Message::Close(None),
        3 => Message::Ping(Bytes::copy_from_slice(data)),
        4 => Message::Pong(Bytes::copy_from_slice(data)),
        _ => return Err(unavailable()),
    })
}

fn packet(bytes: &[u8], last: bool) -> Bytes {
    let mut result = Vec::with_capacity(bytes.len() + 9);
    result.push(if last { 7 } else { 6 });
    result.extend_from_slice(&(crate::db::now() + IO_TIMEOUT.as_millis() as i64).to_be_bytes());
    result.extend_from_slice(bytes);
    result.into()
}
fn append_packet(output: &mut Vec<u8>, bytes: &[u8], limit: Option<u64>) -> Result<bool> {
    let (&tag, bytes) = bytes.split_first().ok_or_else(unavailable)?;
    if bytes.len() < 8 {
        return Err(unavailable());
    }
    let (deadline, bytes) = bytes.split_at(8);
    let expires = i64::from_be_bytes(deadline.try_into().map_err(failed)?);
    if expires < crate::db::now() {
        return Err(unavailable());
    }
    if ![6, 7].contains(&tag)
        || bytes.len() > MAX_FRAME
        || !allows(limit, output.len().saturating_add(bytes.len()))
    {
        return Err(unavailable());
    }
    output.extend_from_slice(bytes);
    Ok(tag == 7)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WakeKind::{Event, State};

    #[tokio::test]
    async fn p1_bus_local_filters_and_fans_out_without_replay() {
        let (_dir, s) = crate::agents::tests::setup().await;
        s.wake_conversation(7, State).await;
        let mut a = s.subscribe_conversation(7);
        let mut b = s.clone().subscribe_conversation(7);
        s.wake_conversation(8, State).await;
        s.wake_conversation(7, Event).await;
        s.wake_conversation(7, State).await;
        drop(s);
        for receiver in [&mut a, &mut b] {
            assert_eq!(receiver.recv().await, Some(Event));
            assert_eq!(receiver.recv().await, Some(State));
            assert_eq!(receiver.recv().await, None);
        }
    }

    #[tokio::test]
    async fn p1_bus_lag_forces_state_even_when_other_rooms_fill_the_channel() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let mut slow = s.subscribe_conversation(7);
        let mut current = s.subscribe_conversation(7);
        s.wake_conversation(7, Event).await;
        for _ in 1..1024 {
            s.wake_conversation(8, Event).await;
        }
        assert_eq!(current.recv().await, Some(Event));
        s.wake_conversation(8, Event).await;
        assert_eq!(slow.recv().await, Some(State));
        drop(s);
        assert_eq!(slow.recv().await, None);
    }

    #[test]
    fn p1_bus_strict_wire_format() {
        assert_eq!(parse_conversation(b"1e"), Some((1, Event)));
        assert_eq!(
            parse_conversation(b"9223372036854775807s"),
            Some((i64::MAX, State))
        );
        for payload in [
            b"".as_slice(),
            b"s",
            b"0e",
            b"01s",
            b"+1e",
            b"-1s",
            b" 1s",
            b"1 e",
            b"1",
            b"1x",
            b"1E",
            b"1es",
            b"1s\n",
            b"\xffe",
            b"9223372036854775808e",
        ] {
            assert_eq!(parse_conversation(payload), None);
        }
    }

    #[test]
    fn p1_bus_publish_failure_and_backpressure_do_not_wait() {
        if capture_logs_in_child(
            "cluster::tests::p1_bus_publish_failure_and_backpressure_do_not_wait",
        ) {
            return;
        }
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            try_publish_conversation(std::future::ready(Err("private-test-marker")));
            try_publish_conversation(std::future::pending::<std::result::Result<(), ()>>());
            try_publish_conversation(std::future::ready(Ok::<_, ()>(())));
        });
        let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        assert_eq!(
            logs.matches("NATS conversation wake publish failed")
                .count(),
            2
        );
        assert!(!logs.contains("private-test-marker"));
    }

    #[tokio::test]
    #[ignore = "requires NATS_TEST_URL pointing at an isolated JetStream server"]
    async fn p1_bus_cross_node_without_republish() {
        let url = std::env::var("NATS_TEST_URL").unwrap();
        let prefix = format!("wake_test_{}", uuid::Uuid::new_v4().simple());
        let (_dir, mut a) = crate::agents::tests::setup().await;
        let (_other, mut b) = crate::agents::tests::setup().await;
        for s in [&mut a, &mut b] {
            let cluster = Cluster::connect(&url, &prefix, 1, s.db.clone())
                .await
                .unwrap();
            Arc::get_mut(s).unwrap().cluster = Some(cluster);
        }
        let reader = b.cluster.as_ref().unwrap();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let mut changes = b.subscribe_conversation(7);
        // Enqueue SUB before flushing this otherwise idle connection.
        tokio::task::yield_now().await;
        let mut serving = Box::pin(reader.clone().serve_conversations(b.clone(), stopped));
        assert!(futures::poll!(&mut serving).is_pending());
        reader.client.flush().await.unwrap();
        let task = tokio::spawn(serving);
        let client = &a.cluster.as_ref().unwrap().client;
        let mut wire = client
            .subscribe(format!("{prefix}.conversation.changed"))
            .await
            .unwrap();
        client.flush().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            for (kind, bytes) in [(Event, b"7e"), (State, b"7s")] {
                a.wake_conversation(7, kind).await;
                assert_eq!(&wire.next().await.unwrap().payload[..], bytes);
                assert_eq!(changes.recv().await, Some(kind));
            }
            reader.client.flush().await.unwrap();
            stop.send(true).unwrap();
            task.await.unwrap();
        })
        .await
        .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), wire.next())
                .await
                .is_err()
        );
    }

    // Wire snapshots from main fdc1936747. Compare bytes, not parsed objects:
    // new fields (including null or false) and changes in ordering matter.
    #[test]
    fn worktrees_r10_ordinary_cluster_and_runner_frames_match_main() {
        use ferry_protocol::{Control, Session, SessionKind, agent};
        let owner_bytes = r#"{"node":"n","fence":"f","workspace":"1","info":{"supports_process_timezone":false,"supports_resource_policy":true,"supports_agent_steer":false,"supports_agent_reconnect":true,"managed":false,"installation_scope":null,"ready":true,"version":"fixture","failed_version":null,"failed_reason":null}}"#;
        let owner: Owner = serde_json::from_str(owner_bytes).unwrap();
        assert_eq!(serde_json::to_string(&owner).unwrap(), owner_bytes);
        // A mixed deployment may forward an older development node's owner.
        let mut mixed = serde_json::to_value(&owner).unwrap();
        mixed["info"]["supports_agent"] = serde_json::json!(true);
        mixed["info"]["supports_agent_worktree"] = serde_json::json!(false);
        mixed["info"]["registration"] = serde_json::json!("must-not-leak");
        mixed["info"]["installation_id"] = serde_json::json!("prior");
        let route = SessionRoute {
            host: "7".into(),
            owner: serde_json::from_value(mixed).unwrap(),
        };
        assert_eq!(
            serde_json::to_string(&route).unwrap(),
            format!(r#"{{"host":"7","owner":{owner_bytes}}}"#)
        );

        let hello = r#"{"version":1,"auth":{"type":"key","host_id":"7","key":"fixture"},"hostname":"host","ip_address":"","os":"linux","arch":"x86_64","agent_version":"fixture","managed_updates":false,"supports_monitor":false,"supports_agent":true,"supports_agent_probe":true,"supports_forward":false,"supports_timezone":false,"supports_process_timezone":false,"supports_resource_policy":true,"supports_agent_tree":true,"supports_agent_steer":false,"supports_agent_reconnect":true,"supports_native_sessions":true,"timezone":""}"#;
        let parsed: ferry_protocol::Hello = serde_json::from_str(hello).unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), hello);
        let policy = r#"{"http_body_bytes":null,"websocket_message_bytes":null,"cluster_message_bytes":null,"tool_request_bytes":null,"tool_response_bytes":null,"agent_native_line_bytes":null,"agent_event_bytes":null,"agent_turn_output_bytes":null,"agent_prompt_bytes":null,"agent_schema_bytes":null,"agent_tool_calls":null,"agent_tool_concurrency":null,"provider_concurrency":null,"provider_requests_per_second":null,"task_timeout_seconds":null,"preview_connections_per_entry":null,"preview_connections_per_host":null,"preview_body_bytes":null,"host_task_concurrency":null,"pipeline_concurrent_runs":null,"conversation_concurrent_runs":null,"workflow_concurrent_runs":null,"cron_concurrent_runs":null,"file_upload_bytes":null,"file_count":null,"file_total_bytes":null,"directory_entries":null,"command_output_bytes":null,"command_bytes":null,"workflow_definition_bytes":null,"workflow_pinned_bytes":null,"workflow_nodes":null,"workflow_node_executions":null,"workflow_code_bytes":null,"workflow_packet_bytes":null,"workflow_items":null,"workflow_platform_pages":null,"workflow_evaluations":null,"sandbox_memory_bytes":null,"sandbox_process_memory_bytes":null,"sandbox_timeout_ms":null,"report_input_bytes":null,"report_pages":null,"report_sections":null,"report_metrics":null,"report_concurrency":null,"report_timeout_seconds":null,"log_output_bytes":null}"#;
        let open = Envelope {
            expires_at: 123,
            reply_acknowledgements: true,
            request: Request::Open {
                host: "7".into(),
                fence: "f".into(),
                session: "s".into(),
                kind: SessionKind::Agent,
                installation_id: None,
                require_recycle: false,
                resource_policy: Some(Default::default()),
                timezone: None,
            },
        };
        assert_eq!(serde_json::to_string(&open).unwrap(),r#"{"expires_at":123,"reply_acknowledgements":true,"request":{"Open":{"host":"7","fence":"f","session":"s","kind":"agent","resource_policy":POLICY}}}"#.replace("POLICY",policy));
        let control = Control::OpenSession {
            session: "s".into(),
            kind: SessionKind::Agent,
            resource_policy: Some(Default::default()),
        };
        assert_eq!(
            serde_json::to_string(&control).unwrap(),
            r#"{"type":"open_session","session":"s","kind":"agent","resource_policy":POLICY}"#
                .replace("POLICY", policy)
        );
        let request = agent::Request {
            execution: None,
            resource_policy: Some(Default::default()),
            binding: None,
            runtime: agent::Runtime::Codex,
            cwd: "/project".into(),
            prompt: "hello".into(),
            model: None,
            native_session_id: None,
            permission: agent::Permission::OnRequest,
            timeout_seconds: 60,
            platform_tools: false,
            provider: None,
            timezone: None,
            write_workdir: false,
            effort: None,
            native_questions: false,
            claude_background: None,
            live_output: false,
            live_output_secrets: Default::default(),
        };
        let payload=r#"{"resource_policy":POLICY,"binding":null,"runtime":"codex","cwd":"/project","prompt":"hello","model":null,"native_session_id":null,"permission":"on_request","timeout_seconds":60,"platform_tools":false}"#.replace("POLICY",policy);
        assert_eq!(
            serde_json::to_string(&Session::AgentStart {
                request: request.clone()
            })
            .unwrap(),
            format!(r#"{{"type":"agent_start","request":{payload}}}"#)
        );
        assert_eq!(
            serde_json::to_string(&Session::AgentStartRecoverable {
                execution: "e".into(),
                request
            })
            .unwrap(),
            format!(r#"{{"type":"agent_start_recoverable","execution":"e","request":{payload}}}"#)
        );
        for snapshot in [
            r#"{"type":"agent_event","event":{"type":"text","item_id":"a","text":"reply","replace":false}}"#,
            r#"{"type":"native_sessions","runtime":"codex","limit":50}"#,
            r#"{"type":"native_transcript","runtime":"codex","session_id":"sample"}"#,
        ] {
            let frame: Session = serde_json::from_str(snapshot).unwrap();
            assert_eq!(serde_json::to_string(&frame).unwrap(), snapshot);
        }
    }

    #[test]
    fn rpc_envelopes_keep_legacy_acknowledgement_default_and_advertise_new_receivers() {
        let legacy: Envelope<Value> =
            serde_json::from_value(serde_json::json!({"expires_at":123,"request":{}})).unwrap();
        assert!(!legacy.reply_acknowledgements);
        let current = Envelope {
            expires_at: 123,
            reply_acknowledgements: true,
            request: Value::Null,
        };
        assert_eq!(
            serde_json::to_value(current).unwrap()["reply_acknowledgements"],
            true
        );
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn capture_logs_in_child(test: &str) -> bool {
        // Tracing caches callsite interest process-wide. Other parallel tests emit
        // through this same callsite without a subscriber, so capture in an isolated
        // test process while retaining every real WebSocket and privacy assertion.
        if std::env::var_os("FERRY_TEST_TRANSPORT_LOG_CHILD").is_none() {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", test, "--include-ignored", "--nocapture"])
                .env("FERRY_TEST_TRANSPORT_LOG_CHILD", "1");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
            return true;
        }
        false
    }

    #[tokio::test]
    async fn local_websocket_failures_keep_transport_identity_and_private_data_out_of_logs() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tracing::instrument::WithSubscriber;

        if capture_logs_in_child(
            "cluster::tests::local_websocket_failures_keep_transport_identity_and_private_data_out_of_logs",
        ) {
            return;
        }
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        async {
            let (tx, mut rx) = mpsc::channel(1);
            let app = axum::Router::new().route("/socket", axum::routing::get(
                move |upgrade: axum::extract::WebSocketUpgrade| {
                    let tx = tx.clone();
                    async move { upgrade.on_upgrade(move |socket| async move {
                        let _ = tx.send(Socket::from(socket)).await;
                    }) }
                }
            ));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
            client.write_all(format!("GET /socket?token=private-session-token HTTP/1.1\r\nHost: {address}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").as_bytes()).await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") { headers.push(client.read_u8().await.unwrap()); }
            assert!(headers.starts_with(b"HTTP/1.1 101"));
            let mut socket = rx.recv().await.unwrap();
            // A real peer disconnects without a WebSocket close handshake.
            drop(client);
            let error = tokio::time::timeout(Duration::from_secs(2), socket.recv())
                .await.unwrap().unwrap().unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_GATEWAY);
            assert_eq!(error.2.as_ref().unwrap().key, "runner.transportFailed");
            for locale in crate::i18n::Locale::ALL {
                let text = error.render(locale);
                assert!(text.contains("WebSocket"));
                assert_ne!(text, unavailable().render(locale));
                assert!(!text.contains("runner.transportFailed"));
            }
            // The send path uses the same classification after an actual socket
            // has entered its closed state; the payload must never be logged.
            let error = socket.send(Message::Text("private-command-content".into())).await.unwrap_err();
            assert_eq!(error.2.unwrap().key, "runner.transportFailed");
            let before_close = capture.0.lock().unwrap().len();
            let _ = socket.send(Message::Close(None)).await;
            assert_eq!(capture.0.lock().unwrap().len(), before_close, "normal local close must not warn");
            let error = local_failed(Some("stream_recv"), axum::Error::new(std::io::Error::other(
                "nats://private-user:private-password@host/private-session-token private-command-content"
            )));
            assert!(!error.1.contains("private"));
            server.abort();
        }.with_subscriber(subscriber).await;
        let log = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        for required in ["websocket", "stream_send", "stream_recv"] {
            assert!(
                log.contains(required),
                "missing diagnostic {required}: {log}"
            );
        }
        for private in [
            "private-session-token",
            "private-command-content",
            "private-password",
            "private-user",
            "nats://",
        ] {
            assert!(!log.contains(private), "private data in diagnostic");
        }
    }

    #[test]
    fn rpc_error_identity_survives_wire_and_legacy_replies_stay_raw() {
        let identity =
            crate::i18n::Message::new("runner.offline").with("name", "literal {runner.timeout}");
        let original = ApiError::localized(StatusCode::SERVICE_UNAVAILABLE, identity.clone());
        let reply = Reply {
            value: None,
            status: original.0.as_u16(),
            error: Some(original.1),
            message: original.2,
        };
        let error = serde_json::from_slice::<Reply>(&serde_json::to_vec(&reply).unwrap())
            .unwrap()
            .into_value()
            .unwrap_err();
        for locale in crate::i18n::Locale::ALL {
            assert_eq!(error.render(locale), crate::i18n::render(locale, &identity));
            assert!(error.render(locale).contains("literal {runner.timeout}"));
        }
        let legacy: Reply = serde_json::from_value(
            serde_json::json!({"value":null,"status":502,"error":"raw upstream {runner.offline}"}),
        )
        .unwrap();
        assert_eq!(
            legacy
                .into_value()
                .unwrap_err()
                .render(crate::i18n::Locale::JaJp),
            "raw upstream {runner.offline}"
        );
    }

    #[test]
    fn fragmented_metadata_is_unlimited_by_default_and_enforces_explicit_limits() {
        let size = 16 * 1024 * 1024 + 123;
        let bytes = encode(Message::Text("x".repeat(size).into()), None).unwrap();
        let mut received = Vec::new();
        let count = bytes.chunks(MAX_FRAME).len();
        for (index, chunk) in bytes.chunks(MAX_FRAME).enumerate() {
            assert_eq!(
                append_packet(&mut received, &packet(chunk, index + 1 == count), None).unwrap(),
                index + 1 == count
            );
        }
        let Message::Text(text) = decode(&received, None).unwrap() else {
            panic!("text frame")
        };
        assert_eq!(text.len(), size);
        assert!(encode(Message::Binary(vec![0; 1024].into()), Some(1025)).is_ok());
        assert!(encode(Message::Binary(vec![0; 1024].into()), Some(1024)).is_err());
        assert!(decode(&received, Some(received.len() as u64)).is_ok());
        assert!(decode(&received, Some(received.len() as u64 - 1)).is_err());
        assert!(append_packet(&mut Vec::new(), &[42], None).is_err());
        assert!(append_packet(&mut vec![0; 1024], &packet(&[1], true), Some(1024)).is_err());
        let mut expired = packet(&[1], true).to_vec();
        expired[1..9].copy_from_slice(&(crate::db::now() - 1).to_be_bytes());
        assert!(append_packet(&mut Vec::new(), &expired, None).is_err());
        assert!(decode(&[0, 255], None).is_err());
    }

    #[tokio::test]
    #[ignore = "requires NATS_TEST_AUTH_URL: nats://USER:PASSWORD@... of a JetStream server with that user"]
    async fn connects_with_credentials_in_the_url() {
        let url = std::env::var("NATS_TEST_AUTH_URL").expect("authenticated NATS URL");
        let (_dir, db) = crate::lock::tests::database().await;
        let prefix = format!("test_{}", uuid::Uuid::new_v4().simple());
        Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .expect("credentials from the URL are sent");
        let addr: async_nats::ServerAddr = url.parse().unwrap();
        let password = addr.password().expect("URL has a password");
        let wrong = url.replacen(&format!(":{password}@"), ":wrong@", 1);
        let error = Cluster::connect(&wrong, &prefix, 1, db)
            .await
            .err()
            .expect("a wrong password is rejected")
            .to_string();
        assert!(error.contains("authorization violation"), "{error}");
        assert!(
            !error.contains("wrong"),
            "the error never echoes the URL: {error}"
        );
    }

    #[tokio::test]
    #[ignore = "requires NATS_TEST_URL pointing at an isolated JetStream server"]
    async fn broker_chunks_large_rpc_and_preserves_slow_consumer_backpressure() {
        use sea_orm::ConnectionTrait;
        let url = std::env::var("NATS_TEST_URL").unwrap();
        let (dir, db) = crate::lock::tests::database().await;
        let prefix = format!("resource_test_{}", uuid::Uuid::new_v4().simple());
        let a = Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .unwrap();
        let mut legacy = a.owners.status().await.unwrap().info.config;
        legacy.max_message_size = 256 * 1024;
        jetstream::new(a.client.clone())
            .update_stream(legacy)
            .await
            .unwrap();
        let b = Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .unwrap();
        assert_eq!(
            b.owners
                .status()
                .await
                .unwrap()
                .info
                .config
                .max_message_size,
            -1
        );
        let state = |cluster: Arc<Cluster>| {
            Arc::new(crate::state::State {
                ids: Arc::new(
                    crate::snowflake::Generator::new(1, std::time::Instant::now()).unwrap(),
                ),
                db: db.clone(),
                data_dir: dir.path().into(),
                instance_id: uuid::Uuid::new_v4().to_string(),
                server_mode: false,
                secure_cookie: false,
                bind: "127.0.0.1:0".parse().unwrap(),
                vault: crate::vault::Vault::open(dir.path(), false).unwrap(),
                conversation_changed: Default::default(),
                host_monitor: Default::default(),
                geoip: Default::default(),
                scheduler: Default::default(),
                monitor: Default::default(),
                cluster: Some(cluster),
            })
        };
        let sa = state(a.clone());
        let sb = state(b.clone());
        b.coordination
            .delete(format!("node.{}", b.node))
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let serving = tokio::spawn(b.clone().serve(sb.clone(), stopped));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !b.node_alive(&b.node).await.unwrap() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let size = 16 * 1024 * 1024 + 123;
        let request = Request::Open {
            host: "missing".into(),
            fence: "fixture".into(),
            session: "x".repeat(size),
            kind: ferry_protocol::SessionKind::Agent,
            installation_id: None,
            require_recycle: false,
            resource_policy: None,
            timezone: None,
        };
        // The real server reaches dispatch (503 for a missing owner), rather
        // than rejecting the multi-frame JSON request as malformed (400).
        let error = a.rpc::<Value>(&b.node, &request).await.unwrap_err();
        assert_eq!(error.0, StatusCode::SERVICE_UNAVAILABLE);
        let mut echo = b
            .client
            .subscribe(format!("{}.rpc.echo", prefix))
            .await
            .unwrap();
        b.client.flush().await.unwrap();
        let responder = b.clone();
        let reflected = tokio::spawn(async move {
            let mut bytes = Vec::new();
            let reply = loop {
                let message = echo.next().await.unwrap();
                assert!(message.payload.len() <= MAX_FRAME + 9);
                if append_packet(&mut bytes, &message.payload, None).unwrap() {
                    break message.reply.unwrap();
                }
                responder
                    .client
                    .publish(message.reply.unwrap(), Bytes::from_static(&[5]))
                    .await
                    .unwrap();
            };
            let envelope: Envelope<Request> = serde_json::from_slice(&bytes).unwrap();
            let Request::Open { session, .. } = envelope.request else {
                panic!("Open request")
            };
            assert_eq!(session.len(), size);
            responder
                .publish_rpc_reply(reply, Ok(serde_json::json!({"text":session})), None, true)
                .await
                .unwrap();
        });
        let response: Value = a.rpc("echo", &request).await.unwrap();
        assert_eq!(response["text"].as_str().unwrap().len(), size);
        reflected.await.unwrap();
        // A tiny real subscription buffer must backpressure reply publication,
        // rather than let Core NATS silently discard unread fragments.
        let slow = async_nats::ConnectOptions::new()
            .subscription_capacity(1)
            .connect(&url)
            .await
            .unwrap();
        let inbox = slow.new_inbox();
        let mut received = slow.subscribe(inbox.clone()).await.unwrap();
        slow.flush().await.unwrap();
        let sender = b.clone();
        let reply_size = MAX_FRAME * 8;
        let mut sending = tokio::spawn(async move {
            sender
                .publish_rpc_reply(
                    inbox.into(),
                    Ok(serde_json::json!({"text":"z".repeat(reply_size)})),
                    None,
                    true,
                )
                .await
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut sending)
                .await
                .is_err(),
            "reply publication must wait for consumer acknowledgement"
        );
        let mut reply_bytes = Vec::new();
        loop {
            let message = received.next().await.unwrap();
            let complete = append_packet(&mut reply_bytes, &message.payload, None).unwrap();
            slow.publish(message.reply.unwrap(), Bytes::from_static(&[4]))
                .await
                .unwrap();
            if complete {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let reply: Reply = serde_json::from_slice(&reply_bytes).unwrap();
        assert_eq!(reply.into_value().unwrap()["text"], "z".repeat(reply_size));
        sending.await.unwrap().unwrap();
        // Older requesters do not acknowledge fragments. Keep small replies
        // compatible and refuse a multi-fragment reply with an upgrade reason.
        for (value, expected) in [
            (serde_json::json!(true), 200),
            (serde_json::json!("z".repeat(MAX_FRAME * 2)), 409),
        ] {
            let inbox = slow.new_inbox();
            let mut legacy = slow.subscribe(inbox.clone()).await.unwrap();
            slow.flush().await.unwrap();
            b.publish_rpc_reply(inbox.into(), Ok(value.clone()), None, false)
                .await
                .unwrap();
            let message = legacy.next().await.unwrap();
            assert!(message.reply.is_none());
            let mut body = Vec::new();
            assert!(append_packet(&mut body, &message.payload, None).unwrap());
            let reply: Reply = serde_json::from_slice(&body).unwrap();
            assert_eq!(reply.status, expected);
            if expected == 200 {
                assert_eq!(reply.into_value().unwrap(), value);
            } else {
                assert_eq!(reply.message.unwrap().key, "runner.clusterPolicyUpgrade");
            }
        }
        let (owner, revision) = b
            .acquire_owner(&sb, "7", 1.into(), "fixture".into())
            .await
            .unwrap();
        let route = SessionRoute {
            host: "7".into(),
            owner,
        };
        let mut left = a.socket("slow-consumer", false, &route).await.unwrap();
        let mut right = b.socket("slow-consumer", true, &route).await.unwrap();
        // Existing sockets retain their unlimited snapshot when platform limits change.
        db.execute_unprepared("UPDATE platform_state SET resource_config='{\"cluster_message_bytes\":1024}' WHERE id=1").await.unwrap();
        let error = a.rpc::<Value>(&b.node, &request).await.unwrap_err();
        assert_eq!(error.0, StatusCode::SERVICE_UNAVAILABLE);
        let mut limited = a.socket("limited", false, &route).await.unwrap();
        assert!(
            limited
                .send(Message::Binary(vec![0; 1024].into()))
                .await
                .is_err()
        );
        drop(limited);
        for byte in [1, 2] {
            left.send(Message::Binary(vec![byte; 1024 * 1024].into()))
                .await
                .unwrap();
        }
        let mut blocked = tokio::spawn(async move {
            left.send(Message::Binary(vec![3; 1024 * 1024].into()))
                .await
                .unwrap();
            left
        });
        assert!(
            tokio::time::timeout(IO_TIMEOUT + Duration::from_secs(1), &mut blocked)
                .await
                .is_err(),
            "application backpressure must not become a transport timeout"
        );
        for byte in [1, 2, 3] {
            let Message::Binary(data) = right.recv().await.unwrap().unwrap() else {
                panic!("binary frame")
            };
            assert_eq!(data.len(), 1024 * 1024);
            assert!(data.iter().all(|value| *value == byte));
        }
        let left = tokio::time::timeout(Duration::from_secs(5), blocked)
            .await
            .unwrap()
            .unwrap();
        drop(left);
        drop(right);
        b.release("7", revision).await;
        db.execute_unprepared("UPDATE platform_state SET resource_config=NULL WHERE id=1")
            .await
            .unwrap();
        stop.send(true).unwrap();
        serving.await.unwrap().unwrap();
        drop(sa);
    }

    #[tokio::test]
    #[ignore = "requires NATS_TEST_URL pointing at an isolated JetStream server"]
    async fn broker_fences_old_owners_and_coordinates_reader_writer_reservations() {
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
        if capture_logs_in_child(
            "cluster::tests::broker_fences_old_owners_and_coordinates_reader_writer_reservations",
        ) {
            return;
        }
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || writer.clone())
            .finish();
        let _logs = tracing::subscriber::set_default(subscriber);
        let url = std::env::var("NATS_TEST_URL").expect("isolated NATS URL");
        let (dir, db) = crate::lock::tests::database().await;
        let prefix = format!("test_{}", uuid::Uuid::new_v4().simple());
        let a = Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .unwrap();
        let b = Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .unwrap();
        let state = |cluster: Arc<Cluster>| {
            Arc::new(crate::state::State {
                ids: Arc::new(
                    crate::snowflake::Generator::new(1, std::time::Instant::now()).unwrap(),
                ),
                db: db.clone(),
                data_dir: dir.path().into(),
                instance_id: uuid::Uuid::new_v4().to_string(),
                server_mode: false,
                secure_cookie: false,
                bind: "127.0.0.1:0".parse().unwrap(),
                vault: crate::vault::Vault::open(dir.path(), false).unwrap(),
                conversation_changed: Default::default(),
                host_monitor: Default::default(),
                geoip: Default::default(),
                scheduler: Default::default(),
                monitor: Default::default(),
                cluster: Some(cluster),
            })
        };
        let sa = state(a.clone());
        let sb = state(b.clone());
        let (old, revision) = a
            .acquire_owner(&sa, "7", 1.into(), "old".into())
            .await
            .unwrap();
        assert!(
            b.acquire_owner(&sb, "7", 1.into(), "new".into())
                .await
                .is_err()
        );
        // Simulate lease expiry; a later owner must fence every old SQL write.
        crate::entities::locks::Entity::update_many()
            .col_expr(crate::entities::locks::Column::ExpiresAt, Expr::value(0i64))
            .filter(crate::entities::locks::Column::Name.eq("runner-owner:7"))
            .exec(&db)
            .await
            .unwrap();
        a.release("7", revision).await;
        let (new, new_revision) = b
            .acquire_owner(&sb, "7", 1.into(), "new".into())
            .await
            .unwrap();
        assert!(a.renew_owner(&sa, "7", &old, revision).await.is_err());
        a.release("7", revision).await;
        assert_eq!(b.owner("7").await.unwrap().unwrap().fence, "new");
        let stale = crate::entities::locks::Entity::update_many()
            .col_expr(
                crate::entities::locks::Column::AcquiredAt,
                Expr::value(123i64),
            )
            .filter(fence_condition("7", &old.fence))
            .exec(&db)
            .await
            .unwrap();
        assert_eq!(stale.rows_affected, 0);
        let valid = crate::entities::locks::Entity::update_many()
            .col_expr(
                crate::entities::locks::Column::AcquiredAt,
                Expr::value(456i64),
            )
            .filter(fence_condition("7", &new.fence))
            .exec(&db)
            .await
            .unwrap();
        assert_eq!(valid.rows_affected, 1);
        let route = SessionRoute {
            host: "7".into(),
            owner: new.clone(),
        };
        b.new_session("once", &route).await.unwrap();
        assert!(a.claim_session("once", "8").await.is_err());
        a.claim_session("once", "7").await.unwrap();
        assert!(b.claim_session("once", "7").await.is_err());
        let read_a = a.reserve("7", false).await.unwrap();
        let read_b = b.reserve("7", false).await.unwrap();
        let cluster = b.clone();
        let mut writer = tokio::spawn(async move { cluster.reserve("7", true).await.unwrap() });
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut writer)
                .await
                .is_err()
        );
        let cluster = a.clone();
        let mut later = tokio::spawn(async move { cluster.reserve("7", false).await.unwrap() });
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut later)
                .await
                .is_err()
        );
        drop(read_a);
        drop(read_b);
        let write = tokio::time::timeout(Duration::from_secs(3), writer)
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut later)
                .await
                .is_err()
        );
        drop(write);
        let read = tokio::time::timeout(Duration::from_secs(3), later)
            .await
            .unwrap()
            .unwrap();
        assert!(read.valid());
        drop(read);
        let mut left = a.socket("duplex", false, &route).await.unwrap();
        let mut right = b.socket("duplex", true, &route).await.unwrap();
        let data = "metadata".repeat(100_000);
        left.send(Message::Text(data.clone().into())).await.unwrap();
        let Message::Text(received) = right.recv().await.unwrap().unwrap() else {
            panic!("text frame");
        };
        assert_eq!(received.as_str(), data);
        right
            .send(Message::Binary(Bytes::from_static(b"reply")))
            .await
            .unwrap();
        assert!(
            matches!(left.recv().await,Some(Ok(Message::Binary(bytes)))if bytes.as_ref()==b"reply")
        );
        capture.0.lock().unwrap().clear();
        // Both an acknowledged Close and a Close after the peer has already
        // completed its operation are normal teardown, not transport warnings.
        let mut closing = a.socket("normal-close", false, &route).await.unwrap();
        let mut peer = b.socket("normal-close", true, &route).await.unwrap();
        closing.send(Message::Close(None)).await.unwrap();
        assert!(matches!(peer.recv().await, Some(Ok(Message::Close(_)))));
        drop(closing);
        drop(peer);
        let mut closing = a.socket("peer-completed", false, &route).await.unwrap();
        let peer = b.socket("peer-completed", true, &route).await.unwrap();
        drop(peer);
        tokio::task::yield_now().await;
        b.client.flush().await.unwrap();
        let _ = closing.send(Message::Close(None)).await;
        drop(closing);
        tokio::task::yield_now().await;
        let mut closing = a.socket("writer-completed", false, &route).await.unwrap();
        if let Socket::Forwarded(socket) = &closing {
            socket.tasks[0].abort();
        }
        tokio::task::yield_now().await;
        assert!(closing.send(Message::Close(None)).await.is_err());
        drop(closing);
        // A writer that ends after consuming Close drops its acknowledgement.
        // Exercise that separate outer send branch with a real broker request.
        let mut closing = a.socket("writer-ack-dropped", false, &route).await.unwrap();
        let Socket::Forwarded(socket) = &closing else {
            unreachable!()
        };
        let writer = socket.tasks[0].abort_handle();
        let mut peer = b
            .client
            .subscribe(format!("{prefix}.stream.writer-ack-dropped.1"))
            .await
            .unwrap();
        b.client.flush().await.unwrap();
        let (result, ()) = tokio::join!(closing.send(Message::Close(None)), async {
            tokio::time::timeout(Duration::from_secs(2), peer.next())
                .await
                .unwrap()
                .unwrap();
            writer.abort();
        });
        assert!(result.is_err());
        drop(closing);
        assert!(
            !String::from_utf8_lossy(&capture.0.lock().unwrap()).contains("WARN"),
            "normal teardown must not warn"
        );
        b.revoke(&sb, "7", Some(&new)).await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), left.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.2.unwrap().key, "runner.clusterUnavailable");
        let log = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("stream_recv") && log.contains("revocation_or_subscription_closed"));
        assert!(log.contains("host_id=7") && log.contains("node_id="));
        assert!(!log.contains("duplex") && !log.contains(&data));
        b.release("7", new_revision).await;
    }
}
