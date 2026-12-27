use super::{Config, Raft, store::Applied};
use crate::cluster::{
    channel::{self, Peers, Purpose},
    node::Store,
};
use anyhow::{Context, ensure};
use openraft::{
    OptionalSend,
    alias::{LogIdOf, SnapshotMetaOf, VoteOf},
    async_runtime::watch::WatchReceiver,
    errors::{RPCError, ReplicationClosed, StreamingError, Unreachable},
    network::{RPCOption, RaftNetworkFactory, RaftNetworkV2},
    raft::{
        AppendEntriesRequest, AppendResult, SnapshotResponse, StreamAppendError,
        TransferLeaderRequest, TransferLeaderResponse, VoteRequest, VoteResponse,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    io,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const VERSION: u8 = 1;
const LIMIT: usize = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Request {
    Append(AppendEntriesRequest<Config>),
    PreVote(VoteRequest<Config>),
    Vote(VoteRequest<Config>),
    Snapshot(VoteOf<Config>, SnapshotMetaOf<Config>, Applied),
    Transfer(TransferLeaderRequest<Config>),
    Reachable,
    Describe,
    Routing,
    PlanSwitch { epoch: u64, target: u64 },
    Decide(super::Command),
    RetireVoter(u64),
    ReplaceVoter(u64),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reply {
    Append(Result<Option<LogIdOf<Config>>, StreamAppendError<Config>>),
    Vote(VoteResponse<Config>),
    Snapshot(SnapshotResponse<Config>),
    Transfer(TransferLeaderResponse<Config>),
    Reachable(bool),
    Description(super::Status),
    Routing(super::route::Route),
    Decision(Option<String>),
    Retired,
    ReplacementAdvanced,
}

impl Request {
    fn deadline(&self) -> Duration {
        match self {
            Self::PlanSwitch { .. } => Duration::from_secs(18),
            _ => DEADLINE,
        }
    }

    fn vote(&self) -> Option<&VoteOf<Config>> {
        match self {
            Self::Append(rpc) => Some(&rpc.vote),
            Self::PreVote(rpc) | Self::Vote(rpc) => Some(&rpc.vote),
            Self::Snapshot(vote, ..) => Some(vote),
            Self::Transfer(rpc) => Some(rpc.from_leader()),
            Self::Reachable
            | Self::Describe
            | Self::Routing
            | Self::Decide(_)
            | Self::PlanSwitch { .. }
            | Self::RetireVoter(_)
            | Self::ReplaceVoter(_) => None,
        }
    }

    fn sender(&self, authenticated: &str) -> anyhow::Result<Option<u64>> {
        let Some(vote) = self.vote() else {
            return Ok(None);
        };
        let sender = authenticated.parse::<u64>()?;
        ensure!(
            vote.leader_id().node_id == sender,
            "Raft 投票身份与证书不匹配"
        );
        Ok(Some(sender))
    }
}

async fn read<T: serde::de::DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<T> {
    ensure!(stream.read_u8().await? == VERSION, "Raft 通道版本不匹配");
    let len = stream.read_u32().await? as usize;
    ensure!(len <= LIMIT, "Raft 消息超出大小限制");
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= LIMIT, "Raft 消息超出大小限制");
    stream.write_u8(VERSION).await?;
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

pub(in crate::cluster) async fn answer(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    store: &Arc<Store>,
    member: &str,
) -> anyhow::Result<()> {
    let request: Request = tokio::time::timeout(DEADLINE, read(&mut stream))
        .await
        .context("Raft 请求超时")??;
    tokio::time::timeout(request.deadline(), async {
        let node = store.get();
        ensure!(!node.removed, "本机已被移出集群");
        ensure!(
            node.members.active.iter().any(|m| m.id == member),
            "成员已被移除"
        );
        if matches!(request, Request::Routing) {
            let route = store.route.borrow().clone();
            return write(&mut stream, &Reply::Routing(route)).await;
        }
        #[cfg(target_os = "linux")]
        if let Request::PlanSwitch { epoch, target } = request {
            super::route::ready(store)?;
            ensure!(store.is_primary(false), "Database primary changed");
            let error = super::postgres::plan_switch(store, epoch, target)
                .await
                .err()
                .map(|e| e.to_string());
            return write(&mut stream, &Reply::Decision(error)).await;
        }
        let consensus = store.consensus().context("本机未参加 Raft 共识组")?;
        if let Request::Decide(command) = request {
            use super::Command;
            let id = member.parse()?;
            let _membership = if matches!(&command, Command::Protect { .. }) {
                Some(store.raft_membership.lock().await)
            } else {
                None
            };
            let status = consensus.describe().await?;
            let record = &status.record;
            let source = record.replication_source().map(|copy| copy.member_id);
            let allowed = match &command {
                Command::Switch { .. } => true,
                Command::Report { report, .. } => report.progress.copy.member_id == id,
                Command::Protect { barriers, .. } => {
                    source == Some(id)
                        && status.voters.len() == 3
                        && status.voters.contains(&id)
                        && barriers
                            .iter()
                            .all(|barrier| status.voters.contains(&barrier.standby.copy.member_id))
                }
                Command::Activate { .. }
                | Command::List { .. }
                | Command::ConfirmWaitSet { .. }
                | Command::FinishLeaving { .. }
                | Command::StageReplacement { .. }
                | Command::Retire { .. }
                | Command::BeginLeaving { .. }
                | Command::CancelLeaving { .. }
                | Command::FinishRetirement { .. } => source == Some(id),
                Command::Disable { .. } => {
                    matches!(record.phase, super::state::Phase::Selected(_)) && source == Some(id)
                }
                _ => false,
            };
            ensure!(allowed, "Raft decision refused for this member");
            consensus.verify_protection_voters(&command)?;
            let error = consensus.submit(command).await.err().map(|e| e.to_string());
            return write(&mut stream, &Reply::Decision(error)).await;
        }
        if matches!(request, Request::Describe) {
            return write(
                &mut stream,
                &Reply::Description(consensus.describe().await?),
            )
            .await;
        }
        if let Request::RetireVoter(id) = request {
            let database = super::database_id(&node.members);
            ensure!(
                database.is_some() && database == member.parse().ok() && database != Some(id),
                "只有数据库主机可协调 Raft 投票成员移除"
            );
            let _guard = store.raft_membership.lock().await;
            #[cfg(target_os = "linux")]
            let _maintenance = crate::cluster::upgrade::ordinary(&store.dir)?;
            super::change_membership(
                &consensus.raft,
                &consensus.disk.applied()?,
                &node.members,
                &Default::default(),
                Some(id),
            )
            .await?;
            return write(&mut stream, &Reply::Retired).await;
        }
        if let Request::ReplaceVoter(id) = request {
            let database = super::database_id(&node.members);
            ensure!(
                database.is_some() && database == member.parse().ok(),
                "{}",
                crate::cluster::i18n::text("clusterReplacementInvalid")
            );
            super::advance_replacement(store, &consensus, id).await?;
            return write(&mut stream, &Reply::ReplacementAdvanced).await;
        }
        if let Some(sender) = request.sender(member)? {
            let metrics = consensus.raft.metrics();
            let admitted = metrics
                .borrow_watched()
                .membership_config
                .membership()
                .voter_ids()
                .any(|id| id == sender);
            let known_voter = if store.record().protected {
                store.route.borrow().voters.contains(member)
            } else {
                super::assigned(&node.members).contains(&sender)
            };
            ensure!(admitted || known_voter, "对方未参加 Raft 共识组");
        }
        write(&mut stream, &dispatch(&consensus.raft, request).await?).await
    })
    .await
    .context("Raft 请求超时")?
}

pub(super) async fn dispatch(raft: &Raft, request: Request) -> anyhow::Result<Reply> {
    Ok(match request {
        Request::Append(rpc) => Reply::Append(raft.append_entries(rpc).await?.map_err(Into::into)),
        Request::PreVote(rpc) => Reply::Vote(raft.pre_vote(rpc).await?),
        Request::Vote(rpc) => Reply::Vote(raft.vote(rpc).await?),
        Request::Snapshot(vote, meta, snapshot) => Reply::Snapshot(
            raft.install_full_snapshot(vote, openraft::storage::Snapshot { meta, snapshot })
                .await?,
        ),
        Request::Transfer(rpc) => Reply::Transfer(raft.handle_transfer_leader(rpc).await?),
        Request::Reachable => Reply::Reachable(super::has_quorum(raft).await),
        Request::Describe
        | Request::Routing
        | Request::PlanSwitch { .. }
        | Request::Decide(_)
        | Request::RetireVoter(_)
        | Request::ReplaceVoter(_) => {
            anyhow::bail!("请求需要本机的集群状态")
        }
    })
}

#[derive(Clone)]
pub(super) enum Network {
    Member(Weak<Peers>),
    #[cfg(test)]
    Memory(super::tests::Links),
}

pub(super) struct Client {
    target: u64,
    network: Network,
}

impl RaftNetworkFactory<Config> for Network {
    type Network = Client;

    async fn new_client(&mut self, target: u64, _: &openraft::BasicNode) -> Client {
        Client {
            target,
            network: self.clone(),
        }
    }
}

impl Network {
    pub(super) fn member(peers: &Arc<Peers>) -> Self {
        Self::Member(Arc::downgrade(peers))
    }

    pub(super) async fn send(
        &self,
        target: u64,
        request: Request,
    ) -> Result<Reply, Unreachable<Config>> {
        let deadline = request.deadline();
        let exchange = async {
            match self {
                Self::Member(peers) => {
                    let peers = peers.upgrade().context("本机的集群通道已关闭")?;
                    ensure!(
                        !peers.removed() && !peers.store().get().removed,
                        "本机已被移出集群"
                    );
                    let id = target.to_string();
                    let mut members = peers.store().members();
                    let member = members
                        .borrow_and_update()
                        .active
                        .iter()
                        .find(|m| m.id == id)
                        .cloned()
                        .context("Raft 成员已被移除")?;
                    let mut stream = peers.dial_member(&member, Purpose::Consensus).await?;
                    let shown = stream
                        .get_ref()
                        .1
                        .peer_certificates()
                        .and_then(|certs| certs.first())
                        .context("Raft 成员未出示证书")?
                        .clone()
                        .into_owned();
                    tokio::select! {
                        biased;
                        () = channel::removed(&mut members, &id, Some(&shown)) => anyhow::bail!("Raft 成员已被移除"),
                        result = async {
                            write(&mut stream, &request).await?;
                            read(&mut stream).await
                        } => result,
                    }
                }
                #[cfg(test)]
                Self::Memory(links) => links.send(target, request).await,
            }
        };
        tokio::time::timeout(deadline, exchange)
            .await
            .context("Raft 请求超时")
            .and_then(|r| r)
            .map_err(|error| Unreachable::new(&io::Error::other(error)))
    }
}

fn wrong_reply() -> Unreachable<Config> {
    Unreachable::new(&io::Error::other("Raft 响应类型不匹配"))
}

impl RaftNetworkV2<Config> for Client {
    type SnapshotData = Applied;

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<Config>,
        _: RPCOption,
    ) -> Result<AppendResult<Config>, RPCError<Config>> {
        match self.network.send(self.target, Request::Append(rpc)).await? {
            Reply::Append(result) => Ok(result.map_err(Into::into)),
            _ => Err(wrong_reply().into()),
        }
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<Config>,
        _: RPCOption,
    ) -> Result<VoteResponse<Config>, RPCError<Config>> {
        self.ask_vote(Request::Vote(rpc)).await
    }

    async fn pre_vote(
        &mut self,
        rpc: VoteRequest<Config>,
        _: RPCOption,
    ) -> Result<VoteResponse<Config>, RPCError<Config>> {
        self.ask_vote(Request::PreVote(rpc)).await
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<Config>,
        snapshot: super::store::Snapshot,
        cancel: impl Future<Output = ReplicationClosed> + OptionalSend + 'static,
        _: RPCOption,
    ) -> Result<SnapshotResponse<Config>, StreamingError<Config>> {
        tokio::select! {
            error = cancel => Err(error.into()),
            reply = self.network.send(self.target, Request::Snapshot(vote, snapshot.meta, snapshot.snapshot)) => match reply? {
                Reply::Snapshot(result) => Ok(result),
                _ => Err(wrong_reply().into()),
            }
        }
    }

    async fn transfer_leader(
        &mut self,
        rpc: TransferLeaderRequest<Config>,
        _: RPCOption,
    ) -> Result<TransferLeaderResponse<Config>, RPCError<Config>> {
        match self
            .network
            .send(self.target, Request::Transfer(rpc))
            .await?
        {
            Reply::Transfer(result) => Ok(result),
            _ => Err(wrong_reply().into()),
        }
    }
}

impl Client {
    async fn ask_vote(&self, request: Request) -> Result<VoteResponse<Config>, RPCError<Config>> {
        match self.network.send(self.target, request).await? {
            Reply::Vote(result) => Ok(result),
            _ => Err(wrong_reply().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_raft_id_must_match_the_authenticated_host() {
        let vote = VoteOf::<Config>::new(1, 2);
        let request = Request::Vote(VoteRequest::new(vote, None));
        assert_eq!(request.sender("2").unwrap(), Some(2));
        assert!(request.sender("3").is_err());
    }

    #[tokio::test]
    async fn frames_round_trip_and_reject_excessive_length_before_reading_body() {
        let (mut sender, mut receiver) = tokio::io::duplex(64);
        write(&mut sender, &Request::Reachable).await.unwrap();
        assert!(matches!(
            read(&mut receiver).await.unwrap(),
            Request::Reachable
        ));
        sender.write_u8(VERSION).await.unwrap();
        sender.write_u32(LIMIT as u32 + 1).await.unwrap();
        assert!(read::<Request>(&mut receiver).await.is_err());
        sender.write_u8(VERSION + 1).await.unwrap();
        assert!(read::<Request>(&mut receiver).await.is_err());
    }
}
