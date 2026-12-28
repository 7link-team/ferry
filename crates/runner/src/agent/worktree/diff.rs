use super::*;
use sha2::{Digest, Sha256};
const LIMIT: usize = 1024 * 1024;
const FILE_LIMIT: usize = 256 * 1024;
const MAX_FILES: usize = 200;
/// Read path evidence without writing a tree or generating patches.
pub(super) fn status(r: &Record) -> Result<Response> {
    use std::io::Read;
    let head = r.verify()?;
    let index_path = r.admin()?.join("index");
    let mut file = identity::open(&index_path)?;
    let modified = file.metadata()?.modified()?;
    let mut index = Vec::new();
    file.read_to_end(&mut index)?;
    let git = git::ResultGit::new(r, &head)?;
    let copy = git.copy_index(&index, modified)?;
    let paths = |args: &[&str], unmerged| {
        git.read(&copy, args, Some(w::STATUS_BYTE_LIMIT))
            .and_then(|(bytes, clipped)| status_paths(&bytes, clipped, unmerged))
            .unwrap_or(w::StatusPaths::Unknown)
    };
    let conflicts = paths(&["ls-files", "--unmerged", "-z"], true);
    let mut staged_args = diff_args(&["--cached", &head]);
    staged_args.extend(["--diff-filter=u", "--name-only", "-z", "--"]);
    let staged = paths(&staged_args, false);
    let untracked = paths(&["ls-files", "--others", "--exclude-standard", "-z"], false);
    ensure!(
        r.verify()? == head && identity::read(&index_path)? == index,
        w::STALE_PREVIEW
    );
    Ok(Response {
        head_oid: Some(head),
        worktree_status: Some(w::WorktreeStatus {
            conflicts,
            staged,
            untracked,
        }),
        ..Default::default()
    })
}

fn status_paths(bytes: &[u8], clipped: bool, unmerged: bool) -> Result<w::StatusPaths> {
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for record in bytes.split_inclusive(|b| *b == 0) {
        let Some(record) = record.strip_suffix(b"\0") else {
            ensure!(clipped, "failed");
            break;
        };
        let record = std::str::from_utf8(record)?;
        let path = if unmerged {
            record.split_once('\t').context("failed")?.1
        } else {
            record
        };
        identity::valid_name(path)?;
        ensure!(
            path.len() <= 4096 && !path.chars().any(char::is_control),
            "unsafe"
        );
        if seen.insert(path) {
            if paths.len() == w::STATUS_PATH_LIMIT {
                return Ok(w::StatusPaths::Truncated { paths });
            }
            paths.push(path.to_owned());
        }
    }
    Ok(if clipped {
        w::StatusPaths::Truncated { paths }
    } else {
        w::StatusPaths::Complete { paths }
    })
}

pub(super) fn evidence_token(token: &str) -> String {
    format!("{}{}", w::EVIDENCE_INDEX_PREFIX, w::digest(&json!(token)))
}

pub(super) fn snapshot(r: &Record, head: &str) -> Result<(String, String)> {
    let index = identity::read(&r.admin()?.join("index"))?;
    snapshot_from(r, head, &index)
}
fn snapshot_from(r: &Record, head: &str, index: &[u8]) -> Result<(String, String)> {
    ensure!(git::git(r, &["ls-files", "-u", "-z"])?.is_empty(), "unsafe");
    let tree = git::write_tree(r, index)?;
    git::manifest(r, &tree)?;
    let token = w::digest(&json!([
        r.owner.tree,
        head,
        format!("{:x}", Sha256::digest(index)),
        tree
    ]));
    Ok((token, tree))
}
pub(super) fn preview(r: &Record) -> Result<Response> {
    preview_with(r, || {})
}
pub(super) fn preview_with(r: &Record, before_recheck: impl FnOnce()) -> Result<Response> {
    preview_using(r, before_recheck, legacy_files)
}
pub(super) fn evidence_preview(r: &Record) -> Result<Response> {
    preview_using(
        r,
        || {},
        |r, index, response| evidence_files(r, index, response, false),
    )
}
pub(super) fn staged_preview(r: &Record) -> Result<Response> {
    preview_using(
        r,
        || {},
        |r, index, response| evidence_files(r, index, response, true),
    )
}
fn preview_using(
    r: &Record,
    before_recheck: impl FnOnce(),
    files: impl FnOnce(&Record, &Path, &mut Response) -> Result<()>,
) -> Result<Response> {
    r.registration()?;
    identity::plain(&r.target)?;
    identity::plain(&r.repo.common)?;
    let head = r.verify()?;
    // Even with GIT_OPTIONAL_LOCKS=0, diff can refresh stat-only entries
    // after a partial add. Keep that refresh (it filters false changes) on
    // a private index with the original timestamp for Git's racy-file check.
    use std::io::Read;
    let mut file = identity::open(&r.admin()?.join("index"))?;
    let modified = file.metadata()?.modified()?;
    let mut index = Vec::new();
    file.read_to_end(&mut index)?;
    let (token, _) = snapshot_from(r, &head, &index)?;
    let copy = git::index_copy(r, &index)?;
    copy.as_file().set_modified(modified)?;
    let mut response = Response {
        head_oid: Some(head.clone()),
        index_token: Some(token.clone()),
        files: Some(vec![]),
        truncated: Some(false),
        ..Default::default()
    };
    files(r, copy.path(), &mut response)?;
    before_recheck();
    ensure!(
        r.verify()? == head && snapshot(r, &head)?.0 == token,
        w::STALE_PREVIEW
    );
    Ok(response)
}
fn diff_args<'a>(range: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        "--ignore-submodules=none",
    ];
    args.extend_from_slice(range);
    args
}
fn legacy_files(r: &Record, index: &Path, response: &mut Response) -> Result<()> {
    let read = |args: &[&str]| git::indexed(r, index, args);
    let head = response.head_oid.clone().context("failed")?;
    'groups: for (kind, range) in [
        ("cumulative", vec![r.repo.oid.as_str(), head.as_str()]),
        ("staged", vec!["--cached", head.as_str()]),
        ("unstaged", vec![]),
        ("untracked", vec![]),
    ] {
        let untracked = kind == "untracked";
        let args = diff_args(&range);
        let list = if untracked {
            read(&["ls-files", "-z", "--others", "--exclude-standard"])?
        } else {
            let mut names = args.clone();
            names.extend(["--name-only", "-z", "--"]);
            read(&names)?
        };
        for name in std::str::from_utf8(&list)?.split_terminator('\0') {
            identity::valid_name(name)?;
            if response.files.as_ref().unwrap().len() >= MAX_FILES {
                response.truncated = Some(true);
                break 'groups;
            }
            let (binary, patch) = if untracked {
                let content = identity::read(&r.target.join(name))?;
                (
                    content.iter().take(8000).any(|b| *b == 0)
                        || std::str::from_utf8(&content).is_err(),
                    None,
                )
            } else {
                let mut one = args.clone();
                one.extend(["--", name]);
                let bytes = read(&one)?;
                match String::from_utf8(bytes) {
                    Ok(p) if !p.lines().any(|l| l.starts_with("Binary files ")) => (false, Some(p)),
                    _ => (true, None),
                }
            };
            response.files.as_mut().unwrap().push(w::FileChange {
                path: name.into(),
                kind: kind.into(),
                binary,
                patch,
                size_bytes: None,
                omitted: None,
            });
            if serde_json::to_vec(&response)?.len() > LIMIT - 512 {
                response.files.as_mut().unwrap().pop();
                response.truncated = Some(true);
                break 'groups;
            }
        }
    }
    Ok(())
}

fn evidence_files(
    r: &Record,
    index: &Path,
    response: &mut Response,
    staged_only: bool,
) -> Result<()> {
    let head = response.head_oid.clone().context("failed")?;
    let token = response.index_token.as_deref().context("failed")?;
    response.index_token = Some(evidence_token(token));
    response.staged_complete = Some(false);
    let groups: [(&str, &[&str]); 4] = [
        ("staged", &["--cached", &head]),
        ("cumulative", &[&r.repo.oid, &head]),
        ("unstaged", &[]),
        ("untracked", &[]),
    ];
    // Reserve room for paths before spending any of the response on patches.
    for (kind, range) in groups {
        let untracked = kind == "untracked";
        let mut args = diff_args(range);
        args.extend(["--raw", "--no-abbrev", "-z", "--"]);
        let (list, clipped) = git::indexed_limited(
            r,
            index,
            if untracked {
                &["ls-files", "-z", "--others", "--exclude-standard"]
            } else {
                &args
            },
            LIMIT,
        )?;
        let mut fields = list.split_inclusive(|byte| *byte == 0);
        let mut complete = !clipped;
        while let Some(first) = fields.next() {
            let (header, name) = if untracked {
                (None, first)
            } else if let Some(name) = fields.next() {
                (Some(first), name)
            } else {
                ensure!(clipped, "unsafe");
                break;
            };
            let Some(name) = name.strip_suffix(&[0]) else {
                ensure!(clipped, "unsafe");
                break;
            };
            let name = std::str::from_utf8(name)?;
            identity::valid_name(name)?;
            if response.files.as_ref().unwrap().len() == MAX_FILES {
                complete = false;
                break;
            }
            let size = file_size(r, index, kind, header, name)?;
            response.files.as_mut().unwrap().push(w::FileChange {
                path: name.into(),
                kind: kind.into(),
                binary: false,
                patch: None,
                size_bytes: Some(size),
                omitted: if size > FILE_LIMIT as u64 {
                    Some(w::Omission::FileLimit)
                } else if !untracked {
                    Some(w::Omission::ResponseLimit)
                } else {
                    None
                },
            });
            if serde_json::to_vec(response)?.len() > LIMIT - 512 {
                response.files.as_mut().unwrap().pop();
                complete = false;
                break;
            }
        }
        if !complete {
            response.truncated = Some(true);
        }
        if kind == "staged" {
            response.staged_complete = Some(complete);
            if staged_only {
                return Ok(());
            }
        }
        if response.files.as_ref().unwrap().len() == MAX_FILES && !complete {
            break;
        }
    }

    for (kind, range) in groups {
        let args = diff_args(range);
        for i in 0..response.files.as_ref().unwrap().len() {
            let f = &mut response.files.as_mut().unwrap()[i];
            if f.kind != kind || f.omitted == Some(w::Omission::FileLimit) {
                continue;
            }
            if kind == "untracked" {
                let mut content = Vec::new();
                use std::io::Read;
                let mut file = identity::beneath(&r.target, &r.target.join(&f.path))?;
                (&mut file)
                    .take(FILE_LIMIT as u64 + 1)
                    .read_to_end(&mut content)?;
                f.size_bytes = Some(file.metadata()?.len());
                if content.len() > FILE_LIMIT {
                    f.omitted = Some(w::Omission::FileLimit);
                } else {
                    f.binary = content.iter().take(8000).any(|b| *b == 0)
                        || std::str::from_utf8(&content).is_err();
                }
                continue;
            }
            let mut one = args.clone();
            one.extend(["--", &f.path]);
            let (bytes, clipped) = git::indexed_limited(r, index, &one, FILE_LIMIT)?;
            if clipped {
                f.omitted = Some(w::Omission::FileLimit);
                continue;
            }
            f.omitted = None;
            match String::from_utf8(bytes) {
                Ok(p) if !p.lines().any(|l| l.starts_with("Binary files ")) => f.patch = Some(p),
                _ => f.binary = true,
            }
            if serde_json::to_vec(response)?.len() > LIMIT - 512 {
                let f = &mut response.files.as_mut().unwrap()[i];
                f.patch = None;
                f.omitted = Some(w::Omission::ResponseLimit);
            }
        }
    }
    Ok(())
}

// Use the larger side, so a deletion or replacement of a large blob also
// avoids asking Git to render it. A zero object ID has no stored blob.
fn file_size(
    r: &Record,
    index: &Path,
    kind: &str,
    header: Option<&[u8]>,
    name: &str,
) -> Result<u64> {
    let mut size = 0;
    let mut working = kind == "untracked";
    if let Some(header) = header {
        let mut fields = std::str::from_utf8(header)?.split_ascii_whitespace();
        fields.next().context("unsafe")?;
        let new_mode = fields.next().context("unsafe")?;
        for oid in fields.by_ref().take(2) {
            ensure!(hex(oid, r.repo.oid.len()), "unsafe");
            if oid.bytes().any(|b| b != b'0') {
                let (out, clipped) = git::indexed_limited(r, index, &["cat-file", "-s", oid], 32)?;
                ensure!(!clipped, "unsafe");
                size = size.max(git::text(out)?.parse()?);
            }
        }
        // The tree holds no links or submodules: they were refused above.
        working = kind == "unstaged" && new_mode != "000000";
    }
    if working {
        let file = identity::beneath(&r.target, &r.target.join(name))?;
        let meta = file.metadata()?;
        ensure!(meta.is_file(), "unsafe");
        size = size.max(meta.len());
    }
    Ok(size)
}

pub(super) fn result_preview(r: &Record, before_recheck: impl FnOnce()) -> Result<Response> {
    r.registration()?;
    identity::plain(&r.repo.common)?;
    let head = r.verify()?;
    git::manifest(r, &r.repo.oid)?;
    git::manifest(r, &head)?;
    let real_index = r.admin()?.join("index");
    use std::io::Read;
    let mut file = identity::open(&real_index)?;
    let modified = file.metadata()?.modified()?;
    let mut index = Vec::new();
    file.read_to_end(&mut index)?;
    let git = git::ResultGit::new(r, &head)?;
    let (result_oid, large) = result_tree(r, &git, &index, modified, "first")?;
    let result = result_files(r, &git, &result_oid, &large)?;
    before_recheck();

    let unchanged = || -> Result<bool> {
        if r.verify()? != head || identity::read(&real_index)? != index {
            return Ok(false);
        }
        let (rechecked, _) = result_tree(r, &git, &index, modified, "recheck")?;
        Ok(rechecked == result_oid && identity::read(&real_index)? == index && r.verify()? == head)
    };
    ensure!(unchanged().unwrap_or(false), w::STALE_PREVIEW);
    Ok(Response {
        head_oid: Some(head),
        result_diff: Some(result),
        ..Default::default()
    })
}

fn result_tree(
    r: &Record,
    git: &git::ResultGit<'_>,
    real_index: &[u8],
    modified: std::time::SystemTime,
    name: &str,
) -> Result<(String, LargeFiles)> {
    use std::{collections::HashSet, io::Write};

    identity::scan(&r.target, &r.target, true)?;
    let source = git.copy_index(real_index, modified)?;
    let (tracked, _) = git.read(&source, &["ls-files", "-z", "-v", "--stage"], None)?;
    let mut tracked_entries = Vec::new();
    for entry in std::str::from_utf8(&tracked)?.split_terminator('\0') {
        let (header, path) = entry.split_once('\t').context("unsafe")?;
        identity::valid_name(path)?;
        let mut fields = header.split_ascii_whitespace();
        let flag = fields.next().context("unsafe")?;
        let mode = fields.next().context("unsafe")?;
        let oid = fields.next().context("unsafe")?;
        ensure!(
            matches!(mode, "100644" | "100755")
                && hex(oid, r.repo.oid.len())
                && fields.next() == Some("0")
                && fields.next().is_none(),
            "unsafe"
        );
        tracked_entries.push((path, flag, mode, oid));
    }
    let (filemode, _) = git.read(
        &source,
        &["config", "--bool", "--default=true", "core.filemode"],
        None,
    )?;
    let trust_executable_bit = git::text(filemode)? == "true";
    let dirty = git.changed_files(&source, trust_executable_bit)?;
    let mut dirty_records = std::str::from_utf8(&dirty)?.split_terminator('\0');
    let mut changed = HashSet::new();
    while let Some(header) = dirty_records.next() {
        ensure!(header.starts_with(':'), "unsafe");
        changed.insert(dirty_records.next().context("unsafe")?);
    }
    let (untracked, _) = git.read(
        &source,
        &["ls-files", "-z", "--others", "--exclude-standard"],
        None,
    )?;
    let mut entries = Vec::new();
    let mut candidates = Vec::new();
    let index = git.path().join(name);
    for (path, flag, mode, oid) in tracked_entries {
        if changed.contains(path) || matches!(flag, "h" | "s" | "S") {
            candidates.push((path, mode));
        } else {
            write!(entries, "{mode} {oid}\t{path}\0")?;
        }
    }
    for path in std::str::from_utf8(&untracked)?.split_terminator('\0') {
        identity::valid_name(path)?;
        candidates.push((path, "100644"));
    }
    let mut large = LargeFiles::new();
    // Limit simultaneous open handles even when the whole tree changed.
    for batch in candidates.chunks(32) {
        let (mut shown, mut too_large) = (Vec::new(), Vec::new());
        for &(path, mode) in batch {
            if let Some(input) = open_result_file(r, path, mode, trust_executable_bit)? {
                if input.stat.len() > FILE_LIMIT as u64 {
                    too_large.push((path, input));
                } else {
                    shown.push((path, input));
                }
            }
        }
        // A file without a patch only gives its id: copying it could fill the disk.
        for (files, store) in [(shown, true), (too_large, false)] {
            if files.is_empty() {
                continue;
            }
            // Changed files can show their raw content, including line endings or
            // content normally cleaned by Git. No repository filter is run.
            let output =
                git.hash_files(&index, files.iter().map(|(_, input)| &input.file), store)?;
            let mut oids = output.lines();
            for (path, ResultInput { file, stat, mode }) in files {
                let oid = oids
                    .next()
                    .filter(|oid| hex(oid, r.repo.oid.len()))
                    .context("unsafe")?;
                if !store {
                    use std::io::Read;
                    let mut start = Vec::new();
                    (&file).take(FILE_LIMIT as u64).read_to_end(&mut start)?;
                    let (binary, non_utf8) = not_text(&start, true);
                    large.insert(oid.into(), binary || non_utf8);
                }
                let after = file.metadata()?;
                ensure!(
                    after.modified()? == stat.modified()? && after.len() == stat.len(),
                    w::STALE_PREVIEW
                );
                write!(entries, "{mode} {oid}\t{path}\0")?;
            }
            ensure!(oids.next().is_none(), "unsafe");
        }
    }
    git.update_index(&index, &entries)?;
    let oid = git::text(git.read(&index, &["write-tree", "--missing-ok"], None)?.0)?;
    ensure!(hex(&oid, r.repo.oid.len()), "unsafe");
    let (manifest, _) = git.read(&index, &["ls-tree", "-rz", "--full-tree", &oid], None)?;
    git::parse_manifest(&manifest)?;
    Ok((oid, large))
}

/// Object ids of files over the limit that were not stored, and whether they are binary.
type LargeFiles = std::collections::HashMap<String, bool>;

/// Whether the bytes hold a NUL near the start, and whether they are not UTF-8.
fn not_text(bytes: &[u8], clipped: bool) -> (bool, bool) {
    (
        bytes.iter().take(8000).any(|b| *b == 0),
        std::str::from_utf8(bytes).is_err_and(|e| !clipped || e.error_len().is_some()),
    )
}

struct ResultInput<'a> {
    file: fs::File,
    stat: fs::Metadata,
    mode: &'a str,
}

fn open_result_file<'a>(
    r: &Record,
    path: &str,
    index_mode: &'a str,
    trust_executable_bit: bool,
) -> Result<Option<ResultInput<'a>>> {
    use std::io::ErrorKind;

    let absolute = r.target.join(path);
    match fs::symlink_metadata(&absolute) {
        Ok(meta) if meta.is_dir() => return Ok(None), // A directory replaced the file.
        Ok(meta) => ensure!(meta.is_file(), "unsafe"),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let file = identity::beneath(&r.target, &absolute)?;
    let stat = file.metadata()?;
    ensure!(stat.is_file(), "unsafe");
    let mode = if trust_executable_bit {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if stat.permissions().mode() & 0o100 == 0 {
                "100644"
            } else {
                "100755"
            }
        }
        #[cfg(not(unix))]
        index_mode
    } else {
        index_mode
    };
    Ok(Some(ResultInput { file, stat, mode }))
}

fn result_files(
    r: &Record,
    git: &git::ResultGit<'_>,
    oid: &str,
    large: &LargeFiles,
) -> Result<w::ResultDiff> {
    let index = git.path().join("first");
    let base = &r.repo.oid;
    let args = diff_args(&[base, oid]);
    let mut list_args = args.clone();
    list_args.extend(["--raw", "--no-abbrev", "-z", "--"]);
    let (list, clipped) = git.read(&index, &list_args, Some(LIMIT))?;
    let mut result = w::ResultDiff {
        base_oid: base.clone(),
        result_oid: oid.into(),
        files: vec![],
        truncated: clipped,
    };
    let mut blobs = Vec::new();
    let mut records = list.split_inclusive(|b| *b == 0);
    while let Some(header) = records.next() {
        let path = records.next().and_then(|x| x.strip_suffix(&[0]));
        let Some((header, path)) = header.strip_suffix(&[0]).zip(path) else {
            ensure!(clipped, "unsafe");
            break;
        };
        if result.files.len() == MAX_FILES {
            result.truncated = true;
            break;
        }
        let path = std::str::from_utf8(path)?;
        identity::valid_name(path)?;
        let fields: Vec<_> = std::str::from_utf8(header)?
            .split_ascii_whitespace()
            .collect();
        let [_, _, old, new, status] = fields.as_slice() else {
            bail!("unsafe");
        };
        ensure!(hex(old, base.len()) && hex(new, base.len()), "unsafe");
        let status = match *status {
            "A" => w::FileStatus::Added,
            "M" => w::FileStatus::Modified,
            "D" => w::FileStatus::Deleted,
            _ => bail!("unsafe"),
        };
        result.files.push(w::ResultFile {
            path: path.into(),
            status,
            binary: false,
            patch: None,
            omitted: Some(w::ResultOmission::ResponseLimit),
        });
        if serde_json::to_vec(&result)?.len() > LIMIT - 512 {
            result.files.pop();
            result.truncated = true;
            break;
        }
        blobs.push([*old, *new]);
    }

    for (i, sides) in blobs.into_iter().enumerate() {
        let file = &mut result.files[i];
        let mut omission = None;
        for blob in sides.into_iter().filter(|id| id.bytes().any(|b| b != b'0')) {
            if let Some(&binary) = large.get(blob) {
                file.binary |= binary;
                omission = Some(w::ResultOmission::FileLimit);
                continue;
            }
            let (bytes, clipped) =
                git.read(&index, &["cat-file", "blob", blob], Some(FILE_LIMIT))?;
            let (binary, non_utf8) = not_text(&bytes, clipped);
            file.binary |= binary || non_utf8;
            if clipped {
                omission = Some(w::ResultOmission::FileLimit);
            } else if binary {
                omission.get_or_insert(w::ResultOmission::Binary);
            } else if non_utf8 {
                omission.get_or_insert(w::ResultOmission::NonUtf8);
            }
        }
        file.omitted = omission;
        if file.omitted.is_some() {
            continue;
        }
        let mut one = args.clone();
        let path = format!(":(literal){}", file.path);
        let descendants = format!(":(exclude,literal){}/", file.path);
        one.extend(["--", &path, &descendants]);
        let (bytes, clipped) = git.read(&index, &one, Some(FILE_LIMIT))?;
        if clipped {
            file.omitted = Some(w::ResultOmission::FileLimit);
            continue;
        }
        let patch = String::from_utf8(bytes)?;
        file.patch = Some(patch);
        if serde_json::to_vec(&result)?.len() > LIMIT - 512 {
            result.files[i].patch = None;
            result.files[i].omitted = Some(w::ResultOmission::ResponseLimit);
            result.truncated = true;
        }
    }
    Ok(result)
}
