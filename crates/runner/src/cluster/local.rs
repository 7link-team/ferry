//! `ferry-runner cluster ...`: asks the running service over a socket in its
//! private directory. A socket rather than a request file: nothing is left
//! behind to be carried out later, and no answer means no running executor.

use super::{
    addresses,
    certificates::Recovery,
    directory,
    join::{self, Token},
    journal::{self, Journal},
    node::{Arguments, Health, NodeStatus, Store},
    recovery,
};
use anyhow::{Context, bail, ensure};
use clap::{Parser, Subcommand};
#[cfg(target_os = "linux")]
mod diagnostics;
#[cfg(target_os = "linux")]
mod installation;
use ferry_protocol::cluster::{
    Phase, Secret, Status, domain,
    members::{CreatedToken, MemberRole},
};
#[cfg(target_os = "linux")]
pub(crate) use installation::{
    active, check_node_state, launcher_owns, lock, service_owner, worker, write_state,
};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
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

#[derive(clap::Args)]
struct Start {
    #[arg(long)]
    takeover: bool,
    #[command(flatten)]
    arguments: Arguments,
    /// Server image; the one of this version by default.
    #[arg(long, env = "FERRY_SERVER_IMAGE")]
    image: Option<String>,
    /// Members to ask, tried in this order: IP addresses, with a port
    /// unless it is 7443.
    #[arg(long, value_delimiter = ',', value_parser = join::address, requires = "token")]
    join: Vec<SocketAddr>,
    /// Read the join token from a file, or use - for standard input.
    #[arg(long, requires = "join")]
    token: Option<PathBuf>,
    /// Run here instead of as a system service, as in a container.
    #[arg(long, env = "FERRY_CLUSTER_FOREGROUND")]
    foreground: bool,
    /// Restore this backup onto an empty host.
    #[arg(long, requires = "recovery", conflicts_with_all = ["join", "token"])]
    restore: Option<String>,
    #[arg(long, requires = "restore")]
    recovery: Option<PathBuf>,
    #[arg(long, requires = "restore")]
    passphrase_file: Option<PathBuf>,
    #[arg(long, requires = "restore")]
    s3_credentials: Option<PathBuf>,
    #[arg(long, conflicts_with_all = ["join", "token", "restore", "takeover"])]
    from_compose: Option<PathBuf>,
    #[arg(long, requires = "from_compose")]
    yes: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Make this host a Ferry of its own or, with --join, a member of another
    /// one's cluster; or start it again.
    Start(Start),
    Replace {
        #[arg(requires_all = ["join", "token"], conflicts_with_all = ["restore", "from_compose"])]
        old: String,
        #[command(flatten)]
        start: Start,
    },
    /// Back up this cluster from its database host.
    Backup {
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        s3_credentials: Option<PathBuf>,
    },
    Protect,
    Failover {
        machine: Option<u64>,
    },
    Recover {
        copy: Option<String>,
    },
    /// Recover a platform administrator from the local database host.
    RecoverAdmin {
        email: String,
        #[arg(long)]
        password_file: Option<PathBuf>,
    },
    RotateSecrets {
        #[arg(long)]
        confirm_name: Option<String>,
    },
    Diagnose {
        #[arg(long, default_value = "ferry-cluster-diagnostics.tar")]
        output: PathBuf,
    },
    Logs {
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=1000))]
        lines: u32,
    },
    #[command(about = super::i18n::text("clusterFreeSpace"))]
    FreeSpace,
    Pause,
    Continue,
    Leave {
        #[arg(long)]
        delete_data: bool,
    },
    Uninstall {
        #[arg(long)]
        delete_data: bool,
    },
    Version,
    SwarmInstaller {
        #[arg(long)]
        image: String,
        #[arg(long)]
        join: String,
        #[arg(long)]
        first: String,
        #[arg(long)]
        secret: String,
    },
    #[command(hide = true)]
    SwarmInstall {
        #[arg(long)]
        image: String,
        #[arg(long)]
        join: String,
        #[arg(long)]
        first: String,
    },
    /// Create a one-hour token with which one more host can join.
    Token {
        /// Token lifetime in minutes. Only 60 is accepted.
        #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(60..=60))]
        minutes: u32,
        #[arg(long)]
        replace: Option<String>,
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
        #[arg(long, requires = "recovery")]
        passphrase_file: Option<PathBuf>,
    },
    /// Change this node's IP addresses or ports.
    SetAddress {
        #[arg(
            long,
            conflicts_with = "offline",
            help = "New comma-separated private IPs. Use an empty value to clear."
        )]
        private_ip: Option<String>,
        #[arg(
            long,
            conflicts_with = "offline",
            help = "New comma-separated public IPs. Use an empty value to clear."
        )]
        public_ip: Option<String>,
        #[arg(long, conflicts_with = "offline", value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,
        #[arg(long, conflicts_with = "offline", value_parser = clap::value_parser!(u16).range(1..))]
        cluster_port: Option<u16>,
        #[command(flatten)]
        recovery: OfflineAddress,
    },
    /// Change this node's domain.
    SetDomain {
        #[arg(
            long,
            conflicts_with = "offline",
            required_unless_present = "offline",
            help = "New DNS name. Use an empty value to clear."
        )]
        domain: Option<String>,
        #[command(flatten)]
        recovery: OfflineAddress,
    },
    SetCertificate {
        #[arg(long)]
        domain: String,
        #[arg(long)]
        certificate: PathBuf,
        #[arg(long)]
        private_key: PathBuf,
    },
    /// Manage the encrypted cluster recovery file.
    RecoveryFile {
        #[command(subcommand)]
        command: RecoveryCommand,
    },
    /// Show the plan, its phase and whether each role is ready.
    Status {
        #[arg(long)]
        json: bool,
    },
    Upgrade {
        version: Option<String>,
        #[arg(long, conflicts_with_all = ["resume", "abort"])]
        offline: Option<PathBuf>,
        #[arg(long = "continue", conflicts_with_all = ["version", "abort", "confirm_local_backup"])]
        resume: bool,
        #[arg(long, conflicts_with_all = ["version", "confirm_local_backup"])]
        abort: bool,
        #[arg(long)]
        confirm_local_backup: bool,
    },
    /// Try a failed plan again.
    Resume,
    /// Return from an unfinished or failed plan to the last completed one.
    Rollback,
}

#[derive(clap::Args)]
struct OfflineAddress {
    /// Read the same JSON table of old and new addresses on each stopped node.
    #[arg(long, value_name = "ADDRESS_MAP")]
    offline: Option<PathBuf>,
    /// Encrypted cluster recovery file when this host lacks the CA key.
    #[arg(long, requires = "offline")]
    recovery: Option<PathBuf>,
    #[arg(long, requires = "recovery")]
    passphrase_file: Option<PathBuf>,
}

#[derive(Subcommand)]
enum RecoveryCommand {
    /// Export the cluster CA and Vault keys into a new encrypted file.
    Export {
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
    },
}

/// What can be asked of the running service.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[cfg(target_os = "linux")]
    UpgradeHost(super::upgrade::Request),
    #[cfg(target_os = "linux")]
    UpgradeConsensus(super::upgrade::ConsensusAction),
    Probe,
    Status,
    Resume,
    Rollback,
    /// Look at the image again.
    Redeploy,
    Protect,
    Failover {
        machine: Option<u64>,
    },
    Token {
        minutes: u32,
        replace: Option<String>,
    },
    Remove {
        id: String,
        confirm_lost: Option<u64>,
    },
    Renew {
        recovery: Option<Recovery>,
    },
    RotateSecrets {
        confirm_name: String,
    },
    SetAddress(addresses::Options),
    SetCertificate(domain::Request),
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

pub(crate) fn dispatch(container: bool) -> anyhow::Result<()> {
    let cli = Cli::parse_from(std::env::args_os().skip(if container { 2 } else { 1 }));
    let state_dir = match cli.state_dir {
        Some(dir) => dir,
        None => crate::service::system_state_dir(&cli.name)?,
    };
    let mut status_json = false;
    let action = match cli.command {
        Command::Start(start) => {
            return start_cluster(&cli.name, state_dir, container, start, None);
        }
        Command::Replace { old, start } => {
            return start_cluster(&cli.name, state_dir, container, start, Some(old));
        }
        #[cfg(target_os = "linux")]
        Command::Pause => {
            return installation::change(&state_dir, installation::Mode::Paused, false, false);
        }
        #[cfg(target_os = "linux")]
        Command::Continue => {
            return installation::change(&state_dir, installation::Mode::Active, false, false);
        }
        #[cfg(target_os = "linux")]
        Command::Leave { delete_data } => {
            return installation::change(&state_dir, installation::Mode::Left, delete_data, false);
        }
        #[cfg(target_os = "linux")]
        Command::Uninstall { delete_data } => {
            return installation::change(&state_dir, installation::Mode::Left, delete_data, true);
        }
        #[cfg(target_os = "linux")]
        Command::Version => return crate::service::supervisor::node::show_version(&state_dir),
        #[cfg(target_os = "linux")]
        Command::SwarmInstaller {
            image,
            join,
            first,
            secret,
        } => return installation::swarm_stack(&state_dir, &image, &join, &first, &secret),
        #[cfg(target_os = "linux")]
        Command::SwarmInstall { image, join, first } => {
            return installation::swarm_install(&state_dir, &image, &join, &first);
        }
        #[cfg(not(target_os = "linux"))]
        Command::Pause
        | Command::Continue
        | Command::Leave { .. }
        | Command::Uninstall { .. }
        | Command::Version
        | Command::SwarmInstaller { .. }
        | Command::SwarmInstall { .. } => bail!("集群主机需要 Linux"),
        #[cfg(target_os = "linux")]
        Command::Diagnose { output } => {
            return runtime()?.block_on(diagnostics::diagnose(&directory(&state_dir), &output));
        }
        #[cfg(target_os = "linux")]
        Command::Logs { lines } => {
            return runtime()?.block_on(diagnostics::logs(&state_dir, lines));
        }
        #[cfg(target_os = "linux")]
        Command::FreeSpace => return Ok(super::health::free_space(&directory(&state_dir))?),
        #[cfg(not(target_os = "linux"))]
        Command::Diagnose { .. } | Command::Logs { .. } | Command::FreeSpace => {
            bail!("{}", super::i18n::text("clusterDiagnosticsLinux"));
        }
        Command::Backup { to, s3_credentials } => {
            #[cfg(target_os = "linux")]
            {
                ensure!(unsafe { libc::geteuid() } == 0, "请以 root 运行");
                let result = runtime()?.block_on(super::backup::backup(
                    &directory(&state_dir),
                    to.as_deref(),
                    s3_credentials.as_deref(),
                ))?;
                println!("{result}");
                return Ok(());
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (to, s3_credentials);
                bail!("集群主机需要 Linux");
            }
        }
        Command::RecoverAdmin {
            email,
            password_file,
        } => {
            #[cfg(target_os = "linux")]
            {
                ensure!(
                    unsafe { libc::geteuid() } == 0,
                    recovery::message("runner.recoverAdminRoot")
                );
                let password = recovery::admin_password(password_file.as_deref())?;
                runtime()?.block_on(super::backup::recover_admin(
                    &directory(&state_dir),
                    &email,
                    &password,
                ))?;
                println!("{}", recovery::message("runner.recoverAdminDone"));
                return Ok(());
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (email, password_file);
                bail!(recovery::message("runner.recoverAdminLinux"));
            }
        }
        Command::RotateSecrets { confirm_name } => {
            #[cfg(target_os = "linux")]
            {
                ensure!(
                    unsafe { libc::geteuid() } == 0,
                    recovery::message("runner.rotationRoot")
                );
                let confirm_name = match confirm_name {
                    Some(name) => name,
                    None => super::rotation::confirm_from_terminal()?,
                };
                Action::RotateSecrets { confirm_name }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = confirm_name;
                bail!(recovery::message("runner.rotationLinux"));
            }
        }
        Command::Token { minutes, replace } => {
            return token(&directory(&state_dir), minutes, replace);
        }
        Command::Recover { copy } => {
            #[cfg(target_os = "linux")]
            return installation::recover(&state_dir, copy.as_deref());
            #[cfg(not(target_os = "linux"))]
            {
                let _ = copy;
                bail!("集群主机需要 Linux");
            }
        }
        Command::Protect => Action::Protect,
        Command::Failover { machine } => Action::Failover { machine },
        Command::Remove { node, confirm_lost } => Action::Remove {
            id: node,
            confirm_lost,
        },
        Command::RenewCertificates {
            recovery,
            passphrase_file,
        } => {
            return renew(
                &directory(&state_dir),
                recovery.as_deref(),
                passphrase_file.as_deref(),
            );
        }
        Command::SetAddress {
            private_ip,
            public_ip,
            port,
            cluster_port,
            recovery,
        } => {
            ensure!(
                private_ip.is_some()
                    || public_ip.is_some()
                    || port.is_some()
                    || cluster_port.is_some()
                    || recovery.offline.is_some(),
                "{}",
                super::i18n::text("clusterAddressInvalid")
            );
            let parse = |list: Option<String>| -> anyhow::Result<Option<Vec<IpAddr>>> {
                list.map(|list| {
                    if list.is_empty() {
                        return Ok(Vec::new());
                    }
                    list.split(',')
                        .map(|ip| {
                            ip.parse()
                                .context(super::i18n::text("clusterAddressInvalid"))
                        })
                        .collect()
                })
                .transpose()
            };
            return set_address(
                &state_dir,
                recovery,
                addresses::Options {
                    private_ip: parse(private_ip)?,
                    public_ip: parse(public_ip)?,
                    port,
                    cluster_port,
                    domain: None,
                },
            );
        }
        Command::SetDomain { domain, recovery } => {
            return set_address(
                &state_dir,
                recovery,
                addresses::Options {
                    domain,
                    ..Default::default()
                },
            );
        }
        Command::SetCertificate {
            domain,
            certificate,
            private_key,
        } => {
            let read = |path: &Path| -> anyhow::Result<String> {
                use std::io::Read;
                let mut pem = String::new();
                std::fs::File::open(path)?
                    .take(domain::MAX_PEM as u64 + 1)
                    .read_to_string(&mut pem)?;
                ensure!(
                    pem.len() <= domain::MAX_PEM,
                    super::i18n::text("clusterDomainPemTooLarge")
                );
                Ok(pem)
            };
            let request = domain::Request::Upload {
                domain,
                certificate: read(&certificate)?,
                private_key: Secret(read(&private_key)?),
            };
            let answer = runtime()?.block_on(ask(
                &directory(&state_dir),
                &Action::SetCertificate(request),
            ))?;
            if let Some(problem) = answer.problem {
                bail!(problem);
            }
            println!("{}", super::i18n::text("clusterDomainCertificateStaging"));
            return Ok(());
        }
        Command::RecoveryFile {
            command:
                RecoveryCommand::Export {
                    output,
                    passphrase_file,
                },
        } => {
            return recovery::export(&directory(&state_dir), &output, passphrase_file.as_deref());
        }
        Command::Status { json } => {
            status_json = json;
            Action::Status
        }
        Command::Upgrade {
            version,
            offline,
            resume,
            abort,
            confirm_local_backup,
        } => {
            #[cfg(target_os = "linux")]
            return runtime()?.block_on(super::upgrade::run(
                &directory(&state_dir),
                version.as_deref(),
                offline.as_deref(),
                resume,
                abort,
                confirm_local_backup,
            ));
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (version, offline, resume, abort, confirm_local_backup);
                bail!("闆嗙兢鍙敮鎸?Linux 涓绘満");
            }
        }
        Command::Resume => Action::Resume,
        Command::Rollback => Action::Rollback,
    };
    let dir = directory(&state_dir);
    let reading = matches!(action, Action::Status);
    #[cfg(target_os = "linux")]
    let upgrade = if reading {
        super::upgrade::status(&dir)?
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    if !status_json && let Some(upgrade) = &upgrade {
        super::upgrade::print_status(upgrade);
        return Ok(());
    }
    #[cfg(not(target_os = "linux"))]
    let _ = status_json;
    if matches!(action, Action::Failover { .. }) {
        eprintln!("{}", super::i18n::text("runner.switchLoss"));
    }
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
    let mut output = serde_json::to_value(&answer)?;
    #[cfg(target_os = "linux")]
    if let Some(upgrade) = upgrade {
        output["upgrade"] = upgrade;
    }
    #[cfg(target_os = "linux")]
    if reading
        && Store::load(&dir)
            .ok()
            .flatten()
            .is_some_and(|store| store.is_primary(false))
    {
        let status = super::backup::status(&dir)?;
        if status["outside_machine"] != true {
            eprintln!("{}", recovery::message("runner.backupNoExternal"));
        }
        if status["test_restore_overdue"] == true {
            eprintln!("{}", recovery::message("runner.backupDrillOverdue"));
        }
        output["backup"] = status;
    }
    println!("{}", serde_json::to_string_pretty(&output)?);
    match problem {
        Some(problem) => bail!(problem),
        None => Ok(()),
    }
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    Ok(builder.enable_all().build()?)
}

fn start_cluster(
    name: &str,
    root: PathBuf,
    container: bool,
    start: Start,
    replacement: Option<String>,
) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    return installation::start(
        name,
        root,
        start.arguments,
        start.image,
        start.join,
        start.token,
        container || start.foreground,
        start.takeover,
        start
            .restore
            .zip(start.recovery)
            .map(|(source, recovery)| Restore {
                source,
                recovery,
                passphrase_file: start.passphrase_file,
                s3_credentials: start.s3_credentials,
            }),
        replacement,
        start.from_compose.as_deref().map(|path| (path, start.yes)),
    );
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (name, root, container, start, replacement);
        bail!("集群主机需要 Linux");
    }
}

fn token(dir: &Path, minutes: u32, replace: Option<String>) -> anyhow::Result<()> {
    let answer = runtime()?.block_on(ask(
        dir,
        &Action::Token {
            minutes,
            replace: replace.clone(),
        },
    ))?;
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
    let command = replace.map_or_else(|| "start".to_owned(), |old| format!("replace {old}"));
    eprintln!(
        "  ferry cluster {command} --private-ip … --public-ip … --join {} --token <文件或->",
        addresses.join(",")
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn set_address(
    root: &Path,
    offline: OfflineAddress,
    options: addresses::Options,
) -> anyhow::Result<()> {
    use super::i18n::text;
    use std::io::Read;
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "{}",
        text("clusterAddressRoot")
    );
    let dir = directory(root);
    if let Some(table) = offline.offline {
        check_node_state(root)?;
        let operation = lock(root, "operation.lock")?;
        operation
            .try_lock()
            .context(text("clusterAddressPending"))?;
        let running = lock(&dir, "lock")?;
        running.try_lock().context(text("clusterAddressStop"))?;
        let store = Store::load(&dir)?.context(text("clusterAddressMember"))?;
        let recovery = offline
            .recovery
            .as_deref()
            .map(|path| {
                let bundle = recovery::read(path, offline.passphrase_file.as_deref())?;
                ensure!(
                    bundle.cluster_id == store.get().cluster_id,
                    "{}",
                    recovery::message("runner.recoveryClusterMismatch")
                );
                Ok(bundle.authority)
            })
            .transpose()?;
        const MAX_MAP: u64 = 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(table)?
            .take(MAX_MAP + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_MAP,
            "{}",
            text("clusterAddressTable")
        );
        let map = serde_json::from_slice(&bytes).context(text("clusterAddressTable"))?;
        addresses::offline(&store, map, recovery.as_ref())?;
        println!("{}", text("clusterAddressOfflineSaved"));
    } else {
        let answer = runtime()?.block_on(ask(&dir, &Action::SetAddress(options)))?;
        if let Some(problem) = answer.problem {
            bail!(problem);
        }
        println!("{}", text("clusterAddressConfirmed"));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn set_address(_: &Path, _: OfflineAddress, _: addresses::Options) -> anyhow::Result<()> {
    bail!("集群只支持 Linux 主机")
}

fn renew(
    dir: &Path,
    recovery: Option<&Path>,
    passphrase_file: Option<&Path>,
) -> anyhow::Result<()> {
    let recovery = recovery
        .map(|path| -> anyhow::Result<Recovery> {
            let bundle = recovery::read(path, passphrase_file)?;
            let node = Store::load(dir)?
                .context(recovery::message("runner.recoveryNode"))?
                .get();
            ensure!(
                node.cluster_id == bundle.cluster_id,
                recovery::message("runner.recoveryClusterMismatch")
            );
            Ok(bundle.authority)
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

/// From where `start --restore` takes the state of the new cluster.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Restore {
    source: String,
    recovery: PathBuf,
    passphrase_file: Option<PathBuf>,
    s3_credentials: Option<PathBuf>,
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
    println!("{}", recovery::message("runner.recoveryAdvice"));
    let state = parent.to_string_lossy().replace('\'', "'\\''");
    println!("  ferry cluster recovery-file export --state-dir '{state}' --output recovery.ferry");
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
    let authority = node.failover.as_ref().map(|status| &status.record);
    let primary = authority
        .and_then(|record| record.active_copy())
        .map(|copy| copy.member_id.to_string());
    for member in &node.members {
        let role = if authority.is_some_and(|record| record.requires_lease()) {
            if primary.as_deref() == Some(member.id.as_str()) {
                recovery::message("runner.upgradePrimaryLabel")
            } else {
                "服务端"
            }
        } else {
            match member.role {
                MemberRole::Database => "数据库与服务端",
                MemberRole::Server => "服务端",
            }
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
    if node.restoring {
        return Progress::Done;
    }
    judge("集群成员", &node.membership).unwrap_or(Progress::Done)
}

#[cfg(unix)]
const SOCKET: &str = "control.sock";

#[cfg(unix)]
async fn ask(dir: &Path, action: &Action) -> anyhow::Result<Answer> {
    ask_raw(dir, action).await
}

#[cfg(target_os = "linux")]
pub(super) async fn upgrade_host(
    dir: &Path,
    request: super::upgrade::Request,
) -> anyhow::Result<super::upgrade::Reply> {
    ask_raw(dir, &Action::UpgradeHost(request)).await
}

#[cfg(target_os = "linux")]
pub(super) async fn upgrade_consensus(
    dir: &Path,
    action: super::upgrade::ConsensusAction,
) -> anyhow::Result<super::upgrade::Reply> {
    ask_raw(dir, &Action::UpgradeConsensus(action)).await
}

#[cfg(unix)]
async fn ask_raw<T: serde::de::DeserializeOwned>(dir: &Path, action: &Action) -> anyhow::Result<T> {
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
        #[cfg(target_os = "linux")]
        Action::UpgradeHost(_) | Action::UpgradeConsensus(_) => unreachable!(),
        Action::Token { minutes, replace } => {
            return running.token(minutes, replace).await.map(Some);
        }
        Action::Remove { id, confirm_lost } => running.remove(&id, confirm_lost).await?,
        Action::Renew { recovery } => running.renew(recovery.as_ref()).await?,
        Action::SetAddress(options) => running.set_address(options).await?,
        Action::SetCertificate(request) => running.set_domain_certificate(&request).await?,
        Action::RotateSecrets { confirm_name } => {
            #[cfg(target_os = "linux")]
            super::rotation::rotate(running, cluster, &confirm_name).await?;
            #[cfg(not(target_os = "linux"))]
            {
                let _ = confirm_name;
                bail!(recovery::message("runner.rotationLinux"));
            }
        }
        Action::Redeploy => running.redeploy(),
        Action::Protect => {
            #[cfg(target_os = "linux")]
            running.protect().await?;
            #[cfg(not(target_os = "linux"))]
            bail!("集群主机需要 Linux");
        }
        Action::Failover { machine } => running.failover(machine).await?,
        Action::Probe | Action::Status | Action::Resume | Action::Rollback => {}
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
        .take(512 * 1024)
        .read_to_end(&mut request)
        .await?;
    let action = serde_json::from_slice(&request)?;
    #[cfg(target_os = "linux")]
    let action = match action {
        Action::UpgradeConsensus(action) => {
            ensure!(
                stream.peer_cred()?.uid() == 0,
                "{}",
                super::upgrade::message("upgradeRoot")
            );
            let running = cluster
                .running
                .get()
                .context(super::upgrade::message("upgradeNotReady"))?;
            let reply = super::upgrade::consensus_action(&running.store, action).await;
            stream.write_all(&serde_json::to_vec(&reply)?).await?;
            return Ok(());
        }
        Action::UpgradeHost(request) => {
            ensure!(
                stream.peer_cred()?.uid() == 0,
                "{}",
                super::upgrade::message("upgradeRoot")
            );
            let running = cluster
                .running
                .get()
                .context(super::upgrade::message("upgradeNotReady"))?;
            let sender = running.store.get().id;
            let reply = super::upgrade::receive(&running.store, request, &sender).await;
            stream.write_all(&serde_json::to_vec(&reply)?).await?;
            return Ok(());
        }
        other => other,
    };
    #[cfg(target_os = "linux")]
    if matches!(action, Action::RotateSecrets { .. }) && stream.peer_cred()?.uid() != 0 {
        let answer = Answer {
            status: Status::default(),
            node: None,
            problem: Some(recovery::message("runner.rotationRoot").into()),
            token: None,
        };
        stream.write_all(&serde_json::to_vec(&answer)?).await?;
        return Ok(());
    }
    if matches!(action, Action::Probe) {
        ensure!(cluster.running.get().is_some(), "本机没有运行节点程序");
        let answer = Answer {
            status: Status::default(),
            node: None,
            problem: None,
            token: None,
        };
        stream.write_all(&serde_json::to_vec(&answer)?).await?;
        return Ok(());
    }
    let mut token = None;
    let (status, result) = match action {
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

    #[test]
    fn restore_needs_recovery_and_can_only_start_a_new_installation() {
        let args = [
            "ferry",
            "start",
            "--private-ip",
            "10.0.0.1",
            "--restore",
            "/backup",
        ];
        assert!(Cli::try_parse_from(args).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--recovery", "/keys"])).is_ok());
        assert!(
            Cli::try_parse_from(
                args.into_iter()
                    .chain(["--recovery", "/keys", "--token", "join"])
            )
            .is_err()
        );
    }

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
                restoring: false,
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
