//! A move changes exactly one directory entry and this worktree's backlink.
//! Inspect may finish the registration but never calls the directory rename.
use super::*;
use std::fs::File;

#[cfg(test)]
thread_local! {
    pub(super) static FAULT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}
#[cfg(test)]
fn fault(point: &str) -> Result<()> {
    if FAULT.get() == point {
        FAULT.set("");
        return Err(
            std::io::Error::from_raw_os_error(if point == "disk_full" { 28 } else { 5 }).into(),
        );
    }
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Location {
    pub in_bin: bool,
    bin: Option<PathBuf>,
    parent: Option<Id>,
    pointer: Option<Id>,
    backlink: Option<Id>,
    credential: Option<String>,
    lock: Option<Id>,
    movement: Option<Movement>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Movement {
    id: String,
    restore: bool,
    expected: String,
    old: PathBuf,
    new: PathBuf,
    temporary: String,
    replacement: Option<Id>,
    receipt: bool,
}
fn check_file(path: &Path, id: Option<Id>, text: &str) -> Result<()> {
    ensure!(
        Some(identity::id(path)?) == id && identity::read(path)? == format!("{text}\n").as_bytes(),
        "unsafe"
    );
    Ok(())
}
fn check_lock(r: &Record) -> Result<()> {
    let lock = r.admin()?.join("locked");
    check_file(
        &lock,
        r.recycle.lock,
        r.recycle.credential.as_deref().context("unsafe")?,
    )
}
pub(super) fn verify_parents(r: &Record) -> Result<()> {
    if r.recycle.bin.is_some() {
        parents(r, false)?;
    }
    Ok(())
}
fn mount_error(err: anyhow::Error) -> anyhow::Error {
    #[cfg(target_os = "linux")]
    if err
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error)
        == Some(libc::EXDEV)
    {
        return anyhow::anyhow!("cross_volume");
    }
    err
}
#[cfg(target_os = "linux")]
fn publish_parent(state: &Path, path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let _guard = identity::lock(state, "recycle-parents")?;
    let book = journal::load(state)?;
    if let Some(id) = book.parents.get(path) {
        ensure!(identity::id(path)? == *id, "unsafe");
        return Ok(());
    }
    let base = path.parent().context("unsafe")?;
    let dir = identity::beneath(state, base)?;
    let base_id = identity::file_id(&dir)?;
    let leaf = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("unsafe")?;
    let (tmp, id) = if let Some((parent, temp, Some(id))) = book.creating.get(path) {
        ensure!(*parent == base_id, "unsafe");
        (temp.clone(), *id)
    } else {
        ensure!(identity::absent(path)?, "unsafe");
        // Never adopt an unreceipted directory, even at a previous random name.
        let tmp = format!(".parent-{}", uuid::Uuid::new_v4());
        journal::update(state, |b| {
            b.creating.insert(path.into(), (base_id, tmp.clone(), None));
            Ok(())
        })?;
        #[cfg(test)]
        fault("parent_intent")?;
        let temp = base.join(&tmp);
        fs::DirBuilder::new().mode(0o700).create(&temp)?;
        let created = identity::beneath(state, &temp)?;
        created.sync_all()?;
        dir.sync_all()?;
        #[cfg(test)]
        fault(if base == state {
            "parent_synced"
        } else {
            "workspace_synced"
        })?;
        let id = identity::file_id(&created)?;
        ensure!(identity::id(&temp)? == id, "unsafe");
        journal::update(state, |b| {
            b.creating.get_mut(path).context("unknown")?.2 = Some(id);
            Ok(())
        })?;
        #[cfg(test)]
        fault("parent_saved")?;
        (tmp, id)
    };
    let temp = base.join(&tmp);
    ensure!(identity::id(base)? == base_id, "unsafe");
    if identity::absent(path)? {
        ensure!(identity::id(&temp)? == id, "unsafe");
        rename(&dir, &tmp, &dir, leaf, false)?;
    }
    dir.sync_all()?;
    #[cfg(test)]
    fault(if base == state {
        "parent_published"
    } else {
        "workspace_published"
    })?;
    ensure!(
        identity::absent(&temp)? && identity::id(path)? == id,
        "unsafe"
    );
    journal::update(state, |b| {
        ensure!(
            b.creating.remove(path) == Some((base_id, tmp, Some(id))),
            "unknown"
        );
        ensure!(b.parents.insert(path.into(), id).is_none(), "unknown");
        Ok(())
    })
}
fn parents(r: &Record, create: bool) -> Result<(File, File)> {
    let state = r.state()?;
    let bin = r.bin()?;
    let bp = bin.parent().context("unsafe")?;
    let ap = r.target.parent().context("unsafe")?;
    ensure!(
        r.target
            == state
                .join("worktrees")
                .join(&r.owner.workspace_id)
                .join(&r.owner.tree.worktree_id)
            && r.recycle.bin.as_ref().is_none_or(|b| b == &bin)
            && identity::id(ap)? == r.parent,
        "unsafe"
    );
    let a = identity::beneath(state, ap).map_err(mount_error)?;
    let mount = identity::persistent(&identity::open(state)?)?;
    ensure!(identity::persistent(&a)? == mount, "cross_volume");
    for path in [bp.parent().context("unsafe")?, bp] {
        let saved = journal::load(state)?.parents.get(path).copied();
        if saved.is_none() {
            ensure!(create, "unsafe");
            #[cfg(target_os = "linux")]
            publish_parent(state, path)?;
            #[cfg(not(target_os = "linux"))]
            bail!("unsupported");
        } else {
            ensure!(Some(identity::id(path)?) == saved, "unsafe");
        }
        let dir = identity::beneath(state, path).map_err(mount_error)?;
        ensure!(identity::persistent(&dir)? == mount, "cross_volume");
        #[cfg(target_os = "linux")]
        {
            use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
            for name in [c"system.posix_acl_access", c"system.posix_acl_default"] {
                // SAFETY: size zero asks only for the attribute length.
                let size = unsafe {
                    libc::fgetxattr(dir.as_raw_fd(), name.as_ptr(), std::ptr::null_mut(), 0)
                };
                ensure!(
                    size < 0
                        && matches!(
                            std::io::Error::last_os_error().raw_os_error(),
                            Some(libc::ENODATA | libc::EOPNOTSUPP)
                        ),
                    "unsafe"
                );
            }
            let m = dir.metadata()?;
            ensure!(
                m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o7777 == 0o700,
                "unsafe"
            );
        }
    }
    ensure!(
        r.recycle
            .parent
            .is_none_or(|i| identity::id(bp).ok() == Some(i)),
        "unsafe"
    );
    Ok((a, identity::beneath(state, bp)?))
}
pub(super) struct Reservations(Vec<DirectoryLock>);
impl Drop for Reservations {
    fn drop(&mut self) {
        while self.0.pop().is_some() {}
    }
}
pub(super) fn resources(r: &Record) -> Result<Reservations> {
    let state = r.state()?;
    let mut held = Reservations(Vec::new());
    let locks = &mut held.0;
    let mut keys = [
        format!("path/{}", r.target.display()),
        format!("path/{}", r.bin()?.display()),
    ];
    keys.sort();
    for k in keys {
        locks.push(identity::lock(state, &k)?);
    }
    if let Some(id) = r.root {
        locks.push(identity::lock(state, &format!("root/{id:?}"))?);
    }
    if let Some(id) = r.directory {
        locks.push(identity::lock(state, &format!("cwd/{id:?}"))?);
    }
    locks.push(r.repository_lock(state)?);
    locks.push(git::reserve_writer(r)?);
    Ok(held)
}
// Git reserves the .lock suffix in ref names. Other components, including
// "sequencer" and "modules", are ordinary ref names at every depth.
fn unlocked(dir: &Path) -> Result<()> {
    if identity::absent(dir)? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        ensure!(
            !entry.file_name().as_encoded_bytes().ends_with(b".lock"),
            "busy"
        );
        if entry.file_type()?.is_dir() {
            unlocked(&entry.path())?;
        }
    }
    Ok(())
}
fn inactive(dir: &Path, main: bool, reference: &str) -> Result<()> {
    // Only the linked admin owns this index, sequencer, merge and submodules.
    // A detached main checkout can still have a pending ref update in a rebase.
    if main {
        for file in [
            "rebase-merge/head-name",
            "rebase-apply/head-name",
            "rebase-merge/update-refs",
            "BISECT_START",
        ] {
            let path = dir.join(file);
            if !identity::absent(&path)? {
                let data = git::text(identity::read(&path)?)?;
                ensure!(
                    !data.lines().any(|line| line == reference
                        || Some(line) == reference.strip_prefix("refs/heads/")),
                    "busy"
                );
            }
        }
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("unsafe")?;
        let local_state = matches!(
            name,
            "MERGE_HEAD"
                | "CHERRY_PICK_HEAD"
                | "REVERT_HEAD"
                | "REBASE_HEAD"
                | "BISECT_START"
                | "rebase-apply"
                | "rebase-merge"
                | "sequencer"
                | "modules"
                | "config.worktree"
        );
        if let Some(base) = name.strip_suffix(".lock") {
            // HEAD itself can change branch occupancy. Its lock, config
            // locks and unknown top-level locks must still block us.
            let checkout_only = matches!(
                base,
                "index"
                    | "AUTO_MERGE"
                    | "ORIG_HEAD"
                    | "MERGE_HEAD"
                    | "MERGE_MSG"
                    | "MERGE_MODE"
                    | "CHERRY_PICK_HEAD"
                    | "REVERT_HEAD"
                    | "REBASE_HEAD"
                    | "BISECT_START"
            );
            ensure!(main && checkout_only, "busy");
        }
        ensure!(main || !local_state, "busy");
        if name == "reftable" || (!main && name == "refs") {
            unlocked(&path)?;
        }
    }
    Ok(())
}
pub(super) fn registrations(
    repo: &Repo,
    a: &Path,
    b: &Path,
    reference: &str,
    own: Option<(&Path, &Path)>,
) -> Result<()> {
    repo.verify()?;
    identity::plain(&repo.common)?;
    inactive(&repo.common, true, reference)?;
    let table = git::safe_config(&repo.common)?;
    // Loose refs have one lock per ref. The main branch and tags are
    // independent. Packed refs and the reftable stack are shared.
    if !table {
        ensure!(
            identity::absent(&repo.common.join(format!("{reference}.lock")))?,
            "busy"
        );
    }
    let list = git::list(repo)?;
    let mut found = 0;
    for row in list.split("\0\0").filter(|x| !x.is_empty()) {
        let mut fields = row.split('\0');
        let p = Path::new(
            fields
                .next()
                .and_then(|v| v.strip_prefix("worktree "))
                .context("unsafe")?,
        );
        let branch = fields.any(|s| s == format!("branch {reference}"));
        if p == a || p == b || branch {
            ensure!(own.is_some_and(|(_, loc)| p == loc && branch), "occupied");
            found += 1;
        }
    }
    ensure!(found == usize::from(own.is_some()), "occupied");
    let admins = repo.common.join("worktrees");
    if !identity::absent(&admins)? {
        for entry in fs::read_dir(admins)? {
            let admin = entry?.path();
            if own.is_some_and(|(d, _)| d == admin) {
                inactive(&admin, false, reference)?;
                continue;
            }
            let target = git::text(identity::read(&admin.join("gitdir"))?)?;
            let ptr = Path::new(&target);
            ensure!(
                ptr.is_absolute()
                    && ptr.file_name().is_some_and(|n| n == ".git")
                    && !ptr
                        .components()
                        .any(|c| c == std::path::Component::ParentDir),
                "unsafe"
            );
            ensure!(
                ptr != a.join(".git")
                    && ptr != b.join(".git")
                    && (table
                        || git::text(identity::read(&admin.join("HEAD"))?)?
                            != format!("ref: {reference}")),
                "occupied"
            );
            if table {
                // Require the sibling to be represented in Git's branch
                // inventory above, even if the checkout itself has gone.
                let location = format!("worktree {}", ptr.parent().context("unsafe")?.display());
                ensure!(
                    list.split('\0').filter(|s| *s == location).count() == 1,
                    "unsafe"
                );
            }
            if let Some((d, _)) = own
                && !identity::absent(ptr)?
            {
                ensure!(
                    git::text(identity::read(ptr)?)? != format!("gitdir: {}", d.display()),
                    "occupied"
                );
            }
        }
    }
    Ok(())
}
pub(super) fn remember_pointers(r: &mut Record) -> Result<()> {
    r.recycle.pointer = Some(identity::id(&r.target.join(".git"))?);
    r.recycle.backlink = Some(identity::id(&r.admin()?.join("gitdir"))?);
    Ok(())
}
pub(super) fn pointers(r: &Record, p: &Path) -> Result<()> {
    if let Some(id) = r.recycle.pointer {
        ensure!(identity::id(&p.join(".git"))? == id, "unsafe");
    }
    if let Some(id) = r.recycle.backlink {
        ensure!(identity::id(&r.admin()?.join("gitdir"))? == id, "unsafe");
    }
    Ok(())
}
fn root(r: &Record, p: &Path) -> Result<()> {
    let (admin, id) = r.admin.as_ref().context("missing")?;
    r.repo.verify()?;
    identity::beneath(&r.repo.common, admin)?;
    identity::beneath(r.state()?, p)?;
    identity::beneath(p, &p.join(&r.owner.tree.relative_dir))?;
    ensure!(
        !r.removed
            && admin.parent() == Some(r.repo.common.join("worktrees").as_path())
            && identity::id(admin)? == *id
            && Some(identity::id(p)?) == r.root
            && Some(identity::id(&p.join(&r.owner.tree.relative_dir))?) == r.directory,
        "mismatch"
    );
    let pointer = p.join(".git");
    check_file(
        &pointer,
        r.recycle.pointer.or(Some(identity::id(&pointer)?)),
        &format!("gitdir: {}", admin.display()),
    )?;
    ensure!(
        identity::read(&admin.join("commondir"))? == b"../..\n",
        "mismatch"
    );
    git::check_head(r)
}
fn tip(r: &Record) -> Result<String> {
    let h = git::source(r, &["show-ref", "--verify", "--hash", &r.reference()])?;
    r.covers(&h)?;
    Ok(h)
}
fn registered(r: &Record, p: &Path) -> Result<()> {
    root(r, p)?;
    let back = r.admin()?.join("gitdir");
    check_file(
        &back,
        r.recycle.backlink.or(Some(identity::id(&back)?)),
        p.join(".git").to_str().context("unsafe")?,
    )?;
    registrations(
        &r.repo,
        &r.target,
        &r.bin()?,
        &r.reference(),
        Some((r.admin()?, p)),
    )
}
pub(super) fn head(r: &Record) -> Result<String> {
    let bin = r.bin()?;
    let p = if r.recycle.in_bin { &bin } else { &r.target };
    if r.recycle.bin.is_some() {
        parents(r, false)?;
    }
    if r.recycle.in_bin {
        check_lock(r)?;
    } else {
        ensure!(identity::absent(&r.admin()?.join("locked"))?, "occupied");
    }
    registered(r, p)?;
    let h = tip(r)?;
    registered(r, p)?;
    ensure!(h == tip(r)?, w::STALE_PREVIEW);
    Ok(h)
}
#[cfg(target_os = "linux")]
pub(super) fn rename(from: &File, old: &str, to: &File, new: &str, replace: bool) -> Result<()> {
    use std::os::fd::AsRawFd;
    let old = std::ffi::CString::new(old)?;
    let new = std::ffi::CString::new(new)?;
    // SAFETY: directory handles and both leaf names remain live throughout.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from.as_raw_fd(),
            old.as_ptr(),
            to.as_raw_fd(),
            new.as_ptr(),
            if replace {
                0u32
            } else {
                libc::RENAME_NOREPLACE
            },
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
pub(super) fn rename(_: &File, _: &str, _: &File, _: &str, _: bool) -> Result<()> {
    bail!("unsupported")
}
pub(super) fn unlink(dir: &File, name: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let leaf = std::ffi::CString::new(name)?;
        // SAFETY: the verified admin handle and NUL-terminated leaf are live.
        ensure!(
            unsafe { libc::unlinkat(dir.as_raw_fd(), leaf.as_ptr(), 0) } == 0,
            "unknown"
        );
        #[cfg(test)]
        fault("unlock")?;
        dir.sync_all()?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (dir, name);
        bail!("unsupported")
    }
}
// A crash before the receipt closes the anonymous inode. A visible temporary
// name therefore always has a durable file identity, including after ENOSPC.
#[cfg(target_os = "linux")]
fn temporary(
    admin: &Path,
    name: &str,
    content: &str,
    save: impl FnOnce(Id) -> Result<()>,
) -> Result<Id> {
    use std::{
        io::Write,
        os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    };
    #[cfg(test)]
    fault("disk_full")?;
    let dir = identity::open(admin)?;
    let mut f = File::options()
        .write(true)
        .custom_flags(libc::O_TMPFILE)
        .mode(0o600)
        .open(admin)?;
    writeln!(f, "{content}")?;
    f.sync_all()?;
    #[cfg(test)]
    fault(if content.starts_with('/') {
        "relink_anonymous"
    } else {
        "lock_anonymous"
    })?;
    let id = identity::file_id(&f)?;
    save(id)?;
    let src = std::ffi::CString::new(format!("/proc/self/fd/{}", f.as_raw_fd()))?;
    let dest = std::ffi::CString::new(name)?;
    // SAFETY: both fds remain open. Only our own anonymous descriptor is
    // followed. linkat cannot replace an existing destination.
    if unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            src.as_ptr(),
            dir.as_raw_fd(),
            dest.as_ptr(),
            libc::AT_SYMLINK_FOLLOW,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    f.sync_all()?;
    dir.sync_all()?;
    check_file(&admin.join(name), Some(id), content)?;
    Ok(id)
}
#[cfg(not(target_os = "linux"))]
fn temporary(_: &Path, _: &str, _: &str, _: impl FnOnce(Id) -> Result<()>) -> Result<Id> {
    bail!("unsupported")
}
fn checkpoint(j: &Job, r: &mut Record, phase: &str, receipt: bool) -> Result<()> {
    r.recycle.movement.as_mut().context("unknown")?.receipt = receipt;
    j.phase(phase, r)
}
pub(super) fn transfer(j: &Job, r: &mut Record, restore: bool, expected: &str) -> Result<Evidence> {
    j.exclusive()?;
    let _locks = resources(r)?;
    ensure!(r.recycle.in_bin == restore, "protected");
    let bin = r.bin()?;
    let (old, new) = if restore {
        (bin.clone(), r.target.clone())
    } else {
        (r.target.clone(), bin.clone())
    };
    let (a, b) = parents(r, !restore)?;
    ensure!(identity::absent(&new)?, "occupied");
    ensure!(head(r)? == expected, w::STALE_PREVIEW);
    identity::scan(&old, &old, true)?;
    let entries = git::at(r, &old, &["ls-files", "--stage", "-z"])?;
    for line in entries.split_terminator('\0') {
        ensure!(
            line.starts_with("100644 ") || line.starts_with("100755 "),
            "unsafe"
        );
        identity::valid_name(line.split_once('\t').context("unsafe")?.1)?;
    }
    let admin = r.admin()?.to_owned();
    let dir = identity::beneath(&r.repo.common, &admin)?;
    a.sync_all()?;
    b.sync_all()?;
    dir.sync_all()?;
    r.recycle.parent = Some(identity::id(bin.parent().context("unsafe")?)?);
    r.recycle.bin = Some(bin);
    r.recycle.pointer = Some(identity::id(&old.join(".git"))?);
    r.recycle.backlink = Some(identity::id(&admin.join("gitdir"))?);
    let tmp = format!(".move-{}", uuid::Uuid::new_v4());
    r.recycle.movement = Some(Movement {
        id: j.id().into(),
        restore,
        expected: expected.into(),
        old: old.clone(),
        new: new.clone(),
        temporary: tmp.clone(),
        replacement: None,
        receipt: false,
    });
    if !restore {
        r.recycle.credential = Some(uuid::Uuid::new_v4().to_string());
        r.recycle.lock = None;
    }
    checkpoint(j, r, "lock", false)?;
    if !restore {
        let token = r.recycle.credential.clone().context("unknown")?;
        temporary(&admin, &tmp, &token, |id| {
            r.recycle.lock = Some(id);
            checkpoint(j, r, "lock", false)
        })?;
        #[cfg(test)]
        fault("lock_temp")?;
        rename(&dir, &tmp, &dir, "locked", false)?;
        #[cfg(test)]
        fault("lock")?;
        dir.sync_all()?;
    }
    check_lock(r)?;
    checkpoint(j, r, "lock", true)?;
    checkpoint(j, r, "rename", false)?;
    parents(r, false)?;
    registered(r, &old)?;
    check_lock(r)?;
    ensure!(identity::absent(&new)? && tip(r)? == expected, "unknown");
    let leaf = &r.owner.tree.worktree_id;
    let (from, to) = if restore { (&b, &a) } else { (&a, &b) };
    rename(from, leaf, to, leaf, false)?;
    #[cfg(test)]
    fault("rename")?;
    a.sync_all()?;
    b.sync_all()?;
    root(r, &new)?;
    ensure!(identity::absent(&old)?, "unknown");
    checkpoint(j, r, "rename", true)?;
    finish(j, r, "rename")
}
pub(super) fn recover(j: &Job, r: &mut Record, phase: &str, restore: bool) -> Result<Evidence> {
    // inspect acquired the original resource set before changing generation.
    j.exclusive()?;
    let m = r.recycle.movement.as_ref().context("unknown")?;
    ensure!(m.id == j.id() && m.restore == restore, "unknown");
    finish(j, r, phase)
}
fn finish(j: &Job, r: &mut Record, phase: &str) -> Result<Evidence> {
    let m = r.recycle.movement.clone().context("unknown")?;
    let (a, b) = parents(r, false)?;
    a.sync_all()?;
    b.sync_all()?;
    let admin = r.admin()?.to_owned();
    let dir = identity::beneath(&r.repo.common, &admin)?;
    let tmp = admin.join(&m.temporary);
    let lock = admin.join("locked");
    let back = admin.join("gitdir");
    let moved = identity::absent(&m.old)?;
    ensure!(moved != identity::absent(&m.new)?, "unknown");
    ensure!(phase != "rename" || !m.receipt || moved, "unknown");
    ensure!(
        phase != "finish" || r.recycle.in_bin == (m.restore != moved),
        "unknown"
    );
    let loc = if moved { &m.new } else { &m.old };
    root(r, loc)?;
    let actual = tip(r)?;
    git::source(r, &["merge-base", "--is-ancestor", &m.expected, &actual])?;
    r.head = actual;
    if !moved {
        ensure!(matches!(phase, "lock" | "rename" | "finish"), "unknown");
        registered(r, loc)?;
        if !m.restore {
            if !identity::absent(&tmp)? {
                ensure!(identity::absent(&lock)?, "unknown");
                check_file(
                    &tmp,
                    r.recycle.lock,
                    r.recycle.credential.as_deref().context("unknown")?,
                )?;
                unlink(&dir, &m.temporary)?;
            }
            if !identity::absent(&lock)? {
                check_lock(r)?;
                unlink(&dir, "locked")?;
            }
            r.recycle.lock = None;
            r.recycle.credential = None;
        }
    } else {
        ensure!(phase != "lock", "unknown");
        if !m.restore || !matches!(phase, "unlock" | "finish") {
            check_lock(r)?;
        }
        let new = m.new.join(".git");
        let text = new.to_str().context("unsafe")?;
        if Some(identity::id(&back)?) != m.replacement {
            ensure!(matches!(phase, "rename" | "relink"), "unknown");
            let old = m.old.join(".git");
            check_file(&back, r.recycle.backlink, old.to_str().context("unsafe")?)?;
            registrations(
                &r.repo,
                &r.target,
                &r.bin()?,
                &r.reference(),
                Some((&admin, &m.old)),
            )?;
            checkpoint(j, r, "relink", false)?;
            let replacement = if !identity::absent(&tmp)? {
                let id = m.replacement.context("unknown")?;
                check_file(&tmp, Some(id), text)?;
                id
            } else {
                let id = temporary(&admin, &m.temporary, text, |id| {
                    r.recycle.movement.as_mut().context("unknown")?.replacement = Some(id);
                    checkpoint(j, r, "relink", false)
                })?;
                #[cfg(test)]
                fault("relink_temp")?;
                id
            };
            root(r, loc)?;
            check_lock(r)?;
            check_file(&back, r.recycle.backlink, old.to_str().context("unsafe")?)?;
            check_file(&tmp, Some(replacement), text)?;
            rename(&dir, &m.temporary, &dir, "gitdir", true)?;
            #[cfg(test)]
            fault("relink")?;
            r.recycle.backlink = Some(replacement);
        } else {
            r.recycle.backlink = m.replacement;
            check_file(&back, m.replacement, text)?;
        }
        // Seeing the replacement after an interrupted rename is not proof
        // that its directory entry was synced. Do this before any unlock.
        #[cfg(test)]
        fault("relink_sync")?;
        dir.sync_all()?;
        ensure!(identity::absent(&tmp)?, "unknown");
        r.recycle.in_bin = !m.restore;
        registered(r, loc)?;
        if !matches!(phase, "unlock" | "finish") {
            checkpoint(j, r, "relink", true)?;
            checkpoint(j, r, "unlock", false)?;
        }
        if m.restore {
            if r.binding.is_some() {
                r.verify_environment()?;
            }
            if !identity::absent(&lock)? {
                check_lock(r)?;
                unlink(&dir, "locked")?;
            }
            r.recycle.lock = None;
            r.recycle.credential = None;
        }
        if phase != "finish" {
            checkpoint(j, r, "unlock", true)?;
        }
    }
    dir.sync_all()?;
    ensure!(
        identity::absent(if moved { &m.old } else { &m.new })?,
        "unknown"
    );
    let actual = head(r)?;
    git::source(r, &["merge-base", "--is-ancestor", &m.expected, &actual])?;
    r.head = actual.clone();
    checkpoint(j, r, "finish", true)?;
    Ok(if moved {
        Evidence {
            head_oid: Some(actual),
            branch_kept: Some(true),
            ..Default::default()
        }
    } else {
        Evidence {
            error_code: Some("failed".into()),
            ..Default::default()
        }
    })
}
