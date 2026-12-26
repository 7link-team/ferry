use super::*;
use sha2::{Digest, Sha256};
const LIMIT: usize = 1024 * 1024;
const FILE_LIMIT: usize = 256 * 1024;
const MAX_FILES: usize = 200;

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
        let old_mode = fields.next().context("unsafe")?.trim_start_matches(':');
        let new_mode = fields.next().context("unsafe")?;
        for mode in [old_mode, new_mode] {
            let oid = fields.next().context("unsafe")?;
            ensure!(hex(oid, r.repo.oid.len()), "unsafe");
            // A submodule names a commit of another repository; it has no
            // blob here and its patch is one line.
            if mode != "160000" && oid.bytes().any(|b| b != b'0') {
                let (out, clipped) = git::indexed_limited(r, index, &["cat-file", "-s", oid], 32)?;
                ensure!(!clipped, "unsafe");
                size = size.max(git::text(out)?.parse()?);
            }
        }
        // Only a regular file can be large. Links and submodules cannot be
        // opened as one, and Git prints just their target.
        working = kind == "unstaged" && new_mode.starts_with("100");
    }
    if working {
        let file = identity::beneath(&r.target, &r.target.join(name))?;
        let meta = file.metadata()?;
        ensure!(meta.is_file(), "unsafe");
        size = size.max(meta.len());
    }
    Ok(size)
}
