use sea_orm::DatabaseConnection;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::broadcast;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeKind {
    Event,
    State,
    Output,
}

pub struct ConversationChanges(broadcast::Sender<(i64, WakeKind)>);

impl Default for ConversationChanges {
    fn default() -> Self {
        Self(broadcast::channel(1024).0)
    }
}

pub struct ConversationSubscription {
    id: i64,
    receiver: broadcast::Receiver<(i64, WakeKind)>,
}

impl ConversationSubscription {
    /// A missed wake may have changed the revision of any conversation.
    pub async fn recv(&mut self) -> Option<WakeKind> {
        loop {
            match self.receiver.recv().await {
                Ok((id, kind)) if id == self.id => return Some(kind),
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => return Some(WakeKind::State),
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

#[allow(dead_code)]
pub struct State {
    pub ids: Arc<crate::snowflake::Generator>,
    pub db: DatabaseConnection,
    pub data_dir: PathBuf,
    pub instance_id: String,
    /// True in Docker/web mode: no desktop launcher owns this process.
    pub server_mode: bool,
    pub secure_cookie: bool,
    pub bind: std::net::SocketAddr,
    pub vault: crate::vault::Vault,
    pub cluster: Option<Arc<crate::cluster::Cluster>>,
    pub conversation_changed: ConversationChanges,
    pub host_monitor: crate::hosts::monitor::Store,
    pub monitor: crate::platform_monitor::Store,
    pub geoip: crate::geoip::Store,
    pub scheduler: crate::scheduler::Handle,
}
pub type AppState = Arc<State>;

impl State {
    pub(crate) fn require_live_cluster(&self) -> crate::error::Result<()> {
        if self
            .cluster
            .as_ref()
            .is_some_and(|cluster| cluster.direct_lost())
        {
            return Err(crate::cluster::unavailable());
        }
        Ok(())
    }

    /// Subscribe before the initial database read.
    pub fn subscribe_conversation(&self, id: i64) -> ConversationSubscription {
        ConversationSubscription {
            id,
            receiver: self.conversation_changed.0.subscribe(),
        }
    }

    pub(crate) fn wake_conversation_local(&self, id: i64, kind: WakeKind) {
        let _ = self.conversation_changed.0.send((id, kind));
    }

    /// Only after the outer transaction commits. No listeners is normal.
    pub async fn wake_conversation(&self, id: i64, kind: WakeKind) {
        if !self
            .cluster
            .as_ref()
            .is_some_and(|cluster| cluster.publishes_local_wakes())
        {
            self.wake_conversation_local(id, kind);
        }
        if let Some(cluster) = &self.cluster {
            cluster.publish_conversation(id, kind);
        }
    }

    pub fn next_id(&self) -> crate::error::Result<crate::snowflake::Id> {
        self.require_live_cluster()?;
        self.ids.next_id().map_err(|error| {
            tracing::error!(%error, "ID generation failed");
            crate::error::ApiError::localized(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                crate::i18n::Message::new("state.idUnavailable"),
            )
        })
    }
}
