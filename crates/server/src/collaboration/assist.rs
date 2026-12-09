//! Helpers for running the work, each a deterministic draft a person reviews
//! or a task handed to an Agent that writes its result back through the API:
//! breaking a goal or requirement down into children, triaging open defects,
//! and a standup digest of what moved and what is stuck.
use super::api::{self, Ctx, container, live};
use super::links::similarity;
use super::model::{self, Blocked, Status};
use super::planning::{live_iteration, plan_invalid};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::work_items as items,
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use chrono::{NaiveDate, TimeZone};
use sea_orm::{ColumnTrait, QueryFilter};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Proposals one breakdown offers or creates at most.
const MAX_CHILDREN: usize = 50;
/// The longest description a proposal carries from its source lines.
const MAX_PROPOSAL_TEXT: usize = 2000;
/// Rows the triage queue shows at most, oldest first.
const MAX_TRIAGE: usize = 100;
/// How alike a fixed defect's title must be to count its fixer as experienced.
const SIMILAR_FIX: f64 = 0.4;
/// How alike an open item's title must be to suggest it as the duplicate.
const SIMILAR_DUPLICATE: f64 = 0.5;
const DAY_MS: i64 = 86_400_000;

fn say(key: &str, values: &[(&str, String)]) -> String {
    let mut message = Message::new(format!("collaboration.{key}"));
    for (name, value) in values {
        message = message.with(*name, value.clone());
    }
    crate::i18n::render(crate::i18n::current_locale(), &message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBody {
    agent_id: Id,
    #[serde(default)]
    note: String,
}

/// Creates a task for the Agent with this brief and starts it at once, like
/// release notes do. The Agent writes back through the API under its own
/// permissions.
async fn hand_over(
    s: AppState,
    scope: Scope,
    workspace: String,
    body: &AgentBody,
    title: String,
    mut description: String,
) -> Result<Json<Value>> {
    if !body.note.trim().is_empty() {
        description.push_str("\n\n");
        description.push_str(body.note.trim());
    }
    let input: api::Body = serde_json::from_value(json!({
        "kind": "task",
        "title": title.chars().take(200).collect::<String>(),
        "description": description.chars().take(100_000).collect::<String>(),
        "assignee_kind": "agent",
        "assignee_id": body.agent_id,
    }))
    .map_err(|_| api::invalid())?;
    let (_, Json(item)) = api::create(State(s.clone()), scope.clone(), Json(input)).await?;
    let item_id: Id = serde_json::from_value(item["id"].clone()).map_err(|_| api::invalid())?;
    let started = super::agent::execute(
        State(s),
        scope,
        Path((workspace, item_id)),
        Json(serde_json::from_value(json!({})).map_err(|_| api::invalid())?),
    )
    .await?;
    Ok(Json(json!({ "item": item, "run": started.0 })))
}

/// Handing work to an Agent creates a task and runs a conversation.
fn may_hand_over(scope: &Scope, body: &AgentBody) -> Result<()> {
    scope.require("collaboration.update")?;
    scope.require("collaboration.create")?;
    scope.require("conversations.run")?;
    if body.note.chars().count() > 2000 {
        return Err(api::invalid());
    }
    Ok(())
}

fn number_title(row: &items::Model) -> String {
    format!("#{} {}", row.number, row.title.trim())
}

// ---------------------------------------------------------------- breakdown

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Proposal {
    pub title: String,
    pub description: String,
}

/// What an item breaks down into: goals into requirements, requirements into tasks.
pub(crate) fn child_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "goal" => Some("requirement"),
        "requirement" => Some("task"),
        _ => None,
    }
}

/// Width of a line's indentation, a tab counting as four spaces.
fn indent(line: &str) -> usize {
    line.chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// The text of a list item (`-`, `*`, `+`, `1.` or `1)`), without its marker.
fn bullet(line: &str) -> Option<&str> {
    let t = line.trim_start();
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(marker) {
            return Some(rest);
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits) {
        let rest = &t[digits..];
        for marker in [". ", ") ", "、", "．"] {
            if let Some(rest) = rest.strip_prefix(marker) {
                return Some(rest);
            }
        }
    }
    None
}

/// A Markdown heading's level and text.
fn heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let level = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    t[level..]
        .strip_prefix(' ')
        .map(|rest| (level, rest.trim_end_matches('#')))
}

/// Plain text of one line: no task box, emphasis, code ticks or link targets.
fn clean(text: &str) -> String {
    let mut t = text.trim();
    for task in ["[ ] ", "[x] ", "[X] "] {
        if let Some(rest) = t.strip_prefix(task) {
            t = rest;
        }
    }
    let mut out = String::new();
    let mut rest = t;
    // `[label](target)` keeps its label.
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    let out = out.replace("**", "").replace("__", "").replace('`', "");
    out.trim()
        .trim_end_matches([':', '：'])
        .trim()
        .chars()
        .take(200)
        .collect()
}

fn push_line(description: &mut String, line: &str) {
    let text = match bullet(line) {
        Some(rest) => format!("- {}", clean(rest)),
        None => clean(heading(line).map_or(line, |(_, text)| text)),
    };
    if text.is_empty() || text == "-" {
        return;
    }
    if !description.is_empty() {
        description.push('\n');
    }
    description.push_str(&text);
}

/// Children proposed from a description. List items at the outermost level
/// become children, with the lines nested under them as their description.
/// Without a list, headings do: those of the shallowest level used at least
/// twice (or all of them), each with the text under it. Code blocks are
/// skipped, titles repeat at most once, and at most 50 come back.
pub(crate) fn proposals(description: &str) -> Vec<Proposal> {
    let mut fenced = false;
    let lines: Vec<&str> = description
        .lines()
        .filter(|line| {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                return false;
            }
            !fenced
        })
        .collect();
    let mut out: Vec<Proposal> = Vec::new();
    let top = lines
        .iter()
        .filter(|l| bullet(l).is_some())
        .map(|l| indent(l))
        .min();
    if let Some(top) = top {
        let mut open = false;
        for line in &lines {
            if line.trim().is_empty() {
                continue;
            }
            if heading(line).is_some() {
                open = false;
                continue;
            }
            match bullet(line) {
                Some(rest) if indent(line) <= top => {
                    out.push(Proposal {
                        title: clean(rest),
                        description: String::new(),
                    });
                    open = true;
                }
                _ if open && indent(line) > top => {
                    if let Some(last) = out.last_mut() {
                        push_line(&mut last.description, line);
                    }
                }
                _ => open = false,
            }
        }
    } else {
        let levels: Vec<usize> = lines
            .iter()
            .filter_map(|l| heading(l))
            .map(|h| h.0)
            .collect();
        let level = (1..=6)
            .find(|n| levels.iter().filter(|l| *l == n).count() >= 2)
            .or_else(|| levels.iter().min().copied());
        if let Some(level) = level {
            let mut open = false;
            for line in &lines {
                match heading(line) {
                    Some((n, text)) if n == level => {
                        out.push(Proposal {
                            title: clean(text),
                            description: String::new(),
                        });
                        open = true;
                    }
                    Some((n, _)) if n < level => open = false,
                    _ if open => {
                        if let Some(last) = out.last_mut() {
                            push_line(&mut last.description, line);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let mut seen = HashSet::new();
    out.into_iter()
        .filter(|p| !p.title.is_empty() && seen.insert(p.title.to_lowercase()))
        .map(|p| Proposal {
            description: p.description.chars().take(MAX_PROPOSAL_TEXT).collect(),
            ..p
        })
        .take(MAX_CHILDREN)
        .collect()
}

async fn breakable(s: &AppState, scope: &Scope, id: Id) -> Result<(items::Model, &'static str)> {
    let row = api::find(&s.db, scope.workspace_id, id).await?;
    let kind = child_kind(&row.kind).ok_or_else(api::invalid)?;
    Ok((row, kind))
}

/// `GET /{ws}/work-items/{id}/breakdown` — children proposed from a goal's or
/// requirement's description; those titled like an existing child are marked.
pub async fn breakdown_draft(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let (row, kind) = breakable(&s, &scope, id).await?;
    let existing: HashSet<String> = live(scope.workspace_id)
        .filter(items::Column::ParentId.eq(row.id))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|c| c.title.trim().to_lowercase())
        .collect();
    let out: Vec<Value> = proposals(&row.description)
        .into_iter()
        .map(|p| {
            let exists = existing.contains(&p.title.to_lowercase());
            json!({"title": p.title, "description": p.description, "exists": exists})
        })
        .collect();
    Ok(Json(json!({ "kind": kind, "items": out })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildInput {
    title: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreakdownBody {
    items: Vec<ChildInput>,
}

/// `POST /{ws}/work-items/{id}/breakdown` — creates the chosen children
/// (1–50, titles 1–200 characters) under the item, in order: requirements
/// under a goal, tasks under a requirement.
pub async fn break_down(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<BreakdownBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    let (row, kind) = breakable(&s, &scope, id).await?;
    let valid = (1..=MAX_CHILDREN).contains(&body.items.len())
        && body.items.iter().all(|c| {
            (1..=200).contains(&c.title.trim().chars().count())
                && c.description.chars().count() <= 100_000
        });
    if !valid {
        return Err(api::invalid());
    }
    let mut created = Vec::new();
    for child in body.items {
        let input: api::Body = serde_json::from_value(json!({
            "kind": kind,
            "parent_id": Id::from(row.id),
            "title": child.title.trim(),
            "description": child.description,
        }))
        .map_err(|_| api::invalid())?;
        let (_, Json(item)) = api::create(State(s.clone()), scope.clone(), Json(input)).await?;
        created.push(item);
    }
    Ok((StatusCode::CREATED, Json(json!({ "items": created }))))
}

/// `POST /{ws}/work-items/{id}/breakdown/agent` — a task for an Agent to
/// break the item down itself, creating the children through the API.
pub async fn breakdown_by_agent(
    State(s): State<AppState>,
    scope: Scope,
    Path((workspace, id)): Path<(String, Id)>,
    Json(body): Json<AgentBody>,
) -> Result<Json<Value>> {
    may_hand_over(&scope, &body)?;
    let (row, kind) = breakable(&s, &scope, id).await?;
    let draft: String = proposals(&row.description)
        .iter()
        .map(|p| format!("- {}\n", p.title))
        .collect();
    let draft = if draft.is_empty() {
        say("assist.breakdown.noDraft", &[])
    } else {
        draft
    };
    let title = say(
        "assist.breakdown.taskTitle",
        &[("name", number_title(&row))],
    );
    let description = say(
        "assist.breakdown.taskBody",
        &[
            ("name", number_title(&row)),
            ("kind", kind.to_owned()),
            ("parent", Id::from(row.id).to_string()),
            (
                "description",
                row.description.chars().take(20_000).collect(),
            ),
            ("draft", draft),
        ],
    );
    hand_over(s, scope, workspace, &body, title, description).await
}

// ---------------------------------------------------------------- triage

const CRITICAL_WORDS: &[&str] = &[
    "crash",
    "data loss",
    "lost data",
    "loses data",
    "corrupt",
    "security",
    "vulnerab",
    "exploit",
    "leak",
    "崩溃",
    "崩潰",
    "闪退",
    "閃退",
    "数据丢失",
    "資料遺失",
    "丢失数据",
    "丢数据",
    "安全",
    "漏洞",
    "泄露",
    "洩漏",
    "泄漏",
];
const MAJOR_WORDS: &[&str] = &[
    "error",
    "fail",
    "broken",
    "cannot",
    "can't",
    "unable",
    "wrong",
    "incorrect",
    "not work",
    "timeout",
    "报错",
    "錯誤",
    "错误",
    "失败",
    "失敗",
    "无法",
    "無法",
    "不能",
    "异常",
    "異常",
    "超时",
    "逾時",
];

/// Severity and priority from the words of a defect's title and description:
/// crashes, data loss and security are critical and high, failures and errors
/// major and medium, anything else minor and low.
pub(crate) fn suggest_severity(title: &str, description: &str) -> (&'static str, &'static str) {
    let text = format!("{title}\n{description}").to_lowercase();
    if CRITICAL_WORDS.iter().any(|w| text.contains(w)) {
        ("critical", "high")
    } else if MAJOR_WORDS.iter().any(|w| text.contains(w)) {
        ("major", "medium")
    } else {
        ("minor", "low")
    }
}

/// Who should take a defect: whoever finished the most defects with similar
/// titles (the latest fix breaks a tie), else the assignee of the nearest
/// requirement above it.
pub(crate) fn suggest_assignee(
    defect: &items::Model,
    all: &[items::Model],
) -> Option<((String, i64), &'static str)> {
    let mut fixers: HashMap<(String, i64), (usize, i64)> = HashMap::new();
    for done in all.iter().filter(|r| {
        r.kind == "defect"
            && r.id != defect.id
            && r.assignee_id != 0
            && Status::parse(&r.status) == Status::Done
    }) {
        if similarity(&defect.title, &done.title) >= SIMILAR_FIX {
            let entry = fixers
                .entry((done.assignee_kind.clone(), done.assignee_id))
                .or_default();
            entry.0 += 1;
            entry.1 = entry.1.max(done.closed_at);
        }
    }
    if let Some((who, _)) = fixers.into_iter().max_by_key(|(_, v)| *v) {
        return Some((who, "similar"));
    }
    let by_id: HashMap<i64, &items::Model> = all.iter().map(|r| (r.id, r)).collect();
    let mut cursor = defect.parent_id;
    let mut seen = HashSet::new();
    while cursor != 0 && seen.insert(cursor) {
        let parent = by_id.get(&cursor)?;
        if parent.kind == "requirement" && parent.assignee_id != 0 {
            return Some(((parent.assignee_kind.clone(), parent.assignee_id), "parent"));
        }
        cursor = parent.parent_id;
    }
    None
}

/// Open defects nobody has triaged: no assignee, severity or priority.
pub(crate) fn untriaged(row: &items::Model) -> bool {
    row.kind == "defect"
        && !Status::parse(&row.status).finished()
        && (row.assignee_kind.is_empty()
            || row.assignee_id == 0
            || row.severity.is_empty()
            || row.priority.is_empty())
}

struct Triage {
    row: items::Model,
    severity: &'static str,
    priority: &'static str,
    assignee: Option<((String, i64), &'static str)>,
    duplicate: Option<(items::Model, f64)>,
}

/// The queue, how its items read, and the suggested assignees by (kind, id).
type Queue = (Vec<Triage>, Ctx, HashMap<(String, i64), Value>);

async fn triage_queue(s: &AppState, workspace: Id) -> Result<Queue> {
    let all = live(workspace).all(&s.db).await?;
    let mut queue: Vec<&items::Model> = all.iter().filter(|r| untriaged(r)).collect();
    queue.sort_by_key(|r| r.number);
    queue.truncate(MAX_TRIAGE);
    let ids: Vec<i64> = queue.iter().map(|r| r.id).collect();
    // Pairs already linked as duplicates are not suggested again.
    let linked: HashSet<(i64, i64)> = super::links::touching(&s.db, workspace, &ids)
        .await?
        .into_iter()
        .filter(|l| l.kind == "duplicates")
        .flat_map(|l| [(l.source_id, l.target_id), (l.target_id, l.source_id)])
        .collect();
    let open: Vec<&items::Model> = all
        .iter()
        .filter(|r| !Status::parse(&r.status).finished())
        .collect();
    let rows: Vec<Triage> = queue
        .into_iter()
        .map(|row| {
            let (severity, priority) = suggest_severity(&row.title, &row.description);
            let duplicate = open
                .iter()
                .filter(|o| {
                    o.kind == "defect" && o.id != row.id && !linked.contains(&(row.id, o.id))
                })
                .map(|o| (similarity(&row.title, &o.title), *o))
                .filter(|(score, _)| *score >= SIMILAR_DUPLICATE)
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.number.cmp(&a.1.number)))
                .map(|(score, o)| (o.clone(), score));
            Triage {
                row: row.clone(),
                severity,
                priority,
                assignee: suggest_assignee(row, &all),
                duplicate,
            }
        })
        .collect();
    let shown: Vec<items::Model> = rows.iter().map(|t| t.row.clone()).collect();
    let extra: Vec<(String, i64)> = rows
        .iter()
        .filter_map(|t| t.assignee.as_ref().map(|(who, _)| who.clone()))
        .collect();
    let ctx = Ctx::load(&s.db, workspace, &shown).await?;
    let names = api::assignees(&s.db, workspace, &[], &extra).await?;
    Ok((rows, ctx, names))
}

/// `GET /{ws}/defect-triage` — open defects without an assignee, severity or
/// priority (oldest first, at most 100), each with a suggested severity and
/// priority from its words, a likely duplicate among open defects, and who
/// should take it.
pub async fn triage(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let (rows, ctx, names) = triage_queue(&s, scope.workspace_id).await?;
    let out: Vec<Value> = rows
        .iter()
        .map(|t| {
            json!({
                "item": ctx.json(&t.row),
                "suggestion": {
                    "severity": t.severity,
                    "priority": t.priority,
                    "assignee": t.assignee.as_ref().and_then(|(who, _)| names.get(who)),
                    "assignee_reason": t.assignee.as_ref().map(|(_, why)| *why),
                    "duplicate": t.duplicate.as_ref().map(|(o, score)| json!({
                        "id": Id::from(o.id), "number": o.number, "kind": o.kind,
                        "title": o.title, "status": o.status,
                        "score": (score * 100.0).round() as i64,
                    })),
                },
            })
        })
        .collect();
    Ok(Json(json!({ "items": out })))
}

/// `POST /{ws}/defect-triage/agent` — the queue, with its suggestions, as a
/// task for an Agent to triage through the API.
pub async fn triage_by_agent(
    State(s): State<AppState>,
    scope: Scope,
    Path(workspace): Path<String>,
    Json(body): Json<AgentBody>,
) -> Result<Json<Value>> {
    may_hand_over(&scope, &body)?;
    let (rows, _, names) = triage_queue(&s, scope.workspace_id).await?;
    if rows.is_empty() {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("collaboration.assist.triage.empty"),
        ));
    }
    let mut queue = String::new();
    for t in &rows {
        let assignee = t
            .assignee
            .as_ref()
            .map(|((kind, id), _)| {
                let name = names
                    .get(&(kind.clone(), *id))
                    .and_then(|v| v["name"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                format!("{name} ({kind}:{})", Id::from(*id))
            })
            .unwrap_or_else(|| "-".into());
        let duplicate = t
            .duplicate
            .as_ref()
            .map(|(o, _)| format!("#{} {} (id {})", o.number, o.title, Id::from(o.id)))
            .unwrap_or_else(|| "-".into());
        queue.push_str(&say(
            "assist.triage.line",
            &[
                ("name", number_title(&t.row)),
                ("id", Id::from(t.row.id).to_string()),
                ("severity", t.severity.to_owned()),
                ("priority", t.priority.to_owned()),
                ("assignee", assignee),
                ("duplicate", duplicate),
            ],
        ));
        queue.push('\n');
    }
    let title = say(
        "assist.triage.taskTitle",
        &[("count", rows.len().to_string())],
    );
    let description = say("assist.triage.taskBody", &[("queue", queue)]);
    hand_over(s, scope, workspace, &body, title, description).await
}

// ---------------------------------------------------------------- standup

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct StandupParams {
    /// One iteration's work; the whole workspace when left out.
    #[serde(default)]
    iteration_id: Option<Id>,
    /// Finished work counts from the start of this many days ago (1–14, default 1: since yesterday).
    #[serde(default)]
    days: Option<i64>,
    /// Work in progress is stale after this many days without an update (1–30, default 3).
    #[serde(default)]
    stale_days: Option<i64>,
}

impl StandupParams {
    fn checked(&self) -> Result<(i64, i64)> {
        let days = self.days.unwrap_or(1);
        let stale = self.stale_days.unwrap_or(3);
        if !(1..=14).contains(&days) || !(1..=30).contains(&stale) {
            return Err(api::invalid());
        }
        Ok((days, stale))
    }
}

/// One line of the digest, with what makes it notable.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub number: i64,
    pub title: String,
    pub assignee: String,
    pub status: Status,
    pub due: String,
    pub updated_at: i64,
    pub closed_at: i64,
    pub blocked: Option<Blocked>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Digest {
    pub done: Vec<Entry>,
    pub in_progress: Vec<Entry>,
    pub stale: Vec<Entry>,
    pub blocked: Vec<Entry>,
    pub overdue: Vec<Entry>,
}

/// Sorts work into the digest: done since `since`; in progress or review and
/// updated lately, or not since `stale_before`; blocked; overdue. Blocked
/// work leaves the in-progress lists; overdue repeats what it overlaps.
pub(crate) fn digest(entries: Vec<Entry>, today: &str, since: i64, stale_before: i64) -> Digest {
    let mut out = Digest::default();
    for e in entries {
        if model::overdue(e.status, &e.due, today) {
            out.overdue.push(e.clone());
        }
        if e.blocked.is_some() {
            out.blocked.push(e);
        } else if e.status == Status::Done && e.closed_at >= since {
            out.done.push(e);
        } else if matches!(e.status, Status::InProgress | Status::Review) {
            if e.updated_at < stale_before {
                out.stale.push(e);
            } else {
                out.in_progress.push(e);
            }
        }
    }
    out.done.sort_by_key(|e| e.closed_at);
    out.stale.sort_by_key(|e| e.updated_at);
    out.overdue.sort_by(|a, b| a.due.cmp(&b.due));
    out
}

fn start_of(tz: &str, day: NaiveDate) -> i64 {
    let midnight = day.and_hms_opt(0, 0, 0).unwrap_or_default();
    let local = match tz.parse::<chrono_tz::Tz>() {
        Ok(zone) => zone
            .from_local_datetime(&midnight)
            .earliest()
            .map(|t| t.timestamp_millis()),
        Err(_) => None,
    };
    local.unwrap_or_else(|| midnight.and_utc().timestamp_millis())
}

/// The digest as Markdown, in the reader's language.
pub(crate) fn digest_markdown(
    d: &Digest,
    scope_name: &str,
    today: &str,
    since: &str,
    stale_days: i64,
    now: i64,
) -> String {
    let line = |e: &Entry, extra: String| {
        let who = if e.assignee.is_empty() {
            String::new()
        } else {
            format!(" — {}", e.assignee)
        };
        format!("- #{} {}{}{}\n", e.number, e.title.trim(), who, extra)
    };
    let mut out = say(
        "assist.standup.heading",
        &[
            ("scope", scope_name.to_owned()),
            ("today", today.to_owned()),
        ],
    );
    out.push('\n');
    let sections: [(&str, &Vec<Entry>, Vec<(&str, String)>); 5] = [
        ("done", &d.done, vec![("since", since.to_owned())]),
        ("in_progress", &d.in_progress, vec![]),
        ("stale", &d.stale, vec![("days", stale_days.to_string())]),
        ("blocked", &d.blocked, vec![]),
        ("overdue", &d.overdue, vec![]),
    ];
    for (key, list, mut values) in sections {
        values.push(("count", list.len().to_string()));
        out.push_str(&format!(
            "\n## {}\n\n",
            say(&format!("assist.standup.{key}"), &values)
        ));
        if list.is_empty() {
            out.push_str(&format!("- {}\n", say("assist.standup.none", &[])));
        }
        for e in list {
            let extra = match key {
                "stale" => say(
                    "assist.standup.idle",
                    &[("days", ((now - e.updated_at) / DAY_MS).to_string())],
                ),
                "blocked" => {
                    let reason = match &e.blocked {
                        Some(Blocked::Manual(reason)) => reason.clone(),
                        Some(other) => say(&format!("assist.standup.why.{}", other.kind()), &[]),
                        None => String::new(),
                    };
                    format!(": {reason}")
                }
                "overdue" => say("assist.standup.due", &[("date", e.due.clone())]),
                _ => String::new(),
            };
            out.push_str(&line(e, extra));
        }
    }
    out
}

async fn standup_text(
    s: &AppState,
    scope: &Scope,
    params: &StandupParams,
    now: i64,
) -> Result<(String, Digest)> {
    let (days, stale_days) = params.checked()?;
    let iteration = match params.iteration_id.map(i64::from).filter(|id| *id != 0) {
        Some(id) => Some(
            live_iteration(&s.db, scope.workspace_id, id)
                .await?
                .ok_or_else(plan_invalid)?,
        ),
        None => None,
    };
    let rows: Vec<items::Model> = live(scope.workspace_id)
        .all(&s.db)
        .await?
        .into_iter()
        .filter(|r| {
            !container(&r.kind) && iteration.as_ref().is_none_or(|i| r.iteration_id == i.id)
        })
        .collect();
    let ctx = Ctx::load_at(&s.db, scope.workspace_id, &rows, now).await?;
    let today = model::parse_date(&ctx.today).unwrap_or_default();
    let since_day = today - chrono::Duration::days(days);
    let since = start_of(&ctx.timezone, since_day);
    let entries = rows
        .iter()
        .map(|r| Entry {
            number: r.number,
            title: r.title.clone(),
            assignee: ctx
                .assignee(&r.assignee_kind, r.assignee_id)
                .and_then(|v| v["name"].as_str().map(str::to_owned))
                .unwrap_or_default(),
            status: Status::parse(&r.status),
            due: r.due_date.clone(),
            updated_at: r.updated_at,
            closed_at: r.closed_at,
            blocked: ctx.blocked(r),
        })
        .collect();
    let d = digest(entries, &ctx.today, since, now - stale_days * DAY_MS);
    let name = iteration
        .map(|i| i.name)
        .unwrap_or_else(|| say("assist.standup.workspace", &[]));
    let markdown = digest_markdown(
        &d,
        &name,
        &ctx.today,
        &since_day.format("%Y-%m-%d").to_string(),
        stale_days,
        now,
    );
    Ok((markdown, d))
}

/// `GET /{ws}/work-items-standup` — the standup digest of tasks and defects
/// (one iteration's, or all): done since yesterday (or `days` ago), in
/// progress, stale, blocked with reasons and overdue, as Markdown.
pub async fn standup(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<StandupParams>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let (markdown, d) = standup_text(&s, &scope, &params, db::now()).await?;
    Ok(Json(json!({
        "markdown": markdown,
        "counts": {
            "done": d.done.len(), "in_progress": d.in_progress.len(), "stale": d.stale.len(),
            "blocked": d.blocked.len(), "overdue": d.overdue.len(),
        },
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandupAgentBody {
    agent_id: Id,
    #[serde(default)]
    note: String,
    #[serde(default)]
    iteration_id: Option<Id>,
    #[serde(default)]
    days: Option<i64>,
    #[serde(default)]
    stale_days: Option<i64>,
}

/// `POST /{ws}/work-items-standup/agent` — a task for an Agent to write the
/// standup as a short narrative from the digest.
pub async fn standup_by_agent(
    State(s): State<AppState>,
    scope: Scope,
    Path(workspace): Path<String>,
    Json(body): Json<StandupAgentBody>,
) -> Result<Json<Value>> {
    let agent = AgentBody {
        agent_id: body.agent_id,
        note: body.note,
    };
    may_hand_over(&scope, &agent)?;
    let params = StandupParams {
        iteration_id: body.iteration_id,
        days: body.days,
        stale_days: body.stale_days,
    };
    let now = db::now();
    let (markdown, _) = standup_text(&s, &scope, &params, now).await?;
    let title = say("assist.standup.taskTitle", &[]);
    let description = say("assist.standup.taskBody", &[("digest", markdown)]);
    hand_over(s, scope, workspace, &agent, title, description).await
}
