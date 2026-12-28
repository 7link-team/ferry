//! Persistent reservations live outside all worktrees. No operation infers
//! ownership from a matching path, branch name or process disappearance.
use super::DirectoryLock;
use anyhow::{Context, Result, bail, ensure};
use ferry_protocol::{
    agent::{Binding, Runtime},
    worktree::{self as w, Evidence, Response, Tree},
};
use identity::Id;
use journal::Job;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

mod commit;
mod create;
mod diff;
mod git;
mod identity;
mod index;
mod journal;
mod recycle;
mod remove;
mod session;
pub(crate) use session::serve;
#[cfg(all(test, target_os = "linux"))]
mod tests;

// Before enabling, pass Linux release tests including restored evidence,
// failed launches and late stores, and verify user/system proof permissions
// and refusal of foreign-owned CLI homes on enabled installations.
// Released builds leave the feature out; acceptance runs build with it.
const RELEASED: bool = cfg!(feature = "worktrees");

// Scope by the test's unique temporary machine, not by the current thread:
// requests can cross OS threads and Tokio blocking workers.
#[cfg(test)]
static TEST_MACHINES: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());
#[cfg(test)]
pub(super) struct TestRelease(PathBuf);
#[cfg(test)]
impl TestRelease {
    pub(super) fn new(root: &Path) -> Self {
        assert!(root.is_absolute());
        let inserted = TEST_MACHINES.lock().unwrap().insert(root.to_owned());
        assert!(inserted);
        Self(root.to_owned())
    }
}
#[cfg(test)]
impl Drop for TestRelease {
    fn drop(&mut self) {
        TEST_MACHINES.lock().unwrap().remove(&self.0);
    }
}
#[cfg(test)]
fn test_machine(state: &Path) -> Option<PathBuf> {
    let roots = TEST_MACHINES.lock().unwrap();
    state
        .ancestors()
        .find(|p| roots.contains(*p))
        .map(Path::to_owned)
}
pub(super) fn released(state: &Path) -> bool {
    #[cfg(test)]
    {
        RELEASED || test_machine(state).is_some()
    }
    #[cfg(not(test))]
    {
        let _ = state;
        RELEASED
    }
}

fn positive(id: &str) -> bool {
    id.parse::<i64>()
        .is_ok_and(|v| v > 0 && v.to_string() == id)
}
fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
fn uuid4(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|u| {
        u.get_version_num() == 4
            && u.get_variant() == uuid::Variant::RFC4122
            && u.to_string() == value
    })
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Owner {
    installation_id: String,
    host_id: String,
    workspace_id: String,
    conversation_id: String,
    chat_agent_id: String,
    agent_id: String,
    runtime: Runtime,
    tree: Tree,
}
impl Owner {
    fn key(&self) -> String {
        format!("tree/{}/{}", self.workspace_id, self.tree.worktree_id)
    }
    fn validate(&self) -> Result<()> {
        let t = &self.tree;
        ensure!(
            uuid4(&self.installation_id)
                && [
                    &self.host_id,
                    &self.workspace_id,
                    &self.conversation_id,
                    &self.agent_id,
                    &t.worktree_id
                ]
                .into_iter()
                .all(|s| positive(s))
                && hex(&t.repo_identity, 64),
            "mismatch"
        );
        let suffix = if self.chat_agent_id == "0" {
            String::new()
        } else {
            ensure!(positive(&self.chat_agent_id), "mismatch");
            format!("-a{}", self.chat_agent_id)
        };
        ensure!(
            t.branch
                == format!(
                    "worktree/c{}{suffix}-w{}",
                    self.conversation_id, t.worktree_id
                ),
            "mismatch"
        );
        if !t.relative_dir.is_empty() {
            identity::valid_name(&t.relative_dir)?;
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Repo {
    root: PathBuf,
    source: PathBuf,
    common: PathBuf,
    root_id: Id,
    source_id: Id,
    common_id: Id,
    identity: String,
    oid: String,
}
impl Repo {
    fn verify(&self) -> Result<()> {
        identity::beneath(&self.root, &self.source)?;
        ensure!(
            identity::id(&self.root)? == self.root_id
                && identity::id(&self.source)? == self.source_id
                && identity::id(&self.common)? == self.common_id,
            "mismatch"
        );
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    owner: Owner,
    repo: Repo,
    target: PathBuf,
    parent: Id,
    root: Option<Id>,
    directory: Option<Id>,
    admin: Option<(PathBuf, Id)>,
    binding: Option<Binding>,
    environment: Option<(Id, PathBuf, Id)>,
    head: String,
    branch_created: bool,
    removed: bool,
    pending: Option<(String, String)>,
    #[serde(default)]
    recycle: recycle::Location,
}
impl Record {
    fn new(state: &Path, owner: Owner, repo: Repo) -> Result<Self> {
        owner.validate()?;
        repo.verify()?;
        ensure!(
            owner.tree.repo_identity == repo.identity
                && repo.root.join(&owner.tree.relative_dir) == repo.source,
            "mismatch"
        );
        let base = state.join("worktrees");
        identity::mkdir(&base)?;
        identity::beneath(state, &base)?;
        let parent = base.join(&owner.workspace_id);
        let id = identity::mkdir(&parent)?;
        identity::beneath(state, &parent)?;
        let target = parent.join(&owner.tree.worktree_id);
        ensure!(
            !target.starts_with(&repo.root) && !repo.root.starts_with(&target),
            "unsafe"
        );
        Ok(Self {
            target,
            owner,
            head: repo.oid.clone(),
            repo,
            parent: id,
            root: None,
            directory: None,
            admin: None,
            binding: None,
            environment: None,
            branch_created: false,
            removed: false,
            pending: None,
            recycle: Default::default(),
        })
    }
    fn state(&self) -> Result<&Path> {
        self.target.ancestors().nth(3).context("unsafe")
    }
    fn bin(&self) -> Result<PathBuf> {
        Ok(self
            .state()?
            .join("worktree-recycle")
            .join(&self.owner.workspace_id)
            .join(&self.owner.tree.worktree_id))
    }
    fn covers(&self, head: &str) -> Result<()> {
        ensure!(
            hex(head, self.repo.oid.len())
                && git::source(self, &["cat-file", "-t", head])? == "commit",
            "unsafe"
        );
        ensure!(
            git::source(
                self,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(symref)",
                    &self.reference()
                ]
            )? == format!("{} ", self.reference()),
            "mismatch"
        );
        let book = journal::load(self.state()?)?;
        ensure!(
            book.installation_id == self.owner.installation_id,
            "mismatch"
        );
        let mut heads = book.previous_heads(&self.owner);
        heads.extend([self.repo.oid.clone(), self.head.clone()]);
        heads.sort();
        heads.dedup();
        for old in &heads {
            ensure!(hex(old, head.len()), "unsafe");
            if head != old {
                git::source(self, &["merge-base", "--is-ancestor", old, head])
                    .context("diverged")?;
            }
        }
        Ok(())
    }
    fn cwd(&self) -> PathBuf {
        self.target.join(&self.owner.tree.relative_dir)
    }
    fn reference(&self) -> String {
        format!("refs/heads/{}", self.owner.tree.branch)
    }
    fn admin(&self) -> Result<&Path> {
        Ok(&self.admin.as_ref().context("missing")?.0)
    }
    fn registration(&self) -> Result<()> {
        ensure!(!self.recycle.in_bin, "protected");
        identity::beneath(self.state()?, &self.target)?;
        self.repo.verify()?;
        let (admin, id) = self.admin.as_ref().context("missing")?;
        ensure!(
            identity::id(self.target.parent().context("unsafe")?)? == self.parent
                && Some(identity::id(&self.target)?) == self.root
                && identity::id(admin)? == *id
                && admin.parent() == Some(self.repo.common.join("worktrees").as_path()),
            "mismatch"
        );
        identity::beneath(&self.repo.common, admin)?;
        recycle::pointers(self, &self.target)?;
        let pointer = |p: &Path| git::text(identity::read(p)?);
        ensure!(
            pointer(&self.target.join(".git"))? == format!("gitdir: {}", admin.display())
                && pointer(&admin.join("gitdir"))?
                    == self.target.join(".git").to_str().context("unsafe")?
                && pointer(&admin.join("commondir"))? == "../..",
            "mismatch"
        );
        git::check_head(self)
    }
    fn verify(&self) -> Result<String> {
        self.registration()?;
        identity::beneath(&self.target, &self.cwd())?;
        ensure!(
            Some(identity::id(&self.cwd())?) == self.directory && !self.removed,
            "mismatch"
        );
        let head = git::git(self, &["rev-parse", "--verify", "HEAD"])?;
        ensure!(hex(&head, self.repo.oid.len()), "mismatch");
        let branch = git::source(self, &["show-ref", "--verify", "--hash", &self.reference()])?;
        self.registration()?;
        ensure!(branch == head, w::STALE_PREVIEW);
        self.covers(&head)?;
        Ok(head)
    }
    fn repository_lock(&self, state: &Path) -> Result<DirectoryLock> {
        identity::lock(state, &self.repo.identity)
    }
}

pub(crate) fn installation(state: &Path) -> Result<(DirectoryLock, String)> {
    ensure!(supported(state), "unsupported");
    identity::id(state)?;
    let guard = identity::lock(state, "installation")?;
    Ok((guard, journal::initialize(state)?))
}
pub(crate) fn validate_attach(state: &Path, host: &str, execution: &w::Execution) -> Result<()> {
    ensure!(supported(state) && execution.host_id == host, "unsupported");
    journal::load(state)?.attached(execution)
}
pub(crate) fn supported(state: &Path) -> bool {
    released(state) && cfg!(target_os = "linux")
}

pub(super) struct Turn {
    job: Job,
    record: Record,
    shared: std::sync::OnceLock<(PathBuf, Id)>,
}
impl Turn {
    pub fn reserve(state: &Path, q: &ferry_protocol::agent::Request) -> Result<Option<Self>> {
        if !released(state) {
            ensure!(q.execution.is_none(), "unsupported");
            return Ok(None);
        }
        let Some(execution) = &q.execution else {
            ordinary(state, Path::new(&q.cwd), q.native_session_id.as_deref())?;
            if let Some(id) = &q.native_session_id
                && let Ok((_, root)) = super::native_sessions::locate(state, q.runtime)
                && let Some(g) = protection(state, Some(&root), None)?
            {
                ensure!(g.unclaimed(id), "unsafe");
            }
            return Ok(None);
        };
        ensure!(
            supported(state)
                && q.provider.is_none()
                && execution.fingerprint == w::agent_fingerprint(q),
            "unsupported"
        );
        let mut value = json!(execution);
        value["runtime"] = json!(q.runtime);
        let owner: Owner = serde_json::from_value(value)?;
        owner.validate()?;
        let book = journal::load(state)?;
        let record = book.record(&owner)?;
        ensure!(
            Path::new(&q.cwd) == record.cwd()
                && q.native_session_id
                    .as_ref()
                    .is_none_or(|id| book.native.get(id) == Some(&owner.key())),
            "mismatch"
        );
        record.check_binding(q.binding.as_ref().context("binding_changed")?)?;
        record.verify()?;
        record.verify_environment()?;

        let job = Job::begin(
            state,
            &owner,
            "turn",
            &execution.operation_id,
            execution.generation,
            &execution.fingerprint,
        )?;
        let mut record = journal::load(state)?.record(&owner)?;
        record.check_binding(q.binding.as_ref().context("binding_changed")?)?;
        record.head = record.verify()?;
        record.verify_environment()?;
        job.phase("reserved", &record)?;
        Ok(Some(Self {
            job,
            record,
            shared: Default::default(),
        }))
    }
    pub fn agent(&self) -> &str {
        &self.record.owner.agent_id
    }
    pub fn lock(&self, env: &super::provision::Environment) -> Result<super::DirectoryLock> {
        self.record.check_config(
            env,
            self.record.binding.as_ref().context("binding_changed")?,
        )?;
        if env.home.is_none()
            && matches!(self.record.owner.runtime, Runtime::Codex | Runtime::Claude)
        {
            let (_, root) =
                super::native_sessions::locate(&self.job.state, self.record.owner.runtime)?;
            self.register_shared(&root)?;
        }
        let id = self.record.directory.context("binding_changed")?;
        identity::lock(&self.job.state, &format!("cwd/{id:?}"))
    }
    fn register_shared(&self, root: &Path) -> Result<()> {
        // A login from the environment leaves no folder until the CLI has run once.
        if !root.exists() {
            fs::create_dir_all(root)?;
        }
        let root = root.canonicalize()?;
        let id = identity::id(&root)?;
        ensure!(self.shared.set((root, id)).is_ok(), "unsafe");
        Ok(())
    }
    fn publish_shared(&self) -> Result<()> {
        if let Some((root, id)) = self.shared.get() {
            ensure!(identity::id(root)? == *id, "unknown");
            self.job.share(root, *id)?;
        }
        Ok(())
    }
    pub fn start(&self) -> Result<()> {
        self.record.verify()?;
        self.record.verify_environment()?;
        self.publish_shared()?;
        self.job.phase("started", &self.record)
    }
    pub fn native(&self, id: &str) -> Result<()> {
        self.job.native(id)
    }
    pub fn not_spawned(&self) -> Result<()> {
        self.job.not_spawned()
    }
    pub fn finish(&self) -> Result<()> {
        self.job.end(Evidence {
            finished: Some(true),
            ..Default::default()
        })?;
        // A first CLI run may create the store. A failed proof refresh must
        // not discard a terminal receipt for an already reaped process.
        self.publish_shared()
    }
}

// Ordinary operations never initialize an installation. The same decision
// selects the old native reader and the ordinary Agent and file paths.
pub(crate) fn connection_installation(state: &Path) -> Option<(DirectoryLock, String)> {
    if !supported(state) {
        return None;
    }
    // The first start answers before enrolment has created the folder.
    match std::fs::create_dir_all(state)
        .map_err(Into::into)
        .and_then(|()| installation(state))
    {
        Ok(guard) => Some(guard),
        Err(_) => {
            tracing::debug!("Worktrees disabled: exclusive installation state unavailable");
            None
        }
    }
}
pub(super) struct Protection(Vec<(PathBuf, journal::Ledger)>);
pub(super) fn protection(
    state: &Path,
    cli: Option<&Path>,
    path: Option<&Path>,
) -> Result<Option<Protection>> {
    if !released(state) {
        return Ok(None);
    }
    let mut states = Vec::new();
    if journal::protected(state)? {
        states.push(state.to_owned());
    }
    if let Some(root) = cli {
        states.extend(journal::shared(state, root)?);
    }
    // A host file request may reach the other installation directly, including
    // through a symlink. Only a durable owner can identify its actual tree.
    if let Some(path) = path {
        let registries = journal::registries(state)?;
        let resolved = resolve(path);
        for p in std::iter::once(path).chain(resolved.as_deref()) {
            for ancestor in p.ancestors() {
                if ancestor == state || !ancestor.is_absolute() {
                    continue;
                }
                if registries.iter().any(|dir| dir == ancestor) {
                    ensure!(identity::absent(ancestor)?, "unsafe");
                }
                if (ancestor.join(journal::FILE).is_file()
                    || ancestor.join("worktree-locks").is_dir())
                    && journal::protected(ancestor)?
                {
                    states.push(ancestor.to_owned());
                }
            }
        }
    }
    if states.is_empty() {
        return Ok(None);
    }
    states.sort();
    states.dedup();
    let mut books = Vec::new();
    for state in states {
        let b = journal::load(&state)?;
        books.push((state, b));
    }
    Ok(Some(Protection(books)))
}
fn resolve(path: &Path) -> Option<PathBuf> {
    for ancestor in path.ancestors() {
        if let Ok(base) = ancestor.canonicalize() {
            return Some(base.join(path.strip_prefix(ancestor).ok()?));
        }
    }
    None
}
impl Protection {
    pub fn unclaimed(&self, id: &str) -> bool {
        self.0.iter().all(|(_, b)| !b.native.contains_key(id))
    }
    pub fn allowed(&self, path: &Path) -> bool {
        let resolved = resolve(path);
        std::iter::once(path)
            .chain(resolved.as_deref())
            .all(|actual| {
                self.0.iter().all(|(state, b)| {
                    !actual.starts_with(state.join("worktree-locks"))
                        && actual != state.join(journal::FILE)
                        && actual != state.join(journal::HISTORY)
                        && !b.parents.keys().any(|p| actual == p)
                        && b.trees.values().all(|r| {
                            !actual.starts_with(&r.target)
                                && r.bin().is_ok_and(|bin| !actual.starts_with(bin))
                                && !r.protected_git_path(actual)
                        })
                })
            })
    }
    pub fn visible(&self, file: &Path, cwd: &Path, id: &str) -> bool {
        self.unclaimed(id)
            && cwd.is_absolute()
            && self.allowed(file)
            && self.allowed(cwd)
            && identity::id(file).is_ok()
            && identity::id(cwd).is_ok()
    }
}
impl Record {
    fn protected_git_path(&self, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(&self.repo.common) else {
            return false;
        };
        if let Some((admin, _)) = &self.admin {
            if path.starts_with(admin) {
                return true;
            }
        } else if self.branch_created && relative.starts_with("worktrees") {
            // Registration may have started without an admin identity receipt.
            return true;
        }
        let reference = self.reference();
        // Shared storage can contain the only copy of a managed commit.
        relative.as_os_str().is_empty()
            || ["objects", "packed-refs", "reftable", "config"]
                .iter()
                .any(|p| relative.starts_with(p))
            || relative == Path::new(&reference)
            || relative == Path::new("logs").join(&reference)
            || relative == Path::new(&format!("{reference}.lock"))
    }
}
pub(crate) fn ordinary(state: &Path, path: &Path, native: Option<&str>) -> Result<()> {
    if let Some(guard) = protection(state, None, Some(path))? {
        ensure!(
            guard.allowed(path) && native.is_none_or(|id| guard.unclaimed(id)),
            "unsafe"
        );
        if !identity::absent(path)? && fs::metadata(path)?.is_file() {
            identity::id(path)?;
        }
    }
    Ok(())
}
pub(crate) fn protected_upload(state: &Path, path: &Path, mode: u32) -> Result<Option<fs::File>> {
    let Some(guard) = protection(state, None, Some(path))? else {
        return Ok(None);
    };
    ensure!(guard.allowed(path), "unsafe");
    Ok(Some(identity::upload(path, mode)?))
}
