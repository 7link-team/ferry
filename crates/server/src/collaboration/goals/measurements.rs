use super::{
    audit, check_version, checked_text,
    entities::{okr_key_results as results, okr_objectives as goals, okr_updates as updates},
    envelope, invalid, objectives, require_member,
    rules::{MeasureKind, decimal, parse_decimal},
};
use crate::{
    accounts::workspace::Scope,
    db,
    error::{ApiError, Json, Path, Query, Result},
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::extract::State;
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder,
    QuerySelect, QueryTrait, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const RESULTS: Spec = Spec {
    search: &["title"],
    filters: &["state"],
    sortable: &["created_at", "updated_at", "title"],
    default_sort: "created_at",
};
const HISTORY: Spec = Spec {
    search: &[],
    filters: &["observation_date"],
    sortable: &["observation_date", "created_at"],
    default_sort: "-observation_date",
};

fn result_query(workspace: Id, goal: i64) -> sea_orm::Select<results::Entity> {
    results::Entity::find()
        .filter(results::Column::WorkspaceId.eq(workspace))
        .filter(results::Column::ObjectiveId.eq(goal))
}

fn history_query(workspace: i64, kr: i64) -> sea_orm::Select<updates::Entity> {
    updates::Entity::find()
        .filter(updates::Column::WorkspaceId.eq(workspace))
        .filter(updates::Column::KeyResultId.eq(kr))
}

async fn latest(
    conn: &impl ConnectionTrait,
    row: &results::Model,
) -> Result<Option<updates::Model>> {
    let history = history_query(row.workspace_id, row.id);
    let corrections = history
        .clone()
        .filter(updates::Column::CorrectsId.ne(0))
        .select_only()
        .column(updates::Column::CorrectsId)
        .into_query();
    Ok(history
        .filter(updates::Column::Id.not_in_subquery(corrections))
        .order_by_desc(updates::Column::ObservationDate)
        .order_by_desc(updates::Column::Id)
        .one(conn)
        .await?)
}

fn update_value(row: &updates::Model) -> Value {
    json!({"id": Id::from(row.id), "actual_value": decimal(row.actual_value), "observation_date": row.observation_date,
        "source": row.source, "evidence_url": row.evidence_url, "note": row.note, "corrects_id": Id::from(row.corrects_id),
        "created_at": row.created_at, "created_by": Id::from(row.created_by)})
}

async fn result_value(
    conn: &impl ConnectionTrait,
    goal: &goals::Model,
    row: &results::Model,
) -> Result<Value> {
    let current = if matches!(goal.state.as_str(), "closed" | "archived") {
        history_query(row.workspace_id, row.id)
            .filter(updates::Column::Id.eq(row.final_update_id))
            .one(conn)
            .await?
    } else {
        latest(conn, row).await?
    };
    let measure = match row.measure_kind.as_str() {
        "increase" => MeasureKind::Increase,
        "decrease" => MeasureKind::Decrease,
        "binary" => MeasureKind::Binary,
        _ => return Err(invalid()),
    };
    let progress = current.as_ref().and_then(|update| {
        measure.progress(row.baseline_value, row.target_value, update.actual_value)
    });
    Ok(
        json!({"id": Id::from(row.id), "title": row.title, "measure_kind": row.measure_kind, "unit": row.unit,
        "definition": row.definition, "baseline_value": decimal(row.baseline_value), "target_value": decimal(row.target_value),
        "state": row.state, "version": row.version, "current": current.as_ref().map(update_value), "progress": progress}),
    )
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    let goal = objectives::find(&s.db, &scope, id).await?;
    let query = ListQuery::parse(&RESULTS, &raw)?;
    let (rows, total) = resource::list(
        &s.db,
        &RESULTS,
        result_query(scope.workspace_id, goal.id),
        &scope.workspace_id,
        &query,
    )
    .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(result_value(&s.db, &goal, &row).await?);
    }
    Ok(Json(envelope(items, total, &query)))
}

pub(super) async fn pair(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    kr: Id,
) -> Result<(goals::Model, results::Model)> {
    let row = results::Entity::find_by_id(i64::from(kr))
        .filter(results::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    let goal = objectives::find(conn, scope, Id::from(row.objective_id)).await?;
    Ok((goal, row))
}

pub(super) async fn check_edit(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    goal: &goals::Model,
    version: i64,
) -> Result<()> {
    if !objectives::can_edit(conn, scope, goal).await? {
        return Err(ApiError::forbidden());
    }
    check_version(goal.version, version)?;
    require_member(conn, scope.workspace_id, Id::from(goal.owner_id)).await
}

pub(super) async fn touch(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    goal: &goals::Model,
) -> Result<i64> {
    let version = goal.version + 1;
    goals::Entity::update(goals::ActiveModel {
        id: Set(goal.id),
        version: Set(version),
        updated_at: Set(db::now()),
        updated_by: Set(scope.user.id.into()),
        ..Default::default()
    })
    .exec(conn)
    .await?;
    Ok(version)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    title: String,
    measure_kind: MeasureKind,
    unit: String,
    definition: String,
    baseline_value: String,
    target_value: String,
    goal_version: i64,
    state: Option<String>,
}

fn set_definition(row: &mut results::Model, fields: Definition) -> Result<()> {
    let baseline = parse_decimal(&fields.baseline_value).ok_or_else(invalid)?;
    let target = parse_decimal(&fields.target_value).ok_or_else(invalid)?;
    if !fields.measure_kind.valid_range(baseline, target) {
        return Err(invalid());
    }
    row.title = checked_text(fields.title, 1, 200)?;
    row.unit = checked_text(fields.unit, 1, 32)?;
    row.definition = checked_text(fields.definition, 1, 8000)?;
    row.measure_kind = fields.measure_kind.key().into();
    row.baseline_value = baseline;
    row.target_value = target;
    Ok(())
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(fields): Json<Definition>,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let goal = objectives::find(&tx, &scope, id).await?;
    check_edit(&tx, &scope, &goal, fields.goal_version).await?;
    if !matches!(goal.state.as_str(), "draft" | "active") || fields.state.is_some() {
        return Err(invalid());
    }
    let now = db::now();
    let by = i64::from(scope.user.id);
    let mut row = results::Model {
        id: s.next_id()?.into(),
        workspace_id: scope.workspace_id.into(),
        objective_id: goal.id,
        title: String::new(),
        measure_kind: String::new(),
        unit: String::new(),
        definition: String::new(),
        baseline_value: 0,
        target_value: 0,
        final_update_id: 0,
        state: "active".into(),
        version: 1,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
    };
    set_definition(&mut row, fields)?;
    results::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    let version = touch(&tx, &scope, &goal).await?;
    audit(
        &s,
        &tx,
        &scope,
        "key_result_created",
        "okr-objectives",
        goal.id,
        version,
    )
    .await?;
    let value = result_value(&tx, &goal, &row).await?;
    tx.commit().await?;
    Ok(Json(json!({"item": value, "goal_version": version})))
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, kr)): Path<(String, Id, Id)>,
    Json(fields): Json<Definition>,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let (goal, before) = pair(&tx, &scope, kr).await?;
    if goal.id != i64::from(id) {
        return Err(ApiError::missing());
    }
    check_edit(&tx, &scope, &goal, fields.goal_version).await?;
    if !matches!(goal.state.as_str(), "draft" | "active") || before.state != "active" {
        return Err(invalid());
    }
    let mut row = before.clone();
    if let Some(state) = &fields.state {
        if !matches!(state.as_str(), "active" | "archived") {
            return Err(invalid());
        }
        row.state.clone_from(state);
    }
    set_definition(&mut row, fields)?;
    let changed_measure = row.measure_kind != before.measure_kind
        || row.unit != before.unit
        || row.baseline_value != before.baseline_value
        || row.target_value != before.target_value
        || row.definition != before.definition;
    if changed_measure && latest(&tx, &before).await?.is_some() {
        return Err(ApiError::conflict(
            "A measured key result has a fixed definition.",
        ));
    }
    if (row.state != before.state || row.measure_kind != before.measure_kind)
        && goals::Entity::find()
            .filter(goals::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(goals::Column::ParentKrId.eq(row.id))
            .one(&tx)
            .await?
            .is_some()
    {
        return Err(ApiError::conflict(
            "Move aligned goals before changing this key result.",
        ));
    }
    if goal.state == "active" && row.state == "archived" {
        let active = result_query(scope.workspace_id, goal.id)
            .filter(results::Column::State.eq("active"))
            .filter(results::Column::Id.ne(row.id))
            .one(&tx)
            .await?;
        if active.is_none() {
            return Err(ApiError::conflict("An active goal needs a key result."));
        }
    }
    row.version += 1;
    results::Entity::update(results::ActiveModel {
        id: Set(row.id),
        title: Set(row.title.clone()),
        measure_kind: Set(row.measure_kind.clone()),
        unit: Set(row.unit.clone()),
        definition: Set(row.definition.clone()),
        baseline_value: Set(row.baseline_value),
        target_value: Set(row.target_value),
        state: Set(row.state.clone()),
        version: Set(row.version),
        updated_at: Set(db::now()),
        updated_by: Set(scope.user.id.into()),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    let version = touch(&tx, &scope, &goal).await?;
    audit(
        &s,
        &tx,
        &scope,
        "key_result_updated",
        "okr-objectives",
        goal.id,
        version,
    )
    .await?;
    let value = result_value(&tx, &goal, &row).await?;
    tx.commit().await?;
    Ok(Json(json!({"item": value, "goal_version": version})))
}

pub async fn history(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, kr)): Path<(String, Id)>,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    let (_, row) = pair(&s.db, &scope, kr).await?;
    let query = ListQuery::parse(&HISTORY, &raw)?;
    let (rows, total) = resource::list(
        &s.db,
        &HISTORY,
        history_query(row.workspace_id, row.id),
        &scope.workspace_id,
        &query,
    )
    .await?;
    Ok(Json(envelope(
        rows.iter().map(update_value).collect(),
        total,
        &query,
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    actual_value: String,
    observation_date: String,
    source: String,
    #[serde(default)]
    evidence_url: String,
    #[serde(default)]
    note: String,
    corrects_id: Option<Id>,
    client_id: String,
    goal_version: i64,
}

pub async fn record(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, kr)): Path<(String, Id)>,
    Json(body): Json<Observation>,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let (goal, row) = pair(&tx, &scope, kr).await?;
    let allowed = objectives::can_edit(&tx, &scope, &goal).await?
        || (goal.scope == "company" && goal.owner_id == i64::from(scope.user.id));
    if !allowed {
        return Err(ApiError::forbidden());
    }
    let actual = parse_decimal(&body.actual_value).ok_or_else(invalid)?;
    if row.measure_kind == "binary" && !MeasureKind::Binary.valid_actual(actual) {
        return Err(invalid());
    }
    let source = checked_text(body.source, 1, 300)?;
    let note = checked_text(body.note, 0, 8000)?;
    let client_id = checked_text(body.client_id, 1, 80)?;
    let evidence_url = body.evidence_url.trim().to_owned();
    if !evidence_url.is_empty()
        && (evidence_url.len() > 2048
            || !reqwest::Url::parse(&evidence_url)
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some()))
    {
        return Err(invalid());
    }
    let corrects_id = body.corrects_id.map(i64::from).unwrap_or(0);
    let query = history_query(row.workspace_id, row.id);
    if let Some(existing) = query
        .clone()
        .filter(updates::Column::ClientId.eq(&client_id))
        .one(&tx)
        .await?
    {
        if existing.created_by != i64::from(scope.user.id)
            || existing.actual_value != actual
            || existing.observation_date != body.observation_date
            || existing.source != source
            || existing.evidence_url != evidence_url
            || existing.note != note
            || existing.corrects_id != corrects_id
        {
            return Err(ApiError::conflict("This update ID has already been used."));
        }
        return Ok(Json(
            json!({"item": update_value(&existing), "goal_version": goal.version}),
        ));
    }
    check_version(goal.version, body.goal_version)?;
    require_member(&tx, scope.workspace_id, Id::from(goal.owner_id)).await?;
    if goal.state != "active" || row.state != "active" {
        return Err(ApiError::conflict(
            "Updates require an active goal and key result.",
        ));
    }
    let date = super::super::model::parse_date(&body.observation_date).ok_or_else(invalid)?;
    let now = db::now();
    if body.observation_date < goal.start_date
        || body.observation_date > goal.end_date
        || date > super::super::model::date_in(&goal.timezone, now)
    {
        return Err(invalid());
    }
    if corrects_id != 0 {
        query
            .clone()
            .filter(updates::Column::Id.eq(corrects_id))
            .filter(updates::Column::ObservationDate.eq(&body.observation_date))
            .one(&tx)
            .await?
            .ok_or_else(ApiError::missing)?;
        if query
            .clone()
            .filter(updates::Column::CorrectsId.eq(corrects_id))
            .one(&tx)
            .await?
            .is_some()
        {
            return Err(ApiError::conflict(
                "This update has already been corrected.",
            ));
        }
    } else if query
        .filter(updates::Column::ObservationDate.eq(&body.observation_date))
        .one(&tx)
        .await?
        .is_some()
    {
        return Err(ApiError::conflict(
            "Correct the existing update for this date.",
        ));
    }
    let update = updates::Model {
        id: s.next_id()?.into(),
        workspace_id: row.workspace_id,
        key_result_id: row.id,
        actual_value: actual,
        observation_date: body.observation_date,
        source,
        evidence_url,
        note,
        corrects_id,
        client_id,
        created_at: now,
        created_by: scope.user.id.into(),
    };
    updates::Entity::insert(update.clone().into_active_model())
        .exec(&tx)
        .await?;
    let version = touch(&tx, &scope, &goal).await?;
    audit(
        &s,
        &tx,
        &scope,
        if corrects_id == 0 {
            "measured"
        } else {
            "measurement_corrected"
        },
        "okr-objectives",
        goal.id,
        version,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"item": update_value(&update), "goal_version": version}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    to: String,
    version: i64,
    #[serde(default)]
    note: String,
}

pub async fn transition(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Transition>,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let goal = objectives::find(&tx, &scope, id).await?;
    if body.to == "archived" {
        scope.require("okr.manage")?;
        check_version(goal.version, body.version)?;
    } else {
        check_edit(&tx, &scope, &goal, body.version).await?;
    }
    let note = checked_text(body.note, 0, 8000)?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let version = goal.version + 1;
    let mut change = goals::ActiveModel {
        id: Set(goal.id),
        state: Set(body.to.clone()),
        version: Set(version),
        updated_at: Set(now),
        updated_by: Set(by),
        ..Default::default()
    };
    match (goal.state.as_str(), body.to.as_str()) {
        ("draft", "active") => {
            result_query(scope.workspace_id, goal.id)
                .filter(results::Column::State.eq("active"))
                .one(&tx)
                .await?
                .ok_or_else(invalid)?;
        }
        ("active", "closed") => {
            let mut missing = false;
            for row in result_query(scope.workspace_id, goal.id).all(&tx).await? {
                let final_update = latest(&tx, &row).await?.map(|update| update.id);
                missing |= row.state == "active" && final_update.is_none();
                results::Entity::update(results::ActiveModel {
                    id: Set(row.id),
                    final_update_id: Set(final_update.unwrap_or(0)),
                    updated_at: Set(now),
                    updated_by: Set(by),
                    ..Default::default()
                })
                .exec(&tx)
                .await?;
            }
            if note.is_empty()
                && (missing || super::super::model::today_in(&goal.timezone, now) < goal.end_date)
            {
                return Err(ApiError::bad(
                    "Add a closure note for early closure or missing measurements.",
                ));
            }
            change.closed_at = Set(now);
            change.closed_by = Set(by);
            change.closure_note = Set(note);
        }
        ("closed", "archived") => {
            if note.is_empty() {
                return Err(invalid());
            }
            change.archived_at = Set(now);
            change.archived_by = Set(by);
        }
        _ => return Err(ApiError::conflict("This goal cannot move to that state.")),
    }
    let row = goals::Entity::update(change).exec(&tx).await?;
    audit(
        &s,
        &tx,
        &scope,
        &body.to,
        "okr-objectives",
        goal.id,
        version,
    )
    .await?;
    let value = objectives::view(&tx, &scope, &row).await?;
    tx.commit().await?;
    Ok(Json(value))
}
