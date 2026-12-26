//! Making a host a node, stopped at every point on the way, and what a node
//! says to its server.

use super::{
    Cluster,
    container::Spec,
    database::{Database, VOLUME, relay},
    executor::{Executor, Halt},
    fixture::Fake,
    journal::Volume,
    node::{Arguments, Store, prepare},
};
use ferry_protocol::cluster::{Phase, Ready, Status};
use std::{net::IpAddr, path::Path, sync::Arc, time::Duration};

const TICK: Duration = Duration::from_millis(1);

fn arguments(text: &str) -> anyhow::Result<Arguments> {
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
        let answer = cluster.plan(store.get().plan(gateway)).await;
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
    let limited = tokio::time::timeout(Duration::from_millis(100), database.start()).await;
    assert!(limited.is_err(), "still waiting");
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
    assert!(make(first, Some("ferry:2")).await.is_err());
    assert_eq!(host.calls(), calls, "nothing on the host was touched");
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
    let plan = node.plan("172.18.0.1".parse().unwrap());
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

/// A client talks to the database only while the gate is open, and an open
/// connection ends with it.
#[tokio::test]
async fn the_gate_ends_database_connections() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    let (gate, open) = tokio::sync::watch::channel(None);
    let (near, far) = tokio::io::duplex(1024);
    relay(far, open.clone()).await.unwrap_err();
    drop(near);
    gate.send_replace(Some(address));
    let (mut near, far) = tokio::io::duplex(1024);
    let relaying = tokio::spawn(relay(far, open));
    near.write_all(b"query").await.unwrap();
    let mut answer = [0; 5];
    near.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"query");
    gate.send_replace(None);
    relaying.await.unwrap().unwrap();
    assert_eq!(near.read(&mut answer).await.unwrap(), 0);
}
