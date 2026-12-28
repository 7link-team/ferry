use super::*;
pub(super) fn list(repo: &Repo) -> Result<String> {
    text(run_at(
        &repo.root,
        &repo.common,
        &["worktree", "list", "--porcelain", "-z"],
        None,
        None,
        None,
    )?)
}
pub(super) fn at(r: &Record, path: &Path, args: &[&str]) -> Result<String> {
    text(run_at(path, &r.repo.common, args, None, None, None)?)
}
pub(super) fn branch(repo: &Repo, reference: &str) -> Result<String> {
    if safe_config(&repo.common)? {
        // refs/heads is a sentinel file in a reftable repository.
        let logs = text(run_at(
            &repo.root,
            &repo.common,
            &["reflog", "list"],
            None,
            None,
            None,
        )?)?;
        ensure!(!logs.lines().any(|name| name == reference), "protected");
    } else {
        ensure!(
            identity::absent(&repo.common.join(reference))?
                && identity::absent(&repo.common.join("logs").join(reference))?,
            "protected"
        );
    }
    text(run_at(
        &repo.root,
        &repo.common,
        &["for-each-ref", "--format=%(refname)", reference],
        None,
        None,
        None,
    )?)
}
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
};

// Validate the complete local configuration before invoking Git. Only an
// explicit storage extension changes how we interpret HEAD and reflogs.
pub(super) fn safe_config(common: &Path) -> Result<bool> {
    let mut table = false;
    identity::id(common)?;
    for file in [
        "objects/info/alternates",
        "objects/info/http-alternates",
        "info/attributes",
        "info/grafts",
        "config.worktree",
        "shallow",
    ] {
        ensure!(identity::absent(&common.join(file))?, "unsafe");
    }
    identity::beneath(common, &common.join("config"))?;
    let bytes = identity::read(&common.join("config"))?;
    let mut section = String::new();
    for line in std::str::from_utf8(&bytes)?.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        ensure!(!line.contains(['\\', '\0']), "unsafe");
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_ascii_lowercase();
            ensure!(
                matches!(section.as_str(), "core" | "user" | "extensions")
                    || section.starts_with("remote \"")
                    || section.starts_with("submodule \"")
                    || section.starts_with("branch \""),
                "unsafe"
            );
            continue;
        }
        let (k, v) = line.split_once('=').context("unsafe")?;
        let key = k.trim().to_ascii_lowercase();
        let value = v.trim().to_ascii_lowercase();
        ensure!(
            match section.as_str() {
                "core" => match key.as_str() {
                    "repositoryformatversion" => matches!(value.as_str(), "0" | "1"),
                    "bare" => {
                        ensure!(value != "true", "bare");
                        value == "false"
                    }
                    "filemode" | "logallrefupdates" => matches!(value.as_str(), "true" | "false"),
                    "ignorecase" | "autocrlf" | "sparsecheckout" => value == "false",
                    _ => false,
                },
                "extensions" if key == "refstorage" && value == "reftable" => {
                    table = true;
                    true
                }
                "extensions" => key == "objectformat" && value == "sha256",
                s if s.starts_with("submodule ") =>
                    key == "url" || (key == "active" && matches!(value.as_str(), "true" | "false")),
                "user" => matches!(key.as_str(), "name" | "email"),
                s if s.starts_with("remote ") =>
                    matches!(key.as_str(), "url" | "fetch" | "pushurl"),
                s if s.starts_with("branch ") => matches!(key.as_str(), "remote" | "merge"),
                _ => false,
            },
            "unsafe"
        );
    }
    Ok(table)
}

pub(super) fn check_head(r: &Record) -> Result<()> {
    let admin = r.admin()?;
    if safe_config(&r.repo.common)? {
        // The on-disk HEAD is a placeholder. Address the original admin
        // directly, including while its backlink still names the old root.
        let dir = format!("--git-dir={}", admin.to_str().context("unsafe")?);
        ensure!(
            source(r, &[&dir, "symbolic-ref", "--no-recurse", "HEAD"])? == r.reference(),
            "mismatch"
        );
    } else {
        ensure!(
            identity::read(&admin.join("HEAD"))? == format!("ref: {}\n", r.reference()).as_bytes(),
            "mismatch"
        );
    }
    Ok(())
}
// Never LOCK_UN this description. Even after wait(), a descendant may
// still hold it. A local reservation cannot be passed to inherit().
pub(super) struct Writer(fs::File);
pub(super) fn inherit(command: &mut Command, file: &Writer) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // The child holds the same flock across exec.
        inherit_fds(command, vec![file.0.as_raw_fd()]);
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (command, &file.0);
        bail!("unsupported")
    }
}

#[cfg(target_os = "linux")]
fn inherit_fds(command: &mut Command, fds: Vec<std::os::fd::RawFd>) {
    use std::os::unix::process::CommandExt;

    // SAFETY: fcntl runs only in the child and is async-signal-safe. Callers
    // keep the owning files open until the child inherits them.
    unsafe {
        command.pre_exec(move || {
            for &fd in &fds {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}
pub(super) fn writer(r: &Record) -> Result<Writer> {
    Ok(Writer(identity::writer_file(r.state()?, &r.repo.identity)?))
}
pub(super) fn reserve_writer(r: &Record) -> Result<DirectoryLock> {
    Ok(DirectoryLock(identity::writer_file(
        r.state()?,
        &r.repo.identity,
    )?))
}
fn run_at(
    cwd: &Path,
    common: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    index: Option<&Path>,
    guard: Option<&Writer>,
) -> Result<Vec<u8>> {
    Ok(run_at_limited(cwd, common, args, input, index, guard, None)?.0)
}
fn run_at_limited(
    cwd: &Path,
    common: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    index: Option<&Path>,
    guard: Option<&Writer>,
    limit: Option<usize>,
) -> Result<(Vec<u8>, bool)> {
    let child = spawn_at(cwd, common, args, input.is_some(), index, guard)?;
    collect(child, input, limit)
}
fn collect(
    mut child: Child,
    input: Option<&[u8]>,
    limit: Option<usize>,
) -> Result<(Vec<u8>, bool)> {
    if let Some(limit) = limit {
        let mut bytes = Vec::new();
        let result = child
            .stdout
            .take()
            .context("failed")?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes);
        let clipped = bytes.len() > limit;
        if clipped || result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        result?;
        ensure!(clipped || status.success(), "failed");
        bytes.truncate(limit);
        return Ok((bytes, clipped));
    }
    let written = if let Some(data) = input {
        child.stdin.take().context("failed")?.write_all(data)
    } else {
        Ok(())
    };
    let out = child.wait_with_output()?;
    written?;
    ensure!(out.status.success(), "failed");
    Ok((out.stdout, false))
}
fn spawn_at(
    cwd: &Path,
    common: &Path,
    args: &[&str],
    input: bool,
    index: Option<&Path>,
    guard: Option<&Writer>,
) -> Result<Child> {
    let mut command = command_at(cwd, common, args, input, index)?;
    if matches!(
        args.first().copied(),
        Some("update-ref" | "checkout-index" | "read-tree" | "write-tree")
    ) || args.starts_with(&["worktree", "add"])
        || args.contains(&"-w")
    {
        inherit(&mut command, guard.context("unsafe")?)?;
    }
    spawn(&mut command)
}

#[cfg(test)]
thread_local! {
    pub(super) static PROCESSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn spawn(command: &mut Command) -> Result<Child> {
    let child = command.spawn()?;
    #[cfg(test)]
    PROCESSES.with(|count| count.set(count.get() + 1));
    Ok(child)
}
fn command_at(
    cwd: &Path,
    common: &Path,
    args: &[&str],
    input: bool,
    index: Option<&Path>,
) -> Result<Command> {
    safe_config(common)?;
    identity::id(cwd)?;
    let exe = Path::new("/usr/bin/git");
    ensure!(exe.is_file(), "noGit");
    let mut command = Command::new(exe);
    command
        .env_clear()
        .current_dir(cwd)
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_CEILING_DIRECTORIES", cwd.parent().context("unsafe")?)
        .args([
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.allow=never",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "user.useConfigOnly=true",
            "-c",
            "core.logAllRefUpdates=true",
        ])
        .args(args)
        .stdin(if input { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(path) = index {
        command.env("GIT_INDEX_FILE", path);
    }
    Ok(command)
}

/// Git writes here belong to a single result read. The alternate is read-only
/// and all generated indexes and objects are removed with the temporary directory.
pub(super) struct ResultGit<'a> {
    record: &'a Record,
    directory: tempfile::TempDir,
}
const RESULT_DIFF_FILES: &[&str] = &[
    "diff-files",
    "--raw",
    "--no-renames",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=all",
    "-z",
    "--",
];

impl<'a> ResultGit<'a> {
    pub(super) fn new(record: &'a Record, head: &str) -> Result<Self> {
        let directory = tempfile::tempdir_in(record.state()?)?;
        fs::write(directory.path().join("HEAD"), format!("{head}\n"))?;
        fs::create_dir(directory.path().join("refs"))?;
        if head.len() == 64 {
            fs::write(
                directory.path().join("config"),
                "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectformat = sha256\n",
            )?;
        }
        let info = directory.path().join("objects/info");
        fs::create_dir_all(&info)?;
        let real = record.repo.common.join("objects");
        identity::beneath(&record.repo.common, &real)?;
        let real = real.to_str().context("unsafe")?;
        ensure!(!real.contains(['\n', '\r']), "unsafe");
        fs::write(info.join("alternates"), format!("{real}\n"))?;
        Ok(Self { record, directory })
    }

    pub(super) fn path(&self) -> &Path {
        self.directory.path()
    }

    pub(super) fn copy_index(
        &self,
        bytes: &[u8],
        modified: std::time::SystemTime,
    ) -> Result<PathBuf> {
        let admin = self.record.admin()?;
        // Even a read of a split index refreshes its shared base's timestamp.
        // Give Git private copies in its temporary worktree administration dir.
        for entry in fs::read_dir(admin)? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|name| name.strip_prefix("sharedindex."))
                .is_some_and(|oid| hex(oid, self.record.repo.oid.len()))
            {
                let mut source = identity::beneath(admin, &entry.path())?;
                ensure!(source.metadata()?.is_file(), "unsafe");
                let mut copy = fs::File::create(self.path().join(name))?;
                std::io::copy(&mut source, &mut copy)?;
            }
        }
        let index = self.path().join("source-index");
        let mut copy = fs::File::create(&index)?;
        copy.write_all(bytes)?;
        copy.set_modified(modified)?;
        Ok(index)
    }

    pub(super) fn read(
        &self,
        index: &Path,
        args: &[&str],
        limit: Option<usize>,
    ) -> Result<(Vec<u8>, bool)> {
        collect(spawn(&mut self.command(index, args, false)?)?, None, limit)
    }

    pub(super) fn changed_files(&self, index: &Path, filemode: bool) -> Result<Vec<u8>> {
        let mut command = self.command(index, RESULT_DIFF_FILES, false)?;
        // Even a raw diff may read file content to resolve a racy stat match.
        // Keep the repository's filter definitions out of that invocation.
        command
            .env("GIT_COMMON_DIR", self.path())
            .env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_1", "core.fileMode")
            .env(
                "GIT_CONFIG_VALUE_1",
                if filemode { "true" } else { "false" },
            );
        Ok(collect(spawn(&mut command)?, None, None)?.0)
    }

    pub(super) fn update_index(&self, index: &Path, entries: &[u8]) -> Result<()> {
        let args = ["update-index", "-z", "--index-info"];
        collect(
            spawn(&mut self.command(index, &args, true)?)?,
            Some(entries),
            None,
        )?;
        Ok(())
    }

    pub(super) fn hash_files<'b>(
        &self,
        index: &Path,
        files: impl Iterator<Item = &'b fs::File>,
        store: bool,
    ) -> Result<String> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // Git reads only inherited descriptors for already verified inodes.
            let fds: Vec<_> = files.map(AsRawFd::as_raw_fd).collect();
            let paths: Vec<_> = fds.iter().map(|fd| format!("/proc/self/fd/{fd}")).collect();
            let mut args = vec!["hash-object"];
            args.extend(store.then_some("-w"));
            args.extend(["--no-filters", "--"]);
            args.extend(paths.iter().map(String::as_str));
            let mut command = self.command(index, &args, false)?;
            inherit_fds(&mut command, fds);
            text(collect(spawn(&mut command)?, None, None)?.0)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (index, files, store);
            bail!("unsupported")
        }
    }

    fn command(&self, index: &Path, args: &[&str], input: bool) -> Result<Command> {
        ensure!(index.parent() == Some(self.path()), "unsafe");
        // Only the temporary index and object store are writable via these commands.
        ensure!(
            match args {
                ["hash-object", "-w", "--no-filters", "--", paths @ ..]
                | ["hash-object", "--no-filters", "--", paths @ ..] => {
                    !paths.is_empty()
                        && paths.iter().all(|path| {
                            path.strip_prefix("/proc/self/fd/")
                                .is_some_and(|fd| fd.parse::<u32>().is_ok())
                        })
                }
                ["update-index", "-z", "--index-info"]
                | ["write-tree", "--missing-ok"]
                | ["rev-parse", "--shared-index-path"]
                | ["ls-files", ..]
                | ["diff", ..]
                | ["cat-file", ..]
                | ["ls-tree", ..]
                | ["config", "--bool", "--default=true", "core.filemode"] => true,
                _ => args == RESULT_DIFF_FILES,
            },
            "unsafe"
        );
        let mut command = command_at(
            &self.record.target,
            &self.record.repo.common,
            args,
            input,
            Some(index),
        )?;
        command
            .env("GIT_DIR", self.path())
            .env("GIT_COMMON_DIR", &self.record.repo.common)
            .env("GIT_WORK_TREE", &self.record.target)
            .env("GIT_OBJECT_DIRECTORY", self.path().join("objects"))
            .env_remove("GIT_LITERAL_PATHSPECS")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.quotePath")
            .env("GIT_CONFIG_VALUE_0", "false");
        Ok(command)
    }
}
#[cfg(target_os = "linux")]
pub(super) fn publish_index_blob(r: &Record, file: &fs::File, guard: &Writer) -> Result<String> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    let path = format!("/proc/self/fd/{fd}");
    let mut command = command_at(
        &r.target,
        &r.repo.common,
        &["hash-object", "-w", "--no-filters", "--", &path],
        false,
        None,
    )?;
    command
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "core.fsync")
        .env("GIT_CONFIG_VALUE_0", "loose-object")
        .env("GIT_CONFIG_KEY_1", "core.fsyncMethod")
        .env("GIT_CONFIG_VALUE_1", "fsync");
    inherit(&mut command, guard)?;
    inherit_fds(&mut command, vec![fd]);
    text(collect(spawn(&mut command)?, None, None)?.0)
}

pub(super) fn bytes(r: &Record, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
    run_at(&r.target, &r.repo.common, args, input, None, None)
}
pub(super) fn text(bytes: Vec<u8>) -> Result<String> {
    Ok(String::from_utf8(bytes)?.trim_end_matches('\n').to_owned())
}
pub(super) fn git(r: &Record, args: &[&str]) -> Result<String> {
    text(bytes(r, args, None)?)
}
pub(super) fn source(r: &Record, args: &[&str]) -> Result<String> {
    r.repo.verify()?;
    text(run_at(
        &r.repo.root,
        &r.repo.common,
        args,
        None,
        None,
        None,
    )?)
}
pub(super) fn write(
    r: &Record,
    cwd: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    guard: &Writer,
) -> Result<String> {
    r.repo.verify()?;
    text(run_at(cwd, &r.repo.common, args, input, None, Some(guard))?)
}
pub(super) fn write_tree(r: &Record, index: &[u8]) -> Result<String> {
    write_tree_locked(r, index, &writer(r)?)
}
pub(super) fn write_tree_locked(r: &Record, index: &[u8], guard: &Writer) -> Result<String> {
    // write-tree may refresh cache-tree. Never let it touch the real index.
    let copy = index_copy(r, index)?;
    text(run_at(
        &r.target,
        &r.repo.common,
        &["write-tree"],
        None,
        Some(copy.path()),
        Some(guard),
    )?)
}
pub(super) fn index_copy(r: &Record, index: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut copy = tempfile::NamedTempFile::new_in(r.admin()?)?;
    copy.write_all(index)?;
    copy.flush()?;
    Ok(copy)
}
pub(super) fn indexed(r: &Record, index: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run_at(&r.target, &r.repo.common, args, None, Some(index), None)
}
pub(super) fn indexed_limited(
    r: &Record,
    index: &Path,
    args: &[&str],
    limit: usize,
) -> Result<(Vec<u8>, bool)> {
    run_at_limited(
        &r.target,
        &r.repo.common,
        args,
        None,
        Some(index),
        None,
        Some(limit),
    )
}
pub(super) fn discover(state: &Path, cwd: &Path, start: &str) -> Result<Repo> {
    Ok(discover_start(state, cwd, start, false)?.0)
}
pub(super) fn discover_start(
    state: &Path,
    cwd: &Path,
    start: &str,
    with_age: bool,
) -> Result<(Repo, Option<i64>)> {
    ensure!(cwd.is_absolute() && cwd.is_dir(), "missing");
    let source_id = identity::id(cwd)?;
    ensure!(cwd.canonicalize()? == cwd, "unsafe");
    let root = cwd.ancestors().find(|p| p.join(".git").exists()).context(
        if cwd.join("HEAD").exists() {
            "bare"
        } else {
            "notRepo"
        },
    )?;
    identity::beneath(root, cwd)?;
    let common = root.join(".git");
    ensure!(
        !state.starts_with(root)
            && !root.starts_with(state.join("worktrees"))
            && !root.starts_with(state.join("worktree-recycle")),
        "unsafe"
    );
    ensure!(common.is_dir(), "unsupported");
    safe_config(&common)?;
    identity::plain(&common)?;
    let root_id = identity::id(root)?;
    let common_id = identity::id(&common)?;
    let cmd = |args: &[&str]| text(run_at(root, &common, args, None, None, None)?);
    ensure!(
        cmd(&["rev-parse", "--is-bare-repository"])? == "false",
        "bare"
    );
    cmd(&["rev-parse", "--verify", "HEAD^{commit}"]).context("empty")?;
    let len = match cmd(&["rev-parse", "--show-object-format"])?.as_str() {
        "sha1" => 40,
        "sha256" => 64,
        _ => bail!("unsupported"),
    };
    ensure!(start.len() <= 255, "mismatch");
    let oid = if start == "HEAD" || hex(start, len) {
        cmd(&["rev-parse", "--verify", start])?
    } else {
        ensure!(
            start.starts_with("refs/heads/") || start.starts_with("refs/remotes/"),
            "mismatch"
        );
        cmd(&["check-ref-format", start])?;
        cmd(&["show-ref", "--verify", "--hash", start])?
    };
    ensure!(hex(&oid, len), "mismatch");
    let commit_time = if with_age {
        let (out, clipped) = run_at_limited(
            root,
            &common,
            &[
                "log",
                "--no-walk",
                "--no-notes",
                "--no-show-signature",
                "--format=%H %ct",
                &oid,
                "--",
            ],
            None,
            None,
            None,
            Some(128),
        )?;
        let line = text(out)?;
        let (object, timestamp) = line.split_once(' ').context("mismatch")?;
        // A tag can be peeled by log. Only accept the exact commit requested.
        ensure!(!clipped && object == oid, "mismatch");
        timestamp.parse().ok()
    } else {
        ensure!(cmd(&["cat-file", "-t", &oid])? == "commit", "mismatch");
        None
    };
    let relative = cwd.strip_prefix(root)?.to_str().context("unsafe")?;
    if !relative.is_empty() {
        identity::valid_name(relative)?;
        ensure!(
            cmd(&["cat-file", "-t", &format!("{oid}:{relative}")])? == "tree",
            "missing"
        );
    }
    let identity = journal::update(state, |b| {
        let random = b
            .repos
            .entry(w::digest(&json!(common_id)))
            .or_insert_with(|| uuid::Uuid::new_v4().to_string());
        Ok(w::digest(&json!([b.installation_id, common_id, random])))
    })?;
    let repo = Repo {
        root: root.into(),
        source: cwd.into(),
        common,
        root_id,
        source_id,
        common_id,
        identity,
        oid,
    };
    journal::update(state, |b| {
        let key = source_key(&repo.identity, relative, &repo.oid);
        if let Some(old) = b.sources.get(&key) {
            old.verify()?;
            ensure!(
                old.source == repo.source && old.common_id == repo.common_id,
                "mismatch"
            );
        }
        b.sources.insert(key, repo.clone());
        Ok(())
    })?;
    Ok((repo, commit_time))
}
pub(super) fn source_key(identity: &str, relative: &str, oid: &str) -> String {
    w::digest(&json!([identity, relative, oid]))
}
pub(super) fn refs(repo: &Repo) -> Result<Vec<w::Reference>> {
    let out = text(run_at(
        &repo.root,
        &repo.common,
        &[
            "for-each-ref",
            "--count=200",
            "--format=%(refname) %(objectname) %(objecttype)",
            "refs/heads/",
            "refs/remotes/",
        ],
        None,
        None,
        None,
    )?)?;
    let mut refs = Vec::new();
    for line in out.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(name), Some(oid), Some("commit")) =
            (fields.next(), fields.next(), fields.next())
            && name.len() <= 255
        {
            refs.push(w::Reference {
                name: name.into(),
                oid: oid.into(),
            });
        }
    }
    Ok(refs)
}
pub(super) fn search_refs(
    repo: &Repo,
    query: &str,
    start_ref: Option<&str>,
) -> Result<(Vec<w::Reference>, w::BaseInfo)> {
    ensure!(w::valid_ref_search(query), "mismatch");
    repo.verify()?;
    let mut child = spawn_at(
        &repo.root,
        &repo.common,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(HEAD)%00%(symref)",
            "refs/heads/",
            "refs/remotes/",
        ],
        false,
        None,
        None,
    )?;
    let mut stdout = BufReader::new(child.stdout.take().context("failed")?);
    let mut exact = Vec::new();
    let mut partial = Vec::new();
    let mut truncated = false;
    let mut current_ref = None;
    let mut current_is_start = false;
    let mut remote_default = None;
    let mut ambiguous_default = false;
    let read = (|| -> std::io::Result<()> {
        let mut row = Vec::new();
        loop {
            row.clear();
            if (&mut stdout).take(1024).read_until(b'\n', &mut row)? == 0 {
                return Ok(());
            }
            let Some(line) = row.strip_suffix(b"\n") else {
                stdout.skip_until(b'\n')?;
                continue;
            };
            let Ok(line) = std::str::from_utf8(line) else {
                continue;
            };
            let mut fields = line.split('\0');
            let (Some(name), Some(oid), Some("commit"), Some(head), Some(symref)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            let local = name.strip_prefix("refs/heads/");
            let remote = name.strip_prefix("refs/remotes/");
            let Some(short) = local.or(remote) else {
                continue;
            };
            if name.len() > 255 || !hex(oid, repo.oid.len()) {
                continue;
            }
            if local.is_some() && head == "*" {
                current_ref = Some(name.to_owned());
                current_is_start = oid == repo.oid;
            }
            if let Some(remote) = remote.and_then(|r| r.strip_suffix("/HEAD"))
                && let Some(target) = symref.strip_prefix("refs/remotes/")
                && target
                    .strip_prefix(remote)
                    .is_some_and(|r| r.starts_with('/'))
                && symref.len() <= 255
                && symref != name
            {
                ambiguous_default |= remote_default.is_some();
                remote_default = Some((symref.to_owned(), oid.to_owned()));
            }
            let matches = if name == query || short == query {
                &mut exact
            } else if name.contains(query) {
                &mut partial
            } else {
                continue;
            };
            if matches.len() < w::PROBE_REF_LIMIT {
                matches.push(w::Reference {
                    name: name.into(),
                    oid: oid.into(),
                });
            } else {
                truncated = true;
            }
        }
    })();
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    ensure!(status.success(), "failed");

    exact.sort_by_key(|reference| reference.name != query);
    exact.extend(partial);
    truncated |= exact.len() > w::PROBE_REF_LIMIT;
    exact.truncate(w::PROBE_REF_LIMIT);
    // A repository can have multiple remote HEADs and Git gives no priority among them.
    let remote_default = remote_default.filter(|_| !ambiguous_default);
    let behind_default = remote_default.as_ref().and_then(|(_, oid)| {
        start_ref.filter(|start| {
            start.starts_with("refs/heads/") || (*start == "HEAD" && current_is_start)
        })?;
        let (out, clipped) = run_at_limited(
            &repo.root,
            &repo.common,
            &["rev-list", "--max-count=1", oid, "--not", &repo.oid, "--"],
            None,
            None,
            None,
            Some(65),
        )
        .ok()?;
        (!clipped).then_some(!out.is_empty())
    });
    repo.verify()?;
    Ok((
        exact,
        w::BaseInfo {
            refs_truncated: truncated,
            default_ref: remote_default.map(|(name, _)| name),
            current_ref,
            commit_time: None,
            behind_default,
        },
    ))
}

pub(super) fn manifest(r: &Record, oid: &str) -> Result<Vec<(String, String, String)>> {
    let out = run_at(
        &r.repo.root,
        &r.repo.common,
        &["ls-tree", "-rz", "--full-tree", oid],
        None,
        None,
        None,
    )?;
    parse_manifest(&out)
}

pub(super) fn parse_manifest(out: &[u8]) -> Result<Vec<(String, String, String)>> {
    let mut names = BTreeMap::new();
    let mut files = Vec::new();
    for item in std::str::from_utf8(out)?.split_terminator('\0') {
        let (header, name) = item.split_once('\t').context("unsafe")?;
        identity::valid_name(name)?;
        for (at, _) in name.match_indices('/') {
            let directory = &name[..at];
            let existing = names
                .entry(directory.to_lowercase())
                .or_insert((directory, true));
            ensure!(*existing == (directory, true), "unsafe");
        }
        let mut h = header.split_whitespace();
        let mode = h.next().context("unsafe")?;
        ensure!(
            matches!(mode, "100644" | "100755")
                && h.next() == Some("blob")
                && names.insert(name.to_lowercase(), (name, false)).is_none(),
            "unsafe"
        );
        files.push((name.into(), mode.into(), h.next().context("unsafe")?.into()));
    }
    Ok(files)
}
