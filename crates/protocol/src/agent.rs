//! Agent execution contract. Native session ids belong to one host/user/workdir;
//! the server must verify that binding before issuing a resumed request.
pub mod output_filter;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Native lines can echo JSON tool results as escaped MCP text. Keep room for
/// that envelope without allocating a whole turn's output in one message.
pub const MAX_NATIVE_LINE_BYTES: usize = 32 * 1024 * 1024;
/// Both peers account cumulative output with the same budget.
pub const MAX_TURN_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;
/// Normalized events leave framing headroom under the cluster's 16 MiB cap.
pub const MAX_EVENT_BYTES: usize = 12 * 1024 * 1024;
/// Includes JSON-RPC/HTTP envelopes around the API's bounded request body.
pub const MAX_PLATFORM_CALL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    Codex,
    Claude,
    Gemini,
    Qwen,
    Opencode,
    Pi,
    Dsh,
    /// Kimi Code (`@moonshot-ai/kimi-code`), not the legacy Python kimi-cli.
    Kimi,
    Grok,
    Copilot,
    Codebuddy,
}
impl Runtime {
    /// Upstream wire formats this CLI can be pointed at directly. Empty means the CLI
    /// only uses its own login/configuration; Ferry never converts formats.
    pub fn provider_formats(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["anthropic"],
            Self::Codex => &["openai_responses"],
            Self::Gemini => &["gemini"],
            Self::Qwen => &["openai_chat"],
            Self::Grok => &["openai_responses", "openai_chat"],
            Self::Opencode | Self::Pi | Self::Kimi => {
                &["openai_chat", "openai_responses", "anthropic", "gemini"]
            }
            Self::Dsh | Self::Copilot | Self::Codebuddy => &[],
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "gemini" => Some(Self::Gemini),
            "qwen" => Some(Self::Qwen),
            "opencode" => Some(Self::Opencode),
            "pi" => Some(Self::Pi),
            "dsh" => Some(Self::Dsh),
            "kimi" => Some(Self::Kimi),
            "grok" => Some(Self::Grok),
            "copilot" => Some(Self::Copilot),
            "codebuddy" => Some(Self::Codebuddy),
            _ => None,
        }
    }
}

/// A CLI's own session found on a Runner host, newest first in a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeSession {
    /// The id the CLI resumes it by (Claude session id, Codex thread id).
    pub id: String,
    /// The CLI's own title, else the first user message, shortened.
    pub title: String,
    /// The directory the session worked in.
    pub cwd: String,
    /// Last change, Unix milliseconds.
    pub updated_at: i64,
}

/// One message of a native session, as plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeMessage {
    /// "user" | "assistant"
    pub role: String,
    pub text: String,
    /// Unix milliseconds; 0 when the record has no time.
    pub at: i64,
}

/// A native session's conversation, newest messages kept when it is long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeTranscript {
    pub session: NativeSession,
    pub messages: Vec<NativeMessage>,
    /// Older messages were left out.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Probe {
    /// This Runner can transport per-turn platform tool calls and results.
    #[serde(default)]
    pub platform_tools: bool,
    pub runtime: Runtime,
    pub execution_user: String,
    #[serde(default)]
    pub execution_identity: String,
    pub executable: Option<String>,
    pub version: Option<String>,
    /// Model identifiers from this execution user's native CLI catalog only.
    #[serde(default)]
    pub models: Vec<String>,
    /// logged_in / logged_out / unknown; presence never proves authentication.
    pub authentication: String,
    pub directory_exists: bool,
    /// missing / failed / none. Native diagnostics never cross the wire.
    pub error: Option<String>,
    #[serde(default)]
    pub canonical_directory: Option<String>,
    /// This Runner can run a turn that writes only inside its working directory
    /// (`Request::write_workdir`). Absent on older Runners.
    #[serde(default)]
    pub write_workdir: bool,
    /// File-production tools this execution user has (python modules, office
    /// tools, ffmpeg, CLI skills...), as short descriptions. Never installed by Ferry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_tools: Vec<String>,
    /// Skill names installed for this runtime and execution user (names only,
    /// never contents). Absent on older Runners.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// MCP server names configured for this runtime (names only, never
    /// commands, URLs or secrets). Absent on older Runners.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<String>,
    /// This Runner and CLI apply `Request::effort`. Absent on older Runners.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort: bool,
    /// Reasoning efforts the native catalog lists per model. A model without
    /// an entry is unknown, not unsupported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_efforts: Vec<ModelEfforts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEfforts {
    pub id: String,
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Whether `value` can be a reasoning effort of this CLI. Codex models name
/// their own levels, so only the form is checked.
pub fn valid_effort(runtime: Runtime, value: &str) -> bool {
    match runtime {
        Runtime::Claude => CLAUDE_EFFORTS.contains(&value),
        Runtime::Codex => {
            (1..=32).contains(&value.len())
                && value
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub execution_user: String,
    pub execution_identity: String,
    pub canonical_directory: String,
    pub executable: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadOnly,
    OnRequest,
}

/// A custom upstream for one execution. The Runner writes it into an isolated
/// configuration home; the key travels only in the child's environment.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// Server-issued model profile id; selects the isolated configuration home.
    pub key: String,
    /// One of `Runtime::provider_formats`.
    pub format: String,
    pub base_url: String,
    pub api_key: String,
    /// Catalog written into CLIs that need declared models.
    #[serde(default)]
    pub models: Vec<String>,
    /// Per-CLI options (model roles, reasoning effort, context window, headers...).
    #[serde(default)]
    pub options: Value,
}
impl std::fmt::Debug for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Provider")
            .field("key", &self.key)
            .field("format", &self.format)
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeBackground {
    Human,
    Unattended,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OutputSecrets(pub Vec<String>);

impl OutputSecrets {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }
}

impl std::fmt::Debug for OutputSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputSecrets").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Sent only to Runners advertising support in the control handshake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_background: Option<ClaudeBackground>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live_output: bool,
    #[serde(default, skip_serializing_if = "OutputSecrets::is_empty")]
    pub live_output_secrets: OutputSecrets,
    /// Server opt-in for Codex goal reads and events, sent only to capable Runners.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex_goal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<crate::worktree::Execution>,
    /// Authoritative platform quotas. Missing values mean unlimited; legacy timeout is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_policy: Option<crate::resources::ResourcePolicy>,
    #[serde(default)]
    pub binding: Option<Binding>,
    pub runtime: Runtime,
    pub cwd: String,
    pub prompt: String,
    /// None inherits the native runtime's configured model, without a fallback.
    pub model: Option<String>,
    pub native_session_id: Option<String>,
    pub permission: Permission,
    pub timeout_seconds: u64,
    #[serde(default)]
    pub platform_tools: bool,
    /// None keeps the CLI's own login and configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// IANA time zone the model requires for this execution; overrides the
    /// runner's setting. Absent for older servers and models without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Enable native questions only for a turn with an eligible human owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_questions: bool,
    /// Unattended file production: with `Permission::ReadOnly`, the CLI may
    /// write only inside `cwd` (OS sandbox for Codex, path-scoped edit tools for
    /// Claude) and is never asked for approval. Sent only to Runners whose probe
    /// reports `write_workdir`; other runtimes are refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub write_workdir: bool,
    /// Reasoning effort of this turn; None keeps the CLI's own. Sent only to
    /// Runners whose probe reports `effort`: older ones reject unknown fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    PlatformResult {
        request_id: String,
        result: Value,
    },
    Cancel,
    /// The token is scoped to this invocation; no session-wide grants.
    Decision {
        request_id: String,
        allow: bool,
    },
    QuestionAnswer {
        request_id: String,
        answers: Vec<QuestionAnswer>,
    },
    /// A message for the running turn. Sent only to Runners advertising
    /// `supports_agent_steer`: older Runners reject unknown inputs.
    Steer {
        text: String,
    },
}

/// Claude's questions as shown in Ferry's question card. Choices use their
/// position in the original question so labels never have to act as IDs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeQuestions {
    pub questions: Vec<NativeQuestion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeQuestion {
    pub header: String,
    pub question: String,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
    pub options: Vec<NativeQuestionOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeQuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    #[serde(default)]
    pub options: Vec<usize>,
    #[serde(default)]
    pub text: String,
}

impl NativeQuestions {
    pub fn valid(&self) -> bool {
        let bounded = |s: &str, limit| {
            !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= limit
        };
        let mut keys = std::collections::HashSet::new();
        (1..=6).contains(&self.questions.len())
            && self.questions.iter().all(|q| {
                bounded(&q.header, 120)
                    && bounded(&q.question, 2048)
                    && keys.insert(&q.question)
                    && q.options.len() <= 6
                    && q.options
                        .iter()
                        .all(|o| bounded(&o.label, 160) && o.description.len() <= 2048)
            })
            && serde_json::to_vec(self).is_ok_and(|data| data.len() <= 24 * 1024)
    }

    pub fn valid_answers(&self, answers: &[QuestionAnswer]) -> bool {
        self.questions.len() == answers.len()
            && answers
                .iter()
                .any(|a| !a.options.is_empty() || !a.text.trim().is_empty())
            && self.questions.iter().zip(answers).all(|(q, a)| {
                a.text.len() <= 4096
                    && !a.text.contains('\0')
                    && (q.multi_select || a.options.len() <= 1)
                    && a.options.len() <= q.options.len()
                    && a.options.iter().enumerate().all(|(i, &option)| {
                        option < q.options.len() && !a.options[..i].contains(&option)
                    })
            })
    }
}

/// What a finished tool produced, already clipped by the Runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub text: String,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Cancelled,
    TimedOut,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCause {
    ContextTooLong,
    UsageLimit,
    RateLimited,
    Overloaded,
    Network,
    ServerError,
    BadRequest,
    Sandbox,
    SignInRequired,
    OrganisationDenied,
    GatewayDenied,
    SubagentError,
    UpstreamError,
    CliBusy,
    CliRequestFailed,
    PromptUnconfirmed,
    HandshakeTimeout,
    /// The requested native session was rejected as missing before prompt delivery.
    NativeSessionMissing,
    /// Unrecognized, including values added by newer Runners.
    #[serde(other)]
    Unknown,
}

impl FailureCause {
    pub fn key(self) -> &'static str {
        match self {
            Self::ContextTooLong => "context_too_long",
            Self::UsageLimit => "usage_limit",
            Self::RateLimited => "rate_limited",
            Self::Overloaded => "overloaded",
            Self::Network => "network",
            Self::ServerError => "server_error",
            Self::BadRequest => "bad_request",
            Self::Sandbox => "sandbox",
            Self::SignInRequired => "sign_in_required",
            Self::OrganisationDenied => "organisation_denied",
            Self::GatewayDenied => "gateway_denied",
            Self::SubagentError => "subagent_error",
            Self::UpstreamError => "upstream_error",
            Self::CliBusy => "cli_busy",
            Self::CliRequestFailed => "cli_request_failed",
            Self::PromptUnconfirmed => "prompt_unconfirmed",
            Self::HandshakeTimeout => "handshake_timeout",
            Self::NativeSessionMissing => "native_session_missing",
            Self::Unknown => "unknown",
        }
    }

    /// Whether running the same request again can succeed.
    pub fn transient(self) -> bool {
        matches!(
            self,
            Self::RateLimited
                | Self::Overloaded
                | Self::Network
                | Self::ServerError
                | Self::Unknown
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Prompt tokens served from the provider's cache. Absent when the runtime
    /// did not report it, which is not the same as zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Prompt tokens written to the provider's cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Prompt size of the last model request: how full the session's context
    /// is, used to decide when continuing it costs more than starting fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// How much context the model that answered can hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundState {
    Running,
    Finished,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Background {
    pub state: BackgroundState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeGoalStatus {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeGoal {
    pub objective: String,
    pub status: NativeGoalStatus,
    pub tokens_used: u64,
    pub token_budget: Option<u64>,
    pub time_used_seconds: u64,
}

impl NativeGoal {
    pub fn valid(&self) -> bool {
        self.objective.len() <= 16 * 1024
            && !self.objective.trim().is_empty()
            && i64::try_from(self.tokens_used).is_ok()
            && self
                .token_budget
                .is_none_or(|budget| i64::try_from(budget).is_ok())
            && i64::try_from(self.time_used_seconds).is_ok()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Only emitted for negotiated Codex turns. None explicitly clears the goal.
    NativeGoal {
        native_session_id: String,
        goal: Option<NativeGoal>,
    },
    ToolOutputs {
        items: Vec<ToolOutputTail>,
    },
    PlatformCall {
        request_id: String,
        name: String,
        arguments: Value,
    },
    PlatformResult {
        request_id: String,
        result: Value,
        /// What was asked (tool, method, path; never a body), for a readable
        /// execution history. Server-created only, so older peers never see it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<Value>,
    },
    Session {
        native_session_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        live_output: bool,
    },
    /// Deltas append; a final replacement is authoritative for this item only.
    Text {
        item_id: String,
        text: String,
        replace: bool,
        /// The sub-agent tool item this text belongs to; None on the main thread.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<String>,
    },
    Tool {
        item_id: String,
        name: String,
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<Background>,
        /// Native tool arguments, when supplied by the runtime.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        /// The sub-agent tool item this step belongs to; None on the main thread.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<ToolOutput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// An answer was delivered and the CLI is waiting for its background tasks.
    /// Only sent when Request::claude_background is present.
    BackgroundWaiting {
        waiting: bool,
        count: usize,
    },
    Approval {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<String>,
        request_id: String,
        tool: String,
        input: Value,
    },
    /// Written to the native process; this is not a tool execution receipt.
    DecisionSent {
        request_id: String,
        allowed: bool,
    },
    Finished {
        outcome: Outcome,
        usage: Option<Usage>,
        /// Why a failed turn failed. A category only, never upstream text;
        /// absent on success and from older Runners.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<FailureCause>,
        /// Unix seconds for the usage limit that ended this turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ToolOutputTail {
    pub item_id: String,
    pub text: String,
    pub truncated: bool,
}

impl std::fmt::Debug for ToolOutputTail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolOutputTail").finish_non_exhaustive()
    }
}

pub fn valid_output_item(item: &str) -> bool {
    !item.is_empty()
        && item.chars().count() <= 256
        && !item.ends_with(' ')
        && !item.chars().any(char::is_control)
}

impl Event {
    /// Keep the wire shape readable by older servers. This closes an approval,
    /// not the underlying command, and is never a DecisionSent receipt.
    pub fn approval_expired(request_id: String, parent_item_id: Option<String>) -> Self {
        Self::Tool {
            item_id: request_id,
            name: "approval".into(),
            state: "expired".into(),
            parent_item_id,
            input: None,
            output: None,
            background: None,
            duration_ms: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finished_reset_is_backward_compatible() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldEvent {
            Finished {
                outcome: Outcome,
                cause: Option<FailureCause>,
            },
        }

        let old = serde_json::json!({"type":"finished","outcome":"failed","usage":null,"cause":"usage_limit"});
        let event: Event = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(
            event,
            Event::Finished {
                resets_at: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&event).unwrap(), old);

        let mut new = old;
        new["resets_at"] = serde_json::json!(1_800_000_000);
        let event: Event = serde_json::from_value(new.clone()).unwrap();
        assert!(matches!(
            event,
            Event::Finished {
                resets_at: Some(1_800_000_000),
                ..
            }
        ));
        assert_eq!(serde_json::to_value(event).unwrap(), new);
        let OldEvent::Finished { outcome, cause } = serde_json::from_value(new).unwrap();
        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(cause, Some(FailureCause::UsageLimit));
    }

    #[test]
    fn missing_native_session_failure_preserves_the_finished_wire_shape() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum OlderFailureCause {
            #[serde(other)]
            Unknown,
        }

        let cause = FailureCause::NativeSessionMissing;
        assert_eq!(cause.key(), "native_session_missing");
        assert!(!cause.transient());
        let event = Event::Finished {
            outcome: Outcome::Failed,
            usage: None,
            cause: Some(cause),
            resets_at: None,
        };
        let value = serde_json::to_value(event).unwrap();
        assert_eq!(value["type"], "finished");
        assert_eq!(value["outcome"], "failed");
        assert_eq!(value["cause"], "native_session_missing");
        assert_eq!(
            serde_json::from_value::<OlderFailureCause>(value["cause"].clone()).unwrap(),
            OlderFailureCause::Unknown
        );
        assert!(matches!(
            serde_json::from_value::<Event>(value).unwrap(),
            Event::Finished {
                outcome: Outcome::Failed,
                cause: Some(FailureCause::NativeSessionMissing),
                ..
            }
        ));
    }

    #[test]
    fn approval_parent_is_optional() {
        let mut wire = json!({"type":"approval","request_id":"r","tool":"edit","input":{}});
        for parent in [None, Some("spawn")] {
            if let Some(id) = parent {
                wire["parent_item_id"] = json!(id);
            }
            let parsed: Event = serde_json::from_value(wire.clone()).unwrap();
            assert!(
                matches!(&parsed, Event::Approval {parent_item_id, ..} if parent_item_id.as_deref() == parent)
            );
            assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
        }
    }

    #[test]
    fn tool_arguments_are_optional_and_round_trip_when_present() {
        let old = json!({"type":"tool","item_id":"t","name":"Read","state":"running"});
        let parsed: Event = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(&parsed, Event::Tool { input: None, .. }));
        assert_eq!(serde_json::to_value(parsed).unwrap(), old);
        let mut with_input = old;
        with_input["input"] = json!({"path":"src/main.rs"});
        let parsed: Event = serde_json::from_value(with_input.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), with_input);
    }

    #[test]
    fn tool_and_text_extensions_are_optional_and_round_trip() {
        let old = json!({"type":"tool","item_id":"t","name":"Read","state":"running"});
        let parsed: Event = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(
            &parsed,
            Event::Tool {
                parent_item_id: None,
                output: None,
                background: None,
                duration_ms: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(parsed).unwrap(), old);
        let full = json!({"type":"tool","item_id":"t","name":"Bash","state":"finished",
            "parent_item_id":"p","output":{"text":"ok","truncated":false,"exit_code":0},
            "duration_ms":12});
        let parsed: Event = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), full);
        let text = json!({"type":"text","item_id":"m","text":"hi","replace":false});
        let parsed: Event = serde_json::from_value(text.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), text);
        let mut nested = text;
        nested["parent_item_id"] = json!("p");
        let parsed: Event = serde_json::from_value(nested.clone()).unwrap();
        assert!(matches!(&parsed, Event::Text { parent_item_id: Some(p), .. } if p == "p"));
        assert_eq!(serde_json::to_value(parsed).unwrap(), nested);
    }

    #[test]
    fn steer_input_round_trips() {
        let steer = json!({"type":"steer","text":"use pnpm"});
        let parsed: Input = serde_json::from_value(steer.clone()).unwrap();
        assert!(matches!(&parsed, Input::Steer { text } if text == "use pnpm"));
        assert_eq!(serde_json::to_value(parsed).unwrap(), steer);
    }

    #[test]
    fn working_directory_writes_and_file_tools_are_backward_compatible() {
        let request = json!({"runtime":"codex","cwd":"/w","prompt":"p","model":null,
            "native_session_id":null,"permission":"read_only","timeout_seconds":60});
        // Older servers send no flag; older Runners never see it unless it is set.
        let parsed: Request = serde_json::from_value(request.clone()).unwrap();
        assert!(!parsed.write_workdir);
        let sent = serde_json::to_value(&parsed).unwrap();
        assert!(sent.get("write_workdir").is_none());
        let mut files = parsed.clone();
        files.write_workdir = true;
        assert_eq!(serde_json::to_value(&files).unwrap()["write_workdir"], true);
        // Older Probes have neither field; empty tools are not sent.
        let probe = json!({"runtime":"claude","execution_user":"u","executable":null,
            "version":null,"authentication":"unknown","directory_exists":true,"error":null});
        let parsed: Probe = serde_json::from_value(probe).unwrap();
        assert!(!parsed.write_workdir && parsed.file_tools.is_empty());
        assert!(
            serde_json::to_value(&parsed)
                .unwrap()
                .get("file_tools")
                .is_none()
        );
    }

    #[test]
    fn probe_without_skill_fields_deserializes() {
        let probe = json!({"runtime":"codex","execution_user":"u","executable":null,
            "version":null,"authentication":"unknown","directory_exists":true,"error":null});
        let mut parsed: Probe = serde_json::from_value(probe).unwrap();
        assert!(parsed.skills.is_empty() && parsed.mcp_servers.is_empty());
        let sent = serde_json::to_value(&parsed).unwrap();
        assert!(sent.get("skills").is_none() && sent.get("mcp_servers").is_none());
        parsed.skills = vec!["pptx".into()];
        parsed.mcp_servers = vec!["github".into()];
        let sent = serde_json::to_value(&parsed).unwrap();
        assert_eq!(sent["skills"], json!(["pptx"]));
        assert_eq!(sent["mcp_servers"], json!(["github"]));
    }

    #[test]
    fn effort_is_absent_unless_chosen_and_old_probes_do_not_claim_it() {
        let probe = json!({"runtime":"claude","execution_user":"u","executable":null,"version":null,
            "authentication":"unknown","directory_exists":false,"error":null});
        let probe: Probe = serde_json::from_value(probe).unwrap();
        assert!(!probe.effort && probe.model_efforts.is_empty());
        let sent = serde_json::to_value(probe).unwrap();
        assert!(sent.get("effort").is_none() && sent.get("model_efforts").is_none());
        assert!(valid_effort(Runtime::Claude, "max") && !valid_effort(Runtime::Claude, "minimal"));
        assert!(valid_effort(Runtime::Codex, "persistent") && !valid_effort(Runtime::Codex, "A"));
        assert!(!valid_effort(Runtime::Gemini, "low"));
    }
}

/// Shared platform tool contracts for native and API model clients.
pub fn platform_tools() -> Value {
    serde_json::json!([
      {
        "name": "ferry_discover",
        "description": "Discover current workspace operations and user/Agent permissions. Read usage, operation documentation, query keys, parameter definitions and recovery instructions before calling ferry_request. Follow next_offset for additional operations. For workflows, GET /workflow-definition-format supplies the exact Schema and executable examples. Never infer platform records from local files.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "offset": {
              "type": "integer",
              "minimum": 0,
              "description": "Pagination offset from next_offset."
            },
            "search": {
              "type": "string",
              "description": "Optional API resource or operation filter, e.g. nodes, code-connections, deployments, pipelines, workflows."
            }
          },
          "additionalProperties": false
        }
      },
      {
        "name": "ferry_request",
        "description": "Invoke a discovered workspace API using its documentation and usage contract. The server rechecks current user/Agent permissions and the human-configured approval mode. Approval permits an attempt, not proof of success. Check status/ok/data/guidance; correct recoverable errors instead of repeating an unchanged failing call. Use ferry_ask_user when a user decision is needed. Never invent results.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "method": {
              "type": "string",
              "enum": [
                "GET",
                "POST",
                "PUT",
                "PATCH",
                "DELETE"
              ]
            },
            "path": {
              "type": "string",
              "description": "Workspace-relative path including query, e.g. /pipelines?page_size=1 or /nodes/123. Never include /api/workspaces or another workspace ID."
            },
            "body": {
              "description": "JSON request body defined by the existing API."
            },
            "transfer": {
              "type": "object",
              "description": "Binary upload instead of body. Up to 1 MiB base64. Raw upload: data_base64. Multipart: add filename and optional field (default file). The response ceiling is maintained in platform settings; use paging or file download/preview paths for large data.",
              "properties": {
                "data_base64": {
                  "type": "string"
                },
                "filename": {
                  "type": "string"
                },
                "field": {
                  "type": "string"
                }
              },
              "required": [
                "data_base64"
              ],
              "additionalProperties": false
            }
          },
          "required": [
            "method",
            "path"
          ],
          "additionalProperties": false
        }
      },
      {
        "name":"ferry_ask_user",
        "description":"Save a durable question in this conversation when a decision or missing information blocks progress. Explain the cause, feasible choices and recommendation. Suggested options are optional: users can always type any answer, pause, or abandon. After this tool returns awaiting_user, end the turn and wait; do not continue operations. The user's answer resumes the same conversation and never grants approval for a write. This is not available in unattended workflow steps.",
        "inputSchema":{
          "type":"object","additionalProperties":false,
          "properties":{
            "title":{"type":"string","minLength":1,"maxLength":120},
            "question":{"type":"string","minLength":1,"maxLength":2048},
            "reason":{"type":"string","maxLength":4096},
            "options":{"type":"array","maxItems":6,"items":{
              "type":"object","additionalProperties":false,
              "properties":{"id":{"type":"string","minLength":1,"maxLength":64},"label":{"type":"string","minLength":1,"maxLength":160},"description":{"type":"string","maxLength":2048}},
              "required":["id","label"]}},
            "recommended_option_id":{"type":"string","description":"ID of one provided option; omit when there are no suggestions."}
          },"required":["title","question"]
        }
      }
    ])
}
pub const RECONNECT_GRACE: std::time::Duration = std::time::Duration::from_secs(75);
pub const RECONNECT_PING: std::time::Duration = std::time::Duration::from_secs(5);
pub const RECONNECT_STALE: std::time::Duration = std::time::Duration::from_secs(15);
pub const RECONNECT_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
