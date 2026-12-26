//! Exhaustive check of the database failover rules in ferry-cluster-bootstrap.md.
//! Explores every order of writes, replication, crashes, host loss and failover
//! steps within the bounds, on three hosts. Isolation needs no action of its
//! own: a host that does nothing for a while is an isolated one.
//!   rustc -O failover.rs && ./failover [rule-to-break] [writes crashes epochs losses]
//! With a rule broken it must find a violation; otherwise the model proves nothing.
use std::collections::{HashMap, HashSet, VecDeque};

type Entry = u8; // unique id of a transaction
#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
struct Node {
    up: bool,
    lost: bool, // volume destroyed; only a rebuild makes it a replica again
    wal: Vec<Entry>,
    primary: u8, // epoch PostgreSQL runs as primary, 0 = not
    open: bool,  // proxy lets clients in
    names: u8,   // as primary: whose confirmation it waits for
    follows: u8, // epoch it streams from, 0 = none
    refused: u8, // durable: takes no replication of this epoch or older
}
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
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
    primary: usize, // of the last activated epoch
    eligible: u8,   // bit set: primary and synchronous standbys of that epoch
    reports: u8,
    floor: u8,         // furthest position reported this round, whoever said it
    acked: Vec<Entry>, // clients were told, or could see it
    next: Entry,
    crashes: u8,
    losses: u8,
}
/// How many writes, crashes, epochs and destroyed hosts to explore.
#[derive(Clone, Copy)]
struct Bounds {
    writes: u8,
    crashes: u8,
    epochs: u8,
    losses: u8,
}

fn has(set: u8, i: usize) -> bool {
    set >> i & 1 == 1
}
fn prefix(a: &[Entry], b: &[Entry]) -> bool {
    b.starts_with(a)
}
fn insert(v: &mut Vec<Entry>, e: Entry) {
    if let Err(i) = v.binary_search(&e) {
        v.insert(i, e)
    }
}

fn next(s: &State, broken: &str, max: Bounds) -> Vec<(String, State)> {
    let mut out = Vec::new();
    let mut add = |name: String, f: &dyn Fn(&mut State)| {
        let mut t = s.clone();
        f(&mut t);
        out.push((name, t));
    };
    let quorum = s.n.iter().filter(|n| n.up).count() >= 2;
    let active = s.phase == Phase::Active;
    for i in 0..3 {
        let n = &s.n[i];
        if !n.up {
            add(format!("{i} starts"), &|t| t.n[i].up = true);
            continue;
        }
        if s.crashes < max.crashes {
            add(format!("{i} crashes"), &|t| {
                let m = &mut t.n[i];
                (m.up, m.primary, m.open, m.follows, m.names) = (false, 0, false, 0, 0);
                if broken == "durable-refusal" {
                    m.refused = 0;
                }
                t.crashes += 1;
            });
        }
        if s.losses < max.losses {
            add(format!("{i} is destroyed"), &|t| {
                t.n[i] = Node {
                    lost: true,
                    ..Default::default()
                };
                t.losses += 1;
            });
        }
        // A primary writes, whether or not it is still the right one.
        if n.primary > 0 && n.open && s.next < max.writes {
            add(format!("{i} writes {}", s.next), &|t| {
                t.n[i].wal.push(s.next);
                t.next += 1;
            });
        }
        if n.primary > 0 && n.open {
            for &e in &n.wal {
                let held = |j: usize| {
                    j != i
                        && s.n[j].up
                        && s.n[j].follows == n.primary
                        && has(n.names, j)
                        && s.n[j].wal.contains(&e)
                };
                if s.acked.binary_search(&e).is_err() && (0..3).any(held) {
                    add(format!("{i} acknowledges {e}"), &|t| {
                        insert(&mut t.acked, e)
                    });
                }
            }
        }
        for j in 0..3 {
            let m = &s.n[j];
            if j != i
                && m.primary > 0
                && n.follows == m.primary
                && n.refused < m.primary
                && n.wal.len() < m.wal.len()
                && prefix(&n.wal, &m.wal)
            {
                add(format!("{i} receives from {j}"), &|t| {
                    let e = t.n[j].wal[t.n[i].wal.len()];
                    t.n[i].wal.push(e);
                });
            }
        }
        // The right primary after a restart, and its standbys.
        if quorum
            && active
            && s.primary == i
            && !n.lost
            && n.primary == 0
            && n.refused < s.epoch
            && has(s.eligible, i)
        {
            add(format!("{i} resumes as primary"), &|t| {
                (t.n[i].primary, t.n[i].names) = (t.epoch, t.eligible)
            });
        }
        // A restarted standby reconnects by itself, to any primary it can reach.
        for j in 0..3 {
            let m = &s.n[j];
            if j != i
                && m.primary > 0
                && has(m.names, i)
                && !n.lost
                && n.primary == 0
                && n.follows == 0
                && n.refused < m.primary
                && prefix(&n.wal, &m.wal)
            {
                add(format!("{i} reconnects to {j}"), &|t| {
                    t.n[i].follows = t.n[j].primary
                });
            }
        }
        let leader = match s.phase {
            Phase::Selected(c) => Some(c),
            Phase::Active => Some(s.primary),
            _ => None,
        };
        if let Some(p) = leader {
            let m = &s.n[p];
            let same = if broken == "stale-history" {
                true
            } else {
                has(s.eligible, i)
            };
            let selecting = !active;
            // A former primary may hold what nobody else has: it is rebuilt.
            let former = selecting && i == s.primary && broken != "stale-history";
            if quorum
                && i != p
                && !n.lost
                && same
                && !former
                && n.follows != s.epoch
                && n.primary == 0
                && m.primary == s.epoch
                && n.refused < s.epoch
                && prefix(&n.wal, &m.wal)
            {
                // Joining an epoch refuses every older one, durably and first.
                add(format!("{i} follows {p}"), &|t| {
                    (t.n[i].follows, t.n[i].refused) = (t.epoch, t.n[i].refused.max(t.epoch - 1))
                });
            }
            // Also before activation: the only complete copy needs a second one.
            let spare =
                !has(s.eligible, i) || n.lost || (selecting && !prefix(&n.wal, &m.wal)) || former;
            if quorum
                && i != p
                && spare
                && m.primary == s.epoch
                && n.follows != s.epoch
                && (selecting || !has(s.eligible, i))
            {
                add(format!("{i} is rebuilt from {p}"), &|t| {
                    let wal = t.n[p].wal.clone();
                    t.n[i] = Node {
                        up: true,
                        wal,
                        follows: t.epoch,
                        refused: if broken == "join-refusal" {
                            t.n[i].refused
                        } else {
                            t.n[i].refused.max(t.epoch - 1)
                        },
                        ..Default::default()
                    };
                });
            }
        }
        // Reports: refuse the old epoch durably, stop, replay everything, answer.
        let member = has(s.eligible, i) || broken == "stale-history";
        if quorum && s.phase == Phase::Disabled && member && !n.lost && !has(s.reports, i) {
            add(format!("{i} reports"), &|t| {
                let m = &mut t.n[i];
                (m.primary, m.open, m.follows, m.names) = (0, false, 0, 0);
                m.refused = t.epoch;
                t.reports |= 1 << i;
                t.floor = t.floor.max(t.n[i].wal.len() as u8);
            });
        }
    }
    if quorum && s.epoch < max.epochs && s.phase != Phase::Disabled {
        // From Selected: the candidate did not make it; nothing was opened.
        add(format!("epoch {} is disabled", s.epoch), &|t| {
            (t.phase, t.reports, t.floor) = (Phase::Disabled, 0, 0);
        });
    }
    if quorum && s.phase == Phase::Disabled {
        let need = if broken == "one-report" {
            1
        } else if broken == "stale-history" {
            2
        } else {
            s.eligible.count_ones() - 1
        };
        if s.reports.count_ones() >= need.max(1) {
            let best = (0..3)
                .filter(|&i| has(s.reports, i) && !s.n[i].lost)
                .max_by_key(|&i| (s.n[i].wal.len(), 3 - i));
            // A reporter may be gone since: never settle for less than was seen.
            let enough = |c: usize| s.n[c].wal.len() as u8 >= s.floor || broken == "report-floor";
            if let Some(c) = best.filter(|&c| enough(c)) {
                add(format!("{c} is selected"), &|t| {
                    t.phase = Phase::Selected(c);
                    t.epoch += 1;
                });
            }
        }
    }
    if let Phase::Selected(c) = s.phase {
        let n = &s.n[c];
        if quorum && n.up && !n.lost && n.primary == 0 {
            add(format!("{c} is promoted"), &|t| t.n[c].primary = t.epoch);
        }
        if n.primary == s.epoch {
            for j in 0..3 {
                let peer = &s.n[j];
                if quorum && j != c && peer.up && peer.follows == s.epoch && peer.wal == n.wal {
                    add(format!("{c} is activated with {j}"), &|t| {
                        (t.phase, t.primary, t.eligible, t.reports, t.floor) =
                            (Phase::Active, c, 1 << c | 1 << j, 0, 0);
                        t.n[c].names = t.eligible;
                    });
                }
            }
        }
    }
    if active {
        let p = s.primary;
        let n = &s.n[p];
        if quorum && n.primary == s.epoch && !n.open {
            let covered = |j: usize| {
                j != p
                    && has(s.eligible, j)
                    && s.n[j].up
                    && s.n[j].follows == s.epoch
                    && s.n[j].wal == n.wal
            };
            if (0..3).any(covered) || broken == "open-barrier" {
                // Whatever survived locally is visible to clients from here on.
                add(format!("{p} opens"), &|t| {
                    t.n[p].open = true;
                    for e in t.n[p].wal.clone() {
                        insert(&mut t.acked, e);
                    }
                });
            }
        }
        for j in 0..3 {
            if j == p || n.primary != s.epoch || !quorum {
                continue;
            }
            if !has(s.eligible, j) && s.n[j].follows == s.epoch && s.n[j].wal == n.wal {
                add(format!("{j} becomes eligible"), &|t| {
                    t.eligible |= 1 << j;
                    t.n[p].names = t.eligible;
                });
            }
            // Dropping a standby: the remaining one must hold everything first.
            if has(s.eligible, j) && s.eligible.count_ones() == 3 {
                let k = 3 - p - j;
                if (s.n[k].up && s.n[k].follows == s.epoch && s.n[k].wal == n.wal)
                    || broken == "removal-barrier"
                {
                    add(format!("{j} is no longer eligible"), &|t| {
                        t.eligible &= !(1 << j);
                        t.n[p].names = t.eligible;
                        t.n[j].follows = 0;
                    });
                }
            }
        }
    }
    out
}
fn wrong(before: &State, step: &str, s: &State) -> Option<String> {
    if s.phase == Phase::Active
        && !s.n[s.primary].lost
        && !s.acked.iter().all(|e| s.n[s.primary].wal.contains(e))
    {
        return Some(format!(
            "host {} is primary without acknowledged {:?}",
            s.primary, s.acked
        ));
    }
    if step.contains("acknowledges") {
        let i = step.as_bytes()[0] as usize - 48;
        if before.phase == Phase::Active && before.n[i].primary < before.epoch {
            return Some("a replaced primary acknowledged".into());
        }
    }
    None
}
fn main() {
    let broken = std::env::args().nth(1).unwrap_or_default();
    let bound = |i, default| {
        std::env::args()
            .nth(i)
            .map_or(default, |v| v.parse().expect("a number"))
    };
    let max = Bounds {
        writes: bound(2, 3),
        crashes: bound(3, 2),
        epochs: bound(4, 4),
        losses: bound(5, 1),
    };
    let node = |p: u8, f: u8| Node {
        up: true,
        primary: p,
        open: p > 0,
        names: if p > 0 { 7 } else { 0 },
        follows: f,
        ..Default::default()
    };
    let start = State {
        n: [node(1, 0), node(0, 1), node(0, 1)],
        epoch: 1,
        phase: Phase::Active,
        primary: 0,
        eligible: 7,
        reports: 0,
        floor: 0,
        acked: vec![],
        next: 0,
        crashes: 0,
        losses: 0,
    };
    let mut ids = HashMap::from([(start.clone(), 0usize)]);
    let mut from: Vec<(usize, String)> = vec![(0, String::new())];
    let mut queue = VecDeque::from([(0usize, start)]);
    let mut activated = HashSet::new();
    while let Some((id, s)) = queue.pop_front() {
        if s.phase == Phase::Active {
            activated.insert(s.epoch);
        }
        for (step, t) in next(&s, &broken, max) {
            let bad = wrong(&s, &step, &t);
            if ids.contains_key(&t) && bad.is_none() {
                continue;
            }
            let k = from.len();
            from.push((id, step));
            if let Some(why) = bad {
                let (mut path, mut at) = (vec![], k);
                while at > 0 {
                    path.push(from[at].1.clone());
                    at = from[at].0;
                }
                path.reverse();
                println!(
                    "VIOLATION [{broken}] after {} states: {why}\n  {}",
                    ids.len(),
                    path.join("; ")
                );
                std::process::exit(1);
            }
            ids.insert(t.clone(), k);
            queue.push_back((k, t));
            if ids.len() > 40_000_000 {
                println!("bound reached, not exhaustive");
                std::process::exit(2);
            }
        }
    }
    println!("OK: {} states, no acknowledged write lost, no replaced primary acknowledges; epochs activated {activated:?}", ids.len());
    std::process::exit(0); // Freeing millions of states takes longer than finding them.
}
