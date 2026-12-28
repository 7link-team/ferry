//! Database side of an authenticated terminal Runner session.
use crate::{
    cluster,
    entities::{hosts, terminal_conversations as tc},
    error::{ApiError, Result},
    snowflake::Id,
    state::{AppState, WakeKind},
    terminal_conversations::{Phase, store},
};
use axum::extract::ws::Message;
use ferry_protocol::terminal_conversation::{
    ChannelFromRunner as Incoming, ChannelToRunner as Outgoing, ExitProof, Frame, FromRunner,
    Identity, MAX_CHANNEL_FRAME_BYTES, MAX_FRAME_BYTES, Presence, Reservation, RightsVerdict,
    ToRunner, ViewerAction, decode_page, encode_page,
};
use futures::{StreamExt, TryStreamExt, stream::FuturesUnordered};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    sea_query::Expr,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::{Instant, timeout, timeout_at},
};

use super::{Live, live};

#[derive(Default)]
pub(in crate::hosts::runner) struct TerminalPeer {
    pub(super) advertised: bool,
    pub(super) lifetime: tokio::sync::RwLock<()>,
    channel: Mutex<Option<Arc<Channel>>>,
    closed: std::sync::atomic::AtomicBool,
    commits: Arc<tokio::sync::RwLock<()>>,
}

impl TerminalPeer {
    pub(super) fn new(advertised: bool) -> Self {
        Self {
            advertised,
            ..Self::default()
        }
    }

    pub(super) fn stop(&self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(super) async fn close(&self, drain: Duration) -> bool {
        self.stop();
        if let Ok(mut slot) = self.channel.lock() {
            *slot = None;
        }
        timeout(drain, self.wait_for_commits()).await.is_ok()
    }

    pub(super) async fn wait_for_commits(&self) {
        drop(self.commits.write().await);
    }

    pub(super) fn opened(&self) -> bool {
        self.channel.lock().is_ok_and(|slot| {
            slot.as_ref()
                .is_some_and(|channel| !channel.send.is_closed())
        })
    }
}

pub(crate) async fn local_target(s: &AppState, workspace: Id, host: Id) -> Result<bool> {
    let peer = live().get(&host.to_string()).cloned();
    let Some(peer) = peer.filter(|peer| {
        peer.terminal.advertised
            && peer.terminal.opened()
            && peer.ready.load(std::sync::atomic::Ordering::Acquire)
    }) else {
        return Ok(false);
    };
    let _lifetime = peer.terminal.lifetime.read().await;
    if !current_local(host, &peer) || peer.installation_id.as_deref().is_none_or(str::is_empty) {
        return Ok(false);
    }
    Ok(hosts::Entity::find_by_id(i64::from(host))
        .filter(hosts::Column::WorkspaceId.eq(workspace))
        .filter(hosts::Column::RunnerKeyHash.eq(&peer.key_hash))
        .filter(hosts::Column::Connection.eq("runner"))
        .one(&s.db)
        .await?
        .is_some())
}

fn current_local(host: Id, peer: &Live) -> bool {
    live()
        .get(&host.to_string())
        .is_some_and(|current| std::ptr::eq(current.as_ref(), peer))
}

#[derive(Clone, Copy)]
enum Authority<'a> {
    Cluster(&'a str),
    Local(&'a Live),
}

/// The relay creates this from the authenticated connection and the fence it
/// negotiated. Incoming frames can select a conversation but never a lease.
#[derive(Clone, Copy)]
pub(super) struct Binding<'a> {
    pub workspace: Id,
    pub host: Id,
    pub installation: &'a str,
    pub registration: &'a str,
    authority: Authority<'a>,
    peer: Option<&'a TerminalPeer>,
    pub fence: u64,
}

impl Binding<'_> {
    async fn transaction(
        &self,
        s: &AppState,
        expected_fence: Option<u64>,
    ) -> Result<(
        DatabaseTransaction,
        Option<tokio::sync::RwLockReadGuard<'_, ()>>,
    )> {
        let guard = match self.authority {
            Authority::Local(peer) => Some(peer.terminal.lifetime.read().await),
            Authority::Cluster(_) => None,
        };
        let tx = crate::variables::transaction(s, self.workspace).await?;
        self.check_owner(&tx).await?;
        let mut query = hosts::Entity::find_by_id(i64::from(self.host))
            .filter(hosts::Column::WorkspaceId.eq(self.workspace))
            .filter(hosts::Column::RunnerKeyHash.eq(self.registration))
            .filter(hosts::Column::Connection.eq("runner"));
        if let Some(fence) = expected_fence {
            let fence = i64::try_from(fence)
                .ok()
                .filter(|fence| *fence > 0)
                .ok_or_else(cluster::unavailable)?;
            query = query.filter(hosts::Column::TerminalFence.eq(fence));
        }
        if self.registration.is_empty()
            || self.installation.is_empty()
            || query.lock_exclusive().one(&tx).await?.is_none()
        {
            return Err(cluster::unavailable());
        }
        Ok((tx, guard))
    }

    async fn commit(&self, tx: DatabaseTransaction) -> Result<()> {
        if let Some(peer) = self.peer {
            let gate = Arc::clone(&peer.commits).read_owned().await;
            if peer.closed.load(std::sync::atomic::Ordering::Acquire) {
                return Err(cluster::unavailable());
            }
            self.check_owner(&tx).await?;
            if peer.closed.load(std::sync::atomic::Ordering::Acquire) {
                return Err(cluster::unavailable());
            }
            // Keep the guard until the database has answered COMMIT, even if
            // the channel task or HTTP request waiting for it is cancelled.
            finish_commit(gate, async move { tx.commit().await }).await?;
        } else {
            self.check_owner(&tx).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    async fn check_owner(&self, tx: &DatabaseTransaction) -> Result<()> {
        match self.authority {
            Authority::Cluster(lease) => cluster::lock_runner_owner(tx, self.host, lease).await,
            Authority::Local(peer) if current_local(self.host, peer) => Ok(()),
            Authority::Local(_) => Err(cluster::unavailable()),
        }
    }

    async fn allocate(mut self, s: &AppState) -> Result<Self> {
        let next = {
            let (tx, _local) = self.transaction(s, None).await?;
            let host = hosts::Entity::find_by_id(i64::from(self.host))
                .lock_exclusive()
                .one(&tx)
                .await?
                .ok_or_else(cluster::unavailable)?;
            let next = host
                .terminal_fence
                .checked_add(1)
                .filter(|next| *next > 0)
                .ok_or_else(cluster::unavailable)?;
            hosts::Entity::update_many()
                .col_expr(hosts::Column::TerminalFence, Expr::value(next))
                .filter(hosts::Column::Id.eq(self.host))
                .exec(&tx)
                .await?;
            self.commit(tx).await?;
            next
        };
        self.fence = next as u64;
        Ok(self)
    }
}

fn phase(name: &str) -> Result<Phase> {
    match name {
        "starting" => Ok(Phase::Starting),
        "running" => Ok(Phase::Running),
        "stopping" => Ok(Phase::Stopping),
        "unknown" => Ok(Phase::Unknown),
        "ended" => Ok(Phase::Ended),
        _ => Err(cluster::unavailable()),
    }
}

fn definitely_denied(error: &ApiError) -> bool {
    matches!(
        error.0,
        axum::http::StatusCode::UNAUTHORIZED
            | axum::http::StatusCode::FORBIDDEN
            | axum::http::StatusCode::NOT_FOUND
    )
}

async fn finish_commit(
    gate: tokio::sync::OwnedRwLockReadGuard<()>,
    commit: impl std::future::Future<Output = std::result::Result<(), sea_orm::DbErr>> + Send + 'static,
) -> Result<()> {
    tokio::spawn(async move {
        let _gate = gate;
        commit.await
    })
    .await
    .map_err(|_| cluster::unavailable())??;
    Ok(())
}

async fn committed(
    s: &AppState,
    binding: &Binding<'_>,
    id: &Identity,
    message: FromRunner,
) -> Result<Option<ToRunner>> {
    if binding.installation != id.installation_id {
        return Err(cluster::unavailable());
    }
    let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
    let row = store::fenced_row(&tx, binding.workspace, binding.host, binding.fence, id).await?;
    let mut wake = None;
    let reply = match message {
        FromRunner::AdmissionCheck { challenge } => {
            let outcome = store::admission(&tx, &row).await;
            let permit = match outcome {
                Ok(permit) => Some(permit),
                Err(error)
                    if definitely_denied(&error) || error.0 == axum::http::StatusCode::CONFLICT =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            Some(ToRunner::Admission { challenge, permit })
        }
        FromRunner::RightsCheck { challenge } => {
            let outcome = store::rights(&tx, &row).await;
            let verdict = match outcome {
                Ok(_) if matches!(row.phase.as_str(), "starting" | "running" | "unknown") => {
                    RightsVerdict::Allowed
                }
                Ok(_) => RightsVerdict::Revoked,
                Err(error) if definitely_denied(&error) => RightsVerdict::Revoked,
                Err(error) => return Err(error),
            };
            if verdict == RightsVerdict::Revoked && row.phase != "stopping" && row.phase != "ended"
            {
                store::revoke(s, &tx, &row).await?;
                wake = Some(WakeKind::State);
            }
            Some(ToRunner::Rights { challenge, verdict })
        }
        FromRunner::Bound { file_key } => {
            let cursor = store::record_bound(&tx, &row, &file_key).await?;
            wake = Some(WakeKind::State);
            Some(ToRunner::RecordAck { cursor })
        }
        FromRunner::RecordLine {
            before,
            after,
            chain_head,
            blocks,
        } => {
            let cursor =
                store::record_line(&tx, &row, &before, &after, chain_head.as_deref(), &blocks)
                    .await?;
            if cursor != store::cursor(&row) {
                wake = Some(WakeKind::Event);
            }
            Some(ToRunner::RecordAck { cursor })
        }
        FromRunner::RecordFault { cursor, reason } => {
            if store::record_fault(&row, &cursor, &reason) {
                wake = Some(WakeKind::State);
            }
            Some(ToRunner::RecordAck {
                cursor: store::cursor(&row),
            })
        }
        FromRunner::RecordSeal {
            cursor,
            blocked_reason,
        } => {
            let cursor = store::record_seal(&tx, &row, &cursor, blocked_reason.as_deref()).await?;
            wake = Some(WakeKind::State);
            Some(ToRunner::RecordAck { cursor })
        }
        FromRunner::Exit { proof, .. } => {
            if proof == ExitProof::Confirmed {
                return Err(cluster::unavailable());
            }
            if row.phase != "ended" {
                store::observe(
                    s,
                    &tx,
                    &row,
                    phase(&row.phase)?,
                    Presence::ProvenAbsent,
                    Some(proof),
                )
                .await?;
                wake = Some(WakeKind::State);
            }
            Some(ToRunner::ExitAck)
        }
        FromRunner::Presence { state, proof }
        | FromRunner::Inventory { state, proof }
        | FromRunner::InventoryResult { state, proof, .. }
        | FromRunner::AttachResult { state, proof, .. } => {
            // Exit is the sole authoritative absence frame. An unexpired
            // reservation can still be advanced by the same explicit POST.
            if row.phase != "ended"
                && state != Presence::ProvenAbsent
                && !(state == Presence::Unknown
                    && row.phase == "starting"
                    && store::action(&tx, &row, false).await? == Some(store::Action::Attach))
            {
                let next = store::observe(s, &tx, &row, phase(&row.phase)?, state, proof).await?;
                if next.phase != row.phase {
                    wake = Some(WakeKind::State);
                }
            }
            None
        }
        _ => return Err(cluster::unavailable()),
    };
    binding.commit(tx).await?;
    if let Some(kind) = wake {
        s.wake_conversation(row.id, kind).await;
    }
    Ok(reply)
}

pub(super) async fn receive(
    s: &AppState,
    binding: &Binding<'_>,
    text: &str,
) -> Result<Option<Frame<ToRunner>>> {
    let started = Instant::now();
    let Frame { identity, message } = Frame::<FromRunner>::decode(text)
        .map_err(|_| ApiError::bad("Invalid terminal Runner frame"))?;
    let message = rights_or_commit(s, binding, started, &identity, message).await?;
    Ok(message.map(|message| Frame { identity, message }))
}

async fn rights_or_commit(
    s: &AppState,
    binding: &Binding<'_>,
    started: Instant,
    identity: &Identity,
    message: FromRunner,
) -> Result<Option<ToRunner>> {
    let message = if let FromRunner::RightsCheck { challenge } = &message {
        let unavailable = ToRunner::Rights {
            challenge: challenge.clone(),
            verdict: RightsVerdict::Unknown,
        };
        let deadline = started + crate::terminal_conversations::stream::CHECK_LIFE;
        let result = timeout_at(deadline, committed(s, binding, identity, message)).await;
        match result {
            Ok(Ok(reply)) if Instant::now() < deadline => reply,
            _ => Some(unavailable),
        }
    } else {
        committed(s, binding, identity, message).await?
    };
    Ok(message)
}

/// Authenticate the installation before consulting the deployment-wide claim set.
pub(super) async fn native_claims(
    s: &AppState,
    binding: &Binding<'_>,
    ids: Vec<uuid::Uuid>,
) -> Result<std::collections::HashSet<uuid::Uuid>> {
    if ids.len() > 200 {
        return Err(cluster::unavailable());
    }
    let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
    let claims = crate::terminal_conversations::native_ids_claimed(&tx, ids).await?;
    binding.commit(tx).await?;
    Ok(claims)
}

/// The explicit POST is the only operation allowed to plan a Start. A lost
/// answer is reconciled with Attach. The sweep calls this with explicit=false.
pub(super) async fn plan(
    s: &AppState,
    binding: &Binding<'_>,
    identity: Identity,
    explicit: bool,
    connection_id: String,
) -> Result<Option<Frame<ToRunner>>> {
    if binding.installation != identity.installation_id {
        return Err(cluster::unavailable());
    }
    let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
    let row = store::fenced_row(
        &tx,
        binding.workspace,
        binding.host,
        binding.fence,
        &identity,
    )
    .await?;
    let message = match store::action(&tx, &row, explicit).await? {
        Some(store::Action::Start) => Some(ToRunner::Start),
        Some(store::Action::Attach) => Some(ToRunner::Attach {
            connection_id,
            after: None,
        }),
        Some(store::Action::Inventory) => Some(ToRunner::Inventory),
        Some(store::Action::Stop) => Some(ToRunner::Stop),
        None => None,
    };
    binding.commit(tx).await?;
    Ok(message.map(|message| Frame { identity, message }))
}

const ANSWER_TIME: Duration = Duration::from_secs(4);

fn is_record(message: &FromRunner) -> bool {
    matches!(
        message,
        FromRunner::Bound { .. }
            | FromRunner::RecordLine { .. }
            | FromRunner::RecordFault { .. }
            | FromRunner::RecordSeal { .. }
    )
}

fn record_part(
    partial: &mut Option<String>,
    first: bool,
    last: bool,
    text: &str,
) -> Result<Option<String>> {
    if first {
        if partial.is_some() {
            return Err(cluster::unavailable());
        }
        *partial = Some(String::new());
    }
    let record = partial.as_mut().ok_or_else(cluster::unavailable)?;
    if record.len() + text.len() > MAX_FRAME_BYTES {
        return Err(cluster::unavailable());
    }
    record.push_str(text);
    Ok(if last { partial.take() } else { None })
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Operation {
    Create {
        actor: Id,
        login: Id,
        agent: Id,
        revision: i64,
        request: String,
        title: String,
        cwd: String,
    },
    Stop {
        id: Id,
    },
    Confirm {
        id: Id,
        generation: i64,
        actor: Id,
        login: Id,
    },
    View {
        actor: Id,
        login: Id,
        id: Id,
        generation: u64,
        fence: Option<u64>,
        connection_id: String,
        action: ViewerAction,
    },
}

type Waiters = Mutex<HashMap<String, oneshot::Sender<Incoming>>>;

// Pending stops also remain durable in the database. When this window fills,
// the sweep retries the rows it could not enqueue.
#[derive(Default)]
struct PendingStops {
    frames: Mutex<VecDeque<(i64, Outgoing)>>,
    ready: Notify,
}

impl PendingStops {
    fn push(&self, id: i64, frame: Outgoing) -> Result<()> {
        let mut frames = self.frames.lock().map_err(|_| cluster::unavailable())?;
        if frames.iter().any(|(pending, _)| *pending == id) {
            return Ok(());
        }
        if frames.len() >= 32 {
            return Err(cluster::unavailable());
        }
        frames.push_back((id, frame));
        self.ready.notify_one();
        Ok(())
    }

    async fn next(&self) -> Outgoing {
        loop {
            if let Some((_, frame)) = self.frames.lock().expect("terminal stops").pop_front() {
                return frame;
            }
            self.ready.notified().await;
        }
    }
}

struct Channel {
    fence: u64,
    send: mpsc::Sender<(Outgoing, Option<Instant>)>,
    urgent: mpsc::Sender<(Outgoing, Option<Instant>)>,
    waiters: Waiters,
    stops: PendingStops,
    viewers: Option<(mpsc::Sender<(String, Instant)>, Waiters)>,
}

impl Channel {
    fn send(&self, message: Outgoing) -> Result<()> {
        self.send_before(message, None)
    }

    fn send_before(&self, message: Outgoing, deadline: Option<Instant>) -> Result<()> {
        if let Outgoing::Conversation { frame, .. } = &message
            && matches!(frame.message, ToRunner::Stop)
        {
            return self.stops.push(frame.identity.conversation_id, message);
        }
        if deadline.is_some() && self.urgent.capacity() <= 8 {
            return Err(cluster::unavailable());
        }
        let sender = match &message {
            Outgoing::Conversation { frame, .. }
                if matches!(frame.message, ToRunner::ExitAck | ToRunner::Rights { .. }) =>
            {
                &self.urgent
            }
            _ => &self.send,
        };
        sender
            .try_send((message, deadline))
            .map_err(|_| cluster::unavailable())
    }

    async fn ask(&self, key: String, message: Outgoing) -> Result<Incoming> {
        self.ask_on(&self.waiters, key, Instant::now() + ANSWER_TIME, || {
            self.send(message)
        })
        .await
    }

    async fn ask_on(
        &self,
        entries: &Waiters,
        key: String,
        deadline: Instant,
        send: impl FnOnce() -> Result<()>,
    ) -> Result<Incoming> {
        let (answer, reply) = oneshot::channel();
        {
            let mut waiters = entries.lock().map_err(|_| cluster::unavailable())?;
            waiters.retain(|_, waiter| !waiter.is_closed());
            if waiters.len() >= 32 || waiters.contains_key(&key) {
                return Err(cluster::unavailable());
            }
            waiters.insert(key.clone(), answer);
        }
        let result = match send() {
            Ok(()) => timeout_at(deadline, reply)
                .await
                .map_err(|_| cluster::unavailable())
                .and_then(|result| result.map_err(|_| cluster::unavailable())),
            Err(error) => Err(error),
        };
        if let Ok(mut waiters) = entries.lock() {
            waiters.remove(&key);
        }
        result
    }

    fn answer(&self, key: &str, message: Incoming) {
        Self::answer_on(&self.waiters, key, message);
    }

    fn answer_on(entries: &Waiters, key: &str, message: Incoming) {
        if let Ok(mut waiters) = entries.lock()
            && let Some(waiter) = waiters.remove(key)
        {
            let _ = waiter.send(message);
        }
    }
}

fn binding<'a>(
    s: &AppState,
    workspace: Id,
    host: Id,
    peer: &'a Live,
    fence: u64,
) -> Result<Binding<'a>> {
    let authority = if s.cluster.is_some() {
        Authority::Cluster(&peer.owner.as_ref().ok_or_else(cluster::unavailable)?.fence)
    } else {
        Authority::Local(peer)
    };
    Ok(Binding {
        workspace,
        host,
        fence,
        authority,
        peer: Some(&peer.terminal),
        registration: &peer.key_hash,
        installation: peer
            .installation_id
            .as_deref()
            .ok_or_else(cluster::unavailable)?,
    })
}

fn identity(binding: &Binding<'_>, row: &tc::Model) -> Identity {
    Identity {
        installation_id: row.installation_id.clone(),
        conversation_id: row.id,
        generation: row.generation as u64,
        fence: binding.fence,
        request_id: row.request_id.clone(),
    }
}

fn command(binding: &Binding<'_>, row: &tc::Model, message: ToRunner) -> Result<Outgoing> {
    Ok(Outgoing::Conversation {
        frame: Frame {
            identity: identity(binding, row),
            message,
        },
        reservation: Some(Reservation {
            native_id: row.native_id.clone().ok_or_else(cluster::unavailable)?,
            cwd: row.cwd.clone(),
            request_hash: row.request_hash.clone(),
            workspace_id: row.workspace_id,
            owner_id: row.owner_id,
            login_id: row.login_id,
            agent_id: row.agent_id,
            revision_id: row.revision_id,
        }),
        record_cursor: matches!(row.record_state.as_str(), "waiting" | "reading")
            .then(|| store::cursor(row)),
    })
}

async fn reconcile(
    channel: &Channel,
    binding: &Binding<'_>,
    row: &tc::Model,
    attach: bool,
) -> Result<Presence> {
    let key = uuid::Uuid::new_v4().to_string();
    let request = if attach {
        ToRunner::Attach {
            connection_id: key.clone(),
            after: None,
        }
    } else {
        ToRunner::InventoryCheck {
            request_id: key.clone(),
        }
    };
    let answer = channel.ask(key, command(binding, row, request)?).await?;
    match answer {
        Incoming::Conversation {
            frame:
                Frame {
                    identity: received,
                    message:
                        FromRunner::InventoryResult { state, .. }
                        | FromRunner::AttachResult { state, .. },
                },
        } if received == identity(binding, row) => Ok(state),
        _ => Err(cluster::unavailable()),
    }
}

async fn current_row(s: &AppState, binding: &Binding<'_>, id: Id) -> Result<tc::Model> {
    let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
    let row = tc::Entity::find_by_id(i64::from(id))
        .filter(tc::Column::WorkspaceId.eq(binding.workspace))
        .filter(tc::Column::HostId.eq(binding.host))
        .filter(tc::Column::InstallationId.eq(binding.installation))
        .filter(tc::Column::Phase.ne("deleted"))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    binding.commit(tx).await?;
    Ok(row)
}

pub(crate) async fn local_operation(
    s: &AppState,
    workspace: Id,
    host: Id,
    owner_fence: Option<&str>,
    operation: Operation,
) -> Result<serde_json::Value> {
    if !cluster::terminal_enabled(s) {
        return Err(cluster::unavailable());
    }
    let peer = live()
        .get(&host.to_string())
        .cloned()
        .ok_or_else(cluster::unavailable)?;
    if peer.owner.as_ref().map(|owner| owner.fence.as_str()) != owner_fence {
        return Err(cluster::unavailable());
    }
    let channel = peer
        .terminal
        .channel
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .ok_or_else(cluster::unavailable)?;
    let binding = binding(s, workspace, host, &peer, channel.fence)?;
    execute(s, &binding, &channel, operation).await
}

async fn execute(
    s: &AppState,
    binding: &Binding<'_>,
    channel: &Channel,
    operation: Operation,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let Binding {
        workspace, host, ..
    } = *binding;
    match operation {
        Operation::View {
            actor,
            login,
            id,
            generation,
            fence,
            connection_id,
            action,
        } => {
            use crate::terminal_conversations::stream::{CHECK_LIFE, authorize, current_fence};

            let deadline = Instant::now() + CHECK_LIFE;
            if matches!(action, ViewerAction::ChatTrial { .. })
                && !cfg!(feature = "terminal-conversation-test")
            {
                return Err(cluster::unavailable());
            }
            let writes = matches!(
                action,
                ViewerAction::Permit { .. }
                    | ViewerAction::ChatStart { .. }
                    | ViewerAction::ChatTrial { .. }
                    | ViewerAction::ChatDismiss { .. }
                    | ViewerAction::ChatPermit { .. }
            ) || matches!(&action, ViewerAction::Client { message } if message.writes());
            let row = timeout_at(deadline, authorize(s, workspace, actor, login, id, writes))
                .await
                .map_err(|_| cluster::unavailable())??;
            if row.generation as u64 != generation
                || row.host_id != i64::from(host)
                || row.installation_id != binding.installation
                || fence.is_some_and(|fence| fence != binding.fence)
            {
                return Err(cluster::unavailable());
            }
            let (send, waiters) = channel.viewers.as_ref().ok_or_else(cluster::unavailable)?;
            let key = uuid::Uuid::new_v4().to_string();
            let expected = identity(binding, &row);
            let frame = Outgoing::Conversation {
                frame: Frame {
                    identity: expected.clone(),
                    message: ToRunner::View {
                        request_id: key.clone(),
                        connection_id,
                        action,
                    },
                },
                reservation: None,
                record_cursor: None,
            };
            let text = encode_page(&frame).map_err(|_| cluster::unavailable())?;
            let slot = send.try_reserve().map_err(|_| cluster::unavailable())?;
            let check_owner = || async {
                if current_fence(s, &row).await? != binding.fence
                    || binding
                        .peer
                        .is_some_and(|peer| peer.closed.load(std::sync::atomic::Ordering::Acquire))
                {
                    return Err(cluster::unavailable());
                }
                match binding.authority {
                    Authority::Local(peer) if !current_local(host, peer) => {
                        return Err(cluster::unavailable());
                    }
                    Authority::Cluster(lease) => {
                        let cluster = s.cluster.as_ref().ok_or_else(cluster::unavailable)?;
                        if !cluster
                            .owner(&host.to_string())
                            .await?
                            .is_some_and(|owner| {
                                owner.node == cluster.node
                                    && owner.workspace == workspace
                                    && owner.fence == lease
                            })
                        {
                            return Err(cluster::unavailable());
                        }
                    }
                    _ => {}
                }
                Ok(())
            };
            timeout_at(deadline, async {
                let current = authorize(s, workspace, actor, login, id, writes).await?;
                if identity(binding, &current) != expected
                    || current.host_id != row.host_id
                    || current.installation_id != row.installation_id
                {
                    return Err(cluster::unavailable());
                }
                check_owner().await
            })
            .await
            .map_err(|_| cluster::unavailable())??;
            let reply = channel
                .ask_on(waiters, key, deadline, || {
                    if Instant::now() >= deadline {
                        return Err(cluster::unavailable());
                    }
                    slot.send((text, deadline));
                    Ok(())
                })
                .await?;
            let Incoming::Conversation {
                frame:
                    Frame {
                        identity,
                        message: FromRunner::Viewed { event, .. },
                    },
            } = reply
            else {
                return Err(cluster::unavailable());
            };
            if identity != expected || Instant::now() >= deadline {
                return Err(cluster::unavailable());
            }
            if matches!(
                event,
                ferry_protocol::terminal_conversation::ViewerEvent::Check { .. }
                    | ferry_protocol::terminal_conversation::ViewerEvent::ChatCheck { .. }
            ) {
                timeout_at(deadline, check_owner())
                    .await
                    .map_err(|_| cluster::unavailable())??;
                if Instant::now() >= deadline {
                    return Err(cluster::unavailable());
                }
            }
            Ok(json!({ "fence": binding.fence, "event": event }))
        }
        Operation::Create {
            actor,
            login,
            agent,
            revision,
            request,
            title,
            cwd,
        } => {
            let key = uuid::Uuid::new_v4().to_string();
            if cwd.is_empty() || cwd.len() > 4096 {
                return Err(ApiError::bad("Invalid terminal cwd"));
            }
            let prepared = channel
                .ask(
                    key.clone(),
                    Outgoing::Prepare {
                        request_id: key,
                        cwd,
                    },
                )
                .await?;
            let Incoming::Prepared { cwd, .. } = prepared else {
                return Err(ApiError::bad("Terminal cwd or Claude CLI unavailable"));
            };
            let row = {
                let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
                let row = store::create_in(
                    s,
                    &tx,
                    store::Create {
                        workspace,
                        actor,
                        login,
                        host,
                        agent,
                        revision,
                        installation: binding.installation,
                        host_registration: binding.registration,
                        request: &request,
                        title: &title,
                        cwd: &cwd,
                    },
                )
                .await?;
                binding.commit(tx).await?;
                row
            };
            if row.phase == "starting" {
                if let Ok(Presence::Unknown) = reconcile(channel, binding, &row, true).await
                    && let Some(frame) =
                        plan(s, binding, identity(binding, &row), true, String::new()).await?
                    && frame.message == ToRunner::Start
                {
                    let _ = channel.send(command(binding, &row, ToRunner::Start)?);
                }
            }
            Ok(json!({ "id": Id::from(row.id), "generation": row.generation }))
        }
        Operation::Stop { id } => {
            let row = current_row(s, binding, id).await?;
            if row.phase == "stopping" {
                channel.send(command(binding, &row, ToRunner::Stop)?)?;
            }
            Ok(serde_json::Value::Null)
        }
        Operation::Confirm {
            id,
            generation,
            actor,
            login,
        } => {
            let row = current_row(s, binding, id).await?;
            if row.owner_id != i64::from(actor)
                || row.generation != generation
                || !matches!(row.phase.as_str(), "stopping" | "unknown")
            {
                return Err(ApiError::forbidden());
            }
            let key = uuid::Uuid::new_v4().to_string();
            let seal = command(
                binding,
                &row,
                ToRunner::Seal {
                    request_id: key.clone(),
                },
            )?;
            let answer = channel.ask(key, seal).await?;
            let Incoming::Conversation {
                frame:
                    Frame {
                        identity: received,
                        message: FromRunner::Sealed { alive: false, .. },
                    },
            } = answer
            else {
                return Err(ApiError::conflict("Terminal process is still active"));
            };
            if received != identity(binding, &row) {
                return Err(cluster::unavailable());
            }
            let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
            let row = store::fenced_row(&tx, workspace, host, binding.fence, &received).await?;
            let row = store::confirm(s, &tx, &row, actor, login, true, Presence::Unknown).await?;
            binding.commit(tx).await?;
            s.wake_conversation(row.id, WakeKind::State).await;
            let _ = channel.send(command(
                binding,
                &row,
                ToRunner::Archive { confirmed: true },
            )?);
            Ok(serde_json::Value::Null)
        }
    }
}

async fn sweep_row(
    s: &AppState,
    binding: &Binding<'_>,
    channel: &Channel,
    row: &tc::Model,
    initial: bool,
) -> Result<bool> {
    if initial {
        reconcile(channel, binding, row, false).await?;
        return Ok(false);
    }
    let action = {
        let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
        let row = store::fenced_row(
            &tx,
            binding.workspace,
            binding.host,
            binding.fence,
            &identity(binding, row),
        )
        .await?;
        let action = store::action(&tx, &row, false).await?;
        binding.commit(tx).await?;
        action
    };
    match action {
        Some(store::Action::Stop) => {
            channel.send(command(binding, row, ToRunner::Stop)?)?;
            Ok(true)
        }
        Some(store::Action::Inventory) => {
            let state = reconcile(channel, binding, row, true).await?;
            if state == Presence::Unknown {
                let key = uuid::Uuid::new_v4().to_string();
                channel.send(command(binding, row, ToRunner::Seal { request_id: key })?)?;
            }
            Ok(true)
        }
        None if row.phase == "ended" => {
            channel.send(command(
                binding,
                row,
                ToRunner::Archive {
                    confirmed: row.exit_proof.as_deref() == Some("confirmed"),
                },
            )?)?;
            Ok(false)
        }
        _ => Ok(false),
    }
}

#[derive(Default)]
struct SweepRetries {
    round: u64,
    rows: HashMap<i64, (Instant, Duration, u64, bool)>,
}

impl SweepRetries {
    fn settle(&mut self, (id, inventory, retry): (i64, bool, bool)) {
        if retry {
            let pause = self
                .rows
                .get(&id)
                .map_or(Duration::from_millis(500), |entry| {
                    (entry.1 * 2).min(Duration::from_secs(8))
                });
            self.rows
                .insert(id, (Instant::now() + pause, pause, self.round, inventory));
        } else {
            self.rows.remove(&id);
        }
    }
}

async fn sweep(
    s: &AppState,
    binding: &Binding<'_>,
    channel: &Arc<Channel>,
    peer: &Live,
) -> Result<()> {
    const PAGE: usize = 16;
    let mut initial = true;
    let mut after = 0_i64;
    let mut retries = SweepRetries::default();
    let mut pending = std::collections::HashSet::new();
    let mut jobs = FuturesUnordered::new();
    loop {
        let page = async {
            let (tx, _local) = binding.transaction(s, Some(binding.fence)).await?;
            let rows = tc::Entity::find()
                .filter(tc::Column::WorkspaceId.eq(binding.workspace))
                .filter(tc::Column::HostId.eq(binding.host))
                .filter(tc::Column::InstallationId.eq(binding.installation))
                .filter(store::protected())
                .filter(tc::Column::Id.gt(after))
                .order_by_asc(tc::Column::Id)
                .limit(PAGE as u64)
                .all(&tx)
                .await?;
            binding.commit(tx).await?;
            Ok::<_, ApiError>(rows)
        };
        let page = {
            tokio::pin!(page);
            loop {
                tokio::select! {
                    result = &mut page => break result,
                    Some(result) = jobs.next(), if !jobs.is_empty() => {
                        let (id, _, _) = result;
                        pending.remove(&id);
                        retries.settle(result);
                    }
                }
            }
        };
        match page {
            Ok(rows) if !rows.is_empty() => {
                for row in rows {
                    // A full batch waits for just one slot. A slow row only holds its own slot.
                    if jobs.len() == PAGE
                        && let Some(result) = jobs.next().await
                    {
                        let (id, _, _) = result;
                        pending.remove(&id);
                        retries.settle(result);
                    }
                    after = row.id;
                    if row.native_id.is_none() || pending.contains(&row.id) {
                        continue;
                    }
                    let inventory =
                        if let Some((at, _, seen, inventory)) = retries.rows.get_mut(&row.id) {
                            *seen = retries.round;
                            if Instant::now() < *at {
                                continue;
                            }
                            initial || (row.phase != "stopping" && *inventory)
                        } else {
                            initial
                        };
                    pending.insert(row.id);
                    jobs.push(async move {
                        let result = timeout(
                            ANSWER_TIME + ANSWER_TIME,
                            sweep_row(s, binding, channel, &row, inventory),
                        )
                        .await;
                        (row.id, inventory, !matches!(result, Ok(Ok(false))))
                    });
                }
                continue;
            }
            Ok(_) => {
                if initial {
                    while let Some(result) = jobs.next().await {
                        let (id, _, _) = result;
                        pending.remove(&id);
                        retries.settle(result);
                    }
                    *peer
                        .terminal
                        .channel
                        .lock()
                        .map_err(|_| cluster::unavailable())? = Some(Arc::clone(channel));
                    initial = false;
                }
                retries
                    .rows
                    .retain(|id, (_, _, seen, _)| *seen == retries.round || pending.contains(id));
                retries.round = retries.round.wrapping_add(1);
                after = 0;
            }
            // The fenced host row or its control owner is gone.
            Err(error) if error.0 == axum::http::StatusCode::SERVICE_UNAVAILABLE => {
                return Err(error);
            }
            Err(_) => {}
        }
        let sleep = tokio::time::sleep(Duration::from_millis(500));
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                Some(result) = jobs.next(), if !jobs.is_empty() => {
                    let (id, _, _) = result;
                    pending.remove(&id);
                    retries.settle(result);
                }
            }
        }
    }
}
async fn dial(s: &AppState, host: Id, peer: &Live) -> Result<super::Socket> {
    let session = match &s.cluster {
        Some(cluster) => cluster.session_id(crate::tokens::secret),
        None => crate::tokens::secret(),
    };
    let open = ferry_protocol::Control::OpenSession {
        session: session.clone(),
        kind: ferry_protocol::SessionKind::TerminalConversation,
        resource_policy: Some(crate::accounts::resource_policy::load(&s.db).await?),
    };
    if let Some(cluster) = &s.cluster {
        let route = cluster::SessionRoute {
            host: host.to_string(),
            owner: peer.owner.clone().ok_or_else(cluster::unavailable)?,
        };
        let pending = cluster.new_session(&session, &route, None).await?;
        peer.control
            .try_send(open)
            .map_err(|_| cluster::unavailable())?;
        return cluster.wait_session(&session, pending).await;
    }
    let (answer, socket) = oneshot::channel();
    super::pending().insert(
        session.clone(),
        super::Pending {
            host_id: host.to_string(),
            socket: answer,
            terminal: true,
        },
    );
    let _pending = super::channel::PendingSession(session);
    peer.control
        .try_send(open)
        .map_err(|_| cluster::unavailable())?;
    timeout(super::DIAL_TIMEOUT, socket)
        .await
        .map_err(|_| cluster::unavailable())?
        .map_err(|_| cluster::unavailable())?
}
async fn transmit(
    socket: &mut cluster::SocketWriter<'_>,
    frame: Outgoing,
    limit: Option<Instant>,
) -> Result<()> {
    let text = encode_page(&frame).map_err(|_| cluster::unavailable())?;
    transmit_text(socket, text, limit).await
}

async fn transmit_text(
    socket: &mut cluster::SocketWriter<'_>,
    text: String,
    limit: Option<Instant>,
) -> Result<()> {
    if limit.is_some_and(|deadline| Instant::now() >= deadline) {
        return Ok(());
    }
    match timeout_at(
        limit.unwrap_or_else(|| Instant::now() + ANSWER_TIME),
        socket.send(Message::Text(text.into()), limit),
    )
    .await
    {
        Ok(result) => result,
        Err(_) if limit.is_some() => Ok(()),
        Err(_) => Err(cluster::unavailable()),
    }
}
pub(super) async fn serve(s: &AppState, workspace: Id, host: Id, peer: &Live) -> Result<()> {
    if !crate::terminal_conversations::enabled()
        || peer
            .terminal
            .closed
            .load(std::sync::atomic::Ordering::Acquire)
        || !peer.terminal.advertised
        || !peer.ready.load(std::sync::atomic::Ordering::Acquire)
        || !cluster::servers_advertise_terminal(s).await?
    {
        return Err(cluster::unavailable());
    }
    let binding = binding(s, workspace, host, peer, 0)?.allocate(s).await?;
    let mut socket = dial(s, host, peer).await?;
    let (mut sink, mut source) = socket.split();
    let open = Outgoing::Open {
        fence: binding.fence,
        installation: binding.installation.into(),
    };
    transmit(&mut sink, open, None).await?;
    let Some(Ok(Message::Text(opened))) = timeout(ANSWER_TIME, source.recv())
        .await
        .map_err(|_| cluster::unavailable())?
    else {
        return Err(cluster::unavailable());
    };
    if decode_page::<Incoming>(&opened).ok() != Some(Incoming::Opened { native_gate: true }) {
        return Err(cluster::unavailable());
    }
    let (send, mut outgoing) = mpsc::channel(32);
    let (urgent, mut urgent_frames) = mpsc::channel(16);
    let (viewer, mut viewer_frames) = mpsc::channel(4);
    let channel = Arc::new(Channel {
        fence: binding.fence,
        send,
        urgent,
        waiters: Mutex::new(HashMap::new()),
        stops: PendingStops::default(),
        viewers: Some((viewer, Mutex::default())),
    });
    let (records, mut record_queue) = mpsc::channel::<String>(1);
    let (controls, control_queue) = mpsc::channel(32);
    let (priority_controls, priority_queue) = mpsc::channel(16);
    let (record_acks, mut record_replies) = mpsc::channel(1);
    let write = async {
        loop {
            let (frame, deadline) = tokio::select! {
                frame = channel.stops.next() => (frame, None),
                Some(frame) = urgent_frames.recv() => frame,
                Some(frame) = outgoing.recv() => frame,
                Some(frame) = record_replies.recv() => (frame, None),
                Some((text, deadline)) = viewer_frames.recv() => {
                    transmit_text(&mut sink, text, Some(deadline)).await?;
                    continue;
                }
                else => return Err(cluster::unavailable()),
            };
            transmit(&mut sink, frame, deadline).await?;
        }
    };
    let read = async {
        let mut partial = None;
        while let Some(message) = source.recv().await {
            let text = match message.map_err(|_| cluster::unavailable())? {
                Message::Text(text) => text,
                Message::Close(_) => break,
                _ => continue,
            };
            let started = Instant::now();
            if text.len() > MAX_CHANNEL_FRAME_BYTES {
                return Err(cluster::unavailable());
            }
            match decode_page::<Incoming>(&text).map_err(|_| cluster::unavailable())? {
                Incoming::Opened { .. } => return Err(cluster::unavailable()),
                message @ (Incoming::Prepared { .. } | Incoming::Refused { .. }) => {
                    let key = match &message {
                        Incoming::Prepared { request_id, .. }
                        | Incoming::Refused { request_id, .. } => request_id.clone(),
                        _ => unreachable!(),
                    };
                    channel.answer(&key, message);
                }
                Incoming::RecordPart { first, last, text } => {
                    if let Some(complete) = record_part(&mut partial, first, last, &text)? {
                        // No ACK on overload. The Runner retries from the committed cursor.
                        let _ = records.try_send(complete);
                    }
                }
                Incoming::Conversation { frame }
                    if matches!(frame.message, FromRunner::Viewed { .. }) =>
                {
                    if frame.identity.fence != binding.fence
                        || frame.identity.installation_id != binding.installation
                    {
                        return Err(cluster::unavailable());
                    }
                    let FromRunner::Viewed { request_id, event } = frame.message else {
                        unreachable!();
                    };
                    if let Some((_, waiters)) = &channel.viewers {
                        Channel::answer_on(
                            waiters,
                            &request_id,
                            Incoming::Conversation {
                                frame: Frame {
                                    identity: frame.identity,
                                    message: FromRunner::Viewed {
                                        request_id: request_id.clone(),
                                        event,
                                    },
                                },
                            },
                        );
                    }
                }
                frame => {
                    let priority = match &frame {
                        Incoming::Conversation { frame } => {
                            if frame.identity.fence != binding.fence
                                || frame.identity.installation_id != binding.installation
                                || is_record(&frame.message)
                            {
                                return Err(cluster::unavailable());
                            }
                            match frame.message {
                                FromRunner::RightsCheck { .. }
                                    if priority_controls.capacity() <= 8 =>
                                {
                                    continue;
                                }
                                FromRunner::Exit {
                                    proof: ExitProof::Confirmed,
                                    ..
                                } => return Err(cluster::unavailable()),
                                FromRunner::Exit { .. } | FromRunner::RightsCheck { .. } => true,
                                FromRunner::AdmissionCheck { .. }
                                | FromRunner::Presence { .. }
                                | FromRunner::Inventory { .. }
                                | FromRunner::InventoryResult { .. }
                                | FromRunner::AttachResult { .. }
                                | FromRunner::Sealed { .. } => false,
                                _ => return Err(cluster::unavailable()),
                            }
                        }
                        Incoming::NativeClaims { .. } => false,
                        _ => return Err(cluster::unavailable()),
                    };
                    let queue = if priority {
                        &priority_controls
                    } else {
                        &controls
                    };
                    let _ = queue.try_send((started, frame));
                }
            }
        }
        Err(cluster::unavailable())
    };
    let handle_control = |(started, message): (Instant, Incoming)| {
        let channel = &channel;
        async move {
            match message {
                Incoming::NativeClaims { request_id, ids } => {
                    let ids = ids
                        .iter()
                        .map(|id| uuid::Uuid::parse_str(id))
                        .collect::<std::result::Result<_, _>>()
                        .map_err(|_| cluster::unavailable())?;
                    let Ok(Ok(ids)) = timeout(ANSWER_TIME, native_claims(s, &binding, ids)).await
                    else {
                        return Ok(());
                    };
                    let ids = ids.into_iter().map(|id| id.to_string()).collect();
                    let _ = channel.send(Outgoing::NativeClaimed { request_id, ids });
                }
                Incoming::Conversation { frame } => {
                    let Frame { identity, message } = frame;
                    if is_record(&message) {
                        return Err(cluster::unavailable());
                    }
                    if identity.fence != binding.fence
                        || identity.installation_id != binding.installation
                    {
                        return Err(cluster::unavailable());
                    }
                    if let FromRunner::Sealed { ref request_id, .. } = message {
                        let key = request_id.clone();
                        channel.answer(
                            &key,
                            Incoming::Conversation {
                                frame: Frame { identity, message },
                            },
                        );
                        return Ok(());
                    }
                    let reconciled = match &message {
                        FromRunner::InventoryResult { request_id, .. }
                        | FromRunner::AttachResult {
                            connection_id: request_id,
                            ..
                        } => Some((request_id.clone(), message.clone())),
                        _ => None,
                    };
                    let check_rights = matches!(message, FromRunner::RightsCheck { .. });
                    let deadline = if check_rights {
                        started + crate::terminal_conversations::stream::CHECK_LIFE
                    } else {
                        started + ANSWER_TIME
                    };
                    let Ok(Ok(response)) = timeout_at(deadline, async {
                        if matches!(
                            message,
                            FromRunner::RightsCheck { .. } | FromRunner::AdmissionCheck { .. }
                        ) && !cluster::servers_advertise_terminal(s)
                            .await
                            .unwrap_or(false)
                        {
                            return Ok(match message {
                                FromRunner::RightsCheck { challenge } => Some(ToRunner::Rights {
                                    challenge,
                                    verdict: RightsVerdict::Unknown,
                                }),
                                _ => None,
                            });
                        }
                        rights_or_commit(s, &binding, started, &identity, message).await
                    })
                    .await
                    else {
                        return Ok(());
                    };
                    if let Some(message) = response {
                        let deadline = check_rights.then_some(deadline);
                        let _ = channel.send_before(
                            Outgoing::Conversation {
                                frame: Frame {
                                    identity: identity.clone(),
                                    message,
                                },
                                reservation: None,
                                record_cursor: None,
                            },
                            deadline,
                        );
                    }
                    if let Some((key, message)) = reconciled {
                        channel.answer(
                            &key,
                            Incoming::Conversation {
                                frame: Frame { identity, message },
                            },
                        );
                    }
                }
                _ => return Err(cluster::unavailable()),
            }
            Ok::<_, ApiError>(())
        }
    };
    let frames = |queue: mpsc::Receiver<(Instant, Incoming)>| {
        futures::stream::unfold(queue, |mut queue| async {
            queue.recv().await.map(|frame| (Ok(frame), queue))
        })
    };
    let control = frames(control_queue).try_for_each_concurrent(16, handle_control);
    let priority_control = frames(priority_queue).try_for_each_concurrent(8, handle_control);
    let record = async {
        while let Some(text) = record_queue.recv().await {
            let decoded = tokio::task::spawn_blocking(move || decode_page::<Incoming>(&text))
                .await
                .map_err(|_| cluster::unavailable())?
                .map_err(|_| cluster::unavailable())?;
            let Incoming::Conversation {
                frame: Frame { identity, message },
            } = decoded
            else {
                return Err(cluster::unavailable());
            };
            if !is_record(&message)
                || identity.fence != binding.fence
                || identity.installation_id != binding.installation
            {
                return Err(cluster::unavailable());
            }
            let seal = matches!(message, FromRunner::RecordSeal { .. });
            if let Ok(Some(reply)) = committed(s, &binding, &identity, message).await {
                let message = if seal { ToRunner::RecordDone } else { reply };
                let _ = record_acks.try_send(Outgoing::Conversation {
                    frame: Frame { identity, message },
                    reservation: None,
                    record_cursor: None,
                });
            }
        }
        Err(cluster::unavailable())
    };
    let _published = Publication {
        peer: &peer.terminal,
        fence: binding.fence,
    };
    tokio::select! {
        result = read => result,
        result = write => result,
        result = control => result.and(Err(cluster::unavailable())),
        result = priority_control => result.and(Err(cluster::unavailable())),
        result = record => result,
        result = sweep(s, &binding, &channel, peer) => result,
    }
}

struct Publication<'a> {
    peer: &'a TerminalPeer,
    fence: u64,
}

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.peer.channel.lock()
            && slot
                .as_ref()
                .is_some_and(|channel| channel.fence == self.fence)
        {
            *slot = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{
        locks, sessions, terminal_conversations as tc, terminal_messages as lines,
    };
    use ferry_protocol::terminal_conversation::{RecordBlock, Role};
    use sea_orm::{PaginatorTrait, sea_query::Expr};

    fn test_peer(
        terminal: TerminalPeer,
        control: mpsc::Sender<ferry_protocol::Control>,
        owner: Option<cluster::Owner>,
    ) -> Arc<Live> {
        Arc::new(Live {
            terminal,
            owner,
            owner_revision: Default::default(),
            key_hash: "registration".into(),
            control,
            disconnect: tokio::sync::watch::channel(false).0,
            managed: false,
            installation_scope: None,
            supports_monitor: false,
            supports_agent: true,
            supports_agent_probe: false,
            supports_forward: false,
            supports_timezone: false,
            supports_process_timezone: false,
            supports_resource_policy: true,
            supports_agent_steer: false,
            supports_native_questions: false,
            supports_agent_live_output: false,
            supports_agent_codex_goal: false,
            supports_agent_worktree_result_diff: false,
            supports_agent_worktree_status: false,
            supports_agent_worktree_index: false,
            supports_claude_background: false,
            supports_agent_reconnect: false,
            supports_agent_worktree: true,
            supports_agent_worktree_recycle: false,
            supports_agent_worktree_evidence: true,
            supports_agent_worktree_search: false,
            installation_id: Some("install".into()),
            supports_native_sessions: true,
            version: "fixture".into(),
            ready: true.into(),
            failed_version: Default::default(),
            failed_reason: Default::default(),
            update_error: Default::default(),
        })
    }

    #[tokio::test]
    async fn terminal_review_disconnect_leaves_blocked_commit_to_finish() {
        use super::super::control::{read_control, with_terminal_task};
        let peer = Arc::new(TerminalPeer::new(true));
        let gate = Arc::clone(&peer.commits).read_owned().await;
        let (entered, started) = oneshot::channel();
        let (resume, blocked) = oneshot::channel();
        let (commit_done, finished) = oneshot::channel();
        let terminal = async move {
            finish_commit(gate, async move {
                entered.send(()).unwrap();
                blocked.await.unwrap();
                commit_done.send(()).unwrap();
                Ok(())
            })
            .await
            .unwrap();
        };
        let (wire, mut frames) = mpsc::channel(1);
        let mut request_read = None;
        let mut terminal_signal = None;
        let (inbox, _messages) = mpsc::channel(1);
        let disconnect = async {
            started.await.unwrap();
            wire.send(Ok(Message::Close(None))).await.unwrap();
        };
        let control = with_terminal_task(
            &peer,
            Some(terminal),
            read_control(
                cluster::SocketReader::Forwarded {
                    receive: &mut frames,
                    request_read: &mut request_read,
                    terminal: &mut terminal_signal,
                },
                inbox,
            ),
        );
        let (release_lease, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(control, disconnect)
        })
        .await
        .expect("disconnect did not bound its commit drain");
        assert!(
            !release_lease,
            "disconnect authorized releasing the owner lease"
        );
        assert!(
            peer.commits.try_write().is_err(),
            "commit guard was dropped"
        );
        assert!(peer.closed.load(std::sync::atomic::Ordering::Acquire));
        resume.send(()).unwrap();
        finished.await.unwrap();
        drop(
            timeout(Duration::from_secs(1), peer.commits.write())
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn terminal_review_standalone_registration_isolates_in_flight_commit() {
        use super::super::control::{isolate_registration, replace_registration};
        let host = "terminal-review-isolated-commit".to_owned();
        let peer = test_peer(TerminalPeer::new(true), mpsc::channel(1).0, None);
        let replacement = test_peer(TerminalPeer::new(true), mpsc::channel(1).0, None);
        let drain = Duration::from_millis(20);
        assert!(
            replace_registration(&host, &peer, true, drain)
                .await
                .unwrap()
                .is_none()
        );
        let gate = Arc::clone(&peer.terminal.commits).read_owned().await;
        let (entered, in_flight) = oneshot::channel();
        let (resume, blocked) = oneshot::channel();
        let commit = tokio::spawn(finish_commit(gate, async move {
            entered.send(()).unwrap();
            blocked.await.unwrap();
            Ok(())
        }));
        in_flight.await.unwrap();
        assert!(!peer.terminal.close(drain).await);
        let isolated = isolate_registration(host.clone(), peer.clone());
        assert!(
            replace_registration(&host, &replacement, true, drain)
                .await
                .is_err()
        );
        assert!(
            live()
                .get(&host)
                .is_some_and(|current| Arc::ptr_eq(current, &peer))
        );
        assert!(!isolated.is_finished());
        resume.send(()).unwrap();
        commit.await.unwrap().unwrap();
        isolated.await.unwrap();
        assert!(
            replace_registration(&host, &replacement, true, drain)
                .await
                .unwrap()
                .is_none()
        );
        live().remove(&host);
    }

    #[tokio::test]
    async fn terminal_review_stops_have_fifo_room_when_urgent_is_full() {
        let (_dir, _, row, binding, _) = setup().await;
        let (send, _normal) = mpsc::channel(1);
        let (urgent, _priority) = mpsc::channel(1);
        let channel = Channel {
            fence: binding.fence,
            send,
            urgent,
            waiters: Default::default(),
            stops: Default::default(),
            viewers: None,
        };
        channel
            .send(command(&binding, &row, ToRunner::ExitAck).unwrap())
            .unwrap();
        for id in 1..=9 {
            let mut row = row.clone();
            row.id = id;
            for _ in 0..2 {
                channel
                    .send(command(&binding, &row, ToRunner::Stop).unwrap())
                    .unwrap();
            }
        }
        for id in 1..=9 {
            let frame = timeout(Duration::from_secs(1), channel.stops.next())
                .await
                .unwrap();
            assert!(
                matches!(frame, Outgoing::Conversation { frame: Frame { identity, message: ToRunner::Stop }, .. } if identity.conversation_id == id)
            );
        }
        assert!(channel.stops.frames.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn terminal_review_sqlite_control_renewal_and_metrics_overlap_terminal_commit() {
        use super::super::control::{with_terminal_task, write_metrics};
        let (_dir, s, row, binding, _) = setup().await;
        let peer = Arc::new(TerminalPeer::new(true));
        let worker_peer = peer.clone();
        let worker_state = s.clone();
        let (locked, held) = oneshot::channel();
        let (start_writes, writes_started) = oneshot::channel();
        let (cancel_probe, mut cancelled) = oneshot::channel::<()>();
        let terminal = async move {
            let binding = Binding {
                peer: Some(&worker_peer),
                ..binding
            };
            let (tx, _guard) = binding
                .transaction(&worker_state, Some(binding.fence))
                .await
                .unwrap();
            locked.send(()).unwrap();
            writes_started.await.unwrap();
            // SQLite serializes its writers. The real terminal transaction
            // must keep running while both control writes wait for that writer.
            tokio::time::sleep(Duration::from_millis(100)).await;
            binding.commit(tx).await.unwrap();
            let _until_task_drops = cancel_probe;
            std::future::pending::<()>().await;
        };
        timeout(
            Duration::from_secs(3),
            with_terminal_task(&peer, Some(terminal), async {
                held.await.unwrap();
                let renewal = crate::lock::renew_live(&s.db, "runner-owner:1", "owner", 120_000);
                let metrics = write_metrics(
                    &s.db,
                    "1",
                    row.host_id.into(),
                    "registration",
                    Some(crate::cluster::nats_owner_condition("1", Some("owner"))),
                    "{}".into(),
                );
                tokio::pin!(renewal, metrics);
                assert!(futures::poll!(&mut renewal).is_pending());
                assert!(futures::poll!(&mut metrics).is_pending());
                start_writes.send(()).unwrap();
                let (renewed, metrics) = tokio::join!(renewal, metrics);
                assert_eq!(renewed.unwrap(), 1);
                metrics.unwrap();
            }),
        )
        .await
        .expect("control writes stopped polling the terminal transaction");
        assert!(
            matches!(
                cancelled.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            ),
            "control returned before joining terminal task"
        );
        let host = hosts::Entity::find_by_id(row.host_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(host.metrics, "{}");
    }
    #[tokio::test]
    #[ignore = "requires a fresh dedicated PostgreSQL database (TERMINAL_POSTGRES_TEST_URL)"]
    async fn terminal_review_postgres_control_writes_wait_for_terminal_commit() {
        use super::super::control::write_metrics;
        use sea_orm::{
            ConnectionTrait, Database, DatabaseBackend, IntoActiveModel, Statement,
            TransactionTrait,
        };
        use sea_orm_migration::MigratorTrait;

        async fn pid(conn: &impl ConnectionTrait) -> i32 {
            conn.query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT pg_backend_pid() AS pid",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "pid")
            .unwrap()
        }

        let Ok(url) = std::env::var("TERMINAL_POSTGRES_TEST_URL") else {
            eprintln!(
                "SKIP terminal PostgreSQL row-lock test: TERMINAL_POSTGRES_TEST_URL is unset"
            );
            return;
        };
        let db = Database::connect(url)
            .await
            .ok()
            .expect("cannot connect to terminal test database");
        assert_eq!(db.get_database_backend(), DatabaseBackend::Postgres);
        let empty: bool = db.query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT NOT EXISTS (SELECT FROM pg_tables WHERE schemaname = current_schema()) AS empty",
        )).await.unwrap().unwrap().try_get("", "empty").unwrap();
        assert!(
            empty,
            "TERMINAL_POSTGRES_TEST_URL must select a fresh dedicated database"
        );
        crate::migration::Migrator::up(&db, None).await.unwrap();

        let (_dir, mut s, row, binding, _) = setup().await;
        let workspace = crate::entities::workspaces::Entity::find_by_id(row.workspace_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let host = hosts::Entity::find_by_id(row.host_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        crate::entities::workspaces::Entity::insert(workspace.into_active_model())
            .exec(&db)
            .await
            .unwrap();
        hosts::Entity::insert(host.into_active_model())
            .exec(&db)
            .await
            .unwrap();
        assert!(
            crate::lock::acquire(&db, "runner-owner:1", "owner", crate::db::now(), 120_000)
                .await
                .unwrap()
        );
        Arc::get_mut(&mut s).unwrap().db = db;

        timeout(Duration::from_secs(12), async {
            let (terminal, _local) = binding.transaction(&s, Some(binding.fence)).await.unwrap();
            let terminal_pid = pid(&terminal).await;
            let renewal = s.db.begin().await.unwrap();
            let renewal_pid = pid(&renewal).await;
            let metrics = s.db.begin().await.unwrap();
            let metrics_pid = pid(&metrics).await;
            let inspect = s.db.begin().await.unwrap();
            let renewal = tokio::spawn(async move {
                assert_eq!(crate::lock::renew_live(&renewal, "runner-owner:1", "owner", 120_000)
                    .await.unwrap(), 1);
                renewal.commit().await.unwrap();
            });
            let metrics = tokio::spawn(async move {
                write_metrics(&metrics, "1", row.host_id.into(), "registration", Some(crate::cluster::nats_owner_condition("1", Some("owner"))), "{}".into())
                    .await.unwrap();
                metrics.commit().await.unwrap();
            });

            loop {
                let waits = inspect.query_one_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    "SELECT $1 = ANY(pg_blocking_pids($2)) AND $1 = ANY(pg_blocking_pids($3)) AS blocked",
                    [terminal_pid.into(), renewal_pid.into(), metrics_pid.into()],
                )).await.unwrap().unwrap();
                if waits.try_get::<bool>("", "blocked").unwrap() {
                    break;
                }
                assert!(!renewal.is_finished(), "renewal did not wait on the terminal transaction");
                assert!(!metrics.is_finished(), "metrics did not wait on the terminal transaction");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            binding.commit(terminal).await.unwrap();
            renewal.await.unwrap();
            metrics.await.unwrap();
            inspect.rollback().await.unwrap();
            let host = hosts::Entity::find_by_id(i64::from(binding.host))
                .one(&s.db).await.unwrap().unwrap();
            assert_eq!(host.metrics, "{}");
        }).await.expect("PostgreSQL did not report both row-lock waits or the writes did not finish after COMMIT");
    }

    #[tokio::test]
    async fn terminal_review_cluster_dial_back_claimed_on_another_node() {
        let Ok(url) = std::env::var("NATS_TEST_URL") else {
            eprintln!("SKIP terminal cluster dial-back: NATS_TEST_URL is unset");
            return;
        };
        let (dir, mut s, row, _, _) = setup().await;
        let namespace = format!("test_{}", uuid::Uuid::new_v4().simple());
        let a = cluster::Cluster::connect(&url, &namespace, 1, s.db.clone())
            .await
            .unwrap();
        let b = cluster::Cluster::connect(&url, &namespace, 1, s.db.clone())
            .await
            .unwrap();
        let host = row.host_id.to_string();
        crate::lock::release(&s.db, &format!("runner-owner:{host}"), "owner")
            .await
            .unwrap();
        Arc::get_mut(&mut s).unwrap().cluster = Some(a.clone());
        let (owner, revision) = a
            .acquire_owner(&s, &host, row.workspace_id.into(), "test-owner".into())
            .await
            .unwrap();
        let (control, mut inbox) = mpsc::channel(1);
        let peer = test_peer(TerminalPeer::new(true), control, Some(owner));
        let runner = async {
            let Some(ferry_protocol::Control::OpenSession { session, kind, .. }) =
                inbox.recv().await
            else {
                panic!("missing OpenSession")
            };
            assert_eq!(kind, ferry_protocol::SessionKind::TerminalConversation);
            assert!(b.claim_session(&session, "wrong-host").await.is_err());
            let mut socket = b.claim_session(&session, &host).await.unwrap();
            assert!(a.claim_session(&session, &host).await.is_err());
            socket
                .send(Message::Text("runner-ready".into()))
                .await
                .unwrap();
            socket
        };
        let (socket, _runner) = timeout(Duration::from_secs(8), async {
            tokio::join!(dial(&s, row.host_id.into(), &peer), runner)
        })
        .await
        .unwrap();
        let mut socket = socket.unwrap();
        assert!(
            matches!(socket.recv().await, Some(Ok(Message::Text(text))) if text.as_str() == "runner-ready")
        );
        a.release(&host, revision).await;
        drop(dir);
    }

    #[tokio::test]
    async fn terminal_review_lost_inventory_does_not_prevent_another_stop() {
        use sea_orm::IntoActiveModel;
        let (_dir, s, silent, binding, _) = setup().await;
        let mut responsive = silent.clone();
        responsive.id += 1;
        responsive.host_id = silent.host_id;
        responsive.request_id = "00000000-0000-7000-8000-000000000099".into();
        responsive.native_id = Some("00000000-0000-4000-8000-000000000099".into());
        tc::Entity::insert(responsive.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        let (control, _) = mpsc::channel(1);
        let peer = test_peer(TerminalPeer::new(true), control, None);
        let (send, mut normal) = mpsc::channel(16);
        let (urgent, _priority) = mpsc::channel(16);
        let channel = Arc::new(Channel {
            fence: binding.fence,
            send,
            urgent,
            waiters: Default::default(),
            stops: PendingStops::default(),
            viewers: None,
        });
        let runner = async {
            for _ in 0..2 {
                let (
                    Outgoing::Conversation {
                        frame:
                            Frame {
                                identity,
                                message: ToRunner::InventoryCheck { request_id },
                            },
                        ..
                    },
                    _,
                ) = timeout(Duration::from_secs(2), normal.recv())
                    .await
                    .unwrap()
                    .unwrap()
                else {
                    panic!("expected inventory")
                };
                if identity.conversation_id == responsive.id {
                    channel.answer(
                        &request_id.clone(),
                        Incoming::Conversation {
                            frame: Frame {
                                identity,
                                message: FromRunner::InventoryResult {
                                    request_id,
                                    state: Presence::Attached,
                                    proof: None,
                                },
                            },
                        },
                    );
                } else {
                    assert_eq!(identity.conversation_id, silent.id);
                }
            }
            timeout(ANSWER_TIME + Duration::from_secs(2), async {
                while !peer.terminal.opened() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("silent row prevented publication");
            store::stop(
                &s,
                binding.workspace,
                responsive.owner_id.into(),
                responsive.login_id.into(),
                responsive.id.into(),
                responsive.generation,
            )
            .await
            .unwrap();
            let Outgoing::Conversation {
                frame:
                    Frame {
                        identity,
                        message: ToRunner::Stop,
                    },
                ..
            } = timeout(Duration::from_secs(3), channel.stops.next())
                .await
                .unwrap()
            else {
                panic!("missing durable stop")
            };
            assert_eq!(identity.conversation_id, responsive.id);
        };
        tokio::select! {
            result = sweep(&s, &binding, &channel, &peer) => panic!("sweep closed: {:?}", result.err()),
            _ = runner => {}
        }
    }

    #[tokio::test]
    async fn terminal_review_admin_removed_during_seal_cannot_confirm() {
        use crate::entities::workspace_members;
        let (_dir, s, row, binding, _) = setup().await;
        store::stop(
            &s,
            binding.workspace,
            row.owner_id.into(),
            row.login_id.into(),
            row.id.into(),
            row.generation,
        )
        .await
        .unwrap();
        let (send, mut requests) = mpsc::channel(1);
        let channel = Channel {
            fence: binding.fence,
            urgent: send.clone(),
            send,
            waiters: Default::default(),
            stops: PendingStops::default(),
            viewers: None,
        };
        let runner = async {
            let (
                Outgoing::Conversation {
                    frame:
                        Frame {
                            identity,
                            message: ToRunner::Seal { request_id },
                        },
                    ..
                },
                _,
            ) = requests.recv().await.unwrap()
            else {
                panic!("missing Seal")
            };
            workspace_members::Entity::delete_by_id(row.owner_id)
                .exec(&s.db)
                .await
                .unwrap();
            channel.answer(
                &request_id.clone(),
                Incoming::Conversation {
                    frame: Frame {
                        identity,
                        message: FromRunner::Sealed {
                            request_id,
                            alive: false,
                        },
                    },
                },
            );
        };
        let (result, ()) = timeout(ANSWER_TIME + Duration::from_secs(2), async {
            tokio::join!(
                execute(
                    &s,
                    &binding,
                    &channel,
                    Operation::Confirm {
                        id: row.id.into(),
                        generation: row.generation,
                        actor: row.owner_id.into(),
                        login: row.login_id.into(),
                    }
                ),
                runner
            )
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().0, axum::http::StatusCode::NOT_FOUND);
        let saved = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.phase, "stopping");
        assert!(saved.exit_proof.is_none());
    }
    async fn setup() -> (
        tempfile::TempDir,
        AppState,
        tc::Model,
        Binding<'static>,
        Identity,
    ) {
        let (dir, s, row) = crate::terminal_conversations::api::tests::fixture().await;
        hosts::Entity::update_many()
            .col_expr(hosts::Column::RunnerKeyHash, Expr::value("registration"))
            .col_expr(hosts::Column::TerminalFence, Expr::value(10_i64))
            .filter(hosts::Column::Id.eq(row.host_id))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(
            crate::lock::acquire(&s.db, "runner-owner:1", "owner", crate::db::now(), 120_000)
                .await
                .unwrap()
        );
        let binding = Binding {
            workspace: row.workspace_id.into(),
            host: row.host_id.into(),
            installation: "install",
            registration: "registration",
            authority: Authority::Cluster("owner"),
            peer: None,
            fence: 10,
        };
        let identity = Identity {
            installation_id: row.installation_id.clone(),
            conversation_id: row.id,
            generation: row.generation as u64,
            fence: binding.fence,
            request_id: row.request_id.clone(),
        };
        (dir, s, row, binding, identity)
    }

    async fn report(
        s: &AppState,
        binding: &Binding<'_>,
        identity: &Identity,
        message: FromRunner,
    ) -> Result<Option<ToRunner>> {
        let text = Frame {
            identity: identity.clone(),
            message,
        }
        .encode()
        .unwrap();
        Ok(receive(s, binding, &text).await?.map(|frame| frame.message))
    }

    #[tokio::test]
    async fn terminal_relay_replacing_channel_invalidates_commits_under_same_owner() {
        let (_dir, s, row, binding, identity) = setup().await;
        let next = binding.allocate(&s).await.unwrap();
        assert_eq!(next.fence, binding.fence + 1);
        let message = FromRunner::Bound {
            file_key: "a".repeat(64),
        };
        assert!(
            report(&s, &binding, &identity, message.clone())
                .await
                .is_err()
        );
        let saved = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.file_key.is_none());
        let current = Identity {
            fence: next.fence,
            ..identity
        };
        assert!(matches!(
            report(&s, &next, &current, message).await.unwrap(),
            Some(ToRunner::RecordAck { .. })
        ));
    }

    async fn viewer_agent(db: &sea_orm::DatabaseConnection, row: &tc::Model, revision_id: i64) {
        use crate::entities::ai_agents;
        use sea_orm::IntoActiveModel;

        ai_agents::Entity::insert(
            ai_agents::Model {
                id: row.agent_id,
                model_profile_id: crate::agents::tests::test_cli_model(row.workspace_id, "claude"),
                workspace_id: row.workspace_id,
                name: "Agent".into(),
                avatar: None,
                role: String::new(),
                description: String::new(),
                runtime: "claude".into(),
                model: String::new(),
                host_id: row.host_id,
                owner_id: row.owner_id,
                cwd: row.cwd.clone(),
                system_prompt: String::new(),
                permission: "on_request".into(),
                visibility: "owner".into(),
                state: "enabled".into(),
                revision_id,
                version: 1,
                created_at: 0,
                updated_at: 0,
            }
            .into_active_model(),
        )
        .exec(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn terminal_stream_expired_creator_login_stops_without_a_viewer() {
        let (_dir, s, row, binding, identity) = setup().await;
        viewer_agent(&s.db, &row, row.revision_id).await;
        tc::Entity::update_many()
            .col_expr(tc::Column::Phase, Expr::value("running"))
            .filter(tc::Column::Id.eq(row.id))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(matches!(
            report(
                &s,
                &binding,
                &identity,
                FromRunner::RightsCheck {
                    challenge: "before-expiry".into(),
                }
            )
            .await
            .unwrap(),
            Some(ToRunner::Rights {
                verdict: RightsVerdict::Allowed,
                ..
            })
        ));
        sessions::Entity::update_many()
            .col_expr(sessions::Column::ExpiresAt, Expr::value(1_i64))
            .filter(sessions::Column::Id.eq(row.login_id))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            report(
                &s,
                &binding,
                &identity,
                FromRunner::RightsCheck {
                    challenge: "check-without-a-viewer".into(),
                }
            )
            .await
            .unwrap(),
            Some(ToRunner::Rights {
                challenge: "check-without-a-viewer".into(),
                verdict: RightsVerdict::Revoked,
            }),
        );
        let stopped = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stopped.phase, "stopping");
    }

    #[tokio::test]
    async fn terminal_stream_node_change_does_not_forward_old_input() {
        use crate::entities::worker_ids;
        use ferry_protocol::terminal_conversation::{ClientMessage, ViewerEvent};
        use sea_orm::IntoActiveModel;

        let Ok(url) = std::env::var("NATS_TEST_URL") else {
            eprintln!("SKIP terminal viewer handover: NATS_TEST_URL is unset");
            return;
        };
        let (dir, mut owner_state, row, _, _) = setup().await;
        let db = owner_state.db.clone();
        let namespace = format!("test_{}", uuid::Uuid::new_v4().simple());
        let mut old = cluster::Cluster::connect(&url, &namespace, 1, db.clone())
            .await
            .unwrap();
        let mut next = cluster::Cluster::connect(&url, &namespace, 1, db.clone())
            .await
            .unwrap();
        Arc::get_mut(&mut old).unwrap().test_terminal = true;
        Arc::get_mut(&mut next).unwrap().test_terminal = true;
        Arc::get_mut(&mut owner_state).unwrap().cluster = Some(next.clone());
        let browser = Arc::new(crate::state::State {
            ids: owner_state.ids.clone(),
            db: db.clone(),
            data_dir: dir.path().into(),
            instance_id: "terminal-browser-node".into(),
            server_mode: false,
            secure_cookie: false,
            bind: "127.0.0.1:0".parse().unwrap(),
            vault: crate::vault::Vault::open(dir.path(), false).unwrap(),
            conversation_changed: Default::default(),
            host_monitor: Default::default(),
            geoip: Default::default(),
            scheduler: Default::default(),
            monitor: Default::default(),
            cluster: Some(old.clone()),
        });
        for (index, instance) in [&browser.instance_id, &owner_state.instance_id]
            .into_iter()
            .enumerate()
        {
            worker_ids::Entity::insert(
                worker_ids::Model {
                    worker_id: (index + 1) as i64,
                    instance_id: instance.clone(),
                    heartbeat_at: crate::db::now(),
                    info: Some(r#"{"terminal_v1":true}"#.into()),
                }
                .into_active_model(),
            )
            .exec(&db)
            .await
            .unwrap();
        }
        viewer_agent(&db, &row, row.revision_id).await;
        tc::Entity::update_many()
            .col_expr(tc::Column::Phase, Expr::value("running"))
            .filter(tc::Column::Id.eq(row.id))
            .exec(&db)
            .await
            .unwrap();
        let host = row.host_id.to_string();
        let workspace = row.workspace_id.into();
        crate::lock::release(&db, &format!("runner-owner:{host}"), "owner")
            .await
            .unwrap();
        let (former, revision) = old
            .acquire_owner(&browser, &host, workspace, "former".into())
            .await
            .unwrap();
        let connection_id = uuid::Uuid::new_v4().to_string();
        let input = |fence| Operation::View {
            actor: row.owner_id.into(),
            login: row.login_id.into(),
            id: row.id.into(),
            generation: row.generation as u64,
            fence: Some(fence),
            connection_id: connection_id.clone(),
            action: ViewerAction::Client {
                message: ClientMessage::Input {
                    generation: row.generation as u64,
                    epoch: 1,
                    seq: 1,
                    text: "x".into(),
                },
            },
        };
        let waiting_input = input(10);
        old.release(&host, revision).await;
        crate::lock::release(&db, &format!("runner-owner:{host}"), &former.fence)
            .await
            .unwrap();
        let (mut owner, revision) = next
            .acquire_owner(&owner_state, &host, workspace, "next".into())
            .await
            .unwrap();
        owner.info = Some(serde_json::from_value(serde_json::json!({
            "ready": true, "managed": false, "version": "fixture",
            "terminal_v1": true, "terminal_installation_id": "install", "runner_registration": "registration"
        })).unwrap());
        let revision = next
            .renew_owner(&owner_state, &host, &owner, revision)
            .await
            .unwrap();
        hosts::Entity::update_many()
            .col_expr(hosts::Column::TerminalFence, Expr::value(11_i64))
            .filter(hosts::Column::Id.eq(row.host_id))
            .exec(&db)
            .await
            .unwrap();
        let (control, _control_frames) = mpsc::channel(1);
        let (send, _frames) = mpsc::channel(1);
        let (viewer_tx, mut viewer_rx) = mpsc::channel(1);
        let channel = Arc::new(Channel {
            fence: 11,
            urgent: send.clone(),
            send,
            waiters: Mutex::default(),
            stops: PendingStops::default(),
            viewers: Some((viewer_tx, Mutex::default())),
        });
        let terminal = TerminalPeer::new(true);
        *terminal.channel.lock().unwrap() = Some(channel.clone());
        let peer = test_peer(terminal, control, Some(owner.clone()));
        live().insert(host.clone(), peer);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let serving = tokio::spawn(next.clone().serve(owner_state, stopped));
        timeout(Duration::from_secs(5), async {
            while !next.confirmed_within(Duration::from_secs(15)) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the RPC server has acknowledged its heartbeat");
        let fake_runner = async {
            while let Some((text, _)) = viewer_rx.recv().await {
                let Outgoing::Conversation { frame, .. } = decode_page(&text).unwrap() else {
                    panic!("missing viewer input");
                };
                let ToRunner::View {
                    request_id, action, ..
                } = frame.message
                else {
                    panic!("missing view");
                };
                let event = if matches!(action, ViewerAction::Poll) {
                    // The earlier fence check passed and the Poll is already at the Runner.
                    hosts::Entity::update_many()
                        .col_expr(hosts::Column::TerminalFence, Expr::value(12_i64))
                        .filter(hosts::Column::Id.eq(row.host_id))
                        .exec(&db)
                        .await
                        .unwrap();
                    ViewerEvent::Check {
                        epoch: 1,
                        seq: 1,
                        challenge: "in-flight".into(),
                    }
                } else {
                    ViewerEvent::Idle
                };
                Channel::answer_on(
                    &channel.viewers.as_ref().unwrap().1,
                    &request_id,
                    Incoming::Conversation {
                        frame: Frame {
                            identity: frame.identity,
                            message: FromRunner::Viewed {
                                request_id: request_id.clone(),
                                event,
                            },
                        },
                    },
                );
            }
        };
        let requests = async {
            let host = row.host_id.into();
            let allowed = cluster::terminal_operation(&browser, workspace, host, input(11))
                .await
                .unwrap();
            assert_eq!(
                allowed.get("fence").and_then(serde_json::Value::as_u64),
                Some(11)
            );
            let stale = cluster::terminal_operation(&browser, workspace, host, waiting_input)
                .await
                .unwrap_err();
            assert_eq!(stale.0, axum::http::StatusCode::SERVICE_UNAVAILABLE);
            let check = Operation::View {
                actor: row.owner_id.into(),
                login: row.login_id.into(),
                id: row.id.into(),
                generation: row.generation as u64,
                fence: Some(11),
                connection_id: connection_id.clone(),
                action: ViewerAction::Poll,
            };
            let stale = cluster::terminal_operation(&browser, workspace, host, check)
                .await
                .unwrap_err();
            assert_eq!(stale.0, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        };
        tokio::select! {
            _ = fake_runner => panic!("viewer channel closed"),
            _ = requests => {}
        }
        live().remove(&host);
        stop.send(true).unwrap();
        serving.await.unwrap().unwrap();
        next.release(&host, revision).await;
    }

    #[tokio::test]
    async fn terminal_relay_conflict_is_unavailable_for_rights() {
        use crate::entities::ai_agents;
        use sea_orm::IntoActiveModel;

        let (_dir, s, row, binding, identity) = setup().await;
        ai_agents::Entity::insert(
            ai_agents::Model {
                id: row.agent_id,
                model_profile_id: crate::agents::tests::test_cli_model(1, "claude"),
                workspace_id: row.workspace_id,
                name: "Agent".into(),
                avatar: None,
                role: String::new(),
                description: String::new(),
                runtime: "claude".into(),
                model: String::new(),
                host_id: row.host_id,
                owner_id: row.owner_id,
                cwd: row.cwd.clone(),
                system_prompt: String::new(),
                permission: "on_request".into(),
                visibility: "owner".into(),
                state: "enabled".into(),
                revision_id: row.revision_id + 1,
                version: 2,
                created_at: 0,
                updated_at: 0,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        assert_eq!(
            report(
                &s,
                &binding,
                &identity,
                FromRunner::RightsCheck {
                    challenge: "rights".into()
                }
            )
            .await
            .unwrap(),
            Some(ToRunner::Rights {
                challenge: "rights".into(),
                verdict: RightsVerdict::Unknown
            }),
        );
        assert_eq!(
            report(
                &s,
                &binding,
                &identity,
                FromRunner::AdmissionCheck {
                    challenge: "start".into()
                }
            )
            .await
            .unwrap(),
            Some(ToRunner::Admission {
                challenge: "start".into(),
                permit: None
            }),
        );
        let saved = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.phase, "starting");
    }

    #[tokio::test]
    async fn terminal_relay_single_node_binds_to_current_registration() {
        use crate::entities::worker_ids;
        use sea_orm::IntoActiveModel;

        let (_dir, s, row, _, _) = setup().await;
        assert!(s.cluster.is_none());
        let host = 901_i64;
        let mut fixture = hosts::Entity::find_by_id(row.host_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        fixture.id = host;
        hosts::Entity::insert(fixture.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        worker_ids::Entity::insert(
            worker_ids::Model {
                worker_id: 1,
                instance_id: s.instance_id.clone(),
                heartbeat_at: crate::db::now(),
                info: Some(r#"{"terminal_v1":true}"#.into()),
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let (control, mut incoming) = mpsc::channel(1);
        let terminal = TerminalPeer::new(true);
        let (send, _socket) = mpsc::channel(1);
        *terminal.channel.lock().unwrap() = Some(Arc::new(Channel {
            fence: 10,
            urgent: send.clone(),
            send,
            waiters: Default::default(),
            stops: PendingStops::default(),
            viewers: None,
        }));
        let peer = test_peer(terminal, control, None);
        live().insert(host.to_string(), Arc::clone(&peer));
        let workspace = row.workspace_id.into();
        assert!(
            cluster::target_advertises_terminal(&s, workspace, host.into())
                .await
                .unwrap()
        );
        assert!(
            !cluster::target_advertises_terminal(&s, 2.into(), host.into())
                .await
                .unwrap()
        );
        let current = binding(&s, workspace, host.into(), &peer, 10).unwrap();
        assert_eq!(current.allocate(&s).await.unwrap().fence, 11);
        // Even an advertised peer receives no OpenSession in the production off state.
        assert!(serve(&s, workspace, host.into(), &peer).await.is_err());
        assert!(incoming.try_recv().is_err());
        live().remove(&host.to_string());
        assert!(current.allocate(&s).await.is_err());
    }

    #[test]
    fn terminal_relay_record_fragment_requires_start_and_respects_budget() {
        let mut partial = None;
        assert!(record_part(&mut partial, false, true, "body").is_err());
        assert!(
            record_part(&mut partial, true, false, "first")
                .unwrap()
                .is_none()
        );
        assert!(record_part(&mut partial, true, false, "duplicate").is_err());
        assert_eq!(
            record_part(&mut partial, false, true, "second")
                .unwrap()
                .as_deref(),
            Some("firstsecond")
        );
        partial = Some("a".repeat(MAX_FRAME_BYTES));
        assert!(record_part(&mut partial, false, true, "b").is_err());
    }

    #[tokio::test]
    async fn terminal_relay_rejects_replaced_lease_and_old_wire_fence() {
        let (_dir, s, row, binding, identity) = setup().await;
        let message = FromRunner::Bound {
            file_key: "f".repeat(64),
        };
        let mut old = identity.clone();
        old.fence -= 1;
        assert!(report(&s, &binding, &old, message.clone()).await.is_err());
        locks::Entity::update_many()
            .col_expr(locks::Column::Owner, Expr::value("replacement"))
            .filter(locks::Column::Name.eq("runner-owner:1"))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(
            report(&s, &binding, &identity, message.clone())
                .await
                .is_err()
        );
        assert!(
            tc::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .file_key
                .is_none()
        );
        let current = Binding {
            authority: Authority::Cluster("replacement"),
            ..binding
        };
        assert!(matches!(
            report(&s, &current, &identity, message).await.unwrap(),
            Some(ToRunner::RecordAck { .. })
        ));
    }

    #[tokio::test]
    async fn terminal_relay_retries_record_and_exit_after_lost_ack() {
        terminal_relay_record_and_exit(false).await;
    }

    #[tokio::test]
    async fn terminal_review_late_first_binding_stores_the_line_and_seal_after_exit() {
        terminal_relay_record_and_exit(true).await;
    }

    async fn terminal_relay_record_and_exit(exit_first: bool) {
        let (_dir, s, row, binding, identity) = setup().await;
        let exit = FromRunner::Exit {
            proof: ExitProof::JobEmpty,
            exit_code: Some(0),
        };
        if exit_first {
            assert_eq!(
                report(&s, &binding, &identity, exit.clone()).await.unwrap(),
                Some(ToRunner::ExitAck)
            );
            let waiting = tc::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (waiting.phase.as_str(), waiting.record_state.as_str()),
                ("ended", "waiting")
            );
        }
        let Some(ToRunner::RecordAck { cursor: before }) = report(
            &s,
            &binding,
            &identity,
            FromRunner::Bound {
                file_key: "f".repeat(64),
            },
        )
        .await
        .unwrap() else {
            panic!("missing bound ACK")
        };
        let after = ferry_protocol::terminal_conversation::Cursor {
            offset: 10,
            prefix_hash: Some("a".repeat(64)),
            file_key: before.file_key.clone(),
        };
        let source_uuid = "00000000-0000-4000-8000-000000000002".to_owned();
        let line = FromRunner::RecordLine {
            before,
            after: after.clone(),
            chain_head: Some(source_uuid.clone()),
            blocks: vec![RecordBlock {
                source_uuid,
                role: Role::User,
                body: "synthetic input".into(),
            }],
        };
        report(&s, &binding, &identity, line.clone()).await.unwrap();
        let saved = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(store::cursor(&saved), after);
        assert_eq!(
            report(&s, &binding, &identity, line).await.unwrap(),
            Some(ToRunner::RecordAck {
                cursor: after.clone()
            })
        );
        assert_eq!(
            lines::Entity::find()
                .filter(lines::Column::ConversationId.eq(row.id))
                .count(&s.db)
                .await
                .unwrap(),
            1
        );

        report(&s, &binding, &identity, exit.clone()).await.unwrap();
        let ended = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ended.phase, "ended");
        assert_eq!(ended.record_state, "reading");
        assert_eq!(
            report(&s, &binding, &identity, exit).await.unwrap(),
            Some(ToRunner::ExitAck)
        );
        assert_eq!(
            report(
                &s,
                &binding,
                &identity,
                FromRunner::RecordSeal {
                    cursor: after.clone(),
                    blocked_reason: None,
                }
            )
            .await
            .unwrap(),
            Some(ToRunner::RecordAck { cursor: after })
        );
        let complete = tc::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (complete.phase.as_str(), complete.record_state.as_str()),
            ("ended", "complete")
        );
    }

    #[tokio::test]
    async fn terminal_relay_expired_create_never_plans_start() {
        let (_dir, s, row, binding, identity) = setup().await;
        let plan_for = |explicit| {
            plan(
                &s,
                &binding,
                identity.clone(),
                explicit,
                "connection".into(),
            )
        };
        assert_eq!(
            plan_for(true).await.unwrap().unwrap().message,
            ToRunner::Start
        );
        tc::Entity::update_many()
            .col_expr(tc::Column::StartDeadline, Expr::value(1))
            .filter(tc::Column::Id.eq(row.id))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            plan_for(true).await.unwrap().unwrap().message,
            ToRunner::Inventory
        );
        assert_eq!(
            plan_for(false).await.unwrap().unwrap().message,
            ToRunner::Inventory
        );
        let unsealed = FromRunner::Inventory {
            state: Presence::ProvenAbsent,
            proof: Some(ExitProof::NeverStarted),
        };
        report(&s, &binding, &identity, unsealed).await.unwrap();
        assert_eq!(
            tc::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .phase,
            "starting"
        );
    }

    #[tokio::test]
    async fn terminal_relay_denial_persists_stop_but_unavailable_does_not() {
        let (_dir, s, row, binding, identity) = setup().await;
        let mut binding = binding;
        let challenge = FromRunner::RightsCheck {
            challenge: "challenge".into(),
        };
        sessions::Entity::delete_by_id(row.login_id)
            .exec(&s.db)
            .await
            .unwrap();
        binding.authority = Authority::Cluster("lost-lease");
        assert_eq!(
            report(&s, &binding, &identity, challenge.clone())
                .await
                .unwrap(),
            Some(ToRunner::Rights {
                challenge: "challenge".into(),
                verdict: RightsVerdict::Unknown
            })
        );
        assert_eq!(
            tc::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .phase,
            "starting"
        );
        binding.authority = Authority::Cluster("owner");
        assert_eq!(
            report(&s, &binding, &identity, challenge).await.unwrap(),
            Some(ToRunner::Rights {
                challenge: "challenge".into(),
                verdict: RightsVerdict::Revoked
            })
        );
        let late_attach = FromRunner::Presence {
            state: Presence::Attached,
            proof: None,
        };
        report(&s, &binding, &identity, late_attach).await.unwrap();
        let out = plan(&s, &binding, identity, true, "connection".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.message, ToRunner::Stop);
        assert_eq!(
            tc::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .phase,
            "stopping"
        );
    }

    #[tokio::test]
    async fn terminal_relay_late_exit_for_wrong_generation_cannot_settle_stop() {
        let (_dir, s, row, binding, identity) = setup().await;
        store::stop(
            &s,
            row.workspace_id.into(),
            row.owner_id.into(),
            row.login_id.into(),
            row.id.into(),
            row.generation,
        )
        .await
        .unwrap();
        let mut stale = identity.clone();
        stale.generation += 1;
        let exit = FromRunner::Exit {
            proof: ExitProof::NeverStarted,
            exit_code: None,
        };
        assert!(report(&s, &binding, &stale, exit.clone()).await.is_err());
        assert_eq!(
            tc::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .phase,
            "stopping"
        );
        assert_eq!(
            report(&s, &binding, &identity, exit).await.unwrap(),
            Some(ToRunner::ExitAck)
        );
    }
}
