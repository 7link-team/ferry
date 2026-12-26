use super::*;
use std::{collections::BTreeMap, fs::File, io::Write};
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
        if fs::symlink_metadata(state.join("worktree-locks")).is_ok_and(|m| m.is_dir()) {
            return Ok(false);
        }
    }
    let book = read_book(state)?;
    Ok(!book.trees.is_empty() || !book.entries.is_empty() || !book.native.is_empty())
}

// The two witnesses must be discoverable across installations, regardless of
// the configured home, its parent or the Runner's state directory. Only a
// protected writer creates these directories. Never write inside a CLI home.
pub(super) fn registries(_state: &Path) -> std::io::Result<[PathBuf; 2]> {
    #[cfg(test)]
    let base = test_machine(_state).ok_or(std::io::ErrorKind::PermissionDenied)?;
    #[cfg(not(test))]
    let base = PathBuf::from("/var/lib");
    Ok(["owners", "history"]
        .map(|kind| base.join(format!("{}-worktree-{kind}", env!("CARGO_PKG_NAME")))))
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Claim {
    state: PathBuf,
    state_id: Id,
    installation: String,
    // A hint for ruling out unrelated homes. Never an ownership key.
    home: PathBuf,
    home_id: Id,
    stores: [Option<Id>; 2],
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
        w::digest(&json!([self.installation, self.home_id, self.stores]))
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
    let mut ids = [None; 2];
    for (slot, name) in ids.iter_mut().zip(["projects", "sessions"]) {
        let path = root.join(name);
        if !identity::absent(&path)? {
            let file = identity::beneath(root, &path)?;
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
pub(super) fn share(state: &Path, root: &Path) -> Result<Vec<PathBuf>> {
    let book = load(state)?;
    ensure!(protected(state)? && !book.trees.is_empty(), "unsafe");
    let home = root.canonicalize()?;
    let claim = Claim {
        state: state.into(),
        state_id: identity::id(state)?,
        installation: book.installation_id,
        home_id: identity::id(&home)?,
        stores: stores(&home)?,
        home,
    };
    let record = serde_json::to_vec(&claim)?;
    if let Some(previous) = claims(state)?
        && let Some(prior) = previous.get(&claim.owner_key())
    {
        ensure!(
            prior.state == claim.state && prior.state_id == claim.state_id,
            "unknown"
        );
        prior.validate(&claim.home)?;
    }
    let mut paths = Vec::new();
    for dir in registries(state)? {
        ensure!(!dir.starts_with(&claim.home), "unsafe");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::DirBuilderExt;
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
    ensure!(paths.len() == 2, "unsupported");
    Ok(paths)
}
pub(super) fn registry(state: &Path, path: &Path) -> Result<bool> {
    Ok(registries(state)?.iter().any(|p| p == path) && !identity::absent(path)?)
}

fn claims(state: &Path) -> Result<Option<BTreeMap<String, Claim>>> {
    let mut claims = BTreeMap::<String, Claim>::new();
    let mut witnessed = false;
    for dir in registries(state)? {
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
            let owner = claim.owner_key();
            if let Some(old) = claims.get_mut(&owner) {
                old.merge(claim)?;
            } else {
                claims.insert(owner, claim);
            }
        }
    }
    Ok(witnessed.then_some(claims))
}
pub(super) fn shared(state: &Path, root: &Path) -> Result<Vec<PathBuf>> {
    let Some(claims) = claims(state)? else {
        return Ok(Vec::new());
    };
    ensure!(!claims.is_empty(), "unknown");
    let root = root.canonicalize()?;
    let rid = identity::id(&root)?;
    let current = stores(&root)?;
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
    result: Option<Evidence>,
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
            b.entries.is_empty()
                && b.trees.is_empty()
                && b.parents.is_empty()
                && b.creating.is_empty()
                && b.native.is_empty()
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
        proof == b"protected"
            || (proof == pristine(state)?.as_bytes()
                && book.entries.is_empty()
                && book.trees.is_empty()
                && book.native.is_empty()),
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
    if !book.entries.is_empty() || !book.trees.is_empty() || !book.native.is_empty() {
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
    _root: File,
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
            _root: root,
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
) -> Result<Option<Evidence>> {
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
    Ok(Some(entry.result.clone().context("unknown")?))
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
            "create" | "commit" | "remove" | "turn" | "recycle" | "restore"
        ) && positive(id)
            && generation > 0,
        "mismatch"
    );
    owner.validate()?;
    let key = key(action, id);
    let root = identity::lock(state, &owner.key());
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
                response.result = Some(result.clone());
                response.outcome = Some("ended".into());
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
                && git::writer(r).is_err()
            {
                return Ok(response);
            }
            if !e.sealed && e.result.is_none() && e.phase != "reserved" {
                let Some(mut record) = book.trees.get(&owner.key()).cloned() else {
                    return Ok(response);
                };
                ensure!(record.owner == *owner, "mismatch");
                if e.phase == "started" || git::writer(&record).is_err() {
                    return Ok(response);
                }
                if matches!(action, "recycle" | "restore" | "remove" | "commit") {
                    let Ok(locks) = recycle::resources(&record) else {
                        return Ok(response);
                    };
                    _resources = Some(locks);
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
                        _root: guard.try_clone()?,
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
            response.outcome = Some("ended".into());
            response.result = Some(result.clone());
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
