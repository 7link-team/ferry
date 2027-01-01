//! Checks run under the workspace transaction. A missing current slot never
//! turns a previously protected room back into an ordinary conversation.
use super::*;
use crate::entities::{
    ai_chat_actions as cards, ai_chat_agents as members, ai_chat_turns as links,
    ai_chat_worktrees as trees, ai_turn_steers as steers, conversation_worktree_operations as ops,
    hosts,
};

pub(crate) async fn managed(db: &impl ConnectionTrait, id: i64) -> Result<bool> {
    Ok(trees::Entity::find()
        .filter(trees::Column::ConversationId.eq(id))
        .one(db)
        .await?
        .is_some())
}
pub(super) async fn current(
    db: &impl ConnectionTrait,
    id: i64,
    member: i64,
) -> Result<Option<trees::Model>> {
    let tree = trees::Entity::find()
        .filter(trees::Column::ConversationId.eq(id))
        .filter(trees::Column::ChatAgentId.eq(member))
        .filter(trees::Column::CurrentSlot.eq(1_i16))
        .one(db)
        .await?;
    if tree.is_none() && managed(db, id).await? {
        return Err(conflict());
    }
    Ok(tree)
}
pub(super) async fn turn(
    db: &impl ConnectionTrait,
    row: &turns::Model,
) -> Result<Option<trees::Model>> {
    // Runs for every stored event; most rooms never had a tree.
    if !managed(db, row.conversation_id).await? {
        return Ok(None);
    }
    let member = links::Entity::find_by_id(row.id)
        .filter(links::Column::ConversationId.eq(row.conversation_id))
        .filter(links::Column::WorkspaceId.eq(row.workspace_id))
        .one(db)
        .await?
        .map_or(0, |l| l.chat_agent_id);
    let tree = current(db, row.conversation_id, member).await?;
    if tree
        .as_ref()
        .is_some_and(|t| t.workspace_id != row.workspace_id)
    {
        return Err(conflict());
    }
    // A reused member row cannot confer recovery rights over an earlier
    // incarnation. A detached tree has already sealed its stop evidence.
    if let Some(t) = &tree
        && member != 0
    {
        let history = trees::Entity::find()
            .filter(trees::Column::WorkspaceId.eq(row.workspace_id))
            .filter(trees::Column::ConversationId.eq(row.conversation_id))
            .filter(trees::Column::ChatAgentId.eq(member))
            .filter(trees::Column::CurrentSlot.is_null())
            .all(db)
            .await?;
        let key = row.id.to_string();
        for previous in history {
            let src = worktrees::source(&previous)?;
            if row.id <= t.id
                || previous.id >= t.id
                || src["turn_ids"]
                    .as_array()
                    .ok_or_else(conflict)?
                    .iter()
                    .any(|v| v.as_str() == Some(key.as_str()))
            {
                return Err(conflict());
            }
        }
    }
    Ok(tree)
}
pub(super) async fn live(
    db: &impl ConnectionTrait,
    t: &trees::Model,
) -> Result<Option<ops::Model>> {
    Ok(ops::Entity::find()
        .filter(ops::Column::WorktreeId.eq(t.id))
        .filter(ops::Column::ActiveSlot.eq(1_i16))
        .one(db)
        .await?)
}
pub(super) async fn host(db: &impl ConnectionTrait, t: &trees::Model) -> Result<hosts::Model> {
    let h = hosts::Entity::find_by_id(t.host_id)
        .filter(hosts::Column::WorkspaceId.eq(t.workspace_id))
        .one(db)
        .await?
        .ok_or_else(ApiError::missing)?;
    if h.runner_key_hash.is_empty() || worktrees::source(t)?["registration"] != h.runner_key_hash {
        return Err(conflict());
    }
    Ok(h)
}
pub(super) async fn sponsor(db: &impl ConnectionTrait, t: &trees::Model) -> Result<Scope> {
    let scope = Scope::for_actor_in(db, t.workspace_id.into(), t.sponsor_id.into()).await?;
    scope.require("hosts.update")?;
    scope.require("hosts.files")?;
    let c = find(db, &scope, t.conversation_id.into()).await?;
    if c.state != "active" || t.current_slot != Some(1) {
        return Err(conflict());
    }
    if t.chat_agent_id == 0 {
        if c.owner_id != t.sponsor_id || c.agent_id != t.agent_id {
            return Err(conflict());
        }
    } else {
        members::Entity::find_by_id(t.chat_agent_id)
            .filter(members::Column::ConversationId.eq(c.id))
            .filter(members::Column::WorkspaceId.eq(t.workspace_id))
            .filter(members::Column::State.eq("active"))
            .filter(members::Column::AgentId.eq(t.agent_id))
            .filter(members::Column::AddedBy.eq(t.sponsor_id))
            .one(db)
            .await?
            .ok_or_else(conflict)?;
    }
    let a = available(db, &scope, t.agent_id.into()).await?;
    if t.chat_agent_id != 0 && a.visibility != "workspace" {
        return Err(ApiError::forbidden());
    }
    let runtime = worktrees::runtime(db, &scope, &a, t.host_id).await?;
    if json!(runtime) != worktrees::source(t)?["runtime"] {
        return Err(conflict());
    }
    host(db, t).await?;
    Ok(scope)
}
pub(super) async fn admit(db: &impl ConnectionTrait, t: &trees::Model, queue: bool) -> Result<()> {
    if worktrees::source(t)?["removing"] != false {
        return Err(conflict());
    }
    match (t.state.as_str(), live(db, t).await?) {
        ("pending", Some(o)) if queue && o.action == "create" => (),
        ("ready", None) => {
            worktrees::binding(t)?;
        }
        _ => return Err(conflict()),
    }
    sponsor(db, t).await?;
    Ok(())
}
pub(super) async fn enqueue(db: &impl ConnectionTrait, id: i64, member: i64) -> Result<bool> {
    let Some(t) = current(db, id, member).await? else {
        return Ok(false);
    };
    if !worktrees::enabled() {
        return Err(conflict());
    }
    admit(db, &t, true).await?;
    Ok(t.state == "pending")
}
pub(super) async fn dispatch(
    db: &impl ConnectionTrait,
    row: &turns::Model,
) -> Result<Option<trees::Model>> {
    let Some(t) = turn(db, row).await? else {
        return Ok(None);
    };
    if !worktrees::enabled() || (t.chat_agent_id != 0 && row.id <= t.id) {
        return Err(conflict());
    }
    admit(db, &t, false).await?;
    if t.chat_agent_id != 0 {
        let link = links::Entity::find_by_id(row.id)
            .filter(links::Column::WorkspaceId.eq(t.workspace_id))
            .filter(links::Column::ConversationId.eq(t.conversation_id))
            .one(db)
            .await?
            .ok_or_else(conflict)?;
        if link.message_id != 0 {
            use crate::entities::ai_chat_messages as messages;
            let message = messages::Entity::find_by_id(link.message_id)
                .filter(messages::Column::ConversationId.eq(t.conversation_id))
                .filter(messages::Column::WorkspaceId.eq(t.workspace_id))
                .one(db)
                .await?
                .ok_or_else(conflict)?;
            if message.role == "user" {
                sender(db, t.workspace_id, t.conversation_id, message.owner_id).await?;
            }
        }
    }
    let scope = Scope::for_actor_in(db, row.workspace_id.into(), row.owner_id.into()).await?;
    scope.require("conversations.run")?;
    find(db, &scope, row.conversation_id.into()).await?;
    available(db, &scope, t.agent_id.into()).await?;
    Ok(Some(t))
}
pub(crate) fn unresolved(raw: &str) -> bool {
    let Ok(items) = serde_json::from_str::<HashMap<String, Value>>(raw) else {
        return true;
    };
    items.values().any(|v| {
        !v.is_object()
            || !v["tool"].is_string()
            || (!v["resolved"].is_null()
                && !matches!(
                    v["resolved"].as_str(),
                    Some("answered" | "abandoned" | "resumed" | "dismissed")
                ))
            || (!v["decision"].is_boolean() && !v["resolved"].is_string())
            || v["continuing"] == true
    })
}
pub(super) async fn idle(
    db: &impl ConnectionTrait,
    id: i64,
    member: i64,
    allow_queued: bool,
) -> Result<()> {
    check_idle(db, id, member, allow_queued, None).await
}

/// A member id can outlive several trees. Use the frozen stop receipts of
/// this tree, and exclude turns created under a subsequent incarnation.
pub(super) async fn tree_idle(
    db: &impl ConnectionTrait,
    t: &trees::Model,
    allow_queue: bool,
) -> Result<()> {
    if t.current_slot == Some(1) {
        return idle(db, t.conversation_id, t.chat_agent_id, allow_queue).await;
    }
    let src = worktrees::source(t)?;
    if t.current_slot.is_some()
        || t.chat_agent_id == 0
        || src["stopped"] != true
        || src["removing"] != false
    {
        return Err(conflict());
    }
    let next = trees::Entity::find()
        .filter(trees::Column::WorkspaceId.eq(t.workspace_id))
        .filter(trees::Column::ConversationId.eq(t.conversation_id))
        .filter(trees::Column::ChatAgentId.eq(t.chat_agent_id))
        .filter(trees::Column::Id.gt(t.id))
        .order_by_asc(trees::Column::Id)
        .one(db)
        .await?
        .map(|tree| tree.id);
    check_idle(
        db,
        t.conversation_id,
        t.chat_agent_id,
        false,
        Some((t, next)),
    )
    .await
}

async fn check_idle(
    db: &impl ConnectionTrait,
    id: i64,
    member: i64,
    allow_queued: bool,
    history: Option<(&trees::Model, Option<i64>)>,
) -> Result<()> {
    let links = links::Entity::find()
        .filter(links::Column::ConversationId.eq(id))
        .all(db)
        .await?
        .into_iter()
        .map(|l| (l.id, (l.chat_agent_id, l.workspace_id)))
        .collect::<HashMap<_, _>>();
    let mut receipts = std::collections::HashSet::new();
    if let Some((t, next)) = history {
        for receipt in worktrees::source(t)?["turn_ids"]
            .as_array()
            .ok_or_else(conflict)?
        {
            let value = receipt.as_str().ok_or_else(conflict)?;
            let turn = value.parse::<i64>().map_err(|_| conflict())?;
            if turn <= 0
                || value != turn.to_string()
                || next.is_some_and(|n| turn >= n)
                || links.get(&turn) != Some(&(member, t.workspace_id))
                || !receipts.insert(turn)
            {
                return Err(conflict());
            }
        }
    }
    let target = |turn: &i64| {
        member == 0
            || links.get(turn).is_none_or(|(m, _)| {
                *m == member && history.and_then(|(_, next)| next).is_none_or(|n| *turn < n)
            })
    };
    let busy = || error(StatusCode::CONFLICT, "conversationExecution.busy");
    for row in turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(id))
        .order_by_asc(turns::Column::Id)
        .all(db)
        .await?
    {
        if receipts.remove(&row.id)
            && history.is_none_or(|(t, _)| {
                row.workspace_id != t.workspace_id || row.owner_id != t.sponsor_id
            })
        {
            return Err(conflict());
        }
        if target(&row.id)
            && (!(matches!(
                row.state.as_str(),
                "completed" | "cancelled" | "interrupted" | "failed" | "timed_out"
            ) || (allow_queued && row.state == "queued"))
                || !row.lease_owner.is_empty()
                || unresolved(&row.decisions)
                || questions::awaiting_worker_answer(&row))
        {
            return Err(busy());
        }
    }
    if !receipts.is_empty() {
        return Err(conflict());
    }
    if cards::Entity::find()
        .filter(cards::Column::ConversationId.eq(id))
        .filter(cards::Column::State.eq("pending"))
        .all(db)
        .await?
        .iter()
        .any(|a| target(&a.turn_id))
        || steers::Entity::find()
            .filter(steers::Column::ConversationId.eq(id))
            .filter(steers::Column::State.is_in(["pending", "sending"]))
            .all(db)
            .await?
            .iter()
            .any(|a| target(&a.turn_id))
    {
        return Err(busy());
    }
    Ok(())
}
fn protected() -> ApiError {
    error(StatusCode::CONFLICT, "conversationExecution.protected")
}
async fn ensure_released(
    db: &impl ConnectionTrait,
    query: sea_orm::Select<trees::Entity>,
) -> Result<()> {
    for t in query.order_by_asc(trees::Column::Id).all(db).await? {
        if t.state != "removed"
            || live(db, &t).await?.is_some()
            || worktrees::source(&t)?["removing"] != false
        {
            return Err(protected());
        }
        tree_idle(db, &t, false).await.map_err(|e| {
            if e.0 == StatusCode::CONFLICT {
                protected()
            } else {
                e
            }
        })?;
    }
    Ok(())
}
pub(super) async fn delete(db: &impl ConnectionTrait, id: i64) -> Result<()> {
    if !managed(db, id).await? {
        return Ok(());
    }
    ensure_released(
        db,
        trees::Entity::find().filter(trees::Column::ConversationId.eq(id)),
    )
    .await?;
    idle(db, id, 0, false).await?;
    if ops::Entity::find()
        .filter(ops::Column::ConversationId.eq(id))
        .filter(ops::Column::ActiveSlot.is_not_null())
        .one(db)
        .await?
        .is_some()
    {
        return Err(protected());
    }
    ops::Entity::delete_many()
        .filter(ops::Column::ConversationId.eq(id))
        .exec(db)
        .await?;
    trees::Entity::delete_many()
        .filter(trees::Column::ConversationId.eq(id))
        .exec(db)
        .await?;
    Ok(())
}
pub(crate) async fn host_free(db: &impl ConnectionTrait, workspace: Id, host: Id) -> Result<()> {
    ensure_released(
        db,
        trees::Entity::find()
            .filter(trees::Column::WorkspaceId.eq(workspace))
            .filter(trees::Column::HostId.eq(host)),
    )
    .await
}
pub(crate) async fn agent_free(db: &impl ConnectionTrait, workspace: Id, agent: Id) -> Result<()> {
    ensure_released(
        db,
        trees::Entity::find()
            .filter(trees::Column::WorkspaceId.eq(workspace))
            .filter(trees::Column::AgentId.eq(agent)),
    )
    .await
}

pub(super) const SCHEDULABLE:&str="(NOT EXISTS (SELECT 1 FROM ai_chat_worktrees wh WHERE wh.conversation_id=ai_turns.conversation_id)
 OR EXISTS (
 SELECT 1 FROM ai_chat_worktrees w JOIN ai_conversations c ON c.id=w.conversation_id AND c.workspace_id=w.workspace_id
 LEFT JOIN ai_chat_agents m ON m.id=w.chat_agent_id AND m.conversation_id=c.id
 WHERE w.workspace_id=ai_turns.workspace_id AND w.conversation_id=ai_turns.conversation_id
 AND w.current_slot=1 AND w.state='ready' AND c.state='active'
 AND w.chat_agent_id=COALESCE((SELECT l.chat_agent_id FROM ai_chat_turns l WHERE l.id=ai_turns.id),0)
 AND (w.chat_agent_id=0 OR m.state='active')
 AND NOT EXISTS (SELECT 1 FROM conversation_worktree_operations o WHERE o.worktree_id=w.id AND o.active_slot=1)
 AND NOT EXISTS (SELECT 1 FROM ai_turns prior LEFT JOIN ai_chat_turns link ON link.id=prior.id
 WHERE prior.conversation_id=w.conversation_id AND prior.id<>ai_turns.id
 AND (link.chat_agent_id IS NULL OR link.chat_agent_id=w.chat_agent_id)
 AND (prior.state IN ('running','stopping') OR (prior.id<ai_turns.id AND prior.state IN ('queued','waiting','held'))))
 ))";
/// A sender losing access, an offline host, and a revoked sponsor are
/// distinct. Only the last condition changes the room Agent's state.
pub(super) async fn pause_revoked(s: &AppState, row: &turns::Model) -> Result<()> {
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    let Some(current) = turns::Entity::find_by_id(row.id)
        .filter(turns::Column::State.eq("queued"))
        .filter(turns::Column::Version.eq(row.version))
        .filter(turns::Column::WorkspaceId.eq(row.workspace_id))
        .one(&tx)
        .await?
    else {
        return Ok(());
    };
    let Some(t) = turn(&tx, &current).await? else {
        return Ok(());
    };
    if t.chat_agent_id == 0 || t.state != "ready" || worktrees::source(&t)?["removing"] != false {
        return Ok(());
    }
    let allowed: Result<()> = async {
        let scope = Scope::for_actor_in(&tx, t.workspace_id.into(), t.sponsor_id.into()).await?;
        scope.require("hosts.files")?;
        scope.require("hosts.update")?;
        scope.require("conversations.run")?;
        find(&tx, &scope, t.conversation_id.into()).await?;
        if usable(&tx, &scope, t.agent_id.into()).await?.visibility != "workspace" {
            return Err(ApiError::forbidden());
        }
        Ok(())
    }
    .await;
    match allowed {
        Ok(()) => return Ok(()),
        Err(e) if matches!(e.0, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) => (),
        Err(e) => return Err(e),
    }
    if members::Entity::update_many()
        .col_expr(
            members::Column::State,
            sea_orm::sea_query::Expr::value("paused"),
        )
        .filter(members::Column::Id.eq(t.chat_agent_id))
        .filter(members::Column::ConversationId.eq(t.conversation_id))
        .filter(members::Column::AddedBy.eq(t.sponsor_id))
        .filter(members::Column::State.eq("active"))
        .exec(&tx)
        .await?
        .rows_affected
        == 1
    {
        worktrees::bump(&tx, t.conversation_id).await?;
    }
    tx.commit().await?;
    Ok(())
}
pub(super) async fn candidates(s: &AppState, slots: Option<u64>) -> Result<Vec<turns::Model>> {
    use crate::entities::ai_turn_retries as retry;
    use sea_orm::QueryTrait;
    let mut after = 0_i64;
    let mut rows = vec![];
    loop {
        let page = turns::Entity::find()
            .filter(sea_orm::Condition::any()
                .add(turns::Column::State.eq("queued"))
                .add(sea_orm::Condition::all()
                    .add(turns::Column::State.eq(super::retries::WAITING))
                    .add(turns::Column::Id.in_subquery(retry::Entity::find()
                        .select_only()
                        .column(retry::Column::TurnId)
                        .filter(retry::Column::NextAttemptAt.lte(db::now()))
                        .into_query())))
                .add(sea_orm::Condition::all()
                    .add(turns::Column::State.is_in(["running","stopping"]))
                    .add(turns::Column::ExpiresAt.lt(db::now()))
                    .add(sea_orm::sea_query::Expr::cust("NOT EXISTS (SELECT 1 FROM ai_chat_worktrees wt WHERE wt.conversation_id=ai_turns.conversation_id)"))))
            .filter(turns::Column::Id.gt(after))
            .filter(sea_orm::sea_query::Expr::cust(SCHEDULABLE))
            .order_by_asc(turns::Column::Id)
            .limit(100)
            .all(&s.db)
            .await?;
        let last = page.len() < 100;
        for row in page {
            after = row.id;
            match dispatch(&s.db, &row).await {
                Ok(Some(t)) => {
                    let Ok(h) = host(&s.db, &t).await else {
                        continue;
                    };
                    let installation = if worktrees::requires_recycle(&s.db, t.id).await? {
                        crate::hosts::runner::recycle_installation(s, &h).await
                    } else {
                        crate::hosts::runner::worktree_installation(s, &h).await
                    };
                    if !installation.is_ok_and(|id| id == t.installation_id) {
                        continue;
                    }
                }
                Err(e) => {
                    if matches!(e.0, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
                        pause_revoked(s, &row).await?;
                    }
                    continue;
                }
                Ok(None) => (),
            }
            // A queued sibling blocked by an earlier turn cannot use a slot.
            if matches!(row.state.as_str(), "queued" | super::retries::WAITING)
                && super::run::preceding_turn(&s.db, &row).await?
            {
                continue;
            }
            rows.push(row);
            if slots.is_some_and(|limit| rows.len() as u64 >= limit) {
                return Ok(rows);
            }
        }
        if last {
            return Ok(rows);
        }
    }
}

fn path_key(path: &str) -> String {
    let path = path.replace('\\', "/");
    if path.as_bytes().get(1) == Some(&b':') {
        path.to_lowercase()
    } else {
        path
    }
}
pub(super) async fn protected_native(
    db: &impl ConnectionTrait,
    host: &hosts::Model,
    session: &str,
    cwd: &str,
) -> Result<bool> {
    if let Ok(id) = uuid::Uuid::parse_str(session) {
        if crate::terminal_conversations::native_id_claimed(db, id).await? {
            return Ok(true);
        }
    }
    protected_worktree_native(db, host, session, cwd).await
}

pub(crate) async fn claimed_terminal_ids<'a>(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<std::collections::HashSet<uuid::Uuid>> {
    let ids = ids
        .into_iter()
        .filter_map(|id| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    Ok(crate::terminal_conversations::native_ids_claimed(db, ids).await?)
}

pub(super) async fn protected_worktree_native(
    db: &impl ConnectionTrait,
    host: &hosts::Model,
    session: &str,
    cwd: &str,
) -> Result<bool> {
    // Independent registrations (even in different workspaces) may
    // resolve to the same CLI home. This search only ever returns a veto.
    let trees = trees::Entity::find().all(db).await?;
    if trees.is_empty() {
        return Ok(false);
    }
    if !session.is_empty()
        && turns::Entity::find()
            .filter(sea_orm::sea_query::Expr::cust("EXISTS (SELECT 1 FROM ai_chat_worktrees wt WHERE wt.workspace_id=ai_turns.workspace_id AND wt.conversation_id=ai_turns.conversation_id)"))
            .filter(
                sea_orm::Condition::any()
                    .add(turns::Column::NativeSessionId.eq(session))
                    .add(turns::Column::CandidateSession.eq(session)),
            )
            .one(db)
            .await?
            .is_some()
    {
        return Ok(true);
    }
    let cwd = path_key(cwd);
    for t in trees {
        if t.host_id == host.id
            && (t.workspace_id != host.workspace_id
                || worktrees::source(&t)?["registration"] != host.runner_key_hash)
        {
            return Ok(true);
        }
        // The reserved namespace exists before the first successful binding.
        for name in ["worktrees", "worktree-recycle"] {
            let locator = format!("/{name}/{}/{}", t.workspace_id, t.id);
            if cwd.ends_with(&locator) || cwd.contains(&format!("{locator}/")) {
                return Ok(true);
            }
        }
        if let Some(raw) = t.binding_json {
            let b: Value = serde_json::from_str(&raw).map_err(|_| conflict())?;
            if let Some(dir) = b["binding"]["canonical_directory"].as_str() {
                let root = path_key(dir);
                if cwd == root || cwd.starts_with(&format!("{root}/")) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub(crate) async fn terminal_worktree_overlap(
    db: &impl ConnectionTrait,
    host: &hosts::Model,
    cwd: &str,
) -> Result<bool> {
    for tree in trees::Entity::find()
        .filter(trees::Column::HostId.eq(host.id))
        .filter(trees::Column::State.ne("removed"))
        .all(db)
        .await?
    {
        if tree.workspace_id != host.workspace_id {
            return Ok(true);
        }
        let source = worktrees::source(&tree)?;
        let root = source["cwd"].as_str().ok_or_else(conflict)?;
        if worktrees::overlaps_directory(root, cwd) {
            return Ok(true);
        }
        if let Some(binding) = tree.binding_json {
            let binding: Value = serde_json::from_str(&binding).map_err(|_| conflict())?;
            let root = binding["binding"]["canonical_directory"]
                .as_str()
                .ok_or_else(conflict)?;
            if worktrees::overlaps_directory(root, cwd) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
// A different registration may share the same CLI history. The old
// namespace remains protected even after a successful restore.
pub(super) async fn native_requires_recycle(db: &impl ConnectionTrait) -> Result<bool> {
    Ok(ops::Entity::find()
        .filter(ops::Column::Action.is_in(["recycle", "restore"]))
        .one(db)
        .await?
        .is_some()
        || trees::Entity::find()
            .filter(trees::Column::State.is_in(["recycling", "recycled", "restoring"]))
            .one(db)
            .await?
            .is_some())
}
pub(super) async fn native_host(
    s: &AppState,
    host: &hosts::Model,
) -> Result<Option<(String, bool)>> {
    if trees::Entity::find().one(&s.db).await?.is_none() {
        return Ok(None);
    }
    // Only a negotiated Runner can distinguish records protected by another
    // installation. Server matching alone cannot detect aliases.
    let recycle = native_requires_recycle(&s.db).await?;
    let installation = if recycle {
        crate::hosts::runner::recycle_installation(s, host).await?
    } else {
        crate::hosts::runner::worktree_installation(s, host).await?
    };
    native_origin(&s.db, host, Some((&installation, recycle))).await?;
    Ok(Some((installation, recycle)))
}
pub(super) async fn native_origin(
    db: &impl ConnectionTrait,
    host: &hosts::Model,
    installation: Option<(&str, bool)>,
) -> Result<()> {
    let mut query = trees::Entity::find();
    if let Some((id, recycle)) = installation {
        if !recycle && native_requires_recycle(db).await? {
            return Err(conflict());
        }
        query = query
            .filter(trees::Column::HostId.eq(host.id))
            .filter(trees::Column::InstallationId.ne(id));
    }
    if query.one(db).await?.is_some() {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn sender(
    db: &impl ConnectionTrait,
    workspace: i64,
    room: i64,
    user: i64,
) -> Result<()> {
    let actor = Scope::for_actor_in(db, workspace.into(), user.into()).await?;
    actor.require("conversations.run")?;
    find(db, &actor, room.into()).await?;
    Ok(())
}
pub(super) async fn message(db: &impl ConnectionTrait, c: &conversations::Model) -> Result<()> {
    // Pure human messages have no execution target. queue_turn checks each
    // addressed Agent separately in the same transaction.
    if trees::Entity::find()
        .filter(trees::Column::ConversationId.eq(c.id))
        .filter(trees::Column::CurrentSlot.eq(1_i16))
        .all(db)
        .await?
        .iter()
        .any(|t| t.workspace_id != c.workspace_id || c.state != "active")
    {
        return Err(conflict());
    }
    Ok(())
}
pub(super) async fn change(db: &impl ConnectionTrait, room: i64) -> Result<()> {
    if !managed(db, room).await? {
        return Ok(());
    }
    idle(db, room, 0, false).await?;
    for t in trees::Entity::find()
        .filter(trees::Column::ConversationId.eq(room))
        .filter(trees::Column::CurrentSlot.eq(1_i16))
        .all(db)
        .await?
    {
        if live(db, &t).await?.is_some()
            || worktrees::source(&t)?["removing"] != false
            || !matches!(t.state.as_str(), "ready" | "failed" | "removed")
        {
            return Err(conflict());
        }
    }
    Ok(())
}

pub(crate) async fn reconnect(
    s: &AppState,
    workspace: Id,
    id: Id,
    registration: &str,
    installation: Option<&str>,
    fence: Option<&str>,
    current: impl Fn() -> bool,
) -> Result<()> {
    if trees::Entity::find()
        .filter(trees::Column::HostId.eq(id))
        .one(&s.db)
        .await?
        .is_none()
    {
        return Ok(());
    }
    let installation = installation.filter(|v| {
        uuid::Uuid::parse_str(v).is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == *v)
    });
    let mut after = 0_i64;
    loop {
        let tx = crate::variables::transaction(s, workspace).await?;
        if !current() {
            return Err(conflict());
        }
        let mut query = hosts::Entity::find_by_id(id)
            .filter(hosts::Column::WorkspaceId.eq(workspace))
            .filter(hosts::Column::RunnerKeyHash.eq(registration));
        if let Some(fence) = fence {
            query = query.filter(
                s.cluster
                    .as_ref()
                    .ok_or_else(conflict)?
                    .fence_condition(&id.to_string(), fence),
            );
        }
        query.one(&tx).await?.ok_or_else(conflict)?;
        let page = trees::Entity::find()
            .filter(trees::Column::Id.gt(after))
            .filter(trees::Column::HostId.eq(id))
            .filter(trees::Column::WorkspaceId.eq(workspace))
            .filter(trees::Column::State.is_in([
                "pending",
                "ready",
                "failed",
                "recycling",
                "recycled",
                "restoring",
            ]))
            .order_by_asc(trees::Column::Id)
            .limit(100)
            .all(&tx)
            .await?;
        let last = page.len() < 100;
        for mut t in page {
            after = t.id;
            if worktrees::source(&t)?["registration"] != registration
                || installation.is_some_and(|x| x != t.installation_id)
            {
                t.state = "orphaned".into();
                worktrees::touch(&tx, &mut t, 0).await?;
            }
        }
        if !current() {
            return Err(conflict());
        }
        tx.commit().await?;
        if last {
            return Ok(());
        }
    }
}

pub(super) async fn card(db: &impl ConnectionTrait, card: &cards::Model) -> Result<()> {
    if managed(db, card.conversation_id).await? {
        let row = turns::Entity::find_by_id(card.turn_id)
            .filter(turns::Column::ConversationId.eq(card.conversation_id))
            .one(db)
            .await?
            .ok_or_else(conflict)?;
        dispatch(db, &row).await?;
    }
    Ok(())
}
pub(crate) async fn host_update(db: &impl ConnectionTrait, host: &hosts::Model) -> Result<()> {
    for t in trees::Entity::find()
        .filter(trees::Column::WorkspaceId.eq(host.workspace_id))
        .filter(trees::Column::HostId.eq(host.id))
        .filter(trees::Column::State.ne("removed"))
        .all(db)
        .await?
    {
        if worktrees::source(&t)?["registration"] != host.runner_key_hash
            || !matches!(
                t.state.as_str(),
                "pending"
                    | "ready"
                    | "failed"
                    | "orphaned"
                    | "recycling"
                    | "recycled"
                    | "restoring"
            )
        {
            return Err(conflict());
        }
    }
    Ok(())
}
