//! Native wire adaptation, independent of sockets and process ownership.
//! Codex: https://developers.openai.com/codex/app-server/
use anyhow::{Result, bail, ensure};
use ferry_protocol::agent::{
    ClaudeBackground, Event, FailureCause, Input, NativeGoal, NativeGoalStatus, NativeQuestions,
    Outcome, Permission, QuestionAnswer, Request, Runtime, ToolOutput, Usage,
};
use serde_json::{Value, json};
use std::collections::HashMap;
mod acp;
mod claude_background;
mod claude_text;
mod claude_thinking;

mod pi;
mod usage_reset;

pub(super) use usage_reset::{fixed_offset, unix_seconds};
#[cfg(test)]
pub(super) fn claude_line_reset(text: &str, now: u64) -> Option<u64> {
    usage_reset::claude_line(text, now)?.1
}

const CODEX_GOAL_GET_ID: u64 = 3;

/// JSON-RPC ids at and above this are steering requests, never lifecycle ones.
const STEER_IDS: u64 = 1_000_000;

/// The sub-agent tool a Claude stream message belongs to.
fn thinking_event(item_id: String, state: &str, text: &str, parent: Option<String>) -> Event {
    let text = text.trim();
    let output = (!text.is_empty()).then(|| {
        let (text, truncated) = super::output::clip_output(text);
        ToolOutput {
            text,
            truncated,
            exit_code: None,
            diff: None,
        }
    });
    Event::Tool {
        item_id,
        name: "thinking".into(),
        input: None,
        state: state.into(),
        background: None,
        duration_ms: None,
        output,
        parent_item_id: parent,
    }
}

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
    pub retry_startup: bool,
}

/// The CLI replaced earlier content by a summary. A step like any other, so
/// older servers and pages show it too.
fn compaction(id: &str, before: Option<u64>, after: Option<u64>) -> Event {
    Event::Tool {
        item_id: id.into(),
        name: "compaction".into(),
        input: before.map(|before| json!({"before": before, "after": after})),
        state: "finished".into(),
        background: None,
        duration_ms: None,
        output: None,
        parent_item_id: None,
    }
}

struct CodexChild {
    spawn: String,
    turn: Option<String>,
    ended: bool,
    // Legacy collab calls have their own completion events.
    name: Option<String>,
    parent: Option<String>,
}

impl CodexChild {
    fn activity(&self, state: &str) -> Option<Event> {
        Some(Event::Tool {
            item_id: self.spawn.clone(),
            name: "Agent".into(),
            input: Some(json!({"subagent_type": self.name.as_ref()?})),
            parent_item_id: self.parent.clone(),
            state: state.into(),
            background: None,
            duration_ms: None,
            output: None,
        })
    }
}

struct Pending {
    native_id: Value,
    input: Value,
    question: Option<(String, NativeQuestions)>,
}

fn claude_question_response(
    pending: &Pending,
    tool_use_id: &str,
    questions: &NativeQuestions,
    replies: &[QuestionAnswer],
) -> Value {
    let mut answers = serde_json::Map::new();
    for (question, reply) in questions.questions.iter().zip(replies) {
        let text = reply.text.trim();
        let selected = reply
            .options
            .iter()
            .map(|&index| question.options[index].label.as_str());
        if reply.options.is_empty() && text.is_empty() {
            continue;
        }
        let answer = if question.multi_select {
            json!(
                selected
                    .chain((!text.is_empty()).then_some(text))
                    .collect::<Vec<_>>()
            )
        } else {
            json!(if text.is_empty() {
                selected.into_iter().next().unwrap()
            } else {
                text
            })
        };
        answers.insert(question.question.clone(), answer);
    }
    let mut input = pending.input.clone();
    input["answers"] = Value::Object(answers);
    json!({"type":"control_response","response":{"subtype":"success",
        "request_id":pending.native_id,"response":{"behavior":"allow","updatedInput":input,"toolUseID":tool_use_id}}})
}

pub(super) struct Protocol {
    pub(super) live_output: super::live_output::LiveOutput,
    pub(super) mcp_server: Option<Value>,
    request: Request,
    session: Option<String>,
    turn: Option<String>,
    ready: bool,
    pending: HashMap<String, Pending>,
    streamed: HashMap<String, String>,
    claude_text: claude_text::TextBlocks,
    claude_thinking: claude_thinking::Thinking,
    claude_tasks: claude_background::Tasks,
    claude_waiting: Option<usize>,
    claude_result: Option<Outcome>,
    claude_result_index: Option<u64>,
    pub(super) claude_background_deadline: Option<tokio::time::Instant>,
    /// Tools in flight: when each started and its name, for completion events.
    started: HashMap<String, (std::time::Instant, String)>,
    /// Codex sub-agent threads, each mapped to the call that spawned it.
    codex_children: HashMap<String, CodexChild>,
    /// A newer goal notification supersedes the initial read.
    codex_goal_pending: bool,
    /// Thinking blocks seen so far: each becomes its own step.
    thoughts: u64,
    next_steer: u64,
    /// Steers that arrived before the CLI could take one, in order.
    held: Vec<String>,
    usage: Option<Usage>,
    /// Why the turn failed, once the runtime reported it.
    pub(super) cause: Option<FailureCause>,
    resets_at: Option<u64>,
    codex_reset: Option<u64>,
    codex_credits_depleted: bool,
    pub(super) codex_clock_offset: Option<i64>,
    claude_rejections: HashMap<&'static str, Option<u64>>,
    claude_pending_limit: Option<(String, Value)>,
    claude_failure_line: Option<(Option<String>, Option<u64>)>,
    startup_retries: u8,
    claude_failure: Option<FailureCause>,
    claude_subagent_failed: bool,
    claude_gateway: bool,
    /// Prompt size of Claude's latest main-thread request.
    claude_context: Option<u64>,
    /// The model of that request: sub-agents may use others with other limits.
    claude_model: String,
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
        let claude_gateway = request.provider.is_some();
        Self {
            mcp_server: None,
            request,
            session: None,
            turn: None,
            ready: false,
            pending: HashMap::new(),
            streamed: HashMap::new(),
            claude_text: claude_text::TextBlocks::default(),
            claude_thinking: claude_thinking::Thinking::default(),
            live_output: super::live_output::LiveOutput::default(),
            claude_tasks: claude_background::Tasks::default(),
            claude_waiting: None,
            claude_result: None,
            claude_result_index: None,
            claude_background_deadline: None,
            started: HashMap::new(),
            codex_children: HashMap::new(),
            codex_goal_pending: false,
            thoughts: 0,
            next_steer: STEER_IDS,
            held: Vec::new(),
            usage: None,
            cause: None,
            resets_at: None,
            codex_reset: None,
            codex_credits_depleted: false,
            codex_clock_offset: None,
            claude_rejections: HashMap::new(),
            claude_pending_limit: None,
            claude_failure_line: None,
            startup_retries: 0,
            claude_failure: None,
            claude_subagent_failed: false,
            claude_gateway,
            claude_context: None,
            claude_model: String::new(),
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

    pub(super) fn claude_eof(&self) -> Option<Outcome> {
        self.claude_result.filter(|_| !self.claude_tasks.running())
    }

    pub(super) fn answered_and_waiting(&self) -> bool {
        self.request.claude_background == Some(ClaudeBackground::Human)
            && self.claude_waiting.is_some()
            && self.claude_result == Some(Outcome::Completed)
    }

    pub(super) fn stop_background(&mut self) -> Vec<Event> {
        self.claude_tasks.stop()
    }

    fn set_claude_waiting(&mut self, waiting: bool, step: &mut Step) {
        let count = waiting.then(|| self.claude_tasks.running_count());
        if self.claude_waiting != count {
            self.claude_waiting = count;
            step.events.push(Event::BackgroundWaiting {
                waiting,
                count: count.unwrap_or(0),
            });
        }
    }

    pub(super) fn usage_reset(&self) -> Option<u64> {
        if self.cause != Some(FailureCause::UsageLimit) {
            return None;
        }
        usage_reset::future(self.resets_at?, unix_seconds())
    }

    fn record_claude_rejection(&mut self, info: &Value) {
        let meter = match info["rateLimitType"].as_str() {
            Some("five_hour") => "five_hour",
            Some("seven_day") => "seven_day",
            Some("seven_day_overage_included") => "seven_day_overage_included",
            Some("seven_day_opus") => "seven_day_opus",
            Some("seven_day_sonnet") => "seven_day_sonnet",
            Some("overage") => "overage",
            _ => "",
        };
        let overage = matches!(
            info["overageStatus"].as_str(),
            Some("allowed" | "allowed_warning")
        ) || info["isUsingOverage"] == true
            || info["overageInUse"] == true;
        match info["status"].as_str() {
            Some("rejected") if !overage => {
                let reset = (!meter.is_empty())
                    .then(|| usage_reset::future(info["resetsAt"].as_u64()?, unix_seconds()))
                    .flatten();
                self.claude_rejections.insert(meter, reset);
            }
            Some("allowed" | "allowed_warning" | "rejected") if !meter.is_empty() => {
                self.claude_rejections.remove(meter);
            }
            _ => {}
        }
    }

    fn claude_reset(&self, line: Option<&(Option<String>, Option<u64>)>) -> Option<u64> {
        if let Some(meter) = line.and_then(|(meter, _)| meter.as_deref()) {
            return self
                .claude_rejections
                .get(meter)
                .copied()
                .flatten()
                .or_else(|| line.and_then(|(_, reset)| *reset));
        }
        match self.claude_rejections.len() {
            0 => line.and_then(|(_, reset)| *reset),
            1 => self.claude_rejections.values().next().copied().flatten(),
            _ => None,
        }
    }

    fn finish_codex_failure(&mut self, error: &Value, current_turn: bool) {
        self.cause = Some(codex_cause(error));
        if self.cause != Some(FailureCause::UsageLimit) {
            return;
        }
        let info = &error["codexErrorInfo"];
        // The account snapshot explains this typed quota error, not a general 429.
        if info != "usageLimitExceeded"
            && !info.as_object().is_some_and(|fields| {
                fields.len() == 1 && fields.contains_key("usageLimitExceeded")
            })
        {
            return;
        }
        if !current_turn || self.codex_credits_depleted {
            return;
        }
        let now = unix_seconds();
        self.resets_at = self
            .codex_clock_offset
            .and_then(|offset| usage_reset::codex_error_reset(error, now, offset))
            .or(self.codex_reset);
    }

    pub(super) fn answers_handshake(&self, value: &Value) -> bool {
        match self.request.runtime {
            Runtime::Claude => {
                value["type"] == "control_response"
                    && value["response"]["request_id"] == "initialize"
            }
            Runtime::Pi => value["type"] == "response" && value["id"] == "initialize",
            _ => value.get("method").is_none() && value["id"] == 0,
        }
    }

    pub(super) fn trace_kind(&self, value: &Value) -> String {
        if self.request.runtime == Runtime::Claude {
            return match value["type"].as_str() {
                Some(
                    kind @ ("system" | "assistant" | "user" | "result" | "control_response"
                    | "control_request"),
                ) => kind,
                _ => "message",
            }
            .into();
        }
        value["method"]
            .as_str()
            .or(value["type"].as_str())
            .unwrap_or(if value.get("id").is_some() {
                "response"
            } else {
                "message"
            })
            .chars()
            .take(60)
            .collect()
    }

    pub(super) fn codex_prompt_pending(&self) -> bool {
        self.request.runtime == Runtime::Codex && self.session.is_some() && self.turn.is_none()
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

    pub(super) fn stale_codex_decision(&self, request_id: &str) -> bool {
        self.request.runtime == Runtime::Codex && !self.pending.contains_key(request_id)
    }

    pub fn input(&mut self, input: Input) -> Result<Step> {
        let (request_id, allow) = match input {
            Input::Decision { request_id, allow } => (request_id, allow),
            Input::QuestionAnswer {
                request_id,
                answers,
            } => {
                return self.answer_claude_question(request_id, answers);
            }
            Input::Steer { text } => return self.steer(text),
            _ => bail!("cancel is handled by the process owner"),
        };
        ensure!(
            !self
                .pending
                .get(&request_id)
                .is_some_and(|p| p.question.is_some()),
            "native questions require a human answer"
        );
        let pending = self
            .pending
            .remove(&request_id)
            .ok_or_else(|| anyhow::anyhow!("unknown or expired approval request"))?;
        let response = match self.request.runtime {
            Runtime::Codex => {
                // "cancel" would also interrupt the turn. Codex accepts "decline"
                // even when availableDecisions does not list it.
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
                question: None,
            },
        );
        let parent_item_id = self.codex_parent(&input);
        let mut input = input;
        if parent_item_id.is_some()
            && let Some(fields) = input.as_object_mut()
        {
            // The server can only redact the main session's id, not a child's.
            fields.remove("threadId");
            fields.remove("turnId");
        }
        Ok(Step {
            events: vec![Event::Approval {
                parent_item_id,
                request_id,
                tool: tool.into(),
                input,
            }],
            ..Step::default()
        })
    }

    fn ask_claude_question(&mut self, id: &str, request: &Value) -> Result<Step> {
        ensure!(
            self.request.native_questions,
            "structured user input is not supported yet for this turn; Claude AskUserQuestion requires a live conversation with a human owner and a compatible server"
        );
        let tool_use_id = request["tool_use_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Claude question has no tool-use ID"))?;
        let input = request["input"].clone();
        let questions: NativeQuestions = serde_json::from_value(input.clone())
            .map_err(|_| anyhow::anyhow!("invalid Claude questions"))?;
        ensure!(questions.valid(), "invalid Claude questions");
        let mut step = self.approval(json!(id), "ferry_ask_user", input)?;
        let Event::Approval {
            request_id, input, ..
        } = &mut step.events[0]
        else {
            unreachable!("approval creates an approval event");
        };
        *input = serde_json::to_value(&questions)?;
        self.pending.get_mut(request_id).unwrap().question = Some((tool_use_id.into(), questions));
        Ok(step)
    }

    fn answer_claude_question(
        &mut self,
        request_id: String,
        answers: Vec<QuestionAnswer>,
    ) -> Result<Step> {
        let Some(pending) = self.pending.get(&request_id) else {
            // An answer can cross a native withdrawal in flight.
            return Ok(Step::default());
        };
        let Some((tool_use_id, questions)) = &pending.question else {
            bail!("answer does not belong to a native question");
        };
        ensure!(
            questions.valid_answers(&answers),
            "invalid Claude question answer"
        );
        let write = claude_question_response(pending, tool_use_id, questions, &answers);
        self.pending.remove(&request_id);
        Ok(Step {
            writes: vec![write],
            events: vec![Event::DecisionSent {
                request_id,
                allowed: true,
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
            Some(write) => {
                step.writes.push(write);
                self.set_claude_waiting(false, &mut step);
            }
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
            live_output: self.request.live_output,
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
        Some(thinking_event(
            format!("{id}:thinking:{}", self.thoughts),
            "finished",
            text,
            parent,
        ))
    }

    fn codex_parent(&self, params: &Value) -> Option<String> {
        Some(
            self.codex_children
                .get(params["threadId"].as_str()?)?
                .spawn
                .clone(),
        )
    }

    fn expire_codex(&mut self, thread: &str, request: Option<&Value>) -> Step {
        let mut step = Step::default();
        let parent = self
            .codex_children
            .get(thread)
            .map(|child| child.spawn.clone());
        self.pending.retain(|id, pending| {
            if pending.input["threadId"] == thread
                && request.is_none_or(|r| r == &pending.native_id)
            {
                step.events
                    .push(Event::approval_expired(id.clone(), parent.clone()));
                return false;
            }
            true
        });
        step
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
            let flush_tail = self.request.execution.is_some()
                && self
                    .request
                    .resource_policy
                    .as_ref()
                    .is_none_or(|p| p.agent_turn_output_bytes.is_none());
            if self.streamed.remove(id).as_deref() != Some(text) || flush_tail {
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
        if kind == "contextCompaction" {
            if method == "item/completed" {
                step.events.push(compaction(id, None, None));
            }
            return Ok(step);
        }
        // A resumed session can message a sub-agent an earlier turn spawned, so
        // the first call that names a thread owns it, whichever call that is.
        if matches!(kind, "subAgentActivity" | "collabAgentToolCall") {
            let activity = kind == "subAgentActivity";
            if activity && !matches!(item["kind"].as_str(), Some("started" | "interacted")) {
                return Ok(step);
            }
            let parent = self.codex_parent(params);
            let threads = if activity {
                std::slice::from_ref(&item["agentThreadId"])
            } else {
                item["receiverThreadIds"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice)
            };
            for thread in threads.iter().filter_map(Value::as_str) {
                ensure!(
                    !thread.is_empty() && !id.is_empty() && self.session.as_deref() != Some(thread),
                    "invalid child thread"
                );
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    self.codex_children.entry(thread.into())
                {
                    let child = slot.insert(CodexChild {
                        spawn: id.into(),
                        turn: None,
                        ended: false,
                        name: activity.then(|| {
                            item["agentPath"]
                                .as_str()
                                .and_then(|path| path.rsplit('/').find(|part| !part.is_empty()))
                                .unwrap_or("agent")
                                .into()
                        }),
                        parent: parent.clone(),
                    });
                    step.events.extend(child.activity("running"));
                }
            }
        }
        if !matches!(
            kind,
            "commandExecution"
                | "fileChange"
                | "mcpToolCall"
                | "dynamicToolCall"
                | "plan"
                | "webSearch"
                | "collabAgentToolCall"
        ) {
            return Ok(step);
        }
        let completed = method == "item/completed";
        if id.is_empty()
            || (kind == "plan"
                && (!completed
                    || item["text"]
                        .as_str()
                        .is_none_or(|text| text.trim().is_empty())))
        {
            return Ok(step);
        }
        // The built-in bridge records its own authorized result on the server.
        let mcp_details = kind == "mcpToolCall"
            && !(self.request.platform_tools && item["server"].as_str() == Some("ferry"));
        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"))
            || item["exitCode"].as_i64().is_some_and(|code| code != 0)
            || (mcp_details && item["error"].is_object())
            || (kind == "dynamicToolCall" && item["success"].as_bool() == Some(false));
        if self.request.live_output && kind == "commandExecution" {
            if completed {
                self.live_output.finish(id);
            } else {
                self.live_output.start(id);
            }
        }
        let text_output = |raw: &str, exit_code| {
            let redacted;
            let raw = if !self.request.live_output_secrets.is_empty()
                || self.request.execution.is_some()
            {
                let mut secrets: Vec<&str> = self
                    .request
                    .live_output_secrets
                    .iter()
                    .map(String::as_str)
                    .collect();
                if self.request.execution.is_some() {
                    secrets.extend(self.session.as_deref());
                    secrets.extend(params["threadId"].as_str());
                }
                redacted = super::live_output::final_text(raw, &secrets);
                &redacted
            } else {
                raw
            };
            let (text, truncated) = super::output::clip_output(raw);
            ToolOutput {
                text,
                truncated,
                exit_code,
                diff: None,
            }
        };
        let output = match kind {
            "commandExecution" if completed => Some(text_output(
                item["aggregatedOutput"].as_str().unwrap_or(""),
                item["exitCode"].as_i64().map(|code| code as i32),
            )),
            "mcpToolCall" if completed && mcp_details => {
                let text = item["error"]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        item["result"]["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|part| part["type"].as_str() == Some("text"))
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                (!text.is_empty()).then(|| text_output(&text, None))
            }
            "dynamicToolCall" if completed => {
                let text = item["contentItems"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"].as_str() == Some("inputText"))
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                (!text.is_empty()).then(|| text_output(&text, None))
            }
            "plan" => item["text"].as_str().map(|text| text_output(text, None)),
            "fileChange" if completed => {
                let diff = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|change| {
                        let path = change["path"].as_str().unwrap_or("");
                        let diff = change["diff"].as_str().unwrap_or("");
                        if path.is_empty() || path.contains(['\t', '\r', '\n']) {
                            return diff.to_owned();
                        }
                        if change["kind"]["type"].as_str() == Some("update")
                            && diff.starts_with("@@ ")
                        {
                            return format!("--- a/{path}\n+++ b/{path}\n{diff}");
                        }
                        format!("--- {path}\n{diff}")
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
        let web_search_input = (kind == "webSearch")
            .then(|| {
                let action = &item["action"];
                let query = item["query"]
                    .as_str()
                    .filter(|query| !query.trim().is_empty())
                    .or_else(|| action["query"].as_str());
                Value::Object(
                    [
                        ("query", query.map(Value::from)),
                        ("url", action["url"].as_str().map(Value::from)),
                        ("pattern", action["pattern"].as_str().map(Value::from)),
                        (
                            "action",
                            action["type"].as_str().map(|kind| json!({"type": kind})),
                        ),
                    ]
                    .into_iter()
                    .filter_map(|(key, value)| value.map(|value| (key.into(), value)))
                    .collect(),
                )
            })
            .filter(|input| input.as_object().is_some_and(|fields| !fields.is_empty()));
        step.events.push(Event::Tool {
            item_id: id.into(),
            name: match kind {
                "collabAgentToolCall" => item["tool"].as_str().unwrap_or(kind).into(),
                "webSearch" => "WebSearch".into(),
                "mcpToolCall" if mcp_details => {
                    match (item["server"].as_str(), item["tool"].as_str()) {
                        (Some(server), Some(tool)) if !server.is_empty() && !tool.is_empty() => {
                            format!("mcp__{server}__{tool}")
                        }
                        _ => kind.into(),
                    }
                }
                "dynamicToolCall" => match (item["namespace"].as_str(), item["tool"].as_str()) {
                    (Some(namespace), Some(tool)) if !namespace.is_empty() && !tool.is_empty() => {
                        format!("dynamic/{namespace}/{tool}")
                    }
                    (_, Some(tool)) if !tool.is_empty() => format!("dynamic/{tool}"),
                    _ => kind.into(),
                },
                _ => kind.into(),
            },
            input: match kind {
                "commandExecution" => item.get("command"),
                "fileChange" => item.get("changes"),
                "mcpToolCall" | "dynamicToolCall" => item.get("arguments"),
                "collabAgentToolCall" => item.get("prompt"),
                _ => None,
            }
            .filter(|value| !value.is_null())
            .cloned()
            .or(web_search_input),
            state: if !completed {
                "running"
            } else if failed {
                "failed"
            } else {
                "finished"
            }
            .into(),
            background: None,
            duration_ms: item["durationMs"].as_u64(),
            output,
            parent_item_id: None,
        });
        Ok(step)
    }

    fn codex_goal_response(&mut self, value: &Value) -> Step {
        if !std::mem::take(&mut self.codex_goal_pending) || value.get("error").is_some() {
            return Step::default();
        }
        let (Some(thread), Some(result)) = (self.session.as_deref(), value["result"].as_object())
        else {
            return Step::default();
        };
        let goal = match result.get("goal") {
            None | Some(Value::Null) => None,
            Some(value) => match codex_goal(value, thread) {
                Some(goal) => Some(goal),
                None => return Step::default(),
            },
        };
        Step {
            events: vec![Event::NativeGoal {
                native_session_id: thread.into(),
                goal,
            }],
            ..Step::default()
        }
    }

    fn codex_goal_notification(&mut self, method: &str, params: &Value) -> Step {
        let Some(thread) = self.session.as_deref() else {
            return Step::default();
        };
        if !self.request.codex_goal
            || params["threadId"].as_str() != Some(thread)
            || (!params["turnId"].is_null()
                && (self.turn.is_none() || params["turnId"].as_str() != self.turn.as_deref()))
        {
            return Step::default();
        }
        let goal = if method == "thread/goal/updated" {
            let Some(goal) = codex_goal(&params["goal"], thread) else {
                return Step::default();
            };
            Some(goal)
        } else {
            None
        };
        self.codex_goal_pending = false;
        Step {
            events: vec![Event::NativeGoal {
                native_session_id: thread.into(),
                goal,
            }],
            ..Step::default()
        }
    }

    fn codex(&mut self, value: Value) -> Result<Step> {
        if value.get("method").is_none() {
            if self.request.codex_goal && value["id"].as_u64() == Some(CODEX_GOAL_GET_ID) {
                return Ok(self.codex_goal_response(&value));
            }
            // Steering is best effort: a turn that already ended rejects it,
            // and that is no reason to fail the turn it was meant for.
            if value["id"].as_u64().is_some_and(|id| id >= STEER_IDS) {
                if let Some(error) = value.get("error") {
                    tracing::warn!(%error, "Codex 拒绝了插话");
                }
                return Ok(Step::default());
            }
            if let Some(error) = value.get("error") {
                let method = match value["id"].as_u64() {
                    Some(0) if !self.ready => "initialize",
                    Some(1) if self.ready && self.session.is_none() => {
                        if self.request.native_session_id.is_some() {
                            "thread/resume"
                        } else {
                            "thread/start"
                        }
                    }
                    Some(2) if self.session.is_some() => "turn/start",
                    _ => bail!("unexpected Codex response"),
                };
                let cause = if method == "thread/resume"
                    && let Some(id) = self.request.native_session_id.as_deref()
                    && error["code"] == -32600
                    && error["data"].is_null()
                    && error["message"]
                        .as_str()
                        .and_then(|message| message.strip_prefix("no rollout found for thread id "))
                        == Some(id)
                {
                    FailureCause::NativeSessionMissing
                } else {
                    codex_startup_cause(method, error)
                };
                if method != "turn/start"
                    && cause == FailureCause::CliBusy
                    && self.startup_retries < 2
                {
                    self.startup_retries += 1;
                    self.cause = Some(cause);
                    return Ok(Step {
                        retry_startup: true,
                        ..Step::default()
                    });
                }
                self.cause = Some(cause);
                return Ok(Step {
                    done: Some(Outcome::Failed),
                    ..Step::default()
                });
            }
            let result = &value["result"];
            return match value["id"].as_u64() {
                Some(0) if !self.ready => {
                    self.cause = None;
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
                    self.cause = None;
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
                    let mut params = json!({
                        "threadId":self.session,"input":[{"type":"text","text":self.request.prompt}],
                        "sandboxPolicy":sandbox});
                    // Codex keeps this for later turns of the thread, but a
                    // resume that names the model starts from the host's own.
                    if let Some(effort) = &self.request.effort {
                        params["effort"] = json!(effort);
                    }
                    let mut writes = vec![json!({"id":2,"method":"turn/start","params":params})];
                    if self.request.codex_goal {
                        writes.push(json!({"id":CODEX_GOAL_GET_ID,"method":"thread/goal/get",
                            "params":{"threadId":self.session}}));
                        self.codex_goal_pending = true;
                    }
                    Ok(Step {
                        writes,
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
        let thread = params["threadId"].as_str().unwrap_or("");
        if matches!(method, "thread/goal/updated" | "thread/goal/cleared")
            && value.get("id").is_none()
        {
            return Ok(self.codex_goal_notification(method, params));
        }
        if method == "account/rateLimits/updated" && value.get("id").is_none() {
            // Unscoped account notifications belong to this invocation only once
            // its native turn starts. Scoped notifications must agree as well.
            if self.turn.is_some()
                && (params["threadId"].is_null() || self.session.as_deref() == Some(thread))
                && (params["turnId"].is_null() || self.turn.as_deref() == params["turnId"].as_str())
            {
                let snapshot = &params["rateLimits"];
                self.codex_reset = usage_reset::codex_snapshot_reset(snapshot, unix_seconds());
                self.codex_credits_depleted = usage_reset::codex_credits_depleted(snapshot);
            }
            return Ok(Step::default());
        }
        if method == "account/updated" && value.get("id").is_none() {
            self.codex_reset = None;
            self.codex_credits_depleted = false;
        }
        let child = self.codex_children.get(thread);
        let turn = match child {
            Some(child) => child.turn.as_deref(),
            None => self.turn.as_deref(),
        };

        if method == "item/commandExecution/outputDelta" && value.get("id").is_none() {
            let thread_is_current = child.is_some() || self.session.as_deref() == Some(thread);
            if self.request.live_output
                && thread_is_current
                && let (Some(item), Some(native_turn)) =
                    (params["itemId"].as_str(), params["turnId"].as_str())
                && !thread.is_empty()
                && !native_turn.is_empty()
                && turn == Some(native_turn)
            {
                if let Some(delta) = params["delta"].as_str() {
                    let mut secrets: Vec<&str> = self
                        .request
                        .live_output_secrets
                        .iter()
                        .map(String::as_str)
                        .collect();
                    if self.request.execution.is_some() {
                        secrets.extend(self.session.as_deref());
                        secrets.push(thread);
                    }
                    self.live_output.append(item, delta, &secrets);
                } else {
                    self.live_output.lost_chunk(
                        item,
                        self.request.execution.is_some()
                            || !self.request.live_output_secrets.is_empty(),
                    );
                }
            }
            return Ok(Step::default());
        }
        if child.is_none()
            && (method.starts_with("turn/")
                || method.starts_with("item/")
                || matches!(
                    method,
                    "thread/tokenUsage/updated" | "serverRequest/resolved"
                )
                || value.get("id").is_some())
        {
            ensure!(
                self.session.as_deref() == Some(thread),
                "event belongs to a different native session"
            );
        }
        if let Some(id) = value.get("id") {
            ensure!(id.is_string() || id.is_i64(), "invalid native request id");
            if !matches!(
                method,
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
            ) {
                if child.is_some() {
                    return Ok(Step {
                        writes: vec![
                            json!({"id":id,"error":{"code":-32601,"message":"Unsupported native request"}}),
                        ],
                        ..Step::default()
                    });
                }
                bail!("unsupported native input or permission request");
            }
            ensure!(
                turn.is_some() && params["turnId"].as_str() == turn,
                "approval belongs to a different or inactive turn"
            );
            if let Some(decisions) = params["availableDecisions"].as_array() {
                ensure!(
                    decisions.iter().any(|v| v.as_str() == Some("accept")),
                    "runtime cannot grant this item only"
                );
            }
            return self.approval(id.clone(), method, params.clone());
        }
        if method == "serverRequest/resolved" {
            return Ok(self.expire_codex(thread, Some(&params["requestId"])));
        }
        if let Some(child) = child {
            match method {
                "turn/started" => {
                    let id = params["turn"]["id"].as_str().unwrap_or("");
                    ensure!(
                        !id.is_empty() && child.turn.as_deref().is_none_or(|old| old == id),
                        "invalid child turn"
                    );
                    // A follow-up task puts a finished sub-agent back to work.
                    let resumed = (child.ended && child.turn.is_none())
                        .then(|| child.activity("running"))
                        .flatten();
                    self.codex_children.get_mut(thread).unwrap().turn = Some(id.into());
                    return Ok(Step {
                        events: resumed.into_iter().collect(),
                        ..Step::default()
                    });
                }
                "turn/completed" | "error" if method != "error" || params["willRetry"] != true => {
                    if child.turn.is_none() {
                        return Ok(Step::default());
                    }
                    let id = if method == "error" {
                        &params["turnId"]
                    } else {
                        &params["turn"]["id"]
                    };
                    ensure!(
                        child.turn.as_deref() == id.as_str(),
                        "completion belongs to a different child turn"
                    );
                    let terminal = child.activity(match params["turn"]["status"].as_str() {
                        Some("completed") => "finished",
                        Some("interrupted") => "cancelled",
                        _ => "failed",
                    });
                    let ended = self.codex_children.get_mut(thread).unwrap();
                    ended.turn = None;
                    ended.ended = true;
                    let mut step = self.expire_codex(thread, None);
                    step.events.extend(terminal);
                    return Ok(step);
                }
                "item/started" | "item/completed" | "item/agentMessage/delta" => {
                    if let (Some(active), Some(id)) = (turn, params["turnId"].as_str()) {
                        ensure!(active == id, "item belongs to a different child turn");
                    }
                    let spawn = child.spawn.clone();
                    let mut step = self.codex_item(method, params)?;
                    for event in &mut step.events {
                        if let Event::Tool { parent_item_id, .. }
                        | Event::Text { parent_item_id, .. } = event
                        {
                            *parent_item_id = Some(spawn.clone());
                        }
                    }
                    return Ok(step);
                }
                _ => {}
            }
            // Child usage must never replace the main turn's last sample.
            return Ok(Step::default());
        }
        if (method.starts_with("turn/")
            || method.starts_with("item/")
            || method == "thread/tokenUsage/updated")
            && let Some(id) = params["turnId"].as_str()
        {
            // Resuming can report the previous turn's usage.
            if method == "thread/tokenUsage/updated" && turn != Some(id) {
                return Ok(Step::default());
            }
            ensure!(
                turn == Some(id),
                "event {method} belongs to native turn {id}, expected {turn:?}"
            );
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
                        context_window: params["tokenUsage"]["modelContextWindow"].as_u64(),
                    });
            }
            "turn/completed" => {
                ensure!(
                    self.turn.as_deref() == params["turn"]["id"].as_str(),
                    "completion belongs to a different turn"
                );
                // The process ends with this turn, and its sub-agents with it.
                let running: Vec<String> = self
                    .codex_children
                    .iter()
                    .filter(|(_, child)| child.turn.is_some())
                    .map(|(thread, _)| thread.clone())
                    .collect();
                for thread in running {
                    step.events.extend(self.expire_codex(&thread, None).events);
                    step.events
                        .extend(self.codex_children[&thread].activity("cancelled"));
                }
                ensure!(
                    self.pending.is_empty(),
                    "runtime completed with unresolved approvals"
                );
                if params["turn"]["status"] == "failed" {
                    check_authentication_error(&params["turn"]["error"])?;
                    self.finish_codex_failure(&params["turn"]["error"], self.turn.is_some());
                }
                step.done = Some(match params["turn"]["status"].as_str() {
                    Some("completed") => Outcome::Completed,
                    Some("interrupted") => Outcome::Cancelled,
                    _ => Outcome::Failed,
                });
            }
            "error" if params["willRetry"] != true => {
                if (!params["threadId"].is_null() && self.session.as_deref() != Some(thread))
                    || (self.turn.is_some()
                        && !params["turnId"].is_null()
                        && self.turn.as_deref() != params["turnId"].as_str())
                {
                    return Ok(step);
                }
                check_authentication_error(&params["error"])?;
                self.finish_codex_failure(&params["error"], self.turn.is_some());
                step.done = Some(Outcome::Failed);
            }
            _ => {}
        }
        Ok(step)
    }

    fn claude(&mut self, value: Value) -> Result<Step> {
        let mut step = Step::default();
        // This result echoes the requested session ID even though it never bound
        // or received the prompt. Recognize it before publishing a session.
        if !self.ready
            && self.session.is_none()
            && let Some(id) = self.request.native_session_id.as_deref()
            && claude_missing_session(&value, id)
        {
            self.cause = Some(FailureCause::NativeSessionMissing);
            step.done = Some(Outcome::Failed);
            return Ok(step);
        }
        if value["type"] == "stream_event" && (!self.ready || parent_tool(&value).is_some()) {
            return Ok(step);
        }
        if value["type"] == "rate_limit_event" {
            let session = self
                .session
                .as_deref()
                .or(self.request.native_session_id.as_deref());
            if self.ready
                && parent_tool(&value).is_none()
                && let Some(id) = value["session_id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 256)
            {
                if session == Some(id) {
                    self.record_claude_rejection(&value["rate_limit_info"]);
                } else if session.is_none() {
                    // The first rate event can precede the session's binding.
                    self.claude_pending_limit = Some((id.into(), value["rate_limit_info"].clone()));
                }
            }
            return Ok(step);
        }
        if let Some(id) = value["session_id"].as_str().filter(|id| !id.is_empty()) {
            let first = self.session.is_none();
            let event = self.bind(id)?;
            if first {
                if let Some((_, info)) = self
                    .claude_pending_limit
                    .take()
                    .filter(|(session, _)| session == id)
                {
                    self.record_claude_rejection(&info);
                }
                step.events.push(event);
            }
        }
        match value["type"].as_str() {
            Some("system") if self.request.claude_background.is_some() => {
                if value["subtype"] == "init" && parent_tool(&value).is_none() {
                    self.set_claude_waiting(false, &mut step);
                } else {
                    self.claude_tasks.observe(&value, &mut step.events);
                    if self.claude_waiting.is_some() {
                        self.set_claude_waiting(true, &mut step);
                    }
                }
            }
            Some("stream_event") => {
                if self
                    .session
                    .as_deref()
                    .is_some_and(|id| value["session_id"] == id)
                {
                    self.claude_thinking
                        .observe(&value, &mut self.thoughts, &mut step.events);
                }
                step.events.extend(self.claude_text.partial(&value));
            }
            Some("control_response") => {
                ensure!(
                    !self.ready && value["response"]["request_id"] == "initialize",
                    "Claude initialization failed"
                );
                let response = &value["response"];
                if response["subtype"] != "success" {
                    self.cause = Some(claude_cause(
                        response,
                        response["error"].as_str().unwrap_or_default(),
                        self.claude_gateway,
                    ));
                    step.done = Some(Outcome::Failed);
                    return Ok(step);
                }
                let account = &response["response"]["account"];
                self.claude_gateway |= account["apiProvider"]
                    .as_str()
                    .is_some_and(|provider| provider != "firstParty")
                    || matches!(
                        account["apiKeySource"].as_str(),
                        Some("ANTHROPIC_API_KEY" | "apiKeyHelper")
                    )
                    || matches!(
                        account["tokenSource"].as_str(),
                        Some("ANTHROPIC_AUTH_TOKEN" | "CLAUDE_CODE_OAUTH_TOKEN")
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
                if tool == "AskUserQuestion" {
                    return self.ask_claude_question(id, request);
                }
                return self.approval(json!(id), tool, request["input"].clone());
            }
            Some("control_cancel_request") => {
                if let Some((id, _)) = self.pending.iter().find(|(_, pending)| {
                    pending.question.is_some() && pending.native_id == value["request_id"]
                }) {
                    let id = id.clone();
                    self.pending.remove(&id);
                    step.events.push(Event::approval_expired(id, None));
                }
            }
            Some("system")
                if value["subtype"] == "compact_boundary" && parent_tool(&value).is_none() =>
            {
                // What the last request measured is gone.
                self.claude_context = None;
                let sizes = &value["compact_metadata"];
                step.events.push(compaction(
                    value["uuid"].as_str().unwrap_or("compaction"),
                    sizes["pre_tokens"].as_u64(),
                    sizes["post_tokens"].as_u64(),
                ));
            }
            Some("assistant") => {
                ensure!(
                    self.ready && self.session.is_some(),
                    "assistant output before initialization"
                );
                if claude_api_error(&value) {
                    if parent_tool(&value).is_some() {
                        self.claude_subagent_failed = true;
                    } else {
                        let text = value["message"]["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|block| block["type"] == "text")
                            .filter_map(|block| block["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        self.claude_failure =
                            Some(claude_cause(&value, &text, self.claude_gateway));
                        self.claude_failure_line =
                            usage_reset::claude_error_line(&value, &text, unix_seconds());
                    }
                    return Ok(step);
                }
                if parent_tool(&value).is_none() {
                    self.claude_failure = None;
                    self.claude_failure_line = None;
                    self.claude_rejections.clear();
                }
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
                    self.claude_model = value["message"]["model"].as_str().unwrap_or("").into();
                }
                let parent = parent_tool(&value);
                if let Some(content) = value["message"]["content"].as_array() {
                    let id = value["message"]["id"].as_str().unwrap_or("assistant");
                    // Thinking comes before what it led to.
                    if parent.is_some()
                        || !self
                            .session
                            .as_deref()
                            .is_some_and(|id| value["session_id"] == id)
                        || !self.claude_thinking.complete(&value, &mut step.events)
                    {
                        for block in content.iter().filter(|v| v["type"] == "thinking") {
                            let thought = block["thinking"].as_str().unwrap_or("");
                            step.events
                                .extend(self.thinking(id, thought, parent.clone()));
                        }
                    }
                    for text in content
                        .iter()
                        .filter(|v| v["type"] == "text")
                        .filter_map(|v| v["text"].as_str())
                    {
                        step.events
                            .extend(self.claude_text.complete(id, parent.clone(), text));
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
                            background: None,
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
                    let secrets: Vec<_> = self
                        .request
                        .live_output_secrets
                        .iter()
                        .map(String::as_str)
                        .collect();
                    let raw = if secrets.is_empty() {
                        raw
                    } else {
                        super::live_output::final_text(&raw, &secrets)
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
                        background: None,
                        duration_ms,
                    });
                }
            }
            Some("result") => {
                if parent_tool(&value).is_some() {
                    self.claude_subagent_failed |= value["is_error"] == true;
                    return Ok(step);
                }
                ensure!(
                    self.ready && self.session.is_some() && self.pending.is_empty(),
                    "Claude completed without valid session or with unresolved approval"
                );
                if self.request.claude_background.is_some()
                    && let Some(index) = value["result_index"].as_u64()
                {
                    if self.claude_result_index.is_some_and(|last| index <= last) {
                        return Ok(step);
                    }
                    self.claude_result_index = Some(index);
                }
                // Claude's usage covers this result's requests. Cached prompt tokens
                // are separate, while total_cost_usd and modelUsage are cumulative.
                let usage = value["usage"]["input_tokens"]
                    .as_u64()
                    .zip(value["usage"]["output_tokens"].as_u64())
                    .map(|(input_tokens, output_tokens)| Usage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens: value["usage"]["cache_read_input_tokens"].as_u64(),
                        cache_write_tokens: value["usage"]["cache_creation_input_tokens"].as_u64(),
                        context_tokens: self.claude_context,
                        context_window: value["modelUsage"]
                            .get(&self.claude_model)
                            .and_then(|model| model["contextWindow"].as_u64()),
                    });
                if let Some(mut usage) = usage {
                    if let Some(previous) = self.usage.as_ref() {
                        usage.input_tokens =
                            previous.input_tokens.saturating_add(usage.input_tokens);
                        usage.output_tokens =
                            previous.output_tokens.saturating_add(usage.output_tokens);
                        usage.cache_read_tokens =
                            sum_reported(previous.cache_read_tokens, usage.cache_read_tokens);
                        usage.cache_write_tokens =
                            sum_reported(previous.cache_write_tokens, usage.cache_write_tokens);
                        usage.context_window = usage.context_window.or(previous.context_window);
                    }
                    self.usage = Some(usage);
                }
                self.cause = None;
                self.resets_at = None;
                let outcome = if value["subtype"] == "success" && value["is_error"] == false {
                    Outcome::Completed
                } else {
                    let text = if value["subtype"] == "error_during_execution"
                        || matches!(
                            value["terminal_reason"].as_str(),
                            Some("aborted_streaming" | "aborted_tools")
                        ) {
                        ""
                    } else {
                        value["result"].as_str().unwrap_or_default()
                    };
                    let raw_line = (!matches!(
                        value["terminal_reason"].as_str(),
                        Some("aborted_streaming" | "aborted_tools")
                    ))
                    .then(|| value["result"].as_str())
                    .flatten()
                    .unwrap_or_default();
                    let line = usage_reset::claude_error_line(&value, raw_line, unix_seconds());
                    let result_cause = claude_cause(&value, text, self.claude_gateway);
                    let result_cause = if line.is_some()
                        && matches!(
                            result_cause,
                            FailureCause::Unknown | FailureCause::RateLimited
                        ) {
                        FailureCause::UsageLimit
                    } else {
                        result_cause
                    };
                    self.cause = Some(
                        if claude_api_error(&value) && result_cause != FailureCause::Unknown {
                            result_cause
                        } else if let Some(cause) = self
                            .claude_failure
                            .filter(|cause| *cause != FailureCause::Unknown)
                        {
                            cause
                        } else if result_cause != FailureCause::Unknown {
                            result_cause
                        } else if self.claude_subagent_failed {
                            FailureCause::SubagentError
                        } else {
                            FailureCause::Unknown
                        },
                    );
                    if self.cause == Some(FailureCause::RateLimited)
                        && self.claude_rejections.keys().any(|meter| !meter.is_empty())
                    {
                        self.cause = Some(FailureCause::UsageLimit);
                    }
                    if self.cause == Some(FailureCause::UsageLimit) {
                        self.resets_at =
                            self.claude_reset(line.as_ref().or(self.claude_failure_line.as_ref()));
                    }
                    Outcome::Failed
                };
                self.claude_thinking.finish(&mut step.events);
                self.claude_subagent_failed = false;
                self.claude_failure = None;
                self.claude_failure_line = None;
                self.claude_rejections.clear();
                if self.request.claude_background.is_some() {
                    self.claude_result = Some(outcome);
                }
                if self.claude_tasks.running() {
                    if self.request.claude_background == Some(ClaudeBackground::Unattended) {
                        self.claude_background_deadline.get_or_insert_with(|| {
                            tokio::time::Instant::now() + std::time::Duration::from_secs(600)
                        });
                    }
                    self.set_claude_waiting(outcome == Outcome::Completed, &mut step);
                } else {
                    step.done = Some(outcome);
                }
            }
            _ => {}
        }
        Ok(step)
    }
}

fn sum_reported(previous: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (previous, next) {
        (Some(previous), Some(next)) => Some(previous.saturating_add(next)),
        _ => previous.or(next),
    }
}

// Matching rules adapted from Orca, MIT License.
// Copyright (c) 2026 Lovecast Inc.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
fn codex_goal(value: &Value, thread: &str) -> Option<NativeGoal> {
    if value["threadId"].as_str()? != thread {
        return None;
    }
    let status = match value["status"].as_str()? {
        "active" => NativeGoalStatus::Active,
        "paused" => NativeGoalStatus::Paused,
        "blocked" => NativeGoalStatus::Blocked,
        "usageLimited" => NativeGoalStatus::UsageLimited,
        "budgetLimited" => NativeGoalStatus::BudgetLimited,
        "complete" => NativeGoalStatus::Complete,
        _ => return None,
    };
    let token_budget = match value.get("tokenBudget") {
        None | Some(Value::Null) => None,
        Some(budget) => Some(budget.as_u64()?),
    };
    let goal = NativeGoal {
        objective: value["objective"].as_str()?.into(),
        status,
        tokens_used: value["tokensUsed"].as_u64()?,
        token_budget,
        time_used_seconds: value["timeUsedSeconds"].as_u64()?,
    };
    goal.valid().then_some(goal)
}

fn claude_missing_session(value: &Value, id: &str) -> bool {
    value["type"] == "result"
        && value["subtype"] == "error_during_execution"
        && value["is_error"] == true
        && value["parent_tool_use_id"].is_null()
        && value["session_id"] == id
        && value["errors"].as_array().is_some_and(|errors| {
            matches!(errors.as_slice(), [error] if error.as_str()
                .and_then(|message| message.strip_prefix("No conversation found with session ID: ")) == Some(id))
        })
}

fn codex_startup_cause(method: &str, error: &Value) -> FailureCause {
    let code = error["code"].as_i64();
    let data = &error["data"];
    let message = error["message"].as_str().unwrap_or_default();
    let thread = matches!(method, "thread/start" | "thread/resume");
    if thread && code == Some(-32600) && data["action"] == "relogin" {
        return FailureCause::SignInRequired;
    }
    let temporary = match code {
        Some(-32001) => message == "Server overloaded; retry later.",
        Some(-32600) if thread => {
            data["reason"] == "serverShuttingDown"
                || (data["reason"] == "cloudConfigBundle"
                    && (data["errorCode"] == "Timeout"
                        || (data["errorCode"] == "RequestFailed"
                            && data["detail"]
                                == "Failed to load cloud config bundle (workspace-managed policies).")))
                || message == "Workspace change in progress; retry when it completes"
                || (method == "thread/resume"
                    && message.starts_with("thread ")
                    && message
                        .ends_with(" is closing; retry thread/resume after the thread is closed"))
        }
        Some(-32603) if method == "thread/start" => {
            message.starts_with("error creating thread: ")
                && message.contains("thread-store retryable error: ")
        }
        _ => false,
    };
    if temporary {
        FailureCause::CliBusy
    } else if matches!(code, Some(-32700 | -32600 | -32601 | -32602)) {
        FailureCause::BadRequest
    } else {
        FailureCause::CliRequestFailed
    }
}

// Claude field aliases and upstream-error markers were adapted from Orca
// (MIT License, Copyright (c) 2026 Lovecast Inc.). Full notice above.
fn claude_api_error(value: &Value) -> bool {
    value["is_api_error_message"] == true
        || [
            "error",
            "api_error",
            "apiError",
            "api_error_status",
            "apiErrorStatus",
            "api_error_code",
            "apiErrorCode",
            "api_error_type",
            "apiErrorType",
        ]
        .iter()
        .any(|key| value.get(*key).is_some_and(|field| !field.is_null()))
}

fn claude_cause(value: &Value, text: &str, gateway: bool) -> FailureCause {
    // Claude reports both with a general status (400, 429); a retry cannot
    // help here, so the more exact reason wins.
    let exact = text_cause(text);
    if matches!(
        exact,
        FailureCause::ContextTooLong | FailureCause::UsageLimit
    ) {
        return exact;
    }
    let field = |snake: &str, camel: &str| value[snake].as_str().or_else(|| value[camel].as_str());
    let kind = field("api_error", "apiError").or_else(|| value["error"].as_str());
    let code = field("api_error_code", "apiErrorCode");
    let error_type = field("api_error_type", "apiErrorType");
    let status = ["api_error_status", "apiErrorStatus"]
        .iter()
        .filter_map(|key| value[*key].as_u64())
        .find(|status| (100..=599).contains(status));
    for kind in [code, error_type, kind].into_iter().flatten() {
        match kind {
            "no_credential" => return FailureCause::SignInRequired,
            "provider_credentials" => return FailureCause::GatewayDenied,
            "permission_error" | "api_key_auth_disabled" | "organization_disabled" => {
                return if gateway {
                    FailureCause::GatewayDenied
                } else {
                    FailureCause::OrganisationDenied
                };
            }
            "token_revoked" if !gateway => return FailureCause::SignInRequired,
            "usage_limit_reached" => return FailureCause::UsageLimit,
            "rate_limit_error" | "rate_limit" => return FailureCause::RateLimited,
            "overloaded_error" => return FailureCause::Overloaded,
            "api_error"
            | "server_error"
            | "service_unavailable"
            | "internal_error"
            | "bad_gateway"
            | "gateway_timeout"
            | "timeout_error" => return FailureCause::ServerError,
            "upstream_error" => return FailureCause::UpstreamError,
            _ => {}
        }
    }
    let text_lower = text.to_ascii_lowercase();
    let status = status.or_else(|| {
        let prefixed = ["api error: ", "(http ", "status "]
            .iter()
            .filter_map(|prefix| text_lower.split_once(prefix).map(|(_, suffix)| suffix));
        prefixed
            .chain(std::iter::once(text_lower.trim_start()))
            .filter_map(|suffix| suffix.get(..3)?.parse::<u64>().ok())
            .find(|status| (400..=599).contains(status))
    });
    let embedded_error = text.find('{').and_then(|start| {
        let bytes = &text.as_bytes()[start..];
        serde_json::Deserializer::from_slice(&bytes[..bytes.len().min(16_384)])
            .into_iter::<Value>()
            .next()?
            .ok()
    });
    let embedded_kind = embedded_error.as_ref().and_then(|value| {
        value["error"]["code"]
            .as_str()
            .or(value["error"]["type"].as_str())
            .or(value["code"].as_str())
            .or(value["type"].as_str())
    });
    let upstream_page = matches!(
        embedded_kind,
        Some(
            "api_error"
                | "upstream_error"
                | "server_error"
                | "bad_gateway"
                | "gateway_timeout"
                | "service_unavailable"
        )
    ) || [
        "<!doctype html",
        "<html",
        "not an api reply",
        "bad gateway",
        "gateway timeout",
        "service unavailable",
        "upstream error",
    ]
    .iter()
    .any(|marker| text_lower.contains(marker));
    match status {
        Some(401 | 403) if upstream_page => FailureCause::UpstreamError,
        Some(401 | 403) if gateway => FailureCause::GatewayDenied,
        Some(401) => FailureCause::SignInRequired,
        Some(403) => FailureCause::OrganisationDenied,
        Some(429) => FailureCause::RateLimited,
        Some(503 | 529) => FailureCause::Overloaded,
        Some(500..) => FailureCause::ServerError,
        Some(400..) => FailureCause::BadRequest,
        _ if upstream_page => FailureCause::UpstreamError,
        _ if text_lower.contains("not logged in") => FailureCause::SignInRequired,
        _ if gateway && kind == Some("authentication_failed") => FailureCause::GatewayDenied,
        _ => exact,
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
    } else if has(&["usage limit", "quota", "credit balance"])
        || text
            .split_once("hit your ")
            .is_some_and(|(_, rest)| rest.lines().next().unwrap_or_default().contains("limit"))
    {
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
