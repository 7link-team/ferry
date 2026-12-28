use super::*;
use std::process::Command;
use tempfile::{TempDir, tempdir};

#[test]
fn worktree_probe_search_ranks_exact_refs_past_the_first_page() {
    let f = Fixture::init(&["init", "-q", "-b", "initial"]);
    for n in 0..201 {
        raw(&f.src, &["branch", &format!("a-topic-{n:03}")]);
    }
    raw(&f.src, &["branch", "topic"]);
    raw(&f.src, &["tag", "topic"]);
    let repo = &f.tree.repo;
    let (initial, base) = git::search_refs(repo, "", None).unwrap();
    assert_eq!(initial.len(), 200);
    assert!(base.refs_truncated);
    assert!(!initial.iter().any(|r| r.name == "refs/heads/topic"));
    for needle in ["topic", "refs/heads/topic"] {
        let (refs, base) = git::search_refs(repo, needle, None).unwrap();
        assert_eq!(refs[0].name, "refs/heads/topic");
        assert_eq!(base.refs_truncated, needle == "topic");
        assert!(refs.iter().all(|r| r.name.starts_with("refs/heads/")));
    }
    let (literal, base) = git::search_refs(repo, "-*[", None).unwrap();
    assert!(literal.is_empty());
    assert!(!base.refs_truncated);
}

#[test]
fn worktree_probe_search_reports_only_locally_proven_bases_and_last_fetch_status() {
    let f = Fixture::init(&["init", "-q", "-b", "initial"]);
    let branch = raw(&f.src, &["symbolic-ref", "HEAD"]);
    let start = raw(&f.src, &["rev-parse", "HEAD"]);
    let (_, age) = git::discover_start(&f.state, &f.src, "HEAD", true).unwrap();
    assert_eq!(
        age,
        raw(&f.src, &["show", "-s", "--format=%ct", "HEAD"])
            .parse::<i64>()
            .ok()
    );
    raw(
        &f.src,
        &["update-ref", "refs/remotes/upstream/stable", &start],
    );
    raw(&f.src, &["branch", "selected"]);
    let before = git::search_refs(&f.tree.repo, "", Some(&branch)).unwrap().1;
    assert_eq!(before.current_ref.as_deref(), Some(branch.as_str()));
    assert_eq!(before.default_ref, None);
    raw(
        &f.src,
        &[
            "symbolic-ref",
            "refs/remotes/upstream/HEAD",
            "refs/remotes/upstream/stable",
        ],
    );
    let equal = git::search_refs(&f.tree.repo, "", Some(&branch)).unwrap().1;
    assert_eq!(
        equal.default_ref.as_deref(),
        Some("refs/remotes/upstream/stable")
    );
    assert_eq!(equal.behind_default, Some(false));
    raw(&f.src, &["update-ref", "refs/remotes/other/main", &start]);
    raw(
        &f.src,
        &[
            "symbolic-ref",
            "refs/remotes/other/HEAD",
            "refs/remotes/other/main",
        ],
    );
    let ambiguous = git::search_refs(&f.tree.repo, "", Some(&branch)).unwrap().1;
    assert_eq!(ambiguous.default_ref, None);
    assert_eq!(ambiguous.behind_default, None);
    raw(
        &f.src,
        &["symbolic-ref", "--delete", "refs/remotes/other/HEAD"],
    );
    raw(
        &f.src,
        &["commit", "--allow-empty", "-qm", "advance remote snapshot"],
    );
    let tip = raw(&f.src, &["rev-parse", "HEAD"]);
    raw(
        &f.src,
        &["update-ref", "refs/remotes/upstream/stable", &tip],
    );
    raw(&f.src, &["checkout", "--detach", &start]);
    let behind = git::search_refs(&f.tree.repo, "", Some("refs/heads/selected"))
        .unwrap()
        .1;
    assert_eq!(behind.current_ref, None);
    assert_eq!(behind.behind_default, Some(true));
    raw(
        &f.src,
        &["update-ref", "-d", "refs/remotes/upstream/stable"],
    );
    let dangling = git::search_refs(&f.tree.repo, "", Some(&branch)).unwrap().1;
    assert_eq!(dangling.default_ref, None);
    assert_eq!(dangling.behind_default, None);
}

#[test]
fn evidence_preview_omits_large_file_and_commits_the_complete_staged_list() {
    let mut f = Fixture::new();
    f.create();
    let head = f.tree.head.clone();
    let root = f.tree.target.clone();
    fs::write(root.join("a-large"), "large\n".repeat(220_000)).unwrap();
    fs::write(root.join("z-small"), "small\n").unwrap();
    raw(&root, &["add", "."]);
    assert_eq!(diff::preview(&f.tree).unwrap().truncated, Some(true));
    let p = diff::evidence_preview(&f.tree).unwrap();
    assert_eq!(p.staged_complete, Some(true));
    let files = p.files.unwrap();
    assert_eq!(files[0].path, "a-large");
    assert_eq!(files[0].size_bytes, Some(1_320_000));
    assert_eq!(files[0].omitted, Some(w::Omission::FileLimit));
    assert!(files[0].patch.is_none());
    assert!(files[1].patch.as_deref().unwrap().contains("+small"));
    let j = f.begin("commit", "2");
    fs::write(root.join("z-small"), "revised\n").unwrap();
    raw(&root, &["add", "z-small"]);
    let stale =
        commit::commit(&j, &mut f.tree, &head, &p.index_token.unwrap(), "message").unwrap_err();
    assert_eq!(session::error(&stale), w::STALE_PREVIEW);
    for i in 0..199 {
        fs::write(root.join(format!("untracked-{i:03}")), "").unwrap();
    }
    let p = diff::evidence_preview(&f.tree).unwrap();
    assert_eq!(p.truncated, Some(true));
    assert_eq!(p.staged_complete, Some(true));
    commit::commit(&j, &mut f.tree, &head, &p.index_token.unwrap(), "message").unwrap();
    assert_eq!(raw(&root, &["show", "HEAD:z-small"]), "revised");
}

#[test]
fn evidence_preview_refuses_incomplete_stage_even_with_matching_token() {
    let mut f = Fixture::new();
    f.create();
    let head = f.tree.head.clone();
    for i in 0..201 {
        fs::write(f.tree.target.join(format!("change-{i:03}")), "new\n").unwrap();
    }
    raw(&f.tree.target, &["add", "."]);
    let p = diff::evidence_preview(&f.tree).unwrap();
    assert_eq!(p.truncated, Some(true));
    assert_eq!(p.staged_complete, Some(false));
    let j = f.begin("commit", "2");
    let err =
        commit::commit(&j, &mut f.tree, &head, &p.index_token.unwrap(), "message").unwrap_err();
    assert_eq!(session::error(&err), w::STALE_PREVIEW);
}

#[test]
fn evidence_preview_bounds_git_output_and_preserves_names_with_a_full_response() {
    let mut f = Fixture::new();
    f.create();
    let root = &f.tree.target;
    fs::write(root.join("a-patch"), "q\n".repeat(90_000)).unwrap();
    let line = format!("{}\n", "a".repeat(99));
    for i in 0..6 {
        fs::write(root.join(format!("b-{i}")), line.repeat(2_100)).unwrap();
    }
    fs::write(root.join("z-small"), "small\n").unwrap();
    raw(root, &["add", "."]);
    fs::write(root.join("untracked-large"), vec![0; 550_000]).unwrap();
    let p = diff::evidence_preview(&f.tree).unwrap();
    assert_eq!(p.staged_complete, Some(true));
    assert_eq!(p.truncated, Some(false));
    assert!(serde_json::to_vec(&p).unwrap().len() < 1024 * 1024);
    let files = p.files.unwrap();
    assert_eq!(files.len(), 9);
    assert_eq!(files[0].size_bytes, Some(180_000));
    assert_eq!(files[0].omitted, Some(w::Omission::FileLimit));
    assert!(
        files
            .iter()
            .any(|f| f.omitted == Some(w::Omission::ResponseLimit))
    );
    assert!(files[7].patch.as_deref().unwrap().contains("+small"));
    assert_eq!(files[8].path, "untracked-large");
    assert_eq!(files[8].size_bytes, Some(550_000));
    assert_eq!(files[8].omitted, Some(w::Omission::FileLimit));
}

#[test]
fn orphan_evidence_reports_branch_and_original_place_without_writing() {
    let mut f = Fixture::new();
    f.create();
    let recorded = f.tree.head.clone();
    raw(
        &f.tree.target,
        &["commit", "--allow-empty", "-qm", "advance"],
    );
    let head = raw(&f.tree.target, &["rev-parse", "HEAD"]);
    let moved = f.state.join("moved");
    fs::rename(&f.tree.target, &moved).unwrap();
    let journal = f.state.join("worktree-journal.json");
    let bytes = fs::read(&journal).unwrap();
    let modified = fs::metadata(&journal).unwrap().modified().unwrap();
    let result = session::orphan_evidence(Some(&f.tree), Some(&recorded));
    assert_eq!(result.branch, w::OrphanBranch::Ahead);
    assert_eq!(result.place, w::OrphanPlace::Vacant);
    fs::create_dir(&f.tree.target).unwrap();
    let result = session::orphan_evidence(Some(&f.tree), Some(&head));
    assert_eq!(result.branch, w::OrphanBranch::Same);
    assert_eq!(result.place, w::OrphanPlace::OtherDirectory);
    assert_eq!(
        session::orphan_evidence(Some(&f.tree), None).branch,
        w::OrphanBranch::Unknown
    );
    assert_eq!(fs::read(&journal).unwrap(), bytes);
    assert_eq!(
        fs::metadata(&journal).unwrap().modified().unwrap(),
        modified
    );
}

#[tokio::test]
async fn disabled_ignores_lock_file_and_denied_machine_registry_even_on_resume() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let tmp = tempdir().unwrap();
    let state = tmp.path().join("state");
    let home = tmp.path().join("cli");
    fs::create_dir(&state).unwrap();
    fs::create_dir_all(home.join("projects/p")).unwrap();
    let line = json!({"type":"user","sessionId":"free","cwd":tmp.path(),"message":{"role":"user","content":"hello"}});
    fs::write(home.join("projects/p/free.jsonl"), line.to_string()).unwrap();
    let mut req = super::super::tests::request(Runtime::Claude);
    req.cwd = tmp.path().to_string_lossy().into_owned();
    req.native_session_id = Some("free".into());
    assert!(!released(&state));
    assert!(!supported(&state));
    assert_eq!(installation(&state).unwrap_err().to_string(), "unsupported");
    let execution = w::Execution {
        operation_id: "1".into(),
        generation: 1,
        fingerprint: "a".repeat(64),
        installation_id: uuid::Uuid::new_v4().to_string(),
        workspace_id: "2".into(),
        host_id: "1".into(),
        conversation_id: "3".into(),
        chat_agent_id: "0".into(),
        agent_id: "4".into(),
        tree: Tree {
            worktree_id: "5".into(),
            repo_identity: "b".repeat(64),
            branch: "worktree/c3-w5".into(),
            relative_dir: String::new(),
        },
    };
    assert_eq!(
        validate_attach(&state, "1", &execution)
            .unwrap_err()
            .to_string(),
        "unsupported"
    );
    let mut managed = req.clone();
    managed.execution = Some(execution);
    assert_eq!(
        Turn::reserve(&state, &managed).err().unwrap().to_string(),
        "unsupported"
    );
    assert_eq!(
        journal::registries(&state).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    for name in [
        "worktree-locks",
        "worktree-history",
        "worktree-journal.json",
    ] {
        let file = state.join(name);
        fs::write(&file, "protected").unwrap();
        assert!(!journal::protected(&state).unwrap());
        assert!(connection_installation(&state).is_none());
        assert!(Turn::reserve(&state, &req).unwrap().is_none());
        ordinary(&state, tmp.path(), None).unwrap();
        let s = state.clone();
        let h = home.clone();
        tokio::task::spawn_blocking(move || {
            assert_eq!(
                filtered_list(&s, &h, Format::Claude, 1).unwrap()[0].id,
                "free"
            );
            assert_eq!(
                filtered_transcript(&s, &h, Format::Claude, "free")
                    .unwrap()
                    .messages[0]
                    .text,
                "hello"
            );
        })
        .await
        .unwrap();
        drop(
            crate::session::open_upload(&state, file.to_str().unwrap(), 0)
                .await
                .unwrap(),
        );
        assert_eq!(fs::metadata(&file).unwrap().len(), 0);
        ordinary(&state, &file, None).unwrap();
        fs::remove_file(file).unwrap();
        assert_eq!(fs::read_dir(&state).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn release_override_follows_only_its_test_across_workers() {
    let on = tempdir().unwrap();
    let off = tempdir().unwrap();
    let scope = TestRelease::new(on.path());
    let a = on.path().to_owned();
    let b = off.path().to_owned();
    std::thread::scope(|s| {
        s.spawn(|| assert!(released(&a) && !released(&b)));
    });
    tokio::task::spawn_blocking(move || assert!(released(&a) && !released(&b)))
        .await
        .unwrap();
    drop(scope);
    assert!(!released(on.path()));
}

#[tokio::test]
async fn restored_history_without_lock_directory_still_blocks_upload() {
    let mut f = Fixture::new();
    let unused = fs::read(f.state.join(journal::HISTORY)).unwrap();
    f.create();
    let path = f.tree.cwd().join("file");
    let other = f._tmp.path().join("other");
    fs::create_dir(&other).unwrap();
    let locks = f.state.join("worktree-locks");
    fs::rename(&locks, f._tmp.path().join("omitted")).unwrap();
    assert!(journal::protected(&f.state).unwrap());
    for state in [&f.state, &other] {
        assert!(ordinary(state, &path, None).is_err());
        assert!(
            crate::session::open_upload(state, path.to_str().unwrap(), 0)
                .await
                .is_err()
        );
    }
    assert_eq!(fs::read(&path).unwrap(), b"base\n");
    assert!(!locks.exists());
    // An older pristine marker from a partial backup cannot overrule a
    // populated journal when its independent reservations are also missing.
    fs::write(f.state.join(journal::HISTORY), unused).unwrap();
    assert!(ordinary(&f.state, &path, None).is_err());
    assert!(installation(&f.state).is_err());
    assert!(locks.is_dir());
    assert!(ordinary(&f.state, &path, None).is_err());
    assert!(
        crate::session::open_upload(&f.state, path.to_str().unwrap(), 0)
            .await
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"base\n");
    fs::write(f.state.join(journal::HISTORY), "protected").unwrap();
    fs::write(f.state.join(journal::FILE), "broken").unwrap();
    assert!(ordinary(&f.state, &path, None).is_err());
}

#[test]
fn account_state_symlink_cannot_hide_shared_proofs() {
    let mut f = Fixture::new();
    f.create();
    let root = f._tmp.path().join("cli");
    fs::create_dir(&root).unwrap();
    journal::share(&f.state, &root).unwrap();
    let local = f._tmp.path().join(".local");
    fs::rename(local.join("state"), local.join("original")).unwrap();
    fs::create_dir(local.join("empty")).unwrap();
    std::os::unix::fs::symlink("empty", local.join("state")).unwrap();
    assert!(journal::shared(&f.state, &root).is_err());
    assert!(journal::share(&f.state, &root).is_err());
    assert_eq!(fs::read_dir(local.join("empty")).unwrap().count(), 0);
}

#[test]
fn failed_retry_does_not_discharge_an_earlier_empty_receipt() {
    let mut f = Fixture::new();
    f.create();
    let root = f._tmp.path().join("cli");
    let other = f._tmp.path().join("other-cli");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    for id in ["11", "12"] {
        let turn = Turn {
            job: f.begin("turn", id),
            record: f.tree.clone(),
            shared: Default::default(),
        };
        turn.register_shared(&root).unwrap();
        turn.publish_shared().unwrap();
        turn.job.phase("started", &f.tree).unwrap();
        if id == "11" {
            turn.finish().unwrap();
        } else {
            turn.not_spawned().unwrap();
        }
    }
    assert!(journal::shared(&f.state, &other).is_err());
    assert_eq!(journal::shared(&f.state, &root).unwrap(), [f.state]);
}

#[test]
fn system_and_login_processes_select_proofs_by_uid() {
    let system = Path::new("/var/lib");
    let home = journal::account_home(unsafe { libc::geteuid() }).unwrap();
    assert!(home.is_absolute());
    for dir in journal::registry_paths(0, &home, system) {
        assert_eq!(dir.parent(), Some(system));
    }
    for dir in journal::registry_paths(1000, &home, system) {
        assert_eq!(dir.parent().unwrap(), home.join(".local/state"));
    }
}

#[test]
fn user_and_system_installations_find_the_same_owner_proofs() {
    for system in [false, true] {
        let mut f = Fixture::new();
        f.create();
        let machine = f._tmp.path();
        let other = machine.join("second-installation");
        fs::create_dir(&other).unwrap();
        let root = machine.join("cli");
        fs::create_dir_all(root.join("sessions")).unwrap();
        let home = machine.join("account");
        fs::create_dir(&home).unwrap();
        let base = if system {
            machine.join("var/lib")
        } else {
            home.join(".local/state")
        };
        if system {
            fs::create_dir_all(&base).unwrap();
        }
        let dirs = journal::registry_paths(
            if system { 0 } else { 1000 },
            &home,
            &machine.join("var/lib"),
        );
        assert!(dirs.iter().all(|dir| dir.parent() == Some(base.as_path())));
        assert!(dirs.iter().all(|dir| !dir.exists()));
        let paths = journal::publish_claim(&f.state, &root, None, &dirs).unwrap();
        assert_eq!(
            journal::shared_from(&root, &dirs).unwrap(),
            [f.state.clone()]
        );
        for path in paths {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
                0o700
            );
        }
        assert_eq!(fs::read_dir(root.join("sessions")).unwrap().count(), 0);
        assert_eq!(
            journal::registries(&f.state).unwrap(),
            journal::registries(&other).unwrap()
        );
    }
}

#[test]
fn foreign_or_mutable_cli_roots_cannot_bypass_owner_protection() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut f = Fixture::new();
    f.create();
    let root = f._tmp.path().join("cli");
    fs::create_dir_all(root.join("sessions")).unwrap();
    let uid = fs::metadata(&root).unwrap().uid();
    assert!(journal::check_home(&root, uid.wrapping_add(1)).is_err());
    for p in [root.clone(), root.join("sessions")] {
        let old = fs::metadata(&p).unwrap().permissions();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(journal::share(&f.state, &root).is_err());
        assert!(filtered_list(&f.state, &root, Format::Codex, 1).is_err());
        assert!(filtered_transcript(&f.state, &root, Format::Codex, "any").is_err());
        fs::set_permissions(&p, old).unwrap();
    }
}

#[test]
fn first_turn_fills_missing_store_receipts_without_forgetting_protected_ids() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    for store in ["projects", "sessions"] {
        let mut f = Fixture::new();
        f.create();
        let root = f._tmp.path().join("cli");
        let other = f._tmp.path().join("independent");
        let state = f._tmp.path().join("reader");
        fs::create_dir(&state).unwrap();
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(other.join("projects/p")).unwrap();
        let turn = Turn {
            job: f.begin("turn", "11"),
            record: f.tree.clone(),
            shared: Default::default(),
        };
        turn.register_shared(&root).unwrap();
        turn.publish_shared().unwrap();
        turn.job.phase("started", &f.tree).unwrap();
        turn.native("known").unwrap();
        fs::create_dir(root.join(store)).unwrap();
        let line = json!({"type":"user","sessionId":"free","cwd":f.src,"message":{"role":"user","content":"ordinary"}});
        fs::write(other.join("projects/p/free.jsonl"), line.to_string()).unwrap();
        assert!(filtered_list(&state, &other, Format::Claude, 1).is_err());
        turn.finish().unwrap();
        drop(turn);
        assert_eq!(
            journal::inspect(&f.state, &f.tree.owner, "turn", "11", 2, true)
                .unwrap()
                .result
                .unwrap()
                .finished,
            Some(true)
        );
        assert_eq!(
            filtered_list(&state, &other, Format::Claude, 1).unwrap()[0].id,
            "free"
        );
        assert_eq!(
            filtered_transcript(&state, &other, Format::Claude, "free")
                .unwrap()
                .messages[0]
                .text,
            "ordinary"
        );
        journal::share(&f.state, &root).unwrap();
        let s = state.clone();
        let h = root.clone();
        std::thread::spawn(move || {
            assert!(
                !protection(&s, Some(&h), None)
                    .unwrap()
                    .unwrap()
                    .unclaimed("known")
            )
        })
        .join()
        .unwrap();
        fs::rename(root.join(store), other.join("moved-store")).unwrap();
        fs::create_dir(root.join(store)).unwrap();
        assert!(journal::share(&f.state, &root).is_err());
        assert!(filtered_list(&state, &other, Format::Claude, 1).is_err());
    }
}
#[test]
fn history_filename_alone_never_claims_an_installation() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let tmp = tempdir().unwrap();
    let state = tmp.path().join("state");
    let root = tmp.path().join("cli");
    fs::create_dir(&state).unwrap();
    fs::create_dir_all(root.join("projects/p")).unwrap();
    let line = json!({"type":"user","sessionId":"free","cwd":tmp.path(),"message":{"role":"user","content":"hello"}});
    fs::write(root.join("projects/p/free.jsonl"), line.to_string()).unwrap();
    let mut req = super::super::tests::request(Runtime::Claude);
    req.cwd = tmp.path().to_string_lossy().into_owned();
    let history = state.join(journal::HISTORY);
    for content in ["", "protected", "ordinary", &"x".repeat(100)] {
        fs::write(&history, content).unwrap();
        assert!(Turn::reserve(&state, &req).unwrap().is_none());
        ordinary(&state, Path::new(&req.cwd), None).unwrap();
        assert_eq!(
            filtered_list(&state, &root, Format::Claude, 10).unwrap()[0].id,
            "free"
        );
        assert_eq!(
            filtered_transcript(&state, &root, Format::Claude, "free")
                .unwrap()
                .messages[0]
                .text,
            "hello"
        );
        ordinary(&state, &history, None).unwrap();
        fs::remove_file(&history).unwrap();
        assert_eq!(fs::read_dir(&state).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn upload_does_not_truncate_a_link_to_either_tree_location() {
    let mut f = Fixture::new();
    f.create();
    let alias = f.src.join("upload");
    for recycled in [false, true] {
        if recycled {
            f.transfer(false, "2").unwrap();
        }
        let file = if recycled {
            f.tree.bin().unwrap().join("sub/file")
        } else {
            f.tree.cwd().join("file")
        };
        fs::hard_link(&file, &alias).unwrap();
        assert!(ordinary(&f.state, &alias, None).is_err());
        assert!(
            crate::session::open_upload(&f.state, alias.to_str().unwrap(), 0)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), b"base\n");
        fs::remove_file(&alias).unwrap();
    }
    let upload = crate::session::open_upload(&f.state, alias.to_str().unwrap(), 0o100644)
        .await
        .unwrap();
    drop(upload);
    fs::write(&alias, "old").unwrap();
    drop(
        crate::session::open_upload(&f.state, alias.to_str().unwrap(), 0)
            .await
            .unwrap(),
    );
    assert_eq!(fs::metadata(&alias).unwrap().len(), 0);
    let unprotected = tempdir().unwrap();
    let other = unprotected.path().join("second");
    fs::write(&alias, "ordinary").unwrap();
    fs::hard_link(&alias, &other).unwrap();
    drop(
        crate::session::open_upload(unprotected.path(), other.to_str().unwrap(), 0)
            .await
            .unwrap(),
    );
    assert_eq!(fs::metadata(&alias).unwrap().len(), 0);
}

#[test]
fn shared_root_rename_preserves_claims_and_unknown_storage_never_falls_back() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let mut f = Fixture::new();
    f.create();
    let other = f._tmp.path().join("second");
    let root = f._tmp.path().join("cli");
    fs::create_dir_all(root.join("projects/p")).unwrap();
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::create_dir(&other).unwrap();
    let j = f.begin("turn", "15");
    j.native("known").unwrap();
    for id in ["known", "free"] {
        let body = json!({"type":"user","sessionId":id,"cwd":f.src,"message":{"role":"user","content":id}});
        fs::write(
            root.join(format!("projects/p/{id}.jsonl")),
            body.to_string(),
        )
        .unwrap();
    }
    let proofs = journal::share(&f.state, &root).unwrap();
    fs::remove_file(&proofs[0]).unwrap();
    let moved = other.join("renamed");
    fs::rename(&root, &moved).unwrap();
    let listed = filtered_list(&other, &moved, Format::Claude, 10).unwrap();
    assert_eq!(
        listed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["free"]
    );
    assert_eq!(journal::share(&f.state, &moved).unwrap(), proofs);
    assert!(filtered_transcript(&other, &moved, Format::Claude, "known").is_err());
    assert_eq!(
        filtered_transcript(&other, &moved, Format::Claude, "free")
            .unwrap()
            .messages[0]
            .text,
        "free"
    );
    fs::create_dir(&root).unwrap();
    fs::rename(moved.join("projects"), root.join("projects")).unwrap();
    fs::create_dir(moved.join("projects")).unwrap();
    for dir in [&root, &moved] {
        assert!(filtered_list(&other, dir, Format::Claude, 10).is_err());
        assert!(filtered_transcript(&other, dir, Format::Claude, "known").is_err());
    }
    assert_eq!(fs::read_dir(root.join("projects/p")).unwrap().count(), 2);
}

#[test]
fn inaccessible_cli_without_claims_keeps_legacy_empty_listing() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let state = tempdir().unwrap();
    let root = state.path().join("inaccessible");
    std::os::unix::fs::symlink(&root, &root).unwrap();
    assert!(root.canonicalize().is_err());
    for format in [Format::Claude, Format::Codex] {
        assert!(
            filtered_list(state.path(), &root, format, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            filtered_transcript(state.path(), &root, format, "missing")
                .unwrap_err()
                .to_string(),
            "agents.nativeSessionMissing"
        );
    }
    use std::os::unix::fs::PermissionsExt;
    let denied = state.path().join("private");
    let home = denied.join("cli");
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0)).unwrap();
    let listed = filtered_list(state.path(), &home, Format::Claude, 10);
    let normalization = home.canonicalize();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o700)).unwrap();
    if let Err(error) = normalization {
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }
    assert!(listed.unwrap().is_empty());
    assert_eq!(fs::read_dir(state.path()).unwrap().count(), 2);
}

#[test]
fn writable_descriptor_must_still_match_before_truncate() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("original");
    let other = tmp.path().join("other");
    fs::write(&file, "user").unwrap();
    let old = identity::id(&file).unwrap();
    let writable = fs::OpenOptions::new().write(true).open(&file).unwrap();
    fs::hard_link(&file, &other).unwrap();
    assert!(identity::truncate_verified(&writable, &file, Some(old)).is_err());
    fs::remove_file(&other).unwrap();
    fs::rename(&file, &other).unwrap();
    fs::write(&file, "replacement").unwrap();
    assert!(identity::truncate_verified(&writable, &file, Some(old)).is_err());
    assert_eq!(fs::read(&other).unwrap(), b"user");
    assert_eq!(fs::read(&file).unwrap(), b"replacement");
}

#[test]
fn unsupported_fresh_installation_skips_initialization_and_ordinary_names() {
    let tmp = tempdir().unwrap();
    let state = tmp.path().join("state");
    fs::create_dir(&state).unwrap();
    assert!(connection_installation(&state).is_none());
    assert_eq!(fs::read_dir(&state).unwrap().count(), 0);
    fs::write(state.join(journal::FILE), "interrupted").unwrap();
    fs::create_dir(state.join("worktree-locks")).unwrap();
    fs::write(state.join("worktree-locks/notes"), "ordinary").unwrap();
    for name in ["worktrees", "worktree-recycle"] {
        let dir = tmp.path().join(name).join("2026/42");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(journal::HISTORY), "protected").unwrap();
        ordinary(&state, &dir, None).unwrap();
        ordinary(&state, &dir.join("new"), None).unwrap();
    }
    assert_eq!(fs::read(state.join(journal::FILE)).unwrap(), b"interrupted");
    let mut f = Fixture::new();
    f.create();
    ordinary(&f.state, &tmp.path().join("worktrees/2026/42"), None).unwrap();
    for file in ["HEAD", "index", "logs/HEAD", "MERGE_HEAD"] {
        ordinary(&f.state, &f.tree.repo.common.join(file), None).unwrap();
    }
    assert!(ordinary(&f.state, &f.tree.repo.common.join(f.tree.reference()), None).is_err());
    assert!(ordinary(&f.state, &f.tree.admin().unwrap().join("HEAD"), None).is_err());
}

#[test]
fn initialized_journal_without_first_history_resumes_only_when_pristine() {
    let tmp = tempdir().unwrap();
    let state = tmp.path();
    let _scope = TestRelease::new(state);
    journal::STOP_AFTER_PUBLICATION.set(true);
    assert!(journal::initialize(state).is_err());
    assert!(!state.join(journal::HISTORY).exists());
    let before = fs::read(state.join(journal::FILE)).unwrap();
    ordinary(state, state, None).unwrap();
    let id = journal::initialize(state).unwrap();
    assert_eq!(fs::read(state.join(journal::FILE)).unwrap(), before);
    assert_eq!(journal::load(state).unwrap().installation_id, id);
    let mut f = Fixture::new();
    f.create();
    fs::remove_file(f.state.join(journal::HISTORY)).unwrap();
    assert!(ordinary(&f.state, &f.tree.target, None).is_err());
    assert!(journal::initialize(&f.state).is_err());
}

#[test]
fn no_openat2_does_not_affect_unprotected_history() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let dir = tempdir().unwrap();
    let state = dir.path().join("state");
    let root = dir.path().join("cli");
    fs::create_dir(&state).unwrap();
    fs::create_dir_all(root.join("projects/p")).unwrap();
    let line = json!({"type":"user","sessionId":"free","cwd":dir.path(),"message":{"role":"user","content":"hello"}});
    fs::write(root.join("projects/p/free.jsonl"), line.to_string()).unwrap();
    identity::NO_OPENAT2.set(true);
    assert_eq!(
        identity::open(&state)
            .unwrap_err()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .raw_os_error(),
        Some(libc::ENOSYS)
    );
    ordinary(&state, dir.path(), None).unwrap();
    assert_eq!(
        filtered_list(&state, &root, Format::Claude, 5).unwrap()[0].id,
        "free"
    );
    assert_eq!(
        filtered_transcript(&state, &root, Format::Claude, "free")
            .unwrap()
            .messages[0]
            .text,
        "hello"
    );
    assert_eq!(fs::read_dir(&state).unwrap().count(), 0);
    identity::NO_OPENAT2.set(false);
}

#[test]
fn shared_claim_filters_individual_records_after_one_proof_is_lost() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let mut f = Fixture::new();
    f.create();
    let other = f._tmp.path().join("second");
    let root = f._tmp.path().join("cli");
    let project = root.join("projects/example");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir(&other).unwrap();
    let unrelated = f._tmp.path().join("worktrees/2026/42");
    fs::create_dir_all(&unrelated).unwrap();
    let j = f.begin("turn", "15");
    j.native("known").unwrap();
    for (id, cwd) in [
        ("free", unrelated),
        ("known", f.src.clone()),
        ("secret", f.tree.cwd()),
    ] {
        let body = json!({"type":"user","sessionId":id,"cwd":cwd,"message":{"role":"user","content":"hello"}});
        fs::write(
            project.join(format!("{id}.jsonl")),
            format!("{{\"type\":\"file-history-snapshot\"}}\n{body}\n"),
        )
        .unwrap();
    }
    let proofs = journal::share(&f.state, &root).unwrap();
    for proof in &proofs {
        assert!(ordinary(&other, proof, None).is_err());
    }
    for i in 0..2 {
        if i == 1 {
            fs::remove_file(&proofs[0]).unwrap();
        }
        let visible = filtered_list(&other, &root, Format::Claude, 10).unwrap();
        assert_eq!(
            visible.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["free"]
        );
        for id in ["known", "secret"] {
            assert!(filtered_transcript(&other, &root, Format::Claude, id).is_err());
        }
        assert_eq!(
            filtered_transcript(&other, &root, Format::Claude, "free")
                .unwrap()
                .messages[0]
                .text,
            "hello"
        );
    }
    let second = fs::read(&proofs[1]).unwrap();
    fs::remove_file(&proofs[1]).unwrap();
    assert!(filtered_transcript(&other, &root, Format::Claude, "known").is_err());
    fs::write(&proofs[1], second).unwrap();
    fs::remove_file(f.state.join(journal::FILE)).unwrap();
    assert!(filtered_transcript(&other, &root, Format::Claude, "known").is_err());
}

#[test]
fn recycle_parent_and_temporary_crashes_end_on_restart() {
    for point in [
        "parent_intent",
        "parent_synced",
        "parent_saved",
        "parent_published",
        "workspace_synced",
        "workspace_published",
        "lock_anonymous",
        "relink_anonymous",
        "lock_temp",
        "relink_temp",
    ] {
        let mut f = Fixture::new();
        f.create();
        let head = f.tree.head.clone();
        let j = f.begin("recycle", "2");
        recycle::FAULT.set(point);
        assert!(
            recycle::transfer(&j, &mut f.tree, false, &head).is_err(),
            "{point}"
        );
        assert_eq!(recycle::FAULT.get(), "", "did not reach {point}");
        drop(j);
        journal::initialize(&f.state).unwrap();
        let result = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
        let moved = point.starts_with("relink_");
        if point.ends_with("_temp") || point.ends_with("_anonymous") {
            assert_eq!(result.outcome.as_deref(), Some("ended"), "{point}");
            assert_eq!(result.result.unwrap().branch_kept.is_some(), moved);
        } else {
            assert_eq!(result.outcome.as_deref(), Some("not_started"), "{point}");
        }
        let book = journal::load(&f.state).unwrap();
        book.idle(&f.tree.owner).unwrap();
        f.tree = book.record(&f.tree.owner).unwrap();
        assert_eq!(recycle::head(&f.tree).unwrap(), head);
        if !moved {
            f.transfer(false, "3").unwrap();
        }
        f.transfer(true, "4").unwrap();
        assert_eq!(fs::read(f.tree.cwd().join("file")).unwrap(), b"base\n");
    }
}

#[test]
fn parent_recovery_cannot_publish_a_replacement_directory() {
    let mut f = Fixture::new();
    f.create();
    let j = f.begin("recycle", "2");
    recycle::FAULT.set("parent_saved");
    let head = f.tree.head.clone();
    assert!(recycle::transfer(&j, &mut f.tree, false, &head).is_err());
    drop(j);
    journal::initialize(&f.state).unwrap();
    let result = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
    assert_eq!(result.outcome.as_deref(), Some("not_started"));
    let book = journal::load(&f.state).unwrap();
    let parent = f.state.join("worktree-recycle");
    let temp = f.state.join(&book.creating[&parent].1);
    fs::rename(&temp, f.state.join("original")).unwrap();
    fs::create_dir(&temp).unwrap();
    fs::write(temp.join("keep"), "user").unwrap();
    assert!(f.transfer(false, "3").is_err());
    assert_eq!(fs::read(temp.join("keep")).unwrap(), b"user");
    assert!(!parent.exists());
    assert!(f.tree.target.exists());
}

#[test]
fn shared_journal_contention_does_not_lose_a_finished_turn() {
    let mut f = Fixture::new();
    f.create();
    let j = f.begin("turn", "2");
    j.phase("started", &f.tree).unwrap();
    let guard = identity::lock(&f.state, "journal").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        tx.send(()).unwrap();
        j.end(Evidence {
            finished: Some(true),
            ..Default::default()
        })
    });
    rx.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    drop(guard);
    thread.join().unwrap().unwrap();
    journal::initialize(&f.state).unwrap();
    let result = journal::inspect(&f.state, &f.tree.owner, "turn", "2", 2, true).unwrap();
    assert_eq!(result.result.unwrap().finished, Some(true));
}

#[test]
fn simultaneous_finished_turns_on_two_trees_survive_restart() {
    let mut f = Fixture::new();
    f.create();
    let mut other = f.tree.owner.clone();
    other.tree.worktree_id = "6".into();
    other.tree.branch = "worktree/c3-w6".into();
    let mut r = Record::new(&f.state, other.clone(), f.tree.repo.clone()).unwrap();
    let create = Job::begin(&f.state, &other, "create", "2", 1, &"a".repeat(64)).unwrap();
    create::checkout(&create, &mut r).unwrap();
    create
        .end(Evidence {
            head_oid: Some(r.head.clone()),
            ..Default::default()
        })
        .unwrap();
    drop(create);
    let first = f.begin("turn", "3");
    let second = Job::begin(&f.state, &other, "turn", "4", 1, &"b".repeat(64)).unwrap();
    first.phase("started", &f.tree).unwrap();
    second.phase("started", &r).unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for job in [first, second] {
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                job.end(Evidence {
                    finished: Some(true),
                    ..Default::default()
                })
                .unwrap();
            });
        }
    });
    journal::initialize(&f.state).unwrap();
    for (owner, id) in [(&f.tree.owner, "3"), (&other, "4")] {
        let result = journal::inspect(&f.state, owner, "turn", id, 2, true).unwrap();
        assert_eq!(result.result.unwrap().finished, Some(true));
    }
}

#[test]
fn concurrent_checkouts_end_without_unknown_branch_intent() {
    let f = Fixture::new();
    let mut other = f.tree.owner.clone();
    other.tree.worktree_id = "6".into();
    other.tree.branch = "worktree/c3-w6".into();
    let r = Record::new(&f.state, other, f.tree.repo.clone()).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let state = &f.state;
    let jobs = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for (mut tree, id) in [(f.tree.clone(), "1"), (r, "2")] {
            let barrier = &barrier;
            threads.push(scope.spawn(move || {
                barrier.wait();
                let job = Job::begin(state, &tree.owner, "create", id, 1, &"a".repeat(64)).unwrap();
                let result = create::checkout(&job, &mut tree).map(|_| Evidence {
                    head_oid: Some(tree.head.clone()),
                    ..Default::default()
                });
                let reply = session::complete(&job, result).unwrap();
                (tree, id, reply.error_code)
            }));
        }
        threads
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    journal::initialize(state).unwrap();
    assert!(jobs.iter().any(|(_, _, code)| code.is_none()));
    for (tree, id, code) in jobs {
        let result = journal::inspect(state, &tree.owner, "create", id, 2, true).unwrap();
        assert_eq!(result.outcome.as_deref(), Some("ended"));
        if let Some(code) = code {
            assert_eq!(code, "busy");
            assert!(!tree.target.exists());
        } else {
            assert_eq!(tree.verify().unwrap(), tree.head);
        }
    }
}

#[test]
fn checkout_writer_contention_is_terminal_before_branch_intent() {
    let mut f = Fixture::new();
    f.create();
    let mut other = f.tree.owner.clone();
    other.tree.worktree_id = "6".into();
    other.tree.branch = "worktree/c3-w6".into();
    let mut r = Record::new(&f.state, other.clone(), f.tree.repo.clone()).unwrap();
    let writer = git::writer(&f.tree).unwrap();
    let j = Job::begin(&f.state, &other, "create", "2", 1, &"a".repeat(64)).unwrap();
    let error = create::checkout(&j, &mut r).unwrap_err();
    let answer = session::complete(&j, Err(error)).unwrap();
    assert_eq!(answer.error_code.as_deref(), Some("busy"));
    drop(j);
    drop(writer);
    journal::initialize(&f.state).unwrap();
    let result = journal::inspect(&f.state, &other, "create", "2", 2, true).unwrap();
    assert_eq!(result.outcome.as_deref(), Some("ended"));
    assert_eq!(result.phase.as_deref(), Some("reserve"));
    assert!(!r.target.exists());
    let retry = Job::begin(&f.state, &other, "create", "3", 1, &"b".repeat(64)).unwrap();
    create::checkout(&retry, &mut r).unwrap();
    assert_eq!(r.verify().unwrap(), f.tree.head);
}

#[test]
fn recovered_backlink_must_sync_before_restore_unlocks() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    let admin = f.tree.admin().unwrap().to_owned();
    for name in ["locked", "gitdir"] {
        assert_eq!(
            fs::metadata(admin.join(name)).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    let job = f.begin("restore", "3");
    let head = f.tree.head.clone();
    recycle::FAULT.set("relink");
    assert!(recycle::transfer(&job, &mut f.tree, true, &head).is_err());
    drop(job);
    recycle::FAULT.set("relink_sync");
    let result = journal::inspect(&f.state, &f.tree.owner, "restore", "3", 2, true).unwrap();
    assert_eq!(result.outcome.as_deref(), Some("unknown"));
    assert!(admin.join("locked").exists());
    let result = journal::inspect(&f.state, &f.tree.owner, "restore", "3", 3, true).unwrap();
    assert_eq!(result.result.unwrap().head_oid, Some(head));
    assert!(!admin.join("locked").exists());
}

#[test]
fn main_branch_and_tag_locks_do_not_reserve_the_linked_branch() {
    let mut f = Fixture::new();
    f.create();
    let main = raw(&f.src, &["symbolic-ref", "HEAD"]);
    for name in [format!("{main}.lock"), "refs/tags/modules.lock".into()] {
        let path = f.tree.repo.common.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "other").unwrap();
    }
    f.transfer(false, "2").unwrap();
    f.transfer(true, "3").unwrap();
}

#[test]
fn recycle_does_not_parse_ref_components_as_operation_state() {
    let mut f = Fixture::new();
    f.create();
    for name in [
        "modules",
        "sequencer",
        "rebase-merge",
        "rebase-apply",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "BISECT_START",
        "config.worktree",
        "reftable",
    ] {
        for kind in ["heads", "tags"] {
            for suffix in [name.to_string(), format!("group/{name}/leaf")] {
                raw(
                    &f.src,
                    &["update-ref", &format!("refs/{kind}/{suffix}"), "HEAD"],
                );
            }
        }
        raw(
            &f.tree.target,
            &["update-ref", &format!("refs/worktree/{name}"), "HEAD"],
        );
    }
    let before = raw(&f.src, &["show-ref"]);
    f.transfer(false, "2").unwrap();
    f.transfer(true, "3").unwrap();
    assert_eq!(raw(&f.src, &["show-ref"]), before);
}

#[test]
fn main_checkout_local_state_is_independent_but_our_own_blocks() {
    let mut f = Fixture::new();
    f.create();
    let common = f.tree.repo.common.clone();
    let admin = f.tree.admin().unwrap().to_owned();
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "BISECT_START",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "index.lock",
    ] {
        let path = common.join(name);
        if matches!(name, "rebase-apply" | "rebase-merge" | "sequencer") {
            fs::create_dir(&path).unwrap();
            if name != "sequencer" {
                fs::write(path.join("head-name"), "refs/heads/other\n").unwrap();
            }
        } else {
            fs::write(&path, format!("{}\n", f.tree.head)).unwrap();
        }
        assert_eq!(recycle::head(&f.tree).unwrap(), f.tree.head, "{name}");
        fs::rename(&path, admin.join(name)).unwrap();
        assert!(recycle::head(&f.tree).is_err(), "{name}");
        fs::rename(admin.join(name), f.state.join(name)).unwrap();
    }
    fs::write(common.join("MERGE_HEAD"), format!("{}\n", f.tree.head)).unwrap();
    for name in [
        "MERGE_HEAD.lock",
        "AUTO_MERGE.lock",
        "ORIG_HEAD.lock",
        "MERGE_MSG.lock",
    ] {
        fs::write(common.join(name), "local").unwrap();
    }
    f.transfer(false, "2").unwrap();
    f.transfer(true, "3").unwrap();
    assert!(common.join("MERGE_HEAD").exists());
}

#[test]
fn shared_writers_and_rebase_targeting_this_branch_block() {
    let mut f = Fixture::new();
    f.create();
    let common = &f.tree.repo.common;
    let admin = f.tree.admin().unwrap();
    for path in [
        common.join("packed-refs.lock"),
        common.join("config.lock"),
        common.join(format!("{}.lock", f.tree.reference())),
        admin.join("refs/worktree/nested/modules.lock"),
        admin.join("gitdir.lock"),
        admin.join("MERGE_HEAD.lock"),
        admin.join("HEAD.lock"),
        admin.join("modules"),
        admin.join("config.worktree"),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "external").unwrap();
        assert!(recycle::head(&f.tree).is_err(), "{path:?}");
        assert_eq!(fs::read(&path).unwrap(), b"external");
        fs::remove_file(path).unwrap();
    }
    let rebase = common.join("rebase-merge");
    fs::create_dir(&rebase).unwrap();
    fs::write(
        rebase.join("head-name"),
        format!("{}\n", f.tree.reference()),
    )
    .unwrap();
    assert!(recycle::head(&f.tree).is_err());
    fs::write(rebase.join("head-name"), "refs/heads/other\n").unwrap();
    fs::write(
        rebase.join("update-refs"),
        format!("{}\n{}\n{}\n", f.tree.reference(), f.tree.head, f.tree.head),
    )
    .unwrap();
    assert!(recycle::head(&f.tree).is_err());
}

#[test]
fn main_config_is_checked_separately_from_operation_state() {
    let mut f = Fixture::new();
    f.create();
    fs::write(
        f.tree.repo.common.join("config.worktree"),
        "[include]\npath = /outside\n",
    )
    .unwrap();
    assert_eq!(
        session::error(&recycle::head(&f.tree).unwrap_err()),
        "unsafe"
    );
}

#[test]
fn initialized_main_submodule_does_not_belong_to_the_linked_tree() {
    let mut f = Fixture::new();
    f.create();
    let sub = f._tmp.path().join("child");
    fs::create_dir(&sub).unwrap();
    raw(&sub, &["init", "-q"]);
    raw(
        &sub,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=a@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "child",
        ],
    );
    raw(
        &f.src,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &format!("file://{}", sub.display()),
            "child",
        ],
    );
    let module = f.tree.repo.common.join("modules/child");
    let before = fs::read(module.join("config")).unwrap();
    f.transfer(false, "2").unwrap();
    f.transfer(true, "3").unwrap();
    assert_eq!(fs::read(module.join("config")).unwrap(), before);
    raw(&f.src, &["config", "submodule.child.update", "!unsafe"]);
    assert!(recycle::head(&f.tree).is_err());
}

#[test]
fn reftable_uses_git_for_head_and_receipts_and_checks_table_locks() {
    let version = raw(Path::new("/"), &["--version"]);
    let mut parts = version
        .trim_start_matches("git version ")
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0));
    // Older Git cannot create such a repository, so it cannot meet one either.
    if (parts.next(), parts.next()) < (Some(2), Some(45)) {
        eprintln!("skipped: {version} has no reftable support");
        return;
    }
    let mut f = Fixture::init(&["init", "-q", "--ref-format=reftable"]);
    let book = journal::load(&f.state).unwrap();
    assert_eq!(
        remove::unrecorded(&f.state, &book, &f.tree.owner, &f.tree.head)
            .unwrap()
            .branch_kept,
        Some(false)
    );
    f.create();
    for dir in [&*f.tree.repo.common, f.tree.admin().unwrap()] {
        let lock = dir.join("reftable/tables.list.lock");
        fs::File::create_new(&lock).unwrap();
        assert!(recycle::head(&f.tree).is_err());
        fs::remove_file(lock).unwrap();
    }
    let head = f.tree.head.clone();
    fs::write(f.tree.cwd().join("file"), "new").unwrap();
    raw(&f.tree.target, &["add", "sub/file"]);
    let index = f.tree.admin().unwrap().join("index");
    let original = fs::read(&index).unwrap();
    let before = diff::snapshot(&f.tree, &head).unwrap();
    let preview = diff::preview_with(&f.tree, || {
        assert_eq!(f.tree.verify().unwrap(), head);
        assert_eq!(fs::read(&index).unwrap(), original);
        assert_eq!(diff::snapshot(&f.tree, &head).unwrap(), before);
    })
    .unwrap();
    assert_eq!(preview.head_oid.as_ref(), Some(&head));
    assert_eq!(preview.files.as_ref().unwrap().len(), 1);
    assert_eq!(preview.files.as_ref().unwrap()[0].kind, "staged");
    let token = preview.index_token.unwrap();
    assert_eq!(token, before.0);
    let j = f.begin("commit", "2");
    let result = commit::commit(&j, &mut f.tree, &head, &token, "reftable").unwrap();
    assert_eq!(
        result.commit_oid,
        Some(raw(&f.tree.target, &["rev-parse", "HEAD"]))
    );
    j.end(result).unwrap();
    drop(j);
    f.transfer(false, "3").unwrap();
    f.transfer(true, "4").unwrap();
    assert_eq!(f.tree.verify().unwrap(), f.tree.head);
}
#[test]
fn recycle_parent_permissions_must_remain_private() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    for dir in ["worktree-recycle", "worktree-recycle/2"] {
        assert_eq!(
            fs::metadata(f.state.join(dir))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o700
        );
    }
    fs::set_permissions(
        f.state.join("worktree-recycle"),
        fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    assert!(f.transfer(true, "3").is_err());
    assert!(f.tree.bin().unwrap().is_dir());
    assert!(!f.tree.target.exists());
}
#[test]
fn broken_branch_is_not_proof_of_no_branch() {
    let f = Fixture::new();
    let reference = f.tree.repo.common.join(f.tree.reference());
    fs::create_dir_all(reference.parent().unwrap()).unwrap();
    fs::write(&reference, "not-a-commit\n").unwrap();
    let book = journal::load(&f.state).unwrap();
    assert!(remove::unrecorded(&f.state, &book, &f.tree.owner, &f.tree.repo.oid).is_err());
    assert_eq!(fs::read(reference).unwrap(), b"not-a-commit\n");
}
#[test]
fn actual_mount_crossing_fails_during_handle_walk() {
    let err = identity::beneath(Path::new("/"), Path::new("/proc")).unwrap_err();
    assert_eq!(
        err.downcast_ref::<std::io::Error>().unwrap().raw_os_error(),
        Some(libc::EXDEV)
    );
}
#[test]
fn register_failure_with_proven_branch_only_can_be_rechecked_after_restart() {
    let mut f = Fixture::new();
    let mut j = f.begin("create", "1");
    j.stop_after(4);
    assert!(create::checkout(&j, &mut f.tree).is_err());
    let result = session::complete(&j, Err(anyhow::anyhow!("failed"))).unwrap();
    assert_eq!(result.error_code.as_deref(), Some("failed"));
    drop(j);
    journal::initialize(&f.state).unwrap();
    let _job = f.begin("remove", "2");
    let r = journal::load(&f.state)
        .unwrap()
        .record(&f.tree.owner)
        .unwrap();
    assert_eq!(
        remove::verify(&r, true, None).unwrap().branch_kept,
        Some(true)
    );
}
#[test]
fn branch_must_be_direct_and_not_an_alias_to_the_same_commit() {
    let mut f = Fixture::new();
    f.create();
    let source = raw(&f.src, &["symbolic-ref", "HEAD"]);
    raw(&f.src, &["symbolic-ref", &f.tree.reference(), &source]);
    assert!(recycle::head(&f.tree).is_err());
    assert!(f.transfer(false, "2").is_err());
    assert!(f.tree.target.exists());
}
#[test]
fn observe_end_while_original_job_still_holds_reservation_waits_for_release() {
    let mut f = Fixture::new();
    f.create();
    let j = f.begin("recycle", "2");
    let head = f.tree.head.clone();
    let result = recycle::transfer(&j, &mut f.tree, false, &head).unwrap();
    j.end(result).unwrap();
    let seen = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
    assert_eq!(seen.outcome.as_deref(), Some("unknown"));
    drop(j);
    let seen = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
    assert_eq!(seen.result.unwrap().head_oid, Some(head));
}
#[test]
fn ordinary_and_file_paths_cannot_enter_bin_through_alias_or_empty_installation() {
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    let b = f.tree.bin().unwrap();
    let other = f._tmp.path().join("other");
    fs::create_dir(&other).unwrap();
    let alias = f._tmp.path().join("bin");
    std::os::unix::fs::symlink(&b, &alias).unwrap();
    for state in [&other, &f.state] {
        for path in [&alias, &b] {
            assert!(ordinary(state, path, None).is_err());
            assert!(ordinary(state, &path.join("new"), None).is_err());
            assert!(
                !protection(state, None, Some(path))
                    .unwrap()
                    .unwrap()
                    .allowed(path)
            );
        }
    }
    for path in [
        f.state.join(journal::FILE),
        f.state.join(journal::HISTORY),
        f.state.join("worktree-locks"),
        f.tree.admin().unwrap().to_owned(),
    ] {
        assert!(ordinary(&f.state, &path, None).is_err());
    }
    let (_, _) = installation(&other).unwrap();
    assert!(ordinary(&other, &other.join(journal::FILE), None).is_ok());
    assert!(ordinary(&other, &f.src, None).is_ok());
}
#[test]
fn git_prune_dry_run_respects_recycle_lock_and_manual_resolution_needs_both_names() {
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    let b = f.tree.bin().unwrap();
    let saved = f._tmp.path().join("kept");
    fs::rename(&b, &saved).unwrap();
    assert!(
        raw(
            &f.src,
            &[
                "worktree",
                "prune",
                "--dry-run",
                "--verbose",
                "--expire",
                "now"
            ]
        )
        .is_empty()
    );
    assert!(remove::verify(&f.tree, true, None).is_err());
    fs::rename(&saved, &b).unwrap();
    raw(&f.src, &["worktree", "unlock", b.to_str().unwrap()]);
    raw(&f.src, &["worktree", "remove", b.to_str().unwrap()]);
    assert_eq!(
        remove::verify(&f.tree, true, None).unwrap().branch_kept,
        Some(true)
    );
    fs::create_dir(&f.tree.target).unwrap();
    assert!(remove::verify(&f.tree, true, None).is_err());
}
#[test]
fn older_completed_commit_cannot_be_forgotten_by_a_replaced_summary() {
    let mut f = Fixture::new();
    f.create();
    let start = f.tree.head.clone();
    raw(
        &f.tree.target,
        &["commit", "--allow-empty", "-qm", "recorded"],
    );
    let committed = raw(&f.tree.target, &["rev-parse", "HEAD"]);
    let j = f.begin("commit", "2");
    j.end(Evidence {
        commit_oid: Some(committed.clone()),
        ..Default::default()
    })
    .unwrap();
    drop(j);
    raw(&f.tree.target, &["update-ref", "HEAD", &start, &committed]);
    assert_eq!(
        session::error(&recycle::head(&f.tree).unwrap_err()),
        "diverged"
    );
    assert!(diff::preview(&f.tree).is_err());
    raw(&f.tree.target, &["update-ref", "HEAD", &committed, &start]);
    assert_eq!(recycle::head(&f.tree).unwrap(), committed);
}
#[test]
fn observation_and_late_inspect_leave_journal_file_untouched() {
    let mut f = Fixture::new();
    f.create();
    let j = f.begin("recycle", "2");
    let file = f.state.join(journal::FILE);
    let id = identity::id(&file).unwrap();
    for seal in [false, true] {
        let reply = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, seal).unwrap();
        assert_eq!(reply.outcome.as_deref(), Some("unknown"));
        assert_eq!(identity::id(&file).unwrap(), id);
    }
    j.phase("reserved", &f.tree).unwrap();
}
#[test]
fn source_identity_and_admin_files_cannot_be_replaced_before_move() {
    for source in [false, true] {
        let mut f = Fixture::new();
        f.create();
        let path = if source {
            f.src.join("sub")
        } else {
            f.tree.admin().unwrap().join("gitdir")
        };
        fs::rename(&path, f.state.join("saved")).unwrap();
        if source {
            fs::create_dir(path).unwrap();
        } else {
            fs::copy(f.state.join("saved"), path).unwrap();
        }
        assert!(f.transfer(false, "2").is_err());
        assert!(f.tree.target.exists());
    }
}
#[test]
fn missing_history_and_ledger_do_not_allow_reinitialization_after_manual_removal() {
    let mut f = Fixture::new();
    f.create();
    raw(
        &f.src,
        &["worktree", "remove", f.tree.target.to_str().unwrap()],
    );
    fs::remove_dir(f.tree.target.parent().unwrap()).unwrap();
    fs::remove_dir(f.state.join("worktrees")).unwrap();
    fs::remove_file(f.state.join(journal::HISTORY)).unwrap();
    fs::remove_file(f.state.join(journal::FILE)).unwrap();
    assert!(journal::initialize(&f.state).is_err());
    assert!(ordinary(&f.state, &f.src, None).is_err());
}
#[test]
fn local_locks_release_even_with_a_pre_exec_duplicate() {
    let a = Fixture::new();
    let b = Fixture::new();
    assert_ne!(
        journal::registries(&a.state).unwrap(),
        journal::registries(&b.state).unwrap()
    );
    for key in [
        "installation",
        "journal",
        &a.tree.owner.key(),
        &a.tree.repo.identity,
    ] {
        let guard = identity::lock(&a.state, key).unwrap();
        let duplicate = guard.0.try_clone().unwrap();
        let _independent = identity::lock(&b.state, key).unwrap();
        assert!(identity::lock(&a.state, key).is_err());
        drop(guard);
        let _next = identity::lock(&a.state, key).unwrap();
        drop(duplicate);
        assert!(identity::lock(&a.state, key).is_err());
    }
}

#[test]
fn early_return_keeps_descendant_writer_locked_until_last_close() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let mut f = Fixture::new();
    f.create();
    let output = f.src.join("child-write");
    // A file as signal: no descriptor of the shell can replace the writer's.
    let go = f.src.join("go");
    let mut child = None;
    let mut launch = || -> Result<()> {
        let writer = git::writer(&f.tree)?;
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(r#"(echo ready; while [ ! -e "$2" ]; do sleep 0.05; done; printf 'still writing' > "$1") & exit 0"#)
            .arg("writer")
            .arg(&output)
            .arg(&go)
            .stdout(Stdio::piped());
        git::inherit(&mut cmd, &writer)?;
        child = Some(cmd.spawn()?);
        bail!("parent returned early")
    };
    assert_eq!(launch().unwrap_err().to_string(), "parent returned early");
    let mut child = child.unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    assert!(child.wait().unwrap().success());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    assert!(git::writer(&f.tree).is_err());
    fs::write(&go, "").unwrap();
    assert_eq!(reader.read_line(&mut line).unwrap(), 0);
    assert_eq!(fs::read(output).unwrap(), b"still writing");
    git::writer(&f.tree).unwrap();
}

#[test]
fn surviving_child_keeps_writer_occupied_after_parent_handle_closes() {
    let mut f = Fixture::new();
    f.create();
    let mut j = f.begin("recycle", "2");
    let head = f.tree.head.clone();
    j.stop_after(5);
    assert!(recycle::transfer(&j, &mut f.tree, false, &head).is_err());
    let guard = git::writer(&f.tree).unwrap();
    let mut cmd = Command::new("/usr/bin/cat");
    cmd.stdin(std::process::Stdio::piped());
    git::inherit(&mut cmd, &guard).unwrap();
    let mut child = cmd.spawn().unwrap();
    drop(guard);
    drop(j);
    let result = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
    assert_eq!(result.outcome.as_deref(), Some("unknown"));
    assert!(!f.tree.target.exists());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let result = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
    assert_eq!(result.result.unwrap().head_oid, Some(head));
}
#[test]
fn physical_changes_before_sync_need_inspect_and_never_repeat_rename() {
    for (point, restore) in [
        ("lock", false),
        ("rename", false),
        ("relink", false),
        ("rename", true),
        ("relink", true),
        ("unlock", true),
        ("disk_full", false),
    ] {
        let mut f = Fixture::new();
        f.create();
        if restore {
            f.transfer(false, "2").unwrap();
        }
        let action = if restore { "restore" } else { "recycle" };
        let j = f.begin(action, "3");
        let head = f.tree.head.clone();
        recycle::FAULT.set(point);
        let attempt = recycle::transfer(&j, &mut f.tree, restore, &head);
        assert!(attempt.is_err());
        assert!(session::complete(&j, attempt).is_err());
        drop(j);
        let a = f.tree.target.exists();
        if point == "rename" && !restore {
            raw(&f.src, &["commit", "--allow-empty", "-qm", "during"]);
            raw(&f.src, &["update-ref", &f.tree.reference(), "HEAD", &head]);
        }
        let r = journal::inspect(&f.state, &f.tree.owner, action, "3", 2, true).unwrap();
        assert_eq!(a, f.tree.target.exists());
        assert_eq!(r.outcome.as_deref(), Some("ended"), "{point}");
        if a == restore {
            let tip = raw(&f.src, &["rev-parse", &f.tree.reference()]);
            assert_eq!(r.result.unwrap().head_oid, Some(tip));
        } else {
            assert!(r.result.unwrap().error_code.is_some());
        }
    }
}
#[test]
fn ambiguous_landing_does_not_unlink_or_repair() {
    for both in [true, false] {
        let mut f = Fixture::new();
        f.create();
        let mut j = f.begin("recycle", "2");
        j.stop_after(5);
        let head = f.tree.head.clone();
        assert!(recycle::transfer(&j, &mut f.tree, false, &head).is_err());
        drop(j);
        let b = f.tree.bin().unwrap();
        if both {
            fs::create_dir(&f.tree.target).unwrap();
        } else {
            fs::rename(&b, f.src.join("saved")).unwrap();
        }
        let dir = f.tree.admin().unwrap();
        let old = fs::read(dir.join("gitdir")).unwrap();
        let result = journal::inspect(&f.state, &f.tree.owner, "recycle", "2", 2, true).unwrap();
        assert_eq!(result.outcome.as_deref(), Some("unknown"));
        assert_eq!(old, fs::read(dir.join("gitdir")).unwrap());
        assert!(dir.join("locked").exists());
        assert!(
            journal::load(&f.state)
                .unwrap()
                .idle(&f.tree.owner)
                .is_err()
        );
    }
}
#[test]
fn branch_receipt_without_binding_is_required_and_sufficient_after_manual_resolution() {
    let mut f = Fixture::new();
    let mut j = f.begin("create", "1");
    j.stop_after(3);
    assert!(create::checkout(&j, &mut f.tree).is_err());
    assert!(f.tree.binding.is_none() && f.tree.root.is_none());
    let current = journal::load(&f.state)
        .unwrap()
        .record(&f.tree.owner)
        .unwrap();
    assert_eq!(
        remove::verify(&current, true, None).unwrap().head_oid,
        Some(current.head.clone())
    );
    let mut no_receipt = current;
    no_receipt.branch_created = false;
    assert!(remove::verify(&no_receipt, true, None).is_err());
}
#[test]
fn git_unlock_invalidates_our_lock_even_if_reason_is_copied() {
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    let b = f.tree.bin().unwrap();
    let lock = f.tree.admin().unwrap().join("locked");
    let keep_open = fs::File::open(&lock).unwrap();
    let token = fs::read(&lock).unwrap();
    raw(&f.src, &["worktree", "unlock", b.to_str().unwrap()]);
    fs::write(&lock, &token).unwrap();
    assert!(f.transfer(true, "3").is_err());
    assert_eq!(fs::read(lock).unwrap(), token);
    assert!(b.exists());
    drop(keep_open);
}
#[test]
fn protected_parents_nested_repos_gitlinks_and_cross_mount() {
    let mut f = Fixture::new();
    f.create();
    raw(&f.tree.target, &["init", "-q", "nested"]);
    assert!(f.transfer(false, "2").is_err());
    let mut f = Fixture::new();
    f.create();
    raw(
        &f.tree.target,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},module", f.tree.head),
        ],
    );
    assert!(f.transfer(false, "2").is_err());
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    let parent = f.state.join("worktree-recycle/2");
    fs::rename(&parent, f.state.join("saved")).unwrap();
    fs::create_dir(&parent).unwrap();
    assert!(f.transfer(true, "3").is_err());
    assert!(f.state.join("saved/5/sub/file").exists());
    assert!(identity::beneath(Path::new("/"), Path::new("/proc/self")).is_err());
    assert!(identity::persistent(&fs::File::open("/proc").unwrap()).is_err());
}
impl Fixture {
    fn transfer(&mut self, restore: bool, id: &str) -> Result<()> {
        let j = self.begin(if restore { "restore" } else { "recycle" }, id);
        let expected = self.tree.head.clone();
        let e = recycle::transfer(&j, &mut self.tree, restore, &expected)?;
        assert_eq!(e.branch_kept, Some(true));
        assert_eq!(e.head_oid.as_ref(), Some(&self.tree.head));
        j.end(e)
    }
}
#[test]
fn recycle_preserves_index_private_history_and_local_files() {
    use std::os::unix::fs::MetadataExt;
    for conflict in [false, true] {
        let mut f = Fixture::new();
        f.create();
        let a = f.tree.target.clone();
        let b = f.state.join("worktree-recycle/2/5");
        raw(&a, &["commit", "--allow-empty", "-qm", "local"]);
        let local = raw(&a, &["rev-parse", "HEAD"]);
        raw(&a, &["update-ref", "HEAD", &f.tree.head, &local]);
        raw(&a, &["update-ref", "refs/worktree/private", "HEAD"]);
        fs::create_dir(a.join("empty")).unwrap();
        for n in ["hidden", ".secret", "extra", "sub/file"] {
            fs::write(a.join(n), n).unwrap();
        }
        raw(&a, &["add", "extra"]);
        fs::write(a.join("extra"), "unstaged").unwrap();
        raw(&a, &["update-index", "--assume-unchanged", "sub/file"]);
        if conflict {
            use std::io::Write;
            let blob = raw(&a, &["rev-parse", "HEAD:sub/file"]);
            let mut child = Command::new("/usr/bin/git")
                .current_dir(&a)
                .args(["update-index", "--index-info"])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(
                child.stdin.take().unwrap(),
                "100644 {blob} 2\tconflict\n100644 {blob} 3\tconflict"
            )
            .unwrap();
            assert!(child.wait().unwrap().success());
            assert!(!raw(&a, &["ls-files", "-u"]).is_empty());
        }
        let index = f.tree.admin().unwrap().join("index");
        let before = fs::read(&index).unwrap();
        let mode = fs::metadata(a.join("extra")).unwrap().mode();
        let pointer = fs::read(a.join(".git")).unwrap();
        f.transfer(false, "2").unwrap();
        assert!(!a.exists());
        assert!(f.tree.verify().is_err());
        assert_eq!(recycle::head(&f.tree).unwrap(), f.tree.head);
        assert!(ordinary(&f.state, &b.join("hidden"), None).is_err());
        assert!(
            !protection(&f.state, None, Some(&b))
                .unwrap()
                .unwrap()
                .allowed(&b)
        );
        assert!(raw(&f.src, &["worktree", "list", "--porcelain"]).contains("locked "));
        for args in [
            vec!["lock", b.to_str().unwrap()],
            vec!["move", b.to_str().unwrap(), a.to_str().unwrap()],
            vec!["remove", b.to_str().unwrap()],
        ] {
            assert!(
                !Command::new("/usr/bin/git")
                    .current_dir(&f.src)
                    .arg("worktree")
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        journal::initialize(&f.state).unwrap();
        assert_eq!(fs::read(&index).unwrap(), before);
        f.transfer(true, "3").unwrap();
        assert!(!b.exists());
        assert_eq!(fs::read(index).unwrap(), before);
        assert_eq!(fs::read(a.join(".git")).unwrap(), pointer);
        assert_eq!(fs::metadata(a.join("extra")).unwrap().mode(), mode);
        assert!(a.join("empty").is_dir());
        assert_eq!(fs::read(a.join("extra")).unwrap(), b"unstaged");
        for n in ["hidden", ".secret", "sub/file"] {
            assert_eq!(fs::read(a.join(n)).unwrap(), n.as_bytes());
        }
        assert_eq!(
            raw(&a, &["rev-parse", "refs/worktree/private"]),
            f.tree.head
        );
        assert!(raw(&a, &["reflog", "--format=%H", "HEAD"]).contains(&local));
        assert_eq!(f.tree.verify().unwrap(), f.tree.repo.oid);
    }
}
#[test]
fn recycle_refuses_foreign_lock_link_occupied_parent_and_stale_registration() {
    let mut f = Fixture::new();
    f.create();
    let lock = f.tree.admin().unwrap().join("locked");
    fs::write(&lock, "foreign\n").unwrap();
    assert!(f.transfer(false, "2").is_err());
    assert_eq!(fs::read(lock).unwrap(), b"foreign\n");
    let mut f = Fixture::new();
    f.create();
    std::os::unix::fs::symlink(&f.src, f.tree.cwd().join("link")).unwrap();
    assert!(f.transfer(false, "2").is_err());
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    fs::create_dir(&f.tree.target).unwrap();
    assert!(f.transfer(true, "3").is_err());
    assert!(f.tree.target.is_dir());
    assert!(f.state.join("worktree-recycle/2/5/sub/file").exists());
    let mut f = Fixture::new();
    f.create();
    f.transfer(false, "2").unwrap();
    raw(
        &f.src,
        &[
            "worktree",
            "add",
            "--detach",
            f.tree.target.to_str().unwrap(),
        ],
    );
    fs::rename(&f.tree.target, f.src.join("side")).unwrap();
    assert!(f.transfer(true, "3").is_err());
    assert!(!f.tree.target.exists());
    assert!(f.src.join("side/.git").exists());
}
#[test]
fn takeover_does_not_fence_running_writer_or_move_again() {
    for restore in [false, true] {
        for n in 1..=if restore { 10 } else { 11 } {
            let mut f = Fixture::new();
            f.create();
            if restore {
                f.transfer(false, "2").unwrap();
            }
            let action = if restore { "restore" } else { "recycle" };
            let mut j = f.begin(action, "3");
            let r = journal::inspect(&f.state, &f.tree.owner, action, "3", 2, true).unwrap();
            assert!(matches!(r.outcome.as_deref(), Some("running" | "unknown")));
            j.phase("reserved", &f.tree).unwrap();
            let expected = f.tree.head.clone();
            j.stop_after(n);
            let err = recycle::transfer(&j, &mut f.tree, restore, &expected).unwrap_err();
            assert_eq!(err.to_string(), "injected interruption");
            drop(j);
            let at_a = f.tree.target.exists();
            journal::initialize(&f.state).unwrap();
            let observe = journal::inspect(&f.state, &f.tree.owner, action, "3", 2, false).unwrap();
            assert_eq!(observe.outcome.as_deref(), Some("unknown"));
            let result = journal::inspect(&f.state, &f.tree.owner, action, "3", 2, true).unwrap();
            assert_eq!(f.tree.target.exists(), at_a);
            assert_eq!(result.outcome.as_deref(), Some("ended"), "{action} {n}");
            assert_eq!(
                result.result.unwrap().branch_kept.is_some(),
                at_a == restore
            );
            let record = journal::load(&f.state)
                .unwrap()
                .record(&f.tree.owner)
                .unwrap();
            assert_eq!(recycle::head(&record).unwrap(), expected);
            assert!(journal::inspect(&f.state, &f.tree.owner, action, "3", 1, true).is_err());
        }
    }
}
#[test]
fn recycle_head_fast_forward_then_divergence_preserves_receipt() {
    let mut f = Fixture::new();
    f.create();
    let old = f.tree.head.clone();
    raw(
        &f.tree.target,
        &["commit", "--allow-empty", "-qm", "forward"],
    );
    let expected = raw(&f.tree.target, &["rev-parse", "HEAD"]);
    let j = f.begin("recycle", "2");
    assert_eq!(
        session::error(&recycle::transfer(&j, &mut f.tree, false, &old).unwrap_err()),
        w::STALE_PREVIEW
    );
    f.tree.head = recycle::head(&f.tree).unwrap();
    let e = recycle::transfer(&j, &mut f.tree, false, &expected).unwrap();
    j.end(e).unwrap();
    drop(j);
    let b = f.state.join("worktree-recycle/2/5");
    raw(&b, &["commit", "--allow-empty", "-qm", "after"]);
    let tip = recycle::head(&f.tree).unwrap();
    assert_ne!(tip, expected);
    raw(&b, &["update-ref", "HEAD", &old, &tip]);
    assert_eq!(
        session::error(&recycle::head(&f.tree).unwrap_err()),
        "diverged"
    );
    assert_eq!(
        journal::load(&f.state)
            .unwrap()
            .record(&f.tree.owner)
            .unwrap()
            .head,
        expected
    );
}
#[test]
fn recheck_without_record_requires_probe_and_both_names_free() {
    let f = Fixture::new();
    let book = journal::load(&f.state).unwrap();
    assert!(!book.trees.contains_key(&f.tree.owner.key()));
    let verify = |oid: &str| remove::unrecorded(&f.state, &book, &f.tree.owner, oid);
    assert_eq!(verify(&f.tree.repo.oid).unwrap().branch_kept, Some(false));
    assert!(verify(&"0".repeat(40)).is_err());
    fs::create_dir_all(f.state.join("worktree-recycle/2/5")).unwrap();
    assert!(verify(&f.tree.repo.oid).is_err());
}

#[test]
fn second_installation_cannot_import_shared_cli_records() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let mut f = Fixture::new();
    f.create();
    let other = f._tmp.path().join("second");
    fs::create_dir(&other).unwrap();
    assert_ne!(
        journal::initialize(&other).unwrap(),
        f.tree.owner.installation_id
    );
    let root = f._tmp.path().join("cli");
    fs::create_dir(&root).unwrap();
    journal::share(&f.state, &root).unwrap();
    let alias = f._tmp.path().join("alias");
    std::os::unix::fs::symlink(f.tree.cwd(), &alias).unwrap();
    let turn = f.begin("turn", "11");
    turn.native("known").unwrap();
    turn.end(Evidence {
        finished: Some(true),
        ..Default::default()
    })
    .unwrap();
    drop(turn);
    let mut records = Vec::new();
    for (id, cwd) in [
        ("private", f.tree.cwd()),
        ("alias", alias),
        ("unknown", PathBuf::new()),
        ("known", f.src.clone()),
    ] {
        let codex = json!({"type":"session_meta","payload":{"id":id,"cwd":cwd}});
        let message = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"secret"}]}});
        let claude = json!({"type":"user","cwd":cwd,"sessionId":id,"message":{"role":"user","content":"secret"}});
        for (name, contents) in [
            (
                format!("sessions/rollout-{id}.jsonl"),
                format!("{codex}\n{message}\n"),
            ),
            (format!("projects/p/{id}.jsonl"), format!("{claude}\n")),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &contents).unwrap();
            records.push((path, contents));
        }
    }
    let check = |home: &Path| {
        for format in [Format::Claude, Format::Codex] {
            assert!(filtered_list(&other, home, format, 10).unwrap().is_empty());
            for id in ["private", "alias", "unknown", "known"] {
                assert_eq!(
                    filtered_transcript(&other, home, format, id)
                        .unwrap_err()
                        .to_string(),
                    "agents.nativeSessionMissing"
                );
            }
        }
        for (path, contents) in &records {
            assert_eq!(
                &fs::read_to_string(home.join(path.strip_prefix(&root).unwrap())).unwrap(),
                contents
            );
        }
    };
    check(&root);
    raw(
        &f.src,
        &["worktree", "remove", f.tree.target.to_str().unwrap()],
    );
    check(&root);
    let renamed = other.join("renamed-cli");
    fs::rename(&root, &renamed).unwrap();
    check(&renamed);
}

#[test]
fn manifest_refusal_has_durable_reservation_and_can_be_rechecked() {
    let mut f = Fixture::new();
    fs::write(f.src.join(".gitattributes"), "* text=auto\n").unwrap();
    raw(&f.src, &["add", ".gitattributes"]);
    raw(&f.src, &["commit", "-qm", "attributes"]);
    f.tree.repo.oid = raw(&f.src, &["rev-parse", "HEAD"]);
    f.tree.head = f.tree.repo.oid.clone();
    let job = f.begin("create", "1");
    let err = create::checkout(&job, &mut f.tree).unwrap_err();
    assert_eq!(err.to_string(), "unsafe");
    assert_eq!(
        session::complete(&job, Err(err))
            .unwrap()
            .error_code
            .as_deref(),
        Some("unsafe")
    );
    drop(job);
    let ledger = journal::load(&f.state).unwrap();
    let reserved = ledger.record(&f.tree.owner).unwrap();
    assert!(ledger.never_created(&reserved.owner));
    assert_eq!(
        remove::verify_uncreated(&reserved, &ledger)
            .unwrap()
            .branch_kept,
        Some(false)
    );
    assert!(!reserved.target.exists());
    let retry = f.begin("create", "2");
    assert_eq!(
        create::checkout(&retry, &mut f.tree)
            .unwrap_err()
            .to_string(),
        "unsafe"
    );
}

#[test]
fn inspect_after_uncreated_removal_receipt_needs_the_same_absence_proof() {
    let mut f = Fixture::new();
    let j = f.begin("create", "1");
    j.phase("reserve", &f.tree).unwrap();
    session::complete(&j, Err(anyhow::anyhow!("unsafe"))).unwrap();
    drop(j);
    let removal = f.begin("remove", "2");
    removal.phase("remove", &f.tree).unwrap();
    let ledger = journal::load(&f.state).unwrap();
    remove::verify_uncreated(&f.tree, &ledger).unwrap();
    f.tree.removed = true;
    removal.phase("remove", &f.tree).unwrap();
    drop(removal);
    let inspected = journal::inspect(&f.state, &f.tree.owner, "remove", "2", 2, true).unwrap();
    assert_eq!(inspected.outcome.as_deref(), Some("ended"));
    let result = inspected.result.unwrap();
    assert_eq!(result.branch_kept, Some(false));
    assert!(result.head_oid.is_none());
}
#[test]
fn login_loss_after_checkout_can_retry_without_writing_files() {
    let mut f = Fixture::new();
    let j = f.begin("create", "1");
    create::checkout(&j, &mut f.tree).unwrap();
    let failed = session::complete(&j, Err(anyhow::anyhow!("login_required"))).unwrap();
    assert_eq!(failed.error_code.as_deref(), Some("login_required"));
    drop(j);
    journal::initialize(&f.state).unwrap();
    let observed = journal::inspect(&f.state, &f.tree.owner, "create", "1", 2, true).unwrap();
    assert_eq!(observed.outcome.as_deref(), Some("ended"));
    assert_eq!(
        observed.result.unwrap().error_code.as_deref(),
        Some("login_required")
    );
    let j = f.begin("create", "2");
    let current = journal::load(&f.state)
        .unwrap()
        .record(&f.tree.owner)
        .unwrap();
    let original = identity::id(&current.cwd().join("file")).unwrap();
    create::resume_checkout(&j, &current, &f.tree.repo).unwrap();
    assert_eq!(identity::id(&current.cwd().join("file")).unwrap(), original);
    let mut bound = current.clone();
    let exe = f.src.join("sub/file");
    let binding = Binding {
        execution_user: "tester".into(),
        execution_identity: "test".into(),
        executable: exe.to_str().unwrap().into(),
        canonical_directory: current.cwd().to_str().unwrap().into(),
    };
    let env = super::super::provision::Environment {
        home: Some(f.src.clone()),
        executable: Some(exe),
    };
    let result = session::bind_checkout(&j, &mut bound, binding, &env);
    let response = session::complete(&j, result).unwrap();
    assert!(response.binding.is_some());
    assert_eq!(response.head_oid.as_deref(), Some(f.tree.repo.oid.as_str()));
    drop(j);
    let receipt = journal::inspect(&f.state, &f.tree.owner, "create", "2", 2, true).unwrap();
    assert_eq!(receipt.outcome.as_deref(), Some("ended"));
    assert!(receipt.result.unwrap().binding.is_some());
    let _next = f.begin("turn", "3");
}

#[test]
fn login_retry_rejects_changed_checkout_without_overwrite() {
    let mut f = Fixture::new();
    let first = f.begin("create", "1");
    create::checkout(&first, &mut f.tree).unwrap();
    session::complete(&first, Err(anyhow::anyhow!("login_required"))).unwrap();
    drop(first);
    let j = f.begin("create", "2");
    let current = journal::load(&f.state)
        .unwrap()
        .record(&f.tree.owner)
        .unwrap();
    fs::write(current.cwd().join("file"), "user change").unwrap();
    assert!(create::resume_checkout(&j, &current, &f.tree.repo).is_err());
    assert_eq!(
        fs::read(current.cwd().join("file")).unwrap(),
        b"user change"
    );
}

#[test]
fn partial_checkout_cannot_be_ended_as_login_failure() {
    let f = Fixture::new();
    let j = f.begin("create", "1");
    j.phase("checkout", &f.tree).unwrap();
    assert!(session::complete(&j, Err(anyhow::anyhow!("login_required"))).is_err());
    drop(j);
    let observed = journal::inspect(&f.state, &f.tree.owner, "create", "1", 2, true).unwrap();
    assert_eq!(observed.outcome.as_deref(), Some("unknown"));
    assert!(Job::begin(&f.state, &f.tree.owner, "create", "2", 1, &"a".repeat(64)).is_err());
}

#[test]
fn partial_add_preview_preserves_real_index_and_skips_stat_only_changes() {
    let mut f = Fixture::new();
    f.create();
    fs::write(f.tree.cwd().join("file"), "staged").unwrap();
    raw(&f.tree.target, &["add", "sub/file"]);
    let index = f.tree.admin().unwrap().join("index");
    let original = fs::read(&index).unwrap();
    let first = diff::preview(&f.tree).unwrap();
    let files = first.files.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "sub/file");
    assert_eq!(files[0].kind, "staged");
    fs::write(f.tree.cwd().join("file"), "edited").unwrap();
    let second = diff::preview(&f.tree).unwrap();
    assert_eq!(second.index_token, first.index_token);
    let files = second.files.unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[1].kind, "unstaged");
    assert_eq!(files[1].path, "sub/file");
    assert_eq!(fs::read(index).unwrap(), original);
}

#[test]
fn git_add_during_diff_invalidates_only_the_preview() {
    let mut f = Fixture::new();
    f.create();
    fs::write(f.tree.cwd().join("file"), "edit").unwrap();
    let err = diff::preview_with(&f.tree, || {
        raw(&f.tree.target, &["add", "sub/file"]);
    })
    .unwrap_err();
    assert_eq!(session::error(&err), w::STALE_PREVIEW);
    assert_eq!(
        diff::preview(&f.tree).unwrap().files.unwrap()[0].kind,
        "staged"
    );
    let err = diff::preview_with(&f.tree, || {
        raw(&f.tree.target, &["commit", "-qm", "outside"]);
    })
    .unwrap_err();
    assert_eq!(session::error(&err), w::STALE_PREVIEW);
    raw(&f.tree.target, &["switch", "-c", "foreign"]);
    assert_eq!(
        session::error(&diff::preview(&f.tree).unwrap_err()),
        "mismatch"
    );
}

#[test]
fn manual_removal_accepts_only_a_branch_covering_both_recorded_heads() {
    let mut f = Fixture::new();
    f.create();
    let old = f.tree.head.clone();
    raw(
        &f.tree.target,
        &["commit", "--allow-empty", "-qm", "manual"],
    );
    let new = raw(&f.tree.target, &["rev-parse", "HEAD"]);
    raw(
        &f.src,
        &["worktree", "remove", f.tree.target.to_str().unwrap()],
    );
    let result = remove::verify(&f.tree, true, Some(&old)).unwrap();
    assert_eq!(result.head_oid.as_deref(), Some(new.as_str()));
    assert_eq!(result.branch_kept, Some(true));
    assert!(remove::verify(&f.tree, false, Some(&old)).is_err());
    raw(&f.src, &["commit", "--allow-empty", "-qm", "divergent"]);
    let unrelated = raw(&f.src, &["rev-parse", "HEAD"]);
    assert!(remove::verify(&f.tree, true, Some(&unrelated)).is_err());
    assert!(remove::verify(&f.tree, true, Some("--help")).is_err());
    f.tree.head = unrelated;
    assert!(remove::verify(&f.tree, true, Some(&old)).is_err());
}

#[test]
fn native_history_filters_before_limit_and_before_transcript() {
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let mut f = Fixture::new();
    f.create();
    let root = f.state.join("native");
    let sessions = root.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let write = |id: &str, cwd: &Path| {
        let meta = json!({"type":"session_meta","payload":{"id":id,"cwd":cwd}});
        let msg = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"private body"}]}});
        fs::write(
            sessions.join(format!("rollout-{id}.jsonl")),
            format!("{meta}\n{msg}\n"),
        )
        .unwrap();
    };
    write("free", &f.src);
    write("managed", &f.tree.cwd());
    let link = f.state.join("alias");
    std::os::unix::fs::symlink(&f.tree.target, &link).unwrap();
    write("alias", &link);
    let turn = f.begin("turn", "9");
    turn.native("known").unwrap();
    write("known", &f.src);
    turn.end(Evidence {
        finished: Some(true),
        ..Default::default()
    })
    .unwrap();
    let check = || {
        let visible = filtered_list(&f.state, &root, Format::Codex, 1).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "free");
        let allowed = filtered_transcript(&f.state, &root, Format::Codex, "free").unwrap();
        assert_eq!(allowed.messages[0].text, "private body");
        for id in ["managed", "known", "alias"] {
            let error = filtered_transcript(&f.state, &root, Format::Codex, id).unwrap_err();
            assert_eq!(error.to_string(), "agents.nativeSessionMissing");
        }
    };
    check();
    raw(
        &f.src,
        &["worktree", "remove", f.tree.target.to_str().unwrap()],
    );
    check();
}

fn raw(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {:?}", out.stderr);
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
struct Fixture {
    _scope: TestRelease,
    _tmp: TempDir,
    state: PathBuf,
    src: PathBuf,
    tree: Record,
}
impl Fixture {
    fn new() -> Self {
        Self::init(&["init", "-q"])
    }
    fn init(init: &[&str]) -> Self {
        let tmp = tempdir().unwrap();
        let scope = TestRelease::new(tmp.path());
        let state = tmp.path().join("state");
        let src = tmp.path().join("repo");
        fs::create_dir(&state).unwrap();
        fs::create_dir_all(src.join("sub")).unwrap();
        raw(&src, init);
        raw(&src, &["config", "user.name", "Tester"]);
        raw(&src, &["config", "user.email", "tester@example.invalid"]);
        fs::write(src.join("sub/file"), "base\n").unwrap();
        fs::write(src.join(".gitignore"), "hidden\n").unwrap();
        raw(&src, &["add", "."]);
        raw(&src, &["commit", "-qm", "base"]);
        let installation_id = journal::initialize(&state).unwrap();
        let repo = git::discover(&state, &src.join("sub"), "HEAD").unwrap();
        let tree = Record::new(
            &state,
            Owner {
                installation_id,
                host_id: "1".into(),
                workspace_id: "2".into(),
                conversation_id: "3".into(),
                chat_agent_id: "0".into(),
                agent_id: "4".into(),
                runtime: Runtime::Codex,
                tree: Tree {
                    worktree_id: "5".into(),
                    repo_identity: repo.identity.clone(),
                    relative_dir: "sub".into(),
                    branch: "worktree/c3-w5".into(),
                },
            },
            repo,
        )
        .unwrap();
        Self {
            _scope: scope,
            _tmp: tmp,
            state,
            src,
            tree,
        }
    }
    fn begin(&self, action: &str, id: &str) -> Job {
        Job::begin(
            &self.state,
            &self.tree.owner,
            action,
            id,
            1,
            &"a".repeat(64),
        )
        .unwrap()
    }
    fn create(&mut self) {
        let j = self.begin("create", "1");
        create::checkout(&j, &mut self.tree).unwrap();
        j.end(Evidence {
            head_oid: Some(self.tree.repo.oid.clone()),
            ..Default::default()
        })
        .unwrap();
    }
}
#[test]
fn recheck_only_for_proven_empty_failed_creation() {
    let f = Fixture::new();
    assert!(remove::verify(&f.tree, true, None).is_err());
    let j = f.begin("create", "1");
    j.phase("reserve", &f.tree).unwrap();
    j.end(Evidence {
        error_code: Some("failed".into()),
        ..Default::default()
    })
    .unwrap();
    drop(j);
    let book = journal::load(&f.state).unwrap();
    assert!(book.never_created(&f.tree.owner));
    let result = remove::verify_uncreated(&f.tree, &book).unwrap();
    assert_eq!(result.branch_kept, Some(false));
    assert!(result.head_oid.is_none());
    raw(&f.src, &["branch", &f.tree.owner.tree.branch]);
    assert!(remove::verify_uncreated(&f.tree, &book).is_err());
}
#[test]
fn turn_occupancy_survives_disconnect_and_only_real_finish_releases_it() {
    let mut f = Fixture::new();
    f.create();
    let j = f.begin("turn", "2");
    j.phase("started", &f.tree).unwrap();
    let running = journal::inspect(&f.state, &f.tree.owner, "turn", "2", 2, true).unwrap();
    assert_eq!(running.outcome.as_deref(), Some("running"));
    assert!(Job::begin(&f.state, &f.tree.owner, "remove", "3", 1, &"a".repeat(64)).is_err());
    j.end(Evidence {
        finished: Some(true),
        ..Default::default()
    })
    .unwrap();
    drop(j);
    let finished = journal::inspect(&f.state, &f.tree.owner, "turn", "2", 2, true).unwrap();
    assert_eq!(finished.result.unwrap().finished, Some(true));
    assert!(journal::inspect(&f.state, &f.tree.owner, "turn", "2", 1, true).is_err());
    assert!(Job::begin(&f.state, &f.tree.owner, "turn", "2", 3, &"a".repeat(64)).is_err());
    let _next = f.begin("turn", "3");
}
#[test]
fn damaged_journal_after_reservation_never_authorizes_ordinary_access() {
    let mut f = Fixture::new();
    f.create();
    raw(
        &f.src,
        &["worktree", "remove", f.tree.target.to_str().unwrap()],
    );
    fs::remove_dir(f.tree.target.parent().unwrap()).unwrap();
    fs::remove_dir(f.state.join("worktrees")).unwrap();
    fs::write(f.state.join(journal::FILE), "broken").unwrap();
    assert!(ordinary(&f.state, &f.src, None).is_err());
    assert!(protection(&f.state, None, None).is_err());
}

#[tokio::test]
async fn start_error_after_publication_settles_only_the_unlaunched_turn() {
    assert_start_failure("start").await;
}
#[tokio::test]
async fn definite_spawn_failure_ends_turn_and_releases_occupancy() {
    assert_start_failure("absent").await;
}
#[tokio::test]
async fn cancellation_before_exec_does_not_poison_other_cli_homes() {
    assert_start_failure("cancel").await;
}
#[tokio::test]
async fn executable_open_for_writing_is_a_definite_spawn_failure() {
    assert_start_failure("busy").await;
}
#[tokio::test]
async fn pipe_setup_failure_after_exec_must_reap_before_finish() {
    assert_start_failure("pipes").await;
}
async fn assert_start_failure(mode: &str) {
    use tokio::sync::{mpsc, watch};
    let mut f = Fixture::new();
    f.create();
    let mut req = super::super::tests::request(Runtime::Codex);
    req.cwd = f.tree.cwd().to_str().unwrap().into();
    let exe = f.src.join("sub/file");
    f.tree.binding = Some(Binding {
        execution_identity: "test".into(),
        execution_user: "test".into(),
        canonical_directory: req.cwd.clone(),
        executable: exe.to_str().unwrap().into(),
    });
    f.tree.environment = Some((
        identity::id(&exe).unwrap(),
        f.src.clone(),
        identity::id(&f.src).unwrap(),
    ));
    let mut turn = Turn {
        job: f.begin("turn", "2"),
        record: f.tree.clone(),
        shared: Default::default(),
    };
    if mode == "start" {
        turn.job.stop_after(1);
    }
    let root = f._tmp.path().join("empty-cli");
    let independent = f._tmp.path().join("independent");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(independent.join("projects/p")).unwrap();
    let body = json!({"type":"user","sessionId":"free","cwd":f.src,"message":{"role":"user","content":"hello"}});
    fs::write(independent.join("projects/p/free.jsonl"), body.to_string()).unwrap();
    turn.register_shared(&root).unwrap();
    let (events, _rx) = mpsc::channel(1);
    let (_input, inputs) = mpsc::channel(1);
    let (_stop, cancel) = watch::channel(mode == "cancel");
    let program = f.src.join("absent-runtime");
    let _held = if mode == "busy" {
        fs::copy("/usr/bin/true", &program).unwrap();
        Some(fs::OpenOptions::new().write(true).open(&program).unwrap())
    } else {
        None
    };
    let command = if mode == "pipes" {
        super::super::PIPE_FAILURE.set(true);
        let mut cmd = tokio::process::Command::new("/usr/bin/sleep");
        cmd.arg("30");
        cmd
    } else {
        tokio::process::Command::new(program)
    };
    let result =
        super::super::run_bound_command(req, command, events, inputs, cancel, Some(&turn)).await;
    if mode == "cancel" {
        assert_eq!(result.unwrap(), ferry_protocol::agent::Outcome::Cancelled);
    } else if mode == "start" {
        assert_eq!(result.unwrap_err().to_string(), "injected interruption");
    } else {
        let err = result.unwrap_err();
        assert_eq!(err.to_string(), "cannot start native Agent runtime");
        if mode == "busy" {
            assert_eq!(
                err.downcast_ref::<std::io::Error>().unwrap().raw_os_error(),
                Some(libc::ETXTBSY)
            );
        }
        if mode == "pipes" {
            let pid = super::super::FAILED_PIPE_PID.get();
            assert_ne!(pid, 0);
            assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
        }
    }
    drop(turn);
    journal::initialize(&f.state).unwrap();
    use super::super::native_sessions::{Format, filtered_list, filtered_transcript};
    let listed = filtered_list(&f.state, &independent, Format::Claude, 1);
    if mode == "pipes" {
        assert!(listed.is_err());
    } else {
        assert_eq!(listed.unwrap()[0].id, "free");
        assert_eq!(
            filtered_transcript(&f.state, &independent, Format::Claude, "free")
                .unwrap()
                .messages[0]
                .text,
            "hello"
        );
    }
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let observed = journal::inspect(&f.state, &f.tree.owner, "turn", "2", 2, true).unwrap();
    assert_eq!(observed.phase.as_deref(), Some("finished"));
    assert_eq!(observed.result.unwrap().finished, Some(true));
    let _next = f.begin("turn", "3");
}

#[test]
fn installation_restart_and_corruption() {
    let mut f = Fixture::new();
    f.create();
    assert_eq!(
        journal::initialize(&f.state).unwrap(),
        f.tree.owner.installation_id
    );
    fs::write(f.state.join(journal::FILE), "{}").unwrap();
    assert!(journal::initialize(&f.state).is_err());
    assert!(ordinary(&f.state, &f.src, None).is_err());
}
#[test]
fn immutable_start_and_independent_indexes() {
    let mut f = Fixture::new();
    fs::write(f.src.join("sub/file"), "other").unwrap();
    raw(&f.src, &["commit", "-qam", "move"]);
    f.create();
    let mut other = f.tree.owner.clone();
    other.tree.worktree_id = "6".into();
    other.tree.branch = "worktree/c3-w6".into();
    other.tree.relative_dir.clear();
    let mut repo = f.tree.repo.clone();
    repo.source = repo.root.clone();
    repo.source_id = repo.root_id;
    let mut b = Record::new(&f.state, other, repo).unwrap();
    let j = Job::begin(&f.state, &b.owner, "create", "2", 1, &"b".repeat(64)).unwrap();
    create::checkout(&j, &mut b).unwrap();
    fs::write(f.tree.cwd().join("file"), "one").unwrap();
    raw(&f.tree.target, &["add", "sub/file"]);
    assert_eq!(fs::read(b.cwd().join("sub/file")).unwrap(), b"base\n");
    assert_eq!(fs::read(f.src.join("sub/file")).unwrap(), b"other");
    assert!(raw(&b.target, &["status", "--porcelain"]).is_empty());
    assert!(ordinary(&f.state, &b.target, None).is_err());
    assert!(ordinary(&f.state, &f.src, None).is_ok());
}
#[test]
fn refuses_existing_resources_and_unsafe_config() {
    for branch in [true, false] {
        let mut f = Fixture::new();
        if branch {
            raw(&f.src, &["branch", &f.tree.owner.tree.branch]);
        } else {
            fs::create_dir_all(&f.tree.target).unwrap();
            fs::write(f.tree.target.join("keep"), "keep").unwrap();
        }
        let j = f.begin("create", "1");
        assert!(create::checkout(&j, &mut f.tree).is_err());
        if !branch {
            assert_eq!(fs::read(f.tree.target.join("keep")).unwrap(), b"keep");
        }
    }
    let f = Fixture::new();
    for bad in ["-h", "HEAD~0", "main", "refs/heads/../x", "HEAD^{commit}"] {
        assert!(git::discover(&f.state, &f.src, bad).is_err());
    }
    raw(&f.src, &["config", "filter.evil.smudge", "touch executed"]);
    assert!(git::discover(&f.state, &f.src, "HEAD").is_err());
    assert!(!f.src.join("executed").exists());
}
#[test]
fn stop_at_real_creation_intents_and_receipts() {
    for (n, phase) in [
        "reserve", "branch", "branch", "register", "register", "checkout", "checkout",
    ]
    .into_iter()
    .enumerate()
    {
        let mut f = Fixture::new();
        let mut j = f.begin("create", "1");
        j.stop_after(n + 1);
        let error = create::checkout(&j, &mut f.tree).unwrap_err();
        assert_eq!(error.to_string(), "injected interruption");
        drop(j);
        journal::initialize(&f.state).unwrap();
        let observed = journal::inspect(&f.state, &f.tree.owner, "create", "1", 2, true).unwrap();
        assert_eq!(observed.phase.as_deref(), Some(phase));
        assert_eq!(observed.outcome.as_deref(), Some("unknown"));
        assert_eq!(f.tree.target.exists(), n >= 4);
        assert_eq!(f.tree.cwd().join("file").exists(), n >= 6);
        assert_eq!(
            !raw(&f.src, &["branch", "--list", &f.tree.owner.tree.branch]).is_empty(),
            n >= 2
        );
        assert!(Job::begin(&f.state, &f.tree.owner, "create", "1", 1, &"a".repeat(64)).is_err());
        assert_eq!(fs::read(f.src.join("sub/file")).unwrap(), b"base\n");
    }
}
#[test]
fn stop_at_object_and_ref_boundaries() {
    for n in 1..=4 {
        let mut f = Fixture::new();
        f.create();
        let head = f.tree.head.clone();
        fs::write(f.tree.cwd().join("file"), "change").unwrap();
        raw(&f.tree.target, &["add", "."]);
        let token = diff::preview(&f.tree).unwrap().index_token.unwrap();
        let mut j = f.begin("commit", "2");
        j.stop_after(n);
        let err = commit::commit(&j, &mut f.tree, &head, &token, "unique message").unwrap_err();
        assert_eq!(err.to_string(), "injected interruption");
        drop(j);
        journal::initialize(&f.state).unwrap();
        let result = journal::inspect(&f.state, &f.tree.owner, "commit", "2", 2, true).unwrap();
        assert_eq!(
            result.phase.as_deref(),
            Some(if n <= 2 { "object" } else { "ref" })
        );
        assert_eq!(
            result.outcome.as_deref(),
            Some(if n == 4 { "ended" } else { "unknown" })
        );
        assert_eq!(
            raw(&f.tree.target, &["rev-list", "--count", "HEAD"]),
            if n == 4 { "2" } else { "1" }
        );
        assert!(Job::begin(&f.state, &f.tree.owner, "commit", "2", 1, &"a".repeat(64)).is_err());
        assert!(
            !String::from_utf8(fs::read(f.state.join(journal::FILE)).unwrap())
                .unwrap()
                .contains("unique message")
        );
    }
}
#[test]
fn stale_head_conflicting_lock_and_large_diff() {
    let mut f = Fixture::new();
    f.create();
    let head = f.tree.head.clone();
    fs::write(f.tree.cwd().join("file"), "change").unwrap();
    raw(&f.tree.target, &["add", "."]);
    let token = diff::preview(&f.tree).unwrap().index_token.unwrap();
    let j = f.begin("commit", "2");
    let lock = f.tree.admin().unwrap().join("index.lock");
    fs::write(&lock, "owner").unwrap();
    assert!(commit::commit(&j, &mut f.tree, &head, &token, "test").is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"owner");
    fs::remove_file(&lock).unwrap();
    raw(&f.tree.target, &["commit", "-qm", "external"]);
    let moved = raw(&f.tree.target, &["rev-parse", "HEAD"]);
    assert!(commit::commit(&j, &mut f.tree, &head, &token, "test").is_err());
    assert_eq!(raw(&f.tree.target, &["rev-parse", "HEAD"]), moved);
    for i in 0..201 {
        fs::write(f.tree.target.join(i.to_string()), [0]).unwrap();
    }
    let p = diff::preview(&f.tree).unwrap();
    assert_eq!(p.truncated, Some(true));
    assert_eq!(p.files.as_ref().unwrap().len(), 200);
    assert!(
        p.files
            .unwrap()
            .iter()
            .skip(1)
            .all(|f| f.binary && f.patch.is_none())
    );
}

#[test]
fn status_fallback_reports_independent_groups_when_conflicts_block_diff() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    let clean = diff::status(&f.tree).unwrap().worktree_status.unwrap();
    assert!(matches!(clean.conflicts, w::StatusPaths::Complete { paths } if paths.is_empty()));
    assert!(matches!(clean.staged, w::StatusPaths::Complete { paths } if paths.is_empty()));
    assert!(matches!(clean.untracked, w::StatusPaths::Complete { paths } if paths.is_empty()));
    fs::write(target.join("staged.txt"), "staged").unwrap();
    fs::write(target.join("hidden"), "ignored").unwrap();
    raw(target, &["add", "staged.txt"]);
    let blob = raw(target, &["rev-parse", "HEAD:sub/file"]);
    let stages = format!("100644 {blob} 2\tconflict.txt\n100644 {blob} 3\tconflict.txt\n");
    git::bytes(
        &f.tree,
        &["update-index", "--index-info"],
        Some(stages.as_bytes()),
    )
    .unwrap();
    assert!(diff::evidence_preview(&f.tree).is_err());
    let index = f.tree.admin().unwrap().join("index");
    let before = fs::read(&index).unwrap();
    let unsupported_path = target.join("unsupported\nname");
    fs::write(&unsupported_path, []).unwrap();
    let with_unknown = diff::status(&f.tree).unwrap().worktree_status.unwrap();
    assert!(matches!(with_unknown.untracked, w::StatusPaths::Unknown));
    assert!(
        matches!(with_unknown.conflicts, w::StatusPaths::Complete { paths } if paths == ["conflict.txt"])
    );
    fs::remove_file(&unsupported_path).unwrap();
    for i in 0..=w::STATUS_PATH_LIMIT {
        fs::write(target.join(format!("untracked-{i:03}")), []).unwrap();
    }
    let fallback = diff::status(&f.tree).unwrap();
    assert_eq!(fallback.head_oid.as_deref(), Some(f.tree.head.as_str()));
    assert!(fallback.index_token.is_none());
    assert!(fallback.files.is_none());
    let status = fallback.worktree_status.unwrap();
    assert!(
        matches!(status.conflicts, w::StatusPaths::Complete { paths } if paths == ["conflict.txt"])
    );
    assert!(matches!(status.staged, w::StatusPaths::Complete { paths } if paths == ["staged.txt"]));
    assert!(
        matches!(status.untracked, w::StatusPaths::Truncated { paths }
            if paths.len() == w::STATUS_PATH_LIMIT && paths.iter().all(|p| p.starts_with("untracked-")))
    );
    assert_eq!(fs::read(&index).unwrap(), before);
}
#[test]
fn crash_after_each_phase_never_restarts() {
    for phase in [
        "reserve", "branch", "register", "checkout", "object", "ref", "remove", "started",
    ] {
        let f = Fixture::new();
        let action = match phase {
            "object" | "ref" => "commit",
            "remove" => "remove",
            "started" => "turn",
            _ => "create",
        };
        let j = f.begin(action, "1");
        j.phase(phase, &f.tree).unwrap();
        drop(j);
        journal::initialize(&f.state).unwrap();
        assert!(Job::begin(&f.state, &f.tree.owner, action, "1", 2, &"a".repeat(64)).is_err());
        assert!(Job::begin(&f.state, &f.tree.owner, "commit", "9", 1, &"a".repeat(64)).is_err());
        let r = journal::inspect(&f.state, &f.tree.owner, action, "1", 2, true).unwrap();
        assert_eq!(r.outcome.as_deref(), Some("unknown"));
        assert_eq!(
            r.phase.as_deref(),
            Some(if action == "turn" { "unknown" } else { phase })
        );
    }
}
#[test]
fn absent_is_unknown_until_sealed() {
    let f = Fixture::new();
    for seal in [false, true] {
        let r = journal::inspect(&f.state, &f.tree.owner, "turn", "3", 2, seal).unwrap();
        assert_eq!(
            r.outcome.as_deref(),
            Some(if seal { "not_started" } else { "unknown" })
        );
    }
    assert!(Job::begin(&f.state, &f.tree.owner, "turn", "3", 3, &"a".repeat(64)).is_err());
}
#[test]
fn stale_index_and_replay() {
    let mut f = Fixture::new();
    f.create();
    let path = f.tree.target.clone();
    let root = &path;
    let head = f.tree.repo.oid.clone();
    fs::write(root.join("sub/file"), "staged").unwrap();
    raw(root, &["add", "."]);
    let old = diff::preview(&f.tree).unwrap().index_token.unwrap();
    fs::write(root.join("sub/file"), "new").unwrap();
    raw(root, &["add", "."]);
    fs::write(root.join("sub/file"), "unstaged").unwrap();
    fs::write(root.join("hidden"), "secret").unwrap();
    fs::write(root.join("visible"), "visible").unwrap();
    let p = diff::preview(&f.tree).unwrap();
    let files = p.files.unwrap();
    assert_eq!(
        files.iter().map(|x| x.kind.as_str()).collect::<Vec<_>>(),
        ["staged", "unstaged", "untracked"]
    );
    assert!(files[2].patch.is_none());
    let j = f.begin("commit", "2");
    assert_eq!(
        session::error(&commit::commit(&j, &mut f.tree, &head, &old, "msg").unwrap_err()),
        w::STALE_PREVIEW
    );
    let result = commit::commit(&j, &mut f.tree, &head, &p.index_token.unwrap(), "msg").unwrap();
    assert_eq!(raw(root, &["show", "HEAD:sub/file"]), "new");
    assert_eq!(fs::read(root.join("sub/file")).unwrap(), b"unstaged");
    drop(j);
    let r = journal::inspect(&f.state, &f.tree.owner, "commit", "2", 2, true).unwrap();
    assert_eq!(r.result.unwrap().commit_oid, result.commit_oid);
    assert_eq!(raw(root, &["rev-list", "--count", "HEAD"]), "2");
}
#[test]
fn ordinary_directories_share_home_without_claiming_native_or_home_locks() {
    let mut f = Fixture::new();
    f.create();
    let a = f.src.join("one");
    let b = f.src.join("two");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    ordinary(&f.state, &a, None).unwrap();
    let _first = super::super::directory_lock(&a).unwrap();
    ordinary(&f.state, &b, None).unwrap();
    let _second = super::super::directory_lock(&b).unwrap();
    assert!(!f.src.join(".agent-execution.lock").exists());
    assert!(!f.tree.cwd().join(".agent-execution.lock").exists());
    assert!(super::super::directory_lock(&a).is_err());
}
#[test]
fn hidden_changes_and_reflog_only_commit_are_never_removed() {
    let mut f = Fixture::new();
    f.create();
    let root = &f.tree.target;
    let original = f.tree.head.clone();
    raw(root, &["commit", "--allow-empty", "-qm", "private"]);
    let private = raw(root, &["rev-parse", "HEAD"]);
    raw(root, &["update-ref", "HEAD", &original, &private]);
    raw(root, &["update-index", "--assume-unchanged", "sub/file"]);
    let mut handle = fs::OpenOptions::new()
        .append(true)
        .open(root.join("sub/file"))
        .unwrap();
    use std::io::Write;
    handle.write_all(b"local").unwrap();
    raw(root, &["init", "-q", "nested"]);
    assert!(remove::verify(&f.tree, false, Some(&original)).is_err());
    assert!(root.join("nested/.git").is_dir());
    assert_eq!(fs::read(root.join("sub/file")).unwrap(), b"base\nlocal");
    assert!(
        raw(root, &["reflog", "--format=%H", "HEAD"])
            .lines()
            .any(|v| v == private)
    );
}
#[test]
fn refusal_preserves_everything_and_recheck_requires_both_pointers_gone() {
    let mut f = Fixture::new();
    f.create();
    let root = &f.tree.target;
    fs::create_dir(root.join("empty")).unwrap();
    for name in ["hidden", ".secret", ".agent-execution.lock"] {
        fs::write(root.join(name), "mine").unwrap();
    }
    fs::hard_link(root.join("hidden"), root.join("link")).unwrap();
    raw(root, &["update-ref", "refs/worktree/private", "HEAD"]);
    assert!(remove::verify(&f.tree, false, None).is_err());
    assert!(remove::verify(&f.tree, true, None).is_err());
    for name in ["hidden", ".secret", ".agent-execution.lock", "link"] {
        assert_eq!(fs::read(root.join(name)).unwrap(), b"mine");
    }
    assert!(root.join("empty").exists());
    let mut f = Fixture::new();
    f.create();
    raw(
        &f.src,
        &["worktree", "remove", f.tree.target.to_str().unwrap()],
    );
    let r = remove::verify(&f.tree, true, None).unwrap();
    assert_eq!(r.branch_kept, Some(true));
    assert_eq!(r.head_oid, Some(f.tree.repo.oid));
}

#[test]
fn result_diff_processes_do_not_grow_with_unchanged_files() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    fs::write(target.join("sub/file"), "changed content\n").unwrap();
    let before = git::PROCESSES.with(|count| count.get());
    diff::result_preview(&f.tree, || {}).unwrap();
    let small = git::PROCESSES.with(|count| count.get()) - before;
    let mut large = Fixture::new();
    for n in 0..300 {
        fs::write(large.src.join(format!("tracked-{n}")), "unchanged\n").unwrap();
    }
    raw(&large.src, &["add", "--", "tracked-*"]);
    raw(&large.src, &["commit", "-qm", "Track more files"]);
    large.tree.repo.oid = raw(&large.src, &["rev-parse", "HEAD"]);
    large.tree.head.clone_from(&large.tree.repo.oid);
    large.create();
    fs::write(large.tree.target.join("sub/file"), "changed content\n").unwrap();
    let before = git::PROCESSES.with(|count| count.get());
    let diff = diff::result_preview(&large.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    let processes = git::PROCESSES.with(|count| count.get()) - before;
    assert_eq!(diff.files.len(), 1);
    assert!(
        processes <= small + 2 && processes < 50,
        "{small} versus {processes}"
    );
}

#[test]
fn result_diff_keeps_index_blob_for_unchanged_crlf_file() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    let attributes = f._tmp.path().join("attributes");
    fs::write(&attributes, "sub/file text eol=crlf\n").unwrap();
    let attr_config = format!("core.attributesFile={}", attributes.display());
    fs::write(target.join("sub/file"), "base\r\n").unwrap();
    // Configure conversion for the fixture's add. Managed worktrees prohibit
    // repository attribute files and external filter configuration.
    raw(target, &["-c", &attr_config, "add", "sub/file"]);
    let after_checkout = fs::metadata(target.join("sub/file"))
        .unwrap()
        .modified()
        .unwrap()
        + std::time::Duration::from_secs(1);
    fs::File::open(f.tree.admin().unwrap().join("index"))
        .unwrap()
        .set_modified(after_checkout)
        .unwrap();
    let expected = raw(target, &["rev-parse", "HEAD^{tree}"]);
    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(result.result_oid, expected);
    assert!(result.files.is_empty());
}

#[test]
fn result_diff_reads_an_edited_assume_unchanged_file() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    raw(target, &["update-index", "--assume-unchanged", "sub/file"]);
    fs::write(target.join("sub/file"), "hidden modification\n").unwrap();
    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].path, "sub/file");
    assert!(
        result.files[0]
            .patch
            .as_ref()
            .unwrap()
            .contains("+hidden modification")
    );
}

#[test]
fn result_diff_reports_deletions_hidden_by_index_flags() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let mut f = Fixture::new();
        f.create();
        let target = &f.tree.target;
        raw(target, &["update-index", flag, "sub/file"]);
        fs::remove_file(target.join("sub/file")).unwrap();
        let result = diff::result_preview(&f.tree, || {})
            .unwrap()
            .result_diff
            .unwrap();
        assert_eq!(result.files.len(), 1, "{flag}");
        assert_eq!(result.files[0].path, "sub/file", "{flag}");
        assert_eq!(result.files[0].status, w::FileStatus::Deleted, "{flag}");
    }
}

#[test]
fn result_diff_merges_all_layers_and_keeps_the_real_store_and_index_unchanged() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    fs::write(target.join("committed"), "committed change\n").unwrap();
    raw(target, &["add", "committed"]);
    raw(target, &["commit", "-qm", "committed"]);

    fs::write(target.join("sub/file"), "staged version\n").unwrap();
    fs::write(target.join("staged"), "staged addition\n").unwrap();
    raw(target, &["add", "sub/file", "staged"]);
    fs::write(target.join("sub/file"), "working version\n").unwrap();
    fs::write(target.join("café with spaces"), "untracked addition\n").unwrap();
    fs::write(target.join("hidden"), "ignored\n").unwrap();
    let index = f.tree.admin().unwrap().join("index");
    let index_before = fs::read(&index).unwrap();
    let objects = || raw(target, &["count-objects", "-v"]);
    let objects_before = objects();
    let scratch = || fs::read_dir(&f.state).unwrap().count();
    let scratch_before = scratch();

    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(result.base_oid, f.tree.repo.oid);
    assert!(!result.truncated);
    assert_eq!(result.files.len(), 4);
    for (path, status, content) in [
        ("committed", w::FileStatus::Added, "+committed change"),
        ("staged", w::FileStatus::Added, "+staged addition"),
        ("sub/file", w::FileStatus::Modified, "+working version"),
        (
            "café with spaces",
            w::FileStatus::Added,
            "+untracked addition",
        ),
    ] {
        let file = result.files.iter().find(|file| file.path == path).unwrap();
        assert_eq!(file.status, status);
        let patch = file.patch.as_deref().unwrap();
        assert!(patch.contains(content), "{patch}");
        assert!(!patch.contains("staged version"));
    }
    assert_eq!(objects(), objects_before);
    assert_eq!(fs::read(&index).unwrap(), index_before);
    assert_eq!(scratch(), scratch_before);

    raw(target, &["add", "-A"]);
    raw(target, &["commit", "-qm", "working version"]);
    assert_eq!(
        raw(target, &["rev-parse", "HEAD^{tree}"]),
        result.result_oid
    );
    let after = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(after.result_oid, result.result_oid);
    assert_eq!(json!(after), json!(result));
}

#[test]
fn result_diff_preserves_the_real_split_index() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    fs::write(target.join("sub/file"), "staged\n").unwrap();
    raw(target, &["add", "sub/file"]);
    raw(target, &["update-index", "--split-index"]);
    fs::write(target.join("sub/file"), "working\n").unwrap();

    let admin = f.tree.admin().unwrap();
    let shared = fs::read_dir(admin)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("sharedindex.")
        })
        .unwrap();
    fs::File::open(&shared)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(10))
        .unwrap();
    let before = fs::metadata(&shared).unwrap().modified().unwrap();
    let shared_bytes = fs::read(&shared).unwrap();
    let index_bytes = fs::read(admin.join("index")).unwrap();

    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(result.files.len(), 1);
    assert!(
        result.files[0]
            .patch
            .as_deref()
            .unwrap()
            .contains("+working")
    );
    assert_eq!(fs::metadata(&shared).unwrap().modified().unwrap(), before);
    assert_eq!(fs::read(&shared).unwrap(), shared_bytes);
    assert_eq!(fs::read(admin.join("index")).unwrap(), index_bytes);
}

#[test]
fn result_diff_rejects_a_change_while_reading_and_cleans_the_object_store() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    let index = f.tree.admin().unwrap().join("index");
    let index_before = fs::read(&index).unwrap();
    let objects = || raw(target, &["count-objects", "-v"]);
    let objects_before = objects();
    let scratch_before = fs::read_dir(&f.state).unwrap().count();
    fs::write(target.join("untracked"), "first\n").unwrap();
    let err = diff::result_preview(&f.tree, || {
        fs::write(target.join("untracked"), "later\n").unwrap();
    })
    .unwrap_err();
    assert_eq!(session::error(&err), w::STALE_PREVIEW);
    assert_eq!(objects(), objects_before);
    assert_eq!(fs::read(&index).unwrap(), index_before);
    assert_eq!(fs::read_dir(&f.state).unwrap().count(), scratch_before);

    let err = diff::result_preview(&f.tree, || {
        raw(target, &["add", "untracked"]);
    })
    .unwrap_err();
    assert_eq!(session::error(&err), w::STALE_PREVIEW);
}

#[test]
fn result_diff_lists_binary_large_and_non_utf8_files_and_caps_the_file_count() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    fs::write(target.join("a-binary"), b"nul\0byte").unwrap();
    fs::write(target.join("a-oversized"), vec![b'x'; 256 * 1024 + 1]).unwrap();
    fs::write(target.join("a-invalid"), [0xff]).unwrap();
    for i in 0..200 {
        fs::write(target.join(format!("z-{i:03}")), "").unwrap();
    }
    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert!(result.truncated);
    assert_eq!(result.files.len(), 200);
    for (path, binary, reason) in [
        ("a-binary", true, w::ResultOmission::Binary),
        ("a-oversized", false, w::ResultOmission::FileLimit),
        ("a-invalid", true, w::ResultOmission::NonUtf8),
    ] {
        let file = result.files.iter().find(|file| file.path == path).unwrap();
        assert_eq!(file.binary, binary);
        assert_eq!(file.omitted, Some(reason));
        assert!(file.patch.is_none());
    }
}

#[test]
fn result_diff_names_a_large_file_without_copying_it() {
    fn size(directory: &Path) -> u64 {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    size(&path)
                } else {
                    meta.len()
                }
            })
            .sum()
    }
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    // Bytes that do not compress, so that a copy would be seen.
    let mut seed = 7_u64;
    let noise: Vec<u8> = (0..8 * 1024 * 1024)
        .map(|_| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 56) as u8
        })
        .collect();
    fs::write(target.join("large"), &noise).unwrap();
    fs::write(target.join("small"), "text\n").unwrap();
    let before = size(&f.state);
    let read = || {
        diff::result_preview(&f.tree, || {
            assert!(
                size(&f.state) < before + 1024 * 1024,
                "the large file was copied"
            );
        })
        .unwrap()
        .result_diff
        .unwrap()
    };
    let result = read();
    let large = result
        .files
        .iter()
        .find(|file| file.path == "large")
        .unwrap();
    assert!(large.binary && large.patch.is_none());
    assert_eq!(large.omitted, Some(w::ResultOmission::FileLimit));
    assert!(
        result
            .files
            .iter()
            .any(|file| file.path == "small" && file.patch.is_some())
    );
    // Once committed, the object exists and everything else stays the same.
    raw(target, &["add", "-A"]);
    raw(target, &["commit", "-qm", "large"]);
    assert_eq!(json!(read()), json!(result));
}

#[test]
fn result_diff_bounds_the_response_and_keeps_later_paths() {
    let mut f = Fixture::new();
    f.create();
    for i in 0..8 {
        fs::write(
            f.tree.target.join(format!("large-{i}")),
            "\\\"".repeat(100 * 1024),
        )
        .unwrap();
    }
    fs::write(f.tree.target.join("small"), "small\n").unwrap();
    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(result.files.len(), 9);
    assert!(result.truncated);
    assert!(
        result
            .files
            .iter()
            .any(|f| f.omitted == Some(w::ResultOmission::ResponseLimit))
    );
    assert!(
        result
            .files
            .last()
            .unwrap()
            .patch
            .as_ref()
            .unwrap()
            .contains("+small")
    );
    assert!(serde_json::to_vec(&result).unwrap().len() <= 1024 * 1024);
}

#[test]
fn result_diff_reports_a_deletion_separately_from_new_descendants() {
    let mut f = Fixture::new();
    f.create();
    let file = f.tree.target.join("sub/file");
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    fs::write(file.join("new"), "new child\n").unwrap();
    let result = diff::result_preview(&f.tree, || {})
        .unwrap()
        .result_diff
        .unwrap();
    assert_eq!(result.files.len(), 2);
    let deleted = &result.files[0];
    assert_eq!(deleted.path, "sub/file");
    assert_eq!(deleted.status, w::FileStatus::Deleted);
    let patch = deleted.patch.as_deref().unwrap();
    assert!(patch.contains("-base"));
    assert!(!patch.contains("new child"));
    let added = &result.files[1];
    assert_eq!(added.path, "sub/file/new");
    assert_eq!(added.status, w::FileStatus::Added);
    assert!(added.patch.as_deref().unwrap().contains("+new child"));
}

#[test]
fn the_first_start_offers_worktrees_before_its_folder_exists() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let _release = TestRelease::new(&root);
    let state = root.join("new").join("state");
    let (guard, first) = connection_installation(&state).unwrap();
    drop(guard);
    assert_eq!(connection_installation(&state).unwrap().1, first);
}

#[test]
fn a_turn_starts_before_the_cli_has_made_its_own_folder() {
    let mut f = Fixture::new();
    f.create();
    let root = f._tmp.path().join("home").join(".codex");
    let turn = Turn {
        job: f.begin("turn", "11"),
        record: f.tree.clone(),
        shared: Default::default(),
    };
    turn.register_shared(&root).unwrap();
    turn.publish_shared().unwrap();
    assert!(root.is_dir());
}

fn index_preview(r: &Record, action: index::Action, path: &str) -> (String, String, String) {
    let head = r.verify().unwrap();
    let token = diff::evidence_token(&diff::snapshot(r, &head).unwrap().0);
    let proof = index::path_token(r, action, path, &head, &token).unwrap();
    (head, token, proof)
}

fn index_selection<'a>(
    action: index::Action,
    path: &'a str,
    (head, index, proof): &'a (String, String, String),
) -> index::Selection<'a> {
    index::Selection {
        action,
        path,
        head_oid: head,
        index_token: index,
        path_token: proof,
    }
}

#[test]
fn index_transaction_stages_and_unstages_one_literal_path() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    let selected = "sub/-literal [x]";
    fs::write(target.join(selected), "selected\r\n").unwrap();
    fs::write(target.join("sub/file"), "other\n").unwrap();
    raw(target, &["add", "--", "sub/file"]);
    let unrelated = raw(target, &["ls-files", "--stage", "--", "sub/file"]);
    let source_head = raw(&f.src, &["rev-parse", "HEAD"]);
    let before = index_preview(&f.tree, index::Action::Stage, selected);
    let j = f.begin("stage", "2");
    assert_eq!(
        index::apply(
            &j,
            &f.tree,
            index_selection(index::Action::Stage, selected, &before)
        )
        .unwrap(),
        index::Outcome::Applied
    );
    j.end(Evidence::default()).unwrap();
    drop(j);
    assert_eq!(
        raw(target, &["rev-parse", ":sub/-literal [x]"]),
        raw(target, &["hash-object", "--no-filters", "--", selected])
    );
    assert_eq!(
        raw(target, &["ls-files", "--stage", "--", "sub/file"]),
        unrelated
    );
    let before = index_preview(&f.tree, index::Action::Unstage, selected);
    let j = f.begin("unstage", "3");
    assert_eq!(
        index::apply(
            &j,
            &f.tree,
            index_selection(index::Action::Unstage, selected, &before)
        )
        .unwrap(),
        index::Outcome::Applied
    );
    j.end(Evidence::default()).unwrap();
    assert_eq!(
        raw(target, &["diff", "--cached", "--name-only"]),
        "sub/file"
    );
    assert_eq!(
        raw(target, &["ls-files", "--stage", "--", "sub/file"]),
        unrelated
    );
    assert_eq!(fs::read(target.join(selected)).unwrap(), b"selected\r\n");
    assert_eq!(fs::read(target.join("sub/file")).unwrap(), b"other\n");
    assert_eq!(fs::read(f.src.join("sub/file")).unwrap(), b"base\n");
    assert_eq!(raw(&f.src, &["rev-parse", "HEAD"]), source_head);
    assert_eq!(raw(target, &["rev-parse", "HEAD"]), source_head);
    assert!(raw(&f.src, &["status", "--porcelain"]).is_empty());
}

#[test]
fn index_transaction_rejects_stale_selected_file_head_and_index() {
    for change in ["file", "head", "index"] {
        let mut f = Fixture::new();
        f.create();
        let target = &f.tree.target;
        fs::write(target.join("sub/file"), "chosen\n").unwrap();
        let before = index_preview(&f.tree, index::Action::Stage, "sub/file");
        match change {
            "file" => fs::write(target.join("sub/file"), "changed\n").unwrap(),
            "head" => {
                raw(target, &["commit", "--allow-empty", "-qm", "new head"]);
            }
            "index" => {
                fs::write(target.join("sub/other"), "other\n").unwrap();
                raw(target, &["add", "--", "sub/other"]);
            }
            _ => unreachable!(),
        }
        let idx = f.tree.admin().unwrap().join("index");
        let original = fs::read(&idx).unwrap();
        let j = f.begin("stage", "2");
        let result = index::apply(
            &j,
            &f.tree,
            index_selection(index::Action::Stage, "sub/file", &before),
        );
        assert_eq!(
            result.unwrap_err().to_string(),
            w::STALE_PREVIEW,
            "{change}"
        );
        assert_eq!(fs::read(idx).unwrap(), original, "{change}");
        assert!(
            !f.tree.admin().unwrap().join("index.lock").exists(),
            "{change}"
        );
    }
}

#[test]
fn index_transaction_refuses_ignored_unsafe_and_index_flags() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    fs::write(target.join("sub/file"), "chosen\n").unwrap();
    fs::write(target.join("hidden"), "ignored\n").unwrap();
    fs::hard_link(target.join("sub/file"), target.join("sub/hard")).unwrap();
    std::os::unix::fs::symlink(f.src.join("sub/file"), target.join("sub/link")).unwrap();
    let head = f.tree.verify().unwrap();
    let token = diff::snapshot(&f.tree, &head).unwrap().0;
    for path in [
        "hidden",
        "sub/hard",
        "sub/link",
        "../file",
        "sub/.gitmodules",
    ] {
        assert!(
            index::path_token(&f.tree, index::Action::Stage, path, &head, &token).is_err(),
            "{path}"
        );
    }
    fs::remove_file(target.join("sub/hard")).unwrap();
    fs::write(target.join("sub/intent"), "intent\n").unwrap();
    raw(target, &["add", "--intent-to-add", "--", "sub/intent"]);
    let token = diff::snapshot(&f.tree, &head).unwrap().0;
    assert_eq!(
        index::path_token(&f.tree, index::Action::Stage, "sub/file", &head, &token)
            .unwrap_err()
            .to_string(),
        "unsupported"
    );
}

#[test]
fn index_transaction_respects_foreign_git_lock() {
    let mut f = Fixture::new();
    f.create();
    fs::write(f.tree.target.join("sub/file"), "chosen\n").unwrap();
    let before = index_preview(&f.tree, index::Action::Stage, "sub/file");
    let admin = f.tree.admin().unwrap();
    let lock = admin.join("index.lock");
    let original = fs::read(admin.join("index")).unwrap();
    fs::write(&lock, "foreign").unwrap();
    let j = f.begin("stage", "2");
    assert_eq!(
        index::apply(
            &j,
            &f.tree,
            index_selection(index::Action::Stage, "sub/file", &before)
        )
        .unwrap_err()
        .to_string(),
        "busy"
    );
    assert_eq!(fs::read(lock).unwrap(), b"foreign");
    assert_eq!(fs::read(admin.join("index")).unwrap(), original);
}

#[test]
fn index_transaction_recovery_classifies_owned_lock_and_publication() {
    for (point, expected) in [
        ("linked", index::Outcome::NotApplied),
        ("published", index::Outcome::Applied),
    ] {
        let mut f = Fixture::new();
        f.create();
        fs::write(f.tree.target.join("sub/file"), "chosen\n").unwrap();
        let before = index_preview(&f.tree, index::Action::Stage, "sub/file");
        let index = f.tree.admin().unwrap().join("index");
        let old = fs::read(&index).unwrap();
        let j = f.begin("index_update", "2");
        index::INTERRUPT.with(|stop| stop.set(point));
        let result = index::apply(
            &j,
            &f.tree,
            index_selection(index::Action::Stage, "sub/file", &before),
        );
        index::INTERRUPT.with(|stop| stop.set(""));
        assert_eq!(result.unwrap_err().to_string(), "injected interruption");
        drop(j);
        let interrupted = fs::read(&index).unwrap();
        assert_eq!(interrupted == old, expected == index::Outcome::NotApplied);
        assert_eq!(index::recover(&f.tree, "2").unwrap(), expected);
        assert_eq!(index::recover(&f.tree, "2").unwrap(), expected);
        assert_eq!(fs::read(index).unwrap(), interrupted);
        assert!(!f.tree.admin().unwrap().join("index.lock").exists());
        let response =
            journal::inspect(&f.state, &f.tree.owner, "index_update", "2", 2, true).unwrap();
        assert_eq!(response.index_outcome, Some(expected));
        assert_eq!(response.outcome.as_deref(), Some("ended"));
        assert!(response.result.is_none());
        let b = journal::load(&f.state).unwrap();
        b.idle(&f.tree.owner).unwrap();
        let (evidence, replay) = journal::replay(
            &f.state,
            &f.tree.owner,
            "index_update",
            "2",
            2,
            &"a".repeat(64),
        )
        .unwrap()
        .unwrap();
        assert_eq!(replay, Some(expected));
        assert_eq!(serde_json::to_value(evidence).unwrap(), json!({}));
    }
}

#[test]
fn index_transaction_recovery_leaves_replaced_lock_untouched() {
    let mut f = Fixture::new();
    f.create();
    fs::write(f.tree.target.join("sub/file"), "chosen\n").unwrap();
    let before = index_preview(&f.tree, index::Action::Stage, "sub/file");
    let lock = f.tree.admin().unwrap().join("index.lock");
    let j = f.begin("index_update", "2");
    index::INTERRUPT.with(|stop| stop.set("linked"));
    let result = index::apply(
        &j,
        &f.tree,
        index_selection(index::Action::Stage, "sub/file", &before),
    );
    index::INTERRUPT.with(|stop| stop.set(""));
    assert_eq!(result.unwrap_err().to_string(), "injected interruption");
    drop(j);
    fs::remove_file(&lock).unwrap();
    fs::write(&lock, "foreign").unwrap();
    assert!(index::recover(&f.tree, "2").is_err());
    assert_eq!(fs::read(lock).unwrap(), b"foreign");
}

#[test]
fn index_transaction_stages_a_deletion_and_restores_it_to_the_index_only() {
    let mut f = Fixture::new();
    f.create();
    let target = &f.tree.target;
    let path = "sub/file";
    fs::remove_file(target.join(path)).unwrap();
    let staged = index_preview(&f.tree, index::Action::Stage, path);
    let work = f.begin("index_update", "2");
    let outcome = index::apply(
        &work,
        &f.tree,
        index_selection(index::Action::Stage, path, &staged),
    )
    .unwrap();
    work.end_index(outcome).unwrap();
    drop(work);
    assert_eq!(
        raw(
            target,
            &["diff", "--cached", "--name-only", "--diff-filter=D"]
        ),
        path
    );

    let unstaged = index_preview(&f.tree, index::Action::Unstage, path);
    let work = f.begin("index_update", "3");
    let outcome = index::apply(
        &work,
        &f.tree,
        index_selection(index::Action::Unstage, path, &unstaged),
    )
    .unwrap();
    work.end_index(outcome).unwrap();
    drop(work);
    assert!(raw(target, &["diff", "--cached", "--name-only"]).is_empty());
    assert_eq!(
        raw(target, &["diff", "--name-only", "--diff-filter=D"]),
        path
    );
    assert_eq!(fs::read(f.src.join(path)).unwrap(), b"base\n");

    let result = journal::inspect(&f.state, &f.tree.owner, "index_update", "3", 1, false).unwrap();
    assert_eq!(result.index_outcome, Some(w::IndexOutcome::Applied));
    assert!(result.result.is_none());
}
