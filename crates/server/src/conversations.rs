//! Private conversations; HTTP owns authorization, the scheduler owns execution.
mod actions;
pub(crate) mod admission;
mod api;
mod appearance;
mod approval;
mod continuations;
mod drafts;
pub(crate) mod external;
pub(crate) mod files;
mod groups;
mod imports;
mod inbox;
mod interactions;
mod introductions;
pub(crate) mod messages;
mod native_goals;
mod placement;
mod questions;
mod queue;
mod relay;
mod reminders;
mod retries;
pub(crate) mod review_delivery;
mod room_agents;
pub(crate) mod run;
mod runs;
mod search;
mod shared;
mod steers;
#[cfg(test)]
mod steers_tests;
mod step_outputs;
#[cfg(test)]
mod tests;
pub(crate) mod threads;
pub(crate) mod worktrees;
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{
        ai_agents, ai_conversations as conversations, ai_events as events, ai_turns as turns,
    },
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::{AppState, WakeKind},
};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use futures::TryStreamExt;
pub(crate) use groups::{join, post_to_agent};
pub use run::scheduler;
pub(crate) use runs::waiting_kind;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
pub(crate) use worktrees::requires_recycle;
#[cfg(test)]
pub(crate) use worktrees::tests::waiting_fixture;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/inbox", get(inbox::list))
        .route("/{workspace}/conversations", get(list_route).post(create))
        .route("/{workspace}/native-sessions", get(imports::list))
        .route(
            "/{workspace}/conversations/{id}",
            get(detail).patch(update).delete(remove),
        )
        .route("/{workspace}/conversations/{id}/earlier", get(earlier))
        .route(
            "/{workspace}/conversations/{id}/message-search",
            get(message_search),
        )
        .route(
            "/{workspace}/conversations/{id}/draft",
            get(drafts::read).put(drafts::save),
        )
        .merge(worktrees::routes())
        .merge(files::routes())
        .merge(groups::routes())
        .merge(room_agents::routes())
        .merge(relay::routes())
        .merge(threads::routes())
        .merge(interactions::routes())
        .merge(actions::routes())
        .merge(reminders::routes())
        .merge(external::routes())
        .merge(shared::routes())
        .route(
            "/{workspace}/conversations/{id}/appearance",
            axum::routing::put(appearance::update),
        )
        .route(
            "/{workspace}/conversations/{id}/host-releases",
            post(placement::rebind),
        )
        .route("/{workspace}/conversations/{id}/events", get(history))
        .route(
            "/{workspace}/conversations/{id}/live",
            get(runs::live_route),
        )
        .route(
            "/{workspace}/conversations/{id}/changes",
            get(runs::changes),
        )
        .route("/{workspace}/conversations/{id}/runs", get(runs::runs))
        .route(
            "/{workspace}/conversations/{id}/events/{sequence}",
            get(event_detail),
        )
        .route(
            "/{workspace}/conversations/{id}/approval-mode",
            axum::routing::put(approval::update),
        )
        .route("/{workspace}/conversations/{id}/turns", post(send_human))
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/continuations",
            post(continuations::create),
        )
        .nest("/{workspace}/conversations/{id}/queue", queue::routes())
        .route(
            "/{workspace}/conversations/{id}/send-receipts/{client}",
            get(queue::send_receipt),
        )
        .merge(introductions::routes())
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/question-answers",
            post(questions::answer),
        )
        .route(
            "/{workspace}/conversations/{id}/cancellations",
            post(cancel_all),
        )
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/cancellations",
            post(cancel),
        )
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/retries",
            post(retries::manual),
        )
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/steers",
            post(steers::create),
        )
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/decisions",
            post(decide),
        )
        .route(
            "/{workspace}/conversations/{id}/turns/{turn}/decision-resolutions",
            post(resolve_decision),
        )
}
pub(super) fn error(status: StatusCode, key: &'static str) -> ApiError {
    ApiError::localized(status, Message::new(key))
}
fn invalid() -> ApiError {
    error(StatusCode::BAD_REQUEST, "conversations.invalid")
}
fn bad(key: &'static str) -> ApiError {
    error(StatusCode::BAD_REQUEST, key)
}
/// One message's text and attachments, each limit reported on its own.
pub(super) fn check_message(
    prompt: &str,
    client_id: &str,
    attachments: &[Attachment],
) -> Result<()> {
    if prompt.trim().is_empty() && attachments.is_empty() {
        return Err(bad("conversations.messageEmpty"));
    }
    if prompt.contains('\0') || attachments.iter().any(|a| a.text.contains('\0')) {
        return Err(bad("conversations.messageText"));
    }
    if client_id.is_empty() || client_id.len() > 128 || client_id.chars().any(char::is_control) {
        return Err(bad("conversations.clientInvalid"));
    }
    if let Some(a) = attachments
        .iter()
        .find(|a| a.name.is_empty() || a.name.len() > 255 || a.name.chars().any(char::is_control))
    {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("conversations.attachmentNameInvalid")
                .with("name", a.name.chars().take(64).collect::<String>()),
        ));
    }
    Ok(())
}
pub(super) fn check_message_resources(
    prompt: &str,
    attachments: &[Attachment],
    policy: &ferry_protocol::resources::ResourcePolicy,
) -> Result<()> {
    if !ferry_protocol::resources::allows(policy.file_count, attachments.len()) {
        return Err(bad("conversations.tooManyAttachments"));
    }
    let bytes = attachments.iter().fold(prompt.len(), |n, a| {
        n.saturating_add(a.text.len()).saturating_add(a.name.len())
    });
    if !ferry_protocol::resources::allows(policy.agent_prompt_bytes, bytes) {
        return Err(bad("conversations.messageTooLong"));
    }
    Ok(())
}
fn conflict() -> ApiError {
    error(StatusCode::CONFLICT, "conversations.changed")
}
pub(super) fn active(state: &str) -> bool {
    matches!(state, "queued" | "running" | "stopping")
}
pub(crate) async fn find(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<conversations::Model> {
    scope.require("conversations.read")?;
    let c = conversations::Entity::find_by_id(id)
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if c.owner_id != i64::from(scope.user.id) && !groups::member(conn, &c, scope.user.id).await? {
        return Err(ApiError::missing());
    }
    Ok(c)
}
/// Current titles for legacy audit entries, using the conversation list's visibility rules.
/// These are display hints, never historical snapshots or a bypass of room membership.
pub(crate) async fn audit_titles(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    ids: Vec<i64>,
) -> Result<HashMap<i64, String>> {
    if ids.is_empty() || scope.require("conversations.read").is_err() {
        return Ok(HashMap::new());
    }
    Ok(conversations::Entity::find()
        .select_only()
        .columns([conversations::Column::Id, conversations::Column::Title])
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(conversations::Column::Id.is_in(ids))
        .filter(groups::visible(scope))
        .into_tuple::<(i64, String)>()
        .all(conn)
        .await?
        .into_iter()
        .collect())
}
/// Conversations the caller reads (owner or member), for listing their files.
pub(crate) async fn readable_ids(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Vec<i64>> {
    if scope.require("conversations.read").is_err() {
        return Ok(Vec::new());
    }
    Ok(conversations::Entity::find()
        .select_only()
        .column(conversations::Column::Id)
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(groups::visible(scope))
        .into_tuple::<i64>()
        .all(conn)
        .await?)
}
/// Whether the caller already reads this conversation (owner or member).
pub(crate) async fn reads(conn: &impl ConnectionTrait, scope: &Scope, id: i64) -> Result<bool> {
    Ok(conversations::Entity::find_by_id(id)
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(groups::visible(scope))
        .count(conn)
        .await?
        > 0)
}
pub(crate) async fn available(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<ai_agents::Model> {
    let row = usable(conn, scope, id).await?;
    if row.state != "enabled" {
        return Err(error(StatusCode::CONFLICT, "conversations.agentDisabled"));
    }
    Ok(row)
}
// Disabling blocks admission; existing execution still checks grants and scope.
pub(super) async fn usable(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<ai_agents::Model> {
    scope.require("ai-agents.read")?;
    scope.require("ai-agents.use")?;
    let row = ai_agents::Entity::find_by_id(id)
        .filter(ai_agents::Column::WorkspaceId.eq(scope.workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if row.visibility != "workspace" && row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    Ok(row)
}
/// Conversation transport is local to the server; API never enters Runner protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) enum Runtime {
    Api,
    Cli(ferry_protocol::agent::Runtime),
}
impl Runtime {
    pub(crate) fn cli(self) -> Result<ferry_protocol::agent::Runtime> {
        match self {
            Self::Cli(runtime) => Ok(runtime),
            Self::Api => Err(invalid()),
        }
    }
}
impl TryFrom<String> for Runtime {
    type Error = String;
    fn try_from(value: String) -> std::result::Result<Self, String> {
        if value == "api" {
            Ok(Self::Api)
        } else {
            ferry_protocol::agent::Runtime::parse(&value)
                .map(Self::Cli)
                .ok_or_else(|| "Invalid conversation runtime".into())
        }
    }
}
impl From<Runtime> for String {
    fn from(runtime: Runtime) -> Self {
        match runtime {
            Runtime::Api => "api".into(),
            Runtime::Cli(cli) => serde_json::to_value(cli)
                .expect("runtime string")
                .as_str()
                .expect("runtime string")
                .into(),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Configuration {
    #[serde(default, skip_serializing_if = "is_zero_id")]
    pub introduction_turn_id: Id,
    #[serde(default = "approval::default_mode")]
    pub approval_mode: String,
    pub runtime: Runtime,
    pub cwd: String,
    pub host_id: Id,
    pub model: String,
    pub system_prompt: String,
    pub permission: ferry_protocol::agent::Permission,
    pub name: String,
    #[serde(default)]
    pub runner_key_hash: String,
    /// The host asked for when the conversation was created; 0 = automatic.
    #[serde(default, skip_serializing_if = "is_zero_id")]
    pub requested_host: Id,
    /// The directory was chosen (on the Agent or at creation), so the
    /// conversation never moves to another host by itself. Absent on
    /// conversations created before hosts were assigned at the first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_directory: Option<bool>,
    /// The host released by the user, not to be chosen again for the next turn.
    #[serde(default, skip_serializing_if = "is_zero_id")]
    pub previous_host: Id,
}
fn is_zero_id(id: &Id) -> bool {
    i64::from(*id) == 0
}
impl Configuration {
    pub(crate) fn authentication_usable(&self, authentication: &str) -> bool {
        // Only Codex and Claude expose a stable login-status command; the
        // others report unknown and fail at session start when signed out.
        authentication == "logged_in"
            || (authentication == "unknown"
                && !matches!(
                    self.runtime,
                    Runtime::Cli(
                        ferry_protocol::agent::Runtime::Codex
                            | ferry_protocol::agent::Runtime::Claude
                    )
                ))
    }
    fn for_conversation(a: &ai_agents::Model, body: &Create) -> Result<Self> {
        let mut config = Self::from_agent(a)?;
        if let Some(cwd) = &body.cwd {
            config.cwd = cwd.trim().to_owned();
        }
        if let Some(permission) = body.permission {
            config.permission = permission;
        }
        if (matches!(
            config.runtime,
            Runtime::Cli(ferry_protocol::agent::Runtime::Pi)
        ) && config.permission != ferry_protocol::agent::Permission::ReadOnly)
            || (matches!(
                config.runtime,
                Runtime::Cli(
                    ferry_protocol::agent::Runtime::Kimi | ferry_protocol::agent::Runtime::Grok
                )
            ) && config.permission == ferry_protocol::agent::Permission::ReadOnly)
        {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "conversations.cliPermissionUnsupported",
            ));
        }
        if config.cwd.len() > 4096 || config.cwd.contains('\0') {
            return Err(invalid());
        }
        if !config.cwd.is_empty() {
            crate::hosts::channel::check_path(&config.cwd)?;
        }
        // No host until the first message; the Agent's legacy pin is read then.
        config.host_id = Id::from(0);
        config.pinned_directory = Some(!config.cwd.is_empty());
        Ok(config)
    }
    pub(crate) fn from_agent(a: &ai_agents::Model) -> Result<Self> {
        Ok(Self {
            introduction_turn_id: Id::default(),
            approval_mode: approval::default_mode(),
            runtime: Runtime::try_from(a.runtime.clone()).map_err(|_| invalid())?,
            cwd: a.cwd.clone(),
            host_id: a.host_id.into(),
            model: a.model.clone(),
            system_prompt: a.system_prompt.clone(),
            permission: match a.permission.as_str() {
                "read_only" => ferry_protocol::agent::Permission::ReadOnly,
                "on_request" => ferry_protocol::agent::Permission::OnRequest,
                _ => return Err(invalid()),
            },
            name: a.name.clone(),
            runner_key_hash: String::new(),
            requested_host: Id::from(0),
            pinned_directory: None,
            previous_host: Id::from(0),
        })
    }
}
fn view(c: &conversations::Model) -> Value {
    let mut config = serde_json::from_str::<Value>(&c.config).unwrap_or(Value::Null);
    if let Some(object) = config.as_object_mut() {
        object.remove("runner_key_hash");
        object.remove("introduction_turn_id");
    }
    json!({"id":Id::from(c.id),"agent_id":Id::from(c.agent_id),"revision_id":Id::from(c.revision_id),"title":c.title,"state":c.state,
        "agent_name":serde_json::from_str::<Value>(&c.config).ok().and_then(|v|v["name"].as_str().map(str::to_owned)),
        "config":config,"binding":serde_json::from_str::<Value>(&c.binding).unwrap_or(Value::Null),
        "version":c.version,"created_at":c.created_at,"updated_at":c.updated_at})
}
/// Turns that belong with a page: started within its time span, triggered by
/// or replying to one of its messages, and (for the newest page) any turn not
/// yet finished, however old.
fn page_turns(
    c: &conversations::Model,
    page: &groups::Page,
    unfinished: bool,
) -> sea_orm::Select<turns::Entity> {
    use crate::entities::{ai_chat_messages as chat, ai_chat_turns as links};
    use sea_orm::{Condition, QueryTrait};
    let upper = page.before.unwrap_or(i64::MAX);
    let replies = chat::Entity::find()
        .select_only()
        .column(chat::Column::TurnId)
        .filter(chat::Column::ConversationId.eq(c.id))
        .filter(chat::Column::TurnId.is_not_null())
        .filter(chat::Column::Id.gte(page.floor))
        .filter(chat::Column::Id.lt(upper))
        .into_query();
    let triggered = links::Entity::find()
        .select_only()
        .column(links::Column::Id)
        .filter(links::Column::ConversationId.eq(c.id))
        .filter(links::Column::MessageId.gte(page.floor.max(1)))
        .filter(links::Column::MessageId.lt(upper))
        .into_query();
    let mut span = Condition::all().add(turns::Column::CreatedAt.gte(page.from_at));
    if let Some(until) = page.until_at {
        span = span.add(turns::Column::CreatedAt.lt(until));
    }
    let mut around = Condition::any()
        .add(span)
        .add(turns::Column::Id.in_subquery(replies))
        .add(turns::Column::Id.in_subquery(triggered));
    if unfinished {
        around = around.add(turns::Column::State.is_not_in([
            "completed",
            "cancelled",
            "failed",
            "interrupted",
            "timed_out",
        ]));
    }
    turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(c.id))
        .filter(around)
        .order_by_asc(turns::Column::Id)
}

// A quarter of the existing raw event-page allowance. Count the compact JSON
// response, including its envelope and the turns and decorations it carries.
const HISTORY_BYTES: usize = 1024 * 1024;

fn json_bytes(value: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut bytes = Count(0);
    serde_json::to_writer(&mut bytes, value).expect("a JSON value serializes");
    bytes.0
}

async fn history_snapshot(
    conn: &sea_orm::DatabaseConnection,
) -> Result<sea_orm::DatabaseTransaction> {
    use sea_orm::{AccessMode, DatabaseBackend, IsolationLevel, TransactionTrait};

    Ok(if conn.get_database_backend() == DatabaseBackend::Sqlite {
        conn.begin().await?
    } else {
        conn.begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?
    })
}

#[derive(Clone, Copy, PartialEq)]
enum HistoryView {
    Newest,
    Earlier,
    Shared,
}

async fn message_page(
    conn: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    c: &conversations::Model,
    value: &mut Value,
    before: Option<i64>,
    view: HistoryView,
    budget: usize,
) -> Result<()> {
    let candidates = groups::message_sizes(conn, c.id, before).await?;
    let until_at = groups::cursor_time(conn, c.id, before).await?;
    value["messages"] = json!([]);
    value["has_earlier"] = json!(false);
    if view != HistoryView::Shared {
        value["turns"] = json!([]);
    }
    interactions::decorate(conn, scope, c, value).await?;
    let base_bytes = json_bytes(value);
    let mut selected: Vec<Value> = Vec::new();
    let mut message_bytes = 0;
    let mut turn_views = HashMap::new();
    let mut selected_turns = Vec::new();
    let limit = candidates.len().min(groups::PAGE_SIZE as usize);

    loop {
        let start = selected.len();
        if start != 0 && base_bytes + message_bytes > budget {
            break;
        }
        let mut end = start;
        let mut raw_bytes = 0_usize;
        // A few small rows per query. An oversized raw row is read on its
        // own, so the lookahead never materializes a batch of giant messages.
        for candidate in candidates.iter().take(limit).skip(start).take(16) {
            raw_bytes = raw_bytes.saturating_add(candidate.bytes as usize);
            if end > start && raw_bytes > budget {
                break;
            }
            end += 1;
        }

        let mut batch = json!({});
        if end > start {
            let ids: Vec<_> = candidates[start..end].iter().map(|row| row.id).collect();
            groups::view_messages(conn, c, &mut batch, &ids).await?;
            interactions::decorate(conn, scope, c, &mut batch).await?;
            if view == HistoryView::Earlier
                && let Some(rows) = batch["messages"].as_array_mut()
            {
                search::attach_threads(conn, c.id, rows).await?;
            }
            if view == HistoryView::Newest {
                if value["threads"]
                    .as_array()
                    .is_some_and(|threads| !threads.is_empty())
                {
                    threads::detail(conn, c, &mut batch).await?;
                } else if let Some(rows) = batch["messages"].as_array_mut() {
                    for row in rows {
                        row["thread_id"] = Value::Null;
                    }
                }
            }
        }
        let mut messages = match batch["messages"].take() {
            Value::Array(messages) => messages,
            _ => Vec::new(),
        };
        let sizes: Vec<_> = messages.iter().map(json_bytes).collect();
        // Try the whole batch first. If it crosses the budget, the first
        // prefix that fits is the page's end. Only the returned ids advance
        // the cursor, including when a single message must travel on its own.
        let mut take = messages.len();
        loop {
            let count = start + take;
            if count == start && start != 0 {
                break;
            }
            let has_earlier = count < candidates.len();
            let bytes = message_bytes
                + sizes[..take].iter().sum::<usize>()
                + (if start == 0 {
                    take.saturating_sub(1)
                } else {
                    take
                });
            let total = base_bytes - usize::from(has_earlier) + bytes;
            let must_progress = count <= 1;
            if total <= budget || must_progress {
                let oldest = count.checked_sub(1).map(|last| &candidates[last]);
                let page = groups::Page {
                    floor: oldest.map_or(0, |row| row.id),
                    before,
                    from_at: if has_earlier {
                        oldest.map_or(0, |row| row.created_at)
                    } else {
                        0
                    },
                    until_at,
                };
                if view == HistoryView::Shared {
                    message_bytes = bytes;
                    selected.extend(messages.drain(..take));
                    break;
                }
                if let Some(ids) = page_turn_views(
                    conn,
                    c,
                    scope,
                    &page,
                    view == HistoryView::Newest,
                    budget.saturating_sub(total),
                    must_progress,
                    &mut turn_views,
                )
                .await?
                {
                    message_bytes = bytes;
                    selected.extend(messages.drain(..take));
                    selected_turns = ids;
                    break;
                }
            }
            take -= 1;
        }
        if selected.len() < end || selected.len() >= limit || start == selected.len() {
            break;
        }
    }

    value["has_earlier"] = json!(selected.len() < candidates.len());
    selected.reverse();
    value["messages"] = Value::Array(selected);
    if view != HistoryView::Shared {
        value["turns"] = Value::Array(
            selected_turns
                .into_iter()
                .filter_map(|id| turn_views.remove(&id).map(|(turn, _)| turn))
                .collect(),
        );
    }
    Ok(())
}

async fn page_turn_views(
    conn: &sea_orm::DatabaseTransaction,
    c: &conversations::Model,
    scope: &Scope,
    page: &groups::Page,
    newest: bool,
    budget: usize,
    must_progress: bool,
    views: &mut HashMap<i64, (Value, usize)>,
) -> Result<Option<Vec<i64>>> {
    let ids: Vec<i64> = page_turns(c, page, newest)
        .select_only()
        .column(turns::Column::Id)
        .into_tuple()
        .all(conn)
        .await?;
    let mut bytes = ids.len().saturating_sub(1)
        + ids
            .iter()
            .filter_map(|id| views.get(id))
            .map(|(_, size)| size)
            .sum::<usize>();
    if !must_progress && bytes > budget {
        return Ok(None);
    }
    for chunk in ids.chunks(8) {
        let missing: Vec<_> = chunk
            .iter()
            .copied()
            .filter(|id| !views.contains_key(id))
            .collect();
        if !missing.is_empty() {
            let mut stream = turns::Entity::find()
                .filter(turns::Column::Id.is_in(missing))
                .stream(conn)
                .await?;
            let mut pending = Vec::new();
            let mut pending_bytes = bytes;
            while let Some(row) = stream.try_next().await? {
                let turn = view_turn(&row);
                pending_bytes += json_bytes(&turn);
                pending.push((row.id, turn));
                if !must_progress && pending_bytes > budget {
                    break;
                }
            }
            drop(stream);
            let (ids, mut turns): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
            Box::pin(retries::decorate(conn, c, scope, &ids, &mut turns)).await?;
            let mut value = json!({"turns":turns});
            groups::link_turns(conn, c, &mut value).await?;
            if let Value::Array(turns) = value["turns"].take() {
                for (id, turn) in ids.into_iter().zip(turns) {
                    let size = json_bytes(&turn);
                    bytes += size;
                    views.insert(id, (turn, size));
                }
            }
        }
        if !must_progress && bytes > budget {
            return Ok(None);
        }
    }
    Ok(Some(ids))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    before: Option<String>,
}

/// Find visible messages, newest first. Pass next as before to continue.
async fn message_search(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>> {
    let c = find(&s.db, &scope, id).await?;
    search::page(&s.db, c.id, query).await.map(Json)
}

#[derive(Deserialize)]
struct EarlierQuery {
    before: Id,
}

/// The page of messages, and their turns, just before `before`.
async fn earlier(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(query): Query<EarlierQuery>,
) -> Result<Json<Value>> {
    let c = find(&s.db, &scope, id).await?;
    let conn = history_snapshot(&s.db).await?;
    let mut value = json!({});
    message_page(
        &conn,
        &scope,
        &c,
        &mut value,
        Some(query.before.into()),
        HistoryView::Earlier,
        HISTORY_BYTES,
    )
    .await?;
    conn.commit().await?;
    Ok(Json(value))
}

fn public_decisions(t: &turns::Model) -> Value {
    let mut decisions = serde_json::from_str::<Value>(&t.decisions).unwrap_or(json!({}));
    if let Some(items) = decisions.as_object_mut() {
        for item in items.values_mut() {
            if let Some(input) = item.get_mut("input").and_then(Value::as_object_mut) {
                input.remove("_sealed");
            }
        }
    }
    decisions
}

pub(super) fn view_turn(t: &turns::Model) -> Value {
    let decisions = public_decisions(t);
    // The message identity lets the page offer the matching action (e.g. another host).
    let mut error_message = crate::i18n::decode_stored(&t.error);
    let resets_at = error_message.as_ref().and_then(run::cli_failure_reset);
    if let Some(message) = error_message.as_mut().filter(|_| resets_at.is_some()) {
        message.key = "execution.cliFailed".into();
        message.params.remove("resets_at");
    }
    let locale = crate::i18n::current_locale();
    let (error_key, error) = match error_message.as_ref() {
        Some(message) => (Some(&message.key), crate::i18n::render(locale, message)),
        None => (None, crate::i18n::render_stored(locale, &t.error)),
    };
    let mut view = json!({"id":Id::from(t.id),"state":t.state,"prompt":t.prompt,"purpose":t.purpose,"introduction_id":Id::from(t.introduction_id),"introduction_locale":t.introduction_locale,"attachments":serde_json::from_str::<Value>(&t.attachments).unwrap_or(json!([])),
        "error":error,"error_key":error_key,"usage":serde_json::from_str::<Value>(&t.usage).ok().filter(|v|v.get("_sealed_text").is_none()).unwrap_or(Value::Null),"decisions":decisions,
        "owner_id":Id::from(t.owner_id),"created_at":t.created_at,"updated_at":t.updated_at});
    if let Some(at) = resets_at {
        view["error_reset_at"] = json!(at);
    }
    if continuations::native_session_missing(t) {
        view["can_continue_missing_session"] = json!(true);
    }
    view
}
/// How many items need the decision of this turn's owner: approvals still
/// waiting in an active turn, plus ones whose turn ended before a decision and
/// that the owner has not yet continued.
pub(super) fn pending_in(turn: &turns::Model) -> usize {
    let Ok(decisions) = serde_json::from_str::<Value>(&turn.decisions) else {
        return 0;
    };
    let running = turn.state == "running";
    decisions
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter(|item| {
            item["decision"].is_null()
                && if item["ended_undecided"] == true || !active(&turn.state) {
                    !item["resolved"].is_string()
                } else {
                    running
                }
        })
        .count()
}

// Prefer a running turn when several agents in one conversation have work.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum WorkStatus {
    Held,
    Waiting,
    Queued,
    Stopping,
    Running,
}

impl WorkStatus {
    fn from_turn(state: &str) -> Option<Self> {
        match state {
            "held" => Some(Self::Held),
            "waiting" => Some(Self::Waiting),
            "queued" => Some(Self::Queued),
            "stopping" => Some(Self::Stopping),
            "running" => Some(Self::Running),
            _ => None,
        }
    }
}

#[derive(Default)]
struct ListActivity {
    pending: usize,
    work_status: Option<WorkStatus>,
}

/// Work and pending items in conversations already visible to the viewer.
async fn list_activity(
    db: &impl ConnectionTrait,
    scope: &Scope,
    rows: &[conversations::Model],
) -> Result<HashMap<i64, ListActivity>> {
    let mut activity = HashMap::<i64, ListActivity>::new();
    if rows.is_empty() {
        return Ok(activity);
    }
    let turns = turns::Entity::find()
        .filter(turns::Column::ConversationId.is_in(rows.iter().map(|r| r.id)))
        .all(db)
        .await?;
    for turn in turns {
        let pending = pending_in(&turn);
        let work_status = WorkStatus::from_turn(&turn.state);
        if pending > 0 || work_status.is_some() {
            let row = activity.entry(turn.conversation_id).or_default();
            row.pending += pending;
            row.work_status = row.work_status.max(work_status);
        }
    }
    use crate::entities::ai_chat_actions as cards;
    let cards = cards::Entity::find()
        .select_only()
        .column(cards::Column::ConversationId)
        .filter(cards::Column::ConversationId.is_in(rows.iter().map(|row| row.id)))
        .filter(cards::Column::CreatedBy.eq(scope.user.id))
        .filter(cards::Column::State.eq("pending"))
        .into_tuple::<i64>()
        .all(db)
        .await?;
    for room in cards {
        activity.entry(room).or_default().pending += 1;
    }
    use crate::entities::ai_chat_reminders as reminders;
    let due = reminders::Entity::find()
        .select_only()
        .column(reminders::Column::ConversationId)
        .filter(reminders::Column::ConversationId.is_in(rows.iter().map(|row| row.id)))
        .filter(reminders::Column::CreatedBy.eq(scope.user.id))
        .filter(reminders::Column::State.eq("due"))
        .into_tuple::<i64>()
        .all(db)
        .await?;
    for room in due {
        activity.entry(room).or_default().pending += 1;
    }
    Ok(activity)
}

/// The list as every caller gets it; with `terminal_v=1` an entitled browser
/// session also sees its own terminal conversations.
async fn list_route(
    State(s): State<AppState>,
    scope: Scope,
    Query(mut raw): Query<HashMap<String, String>>,
    request: axum::extract::Request,
) -> Result<axum::response::Response> {
    scope.require("conversations.read")?;
    use crate::terminal_conversations::{self, api::Caller};
    use axum::extract::FromRequestParts;
    use axum::response::IntoResponse;
    let terminal = raw.get("terminal_v").is_some_and(|value| value == "1");
    if terminal {
        raw.remove("terminal_v");
    }
    let mut caller = None;
    let started = tokio::time::Instant::now();
    #[cfg(test)]
    let pause = request
        .extensions()
        .get::<terminal_conversations::list::PauseResponse>()
        .cloned();
    let enabled = terminal_conversations::enabled();
    #[cfg(test)]
    let enabled = enabled
        || request
            .extensions()
            .get::<terminal_conversations::list::EnableTest>()
            .is_some();
    if terminal && enabled {
        let (mut parts, _) = request.into_parts();
        caller = Caller::from_request_parts(&mut parts, &s)
            .await
            .ok()
            .filter(|caller| caller.read().is_ok());
    }
    let Some(caller) = caller else {
        return Ok(list_rows(&s.db, &scope, &raw, None).await?.into_response());
    };
    let deadline = started + terminal_conversations::stream::CHECK_LIFE;
    let response = tokio::time::timeout_at(deadline, async {
        let tx = history_snapshot(&s.db).await?;
        let Json(initial) = list_rows(&tx, &scope, &raw, Some(&caller)).await?;
        tx.commit().await?;
        let encoded = Json(initial.clone()).into_response();
        #[cfg(test)]
        if let Some(pause) = pause {
            pause.encoded.notify_one();
            pause.resume.notified().await;
        }
        // The second authorisation snapshot detects changes both on and off
        // the requested page. In particular, an off-page removal changes total.
        let tx = history_snapshot(&s.db).await?;
        let Json(current) = list_rows(&tx, &scope, &raw, Some(&caller)).await?;
        tx.commit().await?;
        let response = if current == initial {
            encoded
        } else {
            Json(current).into_response()
        };
        caller
            .recheck_list(&s, scope.workspace_id, scope.user.id)
            .await?;
        Ok::<_, crate::error::ApiError>(response)
    })
    .await
    .map_err(|_| crate::cluster::unavailable())??;
    if tokio::time::Instant::now() >= deadline {
        return Err(crate::cluster::unavailable());
    }
    Ok(response)
}

async fn list_rows(
    db: &impl ConnectionTrait,
    scope: &Scope,
    raw: &HashMap<String, String>,
    caller: Option<&crate::terminal_conversations::api::Caller>,
) -> Result<Json<Value>> {
    use crate::terminal_conversations;
    let spec = crate::resources::resource::Spec {
        search: &["title"],
        filters: &["state", "agent_id"],
        sortable: &["title", "created_at", "updated_at"],
        default_sort: "-updated_at",
    };
    let query = crate::resources::resource::ListQuery::parse(&spec, &raw)?;
    let ordinary = conversations::Entity::find().filter(groups::visible(&scope));
    let mut combined = None;
    let (rows, total) = if let Some(caller) = caller {
        let ordinary = ordinary
            .clone()
            .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id));
        let (entries, total) =
            terminal_conversations::list::page(db, caller, ordinary.clone(), &spec, &query).await?;
        let rows = ordinary
            .filter(
                conversations::Column::Id.is_in(
                    entries
                        .iter()
                        .filter(|entry| entry.kind == "chat")
                        .map(|entry| entry.id),
                ),
            )
            .all(db)
            .await?;
        combined = Some(entries);
        (rows, total)
    } else {
        crate::resources::resource::list::<conversations::Entity, conversations::Model>(
            db,
            &spec,
            ordinary,
            &scope.workspace_id,
            &query,
        )
        .await?
    };
    let grouped = crate::entities::ai_chat_members::Entity::find()
        .select_only()
        .column(crate::entities::ai_chat_members::Column::ConversationId)
        .filter(
            crate::entities::ai_chat_members::Column::ConversationId
                .is_in(rows.iter().map(|r| r.id)),
        )
        .distinct()
        .into_tuple::<i64>()
        .all(db)
        .await?;
    let counts = interactions::counts(db, scope, &rows).await?;
    let activity = list_activity(db, scope, &rows).await?;
    let last = last_messages(db, &rows).await?;
    use crate::entities::ai_chat_worktrees as trees;
    let protected = trees::Entity::find()
        .select_only()
        .column(trees::Column::ConversationId)
        .filter(trees::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(trees::Column::ConversationId.is_in(rows.iter().map(|r| r.id)))
        .distinct()
        .into_tuple::<i64>()
        .all(db)
        .await?;
    let mut items = rows
        .iter()
        .map(|r| {
            let mut value = view(r);
            if protected.contains(&r.id) {
                worktrees::redact(&mut value);
            }
            let (unread, mentions) = counts.get(&r.id).copied().unwrap_or_default();
            value["unread"] = json!(unread);
            value["mentions"] = json!(mentions);
            let activity = activity.get(&r.id);
            value["pending"] = json!(activity.map_or(0, |row| row.pending));
            if let Some(status) = activity.and_then(|row| row.work_status) {
                value["work_status"] = json!(status);
            }
            value["last_message"] = last.get(&r.id).cloned().unwrap_or(Value::Null);
            value["kind"] = json!(if grouped.contains(&r.id) {
                "group"
            } else {
                "private"
            });
            value
        })
        .collect::<Vec<_>>();
    if let Some(entries) = combined {
        let mut ordinary: HashMap<_, _> = rows.iter().map(|row| row.id).zip(items).collect();
        items = entries
            .into_iter()
            .filter_map(|entry| {
                if entry.kind == "terminal" {
                    Some(entry.terminal_summary())
                } else {
                    ordinary.remove(&entry.id)
                }
            })
            .collect();
    }
    Ok(Json(
        json!({"items":items,"total":total,"page":query.page,"page_size":query.page_size}),
    ))
}

#[cfg(test)]
async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("conversations.read")?;
    list_rows(&s.db, &scope, &raw, None).await
}
/// Each conversation's latest message for list previews, like messaging apps:
/// one line of text, who sent it and when. Platform notices are skipped.
async fn last_messages(
    conn: &impl ConnectionTrait,
    rows: &[conversations::Model],
) -> Result<std::collections::HashMap<i64, Value>> {
    use crate::entities::ai_chat_messages as chat;
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let latest: Vec<i64> = chat::Entity::find()
        .select_only()
        .column_as(chat::Column::Id.max(), "id")
        .filter(chat::Column::ConversationId.is_in(ids))
        .filter(chat::Column::Role.is_in(["user", "assistant", "relay"]))
        .filter(chat::Column::RetractedAt.is_null())
        .group_by(chat::Column::ConversationId)
        .into_tuple()
        .all(conn)
        .await?;
    let messages = chat::Entity::find()
        .filter(chat::Column::Id.is_in(latest))
        .all(conn)
        .await?;
    Ok(messages
        .into_iter()
        .map(|m| {
            let line: String = m.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut text: String = line.chars().take(120).collect();
            if text.len() < line.len() {
                text.push('…');
            }
            (
                m.conversation_id,
                json!({"text":text,"sender_name":m.sender_name,"role":m.role,
                "owner_id":Id::from(m.owner_id),"created_at":m.created_at}),
            )
        })
        .collect())
}
// Older clients may send unrelated extension fields. Only the reserved
// worktree field must go through the separate, strict creation endpoint.
fn reject_worktree<'de, D: serde::Deserializer<'de>>(_: D) -> std::result::Result<(), D::Error> {
    Err(serde::de::Error::custom("worktree"))
}
#[derive(Deserialize)]
pub struct Create {
    #[serde(default, rename = "worktree", deserialize_with = "reject_worktree")]
    _worktree: (),
    #[serde(default)]
    host_id: Option<Id>,
    #[serde(default)]
    agent_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    permission: Option<ferry_protocol::agent::Permission>,
    #[serde(default = "private_kind")]
    kind: String,
    #[serde(default)]
    member_ids: Vec<Id>,
    #[serde(default)]
    agent_ids: Vec<Id>,
    /// Continue this CLI session from the Agent's fixed host (private only).
    #[serde(default)]
    native_session_id: Option<String>,
    #[serde(default)]
    approval_mode: Option<String>,
    /// A group Agent's own approval mode; Agents left out use `approval_mode`.
    #[serde(default)]
    agent_modes: HashMap<Id, String>,
}
fn private_kind() -> String {
    "private".into()
}
async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.create")?;
    create_conversation(s, scope, body, None, None).await
}

/// A group room for a collaboration work item (design §5): the caller owns
/// it, `member_ids` join it, and `agent_ids` are its Agents (the first leads).
/// Same checks as creating it through the API.
pub(crate) async fn create_group_for(
    s: &AppState,
    scope: &Scope,
    title: String,
    agent_ids: Vec<Id>,
    member_ids: Vec<Id>,
) -> Result<Id> {
    scope.require("conversations.create")?;
    let body: Create = serde_json::from_value(json!({
        "kind": "group",
        "title": title,
        "agent_ids": agent_ids,
        "member_ids": member_ids,
    }))
    .map_err(|_| invalid())?;
    let (_, Json(created)) =
        create_conversation(s.clone(), scope.clone(), body, None, None).await?;
    serde_json::from_value(created["id"].clone()).map_err(|_| invalid())
}

/// A one-to-one conversation with an Agent, for tests elsewhere.
#[cfg(test)]
pub(crate) async fn create_private_for(s: &AppState, scope: &Scope, agent: Id) -> Result<Id> {
    let body: Create = serde_json::from_value(
        json!({"kind": "private", "agent_id": agent.to_string(), "title": "Direct"}),
    )
    .map_err(|_| invalid())?;
    let (_, Json(created)) =
        create_conversation(s.clone(), scope.clone(), body, None, None).await?;
    serde_json::from_value(created["id"].clone()).map_err(|_| invalid())
}

async fn create_conversation(
    s: AppState,
    scope: Scope,
    body: Create,
    action: Option<actions::Submission>,
    batch: Option<worktrees::Batch>,
) -> Result<(StatusCode, Json<Value>)> {
    if !["private", "group"].contains(&body.kind.as_str()) {
        return Err(bad("conversations.kindInvalid"));
    }
    if body.member_ids.len() > 100 {
        return Err(bad("conversations.tooManyMembers"));
    }
    if body.agent_ids.len() > 8 {
        return Err(bad("conversations.tooManyAgents"));
    }
    // Group participants are peers: the UI submits one list, without requiring
    // users to nominate a primary Agent. Retain the old explicit field for clients.
    let agent_id = if body.agent_id.trim().is_empty() && body.kind == "group" {
        body.agent_ids
            .first()
            .copied()
            .ok_or_else(|| bad("conversations.agentRequired"))?
    } else {
        Id::reference(&body.agent_id)?
    };
    if i64::from(agent_id) <= 0 {
        return Err(bad("conversations.agentRequired"));
    }
    let agent = available(&s.db, &scope, agent_id).await?;
    let session = body
        .native_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if session.is_some() && body.kind != "private" {
        return Err(bad("conversations.importPrivateOnly"));
    }
    let mut config = prepare_execution(&s, &scope, &agent, &body).await?;
    let imported = match session {
        Some(id) => Some(imports::prepare(&s, &scope, &agent, &mut config, id).await?),
        None => None,
    };
    let title = if !body.title.trim().is_empty() {
        body.title.trim().to_owned()
    } else if let Some(imported) = imported
        .as_ref()
        .filter(|i| !i.transcript.session.title.trim().is_empty())
    {
        imported
            .transcript
            .session
            .title
            .trim()
            .chars()
            .take(128)
            .collect()
    } else {
        agent.name.clone()
    };
    if title.len() > 256 || title.contains('\0') {
        return Err(bad("conversations.titleInvalid"));
    }
    let id = s.next_id()?;
    // Creating only creates: the host is chosen at each Agent's first message
    // (an imported session is already bound to the host it lives on).
    config.approval_mode = match body
        .approval_mode
        .as_deref()
        .filter(|mode| !mode.is_empty())
    {
        Some(mode) => {
            scope.require("conversations.update")?;
            approval::validate_mode(mode)?;
            mode.into()
        }
        None if batch.is_some() => approval::default_mode(),
        None => {
            crate::accounts::conversation_policy::Configuration::load(&s.db)
                .await?
                .default_approval_mode
        }
    };
    let extra = groups::prepare(&s, &scope, &body, &agent, &config).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    if let Some(batch) = &batch
        && let Some(old) = batch.check(&tx, &scope, &body).await?
    {
        return Ok((StatusCode::OK, Json(json!({"id":old}))));
    }
    let action = match action {
        Some(submission) => {
            let card = actions::find(&tx, &scope, submission.room, submission.card).await?;
            if card.result_conversation_id != 0 {
                return Ok((
                    StatusCode::OK,
                    Json(json!({"id":Id::from(card.result_conversation_id)})),
                ));
            }
            if card.state != "pending" {
                return Err(conflict());
            }
            Box::pin(admission::card(&tx, &card)).await?;
            if !actions::targets_match(&tx, &scope, &card).await? {
                actions::finish(&s, &tx, &scope, card, "expired", 0).await?;
                tx.commit().await?;
                return Err(conflict());
            }
            Some(card)
        }
        None => None,
    };
    if available(&tx, &scope, agent_id).await?.revision_id != agent.revision_id {
        return Err(conflict());
    }
    let now = db::now();
    conversations::Entity::insert(
        conversations::Model {
            id: id.into(),
            workspace_id: scope.workspace_id.into(),
            owner_id: scope.user.id.into(),
            agent_id: agent.id,
            revision_id: agent.revision_id,
            title: title.clone(),
            state: "active".into(),
            config: serde_json::to_string(&config).unwrap(),
            binding: match &imported {
                Some(imported) => {
                    serde_json::to_string(&imported.binding).map_err(|_| invalid())?
                }
                None => placement::UNBOUND.into(),
            },
            native_session_id: imported
                .as_ref()
                .map(|i| i.transcript.session.id.clone())
                .unwrap_or_default(),
            next_sequence: 0,
            version: 1,
            created_at: now,
            updated_at: now,
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    let targets = if extra.is_empty() {
        vec![(0, agent.id)]
    } else {
        extra.iter().map(|m| (m.id, m.agent_id)).collect()
    };
    groups::insert(&s, &tx, &scope, id, &body, extra).await?;
    if let Some(batch) = &batch {
        batch.insert(&s, &tx, &scope, id, targets).await?;
    }
    match &imported {
        // The session already has its history; no introduction is generated.
        Some(imported) => {
            let c = conversations::Entity::find_by_id(i64::from(id))
                .one(&tx)
                .await?
                .ok_or_else(ApiError::missing)?;
            imports::history(&s, &tx, &scope, &c, imported, &agent.name).await?;
        }
        None => introductions::created(&s, &tx, &scope, id).await?,
    }
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "create",
        "conversations",
        &id,
        if batch.is_some() {
            json!({"agent_id":agent_id})
        } else {
            json!({"name":title,"agent_id":agent_id})
        },
    )
    .await?;
    if let Some(card) = action {
        actions::finish(&s, &tx, &scope, card, "submitted", id.into()).await?;
    }
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id}))))
}

/// The frozen execution settings of a new conversation (or room Agent). No
/// Runner is contacted: a CLI model is all it needs.
async fn prepare_execution(
    s: &AppState,
    scope: &Scope,
    agent: &ai_agents::Model,
    body: &Create,
) -> Result<Configuration> {
    let resolved = crate::agents::resolve_model(&s.db, agent).await?;
    let mut config = Configuration::for_conversation(&resolved, body)?;
    if config.runtime == Runtime::Api {
        if body.host_id.is_some_and(|id| i64::from(id) != 0)
            || body.cwd.as_ref().is_some_and(|v| !v.trim().is_empty())
        {
            return Err(invalid());
        }
        return Ok(config);
    }
    if let Some(host) = body.host_id.filter(|id| i64::from(*id) != 0) {
        scope.require("hosts.update")?;
        crate::entities::hosts::Entity::find_by_id(host)
            .filter(crate::entities::hosts::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(
                crate::entities::hosts::Column::Connection
                    .is_in(crate::models::runner_connections().iter().copied()),
            )
            .one(&s.db)
            .await?
            .ok_or_else(ApiError::missing)?;
        config.requested_host = host;
    }
    // A fixed-host model's directory, unless the Agent or the request chose one.
    if config.cwd.is_empty()
        && let Some(fixed) = crate::models::fixed_host(&s.db, scope.workspace_id, agent).await?
        && !fixed.cwd.is_empty()
    {
        crate::hosts::channel::check_path(&fixed.cwd)?;
        config.cwd = fixed.cwd;
        config.pinned_directory = Some(true);
    }
    Ok(config)
}
async fn detail(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    let c = find(&s.db, &scope, id).await?;
    let mut value = view(&c);
    if Box::pin(admission::managed(&s.db, c.id)).await? {
        worktrees::redact(&mut value);
    }
    value["owner_id"] = json!(Id::from(c.owner_id));
    value["can_manage"] = json!(
        c.owner_id == i64::from(scope.user.id) && scope.require("conversations.update").is_ok()
    );
    value["viewer_id"] = json!(scope.user.id);
    value["host"] = placement::host_view(&s.db, &c.config, &c.binding).await?;
    value["action_cards"] = json!(actions::list(&s.db, &scope, id).await?);
    value["reminders"] = json!(reminders::list(&s.db, &scope, id).await?);
    let mut budget = HISTORY_BYTES;
    loop {
        let conn = history_snapshot(&s.db).await?;
        groups::detail(&conn, &c, &mut value).await?;
        message_page(
            &conn,
            &scope,
            &c,
            &mut value,
            None,
            HistoryView::Newest,
            budget,
        )
        .await?;
        conn.commit().await?;
        if !value["turns"]
            .as_array()
            .is_some_and(|turns| turns.iter().any(|turn| turn["purpose"] == "introduction"))
        {
            return Ok(Json(value));
        }

        // Introduction retry fields depend on separate chain state. Release
        // the history snapshot before invoking the existing decorator, and
        // budget for the extra fields if they pushed a multi-message page over.
        let undecorated = json_bytes(&value);
        introductions::decorate(&s, &scope, &c, &mut value).await?;
        let encoded = json_bytes(&value);
        if encoded <= HISTORY_BYTES
            || value["messages"]
                .as_array()
                .is_none_or(|messages| messages.len() <= 1)
        {
            return Ok(Json(value));
        }
        budget = budget
            .saturating_sub(encoded - HISTORY_BYTES)
            .min(undecorated - 1);
    }
}
#[derive(Deserialize)]
pub struct Update {
    title: String,
    state: String,
    version: i64,
}
async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Update>,
) -> Result<Json<Value>> {
    scope.require("conversations.update")?;
    if body.title.trim().is_empty() {
        return Err(bad("conversations.titleRequired"));
    }
    if body.title.len() > 256 || body.title.contains('\0') {
        return Err(bad("conversations.titleInvalid"));
    }
    if !["active", "archived", "interrupted"].contains(&body.state.as_str()) {
        return Err(bad("conversations.stateInvalid"));
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut c = find(&tx, &scope, id).await?;
    if c.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    if c.version != body.version {
        return Err(conflict());
    }
    if c.state != "interrupted" && body.state == "interrupted" {
        return Err(conflict());
    }
    prepare_change(&tx, &scope, &mut c, &body.state).await?;
    let archive_changed =
        c.state != body.state && (c.state == "archived" || body.state == "archived");
    let changes = crate::hosts::activity_changes(
        json!({"title":c.title,"state":c.state}),
        json!({"title":body.title.trim(),"state":body.state}),
    );
    c.title = body.title.trim().into();
    c.state = body.state.clone();
    c.version += 1;
    c.updated_at = db::now();
    c.into_active_model().reset_all().update(&tx).await?;
    if archive_changed && body.state == "archived" {
        queue::pause(&tx, id.into(), true).await?;
        let parked = turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(id))
            .filter(turns::Column::State.eq(retries::WAITING))
            .all(&tx)
            .await?;
        let mut ended = Vec::new();
        for row in parked {
            if let Some(turn) = apply_cancellation(&s, &tx, row).await? {
                ended.push(turn);
            }
        }
        if !ended.is_empty() {
            use crate::notifications::events::{Event, publish_in};
            publish_in(&s, &tx, Event::Ended(scope.workspace_id.into(), ended)).await?;
        }
    }
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "update",
        "conversations",
        &id,
        json!({"name":body.title.trim(),"state":body.state,"changes":changes}),
    )
    .await?;
    tx.commit().await?;
    if archive_changed {
        s.wake_conversation(id.into(), WakeKind::State).await;
    }
    Ok(Json(json!({"ok":true})))
}
async fn prepare_change(
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    c: &mut conversations::Model,
    state: &str,
) -> Result<()> {
    let id = Id::from(c.id);
    let managed = Box::pin(admission::managed(tx, c.id)).await?;
    if managed {
        let fresh = Scope::for_actor_in(tx, scope.workspace_id, scope.user.id).await?;
        fresh.require("conversations.update")?;
        if state != "archived" {
            Box::pin(admission::change(tx, c.id)).await?;
        }
        if c.state == "interrupted" && state == "active" {
            fresh.require("conversations.run")?;
        }
    }
    if !(managed && state == "archived") && has_active(tx, id).await? {
        return Err(error(StatusCode::CONFLICT, "conversations.busy"));
    }
    if c.state == "interrupted" && state == "active" {
        // Explicit recovery starts a fresh native session. Old attempts and
        // their uncertain effects remain recorded and are never replayed here.
        scope.require("conversations.run")?;
        c.native_session_id.clear();
    }
    Ok(())
}

pub(super) async fn recover_in(
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
) -> Result<()> {
    let mut c = find(tx, scope, id).await?;
    match c.state.as_str() {
        "active" => return Ok(()),
        "interrupted" => {}
        _ => return Err(error(StatusCode::CONFLICT, "conversations.archived")),
    }
    if c.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    scope.require("conversations.update")?;
    prepare_change(tx, scope, &mut c, "active").await?;
    c.state = "active".into();
    c.updated_at = db::now();
    c.version += 1;
    c.into_active_model().reset_all().update(tx).await?;
    Ok(())
}

async fn has_active(conn: &impl ConnectionTrait, id: Id) -> Result<bool> {
    Ok(turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::State.is_in(["queued", "running", "stopping", "waiting"]))
        .count(conn)
        .await?
        > 0)
}
pub(crate) async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("conversations.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    if c.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    if has_active(&tx, id).await? {
        return Err(error(StatusCode::CONFLICT, "conversations.busy"));
    }
    let managed = Box::pin(admission::managed(&tx, c.id)).await?;
    if managed {
        let fresh = Scope::for_actor_in(&tx, scope.workspace_id, scope.user.id).await?;
        fresh.require("conversations.update")?;
        find(&tx, &fresh, id).await?;
    }
    Box::pin(admission::delete(&tx, c.id)).await?;
    crate::collaboration::reviews::forget_conversation(&tx, scope.workspace_id, id).await?;
    queue::delete_in(&tx, id).await?;
    files::detach_all(&tx, scope.workspace_id, id).await?;
    crate::entities::ai_chat_api_sessions::Entity::delete_many()
        .filter(crate::entities::ai_chat_api_sessions::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(crate::entities::ai_chat_api_sessions::Column::ConversationId.eq(id))
        .exec(&tx)
        .await?;
    groups::delete(&tx, id).await?;
    use crate::entities::ai_worker_delegations as delegations;
    relay::clear_summaries(&tx, id).await?;
    delegations::Entity::delete_many()
        .filter(delegations::Column::ConversationId.eq(id))
        .exec(&tx)
        .await?;
    threads::delete(&tx, id).await?;
    interactions::delete(&tx, id).await?;
    actions::delete(&tx, id).await?;
    reminders::delete(&tx, id).await?;
    external::delete(&tx, id).await?;
    shared::delete(&tx, id).await?;
    step_outputs::delete_conversation(&tx, i64::from(id)).await?;
    native_goals::delete(&tx, &c).await?;
    events::Entity::delete_many()
        .filter(events::Column::ConversationId.eq(id))
        .exec(&tx)
        .await?;
    turns::Entity::delete_many()
        .filter(turns::Column::ConversationId.eq(id))
        .exec(&tx)
        .await?;
    conversations::Entity::delete_by_id(id).exec(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "delete",
        "conversations",
        &id,
        if managed {
            json!({})
        } else {
            json!({"name":c.title})
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    name: String,
    #[serde(default)]
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) file_id: Option<Id>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    mime: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    size: u64,
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    #[serde(default)]
    draft_version: Option<i64>,
    prompt: String,
    client_id: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    reply_to: Option<Id>,
}
async fn send(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Send>,
) -> Result<(StatusCode, Json<Value>)> {
    send_turn(s, scope, id, body, false).await
}

async fn send_human(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Send>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.run")?;
    scope.require("conversations.read")?;
    send_turn(
        s,
        scope,
        id,
        body,
        crate::platform_tools::current_agent().is_none(),
    )
    .await
}

async fn send_turn(
    s: AppState,
    scope: Scope,
    id: Id,
    mut body: Send,
    human: bool,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.run")?;
    find(&s.db, &scope, id).await?;
    if groups::is_group(&s.db, id).await? {
        return Err(invalid());
    }
    files::canonicalize(&s, &scope, id, &mut body.attachments).await?;
    check_message(&body.prompt, &body.client_id, &body.attachments)?;
    let resources = crate::accounts::resource_policy::load(&s.db).await?;
    check_message_resources(&body.prompt, &body.attachments, &resources)?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let draft_version = body.draft_version;
    let sent = send_in(&s, &tx, &scope, id, body, &resources).await?;
    let mut cleared = None;
    let status = if sent.created {
        cleared = drafts::clear(&tx, &scope, id, draft_version).await?;
        if human {
            queue::lift_stopped(&tx, id.into()).await?;
        }
        tx.commit().await?;
        s.wake_conversation(id.into(), WakeKind::State).await;
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(drafts::accepted(sent.message, cleared))))
}

pub(crate) struct Sent {
    pub(crate) created: bool,
    pub(crate) message: Id,
    pub(crate) turns: Vec<Id>,
}

/// Caller owns the workspace transaction and wakes the conversation after commit.
pub(super) async fn send_in(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
    body: Send,
    resources: &ferry_protocol::resources::ResourcePolicy,
) -> Result<Sent> {
    let mut c = find(tx, scope, id).await?;
    available(tx, scope, c.agent_id.into()).await?;
    interactions::parent(tx, id, body.reply_to).await?;
    files::validate_refs(tx, scope, id, &body.attachments).await?;
    let config: Configuration = serde_json::from_str(&c.config).map_err(|_| invalid())?;
    let prompt_bytes = body.attachments.iter().fold(
        config.system_prompt.len().saturating_add(body.prompt.len()),
        |bytes, item| {
            bytes
                .saturating_add(item.text.len())
                .saturating_add(item.name.len())
                .saturating_add(128)
        },
    );
    if !ferry_protocol::resources::allows(resources.agent_prompt_bytes, prompt_bytes) {
        return Err(bad("conversations.messageTooLongWithInstructions"));
    }
    if let Some(existing) = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::ClientId.eq(&body.client_id))
        .one(tx)
        .await?
    {
        let original = crate::entities::ai_chat_messages::Entity::find_by_id(existing.id)
            .one(tx)
            .await?;
        if existing.prompt != body.prompt
            || existing.attachments != serde_json::to_string(&body.attachments).unwrap()
            || original.and_then(|m| m.reply_to) != body.reply_to.map(i64::from)
        {
            return Err(conflict());
        }
        return Ok(Sent {
            created: false,
            message: Id::from(existing.id),
            turns: vec![],
        });
    }
    if c.state != "active" {
        return Err(error(StatusCode::CONFLICT, "conversations.archived"));
    }
    let pending = Box::pin(admission::enqueue(tx, c.id, 0)).await?;
    if Box::pin(admission::managed(tx, c.id)).await? {
        Box::pin(admission::sender(
            tx,
            c.workspace_id,
            c.id,
            scope.user.id.into(),
        ))
        .await?;
    }
    if pending {
        Box::pin(admission::idle(tx, c.id, 0, true)).await?;
    } else if has_active(tx, id).await? {
        return Err(error(StatusCode::CONFLICT, "conversations.busy"));
    }
    Box::pin(retries::supersede(tx, c.id, scope.user.id, None)).await?;
    let turn = s.next_id()?;
    let now = db::now();
    let row = turns::Model {
        purpose: "message".into(),
        introduction_id: 0,
        introduction_locale: String::new(),
        id: turn.into(),
        workspace_id: scope.workspace_id.into(),
        conversation_id: id.into(),
        owner_id: scope.user.id.into(),
        state: "queued".into(),
        lease_owner: String::new(),
        expires_at: 0,
        version: 1,
        client_id: body.client_id,
        prompt: body.prompt,
        attachments: serde_json::to_string(&body.attachments).unwrap(),
        native_session_id: c.native_session_id.clone(),
        candidate_session: String::new(),
        error: String::new(),
        api_token_origin: i64::from(crate::members::ownership::via_token()),
        usage: "null".into(),
        decisions: "{}".into(),
        created_at: now,
        updated_at: now,
    };
    messages::insert_private(tx, &row).await?;
    if let Some(parent) = body.reply_to {
        use crate::entities::ai_chat_messages as chat;
        chat::Entity::update_many()
            .col_expr(
                chat::Column::ReplyTo,
                sea_orm::sea_query::Expr::value(i64::from(parent)),
            )
            .filter(chat::Column::Id.eq(turn))
            .exec(tx)
            .await?;
    }
    turns::Entity::insert(row.into_active_model())
        .exec(tx)
        .await?;
    c.updated_at = now;
    c.version += 1;
    c.into_active_model().reset_all().update(tx).await?;
    crate::hosts::activity_in(
        s,
        tx,
        scope,
        "run",
        "conversations",
        &id,
        json!({"turn_id":turn}),
    )
    .await?;
    Ok(Sent {
        created: true,
        message: turn,
        turns: vec![turn],
    })
}
#[derive(Deserialize)]
pub struct Cursor {
    #[serde(default)]
    after: i64,
}
async fn history(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(cursor): Query<Cursor>,
) -> Result<Json<Value>> {
    find(&s.db, &scope, id).await?;
    if cursor.after < 0 {
        return Err(invalid());
    }
    Ok(Json(history_page(&s.db, id, cursor.after).await?))
}
/// Events after a sequence, with tool output cut to previews.
async fn history_page(conn: &sea_orm::DatabaseConnection, id: Id, after: i64) -> Result<Value> {
    let mut stream = events::Entity::find()
        .filter(events::Column::ConversationId.eq(id))
        .filter(events::Column::Sequence.gt(after))
        .order_by_asc(events::Column::Sequence)
        .limit(201)
        .stream(conn)
        .await?;
    let mut items = Vec::new();
    let mut raw_bytes = 0;
    let mut item_bytes = 0;
    let mut next = after;
    let mut has_more = false;
    let empty_bytes = json_bytes(&json!({"items":[],"next":0,"has_more":true})) - 1;
    while let Some(row) = stream.try_next().await? {
        if items.len() == 200
            || (!items.is_empty() && raw_bytes + row.payload.len() > 4 * 1024 * 1024)
        {
            has_more = true;
            break;
        }
        let item = json!({"sequence":row.sequence,"turn_id":Id::from(row.turn_id),
            "event":preview(serde_json::from_str::<Value>(&row.payload).unwrap_or(Value::Null)),"created_at":row.created_at});
        let bytes = json_bytes(&item) + usize::from(!items.is_empty());
        // Reserve the extra byte for the final "false" flag as well.
        if !items.is_empty()
            && empty_bytes + row.sequence.to_string().len() + 1 + item_bytes + bytes > HISTORY_BYTES
        {
            has_more = true;
            break;
        }
        raw_bytes += row.payload.len();
        item_bytes += bytes;
        next = row.sequence;
        items.push(item);
    }
    Ok(json!({"items":items,"next":next,"has_more":has_more}))
}

/// Lines and bytes of tool output an event list carries; the rest is fetched
/// one event at a time.
const PREVIEW_LINES: usize = 10;
const PREVIEW_BYTES: usize = 1024;

/// Cuts a tool event's output text and diff to a preview. `truncated` stays
/// true when the Runner already cut it, and becomes true when this cuts more.
pub(super) fn preview(mut event: Value) -> Value {
    let Some(output) = event.get_mut("output").and_then(Value::as_object_mut) else {
        return event;
    };
    let mut cut = false;
    for key in ["text", "diff"] {
        let Some(full) = output.get(key).and_then(Value::as_str) else {
            continue;
        };
        let mut end = full
            .match_indices('\n')
            .nth(PREVIEW_LINES - 1)
            .map_or(full.len(), |(at, _)| at + 1)
            .min(PREVIEW_BYTES);
        while !full.is_char_boundary(end) {
            end -= 1;
        }
        if end < full.len() {
            let short = full[..end].to_owned();
            output.insert(key.into(), json!(short));
            cut = true;
        }
    }
    if cut {
        output.insert("truncated".into(), json!(true));
    }
    event
}

/// One event in full; the list carries only previews of tool output.
async fn event_detail(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, sequence)): Path<(String, Id, i64)>,
) -> Result<Json<Value>> {
    find(&s.db, &scope, id).await?;
    let row = events::Entity::find()
        .filter(events::Column::ConversationId.eq(id))
        .filter(events::Column::Sequence.eq(sequence))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(
        json!({"sequence":row.sequence,"turn_id":Id::from(row.turn_id),
        "event":serde_json::from_str::<Value>(&row.payload).unwrap_or(Value::Null),
        "created_at":row.created_at}),
    ))
}
async fn find_turn(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    id: Id,
) -> Result<turns::Model> {
    turns::Entity::find_by_id(id)
        .filter(turns::Column::ConversationId.eq(c.id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
async fn cancel_all(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    scope.require("conversations.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let conversation = find(&tx, &scope, id).await?;
    if conversation.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    if Box::pin(admission::managed(&tx, conversation.id)).await? {
        let fresh = Scope::for_actor_in(&tx, scope.workspace_id, scope.user.id).await?;
        fresh.require("conversations.update")?;
        fresh.require("conversations.run")?;
        find(&tx, &fresh, id).await?;
    }
    relay::clear_summaries(&tx, id).await?;
    let rows = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .filter(turns::Column::State.is_in([
            "queued",
            "running",
            "waiting",
            "held",
            retries::WAITING,
        ]))
        .all(&tx)
        .await?;
    let count = rows.len();
    let mut ended = Vec::new();
    for row in rows {
        relay::revoke(&tx, row.id, scope.user.id).await?;
        if let Some(id) = apply_cancellation(&s, &tx, row).await? {
            ended.push(id)
        }
    }
    if !ended.is_empty() {
        use crate::notifications::events::{Event, publish_in};
        publish_in(&s, &tx, Event::Ended(scope.workspace_id.into(), ended)).await?;
    }
    if count > 0 {
        crate::hosts::activity_in(
            &s,
            &tx,
            &scope,
            "cancel",
            "conversations",
            &id,
            json!({"count":count}),
        )
        .await?;
    }
    let paused = queue::pause(&tx, conversation.id, false).await?;
    tx.commit().await?;
    if count > 0 || paused {
        s.wake_conversation(conversation.id, WakeKind::State).await;
    }
    Ok(Json(json!({"ok":true,"count":count})))
}

async fn apply_cancellation(
    s: &AppState,
    conn: &sea_orm::DatabaseTransaction,
    mut row: turns::Model,
) -> Result<Option<i64>> {
    if row.state == "waiting" {
        row.error.clear();
    }
    if row.state == retries::WAITING {
        retries::clear(conn, row.id, false).await?;
        row.error.clear();
    }
    row.state = if row.state == "running" || row.state == "stopping" {
        "stopping"
    } else {
        "cancelled"
    }
    .into();
    if Box::pin(admission::managed(conn, row.conversation_id)).await? {
        Box::pin(run::flush_revoked(s, conn, &mut row)).await?;
        row.expires_at = 0;
        if row.state == "cancelled" {
            row.lease_owner.clear();
        }
        Box::pin(worktrees::bump(conn, row.conversation_id)).await?;
    }
    row.version += 1;
    row.updated_at = db::now();
    let ended = (row.state == "cancelled").then_some(row.id);
    row.into_active_model().reset_all().update(conn).await?;
    Ok(ended)
}

pub(crate) async fn cancel_machine_turns(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    workspace: i64,
    host: i64,
) -> Result<()> {
    use crate::entities::{
        ai_chat_agents as room_agents, ai_chat_turns as links, ai_chat_worktrees as trees,
    };
    use crate::notifications::events::{Event, publish_in};
    let mut placements: std::collections::BTreeSet<_> = trees::Entity::find()
        .filter(trees::Column::WorkspaceId.eq(workspace))
        .filter(trees::Column::HostId.eq(host))
        .filter(trees::Column::CurrentSlot.eq(1_i16))
        .all(tx)
        .await?
        .into_iter()
        .map(|tree| (tree.conversation_id, tree.chat_agent_id))
        .collect();
    let on_host = |config: &str| {
        serde_json::from_str::<Configuration>(config).is_ok_and(|config| {
            config.runtime != Runtime::Api
                && (config.host_id == host.into()
                    || (is_zero_id(&config.host_id) && config.requested_host == host.into()))
        })
    };
    for room in conversations::Entity::find()
        .filter(conversations::Column::WorkspaceId.eq(workspace))
        .filter(conversations::Column::State.eq("active"))
        .all(tx)
        .await?
    {
        if on_host(&room.config) {
            placements.insert((room.id, 0));
        }
    }
    for agent in room_agents::Entity::find()
        .filter(room_agents::Column::WorkspaceId.eq(workspace))
        .filter(room_agents::Column::State.eq("active"))
        .all(tx)
        .await?
    {
        if on_host(&agent.config) {
            placements.insert((agent.conversation_id, agent.id));
        }
    }
    let mut ended = Vec::new();
    for (conversation, room_agent) in placements {
        let mut pending = turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(conversation))
            .filter(
                turns::Column::State.is_in(["queued", "waiting", "held", "running", "stopping"]),
            );
        let mut ids = sea_orm::sea_query::Query::select()
            .column(links::Column::Id)
            .from(links::Entity)
            .to_owned();
        if room_agent == 0 {
            queue::pause(tx, conversation, false).await?;
            ids.and_where(links::Column::ChatAgentId.ne(0));
            pending = pending.filter(turns::Column::Id.not_in_subquery(ids));
        } else {
            ids.and_where(links::Column::ChatAgentId.eq(room_agent));
            pending = pending.filter(turns::Column::Id.in_subquery(ids));
        }
        for mut row in pending.lock_exclusive().all(tx).await? {
            relay::revoke(tx, row.id, 0.into()).await?;
            Box::pin(run::flush_revoked(s, tx, &mut row)).await?;
            row.state = "cancelled".into();
            row.error =
                crate::i18n::store_message(&Message::new("execution.machinePermissionRevoked"));
            row.expires_at = 0;
            row.lease_owner.clear();
            run::mark_ended_undecided(&mut row);
            row.version += 1;
            row.updated_at = db::now();
            ended.push(row.id);
            row.into_active_model().reset_all().update(tx).await?;
        }
        worktrees::bump(tx, conversation).await?;
    }
    if !ended.is_empty() {
        publish_in(s, tx, Event::Ended(workspace, ended)).await?;
    }
    Ok(())
}

async fn cancel(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, turn)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let row = find_turn(&tx, &c, turn).await?;
    if Box::pin(admission::managed(&tx, c.id)).await? {
        Box::pin(admission::sender(
            &tx,
            c.workspace_id,
            c.id,
            scope.user.id.into(),
        ))
        .await?;
    }
    let owns_turn = row.owner_id == i64::from(scope.user.id);
    let delegated = if owns_turn {
        false
    } else if let Some(link) = crate::entities::ai_chat_turns::Entity::find_by_id(turn)
        .one(&tx)
        .await?
        .filter(|link| link.caller_turn_id != 0)
    {
        find_turn(&tx, &c, Id::from(link.caller_turn_id))
            .await?
            .owner_id
            == i64::from(scope.user.id)
    } else {
        false
    };
    if !owns_turn && !delegated {
        return Err(ApiError::missing());
    }
    let changed =
        active(&row.state) || matches!(row.state.as_str(), "waiting" | "held" | retries::WAITING);
    if changed {
        let handed_back = relay::revoke(&tx, row.id, scope.user.id).await?;
        if let Some(id) = apply_cancellation(&s, &tx, row).await? {
            use crate::notifications::events::{Event, publish_in};
            publish_in(&s, &tx, Event::Ended(scope.workspace_id.into(), vec![id])).await?;
        }
        crate::hosts::activity_in(
            &s,
            &tx,
            &scope,
            "cancel",
            "conversations",
            &id,
            json!({"turn_id":turn,"delegation_revoked":handed_back}),
        )
        .await?;
    }
    let paused = queue::pause(&tx, c.id, false).await?;
    tx.commit().await?;
    if changed || paused {
        s.wake_conversation(c.id, WakeKind::State).await;
    }
    Ok(Json(json!({"ok":true})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    request_id: String,
    allow: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    request_id: String,
    /// "resumed": continued in a new message; "dismissed": closed without executing.
    action: String,
}
/// Clears an approval that ended undecided from the conversation's pending
/// items once its owner continued or abandoned the operation.
async fn resolve_decision(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, turn)): Path<(String, Id, Id)>,
    Json(body): Json<Resolution>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    if !matches!(body.action.as_str(), "resumed" | "dismissed") {
        return Err(invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let mut row = find_turn(&tx, &c, turn).await?;
    if row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    let mut decisions: Value = serde_json::from_str(&row.decisions).map_err(|_| invalid())?;
    let item = decisions
        .get_mut(&body.request_id)
        .filter(|item| {
            !active(&row.state)
                && item["decision"].is_null()
                && (body.action != "dismissed" || item["tool"] != "ferry_ask_user")
        })
        .ok_or_else(|| error(StatusCode::CONFLICT, "conversations.staleDecision"))?;
    if item["resolved"].is_string() {
        return Ok(Json(json!({"ok":true})));
    }
    if body.action == "resumed" {
        Box::pin(admission::dispatch(&tx, &row)).await?;
    }
    item["resolved"] = json!(body.action);
    row.decisions = decisions.to_string();
    row.version += 1;
    row.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "decision",
        "conversations",
        &id,
        json!({"turn_id":turn,"request_id":body.request_id,"resolution":body.action}),
    )
    .await?;
    tx.commit().await?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    Ok(Json(json!({"ok":true})))
}
async fn owned_execution(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
    turn: Id,
) -> Result<(conversations::Model, turns::Model, conversations::Model)> {
    let c = find(conn, scope, id).await?;
    let row = find_turn(conn, &c, turn).await?;
    if row.owner_id != i64::from(scope.user.id) || row.workspace_id != i64::from(scope.workspace_id)
    {
        return Err(ApiError::missing());
    }
    let execution = groups::execution(conn, &row, c.clone()).await?;
    Ok((c, row, execution))
}

async fn notify_ended(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    row: &turns::Model,
) -> Result<()> {
    use crate::notifications::events::{Event, publish_in};
    if row.purpose != "message" {
        return Ok(());
    }
    publish_in(s, tx, Event::Ended(row.workspace_id, vec![row.id])).await
}

pub(crate) fn pending_questions(row: &turns::Model) -> Result<Vec<String>> {
    let items: serde_json::Map<String, Value> =
        serde_json::from_str(&row.decisions).map_err(|_| invalid())?;
    Ok(items
        .into_iter()
        .filter_map(|(id, item)| questions::answerable(&item).then_some(id))
        .collect())
}

pub(crate) async fn notification_target(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    row: &turns::Model,
    kind: &str,
    request: Option<&str>,
    view: bool,
) -> Result<Value> {
    use crate::entities::{ai_chat_messages as chat, ai_chat_turns as links};
    if row.purpose != "message"
        || row.conversation_id <= 0
        || row.workspace_id != i64::from(scope.workspace_id)
    {
        return Err(ApiError::missing());
    }
    let id = Id::from(row.conversation_id);
    let turn = Id::from(row.id);
    let mut target = json!({"conversation_id":id,"turn_id":turn});
    if view {
        find(conn, scope, id).await?;
        if let Some(key) = request {
            target["request_id"] = json!(key)
        }
        return Ok(target);
    }
    if kind == "conversation" {
        find(conn, scope, id).await?;
        if !matches!(row.state.as_str(), "completed" | "failed" | "timed_out")
            || !pending_questions(row)?.is_empty()
        {
            return Err(ApiError::missing());
        }
        let messages = chat::Entity::find()
            .filter(chat::Column::WorkspaceId.eq(row.workspace_id))
            .filter(chat::Column::ConversationId.eq(row.conversation_id))
            .filter(chat::Column::Role.eq("user"))
            .filter(chat::Column::AgentId.eq(0));
        let messages = if let Some(link) = links::Entity::find_by_id(row.id)
            .filter(links::Column::WorkspaceId.eq(row.workspace_id))
            .filter(links::Column::ConversationId.eq(row.conversation_id))
            .one(conn)
            .await?
        {
            if link.caller_chat_agent_id != 0 || link.caller_turn_id != 0 || link.hop != 0 {
                return Err(ApiError::missing());
            }
            messages
                .filter(chat::Column::Id.eq(link.message_id))
                .filter(chat::Column::TurnId.is_null())
        } else {
            if groups::is_group(conn, id).await? {
                return Err(ApiError::missing());
            }
            messages.filter(chat::Column::TurnId.eq(row.id))
        };
        let rows = messages.all(conn).await?;
        if rows.len() != 1
            || rows[0].role != "user"
            || rows[0].owner_id <= 0
            || rows[0].owner_id != i64::from(scope.user.id)
        {
            return Err(ApiError::missing());
        }
    } else {
        scope.require("conversations.run")?;
        let (_, current, execution) = owned_execution(conn, scope, id, turn).await?;
        usable(conn, scope, execution.agent_id.into()).await?;
        let key = request.ok_or_else(ApiError::missing)?;
        let decisions: Value = serde_json::from_str(&current.decisions).map_err(|_| invalid())?;
        let item = decisions.get(key).ok_or_else(ApiError::missing)?;
        let valid = match kind {
            "approval" => {
                current.state == "running"
                    && current.expires_at > db::now()
                    && !current.lease_owner.is_empty()
                    && run::manual_item(item)
            }
            "question" => {
                matches!(
                    current.state.as_str(),
                    "completed" | "failed" | "timed_out" | "cancelled" | "interrupted"
                ) && questions::answerable(item)
            }
            _ => false,
        };
        if !valid {
            return Err(ApiError::missing());
        }
        target["request_id"] = json!(key);
    }
    Ok(target)
}

async fn decide(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, turn)): Path<(String, Id, Id)>,
    Json(body): Json<Decision>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    scope.require("conversations.read")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let mut row = find_turn(&tx, &c, turn).await?;
    if row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    let protected = if !body.allow && Box::pin(admission::turn(&tx, &row)).await?.is_some() {
        // Refusal records no new authority and must remain possible while
        // detach waits for the original execution to end.
        admission::sender(&tx, c.workspace_id, c.id, row.owner_id).await?;
        if !matches!(row.state.as_str(), "running" | "stopping") {
            return Err(error(StatusCode::CONFLICT, "conversations.staleDecision"));
        }
        true
    } else {
        let protected = Box::pin(admission::dispatch(&tx, &row)).await?.is_some();
        let execution = groups::execution(&tx, &row, c).await?;
        usable(&tx, &scope, execution.agent_id.into()).await?;
        if row.state != "running" || row.expires_at <= db::now() {
            return Err(error(StatusCode::CONFLICT, "conversations.staleDecision"));
        }
        protected
    };
    let mut decisions: Value = serde_json::from_str(&row.decisions).map_err(|_| invalid())?;
    let item = decisions
        .get_mut(&body.request_id)
        .ok_or_else(|| error(StatusCode::CONFLICT, "conversations.staleDecision"))?;
    if item["resolved"].is_string() {
        return Err(error(StatusCode::CONFLICT, "conversations.staleDecision"));
    }
    if !item["decision"].is_null() {
        if item["decision"] == json!(body.allow) {
            return Ok(Json(json!({"ok":true})));
        }
        return Err(error(StatusCode::CONFLICT, "conversations.staleDecision"));
    }
    item["decision"] = json!(body.allow);
    item["decided_by"] = json!(scope.user.id);
    row.decisions = decisions.to_string();
    if !protected {
        row.version += 1;
    } else {
        Box::pin(worktrees::bump(&tx, row.conversation_id)).await?;
    }
    row.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "decision",
        "conversations",
        &id,
        json!({"turn_id":turn,"request_id":body.request_id,"allow":body.allow}),
    )
    .await?;
    tx.commit().await?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    Ok(Json(json!({"ok":true})))
}
