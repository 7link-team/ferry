use super::{ONLINE_MS, active, machine_report};
use crate::{
    accounts::auth::Account,
    db,
    entities::{deployment_target_states, deployments, nodes},
    error::{ApiError, Json, Result, internal_fault},
    state::AppState,
};
use axum::{
    Router,
    extract::{FromRequestParts, State},
    http::request::Parts,
    routing::get,
};
use ferry_protocol::cluster::{
    members::Place,
    verdict::{Facts, current_database_copy, evaluate},
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/platform/ferry-system/overview", get(overview))
}

pub(super) struct SystemAdmin(pub Account);

impl FromRequestParts<AppState> for SystemAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let account = Account::from_request_parts(parts, state).await?;
        if !account.user.is_superadmin || !super::ownership::enabled() {
            return Err(ApiError::missing());
        }
        Ok(Self(account))
    }
}

pub(super) fn fresh(node: &nodes::Model, now: i64) -> bool {
    node.seen_at > 0 && (0..ONLINE_MS).contains(&now.saturating_sub(node.seen_at))
}

async fn redundant_entry(nodes: &[nodes::Model], now: i64) -> Option<bool> {
    let Some(domain) = nodes
        .iter()
        .map(|node| node.domain.as_str())
        .find(|name| !name.is_empty())
    else {
        return Some(false);
    };
    let resolved: BTreeSet<_> = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((domain, 443)),
    )
    .await
    .ok()?
    .ok()?
    .map(|address| address.ip())
    .collect();
    let count = nodes
        .iter()
        .filter(|node| fresh(node, now))
        .filter(|node| {
            serde_json::from_str::<Place>(&node.place).is_ok_and(|place| {
                place
                    .public
                    .iter()
                    .chain(&place.private)
                    .any(|address| resolved.contains(address))
            })
        })
        .count();
    Some(count >= 2)
}

async fn overview(State(s): State<AppState>, _: SystemAdmin) -> Result<Json<Value>> {
    let now = db::now();
    let nodes = active(&s.db).await?;
    let reports: Vec<_> = nodes.iter().map(machine_report).collect();
    let primary = nodes.iter().position(|node| node.role == "database");
    let replicas = primary
        .filter(|&index| fresh(&nodes[index], now))
        .and_then(|index| reports[index].replicas.as_deref());
    let backup = primary
        .filter(|&index| fresh(&nodes[index], now))
        .and_then(|index| reports[index].backup.as_ref());
    let files = match s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.stored_files())
    {
        Some(files) => files.status().await.ok(),
        None => None,
    };
    let missing = files
        .as_ref()
        .filter(|value| value["importing"].as_bool() == Some(false))
        .and_then(|value| value["missing"].as_u64());
    let all_online = nodes.iter().all(|node| fresh(node, now));
    let paths_measured = nodes.len() <= 1 || reports.iter().any(|report| !report.paths.is_empty());
    let all_links = nodes.iter().zip(&reports).all(|(source, report)| {
        nodes
            .iter()
            .filter(|target| target.id != source.id)
            .all(|target| {
                report
                    .paths
                    .iter()
                    .any(|path| path.to == target.id.to_string() && path.error.is_none())
            })
    });
    let current_replicas = replicas.and_then(|copies| {
        current_database_copy(copies.iter(), |id| {
            nodes
                .iter()
                .any(|node| node.id.to_string() == id && fresh(node, now))
        })
    });
    let mut facts = Facts {
        all_members_online: (!nodes.is_empty() && all_online).then_some(true),
        database_copies_current: if nodes.len() == 1 && primary.is_some() {
            Some(false)
        } else {
            current_replicas
        },
        files_without_copies: missing,
        links_ready: (paths_measured && all_online).then_some(all_links),
        entry_redundant: redundant_entry(&nodes, now).await,
        // The current node program has no verified automatic database switching.
        ..Facts::default()
    };
    if let Some(backup) = backup {
        facts.record_backup(backup, (now.max(0) as u64) / 1000);
    }
    let mut machines = Vec::new();
    let mut stopped_apps = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let id = node.id.to_string();
        let loses_files = if missing.is_some_and(|count| count == 0) && nodes.len() > 1 {
            Some(0)
        } else if missing.is_some() {
            Some(
                crate::artifact_store::cluster::ClusterStore::removal_impact(&s.db, node.id)
                    .await
                    .map_err(internal_fault)?
                    .1,
            )
        } else {
            None
        };
        let database_copy = if primary == Some(index) {
            facts.database_copies_current
        } else {
            primary
                .filter(|&primary| fresh(&nodes[primary], now))
                .map(|_| true)
        };
        let impact = evaluate(&Facts {
            all_members_online: facts.all_members_online,
            database_copies_current: database_copy,
            files_without_copies: loses_files,
            links_ready: facts.links_ready,
            entry_redundant: facts.entry_redundant,
            ..Facts::default()
        });
        machines.push(json!({"id":id,"name":node.name,"verdict":impact,"online":fresh(node, now),
            "seconds_since_report": (node.seen_at > 0).then(|| now.saturating_sub(node.seen_at).max(0) / 1000)}));
        if !fresh(node, now) && node.host_id > 0 {
            let deployments_on_host = deployment_target_states::Entity::find()
                .filter(deployment_target_states::Column::HostId.eq(node.host_id))
                .filter(deployment_target_states::Column::CurrentRevision.gt(0))
                .all(&s.db)
                .await?;
            for app in deployments::Entity::find()
                .filter(
                    deployments::Column::Id.is_in(
                        deployments_on_host
                            .into_iter()
                            .map(|target| target.deployment_id),
                    ),
                )
                .order_by_asc(deployments::Column::Id)
                .all(&s.db)
                .await?
            {
                stopped_apps.push(json!({"id":app.id.to_string(),"workspace_id":app.workspace_id.to_string(),"name":app.name,"machine":node.name}));
            }
        }
    }
    Ok(Json(json!({
        "verdict": evaluate(&facts),
        "machines": machines,
        "files_without_copies": missing,
        "backup": backup,
        "stopped_apps": stopped_apps,
        "details": {
            "database_copies": replicas,
            "database_election": primary.and_then(|index| reports[index].failover.as_ref()),
            "links": nodes.iter().zip(&reports).map(|(node, report)| json!({"machine":node.name,"paths":report.paths})).collect::<Vec<_>>(),
        },
    })))
}
