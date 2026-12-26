use super::*;
use sha2::{Digest, Sha256};
const LIMIT: usize = 1024 * 1024;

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
    let read = |args: &[&str]| git::indexed(r, copy.path(), args);
    let mut response = Response {
        head_oid: Some(head.clone()),
        index_token: Some(token.clone()),
        files: Some(vec![]),
        truncated: Some(false),
        ..Default::default()
    };
    'groups: for (kind, range) in [
        ("cumulative", vec![r.repo.oid.as_str(), head.as_str()]),
        ("staged", vec!["--cached", head.as_str()]),
        ("unstaged", vec![]),
        ("untracked", vec![]),
    ] {
        let untracked = kind == "untracked";
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--ignore-submodules=none",
        ];
        args.extend(range);
        let list = if untracked {
            read(&["ls-files", "-z", "--others", "--exclude-standard"])?
        } else {
            let mut names = args.clone();
            names.extend(["--name-only", "-z", "--"]);
            read(&names)?
        };
        for name in std::str::from_utf8(&list)?.split_terminator('\0') {
            identity::valid_name(name)?;
            if response.files.as_ref().unwrap().len() >= 200 {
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
            });
            if serde_json::to_vec(&response)?.len() > LIMIT - 512 {
                response.files.as_mut().unwrap().pop();
                response.truncated = Some(true);
                break 'groups;
            }
        }
    }
    before_recheck();
    ensure!(
        r.verify()? == head && snapshot(r, &head)?.0 == token,
        w::STALE_PREVIEW
    );
    Ok(response)
}
