//! Reports (Jira reports / PingCode 度量): velocity of finished iterations,
//! cumulative flow, cycle and lead time, and one iteration's report, each with
//! a plain-text reading anyone can paste. Everything counts tasks and defects
//! (closed counts as finished); logged hours are only a reference. History is
//! rebuilt from `work_item_events`, on days of the workspace's calendar.
use super::api::{container, invalid, live};
use super::model::{self, Status};
use super::planning::{self, live_iteration, plan_invalid};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        iterations, work_item_events as events, work_item_worklogs as worklogs,
        work_items as items, workspaces,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::{self, Message},
    snowflake::Id,
    state::AppState,
};
use axum::extract::State;
use chrono::{Duration, NaiveDate};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Longest range a report covers, so the flow stays bounded.
const MAX_DAYS: i64 = 92;
/// The range when none is given: the last 30 days.
const DEFAULT_DAYS: i64 = 30;
const DEFAULT_ITERATIONS: usize = 6;
const MAX_ITERATIONS: usize = 12;
/// Upper bounds (in days) of the cycle/lead time histogram; the last bucket is open.
pub(crate) const BUCKET_DAYS: [f64; 6] = [1.0, 2.0, 4.0, 7.0, 14.0, 30.0];

// ---------------------------------------------------------------- history

/// A value from a day on (the end of that day wins among same-day changes).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Change<T> {
    pub at: i64,
    pub day: NaiveDate,
    pub value: T,
}

/// One task or defect with its status and iteration over time; both start at
/// its creation.
#[derive(Clone, Debug)]
pub(crate) struct Track {
    pub id: i64,
    pub number: i64,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub created_at: i64,
    pub created: NaiveDate,
    pub statuses: Vec<Change<Status>>,
    pub iterations: Vec<Change<i64>>,
}

fn value_on<T: Copy>(changes: &[Change<T>], day: NaiveDate) -> Option<T> {
    changes.iter().rev().find(|c| c.day <= day).map(|c| c.value)
}

fn id_in(value: &Value) -> Option<i64> {
    value
        .as_str()
        .and_then(|v| v.parse().ok())
        .or_else(|| value.as_i64())
}

impl Track {
    /// Status at the end of `day`; `None` before the item existed.
    pub fn status_on(&self, day: NaiveDate) -> Option<Status> {
        value_on(&self.statuses, day)
    }
    /// Iteration (0 for none) at the end of `day`.
    pub fn iteration_on(&self, day: NaiveDate) -> Option<i64> {
        value_on(&self.iterations, day)
    }
    /// In `it` at the end of some day in `from..=to`.
    fn ever_in(&self, it: i64, from: NaiveDate, to: NaiveDate) -> bool {
        from <= to
            && (self.iteration_on(from) == Some(it)
                || self
                    .iterations
                    .iter()
                    .any(|c| c.day > from && c.day <= to && self.iteration_on(c.day) == Some(it)))
    }
    /// The last day up to `day` it moved out of `it`.
    fn left_on(&self, it: i64, day: NaiveDate) -> Option<NaiveDate> {
        self.iterations
            .windows(2)
            .filter(|w| w[1].day <= day && w[0].value == it && w[1].value != it)
            .map(|w| w[1].day)
            .last()
    }
}

/// Rebuilds each item's history from its `status` and `iteration_id`
/// events. Where the events end somewhere other than the stored row (older
/// data, direct imports), the row wins from its last update on.
pub(crate) fn tracks(rows: &[items::Model], history: &[events::Model], tz: &str) -> Vec<Track> {
    let mut by_item: HashMap<i64, Vec<&events::Model>> = HashMap::new();
    for e in history {
        by_item.entry(e.work_item_id).or_default().push(e);
    }
    let day = |ms: i64| model::date_in(tz, ms);
    rows.iter()
        .map(|row| {
            let mut list = by_item.remove(&row.id).unwrap_or_default();
            list.sort_by_key(|e| (e.created_at, e.id));
            let mut statuses = vec![Change {
                at: row.created_at,
                day: day(row.created_at),
                value: Status::Todo,
            }];
            let mut moves: Vec<(i64, i64, i64)> = Vec::new();
            for e in list {
                let at = e.created_at.max(row.created_at);
                let detail: Value = serde_json::from_str(&e.detail).unwrap_or_default();
                match e.action.as_str() {
                    "status" => {
                        if let Some(status) = detail["after"].as_str().and_then(Status::from_input)
                        {
                            statuses.push(Change {
                                at,
                                day: day(at),
                                value: status,
                            });
                        }
                    }
                    "updated" => {
                        let change = &detail["iteration_id"];
                        if let (Some(before), Some(after)) =
                            (id_in(&change["before"]), id_in(&change["after"]))
                        {
                            moves.push((at, before, after));
                        }
                    }
                    _ => {}
                }
            }
            let current = Status::parse(&row.status);
            if statuses.last().is_some_and(|c| c.value != current) {
                let at = if current.finished() && row.closed_at > 0 {
                    row.closed_at
                } else {
                    row.updated_at
                }
                .max(statuses.last().map_or(0, |c| c.at));
                statuses.push(Change {
                    at,
                    day: day(at),
                    value: current,
                });
            }
            let first = moves.first().map_or(row.iteration_id, |m| m.1);
            let mut iterations = vec![Change {
                at: row.created_at,
                day: day(row.created_at),
                value: first,
            }];
            iterations.extend(moves.into_iter().map(|(at, _, after)| Change {
                at,
                day: day(at),
                value: after,
            }));
            if iterations
                .last()
                .is_some_and(|c| c.value != row.iteration_id)
            {
                let at = row.updated_at.max(iterations.last().map_or(0, |c| c.at));
                iterations.push(Change {
                    at,
                    day: day(at),
                    value: row.iteration_id,
                });
            }
            Track {
                id: row.id,
                number: row.number,
                kind: row.kind.clone(),
                title: row.title.clone(),
                status: row.status.clone(),
                created_at: row.created_at,
                created: day(row.created_at),
                statuses,
                iterations,
            }
        })
        .collect()
}

// ---------------------------------------------------------------- iterations

/// What happened to an iteration's work between its first and last day.
#[derive(Default, Debug)]
pub(crate) struct Sprint<'a> {
    /// In it at the end of its first day.
    pub committed: Vec<&'a Track>,
    /// Planned into it after the first day.
    pub added: Vec<&'a Track>,
    /// Moved out before the last day.
    pub removed: Vec<&'a Track>,
    /// Still in it at the end and finished (done or closed).
    pub completed: Vec<&'a Track>,
    /// Still in it at the end (or moved on that day) and unfinished.
    pub carried_over: Vec<&'a Track>,
    /// Defects of its scope created during it.
    pub defects_found: Vec<&'a Track>,
}

impl Sprint<'_> {
    pub fn planned(&self) -> usize {
        self.completed.len() + self.carried_over.len()
    }
    pub fn percent(&self) -> usize {
        match self.planned() {
            0 => 0,
            n => self.completed.len() * 100 / n,
        }
    }
}

/// An iteration's work between `start` and `end` (inclusive days). Moving
/// unfinished items on on the last day still counts them as carried over.
pub(crate) fn sprint(tracks: &[Track], it: i64, start: NaiveDate, end: NaiveDate) -> Sprint<'_> {
    let mut out = Sprint::default();
    for t in tracks {
        let committed = t.iteration_on(start) == Some(it);
        let added = !committed && t.ever_in(it, start + Duration::days(1), end);
        if !committed && !added {
            continue;
        }
        if committed {
            out.committed.push(t);
        } else {
            out.added.push(t);
        }
        if t.kind == "defect" && t.created >= start && t.created <= end {
            out.defects_found.push(t);
        }
        let at_close = t.iteration_on(end) == Some(it) || t.left_on(it, end) == Some(end);
        if !at_close {
            out.removed.push(t);
        } else if t.status_on(end).is_some_and(Status::finished) {
            out.completed.push(t);
        } else {
            out.carried_over.push(t);
        }
    }
    out
}

fn dates_of(it: &iterations::Model) -> Option<(NaiveDate, NaiveDate)> {
    let start = model::parse_date(&it.start_date)?;
    let end = model::parse_date(&it.due_date)?;
    (start <= end).then_some((start, end))
}

/// Minutes logged on these items on days in `from..=to`.
fn logged(logs: &[worklogs::Model], ids: &[i64], from: NaiveDate, to: NaiveDate) -> i64 {
    let (from, to) = (text(from), text(to));
    logs.iter()
        .filter(|l| ids.contains(&l.work_item_id) && l.work_date >= from && l.work_date <= to)
        .map(|l| i64::from(l.minutes))
        .sum()
}

// ---------------------------------------------------------------- flow and time

/// Items per status at the end of each day in `from..=to`.
pub(crate) fn flow(tracks: &[Track], from: NaiveDate, to: NaiveDate) -> Vec<Value> {
    (0..=(to - from).num_days())
        .map(|offset| {
            let day = from + Duration::days(offset);
            let mut counts: HashMap<Status, usize> = HashMap::new();
            for status in tracks.iter().filter_map(|t| t.status_on(day)) {
                *counts.entry(status).or_default() += 1;
            }
            let mut row = json!({"day": text(day)});
            for status in Status::ALL {
                row[status.as_str()] = json!(counts.get(&status).copied().unwrap_or(0));
            }
            row
        })
        .collect()
}

/// One item finished in a range: hours from creation (lead) and from first
/// starting (cycle) to its last finish.
#[derive(Clone, Debug)]
pub(crate) struct Finish {
    pub kind: String,
    pub lead_hours: f64,
    pub cycle_hours: Option<f64>,
}

/// Items whose last finish up to `to` falls in `from..=to` and that are still
/// finished at the end of `to`. Closed items that never started (won't do)
/// are left out: they took no time.
pub(crate) fn finishes(tracks: &[Track], from: NaiveDate, to: NaiveDate) -> Vec<Finish> {
    let mut out = Vec::new();
    for t in tracks {
        if !t.status_on(to).is_some_and(Status::finished) {
            continue;
        }
        let Some(index) = (1..t.statuses.len()).rev().find(|&i| {
            t.statuses[i].day <= to
                && t.statuses[i].value.finished()
                && !t.statuses[i - 1].value.finished()
        }) else {
            continue;
        };
        let end = t.statuses[index];
        if end.day < from {
            continue;
        }
        let started = t.statuses[..index]
            .iter()
            .find(|c| c.value == Status::InProgress);
        if end.value == Status::Closed && started.is_none() {
            continue;
        }
        let hours = |ms: i64| ms.max(0) as f64 / 3_600_000.0;
        out.push(Finish {
            kind: t.kind.clone(),
            lead_hours: hours(end.at - t.created_at),
            cycle_hours: started.map(|s| hours(end.at - s.at)),
        });
    }
    out
}

/// Linear-interpolated percentile (0–1) of sorted values.
pub(crate) fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    let last = sorted.len().checked_sub(1)?;
    let position = p * last as f64;
    let (low, high) = (position.floor() as usize, position.ceil() as usize);
    Some(sorted[low] + (sorted[high] - sorted[low]) * (position - low as f64))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Count, median, 85th percentile and average in hours, and a histogram by days.
pub(crate) fn time_stats(values: impl Iterator<Item = f64>) -> Value {
    let mut sorted: Vec<f64> = values.collect();
    sorted.sort_by(f64::total_cmp);
    let mut buckets = vec![0usize; BUCKET_DAYS.len() + 1];
    for hours in &sorted {
        let days = hours / 24.0;
        let index = BUCKET_DAYS
            .iter()
            .position(|limit| days < *limit)
            .unwrap_or(BUCKET_DAYS.len());
        buckets[index] += 1;
    }
    let average = (!sorted.is_empty()).then(|| sorted.iter().sum::<f64>() / sorted.len() as f64);
    json!({
        "count": sorted.len(),
        "median_hours": percentile(&sorted, 0.5).map(round1),
        "p85_hours": percentile(&sorted, 0.85).map(round1),
        "average_hours": average.map(round1),
        "buckets": buckets,
    })
}

pub(crate) fn cycle_time(done: &[Finish]) -> Value {
    let part = |kind: Option<&str>| {
        let rows: Vec<&Finish> = done
            .iter()
            .filter(|f| kind.is_none_or(|k| f.kind == k))
            .collect();
        json!({
            "count": rows.len(),
            "lead": time_stats(rows.iter().map(|f| f.lead_hours)),
            "cycle": time_stats(rows.iter().filter_map(|f| f.cycle_hours)),
        })
    };
    json!({
        "bucket_days": BUCKET_DAYS,
        "all": part(None),
        "task": part(Some("task")),
        "defect": part(Some("defect")),
    })
}

// ---------------------------------------------------------------- endpoints

fn text(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

async fn timezone_of(conn: &impl ConnectionTrait, workspace_id: Id) -> Result<String> {
    Ok(workspaces::Entity::find_by_id(i64::from(workspace_id))
        .one(conn)
        .await?
        .and_then(|w| w.timezone)
        .unwrap_or_else(|| "UTC".to_owned()))
}

/// Tasks and defects (optionally one kind) with their history.
async fn load_tracks(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    kind: &str,
    tz: &str,
) -> Result<Vec<Track>> {
    let rows: Vec<items::Model> = live(workspace_id)
        .all(conn)
        .await?
        .into_iter()
        .filter(|r| !container(&r.kind) && (kind.is_empty() || r.kind == kind))
        .collect();
    let history = events::Entity::find()
        .filter(events::Column::WorkspaceId.eq(workspace_id))
        .filter(events::Column::Action.is_in(["status", "updated"]))
        .all(conn)
        .await?;
    Ok(tracks(&rows, &history, tz))
}

async fn logs_since(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    from: NaiveDate,
) -> Result<Vec<worklogs::Model>> {
    Ok(worklogs::Entity::find()
        .filter(worklogs::Column::WorkspaceId.eq(workspace_id))
        .filter(worklogs::Column::WorkDate.gte(text(from)))
        .all(conn)
        .await?)
}

fn say(key: &str, values: &[(&str, String)]) -> String {
    let mut message = Message::new(format!("collaboration.report.{key}"));
    for (name, value) in values {
        message = message.with(*name, value.clone());
    }
    i18n::render(i18n::current_locale(), &message)
}

fn days_text(hours: f64) -> String {
    format!("{:.1}", hours / 24.0)
}

/// "Rose"/"fell" only for a change of at least 2 items and 20%.
fn notable(before: usize, after: usize) -> Option<&'static str> {
    let (b, a) = (before as f64, after as f64);
    if before.abs_diff(after) < 2 || (a - b).abs() < b * 0.2 {
        return None;
    }
    Some(if after > before { "up" } else { "down" })
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    /// `task` or `defect`; both when empty.
    #[serde(default)]
    kind: String,
    /// How many finished iterations the velocity shows (1–12, default 6).
    #[serde(default)]
    iterations: Option<usize>,
}

/// `GET /work-items-reports`: velocity, cumulative flow, cycle/lead time and
/// key numbers over a range (default the last 30 days), with a plain reading.
pub async fn report(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    Ok(Json(
        report_at(&s.db, scope.workspace_id, params, db::now()).await?,
    ))
}

pub(crate) async fn report_at(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    params: Params,
    now: i64,
) -> Result<Value> {
    let tz = timezone_of(conn, workspace_id).await?;
    let today = model::date_in(&tz, now);
    let to = match params.to.as_str() {
        "" => today,
        v => model::parse_date(v).ok_or_else(invalid)?,
    };
    let from = match params.from.as_str() {
        "" => to - Duration::days(DEFAULT_DAYS - 1),
        v => model::parse_date(v).ok_or_else(invalid)?,
    };
    let count = params.iterations.unwrap_or(DEFAULT_ITERATIONS);
    if to < from
        || (to - from).num_days() >= MAX_DAYS
        || !matches!(params.kind.as_str(), "" | "task" | "defect")
        || !(1..=MAX_ITERATIONS).contains(&count)
    {
        return Err(invalid());
    }
    let tracks = load_tracks(conn, workspace_id, &params.kind, &tz).await?;

    // Velocity: the last finished iterations, oldest first.
    let mut finished: Vec<(iterations::Model, NaiveDate, NaiveDate)> = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(workspace_id))
        .filter(iterations::Column::DeletedAt.eq(0))
        .filter(iterations::Column::Status.eq("done"))
        .all(conn)
        .await?
        .into_iter()
        .filter_map(|it| dates_of(&it).map(|(a, b)| (it, a, b)))
        .collect();
    finished.sort_by_key(|(it, _, end)| (std::cmp::Reverse(*end), std::cmp::Reverse(it.id)));
    finished.truncate(count);
    finished.reverse();
    let days = (to - from).num_days() + 1;
    let before = from - Duration::days(days);
    let earliest = finished
        .iter()
        .map(|(_, start, _)| *start)
        .chain([before])
        .min()
        .unwrap_or(before);
    let logs = logs_since(conn, workspace_id, earliest).await?;
    let velocity: Vec<Value> = finished
        .iter()
        .map(|(it, start, end)| {
            let sp = sprint(&tracks, it.id, *start, *end);
            let ids: Vec<i64> = sp.committed.iter().chain(&sp.added).map(|t| t.id).collect();
            json!({
                "id": Id::from(it.id), "name": it.name, "start_date": it.start_date, "due_date": it.due_date,
                "committed": sp.committed.len(), "added": sp.added.len(), "removed": sp.removed.len(),
                "completed": sp.completed.len(), "carried_over": sp.carried_over.len(),
                "defects_found": sp.defects_found.len(),
                "logged_minutes": logged(&logs, &ids, *start, *end),
            })
        })
        .collect();

    let done = finishes(&tracks, from, to);
    let previous = finishes(&tracks, before, from - Duration::days(1));
    let created_in = |a: NaiveDate, b: NaiveDate| {
        tracks
            .iter()
            .filter(|t| t.created >= a && t.created <= b)
            .collect::<Vec<_>>()
    };
    let open_on = |day: NaiveDate| {
        tracks
            .iter()
            .filter(|t| t.status_on(day).is_some_and(|s| !s.finished()))
            .count()
    };
    let created = created_in(from, to);
    let defects = created.iter().filter(|t| t.kind == "defect").count();
    let defects_before = created_in(before, from - Duration::days(1))
        .iter()
        .filter(|t| t.kind == "defect")
        .count();
    let wip = tracks
        .iter()
        .filter(|t| {
            matches!(
                t.status_on(to),
                Some(Status::InProgress) | Some(Status::Review)
            )
        })
        .count();
    let all_ids: Vec<i64> = tracks.iter().map(|t| t.id).collect();
    let minutes = logged(&logs, &all_ids, from, to);
    let finished_count = |kind: &str| done.iter().filter(|f| f.kind == kind).count();
    let totals = json!({
        "finished": done.len(),
        "finished_tasks": finished_count("task"),
        "finished_defects": finished_count("defect"),
        "created": created.len(),
        "defects_found": defects,
        "open_before": open_on(from - Duration::days(1)),
        "open_after": open_on(to),
        "wip": wip,
        "logged_minutes": minutes,
        "previous": {"from": text(before), "to": text(from - Duration::days(1)), "finished": previous.len(), "defects_found": defects_before},
    });
    let cycle = cycle_time(&done);

    // The plain reading: key numbers first, then what changed notably.
    let n = |v: &Value| v.as_u64().unwrap_or(0).to_string();
    let mut lines = vec![say(
        "summary.range",
        &[
            ("from", text(from)),
            ("to", text(to)),
            ("finished", n(&totals["finished"])),
            ("tasks", n(&totals["finished_tasks"])),
            ("defects", n(&totals["finished_defects"])),
            ("created", n(&totals["created"])),
            ("open_before", n(&totals["open_before"])),
            ("open_after", n(&totals["open_after"])),
        ],
    )];
    lines.push(say("summary.wip", &[("wip", wip.to_string())]));
    let hours = |v: &Value| v.as_f64().map(days_text).unwrap_or_default();
    if cycle["all"]["cycle"]["count"].as_u64().unwrap_or(0) > 0 {
        lines.push(say(
            "summary.cycle",
            &[
                ("median", hours(&cycle["all"]["cycle"]["median_hours"])),
                ("p85", hours(&cycle["all"]["cycle"]["p85_hours"])),
                ("lead", hours(&cycle["all"]["lead"]["median_hours"])),
            ],
        ));
    } else {
        lines.push(say("summary.no_finish", &[]));
    }
    match velocity.split_last() {
        Some((last, earlier)) => {
            let completed = last["completed"].as_u64().unwrap_or(0);
            let planned = completed + last["carried_over"].as_u64().unwrap_or(0);
            let all: Vec<u64> = velocity
                .iter()
                .map(|v| v["completed"].as_u64().unwrap_or(0))
                .collect();
            let average = all.iter().sum::<u64>() as f64 / all.len() as f64;
            lines.push(say(
                "summary.velocity",
                &[
                    ("name", last["name"].as_str().unwrap_or_default().to_owned()),
                    ("completed", completed.to_string()),
                    ("planned", planned.to_string()),
                    (
                        "percent",
                        if planned == 0 {
                            0
                        } else {
                            completed * 100 / planned
                        }
                        .to_string(),
                    ),
                    ("carried", n(&last["carried_over"])),
                    ("count", all.len().to_string()),
                    ("average", format!("{average:.1}")),
                ],
            ));
            if !earlier.is_empty() {
                let before = earlier
                    .iter()
                    .map(|v| v["completed"].as_u64().unwrap_or(0))
                    .sum::<u64>() as f64
                    / earlier.len() as f64;
                let c = completed as f64;
                let key = if c < before * 0.8 {
                    Some("summary.velocity_down")
                } else if c > before * 1.2 && c - before >= 1.0 {
                    Some("summary.velocity_up")
                } else {
                    None
                };
                if let Some(key) = key {
                    lines.push(say(
                        key,
                        &[
                            ("name", last["name"].as_str().unwrap_or_default().to_owned()),
                            ("completed", completed.to_string()),
                            ("average", format!("{before:.1}")),
                        ],
                    ));
                }
            }
        }
        None => lines.push(say("summary.no_velocity", &[])),
    }
    for (key, before, after) in [
        ("throughput", previous.len(), done.len()),
        ("defects", defects_before, defects),
    ] {
        if let Some(way) = notable(before, after) {
            lines.push(say(
                &format!("summary.{key}_{way}"),
                &[
                    ("before", before.to_string()),
                    ("after", after.to_string()),
                    ("days", days.to_string()),
                ],
            ));
        }
    }
    if minutes > 0 {
        lines.push(say(
            "summary.logged",
            &[("hours", format!("{:.1}", minutes as f64 / 60.0))],
        ));
    }

    Ok(json!({
        "today": text(today),
        "from": text(from),
        "to": text(to),
        "kind": params.kind,
        "velocity": velocity,
        "flow": flow(&tracks, from, to),
        "cycle_time": cycle,
        "totals": totals,
        "summary": lines.join("\n"),
    }))
}

/// `GET /iterations/{id}/report`: committed, added, removed, completed and
/// carried-over work, defects found and the burndown, up to today while the
/// iteration runs.
pub async fn iteration_report(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    Ok(Json(
        iteration_report_at(&s.db, scope.workspace_id, id, db::now()).await?,
    ))
}

pub(crate) async fn iteration_report_at(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    id: Id,
    now: i64,
) -> Result<Value> {
    let it = live_iteration(conn, workspace_id, id.into())
        .await?
        .ok_or_else(ApiError::missing)?;
    let (start, due) = dates_of(&it).ok_or_else(plan_invalid)?;
    let tz = timezone_of(conn, workspace_id).await?;
    let today = model::date_in(&tz, now);
    // Before it starts, the plan as it stands; while it runs, up to today.
    let end = due.min(today).max(start);
    let tracks = load_tracks(conn, workspace_id, "", &tz).await?;
    let sp = sprint(&tracks, it.id, start, end);
    let scope_ids: Vec<i64> = sp.committed.iter().chain(&sp.added).map(|t| t.id).collect();
    let logs = logs_since(conn, workspace_id, start).await?;
    let brief = |list: &[&Track]| {
        list.iter()
            .map(|t| json!({"id": Id::from(t.id), "number": t.number, "kind": t.kind, "title": t.title, "status": t.status}))
            .collect::<Vec<_>>()
    };
    let summary = say(
        "iteration.summary",
        &[
            ("name", it.name.clone()),
            ("start", it.start_date.clone()),
            ("end", text(end)),
            ("completed", sp.completed.len().to_string()),
            ("planned", sp.planned().to_string()),
            ("percent", sp.percent().to_string()),
            ("committed", sp.committed.len().to_string()),
            ("added", sp.added.len().to_string()),
            ("removed", sp.removed.len().to_string()),
            ("carried", sp.carried_over.len().to_string()),
            ("defects", sp.defects_found.len().to_string()),
        ],
    );
    Ok(json!({
        "iteration": {
            "id": Id::from(it.id), "name": it.name, "status": it.status,
            "start_date": it.start_date, "due_date": it.due_date,
        },
        "today": text(today),
        "through": text(end),
        "counts": {
            "committed": sp.committed.len(), "added": sp.added.len(), "removed": sp.removed.len(),
            "completed": sp.completed.len(), "carried_over": sp.carried_over.len(),
            "defects_found": sp.defects_found.len(), "planned": sp.planned(),
        },
        "completion_percent": sp.percent(),
        "items": {
            "committed": brief(&sp.committed), "added": brief(&sp.added), "removed": brief(&sp.removed),
            "completed": brief(&sp.completed), "carried_over": brief(&sp.carried_over),
            "defects_found": brief(&sp.defects_found),
        },
        "logged_minutes": logged(&logs, &scope_ids, start, end),
        "burndown": planning::burndown_of(conn, workspace_id, &it, now).await?,
        "summary": summary,
    }))
}
