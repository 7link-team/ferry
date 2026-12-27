//! `ferry-runner cluster ...`: asks the running service over a socket in its
//! private directory. A socket rather than a request file: nothing is left
//! behind to be carried out later, and no answer means no running executor.

use super::{
    certificates::Recovery,
    directory,
    host::Docker,
    join::{self, Token},
    journal::{self, Journal},
    node::{self, Arguments, Health, NodeStatus, RECOVERY_FILE, Store},
};
use anyhow::{Context, bail, ensure};
use clap::{Parser, Subcommand};
use ferry_protocol::cluster::{
    Phase, Status,
    members::{CreatedToken, MemberRole},
};
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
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
    /// Make this host a Ferry of its own or, with --join, a member of another
    /// one's cluster; or start it again.
    Start {
        #[command(flatten)]
        arguments: Arguments,
        /// Server image; the one of this version by default.
        #[arg(long, env = "FERRY_SERVER_IMAGE")]
        image: Option<String>,
        /// Members to ask, tried in this order: IP addresses, with a port
        /// unless it is 7443.
        #[arg(long, value_delimiter = ',', value_parser = join::address, requires = "token")]
        join: Vec<SocketAddr>,
        /// From `cluster token` on a member. Visible to other users of this
        /// host while the command runs, unless given as a variable.
        #[arg(long, env = "FERRY_JOIN_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Run here instead of as a system service, as in a container.
        #[arg(long, env = "FERRY_CLUSTER_FOREGROUND")]
        foreground: bool,
    },
    /// Create a token with which one more host can join.
    Token {
        /// How long it can be used.
        #[arg(long, default_value_t = 24 * 60, value_parser = clap::value_parser!(u32).range(1..=7 * 24 * 60))]
        minutes: u32,
    },
    /// Take a member out of the cluster: its connections end at once and its
    /// certificate is not accepted any more.
    Remove {
        /// The member's ID, as `status` shows it.
        node: String,
        /// Confirm the exact number of files permanently lost with this host.
        #[arg(long)]
        confirm_lost: Option<u64>,
    },
    /// Renew this host's certificate now. It is renewed by itself in time; a
    /// cluster that was shut down for longer needs the recovery file.
    RenewCertificates {
        #[arg(long)]
        recovery: Option<PathBuf>,
    },
    /// Show the plan, its phase and whether each role is ready.
    Status,
    /// Try a failed plan again.
    Resume,
    /// Return from an unfinished or failed plan to the last completed one.
    Rollback,
}

/// What can be asked of the running service.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Status,
    Resume,
    Rollback,
    /// Look at the image again.
    Redeploy,
    Token {
        minutes: u32,
    },
    Remove {
        id: String,
        confirm_lost: Option<u64>,
    },
    Renew {
        recovery: Option<Recovery>,
    },
}

#[derive(Serialize, Deserialize)]
struct Answer {
    #[serde(flatten)]
    status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node: Option<NodeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<CreatedToken>,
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
            join,
            token,
            foreground,
        } => {
            // Given as a variable it may be there without being meant.
            let token = match join.is_empty() {
                true => None,
                false => token.as_deref().map(Token::parse).transpose()?,
            };
            let how = How {
                image,
                join,
                token,
                foreground,
            };
            return start(&cli.name, state_dir, &arguments, how);
        }
        Command::Token { minutes } => return token(&directory(&state_dir), minutes),
        Command::Remove { node, confirm_lost } => Action::Remove {
            id: node,
            confirm_lost,
        },
        Command::RenewCertificates { recovery } => {
            return renew(&directory(&state_dir), recovery.as_deref());
        }
        Command::Status => Action::Status,
        Command::Resume => Action::Resume,
        Command::Rollback => Action::Rollback,
    };
    let dir = directory(&state_dir);
    let reading = matches!(action, Action::Status);
    let mut answer = match runtime()?.block_on(ask(&dir, &action)) {
        Ok(answer) => answer,
        // Reading is still possible, and is when it is needed most.
        Err(error) if reading => {
            eprintln!("{error:#}；以下是最后保存的状态，未检查就绪情况");
            Answer {
                status: Journal::load(&dir)?
                    .map(|journal| journal.status(&Default::default()))
                    .unwrap_or_default(),
                node: None,
                problem: None,
                token: None,
            }
        }
        Err(error) => {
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

fn token(dir: &Path, minutes: u32) -> anyhow::Result<()> {
    let answer = runtime()?.block_on(ask(dir, &Action::Token { minutes }))?;
    if let Some(problem) = answer.problem {
        bail!(problem);
    }
    let store = Store::load(dir)?.context("此主机不是集群节点")?;
    let token = Token {
        authority: store.get().certificates.ca_fingerprint()?,
        secret: answer.token.context("服务端没有给出令牌")?.secret,
    };
    let members = answer.node.map(|node| node.members).unwrap_or_default();
    let addresses: Vec<_> = members
        .iter()
        .flat_map(|member| member.place.addresses())
        .map(|address| address.to_string())
        .collect();
    println!("{}", token.text());
    eprintln!("以上令牌可让一台主机加入，{minutes} 分钟内有效。在新主机上运行：");
    eprintln!(
        "  ferry-runner cluster start --private-ip … --public-ip … --join {} --token <令牌>",
        addresses.join(",")
    );
    Ok(())
}

fn renew(dir: &Path, recovery: Option<&Path>) -> anyhow::Result<()> {
    let recovery = recovery
        .map(|path| -> anyhow::Result<Recovery> {
            let bytes = std::fs::read(path)
                .with_context(|| format!("无法读取恢复文件 {}", path.display()))?;
            serde_json::from_slice(&bytes).context("恢复文件无法识别")
        })
        .transpose()?;
    let action = Action::Renew { recovery };
    let running = runtime()?.block_on(ask(dir, &action));
    match (running, action) {
        (Ok(answer), _) => {
            if let Some(problem) = answer.problem {
                bail!(problem);
            }
        }
        // Stopped: the file is ours to change as long as that stays so.
        (Err(_), Action::Renew { recovery }) => {
            let lock = std::fs::File::create(dir.join("lock"))?;
            ensure!(
                lock.try_lock().is_ok(),
                "节点程序正在运行但没有回答，请稍后重试"
            );
            let store = Store::load(dir)?.context("此主机不是集群节点")?;
            store.renew_alone(recovery.as_ref())?;
        }
        _ => unreachable!("the action is the one above"),
    }
    let store = Store::load(dir)?.context("此主机不是集群节点")?;
    let own = store.get().certificates;
    println!("证书已续期。新的 SHA-256 指纹：");
    println!("  {}", super::certificates::fingerprint(&own.node)?);
    Ok(())
}

/// What `start` is told apart from the description of the host.
struct How {
    image: Option<String>,
    join: Vec<SocketAddr>,
    token: Option<Token>,
    foreground: bool,
}

fn start(name: &str, state_dir: PathBuf, arguments: &Arguments, how: How) -> anyhow::Result<()> {
    arguments.validate()?;
    #[cfg(target_os = "linux")]
    ensure!(unsafe { libc::geteuid() } == 0, "请以 root 运行");
    #[cfg(not(target_os = "linux"))]
    ensure!(false, "集群主机需要 Linux");
    ensure!(state_dir.is_absolute(), "--state-dir 必须是绝对路径");
    let dir = directory(&state_dir);
    let store = runtime()?.block_on(create(&dir, arguments, &how))?;
    let node = store.get();
    let server = node.arguments.local_url();
    if how.foreground {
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
    runtime()?.block_on(async {
        // Of a program that was running already; a new one looks by itself.
        let _ = ask(&dir, &Action::Redeploy).await;
        follow(&dir, &store, false).await
    })
}

async fn create(
    dir: &Path,
    arguments: &Arguments,
    how: &How,
) -> anyhow::Result<std::sync::Arc<Store>> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let interfaces = node::interfaces()?;
    let docker = Docker::new(dir, &dir.join("sockets"))?;
    let image = how.image.as_deref();
    if let Some(store) = node::existing(&docker, dir, arguments, image).await? {
        join::forget_pending(dir);
        if let Some(token) = &how.token {
            ensure!(
                store.get().certificates.ca_fingerprint()? == token.authority,
                "此主机已经属于另一个集群"
            );
        }
        return Ok(store);
    }
    let lock = std::fs::File::create(dir.join("lock"))?;
    ensure!(
        lock.try_lock().is_ok(),
        "另一个代理进程正在使用 {}",
        dir.display()
    );
    node::check_host(&docker, dir, arguments, &interfaces).await?;
    let Some(token) = &how.token else {
        println!("正在准备镜像并生成集群身份…");
        return node::prepare(&docker, dir, arguments, image, &interfaces).await;
    };
    println!("正在加入集群…");
    let binds = arguments.binds(&interfaces);
    let pause = Duration::from_secs(2);
    let store = join::join(dir, arguments, binds, &how.join, token, pause).await?;
    if image.is_some() {
        // As if it had been asked for later.
        node::existing(&docker, dir, arguments, image).await?;
    }
    Ok(store)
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
        let waiting = match ask(dir, &Action::Status).await {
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
                    ask(dir, &Action::Resume).await?;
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
    if node.members.len() > 1 {
        show_paths(&node);
    }
    let parent = dir.parent().context("状态目录无效")?;
    if node.setup_required != Some(true) {
        let _ = std::fs::remove_file(parent.join(LINK_FILE));
        return Ok(());
    }
    let own = store.get();
    if own.role != MemberRole::Database {
        println!("尚未创建管理员：请使用第一台主机给出的初始化链接。");
        return Ok(());
    }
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

/// Every way between two members, from both ends as far as they are known.
fn show_paths(node: &NodeStatus) {
    println!("成员与互连：");
    for member in &node.members {
        let role = match member.role {
            MemberRole::Database => "数据库与服务端",
            MemberRole::Server => "服务端",
        };
        let online = if member.online { "在线" } else { "离线" };
        println!("  {}（{}，{role}，{online}）", member.name, member.id);
        for path in &member.paths {
            let to = node.members.iter().find(|other| other.id == path.to);
            let to = to.map_or(path.to.as_str(), |other| other.name.as_str());
            let result = path.error.as_deref().unwrap_or("通");
            println!("    → {to} {}：{result}", path.address);
        }
    }
}

enum Progress {
    Done,
    Waiting(String),
    Failed(String),
}

fn progress(node: &NodeStatus, status: &Status) -> Progress {
    let judge = |part: &str, health: &Health| match health {
        Health::Refused(reason) => Some(Progress::Failed(format!("{part}：{reason}"))),
        Health::Waiting(reason) => Some(Progress::Waiting(format!("{part}：{reason}"))),
        Health::Ready => None,
    };
    let parts = [
        ("数据库", &node.database),
        ("网页入口", &node.entry),
        ("集群端口", &node.channel),
        ("Ferry 服务端", &node.server),
    ];
    if let Some(unfinished) = parts.iter().find_map(|(part, health)| judge(part, health)) {
        return unfinished;
    }
    match status.phase {
        Some(Phase::Failed) => {
            let reason = status.error.clone().unwrap_or_default();
            return Progress::Failed(format!("Ferry 部署失败：{reason}"));
        }
        // After a restart of the host the container may still be on its way.
        Some(Phase::Committed) if node.setup_required.is_some() => {}
        _ => return Progress::Waiting("Ferry 服务端正在启动".into()),
    }
    // Kept by the server, so only worth a look once that one answers.
    judge("集群成员", &node.membership).unwrap_or(Progress::Done)
}

#[cfg(unix)]
const SOCKET: &str = "control.sock";

#[cfg(unix)]
async fn ask(dir: &Path, action: &Action) -> anyhow::Result<Answer> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(dir.join(SOCKET))
        .await
        .context("无法连接代理服务")?;
    stream.write_all(&serde_json::to_vec(action)?).await?;
    stream.shutdown().await?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    serde_json::from_slice(&answer).context("代理服务没有回答")
}

#[cfg(not(unix))]
async fn ask(_: &Path, _: &Action) -> anyhow::Result<Answer> {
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

/// What concerns the cluster rather than this host's plan.
#[cfg(unix)]
async fn manage(cluster: &super::Cluster, action: Action) -> anyhow::Result<Option<CreatedToken>> {
    let running = cluster.running.get().context("此主机不是集群节点")?;
    match action {
        Action::Token { minutes } => return running.token(minutes).await.map(Some),
        Action::Remove { id, confirm_lost } => running.remove(&id, confirm_lost).await?,
        Action::Renew { recovery } => running.renew(recovery.as_ref()).await?,
        Action::Redeploy => running.redeploy(),
        Action::Status | Action::Resume | Action::Rollback => {}
    }
    Ok(None)
}

#[cfg(unix)]
async fn answer(
    mut stream: tokio::net::UnixStream,
    cluster: &super::Cluster,
) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut request = Vec::new();
    (&mut stream)
        .take(64 * 1024)
        .read_to_end(&mut request)
        .await?;
    let mut token = None;
    let (status, result) = match serde_json::from_slice(&request)? {
        Action::Status => cluster.status().await,
        Action::Resume => cluster.resume().await,
        Action::Rollback => cluster.rollback().await,
        other => {
            let done = manage(cluster, other).await;
            let result = done.map(|created| token = created);
            let result = result.map_err(|error| format!("{error:#}"));
            (cluster.shared.status(), result)
        }
    };
    let node = match cluster.running.get() {
        Some(running) => Some(running.status().await?),
        None => None,
    };
    let answer = Answer {
        status,
        node,
        problem: result.err(),
        token,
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
                membership: Health::Ready,
                channel: Health::Ready,
                id: "1".into(),
                valid_until: 0,
                members: vec![],
                setup_required,
                activation: Health::Ready,
                files: None,
                replicas: vec![],
                replica_notice: None,
                failover: None,
            }),
            problem: None,
            token: None,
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
