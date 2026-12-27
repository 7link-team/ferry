//! Shadow consensus. The only live application command mirrors the existing database.
pub(super) mod network;
mod state;
mod store;

#[cfg(test)]
mod tests;

use super::{
    channel::Peers,
    database,
    entry::{Failed, Upstream},
    journal::Volume,
    members::chosen,
    node::Store,
};
use anyhow::{Context, ensure};
use ferry_protocol::cluster::members::{MemberRole, Members, RemoveRequest};
use network::{Network, Reply, Request};
use openraft::{
    BasicNode, EntryPayload, Membership, ReadPolicy, SnapshotPolicy,
    async_runtime::watch::WatchReceiver, raft::Precondition,
};
use serde::{Deserialize, Serialize};
use state::{Command, CopyId, Record, Refusal};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;

openraft::declare_raft_types!(pub(super) Config: D = Command, R = Result<(), Refusal>);
type Raft = openraft::Raft<Config, store::Store>;

const EVERY: Duration = Duration::from_millis(500);
const PROBE: Duration = Duration::from_secs(2);
const RETIRE: Duration = Duration::from_secs(6);

#[derive(Clone)]
pub(super) struct Consensus {
    raft: Raft,
    disk: store::Store,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Status {
    voters: BTreeSet<u64>,
    leader: Option<u64>,
    term: u64,
    reachable: bool,
    record: Record,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Consensus {
    async fn describe(&self) -> anyhow::Result<Status> {
        ensure!(
            self.raft.is_leader() && has_quorum(&self.raft).await,
            "当前无法联系 Raft 多数派"
        );
        let applied = self.disk.applied()?;
        let metrics = self.raft.metrics();
        let metrics = metrics.borrow_watched();
        ensure!(
            metrics.current_leader == Some(*self.raft.node_id()),
            "Raft 领导者已经变更"
        );
        Ok(Status {
            voters: applied.membership.voter_ids().collect(),
            leader: metrics.current_leader,
            term: metrics.current_term,
            reachable: true,
            record: applied.record,
            error: None,
        })
    }
}

impl Status {
    pub(super) async fn for_node(self, node: &super::node::Node, peers: &Arc<Peers>) -> Self {
        if node.role == MemberRole::Database
            || node.raft_member.is_some()
            || node.removed
            || node
                .id
                .parse()
                .is_ok_and(|id| copies(&node.members).contains(&id))
        {
            return self;
        }
        let network = Network::member(peers);
        let mut probes = futures_util::stream::FuturesUnordered::new();
        for id in assigned(&node.members) {
            probes.push(network.send(id, Request::Describe));
        }
        use futures_util::StreamExt;
        let answer = tokio::time::timeout(Duration::from_millis(750), async {
            while let Some(reply) = probes.next().await {
                if let Ok(Reply::Description(status)) = reply {
                    return Some(status);
                }
            }
            None
        })
        .await;
        answer.ok().flatten().unwrap_or(self)
    }
}

fn database_id(members: &Members) -> Option<u64> {
    members
        .active
        .iter()
        .find(|m| m.role == MemberRole::Database)?
        .id
        .parse()
        .ok()
}

fn copies(members: &Members) -> BTreeSet<u64> {
    chosen(members)
        .into_iter()
        .filter_map(|m| m.id.parse().ok())
        .collect()
}

fn wanted_copies(members: &Members) -> BTreeSet<u64> {
    let mut ids = copies(members);
    if let Some(replacement) = &members.replicas.replacing
        && let Ok(old) = replacement.old.parse::<u64>()
    {
        ids.remove(&old);
    }
    ids
}

pub(super) async fn replacement_ready(
    store: &Store,
    peers: &Arc<Peers>,
    new: &str,
) -> anyhow::Result<bool> {
    let Some(consensus) = store.consensus() else {
        return Ok(false);
    };
    let new = new.parse::<u64>()?;
    let applied = consensus.disk.applied()?;
    let configs = applied.membership.membership().get_joint_config();
    if configs.len() == 1
        && configs
            .first()
            .is_some_and(|voters| voters.len() == 1 || voters.contains(&new))
    {
        return Ok(true);
    }
    match consensus.raft.current_leader().await {
        Some(leader) if leader == *consensus.raft.node_id() => {
            advance_replacement(store, &consensus, new).await?;
        }
        Some(leader) => {
            Network::member(peers)
                .send(leader, Request::ReplaceVoter(new))
                .await?;
        }
        None => {}
    }
    Ok(false)
}

async fn advance_replacement(store: &Store, consensus: &Consensus, new: u64) -> anyhow::Result<()> {
    let _guard = store.raft_membership.lock().await;
    let node = store.get();
    if node
        .members
        .replicas
        .replacing
        .as_ref()
        .is_some_and(|replacement| replacement.new.parse::<u64>() == Ok(new))
        && node.raft_retiring.is_none()
    {
        change_membership(
            &consensus.raft,
            &consensus.disk.applied()?,
            &node.members,
            &BTreeSet::from([new]),
            None,
        )
        .await?;
    }
    Ok(())
}

fn assigned(members: &Members) -> BTreeSet<u64> {
    let mut ids = copies(members);
    ids.extend(database_id(members));
    ids
}

fn settings() -> openraft::Config {
    openraft::Config {
        // Slow links between the hosts must not look like a lost leader: every
        // message opens a connection of its own, and nothing here is urgent.
        heartbeat_interval: 500,
        election_timeout_min: 3_000,
        election_timeout_max: 6_000,
        max_payload_entries: 32,
        snapshot_policy: SnapshotPolicy::LogsSinceLast(256),
        max_in_snapshot_log_to_keep: 0,
        purge_batch_size: 1,
        ..Default::default()
    }
}

pub(super) fn start(
    dir: PathBuf,
    store: Arc<Store>,
    peers: Arc<Peers>,
    streaming: impl Fn() -> BTreeSet<u64> + Send + Sync + 'static,
) -> watch::Receiver<Status> {
    let (status, seen) = watch::channel(Status::default());
    tokio::spawn(async move {
        if let Err(error) = run(dir, &store, &peers, streaming, &status).await {
            let mut last = status.borrow().clone();
            last.reachable = false;
            last.error = Some(format!("Raft 不可用：{error:#}"));
            status.send_replace(last);
        }
        if let Some(consensus) = store.consensus() {
            store.set_consensus(None);
            let _ = consensus.raft.shutdown().await;
        }
    });
    seen
}

async fn run(
    dir: PathBuf,
    store: &Arc<Store>,
    peers: &Arc<Peers>,
    streaming: impl Fn() -> BTreeSet<u64>,
    status: &watch::Sender<Status>,
) -> anyhow::Result<()> {
    let (id, genesis) = loop {
        let node = store.get();
        if node.removed || peers.removed() || status.is_closed() {
            return Ok(());
        }
        if let Ok(id) = node.id.parse::<u64>() {
            let genesis = node.role == MemberRole::Database;
            if genesis || node.raft_member.is_some() || copies(&node.members).contains(&id) {
                ensure!(
                    id != 0 && node.raft_member.is_none_or(|prior| prior == id),
                    "Raft 成员编号不匹配"
                );
                let cluster = node.cluster_id.clone();
                let initialized = node.raft_member.is_some();
                let dir = dir.clone();
                let disk = tokio::task::spawn_blocking(move || {
                    store::Store::open(&dir, &cluster, id, initialized)
                })
                .await??;
                if !initialized {
                    let store = store.clone();
                    tokio::task::spawn_blocking(move || {
                        store.update(|node| node.raft_member = Some(id))
                    })
                    .await??;
                }
                let raft = Raft::new(
                    id,
                    Arc::new(settings().validate()?),
                    Network::member(peers),
                    disk.clone(),
                    disk.clone(),
                )
                .await?;
                store.set_consensus(Some(Consensus { raft, disk }));
                break (id, genesis);
            }
        }
        tokio::time::sleep(EVERY).await;
    };

    let Consensus { raft, disk } = store.consensus().context("Raft 未启动")?;
    if genesis && !raft.is_initialized().await? {
        raft.initialize(BTreeMap::from([(id, BasicNode::default())]))
            .await?;
    }

    let metrics = raft.metrics();
    let network = Network::member(peers);
    loop {
        let node = store.get();
        if node.removed || peers.removed() || status.is_closed() {
            status.send_replace(Status {
                error: Some("本机已退出 Raft 共识组".into()),
                ..Status::default()
            });
            return Ok(());
        }
        let (leader, term) = {
            let metrics = metrics.borrow_watched();
            metrics.running_state.clone()?;
            (metrics.current_leader, metrics.current_term)
        };
        let applied = disk.applied()?;
        let reachable = match leader {
            Some(leader) if leader == id => has_quorum(&raft).await,
            Some(leader) => matches!(
                network.send(leader, Request::Reachable).await,
                Ok(Reply::Reachable(true))
            ),
            None => false,
        };
        let error = (!reachable).then(|| "当前无法联系 Raft 多数派".into());
        status.send_replace(Status {
            voters: applied.membership.membership().voter_ids().collect(),
            leader: reachable.then_some(leader).flatten(),
            term,
            reachable,
            record: applied.record.clone(),
            error,
        });
        if reachable && leader == Some(id) {
            let mut streaming = streaming();
            let result = tokio::time::timeout(PROBE, async {
                let _membership = store.raft_membership.lock().await;
                let node = store.get();
                if let Some(replacement) = &node.members.replicas.replacing
                    && let Ok(id) = replacement.new.parse::<u64>()
                {
                    streaming.remove(&id);
                }
                if genesis
                    && node.database == Some(Volume::Established)
                    && applied.record.primary.is_none()
                {
                    let primary = CopyId {
                        member_id: id,
                        replica_id: database::VOLUME.into(),
                    };
                    raft.client_write(Command::Mirror { primary }).await?;
                }
                let retiring = node.raft_retiring.filter(|id| {
                    node.members
                        .active
                        .iter()
                        .any(|m| m.id.parse::<u64>() == Ok(*id))
                });
                if node.raft_retiring.is_some() && retiring.is_none() {
                    store.update(|node| node.raft_retiring = None)?;
                }
                change_membership(&raft, &applied, &node.members, &streaming, retiring).await
            })
            .await;
            let problem = match result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(format!("Raft 无法更新：{error:#}")),
                Err(_) => Some("Raft 更新未在时限内提交".into()),
            };
            if let Some(problem) = problem {
                status.send_modify(|status| status.error = Some(problem));
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

async fn has_quorum(raft: &Raft) -> bool {
    matches!(
        tokio::time::timeout(PROBE, raft.ensure_linearizable(ReadPolicy::ReadIndex)).await,
        Ok(Ok(_))
    )
}

#[cfg(test)]
async fn reconcile(
    raft: &Raft,
    applied: &store::Applied,
    members: &Members,
    streaming: &BTreeSet<u64>,
) -> anyhow::Result<()> {
    change_membership(raft, applied, members, streaming, None).await
}

async fn change_membership(
    raft: &Raft,
    applied: &store::Applied,
    members: &Members,
    streaming: &BTreeSet<u64>,
    retiring: Option<u64>,
) -> anyhow::Result<()> {
    let membership = applied.membership.membership();
    let configs = membership.get_joint_config();
    let Some(current) = configs.last() else {
        return Ok(());
    };
    let Some(database) = database_id(members) else {
        return Ok(());
    };
    let active: BTreeSet<_> = members
        .active
        .iter()
        .filter_map(|m| m.id.parse::<u64>().ok())
        .collect();
    let single = BTreeSet::from([database]);
    let mut nodes: BTreeMap<_, _> = membership
        .nodes()
        .map(|(id, node)| (*id, node.clone()))
        .collect();
    let desired_copies = wanted_copies(members);
    let mut target = desired_copies.clone();
    target.insert(database);
    let next = if configs.len() > 1 {
        // The target of the committed joint entry survives leader changes.
        nodes.retain(|id, _| current.contains(id));
        vec![current.clone()]
    } else if current.len() == 3
        && members.replicas.replacing.is_some()
        && target.len() == 3
        && current != &target
        && retiring.is_none()
    {
        let learners: BTreeSet<_> = target.difference(current).copied().collect();
        if learners.is_subset(streaming) {
            if caught_up(raft, applied, &learners) {
                vec![current.clone(), target]
            } else {
                nodes.extend(learners.into_iter().map(|id| (id, BasicNode::default())));
                vec![current.clone()]
            }
        } else {
            vec![current.clone()]
        }
    } else if current.len() == 3
        && (active.len() < 3
            || !current.is_subset(&active)
            || retiring.is_some_and(|id| current.contains(&id)))
    {
        vec![current.clone(), single]
    } else if current == &single {
        nodes.retain(|id, _| *id == database || desired_copies.contains(id));
        if retiring.is_none()
            && applied.record.primary.is_some()
            && desired_copies.len() == 2
            && desired_copies.is_subset(streaming)
        {
            if desired_copies.iter().all(|id| nodes.contains_key(id))
                && caught_up(raft, applied, &desired_copies)
            {
                vec![single, target]
            } else {
                nodes.extend(
                    desired_copies
                        .into_iter()
                        .map(|id| (id, BasicNode::default())),
                );
                vec![single]
            }
        } else {
            vec![single]
        }
    } else {
        return Ok(());
    };
    let proposed = Membership::new(next, nodes)?;
    if &proposed != membership {
        raft.append_membership(
            proposed,
            EntryPayload::Blank,
            [Precondition::LastMembershipLogId {
                last_membership_log_id: applied.membership.log_id().clone(),
            }],
        )
        .await?;
    }
    Ok(())
}

fn caught_up(raft: &Raft, applied: &store::Applied, learners: &BTreeSet<u64>) -> bool {
    let frontier = applied.membership.log_id();
    let metrics = raft.metrics();
    let metrics = metrics.borrow_watched();
    learners.iter().all(|id| {
        metrics
            .replication
            .as_ref()
            .and_then(|replication| replication.get(id))
            .and_then(Option::as_ref)
            .is_some_and(|matched| Some(matched) >= frontier.as_ref())
    })
}

pub(super) async fn remove(
    store: &Store,
    peers: &Arc<Peers>,
    upstream: &Upstream,
    body: RemoveRequest,
) -> anyhow::Result<()> {
    let node = store.get();
    ensure!(
        node.role == MemberRole::Database && node.operator_token().is_some(),
        "请在初始机器仍为主库时使用本地移除命令，其他情况请使用平台管理"
    );
    remove_on_database(store, upstream, body, &Network::member(peers)).await
}

async fn remove_on_database(
    store: &Store,
    upstream: &Upstream,
    body: RemoveRequest,
    network: &Network,
) -> anyhow::Result<()> {
    let guardian = store.raft_membership.lock().await;
    let node = store.get();
    ensure!(
        !node.members.replicas.blocks_removal(&body.id),
        "{}",
        super::i18n::text("clusterReplacementBusy")
    );
    ensure!(
        node.role == MemberRole::Database,
        "请在数据库主机处理成员移除"
    );
    let target = body
        .id
        .parse::<u64>()
        .ok()
        .filter(|id| node.id.parse::<u64>() != Ok(*id));
    let consensus = store.consensus();
    let possible = target.is_some_and(|id| {
        copies(&node.members).contains(&id)
            || (node.members.active.len() < 3
                && node.members.active.iter().any(|m| m.id == body.id))
    });
    let voter = match &consensus {
        Some(c) => match c.disk.applied() {
            Ok(committed) => committed
                .membership
                .voter_ids()
                .any(|id| Some(id) == target),
            Err(error) if possible => return Err(error).context("无法核对要移除的 Raft 成员"),
            Err(_) => false,
        },
        None => {
            ensure!(
                !possible || node.raft_member.is_none(),
                "Raft 不可用，无法核对要移除的投票成员"
            );
            false
        }
    };
    if voter || (target.is_some() && node.raft_retiring == target) {
        let id = target.context("成员编号无效")?;
        ensure!(
            node.raft_retiring.is_none_or(|prior| prior == id),
            "另一位 Raft 投票成员正在移除"
        );
        let consensus = consensus.context("Raft 不可用，无法移除投票成员")?;
        store.update(|node| node.raft_retiring = Some(id))?;
        let retired = tokio::time::timeout(RETIRE, async {
            loop {
                let applied = consensus.disk.applied()?;
                if !applied.membership.voter_ids().any(|voter| voter == id) {
                    return anyhow::Ok(());
                }
                let local = *consensus.raft.node_id();
                match consensus.raft.current_leader().await {
                    Some(leader) if leader == local => {
                        // A concurrent finalization can make the observed membership stale.
                        let _ = tokio::time::timeout(
                            PROBE,
                            change_membership(
                                &consensus.raft,
                                &applied,
                                &node.members,
                                &BTreeSet::new(),
                                Some(id),
                            ),
                        )
                        .await;
                    }
                    Some(leader) => {
                        let _ = network.send(leader, Request::RetireVoter(id)).await;
                    }
                    None => {}
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        if retired.is_err() {
            store.update(|node| node.raft_retiring = None)?;
            anyhow::bail!("Raft 多数派未提交投票成员移除，成员仍保留");
        }
        retired.context("Raft 投票成员移除超时")??;
    }
    let removed: anyhow::Result<serde_json::Value> = upstream.call("/remove", &body).await;
    if removed
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<Failed>())
        .is_some_and(|error| error.status < 500)
        && target.is_some()
        && store.get().raft_retiring == target
    {
        store.update(|node| node.raft_retiring = None)?;
    }
    drop(guardian);
    removed?;
    Ok(())
}
