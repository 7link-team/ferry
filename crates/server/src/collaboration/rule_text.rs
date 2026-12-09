//! Automation rules written in one sentence: "缺陷创建时如果是高优先级就交给
//! YXT-QA 处理" / "when all sub-tasks are done, set the parent requirement
//! to review" become a draft rule (trigger, conditions, actions) that the
//! member checks and saves in the editor.
//!
//! [`interpret`] is the one boundary; today it is a deterministic phrase
//! matcher over the six UI languages, sharing the filter parser's words and
//! matching rules ([`super::filter_text`]). An LLM-backed parser can replace
//! its body as long as it returns the same [`Draft`].
//!
//! Trigger phrases set the trigger. A verb ("设为", "hand to", "に任せる" …)
//! takes the nearest fitting value after it, or else before it (Japanese and
//! Korean put the verb last) as its target. Every other value becomes a
//! condition — except a done / closed status after the trigger, which is
//! what to do ("…就关闭"). Quoted text is the note, sub-item title or
//! message of the first action that takes one. What no phrase claimed is
//! returned as the remainder, for the member to add by hand.
use serde::Serialize;

use super::automation::{Action, Conditions, NOT_NEEDED, Trigger};
use super::filter_text::{
    self, DUE_WORDS, FILLER, KIND_WORDS, ME_WORDS, PRIORITY_WORDS, STATUS_WORDS, Term, Vocabulary,
};
use super::model::Status;

/// Names of the workspace the parser can recognise.
pub(crate) struct Words {
    pub names: Vocabulary,
    /// (id, name) of notification channels.
    pub channels: Vec<(i64, String)>,
    /// The member asking: "me" / "我".
    pub me: i64,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub(crate) struct Draft {
    pub name: String,
    pub trigger: Option<Trigger>,
    pub conditions: Conditions,
    pub actions: Vec<Action>,
    /// What was understood, in the order it was written.
    pub terms: Vec<Term>,
    /// What was not understood.
    pub remainder: String,
}

/// The parser boundary. Deterministic today; see the module docs.
pub(crate) fn interpret(text: &str, words: &Words) -> Draft {
    parse(text, words)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Verb {
    Set,
    Hand,
    Notify,
    CreateChild,
    CloseParent,
    Note,
    Close,
}

#[derive(Clone, Debug)]
enum Tok {
    Trigger(&'static str),
    /// "状态变为" / "becomes": the status next to it is what it changes to.
    Change,
    Verb(Verb),
    Kind(&'static str),
    Status(&'static [&'static str]),
    Priority(&'static str),
    Person(&'static str, i64, String),
    Iteration(i64, String),
    Milestone(i64, String),
    Channel(i64, String),
}

const TRIGGER_WORDS: &[(&str, &[&str])] = &[
    (
        "created",
        &[
            "创建时",
            "创建后",
            "被创建",
            "新建时",
            "新建后",
            "建立時",
            "建立後",
            "創建時",
            "創建後",
            "新增時",
            "is created",
            "are created",
            "gets created",
            "when created",
            "is opened",
            "is filed",
            "作成されたら",
            "作成された時",
            "作成時",
            "登録されたら",
            "생성되면",
            "생성될 때",
            "생성 시",
            "등록되면",
            "dicipta",
        ],
    ),
    (
        "assignee_changed",
        &[
            "负责人变更",
            "负责人变化",
            "负责人改变",
            "更换负责人",
            "負責人變更",
            "負責人變化",
            "assignee changes",
            "assignee changed",
            "assignee is changed",
            "is reassigned",
            "reassigned",
            "担当者が変わったら",
            "担当者が変更されたら",
            "担当者変更",
            "담당자가 바뀌면",
            "담당자가 변경되면",
            "담당자 변경",
            "penerima tugasan bertukar",
            "penerima tugasan berubah",
        ],
    ),
    (
        "children_done",
        &[
            "所有子任务完成",
            "所有子任务都完成",
            "子任务全部完成",
            "子任务都完成",
            "所有子项完成",
            "所有子项都完成",
            "子项全部完成",
            "所有子工作项完成",
            "所有子任務完成",
            "所有子任務都完成",
            "子任務全部完成",
            "所有子項完成",
            "子項全部完成",
            "all sub-tasks are done",
            "all subtasks are done",
            "all sub-tasks done",
            "all subtasks done",
            "all sub-tasks are completed",
            "all subtasks are completed",
            "all sub-items are done",
            "all sub-items done",
            "all children are done",
            "all child items are done",
            "サブタスクがすべて完了",
            "すべてのサブタスクが完了",
            "全てのサブタスクが完了",
            "子項目がすべて完了",
            "모든 하위 작업이 완료",
            "하위 작업이 모두 완료",
            "모든 하위 항목이 완료",
            "semua subtugas selesai",
            "semua sub-tugas selesai",
            "semua item anak selesai",
        ],
    ),
    (
        "blocker_done",
        &[
            "阻塞项完成",
            "阻塞项已完成",
            "阻塞项都完成",
            "前置任务完成",
            "阻塞項完成",
            "前置任務完成",
            "blocker is done",
            "blocker is resolved",
            "blockers are done",
            "blockers are resolved",
            "blocker resolved",
            "blocker done",
            "is unblocked",
            "ブロッカーが完了",
            "先行タスクが完了",
            "차단 항목이 완료",
            "선행 작업이 완료",
            "penghalang selesai",
        ],
    ),
    (
        "due_today",
        &[
            "到期时",
            "到期当天",
            "到达截止日期",
            "截止日到了",
            "到期時",
            "到期當天",
            "is due",
            "due date is reached",
            "reaches its due date",
            "due today",
            "期限日になったら",
            "期限当日",
            "마감일이 되면",
            "마감일에",
            "tarikh akhir tiba",
        ],
    ),
    (
        "overdue",
        &[
            "逾期时",
            "逾期後",
            "逾期后",
            "过了截止日期",
            "is overdue",
            "becomes overdue",
            "期限を過ぎたら",
            "기한이 지나면",
        ],
    ),
];

const CHANGE_WORDS: &[&str] = &[
    "状态变为",
    "状态变成",
    "狀態變為",
    "狀態變成",
    "变为",
    "变成",
    "转为",
    "變為",
    "變成",
    "轉為",
    "moves to",
    "is moved to",
    "becomes",
    "changes to",
    "status changes to",
    "になったら",
    "に変わったら",
    "に移ったら",
    "로 바뀌면",
    "으로 바뀌면",
    "로 변경되면",
    "으로 변경되면",
    "bertukar kepada",
    "menjadi",
];

const VERB_WORDS: &[(Verb, &[&str])] = &[
    (
        Verb::Set,
        &[
            "设为",
            "设置为",
            "设成",
            "改为",
            "改成",
            "置为",
            "标记为",
            "設為",
            "設置為",
            "設成",
            "改為",
            "標記為",
            "set",
            "change",
            "mark",
            "move",
            "に設定",
            "にする",
            "に変更",
            "へ移動",
            "로 설정",
            "으로 설정",
            "로 변경",
            "으로 변경",
            "로 지정",
            "으로 지정",
            "tetapkan",
            "tukar",
            "tandakan",
            "alihkan",
        ],
    ),
    (
        Verb::Hand,
        &[
            "交给",
            "交由",
            "分配给",
            "指派给",
            "转给",
            "转交给",
            "交給",
            "分配給",
            "指派給",
            "轉給",
            "轉交給",
            "hand to",
            "hand it to",
            "hand over to",
            "hand it over to",
            "hand off to",
            "assign to",
            "assign it to",
            "give to",
            "give it to",
            "に任せる",
            "に渡す",
            "に割り当てる",
            "に割り当て",
            "에게 맡기기",
            "에게 맡겨",
            "에게 맡기",
            "에게 할당",
            "에게 넘기기",
            "serahkan kepada",
            "tugaskan kepada",
            "berikan kepada",
        ],
    ),
    (
        Verb::Notify,
        &[
            "通知",
            "notify",
            "send a notification to",
            "に通知",
            "알림",
            "알리기",
            "maklumkan",
            "hantar pemberitahuan",
        ],
    ),
    (
        Verb::CreateChild,
        &[
            "创建子任务",
            "新建子任务",
            "添加子任务",
            "建一个子任务",
            "創建子任務",
            "新增子任務",
            "建立子任務",
            "create a sub-task",
            "create a subtask",
            "add a sub-task",
            "add a subtask",
            "create sub-task",
            "create subtask",
            "サブタスクを作成",
            "サブタスクを追加",
            "하위 작업을 생성",
            "하위 작업 생성",
            "하위 작업을 추가",
            "cipta subtugas",
            "tambah subtugas",
        ],
    ),
    (
        Verb::CloseParent,
        &[
            "关闭父项",
            "完成父项",
            "關閉父項",
            "完成父項",
            "close the parent",
            "complete the parent",
            "親を完了",
            "親項目を完了",
            "상위 항목을 완료",
            "tutup induk",
            "selesaikan induk",
        ],
    ),
    (
        Verb::Note,
        &[
            "添加备注",
            "加备注",
            "记录备注",
            "新增備註",
            "添加備註",
            "add a note",
            "add note",
            "leave a note",
            "メモを追加",
            "メモを残す",
            "메모 추가",
            "메모를 남기",
            "tambah nota",
        ],
    ),
    (
        Verb::Close,
        &[
            "close it",
            "close the item",
            "クローズする",
            "닫기",
            "tutup",
        ],
    ),
];

/// Status words only rules need ("待验收" is review waiting for acceptance).
const MORE_STATUS_WORDS: &[(&[&str], &[&str])] = &[(
    &["review"],
    &[
        "待验收",
        "待驗收",
        "验收中",
        "驗收中",
        "waiting for acceptance",
        "受入待ち",
        "검수 대기",
        "menunggu penerimaan",
    ],
)];

/// Words that only join a rule's parts: dropped from the remainder.
const RULE_FILLER: &[&str] = &[
    // zh
    "如果",
    "如果是",
    "若",
    "是",
    "就",
    "则",
    "則",
    "处理",
    "處理",
    "时",
    "時",
    "后",
    "後",
    "当",
    "當",
    "把",
    "将",
    "將",
    "它",
    "给",
    "給",
    "了",
    "都",
    "自动",
    "自動",
    "并",
    "並",
    "然后",
    "然後",
    "描述",
    "提到",
    "说",
    "說",
    "父",
    "上级",
    "上級",
    "这个",
    "這個",
    "请",
    "請",
    "一下",
    // en
    "when",
    "whenever",
    "once",
    "if",
    "it",
    "its",
    "then",
    "this",
    "after",
    "parent",
    "as",
    // ja
    "親",
    "たら",
    "とき",
    "時に",
    "場合",
    "場合は",
    "へ",
    "して",
    "する",
    "それ",
    "なら",
    // ko
    "상위",
    "면",
    "되면",
    "때",
    "하면",
    "그것을",
    "그리고",
    // ms
    "apabila",
    "bila",
    "jika",
    "maka",
    "ia",
    "itu",
    "induk",
    "kepada",
];

fn trigger_of(name: &str) -> Trigger {
    match name {
        "created" => Trigger::Created,
        "assignee_changed" => Trigger::AssigneeChanged,
        "children_done" => Trigger::ChildrenDone,
        "blocker_done" => Trigger::BlockerDone,
        "due_today" => Trigger::Due {
            when: "today".into(),
        },
        "overdue" => Trigger::Due {
            when: "overdue".into(),
        },
        _ => Trigger::NotNeeded,
    }
}

fn patterns(words: &Words) -> Vec<(Vec<char>, Tok)> {
    let mut out: Vec<(Vec<char>, Tok)> = Vec::new();
    let mut add = |text: &str, tok: Tok| out.push((filter_text::lower(text.trim()), tok));
    // The workspace's own names first: on equal length they win over words.
    for (kind, id, name) in &words.names.people {
        if !name.trim().is_empty() {
            let kind = if kind == "agent" { "agent" } else { "user" };
            add(name, Tok::Person(kind, *id, name.clone()));
        }
    }
    for (id, name, version) in &words.names.iterations {
        for text in [name, version] {
            if text.trim().chars().count() >= 2 {
                add(text, Tok::Iteration(*id, name.clone()));
            }
        }
    }
    for (id, name, version) in &words.names.milestones {
        for text in [name, version] {
            if text.trim().chars().count() >= 2 {
                add(text, Tok::Milestone(*id, name.clone()));
            }
        }
    }
    for (id, name) in &words.channels {
        if name.trim().chars().count() >= 2 {
            add(name, Tok::Channel(*id, name.clone()));
        }
    }
    for (name, list) in TRIGGER_WORDS {
        for w in *list {
            add(w, Tok::Trigger(name));
        }
    }
    for (when, list) in DUE_WORDS {
        if *when == "overdue" {
            for w in *list {
                add(w, Tok::Trigger("overdue"));
            }
        }
    }
    for w in NOT_NEEDED {
        add(w, Tok::Trigger("not_needed"));
    }
    for w in CHANGE_WORDS {
        add(w, Tok::Change);
    }
    for (verb, list) in VERB_WORDS {
        for w in *list {
            add(w, Tok::Verb(*verb));
        }
    }
    for (kind, list) in KIND_WORDS {
        for w in *list {
            add(w, Tok::Kind(kind));
        }
    }
    for (statuses, list) in STATUS_WORDS.iter().chain(MORE_STATUS_WORDS) {
        for w in *list {
            add(w, Tok::Status(statuses));
        }
    }
    for (priority, list) in PRIORITY_WORDS {
        for w in *list {
            add(w, Tok::Priority(priority));
        }
    }
    for w in ME_WORDS {
        add(w, Tok::Person("user", words.me, String::new()));
    }
    out.retain(|(chars, _)| !chars.is_empty());
    // Stable: longest first, the names above before words of the same length.
    out.sort_by_key(|(chars, _)| std::cmp::Reverse(chars.len()));
    out
}

const QUOTES: [(char, char); 5] = [
    ('"', '"'),
    ('\u{201c}', '\u{201d}'),
    ('\u{300c}', '\u{300d}'),
    ('\u{300e}', '\u{300f}'),
    ('\u{2018}', '\u{2019}'),
];

/// Quoted spans: their text, and which characters they cover.
fn quotes(chars: &[char], taken: &mut [bool]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let close = QUOTES
            .iter()
            .find(|(open, _)| *open == chars[at])
            .map(|q| q.1);
        if let Some(close) = close
            && let Some(len) = chars[at + 1..].iter().position(|c| *c == close)
        {
            let end = at + 1 + len;
            let text: String = chars[at + 1..end].iter().collect();
            taken[at..=end].iter_mut().for_each(|t| *t = true);
            if !text.trim().is_empty() {
                out.push(text.trim().to_owned());
            }
            at = end + 1;
        } else {
            at += 1;
        }
    }
    out
}

fn single(tok: &Tok) -> Option<&'static str> {
    match tok {
        Tok::Status([one]) => Some(*one),
        _ => None,
    }
}

fn boundary(tok: &Tok) -> bool {
    matches!(tok, Tok::Trigger(_) | Tok::Change | Tok::Verb(_))
}

/// The nearest unused token fitting `fit`, after `i` and then before it,
/// without crossing another trigger or verb.
fn target(
    found: &[(usize, Tok, String)],
    used: &[bool],
    i: usize,
    fit: impl Fn(&Tok) -> bool,
) -> Option<usize> {
    let after = (i + 1..found.len())
        .take_while(|j| !boundary(&found[*j].1))
        .find(|j| !used[*j] && fit(&found[*j].1));
    after.or_else(|| {
        (0..i)
            .rev()
            .take_while(|j| !boundary(&found[*j].1))
            .find(|j| !used[*j] && fit(&found[*j].1))
    })
}

/// Adds `value` to a comma list, kept in `order`.
fn add_to(list: &mut String, values: &[&str], order: &[&str]) {
    let mut have: Vec<&str> = list.split(',').filter(|v| !v.is_empty()).collect();
    have.extend(values);
    *list = order
        .iter()
        .filter(|o| have.contains(o))
        .copied()
        .collect::<Vec<_>>()
        .join(",");
}

fn term(field: &'static str, value: impl Into<String>, label: &str, text: &str) -> Term {
    Term {
        field,
        value: value.into(),
        label: label.to_owned(),
        text: text.to_owned(),
    }
}

pub(crate) fn parse(text: &str, words: &Words) -> Draft {
    let original: Vec<char> = text.chars().collect();
    let low = filter_text::lower(text);
    let mut taken = vec![false; low.len()];
    let mut quoted = quotes(&original, &mut taken).into_iter();
    let mut found: Vec<(usize, Tok, String)> = Vec::new();
    for (chars, tok) in patterns(words) {
        let n = chars.len();
        let mut at = 0;
        while at + n <= low.len() {
            if !taken[at..at + n].iter().any(|t| *t) && filter_text::fits(&chars, false, &low, at) {
                taken[at..at + n].iter_mut().for_each(|t| *t = true);
                found.push((at, tok.clone(), original[at..at + n].iter().collect()));
                at += n;
            } else {
                at += 1;
            }
        }
    }
    found.sort_by_key(|(at, _, _)| *at);

    let mut draft = Draft {
        name: text.trim().chars().take(64).collect(),
        ..Draft::default()
    };
    let mut used = vec![false; found.len()];
    let mut terms: Vec<(usize, Term)> = Vec::new();
    let mut unresolved: Vec<String> = Vec::new();
    let mut first_trigger: Option<usize> = None;

    for i in 0..found.len() {
        let (at, tok, words_at) = found[i].clone();
        match tok {
            Tok::Trigger(name) => {
                used[i] = true;
                if draft.trigger.is_none() {
                    draft.trigger = Some(trigger_of(name));
                    first_trigger = Some(at);
                    terms.push((at, term("trigger", name, "", &words_at)));
                }
            }
            Tok::Change => {
                used[i] = true;
                match target(&found, &used, i, |t| single(t).is_some()) {
                    Some(j) if draft.trigger.is_none() => {
                        used[j] = true;
                        let to = single(&found[j].1).unwrap_or_default();
                        draft.trigger = Some(Trigger::StatusChanged {
                            from: String::new(),
                            to: to.to_owned(),
                        });
                        first_trigger = Some(at);
                        let text = format!("{} {}", words_at, found[j].2);
                        terms.push((
                            at.min(found[j].0),
                            term("trigger", "status_changed", to, &text),
                        ));
                    }
                    _ => unresolved.push(words_at),
                }
            }
            _ => {}
        }
    }

    for i in 0..found.len() {
        let (at, Tok::Verb(verb), words_at) = found[i].clone() else {
            continue;
        };
        used[i] = true;
        let fit = |t: &Tok| match verb {
            Verb::Set => {
                matches!(t, Tok::Priority(_) | Tok::Person(..) | Tok::Iteration(..))
                    || single(t).is_some()
            }
            Verb::Hand => matches!(t, Tok::Person(..)),
            Verb::Notify => matches!(t, Tok::Channel(..)),
            _ => false,
        };
        let aim = target(&found, &used, i, fit);
        if let Some(j) = aim {
            used[j] = true;
        }
        let aimed = aim.map(|j| found[j].1.clone());
        let (action, label) = match (verb, aimed) {
            (Verb::Set, Some(Tok::Priority(p))) => {
                (Action::SetPriority { priority: p.into() }, p.to_owned())
            }
            (Verb::Set, Some(Tok::Iteration(id, name))) => (
                Action::SetIteration {
                    iteration_id: id.to_string(),
                },
                name,
            ),
            (Verb::Set | Verb::Hand, Some(Tok::Person(kind, id, name))) => {
                if verb == Verb::Hand && kind == "agent" {
                    (
                        Action::HandToAgent {
                            agent_id: id.to_string(),
                            note: String::new(),
                        },
                        name,
                    )
                } else {
                    (
                        Action::SetAssignee {
                            assignee: format!("{kind}:{id}"),
                        },
                        name,
                    )
                }
            }
            (Verb::Set, Some(t)) if single(&t).is_some() => {
                let status = single(&t).unwrap_or_default();
                (
                    Action::SetStatus {
                        status: status.into(),
                    },
                    status.to_owned(),
                )
            }
            (Verb::Notify, Some(Tok::Channel(id, name))) => (
                Action::Notify {
                    channel_id: id.to_string(),
                    message: String::new(),
                },
                name,
            ),
            (Verb::CreateChild, _) => (
                Action::CreateChild {
                    kind: "task".into(),
                    title: String::new(),
                    description: String::new(),
                    assignee: String::new(),
                },
                String::new(),
            ),
            (Verb::CloseParent, _) => (
                Action::CloseParent {
                    status: "done".into(),
                },
                String::new(),
            ),
            (Verb::Note, _) => (
                Action::Note {
                    text: String::new(),
                },
                String::new(),
            ),
            (Verb::Close, _) => (
                Action::SetStatus {
                    status: "closed".into(),
                },
                "closed".into(),
            ),
            _ => {
                unresolved.push(words_at);
                continue;
            }
        };
        let text = match aim {
            Some(j) if found[j].0 < at => format!("{} {}", found[j].2, words_at),
            Some(j) => format!("{} {}", words_at, found[j].2),
            None => words_at,
        };
        let start = aim.map_or(at, |j| at.min(found[j].0));
        terms.push((start, term("action", action_name(&action), &label, &text)));
        draft.actions.push(action);
    }

    // The rest describes which items: conditions, except a finishing status
    // after the trigger, which is what to do.
    for i in 0..found.len() {
        if used[i] {
            continue;
        }
        let (at, tok, words_at) = found[i].clone();
        let c = &mut draft.conditions;
        let statuses: Vec<&str> = Status::ALL.iter().map(|s| s.as_str()).collect();
        let (field, value, label) = match tok {
            Tok::Status(list)
                if first_trigger.is_some_and(|t| at > t)
                    && single(&found[i].1).is_some_and(|s| matches!(s, "done" | "closed")) =>
            {
                let status = list[0];
                draft.actions.push(Action::SetStatus {
                    status: status.into(),
                });
                terms.push((at, term("action", "set_status", status, &words_at)));
                continue;
            }
            Tok::Kind(kind) => {
                add_to(&mut c.kind, &[kind], &super::api::KINDS);
                ("kind", kind.to_owned(), String::new())
            }
            Tok::Status(list) => {
                add_to(&mut c.status, list, &statuses);
                ("status", list.join(","), String::new())
            }
            Tok::Priority(p) => {
                add_to(&mut c.priority, &[p], &["urgent", "high", "medium", "low"]);
                ("priority", p.to_owned(), String::new())
            }
            Tok::Person(kind, id, name) if c.assignee.is_empty() => {
                c.assignee = format!("{kind}:{id}");
                ("assignee", c.assignee.clone(), name)
            }
            Tok::Iteration(id, name) if c.iteration_id.is_empty() => {
                c.iteration_id = id.to_string();
                ("iteration_id", id.to_string(), name)
            }
            Tok::Milestone(id, name) if c.milestone_id.is_empty() => {
                c.milestone_id = id.to_string();
                ("milestone_id", id.to_string(), name)
            }
            _ => {
                unresolved.push(words_at);
                continue;
            }
        };
        terms.push((at, term(field, value, &label, &words_at)));
    }

    // Quoted text, in order, to the actions that take text.
    for action in &mut draft.actions {
        let slot = match action {
            Action::Note { text } => text,
            Action::CreateChild { title, .. } => title,
            Action::Notify { message, .. } => message,
            Action::HandToAgent { note, .. } => note,
            _ => continue,
        };
        match quoted.next() {
            Some(q) => *slot = q,
            None => break,
        }
    }

    terms.sort_by_key(|(at, _)| *at);
    draft.terms = terms.into_iter().map(|(_, t)| t).collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    for (i, c) in original.iter().enumerate() {
        if taken[i] || filter_text::separator(*c) {
            tokens.push(std::mem::take(&mut current));
        } else {
            current.push(*c);
        }
    }
    tokens.push(current);
    let rest = tokens
        .iter()
        .map(|t| filter_text::clean_with(t, &[FILLER, RULE_FILLER]))
        .filter(|t| !t.is_empty());
    draft.remainder = unresolved
        .into_iter()
        .chain(rest)
        .chain(quoted)
        .collect::<Vec<_>>()
        .join(" ");
    draft
}

fn action_name(action: &Action) -> &'static str {
    match action {
        Action::SetStatus { .. } => "set_status",
        Action::SetAssignee { .. } => "set_assignee",
        Action::SetPriority { .. } => "set_priority",
        Action::SetIteration { .. } => "set_iteration",
        Action::Note { .. } => "note",
        Action::CreateChild { .. } => "create_child",
        Action::CloseParent { .. } => "close_parent",
        Action::Notify { .. } => "notify",
        Action::HandToAgent { .. } => "hand_to_agent",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> Words {
        Words {
            names: Vocabulary {
                people: vec![
                    ("user".into(), 7, "Alice Tan".into()),
                    ("user".into(), 8, "王小明".into()),
                    ("agent".into(), 9, "YXT-QA".into()),
                ],
                iterations: vec![(31, "Sprint 3".into(), "v1.3".into())],
                milestones: vec![(41, "Beta".into(), "v2.0".into())],
            },
            channels: vec![(51, "运维群".into()), (52, "Ops room".into())],
            me: 3,
        }
    }

    fn hand_qa() -> Vec<Action> {
        vec![Action::HandToAgent {
            agent_id: "9".into(),
            note: String::new(),
        }]
    }

    fn high_defects() -> Conditions {
        Conditions {
            kind: "defect".into(),
            priority: "high".into(),
            ..Conditions::default()
        }
    }

    #[test]
    fn hands_high_priority_defects_to_an_agent_in_every_language() {
        for text in [
            "缺陷创建时如果是高优先级就交给 YXT-QA 处理",
            "缺陷建立時如果是高優先級就交給 YXT-QA 處理",
            "When a high priority defect is created, hand it to YXT-QA",
            "優先度高の不具合が作成されたら YXT-QA に任せる",
            "우선순위 높음 결함이 생성되면 YXT-QA에게 맡기기",
            "Apabila pepijat keutamaan tinggi dicipta, serahkan kepada YXT-QA",
        ] {
            let draft = parse(text, &words());
            assert_eq!(draft.trigger, Some(Trigger::Created), "{text}");
            assert_eq!(draft.conditions, high_defects(), "{text}");
            assert_eq!(draft.actions, hand_qa(), "{text}");
            assert_eq!(draft.remainder, "", "{text}");
        }
    }

    #[test]
    fn moves_the_parent_on_when_all_sub_tasks_are_done() {
        let review = vec![Action::SetStatus {
            status: "review".into(),
        }];
        for text in [
            "所有子任务完成后把父需求设为待验收",
            "所有子任務完成後把父需求設為待驗收",
            "When all sub-tasks are done, set the parent requirement to review",
            "Apabila semua subtugas selesai, tetapkan keperluan induk kepada semakan",
        ] {
            let draft = parse(text, &words());
            assert_eq!(draft.trigger, Some(Trigger::ChildrenDone), "{text}");
            assert_eq!(
                draft.conditions,
                Conditions {
                    kind: "requirement".into(),
                    ..Conditions::default()
                },
                "{text}"
            );
            assert_eq!(draft.actions, review, "{text}");
            assert_eq!(draft.remainder, "", "{text}");
        }
        let draft = parse("所有子任务完成后把父需求设为待验收", &words());
        assert_eq!(
            draft
                .terms
                .iter()
                .map(|t| (t.field, t.text.as_str()))
                .collect::<Vec<_>>(),
            [
                ("trigger", "所有子任务完成"),
                ("kind", "需求"),
                ("action", "设为 待验收")
            ]
        );
    }

    #[test]
    fn status_changes_notes_notifications_and_closing() {
        let draft = parse("任务状态变为进行中时通知运维群“请关注”", &words());
        assert_eq!(
            draft.trigger,
            Some(Trigger::StatusChanged {
                from: String::new(),
                to: "in_progress".into()
            })
        );
        assert_eq!(draft.conditions.kind, "task");
        assert_eq!(
            draft.actions,
            [Action::Notify {
                channel_id: "51".into(),
                message: "请关注".into()
            }]
        );
        assert_eq!(draft.remainder, "");

        let draft = parse("描述提到不需要时就关闭", &words());
        assert_eq!(draft.trigger, Some(Trigger::NotNeeded));
        assert_eq!(
            draft.actions,
            [Action::SetStatus {
                status: "closed".into()
            }]
        );
        assert_eq!(draft.remainder, "");

        let draft = parse(
            "When an urgent task is overdue, assign it to Alice Tan and add a note \"Past due\"",
            &words(),
        );
        assert_eq!(
            draft.trigger,
            Some(Trigger::Due {
                when: "overdue".into()
            })
        );
        assert_eq!(
            draft.conditions,
            Conditions {
                kind: "task".into(),
                priority: "urgent".into(),
                ..Conditions::default()
            }
        );
        assert_eq!(
            draft.actions,
            [
                Action::SetAssignee {
                    assignee: "user:7".into()
                },
                Action::Note {
                    text: "Past due".into()
                }
            ]
        );
        assert_eq!(draft.remainder, "");

        let draft = parse("阻塞项完成后交给我并创建子任务「回归测试」", &words());
        assert_eq!(draft.trigger, Some(Trigger::BlockerDone));
        assert_eq!(
            draft.actions,
            [
                Action::SetAssignee {
                    assignee: "user:3".into()
                },
                Action::CreateChild {
                    kind: "task".into(),
                    title: "回归测试".into(),
                    description: String::new(),
                    assignee: String::new()
                }
            ]
        );
    }

    #[test]
    fn what_is_not_understood_is_left_for_the_editor() {
        let draft = parse("缺陷创建时交给财务部审批", &words());
        assert_eq!(draft.trigger, Some(Trigger::Created));
        assert_eq!(draft.conditions.kind, "defect");
        assert!(draft.actions.is_empty());
        assert_eq!(draft.remainder, "交给 财务部审批");
        let draft = parse("payment timeout", &words());
        assert_eq!(draft.trigger, None);
        assert_eq!(draft.remainder, "payment timeout");
        assert_eq!(draft.name, "payment timeout");
        assert_eq!(parse("  ", &words()).remainder, "");
    }
}
