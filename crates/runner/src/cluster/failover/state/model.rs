//! Bounded replay of docs/design/models/failover.rs through the production reducer.
use super::{
    tests::{copy, fixture, protected},
    *,
};
use std::collections::{HashMap, VecDeque};

const MARK: u8 = 100;
const EPOCH_LIMIT: u64 = 2;
const COPY_LIMIT: u8 = 6;

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
struct Data {
    id: u8,
    wal: Vec<u8>,
    lineage: Vec<Fork>,
}

impl Data {
    fn progress(&self, host: usize) -> Progress {
        Progress {
            copy: copy(host as u64 + 1, &self.id.to_string()),
            position: Position {
                lsn: self.wal.len() as u64,
                lineage: self.lineage.clone(),
            },
        }
    }
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
struct Host {
    up: bool,
    destroyed: bool,
    voter: bool,
    data: Data,
    old: Option<Data>,
    refused: u64,
    notified: u64,
    grant: u64,
    primary: u64,
    follows: u64,
    open: bool,
    waiting_for: BTreeSet<CopyId>,
    confirmed: bool,
}

impl Host {
    fn crash(&mut self) {
        *self = Self {
            voter: self.voter,
            data: self.data.clone(),
            old: self.old.clone(),
            refused: self.refused,
            ..Default::default()
        };
    }

    fn learns_end_of_epoch(&mut self, record: &Record) -> bool {
        if self.primary == 0 || (self.primary == record.epoch && record.phase != Phase::Disabled) {
            return false;
        }
        self.primary = 0;
        self.open = false;
        self.grant = 0;
        self.notified = 0;
        self.waiting_for.clear();
        self.confirmed = false;
        true
    }

    fn follow(&mut self, source: &Data, epoch: u64) {
        self.data.lineage.clone_from(&source.lineage);
        self.refused = self.refused.max(epoch - 1);
        self.follows = epoch;
    }

    fn rebuild(&mut self, source: &Data, epoch: u64, id: u8, listed: bool) {
        if listed {
            self.old = Some(self.data.clone());
        }
        self.data = Data {
            id,
            ..source.clone()
        };
        self.follow(source, epoch);
        self.notified = 0;
        self.grant = 0;
    }

    fn promote(&mut self) -> bool {
        if self
            .data
            .lineage
            .last()
            .is_none_or(|fork| fork.epoch != self.notified)
            || !accepts_replication(self.refused, self.notified)
            || self.primary != 0
        {
            return false;
        }
        self.primary = self.notified;
        self.follows = 0;
        self.data.wal.push(MARK + self.notified as u8);
        true
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct World {
    raft: Record,
    hosts: [Host; 3],
    wrote: bool,
    acked: bool,
    fault: bool,
    losses: usize,
    next_copy: u8,
}

impl World {
    fn start() -> Self {
        let ids = [copy(1, "1"), copy(2, "2"), copy(3, "3")];
        let raft = protected(&ids);
        let hosts = std::array::from_fn(|i| Host {
            up: true,
            voter: true,
            data: Data {
                id: i as u8 + 1,
                ..Default::default()
            },
            grant: u64::from(i == 0),
            open: i == 0,
            primary: u64::from(i == 0),
            follows: u64::from(i != 0),
            waiting_for: if i == 0 {
                raft.synchronous_standbys(&ids[0])
            } else {
                BTreeSet::new()
            },
            ..Default::default()
        });
        Self {
            raft,
            hosts,
            wrote: false,
            acked: false,
            fault: false,
            losses: 0,
            next_copy: 4,
        }
    }

    fn primary(&self) -> usize {
        self.raft.primary.as_ref().unwrap().member_id as usize - 1
    }

    fn exact_copy(&self, i: usize, id: &CopyId) -> Option<&Data> {
        let host = &self.hosts[i];
        std::iter::once(&host.data)
            .chain(host.old.iter())
            .find(|data| data.id != 0 && data.progress(i).copy == *id)
    }

    fn replays(&self, primary: usize, standby: usize) -> bool {
        let (p, s) = (&self.hosts[primary], &self.hosts[standby]);
        primary != standby && s.up && s.data.id > 0 && s.follows == p.primary
    }

    fn barrier(&self, primary: usize, standby: usize) -> Barrier {
        Barrier {
            primary: self.hosts[primary].data.progress(primary),
            standby: self.hosts[standby].data.progress(standby),
            follows_epoch: self.hosts[standby].follows,
        }
    }

    fn confirms(&self, primary: usize, standby: usize) -> bool {
        let p = &self.hosts[primary];
        self.replays(primary, standby)
            && p.waiting_for
                .contains(&self.hosts[standby].data.progress(standby).copy)
    }

    fn good(&self) -> bool {
        let p = self.primary();
        let host = &self.hosts[p];
        self.raft.phase == Phase::Active
            && host.open
            && host.primary == self.raft.epoch
            && (0..3).any(|i| self.confirms(p, i))
    }

    fn safety(&self) {
        if self.acked {
            let p = self.primary();
            if self.raft.phase == Phase::Active {
                let id = self.raft.primary.as_ref().unwrap();
                if let Some(data) = self.exact_copy(p, id) {
                    assert!(
                        data.wal.contains(&1),
                        "active primary lost a confirmed write: {self:?}"
                    );
                }
            }
            let copies = self
                .raft
                .listed
                .values()
                .filter(|id| {
                    self.exact_copy(id.member_id as usize - 1, id)
                        .is_some_and(|data| data.wal.contains(&1))
                })
                .count();
            assert!(
                copies + self.losses >= 2,
                "too few listed copies of a confirmed write: {self:?}"
            );
        }
    }

    fn next(&self) -> Vec<(bool, World)> {
        let mut out = Vec::new();
        let quorum = self
            .hosts
            .iter()
            .filter(|host| host.up && host.voter)
            .count()
            >= 2;
        let p = self.primary();
        let epoch = self.raft.epoch;
        let round = self.raft.round;
        let mut decision = Vec::new();
        let mut step = |fault: bool, f: &dyn Fn(&mut World)| {
            let mut next = self.clone();
            f(&mut next);
            out.push((fault, next));
        };
        for i in 0..3 {
            let n = &self.hosts[i];
            if n.destroyed {
                continue;
            }
            if !n.up {
                step(false, &|t| t.hosts[i].up = true);
                continue;
            }
            if !self.fault {
                step(true, &|t| {
                    t.hosts[i].crash();
                    t.fault = true;
                });
                for destroyed in [false, true] {
                    step(true, &|t| {
                        t.hosts[i] = Host {
                            destroyed,
                            ..Default::default()
                        };
                        t.fault = true;
                        t.losses += 1;
                    });
                }
            }
            if quorum && !n.voter {
                step(false, &|t| t.hosts[i].voter = true);
            }
            if n.open && n.primary != 0 {
                if !self.wrote {
                    step(false, &|t| {
                        t.wrote = true;
                        t.hosts[i].data.wal.push(1);
                    });
                }
                if !self.acked
                    && !n.confirmed
                    && n.data.wal.contains(&1)
                    && (0..3).any(|j| self.confirms(i, j) && self.hosts[j].data.wal.contains(&1))
                {
                    step(false, &|t| t.hosts[i].confirmed = true);
                }
                if n.confirmed && !self.acked {
                    step(false, &|t| {
                        t.hosts[i].confirmed = false;
                        t.acked = true;
                    });
                }
            }

            let mut stopped = n.clone();
            if quorum && stopped.learns_end_of_epoch(&self.raft) {
                step(false, &|t| t.hosts[i] = stopped.clone());
            }
            let own = n.data.progress(i);
            if quorum
                && i == p
                && self.raft.phase == Phase::Active
                && self.raft.contains(&own.copy)
                && (n.primary == 0 || n.primary == epoch)
            {
                let waiting_for = self.raft.synchronous_standbys(&own.copy);
                if n.grant != epoch || n.waiting_for != waiting_for {
                    step(false, &|t| {
                        t.hosts[i].grant = epoch;
                        t.hosts[i].waiting_for = waiting_for.clone();
                    });
                }
            }
            if n.primary == 0 && n.grant > n.refused {
                step(false, &|t| {
                    t.hosts[i].primary = n.grant;
                    t.hosts[i].follows = 0;
                });
            }
            if !n.open
                && n.primary > 0
                && n.primary == n.grant
                && (0..3).any(|j| {
                    self.confirms(i, j) && self.raft.may_open(n.grant, &self.barrier(i, j))
                })
            {
                step(false, &|t| {
                    t.hosts[i].open = true;
                    t.acked |= n.data.wal.contains(&1);
                });
            }
            if let Phase::Selected(selected) = &self.raft.phase {
                if selected.copy == own.copy && quorum && n.notified != epoch {
                    step(false, &|t| t.hosts[i].notified = epoch);
                }
                if selected.copy == own.copy
                    && n.notified == epoch
                    && n.grant != epoch
                    && n.primary == 0
                {
                    if n.data.lineage.last().is_none_or(|fork| fork.epoch != epoch) {
                        step(false, &|t| {
                            t.hosts[i].data.lineage = own.position.promotion(&own.copy, epoch)
                        });
                    }
                    let mut promoted = n.clone();
                    if promoted.promote() {
                        step(false, &|t| t.hosts[i] = promoted.clone());
                    }
                }
            }

            if n.primary == 0 && n.data.id != 0 {
                for j in (0..3).filter(|j| *j != i) {
                    let m = &self.hosts[j];
                    if !m.up || m.primary == 0 || !accepts_replication(n.refused, m.primary) {
                        continue;
                    }
                    if n.follows != m.primary
                        && n.follows < m.primary
                        && own.position.can_follow(&m.data.progress(j).position)
                    {
                        step(false, &|t| t.hosts[i].follow(&m.data, m.primary));
                    } else if n.follows == m.primary && n.data.wal.len() < m.data.wal.len() {
                        step(false, &|t| {
                            t.hosts[i].data.wal.push(m.data.wal[n.data.wal.len()])
                        });
                    }
                }
            }
            let candidate = match &self.raft.phase {
                Phase::Selected(c) => Some(c.copy.member_id as usize - 1),
                Phase::Active => Some(p),
                _ => None,
            };
            if let Some(j) = candidate.filter(|j| *j != i) {
                let m = &self.hosts[j];
                let eligible = self.raft.listed.contains_key(&(i as u64 + 1));
                if quorum
                    && m.up
                    && m.primary == epoch
                    && n.primary == 0
                    && self.next_copy < COPY_LIMIT
                    && (!eligible || self.raft.phase != Phase::Active)
                    && (n.data.id == 0
                        || !own.position.can_follow(&m.data.progress(j).position)
                        || (!eligible
                            && n.follows != epoch
                            && !accepts_replication(n.refused, epoch)))
                {
                    step(false, &|t| {
                        t.hosts[i].rebuild(
                            &m.data,
                            epoch,
                            self.next_copy,
                            self.raft.contains(&own.copy),
                        );
                        t.next_copy += 1;
                    });
                }
            }
            if quorum
                && self.raft.phase == Phase::Disabled
                && !self.raft.reports.contains_key(&own.copy.member_id)
            {
                if let Some(listed) = self.raft.listed.get(&own.copy.member_id) {
                    if let Some(data) = self.exact_copy(i, listed) {
                        step(false, &|t| {
                            let k = &mut t.hosts[i];
                            k.data = data.clone();
                            k.old = None;
                            k.refused = k.refused.max(epoch);
                            k.follows = 0;
                            k.primary = 0;
                            k.grant = 0;
                            k.open = false;
                            k.notified = 0;
                            k.confirmed = false;
                            k.waiting_for.clear();
                            let progress = data.progress(i);
                            let received_lsn = progress.position.lsn;
                            t.raft
                                .apply(Command::Report {
                                    epoch,
                                    round,
                                    report: Report {
                                        progress,
                                        refused_through: k.refused,
                                        receiving: false,
                                        received_lsn,
                                    },
                                })
                                .unwrap();
                        });
                    }
                }
            }
        }

        if quorum {
            if epoch < EPOCH_LIMIT && self.fault && !self.good() {
                decision.push(Command::Disable { epoch });
            }
            if self.raft.phase == Phase::Disabled {
                let live = self.raft.reports.values().filter(|r| {
                    let i = r.copy.member_id as usize - 1;
                    self.hosts[i].up && self.hosts[i].data.progress(i) == **r
                });
                for report in live {
                    decision.push(Command::Select {
                        epoch,
                        round,
                        candidate: report.clone(),
                    });
                }
                if self.raft.reports.values().any(|r| {
                    let i = r.copy.member_id as usize - 1;
                    self.hosts[i].data.progress(i) != *r
                }) {
                    decision.push(Command::NewRound { epoch, round });
                }
            }
            if let Phase::Selected(c) = &self.raft.phase {
                let i = c.copy.member_id as usize - 1;
                if self.hosts[i].primary == epoch {
                    for j in (0..3).filter(|j| self.replays(i, *j)) {
                        decision.push(Command::Activate {
                            epoch,
                            barrier: self.barrier(i, j),
                        });
                    }
                }
            }
            if self.raft.phase == Phase::Active && self.hosts[p].primary == epoch {
                for i in (0..3).filter(|i| *i != p) {
                    if self.replays(p, i) && !self.raft.listed.contains_key(&(i as u64 + 1)) {
                        decision.push(Command::List {
                            epoch,
                            barrier: self.barrier(p, i),
                        });
                    }
                    if !self.hosts[i].up && self.raft.leaving.is_none() {
                        if let Some(copy) = self.raft.listed.get(&(i as u64 + 1)) {
                            decision.push(Command::BeginLeaving {
                                epoch,
                                copy: copy.clone(),
                            });
                        }
                    }
                }
                if let Some(leaving) = &self.raft.leaving {
                    decision.push(Command::CancelLeaving {
                        epoch,
                        attempt: leaving.attempt,
                    });
                    if !leaving.wait_set_applied {
                        decision.push(Command::ConfirmWaitSet {
                            epoch,
                            attempt: leaving.attempt,
                            waiting_for: self.hosts[p].waiting_for.clone(),
                        });
                    }
                    for j in (0..3).filter(|j| self.replays(p, *j)) {
                        decision.push(Command::FinishLeaving {
                            epoch,
                            attempt: leaving.attempt,
                            waiting_for: self.hosts[p].waiting_for.clone(),
                            barrier: self.barrier(p, j),
                        });
                    }
                }
            }
        }
        for command in decision {
            let mut t = self.clone();
            if t.raft.apply(command).is_ok() {
                out.push((false, t));
            }
        }
        out
    }

    fn key(&self) -> Self {
        let mut key = self.clone();
        // These counters only distinguish stale messages. No queued report or proof is carried in this graph.
        key.raft.round = 0;
        key.raft.last_attempt = 0;
        if let Some(leaving) = &mut key.raft.leaving {
            leaving.attempt = 0;
        }
        key
    }
}

#[test]
fn three_hosts_preserve_confirmed_writes_and_can_recover() {
    let start = World::start();
    let mut ids = HashMap::from([(start.key(), 0)]);
    let mut states = vec![start];
    let mut parents = vec![Vec::new()];
    let mut at = 0;
    while at < states.len() {
        for (fault, next) in states[at].next() {
            let key = next.key();
            let id = *ids.entry(key).or_insert_with(|| {
                next.safety();
                parents.push(Vec::new());
                states.push(next);
                states.len() - 1
            });
            if !fault {
                parents[id].push(at);
            }
        }
        at += 1;
        assert!(
            states.len() < 75_000,
            "reduce the model bounds to fit the debug test budget"
        );
    }
    let mut good: Vec<_> = states.iter().map(World::good).collect();
    let mut todo: VecDeque<_> = (0..states.len()).filter(|i| good[*i]).collect();
    while let Some(i) = todo.pop_front() {
        for &parent in &parents[i] {
            if !good[parent] {
                good[parent] = true;
                todo.push_back(parent);
            }
        }
    }
    for (state, recovered) in states.iter().zip(good) {
        if state.next_copy < COPY_LIMIT {
            assert!(recovered, "survivors have no way to reopen: {state:?}");
        }
    }
    assert!(
        states
            .iter()
            .any(|s| s.acked && s.raft.epoch == 2 && s.good())
    );
    assert!(
        states
            .iter()
            .any(|s| s.losses == 1 && s.hosts.iter().any(|n| n.destroyed) && s.good())
    );
    assert!(
        states
            .iter()
            .any(|s| s.losses == 1 && s.hosts.iter().all(|n| !n.destroyed) && s.good())
    );
}

#[test]
fn host_execution_orders_fence_lineage_promotion_and_step_down() {
    let [a, b, _] = fixture();
    let mut raft = protected(&[a, b.clone()]);
    let mut host = Host {
        primary: 1,
        open: true,
        grant: 1,
        refused: 0,
        ..Default::default()
    };
    raft.apply(Command::Disable { epoch: 1 }).unwrap();
    assert!(host.learns_end_of_epoch(&raft));
    assert_eq!((host.primary, host.open, host.grant), (0, false, 0));
    let source = Data {
        id: 1,
        lineage: vec![Fork {
            epoch: 2,
            promoted: b,
            at: 0,
            restored: false,
        }],
        wal: vec![102],
    };
    host.follow(&source, 2);
    assert_eq!(host.data.lineage, source.lineage);
    assert!(!accepts_replication(host.refused, 1));
    host.crash();
    assert!(!accepts_replication(host.refused, 1));
    host.notified = 3;
    assert!(!host.promote());
    host.data.lineage = host.data.progress(0).position.promotion(&copy(1, "1"), 3);
    assert!(host.promote());
}

#[test]
fn rebuilding_a_listed_copy_retains_its_old_wal_for_a_fresh_election() {
    let mut world = World::start();
    let listed = world.hosts[1].data.progress(1).copy;
    world.hosts[1].data.wal.push(1);
    let source = world.hosts[2].data.clone();
    world.hosts[1].rebuild(&source, 2, 4, true);
    assert_eq!(world.exact_copy(1, &listed).unwrap().wal, vec![1]);
    assert!(!world.raft.contains(&world.hosts[1].data.progress(1).copy));
}

#[test]
fn maintenance_restore_preserves_prefence_acknowledgments_on_a_switched_primary() {
    let primary = 1;
    let peers = [0, 2];
    for acknowledged_by in peers {
        for rebuild_order in [peers, [peers[1], peers[0]]] {
            for restarted in 0..=3 {
                let mut world = World::start();
                world.raft.protected = true;
                world.raft.primary = Some(world.hosts[primary].data.progress(primary).copy);
                world.raft.primary_lineage = world.hosts[primary]
                    .data
                    .progress(primary)
                    .position
                    .promotion(world.raft.primary.as_ref().unwrap(), 2);
                world.raft.epoch = 2;
                for (i, host) in world.hosts.iter_mut().enumerate() {
                    host.data.lineage.clone_from(&world.raft.primary_lineage);
                    host.primary = if i == primary { 2 } else { 0 };
                    host.follows = if i == primary { 0 } else { 2 };
                    host.open = i == primary;
                    if i == primary || i == acknowledged_by {
                        host.data.wal.push(1);
                    }
                }
                world.acked = true;
                world.safety();
                let fence = MaintenanceFence {
                    operation: "upgrade".into(),
                    generation: 1,
                };
                world
                    .raft
                    .apply(Command::BeginMaintenance {
                        epoch: 2,
                        primary: world.raft.primary.clone().unwrap(),
                        fence: fence.clone(),
                        checkpoint: "fenced".into(),
                    })
                    .unwrap();
                world.hosts[primary].open = false;
                let backup = world.hosts[primary].data.clone();
                // The migration may commit synchronously after the snapshot, with no
                // client acknowledgment and no ordinary client channel.
                for i in [primary, acknowledged_by] {
                    world.hosts[i].data.wal.push(2);
                }
                let restored = copy(2, "4");
                world
                    .raft
                    .apply(Command::Restore {
                        epoch: 2,
                        fence: fence.clone(),
                        restored: restored.clone(),
                    })
                    .unwrap();
                let epoch = world.raft.epoch;
                assert_eq!(epoch, 3);
                assert_eq!(world.raft.listed.len(), 1);
                assert!(!world.raft.protected);
                let restored_data = Data {
                    id: 4,
                    wal: backup.wal,
                    lineage: world.raft.replication_lineage(),
                };
                assert_eq!(restored_data.progress(primary).copy, restored);
                world.hosts[primary].old = Some(world.hosts[primary].data.clone());
                world.hosts[primary].data = restored_data.clone();
                world.hosts[primary].primary = epoch;
                let count_prefence = |world: &World| {
                    world
                        .hosts
                        .iter()
                        .filter(|host| {
                            host.data.wal.contains(&1)
                                || host.old.as_ref().is_some_and(|old| old.wal.contains(&1))
                        })
                        .count()
                };
                assert!(count_prefence(&world) >= 2);
                for (index, i) in rebuild_order.into_iter().enumerate() {
                    let old = world.hosts[i].data.progress(i);
                    assert!(
                        !old.position
                            .can_follow(&restored_data.progress(primary).position)
                    );
                    world.hosts[i].rebuild(&restored_data, epoch, 5 + index as u8, true);
                    if i == restarted {
                        world.hosts[i].crash();
                        assert!(world.exact_copy(i, &old.copy).is_some());
                        world.hosts[i].up = true;
                        world.hosts[i].follow(&restored_data, epoch);
                    }
                    assert!(world.exact_copy(i, &old.copy).is_some());
                    assert!(count_prefence(&world) >= 2);
                }
                if primary == restarted {
                    world.hosts[primary].crash();
                    world.hosts[primary].up = true;
                    world.hosts[primary].primary = epoch;
                }
                world
                    .raft
                    .apply(Command::Protect {
                        epoch,
                        barriers: peers.map(|i| world.barrier(primary, i)),
                    })
                    .unwrap();
                assert!(world.raft.protected);
                for host in &mut world.hosts {
                    host.old = None;
                }
                world.safety();
                assert_eq!(count_prefence(&world), 3);
                assert!(world.hosts.iter().all(|host| host.data.wal == [1]));
            }
        }
    }
}
