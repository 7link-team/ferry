//! Read-only listing and reading of the CLIs' own sessions on this host, so the
//! platform can import them as conversations. Only Claude Code and Codex keep
//! transcripts in a documented, line-oriented place. Nothing here writes.
use super::terminal_native_gate;
use anyhow::{Result, bail, ensure};
use ferry_protocol::agent::{NativeMessage, NativeSession, NativeTranscript, Runtime};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::BufRead,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use uuid::Uuid;

const MAX_LIST: usize = 200;
const MAX_MESSAGES: usize = 200;
const MAX_TEXT: usize = 20_000;
const MAX_TITLE: usize = 80;
const ISOLATED: &str = "agents.nativeSessionsIsolated";
const UNSUPPORTED: &str = "agents.nativeSessionsUnsupported";
const MISSING: &str = "agents.nativeSessionMissing";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Format {
    Claude,
    Codex,
}

/// Newest first, at most `limit` (clamped to 1..=200).
pub(crate) async fn list(state: &Path, runtime: Runtime, limit: u32) -> Result<Vec<NativeSession>> {
    let (format, root) = locate(state, runtime)?;
    let limit = (limit as usize).clamp(1, MAX_LIST);
    let state = state.to_owned();
    if format != Format::Claude || !terminal_native_gate::enabled() {
        return tokio::task::spawn_blocking(move || filtered_list(&state, &root, format, limit))
            .await?;
    }
    let scan = root.clone();
    let mut paths = tokio::task::spawn_blocking(move || candidates(Format::Claude, &scan)).await?;
    let ids = paths
        .iter()
        .filter_map(|(_, path)| path.file_stem()?.to_str()?.parse::<Uuid>().ok())
        .collect::<Vec<_>>();
    let excluded = terminal_native_gate::claimed(ids).await?;
    paths.retain(|(_, path)| {
        !path
            .file_stem()
            .and_then(|name| name.to_str())
            .is_some_and(|id| excluded_id(&excluded, id))
    });
    let mut sessions = tokio::task::spawn_blocking(move || {
        filtered_list_candidates(&state, &root, format, limit, paths)
    })
    .await??;
    let current = terminal_native_gate::claimed(
        sessions
            .iter()
            .filter_map(|item| item.id.parse::<Uuid>().ok())
            .collect::<Vec<_>>(),
    )
    .await?;
    sessions.retain(|item| !excluded_id(&current, &item.id));
    Ok(sessions)
}

pub(super) fn filtered_list(
    state: &Path,
    root: &Path,
    format: Format,
    limit: usize,
) -> Result<Vec<NativeSession>> {
    filtered_list_candidates(state, root, format, limit, candidates(format, root))
}

fn excluded_id(excluded: &HashSet<Uuid>, id: &str) -> bool {
    id.parse::<Uuid>().is_ok_and(|id| excluded.contains(&id))
}

fn filtered_list_candidates(
    state: &Path,
    root: &Path,
    format: Format,
    limit: usize,
    paths: Vec<(i64, PathBuf)>,
) -> Result<Vec<NativeSession>> {
    if !super::worktree::released(state) {
        return list_in(format, root, limit, paths);
    }
    let Some(guard) = super::worktree::protection(state, Some(root), None)? else {
        let sessions = list_in(format, root, limit, paths)?;
        // The first protected writer may register while the legacy scan runs.
        ensure!(
            super::worktree::protection(state, Some(root), None)?.is_none(),
            MISSING
        );
        return Ok(sessions);
    };
    let records = protected_records(&guard, format, paths)?;
    let titles = if format == Format::Codex {
        codex_titles(root)
    } else {
        HashMap::new()
    };
    let mut sessions: Vec<_> = records
        .into_iter()
        .filter_map(|(id, path)| {
            let p = parse(format, &path, false)?;
            (p.id == id && guard.visible(&path, Path::new(&p.cwd), &id))
                .then(|| (p.session(modified(&path), &titles), path))
        })
        .take(limit)
        .collect();
    let current = super::worktree::protection(state, Some(root), None)?
        .ok_or_else(|| anyhow::anyhow!(MISSING))?;
    sessions.retain(|(session, path)| current.visible(path, Path::new(&session.cwd), &session.id));
    Ok(sessions.into_iter().map(|(session, _)| session).collect())
}

/// One session's messages, newest 200 kept.
pub(crate) async fn transcript(
    state: &Path,
    runtime: Runtime,
    id: &str,
) -> Result<NativeTranscript> {
    let (format, root) = locate(state, runtime)?;
    if format == Format::Claude {
        terminal_native_gate::check_native_id(id).await?;
    }
    let id = id.to_owned();
    let state = state.to_owned();
    let answer =
        tokio::task::spawn_blocking(move || filtered_transcript(&state, &root, format, &id))
            .await??;
    if format == Format::Claude {
        terminal_native_gate::check_native_id(&answer.session.id).await?;
    }
    Ok(answer)
}
pub(super) fn filtered_transcript(
    state: &Path,
    root: &Path,
    format: Format,
    id: &str,
) -> Result<NativeTranscript> {
    if !super::worktree::released(state) {
        return transcript_in(format, root, id);
    }
    let Some(guard) = super::worktree::protection(state, Some(root), None)? else {
        let transcript = transcript_in(format, root, id)?;
        ensure!(
            super::worktree::protection(state, Some(root), None)?.is_none(),
            MISSING
        );
        return Ok(transcript);
    };
    ensure!(valid_id(id) && guard.unclaimed(id), MISSING);
    let paths = candidates(format, root).into_iter().filter(|(_, path)| {
        format != Format::Claude || path.file_stem().and_then(|name| name.to_str()) == Some(id)
    });
    let (_, path) = protected_records(&guard, format, paths)?
        .into_iter()
        .find(|(key, _)| key == id)
        .ok_or_else(|| anyhow::anyhow!(MISSING))?;
    let result = read_transcript(format, root, &path)?;
    ensure!(
        result.session.id == id
            && super::worktree::protection(state, Some(root), None)?.is_some_and(|g| g.visible(
                &path,
                Path::new(&result.session.cwd),
                id
            )),
        MISSING
    );
    Ok(result)
}

// Decode only locator fields. Claude can precede the first cwd with a
// permission-mode header, and carries message text on the same line as cwd.
#[derive(serde::Deserialize)]
struct ClaudeLocator {
    #[serde(rename = "type")]
    kind: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}
fn locator(format: Format, path: &Path) -> Option<(String, PathBuf)> {
    let mut input = lines(path)?;
    match format {
        Format::Codex => {
            let header: Value = serde_json::from_slice(&input.next()?).ok()?;
            if header["type"] != "session_meta" {
                return None;
            }
            Some((
                header["payload"]["id"].as_str()?.into(),
                PathBuf::from(header["payload"]["cwd"].as_str()?),
            ))
        }
        Format::Claude => {
            let id = path.file_stem()?.to_str()?;
            for line in input {
                let header: ClaudeLocator = serde_json::from_slice(&line).ok()?;
                if header.session_id.as_deref().is_some_and(|key| key != id) {
                    return None;
                }
                if let Some(cwd) = header.cwd {
                    return Some((id.into(), cwd));
                }
                if !matches!(
                    header.kind.as_deref(),
                    Some("permission-mode" | "file-history-snapshot")
                ) {
                    return None;
                }
            }
            None
        }
    }
}

/// Ambiguous ids and files without an identifiable working directory cannot be imported.
fn protected_records(
    guard: &super::worktree::Protection,
    format: Format,
    paths: impl IntoIterator<Item = (i64, PathBuf)>,
) -> Result<Vec<(String, PathBuf)>> {
    let mut seen = std::collections::HashSet::new();
    let mut duplicates = std::collections::HashSet::new();
    let mut records = Vec::new();
    for (_, path) in paths {
        if !guard.allowed(&path)
            || std::fs::canonicalize(&path).ok().as_deref() != Some(path.as_path())
        {
            continue;
        }
        if format == Format::Claude
            && let Some(id) = path.file_stem().and_then(|s| s.to_str())
            && !guard.unclaimed(id)
        {
            continue;
        }
        let Some((id, cwd)) = locator(format, &path) else {
            continue;
        };
        if !valid_id(&id) {
            continue;
        }
        if !seen.insert(id.to_owned()) {
            duplicates.insert(id.to_owned());
            continue;
        }
        if guard.visible(&path, &cwd, &id) {
            records.push((id, path));
        }
    }
    records.retain(|(id, _)| !duplicates.contains(id));
    Ok(records)
}

/// The CLI's own home as its native process would see it. Under configuration
/// isolation the Runner's CLIs never write there, so there is nothing to import.
pub(super) fn locate(state: &Path, runtime: Runtime) -> Result<(Format, PathBuf)> {
    let (format, variable, directory) = match runtime {
        Runtime::Claude => (Format::Claude, "CLAUDE_CONFIG_DIR", ".claude"),
        Runtime::Codex => (Format::Codex, "CODEX_HOME", ".codex"),
        _ => bail!(UNSUPPORTED),
    };
    ensure!(!super::provision::isolates_config(state)?, ISOLATED);
    let root = match std::env::var_os(variable).filter(|value| !value.is_empty()) {
        Some(root) => PathBuf::from(root),
        None => {
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .filter(|value| !value.is_empty());
            let Some(home) = home else { bail!(MISSING) };
            PathBuf::from(home).join(directory)
        }
    };
    Ok((format, root))
}

fn list_in(
    format: Format,
    root: &Path,
    limit: usize,
    paths: Vec<(i64, PathBuf)>,
) -> Result<Vec<NativeSession>> {
    let titles = match format {
        Format::Codex => codex_titles(root),
        Format::Claude => HashMap::new(),
    };
    let mut sessions = Vec::new();
    for (updated_at, path) in paths {
        if sessions.len() >= limit {
            break;
        }
        if let Some(parsed) = parse(format, &path, false) {
            sessions.push(parsed.session(updated_at, &titles));
        }
    }
    Ok(sessions)
}

fn transcript_in(format: Format, root: &Path, id: &str) -> Result<NativeTranscript> {
    ensure!(valid_id(id), MISSING);
    let path = match format {
        Format::Claude => claude_file(root, id),
        Format::Codex => codex_file(root, id),
    };
    let Some(path) = path else { bail!(MISSING) };
    read_transcript(format, root, &path)
}

fn claude_file(root: &Path, id: &str) -> Option<PathBuf> {
    plain_entries(&root.join("projects"))
        .filter(|(_, kind)| kind.is_dir())
        .map(|(project, _)| project.join(format!("{id}.jsonl")))
        .find(|path| {
            std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
        })
}

fn codex_file(root: &Path, id: &str) -> Option<PathBuf> {
    let files = candidates(Format::Codex, root);
    let suffix = format!("-{id}.jsonl");
    if let Some((_, path)) = files
        .iter()
        .find(|(_, path)| path.to_string_lossy().ends_with(&suffix))
    {
        return Some(path.clone());
    }
    files
        .into_iter()
        .map(|(_, path)| path)
        .find(|path| codex_meta_id(path).as_deref() == Some(id))
}

fn codex_meta_id(path: &Path) -> Option<String> {
    let line = lines(path)?.next()?;
    let record: Value = serde_json::from_slice(&line).ok()?;
    (record["type"] == "session_meta")
        .then(|| record["payload"]["id"].as_str().map(str::to_owned))
        .flatten()
}

fn read_transcript(format: Format, root: &Path, path: &Path) -> Result<NativeTranscript> {
    let Some(parsed) = parse(format, &path, true) else {
        bail!(MISSING)
    };
    let titles = match format {
        Format::Codex => codex_titles(root),
        Format::Claude => HashMap::new(),
    };
    let session = parsed.session(modified(&path), &titles);
    Ok(NativeTranscript {
        session,
        truncated: parsed.truncated,
        messages: parsed.messages.into(),
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn modified(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

fn plain_entries(directory: &Path) -> impl Iterator<Item = (PathBuf, std::fs::FileType)> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            (!kind.is_symlink()).then(|| (entry.path(), kind))
        })
}

/// Session files, newest first. Claude keeps one file per session directly in
/// each project directory (subdirectories hold sub-agents); Codex files sit
/// under `sessions/YYYY/MM/DD`.
fn candidates(format: Format, root: &Path) -> Vec<(i64, PathBuf)> {
    let mut files = Vec::new();
    match format {
        Format::Claude => {
            for (project, kind) in plain_entries(&root.join("projects")) {
                if kind.is_dir() {
                    files.extend(plain_entries(&project).filter_map(|(path, kind)| {
                        (kind.is_file() && path.extension().is_some_and(|e| e == "jsonl"))
                            .then_some(path)
                    }));
                }
            }
        }
        Format::Codex => codex_walk(&root.join("sessions"), 0, &mut files),
    }
    let mut dated: Vec<_> = files
        .into_iter()
        .map(|path| (modified(&path), path))
        .collect();
    dated.sort_by(|a, b| b.cmp(a));
    dated
}

fn codex_walk(directory: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    for (path, kind) in plain_entries(directory) {
        if kind.is_dir() && depth < 3 {
            codex_walk(&path, depth + 1, files);
        } else if kind.is_file() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                files.push(path);
            }
        }
    }
}

/// `session_index.jsonl`: the thread names Codex shows; a later line wins.
fn codex_titles(root: &Path) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    for line in lines(&root.join("session_index.jsonl"))
        .into_iter()
        .flatten()
    {
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let (Some(id), Some(name)) = (record["id"].as_str(), record["thread_name"].as_str())
            && !name.trim().is_empty()
        {
            titles.insert(id.to_owned(), name.to_owned());
        }
    }
    titles
}

/// Raw lines; a file that is unreadable mid-way simply ends there.
fn lines(path: &Path) -> Option<impl Iterator<Item = Vec<u8>>> {
    let file = std::fs::File::open(path).ok()?;
    Some(
        std::io::BufReader::new(file)
            .split(b'\n')
            .map_while(|line| line.ok()),
    )
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[derive(Default)]
struct Parsed {
    id: String,
    cwd: String,
    ai_title: Option<String>,
    summary: Option<String>,
    first_user: Option<String>,
    /// A Codex thread spawned by another thread, like Claude's sub-agent files.
    subagent: bool,
    kept: usize,
    messages: VecDeque<NativeMessage>,
    truncated: bool,
}

impl Parsed {
    fn push(&mut self, role: &str, text: String, at: i64, keep: bool) {
        if role == "user" && self.first_user.is_none() {
            self.first_user = Some(title(&text));
        }
        self.kept += 1;
        if !keep {
            return;
        }
        // Claude writes each assistant block as its own record; one reply reads
        // as one message.
        if role == "assistant"
            && let Some(last) = self.messages.back_mut()
            && last.role == "assistant"
        {
            last.text.push_str("\n\n");
            last.text.push_str(&text);
            cut(&mut last.text, MAX_TEXT);
            return;
        }
        let mut text = text;
        cut(&mut text, MAX_TEXT);
        self.messages.push_back(NativeMessage {
            role: role.to_owned(),
            text,
            at,
        });
        if self.messages.len() > MAX_MESSAGES {
            self.messages.pop_front();
            self.truncated = true;
        }
    }

    fn session(&self, updated_at: i64, titles: &HashMap<String, String>) -> NativeSession {
        let named = titles
            .get(&self.id)
            .or(self.ai_title.as_ref())
            .or(self.summary.as_ref())
            .map(|name| title(name));
        NativeSession {
            id: self.id.clone(),
            title: named
                .or_else(|| self.first_user.clone())
                .unwrap_or_default(),
            cwd: self.cwd.clone(),
            updated_at,
        }
    }
}

/// `None` when the file holds no message worth importing.
fn parse(format: Format, path: &Path, keep: bool) -> Option<Parsed> {
    let mut parsed = Parsed::default();
    if format == Format::Claude {
        parsed.id = path.file_stem()?.to_string_lossy().into_owned();
    }
    let mut lines = lines(path)?;
    let mut offset = 0;
    for line in lines.by_ref() {
        offset += line.len() as u64 + 1;
        match format {
            Format::Claude => {
                claude_line(&mut parsed, &line, keep);
                if !keep && parsed.kept > 0 && parsed.first_user.is_some() && !parsed.cwd.is_empty()
                {
                    break;
                }
            }
            Format::Codex => {
                codex_line(&mut parsed, &line, keep);
                if parsed.subagent
                    || (!keep && !parsed.id.is_empty() && parsed.first_user.is_some())
                {
                    break;
                }
            }
        }
    }
    // A listing still needs Claude's latest title. It is rewritten all through
    // a session, so the file's tail almost always has it; only otherwise is
    // the rest scanned, and then without decoding every tool result.
    if format == Format::Claude && !keep && !claude_tail_title(path, offset, &mut parsed) {
        for line in lines {
            if contains(&line, b"ai-title") || contains(&line, b"\"summary\"") {
                claude_line(&mut parsed, &line, false);
            }
        }
    }
    (parsed.kept > 0 && !parsed.id.is_empty() && !parsed.subagent).then_some(parsed)
}

/// Whether the last `TAIL` bytes (not before `from`) carry an AI title.
fn claude_tail_title(path: &Path, from: u64, parsed: &mut Parsed) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 1024 * 1024;
    let read = || -> std::io::Result<(u64, Vec<u8>)> {
        let mut file = std::fs::File::open(path)?;
        let start = file.metadata()?.len().saturating_sub(TAIL).max(from);
        file.seek(SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        file.take(TAIL).read_to_end(&mut tail)?;
        Ok((start, tail))
    };
    let Ok((start, tail)) = read() else {
        return false;
    };
    let mut found = Parsed::default();
    // Starting mid-file means starting mid-line.
    for line in tail.split(|b| *b == b'\n').skip(usize::from(start > from)) {
        if contains(line, b"ai-title") {
            claude_line(&mut found, line, false);
        }
    }
    let Some(title) = found.ai_title else {
        return false;
    };
    parsed.ai_title = Some(title);
    true
}

fn claude_line(parsed: &mut Parsed, line: &[u8], keep: bool) {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    if parsed.cwd.is_empty()
        && let Some(cwd) = record["cwd"].as_str()
    {
        parsed.cwd = cwd.to_owned();
    }
    let kind = record["type"].as_str().unwrap_or_default();
    match kind {
        "ai-title" => {
            if let Some(name) = record["aiTitle"].as_str().filter(|n| !n.trim().is_empty()) {
                parsed.ai_title = Some(name.to_owned());
            }
        }
        "summary" => {
            if let Some(name) = record["summary"].as_str().filter(|n| !n.trim().is_empty()) {
                parsed.summary = Some(name.to_owned());
            }
        }
        "user" | "assistant" => {
            let flagged = |field: &str| record[field].as_bool() == Some(true);
            if flagged("isSidechain") || flagged("isMeta") || flagged("isCompactSummary") {
                return;
            }
            let parts: Vec<&str> = match &record["message"]["content"] {
                Value::String(text) => vec![text],
                Value::Array(blocks) => blocks
                    .iter()
                    .filter(|block| block["type"] == "text")
                    .filter_map(|block| block["text"].as_str())
                    .collect(),
                _ => return,
            };
            if let Some(text) = join(kind, parts) {
                parsed.push(kind, text, at(&record["timestamp"]), keep);
            }
        }
        _ => {}
    }
}

fn codex_line(parsed: &mut Parsed, line: &[u8], keep: bool) {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    let payload = &record["payload"];
    match record["type"].as_str() {
        Some("session_meta") if parsed.id.is_empty() => {
            parsed.id = payload["id"].as_str().unwrap_or_default().to_owned();
            parsed.cwd = payload["cwd"].as_str().unwrap_or_default().to_owned();
            parsed.subagent = !payload["source"]["subagent"].is_null();
        }
        Some("response_item") if payload["type"] == "message" => {
            let role = payload["role"].as_str().unwrap_or_default();
            if role != "user" && role != "assistant" {
                return;
            }
            let parts: Vec<&str> = payload["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|item| matches!(item["type"].as_str(), Some("input_text" | "output_text")))
                .filter_map(|item| item["text"].as_str())
                .collect();
            if let Some(text) = join(role, parts) {
                parsed.push(role, text, at(&record["timestamp"]), keep);
            }
        }
        _ => {}
    }
}

/// The visible text of one record. The CLIs inject their own context into the
/// user turn as tagged wrappers (`<system-reminder>`, `<environment_context>`,
/// `<command-name>`) or as AGENTS.md; those are not what the person typed.
fn join(role: &str, parts: Vec<&str>) -> Option<String> {
    let kept: Vec<&str> = parts
        .into_iter()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .filter(|text| {
            role != "user" || !(text.starts_with('<') || text.starts_with("# AGENTS.md"))
        })
        .collect();
    (!kept.is_empty()).then(|| kept.join("\n\n"))
}

fn title(text: &str) -> String {
    let mut collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&mut collapsed, MAX_TITLE);
    collapsed
}

fn cut(text: &mut String, chars: usize) {
    if let Some((index, _)) = text.char_indices().nth(chars) {
        text.truncate(index);
    }
}

fn at(timestamp: &Value) -> i64 {
    timestamp.as_str().and_then(rfc3339_ms).unwrap_or(0)
}

/// `2026-12-03T03:53:35.945Z` or with a `±hh:mm` offset, to Unix milliseconds.
fn rfc3339_ms(text: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let digits = text.get(range)?;
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse().ok())
            .flatten()
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if text
        .as_bytes()
        .get(10)
        .is_none_or(|b| !matches!(b, b'T' | b't' | b' '))
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return None;
    }
    let mut rest = &text[19..];
    let mut millis = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let scaled = format!("{:0<3}", &fraction[..digits.min(3)]);
        millis = scaled.parse::<i64>().ok()?;
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "Z" | "z" | "" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (hours * 3600 + minutes * 60)
        }
    };
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + hour * 3600 + minute * 60 + second - offset) * 1000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn write(path: &Path, lines: &[String], age_seconds: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, lines.join("\n")).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age_seconds))
            .unwrap();
    }

    fn claude(kind: &str, content: Value, extra: Value) -> String {
        let mut record = serde_json::json!({
            "type": kind,
            "isSidechain": false,
            "cwd": std::env::temp_dir(),
            "timestamp": "2026-12-03T03:53:35.945Z",
            "message": {"role": kind, "content": content},
        });
        for (key, value) in extra.as_object().unwrap() {
            record[key] = value.clone();
        }
        record.to_string()
    }

    fn codex(role: &str, text: &str) -> String {
        let kind = if role == "assistant" {
            "output_text"
        } else {
            "input_text"
        };
        serde_json::json!({
            "timestamp": "2026-12-03T09:55:35.103Z",
            "type": "response_item",
            "payload": {"type": "message", "role": role, "content": [{"type": kind, "text": text}]},
        })
        .to_string()
    }

    fn codex_meta(id: &str) -> String {
        serde_json::json!({"type": "session_meta", "payload": {"id": id, "cwd": std::env::temp_dir(), "timestamp": "2026-12-03T09:55:34.940Z"}}).to_string()
    }

    #[test]
    fn unsupported_keeps_legacy_parsing_without_directory_or_journal_access() {
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("worktrees/2026/42");
        std::fs::write(state.path().join("worktree-journal.json"), "unfinished").unwrap();
        write(
            &root.path().join("projects/x/first.jsonl"),
            &[
                r#"{"type":"file-history-snapshot"}"#.into(),
                claude("user", "visible".into(), serde_json::json!({"cwd":cwd})),
            ],
            0,
        );
        let listed = filtered_list(state.path(), root.path(), Format::Claude, 10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "first");
        assert_eq!(
            filtered_transcript(state.path(), root.path(), Format::Claude, "first")
                .unwrap()
                .messages[0]
                .text,
            "visible"
        );
        assert_eq!(std::fs::read_dir(state.path()).unwrap().count(), 1);
    }

    #[test]
    fn timestamps_parse_to_unix_milliseconds() {
        assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            rfc3339_ms("2026-12-03T03:53:35.945Z"),
            Some(1_796_270_015_945)
        );
        assert_eq!(
            rfc3339_ms("2026-12-03T11:53:35.9+08:00"),
            Some(1_796_270_015_900)
        );
        assert_eq!(rfc3339_ms("not a time"), None);
        assert_eq!(at(&Value::Null), 0);
    }

    #[test]
    fn native_claude_listing_orders_titles_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let meta = serde_json::json!({});
        // Newest: an AI title (last one wins) over the first user message.
        write(
            &projects.join("p1/aaa.jsonl"),
            &[
                r#"{"type":"permission-mode"}"#.into(),
                claude(
                    "user",
                    "<local-command-caveat>ignored</local-command-caveat>".into(),
                    meta.clone(),
                ),
                claude("user", "first   real\nquestion".into(), meta.clone()),
                r#"{"type":"ai-title","aiTitle":"Old title"}"#.into(),
                "{not json".into(),
                r#"{"type":"ai-title","aiTitle":"New   title"}"#.into(),
            ],
            10,
        );
        // Older: no title records, so the first kept user message, shortened.
        let long = "word ".repeat(40);
        write(
            &projects.join("p2/bbb.jsonl"),
            &[
                claude("user", "meta".into(), serde_json::json!({"isMeta": true})),
                claude(
                    "user",
                    "side".into(),
                    serde_json::json!({"isSidechain": true}),
                ),
                claude(
                    "user",
                    serde_json::json!([{"type": "tool_result", "content": "x"}]),
                    meta.clone(),
                ),
                claude(
                    "user",
                    serde_json::json!([{"type": "text", "text": long}]),
                    meta.clone(),
                ),
            ],
            20,
        );
        // Only filtered records: skipped entirely.
        write(
            &projects.join("p2/ccc.jsonl"),
            &[
                claude(
                    "user",
                    "<command-name>/clear</command-name>".into(),
                    meta.clone(),
                ),
                claude(
                    "user",
                    serde_json::json!([{"type": "tool_result", "content": "x"}]),
                    meta.clone(),
                ),
            ],
            5,
        );
        write(&projects.join("p2/empty.jsonl"), &[], 1);
        // Sub-agent transcripts in a subdirectory are not sessions.
        write(
            &projects.join("p1/aaa/subagents/agent-1.jsonl"),
            &[claude("user", "sub".into(), meta.clone())],
            0,
        );

        let sessions = filtered_list(dir.path(), dir.path(), Format::Claude, 200).unwrap();
        let ids: Vec<_> = sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["aaa", "bbb"]);
        assert_eq!(sessions[0].title, "New title");
        assert_eq!(sessions[0].cwd, std::env::temp_dir().to_str().unwrap());
        assert!(sessions[0].updated_at > sessions[1].updated_at);
        assert_eq!(sessions[1].title.chars().count(), 80);
        assert!(sessions[1].title.starts_with("word word"));

        assert_eq!(
            filtered_list(dir.path(), dir.path(), Format::Claude, 1)
                .unwrap()
                .len(),
            1
        );
        assert!(
            filtered_list(dir.path(), &dir.path().join("absent"), Format::Claude, 5)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn native_claude_listing_finds_titles_beyond_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let meta = serde_json::json!({});
        let filler: Vec<String> = (0..300)
            .map(|_| {
                claude(
                    "assistant",
                    serde_json::json!([{"type": "text", "text": "x".repeat(5000)}]),
                    meta.clone(),
                )
            })
            .collect();
        let head = |title: &str| {
            vec![
                claude("user", "question".into(), meta.clone()),
                format!(r#"{{"type":"ai-title","aiTitle":"{title}"}}"#),
            ]
        };
        // Title only before the last MiB: the remaining scan finds it.
        let early = [head("Early title"), filler.clone()].concat();
        write(&dir.path().join("projects/p/early.jsonl"), &early, 10);
        // A newer title in the tail wins over the older one.
        let late = [
            head("Old title"),
            filler,
            vec![r#"{"type":"ai-title","aiTitle":"Late title"}"#.into()],
        ]
        .concat();
        write(&dir.path().join("projects/p/late.jsonl"), &late, 0);
        let sessions = filtered_list(dir.path(), dir.path(), Format::Claude, 10).unwrap();
        let titles: Vec<_> = sessions.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Late title", "Early title"]);
    }

    #[test]
    fn native_claude_transcript_keeps_visible_text_and_merges_replies() {
        let dir = tempfile::tempdir().unwrap();
        let meta = serde_json::json!({});
        write(
            &dir.path().join("projects/p/s1.jsonl"),
            &[
                claude(
                    "user",
                    serde_json::json!([
                        {"type": "text", "text": "<system-reminder>x</system-reminder>"},
                        {"type": "text", "text": "hello"}
                    ]),
                    meta.clone(),
                ),
                claude(
                    "assistant",
                    serde_json::json!([{"type": "thinking", "thinking": "hmm"}]),
                    meta.clone(),
                ),
                claude(
                    "assistant",
                    serde_json::json!([{"type": "text", "text": "part one"}]),
                    meta.clone(),
                ),
                claude(
                    "assistant",
                    serde_json::json!([{"type": "tool_use", "name": "Bash"}]),
                    meta.clone(),
                ),
                claude(
                    "user",
                    serde_json::json!([{"type": "tool_result", "content": "out"}]),
                    meta.clone(),
                ),
                claude(
                    "assistant",
                    serde_json::json!([{"type": "text", "text": "part two"}]),
                    meta.clone(),
                ),
            ],
            0,
        );
        let transcript = filtered_transcript(dir.path(), dir.path(), Format::Claude, "s1").unwrap();
        assert_eq!(transcript.session.id, "s1");
        assert_eq!(transcript.session.title, "hello");
        assert!(!transcript.truncated);
        let shown: Vec<_> = transcript
            .messages
            .iter()
            .map(|m| (m.role.as_str(), m.text.as_str()))
            .collect();
        assert_eq!(
            shown,
            [("user", "hello"), ("assistant", "part one\n\npart two")]
        );
        assert_eq!(transcript.messages[0].at, 1_796_270_015_945);
    }

    #[test]
    fn native_transcript_keeps_newest_200_and_cuts_long_text() {
        let dir = tempfile::tempdir().unwrap();
        let meta = serde_json::json!({});
        let mut records = Vec::new();
        for turn in 0..150 {
            records.push(claude(
                "user",
                format!("question {turn}").into(),
                meta.clone(),
            ));
            let answer = if turn == 149 {
                "é".repeat(MAX_TEXT + 50)
            } else {
                format!("answer {turn}")
            };
            records.push(claude(
                "assistant",
                serde_json::json!([{"type": "text", "text": answer}]),
                meta.clone(),
            ));
        }
        write(&dir.path().join("projects/p/long.jsonl"), &records, 0);
        let transcript =
            filtered_transcript(dir.path(), dir.path(), Format::Claude, "long").unwrap();
        assert!(transcript.truncated);
        assert_eq!(transcript.messages.len(), 200);
        assert_eq!(transcript.messages[0].text, "question 50");
        let last = transcript.messages.last().unwrap();
        assert_eq!(last.text.chars().count(), MAX_TEXT);
        // The listing title still comes from the first message of the file.
        assert_eq!(transcript.session.title, "question 0");
    }

    #[test]
    fn native_transcript_rejects_bad_or_unknown_ids() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("projects/p/ok.jsonl"),
            &[claude("user", "hi".into(), serde_json::json!({}))],
            0,
        );
        for id in ["../p/ok", "p/ok", "", "a b", &"x".repeat(129), "missing"] {
            let error =
                filtered_transcript(dir.path(), dir.path(), Format::Claude, id).unwrap_err();
            assert_eq!(error.to_string(), MISSING, "{id:?}");
            let error = filtered_transcript(dir.path(), dir.path(), Format::Codex, id).unwrap_err();
            assert_eq!(error.to_string(), MISSING, "{id:?}");
        }
        assert!(filtered_transcript(dir.path(), dir.path(), Format::Claude, "ok").is_ok());
    }

    #[test]
    fn native_codex_listing_and_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/12/03");
        let id_a = "01a23b54-acef-7582-9998-c9885b02352d";
        write(
            &day.join(format!("rollout-2026-12-03T17-55-34-{id_a}.jsonl")),
            &[
                codex_meta(id_a),
                codex("developer", "<permissions instructions>"),
                codex("user", "# AGENTS.md instructions for /work"),
                codex("user", "<environment_context>cwd</environment_context>"),
                codex("user", "fix the bug"),
                r#"{"type":"response_item","payload":{"type":"function_call","name":"shell"}}"#
                    .into(),
                codex("assistant", "done"),
            ],
            10,
        );
        // Newer file without an index entry; its name does not carry the id.
        write(
            &dir.path().join("sessions/2026/12/04/rollout-other.jsonl"),
            &[codex_meta("thread-b"), codex("user", "second  session")],
            1,
        );
        // A thread another thread spawned is not a session of its own.
        write(
            &day.join("rollout-sub.jsonl"),
            &[
                serde_json::json!({"type": "session_meta", "payload": {"id": "thread-s", "cwd": std::env::temp_dir(), "source": {"subagent": {"thread_spawn": {}}}}}).to_string(),
                codex("user", "delegated task"),
                codex("assistant", "sub reply"),
            ],
            0,
        );
        // Only injected context: nothing to import.
        write(
            &day.join("rollout-empty.jsonl"),
            &[
                codex_meta("thread-c"),
                codex("user", "<environment_context/>"),
            ],
            0,
        );
        std::fs::write(
            dir.path().join("session_index.jsonl"),
            format!(
                "{}\n{}\n",
                serde_json::json!({"id": id_a, "thread_name": "old name", "updated_at": "x"}),
                serde_json::json!({"id": id_a, "thread_name": "Fix the bug", "updated_at": "y"}),
            ),
        )
        .unwrap();

        let sessions = filtered_list(dir.path(), dir.path(), Format::Codex, 200).unwrap();
        let temp = std::env::temp_dir();
        let shown: Vec<_> = sessions
            .iter()
            .map(|s| (s.id.as_str(), s.title.as_str(), s.cwd.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("thread-b", "second session", temp.to_str().unwrap()),
                (id_a, "Fix the bug", temp.to_str().unwrap()),
            ]
        );

        let transcript = filtered_transcript(dir.path(), dir.path(), Format::Codex, id_a).unwrap();
        assert_eq!(transcript.session.title, "Fix the bug");
        let roles: Vec<_> = transcript
            .messages
            .iter()
            .map(|m| (m.role.as_str(), m.text.as_str()))
            .collect();
        assert_eq!(roles, [("user", "fix the bug"), ("assistant", "done")]);
        // Found by its session_meta id when the file name does not carry it.
        let other = filtered_transcript(dir.path(), dir.path(), Format::Codex, "thread-b").unwrap();
        assert_eq!(other.messages.len(), 1);
        let error =
            filtered_transcript(dir.path(), dir.path(), Format::Codex, "thread-s").unwrap_err();
        assert_eq!(error.to_string(), MISSING);
    }

    #[tokio::test]
    async fn native_sessions_refuse_isolation_and_other_runtimes() {
        let state = tempfile::tempdir().unwrap();
        let error = list(state.path(), Runtime::Gemini, 10).await.unwrap_err();
        assert_eq!(error.to_string(), UNSUPPORTED);
        std::fs::write(
            state.path().join("agent-runtime.json"),
            r#"{"isolate_config":true}"#,
        )
        .unwrap();
        let error = list(state.path(), Runtime::Claude, 10).await.unwrap_err();
        assert_eq!(error.to_string(), ISOLATED);
        let error = transcript(state.path(), Runtime::Codex, "x")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), ISOLATED);
    }

    /// Shape check against this machine's real CLI homes; prints counts only.
    #[tokio::test]
    #[ignore]
    async fn native_sessions_real_homes() {
        let state = tempfile::tempdir().unwrap();
        for runtime in [Runtime::Claude, Runtime::Codex] {
            let started = std::time::Instant::now();
            let sessions = list(state.path(), runtime, 200).await.unwrap();
            let elapsed = started.elapsed().as_millis();
            let titled = sessions.iter().filter(|s| !s.title.is_empty()).count();
            let with_cwd = sessions.iter().filter(|s| !s.cwd.is_empty()).count();
            let sorted = sessions
                .windows(2)
                .all(|w| w[0].updated_at >= w[1].updated_at);
            println!(
                "{runtime:?}: sessions={} titled={titled} with_cwd={with_cwd} newest_first={sorted} list_ms={elapsed}",
                sessions.len()
            );
            if let Some(first) = sessions.first() {
                let transcript = transcript(state.path(), runtime, &first.id).await.unwrap();
                let users = transcript
                    .messages
                    .iter()
                    .filter(|m| m.role == "user")
                    .count();
                let dated = transcript.messages.iter().filter(|m| m.at > 0).count();
                println!(
                    "{runtime:?} newest transcript: messages={} user={users} dated={dated} truncated={}",
                    transcript.messages.len(),
                    transcript.truncated
                );
            }
        }
    }
}
