use super::super::{probe, provision};
use super::*;
use crate::transport::{Socket, next_frame, send};
use ferry_protocol::{Session, resources::ResourcePolicy};
use w::Request;

pub(super) fn error(e: &anyhow::Error) -> &'static str {
    match e.to_string().as_str() {
        "busy" => "busy",
        "missing" => "missing",
        "mismatch" => "mismatch",
        w::STALE_PREVIEW => w::STALE_PREVIEW,
        "unsafe" => "unsafe",
        "occupied" => "occupied",
        "protected" => "protected",
        "cross_volume" => "cross_volume",
        "diverged" => "diverged",
        "unsupported" => "unsupported",
        "empty" => "empty",
        "bare" => "bare",
        "notRepo" => "notRepo",
        "noGit" => "noGit",
        "login_required" => "login_required",
        "binding_changed" => "binding_changed",
        "failed" => "failed",
        _ => "unknown",
    }
}
fn evidence(e: Evidence) -> Response {
    Response {
        binding: e.binding,
        head_oid: e.head_oid,
        branch_kept: e.branch_kept,
        commit_oid: e.commit_oid,
        error_code: e.error_code,
        ..Default::default()
    }
}
pub(crate) async fn serve(
    socket: &mut Socket,
    state: &Path,
    host: &str,
    q: Request,
    policy: &ResourcePolicy,
) -> Result<()> {
    let v = json!(q);
    if !supported(state)
        || v["host_id"] != host
        || !uuid4(v["request_id"].as_str().unwrap_or_default())
    {
        return send(
            socket,
            &Session::Failed {
                error: "unsupported".into(),
            },
        )
        .await;
    }
    let mut response = match execute(socket, state, q, &v, policy).await {
        Ok(result) => result,
        Err(e) => Response {
            error_code: Some(error(&e).into()),
            ..Default::default()
        },
    };
    response.request_id = v["request_id"].as_str().context("failed")?.into();
    response.installation_id = v["installation_id"].as_str().context("failed")?.into();
    response.operation = v["operation"].as_str().context("failed")?.into();
    response.operation_id = v["operation_id"].as_str().map(String::from);
    response.generation = v["generation"].as_i64();
    response.status = match response.error_code.as_deref() {
        None => "ok",
        Some(k @ ("busy" | "missing" | "mismatch" | "unknown")) => k,
        _ => "failed",
    }
    .into();
    send(socket, &Session::AgentWorktreeResult(response)).await
}

async fn permit(
    socket: &mut Socket,
    owner: &Owner,
    id: &str,
    generation: i64,
    fingerprint: &str,
) -> Result<()> {
    let challenge = uuid::Uuid::new_v4().to_string();
    send(
        socket,
        &Session::ExecutionCheck(w::Check {
            installation_id: owner.installation_id.clone(),
            operation_id: id.into(),
            challenge: challenge.clone(),
            generation,
            fingerprint: fingerprint.into(),
        }),
    )
    .await?;
    let Session::ExecutionPermit(p) = next_frame(socket).await? else {
        bail!("failed")
    };
    ensure!(
        p.challenge == challenge
            && p.generation == generation
            && p.operation_id == id
            && p.installation_id == owner.installation_id
            && p.allow,
        "failed"
    );
    Ok(())
}

async fn execute(
    socket: &mut Socket,
    state: &Path,
    q: Request,
    v: &serde_json::Value,
    policy: &ResourcePolicy,
) -> Result<Response> {
    let book = journal::load(state)?;
    ensure!(
        v["installation_id"] == book.installation_id
            && positive(v["workspace_id"].as_str().context("failed")?),
        "mismatch"
    );
    if let Request::Probe {
        source_cwd,
        runtimes,
        start_ref,
        ref_search,
        ..
    } = &q
    {
        ensure!(
            (1..=8).contains(&runtimes.len())
                && source_cwd.len() <= 4096
                && ref_search.as_deref().is_none_or(w::valid_ref_search),
            "failed"
        );
        ordinary(state, Path::new(source_cwd), None)?;
        let with_info = ref_search.as_deref() == Some("");
        let (repo, commit_time) =
            git::discover_start(state, Path::new(source_cwd), start_ref, with_info)?;
        ensure!(!provision::isolates_config(state)?, "unsupported");
        for runtime in runtimes {
            environment(state, *runtime, source_cwd, None, None, policy).await?;
        }
        let (refs, base_info) = if let Some(query) = ref_search {
            let (refs, mut info) =
                git::search_refs(&repo, query, with_info.then_some(start_ref.as_str()))?;
            info.commit_time = commit_time;
            (refs, Some(info))
        } else {
            (git::refs(&repo)?, None)
        };
        return Ok(Response {
            refs: Some(refs),
            base_info,
            relative_dir: Some(
                repo.source
                    .strip_prefix(&repo.root)?
                    .to_str()
                    .context("unsafe")?
                    .into(),
            ),
            repo_identity: Some(repo.identity),
            head_oid: Some(repo.oid),
            ..Default::default()
        });
    }
    let owner: Owner = serde_json::from_value(v.clone())?;
    owner.validate()?;
    let id = v["operation_id"].as_str().unwrap_or_default();
    let generation = v["generation"].as_i64().unwrap_or_default();
    let action = v["operation"].as_str().context("failed")?;
    let oid = v["start_oid"].as_str().context("failed")?;
    ensure!(hex(oid, 40) || hex(oid, 64), "mismatch");
    if let Some(r) = book.trees.get(&owner.key()) {
        ensure!(r.owner == owner && r.repo.oid == oid, "mismatch");
    }
    if let Request::Inspect {
        original,
        seal_if_absent,
        ..
    } = &q
    {
        return journal::inspect(state, &owner, original, id, generation, *seal_if_absent);
    }
    if let Request::OrphanEvidence { recorded_head, .. } = &q {
        return Ok(Response {
            orphan_evidence: Some(orphan_evidence(
                book.trees.get(&owner.key()),
                recorded_head.as_deref(),
            )),
            ..Default::default()
        });
    }
    if let Request::Head { binding, .. } = &q {
        let _lock = identity::lock(state, &owner.key())?;
        let book = journal::load(state)?;
        book.idle(&owner)?;
        let mut r = book.record(&owner)?;
        r.check_binding(binding)?;
        let _resources = recycle::resources(&r)?;
        let head = recycle::head(&r)?;
        r.head = head.clone();
        journal::update(state, |b| {
            b.trees.insert(owner.key(), r);
            Ok(())
        })?;
        return Ok(Response {
            head_oid: Some(head),
            ..Default::default()
        });
    }
    ensure!(
        !matches!(
            q,
            Request::Remove {
                recheck_only: false,
                ..
            }
        ),
        "unsafe"
    );
    if let Request::Diff {
        binding,
        evidence,
        result_view,
        status_fallback,
        ..
    } = &q
    {
        let _lock = identity::lock(state, &owner.key())?;
        let book = journal::load(state)?;
        book.idle(&owner)?;
        let mut r = book.record(&owner)?;
        r.check_binding(binding)?;
        r.verify_environment()?;
        let preview = if *result_view {
            ensure!(!evidence && !status_fallback, "mismatch");
            diff::result_preview(&r, || {})
        } else if *evidence {
            diff::evidence_preview(&r)
        } else {
            diff::preview(&r)
        };
        let p = match preview {
            Err(error) if *status_fallback => diff::status(&r).or(Err(error))?,
            result => result?,
        };
        r.head = p.head_oid.clone().context("unknown")?;
        journal::update(state, |b| {
            b.trees.insert(owner.key(), r);
            Ok(())
        })?;
        return Ok(p);
    }
    if let Request::IndexPreview {
        binding,
        expected_head,
        index_token,
        kind,
        path,
        ..
    } = &q
    {
        let _lock = identity::lock(state, &owner.key())?;
        let book = journal::load(state)?;
        book.idle(&owner)?;
        let r = book.record(&owner)?;
        r.check_binding(binding)?;
        r.verify_environment()?;
        let proof = index::path_token(&r, *kind, path, expected_head, index_token)?;
        return Ok(Response {
            path_token: Some(proof),
            ..Default::default()
        });
    }
    let fingerprint = q.fingerprint();
    ensure!(v["fingerprint"] == fingerprint, "mismatch");
    if !matches!(
        q,
        Request::Remove {
            recheck_only: true,
            ..
        }
    ) {
        permit(socket, &owner, id, generation, &fingerprint).await?;
    }
    if let Some((result, index_outcome)) =
        journal::replay(state, &owner, action, id, generation, &fingerprint)?
    {
        let mut response = evidence(result);
        response.index_outcome = index_outcome;
        return Ok(response);
    }
    let j = Job::begin(state, &owner, action, id, generation, &fingerprint)?;
    if let Request::IndexUpdate {
        binding,
        expected_head,
        index_token,
        kind,
        path,
        path_token,
        ..
    } = &q
    {
        let result = (|| {
            let book = journal::load(state)?;
            let r = book.record(&owner)?;
            r.check_binding(binding)?;
            r.verify_environment()?;
            index::apply(
                &j,
                &r,
                index::Selection {
                    action: *kind,
                    path,
                    head_oid: expected_head,
                    index_token,
                    path_token,
                },
            )
        })();
        return match result {
            Ok(outcome) => {
                j.end_index(outcome)?;
                Ok(Response {
                    index_outcome: Some(outcome),
                    ..Default::default()
                })
            }
            Err(error) => complete(&j, Err(error)),
        };
    }
    let result: Result<Evidence> = async {
        let book = journal::load(state)?;
        match q {
            Request::Create { source_cwd, .. } => {
                ordinary(state, Path::new(&source_cwd), None)?;
                let repo = git::discover(state, Path::new(&source_cwd), oid)?;
                let mut r = if let Some(prev) = book.trees.get(&owner.key()) {
                    prev.repo.verify()?;
                    ensure!(
                        prev.owner == owner && prev.repo.source == repo.source && !prev.removed,
                        "unsafe"
                    );
                    if prev.branch_created {
                        create::resume_checkout(&j, prev, &repo)?;
                        prev.clone()
                    } else {
                        ensure!(prev.root.is_none() && prev.admin.is_none(), "unsafe");
                        let mut r = prev.clone();
                        create::checkout(&j, &mut r)?;
                        r
                    }
                } else {
                    let mut r = Record::new(state, owner.clone(), repo)?;
                    create::checkout(&j, &mut r)?;
                    r
                };
                let cwd = r.cwd();
                let cwd = cwd.to_str().context("unsafe")?;
                let (binding, env) = environment(
                    state,
                    owner.runtime,
                    cwd,
                    Some(&owner.agent_id),
                    None,
                    policy,
                )
                .await?;
                bind_checkout(&j, &mut r, binding, &env)
            }
            Request::Recycle {
                binding,
                expected_head,
                ..
            }
            | Request::Restore {
                binding,
                expected_head,
                ..
            } => {
                let mut r = book.record(&owner)?;
                r.check_binding(&binding)?;
                let restore = action == "restore";
                if restore {
                    ensure!(r.recycle.in_bin, "protected");
                    r.verify_environment()?;
                    let cwd = r.bin()?.join(&r.owner.tree.relative_dir);
                    ensure!(Some(identity::id(&cwd)?) == r.directory, "binding_changed");
                    let cwd = cwd.to_str().context("unsafe")?;
                    let env = provision::configured(
                        state,
                        owner.runtime,
                        cwd,
                        false,
                        Some(&binding),
                        policy,
                        Some(&owner.agent_id),
                    )
                    .await?;
                    r.check_config(&env, &binding)?;
                    let p = probe::probe_with(owner.runtime, cwd, &env).await?;
                    ensure!(
                        p.execution_user == binding.execution_user
                            && p.execution_identity == binding.execution_identity
                            && p.executable.as_ref() == Some(&binding.executable)
                            && p.canonical_directory.as_deref() == Some(cwd),
                        "binding_changed"
                    );
                }
                recycle::transfer(&j, &mut r, restore, &expected_head)
            }
            Request::Commit {
                binding,
                expected_head,
                index_token,
                message,
                ..
            } => {
                let mut r = book.record(&owner)?;
                ensure!(!r.recycle.in_bin, "protected");
                r.check_binding(&binding)?;
                r.verify_environment()?;
                let cwd = r.cwd();
                let (actual, env) = environment(
                    state,
                    owner.runtime,
                    cwd.to_str().context("unsafe")?,
                    Some(&owner.agent_id),
                    Some(&binding),
                    policy,
                )
                .await?;
                r.check_binding(&actual)?;
                r.check_config(&env, &actual)?;
                commit::commit(&j, &mut r, &expected_head, &index_token, &message)
            }
            Request::Remove {
                binding,
                recheck_only,
                expected_head,
                ..
            } => {
                j.exclusive()?;
                if !book.trees.contains_key(&owner.key()) {
                    ensure!(binding.is_none() && expected_head.is_none(), "unsafe");
                    return remove::unrecorded(state, &book, &owner, oid);
                }
                let mut r = book.record(&owner)?;
                ensure!(json!(binding) == json!(r.binding), "mismatch");
                let _resources = recycle::resources(&r)?;
                let result = if !r.branch_created && expected_head.is_none() {
                    remove::verify_uncreated(&r, &book)?
                } else {
                    remove::verify(&r, recheck_only, expected_head.as_deref())?
                };
                if let Some(head) = &result.head_oid {
                    r.head = head.clone();
                }
                r.removed = true;
                j.phase("remove", &r)?;
                Ok(result)
            }
            _ => bail!("failed"),
        }
    }
    .await;
    complete(&j, result)
}

pub(super) fn orphan_evidence(r: Option<&Record>, recorded: Option<&str>) -> w::OrphanEvidence {
    let branch = || -> Result<w::OrphanBranch> {
        let r = r.context("missing")?;
        let recorded = recorded.context("missing")?;
        ensure!(hex(recorded, r.repo.oid.len()), "missing");
        let reference = r.reference();
        let read_ref = || {
            git::source(
                r,
                &[
                    "for-each-ref",
                    "--count=2",
                    "--format=%(refname) %(objectname) %(symref)",
                    &reference,
                ],
            )
        };
        let before = read_ref()?;
        let current = before
            .strip_prefix(&format!("{reference} "))
            .and_then(|s| s.strip_suffix(' '))
            .context("missing")?;
        ensure!(
            hex(current, r.repo.oid.len())
                && git::source(r, &["cat-file", "-t", current])? == "commit",
            "missing"
        );
        let result = if current == recorded {
            w::OrphanBranch::Same
        } else {
            git::source(r, &["merge-base", "--is-ancestor", recorded, current])?;
            w::OrphanBranch::Ahead
        };
        ensure!(read_ref()? == before, "mismatch");
        Ok(result)
    };
    let place = || -> Result<w::OrphanPlace> {
        let r = r.context("missing")?;
        let parent = r.target.parent().context("missing")?;
        let verify_parent = || -> Result<()> {
            ensure!(identity::id(parent)? == r.parent, "mismatch");
            Ok(())
        };
        verify_parent()?;
        let place = if identity::absent(&r.target)? {
            w::OrphanPlace::Vacant
        } else {
            ensure!(identity::open(&r.target)?.metadata()?.is_dir(), "mismatch");
            let found = identity::id(&r.target)?;
            if r.root.as_ref() == Some(&found) {
                w::OrphanPlace::OriginalDirectory
            } else if r.root.is_some() {
                w::OrphanPlace::OtherDirectory
            } else {
                w::OrphanPlace::Unknown
            }
        };
        verify_parent()?;
        Ok(place)
    };
    w::OrphanEvidence {
        branch: branch().unwrap_or(w::OrphanBranch::Unknown),
        place: place().unwrap_or(w::OrphanPlace::Unknown),
    }
}

pub(super) fn bind_checkout(
    j: &Job,
    r: &mut Record,
    binding: Binding,
    env: &provision::Environment,
) -> Result<Evidence> {
    r.environment = Some(config(env, &binding)?);
    r.binding = Some(binding);
    j.phase("checkout", r)?;
    create::recover(r)
}

pub(super) fn complete(j: &Job, result: Result<Evidence>) -> Result<Response> {
    let result = match result {
        Ok(x) => x,
        Err(e) => {
            let code = error(&e);
            ensure!(code != "unknown" && !j.uncertain(code)?, "unknown");
            Evidence {
                error_code: Some(code.into()),
                ..Default::default()
            }
        }
    };
    j.end(result.clone())?;
    Ok(evidence(result))
}

async fn environment(
    state: &Path,
    runtime: Runtime,
    cwd: &str,
    agent: Option<&str>,
    binding: Option<&Binding>,
    policy: &ResourcePolicy,
) -> Result<(Binding, provision::Environment)> {
    let env = provision::configured(state, runtime, cwd, false, binding, policy, agent).await?;
    let p = probe::probe_with(runtime, cwd, &env).await?;
    ensure!(p.error.is_none() && p.directory_exists, "unsupported");
    ensure!(p.authentication == "logged_in", "login_required");
    Ok((
        Binding {
            execution_user: p.execution_user,
            execution_identity: p.execution_identity,
            canonical_directory: p.canonical_directory.context("missing")?,
            executable: p.executable.context("unsupported")?,
        },
        env,
    ))
}
fn config(env: &provision::Environment, binding: &Binding) -> Result<(Id, PathBuf, Id)> {
    let root = env
        .home
        .clone()
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .context("binding_changed")?;
    Ok((
        identity::id(Path::new(&binding.executable))?,
        root.clone(),
        identity::id(&root)?,
    ))
}
impl Record {
    pub(super) fn check_binding(&self, binding: &Binding) -> Result<()> {
        ensure!(
            json!(self.binding) == json!(binding)
                && self.cwd() == Path::new(&binding.canonical_directory),
            "binding_changed"
        );
        Ok(())
    }
    pub(super) fn check_config(
        &self,
        env: &provision::Environment,
        binding: &Binding,
    ) -> Result<()> {
        ensure!(
            self.environment.as_ref() == Some(&config(env, binding)?),
            "binding_changed"
        );
        Ok(())
    }
    pub(super) fn verify_environment(&self) -> Result<()> {
        let (exe, path, home) = self.environment.as_ref().context("binding_changed")?;
        let b = self.binding.as_ref().context("binding_changed")?;
        ensure!(
            identity::id(path)? == *home && identity::id(Path::new(&b.executable))? == *exe,
            "binding_changed"
        );
        Ok(())
    }
}
