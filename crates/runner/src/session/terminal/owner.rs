//! Runner-lifetime terminal ownership. Control reconnects do not own Jobs.
#[path = "../../agent/terminal_hook.rs"]
pub(crate) mod hook;
#[path = "input.rs"]
pub(crate) mod input;
#[path = "output.rs"]
pub(crate) mod output;
use anyhow::{Result, ensure};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};

#[cfg(all(windows, target_arch = "x86_64"))]
use {
    crate::session::terminal::{
        journal::{Binding, BootId, Journal, Proof, Recovery, Stage},
        windows::JobProcess,
    },
    ferry_protocol::terminal_conversation::{Identity, StartPermit},
    std::{
        collections::HashMap,
        fs::{File, OpenOptions},
        sync::{Mutex, MutexGuard},
        time::{Duration, Instant},
    },
};

#[cfg(all(windows, target_arch = "x86_64"))]
const ADMISSION: Duration = Duration::from_millis(500);

#[cfg(all(windows, target_arch = "x86_64"))]
const STOP: Duration = Duration::from_secs(5);

pub(crate) struct Owners {
    root: PathBuf,
    gate: Arc<RwLock<()>>,
    first_lane: tokio::sync::Notify,
    #[cfg(all(windows, target_arch = "x86_64"))]
    registry: Mutex<Registry>,
}

impl Owners {
    pub(crate) fn new(state_dir: &Path) -> Self {
        Self {
            root: state_dir.join("terminal-conversations"),
            gate: Arc::new(RwLock::new(())),
            first_lane: tokio::sync::Notify::new(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            registry: Mutex::new(Registry::default()),
        }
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
                let registry = lock(&self.registry)?;
                let proven = registry.lanes.values().any(|lane| {
                    lane.path == file.path()
                        && lock(&lane.state)
                            .is_ok_and(|state| matches!(state.status(), Status::Absent(_)))
                });
                ensure!(
                    proven,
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

    pub(crate) fn sweep(&self) -> Result<()> {
        let Ok(_gate) = self.gate.try_read() else {
            return Ok(());
        };
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let mut failed = false;
            for lane in self.lanes()? {
                failed |= lock(&lane.state)
                    .and_then(|mut state| state.sweep())
                    .is_err();
            }
            ensure!(!failed, "terminal exit sweep has unresolved evidence");
        }
        Ok(())
    }

    pub(crate) fn disconnect(&self) -> Result<()> {
        #[cfg(all(windows, target_arch = "x86_64"))]
        for lane in self.lanes()? {
            let mut state = lock(&lane.state)?;
            state.pending = None;
            state.writer.revoke();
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
    path: PathBuf,
    state: Mutex<State>,
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct State {
    journal: Journal,
    fence: u64,
    attempted: bool,
    pending: Option<Challenge>,
    job: Option<JobProcess>,
    writer: input::Writer,
    record: Option<hook::RecordSource>,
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
        if let Some(job) = &self.job {
            if matches!(
                self.journal.stage(),
                Stage::Reserved | Stage::Stopping { .. }
            ) || job.root_exited(Duration::ZERO)?
            {
                self.stop()?;
            }
        }
        Ok(())
    }

    fn accept(&mut self, id: &Identity) -> bool {
        if !matches_identity(self.journal.binding(), id) || id.fence < self.fence {
            return false;
        }
        if id.fence > self.fence {
            self.fence = id.fence;
            self.pending = None;
            self.writer.revoke();
        }
        true
    }

    fn status(&self) -> Status {
        match self.journal.stage() {
            Stage::Proven { proof, .. } => Status::Absent(*proof),
            Stage::Stopping { .. } => Status::Unknown,
            Stage::Created { .. } | Stage::Bound { .. } if self.job.is_some() => Status::Attached,
            _ => Status::Unknown,
        }
    }

    fn stop(&mut self) -> Result<Status> {
        if let Status::Absent(_) = self.status() {
            return Ok(self.status());
        }
        self.pending = None;
        self.writer.revoke();
        let stop_intent = self.journal.stopping();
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
        Ok(self.status())
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(dead_code)] // The relay consumes these methods in package 9.
impl Owners {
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
        let mut registry = lock(&self.registry)?;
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
            path,
            state: Mutex::new(State {
                journal,
                fence: 0,
                attempted: existed,
                pending: None,
                job: None,
                writer: input::Writer::default(),
                record: None,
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
        if matches!(state.journal.stage(), Stage::Stopping { .. }) {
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

    /// The launch callback must be prepared before entering this lane. It runs
    /// synchronously because Stop must not intervene after the final check.
    fn start(
        &self,
        id: &Identity,
        challenge: &str,
        permit: &StartPermit,
        preflight: impl FnOnce() -> Result<()>,
        launch: impl FnOnce(&Binding) -> Result<JobProcess>,
    ) -> Result<Status> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(Status::Unknown);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) {
            return Ok(Status::Unknown);
        }
        if state.attempted || !matches!(state.journal.stage(), Stage::Reserved) {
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
            || permit.model != "haiku"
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
        if pending.sent.elapsed() >= ADMISSION {
            return Ok(Status::Unknown);
        }
        state.attempted = true;
        let job = launch(state.journal.binding())?;
        let pid = job.pid();
        state.job = Some(job);
        if let Err(error) = state.journal.created(pid) {
            // Keep the hold on the Job without publishing absence when the
            // durable creation receipt is unavailable.
            let _ = state.stop();
            return Err(error);
        }
        Ok(Status::Attached)
    }

    pub(crate) fn start_claude(
        &self,
        id: &Identity,
        challenge: &str,
        permit: &StartPermit,
        launch: &hook::Launch,
        output: impl FnMut(&[u8]) + Send + 'static,
    ) -> Result<Status> {
        self.start(
            id,
            challenge,
            permit,
            || launch.check_unclaimed(),
            |binding| launch.spawn(binding, output),
        )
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
            state.accept(id) && state.status() == Status::Attached && state.record.is_none(),
            "terminal hook cannot bind this generation"
        );
        let source = request.verify(launch, state.job.as_ref().expect("attached Job"))?;
        if let Some((_, key)) = source.open()? {
            state.journal.bound(key)?;
        }
        state.record = Some(source);
        Ok(())
    }

    /// The file may first appear after the hook was acknowledged. Open it by
    /// its verified handle and bind its identity before returning it.
    pub(crate) fn record_file(
        &self,
        id: &Identity,
    ) -> Result<Option<(File, String, hook::RecordSource)>> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        if !state.accept(id) {
            return Ok(None);
        }
        let source = if let Some(source) = state.record.clone() {
            source
        } else {
            let key = match state.journal.stage() {
                Stage::Bound { file_key, .. }
                | Stage::Stopping {
                    file_key: Some(file_key),
                    ..
                }
                | Stage::Proven {
                    file_key: Some(file_key),
                    ..
                } => file_key,
                _ => return Ok(None),
            };
            let source = hook::RecordSource::recover(state.journal.binding(), key)?;
            state.record = Some(source.clone());
            source
        };
        let Some((file, key)) = source.open()? else {
            ensure!(
                !matches!(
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
                ),
                "terminal record disappeared"
            );
            return Ok(None);
        };
        match state.journal.stage() {
            Stage::Created { .. } => state.journal.bound(key.clone())?,
            Stage::Bound { file_key, .. }
            | Stage::Stopping {
                file_key: Some(file_key),
                ..
            }
            | Stage::Proven {
                file_key: Some(file_key),
                ..
            } => ensure!(file_key == &key, "terminal record file identity changed"),
            _ => anyhow::bail!("terminal record binding is unproven"),
        }
        Ok(Some((file, key, source)))
    }

    /// Seal an absent or unverifiable archive only after durable exit evidence.
    /// A caller that can open the verified file must read its tail instead.
    pub(crate) fn seal_without_file(
        &self,
        id: &Identity,
        cursor: ferry_protocol::terminal_conversation::Cursor,
    ) -> Result<Option<ferry_protocol::terminal_conversation::FromRunner>> {
        use ferry_protocol::terminal_conversation::FromRunner;

        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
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
        let recovered = if state.record.is_none() {
            file_key
                .as_deref()
                .and_then(|key| hook::RecordSource::recover(state.journal.binding(), key).ok())
        } else {
            None
        };
        let source = state.record.as_ref().or(recovered.as_ref());
        let missing = match source.map(hook::RecordSource::open) {
            Some(Ok(Some((_, observed)))) if file_key.as_ref() == Some(&observed) => {
                return Ok(None);
            }
            Some(Ok(None)) => true,
            _ => false,
        };
        let empty = file_key.is_none()
            && cursor.file_key.is_none()
            && cursor.offset == 0
            && cursor.prefix_hash.is_none()
            && (*proof == Proof::NeverStarted || missing);
        Ok(Some(FromRunner::RecordSeal {
            cursor,
            blocked_reason: (!empty).then(|| "record_unverified".into()),
        }))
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
        if !state.accept(id) || state.status() != Status::Attached {
            return Ok(None);
        }
        Ok(Some(f(&mut state.writer)))
    }

    /// Give the I/O worker one checked operation and a handle for a text write.
    /// It never holds the owner lane while calling into the PTY.
    pub(crate) fn authorize_input(
        &self,
        id: &Identity,
        check: &input::Check,
        allowed: bool,
    ) -> Result<Option<(input::Authorization, Option<File>)>> {
        let _gate = self.gate.try_read()?;
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        if check.identity.fence != id.fence
            || !state.accept(id)
            || state.status() != Status::Attached
        {
            return Ok(None);
        }
        let stdin = state
            .job
            .as_ref()
            .and_then(JobProcess::input)
            .map(File::try_clone)
            .transpose()?;
        Ok(state
            .writer
            .authorize(check, allowed && stdin.is_some(), Instant::now())
            .map(|authorization| (authorization, stdin)))
    }

    pub(crate) fn settle_input(
        &self,
        id: &Identity,
        check: &input::Check,
        result: std::io::Result<usize>,
    ) -> Result<Option<ferry_protocol::terminal_conversation::InputStatus>> {
        let Some(lane) = self.find(id)? else {
            return Ok(None);
        };
        let mut state = lock(&lane.state)?;
        // An old fence can settle its already issued operation after a new
        // connection takes over, but cannot enter the authorization path.
        if !matches_identity(state.journal.binding(), id) {
            return Ok(None);
        }
        Ok(state.writer.complete(check, result, Instant::now()))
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

    /// Stop may win before the initial Start request arrives. Its complete
    /// authoritative binding lets it durably close that generation first.
    pub(crate) fn stop_reserved(&self, id: &Identity, binding: &Binding) -> Result<Status> {
        let _gate = self.gate.try_read()?;
        ensure!(
            matches_identity(binding, id),
            "wrong terminal reservation identity"
        );
        let lane = self
            .load_lane(binding, true)?
            .expect("reservation requested");
        let mut state = lock(&lane.state)?;
        if state.journal.binding() != binding || !state.accept(id) {
            return Ok(Status::Unknown);
        }
        state.stop()
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use std::sync::mpsc;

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
            model: "haiku".into(),
            sql_now_ms: 1000,
            deadline_ms: 2000,
        }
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
}
