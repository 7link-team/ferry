//! Saved filter views of the work-item list (Jira "saved filters", PingCode
//! "视图"), and turning a plain-language sentence into the same filters.
//!
//! A view is personal (only its owner sees and changes it) or shared with
//! the workspace (everyone with `collaboration.read` sees it; changing it
//! needs `collaboration.update`). Each member may pick one visible view as
//! their default. Filters are a flat string map of [`FIELDS`]; dates stay
//! symbolic (`due=this_week`) so a view keeps its meaning over time.
use std::collections::BTreeMap;

use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::filter_text::{self, DUES, Vocabulary};
use super::model::Status;
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        ai_agents, iterations, milestones, users, work_item_view_defaults as defaults,
        work_item_views as views, workspace_members,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};

/// The filters a view can hold, as the list page sends them.
pub(crate) const FIELDS: [&str; 9] = [
    "kind",
    "status",
    "priority",
    "assignee",
    "goal",
    "iteration_id",
    "milestone_id",
    "due",
    "q",
];
const NAME_MAX: usize = 64;
const KEYWORD_MAX: usize = 200;
/// Views one member can own (personal and shared together).
const MAX_PER_OWNER: u64 = 100;

fn view_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.view_invalid"),
    )
}

fn id_like(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
}

fn list_of(value: &str, allowed: &[&str]) -> bool {
    value.split(',').all(|v| allowed.contains(&v))
}

/// Keeps known, well-formed filters; empty values are dropped.
pub(crate) fn clean_filters(raw: BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let statuses: Vec<&str> = Status::ALL.iter().map(|s| s.as_str()).collect();
    let mut out = BTreeMap::new();
    for (key, value) in raw {
        if !FIELDS.contains(&key.as_str()) {
            return Err(view_invalid());
        }
        let value = value.trim().to_owned();
        if value.is_empty() {
            continue;
        }
        let ok = match key.as_str() {
            "kind" => list_of(&value, &super::api::KINDS),
            "status" => list_of(&value, &statuses),
            "priority" => list_of(&value, &["urgent", "high", "medium", "low"]),
            "assignee" => {
                value == "me"
                    || value
                        .split_once(':')
                        .is_some_and(|(k, id)| matches!(k, "user" | "agent") && id_like(id))
            }
            "goal" | "iteration_id" | "milestone_id" => id_like(&value),
            "due" => DUES.contains(&value.as_str()),
            "q" => value.chars().count() <= KEYWORD_MAX,
            _ => false,
        };
        if !ok {
            return Err(view_invalid());
        }
        out.insert(key, value);
    }
    Ok(out)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(view_invalid());
    }
    Ok(name.to_owned())
}

/// Views the caller sees: their own and the shared ones.
fn visible(scope: &Scope) -> sea_orm::Select<views::Entity> {
    views::Entity::find()
        .filter(views::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(
            Condition::any()
                .add(views::Column::OwnerId.eq(scope.user.id))
                .add(views::Column::Shared.eq(1)),
        )
}

async fn find_visible(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<views::Model> {
    visible(scope)
        .filter(views::Column::Id.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// Shared views change with `collaboration.update`; personal ones only by their owner.
fn may_edit(scope: &Scope, view: &views::Model) -> bool {
    if view.shared == 1 {
        scope.permissions.contains("collaboration.update")
    } else {
        view.owner_id == i64::from(scope.user.id)
    }
}

async fn default_of(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Option<i64>> {
    Ok(defaults::Entity::find()
        .filter(defaults::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(defaults::Column::UserId.eq(scope.user.id))
        .one(conn)
        .await?
        .map(|d| d.view_id))
}

fn json_of(scope: &Scope, view: &views::Model, default: Option<i64>) -> Value {
    let filters: Value = serde_json::from_str(&view.filters).unwrap_or_else(|_| json!({}));
    json!({
        "id": Id::from(view.id),
        "name": view.name,
        "shared": view.shared == 1,
        "filters": filters,
        "owner_id": Id::from(view.owner_id),
        "mine": view.owner_id == i64::from(scope.user.id),
        "editable": may_edit(scope, view),
        "default": default == Some(view.id),
        "updated_at": view.updated_at,
    })
}

pub async fn list(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let rows = visible(&scope)
        .order_by_asc(views::Column::Id)
        .all(&s.db)
        .await?;
    // A default whose view is gone or no longer shared reads as none.
    let default = default_of(&s.db, &scope)
        .await?
        .filter(|d| rows.iter().any(|r| r.id == *d));
    Ok(Json(json!({
        "items": rows.iter().map(|r| json_of(&scope, r, default)).collect::<Vec<_>>(),
        "default_id": default.map(Id::from),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    name: String,
    #[serde(default)]
    shared: bool,
    #[serde(default)]
    filters: BTreeMap<String, String>,
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.read")?;
    if body.shared {
        scope.require("collaboration.update")?;
    }
    let name = clean_name(&body.name)?;
    let filters = clean_filters(body.filters)?;
    let owned = sea_orm::PaginatorTrait::count(
        views::Entity::find()
            .filter(views::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(views::Column::OwnerId.eq(scope.user.id)),
        &s.db,
    )
    .await?;
    if owned >= MAX_PER_OWNER {
        return Err(view_invalid());
    }
    let (now, by) = (db::now(), i64::from(scope.user.id));
    let row = views::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        owner_id: by,
        shared: i32::from(body.shared),
        name,
        filters: serde_json::to_string(&filters).map_err(|_| view_invalid())?,
        created_at: now,
        created_by: by,
        updated_at: now,
        updated_by: by,
    };
    views::Entity::insert(views::ActiveModel {
        id: Set(row.id),
        workspace_id: Set(row.workspace_id),
        owner_id: Set(row.owner_id),
        shared: Set(row.shared),
        name: Set(row.name.clone()),
        filters: Set(row.filters.clone()),
        created_at: Set(now),
        created_by: Set(by),
        updated_at: Set(now),
        updated_by: Set(by),
    })
    .exec(&s.db)
    .await?;
    Ok((StatusCode::CREATED, Json(json_of(&scope, &row, None))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    shared: Option<bool>,
    #[serde(default)]
    filters: Option<BTreeMap<String, String>>,
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<UpdateBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let row = find_visible(&s.db, &scope, id).await?;
    if !may_edit(&scope, &row) {
        return Err(ApiError::forbidden());
    }
    let mut next = row.clone();
    if let Some(name) = &body.name {
        next.name = clean_name(name)?;
    }
    if let Some(shared) = body.shared {
        // Sharing (or taking back) a view changes what everyone sees.
        if i32::from(shared) != row.shared {
            scope.require("collaboration.update")?;
            if !shared && row.owner_id != i64::from(scope.user.id) {
                // Unsharing would hide it from everyone but its owner: only they may.
                return Err(ApiError::forbidden());
            }
        }
        next.shared = i32::from(shared);
    }
    if let Some(filters) = body.filters {
        next.filters =
            serde_json::to_string(&clean_filters(filters)?).map_err(|_| view_invalid())?;
    }
    next.updated_at = db::now();
    next.updated_by = i64::from(scope.user.id);
    views::Entity::update(views::ActiveModel {
        id: Set(next.id),
        name: Set(next.name.clone()),
        shared: Set(next.shared),
        filters: Set(next.filters.clone()),
        updated_at: Set(next.updated_at),
        updated_by: Set(next.updated_by),
        ..Default::default()
    })
    .exec(&s.db)
    .await?;
    let default = default_of(&s.db, &scope).await?;
    Ok(Json(json_of(&scope, &next, default)))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.read")?;
    let row = find_visible(&s.db, &scope, id).await?;
    if !may_edit(&scope, &row) {
        return Err(ApiError::forbidden());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    views::Entity::delete_by_id(row.id).exec(&tx).await?;
    // Nobody keeps a default that no longer exists.
    defaults::Entity::delete_many()
        .filter(defaults::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(defaults::Column::ViewId.eq(row.id))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultBody {
    /// A visible view, or `null` / "0" for no default.
    #[serde(default)]
    view_id: Option<Id>,
}

/// Sets or clears the caller's own default view.
pub async fn set_default(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<DefaultBody>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let target = body.view_id.map(i64::from).filter(|id| *id != 0);
    if let Some(id) = target {
        find_visible(&s.db, &scope, Id::from(id)).await?;
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    defaults::Entity::delete_many()
        .filter(defaults::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(defaults::Column::UserId.eq(scope.user.id))
        .exec(&tx)
        .await?;
    if let Some(view) = target {
        let by = i64::from(scope.user.id);
        defaults::Entity::insert(defaults::ActiveModel {
            id: Set(i64::from(s.next_id()?)),
            workspace_id: Set(i64::from(scope.workspace_id)),
            user_id: Set(by),
            view_id: Set(view),
            updated_at: Set(db::now()),
            updated_by: Set(by),
        })
        .exec(&tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"default_id": target.map(Id::from)})))
}

// ---------------------------------------------------------------- plain language

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterpretQuery {
    #[serde(default)]
    text: String,
}

/// The names the parser may recognise: active members, enabled Agents the
/// caller can see, and live iterations and milestones.
pub(crate) async fn vocabulary(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Vocabulary> {
    let member_ids: Vec<i64> = workspace_members::Entity::find()
        .select_only()
        .column(workspace_members::Column::UserId)
        .filter(workspace_members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(workspace_members::Column::State.eq("active"))
        .into_tuple()
        .all(conn)
        .await?;
    let mut people: Vec<(String, i64, String)> = users::Entity::find()
        .filter(users::Column::Id.is_in(member_ids))
        .filter(users::Column::Active.eq(1))
        .all(conn)
        .await?
        .into_iter()
        .map(|u| ("user".to_owned(), u.id, u.name))
        .collect();
    people.extend(
        ai_agents::Entity::find()
            .filter(ai_agents::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(ai_agents::Column::State.eq("enabled"))
            .all(conn)
            .await?
            .into_iter()
            .filter(|a| a.visibility == "workspace" || a.owner_id == i64::from(scope.user.id))
            .map(|a| ("agent".to_owned(), a.id, a.name)),
    );
    let iterations = iterations::Entity::find()
        .filter(iterations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(iterations::Column::DeletedAt.eq(0))
        .all(conn)
        .await?
        .into_iter()
        .map(|i| (i.id, i.name, i.version))
        .collect();
    let milestones = milestones::Entity::find()
        .filter(milestones::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(milestones::Column::DeletedAt.eq(0))
        .all(conn)
        .await?
        .into_iter()
        .map(|m| (m.id, m.name, m.version))
        .collect();
    Ok(Vocabulary {
        people,
        iterations,
        milestones,
    })
}

/// `GET work-items-filter?text=…`: the filters a sentence asks for, the
/// phrases that set them, and what was left over (the keyword).
pub async fn interpret(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<InterpretQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let text: String = query.text.chars().take(KEYWORD_MAX * 2).collect();
    if text.trim().is_empty() {
        return Ok(Json(json!({"filters": {}, "terms": [], "remainder": ""})));
    }
    let vocabulary = vocabulary(&s.db, &scope).await?;
    let mut parsed = filter_text::interpret(&text, &vocabulary);
    if let Some(q) = parsed.filters.get_mut("q") {
        *q = q.chars().take(KEYWORD_MAX).collect();
    }
    Ok(Json(serde_json::to_value(parsed).unwrap_or_default()))
}
