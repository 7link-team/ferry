use super::{Network, Record, Reply, Request};
use crate::cluster::{channel::Peers, node::Store};
use anyhow::{Context, ensure};
use ferry_protocol::cluster::members::MemberRole;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Route {
    pub(in crate::cluster) protected: bool,
    #[serde(default)]
    pub(in crate::cluster) requires_lease: bool,
    #[serde(default)]
    pub(in crate::cluster) epoch: u64,
    #[serde(default)]
    pub(in crate::cluster) maintenance: bool,
    pub(in crate::cluster) primary: Option<String>,
    pub(in crate::cluster) generation: Option<String>,
    pub(in crate::cluster) listed: BTreeSet<String>,
    pub(in crate::cluster) voters: BTreeSet<String>,
    #[serde(default)]
    pub(in crate::cluster) retired: Option<String>,
}

impl Route {
    pub(in crate::cluster) fn admits(&self, generation: Option<&str>) -> bool {
        generation.is_some() && self.generation.as_deref() == generation
    }

    pub(super) fn from_status(status: &super::Status, generation: Option<String>) -> Self {
        let record = &status.record;
        Self {
            protected: record.protected,
            requires_lease: record.requires_lease(),
            epoch: record.epoch,
            maintenance: record.maintenance.is_some(),
            primary: record.active_copy().map(|copy| copy.member_id.to_string()),
            generation,
            listed: record.listed.keys().map(u64::to_string).collect(),
            voters: status.voters.iter().map(u64::to_string).collect(),
            retired: record
                .retiring
                .as_ref()
                .filter(|retirement| {
                    record.active_copy().is_some()
                        && !record.listed.contains_key(&retirement.member_id)
                        && !status.voters.contains(&retirement.member_id)
                        && retirement
                            .replacement
                            .is_none_or(|id| record.listed.contains_key(&id))
                })
                .map(|retirement| retirement.member_id.to_string()),
        }
    }
}

impl Store {
    pub(in crate::cluster) fn record(&self) -> Record {
        let confirmed = self.decision.borrow().clone();
        self.consensus()
            .and_then(|raft| raft.record().ok())
            .filter(|record| {
                record.requires_lease()
                    && record.epoch >= confirmed.epoch
                    && (record.epoch > confirmed.epoch || record.protected || !confirmed.protected)
            })
            .unwrap_or(confirmed)
    }

    pub(in crate::cluster) fn primary_id(&self, replication: bool) -> Option<String> {
        let node = self.get();
        let record = self.record();
        if node.removed {
            return None;
        }
        if record.requires_lease() {
            let copy = if replication {
                record.replication_source()
            } else {
                record.active_copy()
            };
            return copy.map(|copy| copy.member_id.to_string());
        }
        node.members
            .active
            .iter()
            .find(|member| member.role == MemberRole::Database)
            .map(|member| member.id.clone())
            .or_else(|| (node.role == MemberRole::Database).then_some(node.id))
    }

    pub(in crate::cluster) fn is_primary(&self, replication: bool) -> bool {
        self.primary_id(replication)
            .is_some_and(|primary| primary == self.get().id)
    }
}

#[cfg(unix)]
pub(in crate::cluster) fn publish(
    store: &Store,
    sockets: &Path,
    route: Route,
) -> anyhow::Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    if *store.route.borrow() == route && sockets.join("database-route.json").is_file() {
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(sockets)?;
    temporary
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o644))?;
    temporary.write_all(&serde_json::to_vec(&route)?)?;
    temporary.persist(sockets.join("database-route.json"))?;
    store.route.send_replace(route);
    Ok(())
}

#[cfg(unix)]
pub(in crate::cluster) async fn follow(peers: Arc<Peers>, sockets: std::path::PathBuf) {
    loop {
        let store = peers.store();
        let node = store.get();
        if node.removed || peers.removed() {
            let _ = publish(
                store,
                &sockets,
                Route {
                    protected: true,
                    ..Route::default()
                },
            );
            return;
        }
        if let Ok(status) = super::confirmed(&peers).await {
            let leased = status.record.requires_lease();
            if leased || !store.record().requires_lease() {
                if *store.decision.borrow() != status.record {
                    if leased
                        && let Err(error) = store.update(|node| {
                            node.protected_record = Some(status.record.clone());
                        })
                    {
                        tracing::error!(%error, "Protected decision could not be persisted");
                    } else {
                        store.decision.send_replace(status.record.clone());
                    }
                }
            }
            if leased
                && status
                    .record
                    .active_copy()
                    .is_none_or(|copy| copy.member_id.to_string() != node.id)
            {
                let mut route = Route::from_status(&status, None);
                if let Some(copy) = status.record.active_copy() {
                    if let Ok(Reply::Routing(open)) = Network::member(&peers)
                        .send(copy.member_id, Request::Routing)
                        .await
                        && open.protected == route.protected
                        && open.requires_lease == route.requires_lease
                        && open.epoch == route.epoch
                        && open.primary == route.primary
                        && open.listed == route.listed
                        && open.voters == route.voters
                        && open.retired == route.retired
                    {
                        route.generation = open.generation;
                    }
                }
                if let Err(error) = publish(store, &sockets, route) {
                    tracing::error!(%error, "Could not publish database route");
                }
            }
        } else if store.record().requires_lease() && !store.is_primary(false) {
            let mut closed = store.route.borrow().clone();
            closed.generation = None;
            let _ = publish(store, &sockets, closed);
        }
        if !store.record().requires_lease() && !store.is_primary(false) {
            let legacy = if let Some(primary) = store.primary_id(false)
                && let Ok(id) = primary.parse()
                && let Ok(Reply::Routing(route)) =
                    Network::member(&peers).send(id, Request::Routing).await
                && !route.protected
                && route.primary == Some(primary)
            {
                route
            } else {
                Route::default()
            };
            let _ = publish(store, &sockets, legacy);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

pub(in crate::cluster) fn ready(store: &Store) -> anyhow::Result<()> {
    ensure!(
        !store.record().requires_lease() || store.record().protected,
        "Database gate closed"
    );
    ready_admin(store)
}

pub(in crate::cluster) fn ready_admin(store: &Store) -> anyhow::Result<()> {
    let record = store.record();
    ensure!(
        !store.get().protection_intent || record.requires_lease(),
        "Database gate closed"
    );
    if record.requires_lease() {
        let route = store.route.borrow();
        let primary = record
            .active_copy()
            .context("Database switch in progress")?;
        #[cfg(target_os = "linux")]
        if primary.member_id.to_string() == store.get().id {
            ensure!(
                !crate::cluster::upgrade::database_held(&store.dir)
                    && super::postgres::live_grant(store, record.epoch),
                "Database lease expired"
            );
        }
        ensure!(
            route.primary.as_deref() == Some(primary.member_id.to_string().as_str())
                && route.epoch == record.epoch
                && route.generation.is_some()
                && route.protected == record.protected,
            "Database gate closed"
        );
    }
    Ok(())
}
