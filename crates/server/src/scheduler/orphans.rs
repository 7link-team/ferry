//! `recovery.orphans`: work whose owning process (worker ID and boot) is no
//! longer live. Replaces the start-up recovery, which assumed that the
//! restarting process had run everything still marked running.
use crate::{error::Result, state::AppState};

pub async fn recover(s: &AppState) -> Result<()> {
    if s.cluster
        .as_ref()
        .is_some_and(|cluster| !cluster.may_reclaim_database_work())
    {
        return Ok(());
    }
    let live = super::nodes::live_for(s, crate::db::now()).await?;
    // An empty list means the membership read raced a restart: decide nothing.
    if live.is_empty() {
        return Ok(());
    }
    sweep(s, &live, None).await
}

/// On start: work this node's worker ID recorded under an earlier boot was
/// run by a process that has exited. Only this process holds the worker ID,
/// so it is recovered at once instead of after the leader's next pass.
pub async fn recover_previous_boot(s: &AppState, worker_id: i64, boot: &str) -> Result<()> {
    if s.cluster
        .as_ref()
        .is_some_and(|c| c.transport_name() == "direct")
    {
        return Ok(());
    }
    let me = super::nodes::Executor {
        worker_id,
        boot: boot.to_owned(),
        protocol: super::nodes::PROTOCOL,
        version: String::new(),
        heartbeat_at: 0,
        info: serde_json::Value::Null,
    };
    sweep(s, &[me], Some(worker_id)).await
}

async fn sweep(s: &AppState, live: &[super::nodes::Executor], only: Option<i64>) -> Result<()> {
    let cron = crate::cron_jobs::recover_orphans(s, live, only).await;
    let revisions = crate::deployments::recover_orphans(s, live, only).await;
    let deliveries = crate::notifications::alerts::recover_orphans(s, live, only).await;
    let refreshes = crate::repositories::auth::recover_refreshes(s).await;
    cron.and(revisions).and(deliveries).and(refreshes)
}
