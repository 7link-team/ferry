//! Server-to-server transport over streams authenticated by the local node program.
mod control;
mod files;
mod session;
mod transport;

use super::{Socket, ownership::Node};
use crate::state::WakeKind;
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use control::{CALLS, Kind, Pipe, ReplyChannel, Serving};
use ferry_protocol::resources::allows;
use session::Sessions;
use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, interval_at, sleep},
};
use transport::{Hello, Purpose};

pub(crate) use session::ExpectedSession;
#[cfg(unix)]
pub(crate) use transport::UnixConnector;
pub(crate) use transport::{Connector, Stream};

const INCOMING: usize = 1024;
const SUBSCRIPTION: usize = 32;

#[derive(Clone, Copy)]
struct Timing {
    hello: Duration,
    heartbeat: Duration,
    idle: Duration,
    session: Duration,
    retry_min: Duration,
    retry_max: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            hello: Duration::from_secs(5),
            heartbeat: Duration::from_secs(5),
            idle: Duration::from_secs(15),
            session: Duration::from_secs(20),
            retry_min: Duration::from_millis(200),
            retry_max: Duration::from_secs(5),
        }
    }
}

struct Identity {
    id: String,
    held: Box<dyn Fn() -> bool + Send + Sync>,
    lost: watch::Receiver<bool>,
    clock: fn() -> i64,
    node: Option<std::sync::Weak<Node>>,
}

impl Identity {
    fn held(&self) -> bool {
        (self.held)() && !*self.lost.borrow() && self.lost.has_changed().is_ok()
    }
}

fn millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis().min(i64::MAX as u128) as i64,
        Err(error) => -(error.duration().as_millis().min(i64::MAX as u128) as i64),
    }
}

fn member(id: &str) -> Option<&str> {
    let (prefix, boot) = id.rsplit_once('.')?;
    (transport::valid_id(id) && transport::valid_id(prefix) && transport::valid_id(boot))
        .then_some(prefix)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

async fn stopped(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopped| *stopped).await;
}

#[derive(Clone, Debug)]
pub(crate) struct PeerStatus {
    pub connected_since_ms: Option<i64>,
    pub last_error: Option<String>,
    pub clock_difference_ms: Option<i64>,
    offline_since: Option<Instant>,
    last_long_gap_end: Option<Instant>,
}

struct Peer {
    member: String,
    inner: Mutex<Option<Arc<Pipe>>>,
    status: watch::Sender<PeerStatus>,
    removed: watch::Sender<bool>,
}

impl Peer {
    fn new(member: String) -> Self {
        Self {
            member,
            inner: Mutex::new(None),
            status: watch::channel(PeerStatus {
                connected_since_ms: None,
                last_error: None,
                clock_difference_ms: None,
                offline_since: Some(Instant::now()),
                last_long_gap_end: None,
            })
            .0,
            removed: watch::channel(false).0,
        }
    }

    fn pipe(&self) -> Option<Arc<Pipe>> {
        lock(&self.inner).clone()
    }

    /// The link, or the next one if it was lost a moment ago: a renewed
    /// certificate or a restart replaces it within seconds.
    async fn connected(&self, patience: Duration) -> Option<Arc<Pipe>> {
        let mut status = self.status.subscribe();
        loop {
            let offline = status.borrow_and_update().offline_since;
            if let Some(pipe) = self.pipe() {
                return Some(pipe);
            }
            let lost = offline?;
            tokio::time::timeout_at(lost + patience, status.changed())
                .await
                .ok()?
                .ok()?;
        }
    }

    fn attach(
        self: &Arc<Self>,
        pipe: Arc<Pipe>,
        difference: i64,
        timing: Timing,
    ) -> Result<Connected> {
        let mut current = lock(&self.inner);
        ensure!(!*self.removed.borrow(), "member removed");
        ensure!(current.is_none(), "a control link is already connected");
        *current = Some(pipe);
        self.status.send_modify(|status| {
            if status
                .offline_since
                .is_some_and(|start| start.elapsed() >= timing.idle)
            {
                status.last_long_gap_end = Some(Instant::now());
            }
            status.offline_since = None;
            status.connected_since_ms = Some(millis());
            status.clock_difference_ms = Some(difference);
        });
        Ok(Connected {
            peer: self.clone(),
            offline_since: None,
        })
    }

    fn error(&self, error: &anyhow::Error) {
        self.status.send_modify(|status| {
            status.last_error = Some(format!("{error:#}"));
            if let Some(skew) = error.downcast_ref::<transport::ClockSkew>() {
                status.clock_difference_ms = Some(skew.0);
            }
        });
    }

    fn clock_difference(&self, difference: i64) {
        self.status
            .send_modify(|status| status.clock_difference_ms = Some(difference));
    }
}

struct Connected {
    peer: Arc<Peer>,
    offline_since: Option<Instant>,
}

impl Drop for Connected {
    fn drop(&mut self) {
        let mut current = lock(&self.peer.inner);
        if let Some(pipe) = current.take() {
            pipe.end();
        }
        self.peer.status.send_modify(|status| {
            status.connected_since_ms = None;
            status.offline_since = Some(self.offline_since.unwrap_or_else(Instant::now));
        });
    }
}

type RpcFuture = Pin<Box<dyn Future<Output = Result<Bytes>> + Send>>;
struct Handler {
    call: Box<dyn Fn(Bytes) -> RpcFuture + Send + Sync>,
    _drain: mpsc::Sender<()>,
    cancelled: watch::Receiver<bool>,
}

pub(crate) struct Serve {
    handler: Arc<Mutex<Option<Arc<Handler>>>>,
    registration: std::sync::Weak<Handler>,
    drain: mpsc::Receiver<()>,
    cancel: watch::Sender<bool>,
}

impl Serve {
    pub(crate) async fn drain(&mut self) {
        self.unsubscribe();
        let _ = self.drain.recv().await;
    }

    fn unsubscribe(&self) {
        let mut handler = lock(&self.handler);
        if handler
            .as_ref()
            .is_some_and(|current| Arc::as_ptr(current) == self.registration.as_ptr())
        {
            handler.take();
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        self.unsubscribe();
        self.cancel.send_replace(true);
    }
}

enum ReplyTo {
    Local(ReplyChannel),
    Remote(Serving),
}

struct Job {
    handler: Arc<Handler>,
    body: Bytes,
    sent_ms: i64,
    clock_difference_ms: i64,
    reply: ReplyTo,
}

type Entries<K, T> = Arc<Mutex<Vec<(K, Arc<()>, mpsc::Sender<T>)>>>;

struct Subscribers<K, T>(Entries<K, T>);

impl<K: Eq, T: Clone> Subscribers<K, T> {
    fn subscribe(&self, key: K, stopped: &watch::Receiver<bool>) -> Subscription<K, T> {
        let (send, receive) = mpsc::channel(SUBSCRIPTION);
        let ticket = Arc::new(());
        {
            let mut entries = lock(&self.0);
            if !*stopped.borrow() {
                entries.push((key, ticket.clone(), send));
            }
        }
        Subscription {
            ticket,
            entries: self.0.clone(),
            receive,
        }
    }

    fn publish(&self, key: &K, value: T) {
        lock(&self.0).retain(|(topic, _, send)| {
            if topic == key {
                send.try_send(value.clone()).is_ok()
            } else {
                !send.is_closed()
            }
        });
    }
}

impl<K, T> Default for Subscribers<K, T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

pub(crate) struct Subscription<K, T> {
    ticket: Arc<()>,
    entries: Entries<K, T>,
    receive: mpsc::Receiver<T>,
}

impl<K, T> Subscription<K, T> {
    pub(crate) async fn recv(&mut self) -> Option<T> {
        self.receive.recv().await
    }
}

impl<K, T> Drop for Subscription<K, T> {
    fn drop(&mut self) {
        lock(&self.entries).retain(|(_, ticket, _)| !Arc::ptr_eq(ticket, &self.ticket));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Revocation {
    pub host: String,
    pub fence: String,
}

struct State {
    identity: Arc<Identity>,
    timing: Timing,
    limit: watch::Receiver<Option<u64>>,
    stop: watch::Receiver<bool>,
    connector: std::sync::Weak<dyn Connector>,
    peers: Mutex<HashMap<String, Arc<Peer>>>,
    handler: Arc<Mutex<Option<Arc<Handler>>>>,
    jobs: mpsc::Sender<Job>,
    sessions: Arc<Sessions>,
    files: files::Files,
    revocations: Subscribers<String, Revocation>,
    dispatches: Subscribers<i64, Bytes>,
    wakes: Subscribers<(), (i64, WakeKind)>,
}

impl State {
    fn limit(&self) -> Option<u64> {
        *self.limit.borrow()
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.identity.held() && !*self.stop.borrow(),
            "local node is no longer held"
        );
        Ok(())
    }

    fn connector(&self) -> Result<Arc<dyn Connector>> {
        self.connector.upgrade().context("link connector stopped")
    }

    fn shutdown(&self) {
        for pipe in self.connected() {
            pipe.end();
        }
        lock(&self.handler).take();
        lock(&self.revocations.0).clear();
        lock(&self.dispatches.0).clear();
        lock(&self.wakes.0).clear();
        self.sessions.shutdown();
    }

    fn peer(&self, member: &str) -> Result<Arc<Peer>> {
        lock(&self.peers)
            .get(member)
            .cloned()
            .context("unknown link member")
    }

    fn connected(&self) -> Vec<Arc<Pipe>> {
        lock(&self.peers)
            .values()
            .filter_map(|peer| peer.pipe())
            .collect()
    }

    fn receive_revocation(&self, host: String, fence: String) {
        self.sessions.revoke(&host, &fence);
        self.revocations.publish(
            &host,
            Revocation {
                host: host.clone(),
                fence,
            },
        );
    }

    fn serve_remote(&self, pipe: &Arc<Pipe>, call: u64, sent_ms: i64, body: Bytes) {
        let queued = (|| {
            self.check()?;
            let handler = lock(&self.handler)
                .clone()
                .context("RPC has no subscriber")?;
            let peer = self.peer(member(&pipe.boot).context("invalid peer boot")?)?;
            let clock_difference_ms = peer.status.borrow().clock_difference_ms.unwrap_or_default();
            self.jobs
                .try_send(Job {
                    handler,
                    body,
                    sent_ms,
                    clock_difference_ms,
                    reply: ReplyTo::Remote(pipe.serving(call)?),
                })
                .map_err(|_| anyhow::anyhow!("RPC service is busy"))?;
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(error) = queued {
            pipe.priority(Kind::Failure {
                call,
                reason: error.to_string(),
            });
        }
    }
}

pub(crate) struct Link {
    state: Arc<State>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Link {
    pub(crate) fn start(
        node: &Arc<Node>,
        connector: Arc<dyn Connector>,
        members: watch::Receiver<BTreeSet<String>>,
        limit: watch::Receiver<Option<u64>>,
    ) -> Result<Self> {
        let weak = Arc::downgrade(node);
        let identity = Identity {
            id: node.id().to_owned(),
            node: Some(weak.clone()),
            held: Box::new(move || weak.upgrade().is_some_and(|node| node.held())),
            lost: node.lost(),
            clock: millis,
        };
        Self::start_with(identity, connector, members, limit, Timing::default())
    }

    fn start_with(
        identity: Identity,
        connector: Arc<dyn Connector>,
        mut members: watch::Receiver<BTreeSet<String>>,
        limit: watch::Receiver<Option<u64>>,
        timing: Timing,
    ) -> Result<Self> {
        let our_member = member(&identity.id)
            .context("invalid local node id")?
            .to_owned();
        ensure!(identity.held(), "local node is no longer held");
        let (stop, stopped) = watch::channel(false);
        let (send, jobs) = mpsc::channel(CALLS);
        let initial = members
            .borrow_and_update()
            .iter()
            .filter(|id| **id != our_member)
            .map(|id| (id.clone(), Arc::new(Peer::new(id.clone()))))
            .collect();
        let state = Arc::new(State {
            identity: Arc::new(identity),
            timing,
            limit,
            connector: Arc::downgrade(&connector),
            stop: stopped,
            peers: Mutex::new(initial),
            handler: Arc::default(),
            jobs: send,
            sessions: Arc::default(),
            files: files::Files::default(),
            revocations: Subscribers::default(),
            dispatches: Subscribers::default(),
            wakes: Subscribers::default(),
        });
        let task = tokio::spawn(run(
            state.clone(),
            stop.clone(),
            connector,
            our_member,
            members,
            jobs,
        ));
        Ok(Self { state, stop, task })
    }

    pub(crate) fn serve<F, Fut>(&self, handler: F) -> Result<Serve>
    where
        F: Fn(Bytes) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Bytes>> + Send + 'static,
    {
        self.state.check()?;
        let mut entry = lock(&self.state.handler);
        ensure!(entry.is_none(), "RPC service is already subscribed");
        let (draining, drain) = mpsc::channel(1);
        let (cancel, cancelled) = watch::channel(false);
        let handler = Arc::new(Handler {
            call: Box::new(move |bytes| Box::pin(handler(bytes))),
            _drain: draining,
            cancelled,
        });
        let registration = Arc::downgrade(&handler);
        *entry = Some(handler);
        Ok(Serve {
            handler: self.state.handler.clone(),
            registration,
            drain,
            cancel,
        })
    }

    pub(crate) async fn rpc(&self, node: &str, body: Bytes) -> Result<Bytes> {
        self.rpc_at(node, body, (self.state.identity.clock)()).await
    }

    async fn rpc_at(&self, node: &str, body: Bytes, sent_ms: i64) -> Result<Bytes> {
        let state = &self.state;
        state.check()?;
        let limit = state.limit();
        ensure!(allows(limit, body.len()), "link message exceeds size limit");
        if node == state.identity.id {
            let handler = lock(&state.handler)
                .clone()
                .context("RPC has no subscriber")?;
            let (send, mut receive) = ReplyChannel::new();
            state
                .jobs
                .try_send(Job {
                    handler,
                    body,
                    sent_ms,
                    clock_difference_ms: 0,
                    reply: ReplyTo::Local(send),
                })
                .map_err(|_| anyhow::anyhow!("RPC service is busy"))?;
            return tokio::select! {
                biased;
                () = stopped(state.stop.clone()) => bail!("local node is no longer held"),
                result = receive.reply(state.timing.idle) => result,
            };
        }
        let peer = state.peer(member(node).context("invalid target node id")?)?;
        let pipe = peer
            .connected(state.timing.hello)
            .await
            .context("control link is disconnected")?;
        ensure!(pipe.boot == node, "target boot is no longer connected");
        let asking = async {
            let sending = pipe.request(body, sent_ms, limit);
            let call = tokio::time::timeout(state.timing.idle, sending)
                .await
                .context("control link is too busy")??;
            call.reply(state.timing.idle).await
        };
        tokio::select! {
            biased;
            () = stopped(state.stop.clone()) => bail!("local node is no longer held"),
            reply = asking => reply,
        }
    }

    pub(crate) fn revoke(&self, host: &str, fence: &str) -> Result<()> {
        self.state.check()?;
        self.state.receive_revocation(host.into(), fence.into());
        self.publish(
            || Kind::Revoke {
                host: host.into(),
                fence: fence.into(),
            },
            Bytes::new(),
        )
    }

    pub(crate) fn dispatch(&self, worker: i64, body: Bytes) -> Result<()> {
        self.state.check()?;
        ensure!(
            allows(self.state.limit(), body.len()),
            "link message exceeds size limit"
        );
        self.state.dispatches.publish(&worker, body.clone());
        self.publish(|| Kind::Dispatch { worker }, body)
    }

    pub(crate) fn wake(&self, id: i64, kind: WakeKind) {
        if self.state.check().is_ok() {
            self.state.wakes.publish(&(), (id, kind));
            for pipe in self.state.connected() {
                let wake = Kind::Wake {
                    id,
                    state: matches!(kind, WakeKind::State),
                };
                let _ = pipe.send_if_idle(wake, Bytes::new(), self.state.limit());
            }
        }
    }

    fn publish(&self, kind: impl Fn() -> Kind, body: Bytes) -> Result<()> {
        let limit = self.state.limit();
        let mut result = Ok(());
        for pipe in self.state.connected() {
            if let Err(error) = pipe.send(kind(), body.clone(), limit) {
                result = Err(error);
            }
        }
        result
    }

    pub(crate) fn subscribe_revocations(&self, host: &str) -> Subscription<String, Revocation> {
        self.state
            .revocations
            .subscribe(host.into(), &self.state.stop)
    }

    pub(crate) fn subscribe_dispatches(&self, worker: i64) -> Subscription<i64, Bytes> {
        self.state.dispatches.subscribe(worker, &self.state.stop)
    }

    pub(crate) fn subscribe_wakes(&self) -> Subscription<(), (i64, WakeKind)> {
        self.state.wakes.subscribe((), &self.state.stop)
    }

    #[cfg(test)]
    pub(crate) fn accepting(&self) -> bool {
        lock(&self.state.handler).is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_accepted_request(&self) -> bool {
        lock(&self.state.handler)
            .as_ref()
            .is_some_and(|handler| Arc::strong_count(handler) > 1)
    }

    pub(crate) fn status(&self) -> HashMap<String, PeerStatus> {
        lock(&self.state.peers)
            .iter()
            .map(|(member, peer)| (member.clone(), peer.status.borrow().clone()))
            .collect()
    }

    pub(crate) fn session_id(&self) -> String {
        format!(
            "{}.{}",
            self.state.identity.id,
            uuid::Uuid::new_v4().simple()
        )
    }

    pub(crate) fn expect(&self, id: &str, host: &str, fence: &str) -> Result<ExpectedSession> {
        self.state.check()?;
        session::expect(&self.state, id, host, fence)
    }

    pub(crate) async fn connect(&self, id: &str, host: &str, fence: &str) -> Result<Socket> {
        self.state.check()?;
        session::connect(&self.state, id, host, fence).await
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        self.state.shutdown();
        self.task.abort();
    }
}

async fn run(
    state: Arc<State>,
    stop: watch::Sender<bool>,
    connector: Arc<dyn Connector>,
    local: String,
    mut members: watch::Receiver<BTreeSet<String>>,
    mut jobs: mpsc::Receiver<Job>,
) {
    let mut outgoing = JoinSet::new();
    let mut incoming = JoinSet::new();
    let mut serving = JoinSet::new();
    for peer in lock(&state.peers).values() {
        dial_if_owner(&mut outgoing, &state, peer, &local);
    }
    let mut health = interval_at(
        Instant::now() + state.timing.heartbeat,
        state.timing.heartbeat,
    );
    let mut accept_after = Instant::now();
    loop {
        tokio::select! {
            () = stopped(state.identity.lost.clone()) => break,
            _ = health.tick() => if state.check().is_err() { break; },
            changed = members.changed() => {
                if changed.is_err() { break; }
                let mut peers = lock(&state.peers);
                let active = members.borrow_and_update();
                peers.retain(|member, peer| {
                    if !active.contains(member) {
                        let current = lock(&peer.inner);
                        peer.removed.send_replace(true);
                        if let Some(pipe) = &*current {
                            pipe.end();
                        }
                        return false;
                    }
                    true
                });
                for member in active.iter().filter(|id| **id != local) {
                    peers.entry(member.clone()).or_insert_with(|| {
                        let peer = Arc::new(Peer::new(member.clone()));
                        dial_if_owner(&mut outgoing, &state, &peer, &local);
                        peer
                    });
                }
            }
            _ = outgoing.join_next(), if !outgoing.is_empty() => {}
            _ = incoming.join_next(), if !incoming.is_empty() => {}
            _ = serving.join_next(), if !serving.is_empty() => {}
            job = jobs.recv(), if serving.len() < CALLS => {
                if let Some(job) = job {
                    serving.spawn(serve_job(state.clone(), job));
                }
            }
            call = async {
                tokio::time::sleep_until(accept_after).await;
                connector.accept().await
            }, if incoming.len() < INCOMING => match call {
                Ok((member, stream)) => {
                    incoming.spawn(accept(state.clone(), member, stream));
                }
                Err(_) => {
                    accept_after = Instant::now() + state.timing.retry_min;
                }
            }
        }
    }
    stop.send_replace(true);
    state.shutdown();
}

fn dial_if_owner(tasks: &mut JoinSet<()>, state: &Arc<State>, peer: &Arc<Peer>, local: &str) {
    if local.as_bytes() < peer.member.as_bytes() {
        tasks.spawn(dial_loop(state.clone(), peer.clone()));
    }
}

async fn dial_loop(state: Arc<State>, peer: Arc<Peer>) {
    let removed = stopped(peer.removed.subscribe());
    tokio::pin!(removed);
    let mut delay = state.timing.retry_min;
    loop {
        let start = Instant::now();
        let result = tokio::select! {
            biased;
            () = &mut removed => return,
            result = dial_control(&state, &peer) => result,
        };
        if let Err(error) = result {
            peer.error(&error);
        }
        // It was connected in between.
        if peer.status.borrow().offline_since > Some(start) {
            delay = state.timing.retry_min;
        }
        let lower = delay.mul_f64(0.75).max(state.timing.retry_min);
        let upper = delay.mul_f64(1.25).min(state.timing.retry_max);
        let wait = lower + (upper - lower).mul_f64(rand::random::<f64>());
        tokio::select! {
            () = &mut removed => return,
            _ = sleep(wait) => {}
        }
        delay = (delay * 2).min(state.timing.retry_max);
    }
}

async fn dial_control(state: &Arc<State>, peer: &Arc<Peer>) -> Result<()> {
    state.check()?;
    let (boot, mut stream) = state.connector()?.dial(&peer.member).await?;
    let ours = Hello::new(&state.identity, Some(boot.clone()), Purpose::Control);
    let (hello, skew) = transport::hello(
        &mut stream,
        Some(&ours),
        &state.identity,
        &peer.member,
        Some(&boot),
        &state.timing,
    )
    .await?;
    state.check()?;
    control::run(state, peer, stream, hello.node, skew).await
}

async fn accept(state: Arc<State>, member: String, stream: Stream) {
    let Ok(peer) = state.peer(&member) else {
        return;
    };
    if let Err(error) = accept_peer(&state, &peer, stream).await {
        peer.error(&error);
    }
}

async fn accept_peer(state: &Arc<State>, peer: &Arc<Peer>, mut stream: Stream) -> Result<()> {
    state.check()?;
    let (hello, skew) = transport::hello(
        &mut stream,
        None,
        &state.identity,
        &peer.member,
        None,
        &state.timing,
    )
    .await?;
    state.check()?;
    match hello.purpose {
        Purpose::Control => control::run(state, peer, stream, hello.node, skew).await,
        Purpose::File {
            write,
            repair,
            volume,
        } => files::accept(state, peer, stream, &hello.node, write, repair, &volume).await,
        Purpose::Session { id, host, fence } => {
            session::accept(state, peer, stream, &id, &host, &fence).await
        }
    }
}

async fn serve_job(state: Arc<State>, job: Job) {
    let age = (state.identity.clock)()
        .saturating_add(job.clock_difference_ms)
        .saturating_sub(job.sent_ms);
    let ready = state.check().and_then(|()| {
        ensure!(
            age <= state.timing.idle.as_millis() as i64,
            "RPC request expired"
        );
        Ok(())
    });
    let cancelled = stopped(job.handler.cancelled.clone());
    let answer = async {
        match job.reply {
            ReplyTo::Remote(remote) => {
                if let Err(error) = ready {
                    send_reply(&state, remote, Err(error)).await;
                } else {
                    serve_remote_job(&state, remote, (job.handler.call)(job.body)).await;
                }
            }
            ReplyTo::Local(send) => {
                let result = match ready {
                    Ok(()) => serve_local_job(&state, &send, (job.handler.call)(job.body)).await,
                    Err(error) => Err(error),
                };
                let _ = send.result.send(check_reply(&state, result));
            }
        }
    };
    tokio::select! {
        biased;
        () = cancelled => {}
        () = answer => {}
    }
}

async fn serve_local_job(
    state: &State,
    reply: &ReplyChannel,
    mut operation: RpcFuture,
) -> Result<Bytes> {
    let mut pulse = interval_at(
        Instant::now() + state.timing.heartbeat,
        state.timing.heartbeat,
    );
    pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            result = &mut operation => return result,
            _ = pulse.tick() => {
                let _ = reply.progress.send(());
            }
        }
    }
}

async fn serve_remote_job(state: &State, mut remote: Serving, mut operation: RpcFuture) {
    let mut pulse = interval_at(
        Instant::now() + state.timing.heartbeat,
        state.timing.heartbeat,
    );
    pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut waiting = true;
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut remote.cancelled, if waiting => waiting = false,
            reply = &mut operation => break reply,
            _ = pulse.tick(), if waiting => {
                if let Some(pipe) = remote.pipe.upgrade() {
                    pipe.priority(Kind::Pulse { call: remote.call });
                }
            }
        }
    };
    if waiting {
        send_reply(state, remote, result).await;
    }
}

fn check_reply(state: &State, result: Result<Bytes>) -> Result<Bytes> {
    let bytes = result?;
    ensure!(
        allows(state.limit(), bytes.len()),
        "RPC reply exceeds size limit"
    );
    Ok(bytes)
}

async fn send_reply(state: &State, remote: Serving, result: Result<Bytes>) {
    let Some(pipe) = remote.pipe.upgrade() else {
        return;
    };
    let result = match check_reply(state, result) {
        Ok(bytes) => pipe.send_reply(remote.call, bytes, state.limit()).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        let reason: String = error.to_string().chars().take(512).collect();
        pipe.priority(Kind::Failure {
            call: remote.call,
            reason,
        });
    }
}

#[cfg(test)]
pub(crate) mod tests;
