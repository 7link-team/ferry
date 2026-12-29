use super::*;
use crate::cluster::{fixture::Fake, host::Container, node_tests};
use ferry_protocol::cluster::{
    certificates::create_authority,
    members::{MemberRole, Members, Place},
};
use std::sync::Mutex;

pub(super) fn members(ids: &[&str]) -> Members {
    let active: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| Member {
            id: (*id).into(),
            name: format!("host-{id}"),
            domain: None,
            place: Place {
                private: vec![],
                public: vec![],
                port: 443,
                cluster_port: 7443,
            },
            role: if index == 0 {
                MemberRole::Database
            } else {
                MemberRole::Server
            },
            serial: String::new(),
            public_key: String::new(),
            host_id: None,
            online: false,
            paths: vec![],
            health: Default::default(),
        })
        .collect();
    let mut assigned: Vec<_> = active
        .iter()
        .filter(|member| member.role == MemberRole::Server)
        .map(|member| member.id.parse::<u64>().unwrap())
        .collect();
    assigned.sort_unstable();
    Members {
        active,
        replicas: ferry_protocol::cluster::members::ReplicaPlacement {
            assigned: assigned
                .into_iter()
                .take(2)
                .map(|id| id.to_string())
                .collect(),
            replacing: None,
        },
        ..Default::default()
    }
}

#[derive(Default)]
struct State {
    slot: Option<String>,
    discards: Vec<String>,
    streaming: bool,
}

type RemoteStub = Arc<Mutex<State>>;

impl Remote for RemoteStub {
    async fn ask(&self, message: Request) -> anyhow::Result<Reply> {
        let mut primary = self.lock().unwrap();
        let reply = match message {
            Request::Inspect { id } => {
                let usable_slot = id.is_some() && primary.slot == id;
                Reply::Info(Info {
                    system: "123".into(),
                    bytes: 100,
                    usable_slot,
                    streaming: usable_slot && primary.streaming,
                    catching_up: false,
                    lag_bytes: Some(0),
                    lag_seconds: Some(0.0),
                })
            }
            Request::Prepare { id } => {
                primary.slot = Some(id);
                Reply::Prepared(Secret("replica-secret".into()))
            }
            Request::Discard { id } => {
                if primary.slot.as_deref() == Some(id.as_str()) {
                    primary.slot = None;
                }
                primary.discards.push(id);
                Reply::Discarded
            }
            _ => unreachable!(),
        };
        Ok(reply)
    }

    fn removed(&self) -> bool {
        false
    }
}

fn lab() -> (tempfile::TempDir, Follower<Fake, RemoteStub>) {
    let dir = tempfile::tempdir().unwrap();
    let authority = create_authority("c-1").unwrap();
    let mut node = node_tests::node(
        &authority,
        "2",
        MemberRole::Server,
        "127.0.0.1:7443".parse().unwrap(),
    );
    node.members = members(&["1", "2", "3"]);
    let store = Arc::new(Store::create(dir.path(), node).unwrap());
    let host = Fake::new(dir.path().into());
    host.with(|world| {
        world
            .volumes
            .insert(database::VOLUME.into(), Some("c-1".into()));
        world.containers.insert(
            container::name(database::ROLE),
            (
                Container {
                    cluster_id: Some("c-1".into()),
                    generation: Some(1),
                    running: true,
                },
                vec![database::VOLUME.into()],
            ),
        );
    });
    let remote = Arc::new(Mutex::new(State {
        streaming: true,
        ..Default::default()
    }));
    let (report, _) = watch::channel(Report::progress(Progress::Preparing));
    (
        dir,
        Follower {
            host,
            store,
            remote,
            report,
        },
    )
}

async fn installed(follower: &Follower<Fake, RemoteStub>) -> Copy {
    for _ in 0..5 {
        follower.step().await.unwrap();
        if let Some(copy) = follower.store.get().replicas.installed {
            return copy;
        }
    }
    panic!("no installed copy")
}

#[tokio::test]
async fn a_frozen_follower_releases_the_lock_before_sleeping() {
    use std::task::{Context, Waker};

    let (dir, follower) = lab();
    let sockets = dir.path().join("sockets");
    std::fs::create_dir_all(&sockets).unwrap();
    std::fs::write(sockets.join("maintenance"), b"frozen").unwrap();
    assert!(super::super::upgrade::replicas_frozen(dir.path()));

    let mut keep = std::pin::pin!(follower.keep());
    assert!(
        keep.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    assert!(super::super::upgrade::mutation(dir.path()).is_ok());
}

#[test]
fn a_replica_slot_remains_assigned_until_explicit_replacement() {
    let mut selected = members(&["1", "10", "11", "2", "7"]);
    assert_eq!(
        chosen(&selected)
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["2", "7"]
    );
    selected.active.retain(|member| member.id != "2");
    assert_eq!(
        chosen(&selected)
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["7"]
    );
    selected.replicas.replacing = Some(ferry_protocol::cluster::members::Replacement {
        old: "2".into(),
        new: "10".into(),
    });
    assert_eq!(
        chosen(&selected)
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["7", "10"]
    );
    assert_eq!(chosen(&members(&["1", "2"]))[0].id, "2");
    assert!(chosen(&members(&["1"])).is_empty());
}

#[tokio::test]
async fn every_host_call_can_be_interrupted_before_or_after_it() {
    let (_baseline_dir, baseline) = lab();
    for _ in 0..3 {
        baseline.step().await.unwrap();
    }
    let calls = baseline.host.calls();
    assert!(calls > 10);

    for stop in 0..2 * calls {
        let (dir, mut follower) = lab();
        follower.host.with(|world| world.stop_at = Some(stop));
        let mut work = Box::pin(async {
            for _ in 0..3 {
                follower.step().await.unwrap();
            }
        });
        tokio::select! {
            _ = &mut work => panic!("fault {stop} did not interrupt a host call"),
            _ = async {
                while !follower.host.with(|world| world.stopped) {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        drop(work);
        follower.host.with(|world| {
            world.stop_at = None;
            world.stopped = false;
        });
        follower.store = Arc::new(Store::load(dir.path()).unwrap().unwrap());
        let copy = installed(&follower).await;
        follower.host.with(|world| {
            assert!(world.actions.iter().all(|action| {
                !action
                    .split_whitespace()
                    .any(|name| name == container::name(database::ROLE) || name == database::VOLUME)
            }));
            world.actions.clear();
        });
        follower.step().await.unwrap();
        follower.host.with(|world| {
            assert!(world.actions.is_empty(), "{}: {:?}", stop, world.actions);
            assert_eq!(world.volumes.len(), 2);
            assert!(world.volumes.contains_key(&copy.volume));
            assert!(world.volumes.contains_key(database::VOLUME));
            assert_eq!(world.containers.len(), 2);
            assert_eq!(
                world.containers[&container::name(database::ROLE)]
                    .0
                    .generation,
                Some(1)
            );
            assert!(world.containers[&container::name(database::ROLE)].0.running);
        });
    }
}

#[tokio::test]
async fn failed_backup_discards_only_its_own_volume_and_slot() {
    let (_dir, follower) = lab();
    follower.host.with(|world| {
        world
            .volumes
            .insert("other".into(), Some("another-cluster".into()));
        world.replica_backup_fails = true;
    });
    assert!(follower.step().await.is_err());
    let attempt = follower.store.get().replicas.staging.unwrap();
    assert!(!attempt.verified);
    follower
        .host
        .with(|world| world.replica_backup_fails = false);
    follower.step().await.unwrap();
    assert!(follower.store.get().replicas.staging.is_none());
    follower.host.with(|world| {
        assert!(!world.volumes.contains_key(&attempt.volume));
        assert!(world.volumes.contains_key(database::VOLUME));
        assert!(world.volumes.contains_key("other"));
    });
    assert_eq!(
        follower.remote.lock().unwrap().discards,
        [attempt.id.clone()]
    );
    assert_ne!(installed(&follower).await.id, attempt.id);
}

#[tokio::test]
async fn a_missing_established_volume_is_rebuilt_with_a_new_identity() {
    let (_dir, follower) = lab();
    let old = installed(&follower).await;
    follower.host.with(|world| {
        world.volumes.remove(&old.volume);
    });
    follower.step().await.unwrap();
    let new = follower.store.get().replicas.staging.unwrap();
    assert_ne!(new.id, old.id);
    assert!(new.verified);
    follower.step().await.unwrap();
    follower.step().await.unwrap();
    let copies = follower.store.get().replicas;
    assert_eq!(copies.installed.unwrap().id, new.id);
    assert!(copies.retiring.is_none());
}

#[tokio::test]
async fn replacement_keeps_old_volume_until_new_copy_streams() {
    let (_dir, follower) = lab();
    let old = installed(&follower).await;
    {
        let mut primary = follower.remote.lock().unwrap();
        primary.slot = None;
        primary.streaming = false;
    }
    follower.step().await.unwrap();
    follower.step().await.unwrap();
    let new = follower.store.get().replicas.staging.unwrap();
    assert_ne!(new.id, old.id);
    follower
        .host
        .with(|world| assert!(world.volumes.contains_key(&old.volume)));
    follower.remote.lock().unwrap().streaming = true;
    follower.step().await.unwrap();
    let copies = follower.store.get().replicas;
    assert_eq!(copies.installed.unwrap().id, new.id);
    assert_eq!(copies.retiring.unwrap().id, old.id);
    follower
        .host
        .with(|world| assert!(world.volumes.contains_key(&old.volume)));
    follower.step().await.unwrap();
    follower.host.with(|world| {
        assert!(!world.volumes.contains_key(&old.volume));
        assert!(world.volumes.contains_key(&new.volume));
    });
}

#[tokio::test]
async fn a_copy_of_another_postgres_system_is_replaced() {
    let (_dir, follower) = lab();
    let old = installed(&follower).await;
    follower
        .host
        .with(|world| world.replica_system = Some("321".into()));
    follower.step().await.unwrap();
    let new = follower.store.get().replicas.staging.unwrap();
    assert_ne!(new.id, old.id);
    follower.host.with(|world| {
        world.replica_system = None;
        assert!(world.volumes.contains_key(&old.volume));
    });
    follower.step().await.unwrap();
    follower.step().await.unwrap();
    assert_eq!(follower.store.get().replicas.installed.unwrap().id, new.id);
}

#[tokio::test]
async fn removal_during_an_incomplete_copy_cleans_the_local_attempt() {
    let (_dir, follower) = lab();
    follower
        .host
        .with(|world| world.replica_backup_fails = true);
    assert!(follower.step().await.is_err());
    let attempt = follower.store.get().replicas.staging.unwrap();
    follower.store.update(|node| node.removed = true).unwrap();
    follower.step().await.unwrap();
    assert!(follower.store.get().replicas.staging.is_none());
    follower.host.with(|world| {
        assert!(!world.volumes.contains_key(&attempt.volume));
        assert!(
            !world
                .containers
                .contains_key(&container::name(&attempt.role_name(true)))
        );
        assert!(world.volumes.contains_key(database::VOLUME));
    });
}

#[tokio::test]
async fn insufficient_space_precedes_volume_and_slot_creation() {
    let (_dir, follower) = lab();
    follower
        .host
        .with(|world| world.replica_free = Some(RESERVE + 99));
    let failure = follower.step().await.unwrap_err();
    assert!(failure.to_string().contains("磁盘空间不足"));
    assert!(follower.store.get().replicas.staging.is_none());
    assert!(follower.remote.lock().unwrap().slot.is_none());
    follower
        .host
        .with(|world| assert!(world.created_volumes.is_empty()));
    assert!(check_space(RESERVE + 100, 100).is_ok());
}

#[test]
fn credentials_are_only_in_a_private_mounted_passfile() {
    let copy = Copy::new("123".into());
    let secret = Secret("secret-replication-passfile".into());
    for backup in [true, false] {
        let role = copy.role(&secret, backup);
        let spec = Follower::<Fake, RemoteStub>::spec("c-1", &role);
        let args = spec.create_args(Path::new("/files"), Path::new("/socket"));
        assert!(!format!("{args:?}").contains(&secret.0));
        assert!(role.env.is_empty());
        let files = spec.files();
        assert!(files[0].content.is_empty());
        assert_eq!(files[1].owner, Some((POSTGRES, POSTGRES, 0o600)));
        assert!(files[1].content.contains(&secret.0));
    }
}
