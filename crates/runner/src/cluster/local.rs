//! `ferry-runner cluster ...`: asks the running service over a socket in its
//! private directory. A socket rather than a request file: nothing is left
//! behind to be carried out later, and no answer means no running executor.

use super::journal::Journal;
#[cfg(unix)]
use anyhow::Context;
use clap::{Parser, Subcommand};
use ferry_protocol::cluster::Status;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(about = "查看和处理此主机的 Ferry 集群计划")]
struct Cli {
    #[command(subcommand)]
    action: Action,
    /// Name of the installed service.
    #[arg(long, global = true, default_value = "ferry-runner-agent")]
    name: String,
    /// State directory, if the service was installed with another one.
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
}

#[derive(Clone, Copy, Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    /// Show the plan, its phase and whether each role is ready.
    Status,
    /// Try a failed plan again.
    Resume,
    /// Return from an unfinished or failed plan to the last completed one.
    Rollback,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    status: Status,
    error: Option<String>,
}

pub(crate) fn dispatch() -> anyhow::Result<()> {
    let cli = Cli::parse_from(std::env::args_os().skip(1));
    let state_dir = match cli.state_dir {
        Some(dir) => dir,
        None => crate::service::system_state_dir(&cli.name)?,
    };
    let dir = state_dir.join("cluster");
    let asked = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(ask(&dir, cli.action));
    let answer = match (asked, cli.action) {
        (Ok(answer), _) => answer,
        // Reading is still possible, and is when it is needed most.
        (Err(error), Action::Status) => {
            eprintln!("{error:#}；以下是最后保存的状态，未检查就绪情况");
            Answer {
                status: Journal::load(&dir)?
                    .map(|journal| journal.status(&Default::default()))
                    .unwrap_or_default(),
                error: None,
            }
        }
        (Err(error), _) => {
            return Err(error.context("请先启动代理服务；未完成的计划会在启动后自动继续"));
        }
    };
    println!("{}", serde_json::to_string_pretty(&answer.status)?);
    match answer.error {
        Some(error) => anyhow::bail!(error),
        None => Ok(()),
    }
}

#[cfg(unix)]
const SOCKET: &str = "control.sock";

#[cfg(unix)]
async fn ask(dir: &Path, action: Action) -> anyhow::Result<Answer> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(dir.join(SOCKET))
        .await
        .context("无法连接代理服务")?;
    stream.write_all(&serde_json::to_vec(&action)?).await?;
    stream.shutdown().await?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    serde_json::from_slice(&answer).context("代理服务没有回答")
}

#[cfg(not(unix))]
async fn ask(_: &Path, _: Action) -> anyhow::Result<Answer> {
    anyhow::bail!("集群只支持 Linux 主机")
}

/// The directory is only open to its owner, and so is the socket.
#[cfg(unix)]
pub(super) fn listen(dir: &Path, cluster: super::Cluster) -> anyhow::Result<()> {
    let path = dir.join(SOCKET);
    // The caller holds the lock, so this is what a stopped process left.
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let listener = tokio::net::UnixListener::bind(&path).context("无法创建集群命令套接字")?;
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let cluster = cluster.clone();
                    tokio::spawn(async move {
                        if let Err(error) = answer(stream, &cluster).await {
                            tracing::warn!(%error, "集群命令未能回答");
                        }
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "集群命令套接字出错");
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
    });
    Ok(())
}

#[cfg(unix)]
async fn answer(
    mut stream: tokio::net::UnixStream,
    cluster: &super::Cluster,
) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut request = Vec::new();
    (&mut stream).take(64).read_to_end(&mut request).await?;
    let (status, result) = match serde_json::from_slice(&request)? {
        Action::Status => cluster.status().await,
        Action::Resume => cluster.resume().await,
        Action::Rollback => cluster.rollback().await,
    };
    let answer = Answer {
        status,
        error: result.err(),
    };
    stream.write_all(&serde_json::to_vec(&answer)?).await?;
    Ok(())
}
