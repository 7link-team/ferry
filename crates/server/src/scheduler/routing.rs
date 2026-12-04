//! Pure node selection. `nodes` are live worker ids in ascending order.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routing {
    First,
    RoundRobin,
    ConsistentHash,
    Failover,
    ShardBroadcast,
    /// Runs on the scheduling node itself.
    Leader,
}

impl Routing {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::First => "first",
            Self::RoundRobin => "round_robin",
            Self::ConsistentHash => "consistent_hash",
            Self::Failover => "failover",
            Self::ShardBroadcast => "shard_broadcast",
            Self::Leader => "leader",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::First,
            Self::RoundRobin,
            Self::ConsistentHash,
            Self::Failover,
            Self::ShardBroadcast,
            Self::Leader,
        ]
        .into_iter()
        .find(|routing| routing.as_str() == value)
    }
}

/// The node(s) a trigger goes to, with the shard each one handles.
pub fn pick(
    routing: Routing,
    nodes: &[i64],
    key: &str,
    seq: u64,
    leader: i64,
) -> Vec<(i64, Option<(u32, u32)>)> {
    if routing == Routing::Leader {
        return vec![(leader, None)];
    }
    if nodes.is_empty() {
        return Vec::new();
    }
    match routing {
        // Failover starts at the first node; moving off a lost node is the
        // scheduling node's job, not a choice made here.
        Routing::First | Routing::Failover | Routing::Leader => vec![(nodes[0], None)],
        Routing::RoundRobin => vec![(nodes[(seq % nodes.len() as u64) as usize], None)],
        Routing::ConsistentHash => vec![(ring(nodes, key), None)],
        Routing::ShardBroadcast => {
            let total = nodes.len() as u32;
            nodes
                .iter()
                .enumerate()
                .map(|(index, node)| (*node, Some((index as u32, total))))
                .collect()
        }
    }
}

/// Points per node on the hash ring; enough to spread keys evenly.
const VIRTUAL_POINTS: u32 = 64;

fn ring(nodes: &[i64], key: &str) -> i64 {
    let target = fnv1a64(key.as_bytes());
    let mut best: Option<(u64, i64)> = None;
    let mut lowest: Option<(u64, i64)> = None;
    for node in nodes {
        for point in 0..VIRTUAL_POINTS {
            let hash = fnv1a64(format!("{node}#{point}").as_bytes());
            if lowest.is_none_or(|(low, _)| hash < low) {
                lowest = Some((hash, *node));
            }
            if hash >= target && best.is_none_or(|(found, _)| hash < found) {
                best = Some((hash, *node));
            }
        }
    }
    // Past the last point the ring wraps to the lowest one.
    best.or(lowest).map(|(_, node)| node).unwrap_or(nodes[0])
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // FNV alone clusters similar short keys ("1#0", "1#1", ...); the
    // splitmix64 finalizer scatters them around the ring.
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^ (hash >> 31)
}

/// This node's shard (index, total) within an assignment, if it has one.
pub fn shard_of(nodes: &[i64], me: i64) -> Option<(u32, u32)> {
    nodes
        .iter()
        .position(|node| *node == me)
        .map(|index| (index as u32, nodes.len() as u32))
}

/// Whether item `id` belongs to `shard`.
pub fn owns(id: i64, shard: (u32, u32)) -> bool {
    shard.1 > 0 && id.rem_euclid(i64::from(shard.1)) == i64::from(shard.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_and_round_robin() {
        assert_eq!(pick(Routing::First, &[3, 5, 9], "k", 0, 0), vec![(3, None)]);
        assert_eq!(
            pick(Routing::RoundRobin, &[3, 5, 9], "k", 4, 0),
            vec![(5, None)]
        );
        assert_eq!(
            pick(Routing::Failover, &[3, 5, 9], "k", 4, 0),
            vec![(3, None)]
        );
        assert_eq!(
            pick(Routing::Leader, &[3, 5, 9], "k", 4, 5),
            vec![(5, None)]
        );
    }

    #[test]
    fn consistent_hash_moves_little() {
        let before: Vec<i64> = (0..1000)
            .map(|i| {
                pick(
                    Routing::ConsistentHash,
                    &[1, 2, 3, 4],
                    &format!("job-{i}"),
                    0,
                    0,
                )[0]
                .0
            })
            .collect();
        let after: Vec<i64> = (0..1000)
            .map(|i| {
                pick(
                    Routing::ConsistentHash,
                    &[1, 2, 3],
                    &format!("job-{i}"),
                    0,
                    0,
                )[0]
                .0
            })
            .collect();
        for (b, a) in before.iter().zip(&after) {
            if *b != 4 {
                assert_eq!(b, a);
            }
        }
        // Every node gets a fair share.
        for node in [1, 2, 3, 4] {
            assert!(before.iter().filter(|n| **n == node).count() > 100);
        }
    }

    #[test]
    fn broadcast_shards() {
        assert_eq!(
            pick(Routing::ShardBroadcast, &[3, 5], "k", 0, 0),
            vec![(3, Some((0, 2))), (5, Some((1, 2)))]
        );
        assert_eq!(shard_of(&[3, 5], 5), Some((1, 2)));
        assert_eq!(shard_of(&[3, 5], 4), None);
    }

    #[test]
    fn ownership_partitions() {
        for id in -5..1000 {
            let owners = (0..3).filter(|i| owns(id, (*i, 3))).count();
            assert_eq!(owners, 1, "{id}");
        }
    }

    #[test]
    fn empty_nodes_pick_nothing() {
        for routing in [
            Routing::First,
            Routing::RoundRobin,
            Routing::ConsistentHash,
            Routing::Failover,
            Routing::ShardBroadcast,
        ] {
            assert!(pick(routing, &[], "k", 0, 0).is_empty());
        }
    }

    #[test]
    fn names_round_trip() {
        for routing in [
            Routing::First,
            Routing::RoundRobin,
            Routing::ConsistentHash,
            Routing::Failover,
            Routing::ShardBroadcast,
            Routing::Leader,
        ] {
            assert_eq!(Routing::parse(routing.as_str()), Some(routing));
        }
        assert_eq!(Routing::parse("random"), None);
    }
}
