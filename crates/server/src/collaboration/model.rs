//! Pure rules of the collaboration module: status flow, blocking, progress,
//! overdue and workload spreading. No database access, so every rule is
//! tested directly.
use chrono::{Datelike, NaiveDate, TimeZone, Weekday};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Todo,
    InProgress,
    Review,
    Done,
    Closed,
}

impl Status {
    pub const ALL: [Status; 5] = [
        Status::Todo,
        Status::InProgress,
        Status::Review,
        Status::Done,
        Status::Closed,
    ];

    /// Unknown stored values read as `todo` (design §10 状态覆盖).
    pub fn parse(value: &str) -> Status {
        match value {
            "in_progress" => Status::InProgress,
            "review" => Status::Review,
            "done" => Status::Done,
            "closed" => Status::Closed,
            "todo" => Status::Todo,
            other => {
                tracing::warn!(status = other, "unknown work item status read as todo");
                Status::Todo
            }
        }
    }

    /// Strict parse for request bodies.
    pub fn from_input(value: &str) -> Option<Status> {
        Status::ALL.into_iter().find(|s| s.as_str() == value)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Todo => "todo",
            Status::InProgress => "in_progress",
            Status::Review => "review",
            Status::Done => "done",
            Status::Closed => "closed",
        }
    }

    pub fn finished(self) -> bool {
        matches!(self, Status::Done | Status::Closed)
    }
}

/// Design §4 transition table.
pub fn can_transition(from: Status, to: Status) -> bool {
    use Status::*;
    matches!(
        (from, to),
        (Todo, InProgress)
            | (Todo, Closed)
            | (InProgress, Todo)
            | (InProgress, Review)
            | (InProgress, Closed)
            | (Review, InProgress)
            | (Review, Done)
            | (Done, InProgress)
            | (Closed, Todo)
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    Manual(String),
    Approval,
    Question,
    Failed,
    Stopped,
}

impl Blocked {
    pub fn kind(&self) -> &'static str {
        match self {
            Blocked::Manual(_) => "manual",
            Blocked::Approval => "approval",
            Blocked::Question => "question",
            Blocked::Failed => "failed",
            Blocked::Stopped => "stopped",
        }
    }
    pub fn reason(&self) -> &str {
        match self {
            Blocked::Manual(reason) => reason,
            _ => "",
        }
    }
}

/// The latest turn of the linked conversation, as far as blocking cares.
#[derive(Clone, Debug)]
pub struct TurnView {
    pub state: String,
    /// `conversations::runs::waiting_kind()` of that turn.
    pub waiting: Option<&'static str>,
}

pub fn blocked(status: Status, manual: &str, latest_turn: Option<TurnView>) -> Option<Blocked> {
    if status.finished() {
        return None;
    }
    if !manual.trim().is_empty() {
        return Some(Blocked::Manual(manual.trim().to_owned()));
    }
    let turn = latest_turn?;
    match turn.waiting {
        Some("approval") => return Some(Blocked::Approval),
        Some("question") => return Some(Blocked::Question),
        _ => {}
    }
    match turn.state.as_str() {
        "failed" | "timed_out" | "interrupted" => Some(Blocked::Failed),
        "cancelled" => Some(Blocked::Stopped),
        _ => None,
    }
}

/// Goal progress over its task/defect subtree, 0–100 (floored so 100 means all
/// done). Closed items leave the denominator; estimates weigh when any is set.
pub fn progress(children: &[(Status, i32)]) -> u8 {
    let open: Vec<&(Status, i32)> = children
        .iter()
        .filter(|(s, _)| *s != Status::Closed)
        .collect();
    if open.is_empty() {
        return 0;
    }
    let weighted = open.iter().any(|(_, e)| *e > 0);
    let weight = |e: i32| if weighted { i64::from(e.max(0)) } else { 1 };
    let total: i64 = open.iter().map(|(_, e)| weight(*e)).sum();
    let done: i64 = open
        .iter()
        .filter(|(s, _)| *s == Status::Done)
        .map(|(_, e)| weight(*e))
        .sum();
    if total == 0 {
        return 0;
    }
    (done * 100 / total) as u8
}

/// `due < today` and not finished. Dates are `YYYY-MM-DD` in the workspace
/// time zone, so string order is date order.
pub fn overdue(status: Status, due: &str, today: &str) -> bool {
    !status.finished() && !due.is_empty() && due < today
}

/// The workspace's calendar date at `now_ms`. An unknown zone falls back to UTC.
pub fn today_in(tz: &str, now_ms: i64) -> String {
    date_in(tz, now_ms).format("%Y-%m-%d").to_string()
}

pub fn date_in(tz: &str, ms: i64) -> NaiveDate {
    let utc = chrono::Utc
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_default();
    match tz.parse::<chrono_tz::Tz>() {
        Ok(zone) => utc.with_timezone(&zone).date_naive(),
        Err(_) => utc.date_naive(),
    }
}

pub fn parse_date(value: &str) -> Option<NaiveDate> {
    if value.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

/// Monday–Friday dates in `start..=due`. Only a due date: `[due]`.
pub fn workdays(start: &str, due: &str) -> Vec<String> {
    let Some(end) = parse_date(due) else {
        return Vec::new();
    };
    let Some(mut day) = parse_date(start) else {
        return vec![due.to_owned()];
    };
    let mut out = Vec::new();
    while day <= end {
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            out.push(day.format("%Y-%m-%d").to_string());
        }
        match day.succ_opt() {
            Some(next) => day = next,
            None => break,
        }
    }
    out
}

/// Even integer split of an estimate over the workdays; the remainder lands
/// on the last day. A span without workdays puts everything on the due date.
pub fn spread(estimate_minutes: i32, start: &str, due: &str) -> Vec<(String, i32)> {
    // Only a start date: the work is planned for that day.
    let due = if due.is_empty() { start } else { due };
    if estimate_minutes <= 0 || parse_date(due).is_none() {
        return Vec::new();
    }
    let mut days = workdays(start, due);
    if days.is_empty() {
        days.push(due.to_owned());
    }
    let n = days.len() as i32;
    let share = estimate_minutes / n;
    let rest = estimate_minutes - share * n;
    let last = days.len() - 1;
    days.into_iter()
        .enumerate()
        .map(|(i, d)| (d, if i == last { share + rest } else { share }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::*;

    #[test]
    fn transition_table_covers_all_25_pairs() {
        let allowed = [
            (Todo, InProgress),
            (Todo, Closed),
            (InProgress, Todo),
            (InProgress, Review),
            (InProgress, Closed),
            (Review, InProgress),
            (Review, Done),
            (Done, InProgress),
            (Closed, Todo),
        ];
        for from in Status::ALL {
            for to in Status::ALL {
                assert_eq!(
                    can_transition(from, to),
                    allowed.contains(&(from, to)),
                    "{from:?} -> {to:?}"
                );
            }
        }
    }

    #[test]
    fn unknown_status_reads_as_todo_and_names_round_trip() {
        assert_eq!(Status::parse("weird"), Todo);
        for s in Status::ALL {
            assert_eq!(Status::parse(s.as_str()), s);
            assert_eq!(Status::from_input(s.as_str()), Some(s));
        }
        assert_eq!(Status::from_input("weird"), None);
    }

    fn turn(state: &str, waiting: Option<&'static str>) -> Option<TurnView> {
        Some(TurnView {
            state: state.into(),
            waiting,
        })
    }

    #[test]
    fn blocking_has_manual_waiting_failure_and_stop_and_never_when_finished() {
        assert_eq!(
            blocked(InProgress, " needs keys ", None),
            Some(Blocked::Manual("needs keys".into()))
        );
        assert_eq!(
            blocked(InProgress, "", turn("running", Some("approval"))),
            Some(Blocked::Approval)
        );
        assert_eq!(
            blocked(Todo, "", turn("running", Some("question"))),
            Some(Blocked::Question)
        );
        for state in ["failed", "timed_out", "interrupted"] {
            assert_eq!(
                blocked(InProgress, "", turn(state, None)),
                Some(Blocked::Failed)
            );
        }
        assert_eq!(
            blocked(Review, "", turn("cancelled", None)),
            Some(Blocked::Stopped)
        );
        assert_eq!(blocked(InProgress, "", turn("running", None)), None);
        assert_eq!(blocked(InProgress, "", turn("completed", None)), None);
        assert_eq!(blocked(InProgress, "", None), None);
        for finished in [Done, Closed] {
            assert_eq!(blocked(finished, "manual", turn("failed", None)), None);
            assert_eq!(
                blocked(finished, "", turn("running", Some("approval"))),
                None
            );
        }
    }

    #[test]
    fn progress_counts_or_weighs_and_ignores_closed() {
        assert_eq!(progress(&[]), 0);
        assert_eq!(progress(&[(Closed, 5), (Closed, 0)]), 0);
        assert_eq!(progress(&[(Done, 0), (Todo, 0), (Closed, 0)]), 50);
        assert_eq!(progress(&[(Done, 0), (Todo, 0), (Review, 0)]), 33);
        // Weighted: 60 of 60+30+10 = 60%; the closed one does not count.
        assert_eq!(
            progress(&[(Done, 60), (InProgress, 30), (Todo, 10), (Closed, 500)]),
            60
        );
        assert_eq!(progress(&[(Done, 10), (Done, 0)]), 100);
    }

    #[test]
    fn overdue_uses_the_workspace_calendar_day() {
        // 16:30 UTC is 00:30 the next day in Kuala Lumpur (UTC+8).
        let now = chrono::Utc
            .with_ymd_and_hms(2026, 12, 7, 16, 30, 0)
            .unwrap()
            .timestamp_millis();
        let today = today_in("Asia/Kuala_Lumpur", now);
        assert_eq!(today, "2026-12-08");
        assert_eq!(today_in("UTC", now), "2026-12-07");
        assert_eq!(today_in("Not/AZone", now), "2026-12-07");
        assert!(!overdue(InProgress, "2026-12-08", &today));
        assert!(overdue(InProgress, "2026-12-07", &today));
        assert!(!overdue(Done, "2026-12-07", &today));
        assert!(!overdue(Closed, "2026-12-01", &today));
        assert!(!overdue(Todo, "", &today));
    }

    #[test]
    fn workdays_skip_weekends_and_due_only_is_one_day() {
        // 2026-12-04 is a Friday.
        assert_eq!(
            workdays("2026-12-04", "2026-12-08"),
            ["2026-12-04", "2026-12-07", "2026-12-08"]
        );
        assert_eq!(workdays("", "2026-12-05"), ["2026-12-05"]);
        assert!(workdays("2026-12-05", "2026-12-06").is_empty());
        assert!(workdays("", "").is_empty());
        assert_eq!(workdays("2026-12-08", "2026-12-08"), ["2026-12-08"]);
    }

    #[test]
    fn spread_splits_evenly_with_remainder_last() {
        assert_eq!(
            spread(100, "2026-12-04", "2026-12-08"),
            [
                ("2026-12-04".to_string(), 33),
                ("2026-12-07".to_string(), 33),
                ("2026-12-08".to_string(), 34)
            ]
        );
        assert_eq!(
            spread(90, "", "2026-12-09"),
            [("2026-12-09".to_string(), 90)]
        );
        assert_eq!(
            spread(60, "2026-12-05", "2026-12-06"),
            [("2026-12-06".to_string(), 60)]
        );
        assert!(spread(60, "", "").is_empty());
        assert_eq!(
            spread(45, "2026-12-07", ""),
            [("2026-12-07".to_string(), 45)]
        );
        assert!(spread(0, "2026-12-04", "2026-12-08").is_empty());
    }
}
