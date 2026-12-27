//! Exhaustive check of the database failover rules in ferry-cluster-bootstrap.md.
//! Explores every order of writes, replication, crashes, host loss and failover
//! steps within the bounds, on three hosts. Deciding (Raft) and doing (a host)
//! are separate steps. Isolation needs no action of its own: a host that does
//! nothing for a while is an isolated one.
//!
//! Checked: every acknowledged write stays on two listed copies, less the ones
//! destroyed; the primary has all of them, whoever acknowledged and however
//! late; and from every state the survivors get back to an open primary.
//! The maintenance restore check explores which standby acknowledged the write,
//! which copy rebuilds first, and a restart during the rebuild of each copy.
//!   rustc -O failover.rs && ./failover [rule-to-break] [writes crashes epochs losses]
//! With a rule broken it must find a violation; otherwise the model proves nothing.
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};

/// Client writes are 1, 2, ...; the promotion for epoch e writes MARK + e. Hosts
/// never compare content: they compare lineage records and positions.
const MARK: u8 = 100;
type Wal = Vec<u8>;
/// Durable beside the data: (epoch, fork position, restored history root).
type Line = Vec<(u8, u8, bool)>;

#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
struct Node {
    up: bool,
    dead: bool,  // never comes back
    voter: bool, // has its Raft store
    id: u8,      // replica, 0 = no complete copy
    wal: Wal,
    line: Line,
    old: Option<(u8, Wal, Line)>, // listed copy kept while a new one is built
    refused: u8,                  // durable: takes no replication of this epoch or older
    told: u8,                     // epoch this host learned it should be promoted for
    grant: u8,                    // epoch this host learned it is the primary of
    primary: u8,                  // epoch PostgreSQL runs as primary, 0 = not
    open: bool,                   // proxy lets clients in
    names: u8,                    // hosts whose confirmation the primary accepts
    name_ids: [u8; 3],
    confirmed: Wal, // a standby has these; the client may be told much later
    follows: u8,    // epoch it streams from, 0 = none
}
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Phase {
    Active,
    Disabled,
    Selected(usize),
}
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct State {
    n: [Node; 3],
    epoch: u8,
    phase: Phase,
    primary: usize,
    listed: [u8; 3], // replica ID that is eligible on each host, 0 = none
    leaving: usize,  // host being taken off the list, 3 = none
    proved: bool,    // this removal's barrier was seen to hold
    reports: u8,
    floor: u8,
    acked: Wal,
    next: u8,
    next_id: u8,
    crashes: u8,
    losses: u8,
}
#[derive(Clone, Copy)]
struct Bounds {
    writes: u8,
    crashes: u8,
    epochs: u8,
    losses: u8,
}
const IDS: u8 = 7;

struct Rules<'a>(&'a str);
impl Rules<'_> {
    fn without(&self, rule: &str) -> bool {
        self.0 == rule
    }
    fn timeline(wal: &Wal) -> usize {
        wal.iter().filter(|e| **e > MARK).count()
    }
    /// May `a` go on from `b` with what it has?
    fn continues(&self, a: &Node, b: &Node) -> bool {
        if self.without("lineage") {
            return Self::timeline(&a.wal) <= Self::timeline(&b.wal) && a.wal.len() <= b.wal.len();
        }
        let k = a.line.len();
        b.line.starts_with(&a.line)
            && b.line
                .get(k)
                .is_none_or(|(_, at, restored)| !restored && a.wal.len() <= *at as usize)
            && a.wal.len() <= b.wal.len()
    }
    fn covers(&self, a: &Node, b: &Node) -> bool {
        a.wal.len() == b.wal.len() && (self.without("lineage") || a.line == b.line)
    }
}
fn insert(v: &mut Wal, e: u8) {
    if e < MARK {
        if let Err(i) = v.binary_search(&e) {
            v.insert(i, e)
        }
    }
}
fn size(s: &State) -> u32 {
    s.listed.iter().filter(|id| **id > 0).count() as u32
}

/// Every step possible from `s`; the flag marks failures, which nobody waits for.
fn next(s: &State, r: &Rules, max: Bounds) -> Vec<(String, bool, State)> {
    let mut out = Vec::new();
    let mut add = |name: String, fault: bool, f: &dyn Fn(&mut State)| {
        let mut t = s.clone();
        f(&mut t);
        out.push((name, fault, t));
    };
    let quorum = s.n.iter().filter(|n| n.up && n.voter).count() >= 2;
    let active = s.phase == Phase::Active;
    let listed = |i: usize| s.listed[i] > 0 && s.n[i].id == s.listed[i];
    for i in 0..3 {
        let n = &s.n[i];
        if n.dead {
            continue;
        }
        if !n.up {
            add(format!("{i} starts"), false, &|t| t.n[i].up = true);
            continue;
        }
        let stopped = |m: &Node| Node {
            up: false,
            voter: m.voter,
            id: m.id,
            wal: m.wal.clone(),
            line: m.line.clone(),
            old: m.old.clone(),
            refused: m.refused,
            ..Default::default()
        };
        if s.crashes < max.crashes {
            add(format!("{i} crashes"), true, &|t| {
                t.n[i] = stopped(n);
                if r.without("durable-refusal") {
                    t.n[i].refused = 0;
                }
                t.crashes += 1;
            });
        }
        if s.losses < max.losses {
            add(format!("{i} loses its disk"), true, &|t| {
                t.n[i] = Node::default();
                t.losses += 1;
            });
            add(format!("{i} is gone for good"), true, &|t| {
                t.n[i] = Node {
                    dead: true,
                    ..Default::default()
                };
                t.losses += 1;
            });
        }
        if quorum && !n.voter {
            add(format!("{i} joins as a new member"), false, &|t| {
                t.n[i].voter = true
            });
        }
        // --- as primary, right or not ---
        if n.primary > 0 && n.open {
            if s.next <= max.writes {
                add(format!("{i} writes {}", s.next), false, &|t| {
                    t.n[i].wal.push(s.next);
                    t.next += 1;
                });
            }
            for &e in &n.wal {
                let confirms = |j: usize| {
                    let m = &s.n[j];
                    j != i
                        && m.up
                        && m.follows == n.primary
                        && n.names >> j & 1 == 1
                        && n.name_ids[j] == m.id
                        && m.wal.contains(&e)
                };
                if e < MARK
                    && n.confirmed.binary_search(&e).is_err()
                    && s.acked.binary_search(&e).is_err()
                    && (0..3).any(confirms)
                {
                    add(format!("{i} has {e} confirmed"), false, &|t| {
                        insert(&mut t.n[i].confirmed, e)
                    });
                }
            }
            for &e in &n.confirmed {
                add(format!("{i} acknowledges {e}"), false, &|t| {
                    t.n[i].confirmed.retain(|x| *x != e);
                    insert(&mut t.acked, e);
                });
            }
        }
        // --- learning what was decided ---
        if quorum
            && active
            && s.primary == i
            && listed(i)
            && (n.primary == 0 || n.primary == s.epoch)
        {
            let mut names = 0u8;
            for j in 0..3 {
                let leaves = s.leaving == j && !r.without("leaving-first");
                if j != i && s.listed[j] > 0 && !leaves {
                    names |= 1 << j;
                }
            }
            if (n.grant, n.names, n.name_ids) != (s.epoch, names, s.listed) {
                add(
                    format!("{i} learns that it is primary, waiting for {names:03b}"),
                    false,
                    &|t| {
                        (t.n[i].grant, t.n[i].names, t.n[i].name_ids) = (t.epoch, names, t.listed);
                    },
                );
            }
        }
        if quorum && s.phase == Phase::Selected(i) && n.told != s.epoch && n.id > 0 {
            add(format!("{i} learns that it is selected"), false, &|t| {
                t.n[i].told = t.epoch
            });
        }
        if quorum
            && n.primary > 0
            && (n.primary < s.epoch || s.phase == Phase::Disabled)
            && !r.without("step-down")
        {
            add(
                format!("{i} learns that its epoch is over and stops"),
                false,
                &|t| {
                    let k = &mut t.n[i];
                    (k.primary, k.open, k.names, k.told, k.grant) = (0, false, 0, 0, 0);
                    k.confirmed.clear();
                },
            );
        }
        // --- doing it ---
        if n.primary == 0 && n.id > 0 && n.grant > n.refused {
            add(format!("{i} resumes as primary"), false, &|t| {
                (t.n[i].primary, t.n[i].follows) = (t.n[i].grant, 0)
            });
        }
        let recorded = n.line.last().is_some_and(|(epoch, _, _)| *epoch == n.told);
        let chosen = n.id > 0 && n.told > n.refused && n.told > n.grant;
        let late = r.without("record-before-promotion");
        if chosen && !recorded && (n.primary == n.told) == late && (late || n.primary == 0) {
            add(format!("{i} records its promotion"), false, &|t| {
                let k = &mut t.n[i];
                let at = k
                    .wal
                    .iter()
                    .position(|e| *e == MARK + k.told)
                    .unwrap_or(k.wal.len());
                k.line.push((k.told, at as u8, false));
            });
        }
        if chosen && n.primary == 0 && (recorded || late) {
            add(format!("{i} is promoted"), false, &|t| {
                let m = &mut t.n[i];
                (m.primary, m.follows) = (m.told, 0);
                m.wal.push(MARK + m.told);
            });
        }
        if n.primary > 0 && n.primary == n.grant && !n.open {
            let covered = |j: usize| {
                let m = &s.n[j];
                n.names >> j & 1 == 1
                    && n.name_ids[j] == m.id
                    && m.up
                    && m.follows == n.primary
                    && r.covers(m, n)
            };
            if (0..3).any(covered) || r.without("open-barrier") {
                // Whatever survived locally is visible to clients from here on.
                add(format!("{i} opens"), false, &|t| {
                    t.n[i].open = true;
                    for e in t.n[i].wal.clone() {
                        insert(&mut t.acked, e);
                    }
                });
            }
        }
        // --- as standby ---
        for j in 0..3 {
            let m = &s.n[j];
            if j == i
                || !m.up
                || m.primary == 0
                || n.id == 0
                || n.primary > 0
                || n.refused >= m.primary
                || !(r.continues(n, m) || n.follows == m.primary)
            {
                continue;
            }
            if n.follows == m.primary && n.wal.len() < m.wal.len() {
                add(format!("{i} receives from {j}"), false, &|t| {
                    let e = t.n[j].wal[t.n[i].wal.len()];
                    t.n[i].wal.push(e);
                });
            }
            if r.without("record-before-receiving") && n.follows == m.primary && n.line != m.line {
                add(format!("{i} records what it follows"), false, &|t| {
                    t.n[i].line = t.n[j].line.clone()
                });
            }
            // By itself after a restart, or because it was told to.
            if n.follows != m.primary && n.follows < m.primary {
                add(
                    format!("{i} follows {j} in epoch {}", m.primary),
                    false,
                    &|t| {
                        let epoch = t.n[j].primary;
                        t.n[i].follows = epoch;
                        if !r.without("record-before-receiving") {
                            t.n[i].line = t.n[j].line.clone();
                        }
                        if !r.without("join-refusal") {
                            t.n[i].refused = t.n[i].refused.max(epoch - 1);
                        }
                    },
                );
            }
        }
        let leader = match s.phase {
            Phase::Selected(c) => c,
            Phase::Active => s.primary,
            Phase::Disabled => 3,
        };
        if quorum && leader < 3 && leader != i && s.next_id < IDS {
            let m = &s.n[leader];
            let unfit =
                n.id == 0 || !r.continues(n, m) || (active && !listed(i) && n.follows != s.epoch);
            // On the active list it is taken off first.
            if m.up
                && m.primary == s.epoch
                && unfit
                && n.primary == 0
                && (!active || s.listed[i] == 0)
            {
                add(format!("{i} is rebuilt from {leader}"), false, &|t| {
                    let (wal, line) = (t.n[leader].wal.clone(), t.n[leader].line.clone());
                    let k = &mut t.n[i];
                    if k.id > 0 && k.id == t.listed[i] && !r.without("keep-old-copy") {
                        k.old = Some((k.id, k.wal.clone(), k.line.clone()));
                    }
                    (k.id, k.wal, k.line, k.follows, k.told, k.grant) =
                        (t.next_id, wal, line, t.epoch, 0, 0);
                    if !r.without("join-refusal") {
                        k.refused = k.refused.max(t.epoch - 1);
                    }
                    t.next_id += 1;
                });
            }
        }
        // Refuse the old epoch durably, stop, replay everything, then answer.
        let kept = n
            .old
            .as_ref()
            .is_some_and(|(id, _, _)| *id == s.listed[i] && *id > 0);
        let may = listed(i) || kept || (r.without("listed-only") && n.id > 0);
        if quorum && s.phase == Phase::Disabled && may && s.reports >> i & 1 == 0 {
            add(format!("{i} reports"), false, &|t| {
                let k = &mut t.n[i];
                if k.id != t.listed[i] && kept {
                    (k.id, k.wal, k.line) = k.old.take().unwrap();
                }
                (k.primary, k.open, k.follows, k.names, k.told, k.grant) = (0, false, 0, 0, 0, 0);
                k.confirmed.clear();
                k.refused = k.refused.max(t.epoch);
                t.floor = t.floor.max(k.wal.len() as u8);
                t.reports |= 1 << i;
            });
        }
    }
    // --- decisions ---
    if quorum && s.epoch < max.epochs && s.phase != Phase::Disabled {
        // Possible at any time, but a healthy primary is not a reason: nobody
        // may count on it as the way out.
        let healthy = active && s.n[s.primary].primary == s.epoch;
        add(format!("epoch {} is disabled", s.epoch), healthy, &|t| {
            (t.phase, t.reports, t.floor) = (Phase::Disabled, 0, 0);
        });
    }
    if quorum && s.phase == Phase::Disabled {
        if s.reports > 0 && !r.without("new-round") {
            add("a new round of reports begins".into(), false, &|t| {
                (t.reports, t.floor) = (0, 0)
            });
        }
        let need = if r.without("one-report") {
            1
        } else {
            (size(s) - 1).max(1)
        };
        if s.reports.count_ones() >= need {
            let here = (0..3).filter(|&i| s.reports >> i & 1 == 1 && s.n[i].id > 0);
            if let Some(c) = here.max_by_key(|&i| (s.n[i].wal.len(), 3 - i)) {
                if s.n[c].wal.len() as u8 >= s.floor || r.without("report-floor") {
                    add(format!("{c} is selected"), false, &|t| {
                        (t.phase, t.epoch) = (Phase::Selected(c), t.epoch + 1);
                    });
                }
            }
        }
    }
    let covered = |p: usize, j: usize| {
        let (n, m) = (&s.n[p], &s.n[j]);
        m.up && m.id > 0 && m.follows == s.epoch && r.covers(m, n)
    };
    if let Phase::Selected(c) = s.phase {
        for j in 0..3 {
            let ready =
                covered(c, j) || (r.without("activation-barrier") && s.n[j].follows == s.epoch);
            if quorum && j != c && s.n[c].primary == s.epoch && ready {
                add(format!("{c} is activated with {j}"), false, &|t| {
                    t.listed = [0; 3];
                    (t.listed[c], t.listed[j]) = (t.n[c].id, t.n[j].id);
                    (t.phase, t.primary, t.leaving, t.proved, t.reports, t.floor) =
                        (Phase::Active, c, 3, false, 0, 0);
                });
            }
        }
    }
    if active && quorum && s.n[s.primary].primary == s.epoch {
        let p = s.primary;
        for j in (0..3).filter(|&j| j != p) {
            let k = 3 - p - j;
            // Listed first, waited for later.
            let complete =
                covered(p, j) || (r.without("listing-barrier") && s.n[j].follows == s.epoch);
            if s.listed[j] == 0 && complete {
                add(format!("{j} is listed"), false, &|t| {
                    t.listed[j] = t.n[j].id
                });
            }
            if s.listed[j] > 0 && s.listed[k] > 0 && s.leaving == 3 {
                add(format!("{j} is to leave the list"), false, &|t| {
                    t.leaving = j
                });
            }
            if s.leaving == j {
                let n = &s.n[p];
                let applied = n.grant == s.epoch && n.names == 1 << k && n.name_ids == s.listed;
                let safe = applied && s.n[k].id == s.listed[k] && covered(p, k);
                let safe = safe
                    || r.without("leaving-barrier")
                    || (r.without("leaving-first") && covered(p, k));
                if safe && !s.proved {
                    add(
                        format!("{k} is seen to have everything without {j}"),
                        false,
                        &|t| t.proved = true,
                    );
                }
                if s.proved {
                    add(format!("{j} has left the list"), false, &|t| {
                        (t.listed[j], t.leaving, t.proved) = (0, 3, false);
                    });
                }
                if !r.without("cancel-leaving") {
                    // A proof belongs to one attempt.
                    add(format!("{j} stays on the list after all"), false, &|t| {
                        (t.leaving, t.proved) = (3, r.without("attempt-number") && t.proved);
                    });
                }
            }
        }
    }
    out
}
fn wrong(s: &State) -> Option<String> {
    let p = &s.n[s.primary];
    if s.phase == Phase::Active
        && p.id > 0
        && p.id == s.listed[s.primary]
        && !s.acked.iter().all(|e| p.wal.contains(e))
    {
        return Some(format!(
            "host {} is primary without acknowledged {:?}",
            s.primary, s.acked
        ));
    }
    for e in &s.acked {
        let holds = |i: usize| {
            let (n, id) = (&s.n[i], s.listed[i]);
            id > 0
                && (n.id == id && n.wal.contains(e)
                    || n.old
                        .as_ref()
                        .is_some_and(|(old, wal, _)| *old == id && wal.contains(e)))
        };
        let copies = (0..3).filter(|i| holds(*i)).count();
        if copies + (s.losses as usize) < 2 {
            return Some(format!(
                "acknowledged {e} is on {copies} listed copies after {} losses",
                s.losses
            ));
        }
    }
    None
}

fn maintenance_restore(start: &State, rules: &Rules) -> Result<(), String> {
    let primary = 1;
    let peers = [0, 2];
    for acknowledged_by in peers {
        for rebuild_order in [peers, [peers[1], peers[0]]] {
            for restarted in 0..=3 {
                let mut s = start.clone();
                s.epoch = 2;
                s.primary = primary;
                for (i, node) in s.n.iter_mut().enumerate() {
                    node.line = vec![(2, 0, false)];
                    node.primary = if i == primary { 2 } else { 0 };
                    node.follows = if i == primary { 0 } else { 2 };
                    node.open = i == primary;
                    if i == primary || i == acknowledged_by {
                        node.wal.push(1);
                    }
                }
                s.acked = vec![1];
                if let Some(error) = wrong(&s) {
                    return Err(error);
                }
                s.n[primary].open = false;
                let backup = if rules.without("restore-backup") {
                    Vec::new()
                } else {
                    s.n[primary].wal.clone()
                };
                // The maintenance admin commit does not acknowledge a client write.
                for i in [primary, acknowledged_by] {
                    s.n[i].wal.push(2);
                }
                if rules.without("restore-before-writes") {
                    s.acked.push(2);
                }
                s.epoch += 1;
                s.listed = [0, 4, 0];
                let p = &mut s.n[primary];
                p.old = Some((p.id, p.wal.clone(), p.line.clone()));
                (p.id, p.wal, p.line, p.primary) = (4, backup, vec![(s.epoch, 0, true)], s.epoch);
                let source = p.clone();
                if !s.acked.iter().all(|e| source.wal.contains(e)) {
                    return Err("restored primary lost an acknowledged write".into());
                }
                let check_retained = |state: &State| {
                    state.acked.iter().all(|e| {
                        state
                            .n
                            .iter()
                            .filter(|node| {
                                node.wal.contains(e)
                                    || node.old.as_ref().is_some_and(|(_, wal, _)| wal.contains(e))
                            })
                            .count()
                            >= 2
                    })
                };
                for (index, i) in rebuild_order.into_iter().enumerate() {
                    let node = &mut s.n[i];
                    if rules.continues(node, &source) {
                        return Err(
                            "a copy from before the restore can follow the new history".into()
                        );
                    }
                    if !rules.without("restore-retain") {
                        node.old = Some((node.id, node.wal.clone(), node.line.clone()));
                    }
                    (node.id, node.wal, node.line, node.follows) =
                        (5 + index as u8, Vec::new(), source.line.clone(), 0);
                    if !check_retained(&s) {
                        return Err(
                            "a rebuild discarded the old copy before the new copy streamed".into(),
                        );
                    }
                    if rules.without("restore-protect") && index == 0 {
                        return Err("protection enabled without two streaming copies".into());
                    }
                    let node = &mut s.n[i];
                    if i == restarted {
                        node.up = false;
                        node.up = true;
                    }
                    node.wal.clone_from(&source.wal);
                    node.follows = s.epoch;
                }
                if primary == restarted {
                    s.n[primary].primary = 0;
                    s.n[primary].primary = s.epoch;
                }
                if !peers
                    .iter()
                    .all(|&i| s.n[i].follows == s.epoch && rules.covers(&source, &s.n[i]))
                {
                    return Err("protection enabled without two streaming copies".into());
                }
                for i in 0..3 {
                    s.listed[i] = s.n[i].id;
                    s.n[i].old = None;
                }
                if let Some(error) = wrong(&s) {
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

fn key(s: &State) -> u128 {
    let one = |salt: u64| {
        let mut h = DefaultHasher::new();
        salt.hash(&mut h);
        s.hash(&mut h);
        h.finish() as u128
    };
    one(1) << 64 | one(2)
}
fn main() {
    let broken = std::env::args().nth(1).unwrap_or_default();
    let bound = |i, default| {
        std::env::args()
            .nth(i)
            .map_or(default, |v| v.parse().expect("a number"))
    };
    let max = Bounds {
        writes: bound(2, 2),
        crashes: bound(3, 1),
        epochs: bound(4, 3),
        losses: bound(5, 1),
    };
    let rules = Rules(&broken);
    let node = |i: usize| Node {
        up: true,
        voter: true,
        id: i as u8 + 1,
        primary: (i == 0) as u8,
        grant: (i == 0) as u8,
        open: i == 0,
        names: if i == 0 { 6 } else { 0 },
        name_ids: if i == 0 { [1, 2, 3] } else { [0; 3] },
        follows: (i > 0) as u8,
        ..Default::default()
    };
    let start = State {
        n: [node(0), node(1), node(2)],
        epoch: 1,
        phase: Phase::Active,
        primary: 0,
        listed: [1, 2, 3],
        leaving: 3,
        proved: false,
        reports: 0,
        floor: 0,
        acked: vec![],
        next: 1,
        next_id: 4,
        crashes: 0,
        losses: 0,
    };
    if let Err(error) = maintenance_restore(&start, &rules) {
        println!("VIOLATION [{broken}] during maintenance restore: {error}");
        std::process::exit(1);
    }
    let mut ids = HashMap::from([(key(&start), 0u32)]);
    let mut from: Vec<(u32, String)> = vec![(0, "start".into())];
    let mut edges: Vec<(u32, u32)> = vec![]; // steps that are not failures
    let mut good: Vec<bool> = vec![true];
    let mut room: Vec<bool> = vec![true];
    let mut queue = VecDeque::from([(0u32, start)]);
    let path = |from: &Vec<(u32, String)>, mut at: u32| {
        let mut steps = vec![];
        while at > 0 {
            steps.push(from[at as usize].1.clone());
            at = from[at as usize].0;
        }
        steps.reverse();
        steps.join("; ")
    };
    while let Some((id, s)) = queue.pop_front() {
        for (step, fault, t) in next(&s, &rules, max) {
            let bad = wrong(&t);
            let k = key(&t);
            if let (Some(&known), None) = (ids.get(&k), &bad) {
                if !fault {
                    edges.push((known, id));
                }
                continue;
            }
            let new = from.len() as u32;
            from.push((id, step));
            if let Some(why) = bad {
                println!(
                    "VIOLATION [{broken}] after {} states: {why}\n  {}",
                    ids.len(),
                    path(&from, new)
                );
                std::process::exit(1);
            }
            ids.insert(k, new);
            if !fault {
                edges.push((new, id));
            }
            let p = &t.n[t.primary];
            // Open, and able to confirm a write.
            let confirms = |j: usize| {
                let m = &t.n[j];
                p.names >> j & 1 == 1 && p.name_ids[j] == m.id && m.up && m.follows == p.primary
            };
            good.push(
                t.phase == Phase::Active && p.open && p.primary == t.epoch && (0..3).any(confirms),
            );
            // Near a bound the way out may be cut off by the bound itself.
            room.push(t.epoch < max.epochs && t.next_id + 2 < IDS);
            queue.push_back((new, t));
            if ids.len() > 30_000_000 {
                println!("bound reached, not exhaustive");
                std::process::exit(2);
            }
        }
    }
    // Backwards from every open primary, along steps that are not failures.
    edges.sort_unstable();
    let mut todo: Vec<u32> = (0..good.len() as u32)
        .filter(|i| good[*i as usize])
        .collect();
    while let Some(to) = todo.pop() {
        let mut at = edges.partition_point(|e| e.0 < to);
        while at < edges.len() && edges[at].0 == to {
            let source = edges[at].1;
            if !good[source as usize] {
                good[source as usize] = true;
                todo.push(source);
            }
            at += 1;
        }
    }
    if let Some(stuck) = (0..good.len()).find(|i| !good[*i] && room[*i]) {
        println!(
            "STUCK [{broken}] of {} states: no way back to an open primary\n  {}",
            ids.len(),
            path(&from, stuck as u32)
        );
        std::process::exit(1);
    }
    println!(
        "OK: {} states ({} checked for recovery); no acknowledged write lost, two copies less the destroyed ones, service can always return",
        ids.len(),
        room.iter().filter(|r| **r).count()
    );
    std::process::exit(0); // Freeing millions of states takes longer than finding them.
}
