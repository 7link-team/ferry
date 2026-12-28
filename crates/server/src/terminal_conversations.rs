//! Storage contract for the terminal lifecycle and record mirror.
#![allow(dead_code)]

pub(crate) mod api;
pub(crate) mod list;
pub(crate) mod store;
pub(crate) mod stream;

#[cfg(all(feature = "terminal-conversation-test", not(debug_assertions)))]
compile_error!("terminal-conversation-test is forbidden in release builds");

static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub(crate) fn configure(enabled: bool) {
    ENABLED
        .set(enabled)
        .expect("terminal configuration is set once at startup");
}

pub(crate) fn enabled() -> bool {
    cfg!(feature = "terminal-conversation-test") || ENABLED.get().copied().unwrap_or(false)
}

pub(crate) async fn require_membership(
    db: &impl ConnectionTrait,
    workspace: crate::snowflake::Id,
    actor: crate::snowflake::Id,
) -> crate::error::Result<()> {
    use crate::entities::workspace_members;
    workspace_members::Entity::find()
        .filter(workspace_members::Column::WorkspaceId.eq(workspace))
        .filter(workspace_members::Column::UserId.eq(actor))
        .filter(workspace_members::Column::State.eq("active"))
        .one(db)
        .await?
        .ok_or_else(crate::error::ApiError::missing)?;
    Ok(())
}

use crate::entities::terminal_conversations::{Column, Entity};
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QuerySelect};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Starting,
    Running,
    Stopping,
    Unknown,
    Ended,
    Deleted,
}

impl Phase {
    pub(crate) fn can_transition_to(self, next: Self, stop_pending: bool) -> bool {
        use Phase::*;
        match (self, next) {
            (Starting, Running | Unknown | Stopping | Ended)
            | (Running, Unknown | Stopping | Ended)
            | (Unknown, Stopping | Ended)
            | (Stopping, Ended)
            | (Ended, Deleted) => true,
            (Unknown, Running) => !stop_pending,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordState {
    Waiting,
    Reading,
    Blocked,
    Complete,
}

pub(crate) fn protects_binding(phase: Phase, record: RecordState) -> bool {
    phase != Phase::Deleted
        && (phase != Phase::Ended || matches!(record, RecordState::Waiting | RecordState::Reading))
}

/// Use the primary database (or the caller's transaction). A terminal native ID
/// stays claimed after exit, including after record settlement, until deletion.
pub(crate) async fn native_id_claimed(
    db: &impl ConnectionTrait,
    native_id: Uuid,
) -> Result<bool, DbErr> {
    Ok(native_ids_claimed(db, vec![native_id])
        .await?
        .contains(&native_id))
}

pub(crate) async fn native_ids_claimed(
    db: &impl ConnectionTrait,
    ids: Vec<Uuid>,
) -> Result<HashSet<Uuid>, DbErr> {
    let mut claimed = HashSet::new();
    for batch in ids.chunks(200) {
        let values = Entity::find()
            .filter(Column::NativeId.is_in(batch.iter().map(Uuid::to_string)))
            .select_only()
            .column(Column::NativeId)
            .into_tuple::<Option<String>>()
            .all(db)
            .await?;
        for value in values {
            let id = value
                .as_deref()
                .and_then(canonical_uuid)
                .ok_or_else(|| DbErr::Custom("invalid terminal native claim".into()))?;
            claimed.insert(id);
        }
    }
    Ok(claimed)
}

pub(crate) fn canonical_uuid(text: &str) -> Option<Uuid> {
    let parsed = Uuid::parse_str(text).ok()?;
    (parsed.hyphenated().to_string() == text).then_some(parsed)
}

pub(crate) fn request_id(text: &str) -> Option<Uuid> {
    let parsed = canonical_uuid(text)?;
    (parsed.get_version_num() == 7 && parsed.get_variant() == uuid::Variant::RFC4122)
        .then_some(parsed)
}

pub(crate) fn valid_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn valid_start_text(installation_id: &str, title: &str, cwd: &str) -> bool {
    !installation_id.is_empty()
        && installation_id.len() <= 128
        && installation_id.is_ascii()
        && !title.is_empty()
        && title.chars().count() <= 256
        && !title.chars().any(char::is_control)
        && !cwd.is_empty()
        && cwd.len() <= 4096
        && !cwd.contains('\0')
        && crate::hosts::channel::check_path(cwd).is_ok()
}

pub(crate) fn valid_message(source_uuid: &str, role: &str, body: &str) -> bool {
    canonical_uuid(source_uuid).is_some()
        && matches!(role, "user" | "assistant")
        && (1..=32768).contains(&body.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_boundaries() {
        assert!(request_id("00000000-0000-7000-8000-000000000001").is_some());
        assert!(request_id("00000000-0000-4000-8000-000000000001").is_none());
        assert!(canonical_uuid("00000000-0000-4000-8000-00000000000A").is_none());
        assert!(valid_fingerprint(&"a".repeat(64)));
        assert!(!valid_fingerprint(&"A".repeat(64)));
        assert!(valid_start_text(
            "install",
            &"字".repeat(256),
            &format!("/{}", "x".repeat(4095))
        ));
        assert!(!valid_start_text("install", &"字".repeat(257), "/cwd"));
        assert!(!valid_start_text("install", "line\nbreak", "/cwd"));
        assert!(!valid_start_text(
            "install",
            "title",
            &format!("/{}", "字".repeat(1366))
        ));
        assert!(!valid_start_text("install", "title", "/cwd/../other"));
        assert!(!valid_start_text("install", "title", "/cwd\0"));
        let source = "00000000-0000-4000-8000-000000000000";
        assert!(valid_message(source, "user", &"é".repeat(16384)));
        assert!(!valid_message(source, "user", &"é".repeat(16385)));
        assert!(!valid_message(source, "tool", "body"));
    }

    #[test]
    fn retention_and_transitions() {
        assert!(protects_binding(Phase::Ended, RecordState::Reading));
        assert!(!protects_binding(Phase::Ended, RecordState::Blocked));
        assert!(!protects_binding(Phase::Deleted, RecordState::Waiting));
        assert!(Phase::Unknown.can_transition_to(Phase::Running, false));
        assert!(!Phase::Unknown.can_transition_to(Phase::Running, true));
        assert!(!Phase::Stopping.can_transition_to(Phase::Running, false));
        assert!(Phase::Ended.can_transition_to(Phase::Deleted, false));
    }
}
