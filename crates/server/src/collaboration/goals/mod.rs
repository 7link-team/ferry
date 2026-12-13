mod delivery;
mod entities;
mod measurements;
mod objectives;
mod rules;
mod teams;

use crate::{
    accounts::workspace::Scope,
    entities::workspace_members,
    error::{ApiError, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    Router,
    routing::{get, patch, post},
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde_json::{Value, json};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/{workspace}/okr-key-results/{kr}/delivery-links",
            get(delivery::list).post(delivery::add),
        )
        .route(
            "/{workspace}/okr-key-results/{kr}/delivery-links/{kind}/{target}",
            axum::routing::delete(delivery::remove),
        )
        .route(
            "/{workspace}/okr-objectives/{id}/transitions",
            post(measurements::transition),
        )
        .route(
            "/{workspace}/okr-objectives/{id}/key-results",
            get(measurements::list).post(measurements::create),
        )
        .route(
            "/{workspace}/okr-objectives/{id}/key-results/{kr}",
            patch(measurements::update),
        )
        .route(
            "/{workspace}/okr-key-results/{kr}/updates",
            get(measurements::history).post(measurements::record),
        )
        .route(
            "/{workspace}/okr-teams",
            get(teams::list).post(teams::create),
        )
        .route(
            "/{workspace}/okr-teams/{id}",
            get(teams::get).patch(teams::update),
        )
        .route(
            "/{workspace}/okr-teams/{id}/members",
            get(teams::members).put(teams::replace_members),
        )
        .route(
            "/{workspace}/okr-objectives",
            get(objectives::list).post(objectives::create),
        )
        .route(
            "/{workspace}/okr-objectives/{id}",
            get(objectives::get).patch(objectives::update),
        )
}

fn invalid() -> ApiError {
    ApiError::bad("Invalid goal fields")
}

fn check_version(current: i64, expected: i64) -> Result<()> {
    if current == expected {
        Ok(())
    } else {
        Err(ApiError::conflict(
            "The record has changed. Reload and try again.",
        ))
    }
}

fn checked_text(value: String, min: usize, max: usize) -> Result<String> {
    let value = value.trim();
    (min..=max)
        .contains(&value.chars().count())
        .then(|| value.to_owned())
        .ok_or_else(invalid)
}

async fn require_member(conn: &impl ConnectionTrait, workspace: Id, user: Id) -> Result<()> {
    workspace_members::Entity::find()
        .filter(workspace_members::Column::WorkspaceId.eq(workspace))
        .filter(workspace_members::Column::UserId.eq(user))
        .filter(workspace_members::Column::State.eq("active"))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(())
}

async fn audit(
    s: &AppState,
    conn: &impl ConnectionTrait,
    scope: &Scope,
    action: &str,
    resource: &str,
    id: i64,
    version: i64,
) -> Result<()> {
    crate::hosts::activity_in(
        s,
        conn,
        scope,
        action,
        resource,
        &Id::from(id),
        json!({"version": version}),
    )
    .await
}

fn envelope(items: Vec<Value>, total: u64, query: &crate::resources::resource::ListQuery) -> Value {
    json!({"items": items, "total": total, "page": query.page, "page_size": query.page_size})
}
