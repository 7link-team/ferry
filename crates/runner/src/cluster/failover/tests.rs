use super::*;
use ferry_protocol::cluster::members::{Member, Place};
use std::sync::Mutex;

type Running = Arc<Mutex<BTreeMap<u64, Raft>>>;

#[derive(Clone)]
pub(super) struct Links {
    hosts: Running,
    source: u64,
}

impl Links {
    pub(super) async fn send(&self, target: u64, request: Request) -> anyhow::Result<Reply> {
        let raft = {
            let hosts = self.hosts.lock().unwrap();
            ensure!(hosts.contains_key(&self.source), "sender is offline");
            hosts.get(&target).context("target is offline")?.clone()
        };
        network::dispatch(&raft, request).await
    }
}

struct Group {
    root: tempfile::TempDir,
    hosts: Running,
    disks: Mutex<BTreeMap<u64, store::Store>>,
}

impl Group {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            hosts: Running::default(),
            disks: Mutex::default(),
        }
    }

    fn dir(&self, id: u64) -> PathBuf {
        self.root.path().join(id.to_string())
    }

    async fn start(&self, id: u64, initialized: bool) -> anyhow::Result<(Raft, store::Store)> {
        let dir = self.dir(id);
        std::fs::create_dir_all(&dir)?;
        let disk = store::Store::open(&dir, "group", id, initialized)?;
        let config = openraft::Config {
            snapshot_policy: SnapshotPolicy::LogsSinceLast(8),
            replication_lag_threshold: 8,
            ..settings()
        };
        let raft = Raft::new(
            id,
            Arc::new(config.validate()?),
            Network::Memory(Links {
                hosts: self.hosts.clone(),
                source: id,
            }),
            disk.clone(),
            disk.clone(),
        )
        .await?;
        self.hosts.lock().unwrap().insert(id, raft.clone());
        self.disks.lock().unwrap().insert(id, disk.clone());
        Ok((raft, disk))
    }

    async fn stop(&self, id: u64) {
        let raft = self.hosts.lock().unwrap().remove(&id).unwrap();
        raft.shutdown().await.unwrap();
    }

    fn disk(&self, raft: &Raft) -> store::Store {
        self.disks
            .lock()
            .unwrap()
            .get(raft.node_id())
            .unwrap()
            .clone()
    }

    async fn leader(&self) -> Raft {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let nodes: Vec<_> = self.hosts.lock().unwrap().values().cloned().collect();
                for node in nodes {
                    if node.is_leader() && has_quorum(&node).await {
                        return node;
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("no leader with quorum")
    }
}

fn members(ids: impl IntoIterator<Item = u64>) -> Members {
    let ids: Vec<_> = ids.into_iter().collect();
    let mut assigned: Vec<_> = ids.iter().copied().filter(|id| *id != 1).collect();
    assigned.sort_unstable();
    Members {
        replicas: ferry_protocol::cluster::members::ReplicaPlacement {
            assigned: assigned
                .into_iter()
                .take(2)
                .map(|id| id.to_string())
                .collect(),
            replacing: None,
        },
        active: ids
            .into_iter()
            .map(|id| Member {
                id: id.to_string(),
                name: id.to_string(),
                domain: None,
                place: Place {
                    private: vec![],
                    public: vec![],
                    port: 443,
                    cluster_port: 7443,
                },
                role: if id == 1 {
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
            .collect(),
        ..Default::default()
    }
}

async fn wait(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Raft did not converge");
}

fn voters(disk: &store::Store) -> Vec<BTreeSet<u64>> {
    disk.applied()
        .unwrap()
        .membership
        .membership()
        .get_joint_config()
        .clone()
}

#[test]
fn protected_voters_require_delisting_and_listing_the_covered_learner() {
    let make_copy = |member_id| CopyId {
        member_id,
        replica_id: member_id.to_string(),
    };
    let voters = BTreeSet::from([1, 2, 3]);
    let active = BTreeSet::from([1, 2, 3, 4]);
    let mut record = Record::default();
    record.protected = true;
    record.phase = Phase::Active;
    record.retiring = Some(state::Retirement {
        member_id: 1,
        replacement: Some(4),
    });
    record.replacement = Some(make_copy(4));
    record.listed = (1..=3).map(|id| (id, make_copy(id))).collect();
    assert_eq!(protected_voter_swap(&record, &voters, &active), None);
    record.listed.remove(&1);
    assert_eq!(protected_voter_swap(&record, &voters, &active), None);
    record.listed.insert(4, make_copy(4));
    assert_eq!(
        protected_voter_swap(&record, &voters, &active),
        Some((1, 4))
    );
    assert_eq!(protected_voter_swap(&record, &voters, &voters), None);
    record.phase = Phase::Disabled;
    assert_eq!(protected_voter_swap(&record, &voters, &active), None);
}

#[tokio::test(start_paused = true)]
async fn a_replacement_joins_as_a_learner_before_the_voter_slot_moves() -> anyhow::Result<()> {
    let group = Group::new();
    let (first, _) = group.start(1, false).await?;
    for id in 2..=4 {
        group.start(id, false).await?;
    }
    let old = BTreeSet::from([1, 2, 3]);
    let new = BTreeSet::from([1, 3, 4]);
    first
        .initialize(
            old.iter()
                .map(|id| (*id, BasicNode::default()))
                .collect::<BTreeMap<_, _>>(),
        )
        .await?;
    let mut membership = members(1..=4);
    membership.replicas.replacing = Some(ferry_protocol::cluster::members::Replacement {
        old: "2".into(),
        new: "4".into(),
    });
    group.stop(2).await;
    let leader = group.leader().await;
    let disk = group.disk(&leader);
    reconcile(&leader, &disk.applied()?, &membership, &BTreeSet::from([3])).await?;
    assert_eq!(voters(&disk), [old.clone()]);
    assert!(
        !disk
            .applied()?
            .membership
            .membership()
            .nodes()
            .any(|(id, _)| *id == 4)
    );

    let streaming = BTreeSet::from([3, 4]);
    reconcile(&leader, &disk.applied()?, &membership, &streaming).await?;
    assert_eq!(voters(&disk), [old.clone()]);
    wait(|| caught_up(&leader, &disk.applied().unwrap(), &BTreeSet::from([4]))).await;
    reconcile(&leader, &disk.applied()?, &membership, &streaming).await?;
    assert_eq!(voters(&disk), [old, new.clone()]);
    reconcile(&leader, &disk.applied()?, &membership, &streaming).await?;
    assert_eq!(voters(&disk), [new]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn joins_once_survives_leader_loss_and_resumes_the_committed_joint_change()
-> anyhow::Result<()> {
    let group = Group::new();
    let (a, disk) = group.start(1, false).await?;
    let (b, bdisk) = group.start(2, false).await?;
    let (c, cdisk) = group.start(3, false).await?;
    assert!(!b.is_initialized().await?);
    assert!(!c.is_initialized().await?);
    let single = BTreeSet::from([1]);
    let triple = BTreeSet::from([1, 2, 3]);
    let copies = BTreeSet::from([2, 3]);
    let members_all = members([1, 2, 3, 4]);
    a.initialize(BTreeMap::from([(1, BasicNode::default())]))
        .await?;
    assert_eq!(*group.leader().await.node_id(), 1);
    a.client_write(Command::Mirror {
        primary: CopyId {
            member_id: 1,
            replica_id: database::VOLUME.into(),
        },
    })
    .await?;
    reconcile(&a, &disk.applied()?, &members_all, &BTreeSet::from([2])).await?;
    assert!(
        disk.applied()?
            .membership
            .membership()
            .non_write_voter_ids()
            .next()
            .is_none()
    );
    reconcile(&a, &disk.applied()?, &members_all, &copies).await?;
    assert_eq!(voters(&disk), vec![single.clone()]);
    wait(|| {
        let stored = disk.applied().unwrap().membership;
        let metrics = a.metrics();
        let metrics = metrics.borrow_watched();
        copies.iter().all(|i| {
            metrics
                .replication
                .as_ref()
                .and_then(|r| r.get(i))
                .and_then(Option::as_ref)
                .is_some_and(|id| Some(id) >= stored.log_id().as_ref())
        })
    })
    .await;
    reconcile(&a, &disk.applied()?, &members_all, &copies).await?;
    let joint = vec![single.clone(), triple.clone()];
    assert_eq!(voters(&disk), joint);
    wait(|| voters(&bdisk) == joint && voters(&cdisk) == joint).await;
    group.stop(1).await;
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert!(!has_quorum(&b).await && !has_quorum(&c).await);
    let (_, disk) = group.start(1, true).await?;
    // Any of the three may lead now, and has to finish the change.
    let leader = group.leader().await;
    let known = group.disk(&leader).applied()?;
    reconcile(&leader, &known, &members_all, &BTreeSet::new()).await?;
    wait(|| voters(&bdisk) == vec![triple.clone()] && voters(&cdisk) == vec![triple.clone()]).await;
    wait(|| voters(&disk) == vec![triple.clone()]).await;
    for lost in [1, 2, 3] {
        group.stop(lost).await;
        let leader = group.leader().await;
        assert_ne!(*leader.node_id(), lost);
        leader.write_blank().await?;
        let (_, disk) = group.start(lost, true).await?;
        assert_eq!(voters(&disk), vec![triple.clone()]);
        assert_eq!(disk.applied()?.record.primary.unwrap().member_id, 1);
    }

    group.stop(3).await;
    let leader = group.leader().await;
    for _ in 0..20 {
        leader.write_blank().await?;
    }
    let metrics = leader.metrics();
    wait(|| {
        metrics
            .borrow_watched()
            .purged
            .as_ref()
            .is_some_and(|id| id.index >= 16)
    })
    .await;
    let (lagging, _) = group.start(3, true).await?;
    let metrics = lagging.metrics();
    wait(|| {
        metrics
            .borrow_watched()
            .snapshot
            .as_ref()
            .is_some_and(|id| id.index >= 16)
    })
    .await;

    group.stop(3).await;
    let smaller = members([1, 2]);
    let leader = group.leader().await;
    let disk = group.disk(&leader);
    change_membership(
        &leader,
        &disk.applied()?,
        &members_all,
        &BTreeSet::new(),
        Some(3),
    )
    .await?;
    assert_eq!(voters(&disk), vec![triple, single.clone()]);
    let leader = group.leader().await;
    let disk = group.disk(&leader);
    reconcile(&leader, &disk.applied()?, &smaller, &BTreeSet::new()).await?;
    // A leader that is no voter any more goes, and the only one left follows.
    tokio::time::timeout(Duration::from_secs(60), async {
        while *group.leader().await.node_id() != 1 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    for id in [1, 2] {
        group.stop(id).await;
    }
    assert_eq!(
        voters(&store::Store::open(&group.dir(1), "group", 1, true)?),
        vec![single]
    );
    for file in std::fs::read_dir(group.dir(3))? {
        std::fs::remove_file(file?.path())?;
    }
    assert!(group.start(3, true).await.is_err());
    Ok(())
}

#[test]
fn first_database_and_two_smallest_copy_hosts_are_assigned() {
    assert_eq!(
        assigned(&members([1, 21, 11, 3])),
        BTreeSet::from([1, 3, 11])
    );
    assert_eq!(assigned(&members([1, 3])), BTreeSet::from([1, 3]));
}
