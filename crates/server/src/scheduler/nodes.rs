//! Live executors: one `worker_ids` row per server process, heartbeat every
//! 10 s. A node counts for the new scheduler only once it reports
//! `scheduler_protocol >= 1` in its info.
use crate::{entities::worker_ids, error::Result};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder};

/// A node whose heartbeat is older than this is gone.
pub const LIVE_MS: i64 = 30_000;
/// The scheduler protocol this build speaks.
pub const PROTOCOL: i64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct Executor {
    pub worker_id: i64,
    pub boot: String,
    pub protocol: i64,
    pub version: String,
    pub heartbeat_at: i64,
    pub info: serde_json::Value,
}

impl Executor {
    /// Stopping: it finishes what it was given but gets nothing new. It stays
    /// live, or its work would be recovered as that of a dead node.
    pub fn draining(&self) -> bool {
        self.info["draining"] == true
    }
}

pub async fn live(db: &impl ConnectionTrait, now: i64) -> Result<Vec<Executor>> {
    read(db, Some(now)).await
}

async fn read(db: &impl ConnectionTrait, now: Option<i64>) -> Result<Vec<Executor>> {
    let mut query = worker_ids::Entity::find();
    if let Some(now) = now {
        query = query.filter(worker_ids::Column::HeartbeatAt.gte(now - LIVE_MS));
    }
    let rows = query
        .order_by_asc(worker_ids::Column::WorkerId)
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let info: serde_json::Value = row
                .info
                .as_deref()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default();
            Executor {
                worker_id: row.worker_id,
                boot: info["boot"].as_str().unwrap_or_default().to_owned(),
                protocol: info["scheduler_protocol"].as_i64().unwrap_or(0),
                version: info["version"].as_str().unwrap_or_default().to_owned(),
                heartbeat_at: row.heartbeat_at,
                info,
            }
        })
        .collect())
}

pub async fn live_for(s: &crate::state::AppState, now: i64) -> Result<Vec<Executor>> {
    let Some(cluster) = s
        .cluster
        .as_ref()
        .filter(|c| c.transport_name() == "direct")
    else {
        return live(&s.db, now).await;
    };
    let mut live = Vec::new();
    for executor in read(&s.db, None).await? {
        // A starting worker slot and a standby server carry no Direct lease.
        if let Some(node) = executor.info["cluster_node"].as_str()
            && cluster.node_alive(node).await?
        {
            live.push(executor);
        }
    }
    Ok(live)
}

/// Direct boot identifiers are also lease identifiers. Check the original
/// boot even after its worker slot has been reused.
pub async fn owner_alive(
    cluster: Option<&crate::cluster::Cluster>,
    live: &[Executor],
    node: i64,
    boot: &str,
) -> Result<bool> {
    if cluster.is_some_and(|cluster| !cluster.may_reclaim_database_work()) {
        return Ok(true);
    }
    if let Some(alive) = direct_owner_alive(cluster, boot).await? {
        return Ok(alive);
    }
    Ok(is_live(live, node, boot))
}

/// Return None for work recorded without a Direct boot identity.
pub(crate) async fn direct_owner_alive(
    cluster: Option<&crate::cluster::Cluster>,
    boot: &str,
) -> Result<Option<bool>> {
    if let Some(cluster) = cluster.filter(|c| c.transport_name() == "direct")
        && boot.contains('.')
    {
        return cluster.node_alive(boot).await.map(Some);
    }
    Ok(None)
}

/// The new scheduler runs only when every live node speaks it.
pub fn gate(live: &[Executor]) -> bool {
    !live.is_empty() && live.iter().all(|node| node.protocol >= PROTOCOL)
}

/// With `only`, work counts only if that node recorded it with a boot (rows
/// written before the scheduler carry none and may belong to any node).
pub fn owned_by(only: Option<i64>, node: i64, boot: &str) -> bool {
    only.is_none_or(|me| node == me && !boot.is_empty())
}

pub fn is_live(live: &[Executor], node: i64, boot: &str) -> bool {
    live.iter()
        .any(|executor| executor.worker_id == node && executor.boot == boot)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sea_orm::{ActiveValue::Set, DatabaseConnection};

    pub(crate) async fn node(
        db: &DatabaseConnection,
        id: i64,
        heartbeat_at: i64,
        info: Option<serde_json::Value>,
    ) {
        worker_ids::Entity::insert(worker_ids::ActiveModel {
            worker_id: Set(id),
            instance_id: Set(format!("instance-{id}")),
            heartbeat_at: Set(heartbeat_at),
            info: Set(info.map(|value| value.to_string())),
        })
        .exec(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn gate_requires_every_live_node() {
        let (_dir, db) = crate::lock::tests::database().await;
        let now = crate::db::now();
        node(
            &db,
            1,
            now,
            Some(serde_json::json!({"boot":"a","scheduler_protocol":1,"version":"0.15.0"})),
        )
        .await;
        node(&db, 2, now, Some(serde_json::json!({"version":"0.14.0"}))).await;
        let nodes = live(&db, now).await.unwrap();
        assert_eq!(
            nodes.iter().map(|n| n.worker_id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert!(!gate(&nodes));
        // The old node stops heartbeating: it no longer counts.
        worker_ids::Entity::update_many()
            .col_expr(
                worker_ids::Column::HeartbeatAt,
                sea_orm::sea_query::Expr::value(now - LIVE_MS - 1),
            )
            .filter(worker_ids::Column::WorkerId.eq(2))
            .exec(&db)
            .await
            .unwrap();
        let nodes = live(&db, now).await.unwrap();
        assert!(gate(&nodes));
        assert!(is_live(&nodes, 1, "a"));
        assert!(!is_live(&nodes, 1, "b"), "same worker id, another boot");
        assert!(!is_live(&nodes, 2, ""));
        assert!(!gate(&[]));
    }
}
