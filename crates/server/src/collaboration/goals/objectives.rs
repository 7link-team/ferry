use super::{
    audit, check_version, checked_text,
    entities::{okr_key_results as results, okr_objectives as objectives},
    envelope, invalid, require_member,
    rules::PeriodKind,
    teams,
};
use crate::{
    accounts::workspace::{Scope, business_timezone},
    db,
    error::{ApiError, Json, Path, Query, Result},
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::extract::State;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter,
    QuerySelect, QueryTrait, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const SPEC: Spec = Spec {
    search: &["title"],
    filters: &[
        "scope",
        "period_kind",
        "state",
        "team_id",
        "owner_id",
        "start_date",
    ],
    sortable: &["start_date", "updated_at", "title"],
    default_sort: "-start_date",
};

fn base(scope: &Scope) -> sea_orm::Select<objectives::Entity> {
    objectives::Entity::find().filter(objectives::Column::WorkspaceId.eq(scope.workspace_id))
}

fn visible(scope: &Scope) -> sea_orm::Select<objectives::Entity> {
    let base = base(scope);
    if scope.permissions.contains("okr.manage") {
        return base;
    }
    let team_ids = teams::membership_query(scope)
        .select_only()
        .column(super::entities::okr_team_members::Column::TeamId)
        .into_query();
    base.filter(
        Condition::any()
            .add(objectives::Column::Scope.eq("company"))
            .add(
                Condition::all()
                    .add(objectives::Column::Scope.eq("team"))
                    .add(objectives::Column::TeamId.in_subquery(team_ids.clone())),
            )
            .add(
                Condition::all()
                    .add(objectives::Column::Scope.eq("personal"))
                    .add(
                        Condition::any()
                            .add(objectives::Column::OwnerId.eq(scope.user.id))
                            .add(
                                Condition::all()
                                    .add(objectives::Column::Visibility.eq("team_shared"))
                                    .add(objectives::Column::TeamId.in_subquery(team_ids)),
                            ),
                    ),
            ),
    )
}

pub(super) async fn find(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<objectives::Model> {
    visible(scope)
        .filter(objectives::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

async fn raw_find(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: i64,
) -> Result<objectives::Model> {
    base(scope)
        .filter(objectives::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

async fn parent_result(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<results::Model> {
    results::Entity::find_by_id(i64::from(id))
        .filter(results::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

pub(super) async fn can_edit(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    row: &objectives::Model,
) -> Result<bool> {
    if scope.permissions.contains("okr.manage") {
        return Ok(true);
    }
    if !scope.permissions.contains("okr.write") {
        return Ok(false);
    }
    Ok(match row.scope.as_str() {
        "personal" => row.owner_id == i64::from(scope.user.id),
        "team" => teams::team_memberships(conn, scope)
            .await?
            .get(&row.team_id)
            .is_some_and(|role| role == "manager" || row.owner_id == i64::from(scope.user.id)),
        _ => false,
    })
}

fn value(
    row: &objectives::Model,
    parent: i64,
    parent_version: Option<i64>,
    editable: bool,
) -> Value {
    json!({
        "id": Id::from(row.id), "owner_id": Id::from(row.owner_id), "team_id": Id::from(row.team_id),
        "parent_kr_id": Id::from(parent), "parent_version": parent_version, "scope": row.scope, "visibility": row.visibility, "title": row.title,
        "description": row.description, "period_kind": row.period_kind, "start_date": row.start_date,
        "end_date": row.end_date, "timezone": row.timezone, "state": row.state,
        "closure_note": row.closure_note, "version": row.version, "closed_at": row.closed_at,
        "updated_at": row.updated_at, "can_edit": editable,
    })
}

pub(super) async fn view(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    row: &objectives::Model,
) -> Result<Value> {
    let mut parent = None;
    if row.parent_kr_id != 0
        && let Some(kr) = results::Entity::find_by_id(row.parent_kr_id)
            .filter(results::Column::WorkspaceId.eq(scope.workspace_id))
            .one(conn)
            .await?
        && let Some(objective) = visible(scope)
            .filter(objectives::Column::Id.eq(kr.objective_id))
            .one(conn)
            .await?
    {
        parent = Some(objective.version);
    }
    Ok(value(
        row,
        parent.map_or(0, |_| row.parent_kr_id),
        parent,
        can_edit(conn, scope, row).await?,
    ))
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    let parent = raw
        .remove("parent_kr_id")
        .map(|value| value.parse::<Id>().map_err(|_| invalid()))
        .transpose()?;
    let query = ListQuery::parse(&SPEC, &raw)?;
    let mut selection = visible(&scope);
    if let Some(parent) = parent {
        if i64::from(parent) != 0 {
            let kr = parent_result(&s.db, &scope, parent).await?;
            find(&s.db, &scope, Id::from(kr.objective_id)).await?;
            selection = selection.filter(objectives::Column::ParentKrId.eq(parent));
        } else {
            let visible_parents = visible(&scope).select_only().column(objectives::Column::Id);
            let visible_results = results::Entity::find()
                .filter(results::Column::WorkspaceId.eq(scope.workspace_id))
                .filter(results::Column::ObjectiveId.in_subquery(visible_parents.into_query()))
                .select_only()
                .column(results::Column::Id);
            selection = selection.filter(
                objectives::Column::ParentKrId.not_in_subquery(visible_results.into_query()),
            );
        }
    }
    let (rows, total) =
        resource::list(&s.db, &SPEC, selection, &scope.workspace_id, &query).await?;
    let mut items = Vec::new();
    for row in rows {
        items.push(view(&s.db, &scope, &row).await?);
    }
    Ok(Json(envelope(items, total, &query)))
}

pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    let row = find(&s.db, &scope, id).await?;
    Ok(Json(view(&s.db, &scope, &row).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    owner_id: Id,
    team_id: Id,
    scope: String,
    visibility: String,
    title: String,
    description: String,
    period_kind: PeriodKind,
    anchor_date: String,
    parent_kr_id: Option<Id>,
    parent_version: Option<i64>,
    previous_parent_version: Option<i64>,
    version: Option<i64>,
}

async fn check_owner(conn: &impl ConnectionTrait, scope: &Scope, fields: &Fields) -> Result<()> {
    require_member(conn, scope.workspace_id, fields.owner_id).await?;
    let team_id = i64::from(fields.team_id);
    if !matches!(
        (fields.scope.as_str(), fields.visibility.as_str(), team_id),
        ("company", "scoped", 0)
            | ("team", "scoped", 1..)
            | ("personal", "scoped", 0)
            | ("personal", "team_shared", 1..)
    ) {
        return Err(invalid());
    }
    if team_id != 0 {
        let team = teams::find(conn, scope.workspace_id, fields.team_id).await?;
        if team.state != "active"
            || !teams::active_member(conn, scope.workspace_id, team_id, fields.owner_id).await?
        {
            return Err(invalid());
        }
    }
    if scope.permissions.contains("okr.manage") {
        return Ok(());
    }
    let allowed = match fields.scope.as_str() {
        "personal" => fields.owner_id == scope.user.id,
        "team" => teams::team_memberships(conn, scope)
            .await?
            .get(&team_id)
            .is_some_and(|role| role == "manager" || fields.owner_id == scope.user.id),
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

async fn check_alignment(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    row: &objectives::Model,
    old_parent: i64,
    fields: &Fields,
) -> Result<()> {
    if old_parent != row.parent_kr_id && old_parent != 0 {
        let old = parent_result(conn, scope, Id::from(old_parent)).await?;
        if let Some(version) = fields.previous_parent_version {
            check_version(
                raw_find(conn, scope, old.objective_id).await?.version,
                version,
            )?;
        } else {
            return Err(invalid());
        }
    }
    if row.parent_kr_id == 0 {
        return Ok(());
    }
    let kr = parent_result(conn, scope, Id::from(row.parent_kr_id)).await?;
    let mut parent = find(conn, scope, Id::from(kr.objective_id)).await?;
    if old_parent != row.parent_kr_id {
        check_version(parent.version, fields.parent_version.ok_or_else(invalid)?)?;
        if kr.state != "active" || matches!(parent.state.as_str(), "closed" | "archived") {
            return Err(invalid());
        }
    }
    let rank = |kind: &str| {
        ["week", "month", "quarter", "year"]
            .iter()
            .position(|value| *value == kind)
    };
    if row.start_date < parent.start_date
        || row.start_date > parent.end_date
        || rank(&row.period_kind) > rank(&parent.period_kind)
    {
        return Err(invalid());
    }
    let mut seen = HashSet::from([row.id]);
    loop {
        if !seen.insert(parent.id) {
            return Err(invalid());
        }
        if parent.parent_kr_id == 0 {
            return Ok(());
        }
        let ancestor = parent_result(conn, scope, Id::from(parent.parent_kr_id)).await?;
        parent = raw_find(conn, scope, ancestor.objective_id).await?;
    }
}

fn set_fields(row: &mut objectives::Model, fields: &Fields) -> Result<()> {
    let anchor = super::super::model::parse_date(&fields.anchor_date).ok_or_else(invalid)?;
    let (start, end) = fields.period_kind.bounds(anchor).ok_or_else(invalid)?;
    row.owner_id = fields.owner_id.into();
    row.team_id = fields.team_id.into();
    if let Some(parent) = fields.parent_kr_id {
        row.parent_kr_id = parent.into();
    }
    row.scope.clone_from(&fields.scope);
    row.visibility.clone_from(&fields.visibility);
    row.title = checked_text(fields.title.clone(), 1, 200)?;
    row.description = checked_text(fields.description.clone(), 0, 8000)?;
    row.period_kind = fields.period_kind.key().into();
    row.start_date = start.to_string();
    row.end_date = end.to_string();
    Ok(())
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(fields): Json<Fields>,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    check_owner(&tx, &scope, &fields).await?;
    let timezone = business_timezone(&tx, scope.workspace_id)
        .await?
        .ok_or_else(|| {
            ApiError::conflict("Confirm the workspace time zone before creating goals.")
        })?;
    let now = db::now();
    let by = i64::from(scope.user.id);
    let mut row = objectives::Model {
        id: s.next_id()?.into(),
        workspace_id: scope.workspace_id.into(),
        owner_id: 0,
        team_id: 0,
        parent_kr_id: 0,
        scope: String::new(),
        visibility: String::new(),
        title: String::new(),
        description: String::new(),
        period_kind: String::new(),
        start_date: String::new(),
        end_date: String::new(),
        timezone: timezone.name().into(),
        state: "draft".into(),
        closure_note: String::new(),
        version: 1,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
        closed_at: 0,
        closed_by: 0,
        archived_at: 0,
        archived_by: 0,
    };
    set_fields(&mut row, &fields)?;
    check_alignment(&tx, &scope, &row, 0, &fields).await?;
    objectives::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    audit(
        &s,
        &tx,
        &scope,
        "created",
        "okr-objectives",
        row.id,
        row.version,
    )
    .await?;
    let response = view(&tx, &scope, &row).await?;
    tx.commit().await?;
    Ok(Json(response))
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(fields): Json<Fields>,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut row = find(&tx, &scope, id).await?;
    if !can_edit(&tx, &scope, &row).await? {
        return Err(ApiError::forbidden());
    }
    check_version(row.version, fields.version.ok_or_else(invalid)?)?;
    if !matches!(row.state.as_str(), "draft" | "active") {
        return Err(ApiError::conflict("This goal is closed."));
    }
    if row.state == "active"
        && (fields.owner_id != Id::from(row.owner_id)
            || (row.scope != "personal" && fields.team_id != Id::from(row.team_id))
            || fields.scope != row.scope
            || fields.period_kind.key() != row.period_kind
            || fields.anchor_date != row.start_date)
    {
        return Err(ApiError::conflict(
            "The owner, scope and period are fixed after activation.",
        ));
    }
    check_owner(&tx, &scope, &fields).await?;
    let old_parent = row.parent_kr_id;
    let old_start = row.start_date.clone();
    let old_period = row.period_kind.clone();
    set_fields(&mut row, &fields)?;
    if fields.parent_kr_id.is_some() || row.start_date != old_start || row.period_kind != old_period
    {
        check_alignment(&tx, &scope, &row, old_parent, &fields).await?;
    }
    row.version += 1;
    row.updated_at = db::now();
    row.updated_by = scope.user.id.into();
    objectives::Entity::update(objectives::ActiveModel {
        id: Set(row.id),
        owner_id: Set(row.owner_id),
        team_id: Set(row.team_id),
        parent_kr_id: Set(row.parent_kr_id),
        scope: Set(row.scope.clone()),
        visibility: Set(row.visibility.clone()),
        title: Set(row.title.clone()),
        description: Set(row.description.clone()),
        period_kind: Set(row.period_kind.clone()),
        start_date: Set(row.start_date.clone()),
        end_date: Set(row.end_date.clone()),
        version: Set(row.version),
        updated_at: Set(row.updated_at),
        updated_by: Set(row.updated_by),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    audit(
        &s,
        &tx,
        &scope,
        if old_parent == row.parent_kr_id {
            "updated"
        } else {
            "realigned"
        },
        "okr-objectives",
        row.id,
        row.version,
    )
    .await?;
    let response = view(&tx, &scope, &row).await?;
    tx.commit().await?;
    Ok(Json(response))
}
