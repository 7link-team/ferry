use super::{audit, entities::okr_delivery_links as links, invalid, measurements};
use crate::{
    accounts::workspace::Scope,
    db,
    error::{ApiError, Json, Path, Result},
    snowflake::Id,
    state::AppState,
};
use axum::extract::State;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, Set};
use serde::Deserialize;
use serde_json::{Value, json};

async fn target(conn: &impl ConnectionTrait, scope: &Scope, kind: &str, id: Id) -> Result<Value> {
    scope.require("collaboration.read")?;
    match kind {
        "requirement" => {
            let row = super::super::api::find(conn, scope.workspace_id, id).await?;
            if row.kind != "requirement" {
                return Err(ApiError::missing());
            }
            Ok(json!({"kind": kind, "id": id, "title": row.title, "state": row.status}))
        }
        "milestone" => {
            let row = super::super::planning::live_milestone(conn, scope.workspace_id, id.into())
                .await?
                .ok_or_else(ApiError::missing)?;
            Ok(json!({"kind": kind, "id": id, "title": row.name, "state": row.status}))
        }
        _ => Err(invalid()),
    }
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, kr)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("okr.read")?;
    measurements::pair(&s.db, &scope, kr).await?;
    let mut items = Vec::new();
    if scope.permissions.contains("collaboration.read") {
        for row in links::Entity::find()
            .filter(links::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(links::Column::KeyResultId.eq(kr))
            .filter(links::Column::Active.eq(1))
            .all(&s.db)
            .await?
        {
            match target(&s.db, &scope, &row.target_kind, Id::from(row.target_id)).await {
                Ok(value) => items.push(value),
                Err(error) if error.0 == axum::http::StatusCode::NOT_FOUND => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(Json(
        json!({"total": items.len(), "items": items, "page": 1, "page_size": items.len()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    kind: String,
    id: Id,
    goal_version: i64,
}

pub async fn add(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, kr)): Path<(String, Id)>,
    Json(body): Json<Link>,
) -> Result<Json<Value>> {
    change(s, scope, kr, body, true).await
}

#[derive(Deserialize)]
pub struct Version {
    goal_version: i64,
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, kr, kind, id)): Path<(String, Id, String, Id)>,
    crate::error::Query(version): crate::error::Query<Version>,
) -> Result<Json<Value>> {
    change(
        s,
        scope,
        kr,
        Link {
            kind,
            id,
            goal_version: version.goal_version,
        },
        false,
    )
    .await
}

async fn change(
    s: AppState,
    scope: Scope,
    kr: Id,
    body: Link,
    active: bool,
) -> Result<Json<Value>> {
    scope.require("okr.write")?;
    scope.require("collaboration.read")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let (goal, result) = measurements::pair(&tx, &scope, kr).await?;
    measurements::check_edit(&tx, &scope, &goal, body.goal_version).await?;
    if !matches!(goal.state.as_str(), "draft" | "active")
        || result.state != "active"
        || !matches!(body.kind.as_str(), "milestone" | "requirement")
    {
        return Err(invalid());
    }
    if active {
        target(&tx, &scope, &body.kind, body.id).await?;
    }
    let now = db::now();
    let by = i64::from(scope.user.id);
    let existing = links::Entity::find()
        .filter(links::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(links::Column::KeyResultId.eq(kr))
        .filter(links::Column::TargetKind.eq(&body.kind))
        .filter(links::Column::TargetId.eq(body.id))
        .one(&tx)
        .await?;
    if let Some(row) = existing {
        if row.active == i64::from(active) {
            return Ok(Json(json!({"goal_version": goal.version})));
        }
        let mut change = row.into_active_model();
        change.active = Set(i64::from(active));
        change.updated_at = Set(now);
        change.updated_by = Set(by);
        links::Entity::update(change).exec(&tx).await?;
    } else if active {
        links::Entity::insert(
            links::Model {
                workspace_id: scope.workspace_id.into(),
                key_result_id: kr.into(),
                target_id: body.id.into(),
                target_kind: body.kind,
                active: 1,
                created_at: now,
                created_by: by,
                updated_at: now,
                updated_by: by,
            }
            .into_active_model(),
        )
        .exec(&tx)
        .await?;
    } else {
        return Err(ApiError::missing());
    }
    let version = measurements::touch(&tx, &scope, &goal).await?;
    audit(
        &s,
        &tx,
        &scope,
        if active {
            "delivery_linked"
        } else {
            "delivery_unlinked"
        },
        "okr-objectives",
        goal.id,
        version,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"goal_version": version})))
}
