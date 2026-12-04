//! `recovery.orphans`: work whose owning process (worker ID and boot) is no
//! longer live. Replaces the start-up recovery, which assumed that the
//! restarting process had run everything still marked running.
use crate::{error::Result, state::AppState};

pub async fn recover(s: &AppState) -> Result<()> {
    let live = super::nodes::live(&s.db, crate::db::now()).await?;
    // An empty list means the membership read raced a restart: decide nothing.
    if live.is_empty() {
        return Ok(());
    }
    let cron = crate::cron_jobs::recover_orphans(s, &live).await;
    let revisions = crate::deployments::recover_orphans(s, &live).await;
    let deliveries = crate::notifications::alerts::recover_orphans(s, &live).await;
    cron.and(revisions).and(deliveries)
}
