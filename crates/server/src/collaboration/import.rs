//! Importing work items from Jira and PingCode exports (CSV, Excel, Jira's
//! JSON). Deterministic: columns and values are matched by name in English
//! and Chinese, the caller adjusts what was guessed, and the import runs in
//! one transaction. Each item keeps its original key, so importing the same
//! file again updates the items it made instead of duplicating them.
//!
//! - `POST /work-items-import/preview` (multipart `file`): the parsed table,
//!   the guessed mapping and what an import would do, without writing.
//! - `POST /work-items-import`: imports the rows with the given mapping
//!   (`dry_run` previews again after an adjustment).
use super::api::{KINDS, PRIORITIES, SEVERITIES, container, fits_under, live, record};
use super::model::{self, Status};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        iterations, milestones, users, work_item_imports as imports, work_item_links as links,
        work_items as items, workspace_members, workspaces,
    },
    error::{ApiError, Json, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{Multipart, State},
    http::StatusCode,
};
use chrono::NaiveDate;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter,
    QuerySelect, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_ROWS: usize = 5000;
const MAX_COLUMNS: usize = 500;
pub(crate) const SOURCES: [&str; 3] = ["jira", "pingcode", "csv"];
const UNITS: [&str; 4] = ["seconds", "minutes", "hours", "days"];
const MAX_ESTIMATE: i64 = 100_000;

/// Each importable field and the column names it is recognised by, compared
/// lower-case without spaces or punctuation (see [`norm`]). Earlier names win.
pub(crate) const FIELDS: [(&str, &[&str]); 19] = [
    (
        "key",
        &["issuekey", "key", "编号", "工作项编号", "工作项key"],
    ),
    ("external_id", &["issueid", "工作项id"]),
    (
        "title",
        &[
            "summary",
            "title",
            "标题",
            "工作项标题",
            "名称",
            "主题",
            "概要",
        ],
    ),
    (
        "kind",
        &["issuetype", "type", "类型", "工作项类型", "问题类型"],
    ),
    ("status", &["status", "状态", "工作项状态"]),
    ("priority", &["priority", "优先级"]),
    ("severity", &["severity", "严重程度", "严重级别"]),
    (
        "assignee",
        &["assignee", "负责人", "经办人", "处理人", "指派给"],
    ),
    (
        "parent",
        &[
            "parent",
            "parentkey",
            "parentid",
            "parentissue",
            "父工作项",
            "父工作项编号",
            "父级",
            "父需求",
        ],
    ),
    ("iteration", &["sprint", "迭代", "所属迭代"]),
    (
        "milestone",
        &[
            "fixversions",
            "fixversion",
            "发布版本",
            "里程碑",
            "版本",
            "所属版本",
            "发布",
        ],
    ),
    (
        "start_date",
        &["startdate", "开始日期", "开始时间", "计划开始时间"],
    ),
    (
        "due_date",
        &["duedate", "截止日期", "截止时间", "到期日", "计划完成时间"],
    ),
    ("description", &["description", "描述", "详情"]),
    (
        "estimate",
        &[
            "originalestimate",
            "timeoriginalestimate",
            "storypoints",
            "estimate",
            "预估工时",
            "预计工时",
            "估算工时",
            "故事点",
        ],
    ),
    ("blocks", &["outwardissuelinkblocks", "blocks", "阻塞"]),
    (
        "blocked_by",
        &["inwardissuelinkblocks", "blockedby", "被阻塞"],
    ),
    (
        "relates",
        &["outwardissuelinkrelates", "relates", "关联工作项", "关联"],
    ),
    (
        "duplicates",
        &["outwardissuelinkduplicate", "duplicates", "重复"],
    ),
];

const KIND_WORDS: [(&str, &[&str]); 4] = [
    ("goal", &["goal", "epic", "initiative", "史诗", "目标"]),
    (
        "requirement",
        &[
            "requirement",
            "story",
            "userstory",
            "feature",
            "需求",
            "用户故事",
            "特性",
            "功能",
        ],
    ),
    (
        "task",
        &["task", "subtask", "任务", "子任务", "事务", "子工作项"],
    ),
    (
        "defect",
        &["defect", "bug", "incident", "缺陷", "故障", "bug缺陷"],
    ),
];
const STATUS_WORDS: [(&str, &[&str]); 5] = [
    (
        "todo",
        &[
            "todo",
            "open",
            "backlog",
            "new",
            "reopened",
            "selectedfordevelopment",
            "待办",
            "待处理",
            "新建",
            "新提交",
            "未开始",
            "打开",
            "重新打开",
        ],
    ),
    (
        "in_progress",
        &[
            "inprogress",
            "doing",
            "进行中",
            "处理中",
            "开发中",
            "修复中",
            "实现中",
        ],
    ),
    (
        "review",
        &[
            "review",
            "inreview",
            "codereview",
            "testing",
            "intesting",
            "qa",
            "待验证",
            "验证中",
            "测试中",
            "待测试",
            "评审中",
            "已修复",
        ],
    ),
    (
        "done",
        &[
            "done",
            "completed",
            "complete",
            "resolved",
            "closed",
            "fixed",
            "完成",
            "已完成",
            "已解决",
            "已关闭",
            "关闭",
            "已发布",
            "已上线",
        ],
    ),
    (
        "closed",
        &[
            "wontdo",
            "wontfix",
            "cancelled",
            "canceled",
            "rejected",
            "invalid",
            "已取消",
            "取消",
            "已拒绝",
            "拒绝",
            "不修复",
            "无效",
        ],
    ),
];
const PRIORITY_WORDS: [(&str, &[&str]); 4] = [
    (
        "urgent",
        &[
            "urgent",
            "highest",
            "blocker",
            "critical",
            "最高",
            "紧急",
            "非常紧急",
        ],
    ),
    ("high", &["high", "major", "高", "较高", "重要"]),
    (
        "medium",
        &["medium", "normal", "中", "中等", "普通", "一般"],
    ),
    (
        "low",
        &[
            "low",
            "lowest",
            "minor",
            "trivial",
            "低",
            "较低",
            "最低",
            "不紧急",
        ],
    ),
];
const SEVERITY_WORDS: [(&str, &[&str]); 3] = [
    (
        "critical",
        &["critical", "blocker", "fatal", "致命", "严重", "阻塞"],
    ),
    ("major", &["major", "normal", "主要", "一般"]),
    (
        "minor",
        &["minor", "trivial", "轻微", "次要", "建议", "提示"],
    ),
];

fn unreadable() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.import_unreadable"),
    )
}

fn import_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.import_invalid").with("max", MAX_ROWS.to_string()),
    )
}

// ---------------------------------------------------------------- parsing

/// A file read into a header row and its data rows, all cells trimmed.
#[derive(Debug)]
pub(crate) struct Table {
    pub source: &'static str,
    pub encoding: &'static str,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// Text from UTF-8 (with or without a BOM), UTF-16 with a BOM, or else GBK,
/// which Chinese Excel writes CSV in.
pub(crate) fn decode(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return (String::from_utf8_lossy(rest).into_owned(), "utf-8-bom");
    }
    if bytes.starts_with(b"\xFF\xFE") {
        return (
            encoding_rs::UTF_16LE.decode(bytes).0.into_owned(),
            "utf-16le",
        );
    }
    if bytes.starts_with(b"\xFE\xFF") {
        return (
            encoding_rs::UTF_16BE.decode(bytes).0.into_owned(),
            "utf-16be",
        );
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_owned(), "utf-8"),
        Err(_) => (encoding_rs::GBK.decode(bytes).0.into_owned(), "gbk"),
    }
}

/// Lower-case without spaces and punctuation; Jira's `Custom field (X)` is X.
pub(crate) fn norm(text: &str) -> String {
    let flat: String = text
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !"_-/()（）:：.·'’".contains(*c))
        .collect();
    match flat.strip_prefix("customfield") {
        Some(rest) if !rest.is_empty() => rest.to_owned(),
        _ => flat,
    }
}

pub(crate) fn parse_file(name: &str, bytes: &[u8]) -> Option<Table> {
    let lower = name.to_lowercase();
    let (grid, encoding) = if bytes.starts_with(b"PK") || lower.ends_with(".xlsx") {
        (xlsx(bytes)?, "xlsx")
    } else {
        let (text, encoding) = decode(bytes);
        let json = text
            .trim_start()
            .starts_with(['{', '['])
            .then(|| serde_json::from_str::<Value>(text.trim()).ok())
            .flatten()
            .and_then(|v| jira_json(&v));
        match json {
            Some(grid) => (grid, encoding),
            None => (delimited(&text)?, encoding),
        }
    };
    let (headers, rows) = table(grid)?;
    let source = detect(&headers);
    Some(Table {
        source,
        encoding,
        headers,
        rows,
    })
}

fn detect(headers: &[String]) -> &'static str {
    let names: HashSet<String> = headers.iter().map(|h| norm(h)).collect();
    if ["issuekey", "issuetype", "issueid"]
        .iter()
        .any(|n| names.contains(*n))
    {
        "jira"
    } else if ["标题", "工作项类型", "负责人", "编号", "父工作项"]
        .iter()
        .any(|n| names.contains(*n))
    {
        "pingcode"
    } else {
        "csv"
    }
}

/// The first non-blank row is the header; blank rows are dropped.
fn table(grid: Vec<Vec<String>>) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let mut lines = grid
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|c| c.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|r| r.iter().any(|c| !c.is_empty()));
    let mut headers = lines.next()?;
    while headers.last().is_some_and(String::is_empty) {
        headers.pop();
    }
    if headers.is_empty() || headers.len() > MAX_COLUMNS {
        return None;
    }
    for (i, header) in headers.iter_mut().enumerate() {
        if header.is_empty() {
            *header = format!("#{}", i + 1);
        }
    }
    let rows = lines
        .map(|mut r| {
            r.resize(headers.len(), String::new());
            r
        })
        .collect();
    Some((headers, rows))
}

/// CSV, or tab/semicolon separated, whichever the first line uses most.
fn delimited(text: &str) -> Option<Vec<Vec<String>>> {
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    // Ties go to the comma (the last of equals wins).
    let delimiter = [b';', b'\t', b',']
        .into_iter()
        .max_by_key(|d| first.bytes().filter(|b| b == d).count())?;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let mut grid = Vec::new();
    for record in reader.records() {
        grid.push(record.ok()?.iter().map(str::to_owned).collect());
    }
    Some(grid)
}

/// The first sheet of a workbook.
fn xlsx(bytes: &[u8]) -> Option<Vec<Vec<String>>> {
    use calamine::{Data, Reader, Xlsx};
    let mut book: Xlsx<_> = Xlsx::new(std::io::Cursor::new(bytes)).ok()?;
    let name = book.sheet_names().first()?.clone();
    let range = book.worksheet_range(&name).ok()?;
    let cell = |value: &Data| match value {
        Data::DateTime(d) => excel_day(d.as_f64()).unwrap_or_default(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        other => other.to_string(),
    };
    Some(
        range
            .rows()
            .map(|row| row.iter().map(cell).collect())
            .collect(),
    )
}

/// An Excel serial date (days since 1899-12-30) as `YYYY-MM-DD`.
fn excel_day(serial: f64) -> Option<String> {
    let epoch = NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let days = serial.floor();
    if !(0.0..=2_958_465.0).contains(&days) {
        return None;
    }
    let day = epoch.checked_add_days(chrono::Days::new(days as u64))?;
    Some(day.format("%Y-%m-%d").to_string())
}

/// Jira's REST search result (`{"issues": [...]}` or a bare array) as the
/// columns of its CSV export, so the same names match.
fn jira_json(value: &Value) -> Option<Vec<Vec<String>>> {
    let issues = value.get("issues").unwrap_or(value).as_array()?;
    if issues
        .iter()
        .any(|i| !i.is_object() || i.get("fields").is_none())
    {
        return None;
    }
    let headers = [
        "Issue key",
        "Issue id",
        "Summary",
        "Issue Type",
        "Status",
        "Priority",
        "Assignee",
        "Parent",
        "Sprint",
        "Fix Version/s",
        "Due date",
        "Description",
        "Original Estimate",
        "Outward issue link (Blocks)",
        "Inward issue link (Blocks)",
        "Outward issue link (Relates)",
        "Outward issue link (Duplicate)",
    ];
    let text = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let mut grid = vec![headers.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>()];
    for issue in issues {
        let f = &issue["fields"];
        let person = &f["assignee"];
        let assignee = [&person["emailAddress"], &person["displayName"]]
            .into_iter()
            .map(text)
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        // Sprints live in a custom field: objects with a name and a board.
        let sprint = f
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| k.starts_with("customfield_"))
            .filter_map(|(_, v)| v.as_array())
            .flatten()
            .filter(|s| s.get("boardId").is_some())
            .map(|s| text(&s["name"]))
            .last()
            .unwrap_or_default();
        let mut links: [Vec<String>; 4] = Default::default();
        for link in f["issuelinks"].as_array().into_iter().flatten() {
            let kind = norm(&text(&link["type"]["name"]));
            let outward = text(&link["outwardIssue"]["key"]);
            let inward = text(&link["inwardIssue"]["key"]);
            match kind.as_str() {
                "blocks" if !outward.is_empty() => links[0].push(outward),
                "blocks" if !inward.is_empty() => links[1].push(inward),
                "relates" => {
                    links[2].extend([outward, inward].into_iter().filter(|k| !k.is_empty()))
                }
                "duplicate" | "duplicates" if !outward.is_empty() => links[3].push(outward),
                _ => {}
            }
        }
        let description = match &f["description"] {
            Value::String(s) => s.clone(),
            other => adf_text(other).trim().to_owned(),
        };
        let mut row = vec![
            text(&issue["key"]),
            text(&issue["id"]),
            text(&f["summary"]),
            text(&f["issuetype"]["name"]),
            text(&f["status"]["name"]),
            text(&f["priority"]["name"]),
            assignee,
            text(&f["parent"]["key"]),
            sprint,
            f["fixVersions"]
                .as_array()
                .and_then(|v| v.first())
                .map(|v| text(&v["name"]))
                .unwrap_or_default(),
            text(&f["duedate"]),
            description,
            text(&f["timeoriginalestimate"]),
        ];
        row.extend(links.iter().map(|l| l.join(", ")));
        grid.push(row);
    }
    Some(grid)
}

/// The text of an Atlassian document, one line per block.
fn adf_text(node: &Value) -> String {
    let mut out = node["text"].as_str().unwrap_or_default().to_owned();
    for child in node["content"].as_array().into_iter().flatten() {
        out.push_str(&adf_text(child));
    }
    if matches!(
        node["type"].as_str(),
        Some("paragraph" | "heading" | "listItem" | "codeBlock")
    ) {
        out.push('\n');
    }
    out
}

/// `YYYY-MM-DD` from the date formats exports use (time of day ignored).
pub(crate) fn parse_day(raw: &str) -> Option<String> {
    let first = raw
        .trim()
        .split(|c: char| c.is_whitespace() || c == 'T')
        .next()
        .unwrap_or("");
    for format in [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%Y.%m.%d",
        "%Y年%m月%d日",
        "%d/%b/%y",
        "%d/%b/%Y",
        "%d-%b-%Y",
        "%d-%b-%y",
    ] {
        if let Ok(day) = NaiveDate::parse_from_str(first, format) {
            return Some(day.format("%Y-%m-%d").to_string());
        }
    }
    None
}

/// Minutes from a bare number in `unit`, or from `1w 2d 3h 30m` / `8小时`
/// (a day is 8 hours, a week 5 days).
pub(crate) fn parse_minutes(raw: &str, unit: &str) -> Option<i64> {
    let text = raw.trim().to_lowercase();
    if let Ok(n) = text.parse::<f64>() {
        let factor = match unit {
            "seconds" => 1.0 / 60.0,
            "minutes" => 1.0,
            "days" => 480.0,
            _ => 60.0,
        };
        return (n.is_finite() && n >= 0.0).then(|| (n * factor).round() as i64);
    }
    let (mut total, mut number, mut any) = (0.0_f64, String::new(), false);
    for c in text.chars() {
        if c.is_ascii_digit() || c == '.' {
            number.push(c);
            continue;
        }
        let factor = match c {
            'w' | '周' => 2400.0,
            'd' | '天' | '日' => 480.0,
            'h' | '时' => 60.0,
            'm' | '分' => 1.0,
            _ if c.is_whitespace() || "小个钟s".contains(c) => continue,
            _ => return None,
        };
        if number.is_empty() {
            continue;
        }
        total += number.parse::<f64>().ok()? * factor;
        number.clear();
        any = true;
    }
    (any && number.is_empty()).then(|| total.round() as i64)
}

pub(crate) fn guess_mapping(headers: &[String]) -> BTreeMap<String, String> {
    let names: Vec<String> = headers.iter().map(|h| norm(h)).collect();
    let mut out = BTreeMap::new();
    for (field, synonyms) in FIELDS {
        if let Some(i) = synonyms
            .iter()
            .find_map(|s| names.iter().position(|n| n == s))
        {
            out.insert(field.to_owned(), headers[i].clone());
        }
    }
    out
}

/// Jira's original estimate is in seconds; other columns are read as hours.
fn guess_unit(header: Option<&String>) -> &'static str {
    match header.map(|h| norm(h)).as_deref() {
        Some("originalestimate" | "timeoriginalestimate") => "seconds",
        _ => "hours",
    }
}

/// Our value for a source value, when one of its known names matches.
pub(crate) fn guess_value(field: &str, raw: &str) -> Option<&'static str> {
    let words: &[(&str, &[&str])] = match field {
        "kind" => &KIND_WORDS,
        "status" => &STATUS_WORDS,
        "priority" => &PRIORITY_WORDS,
        "severity" => &SEVERITY_WORDS,
        _ => return None,
    };
    let n = norm(raw);
    words
        .iter()
        .find(|(target, names)| norm(target) == n || names.contains(&n.as_str()))
        .map(|(target, _)| *target)
}

fn fallback(field: &str) -> &'static str {
    match field {
        "kind" => "task",
        "status" => "todo",
        "priority" => "medium",
        _ => "major",
    }
}

// ---------------------------------------------------------------- endpoints

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ValueMaps {
    #[serde(default)]
    kind: HashMap<String, String>,
    #[serde(default)]
    status: HashMap<String, String>,
    #[serde(default)]
    priority: HashMap<String, String>,
    #[serde(default)]
    severity: HashMap<String, String>,
    /// Source name → member user id, "" for unassigned.
    #[serde(default)]
    assignee: HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportBody {
    /// `jira`, `pingcode` or `csv`: whose keys these are.
    source: String,
    /// Stable identifier of the exporting instance. Empty selects the legacy import records.
    #[serde(default)]
    source_instance: String,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    /// Field → column name; omitted to use the guess, "" leaves a field out.
    #[serde(default)]
    mapping: Option<BTreeMap<String, String>>,
    /// Corrections of the guessed values.
    #[serde(default)]
    values: ValueMaps,
    /// What a bare estimate number counts: seconds, minutes, hours or days.
    #[serde(default)]
    estimate_unit: Option<String>,
    /// Creates iterations and milestones that do not exist yet, by name.
    #[serde(default)]
    create_plans: bool,
    /// Reports what would happen without writing anything.
    #[serde(default)]
    dry_run: bool,
}

/// `POST /work-items-import/preview` (multipart `file`): reads a Jira or
/// PingCode export and returns its rows, the guessed mapping and what
/// importing it would do. Nothing is written.
pub async fn preview(
    State(s): State<AppState>,
    scope: Scope,
    mut data: Multipart,
) -> Result<Json<Value>> {
    scope.require("collaboration.create")?;
    let field = data
        .next_field()
        .await
        .map_err(|_| unreadable())?
        .ok_or_else(unreadable)?;
    if field.name() != Some("file") {
        return Err(unreadable());
    }
    let name = field.file_name().unwrap_or("").to_owned();
    let bytes = field.bytes().await.map_err(|_| unreadable())?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(import_invalid());
    }
    let table = tokio::task::spawn_blocking(move || parse_file(&name, &bytes))
        .await
        .map_err(|_| unreadable())?
        .ok_or_else(unreadable)?;
    if table.rows.len() > MAX_ROWS {
        return Err(import_invalid());
    }
    let body = ImportBody {
        source: table.source.to_owned(),
        source_instance: String::new(),
        headers: table.headers,
        rows: table.rows,
        mapping: None,
        values: ValueMaps::default(),
        estimate_unit: None,
        create_plans: true,
        dry_run: true,
    };
    let mut out = run(&s, &scope, &body).await?;
    out["encoding"] = json!(table.encoding);
    out["headers"] = json!(body.headers);
    out["rows"] = json!(body.rows);
    Ok(Json(out))
}

/// `POST /work-items-import`: imports parsed rows (from the preview, or any
/// table) in one transaction: creates items, updates those imported before
/// under the same key, keeps the parent/child tree and blocks/relates/
/// duplicates links, and reports each row as created, updated or skipped.
pub async fn import(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<ImportBody>,
) -> Result<Json<Value>> {
    Ok(Json(run(&s, &scope, &body).await?))
}

// ---------------------------------------------------------------- import

/// A row's cells by field: every column mapped to it (Jira repeats columns).
struct Cells<'a> {
    columns: &'a HashMap<&'static str, Vec<usize>>,
    row: &'a [String],
}

impl<'a> Cells<'a> {
    fn all(&self, field: &str) -> Vec<&'a str> {
        self.columns
            .get(field)
            .into_iter()
            .flatten()
            .filter_map(|i| self.row.get(*i))
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .collect()
    }
    fn first(&self, field: &str) -> Option<&'a str> {
        self.all(field).into_iter().next()
    }
    fn mapped(&self, field: &str) -> bool {
        self.columns.contains_key(field)
    }
}

/// Keys listed in a link cell.
fn keys(cell: &str) -> impl Iterator<Item = &str> {
    cell.split([',', ';', '，', '；', ' ', '\n', '\t'])
        .map(str::trim)
        .filter(|k| !k.is_empty())
}

struct Member {
    id: i64,
    name: String,
    email: String,
}

fn match_member<'a>(members: &'a [Member], raw: &str) -> Option<&'a Member> {
    let raw = raw.trim().to_lowercase();
    // `Name <mail>` and `Name(mail)` carry the address.
    let inner = raw
        .split(['<', '(', '（'])
        .nth(1)
        .map(|t| t.trim_end_matches(['>', ')', '）']).trim().to_owned());
    let outer = raw.split(['<', '(', '（']).next().unwrap_or("").trim();
    members.iter().find(|m| {
        let (name, email) = (m.name.to_lowercase(), m.email.to_lowercase());
        raw == name
            || raw == email
            || inner.as_deref() == Some(email.as_str())
            || (!outer.is_empty() && outer == name)
    })
}

fn note(code: &str, value: &str) -> Value {
    if value.is_empty() {
        json!({"code": code})
    } else {
        json!({"code": code, "value": value})
    }
}

/// What a row asks for; `None` where its column is not mapped or unusable.
#[derive(Default)]
struct Wanted {
    kind: Option<String>,
    title: String,
    description: Option<String>,
    status: Option<Status>,
    priority: Option<String>,
    severity: Option<String>,
    /// Member user id, 0 for unassigned.
    assignee: Option<i64>,
    start_date: Option<String>,
    due_date: Option<String>,
    estimate: Option<i32>,
    iteration: Option<String>,
    milestone: Option<String>,
}

enum Action {
    Create,
    Update(Box<items::Model>),
    Skip(&'static str),
}

struct Planned {
    line: usize,
    key: String,
    external_id: String,
    action: Action,
    id: i64,
    wanted: Wanted,
    notes: Vec<Value>,
    item: Option<items::Model>,
}

#[derive(Clone)]
struct ValueRow {
    value: String,
    count: usize,
    target: String,
    known: bool,
}

async fn run(s: &AppState, scope: &Scope, body: &ImportBody) -> Result<Value> {
    let source_instance = body.source_instance.trim().to_ascii_lowercase();
    if source_instance.len() > 128 || source_instance.chars().any(char::is_control) {
        return Err(import_invalid());
    }
    scope.require("collaboration.create")?;
    if !SOURCES.contains(&body.source.as_str())
        || body.headers.is_empty()
        || body.headers.len() > MAX_COLUMNS
        || body.rows.len() > MAX_ROWS
    {
        return Err(import_invalid());
    }
    let mapping = match &body.mapping {
        Some(m) => m
            .iter()
            .filter(|(_, header)| !header.is_empty())
            .map(|(f, h)| (f.clone(), h.clone()))
            .collect(),
        None => guess_mapping(&body.headers),
    };
    let mut columns: HashMap<&'static str, Vec<usize>> = HashMap::new();
    for (field, header) in &mapping {
        let field = FIELDS
            .iter()
            .map(|(f, _)| *f)
            .find(|f| f == field)
            .ok_or_else(import_invalid)?;
        let found: Vec<usize> = body
            .headers
            .iter()
            .enumerate()
            .filter(|(_, h)| *h == header)
            .map(|(i, _)| i)
            .collect();
        if found.is_empty() {
            return Err(import_invalid());
        }
        columns.insert(field, found);
    }
    let unit = match &body.estimate_unit {
        Some(u) if UNITS.contains(&u.as_str()) => u.as_str(),
        Some(_) => return Err(import_invalid()),
        None => guess_unit(mapping.get("estimate")),
    };
    let ws = scope.workspace_id;
    let by = i64::from(scope.user.id);
    let may_update = scope.require("collaboration.update").is_ok();

    // Members a source name can match.
    let member_ids: Vec<i64> = workspace_members::Entity::find()
        .filter(workspace_members::Column::WorkspaceId.eq(ws))
        .filter(workspace_members::Column::State.eq("active"))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|m| m.user_id)
        .collect();
    let members: Vec<Member> = users::Entity::find()
        .filter(users::Column::Id.is_in(member_ids))
        .filter(users::Column::Active.eq(1))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|u| Member {
            id: u.id,
            name: u.name,
            email: u.email,
        })
        .collect();

    // Distinct source values with the guess, then the caller's corrections.
    let rows: Vec<Cells> = body
        .rows
        .iter()
        .map(|row| Cells {
            columns: &columns,
            row,
        })
        .collect();
    let mut values: BTreeMap<&str, Vec<ValueRow>> = BTreeMap::new();
    for field in ["kind", "status", "priority", "severity", "assignee"] {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for row in &rows {
            if let Some(v) = row.first(field) {
                *counts.entry(v.to_owned()).or_default() += 1;
            }
        }
        let overrides = match field {
            "kind" => &body.values.kind,
            "status" => &body.values.status,
            "priority" => &body.values.priority,
            "severity" => &body.values.severity,
            _ => &body.values.assignee,
        };
        let mut list = Vec::new();
        for (value, count) in counts {
            let (guess, known) = if field == "assignee" {
                match match_member(&members, &value) {
                    Some(m) => (m.id.to_string(), true),
                    None => (String::new(), false),
                }
            } else {
                match guess_value(field, &value) {
                    Some(t) => (t.to_owned(), true),
                    None => (fallback(field).to_owned(), false),
                }
            };
            let target = match overrides.get(&value) {
                Some(t) => {
                    let ok = match field {
                        "kind" => KINDS.contains(&t.as_str()),
                        "status" => Status::from_input(t).is_some(),
                        "priority" => PRIORITIES.contains(&t.as_str()),
                        "severity" => SEVERITIES.contains(&t.as_str()),
                        _ => t.is_empty() || members.iter().any(|m| m.id.to_string() == *t),
                    };
                    if !ok {
                        return Err(import_invalid());
                    }
                    t.clone()
                }
                None => guess,
            };
            list.push(ValueRow {
                value,
                count,
                target,
                known,
            });
        }
        list.sort_by(|a, b| b.count.cmp(&a.count).then(a.value.cmp(&b.value)));
        values.insert(field, list);
    }
    let target = |field: &str, raw: &str| -> String {
        values[field]
            .iter()
            .find(|v| v.value == raw)
            .map(|v| v.target.clone())
            .unwrap_or_default()
    };

    let tx = crate::variables::transaction(s, ws).await?;
    let all = live(ws).all(&tx).await?;
    let by_id: HashMap<i64, items::Model> = all.iter().map(|r| (r.id, r.clone())).collect();
    let known: HashMap<String, imports::Model> = imports::Entity::find()
        .filter(imports::Column::WorkspaceId.eq(ws))
        .filter(imports::Column::Source.eq(body.source.as_str()))
        .filter(imports::Column::SourceInstance.eq(&source_instance))
        .all(&tx)
        .await?
        .into_iter()
        .map(|m| (m.external_key.to_lowercase(), m))
        .collect();

    // Pass 1: what each row asks for and whether it creates or updates.
    let mut planned: Vec<Planned> = Vec::new();
    let mut seen_keys = HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        let line = index + 2;
        let key: String = row.first("key").unwrap_or("").chars().take(128).collect();
        let mut notes = Vec::new();
        let mut wanted = Wanted::default();
        let title = row.first("title").unwrap_or("");
        wanted.title = title.chars().take(200).collect();
        let action = if title.is_empty() {
            Action::Skip("title_missing")
        } else if !key.is_empty() && !seen_keys.insert(key.to_lowercase()) {
            Action::Skip("duplicate_key")
        } else {
            match known
                .get(&key.to_lowercase())
                .and_then(|m| by_id.get(&m.work_item_id))
            {
                Some(_) if !may_update => Action::Skip("no_update_permission"),
                Some(item) => Action::Update(Box::new(item.clone())),
                None => Action::Create,
            }
        };
        if !matches!(action, Action::Skip(_)) {
            if key.is_empty() && row.mapped("key") {
                notes.push(note("no_key", ""));
            }
            if title.chars().count() > 200 {
                notes.push(note("title_truncated", ""));
            }
            if row.mapped("description") {
                let text = row.all("description").join("\n\n");
                if text.chars().count() > 100_000 {
                    notes.push(note("description_truncated", ""));
                }
                wanted.description = Some(text.chars().take(100_000).collect());
            }
            if let Some(v) = row.first("kind") {
                wanted.kind = Some(target("kind", v));
            }
            if let Some(v) = row.first("status") {
                wanted.status = Status::from_input(&target("status", v));
            }
            if let Some(v) = row.first("priority") {
                wanted.priority = Some(target("priority", v));
            }
            if let Some(v) = row.first("severity") {
                wanted.severity = Some(target("severity", v));
            }
            if row.mapped("assignee") {
                wanted.assignee = Some(match row.first("assignee") {
                    None => 0,
                    Some(v) => {
                        let id = target("assignee", v);
                        if id.is_empty() {
                            notes.push(note("assignee_unmatched", v));
                        }
                        id.parse().unwrap_or(0)
                    }
                });
            }
            for field in ["start_date", "due_date"] {
                if !row.mapped(field) {
                    continue;
                }
                let day = match row.first(field) {
                    None => Some(String::new()),
                    Some(v) => {
                        let day = parse_day(v);
                        if day.is_none() {
                            notes.push(note("date_invalid", v));
                        }
                        day
                    }
                };
                if field == "start_date" {
                    wanted.start_date = day;
                } else {
                    wanted.due_date = day;
                }
            }
            if row.mapped("estimate") {
                wanted.estimate = match row.first("estimate") {
                    None => Some(0),
                    Some(v) => match parse_minutes(v, unit) {
                        Some(m) if m <= MAX_ESTIMATE => Some(m as i32),
                        _ => {
                            notes.push(note("estimate_invalid", v));
                            None
                        }
                    },
                };
            }
            // A carried-over issue lists every sprint; the last is current.
            if row.mapped("iteration") {
                wanted.iteration = Some(
                    row.all("iteration")
                        .last()
                        .map(|v| v.chars().take(200).collect())
                        .unwrap_or_default(),
                );
            }
            if row.mapped("milestone") {
                wanted.milestone = Some(
                    row.first("milestone")
                        .map(|v| v.chars().take(200).collect())
                        .unwrap_or_default(),
                );
            }
        }
        let id = match &action {
            Action::Create => i64::from(s.next_id()?),
            Action::Update(item) => item.id,
            Action::Skip(_) => 0,
        };
        planned.push(Planned {
            line,
            key,
            external_id: row.first("external_id").unwrap_or("").to_owned(),
            action,
            id,
            wanted,
            notes,
            item: None,
        });
    }

    // Pass 2: each item's fields, with the rules of its kind.
    let mut tree: HashMap<i64, (String, i64)> = all
        .iter()
        .map(|r| (r.id, (r.kind.clone(), r.parent_id)))
        .collect();
    let now = db::now();
    for p in planned.iter_mut() {
        let base = match &p.action {
            Action::Skip(_) => continue,
            Action::Update(item) => (**item).clone(),
            Action::Create => blank(p.id, ws, now, by),
        };
        let w = &p.wanted;
        let mut next = base.clone();
        let mut kind = w.kind.clone().unwrap_or_else(|| next.kind.clone());
        if matches!(p.action, Action::Update(_)) && kind != next.kind {
            // Its current sub-items must still fit under the new kind.
            let fits = tree
                .iter()
                .filter(|(_, (_, parent))| *parent == next.id)
                .all(|(_, (k, _))| fits_under(k, &kind))
                && tree
                    .get(&next.parent_id)
                    .is_none_or(|(up, _)| fits_under(&kind, up));
            if !fits {
                p.notes.push(note("kind_kept", &kind));
                kind = next.kind.clone();
            }
        }
        next.kind = kind;
        next.title = w.title.clone();
        if let Some(v) = &w.description {
            next.description = v.clone();
        }
        if let Some(v) = &w.priority {
            next.priority = v.clone();
        }
        next.severity = if next.kind == "defect" {
            w.severity
                .clone()
                .or_else(|| (!next.severity.is_empty()).then(|| next.severity.clone()))
                .unwrap_or_else(|| "major".into())
        } else {
            String::new()
        };
        if let Some(v) = w.assignee {
            (next.assignee_kind, next.assignee_id) = if v == 0 {
                (String::new(), 0)
            } else {
                ("user".into(), v)
            };
        }
        if let Some(v) = &w.start_date {
            next.start_date = v.clone();
        }
        if let Some(v) = &w.due_date {
            if *v != next.due_date {
                next.api_token_origin = i64::from(crate::members::ownership::via_token());
            }
            next.due_date = v.clone();
        }
        if !next.start_date.is_empty()
            && !next.due_date.is_empty()
            && next.start_date > next.due_date
        {
            p.notes.push(note("start_after_due", &next.start_date));
            next.start_date.clear();
        }
        if let Some(v) = w.estimate {
            next.estimate_minutes = v;
        }
        if container(&next.kind) {
            if next.estimate_minutes > 0 {
                p.notes.push(note("estimate_ignored", ""));
            }
            next.estimate_minutes = 0;
            next.iteration_id = 0;
            if w.iteration.as_deref().is_some_and(|v| !v.is_empty()) {
                p.notes.push(note(
                    "iteration_ignored",
                    w.iteration.as_deref().unwrap_or(""),
                ));
            }
        } else {
            next.milestone_id = 0;
            if w.milestone.as_deref().is_some_and(|v| !v.is_empty()) {
                p.notes.push(note(
                    "milestone_ignored",
                    w.milestone.as_deref().unwrap_or(""),
                ));
            }
        }
        if let Some(status) = w.status {
            next.status = status.as_str().to_owned();
        }
        tree.insert(next.id, (next.kind.clone(), next.parent_id));
        p.item = Some(next);
    }

    // Pass 3: iterations and milestones by name, made when asked to.
    let tz = workspaces::Entity::find_by_id(i64::from(ws))
        .one(&tx)
        .await?
        .and_then(|w| w.timezone)
        .unwrap_or_else(|| "UTC".to_owned());
    let mut iteration_ids: HashMap<String, i64> = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(ws))
        .filter(iterations::Column::DeletedAt.eq(0))
        .all(&tx)
        .await?
        .into_iter()
        .map(|i| (i.name.to_lowercase(), i.id))
        .collect();
    let mut milestone_ids: HashMap<String, i64> = milestones::Entity::find()
        .filter(milestones::Column::WorkspaceId.eq(ws))
        .filter(milestones::Column::DeletedAt.eq(0))
        .all(&tx)
        .await?
        .into_iter()
        .map(|m| (m.name.to_lowercase(), m.id))
        .collect();
    let mut plans_made = Vec::new();
    for p in planned.iter_mut() {
        let Some(item) = p.item.as_mut() else {
            continue;
        };
        let leaf = !container(&item.kind);
        let name = if leaf {
            p.wanted.iteration.clone()
        } else {
            p.wanted.milestone.clone()
        };
        let Some(name) = name else { continue };
        if name.is_empty() {
            if leaf {
                item.iteration_id = 0;
            } else {
                item.milestone_id = 0;
            }
            continue;
        }
        let ids = if leaf {
            &mut iteration_ids
        } else {
            &mut milestone_ids
        };
        let id = match ids.get(&name.to_lowercase()) {
            Some(id) => *id,
            None if body.create_plans => {
                let id = i64::from(s.next_id()?);
                ids.insert(name.to_lowercase(), id);
                plans_made.push((leaf, name.clone(), id));
                id
            }
            None => {
                p.notes.push(note("plan_missing", &name));
                continue;
            }
        };
        if leaf {
            item.iteration_id = id;
        } else {
            item.milestone_id = id;
        }
    }
    let mut plans_report = Vec::new();
    for (leaf, name, id) in &plans_made {
        if *leaf {
            // An iteration needs both ends: the span of its items' dates,
            // or two weeks from today.
            let days: Vec<&String> = planned
                .iter()
                .filter_map(|p| p.item.as_ref())
                .filter(|i| i.iteration_id == *id)
                .flat_map(|i| [&i.start_date, &i.due_date])
                .filter(|d| !d.is_empty())
                .collect();
            let assumed = days.is_empty();
            let (start, due) = match (days.iter().min(), days.iter().max()) {
                (Some(a), Some(b)) => ((*a).clone(), (*b).clone()),
                _ => {
                    let today = model::date_in(&tz, now);
                    (
                        today.format("%Y-%m-%d").to_string(),
                        (today + chrono::Days::new(13))
                            .format("%Y-%m-%d")
                            .to_string(),
                    )
                }
            };
            iterations::Entity::insert(
                iterations::Model {
                    id: *id,
                    workspace_id: i64::from(ws),
                    name: name.clone(),
                    version: String::new(),
                    description: String::new(),
                    status: "planned".into(),
                    start_date: start.clone(),
                    due_date: due.clone(),
                    milestone_id: 0,
                    created_at: now,
                    created_by: by,
                    updated_at: now,
                    updated_by: by,
                    deleted_at: 0,
                    deleted_by: 0,
                }
                .into_active_model(),
            )
            .exec(&tx)
            .await?;
            plans_report.push(json!({"kind": "iteration", "id": Id::from(*id), "name": name, "start_date": start, "due_date": due, "dates_assumed": assumed}));
        } else {
            milestones::Entity::insert(
                milestones::Model {
                    id: *id,
                    workspace_id: i64::from(ws),
                    name: name.clone(),
                    version: String::new(),
                    description: String::new(),
                    status: "planned".into(),
                    start_date: String::new(),
                    due_date: String::new(),
                    release_notes: None,
                    created_at: now,
                    created_by: by,
                    updated_at: now,
                    updated_by: by,
                    deleted_at: 0,
                    deleted_by: 0,
                }
                .into_active_model(),
            )
            .exec(&tx)
            .await?;
            plans_report.push(json!({"kind": "milestone", "id": Id::from(*id), "name": name}));
        }
    }

    // Keys and source ids resolve to items in this file or imported before.
    let mut by_key: HashMap<String, i64> = known
        .iter()
        .filter(|(_, m)| by_id.contains_key(&m.work_item_id))
        .map(|(k, m)| (k.clone(), m.work_item_id))
        .collect();
    let mut by_external: HashMap<String, i64> = HashMap::new();
    for p in planned.iter().filter(|p| p.item.is_some()) {
        if !p.key.is_empty() {
            by_key.insert(p.key.to_lowercase(), p.id);
        }
        if !p.external_id.is_empty() {
            by_external.insert(p.external_id.clone(), p.id);
        }
    }
    let resolve = |raw: &str| -> Option<i64> {
        by_key
            .get(&raw.trim().to_lowercase())
            .or_else(|| by_external.get(raw.trim()))
            .copied()
    };

    // Pass 4: the tree, in file order. A parent that does not fit is left out.
    for (p, row) in planned.iter_mut().zip(&rows) {
        let Some(item) = p.item.as_mut() else {
            continue;
        };
        if !row.mapped("parent") {
            continue;
        }
        let raw = row.first("parent").unwrap_or("");
        let parent = if raw.is_empty() {
            0
        } else {
            match resolve(raw) {
                None => {
                    p.notes.push(note("parent_missing", raw));
                    continue;
                }
                Some(parent) => parent,
            }
        };
        if parent != 0 {
            let fits = tree
                .get(&parent)
                .is_some_and(|(kind, _)| fits_under(&item.kind, kind));
            let mut cursor = parent;
            let mut seen = HashSet::new();
            let mut cycle = false;
            while cursor != 0 {
                if cursor == item.id || !seen.insert(cursor) {
                    cycle = true;
                    break;
                }
                cursor = tree.get(&cursor).map_or(0, |(_, up)| *up);
            }
            if !fits || cycle {
                p.notes.push(note("parent_invalid", raw));
                continue;
            }
        }
        item.parent_id = parent;
        tree.insert(item.id, (item.kind.clone(), parent));
    }

    // Pass 5: write the items.
    // Numbers are never reused: deleted items keep theirs.
    let mut number: i64 = items::Entity::find()
        .select_only()
        .column_as(items::Column::Number.max(), "number")
        .filter(items::Column::WorkspaceId.eq(ws))
        .into_tuple::<Option<i64>>()
        .one(&tx)
        .await?
        .flatten()
        .unwrap_or(0);
    let (mut created, mut updated, mut skipped) = (0, 0, 0);
    for p in planned.iter_mut() {
        let Some(mut next) = p.item.take() else {
            skipped += 1;
            continue;
        };
        let status = Status::parse(&next.status);
        // A configured workflow places the item on its status of that category.
        next.stage = super::schemes::stage_for(&tx, ws, &next.kind, status).await?;
        match &p.action {
            Action::Create => {
                number += 1;
                next.number = number;
                next.rank = super::rank::append(&tx, ws, status).await?;
                if status.finished() {
                    (next.closed_at, next.closed_by) = (now, by);
                }
                insert(&tx, &next).await?;
                record(
                    s,
                    &tx,
                    &next,
                    "created",
                    json!({"number": next.number, "kind": next.kind, "title": next.title, "source": body.source, "key": p.key}),
                    by,
                )
                .await?;
                created += 1;
            }
            Action::Update(before) => {
                let before = (**before).clone();
                let moved = before.status != next.status;
                if !moved {
                    next.stage = before.stage.clone();
                }
                if moved {
                    next.rank = super::rank::append(&tx, ws, status).await?;
                    (next.closed_at, next.closed_by) =
                        if status.finished() { (now, by) } else { (0, 0) };
                }
                let reassigned = (&before.assignee_kind, before.assignee_id)
                    != (&next.assignee_kind, next.assignee_id);
                if reassigned {
                    next.conversation_id = 0;
                }
                if next != before {
                    next.updated_at = now;
                    next.updated_by = by;
                    let mut active = ActiveModelTrait::reset_all(next.clone().into_active_model());
                    for column in [items::Column::Id, items::Column::WorkspaceId] {
                        ActiveModelTrait::not_set(&mut active, column);
                    }
                    items::Entity::update_many()
                        .set(active)
                        .filter(items::Column::Id.eq(next.id))
                        .filter(items::Column::WorkspaceId.eq(ws))
                        .exec(&tx)
                        .await?;
                    let detail = changes(&before, &next, &body.source, &p.key);
                    record(s, &tx, &next, "updated", detail, by).await?;
                    if moved {
                        record(
                            s,
                            &tx,
                            &next,
                            "status",
                            json!({"before": before.status, "after": next.status}),
                            by,
                        )
                        .await?;
                    }
                    if reassigned {
                        record(
                            s,
                            &tx,
                            &next,
                            "assigned",
                            json!({
                                "assignee_kind": {"before": before.assignee_kind, "after": next.assignee_kind},
                                "assignee_id": {"before": Id::from(before.assignee_id), "after": Id::from(next.assignee_id)},
                                "conversation_id": Id::from(before.conversation_id),
                            }),
                            by,
                        )
                        .await?;
                    }
                }
                updated += 1;
            }
            Action::Skip(_) => {}
        }
        p.item = Some(next);
    }

    // Pass 6: links, once per pair and kind, never a blocking loop.
    let existing = links::Entity::find()
        .filter(links::Column::WorkspaceId.eq(ws))
        .all(&tx)
        .await?;
    let mut pairs: HashSet<(String, i64, i64)> = existing
        .iter()
        .map(|l| (l.kind.clone(), l.source_id, l.target_id))
        .collect();
    let mut blocking: HashMap<i64, Vec<i64>> = HashMap::new();
    for l in existing.iter().filter(|l| l.kind == "blocks") {
        blocking.entry(l.source_id).or_default().push(l.target_id);
    }
    let items_now = planned
        .iter()
        .filter_map(|p| p.item.clone())
        .map(|i| (i.id, i));
    // This import's version of an item wins over the one read before it.
    let items_now: HashMap<i64, items::Model> =
        by_id.clone().into_iter().chain(items_now).collect();
    let mut linked = 0;
    for (p, row) in planned.iter_mut().zip(&rows) {
        let Some(me) = p.item.clone() else { continue };
        for (field, kind) in [
            ("blocks", "blocks"),
            ("blocked_by", "blocks"),
            ("relates", "relates"),
            ("duplicates", "duplicates"),
        ] {
            for cell in row.all(field) {
                for key in keys(cell) {
                    let Some(other) = resolve(key).and_then(|id| items_now.get(&id)) else {
                        p.notes.push(note("link_missing", key));
                        continue;
                    };
                    let (source, target) = if field == "blocked_by" {
                        (other, &me)
                    } else {
                        (&me, other)
                    };
                    if source.id == target.id {
                        p.notes.push(note("link_invalid", key));
                        continue;
                    }
                    let exists = pairs.contains(&(kind.to_owned(), source.id, target.id))
                        || (kind == "relates"
                            && pairs.contains(&(kind.to_owned(), target.id, source.id)));
                    if exists {
                        continue;
                    }
                    if kind == "blocks" && reaches(&blocking, target.id, source.id) {
                        p.notes.push(note("link_invalid", key));
                        continue;
                    }
                    links::Entity::insert(links::ActiveModel {
                        id: Set(i64::from(s.next_id()?)),
                        workspace_id: Set(i64::from(ws)),
                        source_id: Set(source.id),
                        target_id: Set(target.id),
                        kind: Set(kind.to_owned()),
                        created_at: Set(now),
                        created_by: Set(by),
                    })
                    .exec(&tx)
                    .await?;
                    for (a, b, direction) in
                        [(source, target, "outgoing"), (target, source, "incoming")]
                    {
                        record(s, &tx, a, "linked", json!({"kind": kind, "direction": direction, "number": b.number, "title": b.title}), by).await?;
                    }
                    pairs.insert((kind.to_owned(), source.id, target.id));
                    if kind == "blocks" {
                        blocking.entry(source.id).or_default().push(target.id);
                    }
                    linked += 1;
                }
            }
        }
    }

    // Pass 7: remember where each item came from.
    for p in planned
        .iter()
        .filter(|p| p.item.is_some() && !p.key.is_empty())
    {
        match known.get(&p.key.to_lowercase()) {
            Some(m) if m.work_item_id == p.id => {}
            Some(m) => {
                let mut active = m.clone().into_active_model();
                active.work_item_id = Set(p.id);
                active.updated_at = Set(now);
                active.updated_by = Set(by);
                active.update(&tx).await?;
            }
            None => {
                imports::Entity::insert(imports::ActiveModel {
                    id: Set(i64::from(s.next_id()?)),
                    workspace_id: Set(i64::from(ws)),
                    source: Set(body.source.clone()),
                    source_instance: Set(source_instance.clone()),
                    external_key: Set(p.key.clone()),
                    work_item_id: Set(p.id),
                    created_at: Set(now),
                    created_by: Set(by),
                    updated_at: Set(now),
                    updated_by: Set(by),
                })
                .exec(&tx)
                .await?;
            }
        }
    }
    if body.dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }

    let report_rows: Vec<Value> = planned
        .iter()
        .map(|p| {
            let (action, reason) = match &p.action {
                Action::Create => ("create", None),
                Action::Update(_) => ("update", None),
                Action::Skip(reason) => ("skip", Some(*reason)),
            };
            json!({
                "line": p.line, "key": p.key, "title": p.wanted.title, "action": action, "reason": reason,
                "id": p.item.as_ref().map(|i| Id::from(i.id)),
                "number": p.item.as_ref().map(|i| i.number),
                "kind": p.item.as_ref().map(|i| i.kind.clone()),
                "notes": p.notes,
            })
        })
        .collect();
    let values: serde_json::Map<String, Value> = values
        .into_iter()
        .map(|(field, list)| {
            let list: Vec<Value> = list
                .into_iter()
                .map(|v| {
                    let name = (field == "assignee")
                        .then(|| members.iter().find(|m| m.id.to_string() == v.target))
                        .flatten()
                        .map(|m| m.name.clone());
                    json!({"value": v.value, "count": v.count, "target": v.target, "known": v.known, "name": name})
                })
                .collect();
            (field.to_owned(), json!(list))
        })
        .collect();
    Ok(json!({
        "source": body.source,
        "mapping": mapping,
        "estimate_unit": unit,
        "create_plans": body.create_plans,
        "dry_run": body.dry_run,
        "values": values,
        "report": {
            "created": created, "updated": updated, "skipped": skipped,
            "links": linked, "plans": plans_report, "rows": report_rows,
        },
    }))
}

/// Whether `from` already (transitively) blocks `to`.
fn reaches(next: &HashMap<i64, Vec<i64>>, from: i64, to: i64) -> bool {
    let (mut seen, mut stack) = (HashSet::new(), vec![from]);
    while let Some(at) = stack.pop() {
        if at == to {
            return true;
        }
        if seen.insert(at) {
            stack.extend(next.get(&at).into_iter().flatten().copied());
        }
    }
    false
}

/// A new item's defaults before the row's fields apply.
fn blank(id: i64, ws: Id, now: i64, by: i64) -> items::Model {
    items::Model {
        id,
        workspace_id: i64::from(ws),
        number: 0,
        kind: "task".into(),
        parent_id: 0,
        title: String::new(),
        description: String::new(),
        status: Status::Todo.as_str().into(),
        stage: String::new(),
        priority: "medium".into(),
        severity: String::new(),
        assignee_kind: String::new(),
        assignee_id: 0,
        start_date: String::new(),
        due_date: String::new(),
        api_token_origin: 0,
        estimate_minutes: 0,
        blocked_reason: String::new(),
        conversation_id: 0,
        rank: String::new(),
        iteration_id: 0,
        milestone_id: 0,
        attention: String::new(),
        attention_note: String::new(),
        attention_at: 0,
        attention_agent_id: 0,
        origin_conversation_id: 0,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        closed_at: 0,
        closed_by: 0,
        deleted_at: 0,
        deleted_by: 0,
    }
}

async fn insert(conn: &impl ConnectionTrait, row: &items::Model) -> Result<()> {
    items::Entity::insert(row.clone().into_active_model())
        .exec(conn)
        .await?;
    Ok(())
}

/// The `updated` event's detail, like a manual edit's.
fn changes(before: &items::Model, after: &items::Model, source: &str, key: &str) -> Value {
    let mut out = serde_json::Map::new();
    let mut change = |name: &str, a: Value, b: Value| {
        if a != b {
            out.insert(name.to_owned(), json!({"before": a, "after": b}));
        }
    };
    change("kind", json!(before.kind), json!(after.kind));
    change(
        "parent_id",
        json!(Id::from(before.parent_id)),
        json!(Id::from(after.parent_id)),
    );
    change("title", json!(before.title), json!(after.title));
    change("priority", json!(before.priority), json!(after.priority));
    change("severity", json!(before.severity), json!(after.severity));
    change(
        "start_date",
        json!(before.start_date),
        json!(after.start_date),
    );
    change("due_date", json!(before.due_date), json!(after.due_date));
    change(
        "iteration_id",
        json!(Id::from(before.iteration_id)),
        json!(Id::from(after.iteration_id)),
    );
    change(
        "milestone_id",
        json!(Id::from(before.milestone_id)),
        json!(Id::from(after.milestone_id)),
    );
    change(
        "estimate_minutes",
        json!(before.estimate_minutes),
        json!(after.estimate_minutes),
    );
    if before.description != after.description {
        out.insert("description".into(), json!({"changed": true}));
    }
    out.insert("source".into(), json!(source));
    out.insert("key".into(), json!(key));
    Value::Object(out)
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
