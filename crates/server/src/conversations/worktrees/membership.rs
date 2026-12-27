use super::*;
use crate::entities::{ai_chat_members as people, ai_chat_turns as links};

pub(in crate::conversations) async fn additions(
    s: &AppState,
    scope: &Scope,
    room: Id,
    agents: Vec<String>,
) -> Result<Option<Batch>> {
    if agents.is_empty() {
        return Ok(None);
    }
    let Some(original) = trees::Entity::find()
        .filter(trees::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(trees::Column::ConversationId.eq(room))
        .order_by_asc(trees::Column::Id)
        .one(&s.db)
        .await?
    else {
        return Ok(None);
    };
    if !enabled() {
        return Err(unsupported());
    }
    let src = source(&original)?;
    let p = Probe {
        host_id: original.host_id.to_string(),
        agent_ids: agents,
        cwd: field(&src, "cwd")?.into(),
        start_ref: field(&src, "start_oid")?.into(),
    };
    let preview = preview_tree(s, scope, &p).await?.map_err(|_| conflict())?;
    if preview.oid != p.start_ref
        || preview.repo != original.repo_identity
        || preview.installation != original.installation_id
        || src["registration"] != preview.settings["registration"]
        || src["relative_dir"] != preview.relative
    {
        return Err(conflict());
    }
    let fingerprint = digest(&json!([room, preview.token(), scope.user.id, "members"]));
    Ok(Some(Batch {
        probe: p,
        preview,
        request: key(),
        fingerprint,
    }))
}

pub(in crate::conversations) async fn install(
    s: &AppState,
    tx: &DatabaseTransaction,
    scope: &Scope,
    room: Id,
    batch: Option<&Batch>,
    targets: Vec<(i64, i64)>,
) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    if !admission::managed(tx, room.into()).await? {
        return Ok(());
    }
    let batch = batch.ok_or_else(conflict)?;
    let fresh = refresh(tx, scope).await?;
    if settings(tx, &fresh, &batch.probe).await?.1 != batch.preview.settings {
        return Err(conflict());
    }
    for (member, agent) in &targets {
        if !batch.probe.agent_ids.contains(&agent.to_string())
            || available(tx, &fresh, (*agent).into()).await?.visibility != "workspace"
            || trees::Entity::find()
                .filter(trees::Column::ConversationId.eq(room))
                .filter(trees::Column::ChatAgentId.eq(*member))
                .filter(trees::Column::CurrentSlot.eq(1_i16))
                .one(tx)
                .await?
                .is_some()
        {
            return Err(conflict());
        }
    }
    batch.insert(s, tx, scope, room, targets).await
}

fn detachable(t: &trees::Model) -> bool {
    matches!(
        t.state.as_str(),
        "pending" | "ready" | "failed" | "removed" | "recycling" | "recycled" | "restoring"
    )
}

// Both the final detach and its cancellation require positive stop receipts.
async fn verify_stops(tx: &DatabaseTransaction, t: &trees::Model, src: &Value) -> Result<()> {
    let busy = || error(StatusCode::CONFLICT, "conversationExecution.busy");
    let mut seen = std::collections::HashSet::new();
    for target in src["turn_ids"].as_array().ok_or_else(busy)? {
        let turn = id(target.as_str().ok_or_else(busy)?).map_err(|_| busy())?;
        if !seen.insert(turn) {
            return Err(busy());
        }
        let row = turns::Entity::find_by_id(turn)
            .filter(turns::Column::WorkspaceId.eq(t.workspace_id))
            .filter(turns::Column::ConversationId.eq(t.conversation_id))
            .filter(turns::Column::OwnerId.eq(t.sponsor_id))
            .one(tx)
            .await?
            .ok_or_else(busy)?;
        if !row.lease_owner.is_empty()
            || !matches!(
                row.state.as_str(),
                "completed" | "cancelled" | "interrupted" | "failed" | "timed_out"
            )
        {
            return Err(busy());
        }
        match admission::turn(tx, &row).await {
            Ok(Some(owner)) if owner.id == t.id => (),
            Err(e) if e.0 != StatusCode::CONFLICT => return Err(e),
            _ => return Err(busy()),
        }
    }
    if run::agent_busy(tx, t.chat_agent_id.into()).await? {
        return Err(busy());
    }
    Ok(())
}

pub(in crate::conversations) async fn cancel_removal(
    tx: &DatabaseTransaction,
    scope: &Scope,
    member: &members::Model,
    worktree_id: &str,
    version: i64,
) -> Result<i64> {
    let expected = id(worktree_id)?;
    let mut t = admission::current(tx, member.conversation_id, member.id)
        .await?
        .ok_or_else(conflict)?;
    let mut src = source(&t)?;
    if t.id != i64::from(expected)
        || !detachable(&t)
        || t.workspace_id != i64::from(scope.workspace_id)
        || t.agent_id != member.agent_id
        || t.sponsor_id != member.added_by
        || t.version != version
        || src["removing"] != true
    {
        return Err(conflict());
    }
    if admission::live(tx, &t).await?.is_some() {
        return Err(error(StatusCode::CONFLICT, "conversationExecution.busy"));
    }
    verify_stops(tx, &t, &src).await?;
    // Stop receipts, leases and cancelled tasks belong to the execution.
    src["removing"] = json!(false);
    t.source_json = encode(&src)?;
    touch(tx, &mut t, scope.user.id.into()).await?;
    Ok(t.version)
}

async fn stopped(db: &impl ConnectionTrait, targets: &[(trees::Model, i64)]) -> Result<bool> {
    for (t, _) in targets {
        if admission::live(db, t).await?.is_some()
            || run::agent_busy(db, t.chat_agent_id.into()).await?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static RESUME_AFTER_FREEZE: std::sync::Arc<tokio::sync::Notify>;
}

/// The first transaction commits only stop intents. Never hold a workspace
/// lock across a poll or apply a stale membership delta after the wait.
pub(in crate::conversations) async fn detach(
    s: &AppState,
    scope: &Scope,
    tx: DatabaseTransaction,
    room: Id,
    rows: &[members::Model],
    version: Option<Id>,
) -> Result<DatabaseTransaction> {
    if !admission::managed(&tx, room.into()).await? {
        return Ok(tx);
    }
    let fresh = refresh(&tx, scope).await?;
    let permission = if version.is_some() {
        "conversations.update"
    } else {
        "conversations.run"
    };
    fresh.require(permission)?;
    let c = find(&tx, &fresh, room).await?;
    if version.is_some() && c.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::forbidden());
    }
    let mut targets = vec![];
    let mut changed = false;
    let mut ids = vec![];
    for a in rows {
        if a.added_by != i64::from(scope.user.id) && c.owner_id != i64::from(scope.user.id) {
            return Err(ApiError::forbidden());
        }
        let mut t = admission::current(&tx, c.id, a.id)
            .await?
            .ok_or_else(conflict)?;
        if !detachable(&t)
            || t.agent_id != a.agent_id
            || t.sponsor_id != a.added_by
            || t.workspace_id != c.workspace_id
        {
            return Err(conflict());
        }
        let turns: Vec<i64> = links::Entity::find()
            .select_only()
            .column(links::Column::Id)
            .filter(links::Column::ConversationId.eq(room))
            .filter(links::Column::ChatAgentId.eq(a.id))
            .into_tuple()
            .all(&tx)
            .await?;
        let running = turns::Entity::find()
            .filter(turns::Column::Id.is_in(turns.clone()))
            .filter(turns::Column::State.is_in(["running", "stopping"]))
            .order_by_asc(turns::Column::Id)
            .all(&tx)
            .await?;
        let mut src = source(&t)?;
        if src["removing"] == false {
            src["removing"] = json!(true);
            src["turn_ids"] = json!(running.iter().map(|r| Id::from(r.id)).collect::<Vec<_>>());
            t.source_json = encode(&src)?;
            touch(&tx, &mut t, scope.user.id.into()).await?;
            changed = true;
        }
        for row in running {
            if row.state == "running" {
                apply_cancellation(s, &tx, row).await?;
                changed = true;
            }
        }
        // An already frozen member can still have queued turns to cancel.
        if !changed {
            changed = turns::Entity::find()
                .filter(turns::Column::Id.is_in(turns.clone()))
                .filter(turns::Column::State.is_in(["queued", "held", "waiting"]))
                .one(&tx)
                .await?
                .is_some();
        }
        run::cancel_queued_for(&tx, a.id.into(), "conversations.agentRemoved").await?;
        ids.extend(turns);
        // The operation already in flight may settle once while frozen.
        // Cancellation followed by another DELETE must fence this waiter,
        // even if both attempts recorded identical stop targets.
        let final_version = if admission::live(&tx, &t).await?.is_some() {
            t.version.checked_add(1).ok_or_else(conflict)?
        } else {
            t.version
        };
        targets.push((t, final_version));
    }
    if version.is_some()
        && turns::Entity::find()
            .filter(turns::Column::ConversationId.eq(room))
            .filter(turns::Column::Id.is_not_in(ids.clone()))
            .filter(
                turns::Column::State.is_in(["queued", "held", "waiting", "running", "stopping"]),
            )
            .one(&tx)
            .await?
            .is_some()
    {
        return Err(conflict());
    }
    if targets.is_empty() {
        return Ok(tx);
    }
    tx.commit().await?;
    if changed {
        s.wake_conversation(c.id, WakeKind::State).await;
    }
    #[cfg(test)]
    if let Ok(resume) = RESUME_AFTER_FREEZE.try_with(Clone::clone) {
        resume.notified().await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(75);
    while !stopped(&s.db, &targets).await? {
        if tokio::time::Instant::now() >= deadline {
            return Err(conflict());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let fresh = refresh(&tx, scope).await?;
    fresh.require(permission)?;
    let now = find(&tx, &fresh, room).await?;
    if now.owner_id != c.owner_id || now.state != c.state || !stopped(&tx, &targets).await? {
        return Err(conflict());
    }
    if let Some(version) = version {
        let latest = people::Entity::find()
            .filter(people::Column::ConversationId.eq(room))
            .order_by_desc(people::Column::Id)
            .one(&tx)
            .await?
            .map_or(0, |m| m.id);
        if latest != i64::from(version) || has_active(&tx, room).await? {
            return Err(conflict());
        }
    }
    for (original, final_version) in targets {
        let mut t = admission::current(&tx, c.id, original.chat_agent_id)
            .await?
            .ok_or_else(conflict)?;
        let a = members::Entity::find_by_id(t.chat_agent_id)
            .filter(members::Column::ConversationId.eq(room))
            .one(&tx)
            .await?
            .ok_or_else(conflict)?;
        if !matches!(
            t.state.as_str(),
            "ready" | "failed" | "removed" | "recycled"
        ) || t.id != original.id
            || t.version != final_version
            || source(&t)?["removing"] != true
            || a.added_by != t.sponsor_id
            || a.agent_id != t.agent_id
            || a.state == "removed"
        {
            return Err(conflict());
        }
        let mut src = source(&t)?;
        let initial = source(&original)?;
        if src["turn_ids"] != initial["turn_ids"] {
            return Err(conflict());
        }
        verify_stops(&tx, &t, &src).await?;
        admission::idle(&tx, c.id, t.chat_agent_id, false).await?;
        src["removing"] = json!(false);
        src["stopped"] = json!(true);
        t.source_json = encode(&src)?;
        t.current_slot = None;
        touch(&tx, &mut t, scope.user.id.into()).await?;
    }
    Ok(tx)
}
