use super::{Peers, confirmed, postgres, route};
use crate::cluster::{backup, entry::Upstream, i18n::text, members, upgrade};
use anyhow::{Context, ensure};
use ferry_protocol::cluster::protection::{Action, Completion, WORK, Work};
use std::{sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

pub(in crate::cluster) async fn requests(peers: Arc<Peers>, upstream: Arc<Upstream>) {
    let store = peers.store();
    let mut completion: Option<Completion> = None;
    loop {
        sleep(Duration::from_secs(2)).await;
        let node = store.get();
        if node.removed || peers.removed() {
            return;
        }
        if node.id.is_empty()
            || (completion.is_none() && !store.is_primary(false))
            || backup::isolating(&store.dir).unwrap_or(true)
        {
            continue;
        }
        let reply: anyhow::Result<Option<Work>> = upstream.call_as(&node, WORK, &completion).await;
        let Ok(reply) = reply else {
            continue;
        };
        completion = None;
        let Some(work) = reply else {
            continue;
        };
        let now = store.clock().map_or_else(members::now, |clock| clock.now());
        let remaining = u64::try_from(work.expires_at.saturating_sub(now)).unwrap_or(0);
        let succeeded = if remaining == 0 {
            false
        } else {
            match timeout(Duration::from_millis(remaining), execute(&peers, &work)).await {
                Ok(Ok(())) => true,
                Ok(Err(error)) => {
                    tracing::warn!(id = %work.id, %error, "Database protection request refused");
                    false
                }
                Err(_) => false,
            }
        };
        completion = Some(Completion {
            id: work.id,
            succeeded,
        });
    }
}

async fn execute(peers: &Arc<Peers>, work: &Work) -> anyhow::Result<()> {
    let store = peers.store();
    upgrade::ensure_open(&store.dir)?;
    route::ready(store)?;
    let node = store.get();
    ensure!(
        node.cluster_id == work.cluster_id,
        "Database protection request belongs to another cluster"
    );
    let own = node.id.parse::<u64>()?;
    let status = confirmed(peers).await?;
    let record = &status.record;
    ensure!(
        record.maintenance.is_none(),
        "{}",
        upgrade::message("upgradeBusy")
    );
    let primary = record.active_copy().context("Database authority missing")?;
    ensure!(
        primary.member_id == own
            && record.epoch == work.epoch
            && record.retiring.is_none()
            && record.leaving.is_none(),
        "{}",
        text("runner.switchInProgress")
    );
    let target = match work.action {
        Action::Protect => {
            postgres::request_protection(store, &status).await?;
            own
        }
        Action::Switch { target } => {
            ensure!(record.protected, "{}", text("runner.switchUnprotected"));
            // The Web request originates on the open primary and uses the planned
            // switch path, which holds the maintenance lock while fencing writes.
            postgres::plan_switch(store, work.epoch, target).await?;
            target
        }
    };
    let mut routes = store.route.subscribe();
    let target = target.to_string();
    routes
        .wait_for(|route| {
            route.protected
                && route.generation.is_some()
                && route.primary.as_ref() == Some(&target)
                && match work.action {
                    Action::Protect => route.epoch == work.epoch,
                    Action::Switch { .. } => route.epoch > work.epoch,
                }
        })
        .await?;
    Ok(())
}
