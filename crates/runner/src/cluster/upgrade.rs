//! The database host coordinates. Each worker owns its own durable fence, plan
//! and observations through the same host service it runs during normal use.
mod state;

use super::{
    backup,
    channel::{Peers, Purpose},
    container::{self, Spec},
    database,
    failover::{self, MaintenanceFence},
    host::{Docker, Host, docker, inspect},
    journal::{self, Journal, Stage, Volume},
    local,
    node::{self, Image, Node, Store},
};
use crate::{
    service::supervisor::node as launcher,
    update::{ClusterRelease, Installed},
};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::{Phase, Plan, Ready, Role, members::Member, verdict::UpgradeSummary};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use state::{Fence, Progress, Step};
use std::{
    collections::BTreeMap,
    fs::{File, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const RECORD: &str = "upgrade.json";
const HOST_RECORD: &str = "upgrade-host.json";
const MARKER: &str = "maintenance";
const SQL_FENCE: &str = "upgrade-sql.closed";
pub(super) const ADMIN_SOCKET: &str = "admin";
pub(super) const CHECK_SOCKET: &str = "maintenance-check";
const DATABASE_HOLD: &str = "upgrade-database.hold";
const REBUILD: &str = "upgrade-replicas.json";
const QUICK: Duration = Duration::from_secs(30);
const RUN: Duration = Duration::from_secs(120);
const MIGRATOR: &str = "ferry-cluster-schema";
const MIGRATION_OPERATION: &str = "ferry.upgrade";
const ACTIONS_LOCK: &str = "upgrade-actions.lock";

pub(super) fn message(key: &str) -> &'static str {
    super::recovery::message(&format!("runner.{key}"))
}

fn read<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(journal::decode(&bytes)?)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn save(dir: &Path, name: &str, data: &impl Serialize) -> anyhow::Result<()> {
    journal::write_versioned(dir, name, data)
}

fn controller(dir: &Path) -> anyhow::Result<File> {
    let file = local::lock(dir, "upgrade-controller.lock")?;
    file.try_lock().context(message("upgradeBusy"))?;
    Ok(file)
}

fn current_controller(dir: &Path, fence: &Fence) -> anyhow::Result<File> {
    let guard = controller(dir)?;
    ensure!(
        read::<Record>(&dir.join(RECORD))?.is_some_and(|record| record.progress.fence == *fence),
        "{}",
        message("upgradeStale")
    );
    Ok(guard)
}

fn checkpoint(dir: &Path, record: &Record) -> anyhow::Result<()> {
    let _controller = current_controller(dir, &record.progress.fence)?;
    save(dir, RECORD, record)
}

fn erase(dir: &Path, name: &str) -> anyhow::Result<()> {
    match std::fs::remove_file(dir.join(name)) {
        Ok(()) => File::open(dir)?.sync_all().map_err(Into::into),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn locked(dir: &Path) -> bool {
    marker(dir).try_exists().unwrap_or(true)
        || read::<HostRecord>(&dir.join(HOST_RECORD)).map_or(true, |record| {
            record.is_some_and(|record| record.frozen && !record.released)
        })
}

pub(super) fn entry_closed(dir: &Path) -> bool {
    marker(dir).try_exists().unwrap_or(true)
        || read::<HostRecord>(&dir.join(HOST_RECORD)).map_or(true, |record| {
            record.is_some_and(|record| record.frozen && !record.open)
        })
}

pub(super) fn sql_closed(dir: &Path) -> bool {
    dir.join(SQL_FENCE).try_exists().unwrap_or(true)
}

fn marker(dir: &Path) -> PathBuf {
    dir.join("sockets").join(MARKER)
}

pub(super) fn mutation(dir: &Path) -> anyhow::Result<File> {
    let lock = local::lock(dir, ACTIONS_LOCK)?;
    lock.try_lock()?;
    Ok(lock)
}

pub(super) async fn maintenance_action(dir: &Path) -> anyhow::Result<File> {
    wait_for_lock(dir, ACTIONS_LOCK, Duration::from_secs(2)).await
}

async fn wait_for_lock(dir: &Path, name: &str, timeout: Duration) -> anyhow::Result<File> {
    let lock = local::lock(dir, name)?;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Could not acquire {name}"))
                    .context(message("upgradeBusy"));
            }
        }
    }
}

pub(super) fn ordinary(dir: &Path) -> anyhow::Result<File> {
    let guard = mutation(dir).context(message("upgradeBusy"))?;
    ensure_open(dir)?;
    Ok(guard)
}

/// For what somebody asked for: the regular checks hold the lock for moments.
pub(super) async fn ordinary_action(dir: &Path) -> anyhow::Result<File> {
    let guard = maintenance_action(dir).await?;
    ensure_open(dir)?;
    Ok(guard)
}

pub(super) fn ensure_open(dir: &Path) -> anyhow::Result<()> {
    ensure!(
        !locked(dir) && Store::load(dir)?.is_none_or(|store| store.record().maintenance.is_none()),
        "{}",
        message("upgradeBusy")
    );
    Ok(())
}

pub(super) fn database_held(dir: &Path) -> bool {
    dir.join(DATABASE_HOLD).try_exists().unwrap_or(true)
}

pub(super) fn hold_database(dir: &Path, held: bool) -> anyhow::Result<()> {
    if held {
        journal::write(dir, DATABASE_HOLD, b"hold\n")
    } else {
        erase(dir, DATABASE_HOLD)
    }
}

const DATABASE_LOCK: &str = "upgrade-database.lock";

pub(super) fn database_mutation(dir: &Path) -> anyhow::Result<File> {
    let lock = local::lock(dir, DATABASE_LOCK)?;
    lock.try_lock()?;
    Ok(lock)
}

pub(super) async fn wait_for_database_mutation(dir: &Path) -> anyhow::Result<File> {
    wait_for_lock(dir, DATABASE_LOCK, Duration::from_secs(5)).await
}

pub(super) fn replicas_frozen(dir: &Path) -> bool {
    locked(dir) && !dir.join(REBUILD).try_exists().unwrap_or(false)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Volumes {
    pub database: String,
    pub files: String,
}

pub(super) fn volumes(dir: &Path) -> anyhow::Result<Volumes> {
    let node = Store::load(dir)?.context(message("upgradeIdentity"))?.get();
    Ok(Volumes {
        database: node.database_volume().into(),
        files: node.data_volume().into(),
    })
}

#[derive(Clone, Deserialize, Serialize)]
enum HostAction {
    Prepare {
        manifest: Vec<u8>,
        signature: String,
        offline: Option<PathBuf>,
        current: String,
    },
    Adopt,
    Freeze,
    Drain,
    SealSql,
    Stop,
    Start,
    Activate,
    Return,
    Protect,
    Check {
        returning: bool,
    },
    Open {
        returning: bool,
    },
    Release,
    Quorum,
    Voter,
    Clock,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Request {
    fence: Fence,
    action: HostAction,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Reply {
    pub problem: Option<String>,
    pub value: Value,
    pub healthy: bool,
}

#[derive(Deserialize, Serialize)]
pub(super) enum ConsensusAction {
    Status,
    Decide(failover::Command),
    PrimaryReady,
    Restore {
        fence: MaintenanceFence,
        volumes: Volumes,
    },
    RestoreStandalone {
        fence: Fence,
        volumes: Volumes,
    },
}

pub(super) async fn consensus_action(store: &Arc<Store>, action: ConsensusAction) -> Reply {
    let peers = Peers::new(store.clone());
    let result = async {
        match action {
            ConsensusAction::Status => {
                Ok(serde_json::to_value(failover::confirmed(&peers).await?)?)
            }
            ConsensusAction::Decide(command) => {
                failover::maintenance_submit(&peers, command).await?;
                Ok(Value::Null)
            }
            ConsensusAction::PrimaryReady => {
                ensure!(store.is_primary(false), "{}", message("upgradePrimaryLost"));
                failover::route::ready_admin(store)?;
                Ok(Value::Null)
            }
            ConsensusAction::Restore { fence, volumes } => {
                failover::postgres::restore(store, fence, volumes).await?;
                Ok(Value::Null)
            }
            ConsensusAction::RestoreStandalone { fence, volumes } => {
                restore_database(&peers, &fence, volumes).await?;
                Ok(Value::Null)
            }
        }
    }
    .await;
    match result {
        Ok(value) => Reply {
            problem: None,
            value,
            healthy: true,
        },
        Err(error) => Reply {
            problem: Some(format!("{error:#}")),
            value: Value::Null,
            healthy: false,
        },
    }
}

async fn consensus(dir: &Path, action: ConsensusAction) -> anyhow::Result<Value> {
    let reply = local::upgrade_consensus(dir, action).await?;
    if let Some(problem) = reply.problem {
        bail!("{problem}");
    }
    Ok(reply.value)
}

async fn confirmed(dir: &Path) -> anyhow::Result<failover::Status> {
    Ok(serde_json::from_value(
        consensus(dir, ConsensusAction::Status).await?,
    )?)
}

pub(super) async fn ordinary_installation(dir: &Path) -> anyhow::Result<File> {
    let guard = ordinary_action(dir).await?;
    if Store::load(dir)?.is_some_and(|store| store.record().requires_lease())
        && let Ok(Ok(status)) = tokio::time::timeout(QUICK, confirmed(dir)).await
    {
        ensure!(
            status.record.maintenance.is_none(),
            "{}",
            message("upgradeBusy")
        );
    }
    // Offline disaster recovery still uses the durable fence checked above.
    ensure!(!locked(dir), "{}", message("upgradeBusy"));
    Ok(guard)
}

async fn decide(dir: &Path, command: failover::Command) -> anyhow::Result<()> {
    consensus(dir, ConsensusAction::Decide(command)).await?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct HostRecord {
    fence: Fence,
    baseline: Stage,
    baseline_image: Image,
    baseline_version: String,
    launcher: Vec<u8>,
    installed: Installed,
    image: String,
    intent: Option<HostAction>,
    stopped: bool,
    frozen: bool,
    opening: Option<String>,
    open: bool,
    released: bool,
}

fn active(dir: &Path) -> anyhow::Result<Journal> {
    let journal = Journal::load(dir)?.context(message("upgradeNotReady"))?;
    ensure!(
        matches!(journal.phase, Phase::Committed | Phase::Failed),
        "{}",
        message("upgradeNotReady")
    );
    Ok(journal)
}

async fn prepare(
    dir: &Path,
    node: &Node,
    fence: Fence,
    action: HostAction,
) -> anyhow::Result<HostRecord> {
    let HostAction::Prepare {
        manifest,
        signature,
        offline,
        current,
    } = action
    else {
        unreachable!()
    };
    ensure!(!locked(dir), "{}", message("upgradeBusy"));
    ensure!(
        !backup::isolating(dir)? && !backup::pending_restore(dir)?,
        "{}",
        message("upgradeNotReady")
    );
    let root = dir.parent().context(message("upgradeNotReady"))?;
    let (version, before) = launcher::upgrade_snapshot(root)?;
    ensure!(version == current, "{}", message("upgradeVersion"));
    let journal = active(dir)?;
    ensure!(
        journal.phase == Phase::Committed,
        "{}",
        message("upgradeNotReady")
    );
    let baseline = journal.committed.context(message("upgradeNotReady"))?;
    let release = ClusterRelease::from_signed(manifest, signature, None, &version)?;
    backup::verify_upgrade_space(root, release.artifact_size(), offline.is_some()).await?;
    let installed = release.stage(root, offline.as_deref()).await?;
    let host = Docker::new(dir, &dir.join("sockets"))?;
    for image in [
        &baseline.plan.roles[0].image,
        &release.cluster.server_image,
        &release.cluster.node_image,
    ] {
        if offline.is_some() {
            ensure!(
                inspect("image", image).await?.is_some(),
                "{} {image}",
                message("upgradeMissingImage")
            );
        } else {
            host.pull(image).await?;
        }
    }
    let image = &baseline.plan.roles[0].image;
    ensure!(
        verify_container(
            &node.cluster_id,
            image,
            &baseline.plan.roles[0],
            baseline.generation(node::SERVER)
        )
        .await?
        .is_some_and(|found| found["State"]["Running"] == true),
        "{}",
        message("upgradeNotReady")
    );
    Ok(HostRecord {
        fence,
        baseline_image: Image {
            asked: image.clone(),
            pinned: image.clone(),
        },
        baseline,
        baseline_version: version,
        launcher: before,
        installed,
        image: release.cluster.server_image,
        intent: None,
        stopped: false,
        frozen: false,
        opening: None,
        open: false,
        released: false,
    })
}

async fn verify_container(
    cluster: &str,
    image: &str,
    role: &Role,
    generation: Option<u64>,
) -> anyhow::Result<Option<Value>> {
    let Some(found) = inspect("container", &container::name(&role.name)).await? else {
        return Ok(None);
    };
    let expected = inspect("image", image)
        .await?
        .context(message("upgradeIdentity"))?;
    let mounts = found["Mounts"]
        .as_array()
        .context(message("upgradeIdentity"))?;
    ensure!(
        found["Config"]["Labels"][container::LABEL_CLUSTER].as_str() == Some(cluster)
            && generation.is_none_or(|number| found["Config"]["Labels"]
                [container::LABEL_GENERATION]
                .as_str()
                .and_then(|value| value.parse().ok())
                == Some(number))
            && found["Image"] == expected["Id"]
            && role.volumes.iter().all(|mount| mounts.iter().any(|value| {
                value["Name"].as_str() == Some(&mount.volume)
                    && value["Destination"].as_str() == Some(&mount.path)
            })),
        "{}",
        message("upgradeIdentity")
    );
    Ok(Some(found))
}

fn target(dir: &Path, record: &HostRecord, returning: bool) -> anyhow::Result<Plan> {
    let mut plan = record.baseline.plan.clone();
    plan.generation = plan
        .generation
        .checked_add(if returning { 2 } else { 1 })
        .context(message("upgradeIdentity"))?;
    let role = &mut plan.roles[0];
    if !returning {
        role.image = record.image.clone();
    }
    role.volumes[0].volume = volumes(dir)?.files;
    Ok(plan)
}

async fn ready(host: &Docker, role: &Role, cluster: &str, version: &str) -> anyhow::Result<()> {
    let mut role = role.clone();
    if let Ready::Http { path, expect, .. } = &mut role.ready {
        *path = "/api/ready".into();
        *expect = BTreeMap::from([
            ("/ready".into(), true.into()),
            ("/maintenance".into(), true.into()),
            ("/cluster_id".into(), cluster.into()),
            ("/version".into(), version.into()),
        ]);
    }
    wait_ready(host, &role).await
}

async fn wait_ready(host: &Docker, role: &Role) -> anyhow::Result<()> {
    let end = tokio::time::Instant::now() + RUN;
    loop {
        match host.ready(role).await {
            Ok(()) => return Ok(()),
            Err(error) if tokio::time::Instant::now() >= end => bail!(error),
            Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    }
}

async fn replace(
    dir: &Path,
    host: &Docker,
    record: &HostRecord,
    returning: bool,
) -> anyhow::Result<()> {
    let plan = target(dir, record, returning)?;
    let role = &plan.roles[0];
    let cluster = &record.fence.cluster;
    ensure!(
        host.volume(&role.volumes[0].volume)
            .await?
            .flatten()
            .as_deref()
            == Some(cluster),
        "{}",
        message("upgradeIdentity")
    );
    let present = match verify_container(cluster, &role.image, role, Some(plan.generation)).await {
        Ok(present) => present,
        Err(mismatch) => {
            let baseline = &record.baseline.plan.roles[0];
            let mut old = verify_container(
                cluster,
                &baseline.image,
                baseline,
                record.baseline.generation(node::SERVER),
            )
            .await
            .ok()
            .flatten();
            if old.is_none() && returning {
                let mut new = target(dir, record, false)?;
                new.roles[0].volumes = baseline.volumes.clone();
                old = verify_container(cluster, &record.image, &new.roles[0], Some(new.generation))
                    .await
                    .ok()
                    .flatten();
            }
            let old = old.ok_or(mismatch)?;
            let id = old["Id"].as_str().context(message("upgradeIdentity"))?;
            if old["State"]["Running"] == true {
                host.stop(id).await?;
            }
            host.remove(id).await?;
            None
        }
    };
    if present.is_none() {
        let spec = Spec {
            role,
            cluster_id: cluster,
            generation: plan.generation,
            database: false,
            isolated: false,
        };
        host.write_files(&spec).await?;
        host.create(&spec).await?;
    }
    let found = verify_container(cluster, &role.image, role, Some(plan.generation))
        .await?
        .context(message("upgradeIdentity"))?;
    if found["State"]["Running"] != true {
        host.start(found["Id"].as_str().context(message("upgradeIdentity"))?)
            .await?;
    }
    let version = if returning {
        &record.baseline_version
    } else {
        &record.installed.version
    };
    ready(host, role, cluster, version).await
}

async fn stop(dir: &Path, host: &Docker, record: &HostRecord) -> anyhow::Result<()> {
    let stage = &record.baseline;
    let role = &stage.plan.roles[0];
    let cluster = &record.fence.cluster;
    let found =
        match verify_container(cluster, &role.image, role, stage.generation(node::SERVER)).await {
            Ok(found) => found,
            Err(_) => {
                let plan = target(dir, record, false)?;
                verify_container(
                    cluster,
                    &record.image,
                    &plan.roles[0],
                    Some(plan.generation),
                )
                .await?
            }
        };
    if let Some(found) = found {
        let id = found["Id"].as_str().context(message("upgradeIdentity"))?;
        if found["State"]["Running"] == true {
            host.stop(id).await?;
        }
        ensure!(
            inspect("container", id)
                .await?
                .is_some_and(|found| found["State"]["Running"] == false),
            "{}",
            message("upgradeIdentity")
        );
    }
    Ok(())
}

fn commit_plan(dir: &Path, record: &HostRecord, returning: bool) -> anyhow::Result<()> {
    let mut journal = active(dir)?;
    let plan = target(dir, record, returning)?;
    let role = &plan.roles[0];
    let image = Image {
        asked: role.image.clone(),
        pinned: role.image.clone(),
    };
    journal
        .volumes
        .insert(role.volumes[0].volume.clone(), Volume::Established);
    let stage = Stage::after(plan, None);
    journal.current = stage.clone();
    journal.committed = Some(stage);
    journal.phase = Phase::Committed;
    journal.error = None;
    journal.store(dir)?;
    journal::write_versioned(dir, node::IMAGE_FILE, &image)
}

pub(super) async fn receive(store: &Arc<Store>, request: Request, sender: &str) -> Reply {
    match receive_inner(store, request, sender).await {
        Ok((value, healthy)) => Reply {
            problem: None,
            value,
            healthy,
        },
        Err(error) => Reply {
            problem: Some(format!("{error:#}")),
            value: Value::Null,
            healthy: false,
        },
    }
}

async fn receive_inner(
    store: &Arc<Store>,
    request: Request,
    sender: &str,
) -> anyhow::Result<(Value, bool)> {
    let dir = &store.dir;
    let node = store.get();
    let Request { fence, action } = request;
    ensure!(
        !node.removed
            && node.cluster_id == fence.cluster
            && uuid::Uuid::parse_str(&fence.operation).is_ok(),
        "{}",
        message("upgradeStale")
    );
    if matches!(action, HostAction::Quorum) {
        let quorum = super::failover::maintenance_quorum(store).await;
        return Ok((json!(quorum), quorum));
    }
    if matches!(action, HostAction::Voter) {
        let ready = store.consensus().is_some_and(|raft| raft.live_voter());
        return Ok((json!(ready), ready));
    }
    if matches!(action, HostAction::Clock) {
        return Ok((
            json!(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs()
            ),
            true,
        ));
    }
    let _serial = maintenance_action(dir).await?;
    let authority = store.record();
    let protected = node.protection_intent || authority.requires_lease();
    if protected {
        let authority = failover::confirmed(&Peers::new(store.clone()))
            .await?
            .record;
        ensure!(
            authority
                .active_copy()
                .is_some_and(|copy| copy.member_id.to_string() == sender),
            "{}",
            message("upgradeDatabaseHost")
        );
        if matches!(action, HostAction::Prepare { .. }) {
            ensure!(
                authority.maintenance.is_none(),
                "{}",
                message("upgradeBusy")
            );
        } else {
            ensure!(
                authority.maintenance.as_ref().is_some_and(|maintenance| {
                    maintenance.fence.operation == fence.operation
                        && maintenance.fence.generation == fence.generation
                        && maintenance.primary.member_id.to_string() == sender
                        && (!matches!(action, HostAction::Open { .. })
                            || maintenance.writes_allowed)
                }),
                "{}",
                message("upgradeStale")
            );
        }
    } else {
        ensure!(
            store.primary_id(false).as_deref() == Some(sender),
            "{}",
            message("upgradeDatabaseHost")
        );
    }
    let _controller = if sender == node.id {
        Some(current_controller(dir, &fence)?)
    } else {
        None
    };
    let existing: Option<HostRecord> = read(&dir.join(HOST_RECORD))?;
    // Both replace the server's container, and the backup needs settled keys.
    ensure!(
        !matches!(action, HostAction::Prepare { .. } | HostAction::Freeze)
            || !super::rotation::pending(dir),
        "{}",
        message("upgradeBusy")
    );
    if matches!(action, HostAction::Prepare { .. }) {
        if let Some(existing) = &existing {
            ensure!(
                existing.fence.operation == fence.operation || !locked(dir),
                "{}",
                message("upgradeBusy")
            );
        }
        state::accept_fence(dir, &fence, false)?;
        let record = prepare(dir, &node, fence, action).await?;
        save(dir, HOST_RECORD, &record)?;
        return Ok((
            json!({"version":record.baseline_version, "image":record.baseline_image.pinned}),
            true,
        ));
    }
    let mut record = existing.context(message("upgradeNotReady"))?;
    ensure!(
        record.fence.operation == fence.operation,
        "{}",
        message("upgradeStale")
    );
    record.frozen |= marker(dir).try_exists()?;
    if matches!(action, HostAction::Adopt) {
        state::accept_fence(dir, &fence, true)?;
        record.fence = fence;
        save(dir, HOST_RECORD, &record)?;
        return Ok((Value::Null, true));
    }
    if protected && record.fence != fence {
        state::accept_fence(dir, &fence, true)?;
        record.fence = fence.clone();
        save(dir, HOST_RECORD, &record)?;
    }
    state::require_fence(dir, &fence)?;
    ensure!(record.fence == fence, "{}", message("upgradeStale"));
    ensure!(
        node.members.active.len() < 3 || super::failover::maintenance_quorum(store).await,
        "{}",
        message("upgradeQuorum")
    );
    if !record.stopped && matches!(record.intent, Some(HostAction::Stop)) {
        let role = &record.baseline.plan.roles[0];
        record.stopped = !verify_container(
            &node.cluster_id,
            &role.image,
            role,
            record.baseline.generation(node::SERVER),
        )
        .await?
        .is_some_and(|found| found["State"]["Running"] == true);
    }
    record.intent = Some(action.clone());
    save(dir, HOST_RECORD, &record)?;
    let host = Docker::new(dir, &dir.join("sockets"))?;
    let root = dir.parent().context(message("upgradeNotReady"))?;
    let mut value = Value::Null;
    let mut healthy = true;
    match action {
        HostAction::Prepare { .. } | HostAction::Quorum | HostAction::Voter | HostAction::Clock => {
            unreachable!()
        }
        HostAction::Adopt => unreachable!(),
        HostAction::Freeze => {
            if !locked(dir) {
                ensure!(
                    active(dir)?.committed.as_ref() == Some(&record.baseline),
                    "{}",
                    message("upgradePlanChanged")
                );
                erase(dir, REBUILD)?;
                save(&dir.join("sockets"), MARKER, &record.fence)?;
            }
            record.frozen = true;
        }
        HostAction::Drain => {
            ensure!(locked(dir), "{}", message("upgradeStale"));
            ready(
                &host,
                &record.baseline.plan.roles[0],
                &node.cluster_id,
                &record.baseline_version,
            )
            .await?;
        }
        HostAction::SealSql => {
            ensure!(locked(dir), "{}", message("upgradeStale"));
            save(dir, SQL_FENCE, &record.fence)?;
        }
        HostAction::Stop => {
            ensure!(locked(dir), "{}", message("upgradeStale"));
            stop(dir, &host, &record).await?;
            record.stopped = true;
        }
        HostAction::Start => {
            ensure!(locked(dir) && record.stopped, "{}", message("upgradeStale"));
            if let Err(error) = replace(dir, &host, &record, false).await {
                return Ok((json!(format!("{error:#}")), false));
            }
        }
        HostAction::Activate => {
            ensure!(locked(dir), "{}", message("upgradeStale"));
            if launcher::upgrade_failed(root, &record.installed)? {
                value = json!("failed");
            } else {
                launcher::stage_upgrade(root, &record.installed)?;
                value = json!(
                    env!("CARGO_PKG_VERSION") == record.installed.version
                        && launcher::upgrade_committed(root, &record.installed)?
                );
            }
        }
        HostAction::Return if locked(dir) => {
            if record.stopped {
                replace(dir, &host, &record, true).await?;
            }
            launcher::return_upgrade(root, &record.launcher)?;
            value = json!(env!("CARGO_PKG_VERSION") == record.baseline_version);
        }
        HostAction::Return => value = json!(true),
        HostAction::Protect => {
            ensure!(locked(dir), "{}", message("upgradeStale"));
            save(dir, REBUILD, &record.fence)?;
        }
        HostAction::Check { returning } if locked(dir) => {
            let version = if returning {
                &record.baseline_version
            } else {
                &record.installed.version
            };
            healthy = env!("CARGO_PKG_VERSION") == version;
            let plan = if returning && !record.stopped {
                record.baseline.plan.clone()
            } else {
                target(dir, &record, returning)?
            };
            let role = &plan.roles[0];
            let generation = if returning && !record.stopped {
                record.baseline.generation(node::SERVER)
            } else {
                Some(plan.generation)
            };
            ensure!(
                verify_container(&node.cluster_id, &role.image, role, generation)
                    .await?
                    .is_some_and(|found| found["State"]["Running"] == true),
                "{}",
                message("upgradeIdentity")
            );
            if let Err(error) = ready(&host, role, &node.cluster_id, version).await {
                return Ok((json!(format!("{error:#}")), false));
            }
        }
        HostAction::Check { returning: true } => {}
        HostAction::Check { returning: false } => bail!("{}", message("upgradeStale")),
        HostAction::Open { returning } => {
            if record.frozen && !record.open {
                let replaced = !returning || record.stopped;
                if replaced {
                    commit_plan(dir, &record, returning)?;
                }
                let plan = if replaced {
                    target(dir, &record, returning)?
                } else {
                    record.baseline.plan.clone()
                };
                let role = &plan.roles[0];
                let generation = if replaced {
                    Some(plan.generation)
                } else {
                    record.baseline.generation(node::SERVER)
                };
                let found = verify_container(&node.cluster_id, &role.image, role, generation)
                    .await?
                    .context(message("upgradeIdentity"))?;
                let id = found["Id"].as_str().context(message("upgradeIdentity"))?;
                if record.opening.is_none() {
                    record.opening = Some(id.into());
                    save(dir, HOST_RECORD, &record)?;
                }
                ensure!(
                    record.opening.as_deref() == Some(id),
                    "{}",
                    message("upgradeIdentity")
                );
                erase(&dir.join("sockets"), MARKER)?;
                erase(dir, SQL_FENCE)?;
                let mut public = role.clone();
                if let Ready::Http { expect, .. } = &mut public.ready {
                    expect.insert("/maintenance".into(), Value::Null);
                }
                if host.ready(&public).await.is_err() {
                    docker(&["restart", id], RUN).await?;
                }
                wait_ready(&host, &public).await?;
            }
            record.open = true;
        }
        HostAction::Release => {
            ensure!(record.open, "{}", message("upgradeStale"));
            remove_migrator(dir, &record.image, &record.fence).await?;
            erase(dir, REBUILD)?;
            record.released = true;
        }
    }
    record.intent = None;
    save(dir, HOST_RECORD, &record)?;
    Ok((value, healthy))
}

fn admin(dir: &Path, node: &Node, image: &str, args: &[&str]) -> anyhow::Result<Vec<String>> {
    let env = format!(
        "FERRY_DATABASE_URL=postgres://ferry:{}@localhost/ferry?host={}\n",
        node.database_password,
        node::SOCKETS
    );
    journal::write(dir, "upgrade-schema.env", env.as_bytes())?;
    let mount = format!(
        "type=bind,src={},dst={},readonly",
        dir.join("sockets").join(ADMIN_SOCKET).display(),
        node::SOCKETS
    );
    let mut command = vec![
        "--pull".into(),
        "never".into(),
        "--network".into(),
        "none".into(),
        "--mount".into(),
        mount,
        "--env-file".into(),
        dir.join("upgrade-schema.env").display().to_string(),
        image.into(),
        "admin".into(),
    ];
    command.extend(args.iter().map(|arg| (*arg).to_owned()));
    Ok(command)
}

pub(super) async fn bootstrap_schema(dir: &Path, node: &Node, image: &str) -> anyhow::Result<()> {
    let host = Docker::new(dir, &dir.join("sockets"))?;
    host.pull(image).await?;
    let args = admin(dir, node, image, &["migrate"])?;
    docker(
        &[vec!["run".into(), "--rm".into()], args].concat(),
        Duration::from_secs(900),
    )
    .await?;
    erase(dir, "upgrade-schema.env")
}

async fn schema_report(dir: &Path, node: &Node, image: &str) -> anyhow::Result<Value> {
    let args = admin(dir, node, image, &["check-schema"])?;
    let raw = docker(&[vec!["run".into(), "--rm".into()], args].concat(), QUICK).await?;
    Ok(serde_json::from_str(&raw)?)
}

async fn target_schema(dir: &Path, node: &Node, release: &ClusterRelease) -> anyhow::Result<Value> {
    let report = schema_report(dir, node, &release.cluster.server_image).await?;
    ensure!(
        report["version"].as_str() == Some(&release.version)
            && report["head"].as_str() == Some(&release.cluster.schema_format)
            && report["oldest_compatible"].as_str()
                == Some(&release.cluster.oldest_compatible_version),
        "{}",
        message("upgradeSchema")
    );
    Ok(report)
}

async fn migrate(
    dir: &Path,
    node: &Node,
    release: &ClusterRelease,
    peers: &Peers,
    record: &mut Record,
) -> anyhow::Result<bool> {
    let image = &release.cluster.server_image;
    let fence = record.progress.fence.clone();
    let operation = &fence.operation;
    let report = target_schema(dir, node, release).await?;
    let existing = inspect("container", MIGRATOR).await?;
    let baseline = record
        .baseline_schema
        .as_ref()
        .context(message("upgradeSchema"))?;
    let found = match existing {
        Some(found) => found,
        None if migration_committed(&report, baseline)? => return Ok(true),
        None if record.migrator.is_some() => return Ok(false),
        None if report["compatible"] != true => return Ok(false),
        None => {
            require_quorum(peers, node).await?;
            let _controller = current_controller(dir, &fence)?;
            let args = admin(dir, node, image, &["migrate"])?;
            docker(
                &[
                    vec![
                        "create".into(),
                        "--name".into(),
                        MIGRATOR.into(),
                        "--label".into(),
                        format!("{MIGRATION_OPERATION}={operation}"),
                        "--label".into(),
                        format!("{}={}", container::LABEL_CLUSTER, fence.cluster),
                    ],
                    args,
                ]
                .concat(),
                QUICK,
            )
            .await?;
            inspect("container", MIGRATOR)
                .await?
                .context(message("upgradeIdentity"))?
        }
    };
    verify_migrator(dir, image, &fence, &found).await?;
    let id = found["Id"].as_str().context(message("upgradeIdentity"))?;
    if let Some(recorded) = &record.migrator {
        ensure!(recorded == id, "{}", message("upgradeIdentity"));
    } else {
        record.migrator = Some(id.into());
        checkpoint(dir, record)?;
    }
    if found["State"]["Status"] == "created" {
        require_quorum(peers, node).await?;
        let _controller = current_controller(dir, &fence)?;
        docker(&["start", id], QUICK).await?;
    }
    loop {
        drop(current_controller(dir, &fence)?);
        let status = inspect("container", id)
            .await?
            .context(message("upgradeIdentity"))?;
        if status["State"]["Running"] != true {
            break;
        }
        let available = async {
            require_quorum(peers, node).await?;
            if record.progress.protected {
                consensus(dir, ConsensusAction::PrimaryReady)
                    .await
                    .context(message("upgradePrimaryLost"))?;
            }
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = available {
            let _controller = current_controller(dir, &fence)?;
            docker(&["stop", id], RUN).await?;
            return Err(error);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let report = schema_report(dir, node, image).await?;
    let baseline = record
        .baseline_schema
        .as_ref()
        .context(message("upgradeSchema"))?;
    Ok(report["ready"] == true
        && (migration_committed(&report, baseline)?
            || inspect("container", id).await?.is_some_and(|found| {
                found["State"]["Status"] == "exited" && found["State"]["ExitCode"] == 0
            })))
}

async fn verify_migrator(
    dir: &Path,
    image: &str,
    fence: &Fence,
    found: &Value,
) -> anyhow::Result<()> {
    let expected = inspect("image", image)
        .await?
        .context(message("upgradeIdentity"))?;
    let labels = &found["Config"]["Labels"];
    let source = dir.join("sockets").join(ADMIN_SOCKET);
    ensure!(
        found["Image"] == expected["Id"]
            && labels[MIGRATION_OPERATION].as_str() == Some(&fence.operation)
            && labels[container::LABEL_CLUSTER].as_str() == Some(&fence.cluster)
            && found["Mounts"]
                .as_array()
                .is_some_and(|mounts| mounts.iter().any(|mount| {
                    mount["Type"] == "bind"
                        && mount["Destination"] == node::SOCKETS
                        && mount["Source"]
                            .as_str()
                            .is_some_and(|path| Path::new(path) == source)
                })),
        "{}",
        message("upgradeIdentity")
    );
    Ok(())
}

async fn require_quorum(peers: &Peers, node: &Node) -> anyhow::Result<()> {
    if node.members.active.len() < 3 {
        return Ok(());
    }
    let request = Request {
        fence: Fence {
            cluster: node.cluster_id.clone(),
            operation: uuid::Uuid::nil().to_string(),
            generation: 0,
        },
        action: HostAction::Quorum,
    };
    if matches!(tokio::time::timeout(
        Duration::from_secs(3),
        local::upgrade_host(&peers.store().dir, request.clone()),
    ).await, Ok(Ok(answer)) if answer.healthy)
    {
        return Ok(());
    }
    for member in node
        .members
        .active
        .iter()
        .filter(|member| member.id != node.id)
    {
        let remote = async {
            let mut stream = peers.dial_member(member, Purpose::Upgrade).await?;
            write_frame(&mut stream, &request).await?;
            read_frame::<Reply>(&mut stream).await
        };
        if matches!(tokio::time::timeout(Duration::from_secs(3), remote).await, Ok(Ok(reply)) if reply.healthy)
        {
            return Ok(());
        }
    }
    bail!("{}", message("upgradeQuorum"))
}

#[derive(Serialize, Deserialize)]
struct Record {
    progress: Progress,
    version: String,
    current: String,
    manifest: Vec<u8>,
    signature: String,
    offline: Option<PathBuf>,
    confirm_local: bool,
    backup: Option<backup::UpgradeBackup>,
    recovery: Option<Value>,
    recovery_published: bool,
    baseline_schema: Option<SchemaIdentity>,
    migrator: Option<String>,
    hosts: Vec<Member>,
    failure: Option<String>,
    abort_requested: bool,
}

impl Record {
    fn member(&self, id: &str) -> anyhow::Result<&Member> {
        self.hosts
            .iter()
            .find(|member| member.id == id)
            .context(message("upgradeIdentity"))
    }

    fn maintenance_fence(&self) -> MaintenanceFence {
        MaintenanceFence {
            operation: self.progress.fence.operation.clone(),
            generation: self.progress.fence.generation,
        }
    }
}

async fn publish_checkpoint(dir: &Path, record: &Record) -> anyhow::Result<()> {
    let _controller = current_controller(dir, &record.progress.fence)?;
    if record.progress.protected {
        let status = confirmed(dir).await?;
        decide(
            dir,
            failover::Command::CheckpointMaintenance {
                epoch: status.record.epoch,
                fence: record.maintenance_fence(),
                checkpoint: serde_json::to_string(record)?,
            },
        )
        .await?;
    }
    save(dir, RECORD, record)
}

async fn begin_maintenance(dir: &Path, record: &Record) -> anyhow::Result<()> {
    let status = confirmed(dir).await?;
    let primary = status
        .record
        .active_copy()
        .context(message("upgradePrimaryLost"))?
        .clone();
    ensure!(
        primary.member_id.to_string() == record.progress.primary,
        "{}",
        message("upgradePrimaryLost")
    );
    decide(
        dir,
        failover::Command::BeginMaintenance {
            epoch: status.record.epoch,
            primary,
            fence: record.maintenance_fence(),
            checkpoint: serde_json::to_string(record)?,
        },
    )
    .await
}

async fn end_maintenance(dir: &Path, record: &Record) -> anyhow::Result<()> {
    if record.progress.protected {
        let status = confirmed(dir).await?;
        if status.record.maintenance.is_some() {
            decide(
                dir,
                failover::Command::EndMaintenance {
                    epoch: status.record.epoch,
                    fence: record.maintenance_fence(),
                },
            )
            .await?;
        }
    }
    Ok(())
}

#[derive(PartialEq, Deserialize, Serialize)]
struct SchemaIdentity {
    applied: Vec<String>,
    floor: Option<String>,
}

fn same_members(node: &Node, hosts: &[Member]) -> bool {
    node.members.active.len() == hosts.len()
        && hosts.iter().all(|host| {
            node.members
                .active
                .iter()
                .any(|active| active.id == host.id && active.role == host.role)
        })
}

fn migration_committed(report: &Value, baseline: &SchemaIdentity) -> anyhow::Result<bool> {
    let observed: SchemaIdentity = serde_json::from_value(report.clone())?;
    // A release with an unchanged schema still needs its single explicit run.
    Ok(report["ready"] == true && observed != *baseline)
}

pub(super) fn status(dir: &Path) -> anyhow::Result<Option<Value>> {
    let local = read::<Record>(&dir.join(RECORD))?;
    let store = Store::load(dir)?;
    let authority = store.as_ref().map(Store::record);
    let maintenance = authority
        .as_ref()
        .and_then(|record| record.maintenance.as_ref());
    let replicated = maintenance
        .and_then(|maintenance| maintenance.checkpoint.as_deref())
        .map(serde_json::from_str::<Record>)
        .transpose()?;
    let current_primary = store.as_ref().and_then(|store| store.primary_id(false));
    let record = match (local, replicated) {
        (Some(local), Some(remote))
            if local.progress.fence == remote.progress.fence
                && local.progress.step >= remote.progress.step =>
        {
            Some(local)
        }
        (_, Some(remote)) => Some(remote),
        (local, None) => local,
    };
    let Some(record) = record else {
        return Ok(read::<HostRecord>(&dir.join(HOST_RECORD))?.map(|host| json!({
            "operation": host.fence.operation, "generation": host.fence.generation,
            "version": host.installed.version, "intent": host.intent, "open": host.open,
            "next": if host.open { message("upgradeDone") } else { message("upgradeOnDatabaseHost") },
        })));
    };
    let next = if record.progress.outcome.is_none() && !record.recovery_published {
        json!("prepare")
    } else {
        json!(record.progress.next())
    };
    Ok(Some(json!({
        "primary":record.progress.primary,
        "current_primary":current_primary,
        "operation":record.progress.fence.operation,
        "generation":record.progress.fence.generation,
        "version":record.version,
        "step":record.progress.step,
        "intent":record.progress.intent,
        "backup":record.backup.as_ref().map(|backup| backup.location()),
        "outcome":record.progress.outcome,
        "returning":record.progress.returning,
        "lossless_return": !record.progress.writes_allowed && record.progress.outcome.is_none(),
        "writes_allowed":record.progress.writes_allowed,
        "failure":record.failure,
        "next_step":next,
        "next": if record.progress.outcome.is_some() && maintenance.is_none() {
            message("upgradeDone")
        } else if current_primary.is_none() && record.progress.protected {
            message("upgradePrimaryLost")
        } else if store.as_ref().is_some_and(|store| Some(store.get().id) != current_primary) {
            message("upgradeOnDatabaseHost")
        } else {
            "ferry cluster upgrade --continue"
        },
    })))
}

pub(super) fn summary(dir: &Path) -> Option<UpgradeSummary> {
    summarize(&status(dir).ok()??)
}

fn summarize(status: &Value) -> Option<UpgradeSummary> {
    let phase = [&status["intent"], &status["next_step"]]
        .into_iter()
        .find_map(|value| {
            let name = value
                .as_str()
                .or_else(|| value.as_object()?.keys().next().map(String::as_str))?;
            [
                "prepare",
                "freeze",
                "drain",
                "backup",
                "stop",
                "migrate",
                "start",
                "activate",
                "check",
                "allow_writes",
                "open",
                "release",
                "restore",
                "return",
            ]
            .into_iter()
            .find(|phase| phase.eq_ignore_ascii_case(name))
        });
    let outcome = status["outcome"]
        .as_str()
        .filter(|name| ["continued", "back"].contains(name));
    let phase = phase.unwrap_or(if outcome.is_some() || status["open"] == true {
        "complete"
    } else {
        "waiting"
    });
    let next_command = "ferry cluster upgrade --continue";
    Some(UpgradeSummary {
        version: semver::Version::parse(status["version"].as_str()?)
            .ok()?
            .to_string(),
        phase: phase.to_owned(),
        outcome: outcome.map(str::to_owned),
        generation: status["generation"].as_u64()?,
        lossless_return: status["lossless_return"] == true,
        writes_allowed: status["writes_allowed"] == true,
        failed: status["failure"].is_string(),
        next_command: (status["next"] == next_command).then(|| next_command.to_owned()),
    })
}

#[cfg(test)]
#[test]
fn summary_omits_upgrade_secrets_and_raw_errors() {
    let private = "private upgrade value";
    let summary = summarize(&json!({
        "version": "1.2.3", "generation": 4,
        "intent": {"prepare": {"offline": private}},
        "backup": private, "failure": private, "primary": private,
        "next": "ferry cluster upgrade --continue",
        "lossless_return": true,
    }))
    .unwrap();
    assert!(summary.failed && summary.lossless_return);
    assert_eq!(summary.phase, "prepare");
    assert_eq!(
        summary.next_command.as_deref(),
        Some("ferry cluster upgrade --continue")
    );
    assert!(!serde_json::to_string(&summary).unwrap().contains(private));
}

pub(super) fn print_status(status: &Value) {
    print_status_details(status);
    println!(
        "{} {}",
        message("upgradeNext"),
        status["next"].as_str().unwrap_or_default()
    );
}

pub(super) fn print_status_details(status: &Value) {
    println!(
        "{} {}",
        message("upgradeVersionLabel"),
        status["version"].as_str().unwrap_or_default()
    );
    if let Some(primary) = status["primary"].as_str() {
        println!("{} {primary}", message("upgradePrimaryLabel"));
    }
    if let Some(failure) = status["failure"].as_str() {
        println!("{failure}");
    }
    if let Some(outcome) = status["outcome"].as_str() {
        println!("{}", message(&format!("upgradeOutcome_{outcome}")));
    }
    if let Some(step) = status["intent"]
        .as_str()
        .or_else(|| status["next_step"].as_str())
    {
        println!(
            "{} {}",
            message("upgradeStep"),
            message(&format!("upgradeStep_{step}"))
        );
    } else if let Some(step) = status["intent"]
        .as_object()
        .or_else(|| status["next_step"].as_object())
    {
        if let Some((step, host)) = step.iter().next() {
            println!(
                "{} {} ({})",
                message("upgradeStep"),
                message(&format!("upgradeStep_{step}")),
                host.as_str().unwrap_or_default()
            );
        }
    }
    if status["lossless_return"] == true {
        println!("{}", message("upgradeCanReturn"));
    }
    if status["writes_allowed"] == true {
        println!("{}", message("upgradeWritesAllowed"));
    }
}

async fn ask_host(
    peers: &Peers,
    own: &Node,
    member: &Member,
    fence: &Fence,
    action: HostAction,
) -> anyhow::Result<Reply> {
    drop(current_controller(&peers.store().dir, fence)?);
    let request = Request {
        fence: fence.clone(),
        action,
    };
    let reply: Reply = if member.id == own.id {
        local::upgrade_host(&peers.store().dir, request).await?
    } else {
        // Serialize the dispatch with takeover. If the controller dies while
        // a host is acting, that host serializes adoption with its action.
        let _controller = current_controller(&peers.store().dir, fence)?;
        let mut stream = peers.dial_member(member, Purpose::Upgrade).await?;
        write_frame(&mut stream, &request).await?;
        read_frame(&mut stream).await?
    };
    if let Some(problem) = &reply.problem {
        bail!("{}: {problem}", member.name);
    }
    Ok(reply)
}

async fn adopt(peers: &Peers, own: &Node, member: &Member, fence: &Fence) -> anyhow::Result<()> {
    let end = tokio::time::Instant::now() + QUICK;
    loop {
        drop(current_controller(&peers.store().dir, fence)?);
        require_quorum(peers, own).await?;
        match tokio::time::timeout(
            Duration::from_secs(3),
            ask_host(peers, own, member, fence, HostAction::Adopt),
        )
        .await
        {
            Ok(Ok(_)) => return Ok(()),
            result if tokio::time::Instant::now() >= end => {
                result??;
                return Ok(());
            }
            _ => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    }
}

async fn activate(
    peers: &Peers,
    own: &Node,
    member: &Member,
    fence: &Fence,
    action: HostAction,
) -> anyhow::Result<bool> {
    let end = tokio::time::Instant::now() + 2 * RUN;
    loop {
        let available = async {
            require_quorum(peers, own).await?;
            if own.members.active.len() >= 3 {
                require_other_voters(peers, own, &member.id, fence).await?;
            }
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = available {
            if tokio::time::Instant::now() >= end {
                return Err(error);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        drop(current_controller(&peers.store().dir, fence)?);
        match ask_host(peers, own, member, fence, action.clone()).await {
            Ok(reply) if reply.value == true => {
                if member.id == own.id && peers.store().record().requires_lease() {
                    while consensus(&peers.store().dir, ConsensusAction::PrimaryReady)
                        .await
                        .is_err()
                    {
                        ensure!(
                            tokio::time::Instant::now() < end,
                            "{}",
                            message("upgradePrimaryLost")
                        );
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                return Ok(true);
            }
            Ok(reply) if reply.value == "failed" => return Ok(false),
            Ok(_) => ensure!(
                tokio::time::Instant::now() < end,
                "{}",
                message("upgradeLauncher")
            ),
            Err(error) if tokio::time::Instant::now() >= end => return Err(error),
            Err(_) => {}
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn require_other_voters(
    peers: &Peers,
    own: &Node,
    restarting: &str,
    fence: &Fence,
) -> anyhow::Result<()> {
    let status = confirmed(&peers.store().dir).await?;
    let mut available = 0;
    for member in &own.members.active {
        if member.id == restarting
            || !member
                .id
                .parse::<u64>()
                .is_ok_and(|id| status.voters.contains(&id))
        {
            continue;
        }
        let alive = matches!(
            tokio::time::timeout(
                Duration::from_secs(3),
                ask_host(peers, own, member, fence, HostAction::Voter),
            ).await,
            Ok(Ok(reply)) if reply.healthy
        );
        available += usize::from(alive);
    }
    ensure!(available >= 2, "{}", message("upgradeQuorum"));
    Ok(())
}

pub(super) async fn run(
    dir: &Path,
    version: Option<&str>,
    offline: Option<&Path>,
    resume: bool,
    abort: bool,
    confirm_local: bool,
) -> anyhow::Result<()> {
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "{}",
        message("upgradeRoot")
    );
    let store = Arc::new(Store::load(dir)?.context(message("upgradeNotReady"))?);
    let node = store.get();
    let authority = if node.members.active.len() >= 3 || store.record().requires_lease() {
        Some(confirmed(dir).await?)
    } else {
        None
    };
    let protected = authority
        .as_ref()
        .is_some_and(|status| status.record.requires_lease());
    let primary = if protected {
        authority
            .as_ref()
            .and_then(|status| status.record.active_copy())
            .map(|copy| copy.member_id.to_string())
            .context(message("upgradePrimaryLost"))?
    } else {
        store
            .primary_id(false)
            .context(message("upgradeDatabaseHost"))?
    };
    ensure!(
        primary == node.id && !node.id.is_empty() && !node.removed,
        "{}",
        message("upgradeDatabaseHost")
    );
    let controller_guard = controller(dir)?;
    let peers = Peers::new(store);
    let local = read::<Record>(&dir.join(RECORD))?;
    let local_generation = local
        .as_ref()
        .map_or(0, |record| record.progress.fence.generation);
    let held = authority
        .as_ref()
        .and_then(|status| status.record.maintenance.as_ref());
    let previous = match held.and_then(|maintenance| maintenance.checkpoint.as_deref()) {
        Some(checkpoint) => Some(serde_json::from_str::<Record>(checkpoint)?),
        None => local,
    };
    let generation = previous
        .as_ref()
        .map_or(0, |record| record.progress.fence.generation)
        .max(local_generation)
        .max(
            authority
                .as_ref()
                .map_or(0, |status| status.record.last_maintenance_generation),
        )
        .max(read::<HostRecord>(&dir.join(HOST_RECORD))?.map_or(0, |host| host.fence.generation));
    let mut record = if resume || abort {
        let mut record = previous.context(message("upgradeNoOperation"))?;
        if record.progress.outcome.is_some() {
            ensure!(!abort, "{}", message("upgradeNoOperation"));
            end_maintenance(dir, &record).await?;
            save(dir, RECORD, &record)?;
            print_status(&status(dir)?.unwrap());
            return Ok(());
        }
        record.progress.take_over(generation)?;
        if record.progress.primary != primary {
            ensure!(held.is_some(), "{}", message("upgradePrimaryLost"));
            record.progress.after_switch(primary.clone());
            record.migrator = None;
        }
        record
    } else {
        ensure!(
            held.is_none() && previous.is_none_or(|record| record.progress.outcome.is_some()),
            "{}",
            message("upgradeBusy")
        );
        require_quorum(&peers, &node).await?;
        let root = dir.parent().context(message("upgradeNotReady"))?;
        let (current, _) = launcher::upgrade_snapshot(root)
            .with_context(|| format!("Cluster launcher state in {}", root.display()))?;
        let offline = offline
            .map(|path| {
                path.canonicalize()
                    .with_context(|| format!("Offline upgrade directory {}", path.display()))
            })
            .transpose()?;
        let release = ClusterRelease::read(version, offline.as_deref(), &current).await?;
        let (manifest, signature) = release.signed();
        let mut hosts = node.members.active.clone();
        hosts.sort_by(|a, b| (a.id != node.id, &a.id).cmp(&(b.id != node.id, &b.id)));
        ensure!(
            hosts.first().is_some_and(|member| member.id == node.id),
            "{}",
            message("upgradeNotReady")
        );
        let fence = Fence {
            cluster: node.cluster_id.clone(),
            operation: uuid::Uuid::new_v4().simple().to_string(),
            generation: generation.checked_add(1).context(message("upgradeStale"))?,
        };
        Record {
            progress: Progress::new(
                fence,
                hosts.iter().map(|member| member.id.clone()).collect(),
                primary,
                protected,
            ),
            version: release.version.clone(),
            current,
            manifest: manifest.to_vec(),
            signature: signature.into(),
            offline,
            confirm_local,
            backup: None,
            recovery: None,
            recovery_published: false,
            baseline_schema: None,
            migrator: None,
            hosts,
            failure: None,
            abort_requested: false,
        }
    };
    ensure!(
        record.progress.fence.cluster == node.cluster_id,
        "{}",
        message("upgradeStale")
    );
    let release = ClusterRelease::from_signed(
        record.manifest.clone(),
        record.signature.clone(),
        Some(&record.version),
        &record.current,
    )?;
    if abort && !record.recovery_published {
        record.progress.outcome = Some(state::Outcome::Back);
        save(dir, RECORD, &record)?;
        print_status(&status(dir)?.unwrap());
        return Ok(());
    }
    if abort {
        ensure!(
            !record.progress.writes_allowed,
            "{}",
            message("upgradeWritesAllowed")
        );
        record.abort_requested = !record.progress.returning;
    }
    save(dir, RECORD, &record)?;
    drop(controller_guard);
    if record.backup.is_none() {
        let mut before = BTreeMap::new();
        for member in &record.hosts {
            require_quorum(&peers, &node).await?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let clock = tokio::time::timeout(
                Duration::from_secs(3),
                ask_host(
                    &peers,
                    &node,
                    member,
                    &record.progress.fence,
                    HostAction::Clock,
                ),
            )
            .await??;
            let observed = clock.value.as_u64().context(message("upgradeClock"))?;
            let end = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            ensure!(
                observed >= now.saturating_sub(30) && observed <= end.saturating_add(30),
                "{}",
                message("upgradeClock")
            );
            let reply = ask_host(
                &peers,
                &node,
                member,
                &record.progress.fence,
                HostAction::Prepare {
                    manifest: record.manifest.clone(),
                    signature: record.signature.clone(),
                    offline: record.offline.clone(),
                    current: record.current.clone(),
                },
            )
            .await?;
            before.insert(
                member.id.clone(),
                json!({"version":reply.value["version"], "image":reply.value["image"]}),
            );
        }
        let _mutation = maintenance_action(dir).await?;
        {
            let _controller = current_controller(dir, &record.progress.fence)?;
            ensure!(
                target_schema(dir, &node, &release).await?["compatible"] == true,
                "{}",
                message("upgradeSchema")
            );
            record.backup = Some(
                backup::prepare_upgrade(
                    dir,
                    &record.progress.fence.operation,
                    record.confirm_local,
                )
                .await?,
            );
        }
        record.recovery = Some(json!({
            "format": 1, "record": record, "members": before,
            "continue": "ferry cluster upgrade --continue",
            "return": "ferry cluster upgrade --abort",
            "restore": "ferry cluster start --restore <backup> --recovery <recovery-file>",
        }));
        checkpoint(dir, &record)?;
    }
    if !record.recovery_published {
        require_quorum(&peers, &node).await?;
        let _mutation = maintenance_action(dir).await?;
        {
            let _controller = current_controller(dir, &record.progress.fence)?;
            let backup = record.backup.as_ref().context(message("upgradeNotReady"))?;
            let recovery = record
                .recovery
                .as_ref()
                .context(message("upgradeNotReady"))?;
            backup::publish_upgrade_record(dir, backup, &serde_json::to_vec(recovery)?).await?;
        }
        record.recovery_published = true;
        record.recovery = None;
        checkpoint(dir, &record)?;
    }
    if record.progress.protected {
        let _serial = maintenance_action(dir).await?;
        let _controller = current_controller(dir, &record.progress.fence)?;
        begin_maintenance(dir, &record).await?;
    } else {
        for member in &record.hosts {
            adopt(&peers, &node, member, &record.progress.fence).await?;
        }
    }
    if record.abort_requested {
        require_quorum(&peers, &node).await?;
        choose_return(dir, &node, &release, &mut record).await?;
        publish_checkpoint(dir, &record).await?;
    }
    while let Some(step) = record.progress.next() {
        if !record.progress.returning && matches!(step, Step::Freeze(_) | Step::Check) {
            let current = Store::load(dir)?.context(message("upgradeNotReady"))?.get();
            ensure!(
                same_members(&current, &record.hosts),
                "{}",
                message("upgradePlanChanged")
            );
        }
        let available = async {
            require_quorum(&peers, &node).await?;
            if record.progress.protected && step != Step::Restore {
                consensus(dir, ConsensusAction::PrimaryReady)
                    .await
                    .context(message("upgradePrimaryLost"))?;
            }
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = available {
            record.failure = Some(error.to_string());
            checkpoint(dir, &record)?;
            return Err(error);
        }
        if step == Step::Migrate && record.baseline_schema.is_none() {
            let _mutation = maintenance_action(dir).await?;
            drop(current_controller(dir, &record.progress.fence)?);
            let report = target_schema(dir, &node, &release).await?;
            record.baseline_schema = Some(serde_json::from_value(report)?);
        }
        record.progress.begin(&step);
        publish_checkpoint(dir, &record).await?;
        match execute(dir, &peers, &node, &mut record, &release, &step).await {
            Ok(None) => {
                if !record.progress.returning {
                    record.failure = None;
                }
                record.progress.observed(&step);
                publish_checkpoint(dir, &record).await?;
            }
            Ok(Some(reason)) => {
                record.failure = Some(reason);
                choose_return(dir, &node, &release, &mut record).await?;
                publish_checkpoint(dir, &record).await?;
            }
            Err(error) => {
                record.failure = Some(format!("{error:#}"));
                checkpoint(dir, &record)?;
                return Err(error);
            }
        }
    }
    {
        let _controller = current_controller(dir, &record.progress.fence)?;
        end_maintenance(dir, &record).await?;
    }
    print_status(&status(dir)?.unwrap());
    if !abort && let Some(failure) = record.failure.as_deref() {
        bail!("{failure}");
    }
    Ok(())
}

async fn choose_return(
    dir: &Path,
    node: &Node,
    release: &ClusterRelease,
    record: &mut Record,
) -> anyhow::Result<()> {
    ensure!(
        !record.progress.writes_allowed,
        "{}",
        message("upgradeWritesAllowed")
    );
    if record.progress.returning {
        return Ok(());
    }
    if record.progress.protected {
        consensus(dir, ConsensusAction::PrimaryReady)
            .await
            .context(message("upgradePrimaryLost"))?;
    }
    record.abort_requested = true;
    checkpoint(dir, record)?;
    let _mutation = maintenance_action(dir).await?;
    let mut restore = record.progress.migration_intended;
    if restore {
        {
            let _controller = current_controller(dir, &record.progress.fence)?;
            remove_migrator(dir, &release.cluster.server_image, &record.progress.fence).await?;
        }
        let host: HostRecord = read(&dir.join(HOST_RECORD))?.context(message("upgradeNotReady"))?;
        if let Ok(report) = schema_report(dir, node, &host.baseline_image.pinned).await {
            let ready = report["ready"] == true;
            let observed: SchemaIdentity = serde_json::from_value(report)?;
            let compatible = record.baseline_schema.as_ref() == Some(&observed)
                || (release.cluster.rollback_compatible(&record.current)?
                    && target_schema(dir, node, release)
                        .await
                        .is_ok_and(|report| report["ready"] == true));
            restore = !(ready && compatible);
        }
    }
    record.progress.abort(restore)?;
    record.abort_requested = false;
    checkpoint(dir, record)
}

async fn remove_migrator(dir: &Path, image: &str, fence: &Fence) -> anyhow::Result<()> {
    if let Some(found) = inspect("container", MIGRATOR).await? {
        verify_migrator(dir, image, fence, &found).await?;
        let id = found["Id"].as_str().context(message("upgradeIdentity"))?;
        if found["State"]["Running"] == true {
            docker(&["stop", id], RUN).await?;
        }
        docker(&["rm", id], QUICK).await?;
    }
    Ok(())
}

async fn execute(
    dir: &Path,
    peers: &Peers,
    node: &Node,
    record: &mut Record,
    release: &ClusterRelease,
    step: &Step,
) -> anyhow::Result<Option<String>> {
    let fence = &record.progress.fence;
    let backup = record.backup.as_ref().context(message("upgradeNotReady"))?;
    let returning = record.progress.returning;
    let action = match step {
        Step::Freeze(id) => Some((id, HostAction::Freeze)),
        Step::Drain(id) => Some((id, HostAction::Drain)),
        Step::Stop(id) => Some((id, HostAction::Stop)),
        Step::Start(id) => Some((id, HostAction::Start)),
        Step::Open(id) => Some((id, HostAction::Open { returning })),
        Step::Release(id) => Some((id, HostAction::Release)),
        Step::Activate(id) => {
            if !activate(peers, node, record.member(id)?, fence, HostAction::Activate).await? {
                return Ok(Some(message("upgradeLauncher").into()));
            }
            None
        }
        Step::Return(id) => {
            ensure!(
                activate(peers, node, record.member(id)?, fence, HostAction::Return).await?,
                "{}",
                message("upgradeLauncher")
            );
            None
        }
        Step::Backup => {
            for member in &record.hosts {
                ask_host(peers, node, member, fence, HostAction::SealSql).await?;
            }
            let _mutation = maintenance_action(dir).await?;
            let _controller = current_controller(dir, fence)?;
            backup::make_upgrade(dir, backup).await?;
            None
        }
        Step::Migrate => {
            let _mutation = maintenance_action(dir).await?;
            return Ok((!migrate(dir, node, release, peers, record).await?)
                .then(|| message("upgradeSchema").into()));
        }
        Step::Restore => {
            let _mutation = maintenance_action(dir).await?;
            ensure!(
                !record.progress.writes_allowed,
                "{}",
                message("upgradeWritesAllowed")
            );
            if record.progress.protected {
                let _controller = current_controller(dir, fence)?;
                let volumes = backup::restore_upgrade(dir, backup).await?;
                consensus(
                    dir,
                    ConsensusAction::Restore {
                        fence: record.maintenance_fence(),
                        volumes,
                    },
                )
                .await?;
            } else {
                let volumes = {
                    let _controller = current_controller(dir, fence)?;
                    backup::restore_upgrade(dir, backup).await?
                };
                consensus(
                    dir,
                    ConsensusAction::RestoreStandalone {
                        fence: fence.clone(),
                        volumes,
                    },
                )
                .await?;
            }
            None
        }
        Step::Check => {
            if record.progress.restore && record.hosts.len() >= 2 {
                for member in &record.hosts {
                    drop(current_controller(dir, fence)?);
                    ask_host(peers, node, member, fence, HostAction::Protect).await?;
                }
            }
            if record.progress.restore && record.hosts.len() >= 2
                || !returning && record.hosts.len() == 2
            {
                let host = Docker::new(dir, &dir.join("sockets"))?;
                let deadline = tokio::time::Instant::now() + 2 * RUN;
                loop {
                    require_quorum(peers, node).await?;
                    let copies = host.primary_sql("SELECT count(*) FROM pg_stat_replication WHERE state='streaming' AND replay_lsn >= pg_current_wal_flush_lsn()").await?;
                    let caught_up =
                        copies.trim().parse::<usize>()? >= record.hosts.len().min(3) - 1;
                    let protected =
                        !record.progress.protected || confirmed(dir).await?.record.protected;
                    if caught_up && protected {
                        break;
                    }
                    ensure!(
                        tokio::time::Instant::now() < deadline,
                        "{}",
                        message("upgradeProtection")
                    );
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            for member in &record.hosts {
                require_quorum(peers, node).await?;
                let reply =
                    ask_host(peers, node, member, fence, HostAction::Check { returning }).await?;
                if !reply.healthy {
                    let reason = reply.value.as_str().unwrap_or(message("upgradeNotReady"));
                    ensure!(!returning, "{reason}");
                    return Ok(Some(reason.into()));
                }
            }
            if !returning {
                let _mutation = maintenance_action(dir).await?;
                let _controller = current_controller(dir, fence)?;
                remove_migrator(dir, &release.cluster.server_image, fence).await?;
            }
            None
        }
        Step::AllowWrites => {
            if record.progress.protected {
                let _controller = current_controller(dir, fence)?;
                let status = confirmed(dir).await?;
                decide(
                    dir,
                    failover::Command::AllowMaintenanceWrites {
                        epoch: status.record.epoch,
                        fence: record.maintenance_fence(),
                    },
                )
                .await?;
            }
            None
        }
    };
    if let Some((id, action)) = action {
        drop(current_controller(dir, fence)?);
        let reply = ask_host(peers, node, record.member(id)?, fence, action).await?;
        if !reply.healthy {
            return Ok(Some(
                reply
                    .value
                    .as_str()
                    .unwrap_or(message("upgradeNotReady"))
                    .into(),
            ));
        }
    }
    Ok(None)
}

async fn restore_database(peers: &Peers, fence: &Fence, restored: Volumes) -> anyhow::Result<()> {
    let store = peers.store();
    let dir = &store.dir;
    let _guard = wait_for_database_mutation(dir).await?;
    let _controller = current_controller(dir, fence)?;
    let progress = read::<Record>(&dir.join(RECORD))?
        .context(message("upgradeStale"))?
        .progress;
    let node = store.get();
    ensure!(
        node.cluster_id == fence.cluster
            && node.id == progress.primary
            && !progress.protected
            && progress.returning
            && progress.intent == Some(Step::Restore)
            && !progress.writes_allowed
            && sql_closed(dir),
        "{}",
        message("upgradeStale")
    );
    if node.database_volume() == restored.database && node.data_volume() == restored.files {
        hold_database(dir, false)?;
        return Ok(());
    }
    let host = Docker::new(dir, &dir.join("sockets"))?;
    for volume in [&restored.database, &restored.files] {
        ensure!(
            host.volume(volume).await?.flatten().as_deref() == Some(&node.cluster_id),
            "{}",
            message("upgradeIdentity")
        );
    }
    require_quorum(peers, &node).await?;
    hold_database(dir, true)?;
    let name = container::name(database::ROLE);
    if let Some(found) = inspect("container", &name).await? {
        let expected = inspect("image", database::IMAGE)
            .await?
            .context(message("upgradeIdentity"))?;
        ensure!(
            found["Config"]["Labels"][container::LABEL_CLUSTER].as_str() == Some(&node.cluster_id)
                && found["Image"] == expected["Id"]
                && found["Mounts"]
                    .as_array()
                    .is_some_and(|mounts| mounts.iter().any(|mount| {
                        mount["Name"].as_str() == Some(node.database_volume())
                            && mount["Destination"] == "/var/lib/postgresql/data"
                    })),
            "{}",
            message("upgradeIdentity")
        );
        let id = found["Id"].as_str().context(message("upgradeIdentity"))?;
        if found["State"]["Running"] == true {
            host.stop(id).await?;
        }
        host.remove(id).await?;
    }
    // The database launcher resolves its volume from this live store.
    store.update(|node| {
        node.database_volume = Some(restored.database);
        node.data_volume = Some(restored.files);
    })?;
    hold_database(dir, false)?;
    Ok(())
}

pub(super) async fn peer(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    store: &Arc<Store>,
    sender: &str,
) -> anyhow::Result<()> {
    let request = tokio::time::timeout(QUICK, read_frame(&mut stream)).await??;
    let answer = receive(store, request, sender).await;
    write_frame(&mut stream, &answer).await
}

async fn read_frame<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<T> {
    let length = stream.read_u32().await? as usize;
    ensure!(length <= 512 * 1024, "{}", message("upgradeIdentity"));
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    stream.write_u32(bytes.len().try_into()?).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_migrator_is_reconciled_only_from_a_changed_ready_schema() {
        let baseline = SchemaIdentity {
            applied: vec!["old".into()],
            floor: Some("1.0.0".into()),
        };
        let report = |applied: &[&str], floor: &str, ready| json!({"applied": applied, "floor": floor, "ready": ready});
        assert!(!migration_committed(&report(&["old"], "1.0.0", true), &baseline).unwrap());
        assert!(!migration_committed(&report(&["old"], "2.0.0", false), &baseline).unwrap());
        assert!(migration_committed(&report(&["old"], "2.0.0", true), &baseline).unwrap());
        assert!(migration_committed(&report(&["old", "new"], "1.0.0", true), &baseline).unwrap());
    }

    #[tokio::test]
    async fn database_restore_waits_for_a_running_launcher_to_release_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = database_mutation(dir.path()).unwrap();
        let mut restore = std::pin::pin!(wait_for_database_mutation(dir.path()));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), restore.as_mut())
                .await
                .is_err()
        );
        drop(launcher);
        let _restore = restore.await.unwrap();
        assert!(database_mutation(dir.path()).is_err());
    }

    #[tokio::test]
    async fn maintenance_waits_for_an_ordinary_action_to_release_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let action = ordinary(dir.path()).unwrap();
        let mut maintenance = std::pin::pin!(maintenance_action(dir.path()));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), maintenance.as_mut())
                .await
                .is_err()
        );
        drop(action);
        let _maintenance = maintenance.await.unwrap();
        assert!(ordinary(dir.path()).is_err());
    }

    #[test]
    fn the_durable_marker_blocks_ordinary_changes_without_a_running_node() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sockets")).unwrap();
        let guard = ordinary(dir.path()).unwrap();
        assert!(mutation(dir.path()).is_err());
        drop(guard);

        journal::write(&dir.path().join("sockets"), MARKER, b"held").unwrap();
        assert!(locked(dir.path()));
        assert!(entry_closed(dir.path()));
        assert!(ordinary(dir.path()).is_err());
        assert!(mutation(dir.path()).is_ok());
    }
}
