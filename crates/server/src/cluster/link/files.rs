//! One authenticated Direct connection per file operation.

use super::{Hello, Link, Peer, Purpose, State, Stream, lock, member, stopped, transport};
use crate::{
    artifact_store::cluster::{Body, ClusterStore, PeerFiles, fault},
    entities::file_copies,
};
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use futures::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use std::{
    ops::Range,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

const IDLE: Duration = Duration::from_secs(15);
/// A download goes at the pace of its reader, who may pause.
const PAUSE: Duration = Duration::from_secs(300);
/// How long an operation waits for its turn. The accepting side answers
/// before the dialling side gives up on it.
const TURN: Duration = Duration::from_secs(30);
const ACCEPT_TURN: Duration = Duration::from_secs(10);
const CHUNK: usize = 64 * 1024;

pub(super) struct Files {
    store: Mutex<Weak<ClusterStore>>,
    dialled: Turns,
    accepted: Turns,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            store: Mutex::default(),
            dialled: Turns::new(TURN),
            accepted: Turns::new(ACCEPT_TURN),
        }
    }
}

/// How many operations run at once. Each direction counts by itself, or two
/// servers that dial each other could wait for each other; so does repair,
/// which must not hold up the files somebody waits for.
struct Turns {
    transfers: Arc<Semaphore>,
    repairs: Arc<Semaphore>,
    patience: Duration,
}

impl Turns {
    fn new(patience: Duration) -> Self {
        Self {
            transfers: Arc::new(Semaphore::new(64)),
            repairs: Arc::new(Semaphore::new(2)),
            patience,
        }
    }

    async fn take(&self, repair: bool) -> Result<OwnedSemaphorePermit> {
        let turns = if repair {
            &self.repairs
        } else {
            &self.transfers
        };
        Ok(timeout(self.patience, turns.clone().acquire_owned())
            .await
            .context("too many file transfers")??)
    }
}

impl Files {
    fn store(&self) -> Result<Arc<ClusterStore>> {
        lock(&self.store)
            .upgrade()
            .context("cluster file service not ready")
    }
}

#[derive(Debug)]
struct FilePeers(Weak<State>);

impl Link {
    pub(crate) fn file_peers(&self) -> Arc<dyn PeerFiles> {
        Arc::new(FilePeers(Arc::downgrade(&self.state)))
    }

    pub(crate) fn serve_files(&self, store: &Arc<ClusterStore>) {
        *lock(&self.state.files.store) = Arc::downgrade(store);
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    object: String,
    attempt: String,
    volume: String,
    range: Option<Range<u64>>,
}

struct Transfer {
    io: Stream,
    _turn: OwnedSemaphorePermit,
    /// How long the other side may leave written bytes unread.
    pause: Duration,
    lost: tokio::sync::watch::Receiver<bool>,
    removed: tokio::sync::watch::Receiver<bool>,
}

impl Transfer {
    async fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        tokio::select! {
            _ = stopped(self.lost.clone()) => anyhow::bail!("local file service stopped"),
            _ = stopped(self.removed.clone()) => anyhow::bail!("file peer removed"),
            result = timeout(IDLE, self.io.read(buffer)) => Ok(result.context("file read idle")??),
        }
    }

    async fn write(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let count = tokio::select! {
                _ = stopped(self.lost.clone()) => anyhow::bail!("local file service stopped"),
                _ = stopped(self.removed.clone()) => anyhow::bail!("file peer removed"),
                result = timeout(self.pause, self.io.write(bytes)) => result.context("file write idle")??,
            };
            ensure!(count > 0, "file peer disconnected");
            bytes = &bytes[count..];
        }
        Ok(())
    }

    async fn recv<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        timeout(IDLE, transport::read_json(&mut self.io)).await?
    }

    async fn send(&mut self, value: &impl Serialize) -> Result<()> {
        timeout(IDLE, transport::write_json(&mut self.io, value)).await?
    }

    fn body(self, length: u64) -> Body {
        stream::try_unfold((self, length), |(mut transfer, left)| async move {
            if left == 0 {
                return Ok(None);
            }
            let mut buffer = vec![0; left.min(CHUNK as u64) as usize];
            let count = transfer.read(&mut buffer).await.map_err(fault)?;
            if count == 0 {
                return Err(fault("file stream ended before catalogue length"));
            }
            buffer.truncate(count);
            Ok(Some((Bytes::from(buffer), (transfer, left - count as u64))))
        })
        .boxed()
    }
}

impl FilePeers {
    async fn dial(
        &self,
        target: i64,
        write: bool,
        repair: bool,
    ) -> Result<(Transfer, String, String)> {
        let state = self.0.upgrade().context("file link stopped")?;
        state.check()?;
        let store = state.files.store()?;
        let target = target.to_string();
        let peer = state.peer(&target)?;
        let turn = state.files.dialled.take(repair).await?;
        let (boot, mut io) = state.connector()?.dial(&target).await?;
        let hello = Hello::new(
            &state.identity,
            Some(boot.clone()),
            Purpose::File {
                write,
                repair,
                volume: store.file_volume().to_owned(),
            },
        );
        transport::hello(
            &mut io,
            Some(&hello),
            &state.identity,
            &target,
            Some(&boot),
            &state.timing,
        )
        .await?;
        store.verify_file_peer(&boot).await?;
        let mut transfer = Transfer {
            io,
            _turn: turn,
            pause: IDLE,
            lost: state.identity.lost.clone(),
            removed: peer.removed.subscribe(),
        };
        let volume: String = transfer.recv().await?;
        store.verify_peer_volume(&boot, &volume).await?;
        Ok((transfer, boot, volume))
    }

    async fn push(&self, object: &str, target: i64, repair: bool) -> Result<()> {
        let state = self.0.upgrade().context("file link stopped")?;
        let store = state.files.store()?;
        let (mut transfer, boot, volume) = self.dial(target, true, repair).await?;
        let (copy, mut body) = store
            .prepare_replica(object, target, &boot, &volume, repair)
            .await?;
        transfer
            .send(&Request {
                object: copy.object_id,
                attempt: copy.attempt_id,
                volume,
                range: None,
            })
            .await?;
        ensure!(
            transfer.recv::<bool>().await?,
            "file receiver rejected attempt"
        );
        while let Some(bytes) = timeout(IDLE, body.next())
            .await
            .context("file source idle")?
        {
            transfer.write(&bytes?).await?;
        }
        timeout(IDLE, transfer.io.shutdown()).await??;
        ensure!(
            transfer.recv::<bool>().await?,
            "file receiver did not confirm durability"
        );
        Ok(())
    }

    async fn pull(
        &self,
        copy: &file_copies::Model,
        range: Range<u64>,
        repair: bool,
    ) -> object_store::Result<Body> {
        let result = async {
            ensure!(range.start <= range.end, "invalid file range");
            let (mut transfer, _, volume) = self.dial(copy.node_id, false, repair).await?;
            ensure!(volume == copy.volume_id, "file peer has a different volume");
            let length = range.end - range.start;
            transfer
                .send(&Request {
                    object: copy.object_id.clone(),
                    attempt: copy.attempt_id.clone(),
                    volume,
                    range: Some(range),
                })
                .await?;
            ensure!(transfer.recv::<bool>().await?, "file peer rejected range");
            Ok::<_, anyhow::Error>(transfer.body(length))
        };
        result.await.map_err(|error| fault(error.to_string()))
    }
}

#[async_trait::async_trait]
impl PeerFiles for FilePeers {
    async fn replicate(&self, object: &str, target: i64, repair: bool) -> object_store::Result<()> {
        self.push(object, target, repair)
            .await
            .map_err(|error| fault(error.to_string()))
    }

    async fn read(
        &self,
        copy: &file_copies::Model,
        range: Range<u64>,
    ) -> object_store::Result<Body> {
        self.pull(copy, range, false).await
    }

    async fn read_repair(
        &self,
        copy: &file_copies::Model,
        range: Range<u64>,
    ) -> object_store::Result<Body> {
        self.pull(copy, range, true).await
    }

    fn connected(&self, target: i64) -> bool {
        self.0
            .upgrade()
            .and_then(|state| state.peer(&target.to_string()).ok())
            .is_some_and(|peer| peer.pipe().is_some())
    }
}

pub(super) async fn accept(
    state: &State,
    peer: &Peer,
    io: Stream,
    boot: &str,
    write: bool,
    repair: bool,
    source_volume: &str,
) -> Result<()> {
    ensure!(
        member(boot) == Some(peer.member.as_str()),
        "wrong file member"
    );
    let mut transfer = Transfer {
        io,
        _turn: state.files.accepted.take(repair).await?,
        pause: if write || repair { IDLE } else { PAUSE },
        lost: state.identity.lost.clone(),
        removed: peer.removed.subscribe(),
    };
    let store = state.files.store()?;
    store.verify_file_peer(boot).await?;
    store.verify_peer_volume(boot, source_volume).await?;
    store.check_file_volume().await?;
    transfer.send(&store.file_volume()).await?;
    let request: Request = transfer.recv().await?;
    ensure!(request.volume == store.file_volume(), "wrong file volume");
    if write {
        ensure!(request.range.is_none(), "file write cannot be a range");
        let (copy, size, digest) = store
            .receive_attempt(&request.object, &request.attempt, boot, source_volume)
            .await?;
        transfer.send(&true).await?;
        // Borrow the stream so it remains available for the durability acknowledgement.
        let (send, body) = tokio::io::duplex(CHUNK);
        let mut send = send;
        let receive = async {
            let mut left = size;
            let mut buffer = vec![0; CHUNK];
            while left != 0 {
                let limit = left.min(CHUNK as u64) as usize;
                let count = transfer.read(&mut buffer[..limit]).await?;
                ensure!(count != 0, "file stream ended before catalogue length");
                let mut bytes = &buffer[..count];
                while !bytes.is_empty() {
                    let written = timeout(IDLE, send.write(bytes)).await??;
                    ensure!(written != 0, "local file receiver stopped");
                    bytes = &bytes[written..];
                }
                left -= count as u64;
            }
            ensure!(
                transfer.read(&mut [0]).await? == 0,
                "file stream exceeds catalogue length"
            );
            drop(send);
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(receive, async {
            store
                .install_replica(
                    &copy,
                    size,
                    &digest,
                    crate::artifact_store::cluster::file_body(body),
                )
                .await?;
            Ok(())
        })?;
        transfer.send(&true).await?;
    } else {
        let range = request.range.context("file read requires a range")?;
        let mut body = store
            .serve_file(&request.object, &request.attempt, range)
            .await?;
        transfer.send(&true).await?;
        while let Some(bytes) = timeout(IDLE, body.next())
            .await
            .context("file disk read idle")?
        {
            transfer.write(&bytes?).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn operations_wait_for_their_turn_and_repair_does_not_take_it() {
        let turns = Arc::new(Turns::new(TURN));
        let repairs = [turns.take(true).await, turns.take(true).await];
        let mut held = Vec::new();
        for _ in 0..64 {
            held.push(turns.take(false).await.unwrap());
        }
        let waiting = tokio::spawn({
            let turns = turns.clone();
            async move { turns.take(false).await.map(drop) }
        });
        tokio::time::sleep(TURN / 2).await;
        assert!(!waiting.is_finished());
        held.pop();
        waiting.await.unwrap().unwrap();
        assert!(turns.take(true).await.is_err());
        drop(repairs);
        drop(turns.take(true).await.unwrap());
    }
}
