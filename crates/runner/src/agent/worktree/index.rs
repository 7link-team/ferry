use super::*;

pub(super) const PHASE: &str = "index_publish";

pub(super) use w::{IndexKind as Action, IndexOutcome as Outcome};

pub(super) struct Selection<'a> {
    pub action: Action,
    pub path: &'a str,
    pub head_oid: &'a str,
    pub index_token: &'a str,
    pub path_token: &'a str,
}

#[cfg(not(target_os = "linux"))]
pub(super) fn path_token(_: &Record, _: Action, _: &str, _: &str, _: &str) -> Result<String> {
    bail!("unsupported")
}

#[cfg(not(target_os = "linux"))]
pub(super) fn apply(_: &Job, _: &Record, selection: Selection<'_>) -> Result<Outcome> {
    let Selection {
        action,
        path,
        head_oid,
        index_token,
        path_token,
    } = selection;
    let _ = (action, path, head_oid, index_token, path_token);
    bail!("unsupported")
}

#[cfg(not(target_os = "linux"))]
pub(super) fn recover(_: &Record, _: &str) -> Result<Outcome> {
    bail!("unsupported")
}

#[cfg(target_os = "linux")]
pub(super) use linux::{apply, path_token, recover};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeMap,
        fs::{File, Metadata},
        io::{ErrorKind, Read, Write},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::{MetadataExt, PermissionsExt},
        },
    };

    const INDEX: &str = "index";
    const LOCK: &str = "index.lock";

    #[derive(Serialize, Deserialize, PartialEq, Eq)]
    #[serde(deny_unknown_fields)]
    struct IndexStamp {
        id: Id,
        created: std::time::SystemTime,
        digest: String,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Receipt {
        owner: Owner,
        operation: String,
        admin: Id,
        head: String,
        action: Action,
        path: String,
        old: IndexStamp,
        next: IndexStamp,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    struct Entry {
        mode: String,
        oid: String,
    }

    #[derive(Serialize, PartialEq, Eq)]
    struct FileStamp {
        id: Id,
        mode: u32,
        size: u64,
        mtime: (i64, i64),
        ctime: (i64, i64),
    }

    struct WorkingFile {
        file: File,
        stamp: FileStamp,
    }

    struct Prepared {
        token: String,
        entries: BTreeMap<String, Entry>,
        replacement: Option<Entry>,
        working: Option<WorkingFile>,
    }

    fn validate_path(path: &str) -> Result<()> {
        identity::valid_name(path)?;
        ensure!(
            path.len() <= 4096
                && !path
                    .split('/')
                    .any(|part| part.eq_ignore_ascii_case(".gitmodules")),
            "unsafe"
        );
        Ok(())
    }

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn index_read(admin: &File, leaf: &str) -> Result<(IndexStamp, Metadata, Vec<u8>)> {
        let mut file = identity::open_relative(admin, Path::new(leaf))?;
        let before = file_stamp(&file)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let entry = identity::open_relative(admin, Path::new(leaf))?;
        ensure!(file_stamp(&entry)? == before, w::STALE_PREVIEW);
        Ok((
            IndexStamp {
                id: before.id,
                created: file.metadata()?.created().context("unsupported")?,
                digest: digest(&bytes),
            },
            file.metadata()?,
            bytes,
        ))
    }

    fn optional_stamp(admin: &File, leaf: &str) -> Result<Option<IndexStamp>> {
        match index_read(admin, leaf) {
            Ok((stamp, _, _)) => Ok(Some(stamp)),
            Err(error) if missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn missing(error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|source| source.kind() == ErrorKind::NotFound)
    }

    fn file_stamp(file: &File) -> Result<FileStamp> {
        let stat = file.metadata()?;
        ensure!(stat.is_file() && stat.nlink() == 1, "unsafe");
        Ok(FileStamp {
            id: identity::file_id(file)?,
            mode: stat.mode(),
            size: stat.len(),
            mtime: (stat.mtime(), stat.mtime_nsec()),
            ctime: (stat.ctime(), stat.ctime_nsec()),
        })
    }

    fn working_file(r: &Record, path: &str) -> Result<Option<WorkingFile>> {
        let root = identity::open(&r.target)?;
        ensure!(Some(identity::file_id(&root)?) == r.root, "mismatch");
        let file = match identity::open_relative(&root, Path::new(path)) {
            Ok(file) => file,
            Err(error) if missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let stamp = file_stamp(&file)?;
        Ok(Some(WorkingFile { file, stamp }))
    }

    fn entries(
        git: &git::ResultGit<'_>,
        index: &Path,
        oid_len: usize,
    ) -> Result<BTreeMap<String, Entry>> {
        ensure!(
            git.read(index, &["rev-parse", "--shared-index-path"], None)?
                .0
                .is_empty(),
            "unsupported"
        );
        let (data, _) = git.read(
            index,
            &["ls-files", "--stage", "--sparse", "--debug", "-z"],
            None,
        )?;
        let mut remaining = std::str::from_utf8(&data)?;
        let mut result = BTreeMap::new();
        while !remaining.is_empty() {
            let (entry, debug) = remaining.split_once('\0').context("unsafe")?;
            let (header, path) = entry.split_once('\t').context("unsafe")?;
            let mut fields = header.split_ascii_whitespace();
            let mode = fields.next().context("unsafe")?;
            let oid = fields.next().context("unsafe")?;
            ensure!(
                matches!(mode, "100644" | "100755")
                    && hex(oid, oid_len)
                    && fields.next() == Some("0")
                    && fields.next().is_none(),
                "unsupported"
            );
            validate_path(path)?;
            // Git's debug output gives the extended index flags, including
            // intent-to-add, assume-unchanged and skip-worktree.
            let mut lines = debug.splitn(6, '\n');
            for prefix in ["  ctime: ", "  mtime: ", "  dev: ", "  uid: "] {
                ensure!(
                    lines.next().is_some_and(|line| line.starts_with(prefix)),
                    "unsupported"
                );
            }
            let flags = lines
                .next()
                .and_then(|line| line.strip_prefix("  size: "))
                .and_then(|line| line.split_once("flags: "))
                .context("unsupported")?
                .1;
            ensure!(flags == "0", "unsupported");
            remaining = lines.next().context("unsafe")?;
            ensure!(
                result
                    .insert(
                        path.into(),
                        Entry {
                            mode: mode.into(),
                            oid: oid.into()
                        }
                    )
                    .is_none(),
                "unsafe"
            );
        }
        Ok(result)
    }

    fn private_index(git: &git::ResultGit<'_>, bytes: &[u8]) -> Result<PathBuf> {
        // The scratch Git directory has no shared index. A split index
        // cannot resolve its base through this copy.
        let copy = git.path().join("edit-index");
        fs::write(&copy, bytes)?;
        Ok(copy)
    }

    fn prepare(
        r: &Record,
        admin: &File,
        selection: &Selection<'_>,
        old: &IndexStamp,
        bytes: &[u8],
    ) -> Result<Prepared> {
        let Selection {
            action,
            path,
            head_oid,
            index_token,
            ..
        } = *selection;
        validate_path(path)?;
        ensure!(r.verify()? == head_oid, w::STALE_PREVIEW);
        let git = git::ResultGit::new(r, head_oid)?;
        let copy = private_index(&git, bytes)?;
        let entries = entries(&git, &copy, head_oid.len())?;
        let tree = git::text(git.read(&copy, &["write-tree", "--missing-ok"], None)?.0)?;
        ensure!(hex(&tree, head_oid.len()), "unsafe");
        let token = w::digest(&json!([r.owner.tree, head_oid, old.digest, tree]));
        ensure!(
            token == index_token || diff::evidence_token(&token) == index_token,
            w::STALE_PREVIEW
        );
        let manifest = git
            .read(&copy, &["ls-tree", "-rz", "--full-tree", head_oid], None)?
            .0;
        let base = git::parse_manifest(&manifest)?
            .into_iter()
            .find(|(name, _, _)| name == path)
            .map(|(_, mode, oid)| Entry { mode, oid });
        let staged = entries.get(path);
        let working = working_file(r, path)?;
        let replacement = match action {
            Action::Stage => match &working {
                Some(input) => {
                    if staged.is_none() && base.is_none() {
                        let literal = format!(":(literal){path}");
                        let paths = git
                            .read(
                                &copy,
                                &[
                                    "ls-files",
                                    "--others",
                                    "--exclude-standard",
                                    "-z",
                                    "--",
                                    &literal,
                                ],
                                None,
                            )?
                            .0;
                        ensure!(
                            paths.strip_suffix(&[0]) == Some(path.as_bytes()),
                            "protected"
                        );
                    }
                    let filemode = git::text(
                        git.read(
                            &copy,
                            &["config", "--bool", "--default=true", "core.filemode"],
                            None,
                        )?
                        .0,
                    )?;
                    let mode = match filemode.as_str() {
                        "true" if input.stamp.mode & 0o100 != 0 => "100755",
                        "true" => "100644",
                        "false" => staged.map_or("100644", |entry| entry.mode.as_str()),
                        _ => bail!("unsupported"),
                    };
                    let oid = git.hash_files(&copy, std::iter::once(&input.file), false)?;
                    ensure!(hex(&oid, head_oid.len()), "unsafe");
                    ensure!(file_stamp(&input.file)? == input.stamp, w::STALE_PREVIEW);
                    Some(Entry {
                        mode: mode.into(),
                        oid,
                    })
                }
                None => None,
            },
            Action::Unstage => base.clone(),
        };
        ensure!(staged != replacement.as_ref(), w::STALE_PREVIEW);
        ensure!(
            r.verify()? == head_oid
                && optional_stamp(admin, INDEX)?.as_ref() == Some(old)
                && working_file(r, path)?.as_ref().map(|input| &input.stamp)
                    == working.as_ref().map(|input| &input.stamp),
            w::STALE_PREVIEW
        );
        let token = w::digest(&json!([
            "index-selection-v1",
            r.owner,
            head_oid,
            index_token,
            action,
            path,
            staged,
            base,
            replacement,
            working.as_ref().map(|input| &input.stamp)
        ]));
        Ok(Prepared {
            token,
            entries,
            replacement,
            working,
        })
    }

    pub(in super::super) fn path_token(
        r: &Record,
        action: Action,
        path: &str,
        head_oid: &str,
        index_token: &str,
    ) -> Result<String> {
        r.registration()?;
        let admin = identity::open(r.admin()?)?;
        let (old, _, bytes) = index_read(&admin, INDEX)?;
        let selection = Selection {
            action,
            path,
            head_oid,
            index_token,
            path_token: "",
        };
        Ok(prepare(r, &admin, &selection, &old, &bytes)?.token)
    }

    fn write_next(
        r: &Record,
        selection: &Selection<'_>,
        bytes: &[u8],
        prepared: &mut Prepared,
    ) -> Result<Vec<u8>> {
        let git = git::ResultGit::new(r, selection.head_oid)?;
        let copy = private_index(&git, bytes)?;
        let path = selection.path;
        let line = if let Some(entry) = &prepared.replacement {
            prepared.entries.insert(path.into(), entry.clone());
            format!("{} {}\t{path}\0", entry.mode, entry.oid)
        } else {
            prepared.entries.remove(path);
            format!("0 {}\t{path}\0", "0".repeat(selection.head_oid.len()))
        };
        git.update_index(&copy, line.as_bytes())?;
        ensure!(
            entries(&git, &copy, selection.head_oid.len())? == prepared.entries,
            "unsafe"
        );
        let next = fs::read(&copy)?;
        let tree = git::text(git.read(&copy, &["write-tree", "--missing-ok"], None)?.0)?;
        ensure!(hex(&tree, selection.head_oid.len()), "unsafe");
        let manifest = git
            .read(&copy, &["ls-tree", "-rz", "--full-tree", &tree], None)?
            .0;
        git::parse_manifest(&manifest)?;
        Ok(next)
    }

    fn receipt_path(r: &Record, operation: &str) -> Result<PathBuf> {
        ensure!(positive(operation), "mismatch");
        Ok(r.state()?
            .join("worktree-index-receipts")
            .join(w::digest(&json!([r.owner, operation]))))
    }

    fn save(r: &Record, receipt: &Receipt) -> Result<()> {
        let path = receipt_path(r, &receipt.operation)?;
        let directory = path.parent().context("unsafe")?;
        identity::mkdir(directory)?;
        let dir = identity::beneath(r.state()?, directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(file.as_file_mut(), receipt)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path)?;
        dir.sync_all()?;
        Ok(())
    }

    fn anonymous(admin: &File, mode: u32, bytes: &[u8]) -> Result<File> {
        // The inode is invisible to Git until the recovery receipt is durable.
        let fd = unsafe {
            libc::openat(
                admin.as_raw_fd(),
                c".".as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC | libc::O_TMPFILE,
                mode,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: openat has returned a fresh file descriptor.
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(file)
    }

    fn link_lock(admin: &File, file: &File) -> Result<()> {
        let fd = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        // SAFETY: both handles and the NUL-terminated names remain valid.
        let result = unsafe {
            libc::linkat(
                libc::AT_FDCWD,
                fd.as_ptr(),
                admin.as_raw_fd(),
                c"index.lock".as_ptr(),
                libc::AT_SYMLINK_FOLLOW,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        file.sync_all()?;
        admin.sync_all()?;
        Ok(())
    }

    pub(in super::super) fn apply(
        j: &Job,
        r: &Record,
        selection: Selection<'_>,
    ) -> Result<Outcome> {
        j.exclusive()?;
        let _repository = r.repository_lock(r.state()?)?;
        let writer = git::writer(r)?;
        r.registration()?;
        identity::plain(&r.repo.common)?;
        let admin = identity::open(r.admin()?)?;
        let admin_id = identity::file_id(&admin)?;
        ensure!(
            Some(admin_id) == r.admin.as_ref().map(|(_, id)| *id),
            "mismatch"
        );
        ensure!(optional_stamp(&admin, LOCK)?.is_none(), "busy");
        let (old, metadata, bytes) = index_read(&admin, INDEX)?;
        let mut prepared = prepare(r, &admin, &selection, &old, &bytes)?;
        ensure!(prepared.token == selection.path_token, w::STALE_PREVIEW);
        let next = write_next(r, &selection, &bytes, &mut prepared)?;
        if selection.action == Action::Stage
            && let Some(input) = &prepared.working
        {
            let oid = git::publish_index_blob(r, &input.file, &writer)?;
            ensure!(
                prepared
                    .replacement
                    .as_ref()
                    .is_some_and(|entry| entry.oid == oid),
                w::STALE_PREVIEW
            );
            let objects = r.repo.common.join("objects");
            let fanout = objects.join(&oid[..2]);
            if !identity::absent(&fanout)? {
                let loose = fanout.join(&oid[2..]);
                if !identity::absent(&loose)? {
                    identity::beneath(&objects, &loose)?.sync_all()?;
                }
                identity::beneath(&objects, &fanout)?.sync_all()?;
                identity::beneath(&r.repo.common, &objects)?.sync_all()?;
            }
        }
        let lock = anonymous(&admin, metadata.mode() & 0o777, &next)?;
        let receipt = Receipt {
            owner: r.owner.clone(),
            operation: j.id().into(),
            admin: admin_id,
            head: selection.head_oid.into(),
            action: selection.action,
            path: selection.path.into(),
            old,
            next: IndexStamp {
                id: identity::file_id(&lock)?,
                created: lock.metadata()?.created().context("unsupported")?,
                digest: digest(&next),
            },
        };
        save(r, &receipt)?;
        j.phase(PHASE, r)?;
        link_lock(&admin, &lock)?;
        interrupt("linked")?;
        let ready = (|| -> Result<()> {
            let recheck = prepare(r, &admin, &selection, &receipt.old, &bytes)?;
            ensure!(recheck.token == selection.path_token, w::STALE_PREVIEW);
            ensure!(
                optional_stamp(&admin, LOCK)?.as_ref() == Some(&receipt.next)
                    && optional_stamp(&admin, INDEX)?.as_ref() == Some(&receipt.old)
                    && identity::id(r.admin()?)? == admin_id
                    && r.verify()? == selection.head_oid,
                w::STALE_PREVIEW
            );
            Ok(())
        })();
        if let Err(error) = ready {
            if optional_stamp(&admin, LOCK)?.as_ref() == Some(&receipt.next)
                && optional_stamp(&admin, INDEX)?.as_ref() == Some(&receipt.old)
            {
                recycle::unlink(&admin, LOCK)?;
            }
            return Err(error);
        }
        recycle::rename(&admin, LOCK, &admin, INDEX, true)?;
        admin.sync_all()?;
        interrupt("published")?;
        ensure!(
            optional_stamp(&admin, INDEX)?.as_ref() == Some(&receipt.next),
            "unknown"
        );
        Ok(Outcome::Applied)
    }

    pub(in super::super) fn recover(r: &Record, operation: &str) -> Result<Outcome> {
        let _repository = r.repository_lock(r.state()?)?;
        let _writer = git::writer(r)?;
        r.registration()?;
        let admin = identity::open(r.admin()?)?;
        let path = receipt_path(r, operation)?;
        let file = identity::beneath(r.state()?, &path)?;
        ensure!(file.metadata()?.len() <= 16 * 1024, "unknown");
        let receipt: Receipt = serde_json::from_reader(file)?;
        ensure!(
            receipt.operation == operation
                && receipt.owner == r.owner
                && receipt.admin == identity::file_id(&admin)?
                && hex(&receipt.head, r.repo.oid.len())
                && receipt.old != receipt.next,
            "unknown"
        );
        validate_path(&receipt.path)?;
        let index = optional_stamp(&admin, INDEX)?.context("unknown")?;
        let lock = optional_stamp(&admin, LOCK)?;
        if index == receipt.next && lock.is_none() {
            admin.sync_all()?;
            return Ok(Outcome::Applied);
        }
        ensure!(index == receipt.old, "unknown");
        if let Some(lock) = lock {
            ensure!(lock == receipt.next, "unknown");
            recycle::unlink(&admin, LOCK)?;
        }
        Ok(Outcome::NotApplied)
    }

    #[cfg(test)]
    thread_local! {
        pub(in super::super) static INTERRUPT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    }

    fn interrupt(_point: &str) -> Result<()> {
        #[cfg(test)]
        ensure!(
            INTERRUPT.with(|point| point.get()) != _point,
            "injected interruption"
        );
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(super) use linux::INTERRUPT;
