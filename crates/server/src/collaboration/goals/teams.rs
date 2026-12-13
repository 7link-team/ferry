use super::{
    audit, check_version, checked_text,
    entities::{okr_team_members as members, okr_teams as teams},
    envelope, invalid, require_member,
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
use std::collections::{HashMap, HashSet};

const SPEC: Spec = Spec {
    search: &["name"],
    filters: &["state"],
    sortable: &["name", "created_at", "updated_at"],
    default_sort: "name",
};

fn value(row: teams::Model) -> Value {
    json!({"id": Id::from(row.id), "name": row.name, "state": row.state, "version": row.version})
}

pub(super) async fn find(
    conn: &impl ConnectionTrait,
    workspace: Id,
    id: Id,
) -> Result<teams::Model> {
    teams::Entity::find_by_id(i64::from(id))
        .filter(teams::Column::WorkspaceId.eq(workspace))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

pub(super) fn membership_query(scope: &Scope) -> sea_orm::Select<members::Entity> {
    let active = teams::Entity::find()
        .filter(teams::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(teams::Column::State.eq("active"));
    members::Entity::find()
        .filter(members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(members::Column::UserId.eq(scope.user.id))
        .filter(members::Column::State.eq("active"))
        .filter(
            members::Column::TeamId
                .in_subquery(active.select_only().column(teams::Column::Id).into_query()),
        )
}

pub(super) async fn team_memberships(
    conn: &impl ConnectionTrait,
    scope: &Scope,
) -> Result<HashMap<i64, String>> {
    Ok(membership_query(scope)
        .all(conn)
        .await?
        .into_iter()
        .map(|row| (row.team_id, row.team_role))
        .collect())
}

pub(super) async fn active_member(
    conn: &impl ConnectionTrait,
    workspace: Id,
    team: i64,
    user: Id,
) -> Result<bool> {
    Ok(members::Entity::find_by_id((team, i64::from(user)))
        .filter(members::Column::WorkspaceId.eq(workspace))
        .filter(members::Column::State.eq("active"))
        .one(conn)
        .await?
        .is_some())
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    let query = ListQuery::parse(&SPEC, &raw)?;
    let mut base = teams::Entity::find();
    if !scope.permissions.contains("okr.manage") {
        base = base
            .filter(teams::Column::Id.is_in(team_memberships(&s.db, &scope).await?.into_keys()));
    }
    let (rows, total) = resource::list(&s.db, &SPEC, base, &scope.workspace_id, &query).await?;
    Ok(Json(envelope(
        rows.into_iter().map(value).collect(),
        total,
        &query,
    )))
}

pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    if !scope.permissions.contains("okr.manage")
        && !team_memberships(&s.db, &scope)
            .await?
            .contains_key(&i64::from(id))
    {
        return Err(ApiError::missing());
    }
    Ok(Json(value(find(&s.db, scope.workspace_id, id).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    name: String,
    state: String,
    version: i64,
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<Create>,
) -> Result<Json<Value>> {
    scope.require("okr.manage")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let by = i64::from(scope.user.id);
    let now = db::now();
    let row = teams::Model {
        id: s.next_id()?.into(),
        workspace_id: scope.workspace_id.into(),
        name: checked_text(body.name, 1, 120)?,
        state: "active".into(),
        version: 1,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
    };
    teams::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    audit(&s, &tx, &scope, "created", "okr-teams", row.id, row.version).await?;
    tx.commit().await?;
    Ok(Json(value(row)))
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Update>,
) -> Result<Json<Value>> {
    scope.require("okr.manage")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    check_version(row.version, body.version)?;
    if !matches!(body.state.as_str(), "active" | "archived") {
        return Err(invalid());
    }
    let mut changes = row.into_active_model();
    changes.name = Set(checked_text(body.name, 1, 120)?);
    changes.state = Set(body.state);
    changes.version = Set(body.version + 1);
    changes.updated_at = Set(db::now());
    changes.updated_by = Set(scope.user.id.into());
    let row = teams::Entity::update(changes).exec(&tx).await?;
    audit(&s, &tx, &scope, "updated", "okr-teams", row.id, row.version).await?;
    tx.commit().await?;
    Ok(Json(value(row)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    user_id: Id,
    team_role: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceMembers {
    version: i64,
    members: Vec<Member>,
}

async fn active_members(
    conn: &impl ConnectionTrait,
    workspace: Id,
    team: Id,
) -> Result<Vec<Value>> {
    Ok(members::Entity::find()
        .filter(members::Column::WorkspaceId.eq(workspace))
        .filter(members::Column::TeamId.eq(team))
        .filter(members::Column::State.eq("active"))
        .order_by_asc(members::Column::UserId)
        .all(conn)
        .await?
        .into_iter()
        .map(|row| json!({"user_id": Id::from(row.user_id), "team_role": row.team_role}))
        .collect())
}

pub async fn members(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("okr.manage")?;
    let team = find(&s.db, scope.workspace_id, id).await?;
    Ok(Json(
        json!({"items": active_members(&s.db, scope.workspace_id, id).await?, "version": team.version}),
    ))
}

pub async fn replace_members(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<ReplaceMembers>,
) -> Result<Json<Value>> {
    scope.require("okr.manage")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let team = find(&tx, scope.workspace_id, id).await?;
    check_version(team.version, body.version)?;
    if team.state != "active" {
        return Err(invalid());
    }
    let mut unique = HashSet::new();
    for member in &body.members {
        if !unique.insert(member.user_id)
            || !matches!(member.team_role.as_str(), "member" | "manager")
        {
            return Err(invalid());
        }
        require_member(&tx, scope.workspace_id, member.user_id).await?;
    }
    let mut stored: HashMap<i64, members::Model> = members::Entity::find()
        .filter(members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(members::Column::TeamId.eq(id))
        .all(&tx)
        .await?
        .into_iter()
        .map(|row| (row.user_id, row))
        .collect();
    let now = db::now();
    let by = i64::from(scope.user.id);
    for member in body.members {
        let user = i64::from(member.user_id);
        if let Some(row) = stored.remove(&user) {
            if row.state != "active" || row.team_role != member.team_role {
                let mut change = row.into_active_model();
                change.state = Set("active".into());
                change.team_role = Set(member.team_role);
                change.updated_at = Set(now);
                change.updated_by = Set(by);
                members::Entity::update(change).exec(&tx).await?;
            }
        } else {
            members::Entity::insert(
                members::Model {
                    team_id: id.into(),
                    user_id: user,
                    workspace_id: scope.workspace_id.into(),
                    team_role: member.team_role,
                    state: "active".into(),
                    created_at: now,
                    created_by: by,
                    updated_at: now,
                    updated_by: by,
                }
                .into_active_model(),
            )
            .exec(&tx)
            .await?;
        }
    }
    for row in stored.into_values().filter(|row| row.state == "active") {
        let mut change = row.into_active_model();
        change.state = Set("removed".into());
        change.updated_at = Set(now);
        change.updated_by = Set(by);
        members::Entity::update(change).exec(&tx).await?;
    }
    let mut change = team.into_active_model();
    let version = body.version + 1;
    change.version = Set(version);
    change.updated_at = Set(now);
    change.updated_by = Set(by);
    teams::Entity::update(change).exec(&tx).await?;
    audit(
        &s,
        &tx,
        &scope,
        "members_updated",
        "okr-teams",
        id.into(),
        version,
    )
    .await?;
    let items = active_members(&tx, scope.workspace_id, id).await?;
    tx.commit().await?;
    Ok(Json(json!({"items": items, "version": version})))
}
