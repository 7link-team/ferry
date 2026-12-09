//! Test management (benchmark: Jira Xray / PingCode 测试管理): a library of
//! test cases filed by module and linked to the requirement they verify;
//! test plans for an iteration or a milestone that select cases and record
//! each run's result (passed / failed / blocked / skipped) with a note, who
//! ran it and when. Progress is count based, like the rest of collaboration.
//!
//! A failed result can be linked to the defect raised from it (created with
//! the ordinary work-item API). Cases can be drafted from a requirement: one
//! per acceptance-criteria bullet, or written by an Agent through this API.
use std::collections::{HashMap, HashSet};

use axum::{extract::State, http::StatusCode};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::api::{self, find, live};
use super::planning::{live_iteration, live_milestone};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        test_cases as cases, test_plan_cases as members, test_plans as plans,
        test_results as results, work_items as items,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};

const TITLE_MAX: usize = 200;
const MODULE_MAX: usize = 64;
const PRECONDITIONS_MAX: usize = 5000;
const STEPS_MAX: usize = 50;
const STEP_MAX: usize = 2000;
const TAGS_MAX: usize = 10;
const TAG_MAX: usize = 32;
const NOTE_MAX: usize = 2000;
/// Cases one plan may run.
const PLAN_CASES_MAX: usize = 2000;
/// Cases drafted from one requirement.
const DRAFT_MAX: usize = 50;
pub(crate) const RESULTS: [&str; 4] = ["passed", "failed", "blocked", "skipped"];
const PRIORITIES: [&str; 4] = ["urgent", "high", "medium", "low"];

fn test_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.test_invalid"),
    )
}

fn text(key: &str) -> Message {
    Message::new(key)
}

fn render(message: Message) -> String {
    crate::i18n::render(crate::i18n::current_locale(), &message)
}

fn too_long(value: &str, max: usize) -> bool {
    value.chars().count() > max
}

fn clip(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

// ---------------------------------------------------------------- cases

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    step: String,
    #[serde(default)]
    expected: String,
}

/// The editable fields of a case, checked together.
#[derive(Clone, Debug, PartialEq)]
struct CaseFields {
    title: String,
    module: String,
    preconditions: String,
    steps: Vec<Step>,
    priority: String,
    requirement_id: i64,
    tags: Vec<String>,
}

impl CaseFields {
    fn of(row: &cases::Model) -> Self {
        Self {
            title: row.title.clone(),
            module: row.module.clone(),
            preconditions: row.preconditions.clone(),
            steps: serde_json::from_str(&row.steps).unwrap_or_default(),
            priority: row.priority.clone(),
            requirement_id: row.requirement_id,
            tags: serde_json::from_str(&row.tags).unwrap_or_default(),
        }
    }

    fn apply(mut self, body: CaseBody) -> Self {
        if let Some(v) = body.title {
            self.title = v.trim().to_owned();
        }
        if let Some(v) = body.module {
            self.module = v.trim().to_owned();
        }
        if let Some(v) = body.preconditions {
            self.preconditions = v.trim().to_owned();
        }
        if let Some(v) = body.steps {
            self.steps = v
                .into_iter()
                .map(|s| Step {
                    step: s.step.trim().to_owned(),
                    expected: s.expected.trim().to_owned(),
                })
                .collect();
        }
        if let Some(v) = body.priority {
            self.priority = v;
        }
        if let Some(v) = body.requirement_id {
            self.requirement_id = i64::from(v);
        }
        if let Some(v) = body.tags {
            let mut seen = HashSet::new();
            self.tags = v
                .into_iter()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty() && seen.insert(t.to_lowercase()))
                .collect();
        }
        self
    }

    fn check(&self) -> Result<()> {
        let ok = !self.title.is_empty()
            && !too_long(&self.title, TITLE_MAX)
            && !too_long(&self.module, MODULE_MAX)
            && !too_long(&self.preconditions, PRECONDITIONS_MAX)
            && self.steps.len() <= STEPS_MAX
            && self.steps.iter().all(|s| {
                !s.step.is_empty()
                    && !too_long(&s.step, STEP_MAX)
                    && !too_long(&s.expected, STEP_MAX)
            })
            && PRIORITIES.contains(&self.priority.as_str())
            && self.tags.len() <= TAGS_MAX
            && self.tags.iter().all(|t| !too_long(t, TAG_MAX));
        if ok { Ok(()) } else { Err(test_invalid()) }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CaseBody {
    #[serde(default)]
    title: Option<String>,
    /// The library folder; empty for none.
    #[serde(default)]
    module: Option<String>,
    #[serde(default)]
    preconditions: Option<String>,
    /// Up to 50 of `{"step", "expected"}`, in order.
    #[serde(default)]
    steps: Option<Vec<Step>>,
    /// `urgent`, `high`, `medium` (default) or `low`.
    #[serde(default)]
    priority: Option<String>,
    /// The requirement work item it verifies ("0" for none).
    #[serde(default)]
    requirement_id: Option<Id>,
    /// Up to 10 tags of at most 32 characters.
    #[serde(default)]
    tags: Option<Vec<String>>,
}

fn live_cases(workspace: Id) -> sea_orm::Select<cases::Entity> {
    cases::Entity::find()
        .filter(cases::Column::WorkspaceId.eq(workspace))
        .filter(cases::Column::DeletedAt.eq(0))
}

fn live_plans(workspace: Id) -> sea_orm::Select<plans::Entity> {
    plans::Entity::find()
        .filter(plans::Column::WorkspaceId.eq(workspace))
        .filter(plans::Column::DeletedAt.eq(0))
}

async fn find_case(conn: &impl ConnectionTrait, workspace: Id, id: Id) -> Result<cases::Model> {
    live_cases(workspace)
        .filter(cases::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

async fn find_plan(conn: &impl ConnectionTrait, workspace: Id, id: Id) -> Result<plans::Model> {
    live_plans(workspace)
        .filter(plans::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// A case may only verify a live requirement of the workspace.
async fn check_requirement(conn: &impl ConnectionTrait, workspace: Id, id: i64) -> Result<()> {
    if id == 0 {
        return Ok(());
    }
    let row = live(workspace)
        .filter(items::Column::Id.eq(id))
        .one(conn)
        .await?;
    match row {
        Some(row) if row.kind == "requirement" => Ok(()),
        _ => Err(test_invalid()),
    }
}

/// Everything a page of cases and plans needs, loaded once.
struct Ctx {
    /// Live plans by id.
    plans: HashMap<i64, plans::Model>,
    /// Results of live plans, newest first.
    results: Vec<results::Model>,
    requirements: HashMap<i64, items::Model>,
    people: HashMap<(String, i64), Value>,
}

impl Ctx {
    async fn load(conn: &impl ConnectionTrait, workspace: Id, case_ids: &[i64]) -> Result<Self> {
        let plans: HashMap<i64, plans::Model> = live_plans(workspace)
            .all(conn)
            .await?
            .into_iter()
            .map(|p| (p.id, p))
            .collect();
        let results = if case_ids.is_empty() {
            Vec::new()
        } else {
            results::Entity::find()
                .filter(results::Column::WorkspaceId.eq(workspace))
                .filter(results::Column::CaseId.is_in(case_ids.to_vec()))
                .order_by_desc(results::Column::Id)
                .all(conn)
                .await?
                .into_iter()
                .filter(|r| plans.contains_key(&r.plan_id))
                .collect()
        };
        let requirements = live(workspace)
            .filter(items::Column::Kind.eq("requirement"))
            .all(conn)
            .await?
            .into_iter()
            .map(|r| (r.id, r))
            .collect();
        let mut extra: Vec<(String, i64)> = results
            .iter()
            .map(|r| (r.executor_kind.clone(), r.executor_id))
            .collect();
        extra.sort();
        extra.dedup();
        let people = api::assignees(conn, workspace, &[], &extra).await?;
        Ok(Self {
            plans,
            results,
            requirements,
            people,
        })
    }

    /// The newest result of a case: in one plan, or in any live plan.
    fn latest(&self, case: i64, plan: Option<i64>) -> Option<&results::Model> {
        self.results
            .iter()
            .find(|r| r.case_id == case && plan.is_none_or(|p| r.plan_id == p))
    }

    fn result_json(&self, row: &results::Model) -> Value {
        let key = (row.executor_kind.clone(), row.executor_id);
        json!({
            "id": Id::from(row.id),
            "plan_id": Id::from(row.plan_id),
            "plan_name": self.plans.get(&row.plan_id).map(|p| p.name.as_str()).unwrap_or(""),
            "case_id": Id::from(row.case_id),
            "result": row.result,
            "note": row.note,
            "executor_kind": row.executor_kind,
            "executor_id": Id::from(row.executor_id),
            "executor": self.people.get(&key).cloned().unwrap_or_else(|| json!({"kind": row.executor_kind, "id": Id::from(row.executor_id), "name": "", "avatar": null})),
            "defect_id": Id::from(row.defect_id),
            "executed_at": row.executed_at,
        })
    }

    fn case_json(&self, row: &cases::Model, plan: Option<i64>) -> Value {
        let f = CaseFields::of(row);
        let requirement = self.requirements.get(&row.requirement_id).map(|r| {
            json!({"id": Id::from(r.id), "number": r.number, "title": r.title, "status": r.status})
        });
        json!({
            "id": Id::from(row.id),
            "title": f.title,
            "module": f.module,
            "preconditions": f.preconditions,
            "steps": f.steps,
            "priority": f.priority,
            "requirement_id": Id::from(row.requirement_id),
            "requirement": requirement,
            "tags": f.tags,
            "latest": self.latest(row.id, plan).map(|r| self.result_json(r)),
            "created_at": row.created_at,
            "updated_at": row.updated_at,
        })
    }
}

#[derive(Deserialize, Default)]
pub struct CaseQuery {
    /// Only cases filed under this module ("" lists every module).
    #[serde(default)]
    module: Option<String>,
    /// Only cases verifying this requirement.
    #[serde(default)]
    requirement_id: Option<Id>,
    /// Part of the title, any case.
    #[serde(default)]
    q: Option<String>,
    /// Only cases with this tag.
    #[serde(default)]
    tag: Option<String>,
}

/// `GET /{ws}/test-cases`: the library, filtered, with each case's latest
/// result, and every module with its number of cases.
pub async fn list_cases(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<CaseQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let all = live_cases(scope.workspace_id)
        .order_by_asc(cases::Column::Module)
        .order_by_asc(cases::Column::Id)
        .all(&s.db)
        .await?;
    let mut modules: Vec<(String, usize)> = Vec::new();
    for row in &all {
        match modules.last_mut() {
            Some((name, count)) if *name == row.module => *count += 1,
            _ => modules.push((row.module.clone(), 1)),
        }
    }
    let module = query.module.unwrap_or_default();
    let requirement = query.requirement_id.map(i64::from).unwrap_or(0);
    let q = query.q.unwrap_or_default().trim().to_lowercase();
    let tag = query.tag.unwrap_or_default().trim().to_lowercase();
    let rows: Vec<&cases::Model> = all
        .iter()
        .filter(|r| module.is_empty() || r.module == module)
        .filter(|r| requirement == 0 || r.requirement_id == requirement)
        .filter(|r| q.is_empty() || r.title.to_lowercase().contains(&q))
        .filter(|r| {
            tag.is_empty()
                || CaseFields::of(r)
                    .tags
                    .iter()
                    .any(|t| t.to_lowercase() == tag)
        })
        .collect();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let ctx = Ctx::load(&s.db, scope.workspace_id, &ids).await?;
    Ok(Json(json!({
        "items": rows.iter().map(|r| ctx.case_json(r, None)).collect::<Vec<_>>(),
        "total": rows.len(),
        "modules": modules.iter().map(|(name, count)| json!({"name": name, "count": count})).collect::<Vec<_>>(),
    })))
}

/// `GET /{ws}/test-cases/{id}`: a case with every result recorded for it.
pub async fn get_case(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let row = find_case(&s.db, scope.workspace_id, id).await?;
    let ctx = Ctx::load(&s.db, scope.workspace_id, &[row.id]).await?;
    let mut value = ctx.case_json(&row, None);
    value["results"] = json!(
        ctx.results
            .iter()
            .map(|r| ctx.result_json(r))
            .collect::<Vec<_>>()
    );
    Ok(Json(value))
}

async fn case_view(
    conn: &impl ConnectionTrait,
    workspace: Id,
    row: &cases::Model,
) -> Result<Value> {
    let ctx = Ctx::load(conn, workspace, &[row.id]).await?;
    Ok(ctx.case_json(row, None))
}

/// `POST /{ws}/test-cases`: files a new case in the library.
pub async fn create_case(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<CaseBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    let blank = CaseFields {
        title: String::new(),
        module: String::new(),
        preconditions: String::new(),
        steps: Vec::new(),
        priority: "medium".into(),
        requirement_id: 0,
        tags: Vec::new(),
    };
    let f = blank.apply(body);
    f.check()?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    check_requirement(&tx, scope.workspace_id, f.requirement_id).await?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let row = cases::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        title: f.title,
        module: f.module,
        preconditions: f.preconditions,
        steps: serde_json::to_string(&f.steps).unwrap_or_else(|_| "[]".into()),
        priority: f.priority,
        requirement_id: f.requirement_id,
        tags: serde_json::to_string(&f.tags).unwrap_or_else(|_| "[]".into()),
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        deleted_at: 0,
        deleted_by: 0,
    };
    let active: cases::ActiveModel = row.clone().into();
    cases::Entity::insert(active).exec(&tx).await?;
    let value = case_view(&tx, scope.workspace_id, &row).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(value)))
}

/// `PATCH /{ws}/test-cases/{id}`: changes the fields sent.
pub async fn update_case(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<CaseBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut row = find_case(&tx, scope.workspace_id, id).await?;
    let before = CaseFields::of(&row);
    let f = before.clone().apply(body);
    f.check()?;
    if f.requirement_id != before.requirement_id {
        check_requirement(&tx, scope.workspace_id, f.requirement_id).await?;
    }
    row.title = f.title;
    row.module = f.module;
    row.preconditions = f.preconditions;
    row.steps = serde_json::to_string(&f.steps).unwrap_or_else(|_| "[]".into());
    row.priority = f.priority;
    row.requirement_id = f.requirement_id;
    row.tags = serde_json::to_string(&f.tags).unwrap_or_else(|_| "[]".into());
    row.updated_at = db::now();
    row.updated_by = i64::from(scope.user.id);
    cases::Entity::update(cases::ActiveModel {
        id: Set(row.id),
        title: Set(row.title.clone()),
        module: Set(row.module.clone()),
        preconditions: Set(row.preconditions.clone()),
        steps: Set(row.steps.clone()),
        priority: Set(row.priority.clone()),
        requirement_id: Set(row.requirement_id),
        tags: Set(row.tags.clone()),
        updated_at: Set(row.updated_at),
        updated_by: Set(row.updated_by),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    let value = case_view(&tx, scope.workspace_id, &row).await?;
    tx.commit().await?;
    Ok(Json(value))
}

/// `DELETE /{ws}/test-cases/{id}`: takes it out of the library and every
/// plan; its recorded results stay.
pub async fn remove_case(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find_case(&tx, scope.workspace_id, id).await?;
    let now = db::now();
    cases::Entity::update(cases::ActiveModel {
        id: Set(row.id),
        deleted_at: Set(now),
        deleted_by: Set(i64::from(scope.user.id)),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    members::Entity::delete_many()
        .filter(members::Column::CaseId.eq(row.id))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- drafting

/// A case drafted from a requirement, in the shape `POST test-cases` takes.
#[derive(Serialize, Debug, PartialEq)]
pub(crate) struct Draft {
    title: String,
    module: String,
    preconditions: String,
    steps: Vec<Step>,
    priority: String,
    requirement_id: Id,
    tags: Vec<String>,
}

/// Words that start an acceptance-criteria section, in the supported languages.
const CRITERIA: [&str; 9] = [
    "acceptance",
    "验收",
    "驗收",
    "受け入れ",
    "受入",
    "인수",
    "수용",
    "penerimaan",
    "criteria",
];

/// A Markdown list item's text: `- x`, `* x`, `+ x`, `1. x`, `1) x`, with
/// any task-list box (`[ ]`, `[x]`) and surrounding bold removed.
fn bullet(line: &str) -> Option<String> {
    let line = line.trim();
    let rest = if let Some(rest) = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
    {
        rest
    } else {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        line[digits..]
            .strip_prefix(". ")
            .or_else(|| line[digits..].strip_prefix(") "))?
    };
    let rest = rest.trim();
    let rest = ["[ ] ", "[x] ", "[X] "]
        .iter()
        .find_map(|b| rest.strip_prefix(b))
        .unwrap_or(rest)
        .trim();
    let rest = rest
        .strip_prefix("**")
        .and_then(|r| r.strip_suffix("**"))
        .unwrap_or(rest)
        .trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// The acceptance criteria of a description: the list under a heading or
/// line naming them (up to the next heading), else every list item.
pub(crate) fn criteria(description: &str) -> Vec<String> {
    let lines: Vec<&str> = description.lines().collect();
    let marker = lines.iter().position(|line| {
        let lower = line.to_lowercase();
        bullet(line).is_none() && CRITERIA.iter().any(|w| lower.contains(w))
    });
    if let Some(start) = marker {
        let mut found = Vec::new();
        for line in &lines[start + 1..] {
            if line.trim_start().starts_with('#') {
                break;
            }
            if let Some(text) = bullet(line) {
                found.push(text);
            }
        }
        if !found.is_empty() {
            return found;
        }
    }
    lines.iter().filter_map(|l| bullet(l)).collect()
}

/// One case per acceptance criterion of the requirement (one for the
/// requirement itself when it lists none), filed under its title.
pub(crate) fn draft_cases(requirement: &items::Model) -> Vec<Draft> {
    let mut found = criteria(&requirement.description);
    if found.is_empty() {
        found.push(requirement.title.trim().to_owned());
    }
    found.truncate(DRAFT_MAX);
    let module = clip(requirement.title.trim(), MODULE_MAX);
    found
        .into_iter()
        .map(|criterion| Draft {
            title: clip(&criterion, TITLE_MAX),
            module: module.clone(),
            preconditions: String::new(),
            steps: vec![Step {
                step: clip(
                    &render(
                        text("collaboration.testing.draftStep")
                            .with("number", requirement.number.to_string())
                            .with("title", requirement.title.trim()),
                    ),
                    STEP_MAX,
                ),
                expected: clip(&criterion, STEP_MAX),
            }],
            priority: if PRIORITIES.contains(&requirement.priority.as_str()) {
                requirement.priority.clone()
            } else {
                "medium".into()
            },
            requirement_id: Id::from(requirement.id),
            tags: Vec::new(),
        })
        .collect()
}

async fn requirement_of(
    conn: &impl ConnectionTrait,
    workspace: Id,
    id: Id,
) -> Result<items::Model> {
    let row = find(conn, workspace, id).await?;
    if row.kind != "requirement" {
        return Err(test_invalid());
    }
    Ok(row)
}

/// `GET /{ws}/work-items/{id}/test-case-draft`: cases drafted from the
/// requirement's acceptance criteria, not saved.
pub async fn draft(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let row = requirement_of(&s.db, scope.workspace_id, id).await?;
    Ok(Json(json!({ "items": draft_cases(&row) })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBody {
    agent_id: Id,
    #[serde(default)]
    note: String,
}

/// `POST /{ws}/work-items/{id}/test-cases/agent`: a task under the
/// requirement for an Agent to write its test cases, started at once. The
/// Agent saves each case through `POST test-cases`, under its own permissions.
pub async fn hand_to_agent(
    State(s): State<AppState>,
    scope: Scope,
    Path((workspace, id)): Path<(String, Id)>,
    Json(body): Json<AgentBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.create")?;
    scope.require("conversations.run")?;
    if too_long(&body.note, NOTE_MAX) {
        return Err(test_invalid());
    }
    let row = requirement_of(&s.db, scope.workspace_id, id).await?;
    let existing: Vec<String> = live_cases(scope.workspace_id)
        .filter(cases::Column::RequirementId.eq(row.id))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|c| format!("- {}", c.title))
        .collect();
    let drafted = serde_json::to_string_pretty(&draft_cases(&row)).unwrap_or_default();
    let mut description = render(
        text("collaboration.testing.taskBody")
            .with("number", row.number.to_string())
            .with("path", "/test-cases")
            .with("requirement_id", Id::from(row.id).to_string())
            .with("requirement", row.description.trim())
            .with(
                "existing",
                if existing.is_empty() {
                    "-".to_owned()
                } else {
                    existing.join("\n")
                },
            )
            .with("draft", drafted),
    );
    if !body.note.trim().is_empty() {
        description.push_str("\n\n");
        description.push_str(body.note.trim());
    }
    let title = render(
        text("collaboration.testing.taskTitle")
            .with("number", row.number.to_string())
            .with("title", row.title.trim()),
    );
    let input: api::Body = serde_json::from_value(json!({
        "kind": "task",
        "parent_id": Id::from(row.id),
        "title": clip(&title, TITLE_MAX),
        "description": description,
        "assignee_kind": "agent",
        "assignee_id": body.agent_id,
    }))
    .map_err(|_| test_invalid())?;
    let (_, Json(item)) = api::create(State(s.clone()), scope.clone(), Json(input)).await?;
    let item_id: Id = serde_json::from_value(item["id"].clone()).map_err(|_| test_invalid())?;
    let started = super::agent::execute(
        State(s),
        scope,
        Path((workspace, item_id)),
        Json(serde_json::from_value(json!({})).map_err(|_| test_invalid())?),
    )
    .await?;
    Ok(Json(json!({ "item": item, "run": started.0 })))
}

// ---------------------------------------------------------------- plans

/// Counts of a plan's cases by their latest result in it.
#[derive(Serialize, Default, Debug, PartialEq)]
pub(crate) struct Progress {
    total: usize,
    passed: usize,
    failed: usize,
    blocked: usize,
    skipped: usize,
    untested: usize,
    /// Cases with any result.
    executed: usize,
    /// Executed of total, whole percent.
    percent: usize,
    /// Passed of executed, whole percent.
    pass_rate: usize,
}

pub(crate) fn progress<'a>(latest: impl Iterator<Item = Option<&'a str>>) -> Progress {
    let mut p = Progress::default();
    for result in latest {
        p.total += 1;
        match result {
            Some("passed") => p.passed += 1,
            Some("failed") => p.failed += 1,
            Some("blocked") => p.blocked += 1,
            Some("skipped") => p.skipped += 1,
            _ => p.untested += 1,
        }
    }
    p.executed = p.total - p.untested;
    if p.total > 0 {
        p.percent = p.executed * 100 / p.total;
    }
    if p.executed > 0 {
        p.pass_rate = p.passed * 100 / p.executed;
    }
    p
}

/// Case ids selected into these plans, by plan, skipping deleted cases.
async fn selections(
    conn: &impl ConnectionTrait,
    workspace: Id,
    plan_ids: Vec<i64>,
) -> Result<HashMap<i64, Vec<i64>>> {
    if plan_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let alive: HashSet<i64> = live_cases(workspace)
        .all(conn)
        .await?
        .into_iter()
        .map(|c| c.id)
        .collect();
    let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
    for row in members::Entity::find()
        .filter(members::Column::WorkspaceId.eq(workspace))
        .filter(members::Column::PlanId.is_in(plan_ids))
        .order_by_asc(members::Column::Id)
        .all(conn)
        .await?
    {
        if alive.contains(&row.case_id) {
            out.entry(row.plan_id).or_default().push(row.case_id);
        }
    }
    Ok(out)
}

fn plan_json(plan: &plans::Model, selected: &[i64], ctx: &Ctx) -> Value {
    let p = progress(
        selected
            .iter()
            .map(|c| ctx.latest(*c, Some(plan.id)).map(|r| r.result.as_str())),
    );
    json!({
        "id": Id::from(plan.id),
        "name": plan.name,
        "iteration_id": Id::from(plan.iteration_id),
        "milestone_id": Id::from(plan.milestone_id),
        "progress": p,
        "created_at": plan.created_at,
        "updated_at": plan.updated_at,
    })
}

#[derive(Deserialize, Default)]
pub struct PlanQuery {
    #[serde(default)]
    iteration_id: Option<Id>,
    #[serde(default)]
    milestone_id: Option<Id>,
}

/// `GET /{ws}/test-plans`: plans, newest first, each with its progress.
pub async fn list_plans(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<PlanQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let mut select = live_plans(scope.workspace_id).order_by_desc(plans::Column::Id);
    if let Some(id) = query.iteration_id {
        select = select.filter(plans::Column::IterationId.eq(id));
    }
    if let Some(id) = query.milestone_id {
        select = select.filter(plans::Column::MilestoneId.eq(id));
    }
    let rows = select.all(&s.db).await?;
    let selected = selections(
        &s.db,
        scope.workspace_id,
        rows.iter().map(|p| p.id).collect(),
    )
    .await?;
    let ids: Vec<i64> = selected.values().flatten().copied().collect();
    let ctx = Ctx::load(&s.db, scope.workspace_id, &ids).await?;
    Ok(Json(json!({
        "items": rows.iter().map(|p| plan_json(p, selected.get(&p.id).map_or(&[][..], Vec::as_slice), &ctx)).collect::<Vec<_>>(),
    })))
}

async fn plan_view(
    conn: &impl ConnectionTrait,
    workspace: Id,
    plan: &plans::Model,
) -> Result<Value> {
    let selected = selections(conn, workspace, vec![plan.id])
        .await?
        .remove(&plan.id)
        .unwrap_or_default();
    let ctx = Ctx::load(conn, workspace, &selected).await?;
    let rows: HashMap<i64, cases::Model> = live_cases(workspace)
        .filter(cases::Column::Id.is_in(selected.clone()))
        .all(conn)
        .await?
        .into_iter()
        .map(|c| (c.id, c))
        .collect();
    let mut value = plan_json(plan, &selected, &ctx);
    value["cases"] = json!(
        selected
            .iter()
            .filter_map(|id| rows.get(id))
            .map(|c| ctx.case_json(c, Some(plan.id)))
            .collect::<Vec<_>>()
    );
    Ok(value)
}

/// `GET /{ws}/test-plans/{id}`: the plan, its cases and each one's latest
/// result in it.
pub async fn get_plan(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let plan = find_plan(&s.db, scope.workspace_id, id).await?;
    Ok(Json(plan_view(&s.db, scope.workspace_id, &plan).await?))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PlanBody {
    #[serde(default)]
    name: Option<String>,
    /// The iteration it tests ("0" for none); a plan has an iteration or a
    /// milestone, not both.
    #[serde(default)]
    iteration_id: Option<Id>,
    /// The milestone it tests ("0" for none).
    #[serde(default)]
    milestone_id: Option<Id>,
    /// Create only: the cases it starts with.
    #[serde(default)]
    case_ids: Option<Vec<Id>>,
}

async fn check_plan(
    conn: &impl ConnectionTrait,
    workspace: Id,
    name: &str,
    iteration: i64,
    milestone: i64,
) -> Result<()> {
    if name.is_empty() || too_long(name, TITLE_MAX) || (iteration == 0) == (milestone == 0) {
        return Err(test_invalid());
    }
    let found = if iteration != 0 {
        live_iteration(conn, workspace, iteration).await?.is_some()
    } else {
        live_milestone(conn, workspace, milestone).await?.is_some()
    };
    if found { Ok(()) } else { Err(test_invalid()) }
}

/// Replaces the plan's cases with these; they stay in the order they joined.
async fn select_cases(
    s: &AppState,
    conn: &impl ConnectionTrait,
    scope: &Scope,
    plan: i64,
    ids: &[Id],
) -> Result<()> {
    let mut wanted: Vec<i64> = Vec::new();
    for id in ids {
        let id = i64::from(*id);
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    if wanted.len() > PLAN_CASES_MAX {
        return Err(test_invalid());
    }
    let alive: HashSet<i64> = live_cases(scope.workspace_id)
        .filter(cases::Column::Id.is_in(wanted.clone()))
        .all(conn)
        .await?
        .into_iter()
        .map(|c| c.id)
        .collect();
    if wanted.iter().any(|id| !alive.contains(id)) {
        return Err(test_invalid());
    }
    let current: Vec<members::Model> = members::Entity::find()
        .filter(members::Column::PlanId.eq(plan))
        .all(conn)
        .await?;
    let gone: Vec<i64> = current
        .iter()
        .filter(|m| !wanted.contains(&m.case_id))
        .map(|m| m.id)
        .collect();
    if !gone.is_empty() {
        members::Entity::delete_many()
            .filter(members::Column::Id.is_in(gone))
            .exec(conn)
            .await?;
    }
    let have: HashSet<i64> = current.iter().map(|m| m.case_id).collect();
    let now = db::now();
    for case in wanted.into_iter().filter(|c| !have.contains(c)) {
        members::Entity::insert(members::ActiveModel {
            id: Set(i64::from(s.next_id()?)),
            workspace_id: Set(i64::from(scope.workspace_id)),
            plan_id: Set(plan),
            case_id: Set(case),
            created_at: Set(now),
            created_by: Set(i64::from(scope.user.id)),
        })
        .exec(conn)
        .await?;
    }
    Ok(())
}

/// `POST /{ws}/test-plans`: a plan for an iteration or a milestone.
pub async fn create_plan(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<PlanBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.create")?;
    let name = body.name.unwrap_or_default().trim().to_owned();
    let iteration = body.iteration_id.map_or(0, i64::from);
    let milestone = body.milestone_id.map_or(0, i64::from);
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    check_plan(&tx, scope.workspace_id, &name, iteration, milestone).await?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let row = plans::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        name,
        iteration_id: iteration,
        milestone_id: milestone,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        deleted_at: 0,
        deleted_by: 0,
    };
    let active: plans::ActiveModel = row.clone().into();
    plans::Entity::insert(active).exec(&tx).await?;
    if let Some(ids) = body.case_ids {
        select_cases(&s, &tx, &scope, row.id, &ids).await?;
    }
    let value = plan_view(&tx, scope.workspace_id, &row).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(value)))
}

/// `PATCH /{ws}/test-plans/{id}`: renames it or moves it to another
/// iteration or milestone.
pub async fn update_plan(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<PlanBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    if body.case_ids.is_some() {
        return Err(test_invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut row = find_plan(&tx, scope.workspace_id, id).await?;
    if let Some(name) = body.name {
        row.name = name.trim().to_owned();
    }
    if body.iteration_id.is_some() || body.milestone_id.is_some() {
        row.iteration_id = body.iteration_id.map_or(0, i64::from);
        row.milestone_id = body.milestone_id.map_or(0, i64::from);
    }
    check_plan(
        &tx,
        scope.workspace_id,
        &row.name,
        row.iteration_id,
        row.milestone_id,
    )
    .await?;
    row.updated_at = db::now();
    row.updated_by = i64::from(scope.user.id);
    plans::Entity::update(plans::ActiveModel {
        id: Set(row.id),
        name: Set(row.name.clone()),
        iteration_id: Set(row.iteration_id),
        milestone_id: Set(row.milestone_id),
        updated_at: Set(row.updated_at),
        updated_by: Set(row.updated_by),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    let value = plan_view(&tx, scope.workspace_id, &row).await?;
    tx.commit().await?;
    Ok(Json(value))
}

/// `DELETE /{ws}/test-plans/{id}`: removes the plan; cases stay in the library.
pub async fn remove_plan(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find_plan(&tx, scope.workspace_id, id).await?;
    plans::Entity::update(plans::ActiveModel {
        id: Set(row.id),
        deleted_at: Set(db::now()),
        deleted_by: Set(i64::from(scope.user.id)),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CasesBody {
    /// Up to 2000 case ids; replaces the plan's cases.
    case_ids: Vec<Id>,
}

/// `PUT /{ws}/test-plans/{id}/cases`: replaces the plan's cases. Results
/// of cases taken out are kept and count again when they come back.
pub async fn set_cases(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<CasesBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let plan = find_plan(&tx, scope.workspace_id, id).await?;
    select_cases(&s, &tx, &scope, plan.id, &body.case_ids).await?;
    let value = plan_view(&tx, scope.workspace_id, &plan).await?;
    tx.commit().await?;
    Ok(Json(value))
}

// ---------------------------------------------------------------- results

#[derive(Deserialize, Default)]
pub struct ResultQuery {
    /// Only this case's results.
    #[serde(default)]
    case_id: Option<Id>,
}

/// `GET /{ws}/test-plans/{id}/results`: every result recorded in the plan,
/// newest first.
pub async fn list_results(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(query): Query<ResultQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let plan = find_plan(&s.db, scope.workspace_id, id).await?;
    let mut select = results::Entity::find()
        .filter(results::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(results::Column::PlanId.eq(plan.id));
    if let Some(case) = query.case_id {
        select = select.filter(results::Column::CaseId.eq(case));
    }
    let rows = select.order_by_desc(results::Column::Id).all(&s.db).await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.case_id).collect();
    let ctx = Ctx::load(&s.db, scope.workspace_id, &ids).await?;
    Ok(Json(json!({
        "items": rows.iter().map(|r| ctx.result_json(r)).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultBody {
    case_id: Id,
    /// `passed`, `failed`, `blocked` or `skipped`.
    result: String,
    /// What happened; for a failure, the actual result.
    #[serde(default)]
    note: String,
}

/// `POST /{ws}/test-plans/{id}/results`: records running one of the plan's
/// cases, by the caller (or the Agent acting).
pub async fn record_result(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<ResultBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.update")?;
    let note = body.note.trim().to_owned();
    if !RESULTS.contains(&body.result.as_str()) || too_long(&note, NOTE_MAX) {
        return Err(test_invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let plan = find_plan(&tx, scope.workspace_id, id).await?;
    let selected = selections(&tx, scope.workspace_id, vec![plan.id])
        .await?
        .remove(&plan.id)
        .unwrap_or_default();
    let case = i64::from(body.case_id);
    if !selected.contains(&case) {
        return Err(test_invalid());
    }
    let (executor_kind, executor_id) = match crate::platform_tools::current_agent() {
        Some(agent) => ("agent", i64::from(agent)),
        None => ("user", i64::from(scope.user.id)),
    };
    let now = db::now();
    let by = i64::from(scope.user.id);
    let row = results::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        plan_id: plan.id,
        case_id: case,
        result: body.result,
        note,
        executor_kind: executor_kind.into(),
        executor_id,
        defect_id: 0,
        executed_at: now,
        executed_by: by,
        updated_at: now,
        updated_by: by,
    };
    let active: results::ActiveModel = row.clone().into();
    results::Entity::insert(active).exec(&tx).await?;
    let ctx = Ctx::load(&tx, scope.workspace_id, &[case]).await?;
    let value = ctx.result_json(&row);
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(value)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefectBody {
    /// The defect raised from this result ("0" unlinks it).
    defect_id: Id,
}

/// `PATCH /{ws}/test-plans/{id}/results/{result}`: links the defect raised
/// from a result.
pub async fn link_defect(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, result)): Path<(String, Id, Id)>,
    Json(body): Json<DefectBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let plan = find_plan(&tx, scope.workspace_id, id).await?;
    let mut row = results::Entity::find_by_id(i64::from(result))
        .filter(results::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(results::Column::PlanId.eq(plan.id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let defect = i64::from(body.defect_id);
    if defect != 0 {
        let item = find(&tx, scope.workspace_id, body.defect_id)
            .await
            .map_err(|_| test_invalid())?;
        if item.kind != "defect" {
            return Err(test_invalid());
        }
    }
    row.defect_id = defect;
    row.updated_at = db::now();
    row.updated_by = i64::from(scope.user.id);
    results::Entity::update(results::ActiveModel {
        id: Set(row.id),
        defect_id: Set(row.defect_id),
        updated_at: Set(row.updated_at),
        updated_by: Set(row.updated_by),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    let ctx = Ctx::load(&tx, scope.workspace_id, &[row.case_id]).await?;
    let value = ctx.result_json(&row);
    tx.commit().await?;
    Ok(Json(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn criteria_come_from_their_section_or_every_list_item() {
        let described = "Users sign in.\n\n## Acceptance criteria\n- [ ] Wrong password shows an error\n1. **Locked after 5 tries**\n* \n\n## Notes\n- not a criterion";
        assert_eq!(
            criteria(described),
            ["Wrong password shows an error", "Locked after 5 tries"]
        );
        assert_eq!(
            criteria("验收标准：\n- 能导出 CSV\n- 能导出 PDF"),
            ["能导出 CSV", "能导出 PDF"]
        );
        assert_eq!(
            criteria("Intro\n- one\n+ two\n3) three"),
            ["one", "two", "three"]
        );
        assert!(criteria("No list here.\n-not a bullet\n12abc").is_empty());
    }

    #[test]
    fn progress_counts_latest_results() {
        let p = progress(
            [
                Some("passed"),
                Some("failed"),
                None,
                Some("passed"),
                Some("blocked"),
                Some("skipped"),
                None,
                None,
            ]
            .into_iter(),
        );
        assert_eq!(
            (
                p.total, p.passed, p.failed, p.blocked, p.skipped, p.untested
            ),
            (8, 2, 1, 1, 1, 3)
        );
        assert_eq!((p.executed, p.percent, p.pass_rate), (5, 62, 40));
        assert_eq!(progress(std::iter::empty()), Progress::default());
    }

    #[test]
    fn case_fields_are_checked_against_their_limits() {
        let base = CaseFields {
            title: "t".into(),
            module: String::new(),
            preconditions: String::new(),
            steps: vec![],
            priority: "medium".into(),
            requirement_id: 0,
            tags: vec![],
        };
        assert!(base.check().is_ok());
        let tagged = base.clone().apply(CaseBody {
            tags: Some(vec![" a ".into(), "A".into(), "".into(), "b".into()]),
            ..Default::default()
        });
        assert_eq!(tagged.tags, ["a", "b"]);
        for bad in [
            CaseBody {
                title: Some("  ".into()),
                ..Default::default()
            },
            CaseBody {
                title: Some("x".repeat(201)),
                ..Default::default()
            },
            CaseBody {
                module: Some("x".repeat(65)),
                ..Default::default()
            },
            CaseBody {
                priority: Some("p0".into()),
                ..Default::default()
            },
            CaseBody {
                steps: Some(vec![Step {
                    step: " ".into(),
                    expected: "x".into(),
                }]),
                ..Default::default()
            },
            CaseBody {
                tags: Some((0..11).map(|i| i.to_string()).collect()),
                ..Default::default()
            },
        ] {
            assert!(base.clone().apply(bad).check().is_err());
        }
    }
}
