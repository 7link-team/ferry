//! Optional inter-server coordination and forwarded runner sessions.
use crate::{
    error::{ApiError, Result},
    scheduler::Dispatch,
    snowflake::Id,
    state::{AppState, WakeKind},
};
use axum::{
    extract::ws::{Message, WebSocket},
    http::StatusCode,
};
use futures::{
    SinkExt, StreamExt,
    stream::{BoxStream, SplitSink, SplitStream},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

mod broker;
pub(crate) mod database_route;
pub(crate) mod direct;
pub(crate) mod leases;
#[cfg(test)]
pub(crate) use leases::tests::ALONE as LEASE_TEST_DB;
pub(crate) mod link;
pub(crate) mod nats;
pub(crate) mod ownership;
pub(crate) mod replicas;

/// Host ownership is renewed this often: three chances within one TTL.
pub const RENEW_EVERY: Duration = Duration::from_secs(10);

pub fn unavailable() -> ApiError {
    ApiError::localized(
        StatusCode::SERVICE_UNAVAILABLE,
        crate::i18n::Message::new("runner.clusterUnavailable"),
    )
}

pub(crate) fn database_unavailable(error: &ApiError) -> bool {
    error
        .2
        .as_ref()
        .is_some_and(|message| message.key == "error.database")
}

async fn reader_may_reserve(db: &sea_orm::DatabaseConnection, host: &str) -> Result<bool> {
    use sea_orm::EntityTrait;
    let Ok(id) = host.parse::<i64>() else {
        return Ok(true);
    };
    let row = crate::entities::hosts::Entity::find_by_id(id)
        .one(db)
        .await?;
    Ok(!row
        .and_then(|host| host.agent_update)
        .and_then(|value| serde_json::from_str::<Value>(&value).ok())
        .is_some_and(|job| {
            matches!(
                job["state"].as_str(),
                Some("draining" | "updating" | "unknown")
            )
        }))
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

#[derive(Clone)]
enum Transport {
    Nats(Arc<broker::Broker>),
    Direct(Arc<direct::Direct>),
}

#[derive(Clone)]
pub struct Cluster {
    transport: Transport,
    pub node: String,
    db: sea_orm::DatabaseConnection,
    /// When this node last renewed each collected host's ownership.
    renewed: Arc<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>>,
    /// Start of the last acknowledged heartbeat write.
    confirmed: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    #[cfg(test)]
    pub(crate) test_terminal: bool,
}

/// Token for changing or releasing the ownership that was acquired or renewed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(PartialOrd))]
pub struct OwnershipRevision(u64);

#[derive(Default)]
pub(crate) struct AtomicOwnershipRevision(AtomicU64);

impl From<OwnershipRevision> for AtomicOwnershipRevision {
    fn from(revision: OwnershipRevision) -> Self {
        Self(AtomicU64::new(revision.0))
    }
}

impl AtomicOwnershipRevision {
    pub(crate) fn load(&self) -> OwnershipRevision {
        OwnershipRevision(self.0.load(Ordering::Acquire))
    }

    pub(crate) fn store(&self, revision: OwnershipRevision) {
        self.0.store(revision.0, Ordering::Release);
    }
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
    pub supports_agent_worktree_status: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_index: bool,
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
    // The same registration fingerprint also authenticates ordinary machine sessions.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runner_registration: String,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_codex_goal: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal_v1: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_installation_id: Option<String>,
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
impl RunnerInfo {
    pub(crate) fn registration(&self) -> &str {
        if !self.runner_registration.is_empty() {
            &self.runner_registration
        } else if self.worktree.supports_agent_worktree {
            &self.worktree.registration
        } else {
            ""
        }
    }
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

pub(crate) enum PendingSession {
    Nats(Socket),
    Direct(
        link::ExpectedSession,
        Option<crate::hosts::runner::reservations::Lease>,
    ),
}

pub struct Reservation(ReservationTransport);

enum ReservationTransport {
    Nats(broker::Reservation),
    Direct(ownership::Reservation),
}

impl Reservation {
    pub fn valid(&self) -> bool {
        match &self.0 {
            ReservationTransport::Nats(reservation) => reservation.valid(),
            ReservationTransport::Direct(reservation) => reservation.valid(),
        }
    }
}

impl Cluster {
    #[cfg(test)]
    pub async fn connect(
        url: &str,
        prefix: &str,
        replicas: usize,
        db: sea_orm::DatabaseConnection,
    ) -> anyhow::Result<Arc<Self>> {
        Self::connect_with_options(url, prefix, replicas, db, nats::Settings::default()).await
    }

    pub(crate) async fn connect_with_options(
        url: &str,
        prefix: &str,
        replicas: usize,
        db: sea_orm::DatabaseConnection,
        settings: nats::Settings<'_>,
    ) -> anyhow::Result<Arc<Self>> {
        broker::Broker::connect(url, prefix, replicas, db, settings).await
    }

    pub(crate) fn nats_coordination(&self) -> Result<&async_nats::jetstream::kv::Store> {
        match &self.transport {
            Transport::Nats(broker) => Ok(&broker.coordination),
            Transport::Direct(_) => Err(unavailable()),
        }
    }

    pub(crate) fn direct_node(&self) -> Option<&ownership::Node> {
        match &self.transport {
            Transport::Direct(direct) => Some(&direct.node),
            Transport::Nats(_) => None,
        }
    }

    #[cfg(test)]
    fn broker(&self) -> &Arc<broker::Broker> {
        match &self.transport {
            Transport::Nats(broker) => broker,
            Transport::Direct(_) => panic!("expected NATS transport"),
        }
    }

    pub async fn reserve(self: &Arc<Self>, host: &str, write: bool) -> Result<Reservation> {
        match &self.transport {
            Transport::Nats(broker) => broker
                .reserve(&self.db, host, write)
                .await
                .map(|reservation| Reservation(ReservationTransport::Nats(reservation))),
            Transport::Direct(direct) => direct
                .node
                .reserve(host, write)
                .await
                .map(|reservation| Reservation(ReservationTransport::Direct(reservation))),
        }
    }

    pub async fn acquire_owner(
        &self,
        s: &AppState,
        host: &str,
        workspace: Id,
        fence: String,
    ) -> Result<(Owner, OwnershipRevision)> {
        match &self.transport {
            Transport::Nats(broker) => {
                broker
                    .acquire_owner(s, &self.node, host, workspace, fence)
                    .await
            }
            Transport::Direct(direct) => direct.node.acquire_owner(host, workspace, fence).await,
        }
    }

    pub async fn renew_owner(
        &self,
        s: &AppState,
        host: &str,
        owner: &Owner,
        revision: OwnershipRevision,
    ) -> Result<OwnershipRevision> {
        match &self.transport {
            Transport::Nats(broker) => broker.renew_owner(s, host, owner, revision).await,
            Transport::Direct(direct) => direct.node.update_owner(host, owner, revision).await,
        }
    }

    pub async fn owner(&self, host: &str) -> Result<Option<Owner>> {
        match &self.transport {
            Transport::Nats(broker) => broker.owner(host).await,
            Transport::Direct(direct) => direct.node.owner(host).await,
        }
    }

    async fn owner_with_revision(&self, host: &str) -> Result<Option<(Owner, OwnershipRevision)>> {
        match &self.transport {
            Transport::Nats(broker) => broker.owner_with_revision(host).await,
            Transport::Direct(direct) => direct.node.owner_with_revision(host).await,
        }
    }

    pub async fn release(&self, host: &str, revision: OwnershipRevision) {
        match &self.transport {
            Transport::Nats(broker) => broker.release(host, revision).await,
            Transport::Direct(direct) => {
                let _ = direct.node.release(host, revision).await;
            }
        }
    }

    pub async fn rpc<T: DeserializeOwned>(&self, node: &str, request: &Request) -> Result<T> {
        match &self.transport {
            Transport::Nats(broker) => broker.rpc(&self.db, node, request).await,
            Transport::Direct(direct) => direct.rpc(node, request).await,
        }
    }

    /// Identifier shared by the servers in this cluster.
    pub fn id(&self) -> &str {
        match &self.transport {
            Transport::Nats(broker) => broker.id(),
            Transport::Direct(direct) => &direct.id,
        }
    }

    pub(crate) fn publish_conversation(&self, id: i64, kind: WakeKind) {
        match &self.transport {
            Transport::Nats(broker) => broker.publish_conversation(id, kind),
            Transport::Direct(direct) => direct.link.wake(id, kind),
        }
    }

    pub async fn serve_conversations(
        self: Arc<Self>,
        s: AppState,
        stop: tokio::sync::watch::Receiver<bool>,
    ) {
        match &self.transport {
            Transport::Nats(broker) => broker.serve_conversations(s, stop).await,
            Transport::Direct(direct) => direct.serve_conversations(s, stop).await,
        }
    }

    /// Answers other nodes until `stop`, then finishes the requests it has
    /// accepted. One failing request never ends the loop: without it this node
    /// would keep running but be unreachable for the others.
    pub async fn serve(
        self: Arc<Self>,
        s: AppState,
        stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        match &self.transport {
            Transport::Nats(broker) => broker.serve(self.clone(), s, stop).await,
            Transport::Direct(direct) => direct.serve(self.clone(), s, stop).await,
        }
    }

    pub async fn node_alive(&self, node: &str) -> Result<bool> {
        match &self.transport {
            Transport::Nats(broker) => broker.node_alive(node).await,
            Transport::Direct(direct) => direct.node.node_alive(node).await,
        }
    }

    pub(crate) fn session_id(&self, nats_id: impl FnOnce() -> String) -> String {
        match &self.transport {
            Transport::Nats(_) => nats_id(),
            Transport::Direct(direct) => direct.link.session_id(),
        }
    }

    pub(crate) async fn new_session(
        self: &Arc<Self>,
        session: &str,
        route: &SessionRoute,
        lease: Option<crate::hosts::runner::reservations::Lease>,
    ) -> Result<PendingSession> {
        match &self.transport {
            Transport::Nats(broker) => {
                let mut socket = broker
                    .socket(self, session, false, route)
                    .await
                    .inspect_err(|_| {
                        diagnostic("nats", "open", "stream_setup_failed");
                    })?;
                if let Some(lease) = lease {
                    socket.hold(lease);
                }
                broker.new_session(session, route).await.inspect_err(|_| {
                    diagnostic("nats", "open", "route_registration_failed");
                })?;
                Ok(PendingSession::Nats(socket))
            }
            Transport::Direct(direct) => {
                let expected = direct
                    .link
                    .expect(session, &route.host, &route.owner.fence)
                    .map_err(|_| {
                        diagnostic("direct", "open", "route_registration_failed");
                        unavailable()
                    })?;
                Ok(PendingSession::Direct(expected, lease))
            }
        }
    }

    pub(crate) async fn wait_session(
        &self,
        session: &str,
        pending: PendingSession,
    ) -> Result<Socket> {
        match (&self.transport, pending) {
            (Transport::Nats(broker), PendingSession::Nats(socket)) => {
                broker.wait_session(session).await?;
                Ok(socket)
            }
            (Transport::Direct(_), PendingSession::Direct(expected, lease)) => {
                let mut socket = expected.wait().await.map_err(direct::failed)?;
                if let Some(lease) = lease {
                    socket.hold(lease);
                }
                Ok(socket)
            }
            _ => Err(unavailable()),
        }
    }

    pub(crate) async fn claim_session(
        self: &Arc<Self>,
        session: &str,
        host: &str,
    ) -> Result<Socket> {
        match &self.transport {
            Transport::Nats(broker) => {
                let route = broker.claim_session(session, host).await?;
                broker.socket(self, session, true, &route).await
            }
            Transport::Direct(direct) => {
                // The Runner may come back through any server, not only the one
                // that has its control connection.
                let owner = direct.node.owner(host).await?.ok_or_else(unavailable)?;
                direct
                    .link
                    .connect(session, host, &owner.fence)
                    .await
                    .map_err(direct::failed)
            }
        }
    }

    pub async fn revoke(&self, s: &AppState, host: &str, owner: Option<&Owner>) -> Result<()> {
        match &self.transport {
            Transport::Nats(broker) => broker.revoke(s, host, owner).await,
            Transport::Direct(direct) => direct.revoke(host, owner).await,
        }
    }

    pub async fn subscribe_revoke(&self, host: &str) -> Result<BoxStream<'static, bytes::Bytes>> {
        match &self.transport {
            Transport::Nats(broker) => Ok(broker.subscribe_revoke(host).await?.boxed()),
            Transport::Direct(direct) => Ok(futures::stream::unfold(
                direct.link.subscribe_revocations(host),
                |mut notices| async move {
                    let notice = notices.recv().await?;
                    Some((bytes::Bytes::from(notice.fence), notices))
                },
            )
            .boxed()),
        }
    }

    /// False while a bucket is known to have fewer copies than configured.
    pub fn replicated(&self) -> bool {
        match &self.transport {
            Transport::Nats(broker) => broker.replicated(),
            Transport::Direct(direct) => direct.node.held(),
        }
    }

    pub(crate) fn send_scheduler_dispatch(&self, worker: i64, dispatch: Dispatch) {
        match &self.transport {
            Transport::Nats(broker) => broker.send_scheduler_dispatch(worker, dispatch),
            Transport::Direct(direct) => direct.send_dispatch(worker, dispatch),
        }
    }

    pub(crate) async fn subscribe_scheduler_dispatches(
        &self,
        worker: i64,
    ) -> anyhow::Result<BoxStream<'static, Dispatch>> {
        match &self.transport {
            Transport::Nats(broker) => {
                Ok(broker.subscribe_scheduler_dispatches(worker).await?.boxed())
            }
            Transport::Direct(direct) => Ok(direct.subscribe_dispatches(worker)),
        }
    }

    pub(crate) async fn transport_overview(&self, instance_id: &str) -> Value {
        match &self.transport {
            Transport::Nats(broker) => broker.overview(instance_id).await,
            Transport::Direct(direct) => direct.overview(&self.db, instance_id).await,
        }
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
        if let Some((owner, revision)) = self.owner_with_revision(&id).await? {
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
                self.renew_owner(s, &id, &owner, revision).await?;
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

    /// Whether the last acknowledged heartbeat write is at most `limit` old.
    pub fn confirmed_within(&self, limit: Duration) -> bool {
        if let Transport::Direct(direct) = &self.transport {
            return direct.node.held();
        }
        self.confirmed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some_and(|started| started.elapsed() <= limit)
    }

    pub(crate) fn transport_name(&self) -> &'static str {
        match self.transport {
            Transport::Nats(_) => "nats",
            Transport::Direct(_) => "direct",
        }
    }

    pub(crate) async fn file_store(
        &self,
        data: &std::path::Path,
    ) -> anyhow::Result<Arc<crate::artifact_store::cluster::ClusterStore>> {
        let Transport::Direct(direct) = &self.transport else {
            anyhow::bail!("cluster file storage requires Direct");
        };
        let store = direct
            .files
            .get_or_try_init(|| async {
                let mut store = crate::artifact_store::cluster::ClusterStore::open(
                    self.db.clone(),
                    direct.node.clone(),
                    &direct.id,
                    data,
                )
                .await?;
                store.attach_peers(direct.link.file_peers());
                let store = Arc::new(store);
                direct.link.serve_files(&store);
                store.start_collection();
                store.start_repair();
                Ok::<_, anyhow::Error>(store)
            })
            .await?;
        Ok(store.clone())
    }

    pub(crate) fn stored_files(
        &self,
    ) -> Option<&Arc<crate::artifact_store::cluster::ClusterStore>> {
        match &self.transport {
            Transport::Direct(direct) => direct.files.get(),
            Transport::Nats(_) => None,
        }
    }

    pub(crate) fn publishes_local_wakes(&self) -> bool {
        matches!(&self.transport, Transport::Direct(_))
    }

    pub(crate) fn direct_held(&self) -> bool {
        matches!(&self.transport, Transport::Direct(direct) if direct.node.held())
    }

    pub(crate) async fn wait_for_direct_loss(&self) {
        if let Transport::Direct(direct) = &self.transport {
            let _ = direct.node.lost().wait_for(|lost| *lost).await;
        } else {
            std::future::pending().await
        }
    }

    pub(crate) fn direct_lost(&self) -> bool {
        matches!(&self.transport, Transport::Direct(direct) if !direct.node.held())
    }

    pub(crate) fn may_reclaim_database_work(&self) -> bool {
        match &self.transport {
            Transport::Direct(direct) => direct.node.may_reclaim(),
            Transport::Nats(_) => true,
        }
    }

    pub(crate) fn database_route(&self) -> Option<&database_route::DatabaseRoute> {
        match &self.transport {
            Transport::Direct(direct) => direct.node.database_route(),
            Transport::Nats(_) => None,
        }
    }

    pub(crate) async fn finish(&self) -> anyhow::Result<()> {
        if let Transport::Direct(direct) = &self.transport {
            direct.node.finish().await?;
        }
        Ok(())
    }

    pub(crate) async fn release_runner_owner(
        &self,
        host: &str,
        owner: &Owner,
        revision: OwnershipRevision,
    ) {
        match &self.transport {
            Transport::Nats(_) => {
                self.release(host, revision).await;
                let _ =
                    crate::lock::release(&self.db, &format!("runner-owner:{host}"), &owner.fence)
                        .await;
            }
            Transport::Direct(direct) => {
                if direct.node.release(host, revision).await.unwrap_or(false) {
                    let _ = direct.link.revoke(host, &owner.fence);
                }
            }
        }
    }

    pub(crate) fn fence_condition(
        &self,
        host: &str,
        fence: &str,
    ) -> sea_orm::sea_query::SimpleExpr {
        match &self.transport {
            Transport::Nats(_) => nats_owner_condition(host, Some(fence)),
            Transport::Direct(direct) => direct.fence_condition(host, fence),
        }
    }

    pub(crate) async fn runner_offline_condition(
        &self,
        host: &str,
    ) -> Result<Option<sea_orm::sea_query::SimpleExpr>> {
        use sea_orm::sea_query::ExprTrait;
        match &self.transport {
            Transport::Nats(_) => Ok(Some(nats_owner_condition(host, None).not())),
            Transport::Direct(direct) => direct.runner_offline_condition(host).await,
        }
    }

    async fn dispatch(
        &self,
        s: &AppState,
        request: Request,
        transport: &'static str,
    ) -> Result<Value> {
        s.require_live_cluster()?;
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
                    diagnostic(transport, "open", "ownership_changed");
                    return Err(unavailable());
                }
                let host_id = host.parse::<Id>().map_err(|_| ApiError::missing())?;
                crate::members::ownership::check_host(&s.db, host_id, owner.workspace, false)
                    .await?;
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
}

/// Every fresh worker record must affirm support, including our own.
pub(crate) async fn servers_advertise_terminal(s: &AppState) -> Result<bool> {
    servers_advertise(s, "terminal_v1").await
}

pub(crate) async fn servers_advertise(s: &AppState, flag: &str) -> Result<bool> {
    servers_advertise_on(s, &s.db, flag).await
}

pub(crate) async fn servers_advertise_on(
    s: &AppState,
    db: &impl sea_orm::ConnectionTrait,
    flag: &str,
) -> Result<bool> {
    use crate::entities::worker_ids;
    use sea_orm::{
        ColumnTrait, EntityTrait, QueryFilter,
        sea_query::{Expr, ExprTrait},
    };
    let freshness = crate::db::now_expr(db.get_database_backend())
        .sub(crate::snowflake::TTL.as_millis() as i64);
    let live = worker_ids::Entity::find()
        .filter(Expr::col(worker_ids::Column::HeartbeatAt).gt(freshness))
        .all(db)
        .await?;
    Ok(live
        .iter()
        .any(|worker| worker.instance_id == s.instance_id)
        && live.iter().all(|worker| {
            worker
                .info
                .as_deref()
                .and_then(|info| serde_json::from_str::<Value>(info).ok())
                .is_some_and(|info| info[flag].as_bool() == Some(true))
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
            .terminal_installation_id
            .as_deref()
            .is_none_or(str::is_empty)
        || info.registration().is_empty()
        || !cluster.node_alive(&owner.node).await?
    {
        return Ok(false);
    }
    Ok(hosts::Entity::find_by_id(i64::from(host))
        .filter(hosts::Column::WorkspaceId.eq(workspace))
        .filter(hosts::Column::RunnerKeyHash.eq(info.registration()))
        .filter(hosts::Column::Connection.eq("runner"))
        .filter(cluster.fence_condition(&host.to_string(), &owner.fence))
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
    crate::terminal_conversations::enabled()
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
pub(crate) fn nats_owner_condition(
    host: &str,
    fence: Option<&str>,
) -> sea_orm::sea_query::SimpleExpr {
    use crate::entities::locks;
    use sea_orm::{
        ColumnTrait,
        sea_query::{Expr, Query},
    };
    let mut query = Query::select();
    query
        .expr(Expr::val(1))
        .from(locks::Entity)
        .and_where(locks::Column::Name.eq(format!("runner-owner:{host}")));
    if let Some(fence) = fence {
        query.and_where(locks::Column::Owner.eq(fence));
    }
    Expr::exists(
        query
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
    transport: &'static str,
    send: mpsc::Sender<SocketSend>,
    receive: mpsc::Receiver<Result<Message>>,
    terminal: Option<oneshot::Receiver<()>>,
    request_read: Option<(mpsc::Sender<()>, bool)>,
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
                SocketWriter(WriteHalf::Forwarded(socket.transport, &socket.send)),
                SocketReader::Forwarded {
                    receive: &mut socket.receive,
                    request_read: &mut socket.request_read,
                    terminal: &mut socket.terminal,
                },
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
            Self::Forwarded(socket) => {
                forward_send(socket.transport, &socket.send, message, None).await
            }
        }
    }
    pub async fn recv(&mut self) -> Option<Result<Message>> {
        match self {
            Self::Local(socket) => socket
                .recv()
                .await
                .map(|value| value.map_err(|error| local_failed(Some("stream_recv"), error))),
            Self::Forwarded(socket) => {
                forward_recv(
                    &mut socket.receive,
                    &mut socket.request_read,
                    &mut socket.terminal,
                )
                .await
            }
        }
    }
}

type RequestRead = Option<(mpsc::Sender<()>, bool)>;

async fn forward_recv(
    receive: &mut mpsc::Receiver<Result<Message>>,
    request_read: &mut RequestRead,
    terminal: &mut Option<oneshot::Receiver<()>>,
) -> Option<Result<Message>> {
    if let Some((request, outstanding)) = request_read
        && !*outstanding
    {
        *outstanding = request.try_send(()).is_ok();
    }
    let received = receive.recv().await;
    if let Some((_, outstanding)) = request_read {
        *outstanding = false;
    }
    received.or_else(|| {
        terminal
            .take()
            .and_then(|mut terminal| terminal.try_recv().ok().map(|()| Err(unavailable())))
    })
}

pub(crate) struct SocketWriter<'a>(WriteHalf<'a>);

enum WriteHalf<'a> {
    Local(SplitSink<&'a mut WebSocket, Message>),
    Forwarded(&'static str, &'a mpsc::Sender<SocketSend>),
}

pub(crate) enum SocketReader<'a> {
    Local(SplitStream<&'a mut WebSocket>),
    Forwarded {
        receive: &'a mut mpsc::Receiver<Result<Message>>,
        request_read: &'a mut RequestRead,
        terminal: &'a mut Option<oneshot::Receiver<()>>,
    },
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
            WriteHalf::Forwarded(transport, socket) => {
                forward_send(transport, socket, message, deadline).await
            }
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
            Self::Forwarded {
                receive,
                request_read,
                terminal,
            } => forward_recv(receive, request_read, terminal).await,
        }
    }
}

async fn forward_send(
    transport: &'static str,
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
            diagnostic(transport, "stream_send", "writer_closed");
        }
        unavailable()
    })?;
    rx.await.map_err(|_| {
        if !closing {
            diagnostic(transport, "stream_send", "writer_acknowledgement_dropped");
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WakeKind::{Event, State};

    #[tokio::test]
    async fn capability_check_uses_the_only_sqlite_connection_held_by_the_transaction() {
        use crate::entities::worker_ids;
        use sea_orm::{ActiveModelTrait, Database, Set, TransactionTrait};

        let (dir, mut s) = crate::agents::tests::setup().await;
        let mut options = sea_orm::ConnectOptions::new(format!(
            "sqlite://{}?mode=rw",
            dir.path().join("test.sqlite").display(),
        ));
        options.max_connections(1);
        std::sync::Arc::get_mut(&mut s).unwrap().db = Database::connect(options).await.unwrap();
        worker_ids::ActiveModel {
            worker_id: Set(1),
            instance_id: Set(s.instance_id.clone()),
            heartbeat_at: Set(crate::db::now()),
            info: Set(Some(r#"{"worktree_index_v1":true}"#.into())),
        }
        .insert(&s.db)
        .await
        .unwrap();
        let tx = s.db.begin().await.unwrap();
        let supported = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            servers_advertise_on(&s, &tx, "worktree_index_v1"),
        )
        .await
        .expect("capability lookup waited for the transaction's connection")
        .unwrap();
        assert!(supported);
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn terminal_requires_explicit_support_from_each_fresh_worker() {
        use crate::entities::worker_ids;
        use sea_orm::{ActiveModelTrait, EntityTrait, Set};

        let (_dir, s) = crate::agents::tests::setup().await;
        let register = |worker_id, instance_id: String, info| worker_ids::ActiveModel {
            worker_id: Set(worker_id),
            instance_id: Set(instance_id),
            heartbeat_at: Set(crate::db::now()),
            info: Set(info),
        };
        assert!(!servers_advertise_terminal(&s).await.unwrap());
        register(
            1,
            s.instance_id.clone(),
            Some(r#"{"terminal_v1":true}"#.into()),
        )
        .insert(&s.db)
        .await
        .unwrap();
        assert!(servers_advertise_terminal(&s).await.unwrap());
        register(2, "old-worker".into(), Some(r#"{}"#.into()))
            .insert(&s.db)
            .await
            .unwrap();
        assert!(!servers_advertise_terminal(&s).await.unwrap());
        worker_ids::ActiveModel {
            worker_id: Set(2),
            info: Set(Some(r#"{"terminal_v1":false}"#.into())),
            ..Default::default()
        }
        .update(&s.db)
        .await
        .unwrap();
        assert!(!servers_advertise_terminal(&s).await.unwrap());
        worker_ids::Entity::delete_by_id(2)
            .exec(&s.db)
            .await
            .unwrap();
        assert!(servers_advertise_terminal(&s).await.unwrap());
    }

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

    pub(super) async fn reader_writer_reservations(
        a: &Arc<Cluster>,
        b: &Arc<Cluster>,
        host: &'static str,
    ) {
        let read_a = a.reserve(host, false).await.unwrap();
        let read_b = b.reserve(host, false).await.unwrap();
        let cluster = b.clone();
        let mut writer = tokio::spawn(async move { cluster.reserve(host, true).await.unwrap() });
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut writer)
                .await
                .is_err()
        );
        let cluster = a.clone();
        let mut later = tokio::spawn(async move { cluster.reserve(host, false).await.unwrap() });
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
    }

    pub(super) async fn status_write_fences_old_owner(
        db: &sea_orm::DatabaseConnection,
        a: &Cluster,
        b: &Cluster,
        old: &Owner,
        new: &Owner,
    ) {
        use crate::entities::hosts;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
        let update = |state| {
            hosts::Entity::update_many()
                .col_expr(hosts::Column::State, Expr::value(state))
                .filter(hosts::Column::Id.eq(1))
        };
        let valid = update("online")
            .filter(b.fence_condition("1", &new.fence))
            .exec(db)
            .await
            .unwrap();
        assert_eq!(valid.rows_affected, 1);
        let stale = update("offline")
            .filter(a.fence_condition("1", &old.fence))
            .exec(db)
            .await
            .unwrap();
        assert_eq!(stale.rows_affected, 0);
        assert_eq!(
            hosts::Entity::find_by_id(1)
                .one(db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "online"
        );
    }

    pub(super) fn fixture_state(
        dir: &std::path::Path,
        db: &sea_orm::DatabaseConnection,
        cluster: Arc<Cluster>,
    ) -> AppState {
        Arc::new(crate::state::State {
            ids: Arc::new(crate::snowflake::Generator::new(1, std::time::Instant::now()).unwrap()),
            db: db.clone(),
            data_dir: dir.into(),
            instance_id: uuid::Uuid::new_v4().to_string(),
            server_mode: false,
            secure_cookie: false,
            bind: "127.0.0.1:0".parse().unwrap(),
            vault: crate::vault::Vault::open(dir, false).unwrap(),
            conversation_changed: Default::default(),
            host_monitor: Default::default(),
            geoip: Default::default(),
            scheduler: Default::default(),
            monitor: Default::default(),
            cluster: Some(cluster),
        })
    }

    #[derive(Clone, Default)]
    pub(super) struct Capture(pub(super) Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub(super) fn capture_logs_in_child(test: &str) -> bool {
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
    fn stores_opaque_ownership_revisions() {
        let revision = AtomicOwnershipRevision::from(OwnershipRevision(u64::MAX));
        assert_eq!(revision.load(), OwnershipRevision(u64::MAX));
        revision.store(OwnershipRevision(1));
        assert_eq!(revision.load(), OwnershipRevision(1));
        assert_eq!(
            AtomicOwnershipRevision::default().load(),
            OwnershipRevision(0)
        );
    }
}
