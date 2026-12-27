use super::{ONLINE_MS, active, domain, health, machine_report, primary_member};
use crate::{
    accounts::auth::Account,
    db,
    entities::{cluster_nodes as nodes, deployment_target_states, deployments},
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
    verdict::{
        CERTIFICATE_WARNING_MS, ElectionReading, Facts, Switching, current_database_copy, evaluate,
    },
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
    let route = s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.database_route());
    let decision = route.and_then(|route| route.snapshot());
    let protected = decision.as_ref().is_some_and(|decision| decision.protected);
    let leased = decision
        .as_ref()
        .is_some_and(|decision| decision.protected || decision.requires_lease);
    let placement = super::replacement::placement(&s.db).await?;
    let roles = super::ownership::database_roles(decision.as_ref(), &placement, &nodes);
    let maintenance = decision
        .as_ref()
        .is_some_and(|decision| decision.maintenance);
    let isolated = crate::restore::state(&s.db)
        .await
        .map_err(internal_fault)?
        .is_some_and(|(_, released)| !released);
    let primary = primary_member(decision.as_ref(), &nodes)
        .and_then(|id| nodes.iter().position(|node| node.id == id));
    let active_report = primary
        .filter(|&index| fresh(&nodes[index], now))
        .map(|index| &reports[index]);
    let stale = leased
        && !decision
            .as_ref()
            .zip(active_report)
            .is_some_and(|(decision, report)| {
                decision.generation.is_some()
                    && primary.is_some_and(|index| {
                        decision.primary.as_deref() == Some(nodes[index].id.to_string().as_str())
                    })
                    && report.replica_epoch == Some(decision.epoch)
            });
    let replicas = active_report
        .filter(|_| !stale && !maintenance && !isolated)
        .and_then(|report| report.replicas.as_deref());
    let backup = active_report.and_then(|report| report.backup.as_ref());
    let election = active_report.and_then(|report| report.failover.as_ref());
    let reachable = decision.as_ref().is_some_and(|decision| {
        decision.primary.as_ref().is_some_and(|primary| {
            election
                .and_then(|report| serde_json::from_value::<ElectionReading>(report.clone()).ok())
                .is_some_and(|reading| reading.confirms(decision.epoch, primary))
        })
    });
    let health = health::all(&s.db).await?;
    let certificate = domain::overview_status(&s).await.ok();
    let certificate_warning = certificate.as_ref().is_some_and(|status| {
        status.error.is_some()
            || status
                .valid_until
                .is_some_and(|until| until.saturating_sub(now) <= CERTIFICATE_WARNING_MS)
    });
    let upgrade = active_report
        .and_then(|report| report.upgrade.as_ref())
        .or_else(|| {
            nodes
                .iter()
                .zip(&reports)
                .filter(|(node, _)| fresh(node, now))
                .filter_map(|(_, report)| report.upgrade.as_ref())
                .max_by_key(|upgrade| upgrade.generation)
        });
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
        current_database_copy(
            copies.iter().filter(|copy| {
                copy.member
                    .parse()
                    .is_ok_and(|id| roles.role(id) == Some("copy"))
            }),
            |id| {
                nodes
                    .iter()
                    .any(|node| node.id.to_string() == id && fresh(node, now))
            },
        )
    });
    let mut facts = Facts {
        all_members_online: (!nodes.is_empty() && all_online).then_some(true),
        database_copies_current: if nodes.len() == 1 && active_report.is_some() && !protected {
            Some(false)
        } else {
            current_replicas
        },
        files_without_copies: missing,
        links_ready: (paths_measured && all_online).then_some(all_links),
        entry_redundant: redundant_entry(&nodes, now).await,
        switching: Switching::from_protection(protected, reachable, current_replicas),
        suspended: stale || maintenance || isolated || route.is_some() && decision.is_none(),
        ..Facts::default()
    };
    if let Some(backup) = backup {
        facts.record_backup(backup, (now.max(0) as u64) / 1000);
    }
    let mut machines = Vec::new();
    let mut stopped_apps = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let id = node.id.to_string();
        let node_health = health.get(&id).filter(|_| fresh(node, now));
        let database_role = roles.role(node.id);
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
            switching: facts.switching,
            suspended: facts.suspended,
            ..Facts::default()
        });
        machines.push(json!({"id":id,"name":node.name,"verdict":impact,"online":fresh(node, now),
            "database_role": database_role,
            "health": node_health,
            "clock_skewed": node_health.is_some_and(|health| health.clock_skewed()),
            "disk_warning": node_health.is_some_and(|health| health.disk_warning()),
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
        "switching": facts.switching,
        "machines": machines,
        "files_without_copies": missing,
        "backup": backup,
        "stopped_apps": stopped_apps,
        "upgrade": upgrade,
        "restore_isolation": isolated.then(|| json!({"active": true, "release_path": "/"})),
        "certificate_warning": certificate_warning,
        "details": {
            "database_copies": replicas,
            "database_election": election,
            "certificate": certificate,
            "links": nodes.iter().zip(&reports).map(|(node, report)| json!({"machine":node.name,"paths":report.paths})).collect::<Vec<_>>(),
        },
    })))
}
