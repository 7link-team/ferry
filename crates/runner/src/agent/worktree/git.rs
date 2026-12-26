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
    io::{Read, Write},
    process::{Command, Stdio},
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
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let fd = file.0.as_raw_fd();
        // SAFETY: child-only, async-signal-safe. The same open description
        // holds flock across exec and survives loss of the Runner.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (command, &file.0);
        bail!("unsupported")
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
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(path) = index {
        command.env("GIT_INDEX_FILE", path);
    }
    if matches!(
        args.first().copied(),
        Some("update-ref" | "checkout-index" | "read-tree" | "write-tree")
    ) || args.starts_with(&["worktree", "add"])
        || args.contains(&"-w")
    {
        inherit(&mut command, guard.context("unsafe")?)?;
    }
    let mut child = command.spawn()?;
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
    ensure!(
        hex(&oid, len) && cmd(&["cat-file", "-t", &oid])? == "commit",
        "mismatch"
    );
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
    Ok(repo)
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
pub(super) fn manifest(r: &Record, oid: &str) -> Result<Vec<(String, String, String)>> {
    let out = run_at(
        &r.repo.root,
        &r.repo.common,
        &["ls-tree", "-rz", "--full-tree", oid],
        None,
        None,
        None,
    )?;
    let mut names = BTreeMap::new();
    let mut files = Vec::new();
    for item in std::str::from_utf8(&out)?.split_terminator('\0') {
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
