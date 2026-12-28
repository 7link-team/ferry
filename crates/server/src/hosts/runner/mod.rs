//! The reverse-connection agent, server side: enrolment, the registry of live
//! runners, and `RunnerChannel`.
//!
//! A runner dials out, so a host behind NAT needs no inbound route and the
//! server never holds its credentials — the host holds its own key. Three
//! endpoints make that work:
//!
//! * `POST /api/workspaces/{workspace}/runner-tokens` — an operator mints a
//!   single-use, TTL-limited enrolment token for their workspace;
//! * `GET /api/runners/connect` — the runner's long-lived control connection;
//! * `GET /api/runners/sessions/{session}` — one dedicated connection per
//!   terminal, transfer or command, dialled on request.
//!
//! Workspace isolation rests on one fact rather than on a check in every
//! handler: a runner authenticates as a single `host_id`, that host row belongs
//! to exactly one workspace, and `remote::open` only ever reaches a host it
//! already loaded through the `Scope`-filtered query. An enrolment token is
//! tied to its workspace, so enrolling cannot produce a host anywhere else,
//! and a key only matches the hash on its own host's row.
pub(crate) mod install;
pub(crate) mod reservations;

mod enrollment;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod timezone_tests;
mod transport;
#[cfg(test)]
mod update_reason_tests;
mod updates;

pub(crate) use enrollment::{bootstrap_token, command_aad, reported_name};
pub use enrollment::{
    connection_command, create_token, fingerprint, reset_connection_command, secret, token_status,
};
use enrollment::{enrol, reported_address, verify_key};
pub(crate) use transport::{TerminalOperation, local_target, terminal_operation};
pub(crate) use transport::{
    cluster_open, native_channel, recycle_installation, worktree_channel, worktree_installation,
};
pub use transport::{connect, open, serving, session};
pub(crate) use updates::older_version;
use updates::stored_update_failure;
pub use updates::{UpdateBody, start_update, update_status};
pub(crate) use updates::{automatic_updates, prepare_restore, recover_updates};

use crate::cluster::Socket;
use crate::snowflake::Id;

use crate::error::{Json, Path};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{hosts, runner_tokens},
    error::{ApiError, Result},
    hosts::channel::{ByteStream, DirEntry, FileMeta, HostChannel, Output, Pty, PtySize},
    hosts::remote::Host,
    state::AppState,
};
use axum::{
    extract::{
        State,
        ws::{Message, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use bytes::Bytes;
use ferry_protocol as wire;
use futures::StreamExt;
use sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

// --------------------------------------------------------------- 在线登记

/// A live control connection. Dropping the last handle closes the sender,
/// which is how an evicted connection's own loop learns it was replaced.
struct Live {
    terminal: transport::TerminalPeer,
    owner: Option<crate::cluster::Owner>,
    owner_revision: crate::cluster::AtomicOwnershipRevision,
    key_hash: String,
    control: mpsc::Sender<wire::Control>,
    disconnect: watch::Sender<bool>,
    managed: bool,
    installation_scope: Option<String>,
    supports_monitor: bool,
    supports_agent: bool,
    supports_agent_probe: bool,
    supports_forward: bool,
    /// Understands `Control::Settings`; older runners reject unknown frames.
    supports_timezone: bool,
    supports_process_timezone: bool,
    supports_resource_policy: bool,
    /// Takes `agent::Input::Steer` for a running turn.
    supports_agent_steer: bool,
    supports_native_questions: bool,
    supports_claude_background: bool,
    supports_agent_live_output: bool,
    supports_agent_codex_goal: bool,
    supports_agent_reconnect: bool,
    supports_agent_worktree: bool,
    supports_agent_worktree_recycle: bool,
    supports_agent_worktree_evidence: bool,
    supports_agent_worktree_result_diff: bool,
    supports_agent_worktree_status: bool,
    supports_agent_worktree_index: bool,
    supports_agent_worktree_search: bool,
    installation_id: Option<String>,
    /// Lists and reads the CLIs' own sessions (`SessionKind::NativeSessions`).
    supports_native_sessions: bool,
    version: String,
    ready: std::sync::atomic::AtomicBool,
    failed_version: Mutex<Option<String>>,
    /// The supervisor's reason for that failure (`code[:detail]`), when reported.
    failed_reason: Mutex<Option<String>>,
    update_error: Mutex<Option<(String, String)>>,
}

// ponytail: process-global, so this is one server process's view of its own
// runners. Running several replicas behind a load balancer needs the session
// hand-off to cross processes — route runners and browsers to the same replica,
// or add a shared broker, before scaling out.
static LIVE: LazyLock<Mutex<HashMap<String, Arc<Live>>>> = LazyLock::new(Default::default);

fn live() -> MutexGuard<'static, HashMap<String, Arc<Live>>> {
    LIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A capability hint for the page. The bound session checks it again on send.
pub(crate) async fn worktree_evidence_capability(
    s: &AppState,
    host: &hosts::Model,
    installation: &str,
) -> Result<Option<bool>> {
    worktree_capability(
        s,
        host,
        installation,
        |info| info.supports_agent_worktree_evidence,
        |reg| reg.supports_agent_worktree_evidence,
    )
    .await
}

pub(crate) async fn worktree_result_diff_capability(
    s: &AppState,
    host: &hosts::Model,
    installation: &str,
) -> Result<Option<bool>> {
    worktree_capability(
        s,
        host,
        installation,
        |info| info.supports_agent_worktree_result_diff,
        |reg| reg.supports_agent_worktree_result_diff,
    )
    .await
}

pub(crate) async fn worktree_index_capability(
    s: &AppState,
    host: &hosts::Model,
    installation: &str,
) -> Result<Option<bool>> {
    worktree_capability(
        s,
        host,
        installation,
        |info| info.supports_agent_worktree_index,
        |reg| reg.supports_agent_worktree_index,
    )
    .await
}

pub(crate) fn result_diff_upgrade() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        crate::i18n::Message::new("conversationExecution.resultDiffUpgrade"),
    )
}

async fn worktree_capability(
    s: &AppState,
    host: &hosts::Model,
    installation: &str,
    cluster_supports: impl FnOnce(&crate::cluster::WorktreeInfo) -> bool,
    local_supports: impl FnOnce(&Live) -> bool,
) -> Result<Option<bool>> {
    if host.connection != "runner" || host.runner_key_hash.is_empty() {
        return Ok(Some(false));
    }
    let id = host.id.to_string();
    if let Some(cluster) = &s.cluster {
        let Some(owner) = cluster.owner(&id).await? else {
            return Ok(None);
        };
        Ok(owner.info.map(|info| {
            i64::from(owner.workspace) == host.workspace_id
                && info.registration() == host.runner_key_hash
                && info.worktree.installation_id.as_deref() == Some(installation)
                && cluster_supports(&info.worktree)
        }))
    } else {
        Ok(live().get(&id).map(|reg| {
            reg.key_hash == host.runner_key_hash
                && reg.installation_id.as_deref() == Some(installation)
                && local_supports(reg)
        }))
    }
}

/// A configured IANA zone, trimmed; empty is allowed and means "not set".
pub(crate) fn check_timezone(zone: &str) -> Result<String> {
    let zone = zone.trim();
    if zone.is_empty() || (zone.len() <= 64 && zone.parse::<chrono_tz::Tz>().is_ok()) {
        Ok(zone.to_owned())
    } else {
        Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("runner.timezoneInvalid"),
        ))
    }
}

/// A host's stored zone as a runner setting: empty keeps the host's own zone.
pub(crate) fn timezone_setting(zone: &str) -> Option<String> {
    (!zone.is_empty()).then(|| zone.to_owned())
}

/// Hosts a test treats as steerable; real ones say so in their hello.
#[cfg(test)]
pub(crate) static TEST_STEER_HOSTS: LazyLock<Mutex<std::collections::HashSet<Id>>> =
    LazyLock::new(Default::default);

/// Whether the Runner connected for this host takes messages for a running
/// turn. Unknown or disconnected hosts do not.
pub(crate) async fn supports_agent_steer(s: &crate::state::AppState, host_id: Id) -> bool {
    #[cfg(test)]
    if TEST_STEER_HOSTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(&host_id)
    {
        return true;
    }
    if let Some(registration) = live().get(&host_id.to_string()).cloned() {
        return registration.supports_agent_steer;
    }
    match &s.cluster {
        Some(cluster) => cluster
            .owner(&host_id.to_string())
            .await
            .ok()
            .flatten()
            .and_then(|owner| owner.info)
            .is_some_and(|info| info.supports_agent_steer),
        None => false,
    }
}

pub(crate) async fn supports_native_questions(s: &crate::state::AppState, host_id: Id) -> bool {
    if let Some(registration) = live().get(&host_id.to_string()).cloned() {
        return registration.supports_native_questions;
    }
    match &s.cluster {
        Some(cluster) => cluster
            .owner(&host_id.to_string())
            .await
            .ok()
            .flatten()
            .and_then(|owner| owner.info)
            .is_some_and(|info| info.supports_native_questions),
        None => false,
    }
}

pub(crate) async fn supports_agent_live_output(s: &crate::state::AppState, host_id: Id) -> bool {
    if let Some(registration) = live().get(&host_id.to_string()).cloned() {
        return registration.supports_agent_live_output;
    }
    match &s.cluster {
        Some(cluster) => cluster
            .owner(&host_id.to_string())
            .await
            .ok()
            .flatten()
            .and_then(|owner| owner.info)
            .is_some_and(|info| info.supports_agent_live_output),
        None => false,
    }
}

/// Applies a changed host time zone at once when its runner is connected to
/// this process. A runner owned by another replica gets it from that replica's
/// next heartbeat, which re-reads the setting (see `pump_control`).
pub(crate) fn push_timezone(host_id: Id, zone: &str) {
    let Some(registration) = live().get(&host_id.to_string()).cloned() else {
        return;
    };
    if registration.supports_timezone {
        let _ = registration.control.try_send(wire::Control::Settings {
            resource_policy: None,
            timezone: timezone_setting(zone),
        });
    }
}
