use super::*;
use git::{bytes, git, text};

pub(super) fn commit(
    j: &Job,
    r: &mut Record,
    head: &str,
    token: &str,
    message: &str,
) -> Result<Evidence> {
    let message = message.trim();
    ensure!(
        (1..=500).contains(&message.chars().count()) && !message.contains('\0'),
        "failed"
    );
    ensure!(r.verify()? == head, w::STALE_PREVIEW);
    // Atomic no-clobber publication and identity-checked unlink on normal return.
    let lock = r.admin()?.join("index.lock");
    let held = fs::File::create_new(&lock).context("busy")?;
    let identity = identity::id(&lock)?;
    let result = (|| {
        let evidence = token.starts_with(w::EVIDENCE_INDEX_PREFIX);
        let p = if evidence {
            diff::staged_preview(r)?
        } else {
            diff::preview(r)?
        };
        ensure!(
            p.staged_complete.unwrap_or(p.truncated == Some(false))
                && p.index_token.as_deref() == Some(token)
                && p.files
                    .context("failed")?
                    .iter()
                    .any(|f| f.kind == "staged"),
            w::STALE_PREVIEW
        );
        let (actual, tree) = diff::snapshot(r, head)?;
        let actual = if evidence {
            diff::evidence_token(&actual)
        } else {
            actual
        };
        ensure!(
            actual == token && git(r, &["rev-parse", "HEAD^{tree}"])? != tree,
            w::STALE_PREVIEW
        );
        let author = git(r, &["var", "GIT_AUTHOR_IDENT"])?;
        let committer = git(r, &["var", "GIT_COMMITTER_IDENT"])?;
        ensure!(
            !author.contains(['\r', '\n']) && !committer.contains(['\r', '\n']),
            "unsafe"
        );
        let data = format!(
            "tree {tree}\nparent {head}\nauthor {author}\ncommitter {committer}\n\n{message}\n"
        );
        let expected = text(bytes(
            r,
            &["hash-object", "-t", "commit", "--stdin"],
            Some(data.as_bytes()),
        )?)?;
        let writer = git::writer(r)?;
        r.pending = Some((head.into(), expected.clone()));
        j.phase("object", r)?;
        ensure!(
            git::write(
                r,
                &r.target,
                &["hash-object", "-w", "-t", "commit", "--stdin"],
                Some(data.as_bytes()),
                &writer
            )? == expected,
            "unknown"
        );
        j.phase("object", r)?;
        drop(writer);
        let _repo = r.repository_lock(&j.state)?;
        ensure!(identity::id(&lock)? == identity, "unknown");
        ensure!(
            r.verify()? == head
                && diff::snapshot(r, head).map(|(value, _)| {
                    if evidence {
                        diff::evidence_token(&value)
                    } else {
                        value
                    }
                })? == token,
            w::STALE_PREVIEW
        );
        let writer = git::writer(r)?;
        j.phase("ref", r)?;
        let msg = format!("worktree commit {}", j.id());
        git::write(
            r,
            &r.target,
            &[
                "update-ref",
                "--no-deref",
                "--create-reflog",
                "-m",
                &msg,
                &r.reference(),
                &expected,
                head,
            ],
            None,
            &writer,
        )
        .context("unknown")?;
        let result = recover(r, j.id()).context("unknown")?;
        r.head = expected;
        j.phase("ref", r)?;
        Ok(result)
    })();
    ensure!(identity::id(&lock)? == identity, "unknown");
    drop(held);
    fs::remove_file(lock)?;
    result
}
pub(super) fn recover(r: &Record, id: &str) -> Result<Evidence> {
    let (old, new) = r.pending.as_ref().context("unknown")?;
    ensure!(
        r.verify()? == *new && git(r, &["rev-parse", &format!("{new}^")])? == *old,
        "unknown"
    );
    if git::safe_config(&r.repo.common)? {
        let reference = r.reference();
        let log = git(
            r,
            &["reflog", "show", "-2", "--format=%H%x00%gs", &reference],
        )?;
        let mut lines = log.lines();
        let receipt = format!("{new}\0worktree commit {id}");
        ensure!(
            lines.next() == Some(receipt.as_str())
                && lines
                    .next()
                    .and_then(|s| s.split_once('\0'))
                    .is_some_and(|(oid, _)| oid == old)
                && git(r, &["rev-parse", "--verify", &format!("{reference}@{{1}}")])? == *old,
            "unknown"
        );
        return Ok(Evidence {
            commit_oid: Some(new.clone()),
            ..Default::default()
        });
    }
    let log = identity::read(&r.repo.common.join("logs").join(r.reference()))?;
    let last = std::str::from_utf8(&log)?
        .lines()
        .last()
        .context("unknown")?;
    ensure!(
        last.starts_with(&format!("{old} {new} "))
            && last.ends_with(&format!("\tworktree commit {id}")),
        "unknown"
    );
    Ok(Evidence {
        commit_oid: Some(new.clone()),
        ..Default::default()
    })
}
