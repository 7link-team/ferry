//! Private conversation queue. Every mutation is serialized by the workspace lock.
use super::*;
use crate::entities::{ai_chat_queue as rows, ai_turn_steers as steers};
use axum::{
    response::{IntoResponse, Response},
    routing::put,
};
use ferry_protocol::resources::ResourcePolicy;
use sea_orm::{
    ActiveValue::Set,
    DatabaseTransaction, TransactionTrait,
    sea_query::{Expr, ExprTrait, Query as SqlQuery},
};
use std::time::{Duration, Instant};

const LIMIT: usize = 20;
const EDIT_MS: i64 = 60_000;
const RETAIN_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const FINISHED: [&str; 4] = ["sent", "steered", "merged", "deleted"];
const STOPPED: &str = "stopped";
const UNCONFIRMED: &str = "unconfirmed";
const OPTIONS: &str = "conversations.optionsChanged";
const TREE_BUSY: &str = "conversations.queueWorktreeBusy";
const TREE_UNAVAILABLE: &str = "conversations.queueWorktreeUnavailable";

// These routes are human-only. Keep the workspace-independent subtree together.
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(get_queue).post(enqueue))
        .route("/order", put(order))
        .route("/merge", post(merge))
        .route("/resume", post(resume))
        .route("/{q}", axum::routing::patch(edit).delete(remove))
        .route("/{q}/editing", post(claim).delete(release))
        .route("/{q}/steer", post(steer))
        .layer(axum::middleware::from_fn(queue_error_code))
}

async fn queue_error_code(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(req).await;
    if let Some(code) = response
        .extensions()
        .get::<Message>()
        .and_then(|message| axum::http::HeaderValue::from_str(&message.key).ok())
    {
        response.headers_mut().insert("x-error-code", code);
    }
    response
}

fn allows_transition(from: &str, reason: &str, to: &str) -> bool {
    matches!(
        (from, to),
        (
            "queued",
            "sent" | "steering" | "paused" | "merged" | "deleted"
        ) | ("steering", "steered" | "queued" | "paused")
            | ("paused", "queued" | "sent" | "merged" | "deleted")
    ) || (from == "paused" && reason == UNCONFIRMED && to == "steered")
}

fn rejected(key: &'static str) -> ApiError {
    error(StatusCode::CONFLICT, key)
}

fn error_key(e: &ApiError) -> &str {
    e.2.as_ref()
        .map_or("conversations.queueRejected", |message| {
            message.key.as_str()
        })
}

fn gate_open(nodes: &[crate::scheduler::nodes::Executor]) -> bool {
    !nodes.is_empty()
        && nodes
            .iter()
            .all(|node| node.info["conversation_queue"] == 1)
}

async fn enabled(s: &AppState) -> Result<bool> {
    // This process has one database and one boot. Keep live-node queries off the
    // hot path while checking the database again after at most five seconds.
    static GATE: std::sync::Mutex<Option<(String, Instant, bool)>> = std::sync::Mutex::new(None);
    let boot = s.scheduler.boot();
    if let Some((_, _, open)) = GATE.lock().unwrap().as_ref().filter(|(cached, at, _)| {
        !boot.is_empty() && cached == boot && at.elapsed() < Duration::from_secs(5)
    }) {
        return Ok(*open);
    }
    let at = Instant::now();
    let live = crate::scheduler::nodes::live_for(s, db::now()).await?;
    let open = gate_open(&live);
    if !boot.is_empty() {
        *GATE.lock().unwrap() = Some((boot.to_owned(), at, open));
    }
    Ok(open)
}

async fn owned(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<conversations::Model> {
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    scope
        .require("conversations.run")
        .map_err(|_| ApiError::missing())?;
    let c = conversations::Entity::find_by_id(id)
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(conversations::Column::OwnerId.eq(scope.user.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if groups::is_group(conn, id).await? {
        return Err(ApiError::missing());
    }
    Ok(c)
}

async fn writable(s: &AppState, scope: &Scope, id: Id) -> Result<conversations::Model> {
    let c = owned(&s.db, scope, id).await?;
    if !enabled(s).await? {
        return Err(rejected("conversations.queueUnavailable"));
    }
    if c.state == "archived" {
        return Err(rejected("conversations.archived"));
    }
    Ok(c)
}

fn unfinished(id: i64) -> sea_orm::Select<rows::Entity> {
    rows::Entity::find()
        .filter(rows::Column::ConversationId.eq(id))
        .filter(rows::Column::State.is_not_in(FINISHED))
        .order_by_asc(rows::Column::Position)
        .order_by_asc(rows::Column::Id)
}

async fn latest(
    conn: &impl ConnectionTrait,
    id: i64,
    introductions: bool,
) -> Result<Option<turns::Model>> {
    let turns = turns::Entity::find().filter(turns::Column::ConversationId.eq(id));
    let turns = if introductions {
        turns
    } else {
        turns.filter(turns::Column::Purpose.ne("introduction"))
    };
    Ok(turns.order_by_desc(turns::Column::Id).one(conn).await?)
}

async fn pause_reason(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
) -> Result<Option<String>> {
    if c.state != "active" {
        let reason = if c.state == "interrupted" {
            "conversations.interrupted"
        } else {
            "conversations.archived"
        };
        return Ok(Some(reason.into()));
    }
    let mut turn = latest(conn, c.id, true).await?;
    if let Some(intro) = turn.as_ref().filter(|turn| turn.purpose == "introduction") {
        if !matches!(
            intro.state.as_str(),
            "completed" | "queued" | "running" | "stopping" | "waiting"
        ) {
            return Ok(Some("conversations.interrupted".into()));
        }
        turn = latest(conn, c.id, false).await?;
    }
    if let Some(turn) = turn {
        if admission::unresolved(&turn.decisions) {
            return Ok(Some("conversations.queueUnresolved".into()));
        }
        if !matches!(
            turn.state.as_str(),
            "completed" | "queued" | "running" | "stopping" | "waiting"
        ) {
            return Ok(Some("conversations.queueLastTurnFailed".into()));
        }
    }
    Ok(unfinished(c.id)
        .one(conn)
        .await?
        .filter(|row| row.state == "paused")
        .map(|row| row.reason))
}

pub(super) async fn blocks_send(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
) -> Result<bool> {
    if blocks_send_for_steer(conn, c.id).await? {
        return Ok(true);
    }
    Ok(unfinished(c.id).one(conn).await?.is_some() && pause_reason(conn, c).await?.is_none())
}

pub(super) async fn bump(tx: &DatabaseTransaction, id: i64) -> Result<()> {
    conversations::Entity::update_many()
        .col_expr(
            conversations::Column::Version,
            Expr::col(conversations::Column::Version).add(1),
        )
        .col_expr(
            conversations::Column::UpdatedAt,
            db::now_expr(tx.get_database_backend()),
        )
        .filter(conversations::Column::Id.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}

fn update_row(row: &rows::Model) -> sea_orm::UpdateMany<rows::Entity> {
    rows::Entity::update_many()
        .filter(rows::Column::Id.eq(row.id))
        .filter(rows::Column::Version.eq(row.version))
        .filter(rows::Column::State.eq(&row.state))
}

/// A state change and any linked send or steer must commit in the same transaction.
pub(super) async fn transition(
    tx: &DatabaseTransaction,
    row: &rows::Model,
    to: &str,
    reason: &str,
    turn: i64,
    steer: i64,
    actor: i64,
) -> Result<()> {
    if !allows_transition(&row.state, &row.reason, to) {
        return Err(conflict());
    }
    let mut changes = rows::ActiveModel {
        state: Set(to.into()),
        reason: Set(reason.into()),
        turn_id: Set(turn),
        steer_id: Set(
            if row.state == "paused" && row.reason == UNCONFIRMED && to != "steered" {
                0
            } else {
                steer
            },
        ),
        version: Set(row.version + 1),
        updated_by: Set(actor),
        ..Default::default()
    };
    if FINISHED.contains(&to) {
        changes.prompt = Set(String::new());
        changes.attachments = Set("[]".into());
    }
    if FINISHED.contains(&to) || to == "steering" {
        changes.editing_token = Set(String::new());
        changes.editing_until = Set(0);
    }
    let changed = update_row(row)
        .set(changes)
        .col_expr(
            rows::Column::UpdatedAt,
            db::now_expr(tx.get_database_backend()),
        )
        .exec(tx)
        .await?
        .rows_affected;
    if changed != 1 {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn pause(
    tx: &DatabaseTransaction,
    conversation: i64,
    archive: bool,
) -> Result<bool> {
    let reason = if archive {
        "conversations.archived"
    } else {
        STOPPED
    };
    let mut changed = false;
    for row in unfinished(conversation).all(tx).await? {
        match row.state.as_str() {
            "queued" => {
                transition(tx, &row, "paused", reason, row.turn_id, row.steer_id, 0).await?;
            }
            "steering" if row.reason != reason && (archive || row.reason.is_empty()) => {
                // A Runner may still confirm delivery. Remember the pause for a pending return.
                update_row(&row)
                    .col_expr(rows::Column::Reason, Expr::value(reason))
                    .exec(tx)
                    .await?;
            }
            "paused" if archive && row.reason == STOPPED => {
                // An archived row needs an explicit resume even after unarchiving.
                update_row(&row)
                    .col_expr(rows::Column::Reason, Expr::value(reason))
                    .exec(tx)
                    .await?;
            }
            _ => continue,
        }
        changed = true;
    }
    if changed {
        bump(tx, conversation).await?;
    }
    Ok(changed)
}

pub(super) async fn reconcile_steer(
    tx: &DatabaseTransaction,
    steer: &steers::Model,
    state: &str,
) -> Result<bool> {
    let mut candidates = unfinished(steer.conversation_id);
    if state == "delivered" && steer.state == UNCONFIRMED {
        candidates = candidates
            .filter(rows::Column::State.eq("paused"))
            .filter(rows::Column::Reason.eq(UNCONFIRMED));
    } else {
        candidates = candidates.filter(rows::Column::State.eq("steering"));
    }
    let Some(row) = candidates
        .all(tx)
        .await?
        .into_iter()
        .find(|row| row.steer_id == steer.id)
    else {
        return Ok(false);
    };
    let (to, reason, linked) = match state {
        "delivered" => ("steered", "", steer.id),
        "unconfirmed" => ("paused", UNCONFIRMED, steer.id),
        "failed" => ("paused", "conversations.queueRejected", 0),
        "returned" if row.reason.is_empty() => ("queued", "", 0),
        "returned" => ("paused", row.reason.as_str(), 0),
        _ => return Err(invalid()),
    };
    if matches!(state, "returned" | "failed")
        && steer.api_token_origin != 0
        && row.api_token_origin == 0
    {
        update_row(&row)
            .col_expr(rows::Column::ApiTokenOrigin, Expr::value(1_i64))
            .exec(tx)
            .await?;
    }
    transition(tx, &row, to, reason, steer.turn_id, linked, 0).await?;
    Ok(true)
}

pub(super) async fn delete_in(tx: &DatabaseTransaction, id: Id) -> Result<()> {
    rows::Entity::delete_many()
        .filter(rows::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}

pub(super) async fn references_file(
    tx: &DatabaseTransaction,
    id: Id,
    needle: &str,
) -> Result<bool> {
    Ok(unfinished(id.into())
        .filter(rows::Column::Attachments.contains(needle))
        .one(tx)
        .await?
        .is_some())
}

pub(super) async fn lift_stopped(tx: &DatabaseTransaction, conversation: i64) -> Result<()> {
    let stopped = unfinished(conversation)
        .filter(rows::Column::State.eq("paused"))
        .filter(rows::Column::Reason.eq(STOPPED))
        .all(tx)
        .await?;
    if !stopped.is_empty() {
        for row in stopped {
            transition(tx, &row, "queued", "", row.turn_id, row.steer_id, 0).await?;
        }
        bump(tx, conversation).await?;
    }
    Ok(())
}

async fn editing(conn: &impl ConnectionTrait, id: i64) -> Result<bool> {
    Ok(rows::Entity::find_by_id(id)
        .filter(Expr::col(rows::Column::EditingUntil).gt(db::now_expr(conn.get_database_backend())))
        .one(conn)
        .await?
        .is_some())
}

async fn worktree_wait(conn: &impl ConnectionTrait, id: i64) -> Result<Option<&'static str>> {
    let tree = match admission::current(conn, id, 0).await {
        Ok(Some(tree)) => tree,
        Ok(None) => return Ok(None),
        Err(e) if e.0 == StatusCode::CONFLICT => return Ok(Some(TREE_UNAVAILABLE)),
        Err(e) => return Err(e),
    };
    if worktrees::source(&tree)?["removing"] != false
        || matches!(tree.state.as_str(), "removed" | "orphaned")
    {
        return Ok(Some(TREE_UNAVAILABLE));
    }
    if admission::live(conn, &tree).await?.is_some() {
        return Ok(Some(TREE_BUSY));
    }
    Ok(matches!(tree.state.as_str(), "failed" | "recycled").then_some(TREE_UNAVAILABLE))
}

async fn options(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    c: &conversations::Model,
) -> Result<(String, i64)> {
    let agent = available(conn, scope, c.agent_id.into()).await?;
    let profile =
        crate::agents::model_profile(conn, scope.workspace_id, agent.model_profile_id.into())
            .await
            .map_err(|e| {
                if e.0 == StatusCode::NOT_FOUND {
                    rejected(OPTIONS)
                } else {
                    e
                }
            })?;
    if profile.state != "enabled" {
        return Err(rejected(OPTIONS));
    }
    Ok((approval::mode(&c.config)?, profile.revision_id))
}

fn check_options(row: &rows::Model, current: &(String, i64)) -> Result<()> {
    if row.approval_mode != current.0 || row.model_revision_id != current.1 {
        return Err(rejected(OPTIONS));
    }
    Ok(())
}

fn message(row: &rows::Model) -> Result<Send> {
    Ok(Send {
        draft_version: None,
        client_id: row.client_id.clone(),
        prompt: row.prompt.clone(),
        attachments: serde_json::from_str(&row.attachments)
            .map_err(crate::error::internal_fault)?,
        reply_to: (row.reply_to != 0).then(|| Id::from(row.reply_to)),
    })
}

fn validate(body: &Send, resources: &ResourcePolicy) -> Result<()> {
    check_message(&body.prompt, &body.client_id, &body.attachments)?;
    check_message_resources(&body.prompt, &body.attachments, resources)
}

async fn existing_turn(conn: &impl ConnectionTrait, id: i64, client: &str) -> Result<Option<i64>> {
    Ok(turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::ClientId.eq(client))
        .one(conn)
        .await?
        .map(|row| row.id))
}

fn receipt(row: &rows::Model) -> Value {
    json!({"id": Id::from(row.id), "state": row.state, "turn_id": Id::from(row.turn_id), "steer_id": Id::from(row.steer_id)})
}

fn with_result(mut view: Value, result: Value) -> Value {
    view["result"] = result;
    view
}

async fn view_queue(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    enabled: bool,
) -> Result<Value> {
    let reason = pause_reason(conn, c).await?;
    let paused = reason.is_some();
    let mut items = Vec::new();
    let rows = unfinished(c.id).all(conn).await?;
    let mode = approval::mode(&c.config)?;
    let live_revision = if rows.is_empty() {
        None
    } else if let Some(agent) = ai_agents::Entity::find_by_id(c.agent_id)
        .filter(ai_agents::Column::WorkspaceId.eq(c.workspace_id))
        .one(conn)
        .await?
    {
        use crate::entities::ai_model_profiles as profiles;
        profiles::Entity::find_by_id(agent.model_profile_id)
            .filter(profiles::Column::WorkspaceId.eq(c.workspace_id))
            .filter(profiles::Column::State.eq("enabled"))
            .one(conn)
            .await?
            .map(|profile| profile.revision_id)
    } else {
        None
    };
    let wait = if reason.is_none() && !rows.is_empty() {
        worktree_wait(conn, c.id).await?.filter(|r| *r == TREE_BUSY)
    } else {
        None
    };
    for row in rows {
        let attachments = message(&row)?
            .attachments
            .into_iter()
            .map(|a| json!({"name":a.name, "size":a.size}))
            .collect::<Vec<_>>();
        let is_editing = editing(conn, row.id).await?;
        let options_changed =
            row.approval_mode != mode || live_revision != Some(row.model_revision_id);
        let mut item = receipt(&row);
        item.as_object_mut().unwrap().extend([
            ("client_id".into(), json!(row.client_id)),
            ("prompt".into(), json!(row.prompt)),
            ("attachments".into(), json!(attachments)),
            ("reply_to".into(), json!(Id::from(row.reply_to))),
            ("position".into(), json!(row.position)),
            ("reason".into(), json!(row.reason)),
            ("version".into(), json!(row.version)),
            ("editing".into(), json!(is_editing)),
            ("approval_mode".into(), json!(row.approval_mode)),
            (
                "options_changed".into(),
                json!(options_changed || row.reason == OPTIONS),
            ),
        ]);
        items.push(item);
    }
    Ok(
        json!({"enabled":enabled,"limit":LIMIT,"paused":paused,"reason":reason.or_else(|| wait.map(str::to_owned)),
        "pause_version":c.version,"items":items}),
    )
}

async fn current_view(s: &AppState, scope: &Scope, id: Id, enabled: bool) -> Result<Value> {
    let c = owned(&s.db, scope, id).await?;
    view_queue(&s.db, &c, enabled).await
}

async fn get_queue(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    let c = owned(&s.db, &scope, id).await?;
    Ok(Json(view_queue(&s.db, &c, enabled(&s).await?).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enqueue {
    #[serde(default)]
    draft_version: Option<i64>,
    client_id: String,
    prompt: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    reply_to: Option<Id>,
    #[serde(default)]
    steer: bool,
}

async fn previous(conn: &impl ConnectionTrait, id: i64, client: &str) -> Result<Option<Value>> {
    let row = rows::Entity::find()
        .filter(rows::Column::ConversationId.eq(id))
        .filter(rows::Column::ClientId.eq(client))
        .one(conn)
        .await?;
    if let Some(row) = row {
        return Ok(Some(receipt(&row)));
    }
    Ok(existing_turn(conn, id, client)
        .await?
        .map(|turn| json!({"state":"sent","turn_id":Id::from(turn)})))
}

/// Absence is not a refusal: an original request may still be in flight.
pub(super) async fn send_receipt(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, client)): Path<(String, Id, String)>,
) -> Result<Json<Value>> {
    use crate::entities::ai_chat_messages as messages;
    scope.require("conversations.run")?;
    check_message("receipt", &client, &[])?;
    let room = find(&s.db, &scope, id).await?;
    let actor = i64::from(scope.user.id);
    let queued = rows::Entity::find()
        .filter(rows::Column::ConversationId.eq(room.id))
        .filter(rows::Column::CreatedBy.eq(actor))
        .filter(rows::Column::ClientId.eq(&client))
        .one(&s.db)
        .await?;
    let accepted = if let Some(row) = queued {
        Some(row.id)
    } else if let Some(row) = steers::Entity::find()
        .filter(steers::Column::ConversationId.eq(room.id))
        .filter(steers::Column::CreatedBy.eq(actor))
        .filter(steers::Column::ClientId.eq(&client))
        .one(&s.db)
        .await?
    {
        Some(row.id)
    } else if let Some(row) = messages::Entity::find()
        .filter(messages::Column::ConversationId.eq(room.id))
        .filter(messages::Column::OwnerId.eq(actor))
        .filter(messages::Column::Role.eq("user"))
        .filter(messages::Column::ClientId.eq(&client))
        .one(&s.db)
        .await?
    {
        Some(row.id)
    } else {
        turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(room.id))
            .filter(turns::Column::OwnerId.eq(actor))
            .filter(turns::Column::ClientId.eq(&client))
            .one(&s.db)
            .await?
            .map(|row| row.id)
    };
    Ok(Json(
        json!({ "id": accepted.map(Id::from), "client_id": client }),
    ))
}

async fn legacy_pending(conn: &impl ConnectionTrait, id: i64) -> Result<bool> {
    let linked = SqlQuery::select()
        .column(rows::Column::SteerId)
        .from(rows::Entity)
        .and_where(rows::Column::ConversationId.eq(id))
        .to_owned();
    Ok(steers::Entity::find()
        .filter(steers::Column::ConversationId.eq(id))
        .filter(steers::Column::State.is_in(["pending", "sending"]))
        .filter(steers::Column::Id.not_in_subquery(linked))
        .one(conn)
        .await?
        .is_some())
}

async fn running_steer(s: &AppState, c: &conversations::Model) -> Result<i64> {
    let turn = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(c.id))
        .filter(turns::Column::State.eq("running"))
        .order_by_desc(turns::Column::Id)
        .one(&s.db)
        .await?
        .ok_or_else(|| rejected("conversations.steerEnded"))?;
    if !runs::steerable(s, c, &turn).await {
        return Err(rejected("conversations.steerUnsupported"));
    }
    Ok(turn.id)
}

async fn add_steer(
    s: &AppState,
    tx: &DatabaseTransaction,
    c: &conversations::Model,
    row: &rows::Model,
    target: i64,
    actor: Id,
) -> Result<()> {
    if row.state != "queued" || row.reply_to != 0 || row.attachments != "[]" {
        return Err(rejected("conversations.queueSteerContent"));
    }
    let turn = turns::Entity::find_by_id(target)
        .filter(turns::Column::ConversationId.eq(c.id))
        .filter(turns::Column::OwnerId.eq(actor))
        .filter(turns::Column::State.eq("running"))
        .one(tx)
        .await?
        .ok_or_else(|| rejected("conversations.steerEnded"))?;
    Box::pin(admission::dispatch(tx, &turn)).await?;
    if steers::Entity::find()
        .filter(steers::Column::TurnId.eq(target))
        .count(tx)
        .await?
        >= super::steers::STEER_LIMIT
    {
        return Err(rejected("conversations.steerLimit"));
    }
    let steer = s.next_id()?;
    let now = super::steers::accepted_at(tx, target).await?;
    steers::Entity::insert(
        steers::Model {
            client_id: None,
            id: steer.into(),
            workspace_id: c.workspace_id,
            conversation_id: c.id,
            turn_id: target,
            text: row.prompt.clone(),
            state: "pending".into(),
            api_token_origin: i64::from(
                row.api_token_origin != 0 || crate::members::ownership::via_token(),
            ),
            created_at: now,
            created_by: actor.into(),
            updated_at: now,
            updated_by: actor.into(),
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    transition(tx, row, "steering", "", target, steer.into(), actor.into()).await?;
    Ok(())
}

async fn enqueue(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(input): Json<Enqueue>,
) -> Result<Json<Value>> {
    enqueue_message(s, scope, id, input, None).await
}

pub(super) async fn enqueue_proposal_feedback(
    s: AppState,
    scope: Scope,
    room: Id,
    card: Id,
    source: Id,
    prompt: String,
    client_id: String,
) -> Result<Json<Value>> {
    enqueue_message(
        s,
        scope,
        room,
        Enqueue {
            draft_version: None,
            client_id,
            prompt,
            attachments: vec![],
            reply_to: Some(source),
            steer: false,
        },
        Some(card),
    )
    .await
}

async fn enqueue_message(
    s: AppState,
    scope: Scope,
    id: Id,
    input: Enqueue,
    proposal: Option<Id>,
) -> Result<Json<Value>> {
    let before = owned(&s.db, &scope, id).await?;
    if !enabled(&s).await? {
        return Err(rejected("conversations.queueUnavailable"));
    }
    if let Some(result) = previous(&s.db, before.id, &input.client_id).await? {
        return Ok(Json(with_result(
            current_view(&s, &scope, id, true).await?,
            result,
        )));
    }
    if before.state == "archived" {
        return Err(rejected("conversations.archived"));
    }
    let mut body = Send {
        draft_version: None,
        client_id: input.client_id,
        prompt: input.prompt,
        attachments: input.attachments,
        reply_to: input.reply_to,
    };
    files::canonicalize(&s, &scope, id, &mut body.attachments).await?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    validate(&body, &resources)?;
    let target = if input.steer {
        Some(running_steer(&s, &before).await?)
    } else {
        None
    };
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = owned(&tx, &scope, id).await?;
    if let Some(card) = proposal {
        let source = super::actions::feedback_source(&tx, &scope, id, card).await?;
        if body.reply_to != Some(source.id.into()) {
            return Err(conflict());
        }
    }
    if let Some(result) = previous(&tx, c.id, &body.client_id).await? {
        tx.rollback().await?;
        return Ok(Json(with_result(
            current_view(&s, &scope, id, true).await?,
            result,
        )));
    }
    if c.state == "archived" {
        return Err(rejected("conversations.archived"));
    }
    let wait = worktree_wait(&tx, c.id).await?;
    let direct = target.is_none()
        && !has_active(&tx, id).await?
        && !blocks_send(&tx, &c).await?
        && !legacy_pending(&tx, c.id).await?
        && wait.is_none();
    if !direct && unfinished(c.id).count(&tx).await? >= LIMIT as u64 {
        return Err(rejected("conversations.queueLimit"));
    }
    let (approval_mode, model_revision_id) = options(&tx, &scope, &c).await?;
    interactions::parent(&tx, id, body.reply_to).await?;
    files::validate_refs(&tx, &scope, id, &body.attachments).await?;
    let tail = unfinished(c.id)
        .all(&tx)
        .await?
        .last()
        .map_or(0, |row| row.position);
    let now = db::now();
    let actor = i64::from(scope.user.id);
    let mut row = rows::Model {
        id: s.next_id()?.into(),
        workspace_id: c.workspace_id,
        conversation_id: c.id,
        client_id: body.client_id.clone(),
        api_token_origin: i64::from(crate::members::ownership::via_token()),
        position: tail.checked_add(1).ok_or_else(conflict)?,
        state: "queued".into(),
        reason: String::new(),
        prompt: body.prompt.clone(),
        attachments: serde_json::to_string(&body.attachments).unwrap(),
        approval_mode,
        model_revision_id,
        reply_to: body.reply_to.map_or(0, i64::from),
        turn_id: 0,
        steer_id: 0,
        editing_token: String::new(),
        editing_until: 0,
        version: 1,
        created_at: now,
        updated_at: now,
        created_by: actor,
        updated_by: actor,
    };
    if direct {
        Box::pin(recover_in(&tx, &scope, id)).await?;
        lift_stopped(&tx, c.id).await?;
        let sent = Box::pin(send_in(&s, &tx, &scope, id, body, &resources)).await?;
        row.state = "sent".into();
        row.turn_id = sent.message.into();
        row.prompt.clear();
        row.attachments = "[]".into();
    }
    rows::Entity::insert(row.clone().into_active_model())
        .exec(&tx)
        .await?;
    if let Some(target) = target {
        if c.config != before.config {
            return Err(conflict());
        }
        add_steer(&s, &tx, &c, &row, target, scope.user.id).await?;
        lift_stopped(&tx, c.id).await?;
        row = rows::Entity::find_by_id(row.id)
            .one(&tx)
            .await?
            .ok_or_else(conflict)?;
    } else if wait == Some(TREE_UNAVAILABLE) && !direct {
        transition(&tx, &row, "paused", TREE_UNAVAILABLE, 0, 0, 0).await?;
        row.state = "paused".into();
    }
    if !direct {
        bump(&tx, c.id).await?;
    }
    let cleared = drafts::clear(&tx, &scope, id, input.draft_version).await?;
    tx.commit().await?;
    s.wake_conversation(c.id, WakeKind::State).await;
    if row.state == "queued" {
        try_dispatch(&s, c.id).await;
    }
    let result = previous(&s.db, c.id, &row.client_id)
        .await?
        .unwrap_or_else(|| receipt(&row));
    let mut view = with_result(current_view(&s, &scope, id, true).await?, result);
    view["draft_version"] = json!(cleared);
    Ok(Json(view))
}

async fn selected(
    tx: &DatabaseTransaction,
    c: &conversations::Model,
    q: Id,
) -> Result<rows::Model> {
    rows::Entity::find_by_id(q)
        .filter(rows::Column::ConversationId.eq(c.id))
        .filter(rows::Column::WorkspaceId.eq(c.workspace_id))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)
}

fn changeable(row: &rows::Model) -> Result<()> {
    if matches!(row.state.as_str(), "queued" | "paused") {
        Ok(())
    } else {
        Err(conflict())
    }
}

fn check_version(row: &rows::Model, version: i64) -> Result<()> {
    if row.version == version {
        Ok(())
    } else {
        Err(conflict())
    }
}

async fn begin_write(
    s: &AppState,
    scope: &Scope,
    id: Id,
) -> Result<(DatabaseTransaction, conversations::Model)> {
    writable(s, scope, id).await?;
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let c = owned(&tx, scope, id).await?;
    if c.state == "archived" {
        return Err(rejected("conversations.archived"));
    }
    Ok((tx, c))
}

async fn finish(
    s: &AppState,
    tx: DatabaseTransaction,
    scope: &Scope,
    id: Id,
    changed: bool,
    dispatch: bool,
) -> Result<Value> {
    if changed {
        bump(&tx, id.into()).await?;
    }
    tx.commit().await?;
    if changed {
        s.wake_conversation(id.into(), WakeKind::State).await;
    }
    if dispatch {
        try_dispatch(s, id.into()).await;
    }
    current_view(s, scope, id, true).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Editing {
    token: String,
    #[serde(default)]
    takeover: bool,
}

fn check_token(token: &str) -> Result<()> {
    if !(16..=64).contains(&token.len()) || !token.bytes().all(|ch| ch.is_ascii_graphic()) {
        return Err(invalid());
    }
    Ok(())
}

async fn claim(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, q)): Path<(String, Id, Id)>,
    Json(body): Json<Editing>,
) -> Result<Json<Value>> {
    check_token(&body.token)?;
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let row = selected(&tx, &c, q).await?;
    changeable(&row)?;
    let live = editing(&tx, row.id).await?;
    let renewal = live && body.token == row.editing_token;
    if live && !renewal && !body.takeover {
        return Err(rejected("conversations.queueEditing"));
    }
    update_row(&row)
        .col_expr(rows::Column::EditingToken, Expr::value(body.token))
        .col_expr(
            rows::Column::EditingUntil,
            db::now_expr(tx.get_database_backend()).add(EDIT_MS),
        )
        .exec(&tx)
        .await?;
    let message = message(&row)?;
    let mut result = finish(&s, tx, &scope, id, !renewal, false).await?;
    let attachments = message
        .attachments
        .into_iter()
        .map(|a| json!({"name":a.name,"size":a.size,"file_id":a.file_id,"mime":a.mime}))
        .collect::<Vec<_>>();
    result["editing"] = json!({"id":q,"version":row.version,"prompt":message.prompt,
        "attachments":attachments,"reply_to":message.reply_to});
    Ok(Json(result))
}

async fn release(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, q)): Path<(String, Id, Id)>,
    Json(body): Json<Editing>,
) -> Result<Json<Value>> {
    check_token(&body.token)?;
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let row = selected(&tx, &c, q).await?;
    changeable(&row)?;
    if row.editing_token != body.token {
        return Err(conflict());
    }
    update_row(&row)
        .col_expr(rows::Column::EditingToken, Expr::value(""))
        .col_expr(rows::Column::EditingUntil, Expr::value(0_i64))
        .exec(&tx)
        .await?;
    Ok(Json(finish(&s, tx, &scope, id, true, false).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    version: i64,
    token: Option<String>,
    prompt: Option<String>,
    attachments: Option<Vec<Attachment>>,
    #[serde(default, deserialize_with = "edit_reply")]
    reply_to: Option<Option<Id>>,
    #[serde(default)]
    use_current_options: bool,
}

fn edit_reply<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Option<Id>>, D::Error> {
    Option::<Id>::deserialize(deserializer).map(Some)
}

async fn edit(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, q)): Path<(String, Id, Id)>,
    Json(mut body): Json<Edit>,
) -> Result<Json<Value>> {
    writable(&s, &scope, id).await?;
    if let Some(attachments) = &mut body.attachments {
        files::canonicalize(&s, &scope, id, attachments).await?;
    }
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let row = selected(&tx, &c, q).await?;
    changeable(&row)?;
    check_version(&row, body.version)?;
    let live = editing(&tx, row.id).await?;
    let mut changes = <rows::ActiveModel as Default>::default();
    if crate::members::ownership::via_token() {
        changes.api_token_origin = Set(1);
    }
    let content = body.prompt.is_some() || body.attachments.is_some() || body.reply_to.is_some();
    let mut changed = false;
    if body.use_current_options {
        if content || live && body.token.as_deref() != Some(row.editing_token.as_str()) {
            return Err(conflict());
        }
        let (mode, revision) = options(&tx, &scope, &c).await?;
        if row.approval_mode != mode || row.model_revision_id != revision {
            changes.approval_mode = Set(mode);
            changes.model_revision_id = Set(revision);
            changed = true;
        }
    } else {
        if !live || body.token.as_deref() != Some(row.editing_token.as_str()) {
            return Err(rejected("conversations.queueEditing"));
        }
        let mut message = message(&row)?;
        if let Some(prompt) = body.prompt {
            message.prompt = prompt;
        }
        if let Some(attachments) = body.attachments {
            message.attachments = attachments;
        }
        if let Some(parent) = body.reply_to {
            message.reply_to = parent.filter(|id| i64::from(*id) != 0);
        }
        validate(&message, &resources)?;
        interactions::parent(&tx, id, message.reply_to).await?;
        files::validate_refs(&tx, &scope, id, &message.attachments).await?;
        let attachments = serde_json::to_string(&message.attachments).unwrap();
        let reply = message.reply_to.map_or(0, i64::from);
        changed =
            message.prompt != row.prompt || attachments != row.attachments || reply != row.reply_to;
        changes.prompt = Set(message.prompt);
        changes.attachments = Set(attachments);
        changes.reply_to = Set(reply);
    }
    if changed {
        // A late receipt may only clear the unmodified card.
        if row.reason == UNCONFIRMED {
            changes.steer_id = Set(0);
        }
        changes.version = Set(row.version + 1);
        changes.updated_by = Set(scope.user.id.into());
        let mut update = update_row(&row);
        if !body.use_current_options {
            update = update.filter(
                Expr::col(rows::Column::EditingUntil).gt(db::now_expr(tx.get_database_backend())),
            );
        }
        let changed = update
            .set(changes)
            .col_expr(
                rows::Column::UpdatedAt,
                db::now_expr(tx.get_database_backend()),
            )
            .exec(&tx)
            .await?
            .rows_affected;
        if changed != 1 {
            return Err(conflict());
        }
    }
    Ok(Json(finish(&s, tx, &scope, id, changed, false).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    version: i64,
}

async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, q)): Path<(String, Id, Id)>,
    Json(body): Json<Version>,
) -> Result<Json<Value>> {
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let row = selected(&tx, &c, q).await?;
    check_version(&row, body.version)?;
    if editing(&tx, row.id).await? {
        return Err(rejected("conversations.queueEditing"));
    }
    transition(
        &tx,
        &row,
        "deleted",
        "",
        row.turn_id,
        row.steer_id,
        scope.user.id.into(),
    )
    .await?;
    Ok(Json(finish(&s, tx, &scope, id, true, false).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    was: Vec<Id>,
    order: Vec<Id>,
}

async fn positions(tx: &DatabaseTransaction, ids: &[Id]) -> Result<()> {
    for (position, id) in ids.iter().enumerate() {
        rows::Entity::update_many()
            .filter(rows::Column::Id.eq(*id))
            .col_expr(rows::Column::Position, Expr::value(position as i64 + 1))
            .exec(tx)
            .await?;
    }
    Ok(())
}

async fn order(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Order>,
) -> Result<Response> {
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let rows = unfinished(c.id).all(&tx).await?;
    let was: Vec<Id> = rows.iter().map(|row| row.id.into()).collect();
    let same_ids = body.order.len() == was.len()
        && body
            .order
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            == was.len()
        && body.order.iter().all(|id| was.contains(id));
    if body.was != was || !same_ids || rows.iter().any(|row| changeable(row).is_err()) {
        let mut view = view_queue(&tx, &c, true).await?;
        view["code"] = json!("conversations.changed");
        let mut response = (StatusCode::CONFLICT, Json(view)).into_response();
        response
            .extensions_mut()
            .insert(Message::new("conversations.changed"));
        return Ok(response);
    }
    let changed = body.order != was;
    if changed {
        positions(&tx, &body.order).await?;
    }
    Ok(Json(finish(&s, tx, &scope, id, changed, false).await?).into_response())
}

async fn refuse_options(
    s: &AppState,
    tx: DatabaseTransaction,
    row: &rows::Model,
    refusal: ApiError,
) -> Result<Json<Value>> {
    if error_key(&refusal) == OPTIONS && row.state == "queued" {
        transition(&tx, row, "paused", OPTIONS, row.turn_id, row.steer_id, 0).await?;
        bump(&tx, row.conversation_id).await?;
        tx.commit().await?;
        s.wake_conversation(row.conversation_id, WakeKind::State)
            .await;
    }
    Err(refusal)
}

async fn steer(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, q)): Path<(String, Id, Id)>,
    Json(body): Json<Version>,
) -> Result<Json<Value>> {
    let before = writable(&s, &scope, id).await?;
    let target = running_steer(&s, &before).await;
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let row = selected(&tx, &c, q).await?;
    check_version(&row, body.version)?;
    if editing(&tx, row.id).await? {
        return Err(rejected("conversations.queueEditing"));
    }
    if let Err(e) = options(&tx, &scope, &c)
        .await
        .and_then(|current| check_options(&row, &current))
    {
        return refuse_options(&s, tx, &row, e).await;
    }
    if before.config != c.config {
        return Err(conflict());
    }
    add_steer(&s, &tx, &c, &row, target?, scope.user.id).await?;
    Ok(Json(finish(&s, tx, &scope, id, true, false).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Merge {
    ids: Vec<Id>,
}

async fn merge(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Merge>,
) -> Result<Json<Value>> {
    writable(&s, &scope, id).await?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    let (tx, c) = begin_write(&s, &scope, id).await?;
    let rows = unfinished(c.id).all(&tx).await?;
    if rows.len() < 2 || !rows.iter().map(|row| Id::from(row.id)).eq(body.ids) {
        return Err(conflict());
    }
    let first = &rows[0];
    let mut merged = message(first)?;
    let current = options(&tx, &scope, &c).await?;
    for (index, row) in rows.iter().enumerate() {
        changeable(row)?;
        if row.reason == UNCONFIRMED
            || row.reply_to != first.reply_to
            || editing(&tx, row.id).await?
        {
            return Err(rejected("conversations.queueMergeUnavailable"));
        }
        check_options(row, &current)?;
        if index != 0 {
            merged.prompt.push_str("\n\n");
            merged.prompt.push_str(&row.prompt);
            merged.attachments.extend(message(row)?.attachments);
        }
    }
    validate(&merged, &resources)?;
    interactions::parent(&tx, id, merged.reply_to).await?;
    files::validate_refs(&tx, &scope, id, &merged.attachments).await?;
    let changed = update_row(first)
        .col_expr(rows::Column::Prompt, Expr::value(merged.prompt))
        .col_expr(
            rows::Column::ApiTokenOrigin,
            Expr::value(i64::from(
                crate::members::ownership::via_token()
                    || rows.iter().any(|row| row.api_token_origin != 0),
            )),
        )
        .col_expr(
            rows::Column::Attachments,
            Expr::value(serde_json::to_string(&merged.attachments).unwrap()),
        )
        .col_expr(rows::Column::Version, Expr::value(first.version + 1))
        .col_expr(
            rows::Column::UpdatedBy,
            Expr::value(i64::from(scope.user.id)),
        )
        .col_expr(
            rows::Column::UpdatedAt,
            db::now_expr(tx.get_database_backend()),
        )
        .exec(&tx)
        .await?
        .rows_affected;
    if changed != 1 {
        return Err(conflict());
    }
    for row in &rows[1..] {
        transition(
            &tx,
            row,
            "merged",
            "",
            row.turn_id,
            row.steer_id,
            scope.user.id.into(),
        )
        .await?;
    }
    Ok(Json(finish(&s, tx, &scope, id, true, true).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    id: Option<Id>,
    pause_version: i64,
}

async fn resume(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Resume>,
) -> Result<Json<Value>> {
    let c = writable(&s, &scope, id).await?;
    if c.version != body.pause_version {
        return Err(conflict());
    }
    let preflight = match body.id {
        Some(q) => unfinished(c.id).filter(rows::Column::Id.eq(q)),
        None => unfinished(c.id),
    }
    .one(&s.db)
    .await?
    .ok_or_else(conflict)?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    let mut message = message(&preflight)?;
    files::canonicalize(&s, &scope, id, &mut message.attachments).await?;
    validate(&message, &resources)?;
    let (tx, c) = begin_write(&s, &scope, id).await?;
    if c.version != body.pause_version {
        return Err(conflict());
    }
    let row = selected(&tx, &c, preflight.id.into()).await?;
    check_version(&row, preflight.version)?;
    changeable(&row)?;
    if editing(&tx, row.id).await? {
        return Err(rejected("conversations.queueEditing"));
    }
    if let Err(e) = options(&tx, &scope, &c)
        .await
        .and_then(|current| check_options(&row, &current))
    {
        return refuse_options(&s, tx, &row, e).await;
    }
    if let Some(reason) = worktree_wait(&tx, c.id).await? {
        return Err(rejected(reason));
    }
    let defer = has_active(&tx, id).await?
        || blocks_send_for_steer(&tx, c.id).await?
        || legacy_pending(&tx, c.id).await?;
    if !defer {
        Box::pin(recover_in(&tx, &scope, id)).await?;
    }
    lift_stopped(&tx, c.id).await?;
    let row = selected(&tx, &c, row.id.into()).await?;
    if defer {
        if row.state == "paused" {
            transition(
                &tx,
                &row,
                "queued",
                "",
                row.turn_id,
                row.steer_id,
                scope.user.id.into(),
            )
            .await?;
        }
        let mut ids = vec![Id::from(row.id)];
        ids.extend(
            unfinished(c.id)
                .all(&tx)
                .await?
                .into_iter()
                .filter(|other| other.id != row.id)
                .map(|other| Id::from(other.id)),
        );
        positions(&tx, &ids).await?;
    } else {
        let turn = match existing_turn(&tx, c.id, &row.client_id).await? {
            Some(turn) => turn,
            None => Box::pin(crate::members::ownership::with_token_origin(
                row.api_token_origin != 0,
                send_in(&s, &tx, &scope, id, message, &resources),
            ))
            .await?
            .message
            .into(),
        };
        transition(&tx, &row, "sent", "", turn, 0, scope.user.id.into()).await?;
    }
    Ok(Json(finish(&s, tx, &scope, id, true, true).await?))
}

async fn blocks_send_for_steer(conn: &impl ConnectionTrait, id: i64) -> Result<bool> {
    Ok(unfinished(id)
        .filter(rows::Column::State.eq("steering"))
        .one(conn)
        .await?
        .is_some())
}

async fn eligible_head(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
) -> Result<Option<rows::Model>> {
    if c.state != "active"
        || has_active(conn, c.id.into()).await?
        || groups::is_group(conn, c.id.into()).await?
        || pause_reason(conn, c).await?.is_some()
        || legacy_pending(conn, c.id).await?
    {
        return Ok(None);
    }
    let head = unfinished(c.id).one(conn).await?;
    if let Some(head) = head
        && head.state == "queued"
        && !editing(conn, head.id).await?
    {
        return Ok(Some(head));
    }
    Ok(None)
}

fn same_head(current: Option<&rows::Model>, expected: &rows::Model) -> bool {
    current.is_some_and(|row| row.id == expected.id && row.version == expected.version)
}

async fn prepare_dispatch(
    s: &AppState,
    c: &conversations::Model,
    head: &rows::Model,
) -> Result<(Send, ResourcePolicy)> {
    let scope = Scope::for_actor(s, c.workspace_id.into(), c.owner_id.into()).await?;
    scope.require("conversations.run")?;
    let mut message = message(head)?;
    files::canonicalize(s, &scope, c.id.into(), &mut message.attachments).await?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    validate(&message, &resources)?;
    Ok((message, resources))
}

pub(super) async fn dispatch(s: &AppState, conversation: i64) -> Result<()> {
    loop {
        let Some(c) = conversations::Entity::find_by_id(conversation)
            .one(&s.db)
            .await?
        else {
            return Ok(());
        };
        let Some(head) = eligible_head(&s.db, &c).await? else {
            return Ok(());
        };
        // Allow already-stored messages to drain while an older node is alive.
        // All pool and attachment I/O finishes before the workspace transaction.
        let _open = enabled(s).await?;
        let prepared = prepare_dispatch(s, &c, &head).await;
        let tx = crate::variables::transaction(s, c.workspace_id.into()).await?;
        let Some(current) = conversations::Entity::find_by_id(c.id).one(&tx).await? else {
            return Ok(());
        };
        if !same_head(eligible_head(&tx, &current).await?.as_ref(), &head) {
            tx.rollback().await?;
            continue;
        }
        let result = send_head(s, &tx, &current, &head, prepared).await;
        match result {
            Ok(()) => {
                tx.commit().await?;
                s.wake_conversation(c.id, WakeKind::State).await;
            }
            Err(e) => {
                tx.rollback().await?;
                if e.0.is_server_error() {
                    return Err(e);
                }
                if matches!(error_key(&e), "conversations.busy" | TREE_BUSY) {
                    return Ok(());
                }
                let tx = crate::variables::transaction(s, c.workspace_id.into()).await?;
                let Some(current) = conversations::Entity::find_by_id(c.id).one(&tx).await? else {
                    return Ok(());
                };
                if !same_head(eligible_head(&tx, &current).await?.as_ref(), &head) {
                    tx.rollback().await?;
                    continue;
                }
                let key = error_key(&e);
                let reason = if key.len() <= 64 {
                    key
                } else {
                    "conversations.queueRejected"
                };
                transition(&tx, &head, "paused", reason, head.turn_id, head.steer_id, 0).await?;
                bump(&tx, c.id).await?;
                tx.commit().await?;
                s.wake_conversation(c.id, WakeKind::State).await;
            }
        }
        return Ok(());
    }
}

async fn send_head(
    s: &AppState,
    tx: &DatabaseTransaction,
    c: &conversations::Model,
    head: &rows::Model,
    prepared: Result<(Send, ResourcePolicy)>,
) -> Result<()> {
    let existing = existing_turn(tx, c.id, &head.client_id).await?;
    let turn = if let Some(turn) = existing {
        bump(tx, c.id).await?;
        turn
    } else {
        let scope = Scope::for_actor_in(tx, c.workspace_id.into(), c.owner_id.into()).await?;
        scope.require("conversations.run")?;
        check_options(head, &options(tx, &scope, c).await?)?;
        if let Some(reason) = worktree_wait(tx, c.id).await? {
            return Err(rejected(reason));
        }
        let (message, resources) = prepared?;
        Box::pin(crate::members::ownership::with_token_origin(
            head.api_token_origin != 0,
            send_in(s, tx, &scope, c.id.into(), message, &resources),
        ))
        .await?
        .message
        .into()
    };
    transition(tx, head, "sent", "", turn, 0, 0).await
}

async fn try_dispatch(s: &AppState, id: i64) {
    if let Err(e) = Box::pin(dispatch(s, id)).await {
        tracing::warn!(
            conversation = id,
            status = e.0.as_u16(),
            "Cannot dispatch a queued message"
        );
    }
}

/// Called by conversation housekeeping after old steers have settled.
pub(super) async fn sweep(s: &AppState) -> Result<()> {
    rows::Entity::delete_many()
        .filter(rows::Column::State.is_in(FINISHED))
        .filter(
            Expr::col(rows::Column::UpdatedAt)
                .lte(db::now_expr(s.db.get_database_backend()).sub(RETAIN_MS)),
        )
        .exec(&s.db)
        .await?;
    rows::Entity::delete_many()
        .filter(Expr::cust("NOT EXISTS (SELECT 1 FROM ai_conversations c WHERE c.id = ai_chat_queue.conversation_id)"))
        .exec(&s.db).await?;
    let mut cursor = 0_i64;
    loop {
        let batch = conversations::Entity::find()
            .select_only().column(conversations::Column::Id)
            .filter(conversations::Column::Id.gt(cursor))
            .filter(conversations::Column::State.eq("active"))
            .filter(Expr::cust("EXISTS (SELECT 1 FROM ai_chat_queue q WHERE q.conversation_id = ai_conversations.id AND q.state = 'queued')"))
            .filter(Expr::cust("NOT EXISTS (SELECT 1 FROM ai_turns t WHERE t.conversation_id = ai_conversations.id AND t.state IN ('queued','running','stopping','waiting'))"))
            .filter(Expr::cust("COALESCE((SELECT t.state FROM ai_turns t WHERE t.conversation_id = ai_conversations.id AND t.purpose <> 'introduction' ORDER BY t.id DESC LIMIT 1), 'completed') = 'completed'"))
            .order_by_asc(conversations::Column::Id)
            .limit(200)
            .into_tuple::<i64>().all(&s.db).await?;
        for id in batch.iter().copied() {
            try_dispatch(s, id).await;
        }
        if batch.len() < 200 {
            return Ok(());
        }
        cursor = batch[batch.len() - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::admin;

    #[tokio::test]
    async fn p4_queue_and_direct_steer_clear_once_when_accepted() {
        use crate::entities::ai_chat_drafts as drafts_rows;
        let (_dir, s, id) = fixture().await;
        crate::hosts::runner::TEST_STEER_HOSTS
            .lock()
            .unwrap()
            .insert(1.into());
        let turn = already_running(&s, id).await;
        let _ = run::claim(&s, turn).await.unwrap().unwrap();

        let save = |version, text| {
            drafts::save(
                State(s.clone()),
                admin(1),
                path(id),
                payload(json!({"version":version,"body":{"prompt":text}})),
            )
        };
        let read = || drafts_rows::Entity::find_by_id((i64::from(id), 1)).one(&s.db);
        let enqueue_version = |version| {
            enqueue(
                State(s.clone()),
                admin(1),
                path(id),
                payload(json!({"client_id":"p4-queue","prompt":"queued","draft_version":version})),
            )
        };
        let steer_version = |version| {
            super::super::steers::create(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id, turn)),
                payload(json!({"client_id":"p4-steer","text":"steered","draft_version":version})),
            )
        };

        save(0, "queued").await.unwrap();
        let lookup = |client: &str| {
            send_receipt(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id, client.to_owned())),
            )
        };
        assert_eq!(lookup("p4-queue").await.unwrap().0["id"], Value::Null);
        let Json(first) = enqueue_version(1).await.unwrap();
        assert_eq!(
            lookup("p4-queue").await.unwrap().0["id"],
            first["result"]["id"]
        );
        assert_eq!(first["draft_version"], 2);
        save(2, "steered").await.unwrap();
        let Json(retry) = enqueue_version(3).await.unwrap();
        assert_eq!(first["result"]["id"], retry["result"]["id"]);
        assert_eq!(read().await.unwrap().unwrap().version, 3);

        let (_, Json(steered)) = steer_version(3).await.unwrap();
        assert_eq!(steered["state"], "pending");
        assert_eq!(steered["draft_version"], 4);
        assert_eq!(lookup("p4-steer").await.unwrap().0["id"], steered["id"]);
        assert_eq!(read().await.unwrap().unwrap().body, "{}");
        save(4, "new edit").await.unwrap();
        let (_, Json(retry)) = steer_version(5).await.unwrap();
        assert_eq!(steered["id"], retry["id"]);
        assert_eq!(read().await.unwrap().unwrap().version, 5);
    }

    async fn fixture() -> (tempfile::TempDir, AppState, Id) {
        let (dir, mut s, id) = super::super::tests::seeded().await;
        let mut sqlite = sea_orm::ConnectOptions::new(format!(
            "sqlite://{}?mode=rwc",
            dir.path().join("test.sqlite").display()
        ));
        sqlite.max_connections(1);
        std::sync::Arc::get_mut(&mut s).unwrap().db =
            sea_orm::Database::connect(sqlite).await.unwrap();
        crate::scheduler::nodes::tests::node(
            &s.db,
            1,
            // Nothing renews it here, and some loops take longer than a heartbeat lives.
            db::now() + 3_600_000,
            Some(json!({"conversation_queue":1})),
        )
        .await;
        (dir, s, id)
    }

    fn payload<T: serde::de::DeserializeOwned>(body: Value) -> Json<T> {
        Json(serde_json::from_value(body).unwrap())
    }

    fn path(id: Id) -> Path<(String, Id)> {
        Path(("w1".into(), id))
    }

    fn item_path(id: Id, q: Id) -> Path<(String, Id, Id)> {
        Path(("w1".into(), id, q))
    }

    async fn post_message(s: &AppState, id: Id, client: &str, prompt: &str) -> Result<Value> {
        let Json(value) = enqueue(
            State(s.clone()),
            admin(1),
            path(id),
            payload(json!({
                "client_id":client, "prompt":prompt,
            })),
        )
        .await?;
        Ok(value)
    }

    async fn already_running(s: &AppState, id: Id) -> Id {
        super::super::tests::sent(s, id, "first").await
    }

    async fn turn_state(s: &AppState, turn: Id, state: &str) {
        turns::Entity::update_many()
            .col_expr(turns::Column::State, Expr::value(state))
            .filter(turns::Column::Id.eq(turn))
            .exec(&s.db)
            .await
            .unwrap();
    }

    fn result_id(view: &Value) -> Id {
        serde_json::from_value(view["result"]["id"].clone()).unwrap()
    }

    #[tokio::test]
    async fn queued_api_token_origin_survives_dispatch() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        crate::members::ownership::with_token_origin(true, post_message(&s, id, "token", "queued"))
            .await
            .unwrap();
        let pending = unfinished(id.into()).one(&s.db).await.unwrap().unwrap();
        assert_eq!(pending.api_token_origin, 1);
        assert!(!crate::members::ownership::via_token());
        turn_state(&s, first, "completed").await;
        dispatch(&s, id.into()).await.unwrap();
        let turn = turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .filter(turns::Column::ClientId.eq("token"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(turn.api_token_origin, 1);
    }

    #[tokio::test]
    async fn q6_stop_after_completion_pauses_queue_and_keeps_created_turn() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        for client in ["second", "third", "fourth"] {
            post_message(&s, id, client, client).await.unwrap();
        }
        turn_state(&s, first, "completed").await;
        dispatch(&s, id.into()).await.unwrap();

        super::super::cancel(State(s.clone()), admin(1), Path(("w1".into(), id, first)))
            .await
            .unwrap();
        sweep(&s).await.unwrap();

        let pending = unfinished(id.into()).all(&s.db).await.unwrap();
        assert_eq!(pending.len(), 2);
        assert!(
            pending
                .iter()
                .all(|row| row.state == "paused" && row.reason == "stopped")
        );
        let history = turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .order_by_asc(turns::Column::Id)
            .all(&s.db)
            .await
            .unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].state, "completed");
        assert_eq!(history[1].state, "queued");
    }

    #[tokio::test]
    async fn q6_stop_races_dispatch() {
        let (_dir, s, id) = fixture().await;
        for round in 0..200 {
            s.ids.heartbeat(Instant::now());
            let turn = super::super::tests::sent(&s, id, &format!("running-{round}")).await;
            let first = format!("first-{round}");
            let next = format!("next-{round}");
            post_message(&s, id, &first, "first").await.unwrap();
            post_message(&s, id, &next, "next").await.unwrap();
            turn_state(&s, turn, "completed").await;
            let (stop, sent) = tokio::join!(
                super::super::cancel(State(s.clone()), admin(1), Path(("w1".into(), id, turn))),
                dispatch(&s, id.into()),
            );
            stop.unwrap();
            sent.unwrap();
            let pending = unfinished(id.into()).all(&s.db).await.unwrap();
            assert!(matches!(pending.len(), 1 | 2));
            assert!(
                pending
                    .iter()
                    .all(|row| row.state == "paused" && row.reason == STOPPED)
            );
            assert!(
                existing_turn(&s.db, id.into(), &next)
                    .await
                    .unwrap()
                    .is_none()
            );
            if let Some(created) = existing_turn(&s.db, id.into(), &first).await.unwrap() {
                assert_eq!(pending.len(), 1);
                turn_state(&s, created.into(), "completed").await;
            } else {
                assert_eq!(pending.len(), 2);
            }
            assert_eq!(
                turns::Entity::find_by_id(turn)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .unwrap()
                    .state,
                "completed"
            );
            rows::Entity::delete_many()
                .filter(rows::Column::State.eq("paused"))
                .exec(&s.db)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn q9_answer_has_priority_over_housekeeping() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let (row, _, owner) = run::claim(&s, first).await.unwrap().unwrap();
        post_message(&s, id, "waiting", "after the answer")
            .await
            .unwrap();
        super::super::questions::record(
            &s,
            &row,
            &owner,
            "ask",
            json!({
                "title":"Endpoint", "question":"Which endpoint?"
            }),
        )
        .await
        .unwrap();
        turn_state(&s, first, "completed").await;
        assert_eq!(
            current_view(&s, &admin(1), id, true).await.unwrap()["reason"],
            "conversations.queueUnresolved"
        );
        let (answer, sent) = tokio::join!(
            super::super::questions::answer(
                State(s.clone()),
                admin(1),
                Path(("w1".into(), id, first)),
                payload(json!({"request_id":"ask","action":"continue","answer":"/health"})),
            ),
            sweep(&s)
        );
        sent.unwrap();
        let Json(answer) = answer.unwrap();
        let turn: Id = serde_json::from_value(answer["id"].clone()).unwrap();
        assert!(
            existing_turn(&s.db, id.into(), "waiting")
                .await
                .unwrap()
                .is_none()
        );
        turn_state(&s, turn, "completed").await;
        sweep(&s).await.unwrap();
        assert!(
            existing_turn(&s.db, id.into(), "waiting")
                .await
                .unwrap()
                .is_some()
        );
    }

    async fn linked_steer(s: &AppState, id: Id, turn: Id, client: &str) -> rows::Model {
        let q = result_id(&post_message(s, id, client, client).await.unwrap());
        let tx = crate::variables::transaction(s, 1.into()).await.unwrap();
        let c = owned(&tx, &admin(1), id).await.unwrap();
        let row = selected(&tx, &c, q).await.unwrap();
        add_steer(s, &tx, &c, &row, turn.into(), 1.into())
            .await
            .unwrap();
        let row = selected(&tx, &c, q).await.unwrap();
        tx.commit().await.unwrap();
        row
    }

    #[tokio::test]
    async fn q8_stop_returns_pending_steer_to_its_original_position() {
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        let (running, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
        let q = linked_steer(&s, id, turn, "linked").await;
        post_message(&s, id, "next", "next").await.unwrap();
        super::super::cancel(State(s.clone()), admin(1), Path(("w1".into(), id, turn)))
            .await
            .unwrap();
        assert!(
            super::super::steers::take(&s, running.id, &owner, false)
                .await
                .unwrap()
                .is_empty()
        );
        run::finish(
            &s,
            &running,
            &owner,
            Some(ferry_protocol::agent::Outcome::Cancelled),
            "",
            true,
        )
        .await
        .unwrap();
        super::super::steers::settle(&s).await.unwrap();
        super::super::steers::delivered(&s, q.steer_id)
            .await
            .unwrap();
        let pending = unfinished(id.into()).all(&s.db).await.unwrap();
        assert_eq!(pending[0].id, q.id);
        assert_eq!(pending[0].position, q.position);
        assert!(
            pending
                .iter()
                .all(|row| row.state == "paused" && row.reason == STOPPED)
        );
        assert_eq!(
            steers::Entity::find_by_id(q.steer_id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "returned"
        );
        assert_eq!(find(&s.db, &admin(1), id).await.unwrap().state, "active");
    }

    #[tokio::test]
    async fn q19_late_receipt_only_clears_pristine_unconfirmed_card() {
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        let (running, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
        let pristine = linked_steer(&s, id, turn, "pristine").await;
        let edited = linked_steer(&s, id, turn, "edited").await;
        let handed = super::super::steers::take(&s, running.id, &owner, false)
            .await
            .unwrap();
        assert_eq!(handed.len(), 2);
        turn_state(&s, turn, "completed").await;
        super::super::steers::settle(&s).await.unwrap();
        let paused = unfinished(id.into()).all(&s.db).await.unwrap();
        assert!(
            paused
                .iter()
                .all(|row| row.state == "paused" && row.reason == UNCONFIRMED)
        );

        let token = "aaaaaaaaaaaaaaaa";
        claim(
            State(s.clone()),
            admin(1),
            item_path(id, edited.id.into()),
            payload(json!({"token":token})),
        )
        .await
        .unwrap();
        edit(
            State(s.clone()),
            admin(1),
            item_path(id, edited.id.into()),
            payload(json!({"version":paused[1].version,"token":token,"prompt":"changed"})),
        )
        .await
        .unwrap();

        for steer in [pristine.steer_id, edited.steer_id] {
            super::super::steers::delivered(&s, steer).await.unwrap();
            super::super::steers::delivered(&s, steer).await.unwrap();
        }
        let saved = rows::Entity::find_by_id(pristine.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, "steered");
        assert!(saved.prompt.is_empty());
        let pending = unfinished(id.into()).all(&s.db).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, edited.id);
        assert_eq!(pending[0].prompt, "changed");
        assert_eq!(pending[0].reason, UNCONFIRMED);
    }

    #[tokio::test]
    async fn q21_waiting_steers_are_taken_in_acceptance_order() {
        let (_dir, s, id) = fixture().await;
        crate::hosts::runner::TEST_STEER_HOSTS
            .lock()
            .unwrap()
            .insert(1.into());
        let turn = already_running(&s, id).await;
        let (running, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
        let (_, Json(old)) = super::super::steers::create(
            State(s.clone()),
            admin(1),
            Path(("w1".into(), id, turn)),
            payload(json!({"text":"older"})),
        )
        .await
        .unwrap();
        let older: Id = serde_json::from_value(old["id"].clone()).unwrap();
        let newer = result_id(&post_message(&s, id, "newer", "newer").await.unwrap());
        steer(
            State(s.clone()),
            admin(1),
            item_path(id, newer),
            Json(Version { version: 1 }),
        )
        .await
        .unwrap();
        let newer = rows::Entity::find_by_id(newer)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let taken = super::super::steers::take(&s, running.id, &owner, false)
            .await
            .unwrap();
        assert_eq!(
            taken,
            vec![
                (i64::from(older), String::from("older")),
                (newer.steer_id, String::from("newer"))
            ]
        );
    }

    #[tokio::test]
    async fn q11_queue_waits_for_worktree_operation_and_pauses_after_removal() {
        use crate::entities::{
            ai_chat_worktrees as trees, conversation_worktree_operations as ops,
        };
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        let q = result_id(&post_message(&s, id, "tree", "worktree only").await.unwrap());
        turn_state(&s, turn, "completed").await;
        let tree = worktrees::tests::protected(&s, id).await;
        admission::tree_idle(&s.db, &tree, false).await.unwrap();
        let operation = ops::Model {
            operation_id: s.next_id().unwrap().into(),
            workspace_id: 1,
            conversation_id: id.into(),
            actor_id: 1,
            request_id: "commit".into(),
            fingerprint: "commit".into(),
            active_slot: Some(1),
            state: "pending".into(),
            error_code: None,
            version: 1,
            lease_owner: None,
            lease_until: 0,
            worktree_id: tree.id,
            batch_index: 0,
            action: "commit".into(),
            intent_json: "{}".into(),
            result_json: None,
            created_at: db::now(),
            created_by: 1,
            updated_at: db::now(),
            updated_by: 1,
        };
        ops::Entity::insert(operation.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        sweep(&s).await.unwrap();
        let view = current_view(&s, &admin(1), id, true).await.unwrap();
        assert_eq!(view["paused"], false);
        assert_eq!(view["reason"], TREE_BUSY);
        assert_eq!(view["items"][0]["state"], "queued");
        let c = owned(&s.db, &admin(1), id).await.unwrap();
        assert!(blocks_send(&s.db, &c).await.unwrap());
        assert!(
            existing_turn(&s.db, id.into(), "tree")
                .await
                .unwrap()
                .is_none()
        );

        let mut finished = operation.into_active_model();
        finished.active_slot = Set(None);
        finished.state = Set("succeeded".into());
        finished.update(&s.db).await.unwrap();
        assert_eq!(worktree_wait(&s.db, id.into()).await.unwrap(), None);
        let head = eligible_head(&s.db, &c).await.unwrap().unwrap();
        assert_eq!(head.id, i64::from(q));
        admission::tree_idle(&s.db, &tree, false).await.unwrap();
        let mut removed = tree.into_active_model();
        removed.state = Set("removed".into());
        removed.current_slot = Set(None);
        removed.update(&s.db).await.unwrap();

        sweep(&s).await.unwrap();
        let row = rows::Entity::find_by_id(q)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, "paused");
        assert_eq!(row.reason, TREE_UNAVAILABLE);
        assert!(
            existing_turn(&s.db, id.into(), "tree")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(trees::Entity::find().count(&s.db).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn q19_manual_resend_races_late_receipt() {
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        let (running, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
        let row = linked_steer(&s, id, turn, "resend").await;
        assert_eq!(
            super::super::steers::take(&s, running.id, &owner, false)
                .await
                .unwrap()
                .len(),
            1
        );
        turn_state(&s, turn, "completed").await;
        super::super::steers::settle(&s).await.unwrap();
        let view = current_view(&s, &admin(1), id, true).await.unwrap();
        let (resumed, receipt) = tokio::join!(
            resume(
                State(s.clone()),
                admin(1),
                path(id),
                Json(Resume {
                    id: Some(row.id.into()),
                    pause_version: view["pause_version"].as_i64().unwrap(),
                })
            ),
            super::super::steers::delivered(&s, row.steer_id)
        );
        receipt.unwrap();
        assert_eq!(
            steers::Entity::find_by_id(row.steer_id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .state,
            "delivered"
        );
        let new_turn = existing_turn(&s.db, id.into(), "resend").await.unwrap();
        let saved = rows::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        match resumed {
            Ok(_) => {
                assert!(new_turn.is_some());
                assert_eq!(saved.state, "sent");
            }
            Err(e) => {
                assert_eq!(e.0, StatusCode::CONFLICT);
                assert!(new_turn.is_none());
                assert_eq!(saved.state, "steered");
            }
        }
    }

    #[tokio::test]
    async fn archive_requires_explicit_resume_and_delete_purges_rows() {
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        let q = result_id(
            &post_message(&s, id, "archive", "keep until deleted")
                .await
                .unwrap(),
        );
        turn_state(&s, turn, "completed").await;
        for state in ["archived", "active"] {
            let c = find(&s.db, &admin(1), id).await.unwrap();
            super::super::update(
                State(s.clone()),
                admin(1),
                path(id),
                Json(Update {
                    title: c.title,
                    state: state.into(),
                    version: c.version,
                }),
            )
            .await
            .unwrap();
        }
        sweep(&s).await.unwrap();
        let row = rows::Entity::find_by_id(q)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, "paused");
        assert_eq!(row.reason, "conversations.archived");
        super::super::remove(State(s.clone()), admin(1), path(id))
            .await
            .unwrap();
        assert!(
            rows::Entity::find_by_id(q)
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn q6_legacy_fallback_leaves_stopped_rows_paused() {
        let (_dir, s, id) = fixture().await;
        crate::hosts::runner::TEST_STEER_HOSTS
            .lock()
            .unwrap()
            .insert(1.into());
        let turn = already_running(&s, id).await;
        run::claim(&s, turn).await.unwrap().unwrap();
        super::super::steers::create(
            State(s.clone()),
            admin(1),
            Path(("w1".into(), id, turn)),
            payload(json!({"text":"legacy fallback"})),
        )
        .await
        .unwrap();
        let q = result_id(&post_message(&s, id, "stopped", "stopped").await.unwrap());
        turn_state(&s, turn, "completed").await;
        super::super::cancel(State(s.clone()), admin(1), Path(("w1".into(), id, turn)))
            .await
            .unwrap();
        super::super::steers::settle(&s).await.unwrap();
        let row = rows::Entity::find_by_id(q)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.reason, STOPPED);
        let fallback = turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .filter(turns::Column::State.eq("queued"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fallback.prompt, "legacy fallback");
    }

    #[tokio::test]
    async fn q6_failed_turn_blocks_queue_until_manual_resume() {
        for state in ["failed", "cancelled", "timed_out", "interrupted"] {
            let (_dir, s, id) = fixture().await;
            let turn = already_running(&s, id).await;
            for client in ["one", "two", "three"] {
                post_message(&s, id, client, client).await.unwrap();
            }
            turn_state(&s, turn, state).await;
            sweep(&s).await.unwrap();
            let view = current_view(&s, &admin(1), id, true).await.unwrap();
            assert_eq!(view["reason"], "conversations.queueLastTurnFailed");
            let Json(resumed) = resume(
                State(s.clone()),
                admin(1),
                path(id),
                Json(Resume {
                    id: None,
                    pause_version: view["pause_version"].as_i64().unwrap(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(resumed["items"].as_array().unwrap().len(), 2);
            let next = existing_turn(&s.db, id.into(), "one")
                .await
                .unwrap()
                .unwrap();
            turn_state(&s, next.into(), "completed").await;
            sweep(&s).await.unwrap();
            let next = existing_turn(&s.db, id.into(), "two")
                .await
                .unwrap()
                .unwrap();
            turn_state(&s, next.into(), state).await;
            sweep(&s).await.unwrap();
            assert!(
                existing_turn(&s.db, id.into(), "three")
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn q16_changed_model_revision_requires_explicit_acceptance() {
        use crate::entities::ai_model_profiles as profiles;
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let q = result_id(&post_message(&s, id, "model", "stored model").await.unwrap());
        let c = owned(&s.db, &admin(1), id).await.unwrap();
        let agent = ai_agents::Entity::find_by_id(c.agent_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let revision: i64 = s.next_id().unwrap().into();
        profiles::Entity::update_many()
            .filter(profiles::Column::Id.eq(agent.model_profile_id))
            .col_expr(profiles::Column::RevisionId, Expr::value(revision))
            .exec(&s.db)
            .await
            .unwrap();
        turn_state(&s, first, "completed").await;
        sweep(&s).await.unwrap();
        let view = current_view(&s, &admin(1), id, true).await.unwrap();
        assert_eq!(view["reason"], OPTIONS);
        assert!(
            existing_turn(&s.db, id.into(), "model")
                .await
                .unwrap()
                .is_none()
        );
        let Json(updated) = edit(
            State(s.clone()),
            admin(1),
            item_path(id, q),
            payload(json!({
                "version":view["items"][0]["version"],"use_current_options":true,
            })),
        )
        .await
        .unwrap();
        resume(
            State(s.clone()),
            admin(1),
            path(id),
            Json(Resume {
                id: Some(q),
                pause_version: updated["pause_version"].as_i64().unwrap(),
            }),
        )
        .await
        .unwrap();
        assert!(
            existing_turn(&s.db, id.into(), "model")
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(owned(&s.db, &admin(1), id).await.unwrap().config, c.config);
    }

    #[tokio::test]
    async fn q9_pending_approval_and_continuing_answer_block_dispatch() {
        for decision in [
            json!({"tool":"command","decision":null}),
            json!({"tool":"ferry_ask_user","resolved":"answered","continuing":true}),
        ] {
            let (_dir, s, id) = fixture().await;
            let turn = already_running(&s, id).await;
            post_message(&s, id, "waiting", "wait for the decision")
                .await
                .unwrap();
            turns::Entity::update_many()
                .filter(turns::Column::Id.eq(turn))
                .col_expr(turns::Column::State, Expr::value("completed"))
                .col_expr(
                    turns::Column::Decisions,
                    Expr::value(json!({"request":decision}).to_string()),
                )
                .exec(&s.db)
                .await
                .unwrap();
            sweep(&s).await.unwrap();
            let view = current_view(&s, &admin(1), id, true).await.unwrap();
            assert_eq!(view["reason"], "conversations.queueUnresolved");
            assert!(
                existing_turn(&s.db, id.into(), "waiting")
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn transition_matrix_matches_section_five() {
        let states = [
            "queued", "steering", "paused", "sent", "steered", "merged", "deleted", "unknown",
        ];
        for from in states {
            for to in states {
                for reason in ["", UNCONFIRMED] {
                    let expected = match from {
                        "queued" => {
                            ["sent", "steering", "paused", "merged", "deleted"].contains(&to)
                        }
                        "steering" => ["steered", "queued", "paused"].contains(&to),
                        "paused" => {
                            ["queued", "sent", "merged", "deleted"].contains(&to)
                                || (to == "steered" && reason == UNCONFIRMED)
                        }
                        _ => false,
                    };
                    assert_eq!(
                        allows_transition(from, reason, to),
                        expected,
                        "{from} {reason} -> {to}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn q1_concurrent_dispatch_and_q2_duplicate_receipts() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let legacy = post_message(&s, id, "first", "").await.unwrap();
        assert_eq!(legacy["result"]["turn_id"], json!(first));
        let queued = post_message(&s, id, "next", "original").await.unwrap();
        for _ in 0..10 {
            let retry = post_message(&s, id, "next", "other text").await.unwrap();
            assert_eq!(retry["result"], queued["result"]);
        }
        turn_state(&s, first, "completed").await;
        let (a, b, c) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                dispatch(&s, id.into()),
                dispatch(&s, id.into()),
                dispatch(&s, id.into())
            )
        })
        .await
        .unwrap();
        for result in [a, b, c] {
            result.unwrap();
        }
        let retry = post_message(&s, id, "next", "different again")
            .await
            .unwrap();
        assert_eq!(retry["result"]["id"], queued["result"]["id"]);
        assert_eq!(retry["result"]["state"], "sent");
        let turn = existing_turn(&s.db, id.into(), "next")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(retry["result"]["turn_id"], json!(Id::from(turn)));
        assert_eq!(
            turns::Entity::find()
                .filter(turns::Column::ConversationId.eq(id))
                .count(&s.db)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            crate::entities::ai_chat_messages::Entity::find()
                .filter(crate::entities::ai_chat_messages::Column::ConversationId.eq(id))
                .count(&s.db)
                .await
                .unwrap(),
            2
        );
        let row = rows::Entity::find_by_id(result_id(&queued))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.prompt.as_str(), row.attachments.as_str()), ("", "[]"));
        let deleted = result_id(&post_message(&s, id, "deleted", "remove me").await.unwrap());
        remove(
            State(s.clone()),
            admin(1),
            item_path(id, deleted),
            Json(Version { version: 1 }),
        )
        .await
        .unwrap();
        assert_eq!(
            post_message(&s, id, "deleted", "retry").await.unwrap()["result"]["state"],
            "deleted"
        );
    }

    #[tokio::test]
    async fn q3_claim_takeover_and_q5_order_versions() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let a = result_id(&post_message(&s, id, "a", "before").await.unwrap());
        let b = result_id(&post_message(&s, id, "b", "second").await.unwrap());
        let device_a = "aaaaaaaaaaaaaaaa";
        let device_b = "bbbbbbbbbbbbbbbb";
        let claim_for = |token: &str, takeover| {
            claim(
                State(s.clone()),
                admin(1),
                item_path(id, a),
                Json(Editing {
                    token: token.into(),
                    takeover,
                }),
            )
        };
        let Json(claimed) = claim_for(device_a, false).await.unwrap();
        for _ in 0..5 {
            let Json(renewed) = claim_for(device_a, false).await.unwrap();
            assert_eq!(renewed["pause_version"], claimed["pause_version"]);
        }
        assert!(claim_for(device_b, false).await.is_err());
        for (was, want, status) in [
            (vec![a, b], vec![b, a], StatusCode::OK),
            (vec![a, b], vec![a, b], StatusCode::CONFLICT),
            (vec![b, a], vec![a, b], StatusCode::OK),
        ] {
            assert_eq!(
                order(
                    State(s.clone()),
                    admin(1),
                    path(id),
                    Json(Order { was, order: want })
                )
                .await
                .unwrap()
                .status(),
                status
            );
        }
        let Json(taken) = claim_for(device_b, true).await.unwrap();
        assert_eq!(taken["editing"]["version"], 1);
        let save = |token: &str| {
            edit(
                State(s.clone()),
                admin(1),
                item_path(id, a),
                payload(json!({"version":1, "token":token, "prompt":"saved"})),
            )
        };
        assert!(save(device_a).await.is_err());
        save(device_b).await.unwrap();
        let retry = post_message(&s, id, "a", "before").await.unwrap();
        assert_eq!(result_id(&retry), a);
        assert_eq!(retry["items"][0]["prompt"], "saved");
        turn_state(&s, first, "completed").await;
        dispatch(&s, id.into()).await.unwrap();
        assert!(
            existing_turn(&s.db, id.into(), "a")
                .await
                .unwrap()
                .is_none()
        );
        rows::Entity::update_many()
            .col_expr(
                rows::Column::EditingUntil,
                db::now_expr(s.db.get_database_backend()).sub(1),
            )
            .filter(rows::Column::Id.eq(a))
            .exec(&s.db)
            .await
            .unwrap();
        dispatch(&s, id.into()).await.unwrap();
        let turn = existing_turn(&s.db, id.into(), "a").await.unwrap().unwrap();
        assert_eq!(
            turns::Entity::find_by_id(turn)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .prompt,
            "saved"
        );
    }

    #[tokio::test]
    async fn q4_claim_and_dispatch_are_serialized() {
        let (_dir, s, id) = fixture().await;
        for n in 0..200 {
            s.ids.heartbeat(Instant::now());
            let first = super::super::tests::sent(&s, id, &format!("first-{n}")).await;
            let client = format!("queued-{n}");
            let q = result_id(&post_message(&s, id, &client, "text").await.unwrap());
            turn_state(&s, first, "completed").await;
            let (claimed, sent) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    claim(
                        State(s.clone()),
                        admin(1),
                        item_path(id, q),
                        Json(Editing {
                            token: "aaaaaaaaaaaaaaaa".into(),
                            takeover: false
                        })
                    ),
                    dispatch(&s, id.into()),
                )
            })
            .await
            .unwrap();
            sent.unwrap();
            if claimed.is_ok() {
                assert!(
                    existing_turn(&s.db, id.into(), &client)
                        .await
                        .unwrap()
                        .is_none()
                );
                release(
                    State(s.clone()),
                    admin(1),
                    item_path(id, q),
                    Json(Editing {
                        token: "aaaaaaaaaaaaaaaa".into(),
                        takeover: false,
                    }),
                )
                .await
                .unwrap();
                dispatch(&s, id.into()).await.unwrap();
            } else {
                assert_eq!(claimed.unwrap_err().0, StatusCode::CONFLICT);
            }
            let sent = existing_turn(&s.db, id.into(), &client)
                .await
                .unwrap()
                .unwrap();
            turn_state(&s, sent.into(), "completed").await;
        }
    }

    #[tokio::test]
    async fn q5_dispatch_sends_the_head_left_by_the_committed_mutation() {
        let (_dir, s, id) = fixture().await;
        for action in ["order", "delete", "merge"] {
            for attempt in 0..200 {
                s.ids.heartbeat(Instant::now());
                let first =
                    super::super::tests::sent(&s, id, &format!("first-{action}-{attempt}")).await;
                let older = format!("a-{action}-{attempt}");
                let newer = format!("b-{action}-{attempt}");
                let a = result_id(&post_message(&s, id, &older, "a").await.unwrap());
                let b = result_id(&post_message(&s, id, &newer, "b").await.unwrap());
                turn_state(&s, first, "completed").await;
                let mutate = async {
                    match action {
                        "order" => order(
                            State(s.clone()),
                            admin(1),
                            path(id),
                            Json(Order {
                                was: vec![a, b],
                                order: vec![b, a],
                            }),
                        )
                        .await
                        .unwrap()
                        .status()
                        .is_success(),
                        "delete" => remove(
                            State(s.clone()),
                            admin(1),
                            item_path(id, a),
                            Json(Version { version: 1 }),
                        )
                        .await
                        .is_ok(),
                        _ => merge(
                            State(s.clone()),
                            admin(1),
                            path(id),
                            Json(Merge { ids: vec![a, b] }),
                        )
                        .await
                        .is_ok(),
                    }
                };
                let (changed, sent) = tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(mutate, dispatch(&s, id.into()))
                })
                .await
                .unwrap();
                sent.unwrap();
                let expected = if changed && action != "merge" {
                    &newer
                } else {
                    &older
                };
                let other = if expected == &older { &newer } else { &older };
                assert!(
                    existing_turn(&s.db, id.into(), other)
                        .await
                        .unwrap()
                        .is_none()
                );
                let sent = existing_turn(&s.db, id.into(), expected)
                    .await
                    .unwrap()
                    .unwrap();
                if changed && action == "merge" {
                    assert_eq!(
                        turns::Entity::find_by_id(sent)
                            .one(&s.db)
                            .await
                            .unwrap()
                            .unwrap()
                            .prompt,
                        "a\n\nb"
                    );
                }
                for row in unfinished(id.into()).all(&s.db).await.unwrap() {
                    remove(
                        State(s.clone()),
                        admin(1),
                        item_path(id, row.id.into()),
                        Json(Version {
                            version: row.version,
                        }),
                    )
                    .await
                    .unwrap();
                }
                turn_state(&s, sent.into(), "completed").await;
            }
        }
    }

    #[tokio::test]
    async fn q10_permission_is_checked_at_dispatch_and_owner_on_read() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let q = result_id(&post_message(&s, id, "revoked", "never sent").await.unwrap());
        let mut visitor = admin(1);
        visitor.user.id = 2.into();
        assert_eq!(
            get_queue(State(s.clone()), visitor.clone(), path(id))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            remove(
                State(s.clone()),
                visitor,
                item_path(id, q),
                Json(Version { version: 1 })
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::NOT_FOUND
        );
        use crate::entities::workspace_roles as roles;
        let mut permissions = admin(1).permissions;
        permissions.remove("conversations.run");
        roles::Entity::update_many()
            .filter(roles::Column::Id.eq(1))
            .col_expr(
                roles::Column::Permissions,
                Expr::value(serde_json::to_string(&permissions).unwrap()),
            )
            .exec(&s.db)
            .await
            .unwrap();
        turn_state(&s, first, "completed").await;
        dispatch(&s, id.into()).await.unwrap();
        assert!(
            existing_turn(&s.db, id.into(), "revoked")
                .await
                .unwrap()
                .is_none()
        );
        let row = rows::Entity::find_by_id(q)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, "paused");
        assert!(!row.reason.is_empty());
    }

    #[tokio::test]
    async fn q10_dispatch_rechecks_disabled_account_and_deleted_agent() {
        for delete_agent in [false, true] {
            let (_dir, s, id) = fixture().await;
            let first = already_running(&s, id).await;
            let q = result_id(
                &post_message(&s, id, "withdrawn", "never sent")
                    .await
                    .unwrap(),
            );
            if delete_agent {
                let c = owned(&s.db, &admin(1), id).await.unwrap();
                ai_agents::Entity::delete_by_id(c.agent_id)
                    .exec(&s.db)
                    .await
                    .unwrap();
            } else {
                use crate::entities::users;
                users::Entity::update_many()
                    .filter(users::Column::Id.eq(1))
                    .col_expr(users::Column::Active, Expr::value(0))
                    .exec(&s.db)
                    .await
                    .unwrap();
            }
            turn_state(&s, first, "completed").await;
            dispatch(&s, id.into()).await.unwrap();
            assert!(
                existing_turn(&s.db, id.into(), "withdrawn")
                    .await
                    .unwrap()
                    .is_none()
            );
            let row = rows::Entity::find_by_id(q)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.state, "paused");
            assert!(!row.reason.is_empty());
        }
    }

    #[tokio::test]
    async fn q13_limit_and_merge_are_checked_before_mutation() {
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        let a = result_id(&post_message(&s, id, "a", "first").await.unwrap());
        let Json(reply) = enqueue(
            State(s.clone()),
            admin(1),
            path(id),
            payload(json!({
                "client_id":"b","prompt":"second","reply_to":turn,
            })),
        )
        .await
        .unwrap();
        let b = result_id(&reply);
        assert!(
            merge(
                State(s.clone()),
                admin(1),
                path(id),
                Json(Merge { ids: vec![a, b] })
            )
            .await
            .is_err()
        );
        assert_eq!(unfinished(id.into()).count(&s.db).await.unwrap(), 2);
        remove(
            State(s.clone()),
            admin(1),
            item_path(id, b),
            Json(Version { version: 1 }),
        )
        .await
        .unwrap();
        let b = result_id(&post_message(&s, id, "c", "next").await.unwrap());
        let Json(merged) = merge(
            State(s.clone()),
            admin(1),
            path(id),
            Json(Merge { ids: vec![a, b] }),
        )
        .await
        .unwrap();
        assert_eq!(merged["items"][0]["prompt"], "first\n\nnext");
        assert_eq!(
            post_message(&s, id, "c", "duplicate").await.unwrap()["result"]["state"],
            "merged"
        );
        for i in 1..LIMIT {
            post_message(&s, id, &format!("extra-{i}"), "queued")
                .await
                .unwrap();
        }
        assert_eq!(
            error_key(
                &post_message(&s, id, "over", "queue full")
                    .await
                    .unwrap_err()
            ),
            "conversations.queueLimit"
        );
    }

    #[tokio::test]
    async fn q13_merge_preserves_attachment_order_and_rejects_an_oversized_result() {
        let (_dir, s, id) = fixture().await;
        already_running(&s, id).await;
        let mut ids = Vec::new();
        for (client, attachment) in [("a", "a.txt"), ("b", "b.txt")] {
            let Json(queued) = enqueue(State(s.clone()), admin(1), path(id), payload(json!({
                "client_id":client,"prompt":client.repeat(100),"attachments":[{"name":attachment,"text":"inline"}],
            }))).await.unwrap();
            ids.push(result_id(&queued));
        }
        use crate::entities::platform_state as platform;
        let resource_limit = |limit: Option<u64>| {
            platform::Entity::update_many()
                .col_expr(
                    platform::Column::ResourceConfig,
                    Expr::value(Some(json!({"agent_prompt_bytes":limit}).to_string())),
                )
                .exec(&s.db)
        };
        resource_limit(Some(200)).await.unwrap();
        let result = merge(
            State(s.clone()),
            admin(1),
            path(id),
            Json(Merge { ids: ids.clone() }),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(unfinished(id.into()).count(&s.db).await.unwrap(), 2);
        resource_limit(None).await.unwrap();
        let Json(merged) = merge(State(s.clone()), admin(1), path(id), Json(Merge { ids }))
            .await
            .unwrap();
        assert_eq!(
            merged["items"][0]["attachments"],
            json!([
                {"name":"a.txt","size":0}, {"name":"b.txt","size":0}
            ])
        );
    }

    #[tokio::test]
    async fn q16_options_guard_and_q20_stale_resume() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let queued = post_message(&s, id, "options", "check options")
            .await
            .unwrap();
        let q = result_id(&queued);
        let c = owned(&s.db, &admin(1), id).await.unwrap();
        let mut config: Value = serde_json::from_str(&c.config).unwrap();
        config["approval_mode"] = json!("yolo");
        conversations::Entity::update_many()
            .filter(conversations::Column::Id.eq(id))
            .col_expr(
                conversations::Column::Config,
                Expr::value(config.to_string()),
            )
            .exec(&s.db)
            .await
            .unwrap();
        turn_state(&s, first, "completed").await;
        dispatch(&s, id.into()).await.unwrap();
        let view = current_view(&s, &admin(1), id, true).await.unwrap();
        assert_eq!(view["reason"], OPTIONS);
        assert!(
            existing_turn(&s.db, id.into(), "options")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            resume(
                State(s.clone()),
                admin(1),
                path(id),
                Json(Resume {
                    id: Some(q),
                    pause_version: queued["pause_version"].as_i64().unwrap(),
                })
            )
            .await
            .is_err()
        );
        let Json(updated) = edit(
            State(s.clone()),
            admin(1),
            item_path(id, q),
            payload(json!({"version":view["items"][0]["version"], "use_current_options":true})),
        )
        .await
        .unwrap();
        let do_resume = resume(
            State(s.clone()),
            admin(1),
            path(id),
            Json(Resume {
                id: Some(q),
                pause_version: updated["pause_version"].as_i64().unwrap(),
            }),
        );
        tokio::time::timeout(Duration::from_secs(5), do_resume)
            .await
            .unwrap()
            .unwrap();
        assert!(
            existing_turn(&s.db, id.into(), "options")
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn q18_stopped_and_failed_are_bypassable_but_steering_is_not() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        let q = result_id(&post_message(&s, id, "rest", "waiting").await.unwrap());
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let c = owned(&tx, &admin(1), id).await.unwrap();
        assert!(blocks_send(&tx, &c).await.unwrap());
        let row = selected(&tx, &c, q).await.unwrap();
        transition(&tx, &row, "paused", STOPPED, 0, 0, 0)
            .await
            .unwrap();
        assert!(!blocks_send(&tx, &c).await.unwrap());
        lift_stopped(&tx, c.id).await.unwrap();
        assert!(blocks_send(&tx, &c).await.unwrap());
        tx.commit().await.unwrap();
        turn_state(&s, first, "failed").await;
        assert!(!blocks_send(&s.db, &c).await.unwrap());
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let row = selected(&tx, &c, q).await.unwrap();
        transition(&tx, &row, "steering", "", first.into(), 1, 0)
            .await
            .unwrap();
        assert!(blocks_send(&tx, &c).await.unwrap());
    }

    #[tokio::test]
    async fn q18_direct_send_recovers_interrupted_conversation_inside_the_transaction() {
        let (_dir, s, id) = fixture().await;
        let first = already_running(&s, id).await;
        post_message(&s, id, "queued", "saved").await.unwrap();
        turn_state(&s, first, "failed").await;
        conversations::Entity::update_many()
            .filter(conversations::Column::Id.eq(id))
            .col_expr(conversations::Column::State, Expr::value("interrupted"))
            .exec(&s.db)
            .await
            .unwrap();
        let mut limited = admin(1);
        limited.permissions.remove("conversations.update");
        let send = |scope| {
            enqueue(
                State(s.clone()),
                scope,
                path(id),
                payload(json!({
                    "client_id":"new","prompt":"recover and send",
                })),
            )
        };
        assert_eq!(send(limited).await.unwrap_err().0, StatusCode::FORBIDDEN);
        assert!(
            existing_turn(&s.db, id.into(), "new")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            owned(&s.db, &admin(1), id).await.unwrap().state,
            "interrupted"
        );
        let Json(sent) = send(admin(1)).await.unwrap();
        assert_eq!(sent["result"]["state"], "sent");
        assert_eq!(owned(&s.db, &admin(1), id).await.unwrap().state, "active");
    }

    #[tokio::test]
    async fn q21_option_refusal_leaves_waiting_steers_untouched() {
        let (_dir, s, id) = fixture().await;
        let turn = already_running(&s, id).await;
        turn_state(&s, turn, "running").await;
        let a = result_id(&post_message(&s, id, "older", "older steer").await.unwrap());
        let b = result_id(&post_message(&s, id, "newer", "newer steer").await.unwrap());
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let c = owned(&tx, &admin(1), id).await.unwrap();
        let row = selected(&tx, &c, a).await.unwrap();
        add_steer(&s, &tx, &c, &row, turn.into(), 1.into())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let pending = steers::Entity::find().one(&s.db).await.unwrap().unwrap();
        let mut config: Value = serde_json::from_str(&c.config).unwrap();
        config["approval_mode"] = json!("assisted");
        conversations::Entity::update_many()
            .filter(conversations::Column::Id.eq(id))
            .col_expr(
                conversations::Column::Config,
                Expr::value(config.to_string()),
            )
            .exec(&s.db)
            .await
            .unwrap();
        let error = steer(
            State(s.clone()),
            admin(1),
            item_path(id, b),
            Json(Version { version: 1 }),
        )
        .await
        .unwrap_err();
        assert_eq!(error_key(&error), OPTIONS);
        assert_eq!(
            steers::Entity::find().all(&s.db).await.unwrap(),
            vec![pending]
        );
        let view = current_view(&s, &admin(1), id, true).await.unwrap();
        let error = resume(
            State(s.clone()),
            admin(1),
            path(id),
            Json(Resume {
                id: Some(b),
                pause_version: view["pause_version"].as_i64().unwrap(),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(error_key(&error), OPTIONS);
        assert_eq!(steers::Entity::find().count(&s.db).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn gate_and_http_mount_keep_queue_available_to_its_owner() {
        use axum::{
            Extension,
            body::{Body, to_bytes},
            http::Request,
        };
        use tower_service::Service;
        let (_dir, s, id) = fixture().await;
        let mut app = super::super::routes()
            .layer(Extension(crate::platform_tools::DelegatedScope(admin(1))))
            .with_state(s.clone());
        let uri = format!("/1/conversations/{id}/queue");
        let request = || {
            Request::builder()
                .uri(uri.as_str())
                .body(Body::empty())
                .unwrap()
        };
        let response = app.call(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["enabled"],
            true
        );
        crate::scheduler::nodes::tests::node(&s.db, 2, db::now(), Some(json!({}))).await;
        let Json(view) = get_queue(State(s.clone()), admin(1), path(id))
            .await
            .unwrap();
        assert_eq!(view["enabled"], false);
        assert_eq!(
            error_key(&post_message(&s, id, "gate", "blocked").await.unwrap_err()),
            "conversations.queueUnavailable"
        );
        crate::entities::worker_ids::Entity::update_many()
            .col_expr(
                crate::entities::worker_ids::Column::HeartbeatAt,
                Expr::value(0_i64),
            )
            .filter(crate::entities::worker_ids::Column::WorkerId.eq(2))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(enabled(&s).await.unwrap());
    }

    #[tokio::test]
    async fn sweep_keeps_unfinished_rows_and_removes_expired_receipts() {
        let (_dir, s, id) = fixture().await;
        let schema = sea_orm_migration::SchemaManager::new(&s.db);
        for index in [
            "uq_ai_chat_queue_client",
            "idx_ai_chat_queue_order",
            "idx_ai_chat_queue_state",
        ] {
            assert!(schema.has_index("ai_chat_queue", index).await.unwrap());
        }
        let _turn = already_running(&s, id).await;
        let waiting = result_id(&post_message(&s, id, "waiting", "keep").await.unwrap());
        let recent = result_id(&post_message(&s, id, "recent", "delete").await.unwrap());
        let old = result_id(&post_message(&s, id, "old", "delete too").await.unwrap());
        for q in [recent, old] {
            remove(
                State(s.clone()),
                admin(1),
                item_path(id, q),
                Json(Version { version: 1 }),
            )
            .await
            .unwrap();
        }
        rows::Entity::update_many()
            .col_expr(
                rows::Column::UpdatedAt,
                db::now_expr(s.db.get_database_backend()).sub(RETAIN_MS + 1000),
            )
            .filter(rows::Column::Id.is_in([waiting, old]))
            .exec(&s.db)
            .await
            .unwrap();
        sweep(&s).await.unwrap();
        assert!(
            rows::Entity::find_by_id(old)
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
        for q in [waiting, recent] {
            assert!(
                rows::Entity::find_by_id(q)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[tokio::test]
    async fn q17_single_connection_handles_merge_resume_send_and_steer() {
        let (_dir, s, id) = fixture().await;
        for n in 0..100 {
            s.ids.heartbeat(Instant::now());
            let running = super::super::tests::sent(&s, id, &format!("running-{n}")).await;
            turn_state(&s, running, "running").await;
            let older = format!("older-{n}");
            let newer = format!("newer-{n}");
            let a = result_id(&post_message(&s, id, &older, "older").await.unwrap());
            let b = result_id(&post_message(&s, id, &newer, "newer").await.unwrap());
            let Json(merged) = tokio::time::timeout(
                Duration::from_secs(5),
                merge(
                    State(s.clone()),
                    admin(1),
                    path(id),
                    Json(Merge { ids: vec![a, b] }),
                ),
            )
            .await
            .unwrap()
            .unwrap();
            tokio::time::timeout(
                Duration::from_secs(5),
                resume(
                    State(s.clone()),
                    admin(1),
                    path(id),
                    Json(Resume {
                        id: Some(a),
                        pause_version: merged["pause_version"].as_i64().unwrap(),
                    }),
                ),
            )
            .await
            .unwrap()
            .unwrap();
            turn_state(&s, running, "completed").await;
            tokio::time::timeout(Duration::from_secs(5), dispatch(&s, id.into()))
                .await
                .unwrap()
                .unwrap();
            let next = existing_turn(&s.db, id.into(), &older)
                .await
                .unwrap()
                .unwrap();
            turn_state(&s, next.into(), "running").await;
            let q = result_id(
                &post_message(&s, id, &format!("steer-{n}"), "steer")
                    .await
                    .unwrap(),
            );
            // Drive the transactional half without requiring a live Runner.
            tokio::time::timeout(Duration::from_secs(5), async {
                let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
                let c = owned(&tx, &admin(1), id).await.unwrap();
                let row = selected(&tx, &c, q).await.unwrap();
                add_steer(&s, &tx, &c, &row, next, 1.into()).await.unwrap();
                let steering = selected(&tx, &c, q).await.unwrap();
                transition(
                    &tx,
                    &steering,
                    "steered",
                    "",
                    steering.turn_id,
                    steering.steer_id,
                    0,
                )
                .await
                .unwrap();
                steers::Entity::update_many()
                    .filter(steers::Column::Id.eq(steering.steer_id))
                    .col_expr(steers::Column::State, Expr::value("delivered"))
                    .exec(&tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            })
            .await
            .unwrap();
            let retry = post_message(&s, id, &format!("steer-{n}"), "retry")
                .await
                .unwrap();
            assert_eq!(retry["result"]["state"], "steered");
            turn_state(&s, next.into(), "completed").await;
        }
    }
}
