//! Native wire adaptation, independent of sockets and process ownership.
//! Codex: https://developers.openai.com/codex/app-server/
use anyhow::{Result, bail, ensure};
use ferry_protocol::agent::{
    Event, FailureCause, Input, Outcome, Permission, Request, Runtime, ToolOutput, Usage,
};
use serde_json::{Value, json};
use std::collections::HashMap;
mod acp;
mod pi;

/// CLIs driven through the Agent Client Protocol.
/// JSON-RPC ids at and above this are steering requests, never lifecycle ones.
const STEER_IDS: u64 = 1_000_000;

/// The sub-agent tool a Claude stream message belongs to.
fn parent_tool(value: &Value) -> Option<String> {
    value["parent_tool_use_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

pub(super) fn is_acp(runtime: Runtime) -> bool {
    matches!(
        runtime,
        Runtime::Gemini
            | Runtime::Qwen
            | Runtime::Opencode
            | Runtime::Dsh
            | Runtime::Kimi
            | Runtime::Grok
            | Runtime::Copilot
            | Runtime::Codebuddy
    )
}

#[derive(Default)]
pub(super) struct Step {
    pub writes: Vec<Value>,
    pub events: Vec<Event>,
    pub done: Option<Outcome>,
}

struct Pending {
    native_id: Value,
    input: Value,
}

pub(super) struct Protocol {
    pub(super) mcp_server: Option<Value>,
    request: Request,
    session: Option<String>,
    turn: Option<String>,
    ready: bool,
    pending: HashMap<String, Pending>,
    streamed: HashMap<String, String>,
    /// Tools in flight: when each started and its name, for completion events.
    started: HashMap<String, (std::time::Instant, String)>,
    /// Codex sub-agent threads, each mapped to the collab call that spawned it.
    codex_children: HashMap<String, String>,
    /// Thinking blocks seen so far: each becomes its own step.
    thoughts: u64,
    next_steer: u64,
    /// Steers that arrived before the CLI could take one, in order.
    held: Vec<String>,
    usage: Option<Usage>,
    /// Why the turn failed, once the runtime reported it.
    pub(super) cause: Option<FailureCause>,
    /// Prompt size of Claude's latest main-thread request.
    claude_context: Option<u64>,
    /// A new invocation gets a distinct token namespace, even if native ids repeat.
    scope: String,
    next_request: u64,
    acp_tools: HashMap<String, String>,
    acp_model: Option<String>,
    dsh_policy_sessions: std::collections::HashSet<String>,
    dsh_outcome: Option<Outcome>,
}

impl Protocol {
    pub fn new(request: Request, scope: String) -> Self {
        Self {
            mcp_server: None,
            request,
            session: None,
            turn: None,
            ready: false,
            pending: HashMap::new(),
            streamed: HashMap::new(),
            started: HashMap::new(),
            codex_children: HashMap::new(),
            thoughts: 0,
            next_steer: STEER_IDS,
            held: Vec::new(),
            usage: None,
            cause: None,
            claude_context: None,
            scope,
            next_request: 0,
            acp_tools: HashMap::new(),
            acp_model: None,
            dsh_policy_sessions: std::collections::HashSet::new(),
            dsh_outcome: None,
        }
    }

    pub fn initial(&self) -> Value {
        match self.request.runtime {
            Runtime::Codex => json!({"id":0,"method":"initialize","params":{
                "clientInfo":{"name":"agent_runtime","version":env!("CARGO_PKG_VERSION")}}}),
            Runtime::Claude => json!({"type":"control_request","request_id":"initialize",
                "request":{"subtype":"initialize","hooks":{}}}),
            runtime if is_acp(runtime) => {
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
                "clientInfo":{"name":"agent_runtime","version":env!("CARGO_PKG_VERSION")}}})
            }
            Runtime::Pi => json!({"id":"initialize","type":"get_state"}),
            _ => unreachable!("every runtime has a protocol"),
        }
    }

    pub fn usage(&self) -> Option<Usage> {
        self.usage.clone()
    }

    pub fn receive(&mut self, value: Value) -> Result<Step> {
        let mut step = self.dispatch(value)?;
        // Hand over steers held until the CLI was ready for them.
        while !self.held.is_empty() {
            let Some(write) = self.steer_write(&self.held[0].clone()) else {
                break;
            };
            self.held.remove(0);
            step.writes.push(write);
        }
        Ok(step)
    }

    fn dispatch(&mut self, value: Value) -> Result<Step> {
        match self.request.runtime {
            Runtime::Codex => self.codex(value),
            Runtime::Claude => self.claude(value),
            runtime if is_acp(runtime) => self.acp(value),
            Runtime::Pi => self.pi(value),
            _ => unreachable!("every runtime has a protocol"),
        }
    }

    pub fn input(&mut self, input: Input) -> Result<Step> {
        let (request_id, allow) = match input {
            Input::Decision { request_id, allow } => (request_id, allow),
            Input::Steer { text } => return self.steer(text),
            _ => bail!("cancel is handled by the process owner"),
        };
        let pending = self
            .pending
            .remove(&request_id)
            .ok_or_else(|| anyhow::anyhow!("unknown or expired approval request"))?;
        let response = match self.request.runtime {
            Runtime::Codex => {
                json!({"id":pending.native_id,"result":{"decision":if allow {"accept"} else {"decline"}}})
            }
            Runtime::Claude => json!({"type":"control_response","response":{"subtype":"success",
                "request_id":pending.native_id,"response":if allow {
                    json!({"behavior":"allow","updatedInput":pending.input})
                } else { json!({"behavior":"deny","message":"The user declined this tool request."}) }}}),
            runtime if is_acp(runtime) => {
                let outcome = if allow {
                    json!({"outcome":"selected","optionId":pending.input["allow_once"]})
                } else {
                    json!({"outcome":"cancelled"})
                };
                json!({"jsonrpc":"2.0","id":pending.native_id,"result":{"outcome":outcome}})
            }
            Runtime::Pi => bail!("Pi does not support tool approvals"),
            _ => unreachable!("every runtime has a protocol"),
        };
        Ok(Step {
            writes: vec![response],
            events: vec![Event::DecisionSent {
                request_id,
                allowed: allow,
            }],
            ..Step::default()
        })
    }

    fn approval(&mut self, native_id: Value, tool: &str, input: Value) -> Result<Step> {
        ensure!(
            self.request.permission == Permission::OnRequest,
            "runtime requested tools in read-only mode"
        );
        ensure!(
            ferry_protocol::resources::allows(
                self.request
                    .resource_policy
                    .as_ref()
                    .and_then(|policy| policy.agent_tool_concurrency),
                self.pending.len().saturating_add(1)
            ),
            "too many pending approvals"
        );
        ensure!(
            !self.pending.values().any(|p| p.native_id == native_id),
            "duplicate native approval id"
        );
        self.next_request += 1;
        let request_id = format!("{}:{}", self.scope, self.next_request);
        self.pending.insert(
            request_id.clone(),
            Pending {
                native_id,
                input: input.clone(),
            },
        );
        Ok(Step {
            events: vec![Event::Approval {
                request_id,
                tool: tool.into(),
                input,
            }],
            ..Step::default()
        })
    }

    /// A message for the running turn, written where the CLI reads its input.
    /// One that arrives before the CLI can take it waits for that moment.
    fn steer(&mut self, text: String) -> Result<Step> {
        ensure!(
            matches!(self.request.runtime, Runtime::Claude | Runtime::Codex),
            "steer unsupported"
        );
        let mut step = Step::default();
        match self
            .held
            .is_empty()
            .then(|| self.steer_write(&text))
            .flatten()
        {
            Some(write) => step.writes.push(write),
            None => self.held.push(text),
        }
        Ok(step)
    }

    fn steer_write(&mut self, text: &str) -> Option<Value> {
        if !self.ready || self.session.is_none() {
            return None;
        }
        Some(match self.request.runtime {
            Runtime::Claude => json!({"type":"user","message":{"role":"user","content":text},
                "parent_tool_use_id":null,"session_id":self.session.clone().unwrap_or_default()}),
            _ => {
                let turn = self.turn.clone()?;
                let id = self.next_steer;
                self.next_steer += 1;
                json!({"id":id,"method":"turn/steer","params":{"threadId":self.session,
                    "expectedTurnId":turn,"input":[{"type":"text","text":text}]}})
            }
        })
    }

    fn bind(&mut self, id: &str) -> Result<Event> {
        ensure!(
            !id.is_empty() && id.len() <= 256,
            "missing native session id"
        );
        if let Some(expected) = &self.request.native_session_id {
            ensure!(expected == id, "runtime resumed a different native session");
        }
        if let Some(expected) = &self.session {
            ensure!(expected == id, "runtime changed native session");
        }
        self.session = Some(id.into());
        Ok(Event::Session {
            native_session_id: id.into(),
        })
    }

    /// Duration and name of a tool that just completed, if it was seen starting.
    fn finish(&mut self, id: &str) -> (Option<u64>, String) {
        match self.started.remove(id) {
            Some((at, name)) => (Some(at.elapsed().as_millis() as u64), name),
            None => (None, String::new()),
        }
    }

    fn text(&mut self, id: &str, text: &str, replace: bool) -> Event {
        Event::Text {
            item_id: id.into(),
            text: text.into(),
            replace,
            parent_item_id: None,
        }
    }

    /// What the model thought before acting, shown as a finished step named
    /// `thinking` so older servers and pages still show it as a plain step.
    fn thinking(&mut self, id: &str, text: &str, parent: Option<String>) -> Option<Event> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.thoughts += 1;
        let (text, truncated) = super::output::clip_output(text);
        Some(Event::Tool {
            item_id: format!("{id}:thinking:{}", self.thoughts),
            name: "thinking".into(),
            input: None,
            state: "finished".into(),
            duration_ms: None,
            output: Some(ToolOutput {
                text,
                truncated,
                exit_code: None,
                diff: None,
            }),
            parent_item_id: parent,
        })
    }

    /// One Codex item notification, on the main thread or a sub-agent's.
    fn codex_item(&mut self, method: &str, params: &Value) -> Result<Step> {
        let mut step = Step::default();
        if method == "item/agentMessage/delta" {
            let id = params["itemId"].as_str().unwrap_or("");
            let delta = params["delta"].as_str().unwrap_or("");
            ensure!(!id.is_empty(), "missing native item id");
            self.streamed.entry(id.into()).or_default().push_str(delta);
            step.events.push(self.text(id, delta, false));
            return Ok(step);
        }
        let item = &params["item"];
        let id = item["id"].as_str().unwrap_or("");
        let kind = item["type"].as_str().unwrap_or("");
        if kind == "agentMessage" && method == "item/completed" {
            let text = item["text"].as_str().unwrap_or("");
            if self.streamed.remove(id).as_deref() != Some(text) {
                step.events.push(self.text(id, text, true));
            }
            return Ok(step);
        }
        if kind == "reasoning" {
            if method == "item/completed" {
                // Codex shows a summary of its reasoning; raw content only
                // when the model provides no summary.
                let parts = |key: &str| {
                    item[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|part| part.as_str().or_else(|| part["text"].as_str()))
                        .collect::<Vec<_>>()
                        .join(
                            "

",
                        )
                };
                let mut text = parts("summary");
                if text.trim().is_empty() {
                    text = parts("content");
                }
                step.events.extend(self.thinking(id, &text, None));
            }
            return Ok(step);
        }
        if kind == "collabAgentToolCall" {
            for thread in item["receiverThreadIds"].as_array().into_iter().flatten() {
                if let Some(thread) = thread.as_str() {
                    self.codex_children.insert(thread.into(), id.into());
                }
            }
        }
        if !matches!(
            kind,
            "commandExecution" | "fileChange" | "mcpToolCall" | "collabAgentToolCall"
        ) {
            return Ok(step);
        }
        let completed = method == "item/completed";
        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"))
            || item["exitCode"].as_i64().is_some_and(|code| code != 0);
        let output = match kind {
            "commandExecution" if completed => {
                let (text, truncated) =
                    super::output::clip_output(item["aggregatedOutput"].as_str().unwrap_or(""));
                Some(ToolOutput {
                    text,
                    truncated,
                    exit_code: item["exitCode"].as_i64().map(|code| code as i32),
                    diff: None,
                })
            }
            "fileChange" if completed => {
                let diff = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|change| {
                        format!(
                            "--- {}\n{}",
                            change["path"].as_str().unwrap_or(""),
                            change["diff"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let (diff, truncated) = super::output::clip_output(&diff);
                Some(ToolOutput {
                    text: String::new(),
                    truncated,
                    exit_code: None,
                    diff: Some(diff),
                })
            }
            _ => None,
        };
        step.events.push(Event::Tool {
            item_id: id.into(),
            name: match kind {
                "collabAgentToolCall" => item["tool"].as_str().unwrap_or(kind),
                _ => kind,
            }
            .into(),
            input: match kind {
                "commandExecution" => item.get("command"),
                "fileChange" => item.get("changes"),
                "mcpToolCall" => item.get("arguments"),
                "collabAgentToolCall" => item.get("prompt"),
                _ => None,
            }
            .filter(|value| !value.is_null())
            .cloned(),
            state: if !completed {
                "running"
            } else if failed {
                "failed"
            } else {
                "finished"
            }
            .into(),
            duration_ms: item["durationMs"].as_u64(),
            output,
            parent_item_id: None,
        });
        Ok(step)
    }

    fn codex(&mut self, value: Value) -> Result<Step> {
        if value.get("method").is_none() {
            // Steering is best effort: a turn that already ended rejects it,
            // and that is no reason to fail the turn it was meant for.
            if value["id"].as_u64().is_some_and(|id| id >= STEER_IDS) {
                if let Some(error) = value.get("error") {
                    tracing::warn!(%error, "Codex 拒绝了插话");
                }
                return Ok(Step::default());
            }
            ensure!(
                value.get("error").is_none(),
                "Codex rejected a protocol request"
            );
            let result = &value["result"];
            return match value["id"].as_u64() {
                Some(0) if !self.ready => {
                    self.ready = true;
                    // A working-directory write turn never asks: anything outside
                    // the workspace-write sandbox simply fails.
                    let sandbox = if self.request.permission == Permission::ReadOnly
                        && !self.request.write_workdir
                    {
                        "read-only"
                    } else {
                        "workspace-write"
                    };
                    let mut params = json!({"cwd":self.request.cwd,"approvalPolicy":if self.request.permission==Permission::ReadOnly {"never"} else {"untrusted"},
                        "sandbox":sandbox});
                    if let Some(model) = &self.request.model {
                        params["model"] = json!(model);
                    }
                    let method = if let Some(id) = &self.request.native_session_id {
                        params["threadId"] = json!(id);
                        "thread/resume"
                    } else {
                        "thread/start"
                    };
                    Ok(Step {
                        writes: vec![
                            json!({"method":"initialized"}),
                            json!({"id":1,"method":method,"params":params}),
                        ],
                        ..Step::default()
                    })
                }
                Some(1) if self.ready && self.session.is_none() => {
                    let event = self.bind(result["thread"]["id"].as_str().unwrap_or(""))?;
                    let sandbox = if self.request.permission == Permission::ReadOnly
                        && !self.request.write_workdir
                    {
                        json!({"type":"readOnly"})
                    } else {
                        // Write-capable Agents may reach the network (git, package
                        // registries); a read-only Agent writing its files never does.
                        let network = self.request.permission != Permission::ReadOnly;
                        json!({"type":"workspaceWrite","writableRoots":[self.request.cwd],"networkAccess":network})
                    };
                    Ok(Step {
                        writes: vec![json!({"id":2,"method":"turn/start","params":{
                        "threadId":self.session,"input":[{"type":"text","text":self.request.prompt}],
                        "sandboxPolicy":sandbox}})],
                        events: vec![event],
                        ..Step::default()
                    })
                }
                Some(2) if self.session.is_some() => {
                    let id = result["turn"]["id"].as_str().unwrap_or("");
                    ensure!(!id.is_empty(), "missing native turn id");
                    if let Some(expected) = &self.turn {
                        ensure!(expected == id, "runtime changed native turn");
                    }
                    self.turn = Some(id.into());
                    Ok(Step::default())
                }
                _ => bail!("unexpected Codex response"),
            };
        }
        let method = value["method"].as_str().unwrap_or("");
        let params = &value["params"];
        // Only turn events are projected. Global/account/other-thread events are ignored.
        let relevant = method.starts_with("turn/")
            || method.starts_with("item/")
            || method == "thread/tokenUsage/updated";
        // A sub-agent runs on its own thread: its items belong to the collab
        // call that spawned it, and its turn lifecycle is not this turn's.
        let child = params["threadId"]
            .as_str()
            .and_then(|thread| self.codex_children.get(thread))
            .cloned();
        if let Some(parent) = child {
            return match method {
                "item/started" | "item/completed" | "item/agentMessage/delta" => {
                    let mut step = self.codex_item(method, params)?;
                    for event in &mut step.events {
                        if let Event::Tool { parent_item_id, .. }
                        | Event::Text { parent_item_id, .. } = event
                        {
                            *parent_item_id = Some(parent.clone());
                        }
                    }
                    Ok(step)
                }
                _ => Ok(Step::default()),
            };
        }
        if relevant {
            ensure!(
                self.session
                    .as_deref()
                    .is_some_and(|id| params["threadId"].as_str() == Some(id)),
                "event belongs to a different native session"
            );
            if let Some(id) = params["turnId"].as_str() {
                // Resuming emits the previous turn's usage before the new turn
                // starts. It is historical telemetry, not this request's usage.
                if method == "thread/tokenUsage/updated" && self.turn.as_deref() != Some(id) {
                    return Ok(Step::default());
                }
                ensure!(
                    self.turn.as_deref() == Some(id),
                    "event {method} belongs to native turn {id}, expected {:?}",
                    self.turn
                );
            }
        }
        if let Some(id) = value.get("id") {
            ensure!(id.is_string() || id.is_i64(), "invalid native request id");
            ensure!(self.turn.is_some(), "approval arrived before turn start");
            ensure!(
                matches!(
                    method,
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                ),
                "unsupported native input or permission request"
            );
            if let Some(decisions) = params["availableDecisions"].as_array() {
                ensure!(
                    decisions.iter().any(|v| v.as_str() == Some("accept")),
                    "runtime cannot grant this item only"
                );
            }
            return self.approval(id.clone(), method, params.clone());
        }
        let mut step = Step::default();
        match method {
            "turn/started" => {
                let id = params["turn"]["id"].as_str().unwrap_or("");
                ensure!(!id.is_empty(), "missing native turn id");
                if let Some(expected) = &self.turn {
                    ensure!(expected == id, "runtime changed native turn");
                }
                self.turn = Some(id.into());
            }
            "item/agentMessage/delta" | "item/started" | "item/completed" => {
                step = self.codex_item(method, params)?;
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"]["last"];
                // Codex counts cached prompt tokens inside inputTokens.
                self.usage = usage["inputTokens"]
                    .as_u64()
                    .zip(usage["outputTokens"].as_u64())
                    .map(|(input_tokens, output_tokens)| Usage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens: usage["cachedInputTokens"].as_u64(),
                        cache_write_tokens: None,
                        context_tokens: Some(input_tokens),
                    });
            }
            "turn/completed" => {
                ensure!(
                    self.turn.as_deref() == params["turn"]["id"].as_str(),
                    "completion belongs to a different turn"
                );
                ensure!(
                    self.pending.is_empty(),
                    "runtime completed with unresolved approvals"
                );
                if params["turn"]["status"] == "failed" {
                    check_authentication_error(&params["turn"]["error"])?;
                    self.cause = Some(codex_cause(&params["turn"]["error"]));
                }
                step.done = Some(match params["turn"]["status"].as_str() {
                    Some("completed") => Outcome::Completed,
                    Some("interrupted") => Outcome::Cancelled,
                    _ => Outcome::Failed,
                });
            }
            "error" if params["willRetry"] != true => {
                check_authentication_error(&params["error"])?;
                self.cause = Some(codex_cause(&params["error"]));
                step.done = Some(Outcome::Failed);
            }
            _ => {}
        }
        Ok(step)
    }

    fn claude(&mut self, value: Value) -> Result<Step> {
        let mut step = Step::default();
        if let Some(id) = value["session_id"].as_str().filter(|id| !id.is_empty()) {
            let first = self.session.is_none();
            let event = self.bind(id)?;
            if first {
                step.events.push(event);
            }
        }
        match value["type"].as_str() {
            Some("control_response") => {
                ensure!(
                    !self.ready
                        && value["response"]["request_id"] == "initialize"
                        && value["response"]["subtype"] == "success",
                    "Claude initialization failed"
                );
                self.ready = true;
                step.writes.push(json!({"type":"user","message":{"role":"user","content":self.request.prompt},"parent_tool_use_id":null,"session_id":self.request.native_session_id.clone().unwrap_or_default()}));
            }
            Some("control_request") => {
                let request = &value["request"];
                ensure!(
                    self.ready && self.session.is_some() && request["subtype"] == "can_use_tool",
                    "unsupported Claude control request"
                );
                let id = value["request_id"].as_str().unwrap_or("");
                let tool = request["tool_name"].as_str().unwrap_or("");
                ensure!(
                    !id.is_empty() && !tool.is_empty() && request["input"].is_object(),
                    "invalid Claude tool request"
                );
                // AskUserQuestion needs a structured answer, not a boolean permission.
                ensure!(
                    tool != "AskUserQuestion",
                    "structured user input is not supported yet"
                );
                return self.approval(json!(id), tool, request["input"].clone());
            }
            Some("assistant") => {
                ensure!(
                    self.ready && self.session.is_some(),
                    "assistant output before initialization"
                );
                // Each assistant message is one model request; the last one
                // shows how full the session is.
                let usage = &value["message"]["usage"];
                if parent_tool(&value).is_none()
                    && let Some(input) = usage["input_tokens"].as_u64()
                {
                    self.claude_context = Some(
                        input
                            + usage["cache_read_input_tokens"].as_u64().unwrap_or(0)
                            + usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                    );
                }
                let parent = parent_tool(&value);
                if let Some(content) = value["message"]["content"].as_array() {
                    let id = value["message"]["id"].as_str().unwrap_or("assistant");
                    // Thinking comes before what it led to.
                    for block in content.iter().filter(|v| v["type"] == "thinking") {
                        let thought = block["thinking"].as_str().unwrap_or("");
                        step.events
                            .extend(self.thinking(id, thought, parent.clone()));
                    }
                    let text = content
                        .iter()
                        .filter(|v| v["type"] == "text")
                        .filter_map(|v| v["text"].as_str())
                        .collect::<String>();
                    if !text.is_empty() {
                        let mut event = self.text(id, &text, true);
                        if let Event::Text { parent_item_id, .. } = &mut event {
                            *parent_item_id = parent.clone();
                        }
                        step.events.push(event);
                    }
                    for item in content.iter().filter(|v| v["type"] == "tool_use") {
                        let item_id = item["id"].as_str().unwrap_or("").to_owned();
                        let name = item["name"].as_str().unwrap_or("").to_owned();
                        self.started
                            .insert(item_id.clone(), (std::time::Instant::now(), name.clone()));
                        step.events.push(Event::Tool {
                            item_id,
                            name,
                            input: item.get("input").filter(|value| !value.is_null()).cloned(),
                            state: "running".into(),
                            duration_ms: None,
                            output: None,
                            parent_item_id: parent.clone(),
                        });
                    }
                }
            }
            Some("user") => {
                // Tool results come back as user messages; anything else here is
                // the CLI echoing a prompt and is not news.
                let parent = parent_tool(&value);
                for block in value["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v["type"] == "tool_result")
                {
                    let Some(id) = block["tool_use_id"].as_str().filter(|id| !id.is_empty()) else {
                        continue;
                    };
                    let raw = match &block["content"] {
                        Value::String(text) => text.clone(),
                        Value::Array(parts) => parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => String::new(),
                    };
                    let (text, truncated) = super::output::clip_output(&raw);
                    let (duration_ms, name) = self.finish(id);
                    step.events.push(Event::Tool {
                        item_id: id.into(),
                        name,
                        input: None,
                        state: if block["is_error"] == true {
                            "failed"
                        } else {
                            "finished"
                        }
                        .into(),
                        parent_item_id: parent.clone(),
                        output: Some(ToolOutput {
                            text,
                            truncated,
                            exit_code: None,
                            diff: None,
                        }),
                        duration_ms,
                    });
                }
            }
            Some("result") => {
                ensure!(
                    self.ready && self.session.is_some() && self.pending.is_empty(),
                    "Claude completed without valid session or with unresolved approval"
                );
                // Claude reports cached prompt tokens apart from input_tokens.
                self.usage = value["usage"]["input_tokens"]
                    .as_u64()
                    .zip(value["usage"]["output_tokens"].as_u64())
                    .map(|(input_tokens, output_tokens)| Usage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens: value["usage"]["cache_read_input_tokens"].as_u64(),
                        cache_write_tokens: value["usage"]["cache_creation_input_tokens"].as_u64(),
                        context_tokens: self.claude_context,
                    });
                step.done = Some(
                    if value["subtype"] == "success" && value["is_error"] == false {
                        Outcome::Completed
                    } else {
                        self.cause = Some(text_cause(value["result"].as_str().unwrap_or_default()));
                        Outcome::Failed
                    },
                );
            }
            _ => {}
        }
        Ok(step)
    }
}

/// The category Codex reports, falling back to its message for older versions.
fn codex_cause(error: &Value) -> FailureCause {
    let info = &error["codexErrorInfo"];
    let (kind, status) = match info {
        Value::String(kind) => (kind.as_str(), None),
        Value::Object(fields) => fields.iter().next().map_or(("", None), |(kind, detail)| {
            (kind.as_str(), detail["httpStatusCode"].as_u64())
        }),
        _ => ("", None),
    };
    match (kind, status) {
        ("contextWindowExceeded", _) => FailureCause::ContextTooLong,
        ("usageLimitExceeded", _) => FailureCause::UsageLimit,
        ("serverOverloaded", _) => FailureCause::Overloaded,
        ("internalServerError", _) => FailureCause::ServerError,
        ("badRequest", _) => FailureCause::BadRequest,
        ("sandboxError", _) => FailureCause::Sandbox,
        (
            "httpConnectionFailed"
            | "responseStreamConnectionFailed"
            | "responseStreamDisconnected"
            | "responseTooManyFailedAttempts",
            status,
        ) => match status {
            Some(429) => FailureCause::RateLimited,
            Some(503 | 529) => FailureCause::Overloaded,
            Some(500..) => FailureCause::ServerError,
            Some(400..) => FailureCause::BadRequest,
            _ => FailureCause::Network,
        },
        _ => text_cause(error["message"].as_str().unwrap_or_default()),
    }
}

/// Reads only a category from native error text; the text stays on this host.
fn text_cause(text: &str) -> FailureCause {
    let text = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["context window", "context length", "prompt is too long"]) {
        FailureCause::ContextTooLong
    } else if has(&["usage limit", "quota", "credit balance"]) {
        FailureCause::UsageLimit
    } else if has(&["rate limit", "too many requests", "status 429"]) {
        FailureCause::RateLimited
    } else if has(&["overloaded", "at capacity", "status 503", "status 529"]) {
        FailureCause::Overloaded
    } else if has(&[
        "stream disconnected",
        "connection reset",
        "timed out",
        "error sending request",
    ]) {
        FailureCause::Network
    } else if has(&[
        "internal server error",
        "status 500",
        "status 502",
        "status 504",
    ]) {
        FailureCause::ServerError
    } else {
        FailureCause::Unknown
    }
}

// Never forward native error text: upstream diagnostics can contain credentials.
// Only this recognized failure identity crosses the Runner transport.
fn check_authentication_error(error: &Value) -> Result<()> {
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(
        error["codexErrorInfo"]["httpConnectionFailed"]["httpStatusCode"] != 401
            && !message.contains("401 unauthorized")
            && !message.contains("invalid_api_key")
            && !message.contains("invalid api key"),
        "agents.upstreamAuthenticationFailed"
    );
    Ok(())
}
