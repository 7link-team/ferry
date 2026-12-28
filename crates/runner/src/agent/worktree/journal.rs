use super::*;
use std::{collections::BTreeMap, io::Write, sync::Arc};
pub(super) const FILE: &str = "worktree-journal.json";
pub(super) const HISTORY: &str = "worktree-history";
#[cfg(all(test, target_os = "linux"))]
thread_local! {
    pub(super) static STOP_AFTER_PUBLICATION:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
}

// Independent evidence for installations that have never accepted a job.
// Recover interrupted initialization only from a verified, untouched ledger.
fn pristine(state: &Path) -> Result<String> {
    Ok(w::digest(&json!(["unused", identity::id(state)?])))
}
fn publish_history(state: &Path, first: bool) -> Result<()> {
    let mut proof = tempfile::NamedTempFile::new_in(state)?;
    if first {
        proof.write_all(pristine(state)?.as_bytes())?;
    } else {
        proof.write_all(b"protected")?;
    }
    proof.as_file().sync_all()?;
    if first {
        proof.persist_noclobber(state.join(HISTORY))?;
    } else {
        proof.persist(state.join(HISTORY))?;
    }
    identity::open(state)?.sync_all()?;
    Ok(())
}

// The installation and journal locks are taken during initial setup.
// Any other persistent reservation proves this is not a clean installation.
fn no_reservations(state: &Path) -> Result<bool> {
    let locks = state.join("worktree-locks");
    if identity::absent(&locks)? {
        return Ok(true);
    }
    let meta = fs::symlink_metadata(&locks)?;
    if meta.is_file() {
        return Ok(true);
    }
    ensure!(meta.is_dir(), "unsafe");
    let initial = ["installation", "journal"].map(|key| w::digest(&json!(key)));
    for entry in fs::read_dir(locks)? {
        let name = entry?.file_name();
        if name.to_str().is_some_and(|key| hex(key, 64))
            && !initial.iter().any(|s| name == s.as_str())
        {
            return Ok(false);
        }
    }
    Ok(true)
}
// Published before accepting protected work. A second witness survives a
// lost history file: job reservations are permanent outside the journal.
pub(super) fn protected(state: &Path) -> Result<bool> {
    if !released(state) {
        return Ok(false);
    }
    // Locks can be omitted from a backup. Either a reservation or the
    // journal with its independent history must keep protection active.
    if !no_reservations(state)? {
        return Ok(true);
    }
    if identity::absent(&state.join(FILE))? {
        return Ok(false);
    }
    let proof = state.join(HISTORY);
    if !identity::absent(&proof)? {
        let meta = fs::symlink_metadata(&proof)?;
        ensure!(meta.is_file() && meta.len() <= 64, "unsafe");
        let bytes = fs::read(proof)?;
        if bytes == b"protected" {
            return Ok(true);
        }
        ensure!(bytes == pristine(state)?.as_bytes(), "unknown");
        // Initialization recreates locks even when validation fails. Only
        // the ledger can contradict an older, independently pristine marker.
        return match read_book(state) {
            Ok(book) => Ok(book.has_history()),
            Err(error) => {
                for name in ["worktrees", "worktree-recycle"] {
                    let dir = state.join(name);
                    if !identity::absent(&dir)?
                        && (!fs::symlink_metadata(&dir)?.is_dir()
                            || fs::read_dir(dir)?.next().is_some())
                    {
                        return Err(error);
                    }
                }
                Ok(false)
            }
        };
    }
    Ok(read_book(state)?.has_history())
}

// Per-account rendezvous, independent of HOME, XDG_STATE_HOME and the
// installation path. A service and a shell using the same uid must agree.
#[cfg(target_os = "linux")]
pub(super) fn account_home(uid: libc::uid_t) -> std::io::Result<PathBuf> {
    use std::{
        ffi::{CStr, OsStr},
        os::unix::ffi::OsStrExt,
    };
    let mut buf = vec![0u8; 16384];
    loop {
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        // SAFETY: getpwuid_r writes into pwd and buf. Copy pw_dir before
        // either is dropped and read it only on a successful lookup.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut found,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1024 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc));
        }
        if found.is_null() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let dir = unsafe { pwd.assume_init() }.pw_dir;
        if dir.is_null() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let path = PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(dir) }.to_bytes()));
        if !path.is_absolute() || path.parent().is_none() {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        return Ok(path);
    }
}
#[cfg(any(test, target_os = "linux"))]
pub(super) fn registry_paths(uid: u32, home: &Path, system_root: &Path) -> [PathBuf; 2] {
    let base = if uid == 0 {
        system_root.to_owned()
    } else {
        home.join(".local/state")
    };
    ["owners", "history"]
        .map(|kind| base.join(format!("{}-worktree-{kind}", env!("CARGO_PKG_NAME"))))
}
pub(super) fn registries(_state: &Path) -> std::io::Result<[PathBuf; 2]> {
    #[cfg(test)]
    {
        let base = test_machine(_state).ok_or(std::io::ErrorKind::PermissionDenied)?;
        Ok(registry_paths(1000, &base, &base.join("var/lib")))
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        let uid = unsafe { libc::geteuid() };
        let system = Path::new("/var/lib");
        let home = if uid == 0 {
            system.into()
        } else {
            account_home(uid)?
        };
        Ok(registry_paths(uid, &home, system))
    }
    #[cfg(all(not(test), not(target_os = "linux")))]
    {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(target_os = "linux")]
pub(super) fn check_home(path: &Path, uid: u32) -> Result<()> {
    check_owner(&identity::open(path)?, uid)
}
#[cfg(target_os = "linux")]
fn check_owner(file: &fs::File, uid: u32) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    ensure!(
        m.is_dir() && m.uid() == uid && m.mode() & 0o022 == 0,
        "unsafe"
    );
    Ok(())
}
#[cfg(target_os = "linux")]
fn check_parent(dir: &Path, create: bool) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let uid = unsafe { libc::geteuid() };
    let base = dir.parent().context("unsafe")?;
    if base.ends_with(".local/state") {
        let local = base.parent().context("unsafe")?;
        check_home(local.parent().context("unsafe")?, uid)?;
        for path in [local, base] {
            if !create {
                if identity::absent(path)? {
                    return Ok(());
                }
                check_home(path, uid)?;
                continue;
            }
            match fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => identity::open(path.parent().context("unsafe")?)?.sync_all()?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            check_home(path, uid)?;
        }
        return Ok(());
    }
    check_home(base, uid)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    state: PathBuf,
    state_id: Id,
    installation: String,
    // A hint for ruling out unrelated homes. Never an ownership key.
    home: PathBuf,
    home_id: Id,
    stores: [Option<Id>; 2],
    // Only an empty pre-exec receipt can be discharged by its own turn.
    attempt: Option<String>,
}
impl Claim {
    fn owner_key(&self) -> String {
        w::digest(&json!([self.installation, self.home_id]))
    }
    // Receipts are append-only. Only a missing store may be filled, never
    // replace an already witnessed identity or combine unrelated owners.
    fn merge(&mut self, new: Self) -> Result<()> {
        ensure!(
            self.installation == new.installation
                && self.home_id == new.home_id
                && self.state == new.state
                && self.state_id == new.state_id,
            "unknown"
        );
        for (slot, value) in self.stores.iter_mut().zip(new.stores) {
            if let Some(id) = value {
                ensure!(slot.is_none_or(|old| old == id), "unknown");
                if slot.is_none() {
                    *slot = Some(id);
                    self.home.clone_from(&new.home);
                }
            }
        }
        Ok(())
    }
    fn key(&self) -> String {
        w::digest(&json!([
            self.installation,
            self.home_id,
            self.stores,
            self.attempt
        ]))
    }
    fn validate(&self, root: &Path) -> Result<()> {
        ensure!(identity::id(root)? == self.home_id, "unknown");
        let current = stores(root)?;
        for (prior, now) in self.stores.iter().zip(current) {
            ensure!(prior.is_none() || *prior == now, "unknown");
        }
        Ok(())
    }
}
fn stores(root: &Path) -> Result<[Option<Id>; 2]> {
    #[cfg(target_os = "linux")]
    check_home(root, unsafe { libc::geteuid() })?;
    let mut ids = [None; 2];
    for (slot, name) in ids.iter_mut().zip(["projects", "sessions"]) {
        let path = root.join(name);
        if !identity::absent(&path)? {
            let file = identity::beneath(root, &path)?;
            #[cfg(target_os = "linux")]
            check_owner(&file, unsafe { libc::geteuid() })?;
            #[cfg(not(target_os = "linux"))]
            ensure!(file.metadata()?.is_dir(), "unsafe");
            #[cfg(unix)]
            {
                *slot = Some(identity::file_id(&file)?);
            }
            #[cfg(not(unix))]
            {
                let _ = slot;
                bail!("unsupported");
            }
        }
    }
    Ok(ids)
}
fn check_registry(dir: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let m = identity::open(dir)?.metadata()?;
        ensure!(
            m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o7777 == 0o700,
            "unsafe"
        );
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        bail!("unsupported")
    }
}
#[cfg(all(test, target_os = "linux"))]
pub(super) fn share(state: &Path, root: &Path) -> Result<Vec<PathBuf>> {
    publish_claim(state, root, None, &registries(state)?)
}
impl Job {
    pub fn share(&self, root: &Path, id: Id) -> Result<()> {
        publish_claim(
            &self.state,
            root,
            Some((&self.key, id)),
            &registries(&self.state)?,
        )?;
        Ok(())
    }
}
pub(super) fn publish_claim(
    state: &Path,
    root: &Path,
    turn: Option<(&str, Id)>,
    dirs: &[PathBuf; 2],
) -> Result<Vec<PathBuf>> {
    let book = load(state)?;
    ensure!(protected(state)? && !book.trees.is_empty(), "unsafe");
    let home = root.canonicalize()?;
    let home_id = identity::id(&home)?;
    let stores = stores(&home)?;
    ensure!(turn.is_none_or(|(_, id)| id == home_id), "unknown");
    let claim = Claim {
        state: state.into(),
        state_id: identity::id(state)?,
        installation: book.installation_id,
        home_id,
        stores,
        attempt: turn
            .filter(|_| stores == [None, None])
            .map(|(key, _)| key.to_owned()),
        home,
    };
    let record = serde_json::to_vec(&claim)?;
    if let Some(previous) = claims(dirs)?
        && let Some(prior) = previous.get(&claim.owner_key())
    {
        ensure!(
            prior.state == claim.state && prior.state_id == claim.state_id,
            "unknown"
        );
        prior.validate(&claim.home)?;
    }
    let mut paths = Vec::new();
    for dir in dirs {
        ensure!(!dir.starts_with(&claim.home), "unsafe");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::DirBuilderExt;
            check_parent(dir, true)?;
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        check_registry(&dir)?;
        let path = dir.join(claim.key());
        if identity::absent(&path)? {
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(&record)?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(&path) {
                Ok(_) => {}
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let old: Claim = serde_json::from_slice(&identity::read(&path)?)?;
        ensure!(
            old.key() == claim.key()
                && old.installation == claim.installation
                && old.state == state
                && old.state_id == claim.state_id,
            "unsafe"
        );
        old.validate(&claim.home)?;
        identity::open(&dir)?.sync_all()?;
        identity::open(dir.parent().context("unsafe")?)?.sync_all()?;
        paths.push(path);
    }
    Ok(paths)
}

fn claims(dirs: &[PathBuf; 2]) -> Result<Option<BTreeMap<String, Claim>>> {
    let mut claims = BTreeMap::<String, Claim>::new();
    let mut witnessed = false;
    let mut settled = false;
    for dir in dirs {
        #[cfg(target_os = "linux")]
        check_parent(dir, false)?;
        if identity::absent(&dir)? {
            continue;
        }
        check_registry(&dir)?;
        witnessed = true;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let key = entry.file_name();
            let key = key.to_str().context("unsafe")?;
            if key.starts_with(".tmp") {
                continue;
            }
            let claim: Claim = serde_json::from_slice(&identity::read(&entry.path())?)?;
            ensure!(uuid4(&claim.installation) && key == claim.key(), "unknown");
            if let Some(attempt) = &claim.attempt {
                ensure!(
                    claim.stores == [None, None] && identity::id(&claim.state)? == claim.state_id,
                    "unknown"
                );
                let book = load(&claim.state)?;
                let entry = book.entries.get(attempt).context("unknown")?;
                ensure!(
                    book.installation_id == claim.installation && entry.action == "turn",
                    "unknown"
                );
                if entry.never_spawned
                    && entry.phase == "finished"
                    && entry
                        .result
                        .as_ref()
                        .is_some_and(|r| r.finished == Some(true))
                {
                    settled = true;
                    continue;
                }
            }
            let owner = claim.owner_key();
            if let Some(old) = claims.get_mut(&owner) {
                old.merge(claim)?;
            } else {
                claims.insert(owner, claim);
            }
        }
    }
    ensure!(!witnessed || settled || !claims.is_empty(), "unknown");
    Ok((!claims.is_empty()).then_some(claims))
}
pub(super) fn shared(state: &Path, root: &Path) -> Result<Vec<PathBuf>> {
    shared_from(root, &registries(state)?)
}
pub(super) fn shared_from(root: &Path, dirs: &[PathBuf; 2]) -> Result<Vec<PathBuf>> {
    let root = root.canonicalize()?;
    let current = stores(&root)?;
    let Some(claims) = claims(dirs)? else {
        return Ok(Vec::new());
    };
    let rid = identity::id(&root)?;
    let mut states = Vec::new();
    for claim in claims.into_values() {
        ensure!(
            identity::id(&claim.state)? == claim.state_id
                && protected(&claim.state)?
                && load(&claim.state)?.installation_id == claim.installation,
            "unknown"
        );
        if claim.home_id != rid {
            // A miss is safe only if the registered home and its session
            // directories are still accounted for elsewhere.
            claim.validate(&claim.home)?;
            ensure!(
                claim.stores.iter().any(Option::is_some) && stores(&claim.home)? == claim.stores,
                "unknown"
            );
            ensure!(
                !current
                    .iter()
                    .flatten()
                    .any(|id| claim.stores.contains(&Some(*id))),
                "unknown"
            );
            continue;
        }
        claim.validate(&root)?;
        states.push(claim.state);
    }
    Ok(states)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ledger {
    pub installation_id: String,
    pub trees: BTreeMap<String, Record>,
    pub repos: BTreeMap<String, String>,
    pub native: BTreeMap<String, String>,
    #[serde(default)]
    pub sources: BTreeMap<String, Repo>,
    #[serde(default)]
    pub parents: BTreeMap<PathBuf, Id>,
    #[serde(default)]
    pub creating: BTreeMap<PathBuf, (Id, String, Option<Id>)>,
    entries: BTreeMap<String, Entry>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    owner: Owner,
    action: String,
    generation: i64,
    fingerprint: String,
    phase: String,
    sealed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    never_spawned: bool,
    result: Option<Evidence>,
}
impl Entry {
    fn set_index_outcome(&mut self, outcome: w::IndexOutcome) {
        self.phase = match outcome {
            w::IndexOutcome::Applied => "index_applied",
            w::IndexOutcome::NotApplied => "index_not_applied",
        }
        .into();
        // Older Runners can read an ended entry without new Evidence fields.
        self.result = Some(Evidence::default());
    }

    fn index_outcome(&self) -> Option<w::IndexOutcome> {
        match (self.action.as_str(), self.phase.as_str()) {
            ("index_update", "index_applied") => Some(w::IndexOutcome::Applied),
            ("index_update", "index_not_applied") => Some(w::IndexOutcome::NotApplied),
            _ => None,
        }
    }

    fn inspect_result(&self, response: &mut Response, result: &Evidence) {
        response.outcome = Some("ended".into());
        if let Some(outcome) = self.index_outcome() {
            response.index_outcome = Some(outcome);
        } else {
            response.result = Some(result.clone());
        }
    }
}

fn key(action: &str, id: &str) -> String {
    format!("{}:{id}", if action == "turn" { "turn" } else { "git" })
}
fn publish(state: &Path, book: &Ledger, first: bool) -> Result<()> {
    let value = json!(book);
    let mut file = tempfile::NamedTempFile::new_in(state)?;
    file.write_all(&serde_json::to_vec(&(w::digest(&value), value))?)?;
    file.as_file().sync_all()?;
    if first {
        file.persist_noclobber(state.join(FILE))?;
    } else {
        file.persist(state.join(FILE))?;
    }
    identity::open(state)?.sync_all()?;
    Ok(())
}
pub(super) fn initialize(state: &Path) -> Result<String> {
    let _lock = identity::journal_lock(state)?;
    if identity::absent(&state.join(FILE))? {
        ensure!(
            identity::absent(&state.join("worktrees"))?
                && identity::absent(&state.join("worktree-recycle"))?
                && identity::absent(&state.join(HISTORY))?
                && no_reservations(state)?,
            "unknown"
        );
        let book = Ledger {
            installation_id: uuid::Uuid::new_v4().to_string(),
            trees: Default::default(),
            native: Default::default(),
            repos: Default::default(),
            sources: Default::default(),
            parents: Default::default(),
            creating: Default::default(),
            entries: Default::default(),
        };
        publish(state, &book, true)?;
        #[cfg(all(test, target_os = "linux"))]
        ensure!(
            !STOP_AFTER_PUBLICATION.replace(false),
            "injected interruption"
        );
    }
    if identity::absent(&state.join(HISTORY))? {
        let b = read_book(state)?;
        ensure!(
            !b.has_history()
                && b.repos.is_empty()
                && b.sources.is_empty()
                && identity::absent(&state.join("worktrees"))?
                && identity::absent(&state.join("worktree-recycle"))?
                && no_reservations(state)?,
            "unknown"
        );
        publish_history(state, true)?;
    }
    Ok(load(state)?.installation_id)
}
fn read_book(state: &Path) -> Result<Ledger> {
    identity::beneath(state, &state.join(FILE))?;
    let (checksum, value): (String, serde_json::Value) =
        serde_json::from_slice(&identity::read(&state.join(FILE))?)?;
    ensure!(checksum == w::digest(&value), "unknown");
    let book: Ledger = serde_json::from_value(value)?;
    ensure!(uuid4(&book.installation_id), "unknown");
    Ok(book)
}
pub(super) fn load(state: &Path) -> Result<Ledger> {
    let book = read_book(state)?;
    identity::beneath(state, &state.join(HISTORY))?;
    let proof = identity::read(&state.join(HISTORY))?;
    ensure!(
        proof == b"protected" || (proof == pristine(state)?.as_bytes() && !book.has_history()),
        "unknown"
    );
    for (key, r) in &book.trees {
        ensure!(
            *key == r.owner.key()
                && r.owner.installation_id == book.installation_id
                && r.state()? == state,
            "unknown"
        );
    }
    Ok(book)
}
pub(super) fn update<T>(state: &Path, apply: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
    let _lock = identity::journal_lock(state)?;
    let mut book = load(state)?;
    let result = apply(&mut book)?;
    if book.has_history() {
        let path = state.join(HISTORY);
        if !identity::absent(&path)? {
            let proof = identity::read(&path)?;
            if proof != b"protected" {
                ensure!(proof == pristine(state)?.as_bytes(), "unknown");
                publish_history(state, false)?;
            }
        }
    }
    publish(state, &book, false)?;
    Ok(result)
}
impl Ledger {
    fn has_history(&self) -> bool {
        !self.entries.is_empty()
            || !self.trees.is_empty()
            || !self.native.is_empty()
            || !self.parents.is_empty()
            || !self.creating.is_empty()
    }
    pub fn previous_heads(&self, owner: &Owner) -> Vec<String> {
        self.entries
            .values()
            .filter(|e| e.owner == *owner)
            .filter_map(|e| e.result.as_ref())
            .flat_map(|r| r.commit_oid.iter().chain(&r.head_oid))
            .cloned()
            .collect()
    }
    pub fn never_created(&self, owner: &Owner) -> bool {
        for e in self
            .entries
            .values()
            .filter(|e| e.owner == *owner && e.action == "create")
        {
            if !e.sealed
                && !(matches!(e.phase.as_str(), "reserved" | "reserve")
                    && e.result.as_ref().is_some_and(|r| r.error_code.is_some()))
            {
                return false;
            }
        }
        true
    }
    pub fn attached(&self, e: &w::Execution) -> Result<()> {
        let entry = self
            .entries
            .get(&key("turn", &e.operation_id))
            .context("missing")?;
        let owner = &entry.owner;
        ensure!(
            !entry.sealed
                && entry.generation == e.generation
                && entry.fingerprint == e.fingerprint
                && owner.host_id == e.host_id
                && owner.workspace_id == e.workspace_id
                && owner.installation_id == e.installation_id
                && owner.agent_id == e.agent_id
                && owner.conversation_id == e.conversation_id
                && owner.chat_agent_id == e.chat_agent_id
                && owner.tree == e.tree
                && matches!(entry.phase.as_str(), "started" | "finished"),
            "mismatch"
        );
        let record = self.record(owner)?;
        record.verify()?;
        record.verify_environment()
    }
    pub fn idle(&self, owner: &Owner) -> Result<()> {
        ensure!(self.installation_id == owner.installation_id, "mismatch");
        ensure!(
            self.entries
                .values()
                .all(|e| e.owner.key() != owner.key() || e.owner == *owner),
            "mismatch"
        );
        ensure!(
            !self
                .entries
                .values()
                .any(|e| e.owner.key() == owner.key() && !e.sealed && e.result.is_none()),
            "busy"
        );
        Ok(())
    }
    pub fn record(&self, owner: &Owner) -> Result<Record> {
        let r = self.trees.get(&owner.key()).context("missing")?;
        ensure!(r.owner == *owner && !r.removed, "mismatch");
        Ok(r.clone())
    }
}
pub(super) struct Job {
    pub state: PathBuf,
    owner: Owner,
    key: String,
    generation: i64,
    _root: Arc<DirectoryLock>,
    #[cfg(test)]
    countdown: std::sync::atomic::AtomicUsize,
}
impl Job {
    #[cfg(test)]
    pub fn stop_after(&mut self, count: usize) {
        *self.countdown.get_mut() = count;
    }
    pub fn uncertain(&self, code: &str) -> Result<bool> {
        let b = load(&self.state)?;
        let e = b.entries.get(&self.key).context("unknown")?;
        if e.action == "create" && e.phase == "register" && code == "failed" {
            let r = b.record(&self.owner)?;
            if r.branch_created && r.root.is_none() && r.admin.is_none() {
                let _resources = recycle::resources(&r)?;
                remove::verify(&r, true, Some(&r.repo.oid))?;
                return Ok(false);
            }
        }
        if e.action == "create"
            && e.phase == "checkout"
            && matches!(code, "login_required" | "unsupported")
        {
            let r = b.record(&self.owner)?;
            // The checkout intent has no directory id. Only the receipt written
            // after verifying the files can establish a completed Git operation.
            if r.directory.is_some()
                && r.branch_created
                && r.binding.is_none()
                && r.verify()? == r.repo.oid
            {
                return Ok(false);
            }
        }
        Ok(matches!(
            e.phase.as_str(),
            "ref"
                | "register"
                | "checkout"
                | "branch"
                | "lock"
                | "rename"
                | "relink"
                | "unlock"
                | "finish"
                | index::PHASE
        ))
    }
    pub fn exclusive(&self) -> Result<()> {
        let b = load(&self.state)?;
        let e = b.entries.get(&self.key).context("unknown")?;
        ensure!(
            e.owner == self.owner
                && e.generation == self.generation
                && !e.sealed
                && e.result.is_none()
                && b.installation_id == self.owner.installation_id,
            "unknown"
        );
        ensure!(
            b.entries.iter().all(|(k, v)| k == &self.key
                || v.owner.key() != self.owner.key()
                || v.sealed
                || v.result.is_some()),
            "busy"
        );
        Ok(())
    }
    pub fn id(&self) -> &str {
        self.key.split_once(':').unwrap().1
    }
    pub fn begin(
        state: &Path,
        owner: &Owner,
        action: &str,
        id: &str,
        generation: i64,
        fingerprint: &str,
    ) -> Result<Self> {
        owner.validate()?;
        ensure!(
            positive(id) && generation > 0 && hex(fingerprint, 64),
            "mismatch"
        );
        let key = key(action, id);
        let root = identity::lock(state, &owner.key())?;
        update(state, |b| {
            b.idle(owner)?;
            ensure!(!b.entries.contains_key(&key), "unknown");
            ensure!(
                !b.trees.get(&owner.key()).is_some_and(|r| r.removed)
                    && !b.entries.values().any(|e| e.owner == *owner
                        && e.action == "remove"
                        && e.result.as_ref().is_some_and(|r| r.branch_kept.is_some())),
                "protected"
            );
            b.entries.insert(
                key.clone(),
                Entry {
                    owner: owner.clone(),
                    action: action.into(),
                    generation,
                    fingerprint: fingerprint.into(),
                    phase: "reserved".into(),
                    sealed: false,
                    never_spawned: false,
                    result: None,
                },
            );
            Ok(())
        })?;
        Ok(Self {
            state: state.into(),
            owner: owner.clone(),
            generation,
            key,
            _root: Arc::new(root),
            #[cfg(test)]
            countdown: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    pub fn phase(&self, phase: &str, record: &Record) -> Result<()> {
        ensure!(self.owner == record.owner, "mismatch");
        update(&self.state, |b| {
            let entry = b.entries.get_mut(&self.key).context("unknown")?;
            ensure!(
                entry.generation == self.generation
                    && !entry.sealed
                    && entry.result.is_none()
                    && entry.owner == self.owner,
                "unknown"
            );
            entry.phase = phase.into();
            b.trees.insert(self.owner.key(), record.clone());
            Ok(())
        })?;
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering::Relaxed;
            if self.countdown.load(Relaxed) > 0 && self.countdown.fetch_sub(1, Relaxed) == 1 {
                bail!("injected interruption")
            }
        }
        Ok(())
    }
    pub fn end(&self, result: Evidence) -> Result<()> {
        self.complete(result, false)
    }
    pub fn end_index(&self, outcome: w::IndexOutcome) -> Result<()> {
        update(&self.state, |b| {
            let entry = b.entries.get_mut(&self.key).context("unknown")?;
            ensure!(
                entry.action == "index_update"
                    && entry.phase == index::PHASE
                    && entry.generation == self.generation
                    && !entry.sealed
                    && entry.result.is_none()
                    && entry.owner == self.owner,
                "unknown"
            );
            entry.set_index_outcome(outcome);
            Ok(())
        })
    }
    pub fn not_spawned(&self) -> Result<()> {
        self.complete(
            Evidence {
                finished: Some(true),
                ..Default::default()
            },
            true,
        )
    }
    fn complete(&self, result: Evidence, never_spawned: bool) -> Result<()> {
        update(&self.state, |b| {
            let entry = b.entries.get_mut(&self.key).context("unknown")?;
            ensure!(
                entry.generation == self.generation
                    && !entry.sealed
                    && entry.result.is_none()
                    && entry.owner == self.owner,
                "unknown"
            );
            if entry.action == "remove" {
                entry.phase = "remove".into();
            }
            if entry.action == "turn" {
                entry.never_spawned = never_spawned;
                entry.phase = "finished".into();
            }
            entry.result = Some(result);
            Ok(())
        })
    }
    pub fn native(&self, id: &str) -> Result<()> {
        ensure!(!id.is_empty(), "mismatch");
        update(&self.state, |b| {
            let previous = b.native.insert(id.into(), self.owner.key());
            ensure!(previous.is_none_or(|k| k == self.owner.key()), "mismatch");
            Ok(())
        })
    }
}
pub(super) fn replay(
    state: &Path,
    owner: &Owner,
    action: &str,
    id: &str,
    generation: i64,
    fingerprint: &str,
) -> Result<Option<(Evidence, Option<w::IndexOutcome>)>> {
    let b = load(state)?;
    let Some(entry) = b.entries.get(&key(action, id)) else {
        return Ok(None);
    };
    ensure!(
        !entry.sealed
            && entry.owner == *owner
            && entry.action == action
            && entry.generation == generation
            && entry.fingerprint == fingerprint,
        "mismatch"
    );
    let result = entry.result.clone().context("unknown")?;
    let index_outcome = entry.index_outcome();
    ensure!(
        entry.action != "index_update" || index_outcome.is_some() || result.error_code.is_some(),
        "unknown"
    );
    Ok(Some((result, index_outcome)))
}
pub(super) fn inspect(
    state: &Path,
    owner: &Owner,
    action: &str,
    id: &str,
    generation: i64,
    seal: bool,
) -> Result<Response> {
    ensure!(
        matches!(
            action,
            "create" | "commit" | "remove" | "turn" | "recycle" | "restore" | "index_update"
        ) && positive(id)
            && generation > 0,
        "mismatch"
    );
    owner.validate()?;
    let key = key(action, id);
    let root = identity::lock(state, &owner.key()).map(Arc::new);
    let mut response = Response {
        original: Some(action.into()),
        phase: Some("unknown".into()),
        outcome: Some("unknown".into()),
        ..Default::default()
    };
    if !seal || root.is_err() {
        let book = load(state)?;
        ensure!(book.installation_id == owner.installation_id, "mismatch");
        if let Some(e) = book.entries.get(&key) {
            ensure!(
                e.owner == *owner && e.action == action && generation >= e.generation,
                "mismatch"
            );
            response.phase = Some(e.phase.clone());
            if let Some(result) = &e.result
                && root.is_ok()
            {
                e.inspect_result(&mut response, result);
            } else if e.phase == "started" && root.as_ref().is_err_and(|e| e.to_string() == "busy")
            {
                response.outcome = Some("running".into());
            } else if action == "turn" {
                response.phase = Some("unknown".into());
            }
        }
        return Ok(response);
    }
    let mut _resources = None;
    if let Ok(guard) = &root {
        let book = load(state)?;
        ensure!(book.installation_id == owner.installation_id, "mismatch");
        if let Some(e) = book.entries.get(&key) {
            ensure!(
                e.owner == *owner && e.action == action && generation >= e.generation,
                "mismatch"
            );
            if !e.sealed
                && e.result.is_none()
                && e.phase == "reserved"
                && let Some(r) = book.trees.get(&owner.key())
                && git::reserve_writer(r).is_err()
            {
                return Ok(response);
            }
            if !e.sealed && e.result.is_none() && e.phase != "reserved" {
                let Some(mut record) = book.trees.get(&owner.key()).cloned() else {
                    return Ok(response);
                };
                ensure!(record.owner == *owner, "mismatch");
                if e.phase == "started" || git::reserve_writer(&record).is_err() {
                    return Ok(response);
                }
                if matches!(action, "recycle" | "restore" | "remove" | "commit") {
                    let Ok(locks) = recycle::resources(&record) else {
                        return Ok(response);
                    };
                    _resources = Some(locks);
                }
                if action == "index_update"
                    && e.phase == index::PHASE
                    && let Ok(outcome) = index::recover(&record, id)
                {
                    update(state, |b| {
                        let entry = b.entries.get_mut(&key).context("unknown")?;
                        ensure!(
                            !entry.sealed
                                && entry.result.is_none()
                                && entry.phase == index::PHASE
                                && entry.action == action
                                && entry.owner == *owner
                                && generation >= entry.generation,
                            "unknown"
                        );
                        entry.generation = generation;
                        entry.set_index_outcome(outcome);
                        Ok(())
                    })?;
                }
                if matches!(action, "recycle" | "restore") {
                    update(state, |b| {
                        b.entries.get_mut(&key).context("unknown")?.generation = generation;
                        Ok(())
                    })?;
                    let j = Job {
                        state: state.into(),
                        owner: owner.clone(),
                        key: key.clone(),
                        generation,
                        _root: Arc::clone(guard),
                        #[cfg(test)]
                        countdown: std::sync::atomic::AtomicUsize::new(0),
                    };
                    if let Ok(result) =
                        recycle::recover(&j, &mut record, &e.phase, action == "restore")
                    {
                        j.end(result)?;
                    }
                }
            }
        }
    }
    update(state, |b| {
        ensure!(owner.installation_id == b.installation_id, "mismatch");
        if !b.entries.contains_key(&key) && seal && root.is_ok() {
            b.entries.insert(
                key.clone(),
                Entry {
                    owner: owner.clone(),
                    action: action.into(),
                    generation,
                    fingerprint: String::new(),
                    phase: "reserved".into(),
                    result: None,
                    sealed: true,
                    never_spawned: false,
                },
            );
        }
        let Some(e) = b.entries.get(&key) else {
            return Ok(());
        };
        ensure!(
            e.owner == *owner && e.action == action && generation >= e.generation,
            "mismatch"
        );
        let empty_removal = if seal
            && root.is_ok()
            && action == "remove"
            && e.phase == "remove"
            && e.result.is_none()
            && !e.sealed
            && let Some(r) = b.trees.get(&owner.key())
            && r.owner == *owner
            && r.removed
            && !r.branch_created
        {
            remove::verify_uncreated(r, b).ok()
        } else {
            None
        };
        let e = b.entries.get_mut(&key).context("unknown")?;
        if seal && root.is_ok() {
            e.generation = generation;
            if e.phase == "reserved" && e.result.is_none() {
                e.sealed = true;
            }
            if e.result.is_none()
                && !e.sealed
                && let Some(r) = b.trees.get_mut(&owner.key())
            {
                e.result = match e.phase.as_str() {
                    "ref" => commit::recover(r, id).ok(),
                    "checkout" => create::recover(r).ok(),
                    "remove" if r.removed && !r.branch_created => empty_removal,
                    "remove" if r.removed => remove::verify(r, true, None).ok(),
                    _ => None,
                };
                if let Some(oid) = e
                    .result
                    .as_ref()
                    .and_then(|result| result.commit_oid.as_ref())
                {
                    r.head = oid.clone();
                }
            }
        }
        response.phase = Some(e.phase.clone());
        if e.sealed && seal {
            response.outcome = Some("not_started".into());
        } else if let Some(result) = &e.result {
            e.inspect_result(&mut response, result);
        } else if e.phase == "started" && root.as_ref().is_err_and(|err| err.to_string() == "busy")
        {
            response.outcome = Some("running".into());
        } else if action == "turn" {
            response.phase = Some("unknown".into());
        }
        Ok(())
    })?;
    Ok(response)
}
