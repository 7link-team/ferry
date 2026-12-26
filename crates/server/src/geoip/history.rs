//! What each check for a newer database led to, on every node, for a day.
use super::update::Outcome;
use crate::{
    accounts::platform::Admin,
    db,
    entities::{geoip_updates as updates, worker_ids},
    error::{Json, Result},
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::extract::{Query, State};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};

const KEEP: i64 = 24 * 3_600_000;
const DETAIL: usize = 2000;
/// A database that does not answer must not hold up the other downloads.
const PATIENCE: Duration = Duration::from_secs(10);

/// Records a finished check. A record that cannot be written changes nothing
/// about the update itself.
pub(super) async fn note(
    s: &AppState,
    name: &str,
    manual: bool,
    took: Duration,
    result: &anyhow::Result<Option<Outcome>>,
) {
    let (state, outcome) = match result {
        Ok(None) => return,
        Ok(Some(outcome)) if outcome.updated => ("updated", outcome.clone()),
        Ok(Some(outcome)) => ("unchanged", outcome.clone()),
        Err(error) => (
            "failed",
            Outcome {
                problems: format!("{error:#}"),
                ..Default::default()
            },
        ),
    };
    let write = async {
        insert(s, name, manual, took, state, outcome).await?;
        // Also here, so records stay a day even while the clean-up task is paused.
        prune(s).await
    };
    match tokio::time::timeout(PATIENCE, write).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(%error, "IP location update was not added to its history");
        }
        Err(_) => tracing::warn!("IP location update history did not answer in time"),
    }
}

async fn insert(
    s: &AppState,
    name: &str,
    manual: bool,
    took: Duration,
    result: &str,
    outcome: Outcome,
) -> Result<()> {
    let worker_id = worker_ids::Entity::find()
        .select_only()
        .column(worker_ids::Column::WorkerId)
        .filter(worker_ids::Column::InstanceId.eq(&s.instance_id))
        .into_tuple::<i64>()
        .one(&s.db)
        .await?;
    updates::Entity::insert(updates::ActiveModel {
        id: Set(s.next_id()?.into()),
        worker_id: Set(worker_id.unwrap_or_default()),
        // Kept with the record: the node may be gone when it is read.
        hostname: Set(crate::worker::hostname().chars().take(255).collect()),
        name: Set(name.into()),
        origin: Set(if manual { "manual" } else { "schedule" }.into()),
        result: Set(result.into()),
        built_before: Set(outcome.built_before.saturating_mul(1000)),
        built_at: Set(outcome.built_at.saturating_mul(1000)),
        source: Set(outcome.source.chars().take(255).collect()),
        detail: Set(outcome.problems.chars().take(DETAIL).collect()),
        duration_ms: Set(took.as_millis() as i64),
        created_at: Set(db::now()),
    })
    .exec(&s.db)
    .await?;
    Ok(())
}

const SPEC: Spec = Spec {
    search: &[],
    filters: &["result", "name", "worker_id"],
    sortable: &["created_at"],
    default_sort: "-created_at",
};
pub async fn list(
    State(s): State<AppState>,
    admin: Admin,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let query = ListQuery::parse(&SPEC, &raw)?;
    // The clean-up runs once a minute; what is due for it is not shown.
    let kept = updates::Entity::find().filter(updates::Column::CreatedAt.gte(db::now() - KEEP));
    let (rows, total) = resource::global_list::<updates::Entity, updates::Model>(
        &s.db, &admin, &SPEC, kept, &query,
    )
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": Id::from(row.id),
                "worker_id": row.worker_id,
                "hostname": row.hostname,
                "name": row.name,
                "origin": row.origin,
                "result": row.result,
                "built_before": row.built_before,
                "built_at": row.built_at,
                "source": row.source,
                "detail": row.detail,
                "duration_ms": row.duration_ms,
                "created_at": row.created_at,
            })
        })
        .collect();
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": query.page,
        "page_size": query.page_size,
    })))
}

/// Removes records older than a day.
pub(crate) async fn prune(s: &AppState) -> Result<()> {
    updates::Entity::delete_many()
        .filter(updates::Column::CreatedAt.lt(db::now() - KEEP))
        .exec(&s.db)
        .await?;
    Ok(())
}
