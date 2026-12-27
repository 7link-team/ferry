//! Primary-database ownership and record transactions. Relay callers must
//! validate the current connection fence under the same workspace lock.
use super::{
    Phase, canonical_uuid, request_id, valid_fingerprint, valid_message, valid_start_text,
};
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{hosts, sessions, terminal_conversations as tc, terminal_messages as messages},
    error::{ApiError, Result},
    snowflake::Id,
    state::AppState,
};
use axum::http::StatusCode;
use ferry_protocol::terminal_conversation::{
    Cursor, ExitProof, Identity, Presence, RecordBlock, Role, StartPermit,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DatabaseTransaction, EntityTrait,
    IntoActiveModel, QueryFilter, QueryOrder, QuerySelect, Set,
    sea_query::{Alias, Expr, ExprTrait, Query},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const START_MS: i64 = 30_000;
const TOMBSTONE_MS: i64 = 86_400_000;
const MAX_LINE: u64 = 8 * 1024 * 1024;
const MAX_FILE: u64 = 256 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_request_window_and_expiry_action() {
        let key = request_id("00000000-7530-7000-8000-000000000001").unwrap();
        assert!(fresh_request(key, 60_000));
        assert!(!fresh_request(key, 60_001));
        assert!(fresh_request(key, 25_000));
        assert!(!fresh_request(key, 24_999));
        assert_eq!(next_action("starting", 100, 99, true), Some(Action::Start));
        assert_eq!(
            next_action("starting", 100, 99, false),
            Some(Action::Attach)
        );
        assert_eq!(
            next_action("starting", 100, 100, true),
            Some(Action::Inventory)
        );
        assert_eq!(
            next_action("unknown", 100, 100, false),
            Some(Action::Inventory)
        );
        assert_eq!(next_action("stopping", 100, 200, false), Some(Action::Stop));
    }

    #[test]
    fn terminal_cursor_requires_a_verified_prefix() {
        let mut cursor = Cursor {
            file_key: None,
            offset: 0,
            prefix_hash: None,
        };
        assert!(valid_cursor(&cursor));
        cursor.offset = 1;
        assert!(!valid_cursor(&cursor));
        cursor.file_key = Some("a".repeat(64));
        cursor.prefix_hash = Some("b".repeat(64));
        assert!(valid_cursor(&cursor));
        cursor.offset = MAX_FILE + 1;
        assert!(!valid_cursor(&cursor));
    }

    #[tokio::test]
    async fn terminal_store_primary_claim_record_cas_and_exit_before_seal() {
        use sea_orm::{Database, TransactionTrait};
        use sea_orm_migration::MigratorTrait;
        let directory = tempfile::tempdir().unwrap();
        let filename = directory.path().join("terminal.sqlite");
        let mut options = sea_orm::ConnectOptions::new("sqlite://terminal");
        options.map_sqlx_sqlite_opts(move |options| {
            options
                .filename(&filename)
                .create_if_missing(true)
                .foreign_keys(true)
        });
        let db = Database::connect(options).await.unwrap();
        crate::migration::Migrator::up(&db, None).await.unwrap();
        let tx = db.begin().await.unwrap();
        let native = "00000000-0000-4000-8000-000000000001";
        let request = "00000000-0000-7000-8000-000000000001";
        tx.execute_unprepared(&format!(
            "INSERT INTO terminal_conversations
            (id,workspace_id,owner_id,login_id,host_id,agent_id,revision_id,installation_id,
            title,cwd,request_id,native_id,request_hash,start_deadline,created_at,updated_at)
            VALUES (1,1,1,1,2,3,1,'test','title','/cwd','{request}','{native}','hash',10,0,0)"
        ))
        .await
        .unwrap();
        let mut id = Identity {
            installation_id: "test".into(),
            conversation_id: 1,
            generation: 1,
            fence: 5,
            request_id: request.into(),
        };
        assert!(fenced_row(&tx, 1.into(), 2.into(), 4, &id).await.is_err());
        id.generation = 0;
        assert!(fenced_row(&tx, 1.into(), 2.into(), 5, &id).await.is_err());
        id.generation = 1;
        let load = || fenced_row(&tx, 1.into(), 2.into(), 5, &id);
        let row = load().await.unwrap();
        assert_eq!(
            action(&tx, &row, false).await.unwrap(),
            Some(Action::Inventory)
        );
        assert!(guard_host(&tx, 1.into(), 2.into()).await.is_err());
        let claims = crate::conversations::admission::claimed_terminal_ids(&tx, [native])
            .await
            .unwrap();
        assert!(claims.contains(&Uuid::parse_str(native).unwrap()));
        let before = record_bound(&tx, &row, &"a".repeat(64)).await.unwrap();
        let after = Cursor {
            file_key: before.file_key.clone(),
            offset: 8,
            prefix_hash: Some("b".repeat(64)),
        };
        let blocks = vec![
            RecordBlock {
                source_uuid: native.into(),
                role: Role::User,
                body: "one".into(),
            },
            RecordBlock {
                source_uuid: native.into(),
                role: Role::User,
                body: "two".into(),
            },
        ];
        assert_eq!(
            record_line(
                &tx,
                &load().await.unwrap(),
                &before,
                &after,
                Some(native),
                &blocks
            )
            .await
            .unwrap(),
            after
        );
        let row = load().await.unwrap();
        assert_eq!(
            record_line(&tx, &row, &before, &after, Some(native), &blocks)
                .await
                .unwrap(),
            after
        );
        assert!(!record_fault(&row, &before, "bad_line"));
        assert!(record_seal(&tx, &row, &after, None).await.is_err());
        let page = history(&tx, &row, Some((0, 0)), 1).await.unwrap();
        assert_eq!(page[0].body, "two");
        tx.execute_unprepared(
            "UPDATE terminal_conversations SET phase='ended',exit_proof='job_empty',ended_at=1",
        )
        .await
        .unwrap();
        assert!(guard_agent(&tx, 1.into(), 3.into()).await.is_err());
        assert_eq!(
            record_seal(&tx, &load().await.unwrap(), &after, None)
                .await
                .unwrap(),
            after
        );
        assert!(guard_host(&tx, 1.into(), 2.into()).await.is_ok());
        assert!(
            super::super::native_id_claimed(&tx, Uuid::parse_str(native).unwrap())
                .await
                .unwrap()
        );
        let end = load().await.unwrap();
        erase(&tx, &end, 1.into()).await.unwrap();
        assert!(load().await.is_err());
        assert!(
            !super::super::native_id_claimed(&tx, Uuid::parse_str(native).unwrap())
                .await
                .unwrap()
        );
        let tombstone = tc::Entity::find_by_id(1).one(&tx).await.unwrap().unwrap();
        assert_eq!(tombstone.request_id, request);
        assert!(tombstone.cwd.is_empty());
        assert_eq!(tombstone.next_offset, 0);
        assert!(
            messages::Entity::find()
                .filter(messages::Column::ConversationId.eq(1))
                .all(&tx)
                .await
                .unwrap()
                .is_empty()
        );
        tx.execute_unprepared(
            "UPDATE terminal_conversations SET start_deadline=9223372036854775807",
        )
        .await
        .unwrap();
        assert_eq!(purge_expired(&tx).await.unwrap(), 0);
        tx.execute_unprepared("UPDATE terminal_conversations SET start_deadline=10")
            .await
            .unwrap();
        assert_eq!(purge_expired(&tx).await.unwrap(), 1);
        tx.commit().await.unwrap();
    }
}

fn conflict() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        crate::i18n::Message::new("hosts.executionInUse"),
    )
}

fn invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        crate::i18n::Message::new("request.body"),
    )
}

fn gone() -> ApiError {
    ApiError::localized(StatusCode::GONE, crate::i18n::Message::new("error.missing"))
}

async fn sql_now(tx: &DatabaseTransaction) -> Result<i64> {
    let query = Query::select()
        .expr_as(db::now_expr(tx.get_database_backend()), Alias::new("ms"))
        .to_owned();
    Ok(tx
        .query_one(&query)
        .await?
        .ok_or_else(ApiError::missing)?
        .try_get("", "ms")?)
}

fn fresh_request(key: Uuid, now: i64) -> bool {
    key.get_timestamp().is_some_and(|ts| {
        let (seconds, nanos) = ts.to_unix();
        let ms = seconds * 1000 + u64::from(nanos / 1_000_000);
        (std::cmp::max(now.saturating_sub(START_MS), 0) as u64..=now.saturating_add(5000) as u64)
            .contains(&ms)
    })
}

pub(crate) fn protected() -> Condition {
    Condition::all().add(tc::Column::Phase.ne("deleted")).add(
        Condition::any()
            .add(tc::Column::Phase.ne("ended"))
            .add(tc::Column::RecordState.is_in(["waiting", "reading"])),
    )
}

pub(crate) async fn guard_host(db: &impl ConnectionTrait, ws: Id, host: Id) -> Result<()> {
    guard(db, ws, tc::Column::HostId.eq(host)).await
}

pub(crate) async fn guard_agent(db: &impl ConnectionTrait, ws: Id, agent: Id) -> Result<()> {
    guard(db, ws, tc::Column::AgentId.eq(agent)).await
}

async fn guard(
    db: &impl ConnectionTrait,
    ws: Id,
    binding: sea_orm::sea_query::SimpleExpr,
) -> Result<()> {
    if tc::Entity::find()
        .filter(tc::Column::WorkspaceId.eq(ws))
        .filter(binding)
        .filter(protected())
        .one(db)
        .await?
        .is_some()
    {
        return Err(conflict());
    }
    Ok(())
}

pub(crate) fn update_reserved(raw: Option<&str>) -> bool {
    #[derive(serde::Deserialize)]
    struct Reservation {
        state: String,
    }
    raw.is_some_and(|raw| {
        serde_json::from_str::<Reservation>(raw).map_or(true, |job| {
            matches!(job.state.as_str(), "draining" | "updating" | "unknown")
        })
    })
}

pub(crate) struct Create<'a> {
    pub workspace: Id,
    pub actor: Id,
    pub login: Id,
    pub host: Id,
    pub agent: Id,
    pub revision: i64,
    pub installation: &'a str,
    pub host_registration: &'a str,
    pub request: &'a str,
    pub title: &'a str,
    /// Canonical cwd returned by the trusted Runner preflight.
    pub cwd: &'a str,
}

async fn authorization(
    tx: &DatabaseTransaction,
    workspace: Id,
    actor: Id,
    login: Id,
    permissions: &[&str],
) -> Result<Scope> {
    sessions::Entity::find_by_id(login)
        .filter(sessions::Column::UserId.eq(actor))
        .filter(Expr::col(sessions::Column::ExpiresAt).gt(db::now_expr(tx.get_database_backend())))
        .one(tx)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    super::require_membership(tx, workspace, actor).await?;
    let scope = Scope::for_actor_in(tx, workspace, actor).await?;
    for permission in permissions {
        scope.require(permission)?;
    }
    Ok(scope)
}

const READ: &[&str] = &["conversations.read", "hosts.terminal"];
const CREATE: &[&str] = &[
    "conversations.read",
    "hosts.terminal",
    "conversations.create",
];
const RUN: &[&str] = &[
    "conversations.read",
    "hosts.terminal",
    "conversations.run",
    "ai-agents.read",
    "ai-agents.use",
];

pub(crate) async fn create(s: &AppState, input: Create<'_>) -> Result<tc::Model> {
    let tx = crate::variables::transaction(s, input.workspace).await?;
    let row = create_in(s, &tx, input).await?;
    tx.commit().await?;
    Ok(row)
}

pub(crate) async fn create_in(
    s: &AppState,
    tx: &DatabaseTransaction,
    input: Create<'_>,
) -> Result<tc::Model> {
    let key = request_id(input.request).ok_or_else(invalid)?;
    if !valid_start_text(input.installation, input.title, input.cwd) {
        return Err(invalid());
    }
    let scope = authorization(tx, input.workspace, input.actor, input.login, CREATE).await?;
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([input.host, input.agent, input.title, input.cwd]).to_string())
    );
    if let Some(previous) = tc::Entity::find()
        .filter(tc::Column::WorkspaceId.eq(input.workspace))
        .filter(tc::Column::OwnerId.eq(input.actor))
        .filter(tc::Column::RequestId.eq(input.request))
        .one(tx)
        .await?
    {
        if previous.phase == "deleted" {
            return Err(gone());
        }
        if previous.login_id != i64::from(input.login) {
            return Err(ApiError::missing());
        }
        if previous.request_hash != fingerprint || previous.installation_id != input.installation {
            return Err(conflict());
        }
        return Ok(previous);
    }
    let agent = crate::conversations::available(tx, &scope, input.agent).await?;
    let model = crate::agents::resolve_model(tx, &agent).await?;
    let config = crate::conversations::Configuration::from_agent(&model)?;
    let fixed = crate::models::fixed_host(tx, input.workspace, &agent)
        .await?
        .ok_or_else(conflict)?;
    let host = hosts::Entity::find_by_id(input.host)
        .filter(hosts::Column::WorkspaceId.eq(input.workspace))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if input.revision <= 0
        || agent.revision_id != input.revision
        || fixed.custom_api
        || fixed.host != host.id
        || !matches!(
            config.runtime,
            crate::conversations::Runtime::Cli(ferry_protocol::agent::Runtime::Claude)
        )
        || config.permission != ferry_protocol::agent::Permission::OnRequest
        || host.runner_key_hash.is_empty()
        || host.runner_key_hash != input.host_registration
        || !crate::models::runner_connections().contains(&host.connection.as_str())
        || update_reserved(host.agent_update.as_deref())
        || crate::conversations::admission::terminal_worktree_overlap(tx, &host, input.cwd).await?
    {
        return Err(conflict());
    }
    let now = sql_now(tx).await?;
    if !fresh_request(key, now) {
        return Err(gone());
    }
    let row = tc::Model {
        id: s.next_id()?.into(),
        workspace_id: input.workspace.into(),
        owner_id: input.actor.into(),
        login_id: input.login.into(),
        host_id: host.id,
        agent_id: agent.id,
        revision_id: agent.revision_id,
        installation_id: input.installation.to_owned(),
        title: input.title.to_owned(),
        cwd: input.cwd.to_owned(),
        request_id: input.request.to_owned(),
        native_id: Some(Uuid::new_v4().to_string()),
        request_hash: fingerprint,
        generation: 1,
        phase: "starting".into(),
        start_deadline: now + START_MS,
        exit_proof: None,
        record_state: "waiting".into(),
        record_error: None,
        file_key: None,
        next_offset: 0,
        prefix_hash: None,
        chain_head: None,
        created_at: now,
        updated_at: now,
        ended_at: None,
        created_by: input.actor.into(),
        updated_by: input.actor.into(),
        ended_by: 0,
    };
    tc::Entity::insert(row.clone().into_active_model())
        .exec(tx)
        .await?;
    audit(
        s,
        tx,
        &row,
        input.actor,
        &scope.user.name,
        "terminal-create",
    )
    .await?;
    Ok(row)
}

async fn audit(
    s: &AppState,
    tx: &DatabaseTransaction,
    row: &tc::Model,
    actor: Id,
    name: &str,
    action: &str,
) -> Result<()> {
    crate::hosts::activity_record(
        s,
        tx,
        row.workspace_id.into(),
        (actor, name),
        action,
        "terminal-conversations",
        row.id.into(),
        json!({"host_id": Id::from(row.host_id),
            "generation":row.generation,"phase":row.phase,"proof":row.exit_proof}),
    )
    .await
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Start,
    Inventory,
    Attach,
    Stop,
}

fn next_action(phase: &str, deadline: i64, now: i64, explicit_create: bool) -> Option<Action> {
    match phase {
        "starting" if now < deadline && explicit_create => Some(Action::Start),
        "starting" if now < deadline => Some(Action::Attach),
        "starting" | "unknown" => Some(Action::Inventory),
        "running" => Some(Action::Attach),
        "stopping" => Some(Action::Stop),
        _ => None,
    }
}

pub(crate) async fn action(
    tx: &DatabaseTransaction,
    row: &tc::Model,
    explicit_create: bool,
) -> Result<Option<Action>> {
    Ok(next_action(
        &row.phase,
        row.start_deadline,
        sql_now(tx).await?,
        explicit_create,
    ))
}

/// Relay passes a row just read by fenced_row and replies to the same challenge.
pub(crate) async fn admission(tx: &DatabaseTransaction, row: &tc::Model) -> Result<StartPermit> {
    if row.phase != "starting" {
        return Err(conflict());
    }
    let agent = rights(tx, row).await?;
    let resolved = crate::agents::resolve_model(tx, &agent).await?;
    let config = crate::conversations::Configuration::from_agent(&resolved)?;
    let host = hosts::Entity::find_by_id(row.host_id)
        .filter(hosts::Column::WorkspaceId.eq(row.workspace_id))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let fixed = crate::models::fixed_host(tx, row.workspace_id.into(), &agent)
        .await?
        .ok_or_else(conflict)?;
    if fixed.custom_api
        || fixed.host != row.host_id
        || update_reserved(host.agent_update.as_deref())
        || !matches!(
            config.runtime,
            crate::conversations::Runtime::Cli(ferry_protocol::agent::Runtime::Claude)
        )
        || config.permission != ferry_protocol::agent::Permission::OnRequest
        || crate::conversations::admission::terminal_worktree_overlap(tx, &host, &row.cwd).await?
    {
        return Err(conflict());
    }
    let now = sql_now(tx).await?;
    if row.start_deadline.saturating_sub(now) < 500 {
        return Err(conflict());
    }
    Ok(StartPermit {
        native_id: row.native_id.clone().ok_or_else(conflict)?,
        cwd: row.cwd.clone(),
        request_hash: row.request_hash.clone(),
        workspace_id: row.workspace_id,
        owner_id: row.owner_id,
        login_id: row.login_id,
        agent_id: row.agent_id,
        revision_id: row.revision_id,
        model: (!config.model.is_empty()).then_some(config.model),
        sql_now_ms: now,
        deadline_ms: row.start_deadline,
    })
}

/// Caller must compare against the trusted relay owner while holding this
/// transaction. The current fence is never obtained from the incoming frame.
pub(crate) async fn fenced_row(
    tx: &DatabaseTransaction,
    workspace: Id,
    host: Id,
    current_fence: u64,
    identity: &Identity,
) -> Result<tc::Model> {
    if current_fence == 0 || current_fence != identity.fence {
        return Err(conflict());
    }
    tc::Entity::find_by_id(identity.conversation_id)
        .filter(tc::Column::WorkspaceId.eq(workspace))
        .filter(tc::Column::HostId.eq(host))
        .filter(tc::Column::InstallationId.eq(&identity.installation_id))
        .filter(tc::Column::RequestId.eq(&identity.request_id))
        .filter(
            tc::Column::Generation.eq(i64::try_from(identity.generation).map_err(|_| invalid())?),
        )
        .filter(tc::Column::Phase.ne("deleted"))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)
}

fn phase(value: &str) -> Result<Phase> {
    match value {
        "starting" => Ok(Phase::Starting),
        "running" => Ok(Phase::Running),
        "unknown" => Ok(Phase::Unknown),
        "stopping" => Ok(Phase::Stopping),
        "ended" => Ok(Phase::Ended),
        "deleted" => Ok(Phase::Deleted),
        _ => Err(conflict()),
    }
}

fn proof_name(proof: ExitProof) -> &'static str {
    match proof {
        ExitProof::NeverStarted => "never_started",
        ExitProof::JobEmpty => "job_empty",
        ExitProof::BootChanged => "boot_changed",
        ExitProof::Confirmed => "confirmed",
    }
}

pub(crate) async fn observe(
    s: &AppState,
    tx: &DatabaseTransaction,
    row: &tc::Model,
    expected: Phase,
    presence: Presence,
    proof: Option<ExitProof>,
) -> Result<tc::Model> {
    if phase(&row.phase)? != expected {
        return Err(conflict());
    }
    match (presence, proof) {
        (
            Presence::ProvenAbsent,
            Some(proof @ (ExitProof::NeverStarted | ExitProof::JobEmpty | ExitProof::BootChanged)),
        ) if expected != Phase::Running || proof != ExitProof::NeverStarted => {
            transition(s, tx, row, "ended", Some(proof), 0.into(), "").await
        }
        (Presence::Attached, None) if expected != Phase::Stopping => {
            transition(s, tx, row, "running", None, 0.into(), "").await
        }
        (Presence::Unknown, None) if expected != Phase::Stopping => {
            transition(s, tx, row, "unknown", None, 0.into(), "").await
        }
        (Presence::Unknown | Presence::Attached, None) => Ok(row.clone()),
        _ => Err(conflict()),
    }
}

async fn transition(
    s: &AppState,
    tx: &DatabaseTransaction,
    row: &tc::Model,
    next: &'static str,
    proof: Option<ExitProof>,
    actor: Id,
    actor_name: &str,
) -> Result<tc::Model> {
    if row.phase == next {
        return if row.exit_proof.as_deref() == proof.map(proof_name) {
            Ok(row.clone())
        } else {
            Err(conflict())
        };
    }
    if !phase(&row.phase)?.can_transition_to(phase(next)?, row.phase == "stopping") {
        return Err(conflict());
    }
    let now = sql_now(tx).await?;
    let mut row_update = row.clone().into_active_model();
    row_update.phase = Set(next.to_owned());
    row_update.updated_at = Set(now);
    row_update.updated_by = Set(actor.into());
    if let Some(proof) = proof {
        row_update.exit_proof = Set(Some(proof_name(proof).into()));
        row_update.ended_at = Set(Some(now));
        row_update.ended_by = Set(actor.into());
    }
    let row = row_update.update(tx).await?;
    if matches!(next, "running" | "stopping" | "ended") {
        audit(
            s,
            tx,
            &row,
            actor,
            actor_name,
            match next {
                "running" => "terminal-start",
                "stopping" => "terminal-stop",
                _ => "terminal-exit",
            },
        )
        .await?;
    }
    Ok(row)
}

async fn owned(tx: &DatabaseTransaction, workspace: Id, actor: Id, id: Id) -> Result<tc::Model> {
    tc::Entity::find_by_id(id)
        .filter(tc::Column::WorkspaceId.eq(workspace))
        .filter(tc::Column::OwnerId.eq(actor))
        .filter(tc::Column::Phase.ne("deleted"))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)
}

pub(crate) async fn stop(
    s: &AppState,
    workspace: Id,
    actor: Id,
    login: Id,
    id: Id,
    generation: i64,
) -> Result<tc::Model> {
    let tx = crate::variables::transaction(s, workspace).await?;
    let scope = authorization(&tx, workspace, actor, login, RUN).await?;
    let row = owned(&tx, workspace, actor, id).await?;
    if row.generation != generation {
        return Err(conflict());
    }
    let row = match row.phase.as_str() {
        "ended" => row,
        _ => transition(s, &tx, &row, "stopping", None, actor, &scope.user.name).await?,
    };
    tx.commit().await?;
    Ok(row)
}

/// Only an authenticated current Runner or the server's rights check may
/// request this after a definite denial for the stored login and binding.
pub(crate) async fn revoke(
    s: &AppState,
    tx: &DatabaseTransaction,
    row: &tc::Model,
) -> Result<tc::Model> {
    if row.phase == "ended" {
        return Ok(row.clone());
    }
    transition(s, tx, row, "stopping", None, 0.into(), "").await
}

/// The relay must obtain a current absence answer with startup sealed before
/// calling this. Confirmation resolves unknown or unproven stopping generations.
pub(crate) async fn confirm(
    s: &AppState,
    tx: &DatabaseTransaction,
    row: &tc::Model,
    actor: Id,
    login: Id,
    start_sealed: bool,
    presence: Presence,
) -> Result<tc::Model> {
    if row.owner_id != i64::from(actor)
        || !matches!(row.phase.as_str(), "unknown" | "stopping")
        || !start_sealed
        || presence == Presence::Attached
    {
        return Err(conflict());
    }
    let scope = authorization(tx, row.workspace_id.into(), actor, login, RUN).await?;
    scope.require("hosts.update")?;
    transition(
        s,
        tx,
        row,
        "ended",
        Some(ExitProof::Confirmed),
        actor,
        &scope.user.name,
    )
    .await
}

pub(crate) async fn rights(
    tx: &DatabaseTransaction,
    row: &tc::Model,
) -> Result<crate::entities::ai_agents::Model> {
    let scope = authorization(
        tx,
        row.workspace_id.into(),
        row.owner_id.into(),
        row.login_id.into(),
        RUN,
    )
    .await?;
    let agent = crate::conversations::available(tx, &scope, row.agent_id.into()).await?;
    if agent.revision_id != row.revision_id {
        return Err(conflict());
    }
    Ok(agent)
}

pub(crate) async fn delete(
    s: &AppState,
    workspace: Id,
    actor: Id,
    login: Id,
    id: Id,
) -> Result<()> {
    let tx = crate::variables::transaction(s, workspace).await?;
    let scope = authorization(&tx, workspace, actor, login, READ).await?;
    scope.require("conversations.update")?;
    let row = owned(&tx, workspace, actor, id).await?;
    erase(&tx, &row, actor).await?;
    audit(s, &tx, &row, actor, &scope.user.name, "terminal-delete").await?;
    tx.commit().await?;
    Ok(())
}

async fn erase(tx: &DatabaseTransaction, row: &tc::Model, actor: Id) -> Result<()> {
    if row.phase != "ended" || !matches!(row.record_state.as_str(), "complete" | "blocked") {
        return Err(conflict());
    }
    messages::Entity::delete_many()
        .filter(messages::Column::ConversationId.eq(row.id))
        .exec(tx)
        .await?;
    let mut deleted = row.clone().into_active_model();
    deleted.phase = Set("deleted".into());
    deleted.login_id = Set(0);
    deleted.host_id = Set(0);
    deleted.agent_id = Set(0);
    deleted.revision_id = Set(0);
    deleted.native_id = Set(None);
    deleted.installation_id = Set(String::new());
    deleted.cwd = Set(String::new());
    deleted.title = Set(String::new());
    deleted.request_hash = Set(String::new());
    deleted.exit_proof = Set(None);
    deleted.ended_at = Set(None);
    deleted.ended_by = Set(0);
    deleted.file_key = Set(None);
    deleted.prefix_hash = Set(None);
    deleted.chain_head = Set(None);
    deleted.next_offset = Set(0);
    deleted.record_state = Set("complete".into());
    deleted.record_error = Set(None);
    deleted.updated_at = Set(sql_now(tx).await?);
    deleted.updated_by = Set(actor.into());
    deleted.update(tx).await?;
    Ok(())
}

pub(crate) async fn prune_tombstones(s: &AppState) -> Result<u64> {
    purge_expired(&s.db).await
}

async fn purge_expired(db: &impl ConnectionTrait) -> Result<u64> {
    Ok(tc::Entity::delete_many()
        .filter(tc::Column::Phase.eq("deleted"))
        .filter(
            Expr::col(tc::Column::StartDeadline)
                .lte(db::now_expr(db.get_database_backend()).sub(TOMBSTONE_MS)),
        )
        .exec(db)
        .await?
        .rows_affected)
}

pub(crate) fn cursor(row: &tc::Model) -> Cursor {
    Cursor {
        file_key: row.file_key.clone(),
        offset: row.next_offset as u64,
        prefix_hash: row.prefix_hash.clone(),
    }
}

fn valid_cursor(cursor: &Cursor) -> bool {
    cursor.offset <= MAX_FILE
        && cursor.file_key.as_deref().is_none_or(valid_fingerprint)
        && cursor.prefix_hash.as_deref().is_none_or(valid_fingerprint)
        && if cursor.offset == 0 {
            cursor.prefix_hash.is_none()
        } else {
            cursor.file_key.is_some() && cursor.prefix_hash.is_some()
        }
}

async fn current_record(tx: &DatabaseTransaction, expected: &tc::Model) -> Result<tc::Model> {
    tc::Entity::find_by_id(expected.id)
        .filter(tc::Column::Generation.eq(expected.generation))
        .filter(tc::Column::Phase.ne("deleted"))
        .one(tx)
        .await?
        .ok_or_else(conflict)
}

pub(crate) async fn record_bound(
    tx: &DatabaseTransaction,
    row: &tc::Model,
    key: &str,
) -> Result<Cursor> {
    if !valid_fingerprint(key) {
        return Err(invalid());
    }
    let row = current_record(tx, row).await?;
    let current = cursor(&row);
    if let Some(bound) = &current.file_key {
        return if bound == key {
            Ok(current)
        } else {
            Err(conflict())
        };
    }
    if row.record_state != "waiting" {
        return Err(conflict());
    }
    let mut update = row.into_active_model();
    update.file_key = Set(Some(key.to_owned()));
    update.record_state = Set("reading".into());
    Ok(cursor(&update.update(tx).await?))
}

pub(crate) async fn record_line(
    tx: &DatabaseTransaction,
    row: &tc::Model,
    before: &Cursor,
    after: &Cursor,
    head: Option<&str>,
    blocks: &[RecordBlock],
) -> Result<Cursor> {
    let row = current_record(tx, row).await?;
    let current = cursor(&row);
    if !valid_cursor(before)
        || !valid_cursor(after)
        || before.file_key.is_none()
        || before.file_key != after.file_key
        || before.file_key != current.file_key
        || after.offset <= before.offset
        || after.offset - before.offset > MAX_LINE
        || head.is_some_and(|id| canonical_uuid(id).is_none())
        || blocks.len() > 128
    {
        return Err(invalid());
    }
    if current == *after || current.offset > after.offset {
        return Ok(current);
    }
    if current != *before || row.record_state != "reading" {
        return Err(conflict());
    }
    if blocks
        .iter()
        .any(|block| !valid_message(&block.source_uuid, role_name(block.role), &block.body))
    {
        return Err(invalid());
    }
    let now = sql_now(tx).await?;
    for (index, block) in blocks.iter().enumerate() {
        messages::Entity::insert(
            messages::Model {
                conversation_id: row.id,
                line_offset: before.offset as i64,
                block_no: index as i32,
                source_uuid: block.source_uuid.clone(),
                role: role_name(block.role).into(),
                body: block.body.clone(),
                created_at: now,
                created_by: 0,
            }
            .into_active_model(),
        )
        .exec(tx)
        .await?;
    }
    let mut update = row.into_active_model();
    update.next_offset = Set(after.offset as i64);
    update.prefix_hash = Set(after.prefix_hash.clone());
    update.chain_head = Set(head.map(str::to_owned));
    update.updated_at = Set(now);
    update.updated_by = Set(0);
    Ok(cursor(&update.update(tx).await?))
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

fn valid_fault(reason: &str) -> bool {
    matches!(
        reason,
        "bad_line"
            | "foreign_session"
            | "missing_field"
            | "duplicate_uuid"
            | "unknown_parent"
            | "wrong_cwd"
            | "line_limit"
            | "block_limit"
            | "file_limit"
            | "partial_line"
            | "changed_prefix"
            | "replaced_file"
            | "record_io"
            | "record_unverified"
    )
}

/// Fault is a transient notice for the exact current cursor.
pub(crate) fn record_fault(row: &tc::Model, observed: &Cursor, reason: &str) -> bool {
    matches!(row.record_state.as_str(), "waiting" | "reading")
        && cursor(row) == *observed
        && valid_fault(reason)
}

pub(crate) async fn record_seal(
    tx: &DatabaseTransaction,
    row: &tc::Model,
    observed: &Cursor,
    blocked: Option<&str>,
) -> Result<Cursor> {
    let row = current_record(tx, row).await?;
    if row.phase != "ended"
        || cursor(&row) != *observed
        || blocked.is_some_and(|reason| !valid_fault(reason))
    {
        return Err(conflict());
    }
    let state = if blocked.is_some() {
        "blocked"
    } else {
        "complete"
    };
    if row.record_state == state && row.record_error.as_deref() == blocked {
        return Ok(cursor(&row));
    }
    if !matches!(row.record_state.as_str(), "waiting" | "reading") {
        return Err(conflict());
    }
    let mut update = row.into_active_model();
    update.record_state = Set(state.into());
    update.record_error = Set(blocked.map(str::to_owned));
    update.updated_at = Set(sql_now(tx).await?);
    update.updated_by = Set(0);
    Ok(cursor(&update.update(tx).await?))
}

pub(crate) async fn history(
    tx: &DatabaseTransaction,
    row: &tc::Model,
    after: Option<(i64, i32)>,
    limit: u64,
) -> Result<Vec<messages::Model>> {
    if row.phase == "deleted" || !(1..=100).contains(&limit) {
        return Err(invalid());
    }
    let mut query = messages::Entity::find().filter(messages::Column::ConversationId.eq(row.id));
    if let Some((offset, block)) = after {
        if offset < 0 || !(0..128).contains(&block) {
            return Err(invalid());
        }
        query = query.filter(
            Condition::any()
                .add(messages::Column::LineOffset.gt(offset))
                .add(
                    Condition::all()
                        .add(messages::Column::LineOffset.eq(offset))
                        .add(messages::Column::BlockNo.gt(block)),
                ),
        );
    }
    Ok(query
        .order_by_asc(messages::Column::LineOffset)
        .order_by_asc(messages::Column::BlockNo)
        .limit(limit)
        .all(tx)
        .await?)
}
