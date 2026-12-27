use super::*;
use crate::cluster::members::tests::Lab;
use tokio::io::{DuplexStream, duplex};

const GUARD: Duration = Duration::from_secs(3);

fn idle(links: &Links) -> DuplexStream {
    let (server, socket) = duplex(1024);
    links.idle.add(Box::new(socket));
    server
}

async fn outgoing(lab: &Lab, from: usize, request: &[u8]) -> DuplexStream {
    let (mut server, socket) = duplex(1024);
    let host = &lab.hosts[from];
    host.links.dispatch(socket, host.peers.clone()).await;
    server.write_all(request).await.unwrap();
    server
}

async fn line(stream: &mut (impl AsyncRead + Unpin)) -> String {
    timeout(GUARD, read_line(stream, REASON_BYTES + 6))
        .await
        .unwrap()
        .unwrap()
}

async fn bytes(stream: &mut (impl AsyncRead + Unpin), expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    timeout(GUARD, stream.read_exact(&mut actual))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, expected);
}

async fn ended(stream: &mut (impl AsyncRead + Unpin)) {
    let read = timeout(GUARD, stream.read(&mut [0])).await.unwrap();
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
}

#[tokio::test]
async fn a_server_without_a_database_relays_early_bytes_and_half_closes() {
    let lab = Lab::new(2).await;
    let mut answering = idle(&lab.hosts[1].links);
    let mut calling = outgoing(&lab, 0, b"1\n\0request\xff").await;
    calling.shutdown().await.unwrap();
    assert_eq!(line(&mut answering).await, "0");
    answering
        .write_all(b"1.boot-_.A\n\0response\xff")
        .await
        .unwrap();
    assert_eq!(line(&mut calling).await, "ok 1.boot-_.A");
    bytes(&mut calling, b"\0response\xff").await;
    bytes(&mut answering, b"\0request\xff").await;
    let read = timeout(GUARD, answering.read(&mut [0]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read, 0);
    answering.write_all(b"tail").await.unwrap();
    answering.shutdown().await.unwrap();
    bytes(&mut calling, b"tail").await;
    ended(&mut calling).await;
}

#[tokio::test]
async fn early_peer_bytes_cannot_claim_another_calling_id() {
    let lab = Lab::new(3).await;
    let mut answering = idle(&lab.hosts[1].links);
    let mut remote = lab.hosts[0]
        .peers
        .dial_member(&lab.members.active[1], Purpose::Link)
        .await
        .unwrap();
    remote.write_all(b"2\npayload").await.unwrap();
    remote.flush().await.unwrap();
    assert_eq!(line(&mut answering).await, "0");
    answering.write_all(b"boot\n").await.unwrap();
    assert_eq!(line(&mut remote).await, "boot");
    bytes(&mut answering, b"2\npayload").await;
}

#[tokio::test]
async fn dead_and_talking_idle_sockets_are_evicted_without_a_call() {
    let lab = Lab::new(2).await;
    let links = &lab.hosts[1].links;
    drop(idle(links));
    let mut talking = idle(links);
    talking.write_all(b"boot\n").await.unwrap();
    ended(&mut talking).await;
    timeout(GUARD, async {
        while !links.idle.queue().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(idle(links));
    let mut healthy = idle(links);
    let mut calling = outgoing(&lab, 0, b"1\n").await;
    assert_eq!(line(&mut healthy).await, "0");
    healthy.write_all(b"boot\n").await.unwrap();
    assert_eq!(line(&mut calling).await, "ok boot");
}

#[tokio::test]
async fn bad_and_silent_acknowledgements_give_the_next_idle_socket_a_turn() {
    let links = Links {
        boot_time: Duration::from_millis(30),
        idle_time: Duration::from_secs(1),
        ..Links::default()
    };
    let mut bad = idle(&links);
    let mut silent = idle(&links);
    let mut good = idle(&links);
    let (mut caller, remote) = duplex(1024);
    let servers = async {
        assert_eq!(line(&mut bad).await, "caller");
        bad.write_all(b"bad id\n").await.unwrap();
        ended(&mut bad).await;
        assert_eq!(line(&mut silent).await, "caller");
        assert_eq!(line(&mut good).await, "caller");
        ended(&mut silent).await;
        good.write_all(b"good\n").await.unwrap();
        assert_eq!(line(&mut caller).await, "good");
        drop(good);
        drop(caller);
    };
    let (answered, ()) = tokio::join!(links.answer(remote, "caller"), servers);
    answered.unwrap();
}

#[tokio::test]
async fn no_idle_socket_gets_a_reason_within_the_wait_budget() {
    let links = Links {
        idle_time: Duration::from_millis(30),
        ..Links::default()
    };
    let (mut caller, remote) = duplex(1024);
    let started = Instant::now();
    links.answer(remote, "caller").await.unwrap();
    assert!(started.elapsed() >= links.idle_time);
    assert!(started.elapsed() < GUARD);
    assert_eq!(line(&mut caller).await, "error 没有可用的服务端连接");
    ended(&mut caller).await;
}

#[tokio::test]
async fn simultaneous_calls_get_distinct_idle_connections_in_order() {
    let links = Links::default();
    let (mut first_server, mut second_server) = (idle(&links), idle(&links));
    let (mut first, first_remote) = duplex(1024);
    let (mut second, second_remote) = duplex(1024);
    let servers = async {
        assert_eq!(line(&mut first_server).await, "first");
        assert_eq!(line(&mut second_server).await, "second");
        second_server.write_all(b"two\n").await.unwrap();
        first_server.write_all(b"one\n").await.unwrap();
        assert_eq!(line(&mut first).await, "one");
        assert_eq!(line(&mut second).await, "two");
        drop((first, second, first_server, second_server));
    };
    let (first, second, ()) = tokio::join!(
        biased;
        links.answer(first_remote, "first"),
        links.answer(second_remote, "second"),
        servers,
    );
    first.unwrap();
    second.unwrap();
}

#[tokio::test]
async fn unknown_removed_self_and_malformed_member_ids_get_a_reason() {
    let lab = Lab::new(2).await;
    let mut known = lab.members.clone();
    known.version += 1;
    known.active.remove(1);
    lab.hosts[0].store.update_members(known).unwrap();
    for (request, why) in [
        (b"5\n".as_slice(), "成员未知或已被移出集群"),
        (b"1\n", "成员未知或已被移出集群"),
        (b"0\n", "不能连接本机"),
        (b"\n", "成员编号或启动编号无效"),
        (b"1 2\n", "成员编号或启动编号无效"),
        (b"1\r\n", "连接确认行格式无效"),
        (b"\xff\n", "连接确认行格式无效"),
        (&[b'a'; ID_BYTES + 1], "连接确认行过长"),
    ] {
        let mut stream = outgoing(&lab, 0, request).await;
        assert_eq!(line(&mut stream).await, format!("error {why}"));
        ended(&mut stream).await;
    }
}

#[tokio::test]
async fn both_dial_deadlines_end_a_partial_request_with_a_reason() {
    let lab = Lab::new(1).await;
    let now = Instant::now();
    let short = Duration::from_millis(30);
    for (id_time, dial_time, reason) in [
        (short, GUARD, "读取成员编号超时"),
        (GUARD, short, "连接成员超时"),
    ] {
        let (mut server, socket) = duplex(1024);
        server.write_all(b"partial").await.unwrap();
        connect(socket, &lab.hosts[0].peers, now + id_time, now + dial_time)
            .await
            .unwrap();
        assert!(
            line(&mut server)
                .await
                .starts_with(&format!("error {reason}"))
        );
        ended(&mut server).await;
    }
}

#[tokio::test]
async fn each_endpoint_cuts_the_link_when_only_it_learns_of_removal_or_denial() {
    for (watching, deny_only) in [(0, false), (1, false), (0, true), (1, true)] {
        let lab = Lab::new(2).await;
        let mut answering = idle(&lab.hosts[1].links);
        let mut calling = outgoing(&lab, 0, b"1\n").await;
        assert_eq!(line(&mut answering).await, "0");
        answering.write_all(b"boot\n").await.unwrap();
        assert_eq!(line(&mut calling).await, "ok boot");

        let mut changed = lab.members.clone();
        changed.version += 1;
        let other = 1 - watching;
        if deny_only {
            changed.denied.push(changed.active[other].serial.clone());
        } else {
            changed.active.remove(other);
        }
        lab.hosts[watching].store.update_members(changed).unwrap();
        tokio::join!(ended(&mut calling), ended(&mut answering));
    }
}

#[tokio::test]
async fn idle_and_directional_limits_refuse_excess_connections() {
    let lab = Lab::new(2).await;
    let caller = &lab.hosts[0].links;
    let answerer = &lab.hosts[1].links;
    let waiting: Vec<_> = (0..64).map(|_| idle(answerer)).collect();
    assert_eq!(answerer.idle.queue().len(), 64);
    ended(&mut idle(answerer)).await;

    let dialing = caller.outgoing.try_acquire_many(1024).unwrap();
    let (mut server, socket) = duplex(1024);
    caller.dispatch(socket, lab.hosts[0].peers.clone()).await;
    assert_eq!(line(&mut server).await, "error 出站连接过多");
    ended(&mut server).await;
    drop(dialing);

    let answering = answerer.incoming.try_acquire_many(1024).unwrap();
    let mut server = outgoing(&lab, 0, b"1\n").await;
    assert_eq!(line(&mut server).await, "error 入站连接过多");
    ended(&mut server).await;
    assert_eq!(answerer.idle.queue().len(), 64);
    drop((waiting, answering));
}

#[tokio::test]
async fn line_boundaries_preserve_payload_and_keep_failure_reasons_on_one_line() {
    let valid = "a-._9".repeat(12) + "1234";
    assert_eq!(id(&valid).unwrap().len(), 64);
    assert!(id(&(valid + "5")).is_err());
    let (mut reader, mut writer) = duplex(1024);
    refuse(&mut writer, &format!("第一行\n第二行{}", "长".repeat(512)))
        .await
        .unwrap();
    let message = line(&mut reader).await;
    assert!(message.starts_with("error 第一行 第二行"));
    assert!(message.len() <= 6 + 512);
    assert!(message.len() >= 6 + 510);
    ended(&mut reader).await;
}
