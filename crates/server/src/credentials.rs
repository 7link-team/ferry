//! 凭据 — module-owned credentials backed by one encrypted store.
//!
//! The secret half never leaves the server. List and detail report only
//! whether one is set; there is no endpoint that returns a stored secret, not
//! even to an owner. Reading one happens inside the server, at the moment it
//! is used, and that use is audited.

use crate::entities::{credentials, hosts, repositories};
use crate::snowflake::Id;

use crate::error::{Json, Path, Query};
use crate::{
    accounts::workspace::Scope,
    db,
    error::{ApiError, Result},
    resources::resource::{self, ListQuery, Spec},
    state::AppState,
    vault,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QuerySelect, Select,
    Set,
    sea_query::{Expr, ExprTrait},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const SPEC: Spec = Spec {
    search: &["name", "username"],
    filters: &["kind", "scope"],
    sortable: &["name", "created_at", "updated_at"],
    default_sort: "-created_at",
};

pub const KINDS: [&str; 3] = ["password", "ssh-key", "token"];

// List/detail never select the sealed secret, even inside the server.
#[derive(FromQueryResult)]
struct Summary {
    id: i64,
    name: String,
    kind: String,
    scope: String,
    username: String,
    description: String,
    has_secret: bool,
    created_at: i64,
    updated_at: i64,
    version: i64,
}

fn summary_query() -> Select<credentials::Entity> {
    use credentials::Column;
    credentials::Entity::find()
        .select_only()
        .columns([
            Column::Id,
            Column::Name,
            Column::Kind,
            Column::Scope,
            Column::Username,
            Column::Description,
            Column::CreatedAt,
            Column::UpdatedAt,
            Column::Version,
        ])
        .expr_as(Column::Secret.ne(""), "has_secret")
}

fn to_json(row: &Summary) -> Value {
    json!({
        "id": Id::from(row.id),
        "name": row.name,
        "kind": row.kind,
        "scope": row.scope,
        "username": row.username,
        "description": row.description,
        // Whether a secret exists, never the secret.
        "has_secret": row.has_secret,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "version": row.version,
    })
}

#[derive(Deserialize)]
pub struct Body {
    #[serde(default)]
    scope: Option<String>,
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    description: String,
    /// Absent on an edit means "leave the stored secret alone", which is what
    /// lets the edit form round-trip without ever holding the real value.
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    version: i64,
}

fn check_scope(value: &str) -> Result<()> {
    if !["host", "build", "deploy", "ai", "integration"].contains(&value) {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("credentials.scopeInvalid"),
        ));
    }
    Ok(())
}

// Shared credential contracts are data, not workflow execution dependencies.
static EXTENSION_PROFILES: std::sync::OnceLock<std::collections::HashSet<String>> =
    std::sync::OnceLock::new();
pub(crate) fn register_profiles(nodes: &[Value]) {
    let profiles = nodes
        .iter()
        .filter_map(|n| n["http"]["auth"]["profile"].as_str().map(str::to_owned))
        .collect();
    let _ = EXTENSION_PROFILES.set(profiles);
}
fn credential_profile(profile: &str) -> bool {
    static BUILTIN: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let catalog = BUILTIN.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../src/shared/workflow-contracts/workflow-integration-nodes.json"
        ))
        .expect("credential contracts")
    });
    catalog["nodes"].as_array().is_some_and(|nodes| {
        nodes
            .iter()
            .any(|n| n["http"]["auth"]["profile"] == profile)
    }) || EXTENSION_PROFILES
        .get()
        .is_some_and(|profiles| profiles.contains(profile))
}

fn check(body: &Body, creating: bool) -> Result<String> {
    if let Some(value) = &body.scope {
        check_scope(value)?;
    }
    if body.scope.as_deref() == Some("integration")
        && ((creating && body.kind != "token") || !credential_profile(body.username.trim()))
    {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("workflow.integrationInvalid"),
        ));
    }
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("credentials.nameRequired"),
        ));
    }
    let secret = body.secret.as_deref().unwrap_or_default().trim();
    if creating {
        if !KINDS.contains(&body.kind.trim()) {
            return Err(ApiError::localized(
                axum::http::StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("credentials.kindInvalid"),
            ));
        }
        if secret.is_empty() {
            return Err(ApiError::localized(
                axum::http::StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("credentials.secretRequired"),
            ));
        }
    }
    if secret.len() > 64 * 1024 {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("credentials.secretTooLarge"),
        ));
    }
    Ok(name.to_owned())
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("credentials.read")?;
    if let Some(value) = raw.get("scope") {
        check_scope(value)?;
    }
    let query = ListQuery::parse(&SPEC, &raw)?;
    let select = if raw.contains_key("scope") {
        summary_query()
    } else {
        summary_query().filter(credentials::Column::Scope.ne("ai"))
    };
    let (rows, total) = resource::list(&s.db, &SPEC, select, &scope.workspace_id, &query).await?;
    Ok(Json(json!({
        "items": rows.iter().map(to_json).collect::<Vec<_>>(),
        "total": total, "page": query.page, "page_size": query.page_size,
    })))
}

pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let id = id.parse::<Id>().map_err(|_| ApiError::missing())?;
    scope.require("credentials.read")?;
    let row = summary_query()
        .filter(credentials::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(credentials::Column::Id.eq(id))
        .into_model::<Summary>()
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(to_json(&row)))
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<Body>,
) -> Result<(StatusCode, Json<Value>)> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let result = create_in(&s, &tx, &scope, body).await?;
    tx.commit().await?;
    Ok(result)
}
pub(crate) async fn create_in(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    body: Body,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("credentials.create")?;
    let name = check(&body, true)?;
    let (id, now) = (s.next_id()?, db::now());
    // The row's own identity is the associated data, so the id has to exist
    // before the secret is sealed.
    let sealed = s.vault.seal(
        body.secret.as_deref().unwrap_or_default().trim(),
        &vault::aad(
            &scope.workspace_id.to_string(),
            "credentials",
            &id.to_string(),
        ),
    )?;
    credentials::Entity::insert(credentials::ActiveModel {
        id: Set(i64::from(id)),
        workspace_id: Set(i64::from(scope.workspace_id)),
        name: Set(name.clone()),
        kind: Set(body.kind.trim().to_owned()),
        scope: Set(body.scope.unwrap_or_else(|| "build".into())),
        username: Set(body.username.trim().to_owned()),
        description: Set(body.description.trim().to_owned()),
        secret: Set(sealed),
        created_at: Set(now),
        updated_at: Set(now),
        version: Set(1),
        ..Default::default()
    })
    .exec(tx)
    .await?;
    // The details of an audit entry are readable by anyone with activity.read,
    // so they carry the name and never the secret.
    crate::hosts::activity_in(
        &s,
        tx,
        &scope,
        "create",
        "credentials",
        &id,
        json!({"name": name}),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id}))))
}

pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, String)>,
    Json(body): Json<Body>,
) -> Result<Json<Value>> {
    let id = id.parse::<Id>().map_err(|_| ApiError::missing())?;
    scope.require("credentials.update")?;
    let managed = crate::entities::repository_connections::Entity::find()
        .filter(crate::entities::repository_connections::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(crate::entities::repository_connections::Column::CredentialId.eq(id))
        .filter(
            sea_orm::Condition::any()
                .add(crate::entities::repository_connections::Column::TokenConfig.is_null())
                .add(crate::entities::repository_connections::Column::Name.eq("")),
        )
        .one(&s.db)
        .await?
        .is_some();
    if managed
        && (body.kind != "token" || body.secret.as_ref().is_some_and(|v| !v.trim().is_empty()))
    {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("credentials.managedToken"),
        ));
    }
    // An AI key belongs to its connection; editing it here takes the same rights.
    if credentials::Entity::find_by_id(i64::from(id))
        .filter(credentials::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(credentials::Column::Scope.eq("ai"))
        .count(&s.db)
        .await?
        > 0
    {
        crate::workflows::ai::require_edit(&scope, true)?;
    }
    let name = check(&body, false)?;
    let rotated = match body
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(secret) => Some(s.vault.seal(
            secret,
            &vault::aad(
                &scope.workspace_id.to_string(),
                "credentials",
                &id.to_string(),
            ),
        )?),
        None => None,
    };
    let mut update = credentials::Entity::update_many()
        .col_expr(credentials::Column::Name, Expr::value(name.clone()))
        .col_expr(
            credentials::Column::Username,
            Expr::value(body.username.trim()),
        )
        .col_expr(
            credentials::Column::Description,
            Expr::value(body.description.trim()),
        )
        .col_expr(credentials::Column::UpdatedAt, Expr::value(db::now()))
        .col_expr(
            credentials::Column::Version,
            Expr::col(credentials::Column::Version).add(1),
        )
        .filter(credentials::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(credentials::Column::Id.eq(id))
        .filter(credentials::Column::Version.eq(body.version));
    // Integration tokens cannot be silently reassigned to another service.
    update = update.filter(
        sea_orm::Condition::any()
            .add(credentials::Column::Scope.ne("integration"))
            .add(credentials::Column::Username.eq(body.username.trim())),
    );
    if let Some(module) = &body.scope {
        update = update.filter(credentials::Column::Scope.eq(module));
    }
    if let Some(sealed) = &rotated {
        update = update.col_expr(credentials::Column::Secret, Expr::value(sealed.clone()));
    }
    let affected = update.exec(&s.db).await?.rows_affected;
    if affected == 0 {
        return Err(crate::hosts::stale(
            &s,
            credentials::Entity::find()
                .filter(credentials::Column::WorkspaceId.eq(scope.workspace_id))
                .filter(credentials::Column::Id.eq(id)),
        )
        .await?);
    }
    crate::hosts::activity(
        &s,
        &scope,
        "update",
        "credentials",
        &id,
        json!({"name": name, "secret_rotated": rotated.is_some()}),
    )
    .await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, String)>,
) -> Result<StatusCode> {
    let id = id.parse::<Id>().map_err(|_| ApiError::missing())?;
    scope.require("credentials.delete")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    // Refuse rather than leave anything pointing at a credential that is gone:
    // the failure would surface later as an unexplained connection error, far
    // from the deletion that caused it. Every table that can reference a
    // credential has to be listed here — a new one that is forgotten silently
    // reintroduces the dangling reference.
    if crate::entities::ai_providers::Entity::find()
        .filter(crate::entities::ai_providers::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(crate::entities::ai_providers::Column::CredentialId.eq(id))
        .count(&tx)
        .await?
        > 0
    {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("workflow.aiCredentialReferenced"),
        ));
    }
    let used = hosts::Entity::find()
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(hosts::Column::CredentialId.eq(id))
        .count(&tx)
        .await?;
    if used > 0 {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("credentials.hostReference").with("count", used.to_string()),
        ));
    }
    let used = repositories::Entity::find()
        .filter(repositories::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(repositories::Column::CredentialId.eq(id))
        .count(&tx)
        .await?;
    if used > 0 {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("credentials.repositoryReference")
                .with("count", used.to_string()),
        ));
    }
    let used = crate::entities::repository_connections::Entity::find()
        .filter(crate::entities::repository_connections::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(crate::entities::repository_connections::Column::CredentialId.eq(id))
        .filter(crate::entities::repository_connections::Column::Name.ne(""))
        .count(&tx)
        .await?;
    if used > 0 {
        return Err(ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("credentials.connectionReference"),
        ));
    }
    for run in crate::entities::pipeline_runs::Entity::find()
        .filter(crate::entities::pipeline_runs::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(crate::entities::pipeline_runs::Column::State.is_in([
            "queued",
            "running",
            "cancelling",
        ]))
        .all(&tx)
        .await?
    {
        if run.credential_id == i64::from(id)
            || crate::pipelines::actions::snapshot(&run.definition).is_some_and(|snapshot| {
                snapshot
                    .checkouts
                    .iter()
                    .any(|checkout| checkout.credential_id == i64::from(id))
            })
        {
            return Err(ApiError::localized(
                axum::http::StatusCode::CONFLICT,
                crate::i18n::Message::new("credentials.pipelineRunning"),
            ));
        }
    }
    let affected = credentials::Entity::delete_many()
        .filter(credentials::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(credentials::Column::Id.eq(id))
        .exec(&tx)
        .await?
        .rows_affected;
    if affected == 0 {
        return Err(ApiError::missing());
    }
    crate::entities::repository_connections::Entity::delete_many()
        .filter(crate::entities::repository_connections::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(crate::entities::repository_connections::Column::CredentialId.eq(id))
        .exec(&tx)
        .await?;
    crate::hosts::activity_in(&s, &tx, &scope, "delete", "credentials", &id, json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Decrypts a credential for the server's own use. There is no HTTP route to
/// this; the caller is a channel that is about to connect somewhere.
/// AI keys are refused: only AI connections may use them, through `unseal_ai`.
pub async fn unseal(s: &AppState, workspace_id: &Id, id: &Id) -> Result<(String, String, String)> {
    open(s, workspace_id, id, credentials::Column::Scope.ne("ai")).await
}

pub(crate) async fn unseal_ai(
    s: &AppState,
    workspace_id: &Id,
    id: &Id,
) -> Result<(String, String, String)> {
    open(s, workspace_id, id, credentials::Column::Scope.eq("ai")).await
}

async fn open(
    s: &AppState,
    workspace_id: &Id,
    id: &Id,
    scope: sea_orm::sea_query::SimpleExpr,
) -> Result<(String, String, String)> {
    crate::repositories::auth::ensure_fresh(s, *workspace_id, *id).await?;
    let row = credentials::Entity::find()
        .filter(credentials::Column::WorkspaceId.eq(*workspace_id))
        .filter(credentials::Column::Id.eq(*id))
        .filter(scope)
        .one(&s.db)
        .await?
        .ok_or_else(|| {
            ApiError::localized(
                axum::http::StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("credentials.hostCredentialMissing"),
            )
        })?;
    let secret = s.vault.open_secret(
        &row.secret,
        &vault::aad(&workspace_id.to_string(), "credentials", &id.to_string()),
    )?;
    Ok((row.kind, row.username, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn summary_does_not_fetch_the_sealed_secret() {
        struct Projection;
        impl FromQueryResult for Projection {
            fn from_query_result(
                row: &sea_orm::QueryResult,
                prefix: &str,
            ) -> std::result::Result<Self, sea_orm::DbErr> {
                assert!(row.try_get::<String>(prefix, "secret").is_err());
                assert!(row.try_get::<bool>(prefix, "has_secret")?);
                Ok(Self)
            }
        }
        let (_dir, db) = crate::lock::tests::database().await;
        credentials::Entity::insert(credentials::ActiveModel {
            id: Set(1),
            workspace_id: Set(1),
            name: Set("credential".into()),
            kind: Set("password".into()),
            scope: Set("build".into()),
            username: Set(String::new()),
            description: Set(String::new()),
            secret: Set("sealed-value-must-stay-in-database".into()),
            created_at: Set(1),
            updated_at: Set(1),
            version: Set(1),
        })
        .exec(&db)
        .await
        .unwrap();
        assert!(
            summary_query()
                .into_model::<Projection>()
                .one(&db)
                .await
                .unwrap()
                .is_some()
        );
    }
}
