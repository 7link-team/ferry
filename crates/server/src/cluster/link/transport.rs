use super::{Identity, Timing, member};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

const ID_BYTES: usize = 64;
const HELLO_BYTES: usize = 4096;
const PROTOCOL: u32 = 1;
const MAX_SKEW_MS: u64 = 5000;

pub(crate) trait LinkIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> LinkIo for T {}
pub(crate) type Stream = Box<dyn LinkIo>;

#[async_trait::async_trait]
pub(crate) trait Connector: Send + Sync {
    async fn dial(&self, member: &str) -> Result<(String, Stream)>;
    async fn accept(&self) -> Result<(String, Stream)>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Purpose {
    Control,
    File {
        write: bool,
        repair: bool,
        volume: String,
    },
    Session {
        id: String,
        host: String,
        fence: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Hello {
    pub protocol: u32,
    pub node: String,
    pub target: Option<String>,
    pub purpose: Purpose,
    pub time_ms: i64,
}

impl Hello {
    pub fn new(identity: &Identity, target: Option<String>, purpose: Purpose) -> Self {
        Self {
            protocol: PROTOCOL,
            node: identity.id.clone(),
            target,
            purpose,
            time_ms: (identity.clock)(),
        }
    }

    pub fn validate(&self, identity: &Identity, remote: &str, boot: Option<&str>) -> Result<i64> {
        ensure!(
            self.protocol == PROTOCOL,
            "unsupported link protocol {}",
            self.protocol
        );
        ensure!(
            member(&self.node) == Some(remote),
            "hello member does not match the calling member"
        );
        ensure!(
            boot.is_none_or(|id| id == self.node),
            "hello boot does not match the dialled boot"
        );
        ensure!(
            self.target.as_ref().is_none_or(|id| id == &identity.id),
            "hello target is not this boot"
        );
        skew(self.time_ms, (identity.clock)())
    }
}

#[derive(Debug)]
pub(super) struct ClockSkew(pub i64);

impl std::fmt::Display for ClockSkew {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "clock difference {} ms exceeds {MAX_SKEW_MS} ms",
            self.0
        )
    }
}

impl std::error::Error for ClockSkew {}

pub(super) fn skew(remote: i64, local: i64) -> Result<i64> {
    let difference = remote.saturating_sub(local);
    if difference.unsigned_abs() > MAX_SKEW_MS {
        return Err(ClockSkew(difference).into());
    }
    Ok(difference)
}

pub(super) async fn hello(
    stream: &mut Stream,
    ours: Option<&Hello>,
    identity: &Identity,
    remote: &str,
    boot: Option<&str>,
    timing: &Timing,
) -> Result<(Hello, i64)> {
    timeout(timing.hello, async {
        let (mut read, mut write) = tokio::io::split(stream);
        let received: Hello = if let Some(ours) = ours {
            let (_, received) =
                tokio::try_join!(write_json(&mut write, ours), read_json(&mut read),)?;
            received
        } else {
            let received: Hello = read_json(&mut read).await?;
            let ours = Hello::new(
                identity,
                Some(received.node.clone()),
                received.purpose.clone(),
            );
            write_json(&mut write, &ours).await?;
            received
        };
        let checked = received
            .validate(identity, remote, boot)
            .and_then(|difference| {
                if let Some(ours) = ours {
                    ensure!(
                        received.purpose == ours.purpose,
                        "hello purpose does not match"
                    );
                }
                if received.purpose == Purpose::Control {
                    let local = member(&identity.id).context("invalid local node id")?;
                    let direction = if ours.is_some() {
                        local < remote
                    } else {
                        remote < local
                    };
                    ensure!(direction, "wrong control dial direction");
                }
                Ok(difference)
            });
        let reason = checked.as_ref().err().map(ToString::to_string);
        let verdict = tokio::try_join!(
            write_json(&mut write, &reason),
            read_json::<Option<String>>(&mut read),
        );
        let difference = checked?;
        if let Some(reason) = verdict?.1 {
            bail!("peer refused hello: {reason}");
        }
        Ok((received, difference))
    })
    .await
    .context("hello timed out")?
}

pub(super) async fn read_json<T: DeserializeOwned>(
    read: &mut (impl AsyncRead + Unpin),
) -> Result<T> {
    Ok(serde_json::from_str(
        &read_line(read, HELLO_BYTES - 1).await?,
    )?)
}

pub(super) async fn write_json(
    write: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> Result<()> {
    let line = serde_json::to_string(value)?;
    ensure!(line.len() < HELLO_BYTES, "hello line exceeds 4 KiB");
    write_line(write, &line).await
}

async fn read_line(read: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<String> {
    let first = read.read_u8().await.context("unterminated link line")?;
    read_line_from(read, limit, first).await
}

async fn read_line_from(
    read: &mut (impl AsyncRead + Unpin),
    limit: usize,
    first: u8,
) -> Result<String> {
    let mut bytes = Vec::new();
    let mut next = first;
    // The next byte belongs to the relayed stream.
    loop {
        match next {
            b'\n' => return Ok(String::from_utf8(bytes)?),
            b'\r' => bail!("invalid link line"),
            byte if bytes.len() < limit => bytes.push(byte),
            _ => bail!("link line exceeds {limit} bytes"),
        }
        next = read.read_u8().await.context("unterminated link line")?;
    }
}

async fn write_line(write: &mut (impl AsyncWrite + Unpin), line: &str) -> Result<()> {
    write.write_all(line.as_bytes()).await?;
    write.write_all(b"\n").await?;
    write.flush().await?;
    Ok(())
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(super) async fn dial_line(stream: &mut impl LinkIo, target: &str) -> Result<String> {
    ensure!(valid_id(target), "invalid dial member");
    write_line(stream, target).await?;
    let line = read_line(stream, 518).await?;
    if let Some(reason) = line
        .strip_prefix("error ")
        .filter(|reason| !reason.is_empty())
    {
        bail!("{reason}");
    }
    let boot = line.strip_prefix("ok ").context("invalid dial response")?;
    ensure!(valid_id(boot), "invalid dial boot");
    Ok(boot.into())
}

pub(super) async fn calling_member(stream: &mut impl LinkIo) -> Result<String> {
    let first = stream.read_u8().await.context("idle link closed")?;
    let caller = timeout(
        Duration::from_secs(2),
        read_line_from(stream, ID_BYTES, first),
    )
    .await
    .context("calling member line timed out")??;
    ensure!(valid_id(&caller), "invalid calling member");
    Ok(caller)
}

pub(super) async fn answer_line(stream: &mut impl LinkIo, boot: &str) -> Result<()> {
    ensure!(valid_id(boot), "invalid local boot");
    write_line(stream, boot).await
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };
    use tokio::{
        net::UnixStream,
        sync::{Mutex, mpsc},
        task::JoinSet,
        time::sleep,
    };

    pub(crate) struct UnixConnector {
        directory: PathBuf,
        incoming: Mutex<mpsc::Receiver<(String, Stream)>>,
        pool: tokio::task::JoinHandle<()>,
    }

    impl UnixConnector {
        pub(crate) fn new(directory: &Path, boot: &str) -> Result<Self> {
            ensure!(valid_id(boot), "invalid local boot");
            let (send, receive) = mpsc::channel(256);
            let path = Arc::new(directory.join("link.sock"));
            let boot: Arc<str> = boot.into();
            let pool = tokio::spawn(async move {
                let mut slots = JoinSet::new();
                for _ in 0..16 {
                    slots.spawn(idle_slot(path.clone(), boot.clone(), send.clone()));
                }
                while slots.join_next().await.is_some() {}
            });
            Ok(Self {
                directory: directory.into(),
                incoming: Mutex::new(receive),
                pool,
            })
        }
    }

    impl Drop for UnixConnector {
        fn drop(&mut self) {
            self.pool.abort();
        }
    }

    #[async_trait::async_trait]
    impl Connector for UnixConnector {
        async fn dial(&self, member: &str) -> Result<(String, Stream)> {
            timeout(Duration::from_secs(13), async {
                let mut socket = UnixStream::connect(self.directory.join("peers.sock")).await?;
                let boot = dial_line(&mut socket, member).await?;
                Ok((boot, Box::new(socket) as Stream))
            })
            .await
            .context("node dial timed out")?
        }

        async fn accept(&self) -> Result<(String, Stream)> {
            self.incoming
                .lock()
                .await
                .recv()
                .await
                .context("node listeners stopped")
        }
    }

    async fn idle_slot(path: Arc<PathBuf>, boot: Arc<str>, send: mpsc::Sender<(String, Stream)>) {
        let mut delay = Duration::from_millis(200);
        loop {
            let result = async {
                let mut stream = UnixStream::connect(path.as_path()).await?;
                let caller = calling_member(&mut stream).await?;
                timeout(Duration::from_secs(2), answer_line(&mut stream, &boot)).await??;
                Ok::<_, anyhow::Error>((caller, Box::new(stream) as Stream))
            }
            .await;
            match result {
                Ok(call) => {
                    delay = Duration::from_millis(200);
                    if let Err(mpsc::error::TrySendError::Closed(_)) = send.try_send(call) {
                        return;
                    }
                }
                Err(_) => {
                    sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
            }
        }
    }
}

#[cfg(unix)]
pub(crate) use unix::UnixConnector;
