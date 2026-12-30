//! Database decisions and their independent Raft transport.
pub(super) mod network;
#[cfg(target_os = "linux")]
pub(super) mod postgres;
pub(super) mod route;
mod state;
mod store;
#[cfg(target_os = "linux")]
pub(super) mod web;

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
use ferry_protocol::cluster::verdict::AUTOMATIC_SWITCH;
use network::{Network, Reply, Request};
use openraft::{
    BasicNode, EntryPayload, Membership, ReadPolicy, SnapshotPolicy,
    async_runtime::watch::WatchReceiver, raft::Precondition,
};
use serde::{Deserialize, Serialize};
pub(super) use state::{Command, CopyId, Fork, MaintenanceFence, Record};
use state::{Phase, Position, Refusal};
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

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Promotion {
    copy: CopyId,
    epoch: u64,
    position: Position,
}

#[derive(Clone)]
pub(super) struct Consensus {
    raft: Raft,
    disk: store::Store,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Status {
    pub(super) voters: BTreeSet<u64>,
    leader: Option<u64>,
    term: u64,
    reachable: bool,
    pub(super) record: Record,
    #[serde(default)]
    automatic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Consensus {
    #[cfg(target_os = "linux")]
    pub(super) fn live_voter(&self) -> bool {
        let metrics = self.raft.metrics();
        let metrics = metrics.borrow_watched();
        metrics.running_state.is_ok()
            && metrics.state != openraft::ServerState::Shutdown
            && self.disk.applied().is_ok_and(|applied| {
                applied
                    .membership
                    .voter_ids()
                    .any(|id| id == *self.raft.node_id())
            })
    }

    fn verify_protection_voters(&self, command: &Command) -> anyhow::Result<()> {
        if let Command::Protect { barriers, .. } = command {
            let applied = self.disk.applied()?;
            let membership = applied.membership.membership();
            let configs = membership.get_joint_config();
            let valid = configs.len() == 1
                && configs[0].len() == 3
                && barriers.iter().all(|barrier| {
                    configs[0].contains(&barrier.primary.copy.member_id)
                        && configs[0].contains(&barrier.standby.copy.member_id)
                });
            if !valid {
                tracing::warn!(?configs, "Raft membership rejected the protection barriers");
                anyhow::bail!("{}", super::i18n::text("runner.protectNeedsThree"));
            }
        }
        Ok(())
    }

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
            automatic: AUTOMATIC_SWITCH,
            error: None,
        })
    }
}

impl Status {
    pub(super) async fn for_node(self, node: &super::node::Node, peers: &Arc<Peers>) -> Self {
        if node.removed || (self.reachable && self.leader == node.id.parse().ok()) {
            return self;
        }
        tokio::time::timeout(Duration::from_millis(750), confirmed(peers))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(self)
    }
}

impl Consensus {
    pub(super) fn record(&self) -> anyhow::Result<Record> {
        Ok(self.disk.applied()?.record)
    }

    async fn submit(&self, command: Command) -> anyhow::Result<()> {
        tokio::time::timeout(PROBE, self.raft.client_write(command))
            .await??
            .data
            .map_err(|reason| anyhow::anyhow!("Raft: {reason:?}"))
    }
}

pub(super) async fn confirmed(peers: &Arc<Peers>) -> anyhow::Result<Status> {
    let network = Network::member(peers);
    let node = peers.store().get();
    let mut probes = futures_util::stream::FuturesUnordered::new();
    if let Some(consensus) = peers.store().consensus()
        && consensus.raft.is_leader()
    {
        return consensus.describe().await;
    }
    use futures_util::StreamExt;
    for member in &node.members.active {
        if let Ok(id) = member.id.parse()
            && member.id != node.id
        {
            probes.push(network.send(id, Request::Describe));
        }
    }
    while let Some(reply) = probes.next().await {
        if let Ok(Reply::Description(status)) = reply {
            return Ok(status);
        }
    }
    anyhow::bail!("Raft majority unavailable")
}

async fn submit(peers: &Arc<Peers>, status: &Status, command: Command) -> anyhow::Result<()> {
    let leader = status.leader.context("Raft leader unavailable")?;
    if let Some(consensus) = peers.store().consensus()
        && *consensus.raft.node_id() == leader
    {
        return decide(peers, &consensus, peers.store().get().id.parse()?, command).await;
    }
    match Network::member(peers)
        .send(leader, Request::Decide(command))
        .await?
    {
        Reply::Decision(None) => Ok(()),
        Reply::Decision(Some(error)) => anyhow::bail!("{error}"),
        _ => anyhow::bail!("Invalid Raft decision reply"),
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn maintenance_submit(peers: &Arc<Peers>, command: Command) -> anyhow::Result<()> {
    ensure!(
        matches!(
            &command,
            Command::BeginMaintenance { .. }
                | Command::CheckpointMaintenance { .. }
                | Command::AllowMaintenanceWrites { .. }
                | Command::EndMaintenance { .. }
                | Command::Restore { .. }
        ),
        "Invalid maintenance decision"
    );
    let status = confirmed(peers).await?;
    submit(peers, &status, command).await
}

async fn decide(
    peers: &Arc<Peers>,
    consensus: &Consensus,
    id: u64,
    command: Command,
) -> anyhow::Result<()> {
    let store = peers.store();
    let _membership = if matches!(
        &command,
        Command::Protect { .. } | Command::BeginMaintenance { .. }
    ) {
        Some(store.raft_membership.lock().await)
    } else {
        None
    };
    let status = consensus.describe().await?;
    let record = &status.record;
    let source = record.replication_source().map(|copy| copy.member_id);
    let allowed = match &command {
        Command::Switch { .. } | Command::EmergencySwitch { .. } => true,
        Command::Report { report, .. } => report.progress.copy.member_id == id,
        Command::Protect { .. }
        | Command::Activate { .. }
        | Command::List { .. }
        | Command::ConfirmWaitSet { .. }
        | Command::FinishLeaving { .. }
        | Command::StageReplacement { .. }
        | Command::Retire { .. }
        | Command::BeginLeaving { .. }
        | Command::CancelLeaving { .. }
        | Command::FinishRetirement { .. } => source == Some(id),
        Command::BeginMaintenance { .. }
        | Command::CheckpointMaintenance { .. }
        | Command::AllowMaintenanceWrites { .. }
        | Command::EndMaintenance { .. }
        | Command::Restore { .. } => record
            .active_copy()
            .is_some_and(|copy| copy.member_id == id),
        Command::Disable { .. } => matches!(record.phase, Phase::Selected(_)) && source == Some(id),
        _ => false,
    };
    ensure!(allowed, "Raft decision refused for this member");
    if matches!(&command, Command::BeginMaintenance { .. }) {
        let applied = consensus.disk.applied()?;
        ensure!(
            applied.membership.membership().get_joint_config().len() == 1,
            "{}",
            super::i18n::text("runner.upgradeBusy")
        );
    }
    #[cfg(target_os = "linux")]
    if matches!(&command, Command::EmergencySwitch { .. })
        && let Some(primary) = record.active_copy()
    {
        postgres::wait_primary_lost(peers, primary, record.epoch).await?;
    }
    consensus.verify_protection_voters(&command)?;
    consensus.submit(command).await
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
            if genesis
                || node.raft_member.is_some()
                || copies(&node.members).contains(&id)
                || store.record().requires_lease()
            {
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
    let mut round_started = None;
    let mut candidate_missing = None;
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
            automatic: AUTOMATIC_SWITCH,
            error,
        });
        if reachable && leader == Some(id) {
            if applied.record.protected {
                if let Err(error) = advance_switch(
                    &raft,
                    &network,
                    &applied.record,
                    &mut round_started,
                    &mut candidate_missing,
                )
                .await
                {
                    tracing::debug!(%error, "Database switch decision pending");
                }
            }
            let mut streaming = streaming();
            let result = tokio::time::timeout(PROBE, async {
                let _membership = store.raft_membership.lock().await;
                #[cfg(target_os = "linux")]
                let Ok(_maintenance) = super::upgrade::ordinary(&store.dir) else {
                    return Ok(());
                };
                let applied = disk.applied()?;
                if applied.record.maintenance.is_some() {
                    return Ok(());
                }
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
                        replica_id: node.database_volume().into(),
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

async fn advance_switch(
    raft: &Raft,
    network: &Network,
    record: &Record,
    observed: &mut Option<((u64, u64), tokio::time::Instant)>,
    missing: &mut Option<(u64, tokio::time::Instant)>,
) -> anyhow::Result<()> {
    let available = |id| async move {
        id == *raft.node_id()
            || matches!(
                network.send(id, Request::Routing).await,
                Ok(Reply::Routing(_))
            )
    };
    if let Phase::Selected(candidate) = &record.phase {
        *observed = None;
        if available(candidate.copy.member_id).await {
            *missing = None;
        } else {
            let now = tokio::time::Instant::now();
            if missing.is_none_or(|(epoch, _)| epoch != record.epoch) {
                *missing = Some((record.epoch, now));
            }
            if missing
                .is_some_and(|(_, since)| now.duration_since(since) >= Duration::from_secs(15))
            {
                raft.client_write(Command::Disable {
                    epoch: record.epoch,
                })
                .await?;
            }
        }
        return Ok(());
    }
    *missing = None;
    if record.phase != Phase::Disabled {
        *observed = None;
        return Ok(());
    }
    let key = (record.epoch, record.round);
    if observed.as_ref().is_none_or(|(prior, _)| *prior != key) {
        *observed = Some((key, tokio::time::Instant::now()));
    }
    #[cfg(target_os = "linux")]
    if record.maintenance.is_some()
        && observed
            .as_ref()
            .is_some_and(|(_, since)| since.elapsed() < postgres::LEASE)
    {
        return Ok(());
    }
    let candidate = (record.reports.len() >= record.listed.len().saturating_sub(1))
        .then(|| {
            record.reports.values().find(|candidate| {
                candidate.position.lsn >= record.floor
                    && record
                        .target
                        .is_none_or(|id| id == candidate.copy.member_id)
                    && record
                        .reports
                        .values()
                        .all(|report| report.position.can_follow(&candidate.position))
            })
        })
        .flatten();
    let mut candidate_ready = None;
    if let Some(candidate) = candidate
        && available(candidate.copy.member_id).await
    {
        candidate_ready = Some(candidate);
    }
    let command = if let Some(candidate) = candidate_ready {
        Command::Select {
            epoch: record.epoch,
            round: record.round,
            candidate: candidate.clone(),
        }
    } else if observed
        .as_ref()
        .is_some_and(|(_, start)| start.elapsed() >= Duration::from_secs(15))
    {
        Command::NewRound {
            epoch: record.epoch,
            round: record.round,
        }
    } else {
        return Ok(());
    };
    tokio::time::timeout(PROBE, raft.client_write(command))
        .await??
        .data
        .map_err(|reason| anyhow::anyhow!("Raft: {reason:?}"))
}

pub(super) async fn switch(peers: &Arc<Peers>, target: Option<u64>) -> anyhow::Result<()> {
    switch_inner(peers, target, true).await
}

async fn switch_inner(peers: &Arc<Peers>, target: Option<u64>, manual: bool) -> anyhow::Result<()> {
    let status = confirmed(peers).await?;
    let record = &status.record;
    ensure!(
        record.protected,
        "{}",
        super::i18n::text("runner.switchUnprotected")
    );
    if matches!(record.phase, Phase::Selected(_)) {
        ensure!(
            record.target == target,
            "{}",
            super::i18n::text("runner.switchInProgress")
        );
        return Ok(());
    }
    if let Some(held) = &record.maintenance {
        ensure!(manual, "{}", super::i18n::text("runner.upgradeBusy"));
        return submit(
            peers,
            &status,
            Command::EmergencySwitch {
                epoch: record.epoch,
                fence: held.fence.clone(),
                target,
            },
        )
        .await;
    }
    #[cfg(target_os = "linux")]
    if let (Some(target), Some(primary)) = (target, record.active_copy()) {
        let network = Network::member(peers);
        let store = peers.store();
        let own = store.get().id.parse() == Ok(primary.member_id);
        let open = if own {
            route::ready(store).is_ok()
        } else {
            matches!(network.send(primary.member_id, Request::Routing).await,
                Ok(Reply::Routing(route)) if route.generation.is_some())
        };
        if open {
            let answer = if own {
                postgres::plan_switch(store, record.epoch, target).await
            } else {
                match network
                    .send(
                        primary.member_id,
                        Request::PlanSwitch {
                            epoch: record.epoch,
                            target,
                        },
                    )
                    .await
                {
                    Ok(Reply::Decision(None)) => Ok(()),
                    Ok(Reply::Decision(Some(reason))) => Err(anyhow::anyhow!("{reason}")),
                    Ok(_) => Err(anyhow::anyhow!("Invalid Raft decision reply")),
                    Err(error) => Err(error.into()),
                }
            };
            if answer.is_err()
                && let Ok(status) = confirmed(peers).await
            {
                let current = &status.record;
                if (current.epoch >= record.epoch && current.target == Some(target))
                    || (current.epoch > record.epoch
                        && current
                            .active_copy()
                            .is_some_and(|copy| copy.member_id == target))
                {
                    return Ok(());
                }
            }
            return answer;
        }
    }
    submit(
        peers,
        &status,
        Command::Switch {
            epoch: record.epoch,
            target,
        },
    )
    .await
}

async fn has_quorum(raft: &Raft) -> bool {
    matches!(
        tokio::time::timeout(PROBE, raft.ensure_linearizable(ReadPolicy::ReadIndex)).await,
        Ok(Ok(_))
    )
}

#[cfg(target_os = "linux")]
pub(super) async fn maintenance_quorum(store: &Arc<super::node::Store>) -> bool {
    let Some(consensus) = store.consensus() else {
        return false;
    };
    if !consensus
        .disk
        .applied()
        .is_ok_and(|state| state.membership.voter_ids().count() >= 3)
    {
        return false;
    }
    let leader = consensus.raft.metrics().borrow_watched().current_leader;
    match leader {
        Some(leader) if leader == *consensus.raft.node_id() => has_quorum(&consensus.raft).await,
        Some(leader) => {
            let peers = Peers::new(store.clone());
            matches!(
                Network::member(&peers)
                    .send(leader, Request::Reachable)
                    .await,
                Ok(Reply::Reachable(true))
            )
        }
        None => false,
    }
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
    if applied.record.maintenance.is_some() {
        return Ok(());
    }
    let membership = applied.membership.membership();
    let configs = membership.get_joint_config();
    let Some(current) = configs.last() else {
        return Ok(());
    };
    let mut nodes: BTreeMap<_, _> = membership
        .nodes()
        .map(|(id, node)| (*id, node.clone()))
        .collect();
    let next = if configs.len() > 1 {
        // The target of the committed joint entry survives leader changes.
        nodes.retain(|id, _| current.contains(id));
        vec![current.clone()]
    } else {
        let active: BTreeSet<_> = members
            .active
            .iter()
            .filter_map(|m| m.id.parse().ok())
            .collect();
        if applied.record.requires_lease() {
            let Some((retired, replacement)) =
                protected_voter_swap(&applied.record, current, &active)
            else {
                return Ok(());
            };
            if nodes.contains_key(&replacement)
                && caught_up(raft, applied, &BTreeSet::from([replacement]))
            {
                let mut next = current.clone();
                next.remove(&retired);
                next.insert(replacement);
                vec![current.clone(), next]
            } else {
                nodes.insert(replacement, BasicNode::default());
                vec![current.clone()]
            }
        } else {
            let Some(database) = database_id(members) else {
                return Ok(());
            };
            let single = BTreeSet::from([database]);
            let desired_copies = wanted_copies(members);
            let mut target = desired_copies.clone();
            target.insert(database);
            if current.len() == 3
                && members.replicas.replacing.is_some()
                && target.len() == 3
                && current != &target
                && retiring.is_none()
            {
                let learners: BTreeSet<_> = target.difference(current).copied().collect();
                if learners.is_subset(streaming) && caught_up(raft, applied, &learners) {
                    vec![current.clone(), target]
                } else {
                    if learners.is_subset(streaming) {
                        nodes.extend(learners.into_iter().map(|id| (id, BasicNode::default())));
                    }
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
            }
        }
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

fn protected_voter_swap(
    record: &Record,
    voters: &BTreeSet<u64>,
    active: &BTreeSet<u64>,
) -> Option<(u64, u64)> {
    let retirement = record.retiring.as_ref()?;
    let retired = retirement.member_id;
    let replacement = retirement.replacement?;
    let listing = record.listed.get(&replacement)?;
    (record.phase == Phase::Active
        && voters.len() == 3
        && voters.contains(&retired)
        && !voters.contains(&replacement)
        && active.contains(&replacement)
        && !record.listed.contains_key(&retired)
        && record.replacement.as_ref() == Some(listing))
    .then_some((retired, replacement))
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
    if store.record().requires_lease() {
        return remove_protected(store, peers, upstream, &body).await;
    }
    ensure!(
        node.role == MemberRole::Database && node.operator_token().is_some(),
        "请在初始机器仍为主库时使用本地移除命令，其他情况请使用平台管理"
    );
    remove_on_database(store, upstream, body, &Network::member(peers)).await
}

async fn remove_protected(
    store: &Store,
    peers: &Arc<Peers>,
    upstream: &Upstream,
    body: &RemoveRequest,
) -> anyhow::Result<()> {
    use super::i18n::text;

    let node = store.get();
    let own_id = node.id.parse::<u64>()?;
    let member_id = body.id.parse::<u64>()?;
    let status = confirmed(peers).await?;
    let record = &status.record;
    ensure!(
        record.maintenance.is_none(),
        "{}",
        text("runner.upgradeBusy")
    );
    ensure!(
        record
            .active_copy()
            .is_some_and(|copy| copy.member_id == own_id)
            && node.operator_token().is_some(),
        "{}",
        text("clusterRemoveOnPrimary")
    );
    ensure!(own_id != member_id, "{}", text("clusterRemovePrimary"));
    ensure!(
        record
            .retiring
            .as_ref()
            .is_none_or(|retiring| retiring.member_id == member_id),
        "{}",
        text("clusterRetirementPending")
    );
    if record.retiring.is_none() {
        #[cfg(target_os = "linux")]
        let _maintenance = super::upgrade::ordinary_action(&store.dir).await?;
        let replacement =
            if status.voters.contains(&member_id) || record.listed.contains_key(&member_id) {
                Some(
                    record
                        .replacement
                        .as_ref()
                        .filter(|copy| {
                            copy.member_id != member_id && !status.voters.contains(&copy.member_id)
                        })
                        .context(text("clusterReplacementNotReady"))?
                        .member_id,
                )
            } else {
                None
            };
        let _: serde_json::Value = upstream.call("/remove/prepare", body).await?;
        submit(
            peers,
            &status,
            Command::Retire {
                epoch: record.epoch,
                member_id,
                replacement,
            },
        )
        .await?;
    }

    let status = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            // Retiring the current Raft leader can interrupt quorum reads during election.
            let status = match confirmed(peers).await {
                Ok(status) => status,
                Err(error) => {
                    tracing::debug!(%error, member_id, "Waiting for a Raft majority during retirement");
                    tokio::time::sleep(EVERY).await;
                    continue;
                }
            };
            let record = &status.record;
            ensure!(
                record
                    .active_copy()
                    .is_some_and(|copy| copy.member_id == own_id),
                "{}",
                text("clusterRemoveOnPrimary")
            );
            let retired = {
                let route = store.route.borrow();
                route.epoch == record.epoch && route.retired.as_deref() == Some(body.id.as_str())
            };
            // A closed route can already report the retirement during a Raft election.
            if retired
                && !record.listed.contains_key(&member_id)
                && !status.voters.contains(&member_id)
                && route::ready(store).is_ok()
            {
                return anyhow::Ok(status);
            }
            if record.leaving.is_none()
                && record.listed.len() == 3
                && let Some(copy) = record.listed.get(&member_id)
                && let Some(replacement) = record
                    .retiring
                    .as_ref()
                    .and_then(|retiring| retiring.replacement)
                && record
                    .replacement
                    .as_ref()
                    .is_some_and(|copy| copy.member_id == replacement)
            {
                submit(
                    peers,
                    &status,
                    Command::BeginLeaving {
                        epoch: record.epoch,
                        copy: copy.clone(),
                    },
                )
                .await?;
            }
            tokio::time::sleep(EVERY).await;
        }
    })
    .await;
    let status = match status {
        Ok(result) => result?,
        Err(_) => {
            if let Ok(status) = confirmed(peers).await
                && let Some(leaving) = &status.record.leaving
                && leaving.copy.member_id == member_id
                && status
                    .record
                    .active_copy()
                    .is_some_and(|copy| copy.member_id == own_id)
            {
                submit(
                    peers,
                    &status,
                    Command::CancelLeaving {
                        epoch: status.record.epoch,
                        attempt: leaving.attempt,
                    },
                )
                .await?;
            }
            anyhow::bail!("{}", text("clusterRetirementPending"));
        }
    };
    let _: serde_json::Value = upstream.call("/remove", body).await?;
    submit(
        peers,
        &status,
        Command::FinishRetirement {
            epoch: status.record.epoch,
            member_id,
        },
    )
    .await
}

async fn remove_on_database(
    store: &Store,
    upstream: &Upstream,
    body: RemoveRequest,
    network: &Network,
) -> anyhow::Result<()> {
    let guardian = store.raft_membership.lock().await;
    #[cfg(target_os = "linux")]
    let _maintenance = super::upgrade::ordinary_action(&store.dir).await?;
    let node = store.get();
    ensure!(
        !node.protection_intent && !store.record().protected,
        "{}",
        super::i18n::text("clusterRetirementPending")
    );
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
