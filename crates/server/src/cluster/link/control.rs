use super::{Peer, State, Timing, lock, transport};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use ferry_protocol::resources::allows;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    time::{Instant, interval_at, timeout},
};

const FRAME_BYTES: usize = 256 * 1024;
const META_BYTES: usize = 4096;
/// Messages on their way at once; further ones wait for their turn.
const WINDOW: usize = 32;
/// Requests under way at once. Monitoring alone opens a session on every host
/// of a server at the same moment.
pub(super) const CALLS: usize = 1024;
/// Room for a sign of life and a cancellation of each of them: when this one
/// overflows the link ends.
const PRIORITY: usize = 4 * CALLS;
const FIRST: u8 = 1;
const LAST: u8 = 2;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Request { call: u64, sent_ms: i64 },
    Reply { call: u64 },
    Failure { call: u64, reason: String },
    Pulse { call: u64 },
    Cancel { call: u64 },
    Ack { transfer: u64 },
    Heartbeat { time_ms: i64 },
    Revoke { host: String, fence: String },
    Dispatch { worker: i64 },
    Wake { id: i64, state: bool },
}

struct Outgoing {
    transfer: u64,
    header: Vec<u8>,
    body: Bytes,
    offset: usize,
    acknowledged: Option<oneshot::Sender<()>>,
    _slot: OwnedSemaphorePermit,
}

enum Priority {
    Send(Kind),
    Acknowledged(u64),
}

pub(super) struct ReplyChannel {
    pub progress: watch::Sender<()>,
    pub result: oneshot::Sender<Result<Bytes>>,
}

pub(super) struct ReplyWait {
    progress: watch::Receiver<()>,
    result: oneshot::Receiver<Result<Bytes>>,
}

impl ReplyChannel {
    pub fn new() -> (Self, ReplyWait) {
        let (progress, pulses) = watch::channel(());
        let (result, reply) = oneshot::channel();
        (
            Self { progress, result },
            ReplyWait {
                progress: pulses,
                result: reply,
            },
        )
    }
}

impl ReplyWait {
    pub async fn reply(&mut self, idle: Duration) -> Result<Bytes> {
        loop {
            tokio::select! {
                biased;
                result = &mut self.result => return result.context("RPC response subscription closed")?,
                pulse = timeout(idle, self.progress.changed()) => {
                    if pulse.context("RPC response idle timeout")?.is_err() {
                        return (&mut self.result).await.context("RPC response subscription closed")?;
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Calls {
    closed: bool,
    awaiting: HashMap<u64, ReplyChannel>,
    serving: HashMap<u64, Option<oneshot::Sender<()>>>,
}

pub(super) struct Pipe {
    pub boot: String,
    data: mpsc::Sender<Outgoing>,
    priority: mpsc::Sender<Priority>,
    slots: Arc<Semaphore>,
    next: AtomicU64,
    calls: Mutex<Calls>,
    stopped: watch::Sender<bool>,
}

impl Pipe {
    fn new(
        boot: String,
    ) -> (
        Arc<Self>,
        mpsc::Receiver<Outgoing>,
        mpsc::Receiver<Priority>,
    ) {
        let (data, data_rx) = mpsc::channel(WINDOW);
        let (priority, priority_rx) = mpsc::channel(PRIORITY);
        let pipe = Arc::new(Self {
            boot,
            data,
            priority,
            slots: Arc::new(Semaphore::new(WINDOW)),
            next: AtomicU64::new(1),
            calls: Mutex::default(),
            stopped: watch::channel(false).0,
        });
        (pipe, data_rx, priority_rx)
    }

    pub fn send(&self, kind: Kind, body: Bytes, limit: Option<u64>) -> Result<()> {
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .context("link data queue is full or closed")?;
        self.enqueue(slot, kind, body, limit, None)
    }

    /// For what somebody waits for: takes its turn instead of failing.
    pub async fn send_in_turn(&self, kind: Kind, body: Bytes, limit: Option<u64>) -> Result<()> {
        let slot = self.slots.clone().acquire_owned().await;
        self.enqueue(slot.context("control link ended")?, kind, body, limit, None)
    }

    /// The last frame acknowledgement also bounds RPC draining at shutdown.
    pub async fn send_reply(&self, call: u64, body: Bytes, limit: Option<u64>) -> Result<()> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .context("control link ended")?;
        let (send, received) = oneshot::channel();
        self.enqueue(slot, Kind::Reply { call }, body, limit, Some(send))?;
        received.await.context("reply was not acknowledged")
    }

    /// For what may get lost: leaves room for everything else.
    pub fn send_if_idle(&self, kind: Kind, body: Bytes, limit: Option<u64>) -> Result<()> {
        ensure!(
            self.slots.available_permits() > WINDOW / 2,
            "link data queue is busy"
        );
        self.send(kind, body, limit)
    }

    fn enqueue(
        &self,
        slot: OwnedSemaphorePermit,
        kind: Kind,
        body: Bytes,
        limit: Option<u64>,
        acknowledged: Option<oneshot::Sender<()>>,
    ) -> Result<()> {
        ensure!(allows(limit, body.len()), "link message exceeds size limit");
        let header = metadata(&kind)?;
        let transfer = self.next.fetch_add(1, Ordering::Relaxed);
        self.data
            .try_send(Outgoing {
                transfer,
                header,
                body,
                offset: 0,
                acknowledged,
                _slot: slot,
            })
            .map_err(|_| anyhow::anyhow!("link data queue is full or closed"))
    }

    pub fn priority(&self, kind: Kind) {
        self.queue_priority(Priority::Send(kind));
    }

    fn queue_priority(&self, entry: Priority) {
        if self.priority.try_send(entry).is_err() {
            self.end();
        }
    }

    pub fn end(&self) {
        let mut calls = lock(&self.calls);
        calls.closed = true;
        self.stopped.send_replace(true);
        calls.awaiting.clear();
        calls.serving.clear();
        self.slots.close();
    }

    pub async fn request(
        self: &Arc<Self>,
        body: Bytes,
        sent_ms: i64,
        limit: Option<u64>,
    ) -> Result<Call> {
        let call = self.next.fetch_add(1, Ordering::Relaxed);
        let (waiter, reply) = ReplyChannel::new();
        {
            let mut calls = lock(&self.calls);
            ensure!(!calls.closed, "control link ended");
            ensure!(
                calls.awaiting.len() < CALLS,
                "too many outstanding requests"
            );
            calls.awaiting.insert(call, waiter);
        }
        // Held while waiting, so that a caller who leaves is forgotten.
        let mut request = Call {
            call,
            pipe: self.clone(),
            reply,
            sent: false,
        };
        self.send_in_turn(Kind::Request { call, sent_ms }, body, limit)
            .await?;
        request.sent = true;
        Ok(request)
    }

    fn complete(&self, call: u64, response: Result<Bytes>) {
        if let Some(waiter) = lock(&self.calls).awaiting.remove(&call) {
            let _ = waiter.result.send(response);
        }
    }

    fn pulse(&self, call: u64) {
        if let Some(waiter) = lock(&self.calls).awaiting.get(&call) {
            waiter.progress.send_replace(());
        }
    }

    fn is_waiting(&self, call: u64) -> bool {
        lock(&self.calls).awaiting.contains_key(&call)
    }

    pub fn serving(self: &Arc<Self>, call: u64) -> Result<Serving> {
        let mut calls = lock(&self.calls);
        ensure!(
            !calls.closed && calls.serving.len() < CALLS,
            "RPC service is busy"
        );
        ensure!(!calls.serving.contains_key(&call), "duplicate RPC request");
        let (send, cancelled) = oneshot::channel();
        calls.serving.insert(call, Some(send));
        Ok(Serving {
            call,
            pipe: Arc::downgrade(self),
            cancelled,
        })
    }

    fn cancel(&self, call: u64) {
        if let Some(cancel) = lock(&self.calls)
            .serving
            .get_mut(&call)
            .and_then(Option::take)
        {
            let _ = cancel.send(());
        }
    }
}

pub(super) struct Call {
    call: u64,
    pipe: Arc<Pipe>,
    reply: ReplyWait,
    sent: bool,
}

impl Call {
    pub async fn reply(mut self, idle: Duration) -> Result<Bytes> {
        tokio::select! {
            biased;
            () = super::stopped(self.pipe.stopped.subscribe()) => bail!("control link ended"),
            reply = self.reply.reply(idle) => reply,
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let waiting = lock(&self.pipe.calls).awaiting.remove(&self.call).is_some();
        if waiting && self.sent {
            self.pipe.priority(Kind::Cancel { call: self.call });
        }
    }
}

pub(super) struct Serving {
    pub call: u64,
    pub pipe: std::sync::Weak<Pipe>,
    pub cancelled: oneshot::Receiver<()>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        if let Some(pipe) = self.pipe.upgrade() {
            lock(&pipe.calls).serving.remove(&self.call);
        }
    }
}

pub(super) async fn run(
    state: &Arc<State>,
    peer: &Arc<Peer>,
    stream: transport::Stream,
    boot: String,
    skew: i64,
) -> Result<()> {
    let (pipe, data, priority) = Pipe::new(boot);
    let mut connected = peer.attach(pipe.clone(), skew, state.timing)?;
    let (read, write) = tokio::io::split(stream);
    let result = tokio::select! {
        biased;
        () = super::stopped(peer.removed.subscribe()) => bail!("member removed"),
        () = super::stopped(pipe.stopped.subscribe()) => bail!("link priority queue closed or full"),
        result = reader(read, state, peer, &pipe) => result,
        result = writer(write, state, data, priority) => result,
    };
    // The idle timeout already consumed the session's disconnect grace.
    if let Some(idle) = result
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<ReadIdle>())
    {
        connected.offline_since = Some(idle.0);
    }
    result
}

fn metadata(kind: &Kind) -> Result<Vec<u8>> {
    let meta = serde_json::to_vec(kind)?;
    ensure!(
        meta.len() <= META_BYTES,
        "link message header exceeds size limit"
    );
    Ok(meta)
}

async fn write_frame(
    write: &mut (impl AsyncWrite + Unpin),
    transfer: u64,
    header: &[u8],
    body: &[u8],
    last: bool,
    idle: Duration,
) -> Result<()> {
    let first = !header.is_empty();
    let size = 9 + if first { 2 + header.len() } else { 0 } + body.len();
    let mut prefix = [0; 15];
    prefix[..4].copy_from_slice(&(size as u32).to_be_bytes());
    prefix[4..12].copy_from_slice(&transfer.to_be_bytes());
    prefix[12] = (u8::from(first) * FIRST) | (u8::from(last) * LAST);
    if first {
        prefix[13..].copy_from_slice(&(header.len() as u16).to_be_bytes());
    }
    write_progress(write, if first { &prefix[..] } else { &prefix[..13] }, idle).await?;
    write_progress(write, header, idle).await?;
    write_progress(write, body, idle).await?;
    timeout(idle, write.flush())
        .await
        .context("control flush timed out")??;
    Ok(())
}

async fn write_progress(
    write: &mut (impl AsyncWrite + Unpin),
    mut bytes: &[u8],
    idle: Duration,
) -> Result<()> {
    while !bytes.is_empty() {
        let used = timeout(idle, write.write(bytes))
            .await
            .context("control write timed out")??;
        ensure!(used != 0, "control link closed during write");
        bytes = &bytes[used..];
    }
    Ok(())
}

enum Next {
    Heartbeat,
    Priority(Priority),
    Data(Outgoing),
    Frame,
}

async fn writer(
    mut write: impl AsyncWrite + Unpin,
    state: &State,
    mut data: mpsc::Receiver<Outgoing>,
    mut priority: mpsc::Receiver<Priority>,
) -> Result<()> {
    let Timing {
        heartbeat, idle, ..
    } = state.timing;
    let mut pulse = interval_at(Instant::now() + heartbeat, heartbeat);
    pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ready = VecDeque::new();
    let mut unacknowledged: HashMap<u64, (Outgoing, Instant)> = HashMap::new();
    loop {
        let next = tokio::select! {
            biased;
            _ = pulse.tick() => Next::Heartbeat,
            command = priority.recv() => Next::Priority(command.context("priority queue closed")?),
            message = data.recv() => Next::Data(message.context("data queue closed")?),
            () = std::future::ready(()), if !ready.is_empty() => Next::Frame,
        };
        let kind = match next {
            Next::Heartbeat => {
                // An incomplete reply must never leave an assembly indefinitely.
                ensure!(
                    unacknowledged
                        .values()
                        .all(|(_, sent)| sent.elapsed() < idle),
                    "reply acknowledgement timed out"
                );
                Kind::Heartbeat {
                    time_ms: (state.identity.clock)(),
                }
            }
            Next::Priority(Priority::Send(kind)) => kind,
            Next::Priority(Priority::Acknowledged(transfer)) => {
                if let Some((mut message, _)) = unacknowledged.remove(&transfer) {
                    if message.offset < message.body.len() {
                        ready.push_back(message);
                    } else if let Some(acknowledged) = message.acknowledged.take() {
                        let _ = acknowledged.send(());
                    }
                }
                continue;
            }
            Next::Data(message) => {
                ready.push_back(message);
                continue;
            }
            Next::Frame => {
                let mut message: Outgoing = ready.pop_front().unwrap();
                let limit = state.limit();
                ensure!(
                    allows(limit, message.body.len()),
                    "link message exceeds current size limit"
                );
                let end = (message.offset + FRAME_BYTES).min(message.body.len());
                let last = end == message.body.len();
                let header = if message.offset == 0 {
                    &message.header[..]
                } else {
                    &[]
                };
                write_frame(
                    &mut write,
                    message.transfer,
                    header,
                    &message.body[message.offset..end],
                    last,
                    idle,
                )
                .await?;
                message.offset = end;
                if message.acknowledged.is_some() {
                    // Keep the queue permit until the last acknowledgement too.
                    unacknowledged.insert(message.transfer, (message, Instant::now()));
                } else if !last {
                    ready.push_back(message);
                }
                continue;
            }
        };
        write_frame(&mut write, 0, &metadata(&kind)?, &[], true, idle).await?;
    }
}

#[derive(Debug)]
struct ReadIdle(Instant);

impl std::fmt::Display for ReadIdle {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("control link idle timeout")
    }
}

impl std::error::Error for ReadIdle {}

async fn read_progress(
    read: &mut (impl AsyncRead + Unpin),
    mut target: &mut [u8],
    idle: Duration,
) -> Result<()> {
    while !target.is_empty() {
        let waiting_since = Instant::now();
        let read = timeout(idle, read.read(target))
            .await
            .map_err(|_| ReadIdle(waiting_since))??;
        ensure!(read != 0, "control link closed");
        target = &mut target[read..];
    }
    Ok(())
}

struct Assembly {
    kind: Kind,
    body: BytesMut,
    size: usize,
}

pub(super) async fn reader(
    mut read: impl AsyncRead + Unpin,
    state: &Arc<State>,
    peer: &Peer,
    pipe: &Arc<Pipe>,
) -> Result<()> {
    let mut partial: HashMap<u64, Assembly> = HashMap::new();
    let mut scratch = vec![0; FRAME_BYTES + META_BYTES + 11];
    let idle = state.timing.idle;
    loop {
        let mut length = [0; 4];
        read_progress(&mut read, &mut length, idle).await?;
        let size = u32::from_be_bytes(length) as usize;
        ensure!(
            (9..=scratch.len()).contains(&size),
            "invalid control frame length"
        );
        let frame = &mut scratch[..size];
        read_progress(&mut read, frame, idle).await?;
        let transfer = u64::from_be_bytes(frame[..8].try_into()?);
        let flags = frame[8];
        ensure!(flags & !(FIRST | LAST) == 0, "invalid control frame flags");
        let mut body = &frame[9..];
        let mut message = if flags & FIRST != 0 {
            ensure!(
                !partial.contains_key(&transfer),
                "duplicate control transfer"
            );
            let length = body.get(..2).context("missing frame header length")?;
            let length = u16::from_be_bytes(length.try_into()?) as usize;
            ensure!(
                length <= META_BYTES && length + 2 <= body.len(),
                "invalid control frame header length"
            );
            let kind = serde_json::from_slice(&body[2..length + 2])?;
            body = &body[length + 2..];
            Assembly {
                kind,
                body: BytesMut::new(),
                size: 0,
            }
        } else {
            partial
                .remove(&transfer)
                .context("unknown control transfer")?
        };

        let last = flags & LAST != 0;
        ensure!(
            body.len() <= FRAME_BYTES && (last || !body.is_empty()),
            "invalid control frame payload length"
        );
        message.size = message.size.saturating_add(body.len());
        ensure!(
            allows(state.limit(), message.size),
            "link message exceeds size limit"
        );
        let data = matches!(
            message.kind,
            Kind::Request { .. }
                | Kind::Reply { .. }
                | Kind::Revoke { .. }
                | Kind::Dispatch { .. }
                | Kind::Wake { .. }
        );
        if transfer == 0 {
            ensure!(
                !data && flags == (FIRST | LAST) && body.is_empty(),
                "invalid priority frame"
            );
        } else {
            ensure!(data, "invalid data frame");
        }
        let retain = if let Kind::Reply { call } = &message.kind {
            pipe.priority(Kind::Ack { transfer });
            if !last {
                pipe.pulse(*call);
            }
            pipe.is_waiting(*call)
        } else {
            true
        };
        if retain {
            message.body.extend_from_slice(body);
        }
        if last {
            receive(state, peer, pipe, message.kind, message.body.freeze())?;
        } else {
            ensure!(
                partial.len() < WINDOW,
                "too many incomplete control transfers"
            );
            partial.insert(transfer, message);
        }
    }
}

fn receive(
    state: &Arc<State>,
    peer: &Peer,
    pipe: &Arc<Pipe>,
    kind: Kind,
    body: Bytes,
) -> Result<()> {
    match kind {
        Kind::Heartbeat { time_ms } => {
            let now = (state.identity.clock)();
            peer.clock_difference(time_ms.saturating_sub(now));
            transport::skew(time_ms, now)?;
        }
        Kind::Ack { transfer } => pipe.queue_priority(Priority::Acknowledged(transfer)),
        Kind::Cancel { call } => pipe.cancel(call),
        Kind::Pulse { call } => pipe.pulse(call),
        Kind::Reply { call } => pipe.complete(call, Ok(body)),
        Kind::Failure { call, reason } => pipe.complete(call, Err(anyhow::anyhow!("{reason}"))),
        Kind::Request { call, sent_ms } => state.serve_remote(pipe, call, sent_ms, body),
        Kind::Revoke { host, fence } => state.receive_revocation(host, fence),
        Kind::Dispatch { worker } => {
            state.dispatches.publish(&worker, body);
        }
        Kind::Wake { id, state: full } => {
            state.wakes.publish(
                &(),
                (
                    id,
                    if full {
                        crate::state::WakeKind::State
                    } else {
                        crate::state::WakeKind::Event
                    },
                ),
            );
        }
    }
    Ok(())
}
