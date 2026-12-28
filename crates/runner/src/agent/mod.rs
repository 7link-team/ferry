//! Structured native CLI execution. The caller owns authorization, persistence,
//! directory exclusion and host/user/native-session binding; no shell is used.
pub(crate) mod file_tools;
mod live_output;
pub(crate) mod native_sessions;
mod output;
pub(crate) mod paths;
pub(crate) mod platform;
pub(super) mod probe;
mod protocol;
mod provider;
pub(super) mod provision;
pub(crate) mod terminal_hook;
pub(crate) mod terminal_native_gate;
pub(crate) mod terminal_record;
#[cfg(test)]
mod tests;
pub(crate) mod worktree;

use anyhow::{Context, Result, bail, ensure};
use ferry_protocol::agent::{Event, FailureCause, Input, Outcome, Permission, Request, Runtime};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, watch},
};

// CLIs can place a complete multi-MiB tool result on one JSON line.
// Transport buffers stay bounded independently of the model context window.
use ferry_protocol::resources::{ResourcePolicy, allows, byte_limit};

/// A stable, isolated directory under this Runner instance's private state.
/// Keys are server-issued conversation/Agent IDs, never filesystem paths.
pub(super) async fn workspace(
    state_dir: &std::path::Path,
    key: &str,
) -> Result<std::path::PathBuf> {
    let valid = key.split_once('-').is_some_and(|(conversation, agent)| {
        [conversation, agent].into_iter().all(|value| {
            !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_digit())
                && value.parse::<u64>().is_ok_and(|id| id > 0)
        })
    });
    ensure!(key.len() <= 64 && valid, "invalid managed workspace key");
    let base = tokio::fs::canonicalize(state_dir).await?;
    let mut path = base.clone();
    for segment in ["workspaces", "conversations", key] {
        path.push(segment);
        match tokio::fs::create_dir(&path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = tokio::fs::symlink_metadata(&path).await?;
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "managed workspace is not a plain directory"
        );
        path = tokio::fs::canonicalize(&path).await?;
        ensure!(
            path.starts_with(&base),
            "managed workspace escaped Runner state"
        );
    }
    Ok(path)
}

/// Runtimes whose writes can be confined to the working directory without a
/// person approving each step (see `Request::write_workdir`).
pub(crate) fn confines_writes(runtime: Runtime) -> bool {
    matches!(runtime, Runtime::Codex | Runtime::Claude)
}

fn validate(request: &Request) -> Result<()> {
    if request.write_workdir {
        ensure!(
            confines_writes(request.runtime),
            "{:?} cannot confine its writes to the working directory",
            request.runtime
        );
        ensure!(
            request.permission == Permission::ReadOnly,
            "a working-directory write turn is otherwise read-only"
        );
    }
    ensure!(
        !matches!(request.runtime, Runtime::Pi) || request.permission == Permission::ReadOnly,
        "Pi currently supports read-only conversations only"
    );
    if let Some(effort) = &request.effort {
        ensure!(
            ferry_protocol::agent::valid_effort(request.runtime, effort),
            "invalid reasoning effort"
        );
    }
    if let Some(provider) = &request.provider {
        provider::validate(request.runtime, provider)?;
    }
    ensure!(
        std::path::Path::new(&request.cwd).is_absolute(),
        "Agent workdir must be absolute"
    );
    ensure!(
        !request.prompt.trim().is_empty()
            && allows(
                request
                    .resource_policy
                    .as_ref()
                    .and_then(|p| p.agent_prompt_bytes),
                request.prompt.len()
            ),
        "invalid Agent prompt"
    );
    for value in [&request.model, &request.native_session_id]
        .into_iter()
        .flatten()
    {
        validate_native_argument(value)?;
    }
    Ok(())
}

pub(crate) fn validate_native_argument(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 256
            && !value.starts_with('-')
            && !value.chars().any(char::is_control),
        "invalid native model or session id"
    );
    Ok(())
}

/// Claude's `--tools` and `--allowedTools` values for a request. `Task` (named
/// `Agent` in newer CLIs, which still accept `Task`) lets Claude run its own
/// subagents inside the turn, under the same tool and directory limits.
fn claude_tools(request: &Request) -> (&'static str, &'static str) {
    const PLATFORM: &str =
        "mcp__ferry__ferry_discover,mcp__ferry__ferry_request,mcp__ferry__ferry_ask_user";
    if request.write_workdir {
        return if request.platform_tools {
            (
                "Read,Glob,Grep,Edit,Write,Task,mcp__ferry__ferry_discover,mcp__ferry__ferry_request,mcp__ferry__ferry_ask_user",
                "Read(./**),Edit(./**),Write(./**),Task,mcp__ferry__ferry_discover,mcp__ferry__ferry_request,mcp__ferry__ferry_ask_user",
            )
        } else {
            (
                "Read,Glob,Grep,Edit,Write,Task",
                "Read(./**),Edit(./**),Write(./**),Task",
            )
        };
    }
    let tools = if request.permission == Permission::ReadOnly && !request.platform_tools {
        ""
    } else if request.permission == Permission::ReadOnly {
        PLATFORM
    } else {
        "Read,Glob,Grep,Edit,Write,Bash,Task,mcp__ferry__ferry_discover,mcp__ferry__ferry_request,mcp__ferry__ferry_ask_user"
    };
    (tools, if request.platform_tools { PLATFORM } else { "" })
}

#[cfg(test)]
fn command(request: &Request) -> Command {
    command_with(
        request,
        &provision::Environment {
            executable: probe::executable(request.runtime),
            home: None,
        },
    )
}

fn command_with(request: &Request, environment: &provision::Environment) -> Command {
    let executable = &environment.executable;
    let mut command = match request.runtime {
        Runtime::Codex => {
            let mut c = native_command(
                executable
                    .as_deref()
                    .unwrap_or(std::path::Path::new("codex")),
            );
            c.arg("app-server");
            c
        }
        Runtime::Claude => {
            let mut c = native_command(
                executable
                    .as_deref()
                    .unwrap_or(std::path::Path::new("claude")),
            );
            c.args([
                "--print",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--permission-prompt-tool",
                "stdio",
                "--permission-mode",
            ]);
            c.arg(if request.permission == Permission::ReadOnly {
                "dontAsk"
            } else {
                "default"
            });
            // Claude tool filtering is not an OS sandbox. Read-only disables all
            // tools; on-request has no pre-approved tools or session-wide grant.
            // A working-directory write turn may read, search, edit and create
            // files only under the working directory (Read rules cover Glob/Grep); there is no Bash,
            // so nothing can write elsewhere, and anything else is refused
            // without asking (dontAsk).
            let (tools, allowed) = claude_tools(request);
            let tools = if request.native_questions && request.permission == Permission::OnRequest {
                std::borrow::Cow::Owned(format!("{tools},AskUserQuestion"))
            } else {
                std::borrow::Cow::Borrowed(tools)
            };
            c.args(["--tools", tools.as_ref(), "--allowedTools", allowed]);
            if let Some(model) = &request.model {
                c.arg("--model").arg(model);
            }
            if let Some(effort) = &request.effort {
                c.arg("--effort").arg(effort);
            }
            if let Some(id) = &request.native_session_id {
                c.arg("--resume").arg(id);
            }
            c
        }
        runtime if protocol::is_acp(runtime) => {
            let mut c = native_command(
                executable
                    .as_deref()
                    .unwrap_or(std::path::Path::new(probe::binary(runtime))),
            );
            c.args(acp_args(runtime));
            if runtime == Runtime::Opencode {
                // Highest-precedence config: never inherit native auto-approval.
                c.env(
                    "OPENCODE_CONFIG_CONTENT",
                    r#"{"permission":{"edit":"ask","bash":"ask","webfetch":"ask"}}"#,
                );
            }
            c
        }
        Runtime::Pi => {
            let mut c = native_command(
                executable
                    .as_deref()
                    .unwrap_or(std::path::Path::new(probe::binary(request.runtime))),
            );
            // Pi's MCP integrations are extensions; disabling extensions also disables them.
            c.args([
                "--mode",
                "rpc",
                "--no-tools",
                "--no-extensions",
                "--no-skills",
                "--no-prompt-templates",
            ]);
            if let Some(model) = &request.model {
                c.arg("--model").arg(model);
            }
            if let Some(id) = &request.native_session_id {
                c.arg("--session").arg(id);
            }
            c
        }
        _ => unreachable!("every runtime has a protocol"),
    };
    environment.apply(&mut command);
    // After env_clear: the model's zone, else this host's setting.
    crate::timezone::apply(&mut command, request.timezone.as_deref());
    command
}

/// A JavaScript entry launched through node.exe: a .js/.mjs/.cjs file, or an
/// extensionless npm bin with a node shebang (Grok Build, CodeBuddy).
pub(super) fn node_script(program: &std::path::Path) -> bool {
    match program.extension().and_then(|ext| ext.to_str()) {
        Some("js" | "mjs" | "cjs") => true,
        Some(_) => false,
        None => {
            cfg!(windows)
                && std::fs::File::open(program)
                    .and_then(|mut file| {
                        let mut head = [0u8; 19];
                        std::io::Read::read_exact(&mut file, &mut head)?;
                        Ok(&head == b"#!/usr/bin/env node")
                    })
                    .unwrap_or(false)
        }
    }
}

/// Arguments that start each CLI's Agent Client Protocol server on stdio.
fn acp_args(runtime: Runtime) -> &'static [&'static str] {
    match runtime {
        Runtime::Gemini => &["--experimental-acp"],
        Runtime::Qwen | Runtime::Copilot | Runtime::Codebuddy => &["--acp"],
        // Never --always-approve: approvals go through ACP permission requests.
        Runtime::Grok => &["agent", "--no-leader", "stdio"],
        _ => &["acp"],
    }
}

fn native_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let program = std::path::Path::new(program.as_ref());
    let mut command = if node_script(program) {
        let node = paths::search()
            .iter()
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(if cfg!(windows) { "node.exe" } else { "node" }))
            .find(|path| path.is_file())
            .unwrap_or_else(|| program.with_extension("requires-node-exe"));
        let mut command = Command::new(node);
        command.arg(native_path(program));
        command
    } else {
        Command::new(program)
    };
    // Keep native user login/config discovery, exclude the platform service's
    // enrollment tokens, database credentials and arbitrary inherited secrets.
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        if matches!(
            key.to_string_lossy().to_ascii_uppercase().as_str(),
            "HOME"
                | "USERPROFILE"
                | "APPDATA"
                | "LOCALAPPDATA"
                | "SYSTEMROOT"
                | "WINDIR"
                | "TEMP"
                | "TMP"
                | "LANG"
                | "LC_ALL"
                | "PATHEXT"
                | "DSH_HOME"
        ) {
            command.env(key, value);
        }
    }
    // The full search path, so a CLI found outside the service PATH (Homebrew,
    // nvm, npm-global…) also finds the `node` it runs on.
    command.env("PATH", paths::child_path());
    // Python scripts an Agent runs print UTF-8, not the console code page:
    // on a Chinese Windows host GBK cannot encode emoji or many characters.
    command
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

/// Node/npm's path utilities do not consistently handle Windows verbatim paths.
/// Keep canonical paths for binding checks; normalize only subprocess inputs.
pub(crate) fn native_path(path: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Some(value) = path.to_str() {
        if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}").into();
        }
        if let Some(disk) = value.strip_prefix(r"\\?\") {
            return disk.into();
        }
    }
    path.to_owned()
}

// Uses DSH's public permission service, rather than editing its persisted logs.
// No imported packages, credentials, or platform business logic are embedded.
const DSH_PERMISSIONS: &str = r#"
export const name = 'runtime-permissions';
export const inject = ['agents', 'permissionPresets'];
export function apply(ctx) {
  const enforce = ({agent}) => {
    ctx.permissionPresets.set(agent.session, 'read-only');
    process.stdout.write(JSON.stringify({jsonrpc:'2.0',method:'agent_runtime/permissions',
      params:{sessionId:agent.session.id,preset:'read-only'}}) + '\n');
  };
  ctx.on('agent/created', enforce);
  for (const agent of ctx.agents.list()) enforce({agent});
  ctx.on('session/event', (session, event) => {
    if (event.type === 'turn/end') {
      process.stdout.write(JSON.stringify({jsonrpc:'2.0',method:'agent_runtime/turn_end',
        params:{sessionId:session.id,reason:event.data.reason.kind}}) + '\n');
    }
  });
}
"#;

#[cfg(test)]
async fn run(
    request: Request,
    events: mpsc::Sender<Event>,
    inputs: mpsc::Receiver<Input>,
    cancel: watch::Receiver<bool>,
) -> Result<Outcome> {
    let state = tempfile::tempdir()?;
    run_managed(state.path(), request, events, inputs, cancel).await
}

pub(super) async fn run_managed(
    state_dir: &std::path::Path,
    request: Request,
    events: mpsc::Sender<Event>,
    inputs: mpsc::Receiver<Input>,
    cancel: watch::Receiver<bool>,
) -> Result<Outcome> {
    validate(&request)?;
    let policy = request.resource_policy.clone().unwrap_or_default();
    let turn = worktree::Turn::reserve(state_dir, &request)?;
    let environment = provision::configured(
        state_dir,
        request.runtime,
        &request.cwd,
        false,
        request.binding.as_ref(),
        &policy,
        turn.as_ref().map(worktree::Turn::agent),
    )
    .await?;
    // A kernel lock stays held until native process cleanup completes. Canonical
    // paths also exclude symlink/drive aliases and separate Runner processes.
    let directory = tokio::fs::canonicalize(&request.cwd).await?;
    let _lock = match &turn {
        Some(turn) => turn.lock(&environment)?,
        None => directory_lock(&directory)?,
    };
    if let Some(binding) = &request.binding {
        let inspected = probe::probe_with(request.runtime, &request.cwd, &environment).await?;
        if turn.is_some() {
            ensure!(inspected.authentication == "logged_in", "login_required");
        }
        ensure!(
            inspected.canonical_directory.as_deref() == Some(&binding.canonical_directory)
                && inspected.execution_user == binding.execution_user
                && inspected.execution_identity == binding.execution_identity
                && inspected.executable.as_deref() == Some(&binding.executable),
            "Agent execution identity changed; create a new conversation"
        );
    }
    let mut environment = environment;
    let mut request = request;
    let mut launch = provider::Launch::default();
    if let Some(provider) = request.provider.clone() {
        // A custom upstream never reads or writes the user's own CLI configuration.
        let home = match environment.home.clone() {
            Some(home) => home,
            None => {
                provision::private_home(
                    state_dir,
                    &std::path::Path::new("agent-provider-homes").join(&provider.key),
                )
                .await?
            }
        };
        launch =
            provider::prepare(&home, request.runtime, &provider, request.model.as_deref()).await?;
        request
            .live_output_secrets
            .0
            .append(&mut launch.output_secrets);
        environment.home = Some(home);
        request.model = launch.model.take();
    }
    let mut command = command_with(&request, &environment);
    if request.runtime == Runtime::Claude {
        let own_login = request.provider.is_none();
        let options = probe::claude_options(&environment, own_login).await;
        ensure!(
            request.effort.is_none() || options.effort,
            "this Claude Code version has no reasoning effort option"
        );
        apply_claude_options(&mut command, options, own_login, &policy);
    }
    command.args(&launch.args);
    for (key, value) in &launch.env {
        command.env(key, value);
    }
    #[cfg(unix)]
    let mut command = command;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let descriptor = _lock.0.as_raw_fd();
        // Let the native process retain the lock if its Runner is killed.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(descriptor, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    run_bound_command(request, command, events, inputs, cancel, turn.as_ref()).await
}

fn apply_claude_options(
    command: &mut Command,
    options: probe::ClaudeOptions,
    own_login: bool,
    policy: &ResourcePolicy,
) {
    // Capped turns retain the whole-frame output counted by older peers.
    if options.partial_messages && policy.agent_turn_output_bytes.is_none() {
        command.arg("--include-partial-messages");
    }
    // A custom upstream may not accept the summary request.
    if own_login && options.thinking_display {
        command.args(["--thinking-display", "summarized"]);
    }
}

#[derive(Debug)]
pub(crate) struct DirectoryLock(std::fs::File);

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly inherit this file before CLOEXEC closes
        // it. Unlock explicitly so its duplicate cannot extend the execution.
        let _ = self.0.unlock();
    }
}

fn directory_lock(directory: &std::path::Path) -> Result<DirectoryLock> {
    let directory = std::fs::canonicalize(directory)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".agent-execution.lock"))?;
    file.try_lock()
        .context("another Agent is using this directory")?;
    Ok(DirectoryLock(file))
}

async fn write(stdin: &mut tokio::process::ChildStdin, value: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    stdin
        .write_all(&bytes)
        .await
        .context("native runtime input closed")
}

// read_until is cancellation safe only if its buffer survives select! retries.
// Explicit platform limits cap allocation; absent limits preserve the full native line.
async fn read(
    reader: &mut (impl AsyncBufRead + Unpin),
    buffer: &mut Vec<u8>,
    limit: Option<u64>,
) -> Result<Option<Value>> {
    let remaining = byte_limit(limit)
        .saturating_add(1)
        .saturating_sub(buffer.len());
    let size = reader
        .take(remaining as u64)
        .read_until(b'\n', buffer)
        .await?;
    ensure!(
        allows(limit, buffer.len()),
        "native event exceeds size limit"
    );
    if size == 0 {
        ensure!(buffer.is_empty(), "truncated native event");
        return Ok(None);
    }
    ensure!(buffer.last() == Some(&b'\n'), "unterminated native event");
    let value = serde_json::from_slice(buffer).context("invalid native JSON event")?;
    Ok(Some(value))
}

const ENDED: &str = "native runtime ended without a completion event";
const STDERR_TAIL: usize = 16 * 1024;
/// Generous: a cold start on a busy host, with start hooks of the user's own,
/// can take most of a minute. Only a CLI that hangs should reach it.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 15 } else { 120 });
const STARTUP_RETRY_PAUSE: Duration = Duration::from_millis(200);

/// The runtime's last message, to explain an exit that never completed.
struct Trace {
    last: String,
    at: std::time::Instant,
}

/// A cause category read from the runtime's stderr. Only the category leaves
/// this host: the text itself can hold paths and credentials.
fn stderr_cause(tail: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(tail).to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["out of memory", "memory allocation", "oom"]) {
        Some("out of memory")
    } else if has(&["panicked", "stack overflow", "fatal runtime error"]) {
        Some("runtime crashed")
    } else if has(&["401", "unauthorized", "invalid api key", "authentication"]) {
        Some("authentication rejected")
    } else if has(&["429", "rate limit", "quota"]) {
        Some("rate limited")
    } else if has(&[
        "stream disconnected",
        "connection reset",
        "timed out",
        "error sending request",
    ]) {
        Some("network interrupted")
    } else {
        None
    }
}

/// "ended without a completion event" plus what can be said safely: the exit
/// code, the last message seen and how long before the exit, and a cause.
fn explain_ended(status: std::process::ExitStatus, trace: &Trace, tail: &[u8]) -> anyhow::Error {
    let code = match status.code() {
        Some(code) if code < 0 || code > 255 => format!("{code:#x}", code = code as u32),
        Some(code) => code.to_string(),
        None => "signal".into(),
    };
    let cause = stderr_cause(tail)
        .map(|cause| format!("; {cause}"))
        .unwrap_or_default();
    anyhow::anyhow!(
        "{ENDED} (exit {code}; last {} {}s earlier{cause})",
        if trace.last.is_empty() {
            "nothing"
        } else {
            &trace.last
        },
        trace.at.elapsed().as_secs()
    )
}

async fn drive(
    driver: &mut protocol::Protocol,
    trace: &mut Trace,
    stdin: &mut tokio::process::ChildStdin,
    stdout: tokio::process::ChildStdout,
    events: &mpsc::Sender<Event>,
    mut inputs: mpsc::Receiver<Input>,
    bridge: Option<&platform::Bridge>,
    policy: &ResourcePolicy,
    turn: Option<&worktree::Turn>,
) -> Result<Outcome> {
    let initial = driver.initial();
    write(stdin, initial.clone()).await?;
    let mut startup_request = Some(initial);
    let mut handshake_wait = Some(HANDSHAKE_TIMEOUT);
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let mut total = 0usize;
    loop {
        let waiting_since = tokio::time::Instant::now();
        let background_deadline = driver.claude_background_deadline;
        let output_deadline = driver.live_output.deadline();
        let step = tokio::select! {
            _ = async { tokio::time::sleep_until(output_deadline.unwrap()).await }, if output_deadline.is_some() => {
                let mut step = protocol::Step::default();
                step.events.extend(driver.live_output.flush());
                step
            }
            _=tokio::time::sleep(handshake_wait.unwrap_or_default()), if handshake_wait.is_some()=>{
                driver.cause = Some(FailureCause::HandshakeTimeout);
                return Ok(Outcome::Failed);
            }
            _=async {
                if let Some(deadline) = background_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if background_deadline.is_some()=>{
                return Ok(Outcome::Completed);
            }
            value=read(&mut reader,&mut buffer,policy.agent_native_line_bytes)=>{
                let Some(value) = value? else {
                    if let Some(outcome) = driver.claude_eof() {
                        return Ok(outcome);
                    }
                    if driver.codex_prompt_pending() {
                        driver.cause = Some(FailureCause::PromptUnconfirmed);
                        return Ok(Outcome::Failed);
                    }
                    if driver.cause == Some(FailureCause::CliBusy) {
                        return Ok(Outcome::Failed);
                    }
                    bail!(ENDED);
                };
                if driver.answers_handshake(&value) {
                    handshake_wait = None;
                }
                trace.last = driver.trace_kind(&value);
                trace.at = std::time::Instant::now();
                total = total.saturating_add(buffer.len());buffer.clear();
                ensure!(allows(policy.agent_turn_output_bytes,total),"native output exceeds size limit");
                driver.receive(value)?
            }
            input=inputs.recv()=>match input {
                Some(Input::PlatformResult{request_id,result})=>{
                    if let Some(bridge)=bridge { bridge.resolve(&request_id,result); }
                    protocol::Step::default()
                },
                Some(Input::Cancel)|None=>return Ok(Outcome::Cancelled),
                // A steer the CLI cannot take must not end the turn it was meant for.
                Some(Input::Steer{text})=>match driver.input(Input::Steer{text}) {
                    Ok(step)=>step,
                    Err(error)=>{ tracing::warn!(%error, "插话未送达"); protocol::Step::default() }
                },
                // Native resolution can race a decision already in transit.
                Some(Input::Decision { ref request_id, .. }) if driver.stale_codex_decision(request_id) => {
                    tracing::warn!("Codex approval no longer pending");
                    protocol::Step::default()
                },
                Some(input)=>driver.input(input)?,
            },
        };
        if let Some(wait) = &mut handshake_wait {
            *wait = wait.saturating_sub(waiting_since.elapsed());
        }
        if step.retry_startup {
            let request = startup_request
                .as_ref()
                .context("missing Codex startup request")?;
            tokio::time::sleep(STARTUP_RETRY_PAUSE).await;
            if write(stdin, request.clone()).await.is_err() {
                driver.cause = Some(FailureCause::CliBusy);
                return Ok(Outcome::Failed);
            }
            if request["method"] == "initialize" {
                handshake_wait = Some(HANDSHAKE_TIMEOUT);
            }
        }
        let mut outcome = step.done;
        for value in step.writes {
            match value["method"].as_str() {
                Some("thread/start" | "thread/resume") => startup_request = Some(value.clone()),
                Some("turn/start") => {
                    startup_request = None;
                    if write(stdin, value).await.is_err() {
                        driver.cause = Some(FailureCause::PromptUnconfirmed);
                        outcome = Some(Outcome::Failed);
                        break;
                    }
                    continue;
                }
                Some("thread/goal/get") => {
                    let _ = write(stdin, value).await;
                    continue;
                }
                _ => {}
            }
            write(stdin, value).await?;
        }
        for event in step.events {
            if let (
                Some(turn),
                Event::Session {
                    native_session_id, ..
                },
            ) = (turn, &event)
            {
                turn.native(native_session_id)?;
            }
            if policy.agent_event_bytes.is_some()
                && !allows(policy.agent_event_bytes, serde_json::to_vec(&event)?.len())
            {
                if matches!(event, Event::ToolOutputs { .. } | Event::NativeGoal { .. }) {
                    continue;
                }
                bail!("Agent event exceeds size limit");
            }
            events
                .send(event)
                .await
                .context("Agent event receiver closed")?;
        }
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
    }
}

#[cfg(test)]
async fn run_command(
    request: Request,
    command: Command,
    events: mpsc::Sender<Event>,
    inputs: mpsc::Receiver<Input>,
    cancel: watch::Receiver<bool>,
) -> Result<Outcome> {
    run_bound_command(request, command, events, inputs, cancel, None).await
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static PIPE_FAILURE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
    static FAILED_PIPE_PID:std::cell::Cell<u32>=const{std::cell::Cell::new(0)};
}

#[cfg(target_os = "linux")]
enum RuntimeChild {
    Ordinary(tokio::process::Child),
    Managed(tokio::task::JoinHandle<std::io::Result<std::process::ExitStatus>>),
    Reaped(std::process::ExitStatus),
    WaitFailed,
}
#[cfg(target_os = "linux")]
impl RuntimeChild {
    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match self {
            Self::Ordinary(child) => child.wait().await,
            Self::Reaped(status) => Ok(*status),
            Self::WaitFailed => Err(std::io::Error::other("native runtime wait failed")),
            Self::Managed(task) => {
                let result = task.await;
                *self = Self::WaitFailed;
                let status = result.map_err(std::io::Error::other)??;
                *self = Self::Reaped(status);
                Ok(status)
            }
        }
    }
}
async fn run_bound_command(
    mut request: Request,
    mut command: Command,
    events: mpsc::Sender<Event>,
    inputs: mpsc::Receiver<Input>,
    mut cancel: watch::Receiver<bool>,
    turn: Option<&worktree::Turn>,
) -> Result<Outcome> {
    validate(&request)?;
    ensure!(
        tokio::fs::metadata(&request.cwd).await?.is_dir(),
        "Agent workdir must be a directory"
    );
    if *cancel.borrow() || events.is_closed() {
        if let Some(t) = turn {
            t.not_spawned()?;
        }
        return Ok(Outcome::Cancelled);
    }
    let policy = request.resource_policy.clone().unwrap_or_default();
    let bridge = if request.platform_tools {
        Some(platform::Bridge::start_with_policy(events.clone(), policy.clone()).await?)
    } else {
        None
    };
    let codex_clock_offset = (request.runtime == Runtime::Codex)
        .then(|| {
            let tz = command.as_std().get_envs().find(|(key, _)| *key == "TZ");
            let host = || protocol::fixed_offset(&crate::timezone::detected());
            match tz {
                Some((_, Some(zone))) => {
                    let offset = protocol::fixed_offset(zone.to_str()?)?;
                    (!cfg!(windows) || host() == Some(offset)).then_some(offset)
                }
                Some((_, None)) | None => host(),
            }
        })
        .flatten();
    let mut mcp = None;
    let mut _extension = None;
    let mut _runtime_policy = None;
    if request.runtime == Runtime::Dsh {
        // ACP has no mode setter. Apply the official permission service to every
        // new or restored Agent before admitting a prompt, including descendants.
        // A read-only sandbox can escalate only through our per-call approval path.
        let plugin = tempfile::Builder::new()
            .prefix("runtime-permissions-")
            .suffix(".mjs")
            .tempfile()?;
        tokio::fs::write(plugin.path(), DSH_PERMISSIONS).await?;
        let url = reqwest::Url::from_file_path(native_path(plugin.path()))
            .map_err(|_| anyhow::anyhow!("invalid runtime policy path"))?;
        let patch = tempfile::Builder::new()
            .prefix("runtime-permissions-")
            .suffix(".yml")
            .tempfile()?;
        let body = serde_json::json!([{"insert":[{"id":"runtime-permissions","name":url.as_str(),
            "inject":["agents","permissionPresets"]}]}]);
        tokio::fs::write(patch.path(), serde_json::to_vec(&body)?).await?;
        command.arg("--patch").arg(native_path(patch.path()));
        command.env("DSH_PERMISSION_MODE", "read-only");
        _runtime_policy = Some((plugin, patch));
    }
    if let Some(bridge) = &bridge {
        request.live_output_secrets.0.push(bridge.token.clone());
        command
            .env("FERRY_PLATFORM_BRIDGE_URL", &bridge.url)
            .env("FERRY_PLATFORM_BRIDGE_TOKEN", &bridge.token)
            .env("FERRY_RESOURCE_POLICY", serde_json::to_string(&policy)?);
        let executable = std::env::current_exe()?
            .to_string_lossy()
            .replace('\\', "/");
        mcp = Some(
            serde_json::json!({"name":"ferry","command":executable,"args":["ferry-mcp"],"env":[
            {"name":"FERRY_PLATFORM_BRIDGE_URL","value":bridge.url}, {"name":"FERRY_PLATFORM_BRIDGE_TOKEN","value":bridge.token}]}),
        );
        match request.runtime {
            Runtime::Codex => {
                for (key, value) in [
                    ("command", serde_json::json!(executable)),
                    ("args", serde_json::json!(["ferry-mcp"])),
                    (
                        "env_vars",
                        serde_json::json!([
                            "FERRY_PLATFORM_BRIDGE_URL",
                            "FERRY_PLATFORM_BRIDGE_TOKEN",
                            "FERRY_RESOURCE_POLICY"
                        ]),
                    ),
                    ("required", serde_json::json!(true)),
                    // Only the Ferry transport is pre-approved. The server performs
                    // live RBAC and the human-configured approval policy for writes.
                    (
                        "tools.ferry_discover.approval_mode",
                        serde_json::json!("approve"),
                    ),
                    (
                        "tools.ferry_request.approval_mode",
                        serde_json::json!("approve"),
                    ),
                    (
                        "tools.ferry_ask_user.approval_mode",
                        serde_json::json!("approve"),
                    ),
                ] {
                    command
                        .arg("-c")
                        .arg(format!("mcp_servers.ferry.{key}={value}"));
                }
            }
            Runtime::Claude => {
                command.arg("--mcp-config").arg(serde_json::json!({"mcpServers":{"ferry":{"command":executable,"args":["ferry-mcp"]}}}).to_string());
            }
            Runtime::Pi => {
                let file = tempfile::Builder::new()
                    .prefix("platform-tools-")
                    .suffix(".mjs")
                    .tempfile()?;
                tokio::fs::write(file.path(), platform::PI_EXTENSION).await?;
                command.arg("--extension").arg(file.path());
                _extension = Some(file);
            }
            _ => {}
        }
    }
    command
        .current_dir(native_path(std::path::Path::new(&request.cwd)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(unix)]
    command.process_group(0);
    if let Some(t) = turn
        && let Err(error) = t.start()
    {
        // A shared receipt may already be durable, but spawn has not run.
        t.not_spawned()?;
        return Err(error);
    }
    if request.runtime == Runtime::Claude
        && let Some(id) = request.native_session_id.as_deref()
    {
        let claim = crate::session::terminal::check_native_id(id).await;
        if claim.is_err() || *cancel.borrow() || events.is_closed() {
            if let Some(t) = turn {
                t.not_spawned()?;
            }
            claim?;
            return Ok(Outcome::Cancelled);
        }
    }
    #[cfg(target_os = "linux")]
    let (mut child, group, mut stdin, stdout, mut stderr) = if let Some(t) = turn {
        // Keep the process handle through every fallible post-exec step.
        let mut process = match command.as_std_mut().spawn() {
            Ok(child) => child,
            Err(error) => {
                t.not_spawned()?;
                return Err(error).context("cannot start native Agent runtime");
            }
        };
        let group = crate::exec_stream::ProcessGroup(process.id());
        let pipes = (|| -> Result<_> {
            let stdin =
                tokio::process::ChildStdin::from_std(process.stdin.take().context("stdin")?)?;
            #[cfg(test)]
            if PIPE_FAILURE.replace(false) {
                FAILED_PIPE_PID.set(process.id());
                anyhow::bail!("pipe registration failed");
            }
            let stdout =
                tokio::process::ChildStdout::from_std(process.stdout.take().context("stdout")?)?;
            let stderr =
                tokio::process::ChildStderr::from_std(process.stderr.take().context("stderr")?)?;
            Ok((stdin, stdout, stderr))
        })();
        let mut child = RuntimeChild::Managed(tokio::task::spawn_blocking(move || process.wait()));
        match pipes {
            Ok((stdin, stdout, stderr)) => (child, group, stdin, stdout, stderr),
            Err(error) => {
                group.signal(true);
                tokio::time::timeout(Duration::from_secs(5), child.wait())
                    .await
                    .context("native runtime did not stop")??;
                t.finish()?;
                return Err(error).context("cannot start native Agent runtime");
            }
        }
    } else {
        let mut child = command
            .spawn()
            .context("cannot start native Agent runtime")?;
        let group =
            crate::exec_stream::ProcessGroup(child.id().context("missing native process id")?);
        let pipes = (
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            child.stderr.take().unwrap(),
        );
        (
            RuntimeChild::Ordinary(child),
            group,
            pipes.0,
            pipes.1,
            pipes.2,
        )
    };
    #[cfg(not(target_os = "linux"))]
    let mut child = command
        .spawn()
        .context("cannot start native Agent runtime")?;
    #[cfg(windows)]
    let job = crate::process_job::ProcessJob::attach(&child)?;
    #[cfg(all(unix, not(target_os = "linux")))]
    let group = crate::exec_stream::ProcessGroup(child.id().context("missing native process id")?);
    #[cfg(not(target_os = "linux"))]
    let (mut stdin, stdout, mut stderr) = (
        child.stdin.take().unwrap(),
        child.stdout.take().unwrap(),
        child.stderr.take().unwrap(),
    );
    // Drain diagnostics, but never publish inherited-runtime diagnostics as chat
    // messages or logs: they can contain local paths and authentication material.
    // Keep only a bounded tail in memory, read for a cause category.
    let tail = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let diagnostics = {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(read) = stderr.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                let mut tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                tail.extend_from_slice(&chunk[..read]);
                let excess = tail.len().saturating_sub(STDERR_TAIL);
                tail.drain(..excess);
            }
        })
    };
    let mut trace = Trace {
        last: String::new(),
        at: std::time::Instant::now(),
    };
    let scope = uuid::Uuid::new_v4().to_string();
    let mut driver = protocol::Protocol::new(request.clone(), scope);
    driver.mcp_server = mcp;
    driver.codex_clock_offset = codex_clock_offset;
    let result = {
        let execution = drive(
            &mut driver,
            &mut trace,
            &mut stdin,
            stdout,
            &events,
            inputs,
            bridge.as_ref(),
            &policy,
            turn,
        );
        tokio::pin!(execution);
        tokio::select! {
            result=&mut execution=>result,
            _=cancel.changed()=>Ok(Outcome::Cancelled),
            _=events.closed()=>Ok(Outcome::Cancelled),
            _=crate::transport::deadline(policy.task_timeout_seconds)=>Ok(Outcome::TimedOut),
        }
    };
    // Give a completed CLI a short EOF shutdown window to persist its history.
    // All exits, including parse errors and consumer disconnects, reclaim children.
    drop(stdin);
    let mut outcome = result.as_ref().copied().unwrap_or(Outcome::Failed);
    let stopped_after_answer = outcome == Outcome::Cancelled && driver.answered_and_waiting();
    let background_deadline_elapsed = driver
        .claude_background_deadline
        .is_some_and(|deadline| deadline <= tokio::time::Instant::now());
    if stopped_after_answer {
        outcome = Outcome::Completed;
    }
    let graceful =
        if outcome == Outcome::Completed && !stopped_after_answer && !background_deadline_elapsed {
            tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .ok()
        } else {
            None
        };
    if let Some(Ok(status)) = graceful {
        if !status.success() {
            outcome = Outcome::Failed;
        }
    }
    #[cfg(windows)]
    let cleanup = job.terminate();
    #[cfg(unix)]
    let cleanup: Result<()> = {
        group.signal(true);
        Ok(())
    };
    let reaped = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    diagnostics.abort();
    cleanup?;
    let status = reaped.context("native runtime did not stop")??;
    // Process-tree cleanup has completed. These updates precede the terminal frame.
    for event in driver.stop_background() {
        if tokio::time::timeout(Duration::from_secs(2), events.send(event))
            .await
            .ok()
            .is_none_or(|sent| sent.is_err())
        {
            break;
        }
    }
    if let Some(t) = turn {
        t.finish()?;
    }
    let result = result.map_err(|error| {
        if error.to_string() == ENDED {
            let tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let explained = explain_ended(status, &trace, &tail);
            tracing::warn!(error = %explained, "native runtime exited mid-turn");
            explained
        } else {
            error
        }
    });
    // A Finished event terminates the server's reader. On an execution error,
    // let Session::Failed carry the cause instead of hiding it behind Failed.
    if result.is_ok() {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            events.send(Event::Finished {
                outcome,
                usage: driver.usage(),
                cause: (outcome == Outcome::Failed)
                    .then(|| driver.cause.unwrap_or(FailureCause::Unknown)),
                resets_at: (outcome == Outcome::Failed)
                    .then(|| driver.usage_reset())
                    .flatten(),
            }),
        )
        .await;
    }
    result.map(|_| outcome)
}
