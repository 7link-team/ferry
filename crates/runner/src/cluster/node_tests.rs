//! Making a host a node, stopped at every point on the way, and what a node
//! says to its server.

use super::{
    Cluster,
    certificates::Certificates,
    container::Spec,
    database::{Database, VOLUME, relay},
    executor::{Executor, Halt},
    fixture::Fake,
    journal::Volume,
    node::{Arguments, Node, Store, prepare},
};
use ferry_protocol::cluster::{
    Phase, Ready, Status,
    certificates::{Authority, create_authority, create_key},
    members::{MemberRole, Members},
};
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

const TICK: Duration = Duration::from_millis(1);

pub(super) fn arguments(text: &str) -> anyhow::Result<Arguments> {
    #[derive(clap::Parser)]
    struct Cli {
        #[command(flatten)]
        arguments: Arguments,
    }
    let words = std::iter::once("start").chain(text.split_whitespace());
    let cli = <Cli as clap::Parser>::try_parse_from(words)?;
    cli.arguments.validate()?;
    Ok(cli.arguments)
}

fn ips(list: &[&str]) -> Vec<IpAddr> {
    list.iter().map(|text| text.parse().unwrap()).collect()
}

#[test]
fn addresses_may_be_repeated_or_listed_and_come_internal_first() {
    let given = arguments(
        "--public-ip 203.0.113.1 --private-ip 10.0.0.1,fd00::1 --private-ip 192.168.0.1 --port 8443",
    )
    .unwrap();
    let addresses: Vec<_> = given.addresses().collect();
    assert_eq!(
        addresses,
        ips(&["10.0.0.1", "fd00::1", "192.168.0.1", "203.0.113.1"])
    );
    assert_eq!((given.port, given.cluster_port), (8443, 7443));
    assert_eq!(given.urls()[1], "https://[fd00::1]:8443");
    assert_eq!(given.local_url(), "https://10.0.0.1:8443");
    let named = arguments("--public-ip 203.0.113.1 --domain ops.example.com").unwrap();
    assert_eq!(
        named.urls(),
        ["https://ops.example.com", "https://203.0.113.1"]
    );
    assert_eq!(named.local_url(), "https://203.0.113.1");
}

#[test]
fn addresses_nobody_can_use_are_refused() {
    for text in [
        "",
        "--domain ops.example.com",
        "--private-ip 127.0.0.1",
        "--private-ip ::1",
        "--private-ip 0.0.0.0",
        "--private-ip 169.254.1.1",
        "--private-ip fe80::1",
        "--private-ip ::ffff:10.0.0.1",
        "--private-ip 224.0.0.1",
        "--private-ip host",
        "--private-ip 10.0.0.1 --public-ip 10.0.0.1",
        "--private-ip 10.0.0.1 --port 0",
        "--private-ip 10.0.0.1 --port 7443",
        "--private-ip 10.0.0.1 --domain localhost",
        "--private-ip 10.0.0.1 --domain https://ops.example.com",
        "--private-ip 10.0.0.1 --domain 10.0.0.2",
        "--private-ip 10.0.0.1 --domain -a.example.com",
    ] {
        assert!(arguments(text).is_err(), "{text}");
    }
}

#[test]
fn an_address_behind_a_nat_means_listening_on_all_of_them() {
    let interfaces = ips(&["127.0.0.1", "10.0.0.1", "fd00::1"]);
    let binds = |text| arguments(text).unwrap().binds(&interfaces);
    assert_eq!(
        binds("--private-ip 10.0.0.1,fd00::1"),
        ips(&["10.0.0.1", "fd00::1"])
    );
    let nat = "--private-ip 10.0.0.1 --public-ip 203.0.113.1";
    assert_eq!(binds(nat), ips(&["0.0.0.0"]));
    assert_eq!(
        binds("--private-ip 10.0.0.1 --public-ip 2001:db8::1"),
        ips(&["::"])
    );
}

/// A node as it is once it runs, without a host around it.
pub(super) fn node(authority: &Authority, id: &str, role: MemberRole, at: SocketAddr) -> Node {
    let text = format!("--private-ip 10.0.0.1 --cluster-port {}", at.port());
    let mut given = arguments(&text).unwrap();
    // Nobody may advertise it, but in here everybody is there.
    given.private_ip = vec![at.ip()];
    let mut certificates = Certificates {
        ca: authority.certificate.clone(),
        ca_key: Some(authority.key.clone()),
        node: String::new(),
        node_key: create_key().unwrap(),
        serial: String::new(),
        valid_until: 0,
    };
    let (names, id) = (vec![at.ip().to_string()], id.to_owned());
    let own = Some(id.as_str()).filter(|id| !id.is_empty());
    certificates
        .renew_with("c-1", &authority.key, own, names)
        .unwrap();
    Node {
        arguments: given,
        joined_to_replace: None,
        binds: vec![at.ip()],
        cluster_id: "c-1".into(),
        id,
        role,
        host_name: "host".into(),
        image: "ferry:1".into(),
        pinned: "ferry@sha256:1".into(),
        master_key: "ab".repeat(32),
        previous_master_keys: Vec::new(),
        compose: None,
        database_password: "cd".repeat(32),
        superuser_password: String::new(),
        setup_token: "ef".repeat(32),
        host_token: "01".repeat(32),
        certificates,
        database: None,
        database_volume: None,
        data_volume: None,
        protection_intent: false,
        promotion: None,
        protected_record: None,
        raft_member: None,
        raft_retiring: None,
        #[cfg(target_os = "linux")]
        replicas: Default::default(),
        members: Members::default(),
        address_change: None,
        address_recovery: None,
        removed: false,
    }
}

pub(super) async fn prepared(dir: &Path) -> Arc<Store> {
    let authority = create_authority("c-1").unwrap();
    let at = "127.0.0.1:7443".parse().unwrap();
    let node = node(&authority, "1", MemberRole::Database, at);
    Arc::new(Store::create(dir, node).unwrap())
}

#[test]
fn trusted_proxy_accepts_an_ip_or_network() {
    let settings =
        arguments("--private-ip 10.0.0.1 --trusted-proxy 192.0.2.12,2001:db8::/64").unwrap();
    assert_eq!(
        settings.trusted_proxy,
        ["192.0.2.12/32", "2001:db8::/64"].map(|network| network.parse::<ipnet::IpNet>().unwrap())
    );
    assert!(arguments("--private-ip 10.0.0.1 --trusted-proxy proxy.example").is_err());
}

/// Everything `cluster start` and the node program do on a new host.
async fn whole(host: &Fake, dir: &Path) -> Result<(Arc<Store>, Status), String> {
    let given = arguments("--private-ip 10.0.0.1").unwrap();
    let store = prepare(host, dir, &given, None, &[])
        .await
        .map_err(|error| format!("{error:#}"))?;
    let database = Database::new(host.clone(), store.clone(), TICK);
    let address = loop {
        match database.start().await {
            Ok(address) => break address,
            Err(Halt::Action(_)) => tokio::time::sleep(TICK).await,
            Err(Halt::Final(error)) => return Err(format!("{error:#}")),
        }
    };
    assert_eq!(address.port(), 5432);
    let (cluster, inbox) = Cluster::new(true);
    let executor = Executor::new(dir.into(), host.clone(), cluster.shared.clone(), TICK);
    let deploying = async {
        cluster.settled().await;
        let gateway = "172.18.0.1".parse().unwrap();
        let answer = cluster
            .plan(store.get().plan(gateway, &store.image().unwrap(), 1, false))
            .await;
        assert_eq!(answer.refused, None);
        cluster.settled().await;
        cluster.status().await.0
    };
    let status = tokio::select! {
        _ = executor.run(inbox) => panic!("the executor must not end"),
        status = deploying => status,
    };
    Ok((store, status))
}

async fn until_stopped<T>(host: &Fake, work: impl Future<Output = T>) -> Option<T> {
    let stopped = async {
        while !host.with(|world| world.stopped) {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = stopped => None,
        result = work => Some(result),
    }
}

#[tokio::test]
async fn a_new_host_is_set_up_from_every_stop_with_the_secrets_it_began_with() {
    for stop in 0.. {
        let dir = tempfile::tempdir().unwrap();
        let host = Fake::new(dir.path().into());
        let mut finished = false;
        let mut began = None;
        for stop in [stop, stop % 19] {
            let calls = host.calls();
            host.with(|world| world.stop_at = Some(2 * calls + stop));
            finished = until_stopped(&host, whole(&host, dir.path()))
                .await
                .is_some();
            host.with(|world| {
                world.stopped = false;
                world.stop_at = None;
            });
            let secrets = Store::load(dir.path()).unwrap().map(|store| {
                let node = store.get();
                (node.cluster_id, node.setup_token, node.database_password)
            });
            if began.is_some() {
                assert_eq!(secrets, began, "stop {stop}");
            }
            began = secrets;
            if finished {
                break;
            }
        }
        let (store, status) = whole(&host, dir.path()).await.unwrap();
        let node = store.get();
        assert_eq!(status.phase, Some(Phase::Committed), "{status:?}");
        assert_eq!(node.database, Some(Volume::Established));
        if let Some(began) = began {
            assert_eq!(began.1, node.setup_token, "stop {stop}");
        }
        host.with(|world| {
            let names: Vec<_> = world.containers.keys().map(String::as_str).collect();
            assert_eq!(names, ["ferry-cluster-database", "ferry-cluster-ferry"]);
            assert!(world.containers.values().all(|(found, _)| found.running));
            assert_eq!(world.volumes.len(), 2);
            // Doing it once more changes nothing.
            world.actions.clear();
        });
        whole(&host, dir.path()).await.unwrap();
        host.with(|world| assert!(world.actions.is_empty(), "{:?}", world.actions));
        if finished {
            assert!(stop > 60, "{stop}");
            return;
        }
    }
}

#[tokio::test]
async fn a_database_that_never_answered_starts_over_and_one_that_did_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let host = Fake::new(dir.path().into());
    let given = arguments("--private-ip 10.0.0.1").unwrap();
    let store = prepare(&host, dir.path(), &given, None, &[]).await.unwrap();
    let database = Database::new(host.clone(), store.clone(), TICK);
    host.with(|world| world.silent = true);
    // Interrupted once it runs, however long a busy computer takes until then.
    let running = async {
        while !host.with(|world| world.containers.contains_key("ferry-cluster-database")) {
            tokio::time::sleep(TICK).await;
        }
    };
    tokio::select! {
        _ = database.start() => panic!("it never answers"),
        () = running => {}
    }
    assert_eq!(store.get().database, Some(Volume::Creating));
    host.with(|world| world.silent = false);
    database.start().await.ok().unwrap();
    let removed = format!("remove volume {VOLUME}");
    let count = || host.with(|world| world.actions.iter().filter(|a| **a == removed).count());
    assert_eq!(count(), 1);

    // It stopped, as after a crash or a restart of Docker.
    host.with(|world| {
        let (found, _) = world.containers.get_mut("ferry-cluster-database").unwrap();
        found.running = false;
        world.actions.clear();
    });
    database.start().await.ok().unwrap();
    host.with(|world| assert_eq!(world.actions, ["start ferry-cluster-database"]));

    // The container may go, the volume may not.
    host.with(|world| {
        world.containers.clear();
        world.volumes.remove(VOLUME);
        world.actions.clear();
    });
    let Err(Halt::Final(error)) = database.start().await else {
        panic!("a lost volume must stop everything");
    };
    assert!(error.to_string().contains("已丢失"), "{error}");
    host.with(|world| {
        assert!(world.actions.is_empty(), "{:?}", world.actions);
        assert!(world.volumes.is_empty());
    });
}

#[tokio::test]
async fn the_same_command_is_accepted_again_and_another_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let host = Fake::new(dir.path().into());
    let first = arguments("--private-ip 10.0.0.1").unwrap();
    let make = |given: Arguments, image: Option<&'static str>| {
        let (host, dir) = (host.clone(), dir.path().to_owned());
        async move { prepare(&host, &dir, &given, image, &[]).await }
    };
    let store = make(first.clone(), Some("ferry:1")).await.unwrap();
    let calls = host.calls();
    for image in [None, Some("ferry:1")] {
        let again = make(first.clone(), image).await.unwrap();
        assert_eq!(again.get().master_key, store.get().master_key);
    }
    for text in [
        "--private-ip 10.0.0.2",
        "--private-ip 10.0.0.1 --port 8443",
        "--private-ip 10.0.0.1 --domain ops.example.com",
        "--public-ip 10.0.0.1",
    ] {
        let error = make(arguments(text).unwrap(), None).await.err().unwrap();
        assert!(
            error.to_string().contains("参数与当时不同"),
            "{text}: {error}"
        );
    }
    assert_eq!(host.calls(), calls, "nothing on the host was touched");
    // Another image is a wish for the running program, beside its own file.
    let before = std::fs::read(dir.path().join("node.json")).unwrap();
    let store = make(first, Some("ferry:2")).await.unwrap();
    assert!(store.image().unwrap().pinned.starts_with("ferry:2@sha256:"));
    assert_eq!(std::fs::read(dir.path().join("node.json")).unwrap(), before);
}

#[tokio::test]
async fn data_nobody_here_knows_is_left_alone() {
    let given = arguments("--private-ip 10.0.0.1").unwrap();
    let leftovers: [fn(&mut super::fixture::World); 3] = [
        |world| drop(world.volumes.insert(VOLUME.into(), Some("other".into()))),
        |world| drop(world.volumes.insert("ferry-cluster-data-1".into(), None)),
        |world| std::fs::write(world.dir.join("journal.json"), "{}").unwrap(),
    ];
    for leave in leftovers {
        let dir = tempfile::tempdir().unwrap();
        let host = Fake::new(dir.path().into());
        host.with(leave);
        let error = prepare(&host, dir.path(), &given, None, &[])
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("拒绝初始化"), "{error}");
        assert!(Store::load(dir.path()).unwrap().is_none());
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("node.json"), "{").unwrap();
    let host = Fake::new(dir.path().into());
    assert!(prepare(&host, dir.path(), &given, None, &[]).await.is_err());
}

#[tokio::test]
async fn the_server_gets_its_secrets_in_files_and_trusts_only_the_gateway() {
    let dir = tempfile::tempdir().unwrap();
    let host = Fake::new(dir.path().into());
    let given = arguments("--private-ip 10.0.0.1").unwrap();
    let store = prepare(&host, dir.path(), &given, None, &[]).await.unwrap();
    let node = store.get();
    let plan = node.plan(
        "172.18.0.1".parse().unwrap(),
        &store.image().unwrap(),
        1,
        false,
    );
    plan.validate().unwrap();
    let role = &plan.roles[0];
    assert_eq!(role.env["FERRY_TRUSTED_PROXIES"].0, "172.18.0.1/32");
    assert_eq!(role.env["FERRY_SECURE_COOKIE"].0, "true");
    assert!(role.ports.is_empty(), "only reachable through the entry");
    assert!(matches!(&role.ready, Ready::Http { address, .. } if address.ip().is_unspecified()));
    let spec = Spec {
        role,
        cluster_id: &plan.cluster_id,
        generation: 1,
        database: false,
        isolated: false,
    };
    let args = format!("{:?}", spec.create_args(Path::new("f"), Path::new("s")));
    for secret in [
        &node.setup_token,
        &node.host_token,
        &node.database_password,
        &node.superuser_password,
        &node.master_key,
    ] {
        assert_eq!(secret.len(), 64);
        assert!(!args.contains(secret.as_str()));
        assert!(!format!("{plan:?}").contains(secret.as_str()));
    }
}

#[tokio::test]
async fn a_route_change_disconnects_busy_sessions_before_the_new_primary_answers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn database(tag: u8) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let length = stream.read_u32().await.unwrap();
                    let mut startup = vec![0; length as usize - 4];
                    stream.read_exact(&mut startup).await.unwrap();
                    while stream.read_u8().await.is_ok() {
                        if stream.write_u8(tag).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (address, task)
    }

    async fn client(
        open: &super::database::Gate,
        store: &Arc<Store>,
    ) -> (
        tokio::io::DuplexStream,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        let (mut near, far) = tokio::io::duplex(128);
        let (gate, store) = (open.clone(), store.clone());
        let task = tokio::spawn(async move { relay(far, gate, &store, false).await });
        let settings = b"user\0ferry\0database\0ferry\0\0";
        near.write_u32((settings.len() + 8) as u32).await.unwrap();
        near.write_u32(196608).await.unwrap();
        near.write_all(settings).await.unwrap();
        (near, task)
    }

    let dir = tempfile::tempdir().unwrap();
    let authority = create_authority("c-1").unwrap();
    let store = Arc::new(
        Store::create(
            dir.path(),
            node(
                &authority,
                "1",
                MemberRole::Database,
                "127.0.0.1:7443".parse().unwrap(),
            ),
        )
        .unwrap(),
    );
    let (first, first_task) = database(1).await;
    let (second, second_task) = database(2).await;
    let (gate, open) = tokio::sync::watch::channel(None);
    let (_, far) = tokio::io::duplex(128);
    assert!(relay(far, open.clone(), &store, false).await.is_err());
    gate.send_replace(Some(first));

    tokio::time::timeout(Duration::from_secs(2), async {
        let mut busy = Vec::new();
        for _ in 0..12 {
            let (mut connection, task) = client(&open, &store).await;
            connection.write_u8(1).await.unwrap();
            assert_eq!(connection.read_u8().await.unwrap(), 1);
            busy.push((connection, task));
        }
        gate.send_replace(None);
        gate.send_replace(Some(second));
        for (mut connection, task) in busy {
            task.await.unwrap().unwrap();
            assert_eq!(connection.read(&mut [0]).await.unwrap(), 0);
        }
        let (mut connection, task) = client(&open, &store).await;
        connection.write_u8(2).await.unwrap();
        assert_eq!(connection.read_u8().await.unwrap(), 2);
        gate.send_replace(None);
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
    first_task.abort();
    second_task.abort();
}

#[tokio::test]
async fn a_joined_host_takes_files_before_it_takes_work() {
    let dir = tempfile::tempdir().unwrap();
    let authority = create_authority("c-1").unwrap();
    let at = "10.0.0.2:7443".parse().unwrap();
    let node = node(&authority, "2", MemberRole::Server, at);
    let store = Store::create(dir.path(), node).unwrap();
    let image = store.image().unwrap();
    let gateway = "172.18.0.1".parse().unwrap();
    let plan = store.get().plan(gateway, &image, 1, false);
    let role = &plan.roles[0];
    assert_eq!(role.env["FERRY_STANDBY"].0, "true");
    assert_eq!(role.env["FERRY_CLUSTER_LINK"].0, "/run/ferry-database");
    assert_eq!(role.env["FERRY_CLUSTER_MEMBER"].0, "2");
    assert_eq!(role.env["FERRY_ARTIFACT_STORE"].0, "cluster");
    let files: Vec<_> = role
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.mode))
        .collect();
    assert_eq!(
        files,
        [
            ("/etc/ferry/master.key", 0o600),
            ("/etc/ferry/local-operator-token", 0o400)
        ]
    );
    assert_eq!(role.env["FERRY_LOCAL_OPERATOR_TOKEN_FILE"].0, files[1].0);
    assert!(!role.env.contains_key("FERRY_SETUP_TOKEN_FILE"));
    assert!(!role.env.contains_key("FERRY_HOST_TOKEN_FILE"));
    assert!(
        role.env["FERRY_DATABASE_URL"]
            .0
            .contains("host=/run/ferry-database")
    );
    assert!(matches!(&role.ready, Ready::Http { path, .. } if path == "/api/status"));
    let promoted = store.get().plan(gateway, &image, 2, true);
    let role = &promoted.roles[0];
    assert!(!role.env.contains_key("FERRY_STANDBY"));
    assert_eq!(role.env["FERRY_CLUSTER_LINK"].0, "/run/ferry-database");
    assert_eq!(role.env["FERRY_CLUSTER_MEMBER"].0, "2");
    assert_eq!(role.env["FERRY_ARTIFACT_STORE"].0, "cluster");
    assert_eq!(
        role.files
            .iter()
            .map(|file| (file.path.as_str(), file.mode))
            .collect::<Vec<_>>(),
        files
    );
    assert_eq!(role.env["FERRY_LOCAL_OPERATOR_TOKEN_FILE"].0, files[1].0);
    assert!(!role.env.contains_key("FERRY_SETUP_TOKEN_FILE"));
    assert!(!role.env.contains_key("FERRY_HOST_TOKEN_FILE"));
    assert!(matches!(&role.ready, Ready::Http { path, .. } if path == "/api/ready"));
}

#[tokio::test]
async fn first_registration_changes_the_working_server_plan() {
    let dir = tempfile::tempdir().unwrap();
    let store = prepared(dir.path()).await;
    store.update(|node| node.id.clear()).unwrap();
    let image = store.image().unwrap();
    let gateway = "172.18.0.1".parse().unwrap();
    let first = store.get().plan(gateway, &image, 1, false);
    assert!(!first.roles[0].env.contains_key("FERRY_CLUSTER_LINK"));
    assert!(!first.roles[0].env.contains_key("FERRY_CLUSTER_MEMBER"));
    let member_id = store.member_id.subscribe();
    store.update(|node| node.id = "42".into()).unwrap();
    assert!(member_id.has_changed().unwrap());
    let next = store.get().plan(gateway, &image, 2, false);
    assert_eq!(
        next.roles[0].env["FERRY_CLUSTER_LINK"].0,
        "/run/ferry-database"
    );
    assert_eq!(next.roles[0].env["FERRY_CLUSTER_MEMBER"].0, "42");
}

/// As written by the version before there were members.
#[tokio::test]
async fn a_host_installed_before_there_were_members_is_taken_over() {
    let dir = tempfile::tempdir().unwrap();
    let store = prepared(dir.path()).await;
    let mut old = serde_json::to_value(store.get()).unwrap();
    for later in ["id", "role", "members", "removed"] {
        old.as_object_mut().unwrap().remove(later).unwrap();
    }
    for later in ["serial", "valid_until"] {
        let certificates = old["certificates"].as_object_mut().unwrap();
        certificates.remove(later).unwrap();
    }
    super::journal::write_versioned(dir.path(), "node.json", &old).unwrap();
    let node = Store::load(dir.path()).unwrap().unwrap().get();
    assert_eq!((node.id.as_str(), node.role), ("", MemberRole::Database));
    assert!(node.certificates.ca_key.is_some());
}

#[tokio::test]
async fn a_certificate_is_renewed_without_a_server_by_the_recovery_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = prepared(dir.path()).await;
    let recovery = |of: &Store| -> super::certificates::Recovery {
        let certificates = of.get().certificates;
        super::certificates::Recovery {
            ca_certificate: certificates.ca,
            ca_private_key: certificates.ca_key.unwrap(),
        }
    };
    let (own, before) = (recovery(&store), store.get().certificates.serial);
    store
        .update(|node| node.certificates.ca_key = None)
        .unwrap();
    assert!(store.renew_alone(None).is_err(), "no key at hand");
    let elsewhere = tempfile::tempdir().unwrap();
    let foreign = recovery(&*prepared(elsewhere.path()).await);
    assert!(store.renew_alone(Some(&foreign)).is_err());
    assert_eq!(store.get().certificates.serial, before);
    let mut seen = store.watch_tls();
    store.renew_alone(Some(&own)).unwrap();
    assert_ne!(store.get().certificates.serial, before);
    assert!(seen.has_changed().unwrap(), "listeners use it at once");
    seen.mark_unchanged();
    let kept = Store::load(dir.path()).unwrap().unwrap().get();
    assert_eq!(kept.certificates.serial, store.get().certificates.serial);
    assert!(
        kept.certificates.ca_key.is_none(),
        "the key stays with the operator"
    );
}
