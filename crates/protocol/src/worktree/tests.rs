use super::*;
use crate::{Session, SessionKind};
use serde_json::json;

#[test]
fn worktree_evidence_frames_round_trip_and_reject_mixed_payloads() {
    let mut diff = json!({"type":"agent_worktree_result","operation":"diff","request_id":"r","installation_id":"i","status":"ok","head_oid":"o","index_token":"t","truncated":false,"files":[{"path":"a","kind":"staged","binary":false}]});
    let round = |v: &serde_json::Value| {
        let frame = serde_json::from_value::<Session>(v.clone()).unwrap();
        assert_eq!(json!(frame), *v);
    };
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
