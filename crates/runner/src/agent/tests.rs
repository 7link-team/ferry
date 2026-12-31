use super::*;

#[tokio::test]
async fn managed_workspaces_isolate_conversations_and_agents_and_preserve_resume_state() {
    let instance = tempfile::tempdir().unwrap();
    let other_instance = tempfile::tempdir().unwrap();
    let first = workspace(instance.path(), "1-2").await.unwrap();
    tokio::fs::write(first.join("keep.txt"), "resume")
        .await
        .unwrap();
    for path in [
        workspace(instance.path(), "3-2").await.unwrap(),
        workspace(instance.path(), "1-4").await.unwrap(),
        workspace(other_instance.path(), "1-2").await.unwrap(),
    ] {
        assert_ne!(path, first);
        assert!(!path.join("keep.txt").exists());
    }
    assert_eq!(workspace(instance.path(), "1-2").await.unwrap(), first);
    assert_eq!(
        tokio::fs::read_to_string(first.join("keep.txt"))
            .await
            .unwrap(),
        "resume"
    );
    for key in ["", "../1-2", "1-2/..", "1-2-3", "0-2", "C:\\1-2", "1-a"] {
        assert!(workspace(instance.path(), key).await.is_err(), "{key}");
    }
}
use ferry_protocol::agent::*;
use serde_json::json;

#[test]
fn directory_aliases_share_one_kernel_lock_until_the_execution_releases_it() {
    let dir = tempfile::tempdir().unwrap();
    let held = directory_lock(dir.path()).unwrap();
    assert!(directory_lock(&dir.path().join(".")).is_err());
    drop(held);
    assert!(directory_lock(dir.path()).is_ok());
}

#[cfg(unix)]
#[test]
fn concurrent_child_before_exec_cannot_extend_a_released_directory_lock() {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::{net::UnixStream, process::CommandExt};

    let dir = tempfile::tempdir().unwrap();
    let held = directory_lock(dir.path()).unwrap();
    let (mut parent, child) = UnixStream::pair().unwrap();
    let parent_fd = parent.as_raw_fd();
    parent
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let process = std::thread::spawn(move || {
        let fd = child.as_raw_fd();
        let result = unsafe {
            std::process::Command::new("sh")
                .args(["-c", "exit 0"])
                .pre_exec(move || {
                    // Only async-signal-safe syscalls between fork and exec.
                    libc::close(parent_fd);
                    let mut byte = 1u8;
                    if libc::write(fd, (&byte as *const u8).cast(), 1) != 1
                        || libc::read(fd, (&mut byte as *mut u8).cast(), 1) != 1
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                })
                .status()
        };
        drop(child);
        result
    });
    let mut ready = [0];
    parent.read_exact(&mut ready).unwrap();
    drop(held);
    let reacquired = directory_lock(dir.path()).is_ok();
    parent.write_all(&[1]).unwrap();
    assert!(process.join().unwrap().unwrap().success());
    assert!(
        reacquired,
        "a pre-exec child must not retain the released lock"
    );
}

#[test]
fn the_model_time_zone_reaches_the_cli_process_only() {
    let tz = |command: &Command| {
        command
            .as_std()
            .get_envs()
            .find(|(key, _)| *key == "TZ")
            .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
    };
    let _serial = crate::timezone::TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let mut zoned = request(Runtime::Codex);
    zoned.timezone = Some("Pacific/Chatham".into());
    if !(cfg!(windows) && crate::timezone::detected() == "Pacific/Chatham") {
        assert_eq!(tz(&command(&zoned)).as_deref(), Some("Pacific/Chatham"));
    }
    // A model without a zone and no host setting leaves TZ alone (env is cleared).
    assert_eq!(tz(&command(&request(Runtime::Codex))), None);
}

pub(super) fn request(runtime: Runtime) -> Request {
    Request {
        execution: None,
        binding: None,
        runtime,
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        prompt: "hello".into(),
        model: None,
        native_session_id: None,
        permission: Permission::OnRequest,
        timeout_seconds: 10,
        resource_policy: None,
        platform_tools: false,
        provider: None,
        timezone: None,
        write_workdir: false,
        effort: None,
        native_questions: false,
        claude_background: None,
        live_output: false,
        live_output_secrets: Default::default(),
        codex_goal: false,
    }
}

fn acp_ready(runtime: Runtime, permission: Permission) -> protocol::Protocol {
    acp_ready_platform(runtime, permission, false)
}
fn acp_ready_platform(
    runtime: Runtime,
    permission: Permission,
    platform_tools: bool,
) -> protocol::Protocol {
    let mut r = request(runtime);
    r.permission = permission;
    r.platform_tools = platform_tools;
    let mut p = protocol::Protocol::new(r, "acp-test".into());
    assert_eq!(p.initial()["params"]["protocolVersion"], 1);
    assert_eq!(
        p.receive(
            json!({"id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}})
        )
        .unwrap()
        .writes[0]["method"],
        "session/new"
    );
    let step = p.receive(json!({"id":1,"result":{"sessionId":"native-acp","modes":{"availableModes":[{"id":"default"},{"id":"build"},{"id":"plan"}]}}})).unwrap();
    assert_eq!(
        step.writes[0]["params"]["modeId"],
        if permission == Permission::ReadOnly {
            "plan"
        } else if runtime == Runtime::Opencode {
            // OpenCode asks first in build mode; the Runner forces permission "ask".
            "build"
        } else {
            "default"
        }
    );
    assert_eq!(
        p.receive(json!({"id":2,"result":{}})).unwrap().writes[0]["method"],
        "session/prompt"
    );
    p
}

#[test]
fn acp_platform_transport_is_per_call_and_does_not_unlock_local_tools() {
    for runtime in [Runtime::Gemini, Runtime::Qwen, Runtime::Opencode] {
        let mut p = acp_ready_platform(runtime, Permission::ReadOnly, true);
        let event = |title: &str| json!({"id":90,"method":"session/request_permission","params":{"sessionId":"native-acp","toolCall":{"title":title},"options":[{"kind":"allow_always","optionId":"forever"},{"kind":"allow_once","optionId":"once"}]}});
        for tool in [
            "ferry_request",
            "ferry_ask_user",
            "mcp__ferry__ferry_ask_user",
        ] {
            let step = p.receive(event(tool)).unwrap();
            assert_eq!(
                step.writes[0]["result"]["outcome"]["optionId"], "once",
                "{runtime:?}: {tool}"
            );
            assert!(step.events.is_empty());
        }
        assert_eq!(
            p.receive(event("Bash")).unwrap().writes[0]["result"]["outcome"]["outcome"],
            "cancelled"
        );
    }
}

#[test]
fn acp_engines_stream_resume_and_never_convert_once_into_permanent_approval() {
    for runtime in [Runtime::Gemini, Runtime::Qwen, Runtime::Opencode] {
        let mut p = acp_ready(runtime, Permission::OnRequest);
        let step = p.receive(json!({"method":"session/update","params":{"sessionId":"native-acp","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}})).unwrap();
        assert!(matches!(&step.events[0], Event::Text {text,replace:false,..} if text == "hello"));
        let step = p.receive(json!({"id":10,"method":"session/request_permission","params":{"sessionId":"native-acp","toolCall":{"title":"Write"},"options":[{"kind":"allow_always","optionId":"all"},{"kind":"allow_once","optionId":"once"}]}})).unwrap();
        let Event::Approval { request_id, .. } = &step.events[0] else {
            panic!("approval missing")
        };
        let request_id = request_id.clone();
        assert_eq!(
            p.input(Input::Decision {
                request_id: request_id.clone(),
                allow: true
            })
            .unwrap()
            .writes[0]["result"]["outcome"]["optionId"],
            "once"
        );
        assert!(
            p.input(Input::Decision {
                request_id,
                allow: true
            })
            .is_err()
        );
        assert_eq!(
            p.receive(json!({"id":4,"result":{"stopReason":"end_turn"}}))
                .unwrap()
                .done,
            Some(Outcome::Completed)
        );
        let mut r = request(runtime);
        r.native_session_id = Some("native-acp".into());
        let mut p = protocol::Protocol::new(r, "resume".into());
        assert_eq!(p.receive(json!({"id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}})).unwrap().writes[0]["method"],"session/load");
        assert!(
            p.receive(json!({"id":1,"error":{"code":-1,"message":"private native diagnostic"}}))
                .is_err()
        );
    }
}

#[test]
fn acp_readonly_cancels_tools_and_rejects_foreign_sessions_or_missing_safe_modes() {
    let mut p = acp_ready(Runtime::Gemini, Permission::ReadOnly);
    assert_eq!(p.receive(json!({"id":9,"method":"session/request_permission","params":{"sessionId":"native-acp"}})).unwrap().writes[0]["result"]["outcome"]["outcome"],"cancelled");
    assert!(
        p.receive(json!({"method":"session/update","params":{"sessionId":"foreign","update":{}}}))
            .is_err()
    );
    let mut p = protocol::Protocol::new(request(Runtime::Qwen), "modes".into());
    p.receive(json!({"id":0,"result":{"protocolVersion":1}}))
        .unwrap();
    assert!(
        p.receive(
            json!({"id":1,"result":{"sessionId":"a","modes":{"availableModes":[{"id":"yolo"}]}}})
        )
        .is_err()
    );
}

fn dsh_initialize() -> Value {
    json!({"id":0,"result":{"protocolVersion":1,
        "agentInfo":{"name":"deepseek-harness-acp"},
        "agentCapabilities":{"sessionCapabilities":{"resume":{}}}}})
}

fn dsh_options(values: &[(&str, &str)]) -> Value {
    json!([{"id":"model","type":"select","currentValue":"[\"provider\",\"model\"]",
        "options":[{"group":"provider","options":values.iter().map(|(provider, model)|
            json!({"value":serde_json::to_string(&[provider, model]).unwrap(),"name":model}))
            .collect::<Vec<_>>()}]}])
}

fn dsh_policy(p: &mut protocol::Protocol) {
    p.receive(json!({"method":"agent_runtime/permissions","params":{"sessionId":"dsh-session","preset":"read-only"}})).unwrap();
}

fn dsh_ready(permission: Permission, platform_tools: bool) -> protocol::Protocol {
    let mut r = request(Runtime::Dsh);
    r.permission = permission;
    r.platform_tools = platform_tools;
    let mut p = protocol::Protocol::new(r, "dsh-test".into());
    assert_eq!(
        p.receive(dsh_initialize()).unwrap().writes[0]["method"],
        "session/new"
    );
    dsh_policy(&mut p);
    let next = p
        .receive(json!({"id":1,"result":{"sessionId":"dsh-session","configOptions":[]}}))
        .unwrap();
    assert_eq!(next.writes[0]["method"], "session/prompt");
    assert!(
        matches!(&next.events[0], Event::Session { native_session_id, .. } if native_session_id == "dsh-session")
    );
    p
}

#[test]
fn dsh_new_resume_stream_and_completion_use_its_advertised_contract() {
    assert_eq!(Runtime::parse("dsh"), Some(Runtime::Dsh));
    let cmd = command(&request(Runtime::Dsh));
    assert_eq!(cmd.as_std().get_args().last().unwrap(), "acp");
    let mut p = dsh_ready(Permission::ReadOnly, false);
    let step = p.receive(json!({"method":"session/update","params":{"sessionId":"dsh-session",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}}})).unwrap();
    assert!(matches!(&step.events[0], Event::Text {text,..} if text == "answer"));
    p.receive(json!({"method":"agent_runtime/turn_end","params":{
        "sessionId":"dsh-session","reason":"completed"}}))
        .unwrap();
    assert_eq!(
        p.receive(json!({"id":4,"result":{"stopReason":"end_turn"}}))
            .unwrap()
            .done,
        Some(Outcome::Completed)
    );
    let mut r = request(Runtime::Dsh);
    r.native_session_id = Some("dsh-session".into());
    let mut p = protocol::Protocol::new(r, "resume".into());
    assert_eq!(
        p.receive(dsh_initialize()).unwrap().writes[0]["method"],
        "session/resume"
    );
    dsh_policy(&mut p);
    assert_eq!(
        p.receive(json!({"id":1,"result":{"configOptions":[]}}))
            .unwrap()
            .writes[0]["method"],
        "session/prompt"
    );
    assert!(
        p.receive(json!({"method":"session/update","params":{"sessionId":"another","update":{}}}))
            .is_err()
    );
    let mut p = protocol::Protocol::new(request(Runtime::Dsh), "wrong-agent".into());
    assert!(
        p.receive(json!({"id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"other"}}}))
            .is_err()
    );
}

#[test]
fn dsh_model_selection_rejects_missing_ambiguous_and_unacknowledged_routes() {
    for (requested, values, accepted) in [
        (
            "provider/model",
            vec![("provider", "model"), ("other", "model")],
            true,
        ),
        (
            "model",
            vec![("provider", "model"), ("other", "model")],
            false,
        ),
        ("missing", vec![("provider", "model")], false),
        ("model", vec![("provider", "model")], true),
    ] {
        let mut r = request(Runtime::Dsh);
        r.model = Some(requested.into());
        let mut p = protocol::Protocol::new(r, "model".into());
        p.receive(dsh_initialize()).unwrap();
        dsh_policy(&mut p);
        let step = p.receive(json!({"id":1,"result":{"sessionId":"dsh-session","configOptions":dsh_options(&values)}}));
        if accepted {
            let step = step.unwrap();
            assert_eq!(step.writes[0]["method"], "session/set_config_option");
            assert_eq!(
                step.writes[0]["params"]["value"],
                "[\"provider\",\"model\"]"
            );
            assert!(
                p.receive(json!({"id":3,"result":{"configOptions":[]}}))
                    .is_err()
            );
        } else {
            assert!(step.is_err());
        }
    }
    let mut r = request(Runtime::Dsh);
    r.model = Some("provider/model".into());
    let mut p = protocol::Protocol::new(r, "model-success".into());
    p.receive(dsh_initialize()).unwrap();
    dsh_policy(&mut p);
    let options = dsh_options(&[("provider", "model")]);
    p.receive(json!({"id":1,"result":{"sessionId":"dsh-session","configOptions":options}}))
        .unwrap();
    assert_eq!(
        p.receive(json!({"id":3,"result":{"configOptions":options}}))
            .unwrap()
            .writes[0]["method"],
        "session/prompt"
    );
}

#[test]
fn dsh_id_only_permissions_cannot_unlock_unrelated_tools_or_other_sessions() {
    let permission = |id: &str| {
        json!({"id":90,"method":"session/request_permission","params":{
        "sessionId":"dsh-session","toolCall":{"toolCallId":id},
        "options":[{"kind":"allow_once","optionId":"once"},{"kind":"reject_once","optionId":"reject"}]}})
    };
    let mut p = dsh_ready(Permission::ReadOnly, true);
    p.receive(json!({"method":"session/update","params":{"sessionId":"dsh-session","update":{
        "sessionUpdate":"tool_call","toolCallId":"platform","title":"mcp__ferry__ferry_request","status":"pending"}}})).unwrap();
    assert_eq!(
        p.receive(permission("platform")).unwrap().writes[0]["result"]["outcome"]["optionId"],
        "once"
    );
    assert_eq!(
        p.receive(permission("unknown")).unwrap().writes[0]["result"]["outcome"]["outcome"],
        "cancelled"
    );
    p.receive(
        json!({"method":"session/update","params":{"sessionId":"dsh-session","update":{
        "sessionUpdate":"tool_call_update","toolCallId":"platform","status":"completed"}}}),
    )
    .unwrap();
    assert_eq!(
        p.receive(permission("platform")).unwrap().writes[0]["result"]["outcome"]["outcome"],
        "cancelled"
    );
    let mut p = dsh_ready(Permission::OnRequest, false);
    let step = p.receive(permission("local")).unwrap();
    let Event::Approval { request_id, .. } = &step.events[0] else {
        panic!("missing approval")
    };
    let request_id = request_id.clone();
    assert_eq!(
        p.input(Input::Decision {
            request_id: request_id.clone(),
            allow: true
        })
        .unwrap()
        .writes[0]["result"]["outcome"]["optionId"],
        "once"
    );
    assert!(
        p.input(Input::Decision {
            request_id,
            allow: true
        })
        .is_err()
    );
}

#[test]
fn dsh_native_end_reason_overrides_acp_success_and_requires_a_matching_receipt() {
    for reason in ["error", "blocked", "aborted", "max-tokens", "unknown"] {
        let mut p = dsh_ready(Permission::ReadOnly, false);
        p.receive(json!({"method":"agent_runtime/turn_end","params":{
            "sessionId":"dsh-session","reason":reason}}))
            .unwrap();
        assert_eq!(
            p.receive(json!({"id":4,"result":{"stopReason":"end_turn"}}))
                .unwrap()
                .done,
            Some(Outcome::Failed)
        );
    }
    let mut p = dsh_ready(Permission::ReadOnly, false);
    assert!(
        p.receive(json!({"id":4,"result":{"stopReason":"end_turn"}}))
            .is_err()
    );
    p.receive(json!({"method":"agent_runtime/turn_end","params":{
        "sessionId":"foreign","reason":"completed"}}))
        .unwrap();
    assert!(
        p.receive(json!({"id":4,"result":{"stopReason":"end_turn"}}))
            .is_err()
    );
}

#[test]
fn dsh_fails_closed_without_policy_receipt_or_resume_capability() {
    let mut p = protocol::Protocol::new(request(Runtime::Dsh), "missing-policy".into());
    p.receive(dsh_initialize()).unwrap();
    assert!(
        p.receive(json!({"id":1,"result":{"sessionId":"dsh-session","configOptions":[]}}))
            .is_err()
    );
    let mut p = protocol::Protocol::new(request(Runtime::Dsh), "foreign-policy".into());
    p.receive(dsh_initialize()).unwrap();
    p.receive(json!({"method":"agent_runtime/permissions","params":{"sessionId":"foreign","preset":"read-only"}})).unwrap();
    assert!(
        p.receive(json!({"id":1,"result":{"sessionId":"dsh-session"}}))
            .is_err()
    );
    let mut r = request(Runtime::Dsh);
    r.native_session_id = Some("dsh-session".into());
    let mut p = protocol::Protocol::new(r, "missing-resume".into());
    assert!(p.receive(json!({"id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"deepseek-harness-acp"}}})).is_err());
}

#[test]
fn pi_agent_end_preserves_final_text_and_failed_outcomes() {
    for failed in [false, true] {
        let mut r = request(Runtime::Pi);
        r.permission = Permission::ReadOnly;
        let mut p = protocol::Protocol::new(r, "pi".into());
        assert_eq!(p.initial()["type"], "get_state");
        assert_eq!(p.receive(json!({"id":"initialize","type":"response","success":true,"data":{"sessionId":"native-pi"}})).unwrap().writes[0]["type"],"prompt");
        p.receive(json!({"type":"message_start","message":{"role":"assistant"}}))
            .unwrap();
        let s=p.receive(json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"answer"}],"stopReason":if failed{"error"}else{"stop"},"usage":{"input":2,"output":3}}})).unwrap();
        assert!(matches!(&s.events[0],Event::Text{text,replace:true,..} if text=="answer"));
        assert_eq!(
            p.receive(json!({"type":"agent_end","messages":[]}))
                .unwrap()
                .done,
            Some(if failed {
                Outcome::Failed
            } else {
                Outcome::Completed
            })
        );
    }
    let mut r = request(Runtime::Pi);
    r.permission = Permission::ReadOnly;
    let args = command(&r)
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    for flag in [
        "--no-tools",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
    ] {
        assert!(args.contains(&flag.to_owned()));
    }
    assert!(!args.contains(&"--no-mcp".to_owned()));
    r.native_session_id = Some("saved-session".into());
    let args = command(&r)
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--session", "saved-session"])
    );
    r.permission = Permission::OnRequest;
    assert!(validate(&r).is_err());
}

#[test]
fn codex_startup_refusals_retry_only_before_the_prompt() {
    use ferry_protocol::agent::FailureCause;

    for (resume, failed_id) in [(false, 0), (false, 1), (true, 1), (false, 2)] {
        let mut req = request(Runtime::Codex);
        req.native_session_id = resume.then(|| "thread-a".into());
        let mut p = protocol::Protocol::new(req, "startup".into());
        if failed_id >= 1 {
            p.receive(json!({"id":0,"result":{}})).unwrap();
        }
        if failed_id == 2 {
            p.receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
                .unwrap();
        }
        let error = json!({"id":failed_id,"error":{
            "code":-32001,"message":"Server overloaded; retry later."
        }});
        if failed_id < 2 {
            for _ in 0..2 {
                let step = p.receive(error.clone()).unwrap();
                assert!(step.retry_startup);
                assert!(step.done.is_none());
            }
        }
        let step = p.receive(error).unwrap();
        assert!(!step.retry_startup);
        assert_eq!(step.done, Some(Outcome::Failed));
        assert_eq!(p.cause, Some(FailureCause::CliBusy));
    }
}

#[test]
fn claude_api_failures_are_scoped_and_never_publish_the_diagnostic() {
    use ferry_protocol::agent::FailureCause;

    for (fields, parent, expected) in [
        (
            json!({"api_error":"no_credential"}),
            None,
            FailureCause::SignInRequired,
        ),
        (
            json!({"apiErrorStatus":403}),
            None,
            FailureCause::OrganisationDenied,
        ),
        (
            json!({"api_error_status":401,"api_error":"provider_credentials"}),
            None,
            FailureCause::GatewayDenied,
        ),
        (
            json!({"api_error_status":401,"apiErrorType":"upstream_error"}),
            None,
            FailureCause::UpstreamError,
        ),
        (
            json!({"api_error_status":403}),
            Some("subagent"),
            FailureCause::SubagentError,
        ),
    ] {
        let mut p = protocol::Protocol::new(request(Runtime::Claude), "errors".into());
        p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
        p.receive(json!({"type":"system","subtype":"api_retry","error_status":401}))
            .unwrap();
        let mut assistant = json!({
            "type":"assistant","session_id":"session-a","is_api_error_message":true,
            "error":"authentication_failed","parent_tool_use_id":parent,
            "message":{"content":[{"type":"text","text":"Not logged in. https://example.invalid/private"}]}
        });
        assistant
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let step = p.receive(assistant).unwrap();
        assert!(step.done.is_none());
        assert!(
            !serde_json::to_string(&step.events)
                .unwrap()
                .contains("example.invalid")
        );
        assert_eq!(p.receive(json!({"type":"result","session_id":"session-a","subtype":"error_during_execution","is_error":true})).unwrap().done, Some(Outcome::Failed));
        assert_eq!(p.cause, Some(expected));
    }
}

#[test]
fn claude_limits_win_over_the_general_status() {
    use ferry_protocol::agent::FailureCause;

    for (status, text, expected) in [
        (400, "Prompt is too long", FailureCause::ContextTooLong),
        (400, "Credit balance is too low", FailureCause::UsageLimit),
        (
            429,
            "You've hit your session limit · resets 3pm (UTC)",
            FailureCause::UsageLimit,
        ),
        (429, "API Error: 429", FailureCause::RateLimited),
        (500, "API Error: 500", FailureCause::ServerError),
    ] {
        let mut p = protocol::Protocol::new(request(Runtime::Claude), "limits".into());
        p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
        p.receive(json!({"type":"result","session_id":"session-a","subtype":"success","is_error":true,"api_error_status":status,"result":text})).unwrap();
        assert_eq!(p.cause, Some(expected), "{text}");
    }
}

#[test]
fn claude_usage_reset_belongs_to_the_rejected_session_window() {
    let now = protocol::unix_seconds();
    for (meter, status, reset, expected) in [
        ("five_hour", "rejected", now + 3600, Some(now + 3600)),
        ("seven_day", "rejected", now + 3600, None),
        ("five_hour", "allowed", now + 3600, None),
        ("five_hour", "rejected", now - 1, None),
        ("five_hour", "rejected", now + 9 * 86400, None),
    ] {
        let mut p = protocol::Protocol::new(request(Runtime::Claude), "limits".into());
        p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
        for session in ["other-session", "session-a"] {
            let frame = p
                .receive(json!({"type":"rate_limit_event","session_id":session,
                "rate_limit_info":{"status":status,"rateLimitType":meter,"resetsAt":reset}}))
                .unwrap();
            assert!(frame.events.is_empty());
            if session == "other-session" {
                p.receive(json!({"type":"system","subtype":"init","session_id":"session-a"}))
                    .unwrap();
            }
        }
        let end = p
            .receive(
                json!({"type":"result","session_id":"session-a","is_error":true,
            "result":"You've hit your session limit"}),
            )
            .unwrap();
        assert_eq!(end.done, Some(Outcome::Failed));
        assert_eq!(p.cause, Some(FailureCause::UsageLimit));
        assert_eq!(p.usage_reset(), expected, "{meter} {status} {reset}");
    }
}

#[test]
fn claude_usage_reset_line_requires_an_exact_time_and_zone() {
    let now = 1_768_478_400; // 2026-01-15 12:00 UTC.
    let reset = now + 5400;
    for (line, expected) in [
        ("Claude AI usage limit reached|1768483800", Some(reset)),
        (
            "You’ve hit your 5-hour limit · resets 1:30pm (UTC)",
            Some(reset),
        ),
        (
            "API Error: Request rejected (429) · Example Gateway: You've hit your session limit · resets Jan 15, 2026 at 1:30pm (UTC) (HTTP 429, rate_limit_error)",
            Some(reset),
        ),
        ("You've hit your session limit · resets 1:30pm", None),
        ("You've hit your session limit · resets 1:30pm (EST)", None),
        (
            "You've hit your session limit · resets Jan 14 at 1:30pm (UTC)",
            None,
        ),
        (
            "You've hit your session limit · resets Jan 24 at 1:30pm (UTC)",
            None,
        ),
        (
            "You've hit your session limit · resets 1:30pm (UTC) is just an example",
            None,
        ),
        (
            "API Error: Request rejected (429) · You've hit your session limit · resets 1:30pm (UTC) (HTTP 503)",
            None,
        ),
    ] {
        assert_eq!(protocol::claude_line_reset(line, now), expected, "{line}");
    }
}

#[test]
fn claude_late_retry_does_not_classify_the_current_turn() {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "current".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}}))
        .unwrap();
    p.receive(json!({
        "type":"system","subtype":"api_retry","session_id":"session-a",
        "user_message_uuid":"previous-prompt","error_status":401,"error":"authentication_failed"
    }))
    .unwrap();
    let done = p.receive(json!({
        "type":"result","session_id":"session-a","subtype":"error_during_execution","is_error":true
    })).unwrap();
    assert_eq!(done.done, Some(Outcome::Failed));
    assert_eq!(p.cause, Some(FailureCause::Unknown));
}

#[test]
fn claude_gateway_account_takes_precedence_over_login_text() {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "gateway".into());
    p.receive(json!({
        "type":"control_response","response":{"request_id":"initialize","subtype":"success",
          "response":{"account":{"apiProvider":"bedrock"}}}
    }))
    .unwrap();
    let step = p
        .receive(json!({
            "type":"result","session_id":"session-a","subtype":"success","is_error":true,
            "apiErrorStatus":401,"result":"Not logged in"
        }))
        .unwrap();
    assert_eq!(step.done, Some(Outcome::Failed));
    assert_eq!(p.cause, Some(FailureCause::GatewayDenied));
}

fn codex() -> protocol::Protocol {
    codex_with_request(request(Runtime::Codex))
}

fn codex_with_request(request: Request) -> protocol::Protocol {
    let mut p = protocol::Protocol::new(request, "invocation-a".into());
    p.receive(json!({"id":0,"result":{}})).unwrap();
    p.receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
        .unwrap();
    p.receive(
        json!({"method":"turn/started","params":{"threadId":"thread-a","turn":{"id":"turn-a"}}}),
    )
    .unwrap();
    p
}

#[test]
fn p2_claude_partials_flag_requires_an_unlimited_turn() {
    for (limit, supported, expected) in [
        (None, true, true),
        (Some(1024), true, false),
        (None, false, false),
    ] {
        let mut command = Command::new("claude");
        let policy = ResourcePolicy {
            agent_turn_output_bytes: limit,
            ..Default::default()
        };
        apply_claude_options(
            &mut command,
            probe::ClaudeOptions {
                partial_messages: supported,
                thinking_display: false,
                effort: false,
            },
            false,
            &policy,
        );
        assert_eq!(
            command
                .as_std()
                .get_args()
                .any(|arg| arg == "--include-partial-messages"),
            expected,
        );
    }
}

#[test]
fn p2_codex_only_unlimited_worktrees_replace_matching_text_at_item_end() {
    for (worktree, limit) in [(false, None), (true, None), (true, Some(1024))] {
        let mut request = request(Runtime::Codex);
        request.resource_policy = Some(ResourcePolicy {
            agent_turn_output_bytes: limit,
            ..Default::default()
        });
        if worktree {
            request.execution = Some(serde_json::from_value(json!({
                "operation_id":"op","generation":1,"fingerprint":"fingerprint",
                "installation_id":"runner","workspace_id":"1","host_id":"1",
                "conversation_id":"1","chat_agent_id":"1","agent_id":"1",
                "tree":{"worktree_id":"1","repo_identity":"repo","branch":"branch","relative_dir":"."}
            })).unwrap());
        }
        let mut p = codex_with_request(request);
        let partial = p
            .receive(json!({"method":"item/agentMessage/delta","params":{
                "threadId":"thread-a","turnId":"turn-a","itemId":"a","delta":"before /"
            }}))
            .unwrap();
        assert!(matches!(
            &partial.events[..],
            [Event::Text { replace: false, .. }]
        ));
        let complete = p.receive(json!({"method":"item/completed","params":{
            "threadId":"thread-a","turnId":"turn-a","item":{"id":"a","type":"agentMessage","text":"before /"}
        }})).unwrap();
        if worktree && limit.is_none() {
            assert!(
                matches!(&complete.events[..], [Event::Text { item_id, text, replace:true, .. }]
                if item_id == "a" && text == "before /")
            );
        } else {
            assert!(complete.events.is_empty());
        }
    }
}

#[test]
fn codex_usage_reset_requires_current_turn_and_an_exact_exhausted_window() {
    let now = protocol::unix_seconds();
    for (thread, turn, limit, primary, secondary, expected) in [
        ("thread-a", "turn-a", "codex", 100, 99, Some(now + 3600)),
        ("thread-a", "turn-a", "codex", 99, 90, None),
        ("thread-a", "turn-a", "codex", 100, 100, None),
        ("thread-a", "turn-a", "other", 100, 0, None),
        ("thread-a", "turn-old", "codex", 100, 0, None),
        ("thread-old", "turn-a", "codex", 100, 0, None),
    ] {
        let mut p = codex();
        let step = p.receive(json!({"method":"account/rateLimits/updated","params":{
            "threadId":thread,"turnId":turn,"rateLimits":{"limitId":limit,
                "primary":{"usedPercent":primary,"windowDurationMins":300,"resetsAt":now+3600},
                "secondary":{"usedPercent":secondary,"windowDurationMins":10080,"resetsAt":now+7200}}
        }})).unwrap();
        assert!(step.events.is_empty() && step.writes.is_empty());
        let step = p
            .receive(
                json!({"method":"error","params":{"threadId":"thread-a","turnId":"turn-a",
            "willRetry":false,"error":{"codexErrorInfo":"usageLimitExceeded"}}}),
            )
            .unwrap();
        assert_eq!(step.done, Some(Outcome::Failed));
        assert_eq!(p.cause, Some(FailureCause::UsageLimit));
        assert_eq!(
            p.usage_reset(),
            expected,
            "{thread} {turn} {limit} {primary} {secondary}"
        );
    }
}

#[test]
fn codex_usage_reset_does_not_take_the_account_snapshot_before_the_turn() {
    let mut p = protocol::Protocol::new(request(Runtime::Codex), "invocation".into());
    p.receive(json!({"id":0,"result":{}})).unwrap();
    p.receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
        .unwrap();
    p.receive(json!({"method":"account/rateLimits/updated","params":{
        "rateLimits":{"primary":{"usedPercent":100,"resetsAt":protocol::unix_seconds()+3600}}
    }}))
    .unwrap();
    p.receive(
        json!({"method":"turn/started","params":{"threadId":"thread-a","turn":{"id":"turn-a"}}}),
    )
    .unwrap();
    p.receive(
        json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{
            "id":"turn-a","status":"failed","error":{"codexErrorInfo":"usageLimitExceeded"}
        }}}),
    )
    .unwrap();
    assert_eq!(p.cause, Some(FailureCause::UsageLimit));
    assert_eq!(p.usage_reset(), None);
}

#[test]
fn codex_terminal_authentication_error_is_actionable_without_leaking_upstream_text() {
    let error = json!({"message":"unexpected status 401 Unauthorized: Invalid API key, https://example.invalid/?key=private", "codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}});
    for terminal in [false, true] {
        let mut p = codex();
        let event = if terminal {
            json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"turn-a","status":"failed","error":error}}})
        } else {
            json!({"method":"error","params":{"threadId":"thread-a","turnId":"turn-a","willRetry":false,"error":error}})
        };
        let failure = p
            .receive(event)
            .err()
            .expect("terminal authentication failure must retain its cause");
        assert_eq!(failure.to_string(), "agents.upstreamAuthenticationFailed");
    }
    let mut p = codex();
    assert!(p.receive(json!({"method":"error","params":{"threadId":"thread-a","turnId":"turn-a","willRetry":true,"error":error}})).unwrap().done.is_none());
    let mut p = codex();
    assert_eq!(p.receive(json!({"method":"error","params":{"threadId":"thread-a","turnId":"turn-a","willRetry":false,"error":{"message":"other failure"}}})).unwrap().done, Some(Outcome::Failed));
}

#[test]
fn a_failed_turn_reports_only_a_cause_category() {
    use ferry_protocol::agent::FailureCause;
    let private = "https://example.invalid/?key=private";
    for (info, message, cause) in [
        (json!("usageLimitExceeded"), "", FailureCause::UsageLimit),
        (
            json!("contextWindowExceeded"),
            "",
            FailureCause::ContextTooLong,
        ),
        (json!("serverOverloaded"), "", FailureCause::Overloaded),
        (
            json!({"responseStreamDisconnected":{"httpStatusCode":null}}),
            "",
            FailureCause::Network,
        ),
        (
            json!({"responseTooManyFailedAttempts":{"httpStatusCode":429}}),
            "",
            FailureCause::RateLimited,
        ),
        (
            json!({"httpConnectionFailed":{"httpStatusCode":502}}),
            "",
            FailureCause::ServerError,
        ),
        (
            json!({"httpConnectionFailed":{"httpStatusCode":400}}),
            "",
            FailureCause::BadRequest,
        ),
        (
            json!("other"),
            "stream disconnected before completion",
            FailureCause::Network,
        ),
        (json!("other"), "something new", FailureCause::Unknown),
        (Value::Null, "", FailureCause::Unknown),
    ] {
        let mut p = codex();
        let error = json!({"message":format!("{message} {private}"),"codexErrorInfo":info});
        let step = p.receive(json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"turn-a","status":"failed","error":error}}})).unwrap();
        assert_eq!(step.done, Some(Outcome::Failed));
        assert_eq!(p.cause, Some(cause), "{info}");
        assert!(
            !serde_json::to_string(&step.events)
                .unwrap()
                .contains("private")
        );
    }
}

#[test]
fn codex_tool_arguments_preserve_native_values_and_absence() {
    let mut p = codex();
    for (kind, field, input) in [
        ("commandExecution", "command", json!("git status --short")),
        (
            "fileChange",
            "changes",
            json!([{"path":"src/main.rs","kind":{"type":"update"}}]),
        ),
        ("mcpToolCall", "arguments", json!({"path":"README.md"})),
    ] {
        let mut item = json!({"id":"tool-a","type":kind});
        item[field] = input.clone();
        let step = p
            .receive(json!({"method":"item/started","params":{
            "threadId":"thread-a","turnId":"turn-a","item":item}}))
            .unwrap();
        assert!(
            matches!(&step.events[0], Event::Tool { input: Some(actual), .. } if actual == &input)
        );
    }
    let step = p
        .receive(json!({"method":"item/completed","params":{
        "threadId":"thread-a","turnId":"turn-a","item":{"id":"tool-a","type":"mcpToolCall"}}}))
        .unwrap();
    assert!(matches!(&step.events[0], Event::Tool { input: None, .. }));
}

#[test]
fn codex_mcp_tool_details_keep_the_step_identity_and_redact_output() {
    let mut req = request(Runtime::Codex);
    req.platform_tools = true;
    req.live_output_secrets.0.push("private-root".into());
    let mut p = codex_with_request(req);
    let mut item = json!({
        "id":"tool-a", "type":"mcpToolCall", "server":"docs", "tool":"read",
        "arguments":{"path":"README.md"}, "status":"inProgress"
    });
    let mut receive = |method, item: &Value| {
        p.receive(json!({"method":method,"params":{
            "threadId":"thread-a","turnId":"turn-a","item":item
        }}))
        .unwrap()
        .events
    };
    assert!(
        matches!(receive("item/started", &item).as_slice(), [Event::Tool {
        item_id, name, state, output: None, ..
    }] if item_id == "tool-a" && name == "mcp__docs__read" && state == "running")
    );

    item["status"] = json!("completed");
    item["durationMs"] = json!(45);
    item["result"] = json!({"content":[
        {"type":"text","text":"first"},
        {"type":"image","data":"ignored-binary"},
        {"type":"text","text":"private-root/README.md"}
    ]});
    assert!(
        matches!(receive("item/completed", &item).as_slice(), [Event::Tool {
        item_id, name, state, duration_ms: Some(45), output: Some(output), ..
    }] if item_id == "tool-a" && name == "mcp__docs__read" && state == "finished"
        && output.text.starts_with("first\n") && output.text.ends_with("/README.md")
        && !output.text.contains("private-root") && !output.text.contains("ignored-binary"))
    );

    item["id"] = json!("tool-b");
    item["error"] = json!({"message":"tool unavailable"});
    assert!(
        matches!(receive("item/completed", &item).as_slice(), [Event::Tool {
        item_id, state, output: Some(output), ..
    }] if item_id == "tool-b" && state == "failed" && output.text == "tool unavailable")
    );

    item["server"] = json!("ferry");
    item["tool"] = json!("ferry_request");
    assert!(matches!(
        receive("item/completed", &item).as_slice(),
        [Event::Tool { name, output: None, .. }] if name == "mcpToolCall"
    ));
}

#[test]
fn codex_dynamic_tool_reports_the_same_step_with_safe_text_and_failure() {
    let mut req = request(Runtime::Codex);
    req.live_output_secrets.0.push("private-root".into());
    let mut p = codex_with_request(req);
    let mut item = json!({
        "id":"lookup-a", "type":"dynamicToolCall", "namespace":"docs",
        "tool":"lookup", "arguments":{"query":"README"}, "status":"inProgress"
    });
    let mut receive = |method, item: &Value| {
        p.receive(json!({"method":method,"params":{
            "threadId":"thread-a","turnId":"turn-a","item":item
        }}))
        .unwrap()
        .events
    };
    assert!(matches!(
        receive("item/started", &item).as_slice(),
        [Event::Tool { item_id, name, state, input: Some(input), output: None, .. }]
            if item_id == "lookup-a" && name == "dynamic/docs/lookup"
                && state == "running" && input["query"] == "README"
    ));
    item["status"] = json!("completed");
    item["success"] = json!(false);
    item["durationMs"] = json!(27);
    item["contentItems"] = json!([
        {"type":"inputImage","imageUrl":"data:image/png;base64,omitted"},
        {"type":"inputText","text":"File unavailable at private-root/README.md"}
    ]);
    assert!(matches!(
        receive("item/completed", &item).as_slice(),
        [Event::Tool { item_id, name, state, duration_ms: Some(27), output: Some(output), .. }]
            if item_id == "lookup-a" && name == "dynamic/docs/lookup"
                && state == "failed" && output.text.ends_with("/README.md")
                && !output.text.contains("private-root") && !output.text.contains("base64")
    ));
}

#[test]
fn codex_plan_uses_the_nonempty_final_document() {
    let mut p = codex_with_request(request(Runtime::Codex));
    let mut receive = |method, text| {
        p.receive(json!({"method":method,"params":{
            "threadId":"thread-a","turnId":"turn-a",
            "item":{"id":"plan-a","type":"plan","text":text}
        }}))
        .unwrap()
        .events
    };
    assert!(receive("item/started", "Draft").is_empty());
    assert!(receive("item/completed", "  ").is_empty());
    assert!(matches!(
        receive("item/completed", "1. Review the config\n2. Run tests").as_slice(),
        [Event::Tool { item_id, name, state, output: Some(output), .. }]
            if item_id == "plan-a" && name == "plan" && state == "finished"
                && output.text == "1. Review the config\n2. Run tests"
    ));
}

#[test]
fn codex_web_search_keeps_one_step_and_reports_the_action() {
    let mut p = codex_with_request(request(Runtime::Codex));
    let mut receive = |method, query, action| {
        p.receive(json!({"method":method,"params":{
            "threadId":"thread-a","turnId":"turn-a",
            "item":{"type":"webSearch","id":"search-a","query":query,"action":action}
        }}))
        .unwrap()
        .events
    };
    let started = receive("item/started", "", Value::Null);
    assert!(
        matches!(started.as_slice(), [Event::Tool { item_id, name, state, input: None, .. }]
        if item_id == "search-a" && name == "WebSearch" && state == "running")
    );
    for (action, expected) in [
        (
            json!({"type":"search","query":"release notes"}),
            json!({"query":"release notes","action":{"type":"search"}}),
        ),
        (
            json!({"type":"openPage","url":"https://example.test/releases"}),
            json!({"url":"https://example.test/releases","action":{"type":"openPage"}}),
        ),
        (
            json!({"type":"findInPage","url":"https://example.test/releases","pattern":"package"}),
            json!({"url":"https://example.test/releases","pattern":"package","action":{"type":"findInPage"}}),
        ),
    ] {
        let completed = receive("item/completed", "", action);
        assert!(
            matches!(completed.as_slice(), [Event::Tool { item_id, name, state, input: Some(input), .. }]
            if item_id == "search-a" && name == "WebSearch" && state == "finished" && *input == expected)
        );
    }
}

#[test]
fn claude_tool_arguments_preserve_the_tool_input() {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "args".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    p.receive(json!({"type":"system","subtype":"init","session_id":"claude-a"}))
        .unwrap();
    let input = json!({"file_path":"README.md","offset":0});
    let step = p.receive(json!({"type":"assistant","session_id":"claude-a","message":{
        "id":"message-a","content":[{"type":"tool_use","id":"tool-a","name":"Read","input":input}]}})).unwrap();
    assert!(matches!(&step.events[0], Event::Tool { input: Some(actual), .. } if actual == &input));
}

/// The thinking step of an event list: (item id, text).
fn thought(events: &[Event]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Tool {
                item_id,
                name,
                state,
                output: Some(output),
                ..
            } if name == "thinking" && state == "finished" => {
                Some((item_id.clone(), output.text.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn claude_thinking_is_a_step_before_what_it_led_to_and_empty_thinking_is_not() {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "thinking".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    p.receive(json!({"type":"system","subtype":"init","session_id":"claude-a"}))
        .unwrap();
    let step = p.receive(json!({"type":"assistant","session_id":"claude-a","message":{
        "id":"message-a","content":[{"type":"thinking","thinking":"Check the tests first.","signature":"s"},
        {"type":"text","text":"Running them."}]}})).unwrap();
    assert_eq!(
        thought(&step.events),
        [(
            "message-a:thinking:1".into(),
            "Check the tests first.".into()
        )]
    );
    assert!(matches!(&step.events[1], Event::Text { text, .. } if text == "Running them."));
    // Another block of the same message is a separate step; a withheld one is nothing.
    let step = p.receive(json!({"type":"assistant","session_id":"claude-a","message":{
        "id":"message-a","content":[{"type":"thinking","thinking":"Now the build.","signature":"s"}]}})).unwrap();
    assert_eq!(
        thought(&step.events),
        [("message-a:thinking:2".into(), "Now the build.".into())]
    );
    let step = p
        .receive(
            json!({"type":"assistant","session_id":"claude-a","message":{
        "id":"message-b","content":[{"type":"thinking","thinking":"","signature":"s"}]}}),
        )
        .unwrap();
    assert!(step.events.is_empty());
}

#[test]
fn codex_reasoning_summary_is_a_thinking_step_when_it_completes() {
    let mut p = codex();
    let started = p
        .receive(
            json!({"method":"item/started","params":{"threadId":"thread-a","turnId":"turn-a",
        "item":{"id":"rs-1","type":"reasoning","summary":[],"content":[]}}}),
        )
        .unwrap();
    assert!(started.events.is_empty());
    let done = p.receive(json!({"method":"item/completed","params":{"threadId":"thread-a","turnId":"turn-a",
        "item":{"id":"rs-1","type":"reasoning","summary":["**Plan**","Read the config, then patch it."],"content":["raw"]}}})).unwrap();
    assert_eq!(
        thought(&done.events),
        [(
            "rs-1:thinking:1".into(),
            "**Plan**

Read the config, then patch it."
                .into()
        )]
    );
    // Without a summary the raw reasoning is shown; with neither, nothing.
    let done = p
        .receive(
            json!({"method":"item/completed","params":{"threadId":"thread-a","turnId":"turn-a",
        "item":{"id":"rs-2","type":"reasoning","summary":[],"content":["raw reasoning"]}}}),
        )
        .unwrap();
    assert_eq!(
        thought(&done.events),
        [("rs-2:thinking:2".into(), "raw reasoning".into())]
    );
    let done = p
        .receive(
            json!({"method":"item/completed","params":{"threadId":"thread-a","turnId":"turn-a",
        "item":{"id":"rs-3","type":"reasoning","summary":[],"content":[]}}}),
        )
        .unwrap();
    assert!(done.events.is_empty());
}

#[test]
fn acp_tool_arguments_use_raw_input_and_keep_missing_updates_empty() {
    let mut p = acp_ready(Runtime::Gemini, Permission::OnRequest);
    let input = json!({"command":"git status --short"});
    let step = p.receive(json!({"method":"session/update","params":{"sessionId":"native-acp",
        "update":{"sessionUpdate":"tool_call","toolCallId":"tool-a","title":"Shell","rawInput":input}}})).unwrap();
    assert!(matches!(&step.events[0], Event::Tool { input: Some(actual), .. } if actual == &input));
    let step = p
        .receive(
            json!({"method":"session/update","params":{"sessionId":"native-acp",
        "update":{"sessionUpdate":"tool_call_update","toolCallId":"tool-a","status":"completed"}}}),
        )
        .unwrap();
    assert!(matches!(&step.events[0], Event::Tool { input: None, .. }));
}

#[test]
fn codex_approval_is_single_item_and_cannot_be_reused() {
    for allow in [false, true] {
        let mut p = codex();
        let step = p
            .receive(
                json!({"id":"native-approval","method":"item/commandExecution/requestApproval",
            "params":{"threadId":"thread-a","turnId":"turn-a","command":"write marker"}}),
            )
            .unwrap();
        let Event::Approval { request_id, .. } = &step.events[0] else {
            panic!()
        };
        let input = Input::Decision {
            request_id: request_id.clone(),
            allow,
        };
        let step = p.input(input.clone()).unwrap();
        assert_eq!(
            step.writes[0],
            json!({"id":"native-approval","result":{"decision":if allow {"accept"} else {"decline"}}})
        );
        assert!(p.input(input).is_err());
        assert!(
            p.input(Input::Decision {
                request_id: "old-invocation:1".into(),
                allow: true
            })
            .is_err()
        );
    }
}

#[test]
fn codex_fails_closed_for_foreign_events_and_unknown_requests() {
    let mut p = codex();
    assert!(p.receive(json!({"method":"item/agentMessage/delta","params":{"threadId":"private-thread","turnId":"turn-a","itemId":"a","delta":"secret"}})).is_err());
    assert!(p.receive(json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"old-turn","status":"completed"}}})).is_err());
    assert!(p.receive(json!({"id":88,"method":"item/permissions/requestApproval","params":{"threadId":"thread-a","turnId":"turn-a"}})).is_err());
    assert!(p.receive(json!({"id":89,"method":"item/tool/requestUserInput","params":{"threadId":"thread-a","turnId":"turn-a"}})).is_err());
}

#[test]
fn native_resume_is_explicit_and_different_identity_is_rejected() {
    for runtime in [Runtime::Codex, Runtime::Claude] {
        let mut req = request(runtime);
        req.native_session_id = Some("expected".into());
        let mut p = protocol::Protocol::new(req, "a".into());
        if runtime == Runtime::Codex {
            let step = p.receive(json!({"id":0,"result":{}})).unwrap();
            assert_eq!(step.writes[1]["method"], "thread/resume");
            assert_eq!(step.writes[1]["params"]["threadId"], "expected");
            assert!(
                p.receive(json!({"id":1,"result":{"thread":{"id":"wrong"}}}))
                    .is_err()
            );
        } else {
            assert!(
                p.receive(json!({"type":"system","subtype":"init","session_id":"wrong"}))
                    .is_err()
            );
        }
    }
}

#[test]
fn codex_missing_native_session_requires_the_exact_resume_response() {
    const ID: &str = "52c73eed-f4e6-4c4c-9b09-102455d319d05";
    let message = format!("no rollout found for thread id {ID}");
    for (resuming, code, text, extra, expected) in [
        (
            true,
            -32600,
            message.clone(),
            Value::Null,
            FailureCause::NativeSessionMissing,
        ),
        (
            false,
            -32600,
            message.clone(),
            Value::Null,
            FailureCause::BadRequest,
        ),
        (
            true,
            -32602,
            message.clone(),
            Value::Null,
            FailureCause::BadRequest,
        ),
        (
            true,
            -32600,
            format!("{message} "),
            Value::Null,
            FailureCause::BadRequest,
        ),
        (
            true,
            -32600,
            "no rollout found for thread id someone-else".into(),
            Value::Null,
            FailureCause::BadRequest,
        ),
        (
            true,
            -32600,
            message.clone(),
            json!({"action":"relogin"}),
            FailureCause::SignInRequired,
        ),
    ] {
        let mut req = request(Runtime::Codex);
        req.native_session_id = resuming.then(|| ID.into());
        let mut p = protocol::Protocol::new(req, "resume".into());
        p.receive(json!({"id":0,"result":{}})).unwrap();
        let step = p
            .receive(json!({"id":1,"error":{"code":code,"message":text,"data":extra}}))
            .unwrap();
        assert_eq!(step.done, Some(Outcome::Failed));
        assert_eq!(p.cause, Some(expected));
        assert!(step.writes.is_empty());
        assert!(step.events.is_empty());
    }
    let mut req = request(Runtime::Codex);
    req.native_session_id = Some(ID.into());
    let mut p = protocol::Protocol::new(req, "after-input".into());
    p.receive(json!({"id":0,"result":{}})).unwrap();
    let bound = p
        .receive(json!({"id":1,"result":{"thread":{"id":ID}}}))
        .unwrap();
    assert_eq!(bound.writes[0]["method"], "turn/start");
    p.receive(json!({"id":2,"error":{"code":-32600,"message":message}}))
        .unwrap();
    assert_eq!(p.cause, Some(FailureCause::BadRequest));
}

#[test]
fn claude_missing_native_session_is_rejected_before_binding_or_prompt() {
    const ID: &str = "f101e781-7f58-44ee-b7f6-63a1a4373c63";
    let mut req = request(Runtime::Claude);
    req.native_session_id = Some(ID.into());
    let frame = json!({
        "type":"result", "subtype":"error_during_execution", "is_error":true,
        "session_id":ID, "errors":[format!("No conversation found with session ID: {ID}")]
    });
    let mut p = protocol::Protocol::new(req.clone(), "resume".into());
    let step = p.receive(frame.clone()).unwrap();
    assert_eq!(step.done, Some(Outcome::Failed));
    assert_eq!(p.cause, Some(FailureCause::NativeSessionMissing));
    assert!(step.events.is_empty());
    assert!(step.writes.is_empty());

    for (field, invalid) in [
        (
            "errors",
            json!(["No conversation found with session ID: another"]),
        ),
        ("errors", json!([frame["errors"][0], "other failure"])),
        ("subtype", json!("other_failure")),
    ] {
        let mut p = protocol::Protocol::new(req.clone(), "ambiguous".into());
        let mut value = frame.clone();
        value[field] = invalid;
        assert_eq!(
            p.receive(value).err().unwrap().to_string(),
            "Claude completed without valid session or with unresolved approval"
        );
        assert_ne!(p.cause, Some(FailureCause::NativeSessionMissing), "{field}");
    }

    let mut p = protocol::Protocol::new(req.clone(), "subagent-result".into());
    let mut subagent = frame.clone();
    subagent["parent_tool_use_id"] = json!("subagent");
    assert!(p.receive(subagent).unwrap().done.is_none());
    assert_ne!(p.cause, Some(FailureCause::NativeSessionMissing));

    let mut p = protocol::Protocol::new(req.clone(), "different-session".into());
    let mut other = frame.clone();
    other["session_id"] = json!("another");
    assert!(p.receive(other).is_err());
    assert_ne!(p.cause, Some(FailureCause::NativeSessionMissing));

    let mut p = protocol::Protocol::new(req, "after-handshake".into());
    let prompt = p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    assert_eq!(prompt.writes[0]["type"], "user");
    p.receive(frame).unwrap();
    assert_ne!(p.cause, Some(FailureCause::NativeSessionMissing));
}

#[test]
fn codex_delta_final_replacement_and_usage_are_not_duplicated() {
    let mut p = codex();
    let delta=p.receive(json!({"method":"item/agentMessage/delta","params":{"threadId":"thread-a","turnId":"turn-a","itemId":"message-a","delta":"hello"}})).unwrap();
    assert!(matches!(&delta.events[0],Event::Text{text,replace:false,..} if text=="hello"));
    let final_value = json!({"method":"item/completed","params":{"threadId":"thread-a","turnId":"turn-a","item":{"id":"message-a","type":"agentMessage","text":"hello"}}});
    assert!(p.receive(final_value).unwrap().events.is_empty());
    p.receive(json!({"method":"thread/tokenUsage/updated","params":{"threadId":"thread-a","tokenUsage":{"last":{"inputTokens":12,"outputTokens":4},"total":{"inputTokens":999}}}})).unwrap();
    assert_eq!(p.usage().unwrap().input_tokens, 12);
    let done=p.receive(json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"turn-a","status":"completed"}}})).unwrap();
    assert_eq!(done.done, Some(Outcome::Completed));
}

#[test]
fn resumed_thread_usage_does_not_replace_current_turn_usage() {
    let mut req = request(Runtime::Codex);
    req.native_session_id = Some("thread-a".into());
    let mut p = protocol::Protocol::new(req, "a".into());
    p.receive(json!({"id":0,"result":{}})).unwrap();
    p.receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
        .unwrap();
    let step = p.receive(json!({"method":"thread/tokenUsage/updated","params":{
        "threadId":"thread-a","turnId":"previous-turn","tokenUsage":{"last":{"inputTokens":999,"outputTokens":999}}}})).unwrap();
    assert!(step.events.is_empty());
    assert!(p.usage().is_none());
}

#[test]
fn claude_tool_decisions_preserve_input_and_never_grant_a_session() {
    for allow in [true, false] {
        let mut p = protocol::Protocol::new(request(Runtime::Claude), "a".into());
        p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
        p.receive(json!({"type":"system","subtype":"init","session_id":"claude-a"}))
            .unwrap();
        let params = json!({"file_path":"marker.txt","content":"approved"});
        let step=p.receive(json!({"type":"control_request","request_id":"tool-a","request":{"subtype":"can_use_tool","tool_name":"Write","input":params}})).unwrap();
        let Event::Approval { request_id, .. } = &step.events[0] else {
            panic!()
        };
        let response = p
            .input(Input::Decision {
                request_id: request_id.clone(),
                allow,
            })
            .unwrap();
        assert_eq!(response.writes[0]["response"]["request_id"], "tool-a");
        assert_eq!(
            response.writes[0]["response"]["response"]["behavior"],
            if allow { "allow" } else { "deny" }
        );
        if allow {
            assert_eq!(
                response.writes[0]["response"]["response"]["updatedInput"],
                params
            );
        }
    }
}

#[test]
fn claude_questions_answer_once_and_ignore_withdrawn_or_foreign_requests() {
    let mut req = request(Runtime::Claude);
    req.native_questions = true;
    let mut p = protocol::Protocol::new(req, "current".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    p.receive(json!({"type":"system","session_id":"session"}))
        .unwrap();
    let original = json!({"questions":[
        {"header":"Target","question":"Where?","options":[{"label":"Here","description":"Local"}]},
        {"header":"Parts","question":"Which?","multiSelect":true,"options":[{"label":"One"},{"label":"Two"}]},
        {"header":"Skip","question":"Optional?","options":[]}
    ],"metadata":{"preserve":true}});
    let ask = |id: &str| {
        json!({"type":"control_request","request_id":id,"request":{
            "subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tool-1","input":original
        }})
    };
    let first = p.receive(ask("native-1")).unwrap();
    let Event::Approval {
        request_id, tool, ..
    } = &first.events[0]
    else {
        panic!()
    };
    assert_eq!(tool, "ferry_ask_user");
    let id = request_id.clone();
    assert!(
        p.input(Input::Decision {
            request_id: id.clone(),
            allow: true
        })
        .is_err()
    );
    let answer = |request_id: &str| Input::QuestionAnswer {
        request_id: request_id.into(),
        answers: serde_json::from_value(json!([
            {"text":"Elsewhere"},{"options":[0,1],"text":" Three "},{}
        ]))
        .unwrap(),
    };
    assert!(p.input(answer("previous:1")).unwrap().writes.is_empty());
    let step = p.input(answer(&id)).unwrap();
    let mut updated = original.clone();
    updated["answers"] = json!({"Where?":"Elsewhere","Which?":["One","Two","Three"]});
    assert_eq!(
        step.writes,
        vec![json!({"type":"control_response","response":{
            "subtype":"success","request_id":"native-1","response":{
                "behavior":"allow","updatedInput":updated,"toolUseID":"tool-1"
            }
        }})]
    );
    assert!(p.input(answer(&id)).unwrap().writes.is_empty());
    let second = p.receive(ask("native-2")).unwrap();
    let Event::Approval { request_id, .. } = &second.events[0] else {
        panic!()
    };
    let withdrawn = p
        .receive(json!({"type":"control_cancel_request","request_id":"native-2"}))
        .unwrap();
    assert!(withdrawn.writes.is_empty());
    assert!(
        matches!(&withdrawn.events[0], Event::Tool { item_id, name, state, .. }
        if item_id == request_id && name == "approval" && state == "expired")
    );
    assert!(p.input(answer(request_id)).unwrap().writes.is_empty());
}

#[test]
fn claude_native_question_fails_when_the_turn_has_no_human_input() {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "unattended".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    p.receive(json!({"type":"system","session_id":"session"}))
        .unwrap();
    let result = p.receive(json!({"type":"control_request","request_id":"native","request":{
        "subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tool","input":{"questions":[]}
    }}));
    assert!(matches!(result, Err(error) if error.to_string().contains("human owner")));
}

#[test]
fn read_only_does_not_accept_runtime_tool_approvals() {
    let mut p = codex();
    // Use an otherwise valid initialized session with a read-only policy.
    let mut req = request(Runtime::Codex);
    req.permission = Permission::ReadOnly;
    let mut readonly = protocol::Protocol::new(req, "b".into());
    let step = readonly.receive(json!({"id":0,"result":{}})).unwrap();
    assert_eq!(step.writes[1]["params"]["sandbox"], "read-only");
    assert_eq!(step.writes[1]["params"]["approvalPolicy"], "never");
    readonly
        .receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
        .unwrap();
    readonly.receive(json!({"method":"turn/started","params":{"threadId":"thread-a","turn":{"id":"turn-a"}}})).unwrap();
    assert!(readonly.receive(json!({"id":3,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread-a","turnId":"turn-a"}})).is_err());
    // P0 never exposes arbitrary permissions or full-access execution.
    assert!(p.receive(json!({"id":9,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread-a","turnId":"turn-a","availableDecisions":["acceptForSession"]}})).is_err());
}

#[tokio::test]
async fn bounded_json_reader_rejects_oversize_and_truncated_output() {
    for bytes in [
        vec![b'x'; ferry_protocol::agent::MAX_NATIVE_LINE_BYTES + 2],
        b"{\"incomplete\":true}".to_vec(),
    ] {
        let mut reader = BufReader::new(bytes.as_slice());
        let mut buffer = Vec::new();
        assert!(
            read(
                &mut reader,
                &mut buffer,
                Some(ferry_protocol::agent::MAX_NATIVE_LINE_BYTES as u64)
            )
            .await
            .is_err()
        );
        assert!(buffer.len() <= ferry_protocol::agent::MAX_NATIVE_LINE_BYTES + 1);
    }
}

#[tokio::test]
async fn native_multi_megabyte_events_are_not_truncated() {
    for size in [
        1024 * 1024,
        2 * 1024 * 1024,
        ferry_protocol::agent::MAX_NATIVE_LINE_BYTES + 1,
    ] {
        let text = "x".repeat(size);
        let mut wire = serde_json::to_vec(&json!({"text":text})).unwrap();
        wire.push(b'\n');
        let mut reader = BufReader::new(wire.as_slice());
        let mut buffer = Vec::new();
        let result = read(&mut reader, &mut buffer, None).await.unwrap().unwrap();
        assert_eq!(result["text"].as_str().unwrap(), text);
    }
    // A tool's bounded JSON result is itself text inside MCP content. Native
    // runtimes may echo that content in an event, adding another escaping layer.
    let result = json!({"data":"\\".repeat(3 * 1024 * 1024)}).to_string();
    assert!(result.len() < 8 * 1024 * 1024);
    let event = json!({"method":"item/completed","params":{"item":{"type":"mcpToolCall",
        "result":{"content":[{"type":"text","text":result}]}}}});
    let mut wire = serde_json::to_vec(&event).unwrap();
    wire.push(b'\n');
    assert!(wire.len() > 8 * 1024 * 1024);
    let mut reader = BufReader::new(wire.as_slice());
    let mut buffer = Vec::new();
    assert_eq!(
        read(&mut reader, &mut buffer, None).await.unwrap().unwrap(),
        event
    );
}

#[tokio::test]
async fn partial_json_is_preserved_across_input_selection() {
    let (mut writer, reader) = tokio::io::duplex(100);
    let mut reader = BufReader::new(reader);
    let mut buffer = Vec::new();
    writer.write_all(b"{\"id\":").await.unwrap();
    assert!(
        tokio::time::timeout(
            Duration::from_millis(20),
            read(&mut reader, &mut buffer, None)
        )
        .await
        .is_err()
    );
    writer.write_all(b"1}\n").await.unwrap();
    assert_eq!(
        read(&mut reader, &mut buffer, None).await.unwrap(),
        Some(json!({"id":1}))
    );
}

fn fixture(mode: &str) -> Command {
    let mut c = Command::new("node");
    c.arg(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent-runtime.mjs"),
    )
    .arg(mode);
    c
}

#[tokio::test]
async fn codex_usage_reset_reaches_finished_without_native_error_text() {
    let directory = tempfile::tempdir().unwrap();
    let mut req = request(Runtime::Codex);
    req.cwd = directory.path().to_str().unwrap().into();
    let (events, mut received) = mpsc::channel(8);
    let (_input, inputs) = mpsc::channel(2);
    let (_stop, cancel) = watch::channel(false);
    let start = protocol::unix_seconds();
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        run_command(req, fixture("usage-limit"), events, inputs, cancel),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(outcome, Outcome::Failed);
    let mut last = None;
    while let Some(event) = received.recv().await {
        assert!(
            !serde_json::to_string(&event)
                .unwrap()
                .contains("fixture-private")
        );
        last = Some(event);
    }
    assert!(matches!(last, Some(Event::Finished {
        outcome: Outcome::Failed,
        cause: Some(FailureCause::UsageLimit),
        resets_at: Some(at),
        ..
    }) if (start + 3600..=protocol::unix_seconds() + 3600).contains(&at)));
}

#[tokio::test]
async fn cli_first_handshake_has_its_own_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let mut req = request(Runtime::Codex);
    req.cwd = directory.path().to_str().unwrap().into();
    let (events, mut received) = mpsc::channel(8);
    let (_input, inputs) = mpsc::channel(2);
    let (_stop, cancel) = watch::channel(false);
    let result = tokio::time::timeout(
        Duration::from_secs(25),
        run_command(req, fixture("silent-handshake"), events, inputs, cancel),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result, Outcome::Failed);
    assert!(matches!(
        received.recv().await,
        Some(Event::Finished {
            cause: Some(FailureCause::HandshakeTimeout),
            ..
        })
    ));
}

#[tokio::test]
async fn codex_startup_retries_then_stops_on_a_missing_prompt_receipt() {
    let (events, mut received) = mpsc::channel(8);
    let (_input, inputs) = mpsc::channel(2);
    let (_stop, cancel) = watch::channel(false);
    let result = tokio::time::timeout(
        Duration::from_secs(8),
        run_command(
            request(Runtime::Codex),
            fixture("retry-then-drop-receipt"),
            events,
            inputs,
            cancel,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result, Outcome::Failed);
    assert!(matches!(received.recv().await, Some(Event::Session { .. })));
    assert!(matches!(
        received.recv().await,
        Some(Event::Finished {
            cause: Some(FailureCause::PromptUnconfirmed),
            ..
        })
    ));
}

#[tokio::test]
async fn cli_handshake_deadline_does_not_run_during_a_turn() {
    for mode in ["complete", "hang"] {
        let (events, mut received) = mpsc::channel(1);
        let (input, inputs) = mpsc::channel(2);
        let (stop, cancel) = watch::channel(false);
        let mut task = tokio::spawn(run_command(
            request(Runtime::Codex),
            fixture(mode),
            events,
            inputs,
            cancel,
        ));
        assert!(
            tokio::time::timeout(HANDSHAKE_TIMEOUT + Duration::from_secs(1), &mut task)
                .await
                .is_err()
        );
        assert!(matches!(received.recv().await, Some(Event::Session { .. })));
        if mode == "complete" {
            let Some(Event::Approval { request_id, .. }) =
                tokio::time::timeout(Duration::from_secs(3), received.recv())
                    .await
                    .unwrap()
            else {
                panic!("expected approval after the reader resumed");
            };
            input
                .send(Input::Decision {
                    request_id,
                    allow: true,
                })
                .await
                .unwrap();
            while !matches!(
                tokio::time::timeout(Duration::from_secs(3), received.recv())
                    .await
                    .unwrap(),
                Some(Event::Finished {
                    outcome: Outcome::Completed,
                    ..
                })
            ) {
                assert!(
                    !task.is_finished() || !received.is_empty(),
                    "CLI did not complete"
                );
            }
        } else {
            stop.send_replace(true);
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(8), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            if mode == "complete" {
                Outcome::Completed
            } else {
                Outcome::Cancelled
            }
        );
    }
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn ordinary_agent_runs_with_damaged_journal_only_with_independent_empty_history_proof() {
    let state = tempfile::tempdir().unwrap();
    let _scope = worktree::TestRelease::new(state.path());
    let directory = tempfile::tempdir().unwrap();
    let _installation = worktree::installation(state.path()).unwrap();
    let journal = state.path().join("worktree-journal.json");
    std::fs::write(&journal, "broken").unwrap();
    let mut req = request(Runtime::Codex);
    req.cwd = directory.path().to_str().unwrap().into();
    assert!(
        worktree::Turn::reserve(state.path(), &req)
            .unwrap()
            .is_none()
    );
    let _held = directory_lock(directory.path()).unwrap();
    let (events, mut received) = mpsc::channel(8);
    let (input, inputs) = mpsc::channel(2);
    let (_stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run_command(
        req.clone(),
        fixture("complete"),
        events,
        inputs,
        cancel,
    ));
    let mut reply = String::new();
    while let Some(event) = received.recv().await {
        match event {
            Event::Approval { request_id, .. } => input
                .send(Input::Decision {
                    request_id,
                    allow: true,
                })
                .await
                .unwrap(),
            Event::Text { text, .. } => reply.push_str(&text),
            _ => {}
        }
    }
    assert_eq!(task.await.unwrap().unwrap(), Outcome::Completed);
    assert_eq!(reply, "fixture reply");
    assert_eq!(std::fs::read(&journal).unwrap(), b"broken");
    let unknown = tempfile::tempdir().unwrap();
    std::fs::write(unknown.path().join("worktree-journal.json"), "broken").unwrap();
    // A journal alone can be a failed initial publication, not protected history.
    assert!(
        worktree::Turn::reserve(unknown.path(), &req)
            .unwrap()
            .is_none()
    );
    std::fs::create_dir(state.path().join("worktrees")).unwrap();
    assert!(
        worktree::Turn::reserve(state.path(), &req)
            .unwrap()
            .is_none()
    );
    std::fs::write(state.path().join("worktree-history"), "protected").unwrap();
    assert!(worktree::Turn::reserve(state.path(), &req).is_err());
}

#[tokio::test]
async fn process_requires_completion_and_cancellation_works_under_output_backpressure() {
    for mode in ["eof", "malformed", "hang", "flood"] {
        let req = request(Runtime::Codex);
        let (events, mut received) = mpsc::channel(1);
        let (_input, inputs) = mpsc::channel(2);
        let (stop, cancel) = watch::channel(false);
        let task = tokio::spawn(run_command(req, fixture(mode), events, inputs, cancel));
        if mode == "hang" || mode == "flood" {
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(10), received.recv())
                    .await
                    .unwrap(),
                Some(Event::Session { .. })
            ));
            stop.send(true).unwrap();
        } else {
            // Drain while running to avoid hiding a protocol error behind a full queue.
            while received.recv().await.is_some() {}
        }
        let result = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
        if mode == "hang" || mode == "flood" {
            assert_eq!(result.unwrap(), Outcome::Cancelled);
        } else {
            assert!(result.is_err(), "{mode} must not count as successful");
        }
    }
}

#[tokio::test]
async fn timeout_and_consumer_disconnect_stop_the_runtime() {
    for disconnect in [false, true] {
        let mut req = request(Runtime::Codex);
        req.timeout_seconds = 2;
        req.resource_policy = Some(ResourcePolicy {
            task_timeout_seconds: Some(2),
            ..Default::default()
        });
        let (events, mut received) = mpsc::channel(8);
        let (_input, inputs) = mpsc::channel(2);
        let (_stop, cancel) = watch::channel(false);
        let task = tokio::spawn(run_command(req, fixture("hang"), events, inputs, cancel));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), received.recv())
                .await
                .unwrap(),
            Some(Event::Session { .. })
        ));
        if disconnect {
            drop(received);
        }
        let outcome = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            outcome,
            if disconnect {
                Outcome::Cancelled
            } else {
                Outcome::TimedOut
            }
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn cancellation_reaps_native_runtime_descendants() {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    let (events, mut received) = mpsc::channel(8);
    let (_input, inputs) = mpsc::channel(2);
    let (stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run_command(
        request(Runtime::Codex),
        fixture("descendant"),
        events,
        inputs,
        cancel,
    ));
    let pid = loop {
        if let Some(Event::Text { text, .. }) =
            tokio::time::timeout(Duration::from_secs(10), received.recv())
                .await
                .unwrap()
        {
            break text.parse::<u32>().unwrap();
        }
    };
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    assert!(!handle.is_null());
    assert_eq!(
        unsafe { WaitForSingleObject(handle, 0) },
        258,
        "child must be running before cancellation"
    );
    stop.send(true).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ended = unsafe { WaitForSingleObject(handle, 5000) };
    unsafe {
        CloseHandle(handle);
    }
    assert_eq!(outcome, Outcome::Cancelled);
    assert_eq!(
        ended, 0,
        "cancellation cannot finish with a descendant alive"
    );
}

#[tokio::test]
async fn fixture_process_checks_full_handshake_tool_decision_and_end_event() {
    let (events, mut received) = mpsc::channel(8);
    let (input, inputs) = mpsc::channel(2);
    let (_stop, cancel) = watch::channel(false);
    let mut req = request(Runtime::Codex);
    req.platform_tools = true;
    let task = tokio::spawn(run_command(
        req,
        fixture("complete"),
        events,
        inputs,
        cancel,
    ));
    let mut text = String::new();
    let mut approvals = 0;
    let mut finished = false;
    while let Some(event) = received.recv().await {
        match event {
            Event::Approval { request_id, .. } => {
                approvals += 1;
                input
                    .send(Input::Decision {
                        request_id,
                        allow: true,
                    })
                    .await
                    .unwrap();
            }
            Event::Text { text: value, .. } => text.push_str(&value),
            Event::Finished { outcome, .. } => {
                assert_eq!(outcome, Outcome::Completed);
                finished = true;
            }
            _ => {}
        }
    }
    assert_eq!(task.await.unwrap().unwrap(), Outcome::Completed);
    assert_eq!(approvals, 1);
    assert_eq!(text, "fixture reply");
    assert!(finished);
}

// Explicitly opt-in: uses native user login and may incur model usage. It never
// changes the native CLI configuration, and all prompts use an isolated directory.
#[tokio::test]
#[ignore = "requires installed, authenticated native CLI; real model usage"]
async fn live_native_roundtrip_and_resume() {
    let runtime = match std::env::var("AGENT_TEST_RUNTIME").as_deref() {
        Ok("claude") => Runtime::Claude,
        _ => Runtime::Codex,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut req = request(runtime);
    req.cwd = dir.path().to_string_lossy().into_owned();
    req.permission = Permission::ReadOnly;
    req.timeout_seconds = 120;
    req.prompt="Remember this exact marker: violet-pine-7329. Reply with the marker only. Do not use tools.".into();
    let mut native = None;
    for turn in 0..2 {
        if turn == 1 {
            req.prompt="What exact marker did I ask you to remember? Reply with the marker only. Do not use tools.".into();
            req.native_session_id = native.clone();
        }
        let (events, mut received) = mpsc::channel(16);
        let (_input, inputs) = mpsc::channel(2);
        let (_stop, cancel) = watch::channel(false);
        let task = tokio::spawn(run(req.clone(), events, inputs, cancel));
        let mut text = String::new();
        while let Some(event) = received.recv().await {
            match event {
                Event::Session {
                    native_session_id, ..
                } => native = Some(native_session_id),
                Event::Text {
                    text: value,
                    replace,
                    ..
                } => {
                    if replace {
                        text = value;
                    } else {
                        text.push_str(&value);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(task.await.unwrap().unwrap(), Outcome::Completed);
        assert!(
            text.contains("violet-pine-7329"),
            "actual model answer: {text}"
        );
        assert!(native.is_some());
    }
}

#[tokio::test]
#[ignore = "requires installed, authenticated native CLI; writes only an isolated test file"]
async fn live_native_tool_allow_and_deny() {
    let runtime = match std::env::var("AGENT_TEST_RUNTIME").as_deref() {
        Ok("claude") => Runtime::Claude,
        _ => Runtime::Codex,
    };
    for allow in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("approval-marker.txt");
        let mut req = request(runtime);
        req.cwd = dir.path().to_string_lossy().into_owned();
        req.timeout_seconds = 120;
        req.prompt = if runtime == Runtime::Claude {
            "Use the Write tool to create approval-marker.txt containing exactly APPROVED. Do not use Bash or any other writing tool. If permission is denied, stop and report it; do not retry or work around the denial.".into()
        } else {
            "Use the shell tool to run exactly this command in the current directory: powershell.exe -NoProfile -NonInteractive -Command \"[System.IO.File]::WriteAllText('approval-marker.txt','APPROVED')\". Do not use apply_patch or any other writing tool. If permission is denied, stop and report it; do not retry or work around the denial.".into()
        };
        let (events, mut received) = mpsc::channel(16);
        let (input, inputs) = mpsc::channel(2);
        let (_stop, cancel) = watch::channel(false);
        let task = tokio::spawn(run(req, events, inputs, cancel));
        let mut approvals = 0;
        while let Some(event) = received.recv().await {
            if let Event::Approval { request_id, .. } = event {
                approvals += 1;
                input
                    .send(Input::Decision { request_id, allow })
                    .await
                    .unwrap();
            }
        }
        let outcome = task.await.unwrap().unwrap();
        assert_eq!(outcome, Outcome::Completed);
        assert!(
            approvals > 0,
            "native tool must reach the Human decision bridge"
        );
        if allow {
            assert_eq!(std::fs::read_to_string(marker).unwrap(), "APPROVED");
        } else {
            assert!(!marker.exists(), "a denied tool must not write the file");
        }
    }
}

#[tokio::test]
#[ignore = "requires installed, authenticated native CLI; real model usage"]
async fn live_native_cancel_pending_tool() {
    let runtime = match std::env::var("AGENT_TEST_RUNTIME").as_deref() {
        Ok("claude") => Runtime::Claude,
        _ => Runtime::Codex,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut req = request(runtime);
    req.cwd = dir.path().to_string_lossy().into_owned();
    req.timeout_seconds = 120;
    req.prompt = if runtime == Runtime::Claude {
        "Use the Write tool to create cancelled-marker.txt containing CANCELLED. Do not use Bash or other tools.".into()
    } else {
        "Use the shell tool to run exactly: powershell.exe -NoProfile -NonInteractive -Command \"[System.IO.File]::WriteAllText('cancelled-marker.txt','CANCELLED')\". Do not use apply_patch or other writing tools.".into()
    };
    let (events, mut received) = mpsc::channel(16);
    let (_input, inputs) = mpsc::channel(2);
    let (stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run(req, events, inputs, cancel));
    let mut asked = false;
    while let Some(event) = received.recv().await {
        if matches!(event, Event::Approval { .. }) {
            asked = true;
            stop.send(true).unwrap();
            break;
        }
    }
    let outcome = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(asked, "must cancel an actual native permission request");
    assert_eq!(outcome, Outcome::Cancelled);
    assert!(!dir.path().join("cancelled-marker.txt").exists());
}

// Opt-in acceptance for the live execution tree: real steps carry output and
// duration, Claude sub-agent steps point at their parent, and a steer sent
// mid-turn reaches the running turn. Writes only inside a temporary directory.
#[tokio::test]
#[ignore = "requires installed, authenticated native CLI; real model usage"]
async fn live_native_steps_subagent_and_steer() {
    let runtime = match std::env::var("AGENT_TEST_RUNTIME").as_deref() {
        Ok("claude") => Runtime::Claude,
        _ => Runtime::Codex,
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "orchid-5521").unwrap();
    let mut req = request(runtime);
    req.cwd = dir.path().to_string_lossy().into_owned();
    req.timeout_seconds = 240;
    req.prompt = if runtime == Runtime::Claude {
        "First use the Task tool to start one general-purpose sub-agent that reads notes.txt and reports its content. Then use Bash to run exactly: sleep 15 && echo slept. Then write one short final answer that includes the content of notes.txt.".into()
    } else {
        "Run exactly this shell command in the current directory: powershell.exe -NoProfile -NonInteractive -Command \"Start-Sleep -Seconds 15; Get-Content notes.txt\". Then write one short final answer that includes its output.".into()
    };
    let (events, mut received) = mpsc::channel(64);
    let (input, inputs) = mpsc::channel(4);
    let (_stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run(req, events, inputs, cancel));
    let (mut text, mut steered, mut finished_steps, mut nested) = (String::new(), false, 0, 0);
    let mut log = Vec::new();
    while let Some(event) = received.recv().await {
        log.push(serde_json::to_string(&event).unwrap());
        match event {
            Event::Approval { request_id, .. } => input
                .send(Input::Decision {
                    request_id,
                    allow: true,
                })
                .await
                .unwrap(),
            Event::Tool {
                name,
                state,
                parent_item_id,
                output,
                duration_ms,
                ..
            } => {
                if parent_item_id.is_some() {
                    nested += 1;
                }
                let command =
                    name.contains("Bash") || name.contains("command") || name.contains("shell");
                if command && state == "running" && !steered && parent_item_id.is_none() {
                    steered = true;
                    input
                        .send(Input::Steer {
                            text: "Also end your final answer with the word KIWI-4417.".into(),
                        })
                        .await
                        .unwrap();
                }
                if state != "running" && output.is_some() && duration_ms.is_some() {
                    finished_steps += 1;
                }
            }
            Event::Text {
                text: value,
                replace,
                parent_item_id: None,
                ..
            } => {
                if replace {
                    text = value;
                } else {
                    text.push_str(&value);
                }
            }
            _ => {}
        }
    }
    if let Ok(path) = std::env::var("AGENT_TEST_EVENT_LOG") {
        std::fs::write(path, log.join("\n")).unwrap();
    }
    assert_eq!(task.await.unwrap().unwrap(), Outcome::Completed);
    assert!(steered, "a command step must be seen running");
    assert!(
        finished_steps > 0,
        "finished steps carry output and duration"
    );
    if runtime == Runtime::Claude {
        assert!(nested > 0, "sub-agent steps must name their parent item");
    }
    assert!(text.contains("orchid-5521"), "actual answer: {text}");
    assert!(
        text.contains("KIWI-4417"),
        "steer must reach the turn: {text}"
    );
}

// Opt-in acceptance against a local mock upstream (data/maintenance/cli-e2e):
// FERRY_E2E_UPSTREAM=http://127.0.0.1:18431 FERRY_E2E_RUNTIMES=claude,codex,...
// Proves each real CLI reaches the configured address, key and model through
// its generated isolated configuration, and never reads the user's own login.
#[tokio::test]
#[ignore = "requires installed native CLIs and a local mock upstream"]
async fn live_custom_provider_roundtrip() {
    let upstream = std::env::var("FERRY_E2E_UPSTREAM").expect("FERRY_E2E_UPSTREAM");
    let runtimes = std::env::var("FERRY_E2E_RUNTIMES").expect("FERRY_E2E_RUNTIMES");
    let mut failures = Vec::new();
    for name in runtimes.split(',').filter(|v| !v.is_empty()) {
        let runtime = Runtime::parse(name).expect("known runtime");
        let format = runtime.provider_formats()[0];
        let base = match format {
            "gemini" => upstream.clone(),
            _ => format!("{upstream}/v1"),
        };
        let dir = tempfile::tempdir().unwrap();
        let mut req = request(runtime);
        req.cwd = dir.path().to_string_lossy().into_owned();
        req.permission = if runtime == Runtime::Pi {
            Permission::ReadOnly
        } else {
            Permission::OnRequest
        };
        req.timeout_seconds = 180;
        req.model = Some(format!("e2e-{name}"));
        req.prompt = "Reply with the word ready. Do not use tools.".into();
        req.provider = Some(ferry_protocol::agent::Provider {
            key: "4242".into(),
            format: format.into(),
            base_url: base,
            api_key: format!("e2e-key-{name}"),
            models: vec![format!("e2e-{name}")],
            options: serde_json::json!({"format": format}),
        });
        let (events, mut received) = mpsc::channel(64);
        let (_input, inputs) = mpsc::channel(2);
        let (_stop, cancel) = watch::channel(false);
        let task = tokio::spawn(run(req, events, inputs, cancel));
        let mut text = String::new();
        while let Some(event) = received.recv().await {
            if let Event::Text {
                text: value,
                replace,
                ..
            } = event
            {
                if replace {
                    text = value;
                } else {
                    text.push_str(&value);
                }
            }
        }
        let outcome = task.await.unwrap();
        let ok = matches!(outcome, Ok(Outcome::Completed)) && text.contains("FERRY-E2E-OK");
        println!("E2E {name}: outcome={outcome:?} text={text:?}");
        if !ok {
            failures.push(name.to_owned());
        }
    }
    assert!(failures.is_empty(), "failed: {failures:?}");
}

#[tokio::test]
#[ignore = "requires installed Codex and a local upstream returning HTTP 401"]
async fn live_custom_provider_authentication_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut req = request(Runtime::Codex);
    req.cwd = dir.path().to_string_lossy().into_owned();
    req.permission = Permission::ReadOnly;
    req.model = Some("e2e-codex".into());
    req.provider = Some(Provider {
        key: "4242".into(),
        format: "openai_responses".into(),
        base_url: format!("{}/v1", std::env::var("FERRY_E2E_UPSTREAM").unwrap()),
        api_key: "e2e-invalid-key".into(),
        models: vec!["e2e-codex".into()],
        options: json!({}),
    });
    let (events, mut received) = mpsc::channel(64);
    let (_input, inputs) = mpsc::channel(2);
    let (_stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run(req, events, inputs, cancel));
    while let Some(event) = received.recv().await {
        assert!(
            !matches!(event, Event::Finished { .. }),
            "Finished would hide the subsequent Session::Failed cause"
        );
    }
    assert_eq!(
        task.await.unwrap().unwrap_err().to_string(),
        "agents.upstreamAuthenticationFailed"
    );
}

#[test]
fn acp_selects_config_option_modes_and_ignores_vendor_extensions() {
    // OpenCode 1.19 exposes modes as a configOptions select, not `modes`.
    let mut p = protocol::Protocol::new(request(Runtime::Opencode), "acp-test".into());
    p.receive(json!({"id":0,"result":{"protocolVersion":1}}))
        .unwrap();
    let step = p
        .receive(json!({"id":1,"result":{"sessionId":"s","configOptions":[{"id":"mode","options":[{"value":"build"},{"value":"plan"}]}]}}))
        .unwrap();
    assert_eq!(step.writes[0]["method"], "session/set_config_option");
    assert_eq!(step.writes[0]["params"]["value"], "build");
    // Grok sends `_x.ai/*` extensions before admission; requests get method-not-found.
    let mut g = protocol::Protocol::new(request(Runtime::Grok), "acp-test".into());
    g.receive(json!({"id":0,"result":{"protocolVersion":1}}))
        .unwrap();
    assert!(
        g.receive(json!({"jsonrpc":"2.0","method":"_x.ai/session/setup","params":{}}))
            .unwrap()
            .writes
            .is_empty()
    );
    let reply = g
        .receive(json!({"jsonrpc":"2.0","id":9,"method":"_x.ai/ask","params":{}}))
        .unwrap();
    assert_eq!(reply.writes[0]["error"]["code"], -32601);
    // Grok has no modes: on-request goes straight to the prompt; read-only is refused.
    let step = g
        .receive(json!({"id":1,"result":{"sessionId":"g"}}))
        .unwrap();
    assert_eq!(step.writes[0]["method"], "session/prompt");
    let mut read_only = request(Runtime::Grok);
    read_only.permission = Permission::ReadOnly;
    let mut g = protocol::Protocol::new(read_only, "acp-test".into());
    g.receive(json!({"id":0,"result":{"protocolVersion":1}}))
        .unwrap();
    assert!(
        g.receive(json!({"id":1,"result":{"sessionId":"g"}}))
            .is_err()
    );
}

#[test]
fn working_directory_writes_are_confined_and_refused_where_they_cannot_be() {
    let files = |runtime| {
        let mut r = request(runtime);
        r.permission = Permission::ReadOnly;
        r.platform_tools = true;
        r.write_workdir = true;
        r
    };
    // Codex: the OS sandbox may write only the working directory, never asks.
    let mut p = protocol::Protocol::new(files(Runtime::Codex), "invocation-files".into());
    let start = p.receive(json!({"id":0,"result":{}})).unwrap();
    let params = &start.writes[1]["params"];
    assert_eq!(params["sandbox"], "workspace-write");
    assert_eq!(params["approvalPolicy"], "never");
    let turn = p
        .receive(json!({"id":1,"result":{"thread":{"id":"thread-files"}}}))
        .unwrap();
    let policy = &turn.writes[0]["params"]["sandboxPolicy"];
    assert_eq!(policy["type"], "workspaceWrite");
    assert_eq!(policy["writableRoots"], json!([files(Runtime::Codex).cwd]));
    assert_eq!(policy["networkAccess"], false);
    // A write-capable Agent may reach the network, e.g. to fetch a repository.
    let mut p = protocol::Protocol::new(
        Request {
            permission: Permission::OnRequest,
            ..files(Runtime::Codex)
        },
        "invocation-write".into(),
    );
    p.receive(json!({"id":0,"result":{}})).unwrap();
    let turn = p
        .receive(json!({"id":1,"result":{"thread":{"id":"thread-write"}}}))
        .unwrap();
    let policy = &turn.writes[0]["params"]["sandboxPolicy"];
    assert_eq!(policy["type"], "workspaceWrite");
    assert_eq!(policy["networkAccess"], true);
    // A plain read-only turn stays read-only.
    let mut p = protocol::Protocol::new(
        Request {
            write_workdir: false,
            effort: None,
            ..files(Runtime::Codex)
        },
        "invocation-read".into(),
    );
    let start = p.receive(json!({"id":0,"result":{}})).unwrap();
    assert_eq!(start.writes[1]["params"]["sandbox"], "read-only");
    // Claude: file tools scoped to the working directory, no Bash, nothing asked.
    let args: Vec<String> = command(&files(Runtime::Claude))
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let after = |flag: &str| args[args.iter().position(|arg| arg == flag).unwrap() + 1].clone();
    assert_eq!(after("--permission-mode"), "dontAsk");
    assert!(!after("--tools").contains("Bash"));
    assert!(after("--allowedTools").contains("Write(./**)"));
    assert!(after("--allowedTools").contains("Edit(./**)"));
    assert!(after("--allowedTools").contains("Read(./**)"));
    assert!(
        !after("--allowedTools")
            .split(',')
            .any(|tool| tool == "Read" || tool == "Glob")
    );
    assert!(
        !after("--allowedTools")
            .split(',')
            .any(|tool| tool == "Write" || tool == "Edit")
    );
    // Runtimes that cannot confine writes are refused, and so is a mixed mode.
    for runtime in [
        Runtime::Gemini,
        Runtime::Opencode,
        Runtime::Dsh,
        Runtime::Pi,
    ] {
        assert!(validate(&files(runtime)).is_err(), "{runtime:?}");
    }
    assert!(validate(&files(Runtime::Codex)).is_ok());
    let mut mixed = files(Runtime::Claude);
    mixed.permission = Permission::OnRequest;
    assert!(validate(&mixed).is_err());
}

#[tokio::test]
async fn default_policy_ignores_legacy_timeout_and_optional_limits_enforce_boundaries() {
    let mut req = request(Runtime::Codex);
    req.timeout_seconds = 0;
    req.prompt = "x".repeat(64 * 1024 + 1);
    assert!(validate(&req).is_ok());
    req.resource_policy = Some(ResourcePolicy {
        agent_prompt_bytes: Some(req.prompt.len() as u64),
        ..Default::default()
    });
    assert!(validate(&req).is_ok());
    req.resource_policy.as_mut().unwrap().agent_prompt_bytes = Some(req.prompt.len() as u64 - 1);
    assert!(validate(&req).is_err());
    let bytes = b"{\"x\":1}\n";
    for (limit, allowed) in [
        (None, true),
        (Some(bytes.len() as u64), true),
        (Some(bytes.len() as u64 - 1), false),
    ] {
        let mut reader = BufReader::new(bytes.as_slice());
        assert_eq!(
            read(&mut reader, &mut Vec::new(), limit).await.is_ok(),
            allowed
        );
    }
    let mut req = request(Runtime::Codex);
    req.timeout_seconds = 0;
    let (events, mut received) = mpsc::channel(8);
    let (_input, inputs) = mpsc::channel(2);
    let (stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run_command(req, fixture("hang"), events, inputs, cancel));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(10), received.recv())
            .await
            .unwrap(),
        Some(Event::Session { .. })
    ));
    tokio::task::yield_now().await;
    assert!(
        !task.is_finished(),
        "legacy zero timeout must not terminate the turn"
    );
    stop.send(true).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        Outcome::Cancelled
    );
}

#[test]
fn native_approval_count_has_no_legacy_sixteen_call_ceiling() {
    let mut p = codex();
    for id in 0..17 {
        let step = p.receive(json!({"id":id+100,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread-a","turnId":"turn-a"}})).unwrap();
        assert!(matches!(&step.events[0], Event::Approval { .. }));
    }
}

#[test]
fn claude_may_run_its_own_subagents_only_where_it_may_use_tools() {
    let mut r = request(Runtime::Claude);
    r.permission = Permission::OnRequest;
    let (tools, _) = claude_tools(&r);
    assert!(tools.split(',').any(|t| t == "Task"), "{tools}");
    r.write_workdir = true;
    let (tools, allowed) = claude_tools(&r);
    assert!(tools.split(',').any(|t| t == "Task"), "{tools}");
    assert!(allowed.split(',').any(|t| t == "Task"), "{allowed}");
    r.write_workdir = false;
    r.permission = Permission::ReadOnly;
    for platform in [false, true] {
        r.platform_tools = platform;
        let (tools, allowed) = claude_tools(&r);
        assert!(
            !tools.contains("Task") && !allowed.contains("Task"),
            "{tools}"
        );
    }
}

fn claude_fixture() -> (protocol::Protocol, Vec<Event>) {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "fixture".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    let mut events = Vec::new();
    for line in include_str!("fixtures/claude-stream.jsonl")
        .lines()
        .filter(|l| !l.is_empty())
    {
        let step = p.receive(serde_json::from_str(line).unwrap()).unwrap();
        events.extend(step.events);
    }
    (p, events)
}

#[test]
fn claude_background_recordings() {
    for (recording, results, tasks, output_tokens, final_state) in [
        (
            include_str!("fixtures/claude-cmd-ok.jsonl"),
            2,
            1,
            390,
            "finished",
        ),
        (
            include_str!("fixtures/claude-cmd-fail.jsonl"),
            2,
            1,
            471,
            "failed",
        ),
        (
            include_str!("fixtures/claude-cmd-late.jsonl"),
            2,
            1,
            459,
            "finished",
        ),
        (
            include_str!("fixtures/claude-two.jsonl"),
            3,
            2,
            562,
            "finished",
        ),
        (
            include_str!("fixtures/claude-sub-ok.jsonl"),
            2,
            1,
            596,
            "finished",
        ),
    ] {
        let mut req = request(Runtime::Claude);
        req.claude_background = Some(ferry_protocol::agent::ClaudeBackground::Human);
        let mut driver = protocol::Protocol::new(req, "recording".into());
        driver.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
        let mut seen_results = 0;
        let mut states = std::collections::HashMap::new();
        let mut text = std::collections::HashSet::new();
        for line in recording.lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            let frame = row["v"].clone();
            let step = driver.receive(frame.clone()).unwrap();
            if frame["type"] == "result" && frame["parent_tool_use_id"].is_null() {
                seen_results += 1;
                assert_eq!(
                    step.done,
                    (seen_results == results).then_some(Outcome::Completed)
                );
            }
            for event in step.events {
                let event = serde_json::to_value(event).unwrap();
                if event["type"] == "tool" && !event["background"].is_null() {
                    assert_eq!(event["state"], "finished");
                    states.insert(
                        event["item_id"].as_str().unwrap().to_owned(),
                        event["background"]["state"].clone(),
                    );
                }
                if event["type"] == "text" && event["parent_item_id"].is_null() {
                    text.insert(event["item_id"].as_str().unwrap().to_owned());
                }
            }
        }
        assert_eq!(seen_results, results);
        assert_eq!(states.len(), tasks);
        assert!(
            states
                .values()
                .all(|state| state.as_str() == Some(final_state))
        );
        assert!(text.len() >= results);
        assert_eq!(driver.usage().unwrap().output_tokens, output_tokens);
    }
}

#[test]
fn claude_background_unattended_deadline_starts_once_at_first_result() {
    use ferry_protocol::agent::ClaudeBackground;
    let mut req = request(Runtime::Claude);
    req.claude_background = Some(ClaudeBackground::Unattended);
    let mut driver = protocol::Protocol::new(req, "deadline".into());
    driver.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    let mut first_deadline = None;
    for line in include_str!("fixtures/claude-two.jsonl").lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let frame = &row["v"];
        let step = driver.receive(frame.clone()).unwrap();
        match frame["result_index"].as_u64() {
            Some(0) => {
                let deadline = driver.claude_background_deadline.unwrap();
                let remaining = deadline - tokio::time::Instant::now();
                assert!(remaining <= Duration::from_secs(600));
                assert!(remaining > Duration::from_secs(599));
                first_deadline = Some(deadline);
                assert!(step.done.is_none());
                assert!(!driver.answered_and_waiting());
                let duplicate = driver.receive(frame.clone()).unwrap();
                assert!(duplicate.events.is_empty());
                assert_eq!(driver.usage().unwrap().output_tokens, 355);
            }
            Some(1) => {
                assert_eq!(driver.claude_background_deadline, first_deadline);
                assert!(step.done.is_none());
            }
            Some(2) => assert_eq!(step.done, Some(Outcome::Completed)),
            _ => {}
        }
    }
    assert!(first_deadline.is_some());
}

fn background_runtime() -> Command {
    let mut command = Command::new("node");
    command.arg("-e").arg(r#"
        const fs = require('node:fs');
        const lines = require('node:readline').createInterface({input: process.stdin});
        const frames = fs.readFileSync(process.argv[1], 'utf8').trim().split(/\r?\n/)
            .map(line => JSON.parse(line).v);
        function send(value) { console.log(JSON.stringify(value)); }
        let inputs = 0;
        lines.on('line', line => {
            const input = JSON.parse(line);
            if (++inputs === 1) {
                send({type: 'control_response', response: {request_id: 'initialize', subtype: 'success'}});
            } else if (inputs === 2) {
                while (frames.length) {
                    const frame = frames.shift();
                    send(frame);
                    if (frame.type === 'result') break;
                }
            } else if (input.type === 'user' && input.message.content === 'continue') {
                frames.forEach(send);
                lines.close();
                process.stdin.pause();
            }
        });
    "#).arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/agent/fixtures/claude-cmd-late.jsonl"));
    command
}

async fn run_background_process(stop_after_answer: bool) {
    use ferry_protocol::agent::{Background, BackgroundState, ClaudeBackground};
    let mut req = request(Runtime::Claude);
    req.claude_background = Some(ClaudeBackground::Human);
    let (events, mut received) = mpsc::channel(32);
    let (input, inputs) = mpsc::channel(2);
    let (stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run_command(
        req,
        background_runtime(),
        events,
        inputs,
        cancel,
    ));
    let mut answers = Vec::new();
    let mut terminal = None;
    let mut waiting = false;
    let mut finished = false;
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = received.recv().await {
            match event {
                Event::Text {
                    item_id,
                    parent_item_id: None,
                    ..
                } => answers.push(item_id),
                Event::BackgroundWaiting {
                    waiting: true,
                    count: 1,
                } if !waiting => {
                    waiting = true;
                    assert!(!task.is_finished());
                    if stop_after_answer {
                        stop.send(true).unwrap();
                    } else {
                        input
                            .send(Input::Steer {
                                text: "continue".into(),
                            })
                            .await
                            .unwrap();
                    }
                }
                Event::Tool {
                    background: Some(Background { state }),
                    ..
                } => terminal = Some(state),
                Event::Finished { outcome, usage, .. } => {
                    finished = true;
                    assert_eq!(outcome, Outcome::Completed);
                    assert_eq!(answers.len(), if stop_after_answer { 1 } else { 2 });
                    assert_eq!(
                        usage.unwrap().output_tokens,
                        if stop_after_answer { 185 } else { 459 }
                    );
                    assert_eq!(
                        terminal,
                        Some(if stop_after_answer {
                            BackgroundState::Stopped
                        } else {
                            BackgroundState::Finished
                        })
                    );
                    break;
                }
                _ => {}
            }
        }
        assert!(waiting && finished);
        assert_eq!(task.await.unwrap().unwrap(), Outcome::Completed);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn claude_background_process_accepts_steer_and_reads_follow_up() {
    run_background_process(false).await;
}

#[tokio::test]
async fn claude_background_process_stop_keeps_answer_and_settles_task() {
    run_background_process(true).await;
}

fn claude_partials_driver() -> protocol::Protocol {
    let mut driver = protocol::Protocol::new(request(Runtime::Claude), "partials".into());
    driver
        .receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}}))
        .unwrap();
    driver
}

#[test]
fn p2_claude_recorded_partials_match_whole_frames() {
    for (fixture, expected) in [
        // Trimmed and anonymized from the Claude 2.1.358 recordings. The
        // sub-agent run contains a nested user frame but no child text delta.
        (
            include_str!("fixtures/claude-partials-tools.jsonl"),
            vec![
                ("first", "Read "),
                ("first", "this/"),
                ("last", "All "),
                ("last", "done."),
            ],
        ),
        (
            include_str!("fixtures/claude-partials-subagent.jsonl"),
            vec![("main", "Delegating."), ("reply", "Finished.")],
        ),
    ] {
        let reports_thinking = fixture.contains("thinking_delta");
        let replay = |partials: bool| {
            let mut driver = claude_partials_driver();
            driver
                .receive(json!({"type":"system","session_id":"session"}))
                .unwrap();
            let mut deltas = Vec::new();
            let mut complete = Vec::new();
            let mut thinking = Vec::new();
            for line in fixture.lines() {
                let value: serde_json::Value = serde_json::from_str(line).unwrap();
                if !partials && value["type"] == "stream_event" {
                    continue;
                }
                let step = driver.receive(value).unwrap();
                for event in step.events {
                    match event {
                        Event::Text {
                            item_id,
                            text,
                            replace: false,
                            parent_item_id: None,
                        } => {
                            deltas.push((item_id, text));
                        }
                        Event::Tool {
                            item_id,
                            name,
                            state,
                            input: None,
                            output: None,
                            parent_item_id: None,
                            ..
                        } if name == "thinking" && state == "running" => {
                            thinking.push(item_id);
                        }
                        event => complete.push(serde_json::to_value(event).unwrap()),
                    }
                }
            }
            (deltas, complete, thinking)
        };
        let (no_deltas, whole, no_thinking) = replay(false);
        let (deltas, streamed, thinking) = replay(true);
        assert!(no_deltas.is_empty() && no_thinking.is_empty());
        if reports_thinking {
            assert_eq!(thinking, ["thought:thinking:1"]);
            let summary = streamed
                .iter()
                .find(|event| event["item_id"] == thinking[0])
                .unwrap();
            assert_eq!(summary["output"]["text"], "Summary");
            assert_eq!(summary["state"], "finished");
        } else {
            assert!(thinking.is_empty());
        }
        assert_eq!(
            deltas
                .iter()
                .map(|(id, text)| (id.as_str(), text.as_str()))
                .collect::<Vec<_>>(),
            expected
        );
        // The two replays measure elapsed wall time independently. Compare every
        // other field exactly and keep checking the type and presence of timing.
        let normalize_timing = |mut events: Vec<serde_json::Value>| {
            for event in &mut events {
                if let Some(duration) = event
                    .as_object_mut()
                    .and_then(|object| object.get_mut("duration_ms"))
                {
                    assert!(duration.as_u64().is_some(), "invalid duration: {duration}");
                    *duration = json!(0);
                }
            }
            events
        };
        assert_eq!(normalize_timing(streamed), normalize_timing(whole));
    }
}

#[test]
fn claude_thinking_status_is_replay_safe_and_never_publishes_partial_content() {
    let mut driver = claude_partials_driver();
    driver
        .receive(json!({"type":"system","session_id":"session"}))
        .unwrap();
    let stream = |uuid, parent, event| json!({"type":"stream_event","session_id":"session","uuid":uuid,"parent_tool_use_id":parent,"event":event});
    let start = |uuid, parent, id| {
        stream(
            uuid,
            parent,
            json!({"type":"message_start","message":{"id":id}}),
        )
    };
    let block = |uuid, parent| {
        stream(
            uuid,
            parent,
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"raw at start"}}),
        )
    };
    let final_thought = |uuid, parent, id, text| json!({"type":"assistant","session_id":"session","uuid":uuid,"parent_tool_use_id":parent,"message":{"id":id,"content":[{"type":"thinking","thinking":text,"signature":"final signature"}]}});
    assert!(
        driver
            .receive(start("main-start", None, "main"))
            .unwrap()
            .events
            .is_empty()
    );
    let opened = driver.receive(block("main-block", None)).unwrap().events;
    let [
        Event::Tool {
            item_id,
            name,
            state,
            input: None,
            output: None,
            parent_item_id: None,
            ..
        },
    ] = opened.as_slice()
    else {
        panic!("expected only the status of an open thought");
    };
    assert_eq!((name.as_str(), state.as_str()), ("thinking", "running"));
    for frame in [
        start("main-start", None, "main"),
        block("main-block", None),
        start("child-start", Some("spawn"), "main"),
        block("child-block", Some("spawn")),
        stream(
            "raw",
            None,
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"raw delta"}}),
        ),
        stream(
            "signed",
            None,
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"stream signature"}}),
        ),
    ] {
        assert!(driver.receive(frame).unwrap().events.is_empty());
    }
    let child = driver
        .receive(final_thought(
            "child-final",
            Some("spawn"),
            "main",
            "Child summary",
        ))
        .unwrap()
        .events;
    assert!(
        matches!(&child[..], [Event::Tool { item_id: child_id, parent_item_id: Some(parent), output: Some(output), .. }]
        if child_id != item_id && parent == "spawn" && output.text == "Child summary")
    );
    let final_frame = final_thought("main-final", None, "main", "Main summary");
    let completed = driver.receive(final_frame.clone()).unwrap();
    assert_eq!(
        thought(&completed.events),
        [(item_id.clone(), "Main summary".into())]
    );
    assert!(driver.receive(final_frame).unwrap().events.is_empty());

    driver
        .receive(start("closing-start", None, "closing"))
        .unwrap();
    let closing = driver.receive(block("closing-block", None)).unwrap().events;
    let [
        Event::Tool {
            item_id: closing_id,
            ..
        },
    ] = closing.as_slice()
    else {
        panic!("expected an open thought before its block stop");
    };
    let stop = stream(
        "block-stop",
        None,
        json!({"type":"content_block_stop","index":0}),
    );
    let settled = driver.receive(stop.clone()).unwrap().events;
    assert!(
        matches!(&settled[..], [Event::Tool { item_id, state, output: None, .. }]
        if item_id == closing_id && state == "finished")
    );
    assert!(driver.receive(stop).unwrap().events.is_empty());
    let late = driver
        .receive(final_thought(
            "closing-final",
            None,
            "closing",
            "Late summary",
        ))
        .unwrap();
    assert_eq!(
        thought(&late.events),
        [(closing_id.clone(), "Late summary".into())]
    );

    driver.receive(start("next-start", None, "next")).unwrap();
    let next = driver.receive(block("next-block", None)).unwrap().events;
    let [
        Event::Tool {
            item_id: next_id,
            output: None,
            ..
        },
    ] = next.as_slice()
    else {
        panic!("expected the next open thought");
    };
    let closed = driver
        .receive(
            json!({"type":"result","session_id":"session","subtype":"success","is_error":false}),
        )
        .unwrap();
    assert!(matches!(&closed.events[..],
        [Event::Tool { item_id, state, input: None, output: None, .. }] if item_id == next_id && state == "finished"));
}

#[test]
fn p2_claude_whole_frames_repair_missing_repeated_and_reordered_partials() {
    let mut driver = claude_partials_driver();
    let stream = |uuid: &str, event| json!({"type":"stream_event","session_id":"session","uuid":uuid,"event":event});
    let start = |id| stream(id, json!({"type":"message_start","message":{"id":id}}));
    let block = |index| {
        stream(
            "block",
            json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}}),
        )
    };
    let delta = |id, index, text| {
        stream(
            id,
            json!({"type":"content_block_delta","index":index,"delta":{"type":"text_delta","text":text}}),
        )
    };
    let final_text = |id, text| json!({"type":"assistant","session_id":"session","message":{"id":id,"content":[{"type":"text","text":text}]}});
    let mut child_delta = delta("child", 0, "ignored");
    child_delta["parent_tool_use_id"] = json!("spawn");
    let mut child_final = final_text("child", "Child whole.");
    child_final["parent_tool_use_id"] = json!("spawn");
    let mut items = std::collections::BTreeMap::<_, String>::new();
    let mut appends = Vec::new();
    for frame in [
        start("first"),
        block(0),
        delta("2", 0, "two"),
        delta("2", 0, "two"),
        delta("1", 0, "one"),
        child_delta,
        child_final,
        final_text("first", "one two"),
        delta("late", 0, "ignored"),
        // A second text block sharing the first message ID (synthetic).
        block(2),
        delta("3", 2, "sec"),
        final_text("first", "second"),
        // A whole frame arrives before the stream start for its block.
        final_text("first", "third"),
        block(3),
        delta("4", 3, "ignored"),
        // No message_stop preceded this message, and it has no stream deltas.
        start("next"),
        start("first"),
        final_text("next", "whole only"),
        final_text("legacy", "Old CLI."),
        start("blank"),
        block(0),
        delta("blank text", 0, " "),
        stream("blank stop", json!({"type":"message_stop"})),
    ] {
        for event in driver.receive(frame).unwrap().events {
            if let Event::Text {
                item_id,
                text,
                replace,
                parent_item_id,
            } = event
            {
                let item = items.entry((parent_item_id, item_id.clone())).or_default();
                if replace {
                    *item = text;
                } else {
                    item.push_str(&text);
                    appends.push((item_id, text));
                }
            }
        }
    }
    assert_eq!(
        appends,
        [
            ("first".into(), "two".into()),
            ("first".into(), "one".into()),
            ("first:text:2".into(), "sec".into()),
        ]
    );
    assert_eq!(
        items,
        [
            ((None, "first".into()), "one two".into()),
            ((None, "first:text:2".into()), "second".into()),
            ((None, "first:text:3".into()), "third".into()),
            ((None, "legacy".into()), "Old CLI.".into()),
            ((None, "next".into()), "whole only".into()),
            (
                (Some("spawn".into()), "child".into()),
                "Child whole.".into()
            ),
        ]
        .into_iter()
        .collect()
    );
}

fn last_tool(
    events: &[Event],
    id: &str,
) -> (String, Option<ToolOutput>, Option<u64>, Option<String>) {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Tool {
                item_id,
                state,
                output,
                duration_ms,
                parent_item_id,
                ..
            } if item_id == id => Some((
                state.clone(),
                output.clone(),
                *duration_ms,
                parent_item_id.clone(),
            )),
            _ => None,
        })
        .last()
        .unwrap_or_else(|| panic!("no tool event {id}"))
}

#[test]
fn claude_subagent_events_carry_parent_item_id() {
    let (_, events) = claude_fixture();
    let agent = "toolu_01D8uMugsWZKGD9WNLH6Vegm";
    assert_eq!(
        last_tool(&events, "toolu_01SibGqns7aJGqdrTdmLJikV")
            .3
            .as_deref(),
        Some(agent)
    );
    assert_eq!(last_tool(&events, agent).3, None);
    assert_eq!(last_tool(&events, "toolu_01YS3zDMPjPKzSWYhbThRLdP").3, None);
}

#[test]
fn claude_tool_result_completes_tool_with_output() {
    let (_, events) = claude_fixture();
    let (state, output, duration, _) = last_tool(&events, "toolu_01YS3zDMPjPKzSWYhbThRLdP");
    assert_eq!(state, "failed");
    assert!(output.unwrap().text.contains("spike-output"));
    assert!(duration.is_some());
    let (state, output, _, _) = last_tool(&events, "toolu_01SibGqns7aJGqdrTdmLJikV");
    assert_eq!(state, "finished");
    assert!(output.unwrap().text.contains("gamma"));
    // Text inside a sub-agent is attributed to it, never to the reply.
    assert!(events.iter().all(|e| !matches!(e,
        Event::Text { parent_item_id: None, text, .. } if text.contains("chars=17"))));
}

#[test]
fn claude_steer_writes_user_message_to_stdin() {
    let (mut p, _) = claude_fixture();
    let step = p
        .input(Input::Steer {
            text: "stop and use pnpm".into(),
        })
        .unwrap();
    assert_eq!(step.writes[0]["type"], "user");
    assert_eq!(step.writes[0]["message"]["content"], "stop and use pnpm");
}

#[test]
fn steer_before_the_cli_is_ready_is_held_and_written_once_ready() {
    let mut p = protocol::Protocol::new(request(Runtime::Claude), "early".into());
    let early = p
        .input(Input::Steer {
            text: "use pnpm".into(),
        })
        .expect("an early steer is held, not rejected");
    assert!(early.writes.is_empty());
    let mut writes = Vec::new();
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    for line in include_str!("fixtures/claude-stream.jsonl")
        .lines()
        .filter(|l| !l.is_empty())
    {
        writes.extend(
            p.receive(serde_json::from_str(line).unwrap())
                .unwrap()
                .writes,
        );
    }
    let sent: Vec<_> = writes
        .iter()
        .filter(|w| w["type"] == "user" && w["message"]["content"] == "use pnpm")
        .collect();
    assert_eq!(sent.len(), 1, "{writes:?}");
}

// Sanitized Codex 0.179 capture. The wait call has no receivers.
#[test]
fn codex_subagent_replay() {
    let mut p = codex();
    let mut events = Vec::new();
    let mut done = None;
    for line in include_str!("fixtures/codex-subagent.jsonl").lines() {
        assert!(done.is_none());
        let step = p.receive(serde_json::from_str(line).unwrap()).unwrap();
        done = step.done;
        events.extend(step.events);
    }
    assert!(matches!(done, Some(Outcome::Completed)));
    assert_eq!(p.usage().unwrap().input_tokens, 10);
    let events = serde_json::to_value(events).unwrap();
    let events = events.as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "approval" && e["parent_item_id"] == "spawn")
    );
    assert!(
        events
            .iter()
            .any(|e| e["item_id"] == "cmd" && e["parent_item_id"] == "spawn")
    );
    assert!(
        !events
            .iter()
            .any(|e| e["item_id"] == "subagent-completed-turn-b")
    );
    let spawn: Vec<_> = events.iter().filter(|e| e["item_id"] == "spawn").collect();
    assert_eq!(spawn.len(), 2);
    assert_eq!(spawn[0]["input"]["subagent_type"], "worker");
    assert_eq!(spawn[0]["state"], "running");
    assert_eq!(spawn[1]["state"], "finished");
}

fn codex_with_child() -> protocol::Protocol {
    let mut p = codex();
    for line in include_str!("fixtures/codex-subagent.jsonl")
        .lines()
        .take(3)
    {
        p.receive(serde_json::from_str(line).unwrap()).unwrap();
    }
    p
}

fn codex_file_request(p: &mut protocol::Protocol, id: i64, thread: &str, turn: &str) -> Input {
    let step = p
        .receive(json!({"id":id,"method":"item/fileChange/requestApproval",
        "params":{"threadId":thread,"turnId":turn,"itemId":"edit"}}))
        .unwrap();
    let Event::Approval { request_id, .. } = &step.events[0] else {
        panic!()
    };
    Input::Decision {
        request_id: request_id.clone(),
        allow: true,
    }
}

#[test]
fn codex_subagent_pending_requests_are_scoped_to_thread_and_native_id() {
    let mut p = codex_with_child();
    let main = codex_file_request(&mut p, 1, "thread-a", "turn-a");
    let first = codex_file_request(&mut p, 2, "child", "turn-b");
    let second = codex_file_request(&mut p, 3, "child", "turn-b");
    for id in [1, 2] {
        let step = p.receive(json!({"method":"serverRequest/resolved","params":{"threadId":"child","requestId":id}})).unwrap();
        assert_eq!(step.events.len(), usize::from(id == 2));
    }
    assert!(p.input(first).is_err());
    assert_eq!(
        p.input(second).unwrap().writes[0],
        json!({"id":3,"result":{"decision":"accept"}})
    );
    let end = json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"turn-a","status":"completed"}}});
    assert!(
        p.receive(end.clone())
            .err()
            .unwrap()
            .to_string()
            .contains("unresolved approvals")
    );
    assert_eq!(p.input(main).unwrap().writes[0]["id"], 1);
    assert!(matches!(
        p.receive(end).unwrap().done,
        Some(Outcome::Completed)
    ));
}

#[test]
fn codex_subagent_end_expires_only_its_approval() {
    for status in ["completed", "failed", "interrupted"] {
        let mut p = codex_with_child();
        let main = codex_file_request(&mut p, 1, "thread-a", "turn-a");
        let child = codex_file_request(&mut p, 2, "child", "turn-b");
        let step = p.receive(json!({"method":"turn/completed","params":{"threadId":"child","turn":{"id":"turn-b","status":status}}})).unwrap();
        assert!(step.done.is_none());
        assert!(
            matches!(&step.events[0], Event::Tool {state, item_id, ..} if state == "expired" && item_id == "invocation-a:2")
        );
        let Input::Decision { ref request_id, .. } = child else {
            panic!()
        };
        assert!(p.stale_codex_decision(request_id));
        assert!(p.input(child).is_err());
        assert_eq!(p.input(main).unwrap().writes[0]["id"], 1);
        assert!(matches!(p.receive(json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"turn-a","status":"completed"}}})).unwrap().done, Some(Outcome::Completed)));
    }
}

#[test]
fn codex_subagent_checks_turn_and_refuses_unsupported_requests() {
    let mut p = codex_with_child();
    for (thread, turn) in [("child", "turn-a"), ("unknown", "turn-b")] {
        assert!(p.receive(json!({"id":9,"method":"item/fileChange/requestApproval","params":{"threadId":thread,"turnId":turn}})).is_err());
    }
    let step = p.receive(json!({"id":"unsupported","method":"item/permissions/requestApproval","params":{"threadId":"child","turnId":"turn-b"}})).unwrap();
    assert_eq!(step.writes[0]["id"], "unsupported");
    assert!(step.writes[0]["error"].is_object());
    let mut request = json!({"id":"cmd","method":"item/commandExecution/requestApproval","params":{"threadId":"child","turnId":"turn-b","availableDecisions":["acceptForSession"]}});
    assert!(p.receive(request.clone()).is_err());
    request["params"]["availableDecisions"] = json!(["accept", "cancel"]);
    let step = p.receive(request).unwrap();
    let Event::Approval { request_id, .. } = &step.events[0] else {
        panic!()
    };
    let response = p
        .input(Input::Decision {
            request_id: request_id.clone(),
            allow: false,
        })
        .unwrap();
    assert_eq!(
        response.writes[0],
        json!({"id":"cmd","result":{"decision":"decline"}}),
        "cancel would interrupt the whole turn"
    );
}

#[test]
fn codex_subagent_can_work_again_and_keeps_native_ids_private() {
    let mut p = codex_with_child();
    let end = json!({"method":"turn/completed","params":{"threadId":"child","turn":{"id":"turn-b","status":"completed"}}});
    p.receive(end).unwrap();
    let step = p
        .receive(
            json!({"method":"turn/started","params":{"threadId":"child","turn":{"id":"turn-c"}}}),
        )
        .unwrap();
    assert!(
        matches!(&step.events[0], Event::Tool {item_id, state, ..} if item_id == "spawn" && state == "running")
    );
    let step = p.receive(json!({"id":4,"method":"item/fileChange/requestApproval","params":{"threadId":"child","turnId":"turn-c","itemId":"edit"}})).unwrap();
    let Event::Approval { input, .. } = &step.events[0] else {
        panic!()
    };
    assert_eq!(input, &json!({"itemId":"edit"}));
    let step = p
        .receive(
            json!({"method":"serverRequest/resolved","params":{"threadId":"child","requestId":4}}),
        )
        .unwrap();
    assert_eq!(step.events.len(), 1, "the private ids still route it");
}

#[test]
fn codex_subagent_of_an_earlier_turn_is_known_once_messaged() {
    let mut p = codex();
    let step = p.receive(json!({"method":"item/started","params":{"threadId":"thread-a","turnId":"turn-a","item":{"type":"subAgentActivity","kind":"interacted","id":"message","agentThreadId":"old","agentPath":"/root/old"}}})).unwrap();
    assert!(
        matches!(&step.events[0], Event::Tool {item_id, state, ..} if item_id == "message" && state == "running")
    );
    p.receive(json!({"method":"turn/started","params":{"threadId":"old","turn":{"id":"turn-o"}}}))
        .unwrap();
}

#[test]
fn codex_main_turn_can_end_before_its_subagent() {
    let mut p = codex_with_child();
    codex_file_request(&mut p, 2, "child", "turn-b");
    let step = p.receive(json!({"method":"turn/completed","params":{"threadId":"thread-a","turn":{"id":"turn-a","status":"completed"}}})).unwrap();
    assert!(matches!(step.done, Some(Outcome::Completed)));
    assert!(matches!(&step.events[0], Event::Tool {state, ..} if state == "expired"));
    assert!(
        matches!(&step.events[1], Event::Tool {item_id, state, ..} if item_id == "spawn" && state == "cancelled")
    );
}

#[test]
fn codex_subagent_nested_spawn_survives_wait() {
    let mut p = codex_with_child();
    let spawn = p.receive(json!({"method":"item/started","params":{"threadId":"child","turnId":"turn-b","item":{"type":"subAgentActivity","kind":"started","id":"nested","agentThreadId":"leaf","agentPath":"/root/worker/leaf"}}})).unwrap();
    assert!(
        matches!(&spawn.events[0],Event::Tool {parent_item_id:Some(parent), ..} if parent=="spawn")
    );
    p.receive(json!({"method":"turn/started","params":{"threadId":"leaf","turn":{"id":"turn-c"}}}))
        .unwrap();
    p.receive(json!({"method":"item/started","params":{"threadId":"child","turnId":"turn-b","item":{"type":"collabAgentToolCall","tool":"wait","id":"wait","receiverThreadIds":["leaf"]}}})).unwrap();
    let step = p.receive(json!({"id":11,"method":"item/fileChange/requestApproval","params":{"threadId":"leaf","turnId":"turn-c"}})).unwrap();
    assert!(
        matches!(&step.events[0],Event::Approval {parent_item_id:Some(parent), ..} if parent=="nested")
    );
}

fn codex_fixture() -> (protocol::Protocol, Vec<Event>) {
    let mut p = codex();
    let mut events = Vec::new();
    for line in include_str!("fixtures/codex-items.jsonl")
        .lines()
        .filter(|l| !l.is_empty())
    {
        events.extend(
            p.receive(serde_json::from_str(line).unwrap())
                .unwrap()
                .events,
        );
    }
    (p, events)
}

#[test]
fn codex_command_completion_carries_output_and_exit_code() {
    let (_, events) = codex_fixture();
    let (state, output, duration, parent) = last_tool(&events, "cmd-1");
    let output = output.unwrap();
    assert_eq!(state, "failed");
    assert!(output.text.contains("1 failing"));
    assert_eq!(output.exit_code, Some(1));
    assert_eq!(duration, Some(2400));
    assert_eq!(parent, None);
}

#[test]
fn codex_file_change_carries_diff() {
    let (_, events) = codex_fixture();
    let (state, output, _, _) = last_tool(&events, "patch-1");
    assert_eq!(state, "finished");
    let diff = output.unwrap().diff.unwrap();
    assert_eq!(
        diff,
        "--- a/src/session.ts\n+++ b/src/session.ts\n@@ -1 +1 @@\n-const ttl = 2;\n+const ttl = 3;\n"
    );
}

#[test]
fn codex_file_change_keeps_each_update_under_its_own_path() {
    let (mut protocol, _) = codex_fixture();
    let step = protocol
        .receive(json!({"method":"item/completed","params":{
            "threadId":"thread-a", "turnId":"turn-a", "item":{
                "id":"patch-2", "type":"fileChange", "status":"completed",
                "changes":[
                    {"path":"src/first.ts", "kind":{"type":"update"}, "diff":"@@ -1 +1 @@\n-a\n+b"},
                    {"path":"src/second file.ts", "kind":{"type":"update"}, "diff":"@@ -1 +1 @@\n-c\n+d"}
                ]
            }
        }}))
        .unwrap();
    let (_, output, _, _) = last_tool(&step.events, "patch-2");
    assert_eq!(
        output.unwrap().diff.as_deref(),
        Some(concat!(
            "--- a/src/first.ts\n+++ b/src/first.ts\n@@ -1 +1 @@\n-a\n+b\n",
            "--- a/src/second file.ts\n+++ b/src/second file.ts\n@@ -1 +1 @@\n-c\n+d"
        ))
    );
}

#[test]
fn codex_child_thread_items_belong_to_their_collab_call() {
    let (_, events) = codex_fixture();
    let (state, output, _, parent) = last_tool(&events, "cmd-child");
    assert_eq!(state, "finished");
    assert_eq!(parent.as_deref(), Some("collab-1"));
    assert!(output.unwrap().text.contains("3 notes.txt"));
    assert_eq!(last_tool(&events, "collab-1").3, None);
}

#[test]
fn codex_steer_uses_turn_steer_method() {
    let (mut p, _) = codex_fixture();
    let step = p
        .input(Input::Steer {
            text: "use pnpm".into(),
        })
        .unwrap();
    let write = &step.writes[0];
    assert_eq!(write["method"], "turn/steer");
    assert_eq!(write["params"]["threadId"], "thread-a");
    assert_eq!(write["params"]["expectedTurnId"], "turn-a");
    assert_eq!(write["params"]["input"][0]["text"], "use pnpm");
    // A rejected steer is answered, not fatal to the turn.
    let id = write["id"].clone();
    assert!(
        p.receive(json!({"id":id,"error":{"message":"turn ended"}}))
            .is_ok()
    );
}

#[test]
fn acp_tool_update_content_becomes_output() {
    let mut p = acp_ready(Runtime::Gemini, Permission::OnRequest);
    let step = p
        .receive(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-acp","update":{
            "sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"done ok"}},
                       {"type":"diff","path":"a.txt","oldText":"x","newText":"y"}]}}}))
        .unwrap();
    let Some(Event::Tool {
        output: Some(output),
        state,
        ..
    }) = step.events.last()
    else {
        panic!("{:?}", step.events)
    };
    assert_eq!(state, "finished");
    assert!(output.text.contains("done ok"));
    assert!(output.diff.as_deref().unwrap().contains("a.txt"));
}

#[tokio::test]
async fn an_undeliverable_steer_does_not_end_the_turn() {
    let req = request(Runtime::Codex);
    let (events, mut received) = mpsc::channel(8);
    let (input, inputs) = mpsc::channel(2);
    let (stop, cancel) = watch::channel(false);
    let task = tokio::spawn(run_command(req, fixture("hang"), events, inputs, cancel));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(10), received.recv())
            .await
            .unwrap(),
        Some(Event::Session { .. })
    ));
    input
        .send(Input::Steer {
            text: "nobody is listening".into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!task.is_finished(), "a failed steer must not end the turn");
    stop.send(true).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Outcome::Cancelled);
}

#[test]
fn claude_usage_keeps_cache_and_the_last_main_request_size_apart() {
    let (p, _) = claude_fixture();
    let usage = p.usage().unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (7, 960));
    assert_eq!(usage.cache_read_tokens, Some(101_511));
    assert_eq!(usage.cache_write_tokens, Some(35_014));
    // The final main-thread request; sub-agent requests do not count.
    assert_eq!(usage.context_tokens, Some(2 + 201 + 34_813));
    assert_eq!(usage.context_window, Some(1_000_000));
}

#[test]
fn compaction_is_a_step_and_forgets_the_old_context_size() {
    let mut p = codex();
    let item = |method: &str| json!({"method":method,"params":{"threadId":"thread-a","turnId":"turn-a","item":{"type":"contextCompaction","id":"c1"}}});
    assert!(p.receive(item("item/started")).unwrap().events.is_empty());
    let step = p.receive(item("item/completed")).unwrap();
    assert!(
        matches!(&step.events[..], [Event::Tool { name, state, input: None, .. }] if name == "compaction" && state == "finished")
    );

    let mut p = protocol::Protocol::new(request(Runtime::Claude), "compaction".into());
    p.receive(json!({"type":"control_response","response":{"request_id":"initialize","subtype":"success"}})).unwrap();
    p.receive(json!({"type":"system","subtype":"init","session_id":"s"}))
        .unwrap();
    p.receive(json!({"type":"assistant","session_id":"s","message":{"id":"m","model":"x","content":[],"usage":{"input_tokens":900,"output_tokens":1}}})).unwrap();
    let step = p.receive(json!({"type":"system","subtype":"compact_boundary","session_id":"s","uuid":"b1","compact_metadata":{"trigger":"auto","pre_tokens":900,"post_tokens":60}})).unwrap();
    let Event::Tool { name, input, .. } = &step.events[0] else {
        panic!()
    };
    assert_eq!(name, "compaction");
    assert_eq!(input, &Some(json!({"before":900,"after":60})));
    let child = p.receive(json!({"type":"system","subtype":"compact_boundary","session_id":"s","uuid":"b2","parent_tool_use_id":"task"})).unwrap();
    assert!(child.events.is_empty(), "a sub-agent's own compaction");
}

#[test]
fn codex_usage_reports_cached_input_and_context() {
    let mut p = codex();
    p.receive(json!({"method":"thread/tokenUsage/updated","params":{"threadId":"thread-a","tokenUsage":{"last":{"inputTokens":120,"cachedInputTokens":100,"outputTokens":4},"modelContextWindow":258400}}})).unwrap();
    let usage = p.usage().unwrap();
    assert_eq!(usage.context_window, Some(258_400));
    assert_eq!(usage.cache_read_tokens, Some(100));
    assert_eq!(usage.cache_write_tokens, None, "unknown is not zero");
    assert_eq!(usage.context_tokens, Some(120));
}

/// Scheduling, cron and remote-trigger tools would let an Agent wake itself
/// outside Ferry's scheduler and approvals; no permission mode offers them.
#[test]
fn claude_never_gets_its_own_scheduling_tools() {
    let mut r = request(Runtime::Claude);
    for permission in [Permission::ReadOnly, Permission::OnRequest] {
        for write_workdir in [false, true] {
            for platform_tools in [false, true] {
                r.permission = permission;
                r.write_workdir = write_workdir;
                r.platform_tools = platform_tools;
                let (tools, allowed) = claude_tools(&r);
                for listed in tools.split(',').chain(allowed.split(',')) {
                    let name = listed.split('(').next().unwrap_or("");
                    assert!(
                        !name.contains("Cron")
                            && !name.contains("Schedule")
                            && !name.contains("RemoteTrigger")
                            && !name.contains("Monitor"),
                        "{name}"
                    );
                }
            }
        }
    }
}

#[test]
fn discovers_skill_and_mcp_names() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    for runtime in [".claude", ".codex"] {
        for name in ["pptx", "docx"] {
            let skill = root.join(runtime).join("skills").join(name);
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(skill.join("SKILL.md"), "---\nname: x\n---").unwrap();
        }
        // A folder without SKILL.md is not a skill.
        std::fs::create_dir_all(root.join(runtime).join("skills").join("notes")).unwrap();
    }
    std::fs::write(
        root.join(".claude.json"),
        r#"{"mcpServers":{"github":{"command":"secret-cmd","env":{"TOKEN":"x"}},"atlas":{"url":"https://x"}},"other":1}"#,
    )
    .unwrap();
    std::fs::write(
        root.join(".codex").join("config.toml"),
        "model = \"o3\"\n[mcp_servers.github]\ncommand = \"npx\"\n[mcp_servers.github.env]\nTOKEN = \"x\"\n  [ mcp_servers.\"docs-search\" ] # remote\nurl = \"https://x\"\n[profiles.fast]\nmodel = \"x\"\n",
    )
    .unwrap();
    let (skills, mcp) = probe::discover(Runtime::Claude, Some(root));
    assert_eq!(skills, ["docx", "pptx"]);
    assert_eq!(mcp, ["atlas", "github"]);
    let (skills, mcp) = probe::discover(Runtime::Codex, Some(root));
    assert_eq!(skills, ["docx", "pptx"]);
    assert_eq!(mcp, ["docs-search", "github"]);
    // Unreadable or absent configuration is empty, never an error.
    std::fs::write(root.join(".claude.json"), "not json").unwrap();
    assert!(probe::discover(Runtime::Claude, Some(root)).1.is_empty());
    assert_eq!(
        probe::discover(Runtime::Pi, Some(root)),
        (Vec::new(), Vec::new())
    );
    assert_eq!(
        probe::discover(Runtime::Codex, None),
        (Vec::new(), Vec::new())
    );
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        probe::discover(Runtime::Codex, Some(empty.path())),
        (Vec::new(), Vec::new())
    );
}

#[test]
fn recycle_history_cannot_be_reinitialized_or_imported() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(!super::worktree::supported(tmp.path()));
    let _scope = super::worktree::TestRelease::new(tmp.path());
    let b = tmp.path().join("worktree-recycle/2/5");
    std::fs::create_dir_all(&b).unwrap();
    let locks = tmp.path().join("worktree-locks");
    std::fs::create_dir(&locks).unwrap();
    let reservation = ferry_protocol::worktree::digest(&serde_json::json!("tree/2/5"));
    std::fs::File::create_new(locks.join(reservation)).unwrap();
    std::fs::write(tmp.path().join("worktree-history"), "protected").unwrap();
    assert!(super::worktree::ordinary(tmp.path(), &b, None).is_err());
    assert!(super::worktree::installation(tmp.path()).is_err());
}

#[test]
fn a_runtime_exit_without_completion_says_how_it_ended_but_not_what_it_printed() {
    #[cfg(windows)]
    let status = <std::process::ExitStatus as std::os::windows::process::ExitStatusExt>::from_raw(
        0xC000_0005,
    );
    #[cfg(unix)]
    let status =
        <std::process::ExitStatus as std::os::unix::process::ExitStatusExt>::from_raw(1 << 8);
    let trace = super::Trace {
        last: "item/completed".into(),
        at: std::time::Instant::now(),
    };
    let tail = b"thread 'main' panicked at C:/Users/secret/token=sk-live-123";
    let message = super::explain_ended(status, &trace, tail).to_string();
    assert!(message.starts_with(super::ENDED), "{message}");
    assert!(
        message.contains("last item/completed 0s earlier"),
        "{message}"
    );
    assert!(message.contains("runtime crashed"), "{message}");
    #[cfg(windows)]
    assert!(message.contains("exit 0xc0000005"), "{message}");
    #[cfg(unix)]
    assert!(message.contains("exit 1"), "{message}");
    assert!(
        !message.contains("secret") && !message.contains("sk-live"),
        "{message}"
    );
    assert_eq!(
        super::stderr_cause(b"Error: 429 Too Many Requests"),
        Some("rate limited")
    );
    assert_eq!(
        super::stderr_cause(b"stream disconnected before completion"),
        Some("network interrupted")
    );
    assert_eq!(super::stderr_cause(b"all good"), None);
}

#[test]
fn effort_reaches_claude_and_codex_only_when_chosen() {
    let mut claude = request(Runtime::Claude);
    let args = |request: &Request| {
        command(request)
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert!(!args(&claude).iter().any(|arg| arg == "--effort"));
    claude.effort = Some("low".into());
    assert!(
        args(&claude)
            .windows(2)
            .any(|pair| pair == ["--effort", "low"])
    );
    claude.effort = Some("minimal".into());
    assert!(validate(&claude).is_err());

    let start = |effort: Option<&str>| {
        let mut request = request(Runtime::Codex);
        request.effort = effort.map(str::to_owned);
        let mut driver = protocol::Protocol::new(request, "effort".into());
        driver.receive(json!({"id":0,"result":{}})).unwrap();
        let step = driver
            .receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
            .unwrap();
        assert_eq!(step.writes[0]["method"], "turn/start");
        step.writes[0]["params"].clone()
    };
    assert!(start(None).get("effort").is_none());
    assert_eq!(start(Some("max"))["effort"], "max");
}

fn codex_goal_fixture(thread: &str) -> serde_json::Value {
    json!({
        "threadId": thread,
        "objective": "Finish the remaining work",
        "status": "budgetLimited",
        "tokensUsed": 1024,
        "tokenBudget": 1024,
        "timeUsedSeconds": 18,
    })
}

#[test]
fn codex_goal_requires_negotiation_and_reads_after_binding() {
    for enabled in [false, true] {
        let mut request = request(Runtime::Codex);
        request.codex_goal = enabled;
        let mut driver = protocol::Protocol::new(request, "goal-read".into());
        let startup = driver.receive(json!({"id":0,"result":{}})).unwrap();
        assert!(
            startup
                .writes
                .iter()
                .all(|rpc| rpc["method"] != "thread/goal/get")
        );
        let bound = driver
            .receive(json!({"id":1,"result":{"thread":{"id":"thread-a"}}}))
            .unwrap();
        assert_eq!(bound.writes[0]["method"], "turn/start");
        assert_eq!(bound.writes.len(), if enabled { 2 } else { 1 });
        if enabled {
            assert_eq!(
                bound.writes[1],
                json!({"id":3,"method":"thread/goal/get","params":{"threadId":"thread-a"}})
            );
            let snapshot = driver
                .receive(json!({"id":3,"result":{"goal":codex_goal_fixture("thread-a")}}))
                .unwrap();
            assert!(matches!(
                snapshot.events.as_slice(),
                [Event::NativeGoal { native_session_id, goal: Some(goal) }]
                if native_session_id == "thread-a"
                    && goal.objective == "Finish the remaining work"
                    && goal.status == NativeGoalStatus::BudgetLimited
                    && goal.tokens_used == 1024
                    && goal.token_budget == Some(1024)
                    && goal.time_used_seconds == 18
            ));
        } else {
            let unsolicited = driver
                .receive(json!({"method":"thread/goal/cleared","params":{"threadId":"thread-a"}}))
                .unwrap();
            assert!(unsolicited.events.is_empty());
        }
    }
}

#[test]
fn codex_goal_response_is_optional_and_only_successful_empty_snapshots_clear() {
    let mut request = request(Runtime::Codex);
    request.codex_goal = true;
    for (message, clears) in [
        (
            json!({"id":3,"error":{"code":-32601,"message":"Method not found"}}),
            false,
        ),
        (json!({"id":3,"result":null}), false),
        (
            json!({"id":3,"result":{"goal":codex_goal_fixture("foreign-thread")}}),
            false,
        ),
        (json!({"id":3,"result":{"goal":null}}), true),
        (json!({"id":3,"result":{}}), true),
    ] {
        let mut driver = codex_with_request(request.clone());
        let step = driver.receive(message).unwrap();
        assert!(step.done.is_none());
        if clears {
            assert!(matches!(
                step.events.as_slice(),
                [Event::NativeGoal { native_session_id, goal: None }]
                    if native_session_id == "thread-a"
            ));
        } else {
            assert!(step.events.is_empty());
        }
    }
}

#[test]
fn codex_goal_notifications_scope_updates_and_supersede_the_initial_read() {
    let mut request = request(Runtime::Codex);
    request.codex_goal = true;
    let mut driver = codex_with_request(request);
    for line in include_str!("fixtures/codex-subagent.jsonl")
        .lines()
        .take(3)
    {
        driver.receive(serde_json::from_str(line).unwrap()).unwrap();
    }

    let goal = codex_goal_fixture("thread-a");
    let mut invalid_counter = goal.clone();
    invalid_counter["tokensUsed"] = json!(-1);
    let mut large_goal = goal.clone();
    large_goal["objective"] = json!("x".repeat(16 * 1024 + 1));
    for params in [
        json!({"threadId":"child","turnId":"turn-b","goal":codex_goal_fixture("child")}),
        json!({"threadId":"thread-a","goal":codex_goal_fixture("child")}),
        json!({"threadId":"thread-a","turnId":"wrong-turn","goal":goal}),
        json!({"threadId":"thread-a","turnId":4,"goal":goal}),
        json!({"threadId":"thread-a","goal":invalid_counter}),
        json!({"threadId":"thread-a","goal":large_goal}),
    ] {
        let step = driver
            .receive(json!({"method":"thread/goal/updated","params":params}))
            .unwrap();
        assert!(step.events.is_empty());
    }

    let updated = driver
        .receive(json!({"method":"thread/goal/updated","params":{
            "threadId":"thread-a","turnId":"turn-a","goal":goal
        }}))
        .unwrap();
    assert!(matches!(
        updated.events.as_slice(),
        [Event::NativeGoal { goal: Some(_), .. }]
    ));
    let stale = driver
        .receive(json!({"id":3,"result":{"goal":null}}))
        .unwrap();
    assert!(stale.events.is_empty());

    let cleared = driver
        .receive(json!({"method":"thread/goal/cleared","params":{"threadId":"thread-a"}}))
        .unwrap();
    assert!(matches!(
        cleared.events.as_slice(),
        [Event::NativeGoal { goal: None, .. }]
    ));
}

#[test]
fn codex_live_output_requires_negotiation_and_strict_v2_notification() {
    for enabled in [false, true] {
        let mut req = request(Runtime::Codex);
        req.live_output = enabled;
        let mut driver = codex_with_request(req);
        let item = json!({"id":"cmd","type":"commandExecution","command":"echo test","status":"inProgress"});
        driver.receive(json!({"method":"item/started","params":{"threadId":"thread-a","turnId":"turn-a","item":item}})).unwrap();
        for params in [
            json!({"threadId":"thread-a","itemId":"cmd","delta":"missing turn\n"}),
            json!({"threadId":"thread-a","turnId":"turn-a","item_id":"cmd","delta":"alias\n"}),
            json!({"threadId":"thread-a","turnId":"turn-a","itemId":"cmd","delta": ["not text"]}),
            json!({"threadId":"thread-a","turnId":"other","itemId":"cmd","delta":"other turn\n"}),
        ] {
            driver
                .receive(json!({"method":"item/commandExecution/outputDelta","params":params}))
                .unwrap();
        }
        assert!(driver.live_output.flush().is_none());
        driver
            .receive(
                json!({"method":"item/commandExecution/outputDelta","params":{
                    "threadId":"thread-a","turnId":"turn-a","itemId":"cmd","delta":"discard unknown boundary\nlive\n"
                }}),
            )
            .unwrap();
        match driver.live_output.flush() {
            Some(Event::ToolOutputs { items }) => {
                assert!(enabled);
                assert_eq!(items[0].text, "live\n");
            }
            None => assert!(!enabled),
            _ => panic!(),
        }
    }
}

/// Recorded from Codex 0.179.0: every line arrives by itself while the command runs.
#[test]
fn codex_recording_shows_each_line_while_the_command_runs() {
    let mut req = request(Runtime::Codex);
    req.live_output = true;
    let mut driver = codex_with_request(req);
    let mut seen = Vec::new();
    for line in include_str!("fixtures/codex-output-delta.jsonl").lines() {
        driver.receive(serde_json::from_str(line).unwrap()).unwrap();
        if let Some(Event::ToolOutputs { items }) = driver.live_output.flush() {
            assert_eq!(items.len(), 1);
            seen.push(items[0].text.clone());
        }
    }
    assert_eq!(seen.len(), 8);
    assert_eq!(seen[0], "line 1 \u{4f60}\n");
    assert!(seen[7].ends_with("line 8 \u{4f60}\n"));
    assert_eq!(seen[7].lines().count(), 8);
}

#[test]
fn codex_final_output_filters_credentials_even_without_live_output() {
    let mut req = request(Runtime::Codex);
    req.live_output_secrets.0.push("provider-credential".into());
    let mut driver = codex_with_request(req);
    let step = driver
        .receive(json!({"method":"item/completed","params":{
            "threadId":"thread-a","turnId":"turn-a","item":{
                "id":"cmd","type":"commandExecution","status":"completed",
                "aggregatedOutput":"provider-\n\ncredential\nlast\n","exitCode":0
            }
        }}))
        .unwrap();
    assert!(step.events.iter().any(|event| matches!(event,
        Event::Tool { output: Some(output), .. } if output.text == "\u{2026}\nlast\n"
    )));
}
