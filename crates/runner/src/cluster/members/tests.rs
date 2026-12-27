use super::*;
use crate::cluster::{
    channel::{self, Offer, Purpose},
    link::Links,
    node_tests::node,
};
use axum::{Json, Router, routing::post};
use ferry_protocol::cluster::{
    certificates::{Authority, create_authority, issue},
    members::{INTERNAL, Member, Members},
};
use std::{net::SocketAddr, path::Path, sync::Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const TICK: Duration = Duration::from_millis(1);

/// Several hosts on this one, each with its cluster port, and a database
/// that sends everything back.
pub(in crate::cluster) struct Lab {
    authority: Authority,
    pub(in crate::cluster) members: Members,
    pub(in crate::cluster) hosts: Vec<Host>,
}

pub(in crate::cluster) struct Host {
    _dir: tempfile::TempDir,
    pub(in crate::cluster) store: Arc<Store>,
    pub(in crate::cluster) peers: Arc<Peers>,
    pub(in crate::cluster) links: Arc<Links>,
    listener: Option<TcpListener>,
    serving: Option<tokio::task::JoinHandle<()>>,
}

impl Lab {
    pub(in crate::cluster) async fn new(count: usize) -> Self {
        let authority = create_authority("c-1").unwrap();
        let mut lab = Self {
            authority,
            members: Members {
                version: 1,
                ..Default::default()
            },
            hosts: vec![],
        };
        for index in 0..count {
            lab.add(index).await;
        }
        for host in &mut lab.hosts {
            host.store.update_members(lab.members.clone()).unwrap();
            host.store
                .route
                .send_replace(super::super::failover::route::Route {
                    generation: Some("test".into()),
                    ..Default::default()
                });
            host.serve(database().await);
        }
        lab
    }

    async fn add(&mut self, index: usize) {
        let role = match index {
            0 => MemberRole::Database,
            _ => MemberRole::Server,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let node = node(&self.authority, &index.to_string(), role, at);
        self.members.active.push(Member {
            id: node.id.clone(),
            name: format!("host-{index}"),
            domain: None,
            place: node.arguments.place(),
            role,
            serial: node.certificates.serial.clone(),
            public_key: node.certificates.public_key().unwrap(),
            host_id: None,
            online: true,
            paths: vec![],
            health: Default::default(),
        });
        let store = Arc::new(Store::create(dir.path(), node).unwrap());
        self.hosts.push(Host {
            _dir: dir,
            peers: Peers::new(store.clone()),
            links: Arc::default(),
            store,
            listener: Some(listener),
            serving: None,
        });
    }

    fn announce(&mut self, change: impl FnOnce(&mut Members)) {
        change(&mut self.members);
        self.members.version += 1;
        for host in &self.hosts {
            host.store.update_members(self.members.clone()).unwrap();
        }
    }
}

impl Host {
    fn serve(&mut self, database: SocketAddr) {
        let (gate, open) = watch::channel(Some(database));
        let server = Arc::new(Upstream::fixed(database, &self.store));
        let offer = Offer {
            store: self.store.clone(),
            server: server.clone(),
            local_server: server,
            database: open,
            links: self.links.clone(),
            #[cfg(target_os = "linux")]
            replicas: None,
        };
        let listener = self.listener.take().unwrap();
        self.serving = Some(tokio::spawn(async move {
            let _gate = gate;
            let _ = channel::serve(listener, Arc::new(offer)).await;
        }));
    }
}

async fn database() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                if let Ok(first) = read.read_u8().await {
                    if first == 0 {
                        // The test SQL client uses PostgreSQL's empty v3 startup packet.
                        if read.read_exact(&mut [0; 8]).await.is_err() {
                            return;
                        }
                    } else if write.write_u8(first).await.is_err() {
                        return;
                    }
                }
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    address
}

async fn database_dial(peers: &Peers) -> anyhow::Result<channel::Stream> {
    let mut stream = peers.dial(Purpose::Database).await?;
    let request = super::super::database::RouteRequest {
        generation: Some("test".into()),
        maintenance: false,
    };
    let _ = super::super::join::write(&mut stream, &request).await;
    let _ = stream.write_all(&[0, 0, 0, 9, 0, 3, 0, 0, 0]).await;
    Ok(stream)
}

async fn echo(stream: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin)) -> bool {
    let mut answer = [0; 5];
    stream.write_all(b"query").await.is_ok()
        && stream.flush().await.is_ok()
        && stream.read_exact(&mut answer).await.is_ok()
        && &answer == b"query"
}

#[tokio::test]
async fn members_reach_the_database_and_the_server_of_the_first_host() {
    let lab = Lab::new(3).await;
    for host in &lab.hosts[1..] {
        for purpose in [Purpose::Database, Purpose::Server] {
            let mut stream = if purpose == Purpose::Database {
                database_dial(&host.peers).await.unwrap()
            } else {
                host.peers.dial(purpose).await.unwrap()
            };
            assert!(echo(&mut stream).await);
        }
    }
    // A host without either offers neither.
    let other = &lab.members.active[2];
    let mut stream = lab.hosts[1]
        .peers
        .dial_member(other, Purpose::Database)
        .await
        .unwrap();
    assert!(!echo(&mut stream).await);
}

#[tokio::test]
async fn a_removed_member_loses_what_it_has_and_gets_nothing_new() {
    let mut lab = Lab::new(3).await;
    let mut gone = database_dial(&lab.hosts[1].peers).await.unwrap();
    let mut stays = database_dial(&lab.hosts[2].peers).await.unwrap();
    assert!(echo(&mut gone).await && echo(&mut stays).await);
    // Only told to the others: the removed one may not listen any more.
    let (removed, peers) = (lab.hosts[1].store.get(), lab.hosts[1].peers.clone());
    let kept = lab.hosts.remove(1);
    lab.announce(|members| {
        members.active.remove(1);
        members.denied.push(removed.certificates.serial.clone());
    });
    let ended = tokio::time::timeout(Duration::from_secs(5), gone.read(&mut [0; 1])).await;
    assert!(
        matches!(ended.unwrap(), Ok(0) | Err(_)),
        "its connection ends"
    );
    assert!(echo(&mut stays).await, "the others' do not");
    let mut again = database_dial(&peers).await.unwrap();
    assert!(!echo(&mut again).await);
    look_around(kept.store.clone(), peers, None).await;
    assert!(kept.store.get().removed, "it hears why");
}

#[tokio::test]
async fn an_offline_renewal_works_until_the_member_is_removed() {
    let mut lab = Lab::new(2).await;
    let kept = lab.hosts.pop().unwrap();
    let serial = kept.store.get().certificates.serial;
    kept.store.renew_alone(None).unwrap();
    assert_ne!(kept.store.get().certificates.serial, serial);
    let mut live = database_dial(&kept.peers).await.unwrap();
    assert!(echo(&mut live).await);
    lab.announce(|members| {
        let removed = members.active.pop().unwrap();
        members.removed.insert(removed.id, removed.public_key);
        members.denied.push(serial);
    });
    let end = tokio::time::timeout(Duration::from_secs(5), live.read(&mut [0; 1]))
        .await
        .unwrap();
    assert!(matches!(end, Ok(0) | Err(_)));
    let mut again = database_dial(&kept.peers).await.unwrap();
    assert!(!echo(&mut again).await);
    tokio::time::timeout(
        Duration::from_secs(5),
        look_around(kept.store.clone(), kept.peers, None),
    )
    .await
    .unwrap();
    assert!(kept.store.get().removed);
}

#[tokio::test]
async fn a_stopped_certificate_is_refused_even_for_a_member() {
    let mut lab = Lab::new(2).await;
    let serial = lab.hosts[1].store.get().certificates.serial;
    assert!(echo(&mut database_dial(&lab.hosts[1].peers).await.unwrap()).await);
    lab.announce(|members| members.denied.push(serial));
    let mut stream = database_dial(&lab.hosts[1].peers).await.unwrap();
    assert!(!echo(&mut stream).await);
    // Its renewed one is another one.
    lab.hosts[1].store.renew_alone(None).unwrap();
    assert!(echo(&mut database_dial(&lab.hosts[1].peers).await.unwrap()).await);
}

#[tokio::test]
async fn open_connections_survive_a_renewal_on_both_sides() {
    let lab = Lab::new(2).await;
    let mut open = database_dial(&lab.hosts[1].peers).await.unwrap();
    assert!(echo(&mut open).await);
    for host in &lab.hosts {
        host.store.renew_alone(None).unwrap();
    }
    assert!(echo(&mut open).await);
    assert!(echo(&mut database_dial(&lab.hosts[1].peers).await.unwrap()).await);
}

#[tokio::test]
async fn a_dead_address_is_passed_over_and_a_better_one_taken_up_again() {
    let mut lab = Lab::new(2).await;
    let good = lab.members.active[0].place.addresses().next().unwrap();
    // The preferred address is one where nobody listens, for now. It is the
    // IPv6 one because macOS has no second IPv4 loopback address.
    lab.announce(|members| {
        let place = &mut members.active[0].place;
        place.public = place.private.clone();
        place.private = vec!["::1".parse().unwrap()];
    });
    let peers = lab.hosts[1].peers.clone();
    assert!(echo(&mut database_dial(&peers).await.unwrap()).await);
    peers.check().await;
    let paths = peers.paths().borrow().clone();
    assert_eq!(paths.len(), 2, "one result for every way");
    assert!(paths[0].error.is_some() && paths[1].error.is_none());
    assert_eq!(paths[1].address, good);

    // Now somebody does, on the same port of the better address.
    let better = TcpListener::bind(paths[0].address).await.unwrap();
    let database = database().await;
    lab.hosts[0].listener = Some(better);
    let first = lab.hosts[0].serving.take();
    lab.hosts[0].serve(database);
    peers.check().await;
    first.unwrap().abort();
    assert!(
        peers
            .paths()
            .borrow()
            .iter()
            .all(|path| path.error.is_none())
    );
    assert!(echo(&mut database_dial(&peers).await.unwrap()).await);
}

/// The address leads somewhere, but not to the member it is said to be.
#[tokio::test]
async fn another_member_at_the_address_is_not_taken_for_the_right_one() {
    let mut lab = Lab::new(3).await;
    let wrong = lab.members.active[2].place.clone();
    lab.announce(|members| members.active[0].place = wrong);
    let error = lab.hosts[1]
        .peers
        .dial(Purpose::Database)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("host-0"), "{error}");
}

/// The server's side of a report, as far as this one can tell.
#[derive(Default)]
struct Answers {
    calls: Vec<String>,
    next: Vec<Synced>,
    reference_offset_ms: i64,
    reports: Vec<Sync>,
    signed_at: Vec<i64>,
}

async fn server(authority: Authority, answers: Arc<Mutex<Answers>>) -> SocketAddr {
    let note = answers.clone();
    let sync = move |Json(proof): Json<ferry_protocol::cluster::members::SignedCall>| async move {
        let report: Sync = serde_json::from_str(&proof.payload.0).unwrap();
        let mut answers = note.lock().unwrap();
        answers
            .calls
            .push(format!("sync {} {}", report.id, report.version));
        let version = report.version;
        answers.reports.push(report);
        answers.signed_at.push(proof.sent_at);
        Json(match answers.next.len() {
            0 => Synced::Members(Members {
                version,
                ..Default::default()
            }),
            _ => answers.next.remove(0),
        })
    };
    let note = answers.clone();
    let signer = authority.clone();
    let register = move |Json(body): Json<Register>| async move {
        note.lock().unwrap().calls.push("register".into());
        let names = vec!["127.0.0.1".to_owned()];
        let key = body.node.public_key;
        let issued = issue(&body.cluster_id, &signer, &key, Some("41"), names, 365);
        Json(Identity {
            id: "41".into(),
            issued: issued.unwrap(),
        })
    };
    let clock_answers = answers.clone();
    let clock = move || async move {
        let server_ms = now();
        let offset = clock_answers.lock().unwrap().reference_offset_ms;
        Json(ClockSample {
            server_ms,
            reference_ms: server_ms + offset,
        })
    };
    let note = answers;
    let renew = move |Json(proof): Json<ferry_protocol::cluster::members::SignedCall>| async move {
        let body: Renew = serde_json::from_str(&proof.payload.0).unwrap();
        note.lock()
            .unwrap()
            .calls
            .push(format!("renew {}", body.id));
        let names = vec!["127.0.0.1".to_owned()];
        let id = Some(body.id.as_str());
        Json(issue("c-1", &authority, &body.public_key, id, names, 365).unwrap())
    };
    let app = Router::new()
        .route(&format!("{INTERNAL}/clock"), post(clock))
        .route(&format!("{INTERNAL}/sync"), post(sync))
        .route(&format!("{INTERNAL}/register"), post(register))
        .route(&format!("{INTERNAL}/renew"), post(renew));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

#[tokio::test]
async fn clock_skew_is_reported_without_renewing_and_does_not_prevent_sync() {
    use ferry_protocol::cluster::members::{Filesystem, Space};
    let dir = tempfile::tempdir().unwrap();
    let (store, answers, server) = alone(dir.path(), "7", MemberRole::Server).await;
    answers.lock().unwrap().reference_offset_ms = -40_000;
    store
        .update(|node| node.certificates.valid_until = now())
        .unwrap();
    store.disks.send_replace(
        [(
            Filesystem::Docker,
            Space {
                available: 9,
                total: 100,
            },
        )]
        .into(),
    );
    let peers = Peers::new(store.clone());
    assert!(step(&store, &server, &peers, None, None).await.unwrap());
    {
        let answer = answers.lock().unwrap();
        assert_eq!(answer.calls, ["sync 7 0"]);
        assert!(answer.signed_at[0].abs_diff(now()) < 2_000);
        let report = &answer.reports[0];
        assert!(report.clock_offset_ms.unwrap() > 30_000);
        assert!(report.disks[&Filesystem::Docker].below(10));
    }
    answers.lock().unwrap().reference_offset_ms = 0;
    assert!(step(&store, &server, &peers, None, None).await.unwrap());
    assert_eq!(
        answers.lock().unwrap().calls,
        ["sync 7 0", "sync 7 0", "renew 7"]
    );
}

async fn alone(
    dir: &Path,
    id: &str,
    role: MemberRole,
) -> (Arc<Store>, Arc<Mutex<Answers>>, Upstream) {
    let authority = create_authority("c-1").unwrap();
    let at = "127.0.0.1:7443".parse().unwrap();
    let store = Arc::new(Store::create(dir, node(&authority, id, role, at)).unwrap());
    let answers = Arc::new(Mutex::new(Answers::default()));
    let address = server(authority, answers.clone()).await;
    let upstream = Upstream::fixed(address, &store);
    (store, answers, upstream)
}

#[tokio::test]
async fn the_first_host_registers_once_and_keeps_the_list_it_gets() {
    let dir = tempfile::tempdir().unwrap();
    let (store, answers, server) = alone(dir.path(), "", MemberRole::Database).await;
    let peers = Peers::new(store.clone());
    assert!(step(&store, &server, &peers, None, None).await.unwrap());
    assert_eq!(store.get().id, "41");
    let list = Members {
        version: 5,
        denied: vec!["aa".into()],
        ..Default::default()
    };
    answers
        .lock()
        .unwrap()
        .next
        .push(Synced::Members(list.clone()));
    assert!(step(&store, &server, &peers, None, None).await.unwrap());
    let kept = Store::load(dir.path()).unwrap().unwrap().get();
    assert_eq!(
        (kept.id.as_str(), &kept.members),
        ("41", &list),
        "after a restart too"
    );
    step(&store, &server, &peers, None, None).await.unwrap();
    // A database from before the registration: it is done again.
    answers.lock().unwrap().next.push(Synced::Removed);
    assert!(step(&store, &server, &peers, None, None).await.unwrap());
    assert!(step(&store, &server, &peers, None, None).await.unwrap());
    let calls = answers.lock().unwrap().calls.join(",");
    assert_eq!(calls, "register,sync 41 0,sync 41 5,sync 41 5,register");
}

#[tokio::test]
async fn a_removed_host_stops_asking_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (store, answers, server) = alone(dir.path(), "7", MemberRole::Server).await;
    answers.lock().unwrap().next.push(Synced::Removed);
    let (health, seen) = watch::channel(Health::Waiting(String::new()));
    let (server, peers) = (Arc::new(server), Peers::new(store.clone()));
    keep(
        store,
        server.clone(),
        peers.clone(),
        health.clone(),
        TICK,
        #[cfg(target_os = "linux")]
        watch::channel(super::Snapshot::default()).1,
        watch::channel(super::super::failover::Status::default()).1,
    )
    .await;
    assert!(matches!(&*seen.borrow(), Health::Refused(why) if why.contains("移出")));
    let again = Arc::new(Store::load(dir.path()).unwrap().unwrap());
    keep(
        again,
        server,
        peers,
        health,
        TICK,
        #[cfg(target_os = "linux")]
        watch::channel(super::Snapshot::default()).1,
        watch::channel(super::super::failover::Status::default()).1,
    )
    .await;
    assert_eq!(answers.lock().unwrap().calls.len(), 1);
}

#[tokio::test]
async fn the_original_database_host_can_be_removed_under_protection() {
    let dir = tempfile::tempdir().unwrap();
    let (store, answers, server) = alone(dir.path(), "1", MemberRole::Database).await;
    let mut record = crate::cluster::failover::Record::default();
    record.protected = true;
    store.decision.send_replace(record);
    answers.lock().unwrap().next.push(Synced::Removed);
    let peers = Peers::new(store.clone());
    assert!(!step(&store, &server, &peers, None, None).await.unwrap());
    let kept = Store::load(dir.path()).unwrap().unwrap().get();
    assert!(kept.removed);
    assert_eq!(kept.id, "1");
}

#[tokio::test]
async fn a_certificate_is_renewed_long_before_it_ends() {
    let day = 24 * 3_600_000;
    assert!(due(0, 0), "one of unknown end");
    assert!(!due(365 * day, 0) && !due(121 * day, 0));
    assert!(due(119 * day, 0) && due(-day, 0));

    let dir = tempfile::tempdir().unwrap();
    let (store, answers, server) = alone(dir.path(), "7", MemberRole::Server).await;
    let before = store.get().certificates;
    store
        .update(|node| node.certificates.valid_until = now() + 100 * day)
        .unwrap();
    let peers = Peers::new(store.clone());
    for _ in 0..2 {
        step(&store, &server, &peers, None, None).await.unwrap();
    }
    assert_ne!(store.get().certificates.serial, before.serial);
    let calls = answers.lock().unwrap().calls.join(",");
    assert_eq!(calls, "sync 7 0,renew 7,sync 7 0", "once is enough");
}

#[tokio::test]
async fn an_old_server_is_named_as_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new({
        let authority = create_authority("c-1").unwrap();
        let at = "127.0.0.1:7443".parse().unwrap();
        Store::create(dir.path(), node(&authority, "", MemberRole::Database, at)).unwrap()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, Router::new()).await });
    let server = Arc::new(Upstream::fixed(address, &store));
    let (health, mut seen) = watch::channel(Health::Waiting(String::new()));
    let keeping = tokio::spawn(keep(
        store.clone(),
        server,
        Peers::new(store),
        health,
        TICK,
        #[cfg(target_os = "linux")]
        watch::channel(super::Snapshot::default()).1,
        watch::channel(super::super::failover::Status::default()).1,
    ));
    let refused =
        |health: &Health| matches!(health, Health::Refused(why) if why.contains("--image"));
    let waited = tokio::time::timeout(Duration::from_secs(5), seen.wait_for(refused)).await;
    assert!(waited.is_ok());
    keeping.abort();
}
