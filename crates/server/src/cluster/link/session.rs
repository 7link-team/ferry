use super::{
    Hello, Identity, Peer, Purpose, State, Stream, Timing, lock, member, stopped, transport,
};
use crate::cluster::{
    Forwarded, Socket, SocketSend,
    broker::{CLOSE_TAG, decode, encode},
};
use crate::hosts::runner::reservations::Lease;
use anyhow::{Context, Result, bail, ensure};
use axum::extract::ws::Message;
use ferry_protocol::resources::allows;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, duplex},
    sync::{mpsc, oneshot, watch},
    time::{Instant, interval_at, sleep_until, timeout_at},
};

const READ_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct Sessions {
    pending: Mutex<HashMap<String, Pending>>,
    active: Mutex<HashMap<(String, String), HashMap<u64, watch::Sender<bool>>>>,
    next: AtomicU64,
}

impl Sessions {
    pub fn shutdown(&self) {
        lock(&self.pending).clear();
        lock(&self.active).clear();
    }

    fn route(self: &Arc<Self>, host: &str, fence: &str) -> Route {
        let key = (host.to_owned(), fence.to_owned());
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let (send, revoked) = watch::channel(false);
        lock(&self.active)
            .entry(key.clone())
            .or_default()
            .insert(number, send);
        Route {
            sessions: Arc::downgrade(self),
            key,
            number,
            revoked,
        }
    }

    fn claim(&self, id: &str, host: &str, fence: &str) -> Result<Pending> {
        let mut sessions = lock(&self.pending);
        let pending = sessions
            .get(id)
            .context("session is not expected or was already accepted")?;
        ensure!(pending.route.key.0 == host, "session host does not match");
        ensure!(pending.route.key.1 == fence, "session fence does not match");
        ensure!(
            !*pending.route.revoked.borrow(),
            "session ownership was revoked"
        );
        ensure!(
            Instant::now() < pending.deadline && !pending.send.is_closed(),
            "session expectation expired"
        );
        Ok(sessions.remove(id).unwrap())
    }

    pub fn revoke(&self, host: &str, fence: &str) {
        if let Some(routes) = lock(&self.active).remove(&(host.to_owned(), fence.to_owned())) {
            for sender in routes.into_values() {
                sender.send_replace(true);
            }
        }
    }
}

struct Route {
    sessions: Weak<Sessions>,
    key: (String, String),
    number: u64,
    revoked: watch::Receiver<bool>,
}

impl Drop for Route {
    fn drop(&mut self) {
        let Some(sessions) = self.sessions.upgrade() else {
            return;
        };
        let mut active = lock(&sessions.active);
        if let Some(routes) = active.get_mut(&self.key) {
            routes.remove(&self.number);
            if routes.is_empty() {
                active.remove(&self.key);
            }
        }
    }
}

struct Pending {
    send: oneshot::Sender<Socket>,
    deadline: Instant,
    route: Route,
}

pub(crate) struct ExpectedSession {
    sessions: Weak<Sessions>,
    id: String,
    number: u64,
    deadline: Instant,
    stop: watch::Receiver<bool>,
    revoked: watch::Receiver<bool>,
    receive: oneshot::Receiver<Socket>,
}

impl ExpectedSession {
    pub(crate) async fn wait(mut self) -> Result<Socket> {
        tokio::select! {
            biased;
            () = stopped(self.stop.clone()) => bail!("local node is no longer held"),
            () = revoked(self.revoked.clone()) => bail!("session ownership was revoked"),
            result = timeout_at(self.deadline, &mut self.receive) => {
                result.context("session expectation expired")?.context("session expectation closed")
            }
        }
    }
}

impl Drop for ExpectedSession {
    fn drop(&mut self) {
        if let Some(sessions) = self.sessions.upgrade() {
            let mut pending = lock(&sessions.pending);
            if pending
                .get(&self.id)
                .is_some_and(|entry| entry.route.number == self.number)
            {
                pending.remove(&self.id);
            }
        }
    }
}

fn requester(id: &str) -> Result<&str> {
    let (node, nonce) = id.rsplit_once('.').context("invalid session id")?;
    ensure!(
        member(node).is_some() && transport::valid_id(nonce),
        "invalid session id"
    );
    Ok(node)
}

pub(super) fn expect(
    state: &Arc<State>,
    id: &str,
    host: &str,
    fence: &str,
) -> Result<ExpectedSession> {
    ensure!(
        requester(id)? == state.identity.id,
        "session names another requester"
    );
    let (send, receive) = oneshot::channel();
    let deadline = Instant::now() + state.timing.session;
    let route = state.sessions.route(host, fence);
    let expected = ExpectedSession {
        sessions: Arc::downgrade(&state.sessions),
        id: id.into(),
        number: route.number,
        deadline,
        stop: state.stop.clone(),
        revoked: route.revoked.clone(),
        receive,
    };
    let mut pending = lock(&state.sessions.pending);
    ensure!(!pending.contains_key(id), "session is already expected");
    pending.insert(
        id.into(),
        Pending {
            send,
            deadline,
            route,
        },
    );
    Ok(expected)
}

pub(super) async fn connect(
    state: &Arc<State>,
    id: &str,
    host: &str,
    fence: &str,
) -> Result<Socket> {
    let node = requester(id)?;
    let route = state.sessions.route(host, fence);
    if node == state.identity.id {
        let pending = state.sessions.claim(id, host, fence)?;
        let (left, right) = duplex(READ_BYTES);
        let requester = socket(state, None, Box::new(left), pending.route);
        pending
            .send
            .send(requester)
            .map_err(|_| anyhow::anyhow!("session expectation closed"))?;
        return Ok(socket(state, None, Box::new(right), route));
    }
    let peer = state.peer(member(node).context("invalid requester member")?)?;
    let deadline = Instant::now() + state.timing.session;
    let establish = async {
        // What has just cut the control link would cut this one, too.
        let _ = peer.connected(state.timing.hello).await;
        let (boot, mut stream) = state.connector()?.dial(&peer.member).await?;
        let ours = Hello::new(
            &state.identity,
            Some(node.into()),
            Purpose::Session {
                id: id.into(),
                host: host.into(),
                fence: fence.into(),
            },
        );
        transport::hello(
            &mut stream,
            Some(&ours),
            &state.identity,
            &peer.member,
            Some(&boot),
            &state.timing,
        )
        .await?;
        ensure!(boot == node, "requester boot is no longer connected");
        if let Some(reason) = transport::read_json::<Option<String>>(&mut stream).await? {
            bail!("session refused: {reason}");
        }
        Ok::<_, anyhow::Error>(stream)
    };
    let stream = tokio::select! {
        biased;
        () = stopped(state.stop.clone()) => bail!("local node is no longer held"),
        () = revoked(route.revoked.clone()) => bail!("session ownership was revoked"),
        () = control_lost(peer.clone(), state.timing.idle, Instant::now()) => bail!("session control link is disconnected"),
        result = timeout_at(deadline, establish) => result.context("session connection timed out")??,
    };
    state.check()?;
    ensure!(!*peer.removed.borrow(), "member removed");
    Ok(socket(state, Some(peer), stream, route))
}

pub(super) async fn accept(
    state: &Arc<State>,
    peer: &Arc<Peer>,
    mut stream: Stream,
    id: &str,
    host: &str,
    fence: &str,
) -> Result<()> {
    let pending = state.check().and_then(|()| {
        ensure!(!*peer.removed.borrow(), "member removed");
        state.sessions.claim(id, host, fence)
    });
    let reason = pending.as_ref().err().map(ToString::to_string);
    let deadline = pending
        .as_ref()
        .map_or(Instant::now() + state.timing.hello, |pending| {
            pending.deadline
        });
    timeout_at(deadline, transport::write_json(&mut stream, &reason))
        .await
        .context("sending session admission timed out")??;
    let pending = pending?;
    let endpoint = socket(state, Some(peer.clone()), stream, pending.route);
    pending
        .send
        .send(endpoint)
        .map_err(|_| anyhow::anyhow!("session expectation closed"))
}

async fn revoked(mut watch: watch::Receiver<bool>) {
    // A successful handoff moves the route into the Socket. Dropping a route
    // without a revocation must leave the expectation's result readable.
    if watch.wait_for(|revoked| *revoked).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn control_lost(peer: Arc<Peer>, idle: std::time::Duration, started: Instant) {
    let mut status = peer.status.subscribe();
    loop {
        let (offline, gap) = {
            let status = status.borrow_and_update();
            (status.offline_since, status.last_long_gap_end)
        };
        if gap.is_some_and(|end| end >= started) {
            return;
        }
        if let Some(since) = offline {
            tokio::select! {
                biased;
                _ = sleep_until(since + idle) => return,
                changed = status.changed() => if changed.is_err() { return; },
            }
        } else if status.changed().await.is_err() {
            return;
        }
    }
}

fn socket(state: &Arc<State>, peer: Option<Arc<Peer>>, stream: Stream, route: Route) -> Socket {
    let (send, outgoing) = mpsc::channel(1);
    let (incoming, receive) = mpsc::channel(1);
    let (request_read, demand) = mpsc::channel(1);
    let (stop, stopped) = watch::channel(false);
    let lease = Arc::new(Mutex::new(None));
    let (broken, terminal) = oneshot::channel();
    let socket_state = SocketState {
        identity: state.identity.clone(),
        timing: state.timing,
        limit: state.limit.clone(),
        stopped: state.stop.clone(),
    };
    let task = tokio::spawn(run_socket(
        socket_state,
        peer,
        stream,
        route,
        lease.clone(),
        stopped,
        incoming,
        demand,
        outgoing,
        broken,
    ));
    Socket::Forwarded(Forwarded {
        transport: "direct",
        send,
        receive,
        terminal: Some(terminal),
        request_read: Some((request_read, false)),
        _stop: stop,
        tasks: vec![task],
        lease,
    })
}

type Outgoing = mpsc::Receiver<SocketSend>;

struct SocketState {
    identity: Arc<Identity>,
    timing: Timing,
    limit: watch::Receiver<Option<u64>>,
    stopped: watch::Receiver<bool>,
}

impl SocketState {
    fn limit(&self) -> Option<u64> {
        *self.limit.borrow()
    }
}

async fn run_socket(
    state: SocketState,
    peer: Option<Arc<Peer>>,
    stream: Stream,
    route: Route,
    lease: Arc<Mutex<Option<Lease>>>,
    stop: watch::Receiver<bool>,
    incoming: mpsc::Sender<crate::error::Result<Message>>,
    demand: mpsc::Receiver<()>,
    outgoing: Outgoing,
    broken: oneshot::Sender<()>,
) {
    let result = {
        let (read, write) = tokio::io::split(stream);
        let started = Instant::now();
        let monitor = async {
            if let Some(peer) = peer {
                control_lost(peer, state.timing.idle, started).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let ownership = async {
            let Some(node) = state.identity.node.as_ref() else {
                return std::future::pending().await;
            };
            let mut pulse = interval_at(started + state.timing.heartbeat, state.timing.heartbeat);
            loop {
                pulse.tick().await;
                let Some(node) = node.upgrade() else { return };
                match node.owner(&route.key.0).await {
                    Ok(Some(owner)) if owner.fence == route.key.1 => {}
                    Err(error) if node.held() && super::super::database_unavailable(&error) => {}
                    _ => return,
                }
            }
        };
        let valid = async {
            let mut pulse = interval_at(started, state.timing.heartbeat);
            loop {
                pulse.tick().await;
                if !state.identity.held()
                    || lock(&lease).as_ref().is_some_and(|lease| !lease.valid())
                {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            () = stopped(stop) => return,
            () = stopped(state.stopped.clone()) => Err(anyhow::anyhow!("local node is no longer held")),
            () = stopped(route.revoked.clone()) => Err(anyhow::anyhow!("session ownership was revoked")),
            () = monitor => Err(anyhow::anyhow!("session control link is disconnected")),
            () = valid => Err(anyhow::anyhow!("session lease is no longer held")),
            () = ownership => Err(anyhow::anyhow!("session ownership is no longer held")),
            result = receive_messages(read, &state, &incoming, demand) => result,
            result = send_messages(write, &state, outgoing) => result,
        }
    };
    drop(route);
    if result.is_err() {
        let _ = broken.send(());
    }
}

async fn receive_messages(
    mut read: impl AsyncRead + Unpin,
    state: &SocketState,
    incoming: &mpsc::Sender<crate::error::Result<Message>>,
    mut demand: mpsc::Receiver<()>,
) -> Result<()> {
    let mut scratch = vec![0; READ_BYTES];
    loop {
        let length = usize::try_from(read.read_u64().await?)?;
        ensure!(
            length > 0 && allows(state.limit(), length),
            "session message exceeds size limit"
        );
        // Wait for the consumer before draining the transport into a message buffer.
        let tag = read.read_u8().await?;
        if tag != CLOSE_TAG || length != 1 {
            demand.recv().await.context("session receiver closed")?;
        }
        let permit = incoming
            .reserve()
            .await
            .context("session receiver closed")?;
        let mut body = vec![tag];
        while body.len() < length {
            let n = (length - body.len()).min(scratch.len());
            read.read_exact(&mut scratch[..n]).await?;
            ensure!(
                allows(state.limit(), length),
                "session message exceeds current size limit"
            );
            body.extend_from_slice(&scratch[..n]);
        }
        let decoded =
            decode(&body, state.limit()).map_err(|_| anyhow::anyhow!("invalid session message"))?;
        let closing = matches!(decoded, Message::Close(_));
        permit.send(Ok(decoded));
        if closing {
            return Ok(());
        }
    }
}

async fn send_messages(
    mut write: impl AsyncWrite + Unpin,
    state: &SocketState,
    mut outgoing: Outgoing,
) -> Result<()> {
    while let Some(SocketSend {
        message,
        ack,
        deadline,
    }) = outgoing.recv().await
    {
        if deadline.is_some_and(|at| Instant::now() >= at) {
            let _ = ack.send(Ok(()));
            continue;
        }
        let closing = matches!(message, Message::Close(_));
        let bytes = match encode(message, state.limit()) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = ack.send(Err(error));
                bail!("could not encode session message");
            }
        };
        write.write_u64(bytes.len() as u64).await?;
        for chunk in bytes.chunks(READ_BYTES) {
            ensure!(
                allows(state.limit(), bytes.len()),
                "session message exceeds current size limit"
            );
            write.write_all(chunk).await?;
        }
        write.flush().await?;
        let _ = ack.send(Ok(()));
        if closing {
            return Ok(());
        }
    }
    Ok(())
}
