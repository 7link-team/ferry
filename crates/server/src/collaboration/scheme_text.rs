//! Drafts a field set or a workflow from one sentence, by rules.
//!
//! `draft` is the only entry point and its result is only a draft: the
//! settings endpoint runs it through the same checks as a save, and the
//! person edits and confirms it before anything is stored. A model-backed
//! drafter can replace the rules behind `draft` without touching callers.
//!
//! Fields: `Customer (text, required, max 100), Budget (number), Launch
//! (date), Region: APAC/EMEA, Tags (multi: a/b), Reviewer (user)`.
//! Workflow: `Backlog -> Dev -> QA -> Done; QA -> Dev; any -> Cancelled`.
//! Chinese punctuation and keywords work too (`客户（文本，必填，最多50字）`,
//! `待办 → 开发中 → 测试 → 完成；任意 → 已取消`).
use super::schemes::{DEFAULT_TEXT, FieldDef, MAX_TEXT, Stage, Transition, Workflow};
use std::collections::HashSet;

pub enum Draft {
    Fields(Vec<FieldDef>),
    Workflow(Workflow),
}

pub fn draft(target: &str, text: &str) -> Option<Draft> {
    match target {
        "fields" => fields(text).map(Draft::Fields),
        "workflow" => workflow(text).map(Draft::Workflow),
        _ => None,
    }
}

const OPEN: [char; 4] = ['(', '（', '[', '【'];
const CLOSE: [char; 4] = [')', '）', ']', '】'];

/// Splits on `separators` outside brackets.
fn split_top(text: &str, separators: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in text.chars() {
        if OPEN.contains(&c) {
            depth += 1;
        } else if CLOSE.contains(&c) {
            depth = depth.saturating_sub(1);
        }
        if depth == 0 && separators.contains(&c) {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    out.push(current);
    out.into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Text outside brackets, and the bracketed parts joined.
fn brackets(text: &str) -> (String, String) {
    let mut outside = String::new();
    let mut inside = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        if OPEN.contains(&c) {
            if depth == 0 && !inside.is_empty() {
                inside.push(',');
            }
            depth += 1;
        } else if CLOSE.contains(&c) {
            depth = depth.saturating_sub(1);
        } else if depth > 0 {
            inside.push(c);
        } else {
            outside.push(c);
        }
    }
    (outside.trim().to_owned(), inside.trim().to_owned())
}

fn clean_name(name: &str) -> String {
    let name = name
        .trim()
        .trim_start_matches(['-', '*', '•', '·'])
        .trim()
        .trim_matches(['"', '\'', '“', '”', '‘', '’', '「', '」', '`', '.', '。'])
        .trim();
    name.chars().take(60).collect()
}

/// Drops "Fields:" / "工作流：" style lead-ins.
fn strip_lead(text: &str, words: &[&str]) -> String {
    let text = text.trim().trim_end_matches(['.', '。']);
    if let Some(i) = text.find([':', '：']) {
        let head = text[..i].to_lowercase();
        let plain = !head.contains([',', '，', '(', '（', '-', '>', '→']);
        if plain && words.iter().any(|w| head.contains(w)) {
            let colon = text[i..].chars().next().map_or(1, char::len_utf8);
            return text[i + colon..].trim().to_owned();
        }
    }
    text.to_owned()
}

fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.contains(w))
}

/// A stable key from a name: ascii words joined by `_`, or `{fallback}_{n}`.
fn key_of(name: &str, fallback: &str, n: usize, taken: &mut HashSet<String>) -> String {
    let mut key = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            key.push(c);
        } else if !key.ends_with('_') && !key.is_empty() {
            key.push('_');
        }
    }
    let mut key: String = key.trim_matches('_').chars().take(32).collect();
    if !key.starts_with(|c: char| c.is_ascii_lowercase()) {
        key = format!("{fallback}_{n}");
    }
    let mut candidate = key.clone();
    let mut i = 2;
    while taken.contains(&candidate) {
        candidate = format!("{key}_{i}");
        i += 1;
    }
    taken.insert(candidate.clone());
    candidate
}

fn first_number(text: &str) -> Option<u32> {
    let digits: String = text
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn options(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for o in text
        .replace(" or ", "/")
        .replace('或', "/")
        .split(['/', '|', '、', ',', '，'])
    {
        let o = clean_name(o);
        if !o.is_empty() && !out.contains(&o) {
            out.push(o);
        }
    }
    out
}

const MULTI: [&str; 4] = ["multi", "multiple", "多选", "多项"];
const SELECT: [&str; 9] = [
    "select", "single", "choice", "dropdown", "options", "单选", "下拉", "选项", "枚举",
];
const NUMBER: [&str; 7] = [
    "number", "numeric", "integer", "数字", "数值", "金额", "整数",
];
const DATE: [&str; 2] = ["date", "日期"];
const USER: [&str; 7] = ["user", "person", "people", "member", "人员", "成员", "用户"];
const TEXT: [&str; 4] = ["text", "string", "文本", "文字"];

fn type_in(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    [
        ("multi_select", &MULTI[..]),
        ("select", &SELECT[..]),
        ("number", &NUMBER[..]),
        ("date", &DATE[..]),
        ("user", &USER[..]),
        ("text", &TEXT[..]),
    ]
    .into_iter()
    .find(|(_, words)| has(&lower, words))
    .map(|(kind, _)| kind)
}

/// A type guessed from the field's name alone.
fn type_from_name(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if has(&lower, &["date", "deadline", "日期", "截止"]) {
        "date"
    } else if has(
        &lower,
        &[
            "owner",
            "reviewer",
            "approver",
            "负责人",
            "评审人",
            "审批人",
        ],
    ) {
        "user"
    } else if has(
        &lower,
        &[
            "amount", "budget", "cost", "count", "points", "预算", "金额", "数量", "成本",
        ],
    ) {
        "number"
    } else {
        "text"
    }
}

fn fields(text: &str) -> Option<Vec<FieldDef>> {
    let text = strip_lead(text, &["field", "字段"]);
    let mut out = Vec::new();
    let mut taken = HashSet::new();
    for segment in split_top(&text, &[',', '，', ';', '；', '\n']) {
        let (outside, attrs) = brackets(&segment);
        let (name, mut picked) = match outside.find([':', '：']) {
            Some(i) => {
                let colon = outside[i..].chars().next().map_or(1, char::len_utf8);
                (clean_name(&outside[..i]), options(&outside[i + colon..]))
            }
            None => (clean_name(&outside), Vec::new()),
        };
        if name.is_empty() {
            continue;
        }
        let lower = attrs.to_lowercase();
        // Options may also sit in the brackets: `(select: a/b)`.
        if picked.is_empty()
            && let Some(i) = attrs.find([':', '：'])
        {
            let colon = attrs[i..].chars().next().map_or(1, char::len_utf8);
            picked = options(&attrs[i + colon..]);
        }
        let attr_type = type_in(attrs.split([':', '：']).next().unwrap_or(""));
        let kind = match (attr_type, picked.is_empty()) {
            (Some("multi_select"), _) => "multi_select",
            (Some(kind), true) => kind,
            (_, false) => "select",
            (None, true) => type_from_name(&name),
        };
        if matches!(kind, "select" | "multi_select") && picked.is_empty() {
            // A choice without choices cannot be saved; leave it as text to edit.
            continue;
        }
        let required = has(
            &lower,
            &["required", "mandatory", "must", "必填", "必须", "必需"],
        ) && !has(&lower, &["optional", "可选", "选填", "非必填"]);
        let max_length = if kind == "text" {
            first_number(&attrs).map_or(DEFAULT_TEXT, |n| n.clamp(1, MAX_TEXT))
        } else {
            0
        };
        let n = out.len() + 1;
        out.push(FieldDef {
            key: key_of(&name, "field", n, &mut taken),
            name,
            kind: kind.to_owned(),
            required,
            max_length,
            options: if matches!(kind, "select" | "multi_select") {
                picked.into_iter().take(50).collect()
            } else {
                Vec::new()
            },
        });
    }
    (!out.is_empty()).then_some(out)
}

const ANY: [&str; 7] = ["any", "*", "all", "everything", "任意", "任何", "所有"];

/// The built-in category a status name suggests, if any.
fn category_of(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    let rules: [(&str, &[&str]); 5] = [
        (
            "closed",
            &[
                "cancel", "close", "reject", "abandon", "won't", "wont", "discard", "drop", "取消",
                "关闭", "拒绝", "废弃", "放弃", "作废",
            ],
        ),
        (
            "done",
            &[
                "done", "complete", "finish", "resolve", "release", "ship", "deliver", "deploy",
                "merged", "launch", "完成", "解决", "发布", "上线", "交付", "结束",
            ],
        ),
        (
            "review",
            &[
                "review", "qa", "test", "verif", "check", "approv", "accept", "评审", "审核",
                "审批", "测试", "验收", "验证", "复核", "检查",
            ],
        ),
        (
            "in_progress",
            &[
                "progress",
                "doing",
                "dev",
                "implement",
                "work",
                "build",
                "fix",
                "code",
                "开发",
                "进行",
                "处理",
                "实现",
                "修复",
                "编码",
            ],
        ),
        (
            "todo",
            &[
                "todo", "to do", "backlog", "open", "new", "plan", "triage", "ready", "待", "新建",
                "计划", "打开", "规划",
            ],
        ),
    ];
    rules
        .into_iter()
        .find(|(_, words)| has(&lower, words))
        .map(|(category, _)| category)
}

/// One status mention: its name and a category written in brackets, if any.
fn mention(text: &str) -> (String, Option<&'static str>) {
    let (outside, inside) = brackets(text);
    let explicit = (!inside.is_empty())
        .then(|| {
            let lower = inside.trim().to_lowercase().replace([' ', '-'], "_");
            super::model::Status::from_input(&lower)
                .map(super::model::Status::as_str)
                .or_else(|| category_of(&inside))
        })
        .flatten();
    (clean_name(&outside).chars().take(40).collect(), explicit)
}

fn workflow(text: &str) -> Option<Workflow> {
    let text = strip_lead(text, &["flow", "status", "流程", "状态", "工作流"]);
    // One-way and two-way arrows become single marker characters.
    let text = ["<->", "<=>", "↔", "⇄"]
        .into_iter()
        .fold(text, |t, a| t.replace(a, "\u{1}"));
    let text = ["-->", "—>", "->", "=>", "→", "⇒", "➔", "⟶"]
        .into_iter()
        .fold(text, |t, a| t.replace(a, "\u{2}"));
    let mut names: Vec<String> = Vec::new();
    let mut explicit: Vec<Option<&'static str>> = Vec::new();
    // (from, to) by name; "" as from is any status.
    let mut moves: Vec<(String, String)> = Vec::new();
    let mut note = |name: &str, category: Option<&'static str>| {
        if let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(name)) {
            if explicit[i].is_none() {
                explicit[i] = category;
            }
        } else {
            names.push(name.to_owned());
            explicit.push(category);
        }
    };
    for statement in split_top(&text, &[';', '；', '\n', ',', '，', '。']) {
        let mut parts: Vec<(String, Option<&'static str>, bool)> = Vec::new();
        let mut arrows: Vec<bool> = Vec::new();
        let mut current = String::new();
        for c in statement.chars() {
            if c == '\u{1}' || c == '\u{2}' {
                arrows.push(c == '\u{1}');
                let (name, category) = mention(&current);
                let any = ANY.contains(&name.to_lowercase().as_str());
                parts.push((name, category, any));
                current.clear();
            } else {
                current.push(c);
            }
        }
        let (name, category) = mention(&current);
        let any = ANY.contains(&name.to_lowercase().as_str());
        parts.push((name, category, any));
        for (name, category, any) in &parts {
            if !any && !name.is_empty() {
                note(name, *category);
            }
        }
        for (i, both) in arrows.iter().enumerate() {
            let (from, _, from_any) = &parts[i];
            let (to, _, to_any) = &parts[i + 1];
            if to.is_empty() || *to_any || (from.is_empty() && !from_any) {
                continue;
            }
            let from = if *from_any {
                String::new()
            } else {
                from.clone()
            };
            moves.push((from.clone(), to.clone()));
            if *both && !from.is_empty() {
                moves.push((to.clone(), from));
            }
        }
    }
    if names.len() < 2 {
        return None;
    }
    let mut taken = HashSet::new();
    let mut statuses: Vec<Stage> = names
        .iter()
        .enumerate()
        .map(|(i, name)| Stage {
            key: key_of(name, "status", i + 1, &mut taken),
            name: name.clone(),
            category: explicit[i]
                .or_else(|| category_of(name))
                .unwrap_or(if i == 0 { "todo" } else { "in_progress" })
                .to_owned(),
        })
        .collect();
    // New items start in the first status, which must be a to-do one.
    match statuses.iter().position(|s| s.category == "todo") {
        Some(0) => {}
        Some(i) => {
            let first = statuses.remove(i);
            statuses.insert(0, first);
        }
        None => statuses[0].category = "todo".to_owned(),
    }
    let key = |name: &str| {
        statuses
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
            .map(|s| s.key.clone())
    };
    let mut transitions: Vec<Transition> = Vec::new();
    let mut add = |from: String, to: String| {
        if from != to && !transitions.iter().any(|t| t.from == from && t.to == to) {
            transitions.push(Transition { from, to });
        }
    };
    for (from, to) in &moves {
        let Some(to) = key(to) else { continue };
        if from.is_empty() {
            for s in &statuses {
                add(s.key.clone(), to.clone());
            }
        } else if let Some(from) = key(from) {
            add(from, to);
        }
    }
    Some(Workflow {
        statuses,
        transitions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_draft(text: &str) -> Vec<FieldDef> {
        match draft("fields", text) {
            Some(Draft::Fields(f)) => f,
            _ => panic!("no fields from {text}"),
        }
    }

    fn flow_draft(text: &str) -> Workflow {
        match draft("workflow", text) {
            Some(Draft::Workflow(w)) => w,
            _ => panic!("no workflow from {text}"),
        }
    }

    #[test]
    fn english_field_sentence_becomes_typed_fields() {
        let f = field_draft(
            "Fields: Customer (text, required, max 100), Budget (number), Launch date, Region: APAC/EMEA/Americas, Tags (multi: ui/api), Reviewer (user)",
        );
        let summary: Vec<(&str, &str, bool, u32)> = f
            .iter()
            .map(|f| (f.key.as_str(), f.kind.as_str(), f.required, f.max_length))
            .collect();
        assert_eq!(
            summary,
            [
                ("customer", "text", true, 100),
                ("budget", "number", false, 0),
                ("launch_date", "date", false, 0),
                ("region", "select", false, 0),
                ("tags", "multi_select", false, 0),
                ("reviewer", "user", false, 0),
            ]
        );
        assert_eq!(f[3].options, ["APAC", "EMEA", "Americas"]);
        assert_eq!(f[4].options, ["ui", "api"]);
        let mut checked = f.clone();
        super::super::schemes::check_fields(&mut checked).unwrap();
    }

    #[test]
    fn chinese_field_sentence_becomes_typed_fields() {
        let f = field_draft(
            "客户（文本，必填，最多50字），预算（数字），上线日期，区域：华东/华北，评审人",
        );
        let summary: Vec<(&str, &str, bool, u32)> = f
            .iter()
            .map(|f| (f.name.as_str(), f.kind.as_str(), f.required, f.max_length))
            .collect();
        assert_eq!(
            summary,
            [
                ("客户", "text", true, 50),
                ("预算", "number", false, 0),
                ("上线日期", "date", false, 0),
                ("区域", "select", false, 0),
                ("评审人", "user", false, 0),
            ]
        );
        // Non-ascii names get positional keys.
        assert_eq!(f[0].key, "field_1");
        assert_eq!(f[3].options, ["华东", "华北"]);
    }

    #[test]
    fn workflow_sentence_becomes_statuses_and_transitions() {
        let w = flow_draft(
            "Backlog -> In dev -> Code review -> Done; Code review -> In dev; any -> Cancelled",
        );
        let statuses: Vec<(&str, &str)> = w
            .statuses
            .iter()
            .map(|s| (s.key.as_str(), s.category.as_str()))
            .collect();
        assert_eq!(
            statuses,
            [
                ("backlog", "todo"),
                ("in_dev", "in_progress"),
                ("code_review", "review"),
                ("done", "done"),
                ("cancelled", "closed"),
            ]
        );
        let has = |from: &str, to: &str| w.transitions.iter().any(|t| t.from == from && t.to == to);
        assert!(has("backlog", "in_dev"));
        assert!(has("code_review", "in_dev"));
        assert!(has("done", "cancelled"));
        assert!(!has("cancelled", "cancelled"));
        assert!(!has("backlog", "done"));
        let mut checked = w.clone();
        super::super::schemes::check_workflow(&mut checked).unwrap();
    }

    #[test]
    fn chinese_workflow_with_explicit_categories_and_two_way_arrows() {
        let w = flow_draft("工作流：待办 → 开发中 ↔ 测试 → 发布（done）；任意 → 已取消");
        let statuses: Vec<(&str, &str)> = w
            .statuses
            .iter()
            .map(|s| (s.name.as_str(), s.category.as_str()))
            .collect();
        assert_eq!(
            statuses,
            [
                ("待办", "todo"),
                ("开发中", "in_progress"),
                ("测试", "review"),
                ("发布", "done"),
                ("已取消", "closed"),
            ]
        );
        let has = |from: usize, to: usize| {
            w.transitions
                .iter()
                .any(|t| t.from == w.statuses[from].key && t.to == w.statuses[to].key)
        };
        assert!(has(1, 2) && has(2, 1) && has(2, 3) && has(0, 4));
    }

    #[test]
    fn a_workflow_needs_a_todo_start_and_two_statuses() {
        let w = flow_draft("In progress -> Done -> Backlog");
        assert_eq!(w.statuses[0].name, "Backlog");
        assert!(draft("workflow", "Just one").is_none());
        assert!(draft("fields", " , ").is_none());
        assert!(draft("other", "a -> b").is_none());
    }
}
