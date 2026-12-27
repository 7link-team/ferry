use super::*;

pub(super) fn checkout(j: &Job, r: &mut Record) -> Result<()> {
    j.phase("reserve", r)?;
    let files = git::manifest(r, &r.repo.oid)?;
    let lock = r.repository_lock(&j.state)?;
    r.repo.verify()?;
    ensure!(
        identity::absent(&r.target)?
            && identity::id(r.target.parent().context("unsafe")?)? == r.parent,
        "unsafe"
    );
    ensure!(identity::absent(&r.bin()?)?, "occupied");
    let reference = r.reference();
    recycle::registrations(&r.repo, &r.target, &r.bin()?, &reference, None)?;
    ensure!(
        git::source(r, &["for-each-ref", "--format=%(refname)", &reference])?.is_empty(),
        "failed"
    );
    let writer = git::writer(r)?;
    let zero = "0".repeat(r.repo.oid.len());
    let message = format!("worktree create {}", j.id());
    j.phase("branch", r)?;
    git::write(
        r,
        &r.repo.root,
        &[
            "update-ref",
            "--no-deref",
            "--create-reflog",
            "-m",
            &message,
            &reference,
            &r.repo.oid,
            &zero,
        ],
        None,
        &writer,
    )?;
    r.branch_created = true;
    j.phase("branch", r)?;
    ensure!(
        identity::absent(&r.target)?
            && git::source(r, &["show-ref", "--verify", "--hash", &reference])? == r.repo.oid,
        "mismatch"
    );
    j.phase("register", r)?;
    git::write(
        r,
        &r.repo.root,
        &[
            "worktree",
            "add",
            "--no-checkout",
            "--",
            r.target.to_str().context("unsafe")?,
            &r.owner.tree.branch,
        ],
        None,
        &writer,
    )?;
    r.root = Some(identity::id(&r.target)?);
    let pointer = git::text(identity::read(&r.target.join(".git"))?)?;
    let admin = PathBuf::from(pointer.strip_prefix("gitdir: ").context("mismatch")?);
    r.admin = Some((admin.clone(), identity::id(&admin)?));
    r.registration()?;
    recycle::remember_pointers(r)?;
    j.phase("register", r)?;
    drop(lock);
    ensure!(
        fs::read_dir(&r.target)?.count() == 1 && identity::absent(&admin.join("index"))?,
        "unsafe"
    );
    j.phase("checkout", r)?;
    git::write(r, &r.target, &["read-tree", &r.repo.oid], None, &writer)?;
    // Populate index stat data so the first result diff can skip unchanged files.
    git::write(
        r,
        &r.target,
        &["checkout-index", "--all", "--index"],
        None,
        &writer,
    )?;
    r.directory = Some(identity::id(&r.cwd())?);
    verify_files(r, files, &writer)?;
    j.phase("checkout", r)
}
/// Only the final checkout receipt has a cwd identity. A retry may revalidate
/// that receipt, never run checkout again or adopt a different registration.
pub(super) fn resume_checkout(j: &Job, r: &Record, repo: &Repo) -> Result<()> {
    ensure!(
        r.branch_created
            && r.binding.is_none()
            && r.environment.is_none()
            && !r.removed
            && r.directory.is_some()
            && r.repo.identity == repo.identity
            && r.repo.oid == repo.oid
            && r.repo.source == repo.source,
        "unsafe"
    );
    r.repo.verify()?;
    verify_files(r, git::manifest(r, &r.repo.oid)?, &git::writer(r)?)?;
    j.phase("checkout", r)
}
fn verify_files(
    r: &Record,
    files: Vec<(String, String, String)>,
    writer: &git::Writer,
) -> Result<()> {
    ensure!(r.verify()? == r.repo.oid, w::STALE_PREVIEW);
    let index = identity::read(&r.admin()?.join("index"))?;
    ensure!(
        git::write_tree_locked(r, &index, writer)? == git::git(r, &["rev-parse", "HEAD^{tree}"])?,
        w::STALE_PREVIEW
    );
    for (path, mode, oid) in files {
        let file = r.target.join(path);
        let actual = identity::read(&file)?;
        ensure!(
            actual == git::bytes(r, &["cat-file", "blob", &oid], None)?,
            "unsafe"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                (identity::open(&file)?.metadata()?.mode() & 0o111 != 0) == (mode == "100755"),
                "unsafe"
            );
        }
        #[cfg(not(unix))]
        let _ = mode;
    }
    ensure!(r.verify()? == r.repo.oid, w::STALE_PREVIEW);
    Ok(())
}
pub(super) fn recover(r: &Record) -> Result<Evidence> {
    verify_files(r, git::manifest(r, &r.repo.oid)?, &git::writer(r)?)?;
    let binding = r.binding.clone().context("unknown")?;
    r.verify_environment()?;
    Ok(Evidence {
        binding: Some(binding),
        head_oid: Some(r.head.clone()),
        ..Default::default()
    })
}
