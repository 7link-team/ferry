use super::{NodeProgram, broken};
use crate::{
    cluster::Cluster,
    db,
    entities::cluster_leases as records,
    error::{ApiError, Json, Result},
    i18n::Message,
};
use axum::{extract::State, http::StatusCode};
use ferry_protocol::cluster::members::{
    ClockSample, Filesystem, Health, MAX_CLOCK_OFFSET_MS, Space,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, Set, sea_query::OnConflict,
};
use std::collections::BTreeMap;

const PREFIX: &str = "member.health.";

pub(super) async fn clock(
    State(s): State<crate::state::AppState>,
    _: NodeProgram,
) -> Result<Json<ClockSample>> {
    let reference_ms = reference_clock(&s.db).await?;
    Ok(Json(ClockSample {
        server_ms: db::now(),
        reference_ms,
    }))
}

async fn reference_clock(conn: &impl ConnectionTrait) -> Result<i64> {
    crate::entities::cluster_info::Entity::find_by_id(1)
        .select_only()
        .expr_as(db::now_expr(conn.get_database_backend()), "now_ms")
        .into_tuple::<i64>()
        .one(conn)
        .await?
        .ok_or_else(|| broken("cluster clock is unavailable"))
}

pub(super) async fn require_issuer_clock(conn: &impl ConnectionTrait) -> Result<()> {
    if reference_clock(conn).await?.abs_diff(db::now()) > MAX_CLOCK_OFFSET_MS {
        return Err(clock_error());
    }
    Ok(())
}

fn clock_error() -> ApiError {
    ApiError::localized(
        StatusCode::SERVICE_UNAVAILABLE,
        Message::new("deployment.clusterClockSkew"),
    )
}

pub(super) async fn save(
    conn: &impl ConnectionTrait,
    id: i64,
    offset: i64,
    disks: &BTreeMap<Filesystem, Space>,
) -> Result<()> {
    use records::Column::{Name, UpdatedAt, Value};
    // Sync starts before disk probes complete. Keep previous measurements until
    // the member has sampled at least one filesystem after a restart.
    let disks = if disks.is_empty() {
        member(conn, &id.to_string()).await?.disks
    } else {
        disks
            .iter()
            .filter(|(_, space)| space.valid())
            .map(|(k, v)| (*k, *v))
            .collect()
    };
    let health = Health {
        clock_offset_ms: Some(offset),
        disks,
    };
    let value = serde_json::to_string(&health).map_err(|_| broken("invalid member health"))?;
    let now = db::now();
    records::Entity::insert(records::ActiveModel {
        name: Set(format!("{PREFIX}{id}")),
        value: Set(value),
        member: Set(String::new()),
        fence: Set(String::new()),
        revision: Set(1),
        expires_at: Set(i64::MAX),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(Name)
            .update_columns([Value, UpdatedAt])
            .to_owned(),
    )
    .exec_without_returning(conn)
    .await?;
    Ok(())
}

fn decode(row: &records::Model) -> Result<Health> {
    serde_json::from_str(&row.value).map_err(|_| broken("invalid member health record"))
}

pub(crate) async fn all(conn: &impl ConnectionTrait) -> Result<BTreeMap<String, Health>> {
    records::Entity::find()
        .filter(records::Column::Name.starts_with(PREFIX))
        .all(conn)
        .await?
        .iter()
        .filter_map(|row| row.name.strip_prefix(PREFIX).map(|id| (id, row)))
        .map(|(id, row)| Ok((id.to_owned(), decode(row)?)))
        .collect()
}

async fn member(conn: &impl ConnectionTrait, id: &str) -> Result<Health> {
    records::Entity::find_by_id(format!("{PREFIX}{id}"))
        .one(conn)
        .await?
        .as_ref()
        .map_or_else(|| Ok(Health::default()), decode)
}

pub(crate) async fn require_clock(conn: &impl ConnectionTrait, id: &str) -> Result<()> {
    if clock_skewed(conn, id).await? {
        return Err(clock_error());
    }
    Ok(())
}

pub(super) async fn clock_skewed(conn: &impl ConnectionTrait, id: &str) -> Result<bool> {
    Ok(member(conn, id).await?.clock_skewed())
}

fn direct_member(cluster: Option<&Cluster>) -> Option<&str> {
    let cluster = cluster.filter(|cluster| cluster.transport_name() == "direct")?;
    cluster.node.split_once('.').map(|(member, _)| member)
}

pub(crate) async fn scheduler_clock_ok(
    conn: &impl ConnectionTrait,
    cluster: Option<&Cluster>,
) -> Result<bool> {
    match direct_member(cluster) {
        Some(id) => Ok(
            reference_clock(conn).await?.abs_diff(db::now()) <= MAX_CLOCK_OFFSET_MS
                && !clock_skewed(conn, id).await?,
        ),
        None => Ok(true),
    }
}

pub(crate) async fn require_upload(s: &crate::state::AppState) -> Result<()> {
    if let Some(id) = direct_member(s.cluster.as_deref()) {
        require_disk(&s.db, id).await?;
    }
    Ok(())
}

pub(crate) async fn require_host_disk(
    conn: &impl ConnectionTrait,
    cluster: Option<&Cluster>,
    host: i64,
) -> Result<()> {
    use crate::entities::cluster_nodes as nodes;
    if host == 0 || direct_member(cluster).is_none() {
        return Ok(());
    }
    if let Some(node) = nodes::Entity::find()
        .filter(nodes::Column::HostId.eq(host))
        .filter(nodes::Column::State.eq("active"))
        .one(conn)
        .await?
    {
        require_disk(conn, &node.id.to_string()).await?;
    }
    Ok(())
}

pub(crate) async fn require_disk(conn: &impl ConnectionTrait, id: &str) -> Result<()> {
    if member(conn, id).await?.disk_blocked() {
        return Err(disk_error());
    }
    Ok(())
}

pub(crate) fn disk_error() -> ApiError {
    ApiError::localized(
        StatusCode::INSUFFICIENT_STORAGE,
        Message::new("deployment.clusterDiskBlocked"),
    )
}
