//! Execution trees: every message that started work is a root; under it are
//! the Agent turns it asked for, the turns those relayed to, and the CLI
//! sub-agents inside each turn. Computed from turns, relay links and events;
//! nothing here is stored.
use super::*;
use crate::{
    accounts::workspace::StreamCredential,
    entities::{ai_chat_agents as agents, ai_chat_messages as chat, ai_chat_turns as links},
    state::{ConversationSubscription, WakeKind},
};
use axum::{
    Extension,
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tokio::time::Instant;

pub(super) const ACTIVE: [&str; 5] = ["queued", "running", "stopping", "held", "waiting"];
/// Roots per page of the full listing.
const ROOT_PAGE: usize = 50;
/// The live answer stays small; nodes past this are dropped and flagged.
const LIVE_BYTES: usize = 32 * 1024;

#[derive(Deserialize)]
pub struct LiveQuery {
    #[serde(default)]
    pub(super) after: i64,
}

#[derive(Deserialize)]
pub struct RunsQuery {
    #[serde(default)]
    pub(super) root: Option<Id>,
    /// Roots older than this root id (the previous page's `next`).
    #[serde(default)]
    pub(super) before: Option<Id>,
}

/// What one turn contributes, before it is placed in a tree.
struct TurnFacts {
    turn: turns::Model,
    root: i64,
    parent: Option<i64>,
    agent_name: String,
}

/// Tool steps seen in a turn's events, in order, with their latest state.
#[derive(Default)]
struct Steps {
    order: Vec<String>,
    tools: HashMap<String, Tool>,
}
struct Tool {
    name: String,
    input: Value,
    state: String,
    parent: Option<String>,
}

/// A short description of a step: the command, the file, or the first text argument.
pub(super) fn step_summary(input: &Value) -> String {
    let pick = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
    let text = pick("command")
        .or_else(|| pick("file_path"))
        .or_else(|| pick("path"))
        .or_else(|| match input {
            Value::String(text) => Some(text.clone()),
            Value::Object(map) => map.values().find_map(|v| v.as_str().map(str::to_owned)),
            _ => None,
        })
        .unwrap_or_default();
    text.chars().take(80).collect()
}

fn steps_of(payloads: &[Value]) -> Steps {
    let mut steps = Steps::default();
    for event in payloads.iter().filter(|e| e["type"] == "tool") {
        let Some(id) = event["item_id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let entry = steps.tools.entry(id.to_owned()).or_insert_with(|| {
            steps.order.push(id.to_owned());
            Tool {
                name: String::new(),
                input: Value::Null,
                state: String::new(),
                parent: None,
            }
        });
        if let Some(name) = event["name"].as_str().filter(|n| !n.is_empty()) {
            entry.name = name.to_owned();
        }
        if !event["input"].is_null() {
            entry.input = event["input"].clone();
        }
        if let Some(state) = event["state"].as_str() {
            entry.state = state.to_owned();
        }
        if let Some(parent) = event["parent_item_id"].as_str() {
            entry.parent = Some(parent.to_owned());
        }
    }
    steps
}

/// The running step of one node (`None` = the turn's own thread).
fn current(steps: &Steps, owner: Option<&str>) -> Value {
    steps
        .order
        .iter()
        .rev()
        .map(|id| &steps.tools[id])
        .find(|t| t.parent.as_deref() == owner && t.state == "running")
        .map_or(
            Value::Null,
            |t| json!({"tool":t.name,"summary":step_summary(&t.input)}),
        )
}

/// `waiting()` as a plain kind, for work items that mirror a turn's wait.
pub(crate) fn waiting_kind(turn: &turns::Model) -> Option<&'static str> {
    match waiting(turn).as_str() {
        Some("question") => Some("question"),
        Some("approval") => Some("approval"),
        _ => None,
    }
}

fn waiting(turn: &turns::Model) -> Value {
    if turn.state != "running" {
        return Value::Null;
    }
    let decisions: Value = serde_json::from_str(&turn.decisions).unwrap_or(Value::Null);
    let mut out = Value::Null;
    for decision in decisions.as_object().into_iter().flat_map(|m| m.values()) {
        if decision["decision"].is_null() && !decision["resolved"].is_string() {
            if decision["tool"] == "ferry_ask_user" {
                return json!("question");
            }
            out = json!("approval");
        }
    }
    out
}

fn name_of(config: &str) -> String {
    serde_json::from_str::<Value>(config)
        .ok()
        .and_then(|c| c["name"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Turns of a conversation placed under their roots. Introductions are not work.
async fn facts(conn: &impl ConnectionTrait, c: &conversations::Model) -> Result<Vec<TurnFacts>> {
    let turns = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(c.id))
        .filter(turns::Column::Purpose.ne("introduction"))
        .order_by_asc(turns::Column::Id)
        .all(conn)
        .await?;
    let links: HashMap<i64, links::Model> = links::Entity::find()
        .filter(links::Column::ConversationId.eq(c.id))
        .all(conn)
        .await?
        .into_iter()
        .map(|l| (l.id, l))
        .collect();
    let names: HashMap<i64, String> = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(c.id))
        .all(conn)
        .await?
        .into_iter()
        .map(|a| (a.id, name_of(&a.config)))
        .collect();
    let known: HashSet<i64> = turns.iter().map(|t| t.id).collect();
    let own_name = name_of(&c.config);
    let mut placed: HashMap<i64, (i64, Option<i64>)> = HashMap::new();
    // Callers are always older turns, so one pass in id order resolves roots.
    let mut out = Vec::with_capacity(turns.len());
    for turn in turns {
        let link = links.get(&turn.id);
        let (root, parent, agent_name) = match link {
            Some(link) => {
                let parent = Some(link.caller_turn_id).filter(|id| known.contains(id));
                let root = parent
                    .and_then(|p| placed.get(&p).map(|(root, _)| *root))
                    .unwrap_or(link.message_id);
                (
                    root,
                    parent,
                    names.get(&link.chat_agent_id).cloned().unwrap_or_default(),
                )
            }
            // A private turn's question is stored under the turn's own id.
            None => (turn.id, None, own_name.clone()),
        };
        placed.insert(turn.id, (root, parent));
        out.push(TurnFacts {
            turn,
            root,
            parent,
            agent_name,
        });
    }
    Ok(out)
}

/// Whether a running turn can be steered: a CLI that supports it on a Runner
/// that says so.
pub(super) async fn steerable(s: &AppState, c: &conversations::Model, turn: &turns::Model) -> bool {
    if turn.state != "running" {
        return false;
    }
    let Ok(execution) = groups::execution(&s.db, turn, c.clone()).await else {
        return false;
    };
    let config: Value = serde_json::from_str(&execution.config).unwrap_or(Value::Null);
    if !matches!(config["runtime"].as_str(), Some("claude" | "codex")) {
        return false;
    }
    let host = config["host_id"]
        .as_str()
        .and_then(|v| v.parse::<i64>().ok())
        .or_else(|| config["host_id"].as_i64())
        .filter(|id| *id > 0);
    match host {
        Some(host) => crate::hosts::runner::supports_agent_steer(s, Id::from(host)).await,
        None => false,
    }
}

/// Nodes for the given turns: one per turn plus one per sub-agent.
async fn nodes(
    s: &AppState,
    c: &conversations::Model,
    chosen: &[&TurnFacts],
) -> Result<Vec<Value>> {
    let ids: Vec<i64> = chosen.iter().map(|f| f.turn.id).collect();
    let mut payloads: HashMap<i64, Vec<Value>> = HashMap::new();
    let mut live_output = HashSet::new();
    if !ids.is_empty() {
        let mut stream = events::Entity::find()
            .filter(events::Column::ConversationId.eq(c.id))
            .filter(events::Column::TurnId.is_in(ids.iter().copied()))
            .order_by_asc(events::Column::Sequence)
            .stream(&s.db)
            .await?;
        while let Some(row) = stream.try_next().await? {
            if let Ok(value) = serde_json::from_str::<Value>(&row.payload) {
                if value["type"] == "tool" {
                    payloads.entry(row.turn_id).or_default().push(value);
                } else if value["type"] == "session" && value["live_output"] == true {
                    live_output.insert(row.turn_id);
                }
            }
        }
    }
    use crate::entities::ai_worker_delegations as delegations;
    let grants: HashMap<_, _> = delegations::Entity::find()
        .filter(delegations::Column::TurnId.is_in(ids))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|grant| (grant.turn_id, grant))
        .collect();
    let mut out = Vec::new();
    for f in chosen {
        let steps = steps_of(payloads.get(&f.turn.id).map_or(&[][..], Vec::as_slice));
        // A turn that ended leaves nothing running, whatever its last events said.
        let ended = !ACTIVE.contains(&f.turn.state.as_str());
        let now = |owner: Option<&str>| {
            if ended {
                Value::Null
            } else {
                current(&steps, owner)
            }
        };
        let ended_state = if f.turn.state == "completed" {
            "finished"
        } else {
            f.turn.state.as_str()
        };
        let id = format!("turn:{}", Id::from(f.turn.id));
        let own = steps.tools.values().filter(|t| t.parent.is_none()).count();
        let mut node = json!({
            "id": id,
            "kind": "turn",
            "parent": f.parent.map(|p| format!("turn:{}", Id::from(p))),
            "root_message_id": Id::from(f.root),
            "turn_id": Id::from(f.turn.id),
            "delegation": grants.get(&f.turn.id).map(|grant| json!({
                "mode": grant.mode, "created_by": Id::from(grant.created_by),
                "revoked_at": grant.revoked_at, "revoked_by": Id::from(grant.revoked_by),
                "replacement_turn_id": (grant.replacement_turn_id != 0).then(|| Id::from(grant.replacement_turn_id))
            })),
            "agent_name": f.agent_name,
            "state": f.turn.state,
            "current": now(None),
            "waiting": waiting(&f.turn),
            "steps": own,
            "started_at": f.turn.created_at,
            "updated_at": f.turn.updated_at,
            "steer": steerable(s, c, &f.turn).await,
        });
        if live_output.contains(&f.turn.id) {
            node["live_output"] = json!(true);
        }
        out.push(node);
        let parents: Vec<&String> = steps
            .order
            .iter()
            .filter(|tool| {
                (steps.tools[*tool].name == "Agent"
                    && steps.tools[*tool].input["subagent_type"].is_string())
                    || steps
                        .tools
                        .values()
                        .any(|t| t.parent.as_ref() == Some(*tool))
            })
            .collect();
        for tool in parents {
            let call = &steps.tools[tool];
            let name = ["subagent_type", "description"]
                .iter()
                .find_map(|k| call.input.get(*k).and_then(Value::as_str))
                .unwrap_or(&call.name);
            out.push(json!({
                "id": format!("sub:{}:{}", Id::from(f.turn.id), tool),
                "kind": "subagent",
                "parent": call.parent.as_ref().filter(|p| steps.tools.contains_key(*p)).map_or_else(|| id.clone(), |p| format!("sub:{}:{}", Id::from(f.turn.id), p)),
                "root_message_id": Id::from(f.root),
                "turn_id": Id::from(f.turn.id),
                "agent_name": name,
                "state": match call.state.as_str() {
                    "" | "running" if ended => ended_state,
                    "" => "running",
                    state => state,
                },
                "current": now(Some(tool)),
                "waiting": Value::Null,
                "steps": steps.tools.values().filter(|t| t.parent.as_ref() == Some(tool)).count(),
                "started_at": f.turn.created_at,
                "updated_at": f.turn.updated_at,
                "steer": false,
            }));
        }
    }
    Ok(out)
}

fn visible_room(scope: &Scope, id: Id) -> Result<sea_orm::Select<conversations::Entity>> {
    scope.require("conversations.read")?;
    Ok(conversations::Entity::find_by_id(id)
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(groups::visible(scope)))
}

#[derive(sea_orm::FromQueryResult)]
struct RevisionSnapshot {
    version: i64,
    next_sequence: i64,
    newest: Option<i64>,
    edited: Option<i64>,
    retracted: Option<i64>,
    read: Option<i64>,
    draft: Option<i64>,
}

async fn revision_snapshot(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<RevisionSnapshot> {
    use crate::entities::{ai_chat_drafts as drafts, ai_chat_reads as reads};
    use conversations::Column as Room;
    use sea_orm::{
        JoinType,
        sea_query::{Expr, Func, Query},
    };

    let key = (i64::from(id), i64::from(scope.user.id));
    let read = Query::select()
        .column(reads::Column::MessageId)
        .from(reads::Entity)
        .and_where(reads::Column::ConversationId.eq(key.0))
        .and_where(reads::Column::UserId.eq(key.1))
        .to_owned();
    let draft = Query::select()
        .column(drafts::Column::Version)
        .from(drafts::Entity)
        .and_where(drafts::Column::ConversationId.eq(key.0))
        .and_where(drafts::Column::UserId.eq(key.1))
        .to_owned();
    visible_room(scope, id)?
        .select_only()
        .columns([Room::Version, Room::NextSequence])
        .join(
            JoinType::LeftJoin,
            sea_orm::RelationDef::from(
                chat::Entity::belongs_to(conversations::Entity)
                    .from(chat::Column::ConversationId)
                    .to(Room::Id),
            )
            .rev(),
        )
        .expr_as(
            Func::max(Expr::col((chat::Entity, chat::Column::Id))),
            "newest",
        )
        .expr_as(
            Func::max(Expr::col((chat::Entity, chat::Column::EditedAt))),
            "edited",
        )
        .expr_as(
            Func::max(Expr::col((chat::Entity, chat::Column::RetractedAt))),
            "retracted",
        )
        .expr_as(Expr::from(read), "read")
        .expr_as(Expr::from(draft), "draft")
        .group_by(Room::Version)
        .group_by(Room::NextSequence)
        .into_model::<RevisionSnapshot>()
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// Changes whenever the conversation, a message, or a turn's state or pending
/// decisions change. Streamed events alone do not: they arrive through /live.
async fn revision_from(
    conn: &impl ConnectionTrait,
    id: Id,
    facts: &RevisionSnapshot,
) -> Result<String> {
    let mut turned: Vec<(i64, String, String)> = turns::Entity::find()
        .select_only()
        .column(turns::Column::Id)
        .column(turns::Column::State)
        .column(turns::Column::Decisions)
        .filter(turns::Column::ConversationId.eq(id))
        .order_by_asc(turns::Column::Id)
        .into_tuple()
        .all(conn)
        .await?;
    // Handing a made decision to the CLI changes nothing a reader sees, and every
    // change of the revision makes each of them read the whole conversation.
    for (_, state, decisions) in &mut turned {
        if !ACTIVE.contains(&state.as_str()) || decisions.len() <= 2 {
            continue;
        }
        if let Ok(Value::Object(mut items)) = serde_json::from_str(decisions) {
            for item in items.values_mut().filter_map(Value::as_object_mut) {
                if item.get("decision").is_some_and(|made| !made.is_null()) {
                    item.remove("dispatching");
                    item.remove("sent");
                }
            }
            *decisions = Value::Object(items).to_string();
        }
    }
    let turned = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        turned.hash(&mut hasher);
        hasher.finish()
    };
    let newest = facts.newest.unwrap_or(0);
    let changed = facts.edited.max(facts.retracted).unwrap_or(0);
    let read = facts.read.unwrap_or(0);
    Ok(format!(
        "{}:{newest}:{changed}:{turned}:{read}",
        facts.version
    ))
}

async fn revision(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<String> {
    let facts = revision_snapshot(conn, scope, id).await?;
    revision_from(conn, id, &facts).await
}

const CHANGE_TICK: std::time::Duration = std::time::Duration::from_millis(1500);
/// Streams end after this long; the browser reconnects, re-authenticating.
const CHANGE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(600);

#[derive(Default, Deserialize)]
pub(super) struct ChangesQuery {
    pub(super) after: Option<i64>,
}

pub(super) async fn changes(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(query): Query<ChangesQuery>,
    headers: HeaderMap,
    credential: Option<Extension<StreamCredential>>,
) -> Result<Response> {
    let Some(after) = query.after else {
        return Ok(legacy_changes(s, scope, id).await?.into_response());
    };
    if after < 0 {
        return Err(invalid());
    }
    let mut ids = headers.get_all("last-event-id").iter();
    let cursor = match ids.next() {
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|n| *n >= 0 && ids.next().is_none())
            .ok_or_else(invalid)?,
        None => after,
    };
    let Extension(credential) = credential.ok_or_else(ApiError::forbidden)?;
    push(s, scope, id, credential, cursor).await
}

/// Coalesce burst wakes while leaving time in the 100 ms delivery target for
/// the database read, authorization, encoding, and transport.
const READ_GAP: Duration = Duration::from_millis(80);
const REVISION_GAP: Duration = Duration::from_secs(1);
/// Content leaves within this long of the start of the check that allowed it, so
/// access that was taken away is gone from the stream within a second.
const CHECK_LIFE: Duration = Duration::from_millis(900);
const RECHECK_GAP: Duration = Duration::from_millis(700);
const PING_GAP: Duration = Duration::from_secs(10);

struct Push {
    s: AppState,
    scope: Scope,
    id: Id,
    credential: StreamCredential,
    wakes: ConversationSubscription,
    cursor: i64,
    revision: String,
    checked: Option<Instant>,
    revised: Instant,
    read: Instant,
    tick: Instant,
    ping: Instant,
    first: bool,
    reset: bool,
    more: bool,
    changed: bool,
    draft_version: i64,
    draft_changed: bool,
    selection: step_outputs::Selection,
    output_ids: Vec<(String, String)>,
    skipped: bool,
}

// Subscribe synchronously so even commits during the opening queries leave a wake.
fn push(
    s: AppState,
    scope: Scope,
    id: Id,
    credential: StreamCredential,
    cursor: i64,
) -> impl Future<Output = Result<Response>> {
    push_selected(
        s,
        scope,
        id,
        credential,
        cursor,
        step_outputs::Selection::default(),
    )
}

fn push_selected(
    s: AppState,
    scope: Scope,
    id: Id,
    credential: StreamCredential,
    cursor: i64,
    selection: step_outputs::Selection,
) -> impl Future<Output = Result<Response>> {
    let wakes = s.subscribe_conversation(id.into());
    async move {
        let now = Instant::now();
        let facts = revision_snapshot(&s.db, &scope, id).await?;
        let revision = revision_from(&s.db, id, &facts).await?;
        // Axum's Event::data("") omits the data field, so EventSource would
        // discard our empty ping. Frame only numeric revisions and compact JSON.
        let ready = format!("retry: 1000\nevent: ready\ndata: {revision}\n\n").into_bytes();
        let until = now + CHANGE_LIFETIME;
        let draft_version = facts.draft.unwrap_or(0);
        let push = Push {
            s,
            scope,
            id,
            credential,
            wakes,
            cursor: cursor.min(facts.next_sequence),
            revision,
            checked: None,
            revised: now,
            read: now,
            tick: now + CHANGE_TICK,
            ping: now + PING_GAP,
            first: true,
            reset: cursor > facts.next_sequence,
            more: false,
            changed: false,
            draft_version,
            draft_changed: draft_version != 0,
            selection,
            output_ids: Vec::new(),
            skipped: false,
        };
        let stream = futures::stream::unfold(
            (push, Some(ready)),
            move |(mut push, ready)| async move {
                let event = match ready {
                    Some(event) => event,
                    None => match crate::platform_monitor::CONVERSATION_READ
                        .scope((), tokio::time::timeout_at(until, push.next()))
                        .await
                    {
                        Ok(event) => event?,
                        Err(_) => {
                            tracing::debug!(conversation = %push.id, "conversation stream lifetime elapsed");
                            return None;
                        }
                    },
                };
                (Instant::now() < until)
                    .then_some((Ok::<_, std::convert::Infallible>(event), (push, None)))
            },
        );
        Ok((
            [
                ("content-type", "text/event-stream"),
                ("x-accel-buffering", "no"),
                ("cache-control", "no-cache, no-transform"),
            ],
            axum::body::Body::from_stream(stream),
        )
            .into_response())
    }
}

/// A busy database may delay a check; only its age matters, not how long it took.
/// The clock is read again because a timeout cannot interrupt a running poll.
async fn fresh<T>(started: Instant, check: impl Future<Output = Option<T>>) -> Option<T> {
    let until = started + CHECK_LIFE;
    let value = tokio::time::timeout_at(until, check).await.ok()??;
    (Instant::now() < until).then_some(value)
}

impl Push {
    fn read_failed(&self, operation: &'static str, err: &ApiError) {
        if err.0.is_server_error() {
            tracing::warn!(conversation = %self.id, operation, status = %err.0, "conversation stream read ended");
        } else {
            tracing::debug!(conversation = %self.id, operation, status = %err.0, "conversation stream read ended");
        }
    }

    fn authorized_event(&self, started: Instant, event: Vec<u8>) -> Option<Vec<u8>> {
        if started.elapsed() >= CHECK_LIFE {
            tracing::warn!(conversation = %self.id, "conversation stream authorization expired before delivery");
            return None;
        }
        Some(event)
    }

    /// When the check that currently allows this reader started; renewed when
    /// it gets old. None ends the stream, also when nothing new is written.
    async fn allowed(&mut self) -> Option<Instant> {
        if let Some(at) = self.checked.filter(|at| at.elapsed() < RECHECK_GAP) {
            return Some(at);
        }
        let at = Instant::now();
        let renewed = fresh(at, async {
            let conn = &self.s.db;
            if conn.get_database_backend() == sea_orm::DatabaseBackend::Sqlite {
                let snapshot = history_snapshot(conn)
                    .await
                    .inspect_err(|err| self.read_failed("access snapshot", err))
                    .ok()?;
                let scope = self.recheck_room(&snapshot).await?;
                snapshot
                    .commit()
                    .await
                    .map_err(ApiError::from)
                    .inspect_err(|err| self.read_failed("access snapshot", err))
                    .ok()?;
                Some(scope)
            } else {
                self.recheck_room(conn).await
            }
        })
        .await;
        if renewed.is_none() && at.elapsed() >= CHECK_LIFE {
            tracing::warn!(conversation = %self.id, "conversation stream access check expired");
        }
        self.scope = renewed?;
        self.checked = Some(at);
        Some(at)
    }

    async fn recheck_room(&self, conn: &impl ConnectionTrait) -> Option<Scope> {
        let scope = self
            .credential
            .recheck_in(conn, self.scope.workspace_id, self.scope.user.id)
            .await
            .inspect_err(|err| self.read_failed("credential recheck", err))
            .ok()?;
        visible_room(&scope, self.id)
            .inspect_err(|err| self.read_failed("room recheck", err))
            .ok()?
            .select_only()
            .column(conversations::Column::Id)
            .into_tuple::<i64>()
            .one(conn)
            .await
            .map_err(ApiError::from)
            .and_then(|row| row.ok_or_else(ApiError::missing))
            .inspect_err(|err| self.read_failed("room recheck", err))
            .ok()?;
        Some(scope)
    }

    async fn next(&mut self) -> Option<Vec<u8>> {
        use futures::FutureExt;
        loop {
            if !self.first && std::mem::take(&mut self.draft_changed) {
                self.allowed().await?;
                return Some(
                    format!("event: draft\ndata: {}\n\n", self.draft_version).into_bytes(),
                );
            }
            if std::mem::take(&mut self.changed) {
                self.allowed().await?;
                return Some(format!("event: changed\ndata: {}\n\n", self.revision).into_bytes());
            }
            let first = std::mem::take(&mut self.first);
            let mut state = false;
            let mut output = false;
            let mut history = self.more;
            if !first {
                let now = Instant::now();
                if now >= self.ping {
                    self.ping = now + PING_GAP;
                    return Some(b"event: ping\ndata:\n\n".to_vec());
                }
                let mut due = self.tick;
                if self.skipped {
                    due = due.min(self.revised + REVISION_GAP);
                }
                if !self.more {
                    tokio::select! {
                        _ = tokio::time::sleep_until(due.min(self.ping)) => {
                            if self.ping < due { continue; }
                            history = true;
                        }
                        kind = self.wakes.recv() => match kind? {
                            WakeKind::State => { state = true; history = true; }
                            WakeKind::Event => history = true,
                            WakeKind::Output => output = true,
                        },
                    }
                }
                if output && !history && self.selection.is_empty() {
                    continue;
                }
                tokio::time::sleep_until(self.read + READ_GAP).await;
                // Merge wakes accumulated during throttling or a slow pull. Never
                // let a queued state change sit behind a backlog of text wakes.
                while let Some(kind) = self.wakes.recv().now_or_never() {
                    match kind? {
                        WakeKind::State => {
                            state = true;
                            history = true;
                        }
                        WakeKind::Event => history = true,
                        WakeKind::Output => output = true,
                    }
                }
            }
            self.read = Instant::now();
            let periodic = self.read >= self.tick;
            if periodic {
                self.tick = self.read + CHANGE_TICK;
            }
            // Read the snapshot before history. A removed tail and its terminal
            // event commit together, so history can then replace the displayed
            // text before the page applies the removal.
            let mut snapshot = None;
            if (first || output || state || self.more || periodic) && !self.selection.is_empty() {
                self.allowed().await?;
                let items = self
                    .selection
                    .snapshot(&self.s, &self.scope, self.id)
                    .await
                    .inspect_err(|err| self.read_failed("selected output", err))
                    .ok()?;
                let ids: Vec<_> = items
                    .iter()
                    .filter_map(|item| {
                        Some((
                            item["turn_id"].as_str()?.to_owned(),
                            item["item_id"].as_str()?.to_owned(),
                        ))
                    })
                    .collect();
                if output
                    && !history
                    && !periodic
                    && self.output_ids.iter().all(|id| ids.contains(id))
                {
                    let mut event = b"event: step_outputs\ndata: ".to_vec();
                    serde_json::to_writer(&mut event, &items).ok()?;
                    event.extend_from_slice(b"\n\n");
                    let started = self.allowed().await?;
                    self.output_ids = ids;
                    return self.authorized_event(started, event);
                }
                snapshot = Some((items, ids));
            }
            // The sequence is advanced with the event insert. An idle reader already at
            // that sequence only needs the revision and personal draft version.
            let facts = if periodic && !first {
                self.allowed().await?;
                Some(
                    revision_snapshot(&self.s.db, &self.scope, self.id)
                        .await
                        .inspect_err(|err| self.read_failed("revision snapshot", err))
                        .ok()?,
                )
            } else {
                None
            };
            let mut page = if std::mem::take(&mut self.reset) {
                self.changed = true;
                json!({"items":[],"next":self.cursor,"has_more":false,"reset":true})
            } else if !self.more
                && facts
                    .as_ref()
                    .is_some_and(|facts| facts.next_sequence == self.cursor)
            {
                json!({"items":[],"next":self.cursor,"has_more":false})
            } else {
                history_page(&self.s.db, self.id, self.cursor)
                    .await
                    .inspect_err(|err| self.read_failed("history page", err))
                    .ok()?
            };
            let items = page["items"].as_array()?;
            self.cursor = page["next"].as_i64()?;
            self.more = page["has_more"].as_bool()?;
            if !first {
                self.skipped = !state
                    && !periodic
                    // The next read cannot start sooner than READ_GAP.
                    && self.read + READ_GAP <= self.revised + REVISION_GAP
                    && self.revised.elapsed() < REVISION_GAP
                    && !items.is_empty()
                    && items.iter().all(|row| row["event"]["type"] == "text");
                if !self.skipped {
                    self.revised = Instant::now();
                    self.allowed().await?;
                    let facts = match facts {
                        Some(facts) => facts,
                        None => revision_snapshot(&self.s.db, &self.scope, self.id)
                            .await
                            .inspect_err(|err| self.read_failed("revision snapshot", err))
                            .ok()?,
                    };
                    if state || periodic {
                        let version = facts.draft.unwrap_or(0);
                        self.draft_changed = version != self.draft_version;
                        self.draft_version = version;
                    }
                    let current = revision_from(&self.s.db, self.id, &facts)
                        .await
                        .inspect_err(|err| self.read_failed("turn revision", err))
                        .ok()?;
                    self.changed = current != self.revision;
                    self.revision = current;
                }
                if items.is_empty()
                    && snapshot
                        .as_ref()
                        .is_none_or(|(_, ids)| !(output || state) && ids == &self.output_ids)
                {
                    continue;
                }
            }
            if !self.more
                && let Some((items, ids)) = snapshot
            {
                self.output_ids = ids;
                page["step_outputs"] = json!(items);
            }

            // No producer queue: construct and authorize only on a body pull,
            // after any wait for the client, history or revision.
            // Encoding comes first: a full page may take longer than the limit, and
            // the check should be the last thing before the content leaves.
            let mut event = format!("event: events\nid: {}\ndata: ", self.cursor).into_bytes();
            serde_json::to_writer(&mut event, &page).ok()?;
            event.extend_from_slice(b"\n\n");
            drop(page);
            let started = self.allowed().await?;
            return self.authorized_event(started, event);
        }
    }
}

/// Server-sent `changed` events whenever the room's revision moves, so an
/// open view refreshes at once and can poll slowly while it stays connected.
/// Each node checks the database itself, so it works behind any balancer.
async fn legacy_changes(
    s: AppState,
    scope: Scope,
    id: Id,
) -> Result<
    axum::response::Sse<
        impl futures::Stream<
            Item = std::result::Result<axum::response::sse::Event, std::convert::Infallible>,
        >,
    >,
> {
    use axum::response::sse::{Event as Sse, KeepAlive};
    let first = revision(&s.db, &scope, id).await?;
    let until = tokio::time::Instant::now() + CHANGE_LIFETIME;
    let stream =
        futures::stream::unfold((s, scope, first, true), move |(s, scope, last, start)| {
            crate::platform_monitor::CONVERSATION_READ.scope((), async move {
                if start {
                    let event = Sse::default().event("ready").data(last.clone());
                    return Some((Ok(event), (s, scope, last, false)));
                }
                loop {
                    if tokio::time::Instant::now() >= until {
                        return None;
                    }
                    tokio::time::sleep(CHANGE_TICK).await;
                    // Access is checked every tick: a removed member stops hearing.
                    let Ok(snapshot) = revision_snapshot(&s.db, &scope, id).await else {
                        return None;
                    };
                    let Ok(now) = revision_from(&s.db, id, &snapshot).await else {
                        continue;
                    };
                    if now != last {
                        let event = Sse::default().event("changed").data(now.clone());
                        return Some((Ok(event), (s, scope, now, false)));
                    }
                }
            })
        });
    Ok(axum::response::Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
pub(super) struct OutputQuery {
    output: Option<String>,
}

pub(super) async fn live_route(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<(String, Id)>,
    Query(query): Query<LiveQuery>,
    Query(output): Query<OutputQuery>,
    headers: HeaderMap,
    credential: Option<Extension<StreamCredential>>,
) -> Result<Response> {
    if output.output.is_some()
        && headers
            .get(axum::http::header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(',')
                    .any(|part| part.trim() == "text/event-stream")
            })
    {
        if query.after < 0 {
            return Err(invalid());
        }
        let Extension(credential) = credential.ok_or_else(ApiError::forbidden)?;
        let selection = step_outputs::Selection::parse(output.output.as_deref())?;
        return push_selected(s, scope, path.1, credential, query.after, selection).await;
    }
    Ok(live(State(s), scope, Path(path), Query(query))
        .await?
        .into_response())
}

/// Active nodes and their ancestors, the newest events and a revision.
pub(super) async fn live(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(query): Query<LiveQuery>,
) -> Result<Json<Value>> {
    let c = find(&s.db, &scope, id).await?;
    if query.after < 0 {
        return Err(invalid());
    }
    let facts = facts(&s.db, &c).await?;
    let by_id: HashMap<i64, &TurnFacts> = facts.iter().map(|f| (f.turn.id, f)).collect();
    let mut keep: BTreeMap<i64, &TurnFacts> = BTreeMap::new();
    let active: Vec<&TurnFacts> = facts
        .iter()
        .filter(|f| ACTIVE.contains(&f.turn.state.as_str()) || !waiting(&f.turn).is_null())
        .collect();
    // A root still at work keeps its whole tree, finished siblings included.
    let roots: HashSet<i64> = active.iter().map(|f| f.root).collect();
    for f in facts.iter().filter(|f| roots.contains(&f.root)) {
        keep.insert(f.turn.id, f);
    }
    for f in active {
        let mut next = Some(f);
        while let Some(node) = next {
            keep.insert(node.turn.id, node);
            next = node.parent.and_then(|p| by_id.get(&p).copied());
        }
    }
    let chosen: Vec<&TurnFacts> = keep.into_values().collect();
    let (nodes, truncated) = trim(nodes(&s, &c, &chosen).await?, LIVE_BYTES);
    let page = history_page(&s.db, id, query.after).await?;
    Ok(Json(json!({
        "nodes": nodes,
        "truncated": truncated,
        "revision": revision(&s.db, &scope, id).await?,
        "items": page["items"],
        "next": page["next"],
        "has_more": page["has_more"],
    })))
}

/// Keeps the nodes within `limit` bytes, still-active ones first, in their order.
pub(super) fn trim(nodes: Vec<Value>, limit: usize) -> (Vec<Value>, bool) {
    let sizes: Vec<usize> = nodes
        .iter()
        .map(|n| serde_json::to_vec(n).map_or(0, |v| v.len() + 1))
        .collect();
    if sizes.iter().sum::<usize>() + 2 <= limit {
        return (nodes, false);
    }
    let busy =
        |n: &Value| ACTIVE.contains(&n["state"].as_str().unwrap_or("")) || !n["waiting"].is_null();
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|i| !busy(&nodes[*i]));
    let (mut used, mut keep) = (2, vec![false; nodes.len()]);
    for i in order {
        if used + sizes[i] <= limit {
            used += sizes[i];
            keep[i] = true;
        }
    }
    let kept = nodes
        .into_iter()
        .zip(keep)
        .filter_map(|(n, k)| k.then_some(n))
        .collect();
    (kept, true)
}

/// All nodes under one root, or a page of roots (newest first) with their nodes.
pub(super) async fn runs(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(query): Query<RunsQuery>,
) -> Result<Json<Value>> {
    let c = find(&s.db, &scope, id).await?;
    let facts = facts(&s.db, &c).await?;
    let mut roots: Vec<i64> = facts.iter().map(|f| f.root).collect();
    roots.sort_unstable_by(|a, b| b.cmp(a));
    roots.dedup();
    let (page, next) = match query.root {
        Some(root) => (vec![i64::from(root)], None),
        None => {
            let older: Vec<i64> = roots
                .into_iter()
                .filter(|r| query.before.is_none_or(|b| *r < i64::from(b)))
                .collect();
            let next = (older.len() > ROOT_PAGE).then(|| Id::from(older[ROOT_PAGE - 1]));
            (older.into_iter().take(ROOT_PAGE).collect(), next)
        }
    };
    let chosen: Vec<&TurnFacts> = facts.iter().filter(|f| page.contains(&f.root)).collect();
    if query.root.is_some() && chosen.is_empty() {
        return Err(ApiError::missing());
    }
    Ok(Json(json!({
        "items": nodes(&s, &c, &chosen).await?,
        "next": next,
        "has_more": next.is_some(),
    })))
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use crate::{agents::tests::admin, conversations::tests::seeded, entities::sessions};
    use axum::body::Body;
    use http_body_util::BodyExt;
    use sea_orm::{TransactionTrait, sea_query::Expr};
    use tokio::time::{advance, pause, timeout};

    #[tokio::test]
    async fn p4_draft_wake_exposes_only_the_viewers_version() {
        let (_dir, s, id, owner, member) = super::super::tests::sponsored_room().await;
        let owner_auth = session(&s).await;
        crate::accounts::auth::start_session(&s, &member.user.id, &s.db)
            .await
            .unwrap();
        let member_session = sessions::Entity::find()
            .filter(sessions::Column::UserId.eq(member.user.id))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let mut owner_stream = push(s.clone(), owner.clone(), id, owner_auth, 0)
            .await
            .unwrap()
            .into_body();
        let mut member_stream = push(
            s.clone(),
            member,
            id,
            StreamCredential::Session(member_session.id.into()),
            0,
        )
        .await
        .unwrap()
        .into_body();
        for body in [&mut owner_stream, &mut member_stream] {
            assert!(frame(body).await.starts_with("retry:"));
            page(body).await;
        }
        drafts::save(
            State(s.clone()),
            owner,
            Path(("1".into(), id)),
            Json(
                serde_json::from_value(json!({"version":0,"body":{"prompt":"private wake text"}}))
                    .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(frame(&mut owner_stream).await, "event: draft\ndata: 1\n\n");
        assert!(
            timeout(Duration::from_millis(250), member_stream.frame())
                .await
                .is_err()
        );
    }

    async fn session(s: &AppState) -> StreamCredential {
        crate::accounts::auth::start_session(s, &1.into(), &s.db)
            .await
            .unwrap();
        let row = sessions::Entity::find().one(&s.db).await.unwrap().unwrap();
        StreamCredential::Session(row.id.into())
    }

    async fn open(
        s: &AppState,
        id: Id,
        after: Option<i64>,
        last: Option<&str>,
        auth: Option<StreamCredential>,
    ) -> Result<Response> {
        let mut headers = HeaderMap::new();
        if let Some(last) = last {
            headers.insert("last-event-id", last.parse().unwrap());
        }
        changes(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id)),
            Query(ChangesQuery { after }),
            headers,
            auth.map(Extension),
        )
        .await
    }

    async fn frame(body: &mut Body) -> String {
        let bytes = timeout(Duration::from_secs(4), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn page(body: &mut Body) -> Value {
        let raw = frame(body).await;
        assert!(raw.starts_with("event: events\n"));
        let data: Value =
            serde_json::from_str(raw.lines().find_map(|l| l.strip_prefix("data: ")).unwrap())
                .unwrap();
        assert!(raw.contains(&format!("\nid: {}\n", data["next"])));
        data
    }

    async fn append(s: &AppState, id: Id, range: std::ops::RangeInclusive<i64>, event: Value) {
        let tx = s.db.begin().await.unwrap();
        let end = *range.end();
        events::Entity::insert_many(range.map(|sequence| {
            events::Model {
                id: sequence,
                conversation_id: id.into(),
                workspace_id: 1,
                turn_id: 1,
                sequence,
                payload: event.to_string(),
                created_at: db::now(),
            }
            .into_active_model()
        }))
        .exec(&tx)
        .await
        .unwrap();
        conversations::Entity::update_many()
            .col_expr(conversations::Column::NextSequence, Expr::value(end))
            .col_expr(conversations::Column::Version, Expr::value(end + 1))
            .filter(conversations::Column::Id.eq(i64::from(id)))
            .exec(&tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn p1_stream_legacy_bytes_and_cursor_errors() {
        let (_dir, s, id) = seeded().await;
        let rev = revision(&s.db, &admin(1), id).await.unwrap();
        let response = open(&s, id, None, Some("bad"), None).await.unwrap();
        assert!(!response.headers().contains_key("x-accel-buffering"));
        let mut body = response.into_body();
        assert_eq!(
            frame(&mut body).await,
            format!("event: ready\ndata: {rev}\n\n")
        );
        append(&s, id, 1..=1, json!({"type":"text"})).await;
        let rev = revision(&s.db, &admin(1), id).await.unwrap();
        assert_eq!(
            frame(&mut body).await,
            format!("event: changed\ndata: {rev}\n\n")
        );
        assert_eq!(
            open(&s, id, Some(0), None, None).await.unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        let auth = session(&s).await;
        for (after, last) in [
            (-1, "0"),
            (0, "-1"),
            (0, ""),
            (0, "x"),
            (0, "9223372036854775808"),
        ] {
            assert_eq!(
                open(&s, id, Some(after), Some(last), Some(auth))
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        for query in [
            "after=x",
            "after=",
            "after=9223372036854775808",
            "after=1&after=2",
        ] {
            let uri = format!("/?{query}").parse().unwrap();
            assert!(axum::extract::Query::<ChangesQuery>::try_from_uri(&uri).is_err());
        }
    }

    #[tokio::test]
    async fn p1_stream_empty_resume_and_reset() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        let response = open(&s, id, Some(0), None, Some(auth)).await.unwrap();
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        assert_eq!(
            response.headers()["cache-control"],
            "no-cache, no-transform"
        );
        let mut body = response.into_body();
        assert!(
            frame(&mut body)
                .await
                .starts_with("retry: 1000\nevent: ready\ndata: ")
        );
        assert_eq!(
            page(&mut body).await,
            json!({"items":[],"next":0,"has_more":false})
        );
        append(&s, id, 1..=2, json!({"type":"text"})).await;
        let mut body = open(&s, id, Some(99), Some("1"), Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        assert_eq!(
            page(&mut body).await,
            history_page(&s.db, id, 1).await.unwrap()
        );
        for (after, last) in [(3, None), (0, Some("3"))] {
            let mut body = open(&s, id, Some(after), last, Some(auth))
                .await
                .unwrap()
                .into_body();
            frame(&mut body).await;
            assert_eq!(
                page(&mut body).await,
                json!({"items":[],"next":2,"has_more":false,"reset":true})
            );
            assert!(frame(&mut body).await.starts_with("event: changed\n"));
        }
    }

    #[tokio::test]
    async fn p1_stream_drains_preview_pages_without_wakes() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        append(&s, id, 1..=201, json!({"type":"text"})).await;
        let mut body = push(s.clone(), admin(1), id, auth, 0)
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        let start = Instant::now();
        let first = page(&mut body).await;
        assert_eq!(first["next"], 200);
        assert_eq!(first["has_more"], true);
        append(
            &s,
            id,
            202..=202,
            json!({"type":"tool","output":{"text":"x".repeat(2048)}}),
        )
        .await;
        let second = timeout(Duration::from_millis(500), page(&mut body))
            .await
            .unwrap();
        assert!(start.elapsed() >= Duration::from_millis(50));
        assert_eq!(second, history_page(&s.db, id, 200).await.unwrap());
        assert_eq!(second["items"][1]["event"]["output"]["truncated"], true);
        assert!(frame(&mut body).await.starts_with("event: changed\n"));
    }

    #[tokio::test]
    async fn history_bytes_events_follow_the_encoded_page_budget() {
        let (_dir, s, id) = seeded().await;
        append(
            &s,
            id,
            1..=3,
            json!({"type":"text","text":"文".repeat(190_000)}),
        )
        .await;
        for after in 0..3 {
            let page = history_page(&s.db, id, after).await.unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() <= 1024 * 1024);
            assert_eq!(page["items"].as_array().unwrap().len(), 1);
            assert_eq!(page["next"], after + 1);
            assert_eq!(page["has_more"], after < 2);
        }
    }

    #[tokio::test]
    async fn p1_stream_oversized_tool_is_alone_and_previewed() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        append(&s, id, 1..=1, json!({"type":"text"})).await;
        append(
            &s,
            id,
            2..=2,
            json!({"type":"tool","output":{"text":"x".repeat(4 * 1024 * 1024)}}),
        )
        .await;
        append(&s, id, 3..=3, json!({"type":"text"})).await;
        let mut body = push(s.clone(), admin(1), id, auth, 0)
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        for n in 1..=3 {
            let data = page(&mut body).await;
            assert_eq!(data["next"], n);
            assert_eq!(data["has_more"], n < 3);
            if n == 2 {
                assert_eq!(data["items"][0]["event"]["output"]["truncated"], true);
            }
        }
    }

    #[tokio::test]
    async fn p1_stream_idle_releases_pool_and_lag_checks_state() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        let mut body = push(s.clone(), admin(1), id, auth, 0)
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        page(&mut body).await;
        append(&s, id, 1..=1, json!({"type":"text"})).await;
        s.wake_conversation_local(0, WakeKind::State);
        assert!(
            timeout(Duration::from_millis(80), body.frame())
                .await
                .is_err()
        );
        let pool = s.db.get_sqlite_connection_pool();
        assert_eq!(pool.num_idle(), pool.size() as usize);
        for _ in 0..1025 {
            s.wake_conversation_local(0, WakeKind::Event);
        }
        assert_eq!(
            timeout(Duration::from_millis(250), page(&mut body))
                .await
                .unwrap()["next"],
            1
        );
        assert!(
            timeout(Duration::from_millis(250), frame(&mut body))
                .await
                .unwrap()
                .starts_with("event: changed\n")
        );
    }

    #[tokio::test]
    async fn p1_stream_state_overrides_text_and_periodic_read_recovers_missed_commits() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        let mut body = open(&s, id, Some(0), None, Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        page(&mut body).await;
        for n in 1..=3 {
            // Before the write: a slow one already uses up part of the reading interval.
            let start = Instant::now();
            append(&s, id, n..=n, json!({"type":"text"})).await;
            if n != 3 {
                s.wake_conversation_local(id.into(), WakeKind::Event);
            }
            if n == 2 {
                s.wake_conversation_local(id.into(), WakeKind::State);
            }
            assert_eq!(page(&mut body).await["next"], n);
            if n == 3 {
                assert!(start.elapsed() >= Duration::from_millis(1100));
            }
            if n != 1 {
                assert!(frame(&mut body).await.starts_with("event: changed\n"));
            }
        }
    }

    #[tokio::test]
    async fn p1_stream_revocation_before_first_page_and_slow_pull() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        append(&s, id, 1..=201, json!({"type":"text"})).await;
        let mut slow = open(&s, id, Some(0), None, Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut slow).await;
        assert_eq!(page(&mut slow).await["next"], 200);
        let mut first = open(&s, id, Some(0), None, Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut first).await;
        sessions::Entity::delete_many().exec(&s.db).await.unwrap();
        assert!(first.frame().await.is_none());
        jump(900).await;
        assert!(slow.frame().await.is_none());
    }

    #[tokio::test]
    async fn e3_stream_sends_only_selected_output_and_rechecks_access() {
        use crate::entities::ai_step_outputs as outputs;
        use std::sync::{Arc, Mutex};
        let (_dir, mut s, id) = seeded().await;
        let sql = Arc::new(Mutex::new(Vec::new()));
        let observed = sql.clone();
        Arc::get_mut(&mut s)
            .unwrap()
            .db
            .set_metric_callback(move |info| {
                observed.lock().unwrap().push(info.statement.sql.clone());
            });
        let turn = crate::conversations::tests::sent(&s, id, "selected-output").await;
        let (row, _, _) = super::super::run::claim(&s, turn).await.unwrap().unwrap();
        let selected = json!([[row.id.to_string(), ["open"]]]).to_string();
        let selection = step_outputs::Selection::parse(Some(&selected)).unwrap();
        let auth = session(&s).await;
        let mut body = push_selected(s.clone(), admin(1), id, auth, 0, selection)
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        assert_eq!(page(&mut body).await["step_outputs"], json!([]));

        for item in ["open", "closed"] {
            outputs::Entity::insert(
                outputs::Model {
                    turn_id: row.id,
                    item_id: item.into(),
                    workspace_id: row.workspace_id,
                    conversation_id: row.conversation_id,
                    body: format!("{item}\n"),
                    truncated: false,
                    created_at: 1,
                    updated_at: 1,
                    created_by: 0,
                    updated_by: 0,
                }
                .into_active_model(),
            )
            .exec_without_returning(&s.db)
            .await
            .unwrap();
        }
        sql.lock().unwrap().clear();
        s.wake_conversation_local(id.into(), WakeKind::Output);
        let tail = timeout(Duration::from_millis(700), frame(&mut body))
            .await
            .unwrap();
        let payload = tail.strip_prefix("event: step_outputs\ndata: ").unwrap();
        let items: Vec<Value> = serde_json::from_str(payload).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["text"], "open\n");
        {
            let statements = sql.lock().unwrap();
            assert!(statements.len() <= 10);
            assert_eq!(
                statements
                    .iter()
                    .filter(|sql| sql.contains("ai_step_outputs"))
                    .count(),
                1
            );
            assert!(!statements.iter().any(|sql| sql.contains("ai_events")));
        }

        outputs::Entity::delete_by_id((row.id, "open".to_owned()))
            .exec(&s.db)
            .await
            .unwrap();
        s.wake_conversation_local(id.into(), WakeKind::Output);
        assert_eq!(page(&mut body).await["step_outputs"], json!([]));

        let auth = session(&s).await;
        let mut legacy = open(&s, id, Some(0), None, Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut legacy).await;
        assert!(page(&mut legacy).await.get("step_outputs").is_none());
        s.wake_conversation_local(id.into(), WakeKind::Output);
        assert!(
            timeout(Duration::from_millis(300), legacy.frame())
                .await
                .is_err()
        );

        sessions::Entity::delete_many().exec(&s.db).await.unwrap();
        jump(900).await;
        s.wake_conversation_local(id.into(), WakeKind::Output);
        assert!(body.frame().await.is_none());
    }

    async fn jump(ms: u64) {
        pause();
        advance(Duration::from_millis(ms)).await;
        tokio::time::resume();
    }

    #[tokio::test]
    async fn p1_stream_wake_between_subscription_and_read_is_retained() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        // The future itself is the barrier. Commit before its first poll.
        let opening = push(s.clone(), admin(1), id, auth, 0);
        append(&s, id, 1..=1, json!({"type":"text"})).await;
        s.wake_conversation_local(id.into(), WakeKind::State);
        let mut body = opening.await.unwrap().into_body();
        frame(&mut body).await;
        assert_eq!(page(&mut body).await["next"], 1);
        // Only the wake queued before the first read can trigger this early check.
        append(&s, id, 2..=2, json!({"type":"text"})).await;
        assert_eq!(
            timeout(Duration::from_millis(250), page(&mut body))
                .await
                .unwrap()["next"],
            2
        );
        assert!(frame(&mut body).await.starts_with("event: changed\n"));
    }

    #[tokio::test]
    async fn p1_stream_text_revision_deadline_ping_and_lifetime() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        let mut body = open(&s, id, Some(0), None, Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        page(&mut body).await;
        append(&s, id, 1..=1, json!({"type":"text"})).await;
        s.wake_conversation_local(id.into(), WakeKind::Event);
        page(&mut body).await;
        jump(1000).await;
        assert!(
            timeout(Duration::from_millis(250), frame(&mut body))
                .await
                .unwrap()
                .starts_with("event: changed\n")
        );
        jump(9000).await;
        assert_eq!(frame(&mut body).await, "event: ping\ndata:\n\n");
        jump(590000).await;
        assert!(body.frame().await.is_none());
    }

    #[tokio::test]
    async fn p1_stream_revocation_ends_an_idle_stream() {
        let (_dir, s, id) = seeded().await;
        let auth = session(&s).await;
        let mut body = open(&s, id, Some(0), None, Some(auth))
            .await
            .unwrap()
            .into_body();
        frame(&mut body).await;
        page(&mut body).await;
        sessions::Entity::delete_many().exec(&s.db).await.unwrap();
        // Nothing is written; the periodic read alone must notice.
        jump(1500).await;
        assert!(
            timeout(Duration::from_secs(5), body.frame())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn p1_stream_revision_ignores_the_delivery_of_a_made_decision() {
        let (_dir, s, id) = seeded().await;
        let turn = crate::conversations::tests::sent(&s, id, "decisions").await;
        let mut seen = vec![];
        for item in [
            json!({"decision":null,"dispatching":false,"sent":false}),
            json!({"decision":true,"dispatching":false,"sent":false}),
            json!({"decision":true,"dispatching":true,"sent":false}),
            json!({"decision":true,"dispatching":true,"sent":true}),
            json!({"decision":true,"dispatching":true,"sent":true,"resolved":"dismissed"}),
        ] {
            turns::Entity::update_many()
                .col_expr(
                    turns::Column::Decisions,
                    sea_orm::sea_query::Expr::value(json!({"r":item}).to_string()),
                )
                .filter(turns::Column::Id.eq(turn))
                .exec(&s.db)
                .await
                .unwrap();
            seen.push(revision(&s.db, &admin(1), id).await.unwrap());
        }
        assert_ne!(seen[0], seen[1], "a decision is shown at once");
        assert_eq!(seen[1], seen[2]);
        assert_eq!(seen[2], seen[3]);
        assert_ne!(seen[3], seen[4], "an expiry is shown at once");
    }

    #[tokio::test(start_paused = true)]
    async fn p1_stream_check_counts_from_its_start() {
        // A slow check is fine while it is still recent; an old one is not.
        for (took, allowed) in [(100, true), (899, true), (900, false), (5000, false)] {
            let start = Instant::now();
            let result = fresh(start, async {
                tokio::time::sleep(Duration::from_millis(took)).await;
                Some(())
            })
            .await;
            assert_eq!(result.is_some(), allowed, "{took}");
            assert!(start.elapsed() <= CHECK_LIFE);
        }
    }
}
