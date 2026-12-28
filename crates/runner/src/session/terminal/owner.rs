//! Runner-lifetime terminal ownership. Control reconnects do not own Jobs.
use anyhow::{Result, ensure};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};

#[cfg(all(windows, target_arch = "x86_64"))]
use {
    super::{input, output},
    crate::agent::terminal_hook as hook,
    crate::session::terminal::{
        journal::{Binding, BootId, Journal, Proof, Recovery, Stage},
        windows::{InputStop, JobProcess},
    },
    ferry_protocol::terminal_conversation::{
        ClientMessage, Frame, FromRunner, Identity, InputStatus, RightsVerdict, ServerMessage,
        StartPermit, ViewerAction, ViewerEvent,
    },
    std::{
        collections::HashMap,
        fs::{File, OpenOptions},
        sync::{
            Mutex, MutexGuard,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    },
};

#[cfg(all(windows, target_arch = "x86_64"))]
const ADMISSION: Duration = Duration::from_millis(500);

#[cfg(all(windows, target_arch = "x86_64"))]
const STOP: Duration = Duration::from_secs(5);

#[cfg(all(windows, target_arch = "x86_64"))]
const RIGHTS_REFRESH: Duration = Duration::from_millis(450);

pub(crate) struct Owners {
    root: PathBuf,
    gate: Arc<RwLock<()>>,
    first_lane: tokio::sync::Notify,
    #[cfg(all(windows, target_arch = "x86_64"))]
    channel_fence: Mutex<u64>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    input_fence: std::sync::RwLock<()>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    active_fence: std::sync::atomic::AtomicU64,
    #[cfg(all(windows, target_arch = "x86_64"))]
    registry: Mutex<Registry>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    installation: Mutex<Option<(File, String)>>,
}

impl Owners {
    pub(crate) fn new(state_dir: &Path) -> Self {
        Self {
            root: state_dir.join("terminal-conversations"),
            gate: Arc::new(RwLock::new(())),
            first_lane: tokio::sync::Notify::new(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            channel_fence: Mutex::new(0),
            #[cfg(all(windows, target_arch = "x86_64"))]
            input_fence: std::sync::RwLock::new(()),
            #[cfg(all(windows, target_arch = "x86_64"))]
            active_fence: std::sync::atomic::AtomicU64::new(0),
            #[cfg(all(windows, target_arch = "x86_64"))]
            registry: Mutex::new(Registry::default()),
            #[cfg(all(windows, target_arch = "x86_64"))]
            installation: Mutex::new(None),
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn has_installation(&self) -> Result<bool> {
        Ok(self.root.join("installation.id").try_exists()?)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn installation_id(&self) -> Result<String> {
        use anyhow::Context;
        use std::{
            io::{Read, Write},
            os::windows::fs::{MetadataExt, OpenOptionsExt},
        };
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        };

        let mut installation = lock(&self.installation)?;
        if let Some((_, id)) = installation.as_ref() {
            return Ok(id.clone());
        }

        std::fs::create_dir_all(&self.root)?;
        let metadata = std::fs::symlink_metadata(&self.root)?;
        ensure!(
            metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "invalid terminal installation directory"
        );
        let guard = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.root.join("installation.lock"))?;
        ensure!(
            guard.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "invalid terminal installation lock"
        );
        guard
            .try_lock()
            .context("terminal installation is already in use")?;

        let path = self.root.join("installation.id");
        if !path.try_exists()? {
            let (mut file, temp) = tempfile::NamedTempFile::new_in(&self.root)?.into_parts();
            file.write_all(uuid::Uuid::new_v4().to_string().as_bytes())?;
            file.sync_all()?;
            drop(file);
            crate::update::durable_rename(&temp, &path, false)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        ensure!(
            file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "invalid terminal installation identity"
        );
        let mut id = String::new();
        file.take(37).read_to_string(&mut id)?;
        let uuid = uuid::Uuid::parse_str(&id).context("invalid terminal installation identity")?;
        ensure!(
            uuid.get_version() == Some(uuid::Version::Random) && uuid.to_string() == id,
            "invalid terminal installation identity"
        );
        *installation = Some((guard, id.clone()));
        Ok(id)
    }

    pub(crate) fn before_update(&self) -> Result<OwnedRwLockWriteGuard<()>> {
        let gate = Arc::clone(&self.gate).try_write_owned()?;
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let registry = lock(&self.registry)?;
            for lane in registry.lanes.values() {
                ensure!(
                    matches!(lock(&lane.state)?.status(), Status::Absent(_)),
                    "terminal generation must stop before Runner update"
                );
            }
        }
        let files = match std::fs::read_dir(&self.root) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(gate),
            Err(error) => return Err(error.into()),
        };
        for file in files {
            let file = file?;
            if file
                .path()
                .extension()
                .is_none_or(|extension| extension != "json")
            {
                continue;
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            {
                ensure!(
                    Journal::has_exit_proof(&file.path())?,
                    "terminal generation must be reconciled before Runner update"
                );
            }
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            anyhow::bail!("terminal receipts unsupported on this Runner");
        }
        Ok(gate)
    }

    pub(crate) fn supervises_jobs(&self) -> bool {
        #[cfg(all(windows, target_arch = "x86_64"))]
        return self
            .registry
            .lock()
            .is_ok_and(|registry| !registry.lanes.is_empty());
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        false
    }

    pub(crate) async fn wait_for_lanes(&self) {
        if !self.supervises_jobs() {
            self.first_lane.notified().await;
        }
    }

    pub(crate) fn schedule_sweep(
        self: &Arc<Self>,
        jobs: &mut tokio::task::JoinSet<()>,
        next: &mut usize,
    ) {
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let _ = (jobs, next);
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let Ok(mut registry) = self.registry.try_lock() else {
                return;
            };
            // A disconnect can lose the final ACK. Release stale owners whose
            // exit and any verified file identity can be reloaded from disk.
            registry.lanes.retain(|_, lane| {
                if Arc::strong_count(lane) != 1 {
                    return true;
                }
                !lane.state.try_lock().is_ok_and(|state| {
                    !self.current_channel(state.fence)
                        && state.job.is_none()
                        && match state.journal.stage() {
                            Stage::Proven { file_key, .. } => {
                                state.record.is_none() || file_key.is_some()
                            }
                            Stage::Stopping { file_key, .. }
                                if state.journal.confirmed_archive() =>
                            {
                                state.record.is_none() || file_key.is_some()
                            }
                            _ => false,
                        }
                })
            });
            let lanes: Vec<_> = registry.lanes.values().cloned().collect();
            drop(registry);
            for _ in 0..lanes.len() {
                if jobs.len() >= 16 {
                    break;
                }
                let lane = &lanes[*next % lanes.len()];
                *next = next.wrapping_add(1);
                let Ok(permit) = Arc::clone(&lane.sweeping).try_acquire_owned() else {
                    continue;
                };
                let Ok(state) = lane.state.try_lock() else {
                    continue;
                };
                if matches!(state.status(), Status::Absent(_))
                    || state.sweep_retry.is_some_and(|(at, _)| Instant::now() < at)
                {
                    continue;
                }
                drop(state);
                let lane = Arc::clone(lane);
                let owners = Arc::clone(self);
                jobs.spawn_blocking(move || {
                    let _permit = permit;
                    let Ok(_gate) = owners.gate.try_read() else {
                        return;
                    };
                    let Ok(mut state) = lane.state.try_lock() else {
                        return;
                    };
                    if state.sweep().is_ok() {
                        state.sweep_retry = None;
                    } else {
                        let delay = state
                            .sweep_retry
                            .map_or(Duration::from_millis(500), |(_, delay)| {
                                (delay * 2).min(Duration::from_secs(8))
                            });
                        if state.sweep_retry.is_none() {
                            tracing::warn!("terminal exit evidence remains unresolved");
                        }
                        state.sweep_retry = Some((Instant::now() + delay, delay));
                    }
                });
            }
        }
    }
    pub(crate) fn disconnect(&self) -> Result<()> {
        #[cfg(all(windows, target_arch = "x86_64"))]
        for lane in self.lanes()? {
            let mut state = lock(&lane.state)?;
            state.pending = None;
            state.suspend_rights();
        }
        Ok(())
    }

    pub(crate) fn shutdown(&self) -> Result<()> {
        let _gate = self.gate.blocking_write();
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let mut unknown = false;
            for lane in self.lanes()? {
                let outcome = lock(&lane.state).and_then(|mut state| state.stop());
                unknown |= !matches!(outcome, Ok(Status::Absent(_)));
            }
            ensure!(!unknown, "terminal shutdown has unresolved exit evidence");
        }
        Ok(())
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[derive(Default)]
struct Registry {
    // Release the installation lock only after its Jobs have been dropped.
    lanes: HashMap<i64, Arc<Lane>>,
    installation_lock: Option<File>,
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct Lane {
    state: Mutex<State>,
    sweeping: Arc<tokio::sync::Semaphore>,
    input_stop: Mutex<Option<(Binding, InputStop)>>,
    hook_pending: AtomicBool,
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct State {
    journal: Journal,
    fence: u64,
    attempted: bool,
    stop_requested: bool,
    pending: Option<Challenge>,
    rights_check: Option<Challenge>,
    rights_delay: Duration,
    rights_until: Option<Instant>,
    sweep_retry: Option<(Instant, Duration)>,
    job: Option<JobProcess>,
    writer: input::Writer,
    chat: super::chat::Chat,
    viewers: HashMap<String, Viewer>,
    output: Arc<Mutex<output::Output<output::Vt>>>,
    record: Option<hook::RecordSource>,
    missing_since: Option<Instant>,
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct Viewer {
    subscriber: output::Subscriber,
    last_seen: Instant,
    epoch: Option<u64>,
    occupied: bool,
    chat: Option<Option<ferry_protocol::terminal_conversation::ChatBlock>>,
    chat_receipt: u64,
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[derive(Clone)]
pub(crate) struct Challenge {
    pub(crate) nonce: String,
    sent: Instant,
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Attached,
    Absent(Proof),
    Unknown,
}

#[cfg(all(windows, target_arch = "x86_64"))]
enum RecordFile {
    NoSource,
    Missing,
    Pending,
    Replaced,
    Open(File, String, hook::RecordSource),
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| anyhow::anyhow!("terminal owner lane failed"))
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn matches_identity(binding: &Binding, id: &Identity) -> bool {
    binding.key.generation == id.generation
        && binding.key.conversation_id == id.conversation_id
        && binding.key.installation_id == id.installation_id
        && binding.request_id == id.request_id
        && id.fence > 0
}

#[cfg(all(windows, target_arch = "x86_64"))]
impl State {
    fn sweep(&mut self) -> Result<()> {
        if !self.rights_current() {
            self.writer.revoke();
        }
        if self.stop_requested {
            self.stop()?;
        }
        if let Some(job) = &self.job {
            if matches!(
                self.journal.stage(),
                Stage::Reserved | Stage::Stopping { .. }
            ) || job.reply_failed()
                || job.root_exited(Duration::ZERO)?
            {
                self.stop()?;
            }
        }
        if matches!(self.journal.stage(), Stage::Created { .. })
            && let Some(source) = &self.record
            && let Some((_, key)) = source.open()?
        {
            self.journal.bound(key)?;
        }
        Ok(())
    }

    fn rights_current(&self) -> bool {
        self.rights_until
            .is_some_and(|deadline| Instant::now() < deadline)
    }

    fn suspend_rights(&mut self) {
        self.rights_until = None;
        self.rights_check = None;
        self.rights_delay = Duration::from_millis(500);
        self.writer.revoke();
        self.chat
            .abort(ferry_protocol::terminal_conversation::ChatBlock::Unknown);
    }

    fn accept(&mut self, id: &Identity) -> bool {
        if !matches_identity(self.journal.binding(), id) || id.fence < self.fence {
            return false;
        }
        if id.fence > self.fence {
            self.fence = id.fence;
            self.pending = None;
            self.viewers.clear();
            self.suspend_rights();
        }
        true
    }

    fn status(&self) -> Status {
        match self.journal.stage() {
            Stage::Proven { proof, .. } => Status::Absent(*proof),
            _ if self.stop_requested => Status::Unknown,
            Stage::Stopping { .. } => Status::Unknown,
            Stage::Created { .. } | Stage::Bound { .. } if self.job.is_some() => Status::Attached,
            _ => Status::Unknown,
        }
    }

    fn mark_stopping(&mut self) -> Result<()> {
        self.stop_requested = true;
        self.chat
            .abort(ferry_protocol::terminal_conversation::ChatBlock::Stopped);
        self.pending = None;
        self.suspend_rights();
        self.journal.stopping()
    }

    fn stop(&mut self) -> Result<Status> {
        if let Status::Absent(_) = self.status() {
            return Ok(self.status());
        }
        let stop_intent = self.mark_stopping();
        if let Some(job) = &mut self.job {
            let proof = job.stop_and_drain(STOP)?;
            stop_intent?;
            self.journal.job_empty(&proof)?;
            self.job = None;
        } else {
            stop_intent?;
            if !self.attempted {
                self.journal.never_started()?;
            }
        }
        self.stop_requested = false;
        Ok(self.status())
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(dead_code)] // The relay consumes these methods in package 9.
impl Owners {
    pub(crate) fn open_channel(&self, fence: u64) -> bool {
        let Ok(mut current) = lock(&self.channel_fence) else {
            return false;
        };
        if fence <= *current {
            return false;
        }
        let Ok(_input) = self.input_fence.write() else {
            return false;
        };
        *current = fence;
        self.active_fence.store(fence, Ordering::Release);
        true
    }

    pub(crate) fn current_channel(&self, fence: u64) -> bool {
        fence > 0 && self.active_fence.load(Ordering::Acquire) == fence
    }

    fn write_at_fence<T>(
        &self,
        fence: u64,
        write: impl FnOnce() -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        let _guard = self
            .input_fence
            .read()
            .map_err(|_| std::io::Error::other("terminal input fence poisoned"))?;
        if !self.current_channel(fence) {
            return Err(std::io::Error::other("terminal input fence changed"));
        }
        write()
    }

    pub(crate) fn close_channel(&self, fence: u64) {
        // Closing only invalidates this fence. A replacement still serializes
        // with the creation already admitted under the old fence.
        let _ = self
            .active_fence
            .compare_exchange(fence, 0, Ordering::AcqRel, Ordering::Acquire);
    }

    fn lanes(&self) -> Result<Vec<Arc<Lane>>> {
        Ok(lock(&self.registry)?.lanes.values().cloned().collect())
    }

    fn find(&self, id: &Identity) -> Result<Option<Arc<Lane>>> {
        Ok(lock(&self.registry)?
            .lanes
            .get(&id.conversation_id)
            .cloned())
    }

    fn load_lane(&self, binding: &Binding, create: bool) -> Result<Option<Arc<Lane>>> {
        self.load_locked(lock(&self.registry)?, binding, create)
    }

    fn load_locked(
        &self,
        mut registry: MutexGuard<'_, Registry>,
        binding: &Binding,
        create: bool,
    ) -> Result<Option<Arc<Lane>>> {
        if let Some(lane) = registry.lanes.get(&binding.key.conversation_id) {
            return Ok(Some(Arc::clone(lane)));
        }
        if !create && !self.root.try_exists()? {
            return Ok(None);
        }
        if registry.installation_lock.is_none() {
            std::fs::create_dir_all(&self.root)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.root.join("owner.lock"))?;
            file.try_lock()
                .map_err(|_| anyhow::anyhow!("terminal installation already owned"))?;
            registry.installation_lock = Some(file);
        }
        let path = self
            .root
            .join(format!("{}.json", binding.key.conversation_id));
        let boot = BootId::current()?;
        let existed = path.try_exists()?;
        let journal = if existed {
            let mut journal = Journal::open(&path, &binding.key)?;
            ensure!(
                journal.binding() == binding,
                "terminal reservation binding changed"
            );
            if journal.recovery(boot) == Recovery::Proven(Proof::BootChanged) {
                journal.record_boot_change(boot)?;
            }
            journal
        } else if create {
            Journal::reserve(&path, binding.clone(), boot)?
        } else {
            return Ok(None);
        };
        let lane = Arc::new(Lane {
            sweeping: Arc::new(tokio::sync::Semaphore::new(1)),
            input_stop: Mutex::new(None),
            hook_pending: AtomicBool::new(false),
            state: Mutex::new(State {
                journal,
                fence: 0,
                attempted: existed,
                stop_requested: false,
                pending: None,
                rights_check: None,
                rights_delay: RIGHTS_REFRESH,
                rights_until: None,
                sweep_retry: None,
                job: None,
                writer: input::Writer::default(),
                chat: if existed {
                    super::chat::Chat::default()
                } else {
                    super::chat::Chat::fresh()
                },
                viewers: HashMap::new(),
                output: Arc::new(Mutex::new(output::Output::new(output::Vt::new()))),
                record: None,
                missing_since: None,
            }),
        });
        registry
            .lanes
            .insert(binding.key.conversation_id, Arc::clone(&lane));
        if registry.lanes.len() == 1 {
            self.first_lane.notify_one();
        }
        Ok(Some(lane))
    }

    /// Attach/Stop can rehydrate a known durable generation with its authoritative binding.
    pub(crate) fn reconcile(&self, id: &Identity, binding: &Binding) -> Result<Status> {
        self.inspect(id, binding, true)
    }

    pub(crate) fn inventory(&self, id: &Identity, binding: &Binding) -> Result<Status> {
        self.inspect(id, binding, false)
    }

    fn inspect(&self, id: &Identity, binding: &Binding, settle_stop: bool) -> Result<Status> {
        let _gate = self.gate.try_read()?;
        ensure!(
            matches_identity(binding, id),
            "wrong terminal reservation identity"
        );
        let Some(lane) = self.load_lane(binding, false)? else {
            return Ok(Status::Unknown);
        };
        let mut state = lock(&lane.state)?;
        if state.journal.binding() != binding || !state.accept(id) {
            return Ok(Status::Unknown);
        }
        if settle_stop && matches!(state.journal.stage(), Stage::Stopping { .. }) {
            return state.stop();
        }
        Ok(state.status())
    }

    /// Called before sending the Runner's single admission challenge.
    pub(crate) fn reserve(&self, id: &Identity, binding: Binding) -> Result<Option<Challenge>> {
        let _gate = self.gate.try_read()?;
        ensure!(
            matches_identity(&binding, id),
            "wrong terminal reservation identity"
        );
        let lane = self
            .load_lane(&binding, true)?
            .expect("reservation requested");
        let mut state = lock(&lane.state)?;
        if state.journal.binding() != &binding
            || !state.accept(id)
            || state.attempted
            || !matches!(state.journal.stage(), Stage::Reserved)
            || state
                .pending
                .as_ref()
                .is_some_and(|c| c.sent.elapsed() < ADMISSION)
        {
            return Ok(None);
        }
        let challenge = Challenge {
            nonce: uuid::Uuid::new_v4().to_string(),
            sent: Instant::now(),
        };
        state.pending = Some(challenge.clone());
        Ok(Some(challenge))
    }

    #[cfg(test)]
    pub(crate) fn start(
        &self,
        id: &Identity,
        challenge: &str,
        permit: &StartPermit,
        preflight: impl FnOnce() -> Result<()>,
        launch: impl FnOnce(&Binding) -> Result<JobProcess>,
    ) -> Result<Status> {
        self.start_guarded(
            id,
            challenge,
            permit,
            &AtomicBool::new(false),
            preflight,
            |binding, admit| {
                if admit() {
                    launch(binding).map(Some)
                } else {
                    Ok(None)
                }
            },
        )
    }

    /// The lane stays locked from challenge consumption through CreateProcessW.
    /// Launch calls the final check immediately before the system call.
    pub(super) fn start_guarded(
        &self,
        id: &Identity,
        challenge: &str,
        permit: &StartPermit,
        stop: &AtomicBool,
        preflight: impl FnOnce() -> Result<()>,
        launch: impl FnOnce(&Binding, &mut dyn FnMut() -> bool) -> Result<Option<JobProcess>>,
    ) -> Result<Status> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(Status::Unknown);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) {
            return Ok(Status::Unknown);
        }
        if state.attempted
            || state.stop_requested
            || stop.load(Ordering::Acquire)
            || !matches!(state.journal.stage(), Stage::Reserved)
        {
            return Ok(state.status());
        }
        let b = state.journal.binding();
        if !state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.nonce == challenge)
            || permit.native_id != b.native_id
            || permit.cwd != b.cwd
            || permit.request_hash != b.request_hash
            || permit.workspace_id != b.workspace_id
            || permit.owner_id != b.owner_id
            || permit.login_id != b.login_id
            || permit.agent_id != b.agent_id
            || permit.revision_id != b.revision_id
            || permit
                .model
                .as_deref()
                .is_some_and(|model| crate::agent::validate_native_argument(model).is_err())
        {
            return Ok(Status::Unknown);
        }
        let pending = state.pending.take().expect("matching admission");
        if permit.sql_now_ms < 0
            || permit.deadline_ms.saturating_sub(permit.sql_now_ms) < ADMISSION.as_millis() as i64
        {
            return Ok(Status::Unknown);
        }
        preflight()?;
        let current = lock(&self.channel_fence)?;
        let valid = || {
            (self.current_channel(id.fence) || cfg!(test) && *current == 0)
                && pending.sent.elapsed() < ADMISSION
                && !stop.load(Ordering::Acquire)
        };
        if !valid() {
            return Ok(Status::Unknown);
        }
        let State {
            journal, attempted, ..
        } = &mut *state;
        let job = launch(journal.binding(), &mut || {
            if !valid() {
                return false;
            }
            *attempted = true;
            true
        });
        drop(current);
        let Some(job) = job? else {
            return Ok(Status::Unknown);
        };
        let pid = job.pid();
        state.job = Some(job);
        state.rights_until = Some(pending.sent + Duration::from_millis(900));
        if let Err(error) = state.journal.created(pid) {
            // Keep the hold on the Job without publishing absence when the
            // durable creation receipt is unavailable.
            let _ = state.stop();
            return Err(error);
        }
        Ok(Status::Attached)
    }

    pub(crate) fn start_claude(
        self: &Arc<Self>,
        id: &Identity,
        challenge: &str,
        permit: &StartPermit,
        launch: Arc<hook::Launch>,
        listener: hook::Listener,
        stop: &AtomicBool,
    ) -> Result<Status> {
        let runtime = tokio::runtime::Handle::try_current()?;
        let Some(lane) = self.find(id)? else {
            return Ok(Status::Unknown);
        };
        let output = Arc::clone(&lock(&lane.state)?.output);
        let mut created = false;
        let status = self.start_guarded(
            id,
            challenge,
            permit,
            stop,
            || {
                ensure!(
                    launch.model() == permit.model.as_deref(),
                    "terminal launch model changed"
                );
                launch.check_unclaimed()
            },
            |binding, admit| {
                let job = launch.spawn(
                    binding,
                    move |bytes| {
                        output
                            .lock()
                            .ok()
                            .and_then(|mut output| output.advance(bytes).ok())
                            .unwrap_or_default()
                    },
                    admit,
                )?;
                created = job.is_some();
                Ok(job)
            },
        )?;
        if created {
            let owner = Arc::clone(self);
            let identity = id.clone();
            runtime.spawn(async move {
                if owner
                    .complete_hook(identity, launch, listener)
                    .await
                    .is_err()
                {
                    tracing::warn!("terminal record hook was not verified");
                }
            });
        }
        Ok(status)
    }

    pub(crate) fn output<T>(
        &self,
        id: &Identity,
        receive: impl FnOnce(&mut output::Output<output::Vt>) -> T,
    ) -> Result<Option<T>> {
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) || state.status() != Status::Attached || !state.rights_current() {
            return Ok(None);
        }
        let mut output = lock(&state.output)?;
        Ok(Some(receive(&mut output)))
    }

    /// Called by the relay for all live lanes, including those with no viewer.
    pub(crate) fn next_rights(&self, fence: u64, after: &mut i64) -> Option<Frame<FromRunner>> {
        let Ok(registry) = self.registry.try_lock() else {
            return None;
        };
        let mut lanes: Vec<_> = registry
            .lanes
            .iter()
            .map(|(&id, lane)| (id, Arc::clone(lane)))
            .collect();
        drop(registry);
        lanes.sort_unstable_by_key(|(id, _)| (*id <= *after, *id));
        for (conversation, lane) in lanes {
            let Ok(mut state) = lane.state.try_lock() else {
                continue;
            };
            if state.status() != Status::Attached
                || state.fence != fence
                || state.rights_check.as_ref().is_some_and(|check| {
                    let delay = if check.nonce.is_empty() {
                        state.rights_delay
                    } else {
                        state.rights_delay.max(Duration::from_millis(900))
                    };
                    check.sent.elapsed() < delay
                })
            {
                continue;
            }
            if state
                .rights_check
                .as_ref()
                .is_some_and(|check| !check.nonce.is_empty())
            {
                state.rights_delay = (state.rights_delay * 2).min(Duration::from_secs(8));
            }
            let binding = state.journal.binding();
            let id = Identity {
                installation_id: binding.key.installation_id.clone(),
                conversation_id: binding.key.conversation_id,
                generation: binding.key.generation,
                fence: state.fence,
                request_id: binding.request_id.clone(),
            };
            let check = Challenge {
                nonce: uuid::Uuid::new_v4().to_string(),
                sent: Instant::now(),
            };
            let challenge = check.nonce.clone();
            state.rights_check = Some(check);
            *after = conversation;
            return Some(Frame {
                identity: id,
                message: FromRunner::RightsCheck { challenge },
            });
        }
        None
    }

    /// An authoritative denial stops the Job. A timeout only suspends access.
    pub(crate) fn finish_rights(
        &self,
        id: &Identity,
        nonce: &str,
        verdict: RightsVerdict,
    ) -> Result<Option<Status>> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        if state.fence != id.fence || !state.accept(id) || state.status() != Status::Attached {
            return Ok(None);
        }
        let Some(check) = state
            .rights_check
            .as_ref()
            .filter(|check| !nonce.is_empty() && check.nonce == nonce)
        else {
            return Ok(None);
        };
        let until = check.sent + Duration::from_millis(900);
        // Keep the issue timestamp for scheduling, but consume the nonce.
        state
            .rights_check
            .as_mut()
            .expect("matching rights check")
            .nonce
            .clear();
        match verdict {
            RightsVerdict::Allowed if Instant::now() < until => {
                state.rights_until = Some(until);
                state.rights_delay = RIGHTS_REFRESH;
            }
            RightsVerdict::Revoked if Instant::now() < until => return state.stop().map(Some),
            _ => {
                state.rights_delay = (state.rights_delay * 2).min(Duration::from_secs(8));
                state.rights_until = None;
                state.writer.revoke();
            }
        }
        Ok(Some(state.status()))
    }

    /// The caller sends the hook ACK only after accepting the verified source.
    pub(crate) fn bind_hook(
        &self,
        id: &Identity,
        launch: &hook::Launch,
        request: &hook::Request,
    ) -> Result<()> {
        let _gate = self.gate.try_read()?;
        let lane = self
            .find(id)?
            .ok_or_else(|| anyhow::anyhow!("terminal Job unavailable"))?;
        let mut state = lock(&lane.state)?;
        ensure!(
            matches_identity(state.journal.binding(), id)
                && state.status() == Status::Attached
                && state.record.is_none(),
            "terminal hook cannot bind this generation"
        );
        let source = request.verify(launch, state.job.as_ref().expect("attached Job"))?;
        let key = source.open()?.map(|(_, key)| key);
        state.journal.verify_record_path(source.path(), key)?;
        state.record = Some(source);
        state.chat.supported = launch.chat;
        state.chat.ready();
        Ok(())
    }

    pub(crate) async fn complete_hook(
        self: &Arc<Self>,
        id: Identity,
        launch: Arc<hook::Launch>,
        listener: hook::Listener,
    ) -> Result<()> {
        let request = listener.receive().await?;
        let next = launch.chat.then(|| request.next_listener()).transpose()?;
        let owner = Arc::clone(self);
        let generation = id.clone();
        let bind_launch = Arc::clone(&launch);
        let request = tokio::task::spawn_blocking(move || {
            owner.bind_hook(&generation, &bind_launch, &request)?;
            Ok::<_, anyhow::Error>(request)
        })
        .await??;
        let acknowledged = request.acknowledge().await;
        let Some(mut listener) = next else {
            return acknowledged;
        };
        let Some(lane) = self.find(&id)? else {
            return Ok(());
        };
        let result = async {
            acknowledged?;
            loop {
                let request = {
                    let mut incoming = std::pin::pin!(listener.next(|| {
                        lane.hook_pending.store(true, Ordering::Release);
                    }));
                    loop {
                        tokio::select! {
                            request = &mut incoming => break request?,
                            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                                if lane.state.try_lock().is_ok_and(|state| state.status() != Status::Attached) {
                                    return Ok(());
                                }
                            }
                        }
                    }
                };
                listener = request.next_listener()?;
                let event_lane = Arc::clone(&lane);
                let launch = Arc::clone(&launch);
                let id = id.clone();
                let request = tokio::task::spawn_blocking(move || {
                    let mut state = lock(&event_lane.state)?;
                    if !matches_identity(state.journal.binding(), &id) || state.status() != Status::Attached {
                        return Ok::<_, anyhow::Error>(None);
                    }
                    let event = request.verify_event(&launch, state.job.as_ref().expect("attached Job"))?;
                    state.chat.hook(event, Instant::now());
                    Ok(Some(request))
                }).await;
                lane.hook_pending.store(false, Ordering::Release);
                if let Some(request) = request?? {
                    let _ = tokio::time::timeout(Duration::from_millis(50), request.acknowledge()).await;
                } else {
                    return Ok(());
                }
            }
        }.await;
        lane.hook_pending.store(false, Ordering::Release);
        if result.is_err() {
            if let Ok(mut state) = lane.state.lock() {
                state.chat.lost_hooks();
            }
        }
        result
    }

    /// One pass on a notification or 250 ms relay tick. A new connection
    /// supplies the primary database cursor and starts with an empty reader.
    pub(crate) fn record_tick(
        &self,
        id: &Identity,
        authoritative: &ferry_protocol::terminal_conversation::Cursor,
        reader: &mut Option<crate::agent::terminal_record::Record>,
    ) -> Result<Option<ferry_protocol::terminal_conversation::FromRunner>> {
        let result = self.read_record_tick(id, authoritative, reader)?;
        let Some(lane) = self.find(id)? else {
            return Ok(result);
        };
        let mut state = lock(&lane.state)?;
        if !self.current_channel(id.fence)
            || state.fence != id.fence
            || !matches_identity(state.journal.binding(), id)
            || !(matches!(state.status(), Status::Absent(_))
                || (state.journal.confirmed_archive()
                    && state.job.is_none()
                    && matches!(state.journal.stage(), Stage::Stopping { .. }))
                || (state.status() == Status::Attached && state.rights_current()))
        {
            *reader = None;
            return Ok(None);
        }
        if let Some((offset, prompt)) = reader.as_ref().and_then(|record| record.pending_prompt()) {
            state.chat.record(offset, prompt);
        }
        Ok(result)
    }

    fn read_record_tick(
        &self,
        id: &Identity,
        authoritative: &ferry_protocol::terminal_conversation::Cursor,
        reader: &mut Option<crate::agent::terminal_record::Record>,
    ) -> Result<Option<ferry_protocol::terminal_conversation::FromRunner>> {
        use crate::agent::terminal_record::{Fault, Record};
        use ferry_protocol::terminal_conversation::FromRunner;
        let unverified = || {
            Some(FromRunner::RecordSeal {
                cursor: authoritative.clone(),
                blocked_reason: Some("record_unverified".into()),
            })
        };
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let (binding, exited, confirmed) = {
            let mut state = lock(&lane.state)?;
            if !state.accept(id) {
                return Ok(None);
            }
            let confirmed = state.journal.confirmed_archive();
            let exited = matches!(state.status(), Status::Absent(_))
                || (confirmed
                    && state.job.is_none()
                    && matches!(state.journal.stage(), Stage::Stopping { .. }));
            if !exited && (state.status() != Status::Attached || !state.rights_current()) {
                let needs_binding = (state.record.is_some()
                    || state.journal.record_path().is_some())
                    && matches!(
                        state.journal.stage(),
                        Stage::Stopping {
                            pid: Some(_),
                            file_key: None
                        }
                    );
                drop(state);
                if needs_binding {
                    // Pin the verified identity while exit proof is pending.
                    // Publishing the record still waits for rights or proof.
                    self.record_file(id)?;
                }
                return Ok(None);
            }
            (state.journal.binding().clone(), exited, confirmed)
        };
        let fault = |reason: Fault| {
            Some(if exited {
                FromRunner::RecordSeal {
                    cursor: authoritative.clone(),
                    blocked_reason: Some(reason.code().into()),
                }
            } else {
                FromRunner::RecordFault {
                    cursor: authoritative.clone(),
                    reason: reason.code().into(),
                }
            })
        };
        let (file, file_key, source) = match self.record_file(id)? {
            RecordFile::Open(file, key, source) => (file, key, source),
            RecordFile::NoSource if confirmed && exited => {
                return Ok(self
                    .seal_without_file(id, authoritative.clone(), false)?
                    .or_else(unverified));
            }
            RecordFile::NoSource if exited => {
                return self.seal_without_file(id, authoritative.clone(), false);
            }
            RecordFile::Missing if exited => {
                {
                    let mut state = lock(&lane.state)?;
                    if !state.accept(id) {
                        return Ok(None);
                    }
                    let now = Instant::now();
                    let since = *state.missing_since.get_or_insert(now);
                    // Give a late file one record rescan after seeing the Job empty.
                    if now.duration_since(since) < Duration::from_millis(250) {
                        return Ok(None);
                    }
                }
                return Ok(self
                    .seal_without_file(id, authoritative.clone(), true)?
                    .or_else(|| if confirmed { unverified() } else { None }));
            }
            RecordFile::Pending | RecordFile::NoSource | RecordFile::Missing => return Ok(None),
            RecordFile::Replaced => return Ok(fault(Fault::ReplacedFile)),
        };
        if authoritative.file_key.is_none() {
            return Ok(Some(FromRunner::Bound { file_key }));
        }
        if authoritative.file_key.as_deref() != Some(&file_key) {
            return Ok(fault(Fault::ReplacedFile));
        }
        let mut file = std::io::BufReader::new(file);
        let update = || Record::new(binding.native_id, file_key.clone(), binding.cwd);
        if reader.is_none() {
            match update() {
                Ok(record) => *reader = Some(record),
                Err(reason) => return Ok(fault(reason)),
            }
        }
        let reader = reader.as_mut().expect("terminal record reader");
        if reader.cursor() != *authoritative
            && reader.ack(authoritative).is_err()
            && let Err(reason) =
                reader.resume(&mut file, authoritative, |cwd| source.matches_cwd(cwd))
        {
            ensure!(
                reason != Fault::Io,
                "terminal record temporarily unreadable"
            );
            return Ok(fault(reason));
        }
        let frame = reader.next_frame(&mut file, &file_key, exited, |cwd| source.matches_cwd(cwd));
        ensure!(
            !matches!(&frame,
                Some(FromRunner::RecordSeal { blocked_reason: Some(reason), .. } |
                    FromRunner::RecordFault { reason, .. }) if reason == Fault::Io.code()),
            "terminal record temporarily unreadable"
        );
        Ok(frame)
    }

    /// The file may first appear after the hook was acknowledged. Open it by
    /// its verified handle and bind its identity before returning it.
    fn record_file(&self, id: &Identity) -> Result<RecordFile> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(RecordFile::Pending);
        };
        let (source, binding, verified_path, recorded_key) = {
            let mut state = lock(&lane.state)?;
            if !state.accept(id) {
                return Ok(RecordFile::Pending);
            }
            let key = match state.journal.stage() {
                Stage::Bound { file_key, .. }
                | Stage::Stopping {
                    file_key: Some(file_key),
                    ..
                }
                | Stage::Proven {
                    file_key: Some(file_key),
                    ..
                } => Some(file_key.clone()),
                _ => None,
            };
            (
                state.record.clone(),
                state.journal.binding().clone(),
                state.journal.record_path().map(Path::to_owned),
                key,
            )
        };
        let source = match (source, verified_path, recorded_key) {
            (Some(source), _, _) => Ok(source),
            (_, Some(path), _) => hook::RecordSource::recover_verified(&binding, path),
            (_, _, Some(_)) => hook::RecordSource::recover(&binding),
            _ => return Ok(RecordFile::NoSource),
        };
        let source = source?;
        let opened = source.open()?;
        let mut state = lock(&lane.state)?;
        if state.fence != id.fence {
            return Ok(RecordFile::Pending);
        }
        let Some((file, key)) = opened else {
            return Ok(
                if matches!(
                    state.journal.stage(),
                    Stage::Bound { .. }
                        | Stage::Stopping {
                            file_key: Some(_),
                            ..
                        }
                        | Stage::Proven {
                            file_key: Some(_),
                            ..
                        }
                ) {
                    anyhow::bail!("bound terminal record temporarily unavailable")
                } else {
                    RecordFile::Missing
                },
            );
        };
        match state.journal.stage() {
            Stage::Bound { file_key, .. }
            | Stage::Stopping {
                file_key: Some(file_key),
                ..
            }
            | Stage::Proven {
                file_key: Some(file_key),
                ..
            } => {
                if file_key != &key {
                    return Ok(RecordFile::Replaced);
                }
            }
            _ => state.journal.bound(key.clone())?,
        }
        if state.record.is_none() {
            state.record = Some(source.clone());
        }
        Ok(RecordFile::Open(file, key, source))
    }

    /// Seal an absent or unverifiable archive only after durable exit evidence.
    /// A caller that can open the verified file must read its tail instead.
    fn seal_without_file(
        &self,
        id: &Identity,
        cursor: ferry_protocol::terminal_conversation::Cursor,
        missing: bool,
    ) -> Result<Option<ferry_protocol::terminal_conversation::FromRunner>> {
        use ferry_protocol::terminal_conversation::FromRunner;

        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let (proof, file_key) = {
            let mut state = lock(&lane.state)?;
            if !state.accept(id) {
                return Ok(None);
            }
            let Stage::Proven {
                proof, file_key, ..
            } = state.journal.stage()
            else {
                return Ok(None);
            };
            (*proof, file_key.clone())
        };
        let empty = file_key.is_none()
            && cursor.file_key.is_none()
            && cursor.offset == 0
            && cursor.prefix_hash.is_none()
            && (proof == Proof::NeverStarted || missing);
        Ok(Some(FromRunner::RecordSeal {
            cursor,
            blocked_reason: (!empty).then(|| "record_unverified".into()),
        }))
    }

    pub(super) fn view(
        &self,
        id: &Identity,
        connection: String,
        action: ViewerAction,
    ) -> Result<ViewerEvent> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(ViewerEvent::Closed);
        };
        let Ok(mut state) = lane.state.try_lock() else {
            if matches!(action, ViewerAction::Poll) {
                return Ok(ViewerEvent::Idle);
            }
            if matches!(
                action,
                ViewerAction::Client {
                    message: ClientMessage::Ack { .. }
                        | ClientMessage::Resize { .. }
                        | ClientMessage::Acquire { .. }
                        | ClientMessage::Renew { .. }
                        | ClientMessage::Release { .. }
                }
            ) {
                return Ok(ViewerEvent::Busy);
            }
            return Ok(ViewerEvent::Closed);
        };
        if !self.current_channel(id.fence) || !state.accept(id) {
            return Ok(ViewerEvent::Closed);
        }
        let writer_id = input::WriterIdentity {
            connection: connection.clone(),
            fence: id.fence,
        };
        if matches!(action, ViewerAction::Detach) {
            state.viewers.remove(&connection);
            state.writer.disconnect(&writer_id);
            state.chat.disconnect(&connection);
            return Ok(ViewerEvent::Idle);
        }
        if state.status() != Status::Attached || !state.rights_current() {
            return Ok(ViewerEvent::Closed);
        }
        let now = Instant::now();
        let generation = id.generation;
        let page = |message| ViewerEvent::Page { message };
        let input_result = |epoch, seq, status| {
            page(ServerMessage::InputResult {
                generation,
                epoch,
                seq,
                status,
            })
        };
        let State {
            viewers,
            writer,
            output,
            chat,
            ..
        } = &mut *state;
        viewers.retain(|_, viewer| now.duration_since(viewer.last_seen) < Duration::from_secs(5));
        if let ViewerAction::Client {
            message:
                ClientMessage::Subscribe {
                    generation: requested,
                    after,
                },
        } = action
        {
            if generation != requested
                || (!viewers.contains_key(&connection) && viewers.len() >= 32)
            {
                return Ok(ViewerEvent::Closed);
            }
            writer.disconnect(&writer_id);
            let occupied = writer.occupied(&writer_id, now);
            viewers.insert(
                connection,
                Viewer {
                    subscriber: output::Subscriber::new(after, now),
                    last_seen: now,
                    epoch: None,
                    occupied,
                    chat: None,
                    chat_receipt: 0,
                },
            );
            return Ok(page(ServerMessage::WriterState {
                generation,
                epoch: None,
                occupied,
            }));
        }
        let Some(viewer) = viewers.get_mut(&connection) else {
            return Ok(ViewerEvent::Closed);
        };
        viewer.last_seen = now;
        match action {
            ViewerAction::Client { message } if message.generation() == generation => {
                let result = match message {
                    ClientMessage::Ack { seq, .. } => {
                        viewer.subscriber.ack(seq, now);
                        ViewerEvent::Idle
                    }
                    ClientMessage::Acquire { .. } => {
                        let Ok(out) = output.try_lock() else {
                            return Ok(ViewerEvent::Busy);
                        };
                        viewer.epoch = if chat.writing() {
                            writer.epoch(&writer_id, now)
                        } else {
                            writer.acquire(
                                writer_id.clone(),
                                viewer.subscriber.caught_up(out.sequence()),
                                now,
                            )
                        };
                        viewer.occupied = chat.writing() || writer.occupied(&writer_id, now);
                        page(ServerMessage::WriterState {
                            generation,
                            epoch: viewer.epoch,
                            occupied: viewer.occupied,
                        })
                    }
                    ClientMessage::Renew { epoch, .. } => {
                        viewer.epoch = writer.renew(&writer_id, epoch, now).then_some(epoch);
                        viewer.occupied = writer.occupied(&writer_id, now);
                        page(ServerMessage::WriterState {
                            generation,
                            epoch: viewer.epoch,
                            occupied: viewer.occupied,
                        })
                    }
                    ClientMessage::Release { epoch, .. } => {
                        writer.release(&writer_id, epoch);
                        viewer.epoch = writer.epoch(&writer_id, now);
                        viewer.occupied = writer.occupied(&writer_id, now);
                        page(ServerMessage::WriterState {
                            generation,
                            epoch: viewer.epoch,
                            occupied: viewer.occupied,
                        })
                    }
                    ClientMessage::Input { epoch, seq, .. }
                    | ClientMessage::Resize { epoch, seq, .. }
                        if chat.writing() =>
                    {
                        input_result(epoch, seq, writer.reject(&writer_id, epoch, seq, now))
                    }
                    ClientMessage::Input {
                        epoch, seq, text, ..
                    } => match writer.enqueue(&writer_id, epoch, seq, &text, now) {
                        input::Submit::Queued => ViewerEvent::Idle,
                        input::Submit::Result(status) => input_result(epoch, seq, status),
                    },
                    ClientMessage::Resize {
                        epoch,
                        seq,
                        cols,
                        rows,
                        ..
                    } => match writer.enqueue_resize(&writer_id, epoch, seq, cols, rows, now) {
                        input::Submit::Queued => ViewerEvent::Idle,
                        input::Submit::Result(status) => input_result(epoch, seq, status),
                    },
                    ClientMessage::Subscribe { .. } => unreachable!(),
                };
                Ok(result)
            }
            ViewerAction::Permit {
                epoch,
                seq,
                challenge,
            } => {
                let Some(check) = writer.matching_check(&writer_id, epoch, seq, &challenge) else {
                    return Ok(input_result(epoch, seq, InputStatus::Unknown));
                };
                drop(state);
                Ok(self
                    .authorize_input(id, &check, true)?
                    .map_or(ViewerEvent::Idle, |status| input_result(epoch, seq, status)))
            }
            ViewerAction::Poll => {
                chat.tick(now);
                let epoch = writer.epoch(&writer_id, now);
                let occupied = chat.writing() || writer.occupied(&writer_id, now);
                if epoch != viewer.epoch || occupied != viewer.occupied {
                    viewer.epoch = epoch;
                    viewer.occupied = occupied;
                    return Ok(page(ServerMessage::WriterState {
                        generation,
                        epoch,
                        occupied,
                    }));
                }
                if let Some(check) = writer.prepare_for(&writer_id, now) {
                    return Ok(ViewerEvent::Check {
                        epoch: check.epoch,
                        seq: check.seq,
                        challenge: check.challenge,
                    });
                }
                let Ok(mut output) = output.try_lock() else {
                    return Ok(ViewerEvent::Idle);
                };
                let reason = chat.reason().or_else(|| {
                    if !writer.chat_available(&writer_id, now) {
                        Some(ferry_protocol::terminal_conversation::ChatBlock::Occupied)
                    } else if output.screen().alternate_screen() {
                        Some(ferry_protocol::terminal_conversation::ChatBlock::Alternate)
                    } else {
                        None
                    }
                });
                let receipt = chat.next_receipt(viewer.chat_receipt);
                if (chat.supported || viewer.chat.is_some() || receipt.is_some())
                    && (viewer.chat != Some(reason) || receipt.is_some())
                {
                    viewer.chat = Some(reason);
                    let receipt = receipt.map(|(version, receipt)| {
                        viewer.chat_receipt = version;
                        receipt
                    });
                    return Ok(page(ServerMessage::ChatState {
                        generation,
                        connection_id: connection,
                        chat: ferry_protocol::terminal_conversation::ChatState { reason, receipt },
                    }));
                }
                let delivery = output.next(&mut viewer.subscriber, now);
                let event = match delivery {
                    Ok(None) => ViewerEvent::Idle,
                    Ok(Some(output::Delivery::Gap { seq })) => {
                        page(ServerMessage::Gap { generation, seq })
                    }
                    Ok(Some(output::Delivery::Snapshot {
                        seq,
                        part,
                        parts,
                        bytes,
                    })) => page(ServerMessage::Snapshot {
                        generation,
                        seq,
                        part,
                        parts,
                        bytes,
                    }),
                    Ok(Some(output::Delivery::Frame {
                        seq,
                        data: output::Data::Bytes(bytes),
                    })) => page(ServerMessage::Output {
                        generation,
                        seq,
                        bytes: bytes.to_vec(),
                    }),
                    Ok(Some(output::Delivery::Frame {
                        seq,
                        data: output::Data::Resize { cols, rows },
                    })) => page(ServerMessage::Resize {
                        generation,
                        seq,
                        cols,
                        rows,
                    }),
                    Err(_) => {
                        viewers.remove(&connection);
                        writer.disconnect(&writer_id);
                        ViewerEvent::Closed
                    }
                };
                Ok(event)
            }
            _ => Ok(ViewerEvent::Closed),
        }
    }

    pub(super) fn chat_view(
        &self,
        id: &Identity,
        connection: String,
        action: ViewerAction,
        stop: &AtomicBool,
    ) -> Result<ViewerEvent> {
        use ferry_protocol::terminal_conversation::{ChatBlock as Block, ChatReceipt, ChatResult};
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(ViewerEvent::Closed);
        };
        let Ok(mut state) = lane.state.try_lock() else {
            return Ok(ViewerEvent::Busy);
        };
        if !self.current_channel(id.fence) || !state.accept(id) {
            return Ok(ViewerEvent::Closed);
        }
        let now = Instant::now();
        let writer = input::WriterIdentity {
            connection: connection.clone(),
            fence: id.fence,
        };
        if stop.load(Ordering::Acquire) || state.status() != Status::Attached {
            state.chat.abort(Block::Stopped);
        } else if !state.rights_current() {
            state.chat.abort(Block::Unknown);
        }
        state.chat.tick(now);
        let unavailable = || ChatResult::NotSent {
            reason: Block::Unknown,
        };
        let send_id = match action {
            ViewerAction::ChatStart { send_id, text } => {
                if let Some(receipt) = state.chat.receipt(&send_id) {
                    return Ok(ViewerEvent::Chat { receipt });
                }
                let external = if stop.load(Ordering::Acquire) || state.status() != Status::Attached
                {
                    Some(Block::Stopped)
                } else if !state.rights_current() || lane.hook_pending.load(Ordering::Acquire) {
                    Some(Block::Unknown)
                } else if !state.writer.chat_available(&writer, now) {
                    Some(Block::Occupied)
                } else {
                    let Ok(output) = state.output.try_lock() else {
                        return Ok(ViewerEvent::Busy);
                    };
                    output
                        .screen()
                        .alternate_screen()
                        .then_some(Block::Alternate)
                };
                let receipt = state
                    .chat
                    .start(send_id, connection, &text.0, external, now);
                return Ok(ViewerEvent::Chat { receipt });
            }
            #[cfg(feature = "terminal-conversation-test")]
            ViewerAction::ChatTrial { send_id, fault } => {
                let (reached, returned) = state.chat.trial(send_id, fault);
                return Ok(ViewerEvent::ChatTrial { reached, returned });
            }
            ViewerAction::ChatLookup { send_id } => {
                let result = state.chat.lookup(&send_id);
                return Ok(ViewerEvent::Chat {
                    receipt: ChatReceipt { send_id, result },
                });
            }
            ViewerAction::ChatDismiss { send_id } => {
                if stop.load(Ordering::Acquire)
                    || state.status() != Status::Attached
                    || !state.rights_current()
                {
                    return Ok(ViewerEvent::Closed);
                }
                let result = state.chat.dismiss(&send_id);
                return Ok(ViewerEvent::Chat {
                    receipt: ChatReceipt { send_id, result },
                });
            }
            ViewerAction::ChatPoll { send_id } => {
                if let Some(challenge) = state.chat.poll(&send_id, &connection, now) {
                    return Ok(ViewerEvent::ChatCheck { challenge });
                }
                send_id
            }
            ViewerAction::ChatPermit { send_id, challenge } => {
                let record_floor = if state.chat.needs_echo() {
                    let source = state.record.clone();
                    drop(state);
                    let floor = source.and_then(|source| {
                        source.open().ok().and_then(|file| match file {
                            Some((file, _)) => file.metadata().ok().map(|meta| meta.len()),
                            None => Some(0),
                        })
                    });
                    let Ok(reacquired) = lane.state.try_lock() else {
                        return Ok(ViewerEvent::Busy);
                    };
                    state = reacquired;
                    if !self.current_channel(id.fence) || state.fence != id.fence {
                        return Ok(ViewerEvent::Closed);
                    }
                    floor
                } else {
                    None
                };
                let output = Arc::clone(&state.output);
                let Ok(out) = output.try_lock() else {
                    state.chat.defer(&send_id, &challenge);
                    return Ok(ViewerEvent::Idle);
                };
                if out.screen().alternate_screen() {
                    state.chat.abort(Block::Alternate);
                }
                if let Some((bytes, deadline)) = state.chat.piece(
                    &send_id,
                    &connection,
                    &challenge,
                    Instant::now(),
                    out.screen(),
                    out.sequence(),
                    record_floor,
                ) {
                    let enter = bytes == b"\r";
                    // Retain the screen guard through CR. Other pieces can
                    // allow the PTY reader to advance the screen immediately.
                    let _screen = enter.then_some(out);
                    let attempted = std::cell::Cell::new(false);
                    let result = (|| -> Result<usize> {
                        let job = state
                            .job
                            .as_ref()
                            .ok_or_else(|| anyhow::anyhow!("terminal Job unavailable"))?;
                        let mut input = job
                            .input()
                            .ok_or_else(|| anyhow::anyhow!("terminal input unavailable"))?
                            .try_lock()
                            .map_err(|_| anyhow::anyhow!("terminal input busy"))?;
                        *lock(&lane.input_stop)? =
                            Some((state.journal.binding().clone(), job.input_stop()?));
                        let result = self.write_at_fence(id.fence, || {
                            super::windows::write_input(&mut input, &bytes, deadline, || {
                                let allowed = self.current_channel(id.fence)
                                    && state.rights_current()
                                    && !job.input_stopping()
                                    && !lane.hook_pending.load(Ordering::Acquire)
                                    && !stop.load(Ordering::Acquire);
                                attempted.set(allowed);
                                allowed
                            })
                        });
                        *lock(&lane.input_stop)? = None;
                        Ok(result?)
                    })();
                    let complete = matches!(result, Ok(written) if written == bytes.len());
                    #[cfg(feature = "terminal-conversation-test")]
                    if complete {
                        state.chat.trial_write(&send_id, enter);
                    }
                    if !complete {
                        let may_have_submitted =
                            enter && attempted.get() && !matches!(result, Ok(0));
                        state.chat.write_failed(
                            &send_id,
                            may_have_submitted,
                            if stop.load(Ordering::Acquire) {
                                Block::Stopped
                            } else {
                                Block::Unknown
                            },
                        );
                    }
                }
                send_id
            }
            _ => return Ok(ViewerEvent::Closed),
        };
        let receipt = state.chat.receipt(&send_id).unwrap_or_else(|| ChatReceipt {
            send_id,
            result: unavailable(),
        });
        Ok(ViewerEvent::Chat { receipt })
    }

    pub(crate) fn with_writer<T>(
        &self,
        id: &Identity,
        f: impl FnOnce(&mut input::Writer) -> T,
    ) -> Result<Option<T>> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) || state.status() != Status::Attached || !state.rights_current() {
            return Ok(None);
        }
        Ok(Some(f(&mut state.writer)))
    }

    /// The epoch and its block are serialized in the same lane. A Stop can
    /// terminate the Job through the temporary handle while a pipe write waits.
    pub(crate) fn authorize_input(
        &self,
        id: &Identity,
        check: &input::Check,
        allowed: bool,
    ) -> Result<Option<ferry_protocol::terminal_conversation::InputStatus>> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        if !self.current_channel(id.fence)
            || check.identity.fence != id.fence
            || !state.accept(id)
            || state.status() != Status::Attached
            || !state.rights_current()
        {
            return Ok(None);
        }
        let job = state.job.as_ref().expect("attached terminal Job");
        let stdin = job.input().cloned();
        let allowed = allowed && stdin.is_some() && !job.input_stopping();
        let output = Arc::clone(&state.output);
        let mut resize_output = if allowed && state.writer.is_resize(check) {
            let Ok(output) = output.try_lock() else {
                state.writer.defer_resize(check);
                return Ok(None);
            };
            Some(output)
        } else {
            None
        };
        let Some(authorization) = state.writer.authorize(check, allowed, Instant::now()) else {
            return Ok(None);
        };
        match authorization {
            input::Authorization::Result(status) => Ok(Some(status)),
            input::Authorization::Apply(input::Operation::Resize { cols, rows }) => {
                let job = state.job.as_ref().expect("attached terminal Job");
                let result = (|| {
                    let output = resize_output.as_mut().expect("authorized resize output");
                    ensure!(
                        self.current_channel(id.fence) && check.current(Instant::now()),
                        "terminal input authorization expired"
                    );
                    job.resize(cols, rows)?;
                    output.resize(cols, rows)
                })();
                let result = result
                    .map(|()| 0)
                    .map_err(|error| std::io::Error::other(error.to_string()));
                Ok(state.writer.complete(check, result, Instant::now()))
            }
            input::Authorization::Apply(input::Operation::Write(bytes)) => {
                // Count any attempted terminal input conservatively. A partial
                // write can still have left text in Claude's input.
                state.chat.terminal_keys(&bytes);
                let stdin = stdin.expect("authorized terminal input");
                let result = (|| -> Result<usize> {
                    let mut input = stdin
                        .try_lock()
                        .map_err(|_| anyhow::anyhow!("terminal input is busy"))?;
                    let job = state.job.as_ref().expect("attached terminal Job");
                    let stop = job.input_stop()?;
                    *lock(&lane.input_stop)? = Some((state.journal.binding().clone(), stop));
                    let result = self.write_at_fence(id.fence, || {
                        super::windows::write_input(&mut input, &bytes, check.deadline(), || {
                            self.current_channel(id.fence)
                                && state.rights_current()
                                && !job.input_stopping()
                        })
                    });
                    *lock(&lane.input_stop)? = None;
                    Ok(result?)
                })()
                .map_err(std::io::Error::other);
                Ok(state.writer.complete(check, result, Instant::now()))
            }
        }
    }

    pub(crate) fn try_exit(&self, id: &Identity) -> Option<Proof> {
        let registry = self.registry.try_lock().ok()?;
        let lane = Arc::clone(registry.lanes.get(&id.conversation_id)?);
        drop(registry);
        let state = lane.state.try_lock().ok()?;
        if state.fence == id.fence
            && matches_identity(state.journal.binding(), id)
            && let Status::Absent(proof) = state.status()
        {
            return Some(proof);
        }
        None
    }

    pub(crate) fn attach(&self, id: &Identity) -> Result<Status> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(Status::Unknown);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) {
            return Ok(Status::Unknown);
        }
        if matches!(state.journal.stage(), Stage::Stopping { .. }) {
            return state.stop();
        }
        Ok(state.status())
    }

    pub(crate) fn stop(&self, id: &Identity) -> Result<Status> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(Status::Unknown);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) {
            return Ok(Status::Unknown);
        }
        state.stop()
    }

    /// A busy lane keeps its pending Stop on the channel. No worker waits for
    /// that lane or waits for Job exit. The local sweep proves exit separately.
    pub(crate) fn try_stop_reserved(&self, id: &Identity, binding: &Binding) -> Result<bool> {
        let Ok(_gate) = self.gate.try_read() else {
            return Ok(false);
        };
        let Ok(registry) = self.registry.try_lock() else {
            return Ok(false);
        };
        ensure!(
            matches_identity(binding, id),
            "wrong terminal reservation identity"
        );
        let lane = self
            .load_locked(registry, binding, true)?
            .expect("reservation requested");
        let Ok(mut state) = lane.state.try_lock() else {
            if let Ok(active) = lane.input_stop.try_lock()
                && let Some((current, stop)) = active.as_ref()
                && current == binding
                && self.current_channel(id.fence)
            {
                stop.terminate()?;
            }
            return Ok(false);
        };
        if !self.current_channel(id.fence)
            || state.journal.binding() != binding
            || !state.accept(id)
        {
            return Ok(false);
        }
        if state.job.is_none() {
            state.stop()?;
        } else {
            let intent = state.mark_stopping();
            state.job.as_mut().expect("live Job").begin_stop()?;
            intent?;
        }
        Ok(true)
    }

    pub(super) fn archive_confirmed(&self, id: &Identity, binding: &Binding) -> Result<()> {
        let _gate = self.gate.try_read()?;
        ensure!(
            matches_identity(binding, id),
            "wrong terminal archive identity"
        );
        let lane = self.load_lane(binding, true)?.expect("archive requested");
        let mut state = lock(&lane.state)?;
        ensure!(
            self.current_channel(id.fence)
                && state.journal.binding() == binding
                && state.accept(id)
                && state.job.is_none(),
            "terminal archive cannot be confirmed on this lane"
        );
        if !matches!(state.status(), Status::Absent(_)) {
            state.mark_stopping()?;
            state.stop_requested = false;
        }
        state.journal.confirm_archive()
    }

    pub(crate) fn forget_finished(&self, id: &Identity, confirmed: bool) -> bool {
        let Ok(mut registry) = self.registry.try_lock() else {
            return false;
        };
        let Some(lane) = registry.lanes.get(&id.conversation_id) else {
            return !confirmed;
        };
        // Another holder may still be completing a record read or a Stop.
        // Keep one in-memory owner until there are no outstanding references.
        if Arc::strong_count(lane) != 1 {
            return false;
        }
        let Ok(state) = lane.state.try_lock() else {
            return false;
        };
        if state.fence > id.fence
            || !self.current_channel(id.fence)
            || !matches_identity(state.journal.binding(), id)
        {
            return false;
        }
        if (confirmed && !state.journal.confirmed_archive())
            || (state.job.is_some()
                || !(matches!(state.status(), Status::Absent(_))
                    || state.journal.confirmed_archive()))
        {
            return false;
        }
        drop(state);
        registry.lanes.remove(&id.conversation_id);
        true
    }
    /// Seal future starts without terminating a Job seen on this installation.
    pub(crate) fn seal_start(&self, id: &Identity, binding: &Binding) -> Result<bool> {
        let _gate = self.gate.try_read()?;
        ensure!(
            matches_identity(binding, id),
            "wrong terminal reservation identity"
        );
        let lane = self
            .load_lane(binding, true)?
            .expect("reservation requested");
        let mut state = lock(&lane.state)?;
        let _current = lock(&self.channel_fence)?;
        ensure!(
            self.current_channel(id.fence)
                && state.journal.binding() == binding
                && state.accept(id),
            "terminal channel replaced"
        );
        state.sweep()?;
        if state.job.is_some() {
            return Ok(true);
        }
        state.stop()?;
        Ok(false)
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    #[test]
    fn terminal_installation_is_exclusive_and_survives_restart() {
        let state = tempfile::tempdir().unwrap();
        let owner = Owners::new(state.path());
        let id = owner.installation_id().unwrap();
        assert_eq!(owner.installation_id().unwrap(), id);
        let restarted = Owners::new(state.path());
        assert!(restarted.installation_id().is_err());
        drop(owner);
        assert_eq!(restarted.installation_id().unwrap(), id);
    }

    use super::*;

    #[test]
    fn terminal_owner_channel_fence_survives_disconnect_and_old_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Owners::new(dir.path());
        assert!(!owner.open_channel(0));
        assert!(owner.open_channel(10));
        assert!(!owner.open_channel(9));
        owner.close_channel(10);
        assert!(!owner.current_channel(10));
        assert!(!owner.open_channel(10));
        assert!(owner.open_channel(11));
        owner.close_channel(10);
        assert!(owner.current_channel(11));
    }
    use std::sync::mpsc;

    #[test]
    fn terminal_owner_fence_waits_between_authorization_and_system_write() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Owners::new(dir.path());
        assert!(owner.open_channel(1));
        let (checked, checking) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let (replacing, attempted) = mpsc::channel();
        let (replaced, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            let owner = &owner;
            scope.spawn(move || {
                let mut pipe = tempfile::tempfile().unwrap();
                let bytes = owner
                    .write_at_fence(1, || {
                        super::super::windows::write_input(
                            &mut pipe,
                            b"x",
                            Instant::now() + Duration::from_secs(3),
                            || {
                                let authorized = owner.current_channel(1);
                                checked.send(()).unwrap();
                                paused.recv_timeout(Duration::from_secs(2)).unwrap();
                                authorized
                            },
                        )
                    })
                    .unwrap();
                assert_eq!(bytes, 1);
            });
            checking.recv_timeout(Duration::from_secs(2)).unwrap();
            scope.spawn(move || {
                replacing.send(()).unwrap();
                assert!(owner.open_channel(2));
                replaced.send(()).unwrap();
            });
            attempted.recv_timeout(Duration::from_secs(2)).unwrap();
            let early = finished.recv_timeout(Duration::from_millis(100));
            resume.send(()).unwrap();
            assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            finished.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(
                owner
                    .write_at_fence::<()>(1, || panic!("old permit reached the write"))
                    .is_err()
            );
        });
    }

    fn binding() -> Binding {
        Binding {
            key: crate::session::terminal::journal::Key {
                deployment_id: "test".into(),
                installation_id: "test".into(),
                host_id: 1,
                conversation_id: 2,
                generation: 1,
            },
            request_id: "00000000-0000-7000-8000-000000000001".into(),
            native_id: "00000000-0000-4000-8000-000000000001".into(),
            request_hash: "a".repeat(64),
            workspace_id: 1,
            owner_id: 1,
            login_id: 1,
            agent_id: 1,
            revision_id: 1,
            cwd: std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        }
    }

    fn identity(binding: &Binding) -> Identity {
        Identity {
            installation_id: binding.key.installation_id.clone(),
            conversation_id: binding.key.conversation_id,
            generation: 1,
            fence: 1,
            request_id: binding.request_id.clone(),
        }
    }

    fn permit(binding: &Binding) -> StartPermit {
        StartPermit {
            native_id: binding.native_id.clone(),
            cwd: binding.cwd.clone(),
            request_hash: binding.request_hash.clone(),
            workspace_id: binding.workspace_id,
            owner_id: binding.owner_id,
            login_id: binding.login_id,
            agent_id: binding.agent_id,
            revision_id: binding.revision_id,
            model: Some("haiku".into()),
            sql_now_ms: 1000,
            deadline_ms: 2000,
        }
    }

    #[test]
    fn terminal_owner_manual_confirmation_can_settle_unverifiable_archive_without_exit_proof() {
        use ferry_protocol::terminal_conversation::Cursor;
        let dir = tempfile::tempdir().unwrap();
        let binding = binding();
        let mut id = identity(&binding);
        {
            let owner = Owners::new(dir.path());
            assert!(owner.reserve(&id, binding.clone()).unwrap().is_some());
        }
        id.fence += 1;
        let owner = Owners::new(dir.path());
        assert!(owner.open_channel(id.fence));
        assert!(!owner.seal_start(&id, &binding).unwrap());
        assert_eq!(owner.inventory(&id, &binding).unwrap(), Status::Unknown);
        let cursor = Cursor {
            offset: 0,
            file_key: None,
            prefix_hash: None,
        };
        assert_eq!(owner.record_tick(&id, &cursor, &mut None).unwrap(), None);
        owner.archive_confirmed(&id, &binding).unwrap();
        assert_eq!(
            owner.record_tick(&id, &cursor, &mut None).unwrap(),
            Some(FromRunner::RecordSeal {
                cursor,
                blocked_reason: Some("record_unverified".into())
            })
        );
        assert_eq!(owner.inventory(&id, &binding).unwrap(), Status::Unknown);
    }

    #[test]
    fn terminal_owner_stop_before_create_and_old_generation() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Owners::new(dir.path());
        let b = binding();
        let id = identity(&b);
        let challenge = owners.reserve(&id, b.clone()).unwrap().unwrap();
        let mut old = id.clone();
        old.generation = 0;
        assert_eq!(owners.stop(&old).unwrap(), Status::Unknown);
        assert_eq!(
            owners.stop(&id).unwrap(),
            Status::Absent(Proof::NeverStarted)
        );
        assert_eq!(
            owners
                .start(
                    &id,
                    &challenge.nonce,
                    &permit(&b),
                    || Ok(()),
                    |_| panic!("stop sealed creation")
                )
                .unwrap(),
            Status::Absent(Proof::NeverStarted)
        );
    }

    #[test]
    fn terminal_owner_installation_lock_disconnect_and_update_barrier() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Owners::new(dir.path());
        let competing = Owners::new(dir.path());
        let b = binding();
        let id = identity(&b);
        let update = owners.before_update().unwrap();
        assert!(owners.reserve(&id, b.clone()).is_err());
        drop(update);
        let challenge = owners.reserve(&id, b.clone()).unwrap().unwrap();
        assert!(competing.reserve(&id, b.clone()).is_err());
        assert!(owners.before_update().is_err());
        owners.disconnect().unwrap();
        assert_eq!(
            owners
                .start(
                    &id,
                    &challenge.nonce,
                    &permit(&b),
                    || Ok(()),
                    |_| panic!("disconnected challenge")
                )
                .unwrap(),
            Status::Unknown
        );
        assert_eq!(
            owners.stop(&id).unwrap(),
            Status::Absent(Proof::NeverStarted)
        );
        assert!(owners.before_update().is_ok());
        drop(owners);
        assert_eq!(
            competing.reconcile(&id, &b).unwrap(),
            Status::Absent(Proof::NeverStarted)
        );
    }

    #[test]
    fn terminal_owner_last_check_creation_and_lost_answers() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Owners::new(dir.path());
        let b = binding();
        let id = identity(&b);
        let challenge = owners.reserve(&id, b.clone()).unwrap().unwrap();
        let (paused_tx, paused_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let start = scope.spawn(|| {
                owners
                    .start(
                        &id,
                        &challenge.nonce,
                        &permit(&b),
                        || Ok(()),
                        move |binding| {
                            paused_tx.send(()).unwrap();
                            resume_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                            let executable = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                                .join("System32/cmd.exe");
                            JobProcess::spawn(
                                binding.key.clone(),
                                &executable,
                                &["/D".into(), "/K".into()],
                                Path::new(&binding.cwd),
                                |_| {},
                            )
                        },
                    )
                    .unwrap()
            });
            paused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let stop = scope.spawn(|| {
                stop_tx.send(owners.stop(&id).unwrap()).unwrap();
            });
            assert!(stop_rx.recv_timeout(Duration::from_millis(50)).is_err());
            resume_tx.send(()).unwrap();
            assert_eq!(start.join().unwrap(), Status::Attached);
            assert!(matches!(
                stop_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Status::Absent(Proof::JobEmpty { .. })
            ));
            stop.join().unwrap();
        });
        let mut reconnect = id.clone();
        reconnect.fence += 1;
        assert!(matches!(
            owners.attach(&reconnect).unwrap(),
            Status::Absent(Proof::JobEmpty { .. })
        ));
        assert_eq!(owners.attach(&id).unwrap(), Status::Unknown);
        assert!(owners.reserve(&reconnect, b).unwrap().is_none());
    }

    #[test]
    fn terminal_review_stop_terminates_job_when_journal_replace_fails() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let dir = tempfile::tempdir().unwrap();
        let owner = Owners::new(dir.path());
        let binding = binding();
        let id = identity(&binding);
        assert!(owner.open_channel(id.fence));
        let challenge = owner.reserve(&id, binding.clone()).unwrap().unwrap();
        let (cmd, cwd) = super::super::windows::test_cmd();
        assert_eq!(
            owner
                .start(
                    &id,
                    &challenge.nonce,
                    &permit(&binding),
                    || Ok(()),
                    |binding| {
                        JobProcess::spawn(
                            binding.key.clone(),
                            &cmd,
                            &["/D".into(), "/K".into()],
                            &cwd,
                            |_| {},
                        )
                    }
                )
                .unwrap(),
            Status::Attached
        );
        let path = owner.root.join(format!("{}.json", id.conversation_id));
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        let lane = owner.find(&id).unwrap().unwrap();
        {
            let state = lane.state.lock().unwrap();
            assert!(
                !state
                    .job
                    .as_ref()
                    .unwrap()
                    .root_exited(Duration::ZERO)
                    .unwrap()
            );
        }
        assert!(owner.try_stop_reserved(&id, &binding).is_err());
        assert!(matches!(
            Journal::open(&path, &binding.key).unwrap().stage(),
            Stage::Created { .. }
        ));
        assert!(owner.try_exit(&id).is_none());
        owner.close_channel(id.fence);
        let mut state = lane.state.lock().unwrap();
        assert!(
            state
                .job
                .as_ref()
                .unwrap()
                .root_exited(Duration::from_secs(5))
                .unwrap()
        );
        assert!(state.stop_requested);
        assert!(state.sweep().is_err());
        assert!(matches!(state.status(), Status::Unknown));
        drop(lock);
        state.sweep().unwrap();
        assert!(matches!(
            state.status(),
            Status::Absent(Proof::JobEmpty { .. })
        ));
        assert!(matches!(
            Journal::open(&path, &binding.key).unwrap().stage(),
            Stage::Proven {
                proof: Proof::JobEmpty { .. },
                ..
            }
        ));
    }

    #[test]
    fn terminal_review_confirmed_archive_reclaims_lane_without_record_done() {
        use ferry_protocol::terminal_conversation::Cursor;
        let dir = tempfile::tempdir().unwrap();
        let binding = binding();
        let mut id = identity(&binding);
        {
            let original = Owners::new(dir.path());
            original.reserve(&id, binding.clone()).unwrap().unwrap();
        }
        id.fence += 1;
        {
            let owner = Arc::new(Owners::new(dir.path()));
            assert!(owner.open_channel(id.fence));
            assert!(!owner.seal_start(&id, &binding).unwrap());
            assert!(!owner.forget_finished(&id, true));
            owner.archive_confirmed(&id, &binding).unwrap();
            assert!(owner.try_exit(&id).is_none());
            // The server can commit the record seal without RecordDone making it back.
            let cursor = Cursor {
                offset: 0,
                file_key: None,
                prefix_hash: None,
            };
            assert!(matches!(
                owner.record_tick(&id, &cursor, &mut None).unwrap(),
                Some(FromRunner::RecordSeal { .. })
            ));
            owner.close_channel(id.fence);
            owner.schedule_sweep(&mut tokio::task::JoinSet::new(), &mut 0);
            assert!(owner.find(&id).unwrap().is_none());
        }
        id.fence += 1;
        let restarted = Arc::new(Owners::new(dir.path()));
        assert!(restarted.open_channel(id.fence));
        assert_eq!(restarted.inventory(&id, &binding).unwrap(), Status::Unknown);
        let cursor = Cursor {
            offset: 0,
            file_key: None,
            prefix_hash: None,
        };
        assert!(matches!(
            restarted.record_tick(&id, &cursor, &mut None).unwrap(),
            Some(FromRunner::RecordSeal { .. })
        ));
        restarted.close_channel(id.fence);
        restarted.schedule_sweep(&mut tokio::task::JoinSet::new(), &mut 0);
        assert!(restarted.find(&id).unwrap().is_none());
        let path = restarted.root.join(format!("{}.json", id.conversation_id));
        assert!(
            Journal::open(&path, &binding.key)
                .unwrap()
                .confirmed_archive()
        );
    }

    #[test]
    fn terminal_review_eight_busy_lanes_do_not_occupy_the_stop_workers() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Arc::new(Owners::new(dir.path()));
        assert!(owners.open_channel(1));
        let bindings: Vec<_> = (1..=9)
            .map(|id| {
                let mut reservation = binding();
                reservation.key.conversation_id = id;
                reservation
            })
            .collect();
        let busy: Vec<_> = bindings[..8]
            .iter()
            .map(|binding| owners.load_lane(binding, true).unwrap().unwrap())
            .collect();
        let held: Vec<_> = busy.iter().map(|lane| lane.state.lock().unwrap()).collect();
        let worker = Arc::clone(&owners);
        let (send, recv) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let stopped = bindings
                .iter()
                .map(|binding| {
                    worker
                        .try_stop_reserved(&identity(binding), binding)
                        .unwrap()
                })
                .collect::<Vec<_>>();
            let _ = send.send(stopped);
        });
        let result = recv.recv_timeout(Duration::from_secs(2));
        drop(held);
        thread.join().unwrap();
        assert_eq!(
            result.unwrap(),
            [false, false, false, false, false, false, false, false, true]
        );
    }

    #[test]
    fn terminal_review_stop_does_not_wait_for_another_lanes_creation() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Arc::new(Owners::new(dir.path()));
        let slow = binding();
        let slow_id = identity(&slow);
        assert!(owners.open_channel(slow_id.fence));
        let challenge = owners.reserve(&slow_id, slow.clone()).unwrap().unwrap();
        let (enter, entered) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let starter = Arc::clone(&owners);
        let create = std::thread::spawn(move || {
            starter.start(
                &slow_id,
                &challenge.nonce,
                &permit(&slow),
                || Ok(()),
                |_| {
                    enter.send(()).unwrap();
                    release.recv().unwrap();
                    anyhow::bail!("synthetic creation failure")
                },
            )
        });
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut stop_binding = binding();
        stop_binding.key.conversation_id += 1;
        let stop_id = identity(&stop_binding);
        let (report, result) = mpsc::channel();
        let worker = Arc::clone(&owners);
        let stop = std::thread::spawn(move || {
            let current = worker.current_channel(stop_id.fence);
            let stopped = worker.try_stop_reserved(&stop_id, &stop_binding).unwrap();
            let _ = report.send((current, stopped));
        });
        let result = result.recv_timeout(Duration::from_secs(2));
        resume.send(()).unwrap();
        assert!(create.join().unwrap().is_err());
        stop.join().unwrap();
        assert_eq!(result.unwrap(), (true, true));
    }

    #[test]
    fn terminal_review_finished_lane_releases_memory_and_keeps_exit_journal() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Owners::new(dir.path());
        let binding = binding();
        let id = identity(&binding);
        assert!(owners.open_channel(id.fence));
        assert!(owners.try_stop_reserved(&id, &binding).unwrap());
        assert_eq!(owners.try_exit(&id), Some(Proof::NeverStarted));
        assert!(owners.forget_finished(&id, false));
        assert!(owners.find(&id).unwrap().is_none());
        drop(owners.before_update().unwrap());
        assert_eq!(
            owners.inventory(&id, &binding).unwrap(),
            Status::Absent(Proof::NeverStarted)
        );
    }

    #[test]
    fn terminal_chat_excludes_keys_and_discards_a_permit_on_owner_change() {
        use ferry_protocol::terminal_conversation::{ChatBlock, ChatReceipt, ChatResult, ChatText};
        let dir = tempfile::tempdir().unwrap();
        let owner = Owners::new(dir.path());
        let binding = binding();
        let id = identity(&binding);
        assert!(owner.open_channel(id.fence));
        let reservation = owner.reserve(&id, binding.clone()).unwrap().unwrap();
        let (cmd, cwd) = super::super::windows::test_cmd();
        assert_eq!(
            owner
                .start(
                    &id,
                    &reservation.nonce,
                    &permit(&binding),
                    || Ok(()),
                    |binding| {
                        JobProcess::spawn(
                            binding.key.clone(),
                            &cmd,
                            &["/D".into(), "/K".into()],
                            &cwd,
                            |_| {},
                        )
                    }
                )
                .unwrap(),
            Status::Attached
        );
        let lane = owner.find(&id).unwrap().unwrap();
        let client = |message| {
            owner
                .view(&id, "page".into(), ViewerAction::Client { message })
                .unwrap()
        };
        let generation = id.generation;
        {
            let mut state = lane.state.lock().unwrap();
            state.rights_until = Some(Instant::now() + Duration::from_secs(30));
            state.chat.supported = true;
            state.chat.ready();
        }
        let after = lane.state.lock().unwrap().output.lock().unwrap().sequence();
        client(ClientMessage::Subscribe {
            generation,
            after: Some(after),
        });
        let ViewerEvent::Page {
            message:
                ServerMessage::WriterState {
                    epoch: Some(epoch), ..
                },
        } = client(ClientMessage::Acquire { generation })
        else {
            panic!("test viewer must hold a writer epoch");
        };
        let stop = AtomicBool::new(false);
        let send_id = "chat-request".to_string();
        let start = ViewerAction::ChatStart {
            send_id: send_id.clone(),
            text: ChatText("echo fixture".into()),
        };
        assert_eq!(
            owner
                .chat_view(&id, "page".into(), start.clone(), &stop)
                .unwrap(),
            ViewerEvent::Chat {
                receipt: ChatReceipt {
                    send_id: send_id.clone(),
                    result: ChatResult::Sending
                }
            }
        );
        assert_eq!(
            client(ClientMessage::Input {
                generation,
                epoch,
                seq: 1,
                text: "x".into()
            }),
            ViewerEvent::Page {
                message: ServerMessage::InputResult {
                    generation,
                    epoch,
                    seq: 1,
                    status: InputStatus::Rejected
                }
            }
        );
        let ViewerEvent::ChatCheck { challenge } = owner
            .chat_view(
                &id,
                "page".into(),
                ViewerAction::ChatPoll {
                    send_id: send_id.clone(),
                },
                &stop,
            )
            .unwrap()
        else {
            panic!("expected a chat permit in flight");
        };
        let mut next = id.clone();
        next.fence += 1;
        assert!(owner.open_channel(next.fence));
        assert_eq!(
            owner
                .chat_view(
                    &id,
                    "page".into(),
                    ViewerAction::ChatPermit {
                        send_id: send_id.clone(),
                        challenge
                    },
                    &stop,
                )
                .unwrap(),
            ViewerEvent::Closed
        );
        assert_eq!(owner.attach(&next).unwrap(), Status::Attached);
        lane.state.lock().unwrap().rights_until = Some(Instant::now() + Duration::from_secs(30));
        assert_eq!(
            owner.chat_view(&next, "page".into(), start, &stop).unwrap(),
            ViewerEvent::Chat {
                receipt: ChatReceipt {
                    send_id,
                    result: ChatResult::NotSent {
                        reason: ChatBlock::Unknown
                    }
                }
            }
        );
        assert!(matches!(
            owner.stop(&next).unwrap(),
            Status::Absent(Proof::JobEmpty { .. })
        ));
    }

    #[test]
    fn terminal_stream_viewer_ack_gap_snapshot_writer_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Owners::new(dir.path());
        let binding = binding();
        let id = identity(&binding);
        let generation = id.generation;
        assert!(owner.open_channel(id.fence));
        let challenge = owner.reserve(&id, binding.clone()).unwrap().unwrap();
        let (cmd, cwd) = super::super::windows::test_cmd();
        assert_eq!(
            owner
                .start(
                    &id,
                    &challenge.nonce,
                    &permit(&binding),
                    || Ok(()),
                    |binding| {
                        JobProcess::spawn(
                            binding.key.clone(),
                            &cmd,
                            &["/D".into(), "/K".into()],
                            &cwd,
                            |_| {},
                        )
                    }
                )
                .unwrap(),
            Status::Attached
        );

        let lane = owner.find(&id).unwrap().unwrap();
        lane.state.lock().unwrap().rights_until = Some(Instant::now() + Duration::from_secs(30));
        assert!(owner.reserve(&id, binding.clone()).unwrap().is_none());
        assert_eq!(
            owner
                .start(
                    &id,
                    &challenge.nonce,
                    &permit(&binding),
                    || Ok(()),
                    |_| {
                        panic!("duplicate Start reached process creation");
                    }
                )
                .unwrap(),
            Status::Attached
        );
        let fast = "fast";
        let slow = "slow";
        let action = |viewer: &str, action| owner.view(&id, viewer.into(), action).unwrap();
        let client = |viewer, message| action(viewer, ViewerAction::Client { message });
        let page = |message| ViewerEvent::Page { message };
        for viewer in [fast, slow] {
            assert_eq!(
                client(
                    viewer,
                    ClientMessage::Subscribe {
                        generation,
                        after: Some(0)
                    }
                ),
                page(ServerMessage::WriterState {
                    generation,
                    epoch: None,
                    occupied: false,
                })
            );
        }
        let output = Arc::clone(&lane.state.lock().unwrap().output);
        for seq in 1..=2 {
            output.lock().unwrap().advance(b"x").unwrap();
            assert!(matches!(action(fast, ViewerAction::Poll),
                ViewerEvent::Page { message: ServerMessage::Output { seq: seen, .. } } if seen == seq));
            let ack = ClientMessage::Ack { generation, seq };
            {
                let _busy = lane.state.lock().unwrap();
                assert_eq!(client(fast, ack.clone()), ViewerEvent::Busy);
            }
            assert_eq!(client(fast, ack), ViewerEvent::Idle);
            if seq == 1 {
                assert!(matches!(
                    action(slow, ViewerAction::Poll),
                    ViewerEvent::Page {
                        message: ServerMessage::Output { seq: 1, .. }
                    }
                ));
            }
        }
        // A lost application ACK does not let a poll or an ACK for a later
        // sequence advance this viewer, and does not block the fast viewer.
        client(slow, ClientMessage::Ack { generation, seq: 2 });
        assert_eq!(action(slow, ViewerAction::Poll), ViewerEvent::Idle);
        let ViewerEvent::Page {
            message:
                ServerMessage::WriterState {
                    epoch: Some(first), ..
                },
        } = client(fast, ClientMessage::Acquire { generation })
        else {
            panic!("caught-up viewer must be able to write");
        };
        assert_eq!(
            action(slow, ViewerAction::Poll),
            page(ServerMessage::WriterState {
                generation,
                epoch: None,
                occupied: true,
            })
        );
        assert_eq!(
            client(slow, ClientMessage::Acquire { generation }),
            page(ServerMessage::WriterState {
                generation,
                epoch: None,
                occupied: true,
            })
        );
        assert_eq!(
            client(
                fast,
                ClientMessage::Input {
                    generation,
                    epoch: first,
                    seq: 1,
                    text: "x".repeat(4097)
                }
            ),
            page(ServerMessage::InputResult {
                generation,
                epoch: first,
                seq: 1,
                status: InputStatus::Rejected
            })
        );
        assert_eq!(action(fast, ViewerAction::Poll), ViewerEvent::Idle);
        assert_eq!(
            client(
                fast,
                ClientMessage::Resize {
                    generation,
                    epoch: first,
                    seq: 2,
                    cols: 100,
                    rows: 30,
                }
            ),
            ViewerEvent::Idle
        );
        let ViewerEvent::Check {
            epoch,
            seq,
            challenge,
        } = action(fast, ViewerAction::Poll)
        else {
            panic!("expected resize check");
        };
        {
            let _busy = output.lock().unwrap();
            assert_eq!(
                action(
                    fast,
                    ViewerAction::Permit {
                        epoch,
                        seq,
                        challenge
                    }
                ),
                ViewerEvent::Idle
            );
        }
        assert!(matches!(action(fast, ViewerAction::Poll),
            ViewerEvent::Check { epoch, seq: 2, .. } if epoch == first));
        assert_eq!(action(fast, ViewerAction::Detach), ViewerEvent::Idle);
        client(slow, ClientMessage::Ack { generation, seq: 1 });
        assert_eq!(
            action(slow, ViewerAction::Poll),
            page(ServerMessage::WriterState {
                generation,
                epoch: None,
                occupied: false,
            })
        );
        assert!(matches!(
            action(slow, ViewerAction::Poll),
            ViewerEvent::Page {
                message: ServerMessage::Output { seq: 2, .. }
            }
        ));
        client(slow, ClientMessage::Ack { generation, seq: 2 });
        let ViewerEvent::Page {
            message:
                ServerMessage::WriterState {
                    epoch: Some(second),
                    ..
                },
        } = client(slow, ClientMessage::Acquire { generation })
        else {
            panic!("disconnect must allow the other viewer to take over");
        };
        assert!(second > first);
        assert_eq!(
            client(
                slow,
                ClientMessage::Input {
                    generation,
                    epoch: first,
                    seq: 2,
                    text: "x".into()
                }
            ),
            page(ServerMessage::InputResult {
                generation,
                epoch: first,
                seq: 2,
                status: InputStatus::Unknown
            })
        );

        // Build a real VT snapshot larger than a viewer's wire budget.
        let seq = {
            let mut out = output.lock().unwrap();
            for _ in 0..4097 {
                out.advance(b"x").unwrap();
            }
            out.resize(300, 120).unwrap();
            out.advance(b"\x1b[H").unwrap();
            let cells = "\x1b[38;2;255;0;0mX\x1b[38;2;0;255;0mY".repeat(17_850);
            out.advance(cells.as_bytes()).unwrap();
            out.sequence()
        };
        assert_eq!(
            action(slow, ViewerAction::Poll),
            page(ServerMessage::Gap { generation, seq })
        );
        assert_eq!(action(slow, ViewerAction::Detach), ViewerEvent::Idle);
        let slow = "slow-reconnected";
        assert_eq!(
            client(
                slow,
                ClientMessage::Subscribe {
                    generation,
                    after: Some(2)
                }
            ),
            page(ServerMessage::WriterState {
                generation,
                epoch: None,
                occupied: false,
            })
        );
        assert_eq!(
            action(slow, ViewerAction::Poll),
            page(ServerMessage::Gap { generation, seq })
        );
        let mut received = 0;
        for expected in 0.. {
            let ViewerEvent::Page { message } = action(slow, ViewerAction::Poll) else {
                panic!("expected snapshot part")
            };
            assert!(
                ferry_protocol::terminal_conversation::encode_page(&message)
                    .unwrap()
                    .len()
                    <= 256 * 1024
            );
            let ServerMessage::Snapshot {
                seq: seen,
                part,
                parts,
                bytes,
                ..
            } = message
            else {
                panic!("expected snapshot part")
            };
            assert_eq!((seen, part), (seq, expected));
            received += bytes.len();
            if part + 1 == parts {
                break;
            }
        }
        assert!(received > 256 * 1024);
        client(slow, ClientMessage::Ack { generation, seq });
        assert_eq!(action(slow, ViewerAction::Poll), ViewerEvent::Idle);

        // An admitted input check stays in flight while the channel changes.
        let ViewerEvent::Page {
            message:
                ServerMessage::WriterState {
                    epoch: Some(epoch), ..
                },
        } = client(slow, ClientMessage::Acquire { generation })
        else {
            panic!("fresh snapshot ACK should allow acquiring the writer");
        };
        assert_eq!(
            client(
                slow,
                ClientMessage::Input {
                    generation,
                    epoch,
                    seq: 1,
                    text: "x".into()
                }
            ),
            ViewerEvent::Idle
        );
        let ViewerEvent::Check { seq, challenge, .. } = action(slow, ViewerAction::Poll) else {
            panic!("input was not staged for a rights check");
        };
        let mut next = id.clone();
        next.fence += 1;
        assert!(owner.open_channel(next.fence));
        assert_eq!(
            action(
                slow,
                ViewerAction::Permit {
                    epoch,
                    seq,
                    challenge
                }
            ),
            ViewerEvent::Closed
        );
        let mut old = id.clone();
        old.fence = next.fence;
        old.generation -= 1;
        assert_eq!(owner.stop(&old).unwrap(), Status::Unknown);
        assert_eq!(owner.attach(&next).unwrap(), Status::Attached);
        assert!(matches!(
            owner.stop(&next).unwrap(),
            Status::Absent(Proof::JobEmpty { .. })
        ));
    }

    #[test]
    fn terminal_review_rights_denial_after_full_queue_without_subscribers() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Owners::new(dir.path());
        let binding = binding();
        let id = identity(&binding);
        let challenge = owners.reserve(&id, binding.clone()).unwrap().unwrap();
        assert_eq!(
            owners
                .start(
                    &id,
                    &challenge.nonce,
                    &permit(&binding),
                    || Ok(()),
                    |binding| {
                        let (cmd, cwd) = super::super::windows::test_cmd();
                        JobProcess::spawn(
                            binding.key.clone(),
                            &cmd,
                            &["/D".into(), "/K".into()],
                            &cwd,
                            |_| {},
                        )
                    }
                )
                .unwrap(),
            Status::Attached,
        );
        use ferry_protocol::terminal_conversation::ChannelFromRunner as Out;
        let (send, mut queue) = tokio::sync::mpsc::channel(9);
        let poll = |fence, queue: &mut tokio::sync::mpsc::Receiver<Out>| {
            for _ in 0..9 {
                send.try_send(Out::Opened { native_gate: true }).unwrap();
            }
            super::super::channel::send_rights(&owners, fence, &mut 0, &send);
            while queue.try_recv().is_ok() {}
            super::super::channel::send_rights(&owners, fence, &mut 0, &send);
            let Out::Conversation { frame } = queue
                .try_recv()
                .expect("full queue must not postpone the next challenge")
            else {
                panic!("unexpected channel frame");
            };
            let FromRunner::RightsCheck { challenge } = frame.message else {
                panic!("unexpected message")
            };
            (frame.identity, challenge)
        };
        let (old, challenge) = poll(id.fence, &mut queue);
        owners.disconnect().unwrap();
        assert!(
            owners
                .finish_rights(&old, &challenge, RightsVerdict::Revoked)
                .unwrap()
                .is_none()
        );
        let mut reconnect = id;
        reconnect.fence += 1;
        assert_eq!(owners.attach(&reconnect).unwrap(), Status::Attached);
        assert!(owners.output(&reconnect, |_| ()).unwrap().is_none());
        let (fresh, challenge) = poll(reconnect.fence, &mut queue);
        assert_eq!(fresh, reconnect);
        assert!(matches!(
            owners
                .finish_rights(&fresh, &challenge, RightsVerdict::Revoked)
                .unwrap(),
            Some(Status::Absent(Proof::JobEmpty { .. })),
        ));
    }
}
