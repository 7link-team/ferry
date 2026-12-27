use super::{Config, state::Record};
use crate::cluster::journal;
use anyhow::{Context, bail, ensure};
use futures_util::{Stream, StreamExt};
use openraft::{
    EntryPayload, OptionalSend, RaftLogReader, RaftSnapshotBuilder,
    alias::{EntryOf, LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf, VoteOf},
    storage::{EntryResponder, IOFlushed, LogState, RaftLogStorage, RaftStateMachine},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt::Debug,
    fs::{self, OpenOptions},
    io::{self, Write},
    ops::RangeBounds,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

const FILE: &str = "failover.raft";
const ANCHOR: &str = "failover.raft.durable";
const HEADER: usize = 4 + 32;
const MAX_RECORD: usize = 16 * 1024 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Applied {
    last: Option<LogIdOf<Config>>,
    pub(super) membership: StoredMembershipOf<Config>,
    pub(super) record: Record,
}

type Meta = SnapshotMetaOf<Config>;
pub(super) type Snapshot = SnapshotOf<Config, Applied>;

#[derive(Default, Serialize, Deserialize)]
struct Data {
    purged: Option<LogIdOf<Config>>,
    vote: Option<VoteOf<Config>>,
    committed: Option<LogIdOf<Config>>,
    logs: BTreeMap<u64, EntryOf<Config>>,
    applied: Applied,
    snapshot: Option<(Meta, Applied)>,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
struct Identity {
    version: u8,
    cluster: String,
    member: u64,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    number: u64,
    data: Data,
}

#[derive(Serialize, Deserialize)]
struct Anchor {
    identity: Identity,
    number: u64,
}

#[derive(Serialize, Deserialize)]
struct Event {
    number: u64,
    record: WriteRecord,
}

#[derive(Serialize, Deserialize)]
enum WriteRecord {
    Vote(VoteOf<Config>),
    Commit(Option<LogIdOf<Config>>),
    Append(Vec<EntryOf<Config>>),
    Truncate(Option<LogIdOf<Config>>),
    Apply(Applied),
    Snapshot(Meta, Applied, bool),
}

impl WriteRecord {
    fn apply(self, data: &mut Data) {
        match self {
            Self::Vote(vote) => data.vote = Some(vote),
            Self::Commit(log) => data.committed = log,
            Self::Append(entries) => data
                .logs
                .extend(entries.into_iter().map(|e| (e.log_id.index, e))),
            Self::Truncate(keep) => data
                .logs
                .retain(|index, _| keep.as_ref().is_some_and(|id| *index <= id.index)),
            Self::Apply(applied) => data.applied = applied,
            Self::Snapshot(meta, applied, install) => {
                if install {
                    data.applied = applied.clone();
                }
                data.snapshot = Some((meta, applied));
            }
        }
    }
}

struct Disk {
    dir: PathBuf,
    identity: Identity,
    data: Data,
    number: u64,
    failed: bool,
}

#[derive(Clone)]
pub(super) struct Store(Arc<Mutex<Disk>>);

impl Store {
    pub(super) fn open(
        dir: &Path,
        cluster: &str,
        member: u64,
        initialized: bool,
    ) -> anyhow::Result<Self> {
        let path = dir.join(FILE);
        let identity = Identity {
            version: 1,
            cluster: cluster.into(),
            member,
        };
        let anchor = match fs::read(dir.join(ANCHOR)) {
            Ok(bytes) => {
                let mut rest = bytes.as_slice();
                let anchor: Anchor = take(&mut rest)?.context("Raft 持久化位置记录不完整")?;
                ensure!(
                    anchor.identity == identity && rest.is_empty(),
                    "Raft 持久化位置记录不匹配"
                );
                Some(anchor.number)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("无法读取 Raft 持久化位置"),
        };
        let (data, number) = match fs::read(&path) {
            Ok(bytes) => {
                let mut rest = bytes.as_slice();
                let found: Identity = take(&mut rest)?.context("Raft 存储缺少完整的身份记录")?;
                ensure!(found == identity, "Raft 存储的版本、集群或成员编号不匹配");
                let Checkpoint {
                    mut number,
                    mut data,
                } = take(&mut rest)?.context("Raft 存储缺少完整的检查点")?;
                while let Some(event) = take::<Event>(&mut rest)? {
                    ensure!(
                        number.checked_add(1) == Some(event.number),
                        "Raft 存储缺少记录或记录顺序异常"
                    );
                    number = event.number;
                    event.record.apply(&mut data);
                }
                ensure!(
                    anchor.is_some_and(|durable| number >= durable)
                        || (!initialized && anchor.is_none() && number == 0),
                    "Raft 存储缺少已确认落盘的记录"
                );
                if !rest.is_empty() || anchor != Some(number) {
                    let file = OpenOptions::new().write(true).open(&path)?;
                    if !rest.is_empty() {
                        file.set_len((bytes.len() - rest.len()) as u64)?;
                    }
                    file.sync_all()?;
                }
                (data, number)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ensure!(
                    !initialized && anchor.is_none(),
                    "本机的 Raft 存储已丢失，请使用新成员编号重新加入"
                );
                let data = Data::default();
                checkpoint(dir, &identity, 0, &data)?;
                (data, 0)
            }
            Err(error) => bail!("无法读取 Raft 存储：{error}"),
        };
        if anchor != Some(number) {
            save_anchor(dir, &identity, number)?;
        }
        Ok(Self(Arc::new(Mutex::new(Disk {
            dir: dir.into(),
            identity,
            data,
            number,
            failed: false,
        }))))
    }

    fn lock(&self) -> io::Result<MutexGuard<'_, Disk>> {
        let disk = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Raft 存储锁失效"))?;
        if disk.failed {
            return Err(io::Error::other("Raft 存储写入失败，请检查磁盘后重启"));
        }
        Ok(disk)
    }

    pub(super) fn applied(&self) -> io::Result<Applied> {
        Ok(self.lock()?.data.applied.clone())
    }

    async fn write<T: Send + 'static>(
        &self,
        write: impl FnOnce(&mut Disk) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut disk = store.lock()?;
            let result = write(&mut disk);
            disk.failed = result.is_err();
            result
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn append_record(&self, record: WriteRecord) -> io::Result<()> {
        self.write(move |disk| disk.append(record)).await
    }
}

impl Disk {
    fn append(&mut self, record: WriteRecord) -> io::Result<()> {
        let mut bytes = Vec::new();
        let number = self
            .number
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Raft 存储记录编号已用尽"))?;
        let event = Event { number, record };
        frame(&event, &mut bytes)?;
        let mut file = OpenOptions::new().append(true).open(self.dir.join(FILE))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        save_anchor(&self.dir, &self.identity, number)?;
        self.number = number;
        event.record.apply(&mut self.data);
        Ok(())
    }
}

fn frame(value: &impl Serialize, bytes: &mut Vec<u8>) -> io::Result<()> {
    let body = serde_json::to_vec(value)?;
    if body.len() > MAX_RECORD {
        return Err(io::Error::other("Raft 存储记录超出大小限制"));
    }
    let size = (body.len() as u32).to_be_bytes();
    bytes.extend(size);
    bytes.extend(Sha256::digest(size));
    bytes.extend(&body);
    bytes.extend(Sha256::digest(&body));
    Ok(())
}

fn take<T: serde::de::DeserializeOwned>(rest: &mut &[u8]) -> anyhow::Result<Option<T>> {
    if rest.len() < HEADER {
        return Ok(None);
    }
    let size = rest[..4].try_into()?;
    ensure!(
        Sha256::digest(size).as_slice() == &rest[4..HEADER],
        "Raft 存储记录长度校验失败"
    );
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= MAX_RECORD, "Raft 存储记录超出大小限制");
    let end = HEADER + size;
    if rest.len() < end + 32 {
        return Ok(None);
    }
    let body = &rest[HEADER..end];
    ensure!(
        Sha256::digest(body).as_slice() == &rest[end..end + 32],
        "Raft 存储记录校验失败"
    );
    let value = serde_json::from_slice(body).context("Raft 存储记录无法读取")?;
    *rest = &rest[end + 32..];
    Ok(Some(value))
}

fn save_anchor(dir: &Path, identity: &Identity, number: u64) -> io::Result<()> {
    let mut bytes = Vec::new();
    frame(
        &Anchor {
            identity: identity.clone(),
            number,
        },
        &mut bytes,
    )?;
    journal::write(dir, ANCHOR, &bytes).map_err(io::Error::other)
}

fn checkpoint(dir: &Path, identity: &Identity, number: u64, data: &Data) -> io::Result<()> {
    let mut bytes = Vec::new();
    frame(identity, &mut bytes)?;
    #[derive(Serialize)]
    struct Stored<'a> {
        number: u64,
        data: &'a Data,
    }
    frame(&Stored { number, data }, &mut bytes)?;
    journal::write(dir, FILE, &bytes).map_err(io::Error::other)
}

impl RaftLogReader<Config> for Store {
    async fn try_get_log_entries<R: RangeBounds<u64> + Clone + Debug + OptionalSend>(
        &mut self,
        range: R,
    ) -> io::Result<Vec<EntryOf<Config>>> {
        Ok(self
            .lock()?
            .data
            .logs
            .range(range)
            .map(|(_, entry)| entry.clone())
            .collect())
    }

    async fn read_vote(&mut self) -> io::Result<Option<VoteOf<Config>>> {
        Ok(self.lock()?.data.vote.clone())
    }
}

impl RaftLogStorage<Config> for Store {
    type LogReader = Self;

    async fn get_log_state(&mut self) -> io::Result<LogState<Config>> {
        let data = &self.lock()?.data;
        Ok(LogState {
            last_purged_log_id: data.purged.clone(),
            last_log_id: data
                .logs
                .last_key_value()
                .map(|(_, e)| e.log_id.clone())
                .or_else(|| data.purged.clone()),
        })
    }

    async fn get_log_reader(&mut self) -> Self {
        self.clone()
    }

    async fn save_vote(&mut self, vote: &VoteOf<Config>) -> io::Result<()> {
        self.append_record(WriteRecord::Vote(vote.clone())).await
    }

    async fn save_committed(&mut self, id: Option<LogIdOf<Config>>) -> io::Result<()> {
        self.append_record(WriteRecord::Commit(id)).await
    }

    async fn read_committed(&mut self) -> io::Result<Option<LogIdOf<Config>>> {
        Ok(self.lock()?.data.committed.clone())
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<Config>) -> io::Result<()>
    where
        I: IntoIterator<Item = EntryOf<Config>> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        let result = self
            .append_record(WriteRecord::Append(entries.into_iter().collect()))
            .await;
        callback.io_completed(
            result
                .as_ref()
                .map(|_| ())
                .map_err(|error| io::Error::new(error.kind(), error.to_string())),
        );
        result
    }

    async fn truncate_after(&mut self, last: Option<LogIdOf<Config>>) -> io::Result<()> {
        self.append_record(WriteRecord::Truncate(last)).await
    }

    async fn purge(&mut self, id: LogIdOf<Config>) -> io::Result<()> {
        self.write(move |disk| {
            disk.data.logs.retain(|index, _| *index > id.index);
            disk.data.purged = Some(id);
            checkpoint(&disk.dir, &disk.identity, disk.number, &disk.data)
        })
        .await
    }
}

impl RaftStateMachine<Config> for Store {
    type SnapshotData = Applied;
    type SnapshotBuilder = Self;

    async fn applied_state(
        &mut self,
    ) -> io::Result<(Option<LogIdOf<Config>>, StoredMembershipOf<Config>)> {
        let applied = self.applied()?;
        Ok((applied.last, applied.membership))
    }

    async fn apply<S>(&mut self, mut entries: S) -> io::Result<()>
    where
        S: Stream<Item = io::Result<EntryResponder<Config>>> + Unpin + OptionalSend,
    {
        while let Some(entry) = entries.next().await {
            let (entry, responder) = entry?;
            let mut applied = self.applied()?;
            applied.last = Some(entry.log_id);
            let result = match entry.payload {
                EntryPayload::Normal(command) => applied.record.apply(command),
                EntryPayload::Membership(membership) => {
                    applied.membership =
                        StoredMembershipOf::<Config>::new(applied.last.clone(), membership);
                    Ok(())
                }
                EntryPayload::Blank => Ok(()),
            };
            self.append_record(WriteRecord::Apply(applied)).await?;
            if let Some(responder) = responder {
                responder.send(result);
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self {
        self.clone()
    }

    async fn install_snapshot(&mut self, meta: &Meta, snapshot: Applied) -> io::Result<()> {
        if meta.last_log_id != snapshot.last || meta.last_membership != snapshot.membership {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Raft 快照元数据不匹配",
            ));
        }
        self.append_record(WriteRecord::Snapshot(meta.clone(), snapshot, true))
            .await
    }

    async fn get_current_snapshot(&mut self) -> io::Result<Option<Snapshot>> {
        Ok(self
            .lock()?
            .data
            .snapshot
            .clone()
            .map(|(meta, snapshot)| Snapshot { meta, snapshot }))
    }
}

impl RaftSnapshotBuilder<Config> for Store {
    type SnapshotData = Applied;

    async fn build_snapshot(&mut self) -> io::Result<Snapshot> {
        self.write(|disk| {
            let snapshot = disk.data.applied.clone();
            let meta = Meta {
                last_log_id: snapshot.last.clone(),
                last_membership: snapshot.membership.clone(),
            };
            disk.append(WriteRecord::Snapshot(meta.clone(), snapshot.clone(), false))?;
            Ok(Snapshot { meta, snapshot })
        })
        .await
    }
}

#[cfg(test)]
mod tests;
