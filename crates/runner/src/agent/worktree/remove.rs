use super::*;
fn absent(state: &Path, owner: &Owner, repo: &Repo) -> Result<()> {
    let path = |name: &str| {
        state
            .join(name)
            .join(&owner.workspace_id)
            .join(&owner.tree.worktree_id)
    };
    let a = path("worktrees");
    let b = path("worktree-recycle");
    for p in [&a, &b] {
        for d in p.ancestors().take(3).skip(1) {
            if !identity::absent(d)? {
                ensure!(identity::beneath(state, d)?.metadata()?.is_dir(), "unsafe");
            }
        }
        ensure!(identity::absent(p)?, "protected");
    }
    recycle::registrations(
        repo,
        &a,
        &b,
        &format!("refs/heads/{}", owner.tree.branch),
        None,
    )
}
pub(super) fn unrecorded(
    state: &Path,
    book: &journal::Ledger,
    owner: &Owner,
    oid: &str,
) -> Result<Evidence> {
    owner.validate()?;
    ensure!(
        owner.installation_id == book.installation_id
            && book.never_created(owner)
            && !book.trees.contains_key(&owner.key()),
        "unknown"
    );
    let repo = book
        .sources
        .get(&git::source_key(
            &owner.tree.repo_identity,
            &owner.tree.relative_dir,
            oid,
        ))
        .context("unknown")?;
    ensure!(
        repo.identity == owner.tree.repo_identity
            && repo.oid == oid
            && repo.root.join(&owner.tree.relative_dir) == repo.source,
        "unknown"
    );
    let _common = identity::lock(state, &repo.identity)?;
    let _writer = identity::lock(state, &format!("git-writer/{}", repo.identity))?;
    for _ in 0..2 {
        absent(state, owner, repo)?;
        ensure!(
            git::branch(repo, &format!("refs/heads/{}", owner.tree.branch))?.is_empty(),
            "protected"
        );
    }
    Ok(Evidence {
        branch_kept: Some(false),
        ..Default::default()
    })
}
pub(super) fn verify_uncreated(r: &Record, book: &journal::Ledger) -> Result<Evidence> {
    ensure!(
        !r.branch_created && r.admin.is_none() && r.root.is_none() && book.never_created(&r.owner),
        "unsafe"
    );
    for _ in 0..2 {
        ensure!(
            identity::id(r.target.parent().context("unsafe")?)? == r.parent,
            "unsafe"
        );
        absent(r.state()?, &r.owner, &r.repo)?;
        ensure!(git::branch(&r.repo, &r.reference())?.is_empty(), "unsafe");
    }
    Ok(Evidence {
        branch_kept: Some(false),
        ..Default::default()
    })
}
pub(super) fn verify(r: &Record, recheck: bool, expected: Option<&str>) -> Result<Evidence> {
    ensure!(recheck && r.branch_created, "unsafe");
    let mut previous = None;
    for _ in 0..2 {
        ensure!(
            identity::id(r.target.parent().context("unsafe")?)? == r.parent,
            "unsafe"
        );
        recycle::verify_parents(r)?;
        absent(r.state()?, &r.owner, &r.repo)?;
        if let Some((admin, _)) = &r.admin {
            ensure!(identity::absent(admin)?, "protected");
        }
        let head = git::source(r, &["show-ref", "--verify", "--hash", &r.reference()])?;
        r.covers(&head)?;
        if let Some(oid) = expected {
            ensure!(hex(oid, head.len()), "unsafe");
            git::source(r, &["merge-base", "--is-ancestor", oid, &head]).context("diverged")?;
        }
        ensure!(
            previous.as_ref().is_none_or(|h| h == &head),
            w::STALE_PREVIEW
        );
        previous = Some(head);
    }
    Ok(Evidence {
        head_oid: previous,
        branch_kept: Some(true),
        ..Default::default()
    })
}
