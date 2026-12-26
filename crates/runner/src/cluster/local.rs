//! `ferry-runner cluster ...`: asks the running service over a socket in its
//! private directory. A socket rather than a request file: nothing is left
//! behind to be carried out later, and no answer means no running executor.

use super::{
    directory,
    host::Docker,
    journal::{self, Journal},
    node::{self, Arguments, Health, NodeStatus, RECOVERY_FILE, Store},
};
use anyhow::{Context, bail, ensure};
use clap::{Parser, Subcommand};
use ferry_protocol::cluster::{Phase, Status};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Parser)]
#[command(about = "安装和管理 Ferry 集群主机")]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Name of the installed service.
    #[arg(long, global = true, default_value = "ferry-cluster")]
    name: String,
    /// State directory, if not that of the service.
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Make this host a Ferry of its own, or start it again.
    Start {
        #[command(flatten)]
        arguments: Arguments,
        /// Server image; the one of this version by default.
        #[arg(long, env = "FERRY_SERVER_IMAGE")]
        image: Option<String>,
        /// Run here instead of as a system service, as in a container.
        #[arg(long, env = "FERRY_CLUSTER_FOREGROUND")]
        foreground: bool,
    },
    /// Show the plan, its phase and whether each role is ready.
    Status,
    /// Try a failed plan again.
    Resume,
    /// Return from an unfinished or failed plan to the last completed one.
    Rollback,
}

/// What can be asked of the running service.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Status,
    Resume,
    Rollback,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    #[serde(flatten)]
    status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node: Option<NodeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

pub(crate) fn dispatch() -> anyhow::Result<()> {
    let cli = Cli::parse_from(std::env::args_os().skip(1));
    let state_dir = match cli.state_dir {
        Some(dir) => dir,
        None => crate::service::system_state_dir(&cli.name)?,
    };
    let action = match cli.command {
        Command::Start {
            arguments,
            image,
            foreground,
        } => return start(&cli.name, state_dir, &arguments, image, foreground),
        Command::Status => Action::Status,
        Command::Resume => Action::Resume,
        Command::Rollback => Action::Rollback,
    };
    let dir = directory(&state_dir);
    let mut answer = match (runtime()?.block_on(ask(&dir, action)), action) {
        (Ok(answer), _) => answer,
        // Reading is still possible, and is when it is needed most.
        (Err(error), Action::Status) => {
            eprintln!("{error:#}；以下是最后保存的状态，未检查就绪情况");
            Answer {
                status: Journal::load(&dir)?
                    .map(|journal| journal.status(&Default::default()))
                    .unwrap_or_default(),
                node: None,
                problem: None,
            }
        }
        (Err(error), _) => {
            return Err(error.context("请先启动代理服务；未完成的计划会在启动后自动继续"));
        }
    };
    let problem = answer.problem.take();
    println!("{}", serde_json::to_string_pretty(&answer)?);
    match problem {
        Some(problem) => bail!(problem),
        None => Ok(()),
    }
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    Ok(builder.enable_all().build()?)
}

fn start(
    name: &str,
    state_dir: PathBuf,
    arguments: &Arguments,
    image: Option<String>,
    foreground: bool,
) -> anyhow::Result<()> {
    arguments.validate()?;
    #[cfg(target_os = "linux")]
    ensure!(unsafe { libc::geteuid() } == 0, "请以 root 运行");
    #[cfg(not(target_os = "linux"))]
    ensure!(false, "集群主机需要 Linux");
    ensure!(state_dir.is_absolute(), "--state-dir 必须是绝对路径");
    let dir = directory(&state_dir);
    let store = runtime()?.block_on(create(&dir, arguments, image.as_deref()))?;
    let node = store.get();
    let server = node.arguments.local_url();
    if foreground {
        let following = dir.clone();
        std::thread::spawn(move || {
            let shown =
                runtime().and_then(|runtime| runtime.block_on(follow(&following, &store, true)));
            if let Err(error) = shown {
                // The program stays: it keeps trying, or shows why it cannot.
                eprintln!("{error:#}");
            }
        });
        return crate::runtime::foreground(crate::cli::Config {
            managed: false,
            installation_scope: None,
            confirmation: None,
            failed_version: None,
            failed_reason: None,
            server,
            token: Some(node.host_token),
            state_dir,
        });
    }
    crate::service::install_system(name, server, node.host_token, state_dir)?;
    runtime()?.block_on(follow(&dir, &store, false))
}

async fn create(
    dir: &Path,
    arguments: &Arguments,
    image: Option<&str>,
) -> anyhow::Result<std::sync::Arc<Store>> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let interfaces = node::interfaces()?;
    let docker = Docker::new(dir, &dir.join("sockets"))?;
    // A node that exists already runs, or will once this has returned.
    let lock = std::fs::File::create(dir.join("lock"))?;
    if Store::load(dir)?.is_none() {
        ensure!(
            lock.try_lock().is_ok(),
            "另一个代理进程正在使用 {}",
            dir.display()
        );
        node::check_host(&docker, dir, arguments, &interfaces).await?;
        println!("正在准备镜像并生成集群身份…");
    }
    node::prepare(&docker, dir, arguments, image, &interfaces).await
}

const LINK_FILE: &str = "setup-link";
/// Longer than pulling both images and creating the database may take.
const PATIENCE: Duration = Duration::from_secs(45 * 60);

/// Follows a starting node until it can be used, and says how. What is `logged`
/// is kept by others, so there the setup link only goes to a private file.
async fn follow(dir: &Path, store: &Store, logged: bool) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    let (mut shown, mut resumed) = (String::new(), false);
    let node = loop {
        let waiting = match ask(dir, Action::Status).await {
            Err(_) => "节点程序正在启动".to_owned(),
            Ok(Answer {
                node: Some(node),
                status,
                ..
            }) => match progress(&node, &status) {
                Progress::Done => break node,
                Progress::Waiting(text) => text,
                Progress::Failed(_) if status.phase == Some(Phase::Failed) && !resumed => {
                    resumed = true;
                    ask(dir, Action::Resume).await?;
                    "重新尝试失败的部署".to_owned()
                }
                Progress::Failed(error) => bail!(error),
            },
            Ok(Answer { status, .. }) => {
                bail!(
                    status
                        .error
                        .unwrap_or_else(|| "节点程序没有以集群节点运行".into())
                )
            }
        };
        if waiting != shown {
            println!("{waiting}");
            shown = waiting;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "等待超时：{shown}。可用 cluster status 查看进展"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    println!("\nFerry 已在此主机上运行：");
    for url in &node.urls {
        println!("  {url}");
    }
    println!("证书 SHA-256 指纹（浏览器会提示证书不受信任，请核对后继续）：");
    println!("  {}", node.fingerprint);
    let parent = dir.parent().context("状态目录无效")?;
    if node.setup_required != Some(true) {
        let _ = std::fs::remove_file(parent.join(LINK_FILE));
        return Ok(());
    }
    let own = store.get();
    let recovery = serde_json::to_vec_pretty(&own.recovery())?;
    journal::write(parent, RECOVERY_FILE, &recovery)?;
    println!("恢复文件（主密钥与集群 CA）。请另存到别处，丢失主密钥后已保存的密钥无法读取：");
    println!("  {}", parent.join(RECOVERY_FILE).display());
    println!("一次性初始化链接，用它创建管理员：");
    let link = format!("{}/#setup={}", node.urls[0], own.setup_token);
    if logged {
        journal::write(parent, LINK_FILE, format!("{link}\n").as_bytes())?;
        println!("  见文件 {}", parent.join(LINK_FILE).display());
    } else {
        println!("  {link}");
    }
    Ok(())
}

enum Progress {
    Done,
    Waiting(String),
    Failed(String),
}

fn progress(node: &NodeStatus, status: &Status) -> Progress {
    for (part, health) in [
        ("数据库", &node.database),
        ("网页入口", &node.entry),
        ("Ferry 服务端", &node.server),
    ] {
        match health {
            Health::Refused(reason) => return Progress::Failed(format!("{part}：{reason}")),
            Health::Waiting(reason) => return Progress::Waiting(format!("{part}：{reason}")),
            Health::Ready => {}
        }
    }
    match status.phase {
        Some(Phase::Failed) => {
            let reason = status.error.clone().unwrap_or_default();
            Progress::Failed(format!("Ferry 部署失败：{reason}"))
        }
        // After a restart of the host the container may still be on its way.
        Some(Phase::Committed) if node.setup_required.is_some() => Progress::Done,
        _ => Progress::Waiting("Ferry 服务端正在启动".into()),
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
    let node = match cluster.running.get() {
        Some(running) => Some(running.status().await?),
        None => None,
    };
    let answer = Answer {
        status,
        node,
        problem: result.err(),
    };
    stream.write_all(&serde_json::to_vec(&answer)?).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(database: Health, phase: Option<Phase>, setup_required: Option<bool>) -> Answer {
        Answer {
            status: Status {
                phase,
                error: (phase == Some(Phase::Failed)).then(|| "no image".into()),
                ..Default::default()
            },
            node: Some(NodeStatus {
                urls: vec!["https://10.0.0.1".into()],
                fingerprint: "AA:BB".into(),
                database,
                entry: Health::Ready,
                server: Health::Ready,
                setup_required,
            }),
            problem: None,
        }
    }

    fn judge(answer: &Answer) -> Progress {
        // As it arrives over the socket.
        let text = serde_json::to_string(answer).unwrap();
        let answer: Answer = serde_json::from_str(&text).unwrap();
        progress(&answer.node.unwrap(), &answer.status)
    }

    #[test]
    fn a_node_is_done_only_when_every_part_is_and_says_what_stops_it() {
        let committed = Some(Phase::Committed);
        let done = judge(&answer(Health::Ready, committed, Some(true)));
        assert!(matches!(done, Progress::Done));
        for waiting in [
            answer(Health::Waiting("starting".into()), committed, Some(true)),
            answer(Health::Ready, Some(Phase::Applying), None),
            answer(Health::Ready, None, None),
            answer(Health::Ready, committed, None),
        ] {
            assert!(matches!(judge(&waiting), Progress::Waiting(_)));
        }
        let lost = answer(Health::Refused("volume lost".into()), committed, None);
        assert!(matches!(judge(&lost), Progress::Failed(why) if why.contains("volume lost")));
        let failed = answer(Health::Ready, Some(Phase::Failed), None);
        assert!(matches!(judge(&failed), Progress::Failed(why) if why.contains("no image")));
    }
}
