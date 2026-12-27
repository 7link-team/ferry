//! This host's part of a Ferry cluster. The server only hands over a plan and
//! reads the status; the plan is kept and carried out here, by one task that
//! depends on no connection.

mod addresses;
#[cfg(target_os = "linux")]
mod backup;
mod certificates;
mod channel;
mod container;
mod database;
mod entry;
mod executor;
mod failover;
mod health;
mod host;
pub(crate) mod i18n;
#[cfg(target_os = "linux")]
mod import;
mod join;
mod journal;
mod link;
pub(crate) mod local;
mod members;
mod node;
mod preflight;
mod recovery;
#[cfg(target_os = "linux")]
mod replica;
#[cfg(target_os = "linux")]
mod rotation;
#[cfg(target_os = "linux")]
mod upgrade;

use anyhow::Context as _;
use ferry_protocol::cluster::{Phase, Plan, Refusal, Status};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

type Reply = oneshot::Sender<(Status, Result<(), String>)>;

enum Command {
    Plan(Box<Plan>, bool, Reply),
    Status(Reply),
    Resume(Reply),
    Rollback(Reply),
}

impl Command {
    /// Where to answer, and which plan the answer is about.
    fn split(self) -> (Reply, Option<(String, u64)>) {
        match self {
            Self::Plan(plan, _, reply) => (reply, Some((plan.cluster_id, plan.generation))),
            Self::Status(reply) | Self::Resume(reply) | Self::Rollback(reply) => (reply, None),
        }
    }
}

#[derive(Clone, Default)]
struct View {
    /// The journal has been read.
    loaded: bool,
    status: Status,
    plan: Option<Arc<Plan>>,
}

impl View {
    fn busy(&self) -> bool {
        matches!(self.status.phase, Some(Phase::Applying | Phase::Reverting))
    }
}

/// What the executor lets others see and ask while it is at work.
struct Shared {
    view: watch::Sender<View>,
    /// Generation whose application is to be undone; 0 for none. Bound to a
    /// generation so that a late request cannot hit the next plan.
    rollback: AtomicU64,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            view: watch::Sender::new(View::default()),
            rollback: AtomicU64::new(0),
        })
    }

    fn publish(&self, status: Status, plan: Option<Arc<Plan>>) {
        self.view.send_if_modified(|view| {
            let changed = view.status != status || !view.loaded;
            *view = View {
                loaded: true,
                status,
                plan,
            };
            changed
        });
    }

    fn status(&self) -> Status {
        self.view.borrow().status.clone()
    }

    fn rollback_asked(&self, generation: u64) -> bool {
        self.rollback.load(Ordering::Acquire) == generation
    }

    fn forget_rollback(&self) {
        self.rollback.store(0, Ordering::Release);
    }
}

/// The way to the executor for the control connection and local commands.
#[derive(Clone)]
pub(crate) struct Cluster {
    commands: mpsc::UnboundedSender<Command>,
    shared: Arc<Shared>,
    supported: bool,
    /// The node this host is, if `cluster start` has made it one.
    node: Option<Arc<node::Store>>,
    running: Arc<OnceLock<node::Running>>,
}

impl Cluster {
    fn new(supported: bool) -> (Self, mpsc::UnboundedReceiver<Command>) {
        let (commands, inbox) = mpsc::unbounded_channel();
        let cluster = Self {
            commands,
            shared: Shared::new(),
            supported,
            node: None,
            running: Default::default(),
        };
        (cluster, inbox)
    }

    /// Starts the executor, which first finishes what an earlier process left.
    /// Cluster hosts are Linux with the runner as a root service: container
    /// files belong to the users of the containers.
    pub(crate) fn start(state_dir: &Path) -> Self {
        #[cfg(target_os = "linux")]
        let supported = unsafe { libc::geteuid() } == 0;
        #[cfg(not(target_os = "linux"))]
        let supported = false;
        let (mut cluster, inbox) = Self::new(supported);
        if supported {
            let (dir, shared) = (directory(state_dir), cluster.shared.clone());
            match own_node(&dir) {
                Ok(node) => cluster.node = node,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::error!(%error, "此主机不能作为集群节点运行");
                }
            }
            let handle = cluster.clone();
            tokio::spawn(async move {
                if let Err(error) = serve(&dir, handle, shared.clone(), inbox).await {
                    let error = format!("集群执行器无法启动：{error:#}");
                    tracing::error!("{error}");
                    let status = Status {
                        error: Some(error),
                        ..Default::default()
                    };
                    shared.publish(status, None);
                }
            });
        }
        cluster
    }

    pub(crate) fn supported(&self) -> bool {
        self.supported
    }

    pub(crate) fn is_node(&self) -> bool {
        self.node.is_some()
    }

    pub(crate) fn watch_share(&self) -> Option<watch::Receiver<Option<ShareGrant>>> {
        self.node.as_ref().map(|node| node.watch_share())
    }

    /// The plan the host has last taken on.
    fn current(&self) -> Option<Arc<Plan>> {
        self.shared.view.borrow().plan.clone()
    }

    /// Takes on a plan, or reports about it if it is the current one. A plan
    /// that is not taken on comes back as `refused`.
    pub(crate) async fn plan(&self, plan: Plan) -> Status {
        self.submit_plan(plan, true).await
    }

    async fn submit_plan(&self, plan: Plan, allow_rollback: bool) -> Status {
        let (cluster_id, generation) = (plan.cluster_id.clone(), plan.generation);
        let refuse = |mut status: Status, reason: &str| {
            status.refused = Some(Refusal {
                cluster_id: cluster_id.clone(),
                generation,
                reason: reason.into(),
            });
            status
        };
        let view = self.shared.view.borrow().clone();
        if view.busy() {
            // The executor answers only between two plans.
            return if view.plan.as_deref() == Some(&plan) {
                view.status
            } else {
                refuse(view.status, "上一个计划仍在执行")
            };
        }
        let answer = self
            .ask(|reply| Command::Plan(Box::new(plan), allow_rollback, reply))
            .await;
        answer.map_or_else(
            |reason| refuse(self.shared.status(), &reason),
            |(status, _)| status,
        )
    }

    /// The outer error means that there is no executor to answer.
    async fn ask(
        &self,
        command: impl FnOnce(Reply) -> Command,
    ) -> Result<(Status, Result<(), String>), String> {
        let missing = "此主机不能运行集群：需要 Linux，且代理以 root 系统服务运行";
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| missing.to_owned())?;
        answer.await.map_err(|_| missing.to_owned())
    }

    /// Resolves with every new status. Only ever changes on a cluster host.
    pub(crate) fn watch(&self) -> Watch {
        let mut changes = self.shared.view.subscribe();
        changes.mark_unchanged();
        Watch(changes)
    }

    /// Waits until no plan is being carried out.
    pub(crate) async fn settled(&self) {
        if self.supported {
            let mut view = self.shared.view.subscribe();
            let _ = view.wait_for(|view| view.loaded && !view.busy()).await;
        }
    }
}

#[derive(Clone)]
pub(crate) struct ShareGrant {
    pub(crate) host: String,
    pub(crate) expires: tokio::time::Instant,
    pub(crate) identity: Arc<()>,
}

/// For local commands, which arrive over a Unix socket.
impl Cluster {
    /// The latest status, checked again unless a plan is being carried out.
    async fn status(&self) -> (Status, Result<(), String>) {
        if self.shared.view.borrow().busy() {
            return (self.shared.status(), Ok(()));
        }
        self.answer(Command::Status).await
    }

    async fn resume(&self) -> (Status, Result<(), String>) {
        if self.shared.view.borrow().busy() {
            return (self.shared.status(), Err("计划正在执行，无需继续".into()));
        }
        self.answer(Command::Resume).await
    }

    /// Undoes a plan that is under way or failed, never a completed one.
    async fn rollback(&self) -> (Status, Result<(), String>) {
        let status = self.shared.status();
        match status.phase {
            Some(Phase::Applying) => {
                self.shared
                    .rollback
                    .store(status.generation, Ordering::Release);
                let mut view = self.shared.view.subscribe();
                let _ = view
                    .wait_for(|view| view.status.phase != Some(Phase::Applying))
                    .await;
                let status = self.shared.status();
                let result = match status.phase {
                    Some(Phase::Committed) => Err("计划已先一步完成，没有退回".into()),
                    _ => Ok(()),
                };
                (status, result)
            }
            Some(Phase::Reverting) => (status, Ok(())),
            _ => self.answer(Command::Rollback).await,
        }
    }

    async fn answer(&self, command: fn(Reply) -> Command) -> (Status, Result<(), String>) {
        let answer = self.ask(command).await;
        answer.unwrap_or_else(|reason| (self.shared.status(), Err(reason)))
    }
}

pub(crate) struct Watch(watch::Receiver<View>);

impl Watch {
    pub(crate) async fn changed(&mut self) -> Status {
        // The sender lives as long as the `Cluster` this came from.
        if self.0.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        self.0.borrow_and_update().status.clone()
    }
}

fn directory(state_dir: &Path) -> PathBuf {
    state_dir.join("cluster")
}

fn own_node(dir: &Path) -> anyhow::Result<Option<Arc<node::Store>>> {
    let Some(store) = node::Store::load(dir)? else {
        return Ok(None);
    };
    let store = Arc::new(store);
    let node = store.get();
    let trust = Arc::downgrade(&store);
    let local = Arc::downgrade(&store);
    let initial = (node.arguments.local_url(), node.local_entry());
    crate::transport::own_server(
        &node.arguments.local_url(),
        move || {
            local.upgrade().map_or_else(
                || initial.clone(),
                |store| {
                    let node = store.get();
                    (node.arguments.local_url(), node.local_entry())
                },
            )
        },
        move || {
            let store = trust.upgrade().context("node has stopped")?;
            store.get().certificates.client()
        },
    )?;
    Ok(Some(store))
}

async fn serve(
    dir: &Path,
    cluster: Cluster,
    shared: Arc<Shared>,
    inbox: mpsc::UnboundedReceiver<Command>,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    // Two runners on one state directory must not both work on the host. The
    // lock ends with the process, however it ends.
    let lock = std::fs::File::create(dir.join("lock"))?;
    while let Err(error) = lock.try_lock() {
        tracing::warn!(%error, "另一个代理进程正在使用集群目录，等待它结束");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let sockets = dir.join("sockets");
    std::fs::create_dir_all(&sockets)?;
    let docker = host::Docker::new(dir, &sockets)?;
    if let Some(store) = cluster.node.clone() {
        let own = node::start(dir, store, docker.clone(), &sockets, cluster.clone())?;
        let _ = cluster.running.set(own);
    }
    #[cfg(unix)]
    local::listen(dir, cluster)?;
    #[cfg(not(unix))]
    drop(cluster);
    executor::Executor::new(dir.to_owned(), docker, shared, Duration::from_secs(1))
        .run(inbox)
        .await;
    Ok(())
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod node_tests;
#[cfg(test)]
mod tests;
