//! Custom fields and status workflows per work item kind.
//!
//! A kind without a scheme row has no custom fields and the built-in flow
//! (`model::can_transition`). A workflow names its own statuses, each mapped
//! to a built-in category that `work_items.status` keeps, so progress, the
//! board columns and reports read exactly as before; `work_items.stage` holds
//! the workflow status key. Field values are one JSON object per item.
use super::api::{KINDS, transition_invalid};
use super::model::{self, Status};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        work_item_field_values as values, work_item_schemes as schemes, work_items as items,
        workspace_members,
    },
    error::{ApiError, Json, Path, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, Set};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

pub(crate) const FIELD_TYPES: [&str; 6] =
    ["text", "number", "date", "select", "multi_select", "user"];
const MAX_FIELDS: usize = 30;
const MAX_OPTIONS: usize = 50;
pub(crate) const MAX_TEXT: u32 = 2000;
/// A text field without an explicit limit.
pub(crate) const DEFAULT_TEXT: u32 = 200;
const MAX_STATUSES: usize = 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    /// Text only: the most characters a value may have.
    #[serde(default)]
    pub max_length: u32,
    /// Single and multi select: the choices, in order.
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub key: String,
    pub name: String,
    /// The built-in status this one counts as.
    pub category: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub from: String,
    pub to: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    /// The first status is where new items start.
    pub statuses: Vec<Stage>,
    pub transitions: Vec<Transition>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scheme {
    pub fields: Vec<FieldDef>,
    pub workflow: Option<Workflow>,
}

fn key_ok(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && key.len() <= 40
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub(crate) fn scheme_invalid(detail: impl Into<String>) -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.scheme_invalid").with("detail", detail.into()),
    )
}

/// Trims and fills defaults, then checks a kind's field definitions.
pub(crate) fn check_fields(fields: &mut [FieldDef]) -> Result<()> {
    if fields.len() > MAX_FIELDS {
        return Err(scheme_invalid(format!("> {MAX_FIELDS}")));
    }
    let mut keys = HashSet::new();
    let mut names = HashSet::new();
    for f in fields.iter_mut() {
        f.key = f.key.trim().to_owned();
        f.name = f.name.trim().to_owned();
        f.kind = f.kind.trim().to_owned();
        let label = if f.name.is_empty() {
            f.key.clone()
        } else {
            f.name.clone()
        };
        if !key_ok(&f.key) || !keys.insert(f.key.clone()) {
            return Err(scheme_invalid(format!("{label}: key")));
        }
        if !(1..=60).contains(&f.name.chars().count()) || !names.insert(f.name.to_lowercase()) {
            return Err(scheme_invalid(format!("{label}: name")));
        }
        if !FIELD_TYPES.contains(&f.kind.as_str()) {
            return Err(scheme_invalid(format!("{label}: type")));
        }
        if f.kind == "text" {
            if f.max_length == 0 {
                f.max_length = DEFAULT_TEXT;
            }
            if f.max_length > MAX_TEXT {
                return Err(scheme_invalid(format!("{label}: max_length")));
            }
        } else {
            f.max_length = 0;
        }
        if matches!(f.kind.as_str(), "select" | "multi_select") {
            for o in f.options.iter_mut() {
                *o = o.trim().to_owned();
            }
            let distinct: HashSet<&String> = f.options.iter().collect();
            if f.options.is_empty()
                || f.options.len() > MAX_OPTIONS
                || distinct.len() != f.options.len()
                || f.options
                    .iter()
                    .any(|o| !(1..=60).contains(&o.chars().count()))
            {
                return Err(scheme_invalid(format!("{label}: options")));
            }
        } else if !f.options.is_empty() {
            return Err(scheme_invalid(format!("{label}: options")));
        }
    }
    Ok(())
}

/// Trims, then checks a workflow: 2-20 uniquely named statuses mapped to
/// built-in categories, starting in a to-do one, and transitions between
/// distinct known statuses.
pub(crate) fn check_workflow(w: &mut Workflow) -> Result<()> {
    if !(2..=MAX_STATUSES).contains(&w.statuses.len()) {
        return Err(scheme_invalid(format!("2-{MAX_STATUSES}")));
    }
    let mut keys = HashSet::new();
    let mut names = HashSet::new();
    for s in w.statuses.iter_mut() {
        s.key = s.key.trim().to_owned();
        s.name = s.name.trim().to_owned();
        s.category = s.category.trim().to_owned();
        let label = if s.name.is_empty() {
            s.key.clone()
        } else {
            s.name.clone()
        };
        if !key_ok(&s.key) || !keys.insert(s.key.clone()) {
            return Err(scheme_invalid(format!("{label}: key")));
        }
        if !(1..=40).contains(&s.name.chars().count()) || !names.insert(s.name.to_lowercase()) {
            return Err(scheme_invalid(format!("{label}: name")));
        }
        if Status::from_input(&s.category).is_none() {
            return Err(scheme_invalid(format!("{label}: category")));
        }
    }
    if w.statuses[0].category != Status::Todo.as_str() {
        return Err(scheme_invalid(format!("{}: category", w.statuses[0].name)));
    }
    let mut pairs = HashSet::new();
    for t in w.transitions.iter_mut() {
        t.from = t.from.trim().to_owned();
        t.to = t.to.trim().to_owned();
        if t.from == t.to
            || !keys.contains(&t.from)
            || !keys.contains(&t.to)
            || !pairs.insert((t.from.clone(), t.to.clone()))
        {
            return Err(scheme_invalid(format!("{} → {}", t.from, t.to)));
        }
    }
    Ok(())
}

impl Workflow {
    fn stage(&self, key: &str) -> Option<&Stage> {
        self.statuses.iter().find(|s| s.key == key)
    }

    /// Where an item stands: its stage, or (set before the workflow, or no
    /// longer in it) the first status of its category.
    pub(crate) fn current(&self, stage: &str, status: Status) -> Option<&Stage> {
        self.stage(stage)
            .or_else(|| self.statuses.iter().find(|s| s.category == status.as_str()))
    }

    /// Statuses reachable from `from`. An item the workflow cannot place may
    /// go to any status, so nothing gets stuck after a workflow change.
    pub(crate) fn next(&self, from: Option<&Stage>) -> Vec<&Stage> {
        match from {
            None => self.statuses.iter().collect(),
            Some(from) => self
                .statuses
                .iter()
                .filter(|s| {
                    self.transitions
                        .iter()
                        .any(|t| t.from == from.key && t.to == s.key)
                })
                .collect(),
        }
    }

    /// The stage a system move to `status` lands on ("" when the workflow has none).
    pub(crate) fn stage_for(&self, status: Status) -> String {
        self.statuses
            .iter()
            .find(|s| s.category == status.as_str())
            .map(|s| s.key.clone())
            .unwrap_or_default()
    }
}

fn parse(row: &schemes::Model) -> Scheme {
    Scheme {
        fields: serde_json::from_str(&row.fields).unwrap_or_default(),
        workflow: (!row.workflow.is_empty())
            .then(|| serde_json::from_str(&row.workflow).ok())
            .flatten(),
    }
}

/// Every kind's scheme in a workspace.
pub(crate) async fn load_all(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
) -> Result<HashMap<String, Scheme>> {
    Ok(schemes::Entity::find()
        .filter(schemes::Column::WorkspaceId.eq(workspace_id))
        .all(conn)
        .await?
        .iter()
        .map(|row| (row.kind.clone(), parse(row)))
        .collect())
}

pub(crate) async fn load(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    kind: &str,
) -> Result<Scheme> {
    Ok(schemes::Entity::find()
        .filter(schemes::Column::WorkspaceId.eq(workspace_id))
        .filter(schemes::Column::Kind.eq(kind))
        .one(conn)
        .await?
        .as_ref()
        .map(parse)
        .unwrap_or_default())
}

/// The stage of an item of `kind` moved to `status` by the system (an Agent
/// starting or finishing): the workflow's first status of that category.
pub(crate) async fn stage_for(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    kind: &str,
    status: Status,
) -> Result<String> {
    Ok(load(conn, workspace_id, kind)
        .await?
        .workflow
        .map(|w| w.stage_for(status))
        .unwrap_or_default())
}

/// Checks a requested move of `row` to `to` - a workflow status key, or a
/// built-in status (the first allowed workflow status of that category) -
/// and returns the built-in status and stage it lands on.
pub(crate) async fn resolve(
    conn: &impl ConnectionTrait,
    row: &items::Model,
    to: &str,
) -> Result<(Status, String)> {
    let from = Status::parse(&row.status);
    let Some(workflow) = load(conn, row.workspace_id.into(), &row.kind)
        .await?
        .workflow
    else {
        let to = Status::from_input(to).ok_or_else(super::api::invalid)?;
        if !model::can_transition(from, to) {
            return Err(transition_invalid());
        }
        return Ok((to, String::new()));
    };
    let current = workflow.current(&row.stage, from);
    let next = workflow.next(current);
    let target = match workflow.stage(to) {
        Some(stage) => next.into_iter().find(|s| s.key == stage.key),
        None => {
            let category = Status::from_input(to).ok_or_else(super::api::invalid)?;
            next.into_iter().find(|s| s.category == category.as_str())
        }
    };
    match target {
        Some(stage) => Ok((Status::parse(&stage.category), stage.key.clone())),
        None => Err(match (current, workflow.stage(to)) {
            (Some(from), Some(to)) => ApiError::localized(
                StatusCode::CONFLICT,
                Message::new("collaboration.workflow_refused")
                    .with("from", from.name.clone())
                    .with("to", to.name.clone()),
            ),
            _ => transition_invalid(),
        }),
    }
}

fn stage_json(s: &Stage) -> Value {
    json!({"key": s.key, "name": s.name, "category": s.category})
}

impl Scheme {
    /// `stage` and `next` of an item: its workflow status and where it may
    /// go. Without a workflow, `stage` is null and `next` the built-in moves
    /// (with an empty name, which the client labels).
    pub(crate) fn flow_json(&self, row: &items::Model) -> (Value, Value) {
        let status = Status::parse(&row.status);
        match &self.workflow {
            None => (
                Value::Null,
                json!(
                    Status::ALL
                        .into_iter()
                        .filter(|to| model::can_transition(status, *to))
                        .map(|to| json!({"key": to.as_str(), "name": "", "category": to.as_str()}))
                        .collect::<Vec<_>>()
                ),
            ),
            Some(w) => {
                let current = w.current(&row.stage, status);
                (
                    current.map_or(Value::Null, stage_json),
                    json!(
                        w.next(current)
                            .into_iter()
                            .map(stage_json)
                            .collect::<Vec<_>>()
                    ),
                )
            }
        }
    }

    /// The item's values of the fields this kind defines.
    pub(crate) fn values_json(&self, data: Option<&Map<String, Value>>) -> Value {
        let mut out = Map::new();
        if let Some(data) = data {
            for f in &self.fields {
                if let Some(v) = data.get(&f.key) {
                    out.insert(f.key.clone(), v.clone());
                }
            }
        }
        Value::Object(out)
    }
}

// ---------------------------------------------------------------- values

fn field_error(key: &str, f: &FieldDef) -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new(key).with("name", f.name.clone()),
    )
}

fn empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// One value, normalised, or why it does not fit its field.
fn check_value(f: &FieldDef, v: Value) -> Result<Value> {
    let bad = || field_error("collaboration.field_invalid", f);
    match f.kind.as_str() {
        "text" => {
            let Value::String(s) = v else {
                return Err(bad());
            };
            let s = s.trim().to_owned();
            if s.chars().count() > f.max_length as usize {
                return Err(ApiError::localized(
                    StatusCode::BAD_REQUEST,
                    Message::new("collaboration.field_too_long")
                        .with("name", f.name.clone())
                        .with("max", f.max_length.to_string()),
                ));
            }
            Ok(Value::String(s))
        }
        "number" => match &v {
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => Ok(v),
            _ => Err(bad()),
        },
        "date" => match &v {
            Value::String(s) if model::parse_date(s.trim()).is_some() => {
                Ok(Value::String(s.trim().to_owned()))
            }
            _ => Err(bad()),
        },
        "select" => match &v {
            Value::String(s) if f.options.iter().any(|o| o == s.trim()) => {
                Ok(Value::String(s.trim().to_owned()))
            }
            _ => Err(bad()),
        },
        "multi_select" => {
            let Value::Array(list) = v else {
                return Err(bad());
            };
            let mut picked: Vec<String> = Vec::new();
            for item in list {
                let Value::String(s) = item else {
                    return Err(bad());
                };
                let s = s.trim().to_owned();
                if !f.options.contains(&s) {
                    return Err(bad());
                }
                if !picked.contains(&s) {
                    picked.push(s);
                }
            }
            // Kept in the field's option order.
            picked.sort_by_key(|s| f.options.iter().position(|o| o == s));
            Ok(json!(picked))
        }
        "user" => match &v {
            Value::String(s) if s.trim().parse::<i64>().is_ok_and(|id| id > 0) => {
                Ok(Value::String(s.trim().to_owned()))
            }
            _ => Err(bad()),
        },
        _ => Err(bad()),
    }
}

/// Applies `patch` (field key → value; null or empty clears it) to an item's
/// `current` values and checks it against the kind's fields: every key must
/// be a field, every value fit its type, options and length, and every
/// person be an active member. With `require`, required fields must hold a
/// value afterwards. Values of fields no longer defined are kept untouched.
pub(crate) async fn check_values(
    conn: &impl ConnectionTrait,
    workspace_id: Id,
    fields: &[FieldDef],
    current: &Map<String, Value>,
    patch: Map<String, Value>,
    require: bool,
) -> Result<Map<String, Value>> {
    let mut out = current.clone();
    for (key, v) in patch {
        let Some(f) = fields.iter().find(|f| f.key == key) else {
            return Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                Message::new("collaboration.field_unknown").with("name", key),
            ));
        };
        if empty(&v) {
            out.remove(&key);
            continue;
        }
        let v = check_value(f, v)?;
        if empty(&v) {
            out.remove(&key);
            continue;
        }
        if f.kind == "user" && Some(&v) != current.get(&key) {
            let id: i64 = v.as_str().unwrap_or_default().parse().unwrap_or_default();
            let active = workspace_members::Entity::find()
                .filter(workspace_members::Column::WorkspaceId.eq(workspace_id))
                .filter(workspace_members::Column::UserId.eq(id))
                .filter(workspace_members::Column::State.eq("active"))
                .count(conn)
                .await?
                > 0;
            if !active {
                return Err(field_error("collaboration.field_invalid", f));
            }
        }
        out.insert(key, v);
    }
    if require
        && let Some(f) = fields
            .iter()
            .find(|f| f.required && out.get(&f.key).is_none_or(empty))
    {
        return Err(field_error("collaboration.field_required", f));
    }
    Ok(out)
}

/// Values stored for these items.
pub(crate) async fn values_of(
    conn: &impl ConnectionTrait,
    ids: Vec<i64>,
) -> Result<HashMap<i64, Map<String, Value>>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(values::Entity::find()
        .filter(values::Column::WorkItemId.is_in(ids))
        .all(conn)
        .await?
        .into_iter()
        .map(|v| {
            (
                v.work_item_id,
                serde_json::from_str(&v.data).unwrap_or_default(),
            )
        })
        .collect())
}

pub(crate) async fn save_values(
    conn: &impl ConnectionTrait,
    row: &items::Model,
    data: &Map<String, Value>,
    by: i64,
) -> Result<()> {
    values::Entity::delete_by_id(row.id).exec(conn).await?;
    if data.is_empty() {
        return Ok(());
    }
    values::Entity::insert(values::ActiveModel {
        work_item_id: Set(row.id),
        workspace_id: Set(row.workspace_id),
        data: Set(Value::Object(data.clone()).to_string()),
        updated_at: Set(db::now()),
        updated_by: Set(by),
    })
    .exec(conn)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- settings API

fn scheme_json(kind: &str, scheme: &Scheme, row: Option<&schemes::Model>) -> Value {
    json!({
        "kind": kind,
        "fields": scheme.fields,
        "workflow": scheme.workflow,
        "updated_at": row.map_or(0, |r| r.updated_at),
        "updated_by": Id::from(row.map_or(0, |r| r.updated_by)),
    })
}

/// Every kind's fields and workflow (a kind without one is listed empty).
pub async fn list(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let rows = schemes::Entity::find()
        .filter(schemes::Column::WorkspaceId.eq(scope.workspace_id))
        .all(&s.db)
        .await?;
    let items: Vec<Value> = KINDS
        .iter()
        .map(|kind| {
            let row = rows.iter().find(|r| r.kind == *kind);
            scheme_json(kind, &row.map(parse).unwrap_or_default(), row)
        })
        .collect();
    Ok(Json(json!({
        "items": items,
        "can_manage": scope.require("workspace.manage").is_ok(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemeBody {
    #[serde(default)]
    fields: Vec<FieldDef>,
    /// Null (or absent) keeps the built-in flow.
    #[serde(default)]
    workflow: Option<Workflow>,
}

/// Replaces a kind's fields and workflow. Removing a field keeps the values
/// items hold; they show again if a field with that key comes back.
pub async fn put(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, kind)): Path<(String, String)>,
    Json(mut body): Json<SchemeBody>,
) -> Result<Json<Value>> {
    scope.require("workspace.manage")?;
    if !KINDS.contains(&kind.as_str()) {
        return Err(ApiError::missing());
    }
    check_fields(&mut body.fields)?;
    if let Some(w) = body.workflow.as_mut() {
        check_workflow(w)?;
    }
    let scheme = Scheme {
        fields: body.fields,
        workflow: body.workflow,
    };
    let now = db::now();
    let by = i64::from(scope.user.id);
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let existing = schemes::Entity::find()
        .filter(schemes::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(schemes::Column::Kind.eq(kind.clone()))
        .one(&tx)
        .await?;
    let fields = serde_json::to_string(&scheme.fields).map_err(crate::error::internal_fault)?;
    let workflow = match &scheme.workflow {
        Some(w) => serde_json::to_string(w).map_err(crate::error::internal_fault)?,
        None => String::new(),
    };
    let row = match existing {
        Some(row) => {
            let next = schemes::Model {
                fields,
                workflow,
                updated_at: now,
                updated_by: by,
                ..row
            };
            schemes::Entity::update_many()
                .col_expr(
                    schemes::Column::Fields,
                    sea_orm::sea_query::Expr::value(next.fields.clone()),
                )
                .col_expr(
                    schemes::Column::Workflow,
                    sea_orm::sea_query::Expr::value(next.workflow.clone()),
                )
                .col_expr(
                    schemes::Column::UpdatedAt,
                    sea_orm::sea_query::Expr::value(now),
                )
                .col_expr(
                    schemes::Column::UpdatedBy,
                    sea_orm::sea_query::Expr::value(by),
                )
                .filter(schemes::Column::Id.eq(next.id))
                .exec(&tx)
                .await?;
            next
        }
        None => {
            let row = schemes::Model {
                id: i64::from(s.next_id()?),
                workspace_id: i64::from(scope.workspace_id),
                kind: kind.clone(),
                fields,
                workflow,
                created_at: now,
                created_by: by,
                updated_at: now,
                updated_by: by,
            };
            schemes::Entity::insert(sea_orm::IntoActiveModel::into_active_model(row.clone()))
                .exec(&tx)
                .await?;
            row
        }
    };
    tx.commit().await?;
    Ok(Json(scheme_json(&kind, &scheme, Some(&row))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftBody {
    /// `fields` or `workflow`.
    target: String,
    text: String,
}

/// Drafts a field set or workflow from one sentence. Nothing is saved: the
/// person reviews the draft and saves it with `PUT`. The draft passes the
/// same checks a save does.
pub async fn draft(scope: Scope, Json(body): Json<DraftBody>) -> Result<Json<Value>> {
    scope.require("workspace.manage")?;
    let text = body.text.trim();
    if text.is_empty() || text.chars().count() > 2000 {
        return Err(super::api::invalid());
    }
    let unrecognised = || {
        ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("collaboration.draft_unrecognized"),
        )
    };
    let drafted = super::scheme_text::draft(&body.target, text).ok_or_else(unrecognised)?;
    Ok(Json(match drafted {
        super::scheme_text::Draft::Fields(mut fields) => {
            check_fields(&mut fields)?;
            json!({"source": "rules", "fields": fields})
        }
        super::scheme_text::Draft::Workflow(mut workflow) => {
            check_workflow(&mut workflow)?;
            json!({"source": "rules", "workflow": workflow})
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wf() -> Workflow {
        let stage = |key: &str, category: &str| Stage {
            key: key.into(),
            name: key.to_uppercase(),
            category: category.into(),
        };
        let t = |from: &str, to: &str| Transition {
            from: from.into(),
            to: to.into(),
        };
        Workflow {
            statuses: vec![
                stage("backlog", "todo"),
                stage("dev", "in_progress"),
                stage("qa", "review"),
                stage("shipped", "done"),
            ],
            transitions: vec![
                t("backlog", "dev"),
                t("dev", "qa"),
                t("qa", "dev"),
                t("qa", "shipped"),
            ],
        }
    }

    #[test]
    fn workflows_must_start_in_todo_and_link_known_statuses() {
        let mut ok = wf();
        check_workflow(&mut ok).unwrap();
        let mut bad = wf();
        bad.statuses.swap(0, 1);
        assert!(check_workflow(&mut bad).is_err());
        let mut bad = wf();
        bad.transitions.push(Transition {
            from: "dev".into(),
            to: "nowhere".into(),
        });
        assert!(check_workflow(&mut bad).is_err());
        let mut bad = wf();
        bad.statuses[1].category = "doing".into();
        assert!(check_workflow(&mut bad).is_err());
        let mut bad = wf();
        bad.statuses[1].key = "Dev Ops".into();
        assert!(check_workflow(&mut bad).is_err());
    }

    #[test]
    fn current_stage_falls_back_to_the_category_and_unplaced_items_go_anywhere() {
        let w = wf();
        assert_eq!(w.current("qa", Status::Review).unwrap().key, "qa");
        assert_eq!(w.current("", Status::InProgress).unwrap().key, "dev");
        assert_eq!(w.current("gone", Status::Todo).unwrap().key, "backlog");
        assert!(w.current("", Status::Closed).is_none());
        let next: Vec<&str> = w
            .next(w.current("qa", Status::Review))
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(next, ["dev", "shipped"]);
        assert_eq!(w.next(None).len(), 4);
        assert_eq!(w.stage_for(Status::Review), "qa");
        assert_eq!(w.stage_for(Status::Closed), "");
    }

    #[test]
    fn field_definitions_are_normalised_and_checked() {
        let def = |key: &str, kind: &str| FieldDef {
            key: key.into(),
            name: format!(" {key} "),
            kind: kind.into(),
            required: false,
            max_length: 0,
            options: vec![],
        };
        let mut fields = vec![def("customer", "text"), def("budget", "number")];
        check_fields(&mut fields).unwrap();
        assert_eq!(fields[0].max_length, DEFAULT_TEXT);
        assert_eq!(fields[0].name, "customer");
        assert!(check_fields(&mut [def("region", "select")]).is_err());
        let mut select = def("region", "select");
        select.options = vec!["APAC".into(), " EMEA ".into()];
        check_fields(std::slice::from_mut(&mut select)).unwrap();
        assert_eq!(select.options[1], "EMEA");
        let mut dup = vec![def("a", "text"), def("a", "date")];
        assert!(check_fields(&mut dup).is_err());
        let mut long = def("notes", "text");
        long.max_length = MAX_TEXT + 1;
        assert!(check_fields(std::slice::from_mut(&mut long)).is_err());
        assert!(check_fields(&mut [def("x", "colour")]).is_err());
    }

    #[test]
    fn values_fit_their_type_options_and_length() {
        let f = |kind: &str| FieldDef {
            key: "f".into(),
            name: "F".into(),
            kind: kind.into(),
            required: false,
            max_length: if kind == "text" { 5 } else { 0 },
            options: if kind.ends_with("select") {
                vec!["a".into(), "b".into()]
            } else {
                vec![]
            },
        };
        assert_eq!(check_value(&f("text"), json!(" hi ")).unwrap(), json!("hi"));
        let long = check_value(&f("text"), json!("toolong")).unwrap_err();
        assert_eq!(long.2.unwrap().key, "collaboration.field_too_long");
        assert!(check_value(&f("text"), json!(3)).is_err());
        assert!(check_value(&f("number"), json!(2.5)).is_ok());
        assert!(check_value(&f("number"), json!("2")).is_err());
        assert!(check_value(&f("date"), json!("2026-12-09")).is_ok());
        assert!(check_value(&f("date"), json!("09/12/2026")).is_err());
        assert!(check_value(&f("select"), json!("a")).is_ok());
        assert!(check_value(&f("select"), json!("c")).is_err());
        assert_eq!(
            check_value(&f("multi_select"), json!(["b", "a", "b"])).unwrap(),
            json!(["a", "b"])
        );
        assert!(check_value(&f("multi_select"), json!(["c"])).is_err());
        assert!(check_value(&f("user"), json!("12")).is_ok());
        assert!(check_value(&f("user"), json!("me")).is_err());
    }
}
