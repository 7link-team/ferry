use super::*;
use crate::{Session, SessionKind};
use serde_json::json;

fn round(v: &serde_json::Value) {
    let frame = serde_json::from_value::<Session>(v.clone()).unwrap();
    assert_eq!(json!(frame), *v);
}

#[test]
fn worktree_probe_search_hello_is_optional_in_both_directions() {
    let old = json!({"version":1,"auth":{"type":"enroll","token":"t"},"hostname":"h",
        "os":"linux","arch":"x86_64","agent_version":"0.1.0"});
    let mut hello: crate::Hello = serde_json::from_value(old).unwrap();
    assert!(!hello.supports_agent_worktree_search);
    assert!(json!(hello).get("supports_agent_worktree_search").is_none());
    hello.supports_agent_worktree_search = true;
    let advertised = json!(hello);
    assert_eq!(advertised["supports_agent_worktree_search"], true);
    let legacy: crate::Hello = serde_json::from_value(advertised.clone()).unwrap();
    assert_eq!(legacy.hostname, "h");
    let back: crate::Hello = serde_json::from_value(advertised).unwrap();
    assert!(back.supports_agent_worktree_search);
}

#[test]
fn worktree_probe_search_frames_keep_legacy_shape_and_validate_extra_fields() {
    let mut q = json!({"type":"agent_worktree","operation":"probe","request_id":"r",
        "installation_id":"i","workspace_id":"1","host_id":"2","source_cwd":"/repo",
        "runtimes":["codex"],"start_ref":"HEAD"});
    let round = |v: &serde_json::Value| {
        let session = serde_json::from_value::<Session>(v.clone()).unwrap();
        assert_eq!(json!(session), *v);
    };
    round(&q);
    q["ref_search"] = json!("-*[");
    round(&q);
    q["ref_search"] = json!(null);
    assert!(serde_json::from_value::<Session>(q).is_err());

    let mut r = json!({"type":"agent_worktree_result","operation":"probe","request_id":"r",
        "installation_id":"i","status":"ok","repo_identity":"repo","relative_dir":"",
        "head_oid":"oid","refs":[]});
    round(&r);
    r["base_info"] = json!({"refs_truncated":false,"commit_time":0,
        "default_ref":"refs/remotes/origin/main","current_ref":"refs/heads/main","behind_default":false});
    round(&r);
    r["operation"] = json!("head");
    r.as_object_mut()
        .unwrap()
        .retain(|key, _| !matches!(key.as_str(), "refs" | "relative_dir" | "repo_identity"));
    assert!(serde_json::from_value::<Session>(r).is_err());
}

#[test]
fn worktree_evidence_frames_round_trip_and_reject_mixed_payloads() {
    let mut diff = json!({"type":"agent_worktree_result","operation":"diff","request_id":"r","installation_id":"i","status":"ok","head_oid":"o","index_token":"t","truncated":false,"files":[{"path":"a","kind":"staged","binary":false}]});
    let mut q = json!({"type":"agent_worktree","operation":"diff","request_id":"r","installation_id":"i","workspace_id":"1","host_id":"2","conversation_id":"3","agent_id":"4","chat_agent_id":"0","tree":{"worktree_id":"5","repo_identity":"r","relative_dir":"","branch":"worktree/c3-w5"},"runtime":"codex","start_oid":"o","binding":{"execution_user":"u","execution_identity":"i","canonical_directory":"/a","executable":"e"}});
    round(&q);
    q["evidence"] = json!(true);
    round(&q);
    q["operation"] = json!("orphan_evidence");
    assert!(serde_json::from_value::<Session>(q.clone()).is_err());
    q.as_object_mut().unwrap().remove("evidence");
    q.as_object_mut().unwrap().remove("binding");
    round(&q);
    q["recorded_head"] = json!("head");
    round(&q);

    round(&diff);
    diff["staged_complete"] = json!(true);
    diff["files"][0]["size_bytes"] = json!(1000);
    diff["files"][0]["omitted"] = json!("file_limit");
    round(&diff);
    diff["files"][0]["patch"] = json!("unexpected");
    assert!(serde_json::from_value::<Session>(diff).is_err());

    let mut orphan = json!({"type":"agent_worktree_result","operation":"orphan_evidence","request_id":"r","installation_id":"i","status":"ok","orphan_evidence":{"branch":"ahead","place":"vacant"}});
    round(&orphan);
    orphan["orphan_evidence"]["place"] = json!("probably_empty");
    assert!(serde_json::from_value::<Session>(orphan).is_err());
}

#[test]
fn worktree_status_fallback_cannot_supply_commit_evidence() {
    let old = json!({"version":1,"auth":{"type":"enroll","token":"t"},"hostname":"h",
        "os":"linux","arch":"x86_64","agent_version":"0.1.0"});
    let mut hello: crate::Hello = serde_json::from_value(old).unwrap();
    assert!(!hello.supports_agent_worktree_status);
    assert!(json!(hello).get("supports_agent_worktree_status").is_none());
    hello.supports_agent_worktree_status = true;
    assert_eq!(json!(hello)["supports_agent_worktree_status"], true);

    let fallback = json!({"type":"agent_worktree_result","operation":"diff","request_id":"r",
        "installation_id":"i","status":"ok","head_oid":"o","worktree_status":{
            "conflicts":{"state":"complete","paths":["conflict.txt"]},
            "staged":{"state":"unknown"},
            "untracked":{"state":"truncated","paths":[]}}});
    assert_eq!(
        json!(serde_json::from_value::<Session>(fallback.clone()).unwrap()),
        fallback
    );
    let mut mixed = fallback.clone();
    mixed["index_token"] = json!("unexpected");
    assert!(serde_json::from_value::<Session>(mixed).is_err());
    let mut too_many = fallback;
    too_many["worktree_status"]["conflicts"]["paths"] =
        json!(vec!["too-many"; STATUS_PATH_LIMIT + 1]);
    assert!(serde_json::from_value::<Session>(too_many).is_err());
}

#[test]
fn recycle_frames_are_strict_and_bind_confirmation() {
    let mut q = json!({"type":"agent_worktree","operation":"head","request_id":"r","installation_id":"i","workspace_id":"1","host_id":"2","conversation_id":"3","agent_id":"4","chat_agent_id":"0","tree":{"worktree_id":"5","repo_identity":"r","relative_dir":"","branch":"worktree/c3-w5"},"runtime":"codex","start_oid":"o","binding":{"execution_user":"u","execution_identity":"i","canonical_directory":"/a","executable":"e"}});
    let round = |v: &serde_json::Value| {
        let s = serde_json::from_value::<Session>(v.clone()).unwrap();
        assert_eq!(&json!(s), v);
        s
    };
    round(&q);
    let mut r = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"head","status":"ok","head_oid":"o"});
    round(&r);
    q["generation"] = json!(1);
    assert!(serde_json::from_value::<Session>(q.clone()).is_err());
    q["operation_id"] = json!("9");
    q["fingerprint"] = json!("f");
    r["generation"] = json!(1);
    r["operation_id"] = json!("9");
    for op in ["recycle", "restore"] {
        q["operation"] = json!(op);
        q["expected_head"] = json!("o");
        let Session::AgentWorktree(a) = round(&q) else {
            panic!()
        };
        q["expected_head"] = json!("new");
        let Session::AgentWorktree(b) = round(&q) else {
            panic!()
        };
        assert_ne!(a.fingerprint(), b.fingerprint());
        for k in ["actor_id", "version", "purge_token"] {
            let mut bad = q.clone();
            bad[k] = json!("x");
            assert!(serde_json::from_value::<Session>(bad).is_err());
        }
        r["operation"] = json!(op);
        r["branch_kept"] = json!(true);
        round(&r);
        r["branch_kept"] = json!(false);
        assert!(serde_json::from_value::<Session>(r.clone()).is_err());
        let mut inspect = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"inspect","operation_id":"9","generation":2,"status":"ok","original":op,"phase":"finish","outcome":"ended","result":{"head_oid":"o","branch_kept":true}});
        round(&inspect);
        inspect["result"]["branch_kept"] = json!(false);
        assert!(serde_json::from_value::<Session>(inspect).is_err());
    }
    for op in ["purge", "purge_preview"] {
        q["operation"] = json!(op);
        assert!(serde_json::from_value::<Session>(q.clone()).is_err());
    }
    q["operation"] = json!("inspect");
    for field in ["fingerprint", "binding", "expected_head"] {
        q.as_object_mut().unwrap().remove(field);
    }
    q["seal_if_absent"] = json!(true);
    q["original"] = json!("restore");
    round(&q);
    q["original"] = json!("purge");
    assert!(serde_json::from_value::<Session>(q).is_err());
    let bad = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"inspect","operation_id":"9","generation":2,"status":"ok","original":"recycle","phase":"erase","outcome":"running"});
    assert!(serde_json::from_value::<Session>(bad).is_err());
    let bad = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"inspect","operation_id":"9","generation":2,"status":"ok","original":"remove","phase":"erase","outcome":"unknown"});
    assert!(serde_json::from_value::<Session>(bad).is_err());
    let bad = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"inspect","operation_id":"9","generation":2,"status":"ok","original":"restore","phase":"rename","outcome":"ended","result":{"branch_kept":true,"head_oid":"o"}});
    assert!(serde_json::from_value::<Session>(bad).is_err());
    let extra = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"head","status":"ok","head_oid":"o","branch_kept":null});
    assert!(serde_json::from_value::<Session>(extra).is_err());
}

#[test]
fn stale_preview_uses_optional_reason_without_identity_mismatch() {
    let frame = json!({"type":"agent_worktree_result","operation":"diff","request_id":"r","installation_id":"i","status":"failed","error_code":"stale_preview"});
    let parsed = serde_json::from_value::<Session>(frame.clone()).unwrap();
    assert_eq!(json!(parsed), frame);
    let Session::AgentWorktreeResult(reply) = parsed else {
        panic!()
    };
    assert_eq!(reply.error_code.as_deref(), Some(STALE_PREVIEW));
    assert_ne!(reply.status, "mismatch");
}

#[test]
fn old_peers_and_execution_fingerprint() {
    let plain = json!({"runtime":"codex","cwd":"/repo","prompt":"p","model":null,"native_session_id":null,"permission":"on_request","timeout_seconds":1,"binding":null,"platform_tools":false});
    let mut request: crate::agent::Request = serde_json::from_value(plain.clone()).unwrap();
    assert_eq!(json!(request), plain);
    let mut managed = plain;
    managed["execution"] = json!({"operation_id":"4","generation":1,"fingerprint":"x","installation_id":"i","workspace_id":"1","host_id":"2","conversation_id":"3","agent_id":"4","chat_agent_id":"0","tree":{"worktree_id":"5","repo_identity":"r","relative_dir":"","branch":"worktree/c3-w5"}});
    request = serde_json::from_value(managed.clone()).unwrap();
    assert_eq!(json!(request), managed);
    let fingerprint = agent_fingerprint(&request);
    let execution = request.execution.as_mut().unwrap();
    execution.generation = 3;
    execution.fingerprint = fingerprint.clone();
    assert_eq!(agent_fingerprint(&request), fingerprint);
    request.prompt.push('x');
    assert_ne!(agent_fingerprint(&request), fingerprint);
    managed["execution"]["tree"]["path"] = json!("/outside");
    assert!(serde_json::from_value::<crate::agent::Request>(managed).is_err());
}

#[test]
fn write_digest_excludes_transport_and_binds_target() {
    let mut v = json!({"type":"agent_worktree","operation":"create","request_id":"r","installation_id":"i","workspace_id":"1","host_id":"2","conversation_id":"3","agent_id":"4","chat_agent_id":"0","tree":{"worktree_id":"5","repo_identity":"r","relative_dir":"","branch":"worktree/c3-w5"},"runtime":"codex","start_oid":"oid","source_cwd":"/src","start_ref":"HEAD","operation_id":"6","generation":1,"fingerprint":"x"});
    let digest = |value: &serde_json::Value| {
        let frame: Session = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(&json!(frame), value);
        let Session::AgentWorktree(q) = frame else {
            panic!()
        };
        q.fingerprint()
    };
    let hash = digest(&v);
    v["generation"] = json!(3);
    v["request_id"] = json!("retry");
    v["fingerprint"] = json!(hash);
    assert_eq!(digest(&v), hash);
    v["tree"]["relative_dir"] = json!("sub");
    assert_ne!(digest(&v), hash);
}

#[test]
fn results_are_operation_specific_and_failures_never_have_content() {
    let mut v = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"inspect","operation_id":"2","generation":3,"status":"ok","original":"turn","phase":"finished","outcome":"ended","result":{"finished":true}});
    assert_eq!(
        json!(serde_json::from_value::<Session>(v.clone()).unwrap()),
        v
    );
    v["result"]["commit_oid"] = json!("unexpected");
    assert!(serde_json::from_value::<Session>(v.clone()).is_err());
    v.as_object_mut().unwrap().remove("result");
    assert!(serde_json::from_value::<Session>(v).is_err());
    let fail = json!({"type":"agent_worktree_result","request_id":"r","installation_id":"i","operation":"probe","status":"failed","error_code":"missing","relative_dir":"secret"});
    assert!(serde_json::from_value::<Session>(fail).is_err());
}
#[test]
fn strict_flat_frames() {
    assert_eq!(json!(SessionKind::AgentWorktree), "agent_worktree");
    let q = json!({"type":"agent_worktree","operation":"probe","request_id":"r","installation_id":"i","workspace_id":"1","host_id":"2","source_cwd":"/src","runtimes":["codex"],"start_ref":"HEAD"});
    for mut v in [
        q,
        json!({"type":"agent_worktree_result","operation":"diff","request_id":"r","installation_id":"i","status":"busy","error_code":"busy"}),
        json!({"type":"execution_permit","operation_id":"1","generation":2,"installation_id":"i","challenge":"c","allow":true}),
    ] {
        let parsed: Session = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(json!(parsed), v);
        v["extra"] = json!(true);
        assert!(serde_json::from_value::<Session>(v).is_err());
    }
}

#[test]
fn result_diff_frames_round_trip_without_changing_the_legacy_shape() {
    let mut request = json!({"type":"agent_worktree","operation":"diff","request_id":"r",
        "installation_id":"i","workspace_id":"1","host_id":"2","conversation_id":"3",
        "agent_id":"4","chat_agent_id":"0","tree":{"worktree_id":"5","repo_identity":"r",
        "relative_dir":"","branch":"worktree/c3-w5"},"runtime":"codex","start_oid":"o",
        "binding":{"execution_user":"u","execution_identity":"i","canonical_directory":"/a","executable":"e"}});
    round(&request);
    request["result_view"] = json!(true);
    round(&request);
    let mut answer = json!({"type":"agent_worktree_result","operation":"diff","request_id":"r",
        "installation_id":"i","status":"ok","head_oid":"o","files":[],"truncated":false,"index_token":"t"});
    round(&answer);
    answer["result_diff"] = json!({"base_oid":"o","result_oid":"t","files":[
        {"path":"a","status":"added","binary":false,"patch":"+new"}],"truncated":false});
    assert!(serde_json::from_value::<Session>(answer.clone()).is_err());
    for field in ["files", "truncated", "index_token"] {
        answer.as_object_mut().unwrap().remove(field);
    }
    round(&answer);
    answer["result_diff"]["files"][0]["binary"] = json!(true);
    assert!(serde_json::from_value::<Session>(answer).is_err());
}

#[test]
fn index_requests_bind_the_selected_path_and_use_typed_outcomes() {
    let mut preview = json!({"type":"agent_worktree","operation":"index_preview","request_id":"r",
        "installation_id":"i","workspace_id":"1","host_id":"2","conversation_id":"3",
        "agent_id":"4","chat_agent_id":"0","runtime":"codex","start_oid":"o",
        "tree":{"worktree_id":"5","repo_identity":"r","relative_dir":"","branch":"worktree/c3-w5"},
        "binding":{"execution_user":"u","execution_identity":"i","canonical_directory":"/a","executable":"e"},
        "expected_head":"head","index_token":"index","kind":"stage","path":"sub/-file [literal]"});
    round(&preview);
    let mut update = preview.clone();
    update["operation"] = json!("index_update");
    update["generation"] = json!(2);
    update["operation_id"] = json!("7");
    update["fingerprint"] = json!("fingerprint");
    update["path_token"] = json!("path-selection");
    round(&update);

    let digest = |value: &serde_json::Value| {
        let Session::AgentWorktree(request) = serde_json::from_value(value.clone()).unwrap() else {
            panic!("expected worktree request");
        };
        request.fingerprint()
    };
    let before = digest(&update);
    update["kind"] = json!("unstage");
    assert_ne!(before, digest(&update));
    update["kind"] = json!("stage");
    update["path"] = json!("sub/another");
    assert_ne!(before, digest(&update));
    preview["kind"] = json!("commit");
    assert!(serde_json::from_value::<Session>(preview).is_err());

    let mut answer = json!({"type":"agent_worktree_result","operation":"index_preview",
        "request_id":"r","installation_id":"i","status":"ok","path_token":"e".repeat(64)});
    round(&answer);
    answer["head_oid"] = json!("unexpected");
    assert!(serde_json::from_value::<Session>(answer).is_err());

    for (outcome, phase) in [
        ("applied", "index_applied"),
        ("not_applied", "index_not_applied"),
    ] {
        let answer = json!({"type":"agent_worktree_result","operation":"index_update",
            "request_id":"r","installation_id":"i","status":"ok","operation_id":"7",
            "generation":2,"index_outcome":outcome});
        round(&answer);
        let mut inspect = answer.clone();
        inspect["operation"] = json!("inspect");
        inspect["phase"] = json!(phase);
        inspect["original"] = json!("index_update");
        inspect["outcome"] = json!("ended");
        round(&inspect);
        inspect["phase"] = json!("index_publish");
        assert!(serde_json::from_value::<Session>(inspect).is_err());

        let mut answer = answer;
        answer["commit_oid"] = json!("unexpected");
        assert!(serde_json::from_value::<Session>(answer).is_err());
    }
}
