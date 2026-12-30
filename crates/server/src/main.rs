mod accounts;
mod agent_hosts;
mod agents;
mod avatar;
mod conversations;
mod models;
mod platform_tools;
const DEFAULT_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data: blob:; worker-src 'self' blob:; connect-src 'self' blob:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";
mod artifact_store;
mod assets;
mod backup;
mod blueprint;
mod client_updates;
mod cluster;
mod cluster_maintenance;
mod collaboration;
mod compose_import;
mod content_assets;
mod credentials;
mod cron_jobs;
mod dashboard;
mod db;
mod definitions;
mod deployments;
mod entities;
mod error;
mod executions;
mod file_links;
mod geoip;
mod holes;
mod hosts;
mod i18n;
mod lifecycle;
mod lock;
mod maintenance;
mod marketplace;
mod members;
mod migration;
mod monitoring;
mod node;
mod notifications;
mod pipelines;
mod platform_monitor;
mod report_pdf;
mod repositories;
mod resources;
mod restore;
mod scheduler;
mod schema;
mod snowflake;
mod state;
mod templates;
mod terminal_conversations;
mod tokens;
mod upstream;
mod variables;
mod vault;
mod worker;
mod workflows;

use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, delete, get, patch, post},
    serve::ListenerExt,
};
use clap::Parser;
use fs2::FileExt;
use sea_orm::{ConnectOptions, Database};
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tower_http::trace::TraceLayer;

#[derive(Parser)]
#[command(version, about = "Ferry 运维平台服务")]
struct Config {
    #[arg(long, env = "FERRY_DATA_DIR", default_value = "data")]
    data_dir: PathBuf,
    #[arg(long, env = "FERRY_DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    /// Optional shared NATS JetStream cluster transport.
    #[arg(long, env = "FERRY_NATS_URL", hide_env_values = true)]
    nats_url: Option<String>,
    /// Directory containing the local node program's peers.sock and link.sock.
    #[arg(long, env = "FERRY_CLUSTER_LINK")]
    cluster_link: Option<PathBuf>,
    /// Member id assigned by the cluster to this server.
    #[arg(long, env = "FERRY_CLUSTER_MEMBER")]
    cluster_member: Option<String>,
    #[arg(
        long,
        env = "FERRY_CLUSTER_MANAGED",
        default_value_t = false,
        hide = true
    )]
    cluster_managed: bool,
    /// PEM bundle of additional NATS root certificates. Requires TLS.
    #[arg(long, env = "FERRY_NATS_CA_FILE")]
    nats_ca_file: Option<PathBuf>,
    /// PEM client certificate chain for NATS mutual TLS.
    #[arg(long, env = "FERRY_NATS_CERT_FILE", requires = "nats_key_file")]
    nats_cert_file: Option<PathBuf>,
    /// PEM private key for the NATS client certificate.
    #[arg(long, env = "FERRY_NATS_KEY_FILE", requires = "nats_cert_file")]
    nats_key_file: Option<PathBuf>,
    /// Ignore NATS servers that are not in FERRY_NATS_URL, even when a listed
    /// one advertises them.
    #[arg(long, env = "FERRY_NATS_CONFIGURED_ONLY", default_value_t = false)]
    nats_configured_only: bool,
    #[arg(long, env = "FERRY_CLUSTER_NAMESPACE", default_value = "ferry")]
    cluster_namespace: String,
    #[arg(long, env = "FERRY_NATS_REPLICAS", default_value_t = 1)]
    nats_replicas: usize,
    /// Cluster-wide concurrent repository analysis workers (use the same value on every replica).
    #[arg(
        long,
        env = "FERRY_REPOSITORY_ANALYSIS_CONCURRENCY",
        default_value = "1"
    )]
    repository_analysis_concurrency: std::num::NonZeroUsize,
    #[arg(long, env = "FERRY_BIND", default_value = "127.0.0.1:4290")]
    bind: SocketAddr,
    /// Docker/web deployment: no desktop launcher owns this process.
    #[arg(long, env = "FERRY_SERVER_MODE", default_value_t = false)]
    server_mode: bool,
    /// Enable Windows Claude terminal conversations. Set on every Server worker.
    #[arg(long, env = "FERRY_TERMINAL_CONVERSATIONS", default_value_t = false)]
    terminal_conversations: bool,
    #[arg(long, env = "FERRY_SECURE_COOKIE", default_value_t = false)]
    secure_cookie: bool,
    /// Owned desktop sidecar: closing the private stdin pipe drains work and exits.
    #[arg(long, hide = true)]
    desktop_control: bool,
    /// Trusted reverse-proxy networks allowed to supply X-Forwarded-For.
    #[arg(long, env = "FERRY_TRUSTED_PROXIES")]
    trusted_proxies: Option<String>,
    /// Seconds to keep serving after a stop signal while a load balancer moves
    /// traffic away; no new background work is taken meanwhile.
    #[arg(long, env = "FERRY_DRAIN_SECONDS", default_value_t = 0)]
    drain_seconds: u64,
    /// Keep a place in the cluster but do no work: another server on the same
    /// database does it. Two at work need a way to talk to each other.
    #[arg(long, env = "FERRY_STANDBY", default_value_t = false)]
    standby: bool,
    #[arg(
        long,
        env = "FERRY_RESTORE_ISOLATED",
        default_value_t = false,
        hide = true
    )]
    restore_isolated: bool,
    /// Holds the only setup token to accept; by default one is generated.
    #[arg(long, env = "FERRY_SETUP_TOKEN_FILE")]
    setup_token_file: Option<PathBuf>,
    /// Token with which the host this server runs on enrols; that host is
    /// added to the first workspace.
    #[arg(long, env = "FERRY_HOST_TOKEN_FILE")]
    host_token_file: Option<PathBuf>,
    #[arg(long, env = "FERRY_HOST_NAME", requires = "host_token_file")]
    host_name: Option<String>,
    #[arg(long = "client_updates.enabled", env = "CLIENT_UPDATES_ENABLED", default_value_t = true, action = clap::ArgAction::Set)]
    client_updates_enabled: bool,
    #[arg(
        long = "client_updates.channels",
        env = "CLIENT_UPDATES_CHANNELS",
        default_value = "alpha,beta,stable"
    )]
    client_updates_channels: String,
    #[command(subcommand)]
    command: Option<Command>,
}

impl Config {
    fn validate_cluster_options(&self, master_key: bool) -> anyhow::Result<()> {
        let nats = self.nats_url.as_deref().is_some_and(|url| !url.is_empty());
        if self.cluster_link.is_some() {
            anyhow::ensure!(
                !nats,
                "FERRY_CLUSTER_LINK and FERRY_NATS_URL cannot be used together"
            );
            anyhow::ensure!(cfg!(unix), "FERRY_CLUSTER_LINK requires Unix sockets");
            anyhow::ensure!(
                self.cluster_member
                    .as_deref()
                    .is_some_and(|id| !id.is_empty()),
                "FERRY_CLUSTER_LINK requires FERRY_CLUSTER_MEMBER"
            );
            anyhow::ensure!(master_key, "cluster mode requires a shared Vault key");
        }
        Ok(())
    }

    fn nats_settings(&self) -> cluster::nats::Settings<'_> {
        cluster::nats::Settings {
            ca: self.nats_ca_file.as_deref(),
            cert: self.nats_cert_file.as_deref(),
            key: self.nats_key_file.as_deref(),
            configured_only: self.nats_configured_only,
        }
    }
}

/// How long open HTTP requests may still run once all tasks have finished.
const HTTP_DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(clap::Subcommand)]
enum Command {
    /// 服务器本机运维命令（不提供 HTTP 接口）。
    #[command(subcommand)]
    Admin(AdminCommand),
}

#[derive(clap::Subcommand)]
enum AdminCommand {
    #[command(hide = true)]
    ComposeImport {
        #[command(subcommand)]
        action: compose_import::Action,
    },
    Backup {
        #[arg(long)]
        target: String,
        #[arg(long)]
        control: PathBuf,
        #[arg(long, hide = true)]
        id: Option<String>,
        #[arg(long)]
        s3_credentials: Option<PathBuf>,
    },
    VerifyBackup {
        #[arg(long)]
        source: String,
        #[arg(long)]
        control: Option<PathBuf>,
        #[arg(long, requires = "control")]
        stage_objects: bool,
        #[arg(long)]
        check_keys: bool,
        #[arg(long)]
        check_database: bool,
        #[arg(long)]
        s3_credentials: Option<PathBuf>,
    },
    Restore {
        #[arg(long)]
        source: String,
        #[arg(long, required_unless_present = "preserve_cluster")]
        identity_file: Option<PathBuf>,
        #[arg(long, conflicts_with = "identity_file", hide = true)]
        preserve_cluster: bool,
        #[arg(long)]
        node_id: i64,
        #[arg(long)]
        s3_credentials: Option<PathBuf>,
    },
    #[command(hide = true)]
    BackupRecord {
        #[arg(long)]
        target: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        record: PathBuf,
        #[arg(long)]
        s3_credentials: Option<PathBuf>,
    },
    #[command(hide = true)]
    RecoverCopy {
        #[arg(long)]
        identity_file: PathBuf,
        #[arg(long)]
        node_id: i64,
        #[arg(long)]
        old_cluster: String,
    },
    /// 重置账号密码：新密码从标准输入读取一行，并使该账号所有会话失效。
    ResetPassword { email: String },
    /// 重置管理员的密码和二次验证，并退出全部会话。
    RecoverAdministrator {
        email: String,
        #[arg(long, hide = true)]
        machine_name: Option<String>,
    },
    #[command(hide = true)]
    RotateClusterSecrets {
        #[arg(long)]
        input: PathBuf,
    },
    /// 只升级数据库然后退出，供集群在启动副本前执行。
    Migrate {
        /// 仅 MySQL：接管由指定进程留下的未完成升级。
        #[arg(long, value_name = "OWNER")]
        take_over: Option<String>,
        /// 确认该进程已停止，且数据库中没有它留下的语句。
        #[arg(long, requires = "take_over")]
        confirm_stopped: bool,
    },
    #[command(hide = true)]
    CheckSchema {
        /// Fail while the current database contains unresolved worktree index writes.
        #[arg(long)]
        require_drained_worktree_index: bool,
    },
    /// 增加集群 NATS 存储桶的副本数（只升不降），完成后再改各副本的 FERRY_NATS_REPLICAS。
    NatsReplicas {
        /// 目标副本数：1、3 或 5。
        replicas: usize,
        /// 接管由指定进程留下的未完成调整。
        #[arg(long, value_name = "OWNER")]
        take_over: Option<String>,
        /// 确认该进程已停止。
        #[arg(long, requires = "take_over")]
        confirm_stopped: bool,
    },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ferry_server=info,tower_http=info".into()),
        )
        .init();
    let cfg = Config::parse();
    terminal_conversations::configure(cfg.terminal_conversations);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(Box::pin(run(cfg)))
}

async fn run(cfg: Config) -> anyhow::Result<()> {
    if !cfg.cluster_managed || cfg.cluster_link.is_none() || cfg.command.is_some() {
        return Box::pin(serve(cfg, None)).await;
    }

    // A route can reopen while a fresh process is still initializing through
    // an earlier connection. Exit a stalled startup so Docker can restart it.
    let (ready, started) = tokio::sync::oneshot::channel();
    let mut server = Box::pin(serve(cfg, Some(ready)));
    tokio::select! {
        biased;
        result = &mut server => result,
        startup = tokio::time::timeout(std::time::Duration::from_secs(60), started) => {
            if startup.is_err() {
                anyhow::bail!("Managed cluster server did not finish startup within 60 seconds");
            }
            server.await
        }
    }
}

async fn serve(
    mut cfg: Config,
    startup: Option<tokio::sync::oneshot::Sender<()>>,
) -> anyhow::Result<()> {
    let started = || {
        if let Some(startup) = startup {
            let _ = startup.send(());
        }
    };
    let update_channels =
        client_updates::channels(&cfg.client_updates_channels).map_err(anyhow::Error::msg)?;
    let updates = Arc::new(client_updates::Service::new(
        cfg.client_updates_enabled,
        update_channels,
    ));
    // Compose substitutions are empty strings when unset.
    cfg.database_url = cfg.database_url.filter(|v| !v.is_empty());
    if matches!(
        &cfg.command,
        Some(Command::Admin(
            AdminCommand::Backup { .. }
                | AdminCommand::ComposeImport { .. }
                | AdminCommand::VerifyBackup { .. }
                | AdminCommand::Restore { .. }
                | AdminCommand::BackupRecord { .. }
                | AdminCommand::RecoverCopy { .. }
        ))
    ) && let Some(Command::Admin(command)) = cfg.command.take()
    {
        return Box::pin(admin(&cfg, command)).await;
    }

    std::fs::create_dir_all(&cfg.data_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cfg.data_dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if let Some(Command::Admin(command)) = cfg.command.take() {
        return Box::pin(admin(&cfg, command)).await;
    }
    let keys = vault::KeySources::read()?;
    let shared_key = keys.current().is_some();
    cfg.validate_cluster_options(shared_key)?;
    anyhow::ensure!(
        !artifact_store::cluster_selected() || cfg.cluster_link.is_some(),
        "cluster file storage requires Direct"
    );
    node::configure(
        cfg.setup_token_file.take(),
        cfg.host_token_file.as_deref(),
        cfg.host_name.take(),
        std::env::var_os("FERRY_LOCAL_OPERATOR_TOKEN_FILE")
            .as_deref()
            .map(std::path::Path::new),
        cfg.cluster_member
            .as_deref()
            .is_some_and(|id| !id.is_empty()),
        keys.current(),
    )?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(cfg.data_dir.join("server.lock"))?;
    lock.try_lock_exclusive()
        .map_err(|_| anyhow::anyhow!("该数据目录已有服务运行，不能重复启动。"))?;

    let instance_id = instance_id(&cfg.data_dir)?;
    let maintenance_fence = cluster_maintenance::Fence::managed(cfg.cluster_managed);
    if maintenance_fence.closed() {
        if let Ok(url) = std::env::var("FERRY_CLUSTER_MAINTENANCE_DATABASE_URL") {
            cfg.database_url = Some(url);
        }
        let db = connect(&cfg).await?;
        let _database_in_use = Box::pin(schema::start(&db, cfg.cluster_managed)).await?;
        let _vault = vault::Vault::open(&cfg.data_dir, cfg.server_mode)?;
        let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
        started();
        return cluster_maintenance::serve(db, listener, cfg.cluster_member.as_deref()).await;
    }
    let mut db = connect(&cfg).await?;
    let _database_in_use = Box::pin(schema::start(&db, cfg.cluster_managed)).await?;
    maintenance_fence.bound_drain();
    let restore_mark = if cfg.cluster_link.is_some() || cfg.restore_isolated {
        restore::state(&db).await?
    } else {
        None
    };
    anyhow::ensure!(
        !cfg.restore_isolated || restore_mark.is_some(),
        "isolated server has no restore record"
    );
    let restoring = match restore_mark {
        Some((cluster_id, false)) => Some(cluster_id),
        Some((cluster_id, true)) if cfg.restore_isolated => {
            let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
            started();
            return restore::handover(listener, cluster_id).await;
        }
        _ => None,
    };
    let monitor = platform_monitor::Store::default();
    let sql_monitor = monitor.clone();
    db.set_metric_callback(move |info| sql_monitor.record(info));

    if restoring.is_none() {
        workflows::extensions::initialize(
            &cfg.data_dir,
            cfg.nats_url.as_deref().is_some_and(|url| !url.is_empty())
                || cfg.cluster_link.is_some(),
        )?;
    }
    let vault = vault::Vault::open_with(&cfg.data_dir, cfg.server_mode, keys)?;
    let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
    let database_route = cfg
        .cluster_link
        .as_deref()
        .map(cluster::database_route::DatabaseRoute::new);
    let worker = Arc::new(
        worker::Worker::allocate_on_route(&db, &instance_id, database_route.as_deref())
            .await
            .map_err(|error| anyhow::anyhow!("无法分配安全的 worker id，拒绝启动: {error}"))?,
    );
    // Registered first, checked second: an upgrade raises the floor before it
    // looks for registered replicas, so one side always notices the other.
    if let Err(error) = schema::verify(&db).await {
        worker.release(&db).await?;
        return Err(error);
    }
    let (heartbeat_stop, heartbeat_rx) = tokio::sync::watch::channel(false);
    let heartbeat_worker = worker.clone();
    let heartbeat_db = db.clone();
    let heartbeat_task = tokio::spawn(async move {
        if let Err(error) = heartbeat_worker.run(&heartbeat_db, heartbeat_rx).await {
            // Nothing here may be written or finished under a worker ID or a
            // schema that is no longer ours: end like a crash, others recover it.
            tracing::error!(%error, "本进程不能继续使用数据库，服务退出");
            std::process::exit(1);
        }
    });

    if let Some(cluster_id) = restoring {
        let scheduler = scheduler::Handle::for_worker(
            worker.id(),
            worker.boot().to_owned(),
            worker.generator.clone(),
            None,
        );
        scheduler.stop_claiming();
        let state = Arc::new(state::State {
            monitor,
            conversation_changed: Default::default(),
            host_monitor: Default::default(),
            geoip: Default::default(),
            scheduler,
            cluster: None,
            db,
            data_dir: cfg.data_dir.clone(),
            instance_id,
            server_mode: cfg.server_mode,
            secure_cookie: cfg.secure_cookie,
            bind: cfg.bind,
            vault,
            ids: worker.generator.clone(),
        });
        started();
        let result = restore::serve(state.clone(), listener, cluster_id).await;
        let _ = heartbeat_stop.send(true);
        heartbeat_task.await?;
        worker.release(&state.db).await?;
        return result;
    }

    let cluster = match (
        cfg.nats_url.as_deref().filter(|url| !url.is_empty()),
        &cfg.cluster_link,
    ) {
        (_, Some(directory)) => {
            let member = cfg
                .cluster_member
                .as_deref()
                .expect("validated cluster member");
            let route = database_route.clone().expect("configured cluster link");
            match cluster::direct::start(db.clone(), directory, member, route).await {
                Ok(cluster) => Some(cluster),
                Err(error) => {
                    let _ = heartbeat_stop.send(true);
                    heartbeat_task.await?;
                    worker.release(&db).await?;
                    return Err(error);
                }
            }
        }
        (Some(url), _) => {
            anyhow::ensure!(
                cfg.database_url.is_some(),
                "cluster mode requires a shared database URL"
            );
            anyhow::ensure!(shared_key, "cluster mode requires a shared Vault key");
            Some(
                cluster::Cluster::connect_with_options(
                    url,
                    &cfg.cluster_namespace,
                    cfg.nats_replicas,
                    db.clone(),
                    cfg.nats_settings(),
                )
                .await?,
            )
        }
        _ => None,
    };
    if artifact_store::cluster_selected() {
        let opened = match &cluster {
            Some(cluster) => {
                async {
                    if !cfg.standby {
                        members::require_file_activation(
                            &db,
                            cfg.cluster_member.as_deref().unwrap(),
                            database_route.as_deref(),
                        )
                        .await
                        .map_err(|error| anyhow::anyhow!("{}", error.1))?;
                    }
                    cluster.file_store(&cfg.data_dir).await.map(|_| ())
                }
                .await
            }
            None => Err(anyhow::anyhow!("cluster file storage requires Direct")),
        };
        if let Err(error) = opened {
            let _ = heartbeat_stop.send(true);
            heartbeat_task.await?;
            worker.release(&db).await?;
            return Err(error);
        }
    }
    let s: state::AppState = Arc::new(state::State {
        monitor,
        conversation_changed: Default::default(),
        host_monitor: Default::default(),
        geoip: Default::default(),
        scheduler: scheduler::Handle::for_worker(
            worker.id(),
            cluster
                .as_ref()
                .filter(|cluster| cluster.transport_name() == "direct")
                .map_or_else(|| worker.boot().to_owned(), |cluster| cluster.node.clone()),
            worker.generator.clone(),
            cluster.as_ref(),
        ),
        cluster,
        db,
        data_dir: cfg.data_dir.clone(),
        instance_id,
        server_mode: cfg.server_mode,
        secure_cookie: cfg.secure_cookie,
        bind: cfg.bind,
        vault,
        ids: worker.generator.clone(),
    });

    if let Some(files) = s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.stored_files())
    {
        files.start_import(&s);
    }

    if cfg.standby {
        // Counts as a live node that gets no work.
        s.scheduler.stop_claiming();
    }
    worker.describe(&s).await?;
    let monitor_writer = s.monitor.start(&s);
    let metrics_state = s.clone();
    let metrics_worker = worker.clone();
    let mut resource_updates = worker.resource_updates();
    let (metrics_stop, mut metrics_rx) = tokio::sync::watch::channel(false);
    let metrics_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _=metrics_rx.changed()=>break,
                _=resource_updates.changed()=>if metrics_worker.describe(&metrics_state).await.is_err(){tracing::warn!("node resource report unavailable");}
            }
        }
    });
    if cfg.standby {
        // Before anything below, which takes what is unfinished in the
        // database for this server's own.
        started();
        lifecycle::stand_by(&s, &worker, listener, &maintenance_fence).await?;
        let _ = metrics_stop.send(true);
        metrics_task.await?;
        s.monitor.stop();
        monitor_writer.await?;
        let _ = heartbeat_stop.send(true);
        let heartbeat_result = heartbeat_task.await;
        if let Some(cluster) = &s.cluster {
            cluster.finish().await?;
        }
        worker.release(&s.db).await?;
        s.db.clone().close().await?;
        heartbeat_result?;
        return Ok(());
    }
    hosts::runner::recover_updates(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    accounts::platform::prepare(&s).await?;
    maintenance::prepare(&s).await?;
    accounts::workspace::prepare_permissions(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    repositories::monitor::prepare_channels(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    notifications::alerts::prepare_channels(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    notifications::center::prepare(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    repositories::auth::recover(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    repositories::analysis::recover(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    repositories::analysis::insights::recover(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    marketplace::recover(&s)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;

    let (drain, drain_rx) = tokio::sync::watch::channel(false);
    // Before anything below takes queued work for a host.
    hosts::runner::serving();
    let conversation_task = tokio::spawn(conversations::scheduler(s.clone(), drain_rx.clone()));
    let (cluster_stop, cluster_rx) = tokio::sync::watch::channel(false);
    let wake_task = s.cluster.as_ref().map(|cluster| {
        tokio::spawn(
            cluster
                .clone()
                .serve_conversations(s.clone(), cluster_rx.clone()),
        )
    });
    let (cluster_ended, mut cluster_ends) = tokio::sync::watch::channel(false);
    let cluster_task = s.cluster.as_ref().map(|cluster| {
        let serving = tokio::spawn(cluster.clone().serve(s.clone(), cluster_rx));
        let ended = cluster_ended.clone();
        tokio::spawn(async move {
            let result = serving.await;
            ended.send_replace(true);
            result
        })
    });
    let (pipeline_stop, pipeline_rx) = tokio::sync::watch::channel(false);
    let mut pipeline_task = tokio::spawn(pipelines::runs::scheduler(
        s.clone(),
        pipeline_rx,
        drain_rx.clone(),
    ));

    let (deployment_stop, deployment_rx) = tokio::sync::watch::channel(false);
    let deployment_reconciler =
        tokio::spawn(deployments::reconciler::run(s.clone(), drain_rx.clone()));
    let deployment_task = tokio::spawn(deployments::scheduler(
        s.clone(),
        deployment_rx,
        drain_rx.clone(),
    ));
    let (cron_stop, cron_rx) = tokio::sync::watch::channel(false);
    let (workflow_stop, workflow_rx) = tokio::sync::watch::channel(false);
    let workflow_task = tokio::spawn(workflows::run::scheduler(
        s.clone(),
        workflow_rx,
        drain_rx.clone(),
    ));
    let cron_task = tokio::spawn(cron_jobs::scheduler(s.clone(), cron_rx, drain_rx.clone()));
    let marketplace_task = tokio::spawn(marketplace::platform::scheduler(
        s.clone(),
        drain_rx.clone(),
    ));
    let runner_auto_update_task = tokio::spawn(hosts::runner::automatic_updates(
        s.clone(),
        drain_rx.clone(),
    ));
    let scheduler_task = tokio::spawn(scheduler::run(s.clone(), drain_rx.clone()));
    let health_monitor_task = tokio::spawn(monitoring::scheduler(s.clone(), drain_rx.clone()));
    let host_monitor_task = tokio::spawn(hosts::monitor::collect(s.clone(), drain_rx.clone()));
    let hole_monitor_task = tokio::spawn(holes::monitor(s.clone(), drain_rx.clone()));
    let repository_monitor_task = tokio::spawn(repositories::monitor::scheduler(
        s.clone(),
        cfg.repository_analysis_concurrency,
        drain_rx.clone(),
    ));
    let repository_analysis_task = tokio::spawn(repositories::analysis::scheduler(
        s.clone(),
        cfg.repository_analysis_concurrency,
        drain_rx.clone(),
    ));
    let recovery_state = s.clone();
    let mut recovery_stop = drain_rx.clone();
    let recovery_task = tokio::spawn(async move {
        if recovery_state.cluster.is_none() {
            return;
        }
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = recovery_stop.changed() => break,
                _ = tick.tick() => {
                    if !recovery_state.scheduler.claiming() {
                        continue;
                    }
                    tokio::select! {
                        _ = recovery_stop.changed() => break,
                        result = hosts::runner::recover_updates(&recovery_state) => {
                            if let Err(error) = result {
                                tracing::warn!(error=%error.1,"Cannot recover orphaned Runner updates");
                            }
                        }
                    }
                }
            }
        }
    });
    let knowledge_task = tokio::spawn(collaboration::search::indexer(s.clone(), drain_rx.clone()));
    let geoip_task = tokio::spawn(geoip::run(s.clone(), drain_rx.clone()));
    use tracing::instrument::WithSubscriber;
    // Keep transport debug spans out of the provider task, even under RUST_LOG=trace.
    let push_task = tokio::spawn(
        notifications::worker::scheduler(s.clone(), drain_rx.clone())
            .with_subscriber(tracing::Dispatch::none()),
    );
    let alerts_task = tokio::spawn(notifications::alerts::scheduler(s.clone(), drain_rx));

    let access_state = s.clone();

    // Workspace resources all sit under /api/workspaces/{workspace}/..., which
    // is what makes the Scope extractor the only way to obtain a workspace id.
    let workspace_api = workspace_routes();

    let draining = drain.subscribe();
    let trusted_proxies = cfg
        .trusted_proxies
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::parse)
        .collect::<Result<Vec<ipnet::IpNet>, _>>()?;
    let app = Router::new()
        .route("/api/status", get(status))
        .route("/api/ready", get(lifecycle::ready))
        .route("/api/client-updates", get(client_updates::check).layer(axum::Extension(updates)))
        .merge(conversations::external::ingress())
        // A runner is not a browser: it proves itself with the protocol's Hello
        // frame, so these two sit outside the session cookie.
        .route("/api/runners/connect", get(hosts::runner::connect))
        .route("/api/runners/install.sh", get(hosts::runner::install::shell))
        .route("/api/runners/install.ps1", get(hosts::runner::install::powershell))
        .route("/api/runners/install/{target}", get(hosts::runner::install::artifact))
        .route("/api/runners/sessions/{session}", get(hosts::runner::session))
        .merge(members::routes())
        // Generated files shared by expiring, sealed links (e.g. in notifications).
        .merge(file_links::routes())
        // Preview holes are public by token; see docs/design/preview-holes-design.md.
        .route("/holes/{token}", any(holes::serve_root))
        .route("/holes/{token}/", any(holes::serve))
        .route("/holes/{token}/{*rest}", any(holes::serve))
        .route("/api/permissions", get(accounts::workspace::permission_catalogue))
        .route(
            "/api/setup",
            get(accounts::platform::status).post(accounts::platform::initialize),
        )
        .route("/api/platform/users", get(accounts::platform::list_users))
        .route("/api/platform/footer", get(accounts::platform::footer))
        .route(
            "/api/platform/users/{id}",
            get(accounts::platform::get_user).patch(accounts::platform::update_user),
        )
        .route(
            "/api/platform/users/{id}/security",
            get(accounts::platform::user_security).patch(accounts::platform::update_user_security),
        )
        .route(
            "/api/platform/workspaces",
            get(accounts::platform::list_workspaces).post(accounts::platform::create_workspace),
        )
        .route(
            "/api/platform/workspaces/{id}",
            get(accounts::platform::get_workspace).patch(accounts::platform::update_workspace),
        )
        .route(
            "/api/platform/settings/1",
            get(accounts::platform::get_settings).patch(accounts::platform::patch_settings),
        )
        .route("/api/platform/marketplace-sources",get(marketplace::platform::list).post(marketplace::platform::create))
        .route("/api/platform/marketplace-sources/{id}",get(marketplace::platform::get).patch(marketplace::platform::update).delete(marketplace::platform::delete))
        .route("/api/platform/marketplace-sources/{id}/synchronizations",post(marketplace::platform::sync))
        .route("/api/platform/server-nodes",get(accounts::platform::server_nodes))
        .route("/api/platform/monitor/logins",get(accounts::logins::list_platform))
        .route("/api/platform/monitor/sessions",get(accounts::sessions::monitor))
        .route("/api/platform/monitor/geoip",get(geoip::overview))
        .route("/api/platform/monitor/geoip/updates",get(geoip::history::list).post(geoip::update_now))
        .route("/api/platform/monitor/activity",get(accounts::platform::list_activity))
        .route("/api/platform/monitor/scheduler",get(scheduler::api::overview))
        .route("/api/platform/monitor/scheduler/nodes",get(scheduler::api::list_nodes))
        .route("/api/platform/monitor/scheduler/runs",get(scheduler::api::list_runs))
        .route("/api/platform/monitor/scheduler/tasks",get(scheduler::api::list_tasks))
        .route("/api/platform/monitor/scheduler/tasks/builtin/{key}",patch(scheduler::api::update_builtin))
        .route("/api/platform/monitor/scheduler/tasks/builtin/{key}/runs",post(scheduler::api::run_builtin))
        .route("/api/platform/monitor/scheduler/tasks/workspace/{id}",patch(scheduler::api::update_workspace))
        .route("/api/platform/monitor/scheduler/tasks/workspace/{id}/runs",post(scheduler::api::run_workspace))
        .route("/api/platform/monitor/database",get(platform_monitor::database::overview))
        .route("/api/platform/monitor/database/sql/reset",post(platform_monitor::database::reset_sql))
        .route("/api/platform/monitor/database/table",get(platform_monitor::database::table))
        .route("/api/platform/monitor/database/tables",get(platform_monitor::database::tables))
        .route("/api/platform/monitor/redis",get(platform_monitor::cache::overview))
        .route("/api/platform/monitor/nats",get(platform_monitor::nats::overview))
        .route("/api/platform/monitor/usage",get(platform_monitor::usage))
        .route("/api/platform/monitor/files",get(platform_monitor::files))
        .route("/api/platform/monitor/files/catalog",get(platform_monitor::catalog::list))
        .route("/api/platform/monitor/files/catalog/{id}/content",get(platform_monitor::catalog::content))
        .route("/api/monitor/pageview",post(platform_monitor::pageview))
        .route("/api/users", post(accounts::auth::register))
        .route("/api/registration-code", post(accounts::mail::request_code))
        .route("/api/password-reset/code", post(accounts::password::request_code))
        .route(
            "/api/password-reset",
            post(accounts::password::reset).layer(middleware::from_fn_with_state(
                s.clone(),
                |axum::extract::State(s): axum::extract::State<state::AppState>,
                 req: Request,
                 next: Next| async move {
                    accounts::sessions::RESET
                        .scope((s, false), next.run(req))
                        .await
                },
            )),
        )
        .route("/api/platform/mail-test", post(accounts::mail::test))
        .route("/api/sessions", post(accounts::auth::login).delete(accounts::auth::logout))
        .route("/api/sessions/refresh", post(accounts::auth::refresh))
        .route("/api/sessions/challenge", post(accounts::login_guard::challenge))
        .route("/api/sessions/challenge/verify", post(accounts::login_guard::verify))
        .route("/api/sessions/otp", post(accounts::otp::login))
        .route("/api/profile/otp", get(accounts::otp::status).delete(accounts::otp::disable))
        .route("/api/profile/otp/enrollment", post(accounts::otp::enroll))
        .route("/api/profile/otp/enrollment/confirm", post(accounts::otp::confirm))
        .route("/api/profile/otp/recovery-codes", post(accounts::otp::regenerate))
        .route("/api/profile/tokens", get(accounts::api_tokens::list).post(accounts::api_tokens::create))
        .route("/api/profile/tokens/{id}", delete(accounts::api_tokens::revoke))
        .route("/api/profile/sessions", get(accounts::sessions::list).delete(accounts::sessions::revoke_others))
        .route("/api/profile/sessions/{id}", delete(accounts::sessions::revoke))
        .route("/api/profile/logins", get(accounts::logins::list))
        .route("/api/me", get(accounts::auth::me))
        .route("/api/me/preferences", get(accounts::preferences::read).patch(accounts::preferences::update))
        .route(
            "/api/profile/1",
            get(accounts::auth::profile).patch(accounts::auth::update_profile),
        )
        .route("/api/repository-providers/callback",get(repositories::auth::complete))
        .route("/api/repository-events/{id}",post(repositories::monitor::receive).layer(DefaultBodyLimit::disable()))
        .route("/api/workspaces", post(accounts::workspace::create))
        .route("/api/workspace-memberships", post(accounts::workspace::join))
        .nest("/api/workspaces", workspace_api)
        .fallback(assets::serve_configured)
        .layer(axum::Extension(accounts::auth::TrustedProxies(trusted_proxies)))
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(s.clone(), accounts::resource_policy::middleware))
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let access_state = access_state.clone();
            let draining = draining.clone();
            async move {
                // Runner transport must remain available until all steps and cleanup finish.
                if *draining.borrow() && !req.uri().path().starts_with("/api/runners/") {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        i18n::message("server.draining"),
                    )
                        .into_response();
                }
                match holes::dispatch(&access_state, req).await {
                    Ok(req) if notification_path(req.uri().path()) => {
                        guard(req, next)
                            .with_subscriber(tracing::Dispatch::none())
                            .await
                    }
                    Ok(req) => guard(req, next).await,
                    Err(response) => response,
                }
            }
        }))
        // Inside the layers that read no database for these two paths.
        .layer(middleware::from_fn_with_state(s.clone(), |State(s): State<state::AppState>, req: Request, next: Next| async move {
            if s.cluster.as_ref().is_some_and(|cluster| cluster.direct_lost()) {
                return cluster::unavailable().into_response();
            }
            if !req.method().is_safe()
                && s.cluster.as_ref().and_then(|cluster| cluster.database_route())
                    .is_some()
            {
                return error::protected_mutation(next.run(req)).await;
            }
            next.run(req).await
        }))
        .layer(middleware::from_fn_with_state(s.clone(), lifecycle::probes))
        .layer(middleware::from_fn_with_state(maintenance_fence.clone(), cluster_maintenance::gate))
        .layer(middleware::from_fn(i18n::middleware))
        .layer(middleware::from_fn_with_state(s.clone(),platform_monitor::middleware))
        .layer(TraceLayer::new_for_http().make_span_with(|request: &Request| tracing::debug_span!("http", method=%request.method(), path=%if notification_path(request.uri().path()) { std::borrow::Cow::Borrowed("notification") } else { holes::redact(request.uri().path()) })))
        .with_state(s.clone());

    tracing::info!(address=%listener.local_addr()?, "Ferry 服务已启动");
    let (http_stop, http_rx) = tokio::sync::oneshot::channel();
    let (http_close, http_closed) = tokio::sync::watch::channel(false);
    let mut http_task = tokio::spawn(async move {
        axum::serve(
            // Tapping is what gives a custom listener axum's peer address.
            lifecycle::Closable::new(listener, http_closed).tap_io(|_| {}),
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = http_rx.await;
        })
        .await
    });
    started();
    let mut early_result = None;
    // Whether running tasks are interrupted rather than waited for.
    let mut interrupt = false;
    let mut requested = false;
    tokio::select! {
        _ = maintenance_fence.wait() => {}
        result = &mut http_task => early_result = Some(result),
        _ = cluster_ends.wait_for(|ended| *ended) => interrupt = true,
        _ = shutdown() => {
            interrupt = true;
            requested = true;
        }
        _ = desktop_shutdown(cfg.desktop_control) => {
            tracing::info!("桌面服务正在等待执行中的任务完成");
            requested = true;
        }
    }
    let maintaining = maintenance_fence.closed();
    // Take no new work and tell the load balancer and the other nodes so.
    s.scheduler.stop_claiming();
    worker.report();
    if maintaining {
        let _ = cluster_stop.send(true);
    }
    if requested
        && !maintaining
        && cfg.drain_seconds > 0
        && !s
            .cluster
            .as_ref()
            .is_some_and(|cluster| cluster.direct_lost())
    {
        tracing::info!(
            seconds = cfg.drain_seconds,
            "正在等待流量移走，期间照常提供服务"
        );
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(cfg.drain_seconds)) => {}
            result = &mut http_task => early_result = Some(result),
            _ = cluster_ends.wait_for(|ended| *ended) => interrupt = true,
        }
    }
    if interrupt {
        let _ = cron_stop.send(true);
        let _ = deployment_stop.send(true);
        let _ = pipeline_stop.send(true);
        let _ = workflow_stop.send(true);
    }
    let _ = drain.send(true);
    let background = async {
        alerts_task.await?;
        push_task.await?;
        geoip_task.await?;
        knowledge_task.await?;
        host_monitor_task.await?;
        health_monitor_task.await?;
        scheduler_task.await?;
        hole_monitor_task.await?;
        runner_auto_update_task.await?;
        repository_monitor_task.await?;
        repository_analysis_task.await?;
        recovery_task.await?;
        cron_task.await?;
        marketplace_task.await?;
        workflow_task.await?;
        conversation_task.await?;
        deployment_task.await?;
        deployment_reconciler.await?;
        (&mut pipeline_task).await?;
        Ok::<_, tokio::task::JoinError>(())
    };
    let lost_cluster = || async {
        if let Some(cluster) = &s.cluster {
            cluster.wait_for_direct_loss().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let drained = tokio::select! {
        biased;
        _ = lost_cluster() => false,
        result = background => { result?; true }
    };
    if !drained {
        // Abort local work and close the streams without waiting for an
        // unreachable database or for another node to take over.
        let _ = cron_stop.send(true);
        let _ = deployment_stop.send(true);
        let _ = pipeline_stop.send(true);
        let _ = workflow_stop.send(true);
        let _ = http_close.send(true);
        let _ = http_stop.send(());
        pipeline_task.abort();
        let _ = pipeline_task.await;
        return Err(anyhow::anyhow!("direct cluster node lease lost"));
    }
    let _ = http_stop.send(());
    let served = match early_result {
        Some(result) => result?,
        None => match tokio::select! {
            biased;
            _ = lost_cluster() => {
                let _ = http_close.send(true);
                http_task.abort();
                return Err(anyhow::anyhow!("direct cluster node lease lost"));
            }
            result = tokio::time::timeout(HTTP_DRAIN, &mut http_task) => result,
        } {
            Ok(result) => result?,
            Err(_) => {
                tracing::warn!("仍有客户端连接未结束，强制关闭");
                let _ = http_close.send(true);
                match tokio::time::timeout(std::time::Duration::from_secs(1), &mut http_task).await
                {
                    Ok(result) => result?,
                    Err(_) => {
                        http_task.abort();
                        Ok(())
                    }
                }
            }
        },
    };
    let cluster_lost = *cluster_ends.borrow() && !maintaining;
    let _ = cluster_stop.send(true);
    if let Some(task) = wake_task {
        let _ = task.await;
    }
    let coordinated = match cluster_task {
        Some(task) => match task.await? {
            Ok(result) => result.map_err(|error| anyhow::anyhow!("{}", error.1)),
            Err(error) => Err(error.into()),
        },
        None => Ok(()),
    };
    let _ = metrics_stop.send(true);
    metrics_task.await?;
    s.monitor.stop();
    monitor_writer.await?;
    let _ = heartbeat_stop.send(true);
    let heartbeat_result = heartbeat_task.await;
    let released = worker.release(&s.db).await;
    let cluster_released = match &s.cluster {
        Some(cluster) => cluster.finish().await,
        None => Ok(()),
    };
    let closed = s.db.clone().close().await;
    served?;
    coordinated?;
    anyhow::ensure!(!cluster_lost, "集群通信循环意外结束");
    heartbeat_result?;
    released?;
    cluster_released?;
    closed?;
    tracing::info!("服务已安全关闭");
    drop(lock);
    Ok(())
}

/// The configured database, as it stands.
async fn connect(cfg: &Config) -> anyhow::Result<sea_orm::DatabaseConnection> {
    let db = match &cfg.database_url {
        Some(url) => Database::connect(db::utc_options(ConnectOptions::new(url.clone()))).await?,
        None => {
            let path = cfg.data_dir.canonicalize()?.join("ferry.sqlite");
            let mut options = ConnectOptions::new("sqlite://ferry");
            // Statements without their values, only when RUST_LOG asks for `sqlx::query=debug`.
            let statements = tracing::enabled!(target: "sqlx::query", tracing::Level::DEBUG);
            options
                .sqlx_logging(statements)
                .map_sqlx_sqlite_opts(move |o| {
                    o.filename(&path)
                        .create_if_missing(true)
                        .journal_mode(sea_orm::sqlx::sqlite::SqliteJournalMode::Wal)
                        .foreign_keys(true)
                });
            Database::connect(db::utc_options(options)).await?
        }
    };
    Ok(db)
}

/// Operator commands share the database and master key with the server but
/// start no HTTP listener or background work, so they run beside it.
async fn admin(cfg: &Config, command: AdminCommand) -> anyhow::Result<()> {
    let account_or_rotation = match command {
        AdminCommand::ComposeImport { action } => {
            anyhow::ensure!(cfg.database_url.is_some(), "PostgreSQL is required");
            let db = connect(cfg).await?;
            return compose_import::run(&db, &cfg.data_dir, action).await;
        }
        AdminCommand::Backup {
            target,
            control,
            s3_credentials,
            id,
        } => {
            let vault = backup::vault(&cfg.data_dir)?;
            let db = connect(cfg).await?;
            let manifest = backup::create(
                &db,
                &cfg.data_dir,
                &vault,
                &target,
                s3_credentials.as_deref(),
                &control,
                id,
            )
            .await?;
            println!("{}", manifest.report());
            return Ok(());
        }
        AdminCommand::VerifyBackup {
            source,
            control,
            stage_objects,
            check_keys,
            check_database,
            s3_credentials,
        } => {
            let vault = (check_keys || check_database)
                .then(|| backup::vault(&cfg.data_dir))
                .transpose()?;
            let db = if check_database {
                Some(connect(cfg).await?)
            } else {
                None
            };
            let manifest = backup::verify(
                &source,
                s3_credentials.as_deref(),
                control.as_deref(),
                stage_objects,
                vault.as_ref(),
                db.as_ref(),
            )
            .await?;
            println!("{}", manifest.report());
            return Ok(());
        }
        AdminCommand::Restore {
            source,
            identity_file,
            node_id,
            s3_credentials,
            preserve_cluster,
        } => {
            let vault = backup::vault(&cfg.data_dir)?;
            let db = connect(cfg).await?;
            let manifest = if preserve_cluster {
                backup::restore_upgrade(
                    &db,
                    &cfg.data_dir,
                    &source,
                    s3_credentials.as_deref(),
                    node_id,
                    &vault,
                )
                .await?
            } else {
                let identity_file =
                    anyhow::Context::context(identity_file, "missing restore identity")?;
                let identity = serde_json::from_slice(&std::fs::read(identity_file)?)?;
                backup::restore(
                    &db,
                    &cfg.data_dir,
                    &source,
                    s3_credentials.as_deref(),
                    &identity,
                    node_id,
                    &vault,
                )
                .await?
            };
            println!("{}", manifest.report());
            return Ok(());
        }
        AdminCommand::BackupRecord {
            target,
            id,
            record,
            s3_credentials,
        } => {
            return backup::publish_upgrade_record(
                &target,
                s3_credentials.as_deref(),
                &id,
                &record,
            )
            .await;
        }
        AdminCommand::RecoverCopy {
            identity_file,
            node_id,
            old_cluster,
        } => {
            let identity = serde_json::from_slice(&std::fs::read(&identity_file)?)?;
            let vault = backup::vault(&cfg.data_dir)?;
            let db = connect(cfg).await?;
            let missing =
                backup::recover_copy(&db, &cfg.data_dir, &identity, node_id, &old_cluster, &vault)
                    .await?;
            println!("{}", serde_json::to_string(&missing)?);
            return Ok(());
        }
        command @ AdminCommand::ResetPassword { .. } => command,
        command @ (AdminCommand::RecoverAdministrator { .. }
        | AdminCommand::RotateClusterSecrets { .. }) => {
            accounts::admin_cli::require_local_root()?;
            command
        }
        AdminCommand::Migrate {
            take_over,
            confirm_stopped,
        } => {
            vault::KeySources::read()?;
            let db = connect(cfg).await?;
            let request = take_over.map(|owner| schema::TakeOver {
                owner,
                confirmed: confirm_stopped,
            });
            schema::migrate(&db, request).await?;
            println!("数据库已是当前版本。");
            db.close().await?;
            return Ok(());
        }
        AdminCommand::CheckSchema {
            require_drained_worktree_index,
        } => {
            let db = connect(cfg).await?;
            if require_drained_worktree_index {
                conversations::worktrees::verify_index_drained(&db).await?;
            }
            println!("{}", schema::report(&db).await?);
            db.close().await?;
            return Ok(());
        }
        AdminCommand::NatsReplicas {
            replicas,
            take_over,
            confirm_stopped,
        } => {
            let url = cfg
                .nats_url
                .as_deref()
                .filter(|url| !url.is_empty())
                .ok_or_else(|| anyhow::anyhow!("未配置 FERRY_NATS_URL"))?;
            let db = connect(cfg).await?;
            schema::verify(&db).await?;
            let request = take_over.map(|owner| schema::TakeOver {
                owner,
                confirmed: confirm_stopped,
            });
            let names = &cfg.cluster_namespace;
            cluster::replicas::raise(url, names, replicas, &db, cfg.nats_settings(), request)
                .await?;
            println!("所有存储桶已有至少 {replicas} 个同步副本。");
            db.close().await?;
            return Ok(());
        }
    };
    let mut password = String::new();
    if !matches!(
        &account_or_rotation,
        AdminCommand::RotateClusterSecrets { .. }
    ) {
        std::io::stdin().read_line(&mut password)?;
    }
    let password = password.trim_end_matches(['\r', '\n']);
    let vault = vault::Vault::open(&cfg.data_dir, cfg.server_mode)?;
    let db = connect(cfg).await?;
    let _database_in_use = schema::hold(&db).await?;
    let instance_id = instance_id(&cfg.data_dir)?;
    // Its own worker slot: the running server keeps issuing ids meanwhile.
    let database_route = cfg
        .cluster_link
        .as_deref()
        .map(cluster::database_route::DatabaseRoute::new);
    let worker = worker::Worker::allocate_on_route(
        &db,
        &format!("{instance_id}:admin:{}", std::process::id()),
        database_route.as_deref(),
    )
    .await?;
    // Registered first, checked second, like a server.
    if let Err(error) = schema::verify(&db).await {
        worker.release(&db).await?;
        return Err(error);
    }
    let s: state::AppState = Arc::new(state::State {
        monitor: Default::default(),
        conversation_changed: Default::default(),
        host_monitor: Default::default(),
        geoip: Default::default(),
        scheduler: scheduler::Handle::for_worker(
            worker.id(),
            worker.boot().into(),
            worker.generator.clone(),
            None,
        ),
        cluster: None,
        db: db.clone(),
        data_dir: cfg.data_dir.clone(),
        instance_id,
        server_mode: cfg.server_mode,
        secure_cookie: cfg.secure_cookie,
        bind: cfg.bind,
        vault,
        ids: worker.generator.clone(),
    });
    if let AdminCommand::RotateClusterSecrets { input } = &account_or_rotation {
        let result = async {
            let rotation = serde_json::from_slice(&std::fs::read(input)?)?;
            members::rotation::apply(&s, rotation).await
        }
        .await;
        worker.release(&db).await?;
        println!("{}", result?);
        return Ok(());
    }
    let recovering = matches!(
        &account_or_rotation,
        AdminCommand::RecoverAdministrator { .. }
    );
    let outcome = accounts::sessions::RESET
        .scope((s.clone(), true), async {
            match account_or_rotation {
                AdminCommand::RecoverAdministrator {
                    email,
                    machine_name,
                } => {
                    let machine_name = machine_name.unwrap_or_else(worker::hostname);
                    accounts::admin_cli::recover_administrator(&s, &email, password, &machine_name)
                        .await
                }
                AdminCommand::ResetPassword { email } => {
                    accounts::admin_cli::reset_password(&s, &email, password).await
                }
                _ => unreachable!(),
            }
        })
        .await;
    worker.release(&db).await?;
    match outcome.map_err(|error| anyhow::anyhow!("{}", error.1))? {
        accounts::admin_cli::Outcome::Reset if recovering => {
            println!("{}", i18n::message("runner.recoverAdminDone"));
            Ok(())
        }
        accounts::admin_cli::Outcome::NoSuchUser if recovering => {
            eprintln!("{}", i18n::message("runner.recoverAdminMissing"));
            std::process::exit(2);
        }
        accounts::admin_cli::Outcome::Reset => {
            println!("密码已重置，该账号的所有登录会话已失效。");
            Ok(())
        }
        accounts::admin_cli::Outcome::NoSuchUser => {
            eprintln!("找不到该邮箱对应的账号。");
            std::process::exit(2);
        }
    }
}

async fn status(
    axum::extract::State(s): axum::extract::State<state::AppState>,
) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": ferry_protocol::VERSION,
        "instance_id": s.instance_id,
        "server_mode": s.server_mode,
    }))
}

/// A stable identity for this installation, so runners and backups can tell
/// one deployment's data from another's.
fn instance_id(dir: &std::path::Path) -> anyhow::Result<String> {
    let path = dir.join("instance-id");
    match std::fs::read_to_string(&path) {
        Ok(value) => Ok(uuid::Uuid::parse_str(value.trim())?.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            use std::io::Write;
            let value = uuid::Uuid::new_v4().to_string();
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            file.write_all(value.as_bytes())?;
            file.sync_all()?;
            Ok(value)
        }
        Err(error) => Err(error.into()),
    }
}

async fn desktop_shutdown(enabled: bool) {
    if !enabled {
        std::future::pending::<()>().await;
    }
    // A dedicated thread avoids an uncancellable Tokio stdin read delaying runtime exit.
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut byte = [0u8; 1];
        while matches!(std::io::stdin().read(&mut byte), Ok(1..)) {}
        let _ = tx.send(());
    });
    let _ = rx.await;
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install termination handler");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// Request-shape defences that belong in one place rather than per handler:
/// a valid Host, a same-origin check, a header no cross-site form can set,
/// and the response headers.
async fn guard(req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let hostname = host
        .parse::<axum::http::uri::Authority>()
        .map(|a| a.host().to_string())
        .unwrap_or_default();
    if hostname.is_empty() {
        return (StatusCode::FORBIDDEN, i18n::message("guard.host")).into_response();
    }
    let mutating = !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    );
    // A cross-site form can issue a POST but cannot add a custom header, and
    // cannot read the response. Cheaper and harder to get wrong than tokens.
    let provider_event = req.method() == axum::http::Method::POST
        && req
            .uri()
            .path()
            .strip_prefix("/api/repository-events/")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    // Domain previews are dispatched before this console-only guard.
    if mutating
        && !provider_event
        && req
            .headers()
            .get("x-ferry-request")
            .and_then(|v| v.to_str().ok())
            != Some("1")
    {
        return (StatusCode::FORBIDDEN, i18n::message("guard.request")).into_response();
    }
    if let Some(origin) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        && origin != format!("http://{host}")
        && origin != format!("https://{host}")
    {
        return (StatusCode::FORBIDDEN, i18n::message("guard.origin")).into_response();
    }
    let oauth_callback = req.uri().path() == "/api/repository-providers/callback";
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert(
        header::REFERRER_POLICY,
        if oauth_callback {
            "no-referrer"
        } else {
            "same-origin"
        }
        .parse()
        .unwrap(),
    );
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(DEFAULT_CSP.parse().unwrap());
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert("no-store".parse().unwrap());
    response
}

/// Picks the way to reach a host. The only place that chooses, so a third kind
/// of connection is one more arm here and no change to any caller.
pub async fn channel_open(
    s: &state::AppState,
    host: &hosts::remote::Host,
) -> error::Result<Box<dyn hosts::channel::HostChannel>> {
    members::ownership::check_host(
        &s.db,
        host.id,
        host.workspace_id,
        members::ownership::via_token(),
    )
    .await?;
    let timezone = match hosts::channel::execution_timezone() {
        Some(frozen) => frozen,
        None => accounts::workspace::business_timezone(&s.db, host.workspace_id)
            .await?
            .map(|zone| zone.name().to_owned()),
    };
    let mut channel = match host.connection.as_str() {
        "ssh" => hosts::ssh::open(s, host).await,
        "runner" => hosts::runner::open(s, host).await,
        #[cfg(test)]
        "fake" => hosts::fake::open(host),
        _ => Err(error::ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            i18n::Message::new("host.connectionUnknown"),
        )),
    }?;
    channel.set_timezone(timezone)?;
    Ok(channel)
}

fn notification_path(path: &str) -> bool {
    path == "/api/platform/settings/1"
        || path.starts_with("/api/workspaces/")
            && [
                "/push-devices/",
                "/push-events/",
                "/push-capabilities",
                "/notification-inbox",
                "/notification-preferences/",
                "/notification-push-deliveries",
            ]
            .iter()
            .any(|part| path.contains(*part))
}

/// Shared by authenticated HTTP and permission-scoped Agent tools.
fn workspace_routes() -> Router<state::AppState> {
    let workspace_api = Router::new()
        .route(
            "/{workspace}/push-capabilities",
            get(notifications::devices::capabilities),
        )
        .route(
            "/{workspace}/push-devices/{installation_id}",
            get(notifications::devices::get)
                .put(notifications::devices::put)
                .delete(notifications::devices::delete),
        )
        .route(
            "/{workspace}/push-events/{event_id}",
            get(notifications::devices::event),
        )
        .route(
            "/{workspace}/notification-preferences/1",
            get(notifications::preferences::get).put(notifications::preferences::put),
        )
        .route(
            "/{workspace}/notification-inbox",
            get(notifications::inbox::list),
        )
        .route(
            "/{workspace}/notification-inbox/{id}",
            get(notifications::inbox::detail).delete(notifications::inbox::delete),
        )
        .route(
            "/{workspace}/notification-inbox-count/1",
            get(notifications::inbox::count),
        )
        .route(
            "/{workspace}/notification-inbox-reads",
            post(notifications::inbox::reads),
        )
        .route(
            "/{workspace}/notification-push-deliveries",
            get(notifications::records::list),
        )
        .route(
            "/{workspace}/notification-push-deliveries/{id}",
            get(notifications::records::detail),
        )
        .route(
            "/{workspace}/code-insights",
            get(repositories::analysis::insights::list)
                .post(repositories::analysis::insights::create),
        )
        .route(
            "/{workspace}/code-insights/{id}",
            get(repositories::analysis::insights::get)
                .patch(repositories::analysis::insights::update)
                .delete(repositories::analysis::insights::delete),
        )
        .route(
            "/{workspace}/code-insights/{id}/sync",
            post(repositories::analysis::insights::retry),
        )
        .route(
            "/{workspace}/code-insights/{id}/reports/{kind}",
            get(repositories::analysis::insight_report),
        )
        .route(
            "/{workspace}/code-connections/{id}/analysis",
            get(repositories::analysis::get).patch(repositories::analysis::update),
        )
        .route(
            "/{workspace}/code-connection-analyses/{id}",
            get(repositories::analysis::flat_get),
        )
        .route(
            "/{workspace}/code-connections/{id}/analysis-runs",
            post(repositories::analysis::retry),
        )
        .route(
            "/{workspace}/code-contributions/{kind}",
            get(repositories::analysis::report),
        )
        .route(
            "/{workspace}/repository-providers/{provider}/connections",
            post(repositories::auth::connect_token),
        )
        .route(
            "/{workspace}/repository-providers/{provider}/repositories",
            get(repositories::auth::browse_repositories),
        )
        .route(
            "/{workspace}/code-connections",
            get(repositories::auth::list_connections).post(repositories::auth::create_connection),
        )
        .route(
            "/{workspace}/code-connections/{id}",
            get(repositories::auth::get_connection)
                .patch(repositories::auth::update_connection)
                .delete(repositories::auth::delete_connection),
        )
        .route(
            "/{workspace}/code-connections/{id}/repositories",
            get(repositories::auth::connection_repositories),
        )
        .route(
            "/{workspace}/code-connection-monitors/{id}",
            get(repositories::monitor::get).patch(repositories::monitor::update),
        )
        .route(
            "/{workspace}/code-connection-monitors/{id}/notification-previews",
            post(repositories::monitor::notification_preview),
        )
        .route(
            "/{workspace}/code-connection-monitors/{id}/notification-tests",
            post(repositories::monitor::notification_test),
        )
        .route(
            "/{workspace}/code-connections/{id}/events",
            get(repositories::monitor::history),
        )
        .route(
            "/{workspace}/repository-events",
            get(repositories::monitor::workspace_history),
        )
        .route(
            "/{workspace}/repository-events/{id}",
            get(repositories::monitor::event),
        )
        .route(
            "/{workspace}/code-connections/{id}/branches",
            get(repositories::auth::connection_branches),
        )
        .route(
            "/{workspace}/repository-providers",
            get(repositories::auth::list),
        )
        .route(
            "/{workspace}/repository-providers/{provider}/authorizations",
            post(repositories::auth::start),
        )
        .route(
            "/{workspace}/marketplace-sources",
            get(marketplace::list_sources).post(marketplace::create_source),
        )
        .route(
            "/{workspace}/marketplace-sources/{id}",
            get(marketplace::get_source)
                .patch(marketplace::update_source)
                .delete(marketplace::delete_source),
        )
        .route(
            "/{workspace}/marketplace-sources/{id}/synchronizations",
            post(marketplace::sync),
        )
        .route("/{workspace}/marketplace", get(marketplace::list))
        .route("/{workspace}/marketplace/{id}", get(marketplace::get))
        .route(
            "/{workspace}/marketplace/{id}/installations",
            post(marketplace::install),
        )
        .route(
            "/{workspace}/notification-channels",
            get(notifications::center::list).post(notifications::center::create),
        )
        .route(
            "/{workspace}/notification-channels/{id}",
            get(notifications::center::get)
                .patch(notifications::center::update)
                .delete(notifications::center::delete),
        )
        .route(
            "/{workspace}/notification-templates",
            get(notifications::center::list_templates).post(notifications::center::create_template),
        )
        .route(
            "/{workspace}/notification-templates/{id}",
            get(notifications::center::get_template)
                .patch(notifications::center::update_template)
                .delete(notifications::center::delete_template),
        )
        .route(
            "/{workspace}/notification-deliveries",
            get(notifications::center::list_deliveries),
        )
        .route(
            "/{workspace}/notification-deliveries/{id}",
            get(notifications::center::get_delivery),
        )
        .route(
            "/{workspace}/notification-channels/{id}/webhook-reveals",
            post(notifications::center::reveal_webhook),
        )
        .route(
            "/{workspace}/notification-channels/{id}/tests",
            post(notifications::center::test),
        )
        .route(
            "/{workspace}/notification-channels/{id}/previews",
            post(notifications::center::preview),
        )
        .route(
            "/{workspace}/notification-channels/{id}/deliveries",
            post(notifications::center::send),
        )
        .route(
            "/{workspace}/alert-rules",
            get(notifications::alerts::list).post(notifications::alerts::create),
        )
        .route(
            "/{workspace}/alert-rules/{id}",
            get(notifications::alerts::get)
                .patch(notifications::alerts::update)
                .delete(notifications::alerts::delete),
        )
        .route(
            "/{workspace}/alert-events",
            get(notifications::alerts::history),
        )
        .route(
            "/{workspace}/alert-events/{id}",
            get(notifications::alerts::detail),
        )
        .route(
            "/{workspace}/cron-jobs",
            get(cron_jobs::list).post(cron_jobs::create),
        )
        .route(
            "/{workspace}/cron-jobs/{id}",
            get(cron_jobs::get)
                .patch(cron_jobs::update)
                .delete(cron_jobs::delete),
        )
        .route("/{workspace}/cron-jobs/{id}/runs", post(cron_jobs::run_now))
        .route("/{workspace}/cron-jobs/{id}/runs", get(cron_jobs::history))
        .route("/{workspace}/cron-runs", get(cron_jobs::list_runs))
        .route("/{workspace}/cron-runs/{id}", get(cron_jobs::get_run))
        .route(
            "/{workspace}/cron-runs/{id}/acknowledgements",
            post(cron_jobs::acknowledge),
        )
        .merge(agents::routes())
        .merge(holes::routes())
        .merge(monitoring::routes())
        .merge(models::routes())
        .merge(conversations::routes())
        .merge(terminal_conversations::api::routes())
        .route("/{workspace}/preferences", get(maintenance::preferences))
        .route(
            "/{workspace}/workspace-settings/{id}",
            get(accounts::workspace::timezone::read).patch(accounts::workspace::timezone::update),
        )
        .route(
            "/{workspace}/settings/categories",
            get(maintenance::setting_categories),
        )
        .route(
            "/{workspace}/dictionaries/categories",
            get(maintenance::dictionary_categories),
        )
        .route(
            "/{workspace}/settings",
            get(maintenance::list_settings).post(maintenance::create_setting),
        )
        .route(
            "/{workspace}/settings/{id}",
            get(maintenance::get_setting)
                .patch(maintenance::update_setting)
                .delete(maintenance::delete_setting),
        )
        .route(
            "/{workspace}/dictionaries",
            get(maintenance::list_dictionaries).post(maintenance::create_dictionary),
        )
        .route(
            "/{workspace}/dictionaries/{id}",
            get(maintenance::get_dictionary)
                .patch(maintenance::update_dictionary)
                .delete(maintenance::delete_dictionary),
        )
        .route(
            "/{workspace}/variables",
            get(variables::list).post(variables::create),
        )
        .route(
            "/{workspace}/variables/{id}",
            get(variables::get)
                .patch(variables::update)
                .delete(variables::remove),
        )
        .route(
            "/{workspace}/variables/{id}/disclosures",
            post(variables::reveal),
        )
        .route(
            "/{workspace}/deployment-revisions/{id}",
            get(deployments::revision_get),
        )
        .route(
            "/{workspace}/deployment-capabilities",
            post(deployments::capabilities),
        )
        .route(
            "/{workspace}/deployments",
            get(deployments::list).post(deployments::create),
        )
        .route(
            "/{workspace}/deployment-placements",
            post(deployments::placement),
        )
        .route(
            "/{workspace}/deployments/{id}",
            get(deployments::get)
                .patch(deployments::update)
                .delete(deployments::remove),
        )
        .route(
            "/{workspace}/deployment-revisions",
            get(deployments::revision_list),
        )
        .route(
            "/{workspace}/deployments/{id}/revisions",
            get(deployments::revisions_for_deployment),
        )
        .route(
            "/{workspace}/deployments/{id}/events",
            get(deployments::events::list),
        )
        .route(
            "/{workspace}/deployments/{id}/renderings",
            post(deployments::render),
        )
        .route(
            "/{workspace}/deployments/{id}/previews",
            post(deployments::preview),
        )
        .route(
            "/{workspace}/deployments/{id}/executions",
            post(deployments::apply),
        )
        .route(
            "/{workspace}/deployments/{id}/rollbacks",
            post(deployments::rollback),
        )
        .route(
            "/{workspace}/deployments/{id}/acknowledgements",
            post(deployments::acknowledge),
        )
        .route(
            "/{workspace}/deployments/{id}/instances/{role}/{index}/acknowledgements",
            post(deployments::reconciler::acknowledge_instance),
        )
        .route(
            "/{workspace}/deployments/{id}/instances/{role}/{index}/replace",
            post(deployments::replace::replace),
        )
        .route(
            "/{workspace}/pipelines/{id}/runs",
            post(pipelines::runs::trigger),
        )
        .route(
            "/{workspace}/config-templates",
            get(templates::configs::list).post(templates::configs::create),
        )
        .route(
            "/{workspace}/config-templates/{id}",
            get(templates::configs::get)
                .patch(templates::configs::update)
                .delete(templates::configs::delete),
        )
        .route(
            "/{workspace}/config-templates/{id}/renderings",
            post(templates::configs::render),
        )
        .route(
            "/{workspace}/pipeline-artifacts",
            get(pipelines::artifacts::list),
        )
        .route(
            "/{workspace}/pipeline-artifacts/{id}/content",
            get(pipelines::artifacts::download),
        )
        .route(
            "/{workspace}/pipeline-groups",
            get(pipelines::contexts::groups::list).post(pipelines::contexts::groups::create),
        )
        .route(
            "/{workspace}/pipeline-groups/ordering",
            axum::routing::patch(pipelines::contexts::reorder_groups),
        )
        .route(
            "/{workspace}/pipeline-groups/{id}",
            get(pipelines::contexts::groups::get)
                .patch(pipelines::contexts::groups::update)
                .delete(pipelines::contexts::groups::remove),
        )
        .route(
            "/{workspace}/pipeline-environments",
            get(pipelines::contexts::environments::list)
                .post(pipelines::contexts::environments::create),
        )
        .route(
            "/{workspace}/pipeline-environments/{id}",
            get(pipelines::contexts::environments::get)
                .patch(pipelines::contexts::environments::update)
                .delete(pipelines::contexts::environments::remove),
        )
        .route("/{workspace}/pipeline-runs", get(pipelines::runs::list))
        .route("/{workspace}/pipeline-runs/{id}", get(pipelines::runs::get))
        .route(
            "/{workspace}/pipeline-runs/{id}/logs",
            get(pipelines::runs::log_list),
        )
        .route(
            "/{workspace}/pipeline-runs/{id}/cancellations",
            post(pipelines::runs::cancel),
        )
        .route(
            "/{workspace}/pipeline-runs/{id}/jobs/{key}/approvals",
            post(pipelines::runs::approve),
        )
        .route(
            "/{workspace}/app-templates",
            get(templates::apps::list).post(templates::apps::create),
        )
        .route(
            "/{workspace}/app-templates/{id}",
            get(templates::apps::get)
                .patch(templates::apps::update)
                .delete(templates::apps::delete),
        )
        .route(
            "/{workspace}/app-templates/{id}/renderings",
            post(templates::apps::render),
        )
        .route(
            "/{workspace}/pipeline-templates",
            get(templates::pipelines::list).post(templates::pipelines::create),
        )
        .route(
            "/{workspace}/pipeline-templates/{id}",
            get(templates::pipelines::get)
                .patch(templates::pipelines::update)
                .delete(templates::pipelines::delete),
        )
        .route(
            "/{workspace}/pipeline-templates/{id}/renderings",
            post(templates::pipelines::render),
        )
        .route("/{workspace}/dashboard", get(hosts::dashboard))
        .route(
            "/{workspace}/dashboard/statistics",
            get(dashboard::statistics),
        )
        .route(
            "/{workspace}/roles",
            get(accounts::workspace_admin::roles).post(accounts::workspace_admin::create_role),
        )
        .route(
            "/{workspace}/roles/{id}",
            get(accounts::workspace_admin::get_role)
                .patch(accounts::workspace_admin::update_role)
                .delete(accounts::workspace_admin::delete_role),
        )
        .route(
            "/{workspace}/members",
            get(accounts::workspace_admin::members),
        )
        .route(
            "/{workspace}/members/invitation",
            get(accounts::workspace_admin::invitation)
                .post(accounts::workspace_admin::rotate_invitation),
        )
        .route(
            "/{workspace}/members/role-options",
            get(accounts::workspace_admin::role_options),
        )
        .route(
            "/{workspace}/members/invitation-emails",
            post(accounts::workspace_admin::email_invitation),
        )
        .route(
            "/{workspace}/members/{id}",
            get(accounts::workspace_admin::get_member)
                .patch(accounts::workspace_admin::update_member)
                .delete(accounts::workspace_admin::delete_member),
        )
        .route("/{workspace}/activity", get(hosts::list_activity))
        .route(
            "/{workspace}/node-groups",
            get(hosts::list_groups).post(hosts::create_group),
        )
        .route(
            "/{workspace}/node-groups/ordering",
            axum::routing::patch(hosts::reorder_groups),
        )
        .route(
            "/{workspace}/node-groups/{id}",
            get(hosts::get_group)
                .patch(hosts::update_group)
                .delete(hosts::delete_group),
        )
        .route(
            "/{workspace}/nodes",
            get(hosts::list_hosts)
                .post(hosts::create_host)
                .delete(hosts::bulk_delete_hosts),
        )
        .route(
            "/{workspace}/nodes/{id}",
            get(hosts::get_host)
                .patch(hosts::update_host)
                .delete(hosts::delete_host),
        )
        .route(
            "/{workspace}/nodes/{id}/connection-tests",
            post(hosts::remote::test_connection),
        )
        .route(
            "/{workspace}/nodes/{id}/host-key-checks",
            post(hosts::host_key::check),
        )
        .route(
            "/{workspace}/nodes/{id}/host-key",
            axum::routing::put(hosts::host_key::trust),
        )
        .route("/{workspace}/nodes/{id}/metrics", get(hosts::monitor::read))
        .route(
            "/{workspace}/nodes/{id}/file-tools",
            get(workflows::agent_files::host_tools),
        )
        .route(
            "/{workspace}/nodes/{id}/file-systems",
            get(hosts::remote::file_systems),
        )
        .route(
            "/{workspace}/nodes/{id}/terminal-sessions",
            get(hosts::remote::terminal),
        )
        .route(
            "/{workspace}/nodes/{id}/commands",
            post(hosts::remote::execute_command),
        )
        .route(
            "/{workspace}/nodes/{id}/files",
            get(hosts::remote::list_dir)
                .post(hosts::remote::create_entry)
                .delete(hosts::remote::delete_file),
        )
        .route(
            "/{workspace}/nodes/{id}/files/content",
            // The global JSON limit must not apply here: an upload is streamed
            // straight to the host and is never held in memory, so capping it
            // at the body limit would cap every file at 256 KiB.
            get(hosts::remote::download)
                .put(hosts::remote::upload)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/nodes/{id}/files/permissions",
            axum::routing::patch(hosts::remote::set_file_permissions),
        )
        .route(
            "/{workspace}/runner-tokens",
            post(hosts::runner::create_token),
        )
        .route(
            "/{workspace}/runner-tokens/{id}",
            get(hosts::runner::token_status),
        )
        .route(
            "/{workspace}/nodes/{id}/connection-credentials",
            get(hosts::runner::connection_command).post(hosts::runner::reset_connection_command),
        )
        .route(
            "/{workspace}/nodes/{id}/runner-updates",
            get(hosts::runner::update_status).post(hosts::runner::start_update),
        )
        .route(
            "/{workspace}/pipelines",
            get(pipelines::list)
                .post(pipelines::create)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/workflows",
            get(workflows::list)
                .post(workflows::create)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/workflows/{id}",
            get(workflows::get)
                .patch(workflows::update)
                .delete(workflows::remove)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/workflows/{id}/revisions",
            get(workflows::revisions),
        )
        .route(
            "/{workspace}/workflows/{id}/executions",
            get(workflows::run::list).post(workflows::run::create),
        )
        .route(
            "/{workspace}/workflow-executions/{id}",
            get(workflows::run::get),
        )
        .route(
            "/{workspace}/workflow-executions/{id}/cancellations",
            post(workflows::run::cancel),
        )
        .route(
            "/{workspace}/workflow-executions/{id}/node-runs/{node}/output",
            get(workflows::run::node_output),
        )
        .route(
            "/{workspace}/workflow-executions/{id}/node-runs/{node}/data",
            get(workflows::run::node_data),
        )
        .route(
            "/{workspace}/workflow-executions/{id}/node-runs",
            get(workflows::run::node_runs),
        )
        .route(
            "/{workspace}/workflows/{id}/expression-previews",
            post(workflows::preview).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/workflows/{id}/owner-transfers",
            post(workflows::transfer),
        )
        .route(
            "/{workspace}/workflows/{id}/publications",
            get(workflows::publication::list).post(workflows::publication::create),
        )
        .route(
            "/{workspace}/workflows/{id}/unpublication",
            post(workflows::publication::unpublish),
        )
        .route(
            "/{workspace}/workflows/{id}/revisions/{revision}",
            get(workflows::revision),
        )
        .route(
            "/{workspace}/workflow-groups",
            get(pipelines::contexts::workflow_groups::list)
                .post(pipelines::contexts::workflow_groups::create),
        )
        .route(
            "/{workspace}/workflow-groups/ordering",
            axum::routing::patch(pipelines::contexts::reorder_workflow_groups),
        )
        .route(
            "/{workspace}/pipelines/{id}/owner-transfers",
            post(pipelines::transfer),
        )
        .route(
            "/{workspace}/pipelines/{id}/acl",
            get(definitions::access::pipeline::list).post(definitions::access::pipeline::create),
        )
        .route(
            "/{workspace}/pipelines/{id}/acl/{grant}",
            delete(definitions::access::pipeline::remove),
        )
        .route(
            "/{workspace}/pipeline-groups/{id}/acl",
            get(definitions::access::pipeline_groups::list)
                .post(definitions::access::pipeline_groups::create),
        )
        .route(
            "/{workspace}/pipeline-groups/{id}/acl/{grant}",
            delete(definitions::access::pipeline_groups::remove),
        )
        .route(
            "/{workspace}/workflows/{id}/acl",
            get(definitions::access::workflow::list).post(definitions::access::workflow::create),
        )
        .route(
            "/{workspace}/workflows/{id}/acl/{grant}",
            delete(definitions::access::workflow::remove),
        )
        .route(
            "/{workspace}/workflow-groups/{id}/acl",
            get(definitions::access::groups::list).post(definitions::access::groups::create),
        )
        .route(
            "/{workspace}/workflow-groups/{id}/acl/{grant}",
            delete(definitions::access::groups::remove),
        )
        .route(
            "/{workspace}/workflow-groups/{id}",
            get(pipelines::contexts::workflow_groups::get)
                .patch(pipelines::contexts::workflow_groups::update)
                .delete(pipelines::contexts::workflow_groups::remove),
        )
        .route(
            "/{workspace}/pipelines/{id}/revisions",
            get(definitions::pipeline_list),
        )
        .route(
            "/{workspace}/pipelines/{id}/revisions/{revision}",
            get(definitions::pipeline_get),
        )
        .route(
            "/{workspace}/pipelines/{id}",
            get(pipelines::get)
                .patch(pipelines::update)
                .delete(pipelines::remove)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/repositories",
            get(repositories::list).post(repositories::create),
        )
        .route(
            "/{workspace}/repositories/{id}",
            get(repositories::get)
                .patch(repositories::update)
                .delete(repositories::remove),
        )
        .route(
            "/{workspace}/credentials",
            get(credentials::list).post(credentials::create),
        )
        .route(
            "/{workspace}/credentials/{id}",
            get(credentials::get)
                .patch(credentials::update)
                .delete(credentials::remove),
        )
        .route(
            "/{workspace}/tags",
            get(hosts::list_tags).post(hosts::create_tag),
        )
        .route(
            "/{workspace}/tags/{id}",
            get(hosts::get_tag)
                .patch(hosts::update_tag)
                .delete(hosts::delete_tag),
        );

    let workspace_api = workspace_api
        .merge(resources::transfers::routes())
        .merge(maintenance::files::routes())
        .merge(workflows::media::routes())
        .merge(workflows::ai::routes())
        .merge(workflows::integration::routes())
        .merge(collaboration::routes())
        .fallback(|| async { error::ApiError::missing() });
    workspace_api.layer(axum::middleware::from_fn(
        members::ownership::credential_context,
    ))
}

#[cfg(test)]
mod cluster_option_tests {
    use super::*;

    #[test]
    fn terminal_conversations_can_be_enabled_at_startup() {
        let cfg = Config::parse_from(["server", "--terminal-conversations"]);
        assert!(cfg.terminal_conversations);
    }

    #[test]
    fn refuses_mixed_cluster_transports() {
        let mut cfg = Config::parse_from(["server"]);
        cfg.nats_url = Some("nats://localhost".to_owned());
        cfg.cluster_link = Some(PathBuf::from("links"));
        cfg.cluster_member = Some("1".to_owned());
        let error = cfg.validate_cluster_options(true).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("FERRY_CLUSTER_LINK and FERRY_NATS_URL")
        );
    }
}
