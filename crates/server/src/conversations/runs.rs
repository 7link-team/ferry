//! Execution trees: every message that started work is a root; under it are
//! the Agent turns it asked for, the turns those relayed to, and the CLI
//! sub-agents inside each turn. Computed from turns, relay links and events;
//! nothing here is stored.
use super::*;
use crate::entities::{ai_chat_agents as agents, ai_chat_messages as chat, ai_chat_turns as links};
use std::collections::{BTreeMap, HashSet};

const ACTIVE: [&str; 5] = ["queued", "running", "stopping", "held", "waiting"];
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
        out.push(json!({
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
        }));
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

/// Changes whenever the conversation, a message, or a turn's state or pending
/// decisions change. Streamed events alone do not: they arrive through /live.
async fn revision(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    viewer: Id,
) -> Result<String> {
    use sea_orm::sea_query::{Expr, Func};
    // Aggregated in the database: a long room is not read row by row.
    let (newest, edited, retracted): (Option<i64>, Option<i64>, Option<i64>) = chat::Entity::find()
        .select_only()
        .column_as(Expr::expr(Func::max(Expr::col(chat::Column::Id))), "newest")
        .column_as(
            Expr::expr(Func::max(Expr::col(chat::Column::EditedAt))),
            "edited",
        )
        .column_as(
            Expr::expr(Func::max(Expr::col(chat::Column::RetractedAt))),
            "retracted",
        )
        .filter(chat::Column::ConversationId.eq(c.id))
        .into_tuple()
        .one(conn)
        .await?
        .unwrap_or_default();
    let newest = newest.unwrap_or(0);
    let changed = edited.max(retracted).unwrap_or(0);
    let turned: Vec<(i64, String, String)> = turns::Entity::find()
        .select_only()
        .column(turns::Column::Id)
        .column(turns::Column::State)
        .column(turns::Column::Decisions)
        .filter(turns::Column::ConversationId.eq(c.id))
        .order_by_asc(turns::Column::Id)
        .into_tuple()
        .all(conn)
        .await?;
    let turned = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        turned.hash(&mut hasher);
        hasher.finish()
    };
    let read = crate::entities::ai_chat_reads::Entity::find_by_id((c.id, i64::from(viewer)))
        .one(conn)
        .await?
        .map_or(0, |row| row.message_id);
    Ok(format!("{}:{newest}:{changed}:{turned}:{read}", c.version))
}

/// How often an open change stream re-reads the revision.
const CHANGE_TICK: std::time::Duration = std::time::Duration::from_millis(1500);
/// Streams end after this long; the browser reconnects, re-authenticating.
const CHANGE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(600);

/// Server-sent `changed` events whenever the room's revision moves, so an
/// open view refreshes at once and can poll slowly while it stays connected.
/// Each node checks the database itself, so it works behind any balancer.
pub(super) async fn changes(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<
    axum::response::Sse<
        impl futures::Stream<
            Item = std::result::Result<axum::response::sse::Event, std::convert::Infallible>,
        >,
    >,
> {
    use axum::response::sse::{Event as Sse, KeepAlive};
    let c = find(&s.db, &scope, id).await?;
    let first = revision(&s.db, &c, scope.user.id).await?;
    let until = tokio::time::Instant::now() + CHANGE_LIFETIME;
    let stream = futures::stream::unfold(
        (s, scope, first, true),
        move |(s, scope, last, start)| async move {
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
                let Ok(c) = find(&s.db, &scope, id).await else {
                    return None;
                };
                let Ok(now) = revision(&s.db, &c, scope.user.id).await else {
                    continue;
                };
                if now != last {
                    let event = Sse::default().event("changed").data(now.clone());
                    return Some((Ok(event), (s, scope, now, false)));
                }
            }
        },
    );
    Ok(axum::response::Sse::new(stream).keep_alive(KeepAlive::default()))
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
        "revision": revision(&s.db, &c, scope.user.id).await?,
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
