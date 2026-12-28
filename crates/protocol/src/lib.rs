//! Wire contract between the Ferry server and a Ferry runner.
//!
//! Shared by both binaries so a protocol change cannot compile on one side
//! only. No HTTP, database or filesystem dependencies belong here.
//!
//! Two kinds of connection, both WebSocket, both dialled by the runner:
//!
//! * the **control** connection (`/api/runners/connect`) — one per runner, held
//!   open, carrying `Hello`/`Control`/`Report` as JSON text frames and no bulk
//!   data at all;
//! * a **session** connection (`/api/runners/sessions/{session}`) — one per
//!   terminal, transfer or command, opened on demand after the server sends
//!   `Control::OpenSession`. Text frames are `Session` control, binary frames
//!   are payload bytes, unwrapped.
//
// ponytail: one connection per session instead of a multiplexer. No stream
// ids, no flow control, no head-of-line blocking — an ops host runs a handful
// of concurrent sessions. Revisit only if that stops being true.

pub mod agent;
pub mod cluster;
pub mod contribution;
pub mod release;
pub mod resources;
pub mod sandbox;
pub mod terminal_conversation;
pub mod worktree;

use serde::{Deserialize, Serialize};

/// Optional identity for product messages. Raw diagnostics remain in the legacy field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemMessage {
    pub key: String,
    #[serde(default)]
    pub params: std::collections::BTreeMap<String, String>,
}

impl SystemMessage {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            params: Default::default(),
        }
    }
}

/// Protocol revision. Either side refuses a peer that does not match.
pub const VERSION: u32 = 1;

/// How a runner proves who it is. Enrolment and reconnection are separate
/// cases on purpose: a stolen enrolment token must not be usable as a key, and
/// a key must name the host it belongs to so the server can check it against
/// that host's hash alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    /// First connection: a single-use, TTL-limited token from the host page.
    Enroll { token: String },
    /// Every connection after that: the long-lived key from `Welcome`.
    Key { host_id: String, key: String },
}

/// Runner -> server, first frame on the control connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal_v1: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_recycle: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_evidence: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_result_diff: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_status: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_index: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_worktree_search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation_id: Option<String>,
    pub version: u32,
    pub auth: Auth,
    pub hostname: String,
    #[serde(default)]
    pub ip_address: String,
    pub os: String,
    pub arch: String,
    pub agent_version: String,
    #[serde(default)]
    pub managed_updates: bool,
    /// Official service scope; absent on older agents. This is host metadata, not authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation_scope: Option<String>,
    #[serde(default)]
    pub supports_monitor: bool,
    /// Structured CLI execution protocol, not proof of an installed/logged-in CLI.
    #[serde(default)]
    pub supports_agent: bool,
    #[serde(default)]
    pub supports_agent_probe: bool,
    /// Byte forwarding to a loopback port for preview holes.
    #[serde(default)]
    pub supports_forward: bool,
    /// Understands `Control::Settings` and `agent::Request::timezone`.
    #[serde(default)]
    pub supports_timezone: bool,
    /// Per-session child-process timezone for exec, streaming exec and new terminals.
    #[serde(default)]
    pub supports_process_timezone: bool,
    #[serde(default)]
    pub supports_resource_policy: bool,
    /// Agent events carry sub-agent parents, tool output and durations.
    #[serde(default)]
    pub supports_agent_tree: bool,
    /// Understands `agent::Input::Steer` for running turns.
    #[serde(default)]
    pub supports_agent_steer: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_native_questions: bool,
    /// Reports background tasks and keeps a turn open for them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_claude_background: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_live_output: bool,
    /// Can read Codex goals and report changes when the Agent request opts in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_agent_codex_goal: bool,
    /// Accepts sequenced Agent sessions with reattachment after a transport loss.
    #[serde(default)]
    pub supports_agent_reconnect: bool,
    /// Lists and reads the CLIs' own sessions on the host (`SessionKind::NativeSessions`).
    #[serde(default)]
    pub supports_native_sessions: bool,
    /// Understands `Control::ClusterPlan` and can carry it out on this host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_cluster: bool,
    /// The host's own IANA time zone as detected by the runner; empty if unknown.
    #[serde(default)]
    pub timezone: String,
}

/// Runner -> server, first frame on a session connection. The session id is in
/// the URL; this frame is what binds the connection to the runner that was
/// asked to open it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionHello {
    pub version: u32,
    pub host_id: String,
    pub key: String,
}

/// Server -> runner on the control connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Control {
    /// Connection accepted. `key` is present only on enrolment; the runner
    /// stores it and reconnects with it from then on.
    Welcome {
        host_id: String,
        key: Option<String>,
        heartbeat_seconds: u64,
        metrics_seconds: u64,
    },
    /// Open a dedicated session connection back to the server.
    OpenSession {
        session: String,
        kind: SessionKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource_policy: Option<resources::ResourcePolicy>,
    },
    /// Signed catalog; only sent after complete host tasks have drained.
    Update {
        request: String,
        version: String,
        manifest: String,
        signature: String,
    },
    /// Server-side liveness probe; the runner answers `Report::Pong`.
    Ping,
    /// Host settings for processes the runner starts. Sent only to runners that
    /// announced `supports_timezone`: older runners reject unknown frames.
    /// `timezone: None` keeps the host's own time zone.
    Settings {
        timezone: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource_policy: Option<resources::ResourcePolicy>,
    },
    /// What this host of a Ferry cluster has to run, only for runners that
    /// announced `supports_cluster`. Answered by `Report::ClusterStatus`;
    /// repeating the current plan just asks for that answer.
    ClusterPlan { plan: Box<cluster::Plan> },
    /// Refused for good: wrong protocol version, bad token, unknown key. The
    /// runner reports this and stops rather than retrying forever.
    Rejected { reason: String },
}

/// Runner -> server on the control connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Report {
    Pong,
    UpdateHealth {
        version: String,
        failed_version: Option<String>,
        /// Why activating `failed_version` failed (`code[:detail]`, e.g.
        /// `timeout:60`, `exit:1`). Absent from older runners.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failed_reason: Option<String>,
    },
    UpdateFailed {
        request: String,
        error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<SystemMessage>,
    },
    /// Periodic host facts for the dashboard. Doubles as the runner's own
    /// heartbeat: silence in this direction is what makes the server hang up.
    Metrics {
        load1: f64,
        #[serde(default)]
        cpu_percent: f64,
        memory_used: u64,
        memory_total: u64,
        disk_used: u64,
        disk_total: u64,
    },
    /// The runner could not dial the session it was asked for, so the server
    /// can fail the waiting request instead of timing out.
    SessionFailed {
        session: String,
        error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<SystemMessage>,
    },
    /// Sent only on a connection that delivered a `Control::ClusterPlan`,
    /// which is how a server shows that it knows this frame.
    ClusterStatus {
        status: cluster::Status,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskUsage {
    pub name: String,
    pub mount: String,
    pub total: u64,
    pub used: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkUsage {
    pub name: String,
    pub received: u64,
    pub transmitted: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostMonitor {
    pub cpu_percent: f64,
    pub load1: f64,
    pub memory_used: u64,
    pub memory_total: u64,
    pub disks: Vec<DiskUsage>,
    pub networks: Vec<NetworkUsage>,
}

/// What a dedicated session connection carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Interactive pty for xterm.js.
    Terminal,
    /// Server -> runner file write.
    Upload,
    /// Runner -> server file read.
    Download,
    /// One-shot command with captured output.
    Exec,
    /// Directory listing and deletion: metadata only, no bulk data.
    Files,
    Monitor,
    Agent,
    AgentProbe,
    AgentWorktree,
    /// Raw bytes between the server and a loopback port on the runner host.
    Forward,
    /// Read-only listing and reading of the CLIs' own sessions.
    NativeSessions,
    TerminalConversation,
}

/// One directory entry. Mirrors the server's `channel::DirEntry`, which cannot
/// live here because it belongs to the channel abstraction rather than the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// "file" | "directory" | "symlink"
    pub kind: String,
    pub size: u64,
    pub mode: u32,
    pub modified_at: i64,
}

/// Framing inside a session connection. Control frames are JSON text frames;
/// payload bytes travel as binary frames, unwrapped.
///
/// The server opens with exactly one request frame and the runner answers it.
/// `Failed` may replace any answer, and is the only error shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Session {
    AgentWorktree(worktree::Request),
    AgentWorktreeResult(#[serde(deserialize_with = "worktree::response")] worktree::Response),
    ExecutionCheck(worktree::Check),
    ExecutionPermit(worktree::Permit),
    // ---- server -> runner requests
    TerminalStart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
        cols: u16,
        rows: u16,
    },
    TerminalResize {
        cols: u16,
        rows: u16,
    },
    ExecStart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
        command: String,
        timeout_seconds: u64,
    },
    /// Additive streaming command protocol; legacy ExecStart remains unchanged.
    ExecStreamStart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
        command: String,
        timeout_seconds: u64,
    },
    ExecCancel,
    /// Additive Agent protocol; only sent to a runner advertising support.
    AgentStart {
        request: agent::Request,
    },
    AgentStartRecoverable {
        execution: String,
        request: agent::Request,
    },
    AgentAttach {
        execution: String,
        after: u64,
    },
    AgentAttached {
        input_ack: u64,
    },
    AgentInputSequenced {
        sequence: u64,
        input: agent::Input,
    },
    AgentInputAck {
        sequence: u64,
    },
    AgentEventSequenced {
        sequence: u64,
        event: agent::Event,
    },
    AgentEventAck {
        sequence: u64,
    },
    AgentFailureSequenced {
        sequence: u64,
        error: String,
    },
    AgentProbe {
        runtime: agent::Runtime,
        cwd: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<agent::Binding>,
    },
    AgentProbeResult {
        status: agent::Probe,
    },
    /// Answered by `NativeSessionsResult`, newest first, at most `limit`.
    NativeSessions {
        runtime: agent::Runtime,
        limit: u32,
    },
    NativeSessionsResult {
        sessions: Vec<agent::NativeSession>,
    },
    /// Answered by `NativeTranscriptResult`.
    NativeTranscript {
        runtime: agent::Runtime,
        session_id: String,
    },
    NativeTranscriptResult {
        transcript: agent::NativeTranscript,
    },
    AgentInput {
        input: agent::Input,
    },
    AgentEvent {
        event: agent::Event,
    },
    ExecOutput {
        stream: String,
        data: Vec<u8>,
    },
    ExecExit {
        code: i32,
    },
    /// Download: the runner answers `FileMeta`, then binary frames, then `Eof`.
    ReadFile {
        path: String,
    },
    /// Upload: the server then sends binary frames and `Eof`; the runner
    /// answers `Done`.
    WriteFile {
        path: String,
        mode: u32,
    },
    ListDir {
        path: String,
    },
    Monitor,
    MonitorResult {
        metrics: HostMonitor,
    },
    CreateFile {
        path: String,
    },
    CreateDir {
        path: String,
    },
    DeleteFile {
        path: String,
    },
    /// Forward: the runner connects to its own loopback `port` and answers
    /// `ForwardReady`; binary frames then carry the TCP bytes both ways.
    ForwardStart {
        port: u16,
        /// Empty: the Runner's own loopback. Otherwise an IP or host name the
        /// Runner resolves and accepts only on loopback/private networks.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        host: String,
    },

    // ---- runner -> server answers
    FileMeta {
        size: u64,
        mode: u32,
        modified_at: i64,
    },
    DirEntries {
        entries: Vec<Entry>,
    },
    /// Captured output rather than binary frames: it is bounded by the runner,
    /// and stdout and stderr have to stay apart.
    ExecDone {
        code: i32,
        stdout: String,
        stderr: String,
    },
    /// The loopback connection is open; payload follows as binary frames.
    ForwardReady,
    /// The request is finished and nothing more follows.
    Done,
    /// End of a byte stream, in whichever direction it was flowing.
    Eof,
    Failed {
        error: String,
    },
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_failure_identity_is_optional_and_legacy_readers_keep_the_reason() {
        let legacy = r#"{"type":"session_failed","session":"s","error":"provider 原文"}"#;
        let old: super::Report = serde_json::from_str(legacy).unwrap();
        assert!(matches!(
            old,
            super::Report::SessionFailed { message: None, .. }
        ));
        let new = super::Report::SessionFailed {
            session: "s".into(),
            error: "代理正在准备升级".into(),
            message: Some(super::SystemMessage::new("runnerExtra.preparingUpgrade")),
        };
        let encoded = serde_json::to_string(&new).unwrap();
        assert!(
            matches!(serde_json::from_str::<super::Report>(&encoded).unwrap(),
            super::Report::SessionFailed { message: Some(message), .. } if message.key == "runnerExtra.preparingUpgrade")
        );
        #[derive(serde::Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyReport {
            SessionFailed { session: String, error: String },
        }
        let LegacyReport::SessionFailed { session, error } =
            serde_json::from_str::<LegacyReport>(&encoded).unwrap();
        assert_eq!(session, "s");
        assert_eq!(error, "代理正在准备升级");
        assert!(!serde_json::to_string(&old).unwrap().contains("message"));
    }

    #[test]
    fn a_rollback_reason_is_optional_on_the_wire_in_both_directions() {
        // An older runner never sends a reason.
        let legacy =
            r#"{"type":"update_health","version":"0.8.1-alpha","failed_version":"0.9.0-alpha"}"#;
        assert!(matches!(
            serde_json::from_str::<super::Report>(legacy).unwrap(),
            super::Report::UpdateHealth {
                failed_reason: None,
                ..
            }
        ));
        // Without a reason nothing new is written, so older servers read the same frame.
        let plain = super::Report::UpdateHealth {
            version: "0.9.0-alpha".into(),
            failed_version: None,
            failed_reason: None,
        };
        assert!(
            !serde_json::to_string(&plain)
                .unwrap()
                .contains("failed_reason")
        );
        let reported = super::Report::UpdateHealth {
            version: "0.8.1-alpha".into(),
            failed_version: Some("0.9.0-alpha".into()),
            failed_reason: Some("timeout:60".into()),
        };
        let encoded = serde_json::to_string(&reported).unwrap();
        assert!(matches!(
            serde_json::from_str::<super::Report>(&encoded).unwrap(),
            super::Report::UpdateHealth { failed_reason: Some(reason), .. } if reason == "timeout:60"
        ));
        // A server that predates the field still accepts the frame.
        #[derive(serde::Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OlderReport {
            UpdateHealth {
                version: String,
                failed_version: Option<String>,
            },
        }
        let OlderReport::UpdateHealth {
            version,
            failed_version,
        } = serde_json::from_str::<OlderReport>(&encoded).unwrap();
        assert_eq!(version, "0.8.1-alpha");
        assert_eq!(failed_version.as_deref(), Some("0.9.0-alpha"));
    }

    use super::*;

    /// The frames both binaries actually have to agree on, through the exact
    /// encoding the wire uses. A renamed field or a changed tag fails here
    /// rather than at 2am against a runner that is already deployed.
    #[test]
    fn hello_without_tree_flags_defaults_false() {
        let legacy = r#"{"version":1,"auth":{"type":"enroll","token":"t"},"hostname":"h",
            "ip_address":"","os":"linux","arch":"x86_64","agent_version":"0.1.0"}"#;
        let hello: super::Hello = serde_json::from_str(legacy).unwrap();
        assert!(!hello.supports_agent_worktree && hello.installation_id.is_none());
        let old = serde_json::to_value(&hello).unwrap();
        assert!(!hello.supports_agent_worktree_recycle);
        assert!(!hello.supports_agent_worktree_evidence);
        assert!(!hello.supports_agent_worktree_index);
        assert!(old.get("supports_agent_worktree_index").is_none());
        assert!(old.get("supports_agent_worktree_evidence").is_none());
        assert!(old.get("supports_agent_worktree_recycle").is_none());
        assert!(
            old.get("supports_agent_worktree").is_none() && old.get("installation_id").is_none()
        );
        assert!(
            !hello.supports_agent_tree
                && !hello.supports_agent_steer
                && !hello.supports_native_questions
                && !hello.supports_agent_reconnect
                && !hello.supports_cluster
        );
        assert!(old.get("supports_native_questions").is_none());
    }

    #[test]
    fn claude_background_control_hello_is_compatible_in_both_directions() {
        let legacy = r#"{"version":1,"auth":{"type":"enroll","token":"fixture"},
            "hostname":"host","os":"linux","arch":"x86_64","agent_version":"fixture"}"#;
        let mut control: Hello = serde_json::from_str(legacy).unwrap();
        assert!(!control.supports_claude_background);
        assert!(
            serde_json::to_value(&control)
                .unwrap()
                .get("supports_claude_background")
                .is_none()
        );
        control.supports_claude_background = true;
        let serialized = serde_json::to_value(&control).unwrap();
        let accepted_by_old_server: Hello = serde_json::from_value(serialized.clone()).unwrap();
        assert_eq!(accepted_by_old_server.hostname, "host");
        assert!(
            serde_json::from_value::<Hello>(serialized)
                .unwrap()
                .supports_claude_background
        );
    }

    #[test]
    fn frames_survive_a_round_trip() {
        let hello = Hello {
            terminal_v1: false,
            supports_agent_worktree: false,
            supports_agent_worktree_recycle: true,
            supports_agent_worktree_evidence: true,
            supports_agent_worktree_result_diff: true,
            supports_agent_worktree_status: true,
            supports_agent_worktree_index: true,
            supports_agent_worktree_search: true,
            installation_id: None,
            version: VERSION,
            auth: Auth::Enroll {
                token: "7f3a".into(),
            },
            hostname: "web-01".into(),
            ip_address: "192.168.0.10".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            agent_version: "0.1.0".into(),
            managed_updates: false,
            installation_scope: None,
            supports_monitor: true,
            supports_agent: true,
            supports_agent_probe: false,
            supports_forward: true,
            supports_timezone: true,
            supports_process_timezone: false,
            supports_resource_policy: true,
            supports_agent_tree: false,
            supports_agent_steer: false,
            supports_native_questions: false,
            supports_claude_background: false,
            supports_agent_live_output: false,
            supports_agent_codex_goal: false,
            supports_agent_reconnect: false,
            supports_native_sessions: false,
            supports_cluster: false,
            timezone: "Asia/Shanghai".into(),
        };
        let text = serde_json::to_string(&hello).unwrap();
        assert!(text.contains(r#""type":"enroll""#), "{text}");
        assert!(!text.contains("terminal_v1"));
        let back: Hello = serde_json::from_str(&text).unwrap();
        assert!(!back.terminal_v1);
        assert!(matches!(back.auth, Auth::Enroll { token } if token == "7f3a"));
        assert_eq!(back.ip_address, "192.168.0.10");
        assert!(back.supports_monitor);
        assert!(back.supports_agent_worktree_recycle);
        assert!(back.supports_agent_worktree_evidence);
        assert!(back.supports_agent_worktree_index);
        assert!(back.supports_agent);
        let mut legacy: serde_json::Value = serde_json::from_str(&text).unwrap();
        legacy.as_object_mut().unwrap().remove("ip_address");
        legacy.as_object_mut().unwrap().remove("supports_monitor");
        legacy.as_object_mut().unwrap().remove("supports_agent");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("supports_agent_probe");
        legacy.as_object_mut().unwrap().remove("supports_forward");
        assert_eq!(back.timezone, "Asia/Shanghai");
        assert!(back.supports_timezone);
        legacy.as_object_mut().unwrap().remove("supports_timezone");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("supports_process_timezone");
        legacy.as_object_mut().unwrap().remove("timezone");
        let old: Hello = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!old.supports_timezone);
        assert!(!old.supports_process_timezone);
        assert_eq!(old.timezone, "");
        assert!(
            !serde_json::from_value::<Hello>(legacy.clone())
                .unwrap()
                .supports_forward
        );
        assert!(
            !serde_json::from_value::<Hello>(legacy.clone())
                .unwrap()
                .supports_agent_probe
        );
        assert!(
            !serde_json::from_value::<Hello>(legacy.clone())
                .unwrap()
                .supports_agent
        );
        assert!(
            !serde_json::from_value::<Hello>(legacy.clone())
                .unwrap()
                .supports_monitor
        );
        assert_eq!(
            serde_json::from_value::<Hello>(legacy).unwrap().ip_address,
            ""
        );

        for frame in [
            Control::Welcome {
                host_id: "h1".into(),
                key: Some("k".into()),
                heartbeat_seconds: 20,
                metrics_seconds: 30,
            },
            Control::OpenSession {
                resource_policy: None,
                session: "a1b2".into(),
                kind: SessionKind::Terminal,
            },
            Control::OpenSession {
                resource_policy: None,
                session: "a1b3".into(),
                kind: SessionKind::Forward,
            },
            Control::Ping,
            Control::Settings {
                resource_policy: None,
                timezone: Some("Asia/Shanghai".into()),
            },
            Control::Settings {
                timezone: None,
                resource_policy: None,
            },
            Control::Rejected {
                reason: "版本不匹配".into(),
            },
        ] {
            let text = serde_json::to_string(&frame).unwrap();
            serde_json::from_str::<Control>(&text).unwrap();
        }

        for frame in [
            Report::Pong,
            Report::Metrics {
                load1: 0.5,
                cpu_percent: 12.5,
                memory_used: 1,
                memory_total: 2,
                disk_used: 3,
                disk_total: 4,
            },
            Report::SessionFailed {
                session: "a1b2".into(),
                error: "拨号失败".into(),
                message: None,
            },
            Report::ClusterStatus {
                status: Default::default(),
            },
        ] {
            let text = serde_json::to_string(&frame).unwrap();
            serde_json::from_str::<Report>(&text).unwrap();
        }

        // A loopback forward keeps the old wire form; old frames still parse.
        assert_eq!(
            serde_json::to_string(&Session::ForwardStart {
                port: 1,
                host: String::new()
            })
            .unwrap(),
            r#"{"type":"forward_start","port":1}"#
        );
        assert!(matches!(
            serde_json::from_str::<Session>(r#"{"type":"forward_start","port":1}"#).unwrap(),
            Session::ForwardStart { port: 1, host } if host.is_empty()
        ));
        for frame in [
            Session::TerminalStart {
                cols: 120,
                rows: 40,
                timezone: None,
            },
            Session::TerminalResize { cols: 80, rows: 24 },
            Session::ForwardStart {
                port: 5173,
                host: String::new(),
            },
            Session::ForwardStart {
                port: 8080,
                host: "192.168.1.20".into(),
            },
            Session::ForwardReady,
            Session::ExecStart {
                command: "echo hi".into(),
                timeout_seconds: 15,
                timezone: None,
            },
            Session::ReadFile {
                path: "/etc/hosts".into(),
            },
            Session::WriteFile {
                path: "/tmp/x".into(),
                mode: 0o644,
            },
            Session::ListDir {
                path: "/etc".into(),
            },
            Session::DeleteFile {
                path: "/tmp/x".into(),
            },
            Session::FileMeta {
                size: 10,
                mode: 0o644,
                modified_at: 1,
            },
            Session::DirEntries {
                entries: vec![Entry {
                    name: "hosts".into(),
                    kind: "file".into(),
                    size: 10,
                    mode: 0o644,
                    modified_at: 1,
                }],
            },
            Session::ExecDone {
                code: 2,
                stdout: "out".into(),
                stderr: "err".into(),
            },
            Session::Done,
            Session::Eof,
            Session::Failed { error: "no".into() },
            Session::AgentStart {
                request: agent::Request {
                    execution: None,
                    resource_policy: None,
                    binding: None,
                    runtime: agent::Runtime::Codex,
                    cwd: "/tmp/agent".into(),
                    prompt: "hello".into(),
                    model: None,
                    native_session_id: Some("native-a".into()),
                    permission: agent::Permission::OnRequest,
                    timeout_seconds: 60,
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
                },
            },
            Session::AgentInput {
                input: agent::Input::Cancel,
            },
            Session::AgentInput {
                input: agent::Input::Decision {
                    request_id: "a:1".into(),
                    allow: false,
                },
            },
            Session::AgentEvent {
                event: agent::Event::Approval {
                    parent_item_id: None,
                    request_id: "a:1".into(),
                    tool: "Write".into(),
                    input: serde_json::json!({"path":"a.txt"}),
                },
            },
            Session::AgentEvent {
                event: agent::Event::Finished {
                    outcome: agent::Outcome::TimedOut,
                    usage: Some(agent::Usage {
                        input_tokens: 5,
                        output_tokens: 2,
                        ..Default::default()
                    }),
                    cause: None,
                    resets_at: None,
                },
            },
        ] {
            let text = serde_json::to_string(&frame).unwrap();
            let restored = serde_json::from_str::<Session>(&text).unwrap();
            assert_eq!(
                serde_json::to_value(restored).unwrap(),
                serde_json::to_value(frame).unwrap()
            );
        }
    }

    /// An unknown frame must not deserialize into the wrong arm: that is how a
    /// version skew turns into silent misbehaviour instead of a clean refusal.
    #[test]
    fn agent_probe_accepts_legacy_frames_without_an_execution_binding() {
        let frame: Session =
            serde_json::from_str(r#"{"type":"agent_probe","runtime":"codex","cwd":""}"#).unwrap();
        assert!(matches!(
            frame,
            Session::AgentProbe {
                workspace: None,
                binding: None,
                ..
            }
        ));
        let wire = serde_json::to_value(frame).unwrap();
        assert!(wire.get("binding").is_none());
    }

    #[test]
    fn an_unknown_frame_is_an_error_not_a_guess() {
        assert!(serde_json::from_str::<Control>(r#"{"type":"teleport"}"#).is_err());
        assert!(serde_json::from_str::<Session>(r#"{"type":"exec_done"}"#).is_err());
        assert!(serde_json::from_str::<SessionKind>(r#""vnc""#).is_err());
    }

    /// The session key frame must not be satisfiable by an enrolment token, and
    /// vice versa — the two auth paths stay distinct on the wire.
    #[test]
    fn the_two_auth_paths_do_not_overlap() {
        let enroll = serde_json::to_string(&Auth::Enroll { token: "t".into() }).unwrap();
        let key = serde_json::to_string(&Auth::Key {
            host_id: "h".into(),
            key: "k".into(),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_str::<Auth>(&enroll).unwrap(),
            Auth::Enroll { .. }
        ));
        assert!(matches!(
            serde_json::from_str::<Auth>(&key).unwrap(),
            Auth::Key { .. }
        ));
        // A token with no host_id cannot be read as a key.
        assert!(serde_json::from_str::<Auth>(r#"{"type":"key","key":"k"}"#).is_err());
    }

    /// Agent requests are `deny_unknown_fields`: an unset time zone must not
    /// appear on the wire, so older runners keep accepting them.
    #[test]
    fn agent_request_time_zone_is_optional_on_the_wire() {
        let request = agent::Request {
            execution: None,
            resource_policy: None,
            binding: None,
            runtime: agent::Runtime::Codex,
            cwd: "/tmp".into(),
            prompt: "p".into(),
            model: None,
            native_session_id: None,
            permission: agent::Permission::ReadOnly,
            timeout_seconds: 5,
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
        };
        let text = serde_json::to_string(&request).unwrap();
        assert!(!text.contains("timezone"), "{text}");
        assert!(!text.contains("execution"), "{text}");
        assert!(!text.contains("native_questions"), "{text}");
        assert!(!text.contains("codex_goal"), "{text}");
        assert!(!text.contains("claude_background"), "{text}");
        assert!(
            serde_json::from_str::<agent::Request>(&text)
                .unwrap()
                .timezone
                .is_none()
        );
        let zoned = agent::Request {
            timezone: Some("Europe/Berlin".into()),
            native_questions: true,
            ..request
        };
        let back: agent::Request =
            serde_json::from_str(&serde_json::to_string(&zoned).unwrap()).unwrap();
        assert_eq!(back.timezone.as_deref(), Some("Europe/Berlin"));
        assert!(back.native_questions);
    }
}

#[cfg(test)]
mod process_timezone_tests {
    #[test]
    fn per_process_timezone_is_additive_and_survives_round_trip() {
        for value in [
            serde_json::json!({"type":"exec_start","command":"date","timeout_seconds":1}),
            serde_json::json!({"type":"exec_stream_start","command":"date","timeout_seconds":1}),
            serde_json::json!({"type":"terminal_start","cols":80,"rows":24}),
        ] {
            let legacy: super::Session = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(legacy).unwrap(), value);
            let mut scoped = value;
            scoped["timezone"] = serde_json::json!("Asia/Kuala_Lumpur");
            let frame: super::Session = serde_json::from_value(scoped.clone()).unwrap();
            assert_eq!(serde_json::to_value(frame).unwrap(), scoped);
        }
    }
}
