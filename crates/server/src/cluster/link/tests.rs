use super::*;
use axum::extract::ws::Message;
use futures::{future::try_join_all, task::AtomicWaker};
use std::{
    io,
    sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    task::{Context as TaskContext, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex},
    sync::Notify,
    time::timeout,
};

const LIMIT: u64 = 6 * 1024 * 1024;
const TEST: Duration = Duration::from_millis(950);

fn timing() -> Timing {
    Timing {
        heartbeat: Duration::from_millis(20),
        idle: Duration::from_millis(150),
        hello: Duration::from_millis(300),
        session: Duration::from_millis(400),
        retry_min: Duration::from_millis(5),
        retry_max: Duration::from_millis(25),
    }
}

const LIVE: u8 = 0;
const CUT: u8 = 1;
const SILENT: u8 = 2;

struct Wire {
    mode: AtomicU8,
    open: AtomicUsize,
    wake: [AtomicWaker; 4],
}

impl Wire {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mode: AtomicU8::new(LIVE),
            open: AtomicUsize::new(2),
            wake: std::array::from_fn(|_| AtomicWaker::new()),
        })
    }

    fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::Release);
        for wake in &self.wake {
            wake.wake();
        }
    }

    fn poll(&self, index: usize, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.wake[index].register(cx.waker());
        match self.mode.load(Ordering::Acquire) {
            LIVE => Poll::Ready(Ok(())),
            SILENT => Poll::Pending,
            _ => Poll::Ready(Err(io::ErrorKind::ConnectionReset.into())),
        }
    }
}

struct MemoryStream {
    inner: DuplexStream,
    wire: Arc<Wire>,
    side: usize,
}

impl Drop for MemoryStream {
    fn drop(&mut self) {
        self.wire.open.fetch_sub(1, Ordering::Release);
    }
}

impl AsyncRead for MemoryStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        std::task::ready!(self.wire.poll(self.side, cx))?;
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for MemoryStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        std::task::ready!(self.wire.poll(self.side + 2, cx))?;
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        std::task::ready!(self.wire.poll(self.side + 2, cx))?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

type Calls = mpsc::Sender<(String, Stream)>;

#[derive(Default)]
pub(crate) struct Network {
    endpoints: Mutex<HashMap<String, (String, Calls)>>,
    wires: Mutex<Vec<(String, String, Arc<Wire>)>>,
    paused: AtomicBool,
}

struct InMemory {
    member: String,
    network: Arc<Network>,
    incoming: tokio::sync::Mutex<mpsc::Receiver<(String, Stream)>>,
}

#[async_trait::async_trait]
impl Connector for InMemory {
    async fn dial(&self, member: &str) -> Result<(String, Stream)> {
        ensure!(
            !self.network.paused.load(Ordering::Acquire),
            "injected dial failure"
        );
        let (boot, send) = lock(&self.network.endpoints)
            .get(member)
            .cloned()
            .context("unknown member")?;
        let (left, right) = duplex(32 * 1024);
        let wire = Wire::new();
        lock(&self.network.wires).push((self.member.clone(), member.into(), wire.clone()));
        let a = MemoryStream {
            inner: left,
            wire: wire.clone(),
            side: 0,
        };
        let b = MemoryStream {
            inner: right,
            wire,
            side: 1,
        };
        send.send((self.member.clone(), Box::new(b)))
            .await
            .map_err(|_| anyhow::anyhow!("listener stopped"))?;
        Ok((boot, Box::new(a)))
    }

    async fn accept(&self) -> Result<(String, Stream)> {
        self.incoming
            .lock()
            .await
            .recv()
            .await
            .context("listener stopped")
    }
}

struct Server {
    link: Link,
    id: String,
    lost: watch::Sender<bool>,
    members: watch::Sender<BTreeSet<String>>,
    limit: watch::Sender<Option<u64>>,
}

fn identity(id: &str) -> (Identity, watch::Sender<bool>) {
    let (lost, watch) = watch::channel(false);
    (
        Identity {
            id: id.into(),
            held: Box::new(|| true),
            lost: watch,
            clock: millis,
            node: None,
        },
        lost,
    )
}

impl Network {
    pub(crate) fn connector(self: &Arc<Self>, member: &str, id: &str) -> Arc<dyn Connector> {
        let (incoming, receive) = mpsc::channel(512);
        lock(&self.endpoints).insert(member.into(), (id.into(), incoming));
        Arc::new(InMemory {
            member: member.into(),
            network: self.clone(),
            incoming: tokio::sync::Mutex::new(receive),
        })
    }

    fn server(self: &Arc<Self>, this: &str, others: &[&str], timing: Timing) -> Server {
        self.server_with_clock(this, others, timing, millis)
    }

    fn server_with_clock(
        self: &Arc<Self>,
        this: &str,
        others: &[&str],
        timing: Timing,
        clock: fn() -> i64,
    ) -> Server {
        let id = format!("{this}.boot");
        let connector = self.connector(this, &id);
        let (mut identity, lost) = identity(&id);
        identity.clock = clock;
        let (members, watch) = watch::channel(others.iter().map(|id| (*id).into()).collect());
        let (limit, size) = watch::channel(Some(LIMIT));
        let link = Link::start_with(identity, connector, watch, size, timing).unwrap();
        Server {
            link,
            id,
            lost,
            members,
            limit,
        }
    }

    fn first_wire(&self) -> Arc<Wire> {
        lock(&self.wires)[0].2.clone()
    }

    fn last_wire(&self) -> Arc<Wire> {
        lock(&self.wires).last().unwrap().2.clone()
    }

    async fn pair(timing: Timing) -> (Arc<Self>, Server, Server) {
        let network = Arc::new(Self::default());
        let b = network.server("b", &["a"], timing);
        let a = network.server("a", &["b"], timing);
        connected(&a, "b").await;
        connected(&b, "a").await;
        (network, a, b)
    }
}

async fn connected(server: &Server, member: &str) {
    let peer = server.link.state.peer(member).unwrap();
    let mut status = peer.status.subscribe();
    timeout(
        TEST,
        status.wait_for(|status| status.connected_since_ms.is_some()),
    )
    .await
    .unwrap()
    .unwrap();
}

async fn disconnected(server: &Server, member: &str) -> String {
    let peer = server.link.state.peer(member).unwrap();
    let mut status = peer.status.subscribe();
    let status = timeout(
        TEST,
        status
            .wait_for(|status| status.connected_since_ms.is_none() && status.last_error.is_some()),
    )
    .await
    .unwrap()
    .unwrap();
    status.last_error.clone().unwrap()
}

async fn until(mut ready: impl FnMut() -> bool) {
    timeout(TEST, async {
        while !ready() {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}

async fn open(requester: &Server, host: &Server) -> (Socket, Socket) {
    let id = requester.link.session_id();
    let expected = requester.link.expect(&id, "host", "fence").unwrap();
    let remote = host.link.connect(&id, "host", "fence").await.unwrap();
    (expected.wait().await.unwrap(), remote)
}

#[tokio::test]
async fn node_lines_preserve_the_exact_next_byte() {
    let (mut client, mut node) = duplex(256);
    let fake = async {
        let mut request = [0; 7];
        node.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"member\n");
        node.write_all(b"ok member.boot\nnext").await.unwrap();
    };
    let real = async {
        assert_eq!(
            transport::dial_line(&mut client, "member").await.unwrap(),
            "member.boot"
        );
        let mut rest = [0; 4];
        client.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"next");
    };
    tokio::join!(fake, real);

    let (mut client, mut node) = duplex(256);
    let fake = async {
        node.write_all(b"caller\nmore").await.unwrap();
        let mut answer = [0; 10];
        node.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"here.boot\n");
    };
    let real = async {
        assert_eq!(
            transport::calling_member(&mut client).await.unwrap(),
            "caller"
        );
        transport::answer_line(&mut client, "here.boot")
            .await
            .unwrap();
        let mut rest = [0; 4];
        client.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"more");
    };
    tokio::join!(fake, real);

    let (mut client, mut node) = duplex(256);
    node.write_all(b"error no server\n!").await.unwrap();
    assert_eq!(
        transport::dial_line(&mut client, "member")
            .await
            .unwrap_err()
            .to_string(),
        "no server"
    );
    assert_eq!(client.read_u8().await.unwrap(), b'!');
}

#[tokio::test]
async fn hello_refusals_have_specific_reasons() {
    let (a, _a_lost) = identity("a.boot");
    let (b, _b_lost) = identity("b.boot");
    let timing = timing();
    type Change = fn(&mut Hello);
    let cases: [(Change, &str); 4] = [
        (|hello| hello.protocol += 1, "unsupported link protocol"),
        (|hello| hello.node = "someone.boot".into(), "calling member"),
        (
            |hello| hello.target = Some("b.previous".into()),
            "target is not this boot",
        ),
        (|hello| hello.time_ms += 6000, "clock difference"),
    ];
    for (modify, expected) in cases {
        let mut ours = Hello::new(&a, Some(b.id.clone()), Purpose::Control);
        modify(&mut ours);
        let (left, right) = duplex(4096);
        let (mut left, mut right): (Stream, Stream) = (Box::new(left), Box::new(right));
        let (caller, receiver) = tokio::join!(
            transport::hello(&mut left, Some(&ours), &a, "b", Some("b.boot"), &timing),
            transport::hello(&mut right, None, &b, "a", None, &timing),
        );
        assert!(caller.is_err());
        let error = receiver.unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[tokio::test]
async fn control_dial_direction_disconnect_reconnect_and_membership() {
    let (network, a, b) = Network::pair(timing()).await;
    let first = network.first_wire();
    network.paused.store(true, Ordering::Release);
    first.set(CUT);
    disconnected(&a, "b").await;
    disconnected(&b, "a").await;
    network.paused.store(false, Ordering::Release);
    connected(&a, "b").await;
    connected(&b, "a").await;
    assert_eq!(lock(&network.wires).len(), 2);
    assert!(
        lock(&network.wires)
            .iter()
            .all(|(from, to, _)| from == "a" && to == "b")
    );

    a.members.send_replace(BTreeSet::new());
    until(|| a.link.status().is_empty()).await;
    disconnected(&b, "a").await;
    drop(a);
    drop(b);
    until(|| {
        lock(&network.wires)
            .iter()
            .all(|(_, _, wire)| wire.open.load(Ordering::Acquire) == 0)
    })
    .await;
}

#[tokio::test]
async fn silent_control_link_times_out() {
    let mut timing = timing();
    timing.retry_min = Duration::from_millis(75);
    timing.retry_max = timing.retry_min;
    let (network, a, b) = Network::pair(timing).await;
    network.paused.store(true, Ordering::Release);
    network.first_wire().set(SILENT);
    let (left, right) = tokio::join!(disconnected(&a, "b"), disconnected(&b, "a"));
    assert!(left.contains("idle timeout"), "{left}");
    assert!(right.contains("idle timeout"), "{right}");
}

#[tokio::test]
async fn heartbeats_recheck_and_report_clock_difference() {
    static SHIFT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    fn shifted() -> i64 {
        millis() + SHIFT.load(Ordering::Acquire)
    }

    let network = Arc::new(Network::default());
    let mut timing = timing();
    timing.retry_min = Duration::from_millis(75);
    timing.retry_max = timing.retry_min;
    let b = network.server_with_clock("b", &["a"], timing, shifted);
    let a = network.server("a", &["b"], timing);
    connected(&a, "b").await;
    connected(&b, "a").await;
    SHIFT.store(6000, Ordering::Release);
    let peer = a.link.state.peer("b").unwrap();
    let mut status = peer.status.subscribe();
    let reported = timeout(
        TEST,
        status.wait_for(|status| {
            status
                .last_error
                .as_ref()
                .is_some_and(|error| error.contains("clock difference"))
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(reported.clock_difference_ms.unwrap() > 5000);
    assert!(reported.connected_since_ms.is_none());
}

#[tokio::test]
async fn large_control_messages_take_turns_and_limits_are_live() {
    let mut timing = timing();
    timing.idle = Duration::from_millis(600);
    let (_network, a, b) = Network::pair(timing).await;
    let _a_serve = a.link.serve(|bytes| async { Ok(bytes) }).unwrap();
    let _b_serve = b.link.serve(|bytes| async { Ok(bytes) }).unwrap();
    let mut a_dispatch = a.link.subscribe_dispatches(5);
    let mut b_dispatch = b.link.subscribe_dispatches(5);
    let mut a_wakes = a.link.subscribe_wakes();
    let mut b_wakes = b.link.subscribe_wakes();
    let big = Bytes::from(vec![71; 5 * 1024 * 1024]);

    let done = AtomicUsize::new(0);
    async fn bulk(
        caller: &Server,
        peer: &Server,
        body: Bytes,
        done: &AtomicUsize,
    ) -> Result<Bytes> {
        let result = caller.link.rpc(&peer.id, body).await;
        done.fetch_add(1, Ordering::Relaxed);
        result
    }
    let (big_a, big_b, small) = timeout(TEST, async {
        tokio::join!(
            bulk(&a, &b, big.clone(), &done),
            bulk(&b, &a, big.clone(), &done),
            async {
                tokio::task::yield_now().await;
                a.link.wake(9, WakeKind::Event);
                b.link.dispatch(5, Bytes::from_static(b"small")).unwrap();
                assert_eq!(a_wakes.recv().await, Some((9, WakeKind::Event)));
                assert_eq!(b_wakes.recv().await, Some((9, WakeKind::Event)));
                assert_eq!(b_dispatch.recv().await, Some(Bytes::from_static(b"small")));
                assert_eq!(a_dispatch.recv().await, Some(Bytes::from_static(b"small")));
                assert!(
                    done.load(Ordering::Relaxed) < 2,
                    "bulk messages held back small messages"
                );
                Ok::<_, anyhow::Error>(())
            }
        )
    })
    .await
    .unwrap();
    assert_eq!(big_a.unwrap(), big);
    assert_eq!(big_b.unwrap(), big);
    small.unwrap();

    a.limit.send_replace(Some(2));
    assert!(
        a.link
            .rpc(&b.id, Bytes::from_static(b"limit"))
            .await
            .unwrap_err()
            .to_string()
            .contains("size limit")
    );
    assert_eq!(
        a.link
            .rpc(&b.id, Bytes::from_static(b"ok"))
            .await
            .unwrap()
            .as_ref(),
        b"ok"
    );
    a.limit.send_replace(Some(LIMIT));
    b.limit.send_replace(Some(2));
    assert!(
        a.link
            .rpc(&b.id, Bytes::from_static(b"over"))
            .await
            .is_err()
    );
    assert!(disconnected(&b, "a").await.contains("size limit"));
}

#[tokio::test]
async fn overflow_closes_only_the_slow_subscription_and_revoke_fans_out() {
    let (_network, a, b) = Network::pair(timing()).await;
    let mut slow = b.link.subscribe_dispatches(4);
    let mut fast = b.link.subscribe_dispatches(4);
    let mut a_revoke = a.link.subscribe_revocations("host");
    let mut b_revoke = b.link.subscribe_revocations("host");
    timeout(TEST, async {
        for n in 0..40 {
            a.link.dispatch(4, Bytes::from(vec![n])).unwrap();
            assert_eq!(fast.recv().await.unwrap()[0], n);
        }
        for n in 0..SUBSCRIPTION {
            assert_eq!(slow.recv().await.unwrap()[0] as usize, n);
        }
        assert!(slow.recv().await.is_none());
        a.link.revoke("host", "fence").unwrap();
        assert_eq!(a_revoke.recv().await.unwrap().fence, "fence");
        assert_eq!(b_revoke.recv().await.unwrap().fence, "fence");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rpc_errors_expiry_self_and_a_serving_pulse() {
    let (_network, a, b) = Network::pair(timing()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let _serve = b
        .link
        .serve(move |body| {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::Relaxed);
                match body.as_ref() {
                    b"error" => bail!("handler rejected the request"),
                    b"pulse" => sleep(Duration::from_millis(240)).await,
                    _ => {}
                }
                Ok(body)
            }
        })
        .unwrap();
    let error = a
        .link
        .rpc(&b.id, Bytes::from_static(b"error"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("handler rejected"));
    let error = a
        .link
        .rpc_at(&b.id, Bytes::new(), millis() - 2000)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("expired"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        b.link
            .rpc(&b.id, Bytes::from_static(b"local"))
            .await
            .unwrap(),
        "local"
    );
    assert_eq!(
        a.link
            .rpc(&b.id, Bytes::from_static(b"pulse"))
            .await
            .unwrap(),
        "pulse"
    );
    assert!(
        a.link
            .rpc("b.old", Bytes::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("target boot")
    );
    assert!(
        b.link
            .rpc(&a.id, Bytes::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("no subscriber")
    );
}

#[tokio::test]
async fn dropping_an_rpc_does_not_cancel_the_operation_and_a_break_fails_the_caller() {
    let (network, a, b) = Network::pair(timing()).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let completed = Arc::new(Notify::new());
    let _serve = b
        .link
        .serve({
            let (started, release, completed) =
                (started.clone(), release.clone(), completed.clone());
            move |body| {
                let (started, release, completed) =
                    (started.clone(), release.clone(), completed.clone());
                async move {
                    started.notify_one();
                    release.notified().await;
                    completed.notify_one();
                    Ok(body)
                }
            }
        })
        .unwrap();

    let mut caller = Box::pin(a.link.rpc(&b.id, Bytes::new()));
    tokio::select! {
        _ = started.notified() => {}
        _ = &mut caller => panic!("RPC returned before handler was released"),
    }
    drop(caller);
    release.notify_one();
    timeout(TEST, completed.notified()).await.unwrap();

    let mut caller = Box::pin(a.link.rpc(&b.id, Bytes::new()));
    tokio::select! {
        _ = started.notified() => {}
        _ = &mut caller => panic!("RPC returned before handler was released"),
    }
    network.first_wire().set(CUT);
    assert!(
        timeout(TEST, caller)
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("link")
    );
    release.notify_one();
    timeout(TEST, completed.notified()).await.unwrap();
}

#[tokio::test]
async fn a_request_waits_for_a_link_that_is_being_replaced_but_not_for_a_lost_one() {
    let (network, a, b) = Network::pair(timing()).await;
    let _serving = b.link.serve(|body| async move { Ok(body) }).unwrap();
    network.paused.store(true, Ordering::Release);
    network.first_wire().set(CUT);
    disconnected(&a, "b").await;
    let mut waiting = Box::pin(a.link.rpc(&b.id, Bytes::from_static(b"again")));
    assert!(
        timeout(Duration::from_millis(30), &mut waiting)
            .await
            .is_err()
    );
    network.paused.store(false, Ordering::Release);
    assert_eq!(timeout(TEST, waiting).await.unwrap().unwrap(), "again");

    network.paused.store(true, Ordering::Release);
    network.last_wire().set(CUT);
    disconnected(&a, "b").await;
    sleep(timing().hello).await;
    let asked = Instant::now();
    assert!(a.link.rpc(&b.id, Bytes::new()).await.is_err());
    assert!(asked.elapsed() < timing().hello);
}

#[tokio::test]
async fn a_strangers_reply_cannot_complete_another_members_call() {
    let network = Arc::new(Network::default());
    let c = network.server("c", &["a"], timing());
    let b = network.server("b", &["a"], timing());
    let a = network.server("a", &["b", "c"], timing());
    connected(&a, "b").await;
    connected(&a, "c").await;
    connected(&c, "a").await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let _serve = b
        .link
        .serve({
            let (started, release) = (started.clone(), release.clone());
            move |_| {
                let (started, release) = (started.clone(), release.clone());
                async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(Bytes::from_static(b"correct"))
                }
            }
        })
        .unwrap();
    let mut caller = Box::pin(a.link.rpc(&b.id, Bytes::new()));
    tokio::select! {
        _ = started.notified() => {}
        _ = &mut caller => panic!("RPC completed before release"),
    }
    let pipe = c.link.state.peer("a").unwrap().pipe().unwrap();
    pipe.send(
        Kind::Reply { call: 1 },
        Bytes::from_static(b"stranger"),
        Some(LIMIT),
    )
    .unwrap();
    assert!(
        timeout(Duration::from_millis(25), &mut caller)
            .await
            .is_err()
    );
    release.notify_one();
    assert_eq!(timeout(TEST, caller).await.unwrap().unwrap(), "correct");
}

#[tokio::test]
async fn session_backpressure_bidirectional_data_and_graceful_close() {
    let (_network, a, b) = Network::pair(timing()).await;
    let (mut left, mut right) = open(&a, &b).await;
    let big = Bytes::from(vec![17; 5 * 1024 * 1024]);
    let wait = Duration::from_millis(10);
    let mut send = Box::pin(left.send(Message::Binary(big.clone())));
    assert!(timeout(wait, &mut send).await.is_err());
    let (sent, received) = timeout(TEST, async { tokio::join!(send, right.recv()) })
        .await
        .unwrap();
    sent.unwrap();
    assert_eq!(received.unwrap().unwrap(), Message::Binary(big.clone()));

    let (sent, received) = timeout(TEST, async {
        tokio::join!(right.send(Message::Binary(big.clone())), left.recv())
    })
    .await
    .unwrap();
    sent.unwrap();
    assert_eq!(received.unwrap().unwrap(), Message::Binary(big));

    right.send(Message::Close(None)).await.unwrap();
    assert!(matches!(left.recv().await, Some(Ok(Message::Close(None)))));
    assert!(left.recv().await.is_none());
}

#[tokio::test]
async fn session_admission_requires_host_fence_and_a_live_expectation() {
    let mut timing = timing();
    timing.session = Duration::from_millis(120);
    let (_network, a, b) = Network::pair(timing).await;
    let id = a.link.session_id();
    let expected = a.link.expect(&id, "host", "fence").unwrap();
    assert!(
        b.link
            .connect(&id, "other", "fence")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("host")
    );
    assert!(
        b.link
            .connect(&id, "host", "other")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("fence")
    );
    let remote = b.link.connect(&id, "host", "fence").await.unwrap();
    let local = expected.wait().await.unwrap();
    assert!(
        b.link
            .connect(&id, "host", "fence")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("already accepted")
    );
    drop((local, remote));

    let id = a.link.session_id();
    let late = a.link.expect(&id, "host", "fence").unwrap();
    sleep(timing.session + Duration::from_millis(5)).await;
    assert!(
        b.link
            .connect(&id, "host", "fence")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("expired")
    );
    assert!(late.wait().await.is_err());
}

#[tokio::test]
async fn broken_session_delivers_no_partial_message() {
    let (network, a, b) = Network::pair(timing()).await;
    let (mut left, mut right) = open(&a, &b).await;
    let session = network.last_wire();
    let big = Bytes::from(vec![33; 5 * 1024 * 1024]);
    let mut send = Box::pin(left.send(Message::Binary(big)));
    assert!(timeout(Duration::from_millis(10), &mut send).await.is_err());
    session.set(CUT);
    assert!(timeout(TEST, send).await.unwrap().is_err());
    assert!(matches!(
        timeout(TEST, right.recv()).await.unwrap(),
        Some(Err(_))
    ));
    assert!(right.recv().await.is_none());
}

#[tokio::test]
async fn sessions_survive_short_control_loss_but_end_on_long_loss() {
    let (network, a, b) = Network::pair(timing()).await;
    let (mut left, mut right) = open(&a, &b).await;
    network.first_wire().set(CUT);
    until(|| lock(&network.wires).len() >= 3).await;
    connected(&a, "b").await;
    connected(&b, "a").await;
    left.send(Message::Ping(Bytes::from_static(b"up")))
        .await
        .unwrap();
    assert_eq!(
        right.recv().await.unwrap().unwrap(),
        Message::Ping(Bytes::from_static(b"up"))
    );
    network.paused.store(true, Ordering::Release);
    network.last_wire().set(CUT);
    let (left, right) = timeout(TEST, async { tokio::join!(left.recv(), right.recv()) })
        .await
        .unwrap();
    assert!(matches!(left, Some(Err(_))));
    assert!(matches!(right, Some(Err(_))));
}

#[tokio::test]
async fn revoke_interrupts_a_write_with_no_waiting_receiver() {
    let (_network, a, b) = Network::pair(timing()).await;
    let (mut left, mut right) = open(&a, &b).await;
    left.hold(crate::hosts::runner::reservations::lease("link-blocked-test").await);
    let mut send = Box::pin(left.send(Message::Binary(Bytes::from(vec![8; 5 * 1024 * 1024]))));
    assert!(timeout(Duration::from_millis(10), &mut send).await.is_err());
    a.link.revoke("host", "fence").unwrap();
    assert!(timeout(TEST, send).await.unwrap().is_err());
    assert!(matches!(
        timeout(TEST, right.recv()).await.unwrap(),
        Some(Err(_))
    ));
}

#[tokio::test]
async fn session_revocation_node_loss_and_local_connections() {
    let (_network, a, b) = Network::pair(timing()).await;
    let (mut local_left, mut local_right) = open(&a, &a).await;
    local_left
        .send(Message::Text("local".into()))
        .await
        .unwrap();
    assert_eq!(
        local_right.recv().await.unwrap().unwrap(),
        Message::Text("local".into())
    );

    let (mut left, mut right) = open(&a, &b).await;
    a.link.revoke("host", "old").unwrap();
    right
        .send(Message::Ping(Bytes::from_static(b"alive")))
        .await
        .unwrap();
    assert!(matches!(left.recv().await, Some(Ok(Message::Ping(_)))));
    a.link.revoke("host", "fence").unwrap();
    timeout(TEST, async {
        assert!(matches!(left.recv().await, Some(Err(_))));
        assert!(matches!(right.recv().await, Some(Err(_))));
        assert!(matches!(local_left.recv().await, Some(Err(_))));
        assert!(matches!(local_right.recv().await, Some(Err(_))));
    })
    .await
    .unwrap();

    let (mut left, mut right) = open(&a, &b).await;
    a.lost.send_replace(true);
    let (left, right) = timeout(TEST, async { tokio::join!(left.recv(), right.recv()) })
        .await
        .unwrap();
    assert!(matches!(left, Some(Err(_))));
    assert!(matches!(right, Some(Err(_))));
    assert!(a.link.rpc(&a.id, Bytes::new()).await.is_err());
}

#[tokio::test]
async fn two_hundred_simultaneous_sessions_leave_no_live_streams_or_operations() {
    let mut timing = timing();
    // About what is left behind, not about speed: a busy computer may take long.
    timing.hello = Duration::from_secs(10);
    timing.session = Duration::from_secs(10);
    timing.idle = Duration::from_secs(5);
    let (network, a, b) = Network::pair(timing).await;
    let weak_a = Arc::downgrade(&a.link.state);
    let weak_b = Arc::downgrade(&b.link.state);
    let sockets = timeout(
        Duration::from_secs(20),
        try_join_all((0..200).map(|n| {
            let (a, b) = (&a, &b);
            async move {
                let id = a.link.session_id();
                let expected = a.link.expect(&id, "host", "fence")?;
                let right = b.link.connect(&id, "host", "fence").await?;
                let left = expected.wait().await?;
                Ok::<_, anyhow::Error>((left, right, n))
            }
        })),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(sockets.len(), 200);
    timeout(
        Duration::from_secs(20),
        try_join_all(
            sockets
                .into_iter()
                .map(|(mut left, mut right, n)| async move {
                    let message = Message::Text(format!("session {n}").into());
                    left.send(message.clone())
                        .await
                        .map_err(|_| anyhow::anyhow!("send failed"))?;
                    assert_eq!(right.recv().await.unwrap().unwrap(), message);
                    Ok::<_, anyhow::Error>(())
                }),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let started = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    struct Running(Arc<Notify>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _serve = b
        .link
        .serve({
            let (started, dropped) = (started.clone(), dropped.clone());
            move |_| {
                let (started, dropped) = (started.clone(), dropped.clone());
                async move {
                    let _running = Running(dropped);
                    started.notify_one();
                    std::future::pending::<Result<Bytes>>().await
                }
            }
        })
        .unwrap();
    let mut call = Box::pin(a.link.rpc(&b.id, Bytes::new()));
    tokio::select! {
        result = timeout(Duration::from_secs(20), started.notified()) => result.unwrap(),
        _ = &mut call => panic!("RPC stopped before the shutdown test"),
    }
    drop(call);
    drop(a);
    drop(b);
    timeout(Duration::from_secs(20), dropped.notified())
        .await
        .unwrap();
    until(|| {
        weak_a.upgrade().is_none()
            && weak_b.upgrade().is_none()
            && lock(&network.wires)
                .iter()
                .all(|(_, _, wire)| wire.open.load(Ordering::Acquire) == 0)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_requests_waits_its_turn_and_wakes_leave_room() {
    let (_network, a, b) = Network::pair(timing()).await;
    let _serve = b
        .link
        .serve(|body| async move {
            sleep(Duration::from_millis(30)).await;
            Ok(body)
        })
        .unwrap();
    let calls = (0..300u32).map(|n| {
        a.link.wake(n.into(), WakeKind::Event);
        a.link.rpc(&b.id, Bytes::copy_from_slice(&n.to_be_bytes()))
    });
    let replies = futures::future::join_all(calls).await;
    for (n, reply) in (0..300u32).zip(replies) {
        assert_eq!(reply.unwrap()[..], n.to_be_bytes());
    }
    for id in 0..1_000 {
        a.link.wake(id, WakeKind::Event);
    }
    assert_eq!(
        a.link.rpc(&b.id, Bytes::from_static(b"x")).await.unwrap(),
        "x"
    );
}
