//! Direct byte streams between the servers, through the nodes' cluster port.
#![cfg_attr(not(any(unix, test)), allow(dead_code))]

use super::channel::{self, Peers, Purpose, Stream};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::members::Members;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream},
    sync::{Notify, Semaphore, oneshot, watch},
    time::{Instant, timeout, timeout_at},
};
use tokio_rustls::rustls::pki_types::CertificateDer;

const ID_BYTES: usize = 64;
const REASON_BYTES: usize = 512;
const ID_TIME: Duration = Duration::from_secs(5);
const DIAL_TIME: Duration = Duration::from_secs(12);
const IDLE_TIME: Duration = Duration::from_secs(5);
const BOOT_TIME: Duration = Duration::from_secs(2);
const REPLY_TIME: Duration = Duration::from_secs(2);
const MAX_IDLE: usize = 64;
const MAX_LINKS: usize = 1024;

trait Socket: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Socket for T {}
type IdleSocket = Box<dyn Socket>;
type Handoff = oneshot::Sender<IdleSocket>;
type Waiting = (Arc<()>, oneshot::Sender<Handoff>);

#[derive(Default)]
struct Idle {
    queue: Mutex<VecDeque<Waiting>>,
    arrived: Notify,
}

impl Idle {
    fn queue(&self) -> std::sync::MutexGuard<'_, VecDeque<Waiting>> {
        self.queue.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn add(self: &Arc<Self>, mut socket: IdleSocket) {
        let mut queue = self.queue();
        if queue.len() >= MAX_IDLE {
            return;
        }
        let (assign, assigned) = oneshot::channel::<Handoff>();
        let ticket = Arc::new(());
        queue.push_back((ticket.clone(), assign));
        drop(queue);
        self.arrived.notify_waiters();

        let idle = self.clone();
        tokio::spawn(async move {
            let mut byte = [0];
            tokio::select! {
                biased;
                // Check the socket first even when a call and EOF arrive together.
                _ = socket.read(&mut byte) => {
                    idle.queue().retain(|(entry, _)| !Arc::ptr_eq(entry, &ticket));
                }
                assignment = assigned => {
                    if let Ok(send) = assignment {
                        let _ = send.send(socket);
                    }
                }
            }
        });
    }

    async fn take(&self) -> IdleSocket {
        loop {
            let arrived = self.arrived.notified();
            let first = self.queue().pop_front();
            if let Some((_, assign)) = first {
                let (send, handed) = oneshot::channel();
                if assign.send(send).is_ok()
                    && let Ok(socket) = handed.await
                {
                    return socket;
                }
                continue;
            }
            arrived.await;
        }
    }
}

pub(super) struct Links {
    idle: Arc<Idle>,
    incoming: Semaphore,
    outgoing: Arc<Semaphore>,
    idle_time: Duration,
    boot_time: Duration,
}

impl Default for Links {
    fn default() -> Self {
        Self {
            idle: Arc::default(),
            incoming: Semaphore::new(MAX_LINKS),
            outgoing: Arc::new(Semaphore::new(MAX_LINKS)),
            idle_time: IDLE_TIME,
            boot_time: BOOT_TIME,
        }
    }
}

impl Links {
    pub(super) async fn answer(
        &self,
        remote: impl AsyncRead + AsyncWrite + Unpin,
        caller: &str,
    ) -> anyhow::Result<()> {
        let mut remote = BufStream::with_capacity(1, 0, remote);
        let Ok(_permit) = self.incoming.try_acquire() else {
            return refuse(&mut remote, "入站连接过多").await;
        };
        if let Err(error) = id(caller) {
            return refuse(&mut remote, &error.to_string()).await;
        }
        let waiting = timeout(self.idle_time, self.pick(caller));
        tokio::pin!(waiting);
        let ready = tokio::select! {
            biased;
            // A transport error ends the wait. Any early byte stays in the relay.
            first = remote.fill_buf() => {
                first?;
                waiting.await
            }
            ready = &mut waiting => ready,
        };
        let Ok((mut local, boot)) = ready else {
            return refuse(&mut remote, "没有可用的服务端连接").await;
        };
        timeout(REPLY_TIME, write_line(&mut remote, &boot)).await??;
        tokio::io::copy_bidirectional(&mut remote, &mut local).await?;
        Ok(())
    }

    async fn pick(&self, caller: &str) -> (IdleSocket, String) {
        loop {
            let mut socket = self.idle.take().await;
            let ready = async {
                write_line(&mut socket, caller).await?;
                let line = read_line(&mut socket, ID_BYTES).await?;
                Ok::<_, anyhow::Error>(id(&line)?.to_owned())
            };
            if let Ok(Ok(boot)) = timeout(self.boot_time, ready).await {
                return (socket, boot);
            }
        }
    }

    async fn dispatch(self: &Arc<Self>, mut local: impl Socket + 'static, peers: Arc<Peers>) {
        let Ok(permit) = self.outgoing.clone().try_acquire_owned() else {
            let _ = refuse(&mut local, "出站连接过多").await;
            return;
        };
        let started = Instant::now();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = connect(local, &peers, started + ID_TIME, started + DIAL_TIME).await
            {
                tracing::debug!(%error, "服务端直连结束");
            }
        });
    }
}

async fn connect(
    mut local: impl Socket,
    peers: &Peers,
    id_deadline: Instant,
    deadline: Instant,
) -> anyhow::Result<()> {
    let dialing = dial(&mut local, peers, id_deadline);
    let (mut remote, member, cert, mut members) = match timeout_at(deadline, dialing).await {
        Ok(Ok(connected)) => connected,
        Ok(Err(error)) => return refuse(&mut local, &format!("{error:#}")).await,
        Err(_) => return refuse(&mut local, "连接成员超时").await,
    };
    let boot = tokio::select! {
        biased;
        () = channel::removed(&mut members, &member, Some(&cert)) => {
            drop(remote);
            return refuse(&mut local, "成员已被移出集群或证书已被停用").await;
        }
        result = timeout_at(deadline, read_reply(&mut remote)) => result,
    };
    let boot = match boot {
        Ok(Ok(boot)) => boot,
        Ok(Err(error)) => {
            drop(remote);
            return refuse(&mut local, &format!("{error:#}")).await;
        }
        Err(_) => {
            drop(remote);
            return refuse(&mut local, "等待服务端确认超时").await;
        }
    };
    tokio::select! {
        biased;
        () = channel::removed(&mut members, &member, Some(&cert)) => {
            bail!("成员 {member} 已被移出集群或证书已被停用，连接断开");
        }
        result = async {
            timeout_at(deadline, write_line(&mut local, &format!("ok {boot}"))).await??;
            tokio::io::copy_bidirectional(&mut local, &mut remote).await?;
            Ok(())
        } => result,
    }
}

async fn dial(
    local: &mut (impl AsyncRead + Unpin),
    peers: &Peers,
    id_deadline: Instant,
) -> anyhow::Result<(
    Stream,
    String,
    CertificateDer<'static>,
    watch::Receiver<Arc<Members>>,
)> {
    let line = timeout_at(id_deadline, read_line(local, ID_BYTES))
        .await
        .context("读取成员编号超时")??;
    let id = id(&line)?;
    ensure!(id != peers.store().get().id, "不能连接本机");
    let mut members = peers.store().members();
    let member = {
        let members = members.borrow_and_update();
        members
            .active
            .iter()
            .find(|member| member.id == id)
            .cloned()
    };
    let member = member.context("成员未知或已被移出集群")?;
    let remote = tokio::select! {
        biased;
        () = channel::removed(&mut members, id, None) => bail!("成员已被移出集群"),
        result = peers.dial_member(&member, Purpose::Link) => result?,
    };
    let cert = remote.get_ref().1.peer_certificates().unwrap_or_default();
    let cert = cert
        .first()
        .context("对方没有出示证书")?
        .clone()
        .into_owned();
    Ok((remote, member.id, cert, members))
}

async fn read_line(read: &mut (impl AsyncRead + Unpin), limit: usize) -> anyhow::Result<String> {
    let mut bytes = Vec::with_capacity(limit);
    // The next byte after the newline already belongs to the relay.
    loop {
        match read.read_u8().await.context("连接确认行未读完")? {
            b'\n' => break,
            b'\r' => bail!("连接确认行格式无效"),
            byte if bytes.len() < limit => bytes.push(byte),
            _ => bail!("连接确认行过长"),
        }
    }
    String::from_utf8(bytes).ok().context("连接确认行格式无效")
}

fn id(value: &str) -> anyhow::Result<&str> {
    ensure!(
        !value.is_empty()
            && value.len() <= ID_BYTES
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
        "成员编号或启动编号无效"
    );
    Ok(value)
}

async fn read_reply(read: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<String> {
    let line = read_line(read, b"error ".len() + REASON_BYTES).await?;
    if let Some(reason) = line.strip_prefix("error ")
        && !reason.is_empty()
    {
        bail!("{reason}");
    }
    Ok(id(&line).context("服务端连接回应无法识别")?.to_owned())
}

async fn write_line(write: &mut (impl AsyncWrite + Unpin), line: &str) -> anyhow::Result<()> {
    write.write_all(line.as_bytes()).await?;
    write.write_all(b"\n").await?;
    write.flush().await?;
    Ok(())
}

pub(super) async fn refuse(
    write: &mut (impl AsyncWrite + Unpin),
    reason: &str,
) -> anyhow::Result<()> {
    let mut line = String::from("error ");
    for character in reason.chars() {
        if line.len() + character.len_utf8() > b"error ".len() + REASON_BYTES {
            break;
        }
        line.push(if character.is_control() {
            ' '
        } else {
            character
        });
    }
    timeout(REPLY_TIME, async {
        write_line(write, &line).await?;
        write.shutdown().await?;
        Ok(())
    })
    .await?
}

#[cfg(unix)]
pub(super) fn listen(
    directory: &std::path::Path,
    links: Arc<Links>,
    peers: Arc<Peers>,
) -> anyhow::Result<()> {
    let outgoing = super::database::bind_socket(directory, "peers.sock")
        .context("无法创建拨出套接字 peers.sock")?;
    let incoming = super::database::bind_socket(directory, "link.sock")
        .context("无法创建接入套接字 link.sock")?;
    let idle = links.idle.clone();
    tokio::spawn(accept(incoming, move |socket| {
        idle.add(Box::new(socket));
        std::future::ready(())
    }));
    tokio::spawn(accept(outgoing, move |socket| {
        let (links, peers) = (links.clone(), peers.clone());
        async move { links.dispatch(socket, peers).await }
    }));
    Ok(())
}

#[cfg(unix)]
async fn accept<F: Future<Output = ()>>(
    listener: tokio::net::UnixListener,
    mut handle: impl FnMut(tokio::net::UnixStream) -> F,
) {
    loop {
        match listener.accept().await {
            Ok((socket, _)) => handle(socket).await,
            Err(error) => {
                tracing::warn!(%error, "服务端直连套接字出错");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
