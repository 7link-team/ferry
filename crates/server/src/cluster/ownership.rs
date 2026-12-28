//! Ownership and reservations for directly connected servers.
use super::{
    Owner, OwnershipRevision, RENEW_EVERY,
    leases::{GIVE_UP, Leases, Record, RecordChange, new_revision},
    unavailable,
};
use crate::entities::{cluster_leases as rows, hosts};
use crate::{error::Result, snowflake::Id};
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    TransactionTrait,
    sea_query::{Expr, ExprTrait, Query},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc, oneshot, watch};

const CAS_ATTEMPTS: usize = 64;

struct Timing {
    renew: Duration,
    give_up: Duration,
    reconcile: Duration,
    idle: Duration,
    poll: Duration,
    clock: Box<dyn Fn() -> Duration + Send + Sync>,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            renew: RENEW_EVERY,
            give_up: GIVE_UP,
            reconcile: RENEW_EVERY,
            idle: RENEW_EVERY,
            poll: Duration::from_millis(200),
            clock: Box::new(boot_time),
        }
    }
}

fn boot_time() -> Duration {
    #[cfg(target_os = "linux")]
    {
        use rustix::time::{ClockId, clock_gettime};
        let now = clock_gettime(ClockId::Boottime);
        Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::{sync::OnceLock, time::Instant};
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }
}

pub(crate) struct Node {
    id: String,
    lease: String,
    leases: Leases,
    timing: Timing,
    last_grant: Mutex<Option<Duration>>,
    lost: watch::Sender<bool>,
    runtime: tokio::runtime::Handle,
    reservations: Mutex<HashMap<String, Weak<Slot>>>,
    owner_cleanup: Mutex<HashSet<(String, i64)>>,
    pending_owner_updates: Mutex<HashMap<(String, i64), i64>>,
}

impl Node {
    /// The caller must already hold the member's data-directory lock.
    pub(crate) async fn start(db: DatabaseConnection, member: &str) -> anyhow::Result<Arc<Self>> {
        Self::start_with(Leases::new(db, member.into())?, member, Timing::default()).await
    }

    pub(crate) async fn start_on_route(
        db: DatabaseConnection,
        member: &str,
        route: Arc<super::database_route::DatabaseRoute>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::start_with(
            Leases::new(db, member.into())?.on_route(route),
            member,
            Timing::default(),
        )
        .await
    }

    pub(crate) fn database_route(&self) -> Option<&super::database_route::DatabaseRoute> {
        self.leases.route()
    }

    pub(crate) fn may_reclaim(&self) -> bool {
        self.leases.may_reclaim()
    }

    async fn start_with(leases: Leases, member: &str, timing: Timing) -> anyhow::Result<Arc<Self>> {
        leases.let_go_of_earlier().await?;
        let (id, started, revision) = match Self::claim_boot(&leases, member, &timing).await {
            Ok(grant) => grant,
            Err(_) => Self::claim_boot(&leases, member, &timing).await?,
        };
        let node = Arc::new(Self {
            lease: node_key(&id),
            id,
            leases,
            timing,
            last_grant: Mutex::new(Some(started)),
            lost: watch::channel(false).0,
            runtime: tokio::runtime::Handle::current(),
            reservations: Mutex::default(),
            owner_cleanup: Mutex::default(),
            pending_owner_updates: Mutex::default(),
        });
        anyhow::ensure!(
            node.held(),
            "cluster node lease confirmation arrived too late"
        );
        tokio::spawn(Self::renew_loop(
            Arc::downgrade(&node),
            revision,
            node.timing.renew,
        ));
        tokio::spawn(Self::clean_owners(
            Arc::downgrade(&node),
            node.timing.reconcile,
        ));
        Ok(node)
    }

    async fn claim_boot(
        leases: &Leases,
        member: &str,
        timing: &Timing,
    ) -> anyhow::Result<(String, Duration, i64)> {
        let id = format!("{member}.{}", uuid::Uuid::new_v4().simple());
        let started = (timing.clock)();
        let revision = leases
            .create_once(&node_key(&id), "")
            .await?
            .ok_or_else(|| anyhow::anyhow!("cluster node ID already exists"))?;
        Ok((id, started, revision))
    }

    pub(crate) async fn finish(&self) -> anyhow::Result<()> {
        self.check_grant(None, true);
        self.leases.end_boot(&self.lease).await?;
        Ok(())
    }

    pub(super) fn start_sweeping(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let hour = Duration::from_secs(3600);
            loop {
                tokio::time::sleep(hour).await;
                let Some(node) = weak.upgrade() else { return };
                let mut lost = node.lost();
                tokio::select! {
                    _ = lost.wait_for(|lost| *lost) => return,
                    result = node.sweep() => if result.is_err() {
                        super::diagnostic("direct", "sweep", "cleanup_failed");
                    },
                }
            }
        });
    }

    async fn sweep(&self) -> Result<()> {
        if !self.may_reclaim() {
            return Ok(());
        }
        self.verify().await?;
        self.leases.sweep(Duration::ZERO).await?;
        let mut after = String::new();
        loop {
            let batch = rows::Entity::find()
                .filter(rows::Column::Name.gt(&after))
                .filter(
                    rows::Column::Name
                        .like("owner.%")
                        .or(rows::Column::Name.like("reservation.%")),
                )
                .filter(rows::Column::Member.eq(""))
                .order_by_asc(rows::Column::Name)
                .limit(256)
                .all(self.leases.database())
                .await?;
            if batch.is_empty() {
                return Ok(());
            }
            for row in batch {
                self.require_held()?;
                after = row.name;
                let Some((kind, host)) = after.split_once('.') else {
                    continue;
                };
                let Ok(host) = host.parse::<i64>() else {
                    continue;
                };
                if hosts::Entity::find_by_id(host)
                    .one(self.leases.database())
                    .await?
                    .is_some()
                {
                    continue;
                }
                let holders = if kind == "owner" {
                    let owner: Owner = decode(&row.value)?;
                    BTreeSet::from([owner.node])
                } else {
                    decode::<Reservations>(&row.value)?.holders()
                };
                let mut gone = true;
                for id in holders {
                    if self.live(&id).await? {
                        gone = false;
                        break;
                    }
                }
                if gone {
                    self.require_held()?;
                    if !self.may_reclaim() {
                        return Ok(());
                    }
                    let host_exists = Expr::exists(
                        Query::select()
                            .expr(Expr::val(1))
                            .from(hosts::Entity)
                            .and_where(hosts::Column::Id.eq(host))
                            .to_owned(),
                    );
                    let deletion = rows::Entity::delete_many()
                        .filter(rows::Column::Name.eq(&after))
                        .filter(rows::Column::Revision.eq(row.revision))
                        .filter(host_exists.not());
                    let tx = self.leases.database().begin().await?;
                    if !self.may_reclaim() {
                        return Ok(());
                    }
                    deletion.exec(&tx).await?;
                    tx.commit().await?;
                }
            }
        }
    }

    pub(super) async fn owner_snapshot(&self, host: &str) -> Result<Option<(i64, bool)>> {
        self.verify().await?;
        let Some(record) = self.leases.record(&format!("owner.{host}")).await? else {
            self.require_held()?;
            return Ok(None);
        };
        let owner: Owner = decode(&record.value)?;
        let alive = self.live(&owner.node).await?;
        self.require_held()?;
        Ok(Some((record.revision, alive)))
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) async fn shared_record(&self, key: &str) -> Result<Option<Record>> {
        self.require_held()?;
        Ok(self.leases.record(key).await?)
    }

    pub(crate) async fn edit_shared_record(
        &self,
        key: &str,
        change: RecordChange<'_>,
    ) -> Result<bool> {
        self.require_held()?;
        let changed = self
            .leases
            .edit_record(Some(&self.lease), key, change)
            .await?;
        self.require_held()?;
        Ok(changed.is_some())
    }

    pub(crate) async fn fence_transaction(
        &self,
        txn: &sea_orm::DatabaseTransaction,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(self.held(), "cluster node lease has expired");
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        anyhow::ensure!(
            self.leases.touch_node(txn, &self.lease, &nonce).await? && self.held(),
            "cluster node lease was lost"
        );
        Ok(())
    }

    pub(crate) fn lost(&self) -> watch::Receiver<bool> {
        self.lost.subscribe()
    }

    pub(crate) fn held(&self) -> bool {
        self.check_grant(None, false)
    }

    fn check_grant(&self, renewed: Option<Duration>, lost: bool) -> bool {
        let mut last = locked(&self.last_grant);
        let Some(granted) = *last else { return false };
        if lost || (self.timing.clock)().saturating_sub(granted) >= self.timing.give_up {
            *last = None;
            let report = self.lost.clone();
            self.runtime.spawn(async move {
                report.send_replace(true);
            });
            return false;
        }
        if let Some(started) = renewed {
            *last = Some(started);
        }
        true
    }

    fn require_held(&self) -> Result<()> {
        self.held().then_some(()).ok_or_else(unavailable)
    }

    async fn verify(&self) -> Result<()> {
        self.require_held()?;
        if self.leases.get(&self.lease).await?.is_none() {
            self.check_grant(None, true);
        }
        self.require_held()
    }

    async fn settle(&self) -> Result<()> {
        self.require_held()?;
        if !self.leases.settle_node_writes(&self.lease).await? {
            self.check_grant(None, true);
        }
        self.require_held()
    }

    async fn renew_loop(weak: Weak<Self>, mut revision: i64, renew: Duration) {
        let mut ticks = tokio::time::interval(renew);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticks.tick().await;
        loop {
            let Some(node) = weak.upgrade() else { return };
            let poll = node.timing.poll;
            if !node.held() {
                return;
            }
            drop(node);
            tokio::select! {
                _ = tokio::time::sleep(poll) => continue,
                _ = ticks.tick() => {}
            }
            let Some(node) = weak.upgrade() else { return };
            if !node.held() {
                return;
            }
            let started = (node.timing.clock)();
            let renewal = node.leases.update(&node.lease, "", revision);
            tokio::pin!(renewal);
            loop {
                tokio::select! {
                    result = &mut renewal => {
                        match result {
                            Ok(Some(next)) => {
                                if !node.check_grant(Some(started), false) { return; }
                                revision = next;
                            }
                            Ok(None) => { node.check_grant(None, true); return; }
                            Err(_) => { if !node.held() { return; } }
                        }
                        break;
                    }
                    _ = tokio::time::sleep(poll) => {
                        if !node.held() || weak.strong_count() == 1 { return; }
                    }
                }
            }
        }
    }

    async fn live(&self, id: &str) -> Result<bool> {
        if id == self.id {
            self.verify().await?;
            return Ok(true);
        }
        let key = node_key(id);
        let lease = self.leases.get(&key).await?;
        if !self.may_reclaim() {
            return Ok(true);
        }
        let Some(lease) = lease else { return Ok(false) };
        self.require_held()?;
        if self.leases.remove_abandoned(&key, lease.revision).await? {
            return Ok(false);
        }
        Ok(true)
    }

    pub(crate) async fn node_alive(&self, id: &str) -> Result<bool> {
        self.verify().await?;
        let live = self.live(id).await?;
        self.require_held()?;
        Ok(live)
    }

    pub(crate) async fn acquire_owner(
        self: &Arc<Self>,
        host: &str,
        workspace: Id,
        fence: String,
    ) -> Result<(Owner, OwnershipRevision)> {
        self.verify().await?;
        let owner = Owner {
            node: self.id.clone(),
            fence,
            workspace,
            info: None,
        };
        let key = format!("owner.{host}");
        for _ in 0..CAS_ATTEMPTS {
            let current = self.leases.record(&key).await?;
            if let Some(record) = &current {
                if self.live(&decode::<Owner>(&record.value)?.node).await? {
                    return Err(unavailable());
                }
            }
            if let Some(revision) = self
                .write_owner(&key, &owner, current.map(|row| row.revision))
                .await?
            {
                return Ok((owner, revision));
            }
            self.verify().await?;
        }
        Err(unavailable())
    }

    pub(crate) async fn update_owner(
        self: &Arc<Self>,
        host: &str,
        owner: &Owner,
        revision: OwnershipRevision,
    ) -> Result<OwnershipRevision> {
        self.verify().await?;
        let key = format!("owner.{host}");
        let pending = (key.clone(), revision.0 as i64);
        let attempted = locked(&self.pending_owner_updates).get(&pending).copied();
        if attempted.is_some() {
            // An unanswered edit may still commit. Serialize with it before
            // deciding which revision the runner still owns.
            self.settle().await?;
        }
        let record = self.leases.record(&key).await?.ok_or_else(unavailable)?;
        let mut current: Owner = decode(&record.value)?;
        if current.node != self.id
            || owner.node != self.id
            || record.fence != owner.fence
            || (record.revision != pending.1 && Some(record.revision) != attempted)
        {
            locked(&self.pending_owner_updates).remove(&pending);
            return Err(unavailable());
        }
        self.require_held()?;
        if attempted == Some(record.revision) && self.leases.needs_durable_readback() {
            if !self.leases.confirm_revision(&key, record.revision).await? {
                return Err(unavailable());
            }
            self.require_held()?;
        }
        current.info = owner.info.clone();
        let value = encode(&current)?;
        if value == record.value {
            locked(&self.pending_owner_updates).remove(&pending);
            return Ok(OwnershipRevision(record.revision as u64));
        }
        let next = if record.revision == pending.1 {
            new_revision()
        } else {
            // First return the recovered revision. The next refresh can
            // publish any changes made while the database was unavailable.
            locked(&self.pending_owner_updates).remove(&pending);
            return Ok(OwnershipRevision(record.revision as u64));
        };
        locked(&self.pending_owner_updates).insert(pending.clone(), next);
        self.require_held()?;
        let written = self
            .leases
            .edit_record_at(
                Some(&self.lease),
                &key,
                RecordChange::Replace {
                    old: record.revision,
                    value: &value,
                    fence: &owner.fence,
                },
                next,
            )
            .await?;
        self.require_held()?;
        locked(&self.pending_owner_updates).remove(&pending);
        written
            .map(|revision| OwnershipRevision(revision as u64))
            .ok_or_else(unavailable)
    }

    async fn write_owner(
        self: &Arc<Self>,
        key: &str,
        owner: &Owner,
        old: Option<i64>,
    ) -> Result<Option<OwnershipRevision>> {
        self.require_held()?;
        if owner.fence.len() > 64 {
            return Err(unavailable());
        }
        let value = encode(owner)?;
        let fence = owner.fence.clone();
        let key = key.to_owned();
        let node = self.clone();
        let write = tokio::spawn(async move {
            let revision = new_revision();
            let cleanup = OwnerCleanup {
                node: node.clone(),
                key,
                revision,
            };
            let change = match old {
                Some(old) => RecordChange::Replace {
                    old,
                    value: &value,
                    fence: &fence,
                },
                None => RecordChange::Insert {
                    value: &value,
                    fence: &fence,
                },
            };
            node.require_held()?;
            let written = if old.is_some() {
                node.leases
                    .edit_record_reclaiming(&node.lease, &cleanup.key, change, revision)
                    .await?
            } else {
                node.leases
                    .edit_record_at(Some(&node.lease), &cleanup.key, change, revision)
                    .await?
            };
            if written.is_none() {
                cleanup.disarm();
                return Ok(None);
            }
            Ok::<_, crate::error::ApiError>(Some(cleanup))
        });
        let Some(cleanup) = write.await.map_err(|_| unavailable())?? else {
            return Ok(None);
        };
        self.verify().await?;
        let revision = OwnershipRevision(cleanup.revision as u64);
        cleanup.disarm();
        Ok(Some(revision))
    }

    pub(crate) async fn owner(&self, host: &str) -> Result<Option<Owner>> {
        Ok(self
            .owner_with_revision(host)
            .await?
            .map(|(owner, _)| owner))
    }

    pub(crate) async fn owner_with_revision(
        &self,
        host: &str,
    ) -> Result<Option<(Owner, OwnershipRevision)>> {
        self.verify().await?;
        let Some(record) = self.leases.record(&format!("owner.{host}")).await? else {
            self.require_held()?;
            return Ok(None);
        };
        let owner: Owner = decode(&record.value)?;
        let alive = self.live(&owner.node).await?;
        self.require_held()?;
        Ok(alive.then_some((owner, OwnershipRevision(record.revision as u64))))
    }

    pub(crate) async fn release(
        self: &Arc<Self>,
        host: &str,
        revision: OwnershipRevision,
    ) -> Result<bool> {
        self.require_held()?;
        let key = format!("owner.{host}");
        let old = revision.0 as i64;
        let attempted = locked(&self.pending_owner_updates).remove(&(key.clone(), old));
        let cleanup = OwnerCleanup {
            node: self.clone(),
            key: key.clone(),
            revision: old,
        };
        let replacement = attempted.map(|revision| OwnerCleanup {
            node: self.clone(),
            key,
            revision,
        });
        if replacement.is_some() {
            self.settle().await?;
        }
        let mut deleted = self.release_owner(&cleanup.key, cleanup.revision).await?;
        if let Some(replacement) = replacement {
            deleted |= self
                .release_owner(&replacement.key, replacement.revision)
                .await?;
            replacement.disarm();
        }
        self.verify().await?;
        cleanup.disarm();
        Ok(deleted)
    }

    async fn release_owner(&self, key: &str, old: i64) -> Result<bool> {
        self.require_held()?;
        let Some(record) = self.leases.record(key).await? else {
            return Ok(false);
        };
        if record.revision != old || decode::<Owner>(&record.value)?.node != self.id {
            return Ok(false);
        }
        self.delete_record(key, old).await
    }

    pub(crate) async fn revoke(&self, host: &str, fence: &str) -> Result<bool> {
        self.verify().await?;
        let key = format!("owner.{host}");
        for _ in 0..CAS_ATTEMPTS {
            let record = self.leases.record(&key).await?;
            self.require_held()?;
            let Some(record) = record else {
                return Ok(false);
            };
            if record.fence != fence {
                return Ok(false);
            }
            if self.delete_record(&key, record.revision).await? {
                return Ok(true);
            }
            self.verify().await?;
        }
        Err(unavailable())
    }

    async fn delete_record(&self, key: &str, old: i64) -> Result<bool> {
        self.require_held()?;
        let changed = self
            .leases
            .edit_record(Some(&self.lease), key, RecordChange::Delete { old })
            .await?;
        self.verify().await?;
        Ok(changed.is_some())
    }

    async fn clean_owners(weak: Weak<Self>, interval: Duration) {
        loop {
            tokio::time::sleep(interval).await;
            let Some(node) = weak.upgrade() else { return };
            if !node.held() {
                return;
            }
            let pending = locked(&node.owner_cleanup).clone();
            if pending.is_empty() || !node.may_reclaim() || node.settle().await.is_err() {
                continue;
            }
            for (key, old) in pending {
                if node.release_owner(&key, old).await.is_ok() {
                    locked(&node.owner_cleanup).remove(&(key, old));
                }
            }
        }
    }
}

struct OwnerCleanup {
    node: Arc<Node>,
    key: String,
    revision: i64,
}

impl OwnerCleanup {
    fn disarm(mut self) {
        self.key.clear();
    }
}

impl Drop for OwnerCleanup {
    fn drop(&mut self) {
        if !self.key.is_empty() {
            locked(&self.node.owner_cleanup).insert((std::mem::take(&mut self.key), self.revision));
        }
    }
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
struct Reservations {
    readers: BTreeSet<String>,
    writer: Option<String>,
    waiting: Option<String>,
}

impl Reservations {
    fn empty(&self) -> bool {
        self.readers.is_empty() && self.writer.is_none() && self.waiting.is_none()
    }

    fn holders(&self) -> BTreeSet<String> {
        self.readers
            .iter()
            .chain(self.writer.iter())
            .chain(self.waiting.iter())
            .cloned()
            .collect()
    }

    fn remove(&mut self, id: &str) {
        self.readers.remove(id);
        if self.writer.as_deref() == Some(id) {
            self.writer = None;
        }
        if self.waiting.as_deref() == Some(id) {
            self.waiting = None;
        }
    }
}

struct Slot {
    requests: mpsc::UnboundedSender<Request>,
    changed: Arc<Notify>,
}

struct Request {
    write: bool,
    reply: oneshot::Sender<Result<Reservation>>,
}

#[derive(Default)]
struct Local {
    pending: VecDeque<Request>,
    readers: Vec<Weak<Permit>>,
    writer: Weak<Permit>,
    reading: bool,
    idle_since: Option<Duration>,
    dirty: bool,
    uncertain: bool,
}

struct Permit(AtomicBool);

pub(crate) struct Reservation {
    node: Arc<Node>,
    permit: Arc<Permit>,
    changed: Arc<Notify>,
}

impl Reservation {
    pub(crate) fn valid(&self) -> bool {
        self.node.held() && self.permit.0.load(Ordering::Acquire)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.permit.0.store(false, Ordering::Release);
        self.changed.notify_one();
    }
}

fn active(permit: &Weak<Permit>) -> bool {
    permit
        .upgrade()
        .is_some_and(|permit| permit.0.load(Ordering::Acquire))
}

impl Node {
    pub(crate) async fn reserve(self: &Arc<Self>, host: &str, write: bool) -> Result<Reservation> {
        self.require_held()?;
        let key = format!("reservation.{host}");
        let (reply, received) = oneshot::channel();
        {
            let mut slots = locked(&self.reservations);
            let slot = slots.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
                let (requests, incoming) = mpsc::unbounded_channel();
                let slot = Arc::new(Slot {
                    requests,
                    changed: Arc::new(Notify::new()),
                });
                slots.insert(key.clone(), Arc::downgrade(&slot));
                tokio::spawn(Self::run_slot(
                    Arc::downgrade(self),
                    slot.clone(),
                    key,
                    host.to_owned(),
                    incoming,
                ));
                slot
            });
            slot.requests
                .send(Request { write, reply })
                .map_err(|_| unavailable())?;
        }
        let mut lost = self.lost();
        let guard = tokio::select! {
            received = received => received.map_err(|_| unavailable())??,
            _ = lost.wait_for(|lost| *lost) => return Err(unavailable()),
        };
        guard.valid().then_some(guard).ok_or_else(unavailable)
    }

    async fn run_slot(
        weak: Weak<Self>,
        slot: Arc<Slot>,
        key: String,
        host: String,
        mut incoming: mpsc::UnboundedReceiver<Request>,
    ) {
        let mut local = Local::default();
        loop {
            let Some(node) = weak.upgrade() else { return };
            if !node.held() {
                return;
            }
            while let Ok(request) = incoming.try_recv() {
                local.pending.push_back(request);
            }
            local.pending.retain(|request| !request.reply.is_closed());
            if node
                .reconcile_reservations(&key, &host, &slot, &mut local)
                .await
                .is_err()
            {
                local.dirty = true;
                local.uncertain = true;
                for request in local.pending.drain(..) {
                    let _ = request.reply.send(Err(unavailable()));
                }
            }
            if !local.dirty && !local.reading && !active(&local.writer) && local.pending.is_empty()
            {
                let mut slots = locked(&node.reservations);
                if incoming.is_empty() {
                    slots.remove(&key);
                    return;
                }
            }
            let delay = if local.reading && local.readers.is_empty() || !local.pending.is_empty() {
                node.timing.poll
            } else {
                node.timing.reconcile
            };
            drop(node);
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = slot.changed.notified() => {}
                request = incoming.recv() => {
                    let Some(request) = request else { return };
                    local.pending.push_back(request);
                }
            }
        }
    }

    async fn reconcile_reservations(
        self: &Arc<Self>,
        key: &str,
        host: &str,
        slot: &Slot,
        local: &mut Local,
    ) -> Result<()> {
        if local.uncertain {
            self.settle().await?;
            local.uncertain = false;
        }
        self.verify().await?;
        let entry = self.leases.record(key).await?;
        let before: Reservations = entry
            .as_ref()
            .map(|record| decode(&record.value))
            .transpose()?
            .unwrap_or_default();
        let mut after = before.clone();
        let mut reclaiming = false;
        for id in before.holders() {
            if id != self.id && !self.live(&id).await? {
                after.remove(&id);
                reclaiming = true;
            }
        }
        let wants_read = local.pending.iter().any(|request| !request.write)
            && super::reader_may_reserve(self.leases.database(), host).await?;
        let grant = local.plan(self, &mut after, wants_read);
        self.require_held()?;
        if !self
            .save_reservations(key, entry.as_ref(), &before, &after, reclaiming)
            .await?
        {
            local.dirty = true;
            return Ok(());
        }
        self.verify().await?;
        local.accept(self, slot, &after, grant);
        Ok(())
    }

    async fn save_reservations(
        &self,
        key: &str,
        entry: Option<&Record>,
        before: &Reservations,
        after: &Reservations,
        reclaiming: bool,
    ) -> Result<bool> {
        let value;
        let change = match entry {
            None if after.empty() => return Ok(true),
            Some(record) if after.empty() => RecordChange::Delete {
                old: record.revision,
            },
            _ if before == after => return Ok(true),
            Some(record) => {
                value = encode(after)?;
                RecordChange::Replace {
                    old: record.revision,
                    value: &value,
                    fence: "",
                }
            }
            None => {
                value = encode(after)?;
                RecordChange::Insert {
                    value: &value,
                    fence: "",
                }
            }
        };
        let written = if reclaiming {
            self.leases
                .edit_record_reclaiming(&self.lease, key, change, new_revision())
                .await?
        } else {
            self.leases
                .edit_record(Some(&self.lease), key, change)
                .await?
        };
        Ok(written.is_some())
    }
}

impl Local {
    fn plan(&mut self, node: &Node, locks: &mut Reservations, wants_read: bool) -> Option<bool> {
        self.readers.retain(active);
        let id = node.id();
        let wants_write = self.pending.iter().any(|request| request.write);

        if locks.waiting.as_deref() == Some(id) && !wants_write {
            locks.waiting = None;
        }
        if wants_write && locks.waiting.is_none() {
            locks.waiting = Some(id.into());
        }

        if active(&self.writer) {
            if locks.writer.is_none()
                && locks.readers.is_empty()
                && locks.waiting.as_deref().is_none_or(|waiting| waiting == id)
            {
                locks.writer = Some(id.into());
            }
        } else if locks.writer.as_deref() == Some(id) {
            locks.writer = None;
        }

        if !self.readers.is_empty() {
            self.idle_since = None;
            if locks.writer.is_none() && locks.waiting.is_none() {
                locks.readers.insert(id.into());
            }
        } else {
            let now = (node.timing.clock)();
            let keep_idle = self.reading
                && locks.waiting.is_none()
                && now.saturating_sub(*self.idle_since.get_or_insert(now)) < node.timing.idle;
            if !keep_idle {
                locks.readers.remove(id);
            }
        }

        if wants_write
            && locks.writer.is_none()
            && locks.readers.is_empty()
            && locks.waiting.as_deref() == Some(id)
        {
            locks.waiting = None;
            locks.writer = Some(id.into());
            return Some(true);
        }
        if locks.writer.is_none() && locks.waiting.is_none() && wants_read {
            locks.readers.insert(id.into());
            return Some(false);
        }
        None
    }

    fn accept(&mut self, node: &Arc<Node>, slot: &Slot, locks: &Reservations, grant: Option<bool>) {
        if !locks.readers.contains(node.id()) {
            for permit in self.readers.drain(..).filter_map(|permit| permit.upgrade()) {
                permit.0.store(false, Ordering::Release);
            }
            self.idle_since = None;
        }
        if locks.writer.as_deref() != Some(node.id()) {
            if let Some(permit) = self.writer.upgrade() {
                permit.0.store(false, Ordering::Release);
            }
        }

        let mut granted_reader = false;
        if let Some(write) = grant {
            while let Some(index) = self
                .pending
                .iter()
                .position(|request| request.write == write)
            {
                let request = self.pending.remove(index).expect("pending reservation");
                if request.reply.is_closed() {
                    continue;
                }
                let permit = Arc::new(Permit(AtomicBool::new(true)));
                let guard = Reservation {
                    node: node.clone(),
                    permit: permit.clone(),
                    changed: slot.changed.clone(),
                };
                if request.reply.send(Ok(guard)).is_err() {
                    continue;
                }
                if write {
                    self.writer = Arc::downgrade(&permit);
                    break;
                }
                self.readers.push(Arc::downgrade(&permit));
                granted_reader = true;
            }
        }
        if granted_reader {
            self.idle_since = None;
        }
        self.reading = locks.readers.contains(node.id()) && (self.reading || granted_reader);
        // Cancellation can win after the SQL committed or even after the reply was sent.
        self.dirty = locks.readers.contains(node.id()) && !self.reading
            || locks.writer.as_deref() == Some(node.id()) && !active(&self.writer)
            || locks.waiting.as_deref() == Some(node.id())
                && self.pending.iter().all(|request| request.reply.is_closed());
    }
}

fn node_key(id: &str) -> String {
    format!("node.{id}")
}

fn locked<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

fn decode<T: DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|_| unavailable())
}

fn encode<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests;
