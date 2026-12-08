//! `GET /work-items-overview`: key numbers, the per-goal timeline and the
//! person/Agent × day workload, all in the workspace's calendar.
use super::api::{Ctx, invalid, live};
use super::model::{self, Status};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        ai_conversations as conversations, ai_turns as turns, work_item_events as events,
        work_items as items,
    },
    error::{Json, Query, Result},
    snowflake::Id,
    state::AppState,
};
use axum::extract::State;
use chrono::{Datelike, Duration, NaiveDate};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Longest workload range, so the grid stays bounded.
const MAX_DAYS: i64 = 62;
const ENDED: [&str; 5] = [
    "completed",
    "failed",
    "timed_out",
    "interrupted",
    "cancelled",
];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    goal: Option<Id>,
    #[serde(default)]
    assignee_kind: String,
    #[serde(default)]
    assignee_id: Option<Id>,
}

pub async fn overview(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    Ok(Json(
        overview_at(&s.db, scope.workspace_id, params, db::now()).await?,
    ))
}

fn week_of(day: NaiveDate) -> (NaiveDate, NaiveDate) {
    let monday = day - Duration::days(i64::from(day.weekday().num_days_from_monday()));
    (monday, monday + Duration::days(6))
}

/// A goal and everything under it (sub-goals, their tasks/defects).
pub(crate) fn subtree(all: &[items::Model], goal: i64) -> HashSet<i64> {
    let mut keep = HashSet::from([goal]);
    let mut grew = true;
    while grew {
        grew = false;
        for row in all {
            if keep.contains(&row.parent_id) && keep.insert(row.id) {
                grew = true;
            }
        }
    }
    keep
}

/// Tasks/defects behind a key number (`total`, `in_progress`, `done`,
/// `blocked`, `overdue`, `due_this_week`), with the same definitions the
/// overview counts with; the list endpoint narrows to them with `?focus=`.
pub(crate) async fn focus_ids_at(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    focus: &str,
    now: i64,
) -> Result<Vec<i64>> {
    if !matches!(
        focus,
        "total" | "in_progress" | "done" | "blocked" | "overdue" | "due_this_week"
    ) {
        return Err(invalid());
    }
    let leaves = live(workspace_id)
        .filter(items::Column::Kind.is_not_in(["goal", "requirement"]))
        .all(conn)
        .await?;
    let ctx = Ctx::load_at(conn, workspace_id, &leaves, now).await?;
    let (monday, sunday) = week_of(model::parse_date(&ctx.today).ok_or_else(invalid)?);
    Ok(leaves
        .iter()
        .filter(|r| {
            let status = Status::parse(&r.status);
            match focus {
                "total" => true,
                "in_progress" => status == Status::InProgress,
                "done" => status == Status::Done,
                "blocked" => ctx.blocked(r).is_some(),
                "overdue" => model::overdue(status, &r.due_date, &ctx.today),
                _ => {
                    !status.finished()
                        && model::parse_date(&r.due_date)
                            .is_some_and(|d| d >= monday && d <= sunday)
                }
            }
        })
        .map(|r| r.id)
        .collect())
}

fn text(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

pub(crate) async fn overview_at(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    params: Params,
    now: i64,
) -> Result<Value> {
    let all = live(workspace_id).all(conn).await?;
    let ctx = Ctx::load_at(conn, workspace_id, &all, now).await?;
    let today = model::parse_date(&ctx.today).ok_or_else(invalid)?;
    let (monday, sunday) = week_of(today);
    let from = match params.from.as_str() {
        "" => monday,
        v => model::parse_date(v).ok_or_else(invalid)?,
    };
    let to = match params.to.as_str() {
        "" => sunday,
        v => model::parse_date(v).ok_or_else(invalid)?,
    };
    if to < from || (to - from).num_days() >= MAX_DAYS {
        return Err(invalid());
    }

    // Scope: a goal's subtree, then an assignee among tasks/defects.
    let mut scoped: Vec<&items::Model> = all.iter().collect();
    if let Some(goal) = params.goal.map(i64::from).filter(|g| *g != 0) {
        let keep = subtree(&all, goal);
        scoped.retain(|r| keep.contains(&r.id));
    }
    // Rooms are gathered before the assignee filter: an Agent's earlier work
    // counts even on items now assigned to someone else.
    let worked: Vec<(i64, i64)> = scoped
        .iter()
        .filter(|r| !super::api::container(&r.kind))
        .map(|r| (r.id, r.conversation_id))
        .collect();
    let assignee = params.assignee_id.map(i64::from).unwrap_or(0);
    if !params.assignee_kind.is_empty() {
        // Items they help with count as theirs too.
        let helping: HashSet<i64> = if assignee == 0 {
            HashSet::new()
        } else {
            super::api::collaborators_of(conn, scoped.iter().map(|r| r.id).collect())
                .await?
                .into_iter()
                .filter(|(_, list)| {
                    list.iter()
                        .any(|(kind, id)| *kind == params.assignee_kind && *id == assignee)
                })
                .map(|(item, _)| item)
                .collect()
        };
        scoped.retain(|r| {
            super::api::container(&r.kind)
                || helping.contains(&r.id)
                || (r.assignee_kind == params.assignee_kind
                    && (assignee == 0 || r.assignee_id == assignee))
        });
    }
    let leaves: Vec<&items::Model> = scoped
        .iter()
        .copied()
        .filter(|r| !super::api::container(&r.kind))
        .collect();

    let status = |r: &items::Model| Status::parse(&r.status);
    let in_week = |due: &str| model::parse_date(due).is_some_and(|d| d >= monday && d <= sunday);
    // The same key numbers per type, so each one can open that type's own list.
    let counts = |kind: Option<&str>| {
        let rows: Vec<&&items::Model> = leaves
            .iter()
            .filter(|r| kind.is_none_or(|k| r.kind == k))
            .collect();
        json!({
            "total": rows.len(),
            "done": rows.iter().filter(|r| status(r) == Status::Done).count(),
            "in_progress": rows.iter().filter(|r| status(r) == Status::InProgress).count(),
            "blocked": rows.iter().filter(|r| ctx.blocked(r).is_some()).count(),
            "overdue": rows.iter().filter(|r| model::overdue(status(r), &r.due_date, &ctx.today)).count(),
            "due_this_week": rows.iter().filter(|r| !status(r).finished() && in_week(&r.due_date)).count(),
        })
    };
    let mut stats = counts(None);
    stats["done_percent"] = json!(model::progress(
        &leaves
            .iter()
            .map(|r| (status(r), r.estimate_minutes))
            .collect::<Vec<_>>()
    ));
    stats["by_kind"] = json!({ "task": counts(Some("task")), "defect": counts(Some("defect")) });
    // A task under a requirement belongs to the requirement's goal.
    let by_id: HashMap<i64, &items::Model> = all.iter().map(|r| (r.id, r)).collect();
    let goal_of = |r: &items::Model| match by_id.get(&r.parent_id) {
        Some(parent) if parent.kind == "requirement" => parent.parent_id,
        _ => r.parent_id,
    };

    // Timeline: each goal with its dated direct tasks/defects; ungrouped last.
    let dated = |r: &&items::Model| !r.start_date.is_empty() || !r.due_date.is_empty();
    let mut goals: Vec<&items::Model> = scoped
        .iter()
        .copied()
        .filter(|r| r.kind == "goal")
        .collect();
    goals.sort_by_key(|g| g.number);
    let goal_ids: HashSet<i64> = goals.iter().map(|g| g.id).collect();
    let rows_of = |parent: Option<i64>| {
        let mut rows: Vec<Value> = Vec::new();
        let mut picked: Vec<&items::Model> = leaves
            .iter()
            .copied()
            .filter(dated)
            .filter(|r| match parent {
                Some(p) => goal_of(r) == p,
                None => !goal_ids.contains(&goal_of(r)),
            })
            .collect();
        let start = |r: &items::Model| {
            if r.start_date.is_empty() {
                r.due_date.clone()
            } else {
                r.start_date.clone()
            }
        };
        picked.sort_by_key(|r| (start(r), r.due_date.clone(), r.number));
        rows.extend(picked.into_iter().map(|r| ctx.json(r)));
        rows
    };
    let mut timeline: Vec<Value> = goals
        .iter()
        .map(|g| json!({"goal": ctx.json(g), "items": rows_of(Some(g.id))}))
        .collect();
    let loose = rows_of(None);
    if !loose.is_empty() {
        timeline.push(json!({"goal": null, "items": loose}));
    }
    let unscheduled: Vec<Value> = leaves
        .iter()
        .filter(|r| !dated(r))
        .map(|r| ctx.json(r))
        .collect();

    // Workload: people by spread estimates, Agents by measured turn time.
    let days: Vec<String> = (0..=(to - from).num_days())
        .map(|i| text(from + Duration::days(i)))
        .collect();
    let mut load: BTreeMap<(String, i64), (BTreeMap<String, i64>, usize)> = BTreeMap::new();
    for r in leaves
        .iter()
        .filter(|r| !status(r).finished() && !r.assignee_kind.is_empty())
    {
        let entry = load
            .entry((r.assignee_kind.clone(), r.assignee_id))
            .or_default();
        if r.assignee_kind == "user" {
            if r.due_date.is_empty() && r.start_date.is_empty() {
                entry.1 += 1;
            }
            for (day, minutes) in model::spread(r.estimate_minutes, &r.start_date, &r.due_date) {
                *entry.0.entry(day).or_default() += i64::from(minutes);
            }
        }
    }
    // Every room an item has had, not just the current one: time an Agent
    // spent stays its own after the item is reassigned. The room's Agent is
    // the one credited.
    let mut rooms: HashSet<i64> = worked.iter().map(|w| w.1).filter(|&c| c != 0).collect();
    let leaf_ids: Vec<i64> = worked.iter().map(|w| w.0).collect();
    if !leaf_ids.is_empty() {
        for e in events::Entity::find()
            .filter(events::Column::WorkspaceId.eq(workspace_id))
            .filter(events::Column::Action.eq("agent_started"))
            .filter(events::Column::WorkItemId.is_in(leaf_ids))
            .all(conn)
            .await?
        {
            let detail: Value = serde_json::from_str(&e.detail).unwrap_or_default();
            for key in ["conversation_id", "previous_conversation_id"] {
                if let Some(c) = detail[key].as_str().and_then(|v| v.parse::<i64>().ok())
                    && c != 0
                {
                    rooms.insert(c);
                }
            }
        }
    }
    // The current Agent's room is its own; a room's recorded Agent decides
    // the rest (and wins where both are known).
    let mut agent_of: HashMap<i64, i64> = leaves
        .iter()
        .filter(|r| r.assignee_kind == "agent" && r.conversation_id != 0)
        .map(|r| (r.conversation_id, r.assignee_id))
        .collect();
    if !rooms.is_empty() {
        agent_of.extend(
            conversations::Entity::find()
                .filter(conversations::Column::WorkspaceId.eq(workspace_id))
                .filter(conversations::Column::Id.is_in(rooms))
                .filter(conversations::Column::AgentId.gt(0))
                .all(conn)
                .await?
                .into_iter()
                .map(|c| (c.id, c.agent_id)),
        );
    }
    if !agent_of.is_empty() {
        let first = text(from);
        let last = text(to);
        // Widen by a day each side for time-zone offsets; dates decide below.
        let window = from
            .and_hms_opt(0, 0, 0)
            .map_or(0, |t| t.and_utc().timestamp_millis())
            - 86_400_000;
        for turn in turns::Entity::find()
            .filter(turns::Column::ConversationId.is_in(agent_of.keys().copied()))
            .filter(turns::Column::State.is_in(ENDED))
            .filter(turns::Column::Purpose.ne("introduction"))
            .filter(turns::Column::UpdatedAt.gte(window))
            .all(conn)
            .await?
        {
            let day = text(model::date_in(&ctx.timezone, turn.updated_at));
            if day < first || day > last {
                continue;
            }
            let agent = agent_of[&turn.conversation_id];
            let entry = load.entry(("agent".into(), agent)).or_default();
            *entry.0.entry(day).or_default() +=
                ((turn.updated_at - turn.created_at).max(0) + 30_000) / 60_000;
        }
    }
    if !params.assignee_kind.is_empty() {
        load.retain(|(kind, id), _| {
            *kind == params.assignee_kind && (assignee == 0 || *id == assignee)
        });
    }
    let workload: Vec<Value> = load
        .iter()
        .map(|((kind, id), (per_day, unscheduled))| {
            json!({
                "assignee": ctx.assignee(kind, *id).unwrap_or_else(|| json!({"kind": kind, "id": Id::from(*id), "name": "", "avatar": null})),
                "days": days.iter().map(|d| json!({"date": d, "minutes": per_day.get(d).copied().unwrap_or(0)})).collect::<Vec<_>>(),
                "unscheduled_count": unscheduled,
            })
        })
        .collect();

    Ok(json!({
        "today": ctx.today,
        "from": text(from),
        "to": text(to),
        "stats": stats,
        "timeline": timeline,
        "unscheduled": unscheduled,
        "workload": workload,
    }))
}
