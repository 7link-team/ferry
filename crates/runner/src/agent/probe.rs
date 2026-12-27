//! Non-model CLI inspection; raw login output is never returned or logged.
use super::*;
use ferry_protocol::agent::{ModelEfforts, Probe, valid_effort};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};
use tokio::sync::Mutex as AsyncMutex;

/// The executable name each CLI installs on PATH.
pub(super) fn binary(runtime: Runtime) -> &'static str {
    match runtime {
        Runtime::Codex => "codex",
        Runtime::Claude => "claude",
        Runtime::Gemini => "gemini",
        Runtime::Qwen => "qwen",
        Runtime::Opencode => "opencode",
        Runtime::Pi => "pi",
        Runtime::Dsh => "dsh",
        Runtime::Kimi => "kimi",
        Runtime::Grok => "grok",
        Runtime::Copilot => "copilot",
        Runtime::Codebuddy => "codebuddy",
    }
}

/// The CLI on the Runner's search path (service PATH, the user's login-shell
/// PATH, then common install locations); see `paths`.
pub(super) fn executable(runtime: Runtime) -> Option<std::path::PathBuf> {
    executable_in(runtime, super::paths::search())
}

pub(super) fn executable_in(
    runtime: Runtime,
    directories: &[std::path::PathBuf],
) -> Option<std::path::PathBuf> {
    let name = binary(runtime);
    for directory in directories {
        // An empty PATH entry would search the Agent's working directory.
        if !directory.is_absolute() {
            continue;
        }
        let path = directory.join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.into()
        });
        if path.is_file() {
            return Some(path);
        }
        #[cfg(windows)]
        {
            // npm's .cmd wrappers require a shell. Resolve only the named
            // package's declared JS entry and launch it through node.exe.
            let packages: &[&str] = match runtime {
                Runtime::Codex => &["@openai/codex"],
                Runtime::Claude => &["@anthropic-ai/claude-code"],
                Runtime::Gemini => &["@google/gemini-cli"],
                Runtime::Qwen => &["@qwen-code/qwen-code"],
                Runtime::Dsh => &["@deepseek-ai/dsh"],
                Runtime::Pi => &[
                    "@earendil-works/pi-coding-agent",
                    "@mariozechner/pi-coding-agent",
                ],
                Runtime::Kimi => &["@moonshot-ai/kimi-code"],
                Runtime::Grok => &["@xai-official/grok"],
                Runtime::Copilot => &["@github/copilot"],
                Runtime::Codebuddy => &["@tencent-ai/codebuddy-code"],
                _ => &[],
            };
            if runtime == Runtime::Opencode {
                let package = if cfg!(target_arch = "aarch64") {
                    "opencode-windows-arm64"
                } else {
                    "opencode-windows-x64-baseline"
                };
                let bundled = directory
                    .join("node_modules")
                    .join(package)
                    .join("bin/opencode.exe");
                if bundled.is_file() {
                    return Some(bundled);
                }
                let bundled = directory.join("node_modules/opencode-ai/bin/opencode.exe");
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
            for package in packages {
                let base = directory.join("node_modules").join(package);
                let metadata = base.join("package.json");
                if metadata.is_file() {
                    if let Ok(text) = std::fs::read_to_string(metadata) {
                        if let Ok(value) = serde_json::from_str::<Value>(&text) {
                            if let Some(bin) = value["bin"][name].as_str() {
                                let relative = std::path::Path::new(bin);
                                if !relative.is_absolute()
                                    && relative.components().all(|part| {
                                        matches!(
                                            part,
                                            std::path::Component::Normal(_)
                                                | std::path::Component::CurDir
                                        )
                                    })
                                {
                                    let entry = base.join(relative);
                                    if entry.is_file() && node_script(&entry) {
                                        return Some(entry);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// The first non-empty output line, without control characters, at most 200 bytes.
fn first_line(text: &str) -> String {
    let line: String = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let mut end = line.len().min(200);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].trim_end().to_owned()
}

#[cfg(test)]
#[tokio::test]
async fn p2_claude_help_is_cached_and_a_replaced_cli_is_reprobed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claude.mjs");
    let probe_log = dir.path().join("probes");
    let write = |help: &str, status: u8| {
        std::fs::write(
            &path,
            format!(
                "import {{ appendFileSync }} from 'node:fs';\n\
                 const log = new URL('./probes', import.meta.url);\n\
                 if (process.argv[2] === '--help') {{\n\
                   appendFileSync(log, 'x');\n\
                   console.log({});\n\
                   process.exitCode = {status};\n\
                 }} else if (process.argv.slice(2).join(' ') === '--print --thinking-display summarized') {{\n\
                   appendFileSync(log, 't');\n\
                   console.error('Missing prompt');\n\
                   process.exitCode = 1;\n\
                 }} else {{ process.exitCode = 2; }}\n",
                serde_json::to_string(help).unwrap()
            ),
        )
        .unwrap();
    };
    let environment = provision::Environment {
        executable: Some(path.clone()),
        home: None,
    };
    write(
        "  --include-partial-messages   Stream output\n  --thinking-display <mode>",
        0,
    );
    let (a, b) = tokio::join!(
        claude_options(&environment, true),
        claude_options(&environment, false)
    );
    assert!(a.partial_messages && a.thinking_display && b.partial_messages);
    assert_eq!(std::fs::read(&probe_log).unwrap(), b"x");

    write("  --include-partial-messages-extra", 0);
    assert!(!claude_options(&environment, false).await.partial_messages);
    assert!(claude_options(&environment, true).await.thinking_display);
    write("  --include-partial-messages   Unusable help", 1);
    assert!(!claude_options(&environment, false).await.partial_messages);
    assert!(!claude_options(&environment, false).await.partial_messages);
    assert_eq!(std::fs::read(&probe_log).unwrap(), b"xxtx");
}

#[derive(Clone, Copy, Default)]
pub(super) struct ClaudeOptions {
    pub partial_messages: bool,
    pub thinking_display: bool,
    pub effort: bool,
}

#[cfg(test)]
#[tokio::test]
async fn p2_claude_failed_probe_retries_after_a_minute_and_caches_an_answer() {
    let mut check = ClaudeCheck::<bool>::default();
    let before = Instant::now();
    assert_eq!(check.answer(async { None }).await, None);
    assert!(check.retry_at.unwrap().duration_since(before) >= Duration::from_secs(60));
    assert_eq!(
        check
            .answer(async { panic!("retry before cooldown") })
            .await,
        None
    );
    check.retry_at = Some(before);
    assert_eq!(check.answer(async { Some(false) }).await, Some(false));
    check.retry_at = Some(before);
    assert_eq!(
        check
            .answer(async { panic!("rechecked a definitive answer") })
            .await,
        Some(false)
    );
}

struct CachedClaudeOptions {
    size: u64,
    modified: SystemTime,
    options: Arc<ClaudeOptionChecks>,
}

#[derive(Default)]
struct ClaudeOptionChecks {
    help: AsyncMutex<ClaudeCheck<ClaudeOptions>>,
    thinking: AsyncMutex<ClaudeCheck<bool>>,
}

#[derive(Default)]
struct ClaudeCheck<T> {
    answer: Option<T>,
    retry_at: Option<Instant>,
}

impl<T: Copy> ClaudeCheck<T> {
    async fn answer(&mut self, check: impl std::future::Future<Output = Option<T>>) -> Option<T> {
        let now = Instant::now();
        if self.answer.is_none() && self.retry_at.is_none_or(|retry| now >= retry) {
            // Set this before waiting so a cancelled turn cannot cause an immediate retry.
            self.retry_at = Some(now + Duration::from_secs(60));
            self.answer = check.await;
        }
        self.answer
    }
}

pub(super) async fn claude_options(
    environment: &provision::Environment,
    own_login: bool,
) -> ClaudeOptions {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedClaudeOptions>>> = OnceLock::new();
    let Some(path) = &environment.executable else {
        return ClaudeOptions::default();
    };
    let Ok(metadata) = tokio::fs::metadata(path).await else {
        return ClaudeOptions::default();
    };
    let Ok(modified) = metadata.modified() else {
        return ClaudeOptions::default();
    };
    let options = {
        let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
        let entry = cache
            .entry(path.clone())
            .or_insert_with(|| CachedClaudeOptions {
                size: metadata.len(),
                modified,
                options: Arc::default(),
            });
        if entry.size != metadata.len() || entry.modified != modified {
            *entry = CachedClaudeOptions {
                size: metadata.len(),
                modified,
                options: Arc::default(),
            };
        }
        Arc::clone(&entry.options)
    };
    let mut found = options
        .help
        .lock()
        .await
        .answer(async {
            let (true, help) = capture_with(path, &["--help"], environment).await.ok()? else {
                return None;
            };
            if help.trim().is_empty() {
                return None;
            }
            let has = |option| {
                help.lines()
                    .any(|line| line.split_whitespace().next() == Some(option))
            };
            Some(ClaudeOptions {
                partial_messages: has("--include-partial-messages"),
                thinking_display: has("--thinking-display"),
                effort: has("--effort"),
            })
        })
        .await
        .unwrap_or_default();
    if own_login && !found.thinking_display {
        // Some versions accept the summary flag without listing it in help.
        // Keep the existing no-prompt check for those executables.
        found.thinking_display = options
            .thinking
            .lock()
            .await
            .answer(async {
                let (success, output) = capture_with(
                    path,
                    &["--print", "--thinking-display", "summarized"],
                    environment,
                )
                .await
                .ok()?;
                let output = output.to_ascii_lowercase();
                if output.contains("unknown option") {
                    Some(false)
                } else if success
                    || output.contains("missing prompt")
                    || output.contains("input must be provided either through stdin or as a prompt")
                {
                    Some(true)
                } else {
                    None
                }
            })
            .await
            .unwrap_or_default();
    }
    found
}

pub(super) async fn capture_with(
    executable: &std::path::Path,
    args: &[&str],
    environment: &provision::Environment,
) -> Result<(bool, String)> {
    let mut command = native_command(executable);
    environment.apply(&mut command);
    // Use the exact executable inspected above, not a current-directory shim.
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    #[cfg(windows)]
    let job = crate::process_job::ProcessJob::attach(&child)?;
    #[cfg(unix)]
    let group = crate::exec_stream::ProcessGroup(child.id().context("missing native process id")?);
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let read = |pipe: Box<dyn tokio::io::AsyncRead + Unpin + Send>| async move {
            let mut bytes = Vec::new();
            let mut pipe = pipe;
            pipe.read_to_end(&mut bytes).await?;
            Ok::<_, anyhow::Error>(bytes)
        };
        let (mut out, err) = tokio::try_join!(read(Box::new(stdout)), read(Box::new(stderr)))?;
        out.extend(err);
        let status = child.wait().await?;
        Ok::<_, anyhow::Error>((status.success(), String::from_utf8_lossy(&out).into_owned()))
    })
    .await;
    #[cfg(windows)]
    let cleanup = job.terminate();
    #[cfg(unix)]
    let cleanup: Result<()> = {
        group.signal(true);
        Ok(())
    };
    let reaped = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    cleanup?;
    reaped.context("CLI inspection did not stop")??;
    result.context("CLI inspection timed out")?
}

#[cfg(test)]
pub(crate) async fn probe(runtime: Runtime, cwd: &str) -> Result<Probe> {
    probe_with(
        runtime,
        cwd,
        &provision::Environment {
            executable: executable(runtime),
            home: None,
        },
    )
    .await
}

pub(crate) async fn probe_with(
    runtime: Runtime,
    cwd: &str,
    environment: &provision::Environment,
) -> Result<Probe> {
    use sha2::{Digest, Sha256};
    let mut identity = Sha256::new();
    for key in [
        "USERNAME",
        "USER",
        "USERDOMAIN",
        "USERPROFILE",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
    ]
    .into_iter()
    .chain((runtime == Runtime::Dsh).then_some("DSH_HOME"))
    {
        identity.update(key.as_bytes());
        identity.update([0]);
        if let Some(value) = std::env::var_os(key) {
            identity.update(value.to_string_lossy().as_bytes());
        }
        identity.update([0]);
    }
    #[cfg(unix)]
    identity.update(unsafe { libc::geteuid() }.to_le_bytes());
    if let Some(home) = &environment.home {
        identity.update(home.to_string_lossy().as_bytes());
    }
    ensure!(
        (cwd.is_empty() || std::path::Path::new(cwd).is_absolute())
            && cwd.len() <= 4096
            && !cwd.contains('\0'),
        "invalid Agent directory"
    );
    let directory_exists = tokio::fs::metadata(cwd).await.is_ok_and(|m| m.is_dir());
    // The home the native CLI runs with: a provisioned one, else this user's.
    let home = environment.home.clone().or_else(|| {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(std::path::PathBuf::from)
    });
    let (skills, mcp_servers) =
        tokio::task::spawn_blocking(move || discover(runtime, home.as_deref()))
            .await
            .unwrap_or_default();
    let mut status = Probe {
        platform_tools: true,
        runtime,
        execution_identity: format!("{:x}", identity.finalize()),
        execution_user: std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_default(),
        executable: None,
        version: None,
        models: Vec::new(),
        authentication: "unknown".into(),
        directory_exists,
        error: None,
        canonical_directory: tokio::fs::canonicalize(cwd)
            .await
            .ok()
            .filter(|p| p.is_dir())
            .map(|p| p.to_string_lossy().into_owned()),
        write_workdir: super::confines_writes(runtime),
        file_tools: super::file_tools::report().await,
        skills,
        mcp_servers,
        effort: match runtime {
            Runtime::Codex => true,
            Runtime::Claude => claude_options(environment, false).await.effort,
            _ => false,
        },
        model_efforts: Vec::new(),
    };
    let Some(path) = environment.executable.as_ref() else {
        // Say where it was looked for, so "installed but not found" is explainable.
        status.error = Some(format!("missing: {}", super::paths::searched()));
        return Ok(status);
    };
    status.executable = Some(path.to_string_lossy().into_owned());
    // An empty cwd is an explicit catalog inspection, never a turn preflight.
    if cwd.is_empty() && environment.home.is_none() {
        let catalog = native_models(runtime, path).await;
        status.models = catalog.models;
        status.model_efforts = catalog.efforts;
    }
    match capture_with(path, &["--version"], environment).await {
        Ok((true, text)) => {
            status.version = text
                .lines()
                .next()
                .filter(|line| line.len() <= 256 && !line.chars().any(char::is_control))
                .map(str::to_owned)
        }
        failure => {
            let detail = match failure {
                Ok((_, text)) => first_line(&text),
                Err(error) => first_line(&format!("{error:#}")),
            };
            // "failed" stays the prefix: older servers match on it.
            status.error = Some(if detail.is_empty() {
                "failed".into()
            } else {
                format!("failed: {detail}")
            });
            return Ok(status);
        }
    }
    let args: &[&str] = match runtime {
        Runtime::Codex => &["login", "status"],
        Runtime::Claude => &["auth", "status", "--json"],
        // No stable, non-inference authentication-status command is defined.
        // Preserve unknown; actual session admission reports authentication errors.
        _ => return Ok(status),
    };
    if let Ok((success, text)) = capture_with(path, args, environment).await {
        status.authentication = match runtime {
            Runtime::Codex if codex_authentication(success, &text) => "logged_in",
            Runtime::Codex if !success && text.contains("Not logged in") => "logged_out",
            Runtime::Claude => match serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["loggedIn"].as_bool())
            {
                Some(true) => "logged_in",
                Some(false) => "logged_out",
                None => "unknown",
            },
            _ => "unknown",
        }
        .into();
    }
    Ok(status)
}

/// Most names reported per list; a Runner never sends an unbounded catalogue.
const NAMES: usize = 200;
/// Native configuration larger than this is not read (names would not fit anyway).
const CONFIG_BYTES: u64 = 16 << 20;

/// Skill and MCP server names configured for `runtime` under `home`. Names
/// only: skill contents, MCP commands, URLs and environment never leave the
/// host. Anything unreadable is simply empty.
pub(super) fn discover(
    runtime: Runtime,
    home: Option<&std::path::Path>,
) -> (Vec<String>, Vec<String>) {
    let Some(home) = home else {
        return (Vec::new(), Vec::new());
    };
    let (folder, mcp) = match runtime {
        Runtime::Claude => (
            home.join(".claude"),
            read_config(&home.join(".claude.json"))
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| {
                    value["mcpServers"]
                        .as_object()
                        .map(|servers| servers.keys().cloned().collect())
                })
                .unwrap_or_default(),
        ),
        Runtime::Codex => (
            home.join(".codex"),
            read_config(&home.join(".codex").join("config.toml"))
                .map(|text| codex_mcp_servers(&text))
                .unwrap_or_default(),
        ),
        _ => return (Vec::new(), Vec::new()),
    };
    let skills = std::fs::read_dir(folder.join("skills"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().join("SKILL.md").is_file())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    (names(skills), names(mcp))
}

fn read_config(path: &std::path::Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    (metadata.is_file() && metadata.len() <= CONFIG_BYTES)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
}

/// Sorted, unique, printable, bounded names.
fn names(mut items: Vec<String>) -> Vec<String> {
    items.retain(|name| {
        !name.is_empty()
            && !name.starts_with('.')
            && name.len() <= 128
            && !name.chars().any(char::is_control)
    });
    items.sort();
    items.dedup();
    items.truncate(NAMES);
    items
}

/// `[mcp_servers.<name>]` table headers (and their sub-tables) from Codex's
/// config.toml. Line based: the Runner carries no TOML parser.
fn codex_mcp_servers(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let header = line.strip_prefix('[').filter(|_| !line.starts_with("[["))?;
            let rest = header
                .trim_start()
                .strip_prefix("mcp_servers")?
                .trim_start();
            let rest = rest.strip_prefix('.')?.trim_start();
            match rest.chars().next()? {
                quote @ ('"' | '\'') => {
                    let body = &rest[1..];
                    body.find(quote).map(|end| body[..end].to_owned())
                }
                _ => {
                    let end = rest
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                        .unwrap_or(rest.len());
                    Some(rest[..end].to_owned())
                }
            }
        })
        .collect()
}

#[derive(Debug, Default)]
struct Catalog {
    models: Vec<String>,
    efforts: Vec<ModelEfforts>,
}

impl Catalog {
    fn of(rows: &Value) -> Self {
        let models = catalog_ids(rows);
        let mut seen = std::collections::HashSet::new();
        let efforts = rows["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(model_efforts)
            .filter(|row| models.binary_search(&row.id).is_ok() && seen.insert(row.id.clone()))
            .collect();
        Self { models, efforts }
    }
}

/// A Codex catalog row's reasoning levels, from its cache file or `model/list`.
/// A malformed row loses this detail only, never its model identifier.
fn model_efforts(row: &Value) -> Option<ModelEfforts> {
    let level = |value: &Value| {
        value
            .as_str()
            .filter(|level| valid_effort(Runtime::Codex, level))
            .map(str::to_owned)
    };
    let id = row["slug"].as_str().or_else(|| row["id"].as_str())?;
    let efforts = row
        .get("supportedReasoningEfforts")
        .or_else(|| row.get("supported_reasoning_levels"))?
        .as_array()?
        .iter()
        .map(|item| level(item.get("reasoningEffort").or_else(|| item.get("effort"))?))
        .collect::<Option<Vec<_>>>()?;
    if efforts.is_empty() || efforts.len() > 16 {
        return None;
    }
    let default = row
        .get("defaultReasoningEffort")
        .or_else(|| row.get("default_reasoning_level"))
        .and_then(level);
    Some(ModelEfforts {
        id: id.to_owned(),
        efforts,
        default,
    })
}

async fn native_models(runtime: Runtime, executable: &std::path::Path) -> Catalog {
    // Codex maintains this non-secret catalog for its own model picker. Never
    // inspect auth.json or return arbitrary native configuration to the server.
    if runtime == Runtime::Pi {
        return rpc_models(runtime, executable).await.unwrap_or_default();
    }
    if runtime != Runtime::Codex {
        return Catalog::default();
    }
    let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) else {
        return Catalog::default();
    };
    let path = std::path::PathBuf::from(home).join(".codex/models_cache.json");
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return rpc_models(runtime, executable).await.unwrap_or_default();
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).await.is_err() {
        return Catalog::default();
    }
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Catalog::default();
    };
    Catalog::of(&value)
}

async fn rpc_models(runtime: Runtime, executable: &std::path::Path) -> Result<Catalog> {
    let mut command = native_command(executable);
    if runtime == Runtime::Pi {
        command.args([
            "--mode",
            "rpc",
            "--no-session",
            "--no-tools",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
        ]);
    } else {
        command.arg("app-server");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    #[cfg(windows)]
    let job = crate::process_job::ProcessJob::attach(&child)?;
    #[cfg(unix)]
    let group = crate::exec_stream::ProcessGroup(child.id().context("missing catalog process")?);
    let mut input = child.stdin.take().context("catalog stdin")?;
    let mut output = BufReader::new(child.stdout.take().context("catalog stdout")?);
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        write(&mut input, if runtime == Runtime::Pi { serde_json::json!({"id":1,"type":"get_available_models"}) }
            else { serde_json::json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"model_catalog","version":env!("CARGO_PKG_VERSION")}}}) }).await?;
        let mut buffer = Vec::new();
        let mut rows = Vec::new();
        let mut cursors = std::collections::HashSet::new();
        while let Some(value) = read(&mut output, &mut buffer, None).await? {
            buffer.clear();
            if value["id"] == 0 {
                ensure!(value.get("error").is_none(), "catalog initialization failed");
                write(&mut input, serde_json::json!({"method":"initialized","params":{}})).await?;
                write(&mut input, serde_json::json!({"id":1,"method":"model/list","params":{}})).await?;
            } else if value["id"] == 1 {
                if runtime == Runtime::Pi {
                    ensure!(value["type"] == "response" && value["success"] == true, "Pi catalog failed");
                    let rows = value["data"]["models"].as_array().context("Pi catalog missing")?.iter().map(|model| {
                        let id = model["id"].as_str().unwrap_or("");
                        let id = model["provider"].as_str().filter(|provider| !provider.is_empty())
                            .map_or_else(|| id.to_owned(), |provider| format!("{provider}/{id}"));
                        serde_json::json!({"id":id})
                    }).collect::<Vec<_>>();
                    return Ok(Catalog::of(&serde_json::json!({"models":rows})));
                }
                ensure!(value.get("error").is_none(), "catalog request failed");
                rows.extend(value["result"]["data"].as_array().cloned().unwrap_or_default());
                if let Some(cursor) = value["result"]["nextCursor"].as_str() {
                    ensure!(cursors.insert(cursor.to_owned()), "catalog repeated a page cursor");
                    write(&mut input, serde_json::json!({"id":1,"method":"model/list","params":{"cursor":cursor}})).await?;
                    continue;
                }
                return Ok(Catalog::of(&serde_json::json!({"models":rows})));
            }
        }
        anyhow::bail!("catalog closed")
    }).await;
    #[cfg(windows)]
    job.terminate()?;
    #[cfg(unix)]
    group.signal(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    result.context("catalog timed out")?
}

fn catalog_ids(value: &Value) -> Vec<String> {
    let mut models = value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["visibility"] != "hide")
        .filter_map(|v| v["slug"].as_str().or_else(|| v["id"].as_str()))
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && !id.starts_with('-')
                && !id.chars().any(char::is_control)
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    models.sort();
    models.dedup();
    models
}

fn codex_authentication(success: bool, text: &str) -> bool {
    success
        && (text.contains("Logged in using")
            || text
                .lines()
                .any(|line| line.starts_with("API key configured - ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_catalog_is_not_truncated_at_two_thousand_models() {
        let rows = (0..2001)
            .map(|id| serde_json::json!({"id":format!("model-{id}")}))
            .collect::<Vec<_>>();
        assert_eq!(catalog_ids(&serde_json::json!({"models":rows})).len(), 2001);
    }

    #[test]
    fn catalog_efforts_come_from_both_formats_and_bad_rows_keep_the_model() {
        let catalog = Catalog::of(&serde_json::json!({"models":[
            {"id":"rpc","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"max"}],
             "defaultReasoningEffort":"low"},
            {"slug":"cache","supported_reasoning_levels":[{"effort":"none"},{"effort":"high"}],
             "default_reasoning_level":"high"},
            {"slug":"hidden","visibility":"hide","supported_reasoning_levels":[{"effort":"low"}]},
            {"id":"bad","supportedReasoningEfforts":[{"reasoningEffort":"a b"}]},
            {"id":"plain"},
        ]}));
        assert_eq!(catalog.models, ["bad", "cache", "plain", "rpc"]);
        let row = |id: &str, efforts: [&str; 2], default: &str| ModelEfforts {
            id: id.into(),
            efforts: efforts.map(str::to_owned).to_vec(),
            default: Some(default.into()),
        };
        assert_eq!(
            catalog.efforts,
            [
                row("rpc", ["low", "max"], "low"),
                row("cache", ["none", "high"], "high")
            ]
        );
    }

    #[test]
    fn a_failed_version_check_reports_one_bounded_line() {
        assert_eq!(
            first_line("\n  env: node: No such file or directory\nat line 2\n"),
            "env: node: No such file or directory"
        );
        assert_eq!(first_line("bad\u{1b}[31mcolor"), "bad[31mcolor");
        assert_eq!(first_line(""), "");
        let long = "é".repeat(300);
        let line = first_line(&long);
        assert!(line.len() <= 200 && line.chars().all(|c| c == 'é'));
    }
    #[tokio::test]
    #[ignore = "requires an installed native Codex CLI and its execution user's configuration"]
    async fn native_codex_catalog_is_discoverable_without_inference() {
        let executable = executable(Runtime::Codex).expect("native Codex executable");
        let models = rpc_models(Runtime::Codex, &executable)
            .await
            .expect("native model/list")
            .models;
        assert!(
            !models.is_empty(),
            "native model/list returned no identifiers"
        );
    }
    #[test]
    fn codex_accepts_configured_api_auth_without_exposing_status_text() {
        assert!(codex_authentication(true, "Logged in using ChatGPT"));
        assert!(codex_authentication(
            true,
            "API key configured - masked\nAuthentication is checked when you send a request."
        ));
        assert!(!codex_authentication(false, "API key configured - masked"));
        assert!(!codex_authentication(true, "Not logged in"));
        assert!(!codex_authentication(
            true,
            "Authentication is checked when you send a request."
        ));
    }
    #[tokio::test]
    async fn existing_runtime_bindings_keep_their_original_identity_hash() {
        use sha2::{Digest, Sha256};
        let mut legacy = Sha256::new();
        for key in [
            "USERNAME",
            "USER",
            "USERDOMAIN",
            "USERPROFILE",
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            legacy.update(key.as_bytes());
            legacy.update([0]);
            if let Some(value) = std::env::var_os(key) {
                legacy.update(value.to_string_lossy().as_bytes());
            }
            legacy.update([0]);
        }
        #[cfg(unix)]
        legacy.update(unsafe { libc::geteuid() }.to_le_bytes());
        let expected = format!("{:x}", legacy.finalize());
        for runtime in [
            Runtime::Codex,
            Runtime::Claude,
            Runtime::Gemini,
            Runtime::Qwen,
            Runtime::Opencode,
            Runtime::Pi,
        ] {
            let result = probe_with(runtime, "", &provision::Environment::default())
                .await
                .unwrap();
            assert_eq!(result.execution_identity, expected, "{runtime:?}");
        }
    }
    #[tokio::test]
    #[ignore = "requires native CLI installations and the current user's login"]
    async fn native_probe_reports_version_directory_and_login_without_model_usage() {
        let dir = tempfile::tempdir().unwrap();
        for runtime in [Runtime::Codex, Runtime::Claude] {
            let result = probe(runtime, &dir.path().to_string_lossy()).await.unwrap();
            assert!(
                result.executable.is_some() && result.version.is_some() && result.directory_exists
            );
            let key = match runtime {
                Runtime::Codex => "AGENT_EXPECT_CODEX_AUTH",
                Runtime::Claude => "AGENT_EXPECT_CLAUDE_AUTH",
                _ => unreachable!(),
            };
            let expected = std::env::var(key).unwrap_or_else(|_| "logged_in".into());
            assert_eq!(
                result.authentication, expected,
                "native login state for {runtime:?}"
            );
            assert!(result.error.is_none());
            let missing = probe(runtime, &dir.path().join("missing").to_string_lossy())
                .await
                .unwrap();
            assert!(!missing.directory_exists);
        }
    }
}
