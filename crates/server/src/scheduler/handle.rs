//! This node's view of the scheduler, shared through `AppState`.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::mpsc;

/// One task handed to this node.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Dispatch {
    pub key: String,
    /// The `scheduler_runs` row, or 0 for an unrecorded (sub-minute) trigger.
    pub run_id: i64,
    pub shard: Option<(u32, u32)>,
    pub params: serde_json::Value,
}

#[derive(Default)]
struct Counter {
    ok: u64,
    failed: u64,
    last_ok_at: i64,
    last_failed_at: i64,
    last_ms: i64,
}

struct Inner {
    worker_id: i64,
    boot: String,
    active: AtomicBool,
    /// Set once this node has checked the gate at least once.
    decided: tokio::sync::watch::Sender<bool>,
    assignments: Mutex<HashMap<String, (i64, Vec<i64>)>>,
    counters: Mutex<HashMap<&'static str, Counter>>,
    sender: mpsc::UnboundedSender<Dispatch>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Dispatch>>>,
    handover: Mutex<Option<i64>>,
    busy: Mutex<std::collections::HashSet<&'static str>>,
    ids: Arc<crate::snowflake::Generator>,
    cluster: Option<Weak<crate::cluster::Cluster>>,
    /// False once this server is stopping: it finishes what it has.
    claiming: tokio::sync::watch::Sender<bool>,
}

/// The default handle (worker 0, never active) keeps every old code path:
/// tests and processes without a scheduler behave exactly as before.
#[derive(Clone)]
pub struct Handle(Arc<Inner>);

impl Default for Handle {
    fn default() -> Self {
        let handle = Self::new(0, String::new());
        // No scheduler task runs for it: the old code paths decide at once.
        handle.0.decided.send_replace(true);
        handle
    }
}

impl Handle {
    /// A handle with its own ID generator (tests, and the default handle).
    pub fn new(worker_id: i64, boot: String) -> Self {
        let ids =
            crate::snowflake::Generator::new((worker_id & 1023) as u16, std::time::Instant::now())
                .expect("worker id within range");
        Self::for_worker(worker_id, boot, Arc::new(ids), None)
    }
    /// The process's handle: run records use the worker's own ID lease.
    pub fn for_worker(
        worker_id: i64,
        boot: String,
        ids: Arc<crate::snowflake::Generator>,
        cluster: Option<&Arc<crate::cluster::Cluster>>,
    ) -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        Self(Arc::new(Inner {
            worker_id,
            boot,
            active: AtomicBool::new(false),
            decided: tokio::sync::watch::Sender::new(false),
            assignments: Mutex::default(),
            counters: Mutex::default(),
            sender,
            receiver: Mutex::new(Some(receiver)),
            handover: Mutex::default(),
            busy: Mutex::default(),
            ids,
            cluster: cluster
                .filter(|c| c.transport_name() == "direct")
                .map(Arc::downgrade),
            claiming: tokio::sync::watch::Sender::new(true),
        }))
    }
    fn cluster_alive(&self) -> bool {
        self.0
            .cluster
            .as_ref()
            .is_none_or(|cluster| cluster.upgrade().is_some_and(|c| !c.direct_lost()))
    }
    pub fn next_id(&self) -> crate::error::Result<i64> {
        if !self.cluster_alive() {
            return Err(crate::cluster::unavailable());
        }
        self.0.ids.next_id().map(i64::from).map_err(|error| {
            tracing::error!(%error, "scheduler ID generation failed");
            crate::error::ApiError::localized(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                crate::i18n::Message::new("state.idUnavailable"),
            )
        })
    }
    /// First step of stopping. Separate from the drain signal, which also
    /// fails retries, closes previews and ends running work.
    pub fn stop_claiming(&self) {
        self.0.claiming.send_replace(false);
    }
    /// Whether this server may take new work; asked only where work is taken.
    pub fn claiming(&self) -> bool {
        *self.0.claiming.borrow() && self.cluster_alive()
    }
    pub fn claiming_changes(&self) -> tokio::sync::watch::Receiver<bool> {
        self.0.claiming.subscribe()
    }
    pub fn worker_id(&self) -> i64 {
        self.0.worker_id
    }
    pub fn boot(&self) -> &str {
        &self.0.boot
    }
    pub fn active(&self) -> bool {
        self.0.active.load(Ordering::Acquire)
    }
    pub fn set_active(&self, on: bool) {
        self.0.active.store(on, Ordering::Release);
        self.0.decided.send_replace(true);
    }
    /// Waits for the first gate check, so start-up recovery knows whether the
    /// old single-process rules still apply. False if no check succeeded in
    /// 30 s: then nothing is known, and destructive old recovery must not run.
    pub async fn decided(&self) -> bool {
        self.decided_within(std::time::Duration::from_secs(30))
            .await
    }
    /// `decided()`, or `None` once the server starts shutting down: a server
    /// stopped right after start must not wait for the gate.
    pub async fn decided_or_drained(
        &self,
        drain: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Option<bool> {
        tokio::select! {
            decided = self.decided() => Some(decided),
            _ = drain.wait_for(|draining| *draining) => None,
        }
    }
    pub async fn decided_within(&self, limit: std::time::Duration) -> bool {
        let mut decided = self.0.decided.subscribe();
        matches!(
            tokio::time::timeout(limit, decided.wait_for(|value| *value)).await,
            Ok(Ok(_))
        )
    }
    pub fn set_assignment(&self, key: &str, epoch: i64, nodes: Vec<i64>) {
        lock(&self.0.assignments).insert(key.to_owned(), (epoch, nodes));
    }
    /// Whether this node handles item `id` of resident task `key`. While the
    /// scheduler is off every node handles everything, as before.
    pub fn owns(&self, key: &str, id: i64) -> bool {
        if !self.cluster_alive() {
            return false;
        }
        if !self.active() {
            return true;
        }
        self.shard(key)
            .is_some_and(|shard| super::routing::owns(id, shard))
    }
    /// Keeps the items of resident task `key` that belong to this node.
    pub fn retain_owned<T>(&self, key: &str, mut items: Vec<T>, id: impl Fn(&T) -> i64) -> Vec<T> {
        if self.active() || !self.cluster_alive() {
            items.retain(|item| self.owns(key, id(item)));
        }
        items
    }
    pub fn shard(&self, key: &str) -> Option<(u32, u32)> {
        let assignments = lock(&self.0.assignments);
        let (_, nodes) = assignments.get(key)?;
        super::routing::shard_of(nodes, self.0.worker_id)
    }
    pub fn assignment(&self, key: &str) -> Option<(i64, Vec<i64>)> {
        lock(&self.0.assignments).get(key).cloned()
    }
    pub fn record(&self, key: &'static str, ok: bool, elapsed_ms: i64) {
        let now = crate::db::now();
        let mut counters = lock(&self.0.counters);
        let counter = counters.entry(key).or_default();
        if ok {
            counter.ok += 1;
            counter.last_ok_at = now;
        } else {
            counter.failed += 1;
            counter.last_failed_at = now;
        }
        counter.last_ms = elapsed_ms;
    }
    pub fn counters(&self) -> serde_json::Value {
        let counters = lock(&self.0.counters);
        serde_json::Value::Object(
            counters
                .iter()
                .map(|(key, c)| {
                    (
                        (*key).to_owned(),
                        serde_json::json!({"ok":c.ok,"failed":c.failed,"last_ok_at":c.last_ok_at,"last_failed_at":c.last_failed_at,"last_ms":c.last_ms}),
                    )
                })
                .collect(),
        )
    }
    pub fn sender(&self) -> mpsc::UnboundedSender<Dispatch> {
        self.0.sender.clone()
    }
    /// Mark an unrecorded task running here; false if it already is.
    pub fn begin(&self, key: &'static str) -> bool {
        lock(&self.0.busy).insert(key)
    }
    pub fn end(&self, key: &'static str) {
        lock(&self.0.busy).remove(key);
    }
    /// Set when this node takes the scheduling lease over from another one:
    /// milliseconds since the previous node last renewed it.
    pub fn set_handover(&self, gap_ms: Option<i64>) {
        *lock(&self.0.handover) = gap_ms;
    }
    /// Read once by the first workspace dispatch after a takeover.
    pub fn take_handover(&self) -> Option<i64> {
        lock(&self.0.handover).take()
    }
    /// The executor takes the receiving end once.
    pub fn take_receiver(&self) -> Option<mpsc::UnboundedReceiver<Dispatch>> {
        lock(&self.0.receiver).take()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The same server state with another scheduler handle.
    pub(crate) fn with_handle(
        s: &crate::state::AppState,
        scheduler: Handle,
    ) -> crate::state::AppState {
        Arc::new(crate::state::State {
            conversation_changed: Default::default(),
            scheduler,
            ids: s.ids.clone(),
            db: s.db.clone(),
            data_dir: s.data_dir.clone(),
            instance_id: s.instance_id.clone(),
            server_mode: s.server_mode,
            secure_cookie: s.secure_cookie,
            bind: s.bind,
            vault: crate::vault::Vault::open(&s.data_dir, false).unwrap(),
            cluster: None,
            host_monitor: Default::default(),
            monitor: Default::default(),
            geoip: Default::default(),
        })
    }

    /// Two active nodes sharing an assignment, as the leader would set it.
    pub(crate) fn pair(key: &str) -> (Handle, Handle) {
        let (one, two) = (Handle::new(1, "a".into()), Handle::new(2, "b".into()));
        for handle in [&one, &two] {
            handle.set_active(true);
            handle.set_assignment(key, 1, vec![1, 2]);
        }
        (one, two)
    }

    #[test]
    fn retain_owned_splits_items_between_nodes() {
        let (one, two) = pair("repositories.poll");
        let items: Vec<i64> = (1..=10).collect();
        let first = one.retain_owned("repositories.poll", items.clone(), |id| *id);
        let second = two.retain_owned("repositories.poll", items.clone(), |id| *id);
        assert!(!first.is_empty() && !second.is_empty());
        let mut all = [first, second].concat();
        all.sort_unstable();
        assert_eq!(all, items);
        assert_eq!(
            Handle::default().retain_owned("repositories.poll", items.clone(), |id| *id),
            items
        );
    }

    #[test]
    fn handle_defaults_to_old_behaviour() {
        let handle = Handle::default();
        assert!(!handle.active());
        assert!(handle.owns("health.checks", 7));
        assert_eq!(handle.shard("health.checks"), None);
    }

    #[test]
    fn owns_follows_assignment() {
        let handle = Handle::new(5, "boot".into());
        handle.set_active(true);
        assert!(!handle.owns("health.checks", 1), "no assignment yet");
        handle.set_assignment("health.checks", 1, vec![3, 5]);
        assert_eq!(handle.shard("health.checks"), Some((1, 2)));
        assert!(handle.owns("health.checks", 1));
        assert!(!handle.owns("health.checks", 2));
        handle.set_assignment("health.checks", 2, vec![]);
        assert!(!handle.owns("health.checks", 1), "paused");
        handle.set_active(false);
        assert!(handle.owns("health.checks", 2), "scheduler off: everything");
    }

    #[test]
    fn counters_accumulate() {
        let handle = Handle::new(5, "boot".into());
        handle.record("alerts.evaluate", true, 12);
        handle.record("alerts.evaluate", false, 30);
        let value = handle.counters();
        assert_eq!(value["alerts.evaluate"]["ok"], 1);
        assert_eq!(value["alerts.evaluate"]["failed"], 1);
        assert_eq!(value["alerts.evaluate"]["last_ms"], 30);
        assert!(handle.take_receiver().is_some());
        assert!(handle.take_receiver().is_none());
    }
}
