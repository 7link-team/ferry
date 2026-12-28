//! Durable issue-before-send and inspect-only takeover.
use super::*;
use ops::Column as O;
use sea_orm::sea_query::{Expr, ExprTrait};
const LEASE: i64 = 30000;

fn descriptor(t: &trees::Model) -> Result<worktree::Tree> {
    Ok(worktree::Tree {
        worktree_id: t.id.to_string(),
        repo_identity: t.repo_identity.clone(),
        branch: t.branch.clone(),
        relative_dir: field(&source(t)?, "relative_dir")?.into(),
    })
}
pub(super) fn request(
    t: &trees::Model,
    action: &str,
    operation: Option<(i64, i64, &str)>,
    data: Option<Value>,
) -> Result<worktree::Request> {
    if action == "remove" && data.as_ref().is_none_or(|v| v["recheck_only"] != true) {
        return Err(conflict());
    }
    let allowed = match action {
        "head" => matches!(t.state.as_str(), "ready" | "recycled"),
        "diff" => t.state == "ready",
        "inspect" => operation.is_some_and(|(_, _, original)| {
            if original == "turn" {
                t.state == "ready"
            } else {
                compatible(
                    t,
                    if original == "index_update" {
                        "commit"
                    } else {
                        original
                    },
                )
            }
        }),
        "index_preview" | "index_update" => compatible(t, "commit"),
        _ => compatible(t, action),
    };
    if !allowed {
        return Err(conflict());
    }
    let src = source(t)?;
    let mut v = json!({"request_id":key(),"installation_id":t.installation_id,"workspace_id":Id::from(t.workspace_id),"host_id":Id::from(t.host_id),"conversation_id":Id::from(t.conversation_id),"chat_agent_id":Id::from(t.chat_agent_id),"agent_id":Id::from(t.agent_id),"runtime":src["runtime"],"tree":descriptor(t)?,"start_oid":src["start_oid"],"operation":action});
    if let Some((id, generation, original)) = operation {
        v["operation_id"] = json!(Id::from(id));
        v["generation"] = json!(generation);
        if action == "inspect" {
            v["original"] = json!(original);
            v["seal_if_absent"] = json!(true);
        } else {
            v["fingerprint"] = json!("");
        }
    }
    if action == "create" {
        v["source_cwd"] = src["cwd"].clone();
        v["start_ref"] = src["start_ref"].clone();
    } else if action != "inspect" && t.binding_json.is_some() {
        v["binding"] = binding(t)?["binding"].clone();
    }
    if let Some(extra) = data {
        for name in [
            "expected_head",
            "index_token",
            "message",
            "recheck_only",
            "path",
            "path_token",
        ] {
            if !Value::is_null(&extra[name]) {
                v[name] = extra[name].clone();
            }
        }
        if let Some(kind) = index_kind(&extra) {
            v["kind"] = json!(kind);
        }
    }
    let mut req: worktree::Request = serde_json::from_value(v).map_err(|_| conflict())?;
    let hash = req.fingerprint();
    match &mut req {
        worktree::Request::Create { fingerprint, .. }
        | worktree::Request::Recycle { fingerprint, .. }
        | worktree::Request::Restore { fingerprint, .. }
        | worktree::Request::Remove { fingerprint, .. }
        | worktree::Request::Commit { fingerprint, .. }
        | worktree::Request::IndexUpdate { fingerprint, .. } => *fingerprint = hash,
        _ => (),
    }
    Ok(req)
}
pub(in crate::conversations) async fn attach(
    s: &AppState,
    row: &turns::Model,
    request: &mut ferry_protocol::agent::Request,
) -> Result<()> {
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    let Some(t) = admission::dispatch(&tx, row).await? else {
        return Ok(());
    };
    turns::Entity::find_by_id(row.id)
        .filter(turns::Column::Version.eq(row.version))
        .filter(turns::Column::State.eq("running"))
        .filter(turns::Column::LeaseOwner.eq(&row.lease_owner))
        .filter(ExprTrait::gt(
            Expr::col(turns::Column::ExpiresAt),
            db::now_expr(tx.get_database_backend()),
        ))
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    if request.provider.is_some()
        || json!(request.binding) != binding(&t)?["binding"]
        || request.cwd != field(&binding(&t)?["binding"], "canonical_directory")?
        || json!(request.runtime) != source(&t)?["runtime"]
    {
        return Err(conflict());
    }
    if request.live_output {
        with_secrets(&t, row, |secrets| {
            request.live_output_secrets.0 = secrets
                .iter()
                .filter(|text| !text.is_empty())
                .map(|text| (*text).to_owned())
                .collect();
        })?;
    }
    request.execution = Some(worktree::Execution {
        operation_id: row.id.to_string(),
        generation: row.version,
        fingerprint: String::new(),
        installation_id: t.installation_id.clone(),
        workspace_id: t.workspace_id.to_string(),
        host_id: t.host_id.to_string(),
        conversation_id: t.conversation_id.to_string(),
        chat_agent_id: t.chat_agent_id.to_string(),
        agent_id: t.agent_id.to_string(),
        tree: descriptor(&t)?,
    });
    let hash = worktree::agent_fingerprint(request);
    request.execution.as_mut().ok_or_else(conflict)?.fingerprint = hash;
    Ok(())
}
/// Repeats `renew` while `work` runs, and keeps both going at the same time. A renewal awaited in
/// a branch would pause the work; if that had just been given the only SQLite connection, both
/// would wait for each other forever.
pub(super) async fn beside<T, R: Future<Output = Result<()>>>(
    work: impl Future<Output = T>,
    every: Duration,
    renew: impl Fn() -> R,
) -> Result<T> {
    tokio::pin!(work);
    loop {
        let renewal = async {
            tokio::time::sleep(every).await;
            renew().await
        };
        tokio::select! {
            value = &mut work => return Ok(value),
            result = renewal => result?,
        }
    }
}

pub(super) async fn exchange(
    s: &AppState,
    host: &hosts::Model,
    req: worktree::Request,
    write: Option<(&trees::Model, &ops::Model)>,
) -> Result<worktree::Response> {
    let v = json!(req);
    let installation = field(&v, "installation_id")?;
    let recycle = matches!(
        v["operation"].as_str(),
        Some("head" | "recycle" | "restore")
    ) || matches!(v["original"].as_str(), Some("recycle" | "restore"))
        || (v["operation"] != "probe"
            && requires_recycle(&s.db, id(field(&v["tree"], "worktree_id")?)?.into()).await?);
    let mut channel = runner::worktree_channel(s, host, installation, recycle).await?;
    let protected = write.is_some() && v["recheck_only"] != true;
    if let Some((t, o)) = write {
        authorize(s, t, o, channel.fence()).await?;
    }
    channel.send(Session::AgentWorktree(req)).await?;
    let mut permitted = false;
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(75), channel.receive())
            .await
            .map_err(|_| conflict())??;
        match frame {
            Session::ExecutionCheck(check) if protected && !permitted => {
                let (t, o) = write.ok_or_else(conflict)?;
                if !uuid(&check.challenge)
                    || check.installation_id != installation
                    || check.operation_id != o.operation_id.to_string()
                    || check.generation != o.version
                    || v["fingerprint"] != check.fingerprint
                {
                    return Err(conflict());
                }
                permitted = (v["operation"] != "index_update" || require_index(s).await.is_ok())
                    && authorize(s, t, o, channel.fence()).await.is_ok();
                channel
                    .send(Session::ExecutionPermit(worktree::Permit {
                        operation_id: check.operation_id,
                        generation: check.generation,
                        challenge: check.challenge,
                        installation_id: check.installation_id,
                        allow: permitted,
                    }))
                    .await?;
                if !permitted {
                    return Err(conflict());
                }
            }
            Session::AgentWorktreeResult(a)
                if v["request_id"] == a.request_id
                    && v["operation"] == a.operation
                    && a.installation_id == installation
                    && json!(a.operation_id) == v["operation_id"]
                    && json!(a.generation) == v["generation"] =>
            {
                if protected && !permitted && a.status == "ok" {
                    return Err(conflict());
                }
                if a.operation == "inspect"
                    && a.status == "ok"
                    && json!(a.original) != v["original"]
                {
                    return Err(conflict());
                }
                return Ok(a);
            }
            _ => return Err(conflict()),
        }
    }
}
fn owned(db: &impl ConnectionTrait, o: &ops::Model) -> sea_orm::Condition {
    sea_orm::Condition::all()
        .add(O::OperationId.eq(o.operation_id))
        .add(O::Version.eq(o.version))
        .add(O::State.eq(&o.state))
        .add(O::LeaseOwner.eq(o.lease_owner.clone().unwrap_or_default()))
        .add(O::ActiveSlot.eq(1_i16))
        .add(ExprTrait::gt(
            Expr::col(O::LeaseUntil),
            db::now_expr(db.get_database_backend()),
        ))
}
pub(super) fn compatible(t: &trees::Model, action: &str) -> bool {
    match (action, t.state.as_str()) {
        ("create", "pending") | ("commit", "ready") => t.current_slot == Some(1),
        ("remove", "ready" | "failed" | "recycled")
        | ("recycle", "recycling")
        | ("restore", "restoring") => true,
        _ => false,
    }
}

pub(super) async fn claim(tx: &DatabaseTransaction, o: &mut ops::Model) -> Result<()> {
    let tree = trees::Entity::find_by_id(o.worktree_id)
        .filter(trees::Column::WorkspaceId.eq(o.workspace_id))
        .filter(trees::Column::ConversationId.eq(o.conversation_id))
        .one(tx)
        .await?
        .ok_or_else(conflict)?;
    if !matches!(o.state.as_str(), "pending" | "issued" | "recovering")
        || !compatible(&tree, &o.action)
        || o.version < 1
        || o.active_slot != Some(1)
    {
        return Err(conflict());
    }
    let now = db::now_expr(tx.get_database_backend());
    let owner = key();
    let state = if o.state == "pending" {
        "pending"
    } else {
        "recovering"
    };
    let next = o.version.checked_add(1).ok_or_else(conflict)?;
    let changed = ops::Entity::update_many()
        .col_expr(O::LeaseOwner, Expr::value(owner.clone()))
        .col_expr(O::Version, Expr::value(next))
        .col_expr(O::UpdatedAt, now.clone())
        .col_expr(O::UpdatedBy, Expr::value(0_i64))
        .col_expr(O::LeaseUntil, ExprTrait::add(now.clone(), LEASE))
        .col_expr(O::State, Expr::value(state))
        .filter(O::OperationId.eq(o.operation_id))
        .filter(O::Version.eq(o.version))
        .filter(O::Action.eq(&o.action))
        .filter(O::WorktreeId.eq(o.worktree_id))
        .filter(O::State.eq(&o.state))
        .filter(O::ActiveSlot.eq(1_i16))
        .filter(ExprTrait::lte(Expr::col(O::LeaseUntil), now))
        .exec(tx)
        .await?;
    if changed.rows_affected != 1 {
        return Err(conflict());
    }
    bump(tx, o.conversation_id).await?;
    o.version = next;
    o.lease_owner = Some(owner);
    o.state = state.into();
    Ok(())
}
async fn authorize(
    s: &AppState,
    t: &trees::Model,
    o: &ops::Model,
    fence: Option<&str>,
) -> Result<()> {
    let tx = crate::variables::transaction(s, t.workspace_id.into()).await?;
    let scope = Scope::for_actor_in(&tx, t.workspace_id.into(), o.actor_id.into()).await?;
    let now = tree(&tx, &scope, t.conversation_id.into(), t.id.into()).await?;
    if !enabled() || now != *t || source(t)?["removing"] != false || !compatible(t, &o.action) {
        return Err(conflict());
    }
    let current = ops::Entity::find()
        .filter(owned(&tx, o))
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    if current.fingerprint != o.fingerprint
        || current.workspace_id != t.workspace_id
        || current.conversation_id != t.conversation_id
        || current.intent_json != o.intent_json
        || current.worktree_id != t.id
        || current.action != o.action
        || current.actor_id != o.actor_id
    {
        return Err(conflict());
    }
    let intent = decode(&current.intent_json)?;
    if matches!(o.action.as_str(), "recycle" | "restore") {
        validate_move(t, &o.action, &intent)?;
    }
    if matches!(o.action.as_str(), "commit" | "remove")
        && (intent["original_state"] != t.state
            || intent["expected_head"] != binding(t)?["head_oid"])
    {
        return Err(conflict());
    }
    if matches!(
        o.action.as_str(),
        "commit" | "remove" | "recycle" | "restore"
    ) {
        if intent["version"].as_i64().and_then(|v| v.checked_add(1)) != Some(t.version) {
            return Err(conflict());
        }
    }
    if o.action == "remove" && intent["recheck_only"] != true {
        return Err(conflict());
    }
    if let Some(fence) = fence {
        hosts::Entity::find_by_id(t.host_id)
            .filter(
                s.cluster
                    .as_ref()
                    .ok_or_else(conflict)?
                    .fence_condition(&t.host_id.to_string(), fence),
            )
            .one(&tx)
            .await?
            .ok_or_else(conflict)?;
    }
    admission::host(&tx, t).await?;
    if o.action == "create" && o.actor_id == t.sponsor_id {
        admission::sponsor(&tx, t).await?;
        if ops::Entity::find()
            .filter(O::WorktreeId.eq(t.id))
            .filter(O::OperationId.ne(o.operation_id))
            .filter(O::Action.eq("create"))
            .one(&tx)
            .await?
            .is_some()
        {
            manage(&tx, &scope, t, "create").await?;
            admission::idle(&tx, t.conversation_id, t.chat_agent_id, true).await?;
        } else {
            let first = ops::Entity::find()
                .filter(O::ConversationId.eq(t.conversation_id))
                .filter(O::WorkspaceId.eq(t.workspace_id))
                .filter(O::BatchIndex.eq(0))
                .filter(O::Action.eq("create"))
                .order_by_asc(O::OperationId)
                .one(&tx)
                .await?
                .ok_or_else(conflict)?;
            if first.request_id == o.request_id && first.actor_id == o.actor_id {
                scope.require("conversations.create")?;
            } else {
                let c = find(&tx, &scope, t.conversation_id.into()).await?;
                if t.chat_agent_id == 0 {
                    return Err(conflict());
                }
                if c.owner_id != o.actor_id || scope.require("conversations.update").is_err() {
                    scope.require("conversations.run")?;
                }
            }
        }
        if t.state != "pending" {
            return Err(conflict());
        }
    } else {
        manage(&tx, &scope, t, &o.action).await?;
        if o.action == "commit" {
            admission::sponsor(&tx, t).await?;
        }
        admission::tree_idle(&tx, t, false).await?;
    }
    Ok(())
}
async fn renew(s: &AppState, o: &ops::Model) -> Result<()> {
    let now = db::now_expr(s.db.get_database_backend());
    if ops::Entity::update_many()
        .col_expr(O::LeaseUntil, ExprTrait::add(now.clone(), LEASE))
        .col_expr(O::UpdatedAt, now)
        .filter(owned(&s.db, o))
        .exec(&s.db)
        .await?
        .rows_affected
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}
pub(in crate::conversations) async fn poll(s: &AppState) -> Result<()> {
    let rows = ops::Entity::find()
        .filter(O::ActiveSlot.eq(1_i16))
        .filter(ExprTrait::lte(
            Expr::col(O::LeaseUntil),
            db::now_expr(s.db.get_database_backend()),
        ))
        .order_by_asc(O::OperationId)
        .all(&s.db)
        .await?;
    for mut o in rows {
        let tx = crate::variables::transaction(s, o.workspace_id.into()).await?;
        let Some(t) = trees::Entity::find_by_id(o.worktree_id)
            .filter(trees::Column::ConversationId.eq(o.conversation_id))
            .filter(trees::Column::WorkspaceId.eq(o.workspace_id))
            .one(&tx)
            .await?
        else {
            continue;
        };
        if claim(&tx, &mut o).await.is_err() {
            continue;
        }
        tx.commit().await?;
        let s = s.clone();
        tokio::spawn(async move {
            if process(&s, t, o, None).await.is_err() {
                tracing::warn!("Worktree operation awaits verification");
            }
        });
    }
    Ok(())
}
pub(super) async fn process(
    s: &AppState,
    t: trees::Model,
    mut o: ops::Model,
    msg: Option<String>,
) -> Result<()> {
    if !matches!(o.state.as_str(), "pending" | "recovering") || !compatible(&t, &o.action) {
        return Err(conflict());
    }
    let recovering = o.state == "recovering";
    let mut intent = decode(&o.intent_json)?;
    let index = o.action == "commit" && index_kind(&intent).is_some();
    let operation = if index { "index_update" } else { &o.action };
    if !recovering {
        if (o.action == "remove" && intent["recheck_only"] != true)
            || (o.action == "commit" && !index && msg.is_none())
            || (index && require_index(s).await.is_err())
            || authorize(s, &t, &o, None).await.is_err()
        {
            return settle(s, &t, &o, json!({"error_code":"failed"})).await;
        }
        if let Some(message) = msg {
            intent["message"] = json!(message);
        }
    }
    let host = admission::host(&s.db, &t).await?;
    let req = request(
        &t,
        if recovering { "inspect" } else { operation },
        Some((o.operation_id, o.version, operation)),
        (!recovering).then_some(intent),
    )?;
    if !recovering {
        let tx = crate::variables::transaction(s, t.workspace_id.into()).await?;
        if ops::Entity::update_many()
            .col_expr(O::State, Expr::value("issued"))
            .col_expr(O::UpdatedAt, db::now_expr(tx.get_database_backend()))
            .filter(owned(&tx, &o))
            .exec(&tx)
            .await?
            .rows_affected
            != 1
        {
            return Err(conflict());
        }
        bump(&tx, t.conversation_id).await?;
        tx.commit().await?;
        o.state = "issued".into();
    }
    let response = beside(
        exchange(s, &host, req, (!recovering).then_some((&t, &o))),
        Duration::from_secs(10),
        || renew(s, &o),
    )
    .await?;
    if let Ok(answer) = response {
        let result = match answer.status.as_str() {
            "ok" if index
                && answer.index_outcome.is_some()
                && (!recovering || answer.outcome.as_deref() == Some("ended")) =>
            {
                answer
                    .index_outcome
                    .map(|outcome| json!({"index_outcome": outcome}))
            }
            "ok" if index && !recovering => None,
            "ok" if recovering => evidence(&json!(answer)),
            "ok" => Some(json!(worktree::Evidence {
                binding: answer.binding,
                head_oid: answer.head_oid,
                commit_oid: answer.commit_oid,
                branch_kept: answer.branch_kept,
                ..Default::default()
            })),
            "failed"
                if !recovering
                    && answer.error_code.as_deref().is_some_and(|code| {
                        !matches!(code, "missing" | "busy" | "mismatch" | "unknown")
                    }) =>
            {
                Some(json!({"error_code":answer.error_code}))
            }
            _ if answer.error_code.as_deref() == Some("binding_changed") => {
                Some(json!({"error_code":"binding_changed"}))
            }
            _ => None,
        };
        if let Some(result) = result {
            return settle(s, &t, &o, result).await;
        }
    }
    let tx = crate::variables::transaction(s, t.workspace_id.into()).await?;
    if ops::Entity::update_many()
        .col_expr(O::State, Expr::value("recovering"))
        .col_expr(O::UpdatedAt, db::now_expr(tx.get_database_backend()))
        .filter(owned(&tx, &o))
        .exec(&tx)
        .await?
        .rows_affected
        != 1
    {
        return Err(conflict());
    }
    bump(&tx, t.conversation_id).await?;
    tx.commit().await?;
    Ok(())
}
async fn bind(tx: &DatabaseTransaction, t: &trees::Model, b: &Value) -> Result<()> {
    let binding: ferry_protocol::agent::Binding =
        serde_json::from_value(b.clone()).map_err(|_| conflict())?;
    if binding.canonical_directory.is_empty() {
        return Err(conflict());
    }
    let update = |text: &str| -> Result<String> {
        let mut config: Value = serde_json::from_str(text).map_err(|_| invalid())?;
        config["cwd"] = json!(binding.canonical_directory);
        config["host_id"] = json!(Id::from(t.host_id));
        config["runner_key_hash"] = source(t)?["registration"].clone();
        config["pinned_directory"] = json!(true);
        Ok(config.to_string())
    };
    if t.chat_agent_id == 0 {
        let mut c = conversations::Entity::find_by_id(t.conversation_id)
            .filter(conversations::Column::WorkspaceId.eq(t.workspace_id))
            .one(tx)
            .await?
            .ok_or_else(conflict)?;
        c.config = update(&c.config)?;
        c.binding = b.to_string();
        c.into_active_model().reset_all().update(tx).await?;
    } else {
        let mut m = members::Entity::find_by_id(t.chat_agent_id)
            .filter(members::Column::ConversationId.eq(t.conversation_id))
            .filter(members::Column::AddedBy.eq(t.sponsor_id))
            .one(tx)
            .await?
            .ok_or_else(conflict)?;
        m.config = update(&m.config)?;
        m.binding = b.to_string();
        m.into_active_model().reset_all().update(tx).await?;
    }
    Ok(())
}
fn validate_move(t: &trees::Model, action: &str, intent: &Value) -> Result<()> {
    let original = match action {
        "recycle" => "ready",
        "restore" => "recycled",
        _ => return Err(conflict()),
    };
    if !compatible(t, action)
        || intent["original_state"] != original
        || intent["version"]
            .as_i64()
            .is_none_or(|v| v <= 0 || v >= t.version)
        || intent["expected_head"] != binding(t)?["head_oid"]
    {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn settle(
    s: &AppState,
    t: &trees::Model,
    o: &ops::Model,
    result: Value,
) -> Result<()> {
    let tx = crate::variables::transaction(s, t.workspace_id.into()).await?;
    let snapshot = t;
    let mut t = trees::Entity::find_by_id(t.id)
        .filter(trees::Column::WorkspaceId.eq(o.workspace_id))
        .filter(trees::Column::ConversationId.eq(o.conversation_id))
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    if t.installation_id != snapshot.installation_id
        || t.host_id != snapshot.host_id
        || t.repo_identity != snapshot.repo_identity
        || t.branch != snapshot.branch
        || t.chat_agent_id != snapshot.chat_agent_id
        || t.agent_id != snapshot.agent_id
        || t.sponsor_id != snapshot.sponsor_id
        || t.binding_json != snapshot.binding_json
        || t.state != snapshot.state
    {
        return Err(conflict());
    }
    let original = source(snapshot)?;
    let src = source(&t)?;
    if t.id != o.worktree_id
        || t.workspace_id != snapshot.workspace_id
        || t.conversation_id != snapshot.conversation_id
        || t.current_slot != snapshot.current_slot
        || !compatible(&t, &o.action)
        || [
            "cwd",
            "start_ref",
            "start_oid",
            "relative_dir",
            "registration",
            "runtime",
        ]
        .iter()
        .any(|k| src[*k] != original[*k])
    {
        return Err(conflict());
    }
    let stored = ops::Entity::find()
        .filter(owned(&tx, o))
        .filter(O::WorktreeId.eq(t.id))
        .filter(O::WorkspaceId.eq(t.workspace_id))
        .filter(O::ConversationId.eq(t.conversation_id))
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    if stored.action != o.action
        || stored.intent_json != o.intent_json
        || stored.actor_id != o.actor_id
        || stored.fingerprint != o.fingerprint
    {
        return Err(conflict());
    }
    let intent = decode(&stored.intent_json)?;
    if matches!(o.action.as_str(), "recycle" | "restore") {
        validate_move(&t, &o.action, &intent)?;
    }
    let fields = result.as_object().ok_or_else(conflict)?;
    let failure = if fields.contains_key("error_code") {
        let code = field(&result, "error_code")?;
        if fields.len() != 1
            || (reason(code) == "failed" && !matches!(code, "failed" | "mismatch"))
            || (o.state == "issued" && matches!(code, "missing" | "busy" | "mismatch"))
        {
            return Err(conflict());
        }
        Some(reason(code))
    } else {
        None
    };
    if !matches!(o.state.as_str(), "issued" | "recovering")
        && !(o.state == "pending" && failure.is_some())
    {
        return Err(conflict());
    }
    let mut summary = json!({});
    if result["error_code"] == "binding_changed" {
        // Identity loss is not evidence that an issued operation ended.
        if ops::Entity::update_many()
            .col_expr(O::State, Expr::value("recovering"))
            .col_expr(O::UpdatedAt, db::now_expr(tx.get_database_backend()))
            .filter(owned(&tx, o))
            .exec(&tx)
            .await?
            .rows_affected
            != 1
        {
            return Err(conflict());
        }
        t.state = "orphaned".into();
        touch(&tx, &mut t, 0).await?;
        tx.commit().await?;
        return Ok(());
    }
    if failure.is_some() {
        match o.action.as_str() {
            "create" => t.state = "failed".into(),
            "recycle" | "restore" => t.state = field(&intent, "original_state")?.into(),
            _ => (),
        }
    } else {
        let mut b = binding(&t)?;
        match o.action.as_str() {
            "create" => {
                if fields.len() != 2
                    || !oid(field(&result, "head_oid")?)
                    || result["head_oid"] != source(&t)?["start_oid"]
                    || t.current_slot != Some(1)
                {
                    return Err(conflict());
                }
                bind(&tx, &t, &result["binding"]).await?;
                b = json!({"binding":result["binding"],"head_oid":result["head_oid"]});
                t.state = "ready".into();
                summary["head_oid"] = result["head_oid"].clone();
            }
            "commit" if index_kind(&intent).is_some() => {
                if fields.len() != 1 || intent["expected_head"] != b["head_oid"] {
                    return Err(conflict());
                }
                let outcome: worktree::IndexOutcome =
                    serde_json::from_value(result["index_outcome"].clone())
                        .map_err(|_| conflict())?;
                summary["index_outcome"] = json!(outcome);
            }
            "commit" => {
                if fields.len() != 1
                    || intent["expected_head"] != b["head_oid"]
                    || !oid(field(&result, "commit_oid")?)
                    || field(&result, "commit_oid")?.len() != field(&b, "head_oid")?.len()
                {
                    return Err(conflict());
                }
                b["head_oid"] = result["commit_oid"].clone();
                summary["commit_oid"] = result["commit_oid"].clone();
                summary["head_oid"] = result["commit_oid"].clone();
            }
            "recycle" | "restore" => {
                let head = field(&result, "head_oid")?;
                let expected = field(&intent, "expected_head")?;
                if fields.len() != 2
                    || result["branch_kept"] != true
                    || !oid(head)
                    || head.len() != expected.len()
                {
                    return Err(conflict());
                }
                b["head_oid"] = json!(head);
                summary = json!({"head_oid":head,"branch_kept":true,"fast_forward":head!=expected});
                t.state = if o.action == "recycle" {
                    "recycled"
                } else {
                    "ready"
                }
                .into();
            }
            "remove" => {
                let recheck = match intent.get("recheck_only") {
                    Some(v) => v.as_bool().ok_or_else(conflict)?,
                    None => false,
                };
                if intent["expected_head"] != b["head_oid"] {
                    return Err(conflict());
                }
                let kept = result["branch_kept"].as_bool().ok_or_else(conflict)?;
                if fields.len() != 1 + usize::from(kept) {
                    return Err(conflict());
                }
                if kept {
                    let head = field(&result, "head_oid")?;
                    if !oid(head)
                        || head.len() != field(&src, "start_oid")?.len()
                        || (!recheck && intent["expected_head"] != head)
                        || intent["expected_head"]
                            .as_str()
                            .is_some_and(|old| !oid(old) || old.len() != head.len())
                    {
                        return Err(conflict());
                    }
                    if let Some(expected) = intent["expected_head"].as_str() {
                        summary["fast_forward"] = json!(expected != head);
                    }
                    if !Value::is_null(&b) {
                        b["head_oid"] = result["head_oid"].clone();
                    }
                    summary["head_oid"] = result["head_oid"].clone();
                } else if t.binding_json.is_some() || !Value::is_null(&result["head_oid"]) {
                    return Err(conflict());
                }
                summary["branch_kept"] = json!(kept);
                t.state = "removed".into();
            }
            _ => return Err(conflict()),
        }
        if !Value::is_null(&b) {
            t.binding_json = Some(encode(&b)?);
            binding(&t)?;
        }
    }
    let state = if failure.is_some() {
        "failed"
    } else {
        "succeeded"
    };
    if ops::Entity::update_many()
        .col_expr(O::State, Expr::value(state))
        .col_expr(O::Version, Expr::value(o.version + 1))
        .col_expr(O::ResultJson, Expr::value(encode(&summary)?))
        .col_expr(O::ErrorCode, Expr::value(failure.map(str::to_owned)))
        .col_expr(O::LeaseOwner, Expr::value(None::<String>))
        .col_expr(O::LeaseUntil, Expr::value(0_i64))
        .col_expr(O::ActiveSlot, Expr::value(None::<i16>))
        .col_expr(O::UpdatedAt, db::now_expr(tx.get_database_backend()))
        .filter(owned(&tx, o))
        .exec(&tx)
        .await?
        .rows_affected
        != 1
    {
        return Err(conflict());
    }
    touch(&tx, &mut t, 0).await?;
    let audit_action = match index_kind(&intent) {
        Some(worktree::IndexKind::Stage) => "stage",
        Some(worktree::IndexKind::Unstage) => "unstage",
        None => &o.action,
    };
    crate::hosts::activity_record(s,&tx,t.workspace_id.into(),(0.into(),""),audit_action,"conversations",t.conversation_id.into(),
        json!({"worktree_id":Id::from(t.id),"operation_id":Id::from(o.operation_id),"error_code":failure,"result":state})).await?;
    tx.commit().await?;
    Ok(())
}

pub(in crate::conversations) async fn recover_turn(s: &AppState, row: &turns::Model) -> Result<()> {
    if run::direct_turn_owner_alive(s, &row.lease_owner).await? {
        return Ok(());
    }
    use turns::Column as T;
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    let Some(t) = admission::turn(&tx, row).await? else {
        return Ok(());
    };
    if t.state != "ready" {
        return Err(conflict());
    }
    let now = db::now_expr(tx.get_database_backend());
    let generation = row.version.checked_add(1).ok_or_else(conflict)?;
    let lease = key();
    if turns::Entity::update_many()
        .col_expr(T::LeaseOwner, Expr::value(lease.clone()))
        .col_expr(T::Version, Expr::value(generation))
        .col_expr(T::ExpiresAt, ExprTrait::add(now.clone(), LEASE))
        .filter(T::Id.eq(row.id))
        .filter(T::WorkspaceId.eq(row.workspace_id))
        .filter(T::ConversationId.eq(row.conversation_id))
        .filter(T::State.is_in(["running", "stopping"]))
        .filter(T::State.eq(&row.state))
        .filter(T::LeaseOwner.eq(&row.lease_owner))
        .filter(T::Version.eq(row.version))
        .filter(ExprTrait::lte(Expr::col(T::ExpiresAt), now))
        .exec(&tx)
        .await?
        .rows_affected
        != 1
    {
        return Ok(());
    }
    // Only the new generation may close the old stream. Read again after
    // claiming: heartbeat and append do not increment a managed generation.
    let mut current = turns::Entity::find_by_id(row.id)
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    let mut flushed = false;
    if current.usage != "null" {
        Box::pin(run::flush_revoked(s, &tx, &mut current)).await?;
        flushed = current.usage == "null";
        run::save_turn(&tx, current, true, &lease, generation).await?;
    }
    tx.commit().await?;
    if flushed {
        s.wake_conversation(row.conversation_id, WakeKind::Event)
            .await;
    }
    let h = admission::host(&s.db, &t).await?;
    let req = request(&t, "inspect", Some((row.id, generation, "turn")), None)?;
    let renew_turn = || async {
        let now = db::now_expr(s.db.get_database_backend());
        if turns::Entity::update_many()
            .col_expr(T::ExpiresAt, ExprTrait::add(now.clone(), LEASE))
            .col_expr(T::UpdatedAt, now.clone())
            .filter(T::Id.eq(row.id))
            .filter(T::Version.eq(generation))
            .filter(T::State.eq(&row.state))
            .filter(T::LeaseOwner.eq(&lease))
            .filter(ExprTrait::gt(Expr::col(T::ExpiresAt), now))
            .exec(&s.db)
            .await?
            .rows_affected
            != 1
        {
            return Err(conflict());
        }
        Ok(())
    };
    let answer = beside(
        exchange(s, &h, req, None),
        Duration::from_secs(10),
        renew_turn,
    )
    .await??;
    let lost = answer.error_code.as_deref() == Some("binding_changed");
    if !lost
        && (answer.status != "ok"
            || !((answer.phase.as_deref() == Some("reserved")
                && answer.outcome.as_deref() == Some("not_started")
                && answer.result.is_none())
                || (answer.phase.as_deref() == Some("finished")
                    && answer.outcome.as_deref() == Some("ended")
                    && answer
                        .result
                        .is_some_and(|v| json!(v) == json!({"finished":true})))))
    {
        return Ok(());
    }
    finish_recovery(s, row, &t, &lease, generation, lost).await
}

pub(super) async fn finish_recovery(
    s: &AppState,
    row: &turns::Model,
    t: &trees::Model,
    lease: &str,
    generation: i64,
    lost: bool,
) -> Result<()> {
    use turns::Column as T;
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    let mut current = turns::Entity::find_by_id(row.id)
        .filter(T::WorkspaceId.eq(row.workspace_id))
        .filter(T::LeaseOwner.eq(lease))
        .filter(T::Version.eq(generation))
        .filter(T::State.eq(&row.state))
        .filter(ExprTrait::gt(
            Expr::col(T::ExpiresAt),
            db::now_expr(tx.get_database_backend()),
        ))
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    let mut original = admission::turn(&tx, &current).await?.ok_or_else(conflict)?;
    if original.id != t.id
        || original.installation_id != t.installation_id
        || original.state != "ready"
    {
        return Err(conflict());
    }
    if lost {
        original.state = "orphaned".into();
        touch(&tx, &mut original, 0).await?;
        tx.commit().await?;
        s.wake_conversation(row.conversation_id, WakeKind::State)
            .await;
        return Ok(());
    }
    current.state = "interrupted".into();
    current.lease_owner.clear();
    current.expires_at = 0;
    current.error = crate::i18n::store_message(&Message::new("conversations.interrupted"));
    current.version += 1;
    current.updated_at = db::now();
    run::mark_ended_undecided(&mut current);
    if !groups::finish(&tx, &current, None, true).await? {
        conversations::Entity::update_many()
            .col_expr(
                conversations::Column::State,
                Expr::cust("CASE WHEN state = 'archived' THEN 'archived' ELSE 'interrupted' END"),
            )
            .col_expr(conversations::Column::NativeSessionId, Expr::value(""))
            .filter(conversations::Column::Id.eq(row.conversation_id))
            .exec(&tx)
            .await?;
    }
    run::save_turn(&tx, current.clone(), true, lease, generation).await?;
    crate::conversations::notify_ended(s, &tx, &current).await?;
    bump(&tx, row.conversation_id).await?;
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, WakeKind::State)
        .await;
    Ok(())
}
