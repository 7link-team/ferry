//! Human chat interactions. Execution prompts and native histories stay immutable.
use super::*;
use crate::entities::{ai_chat_messages as chat, ai_chat_reads as reads, ai_chat_saves as saves};
use sea_orm::sea_query::OnConflict;
use sea_orm::{Condition, QuerySelect};

/// Unread and mention counts per room for this person. The database counts
/// only messages after each room's read mark, through the (conversation, id)
/// index, instead of loading every message of every room.
pub(super) async fn counts(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    rooms: &[conversations::Model],
) -> Result<HashMap<i64, (usize, usize)>> {
    use sea_orm::sea_query::Expr;
    let mut result = HashMap::new();
    if rooms.is_empty() {
        return Ok(result);
    }
    let ids: Vec<i64> = rooms.iter().map(|c| c.id).collect();
    let user = i64::from(scope.user.id);
    let mention = format!("%\"{}\"%", scope.user.id);
    for chunk in ids.chunks(200) {
        let read: HashMap<i64, i64> = reads::Entity::find()
            .filter(reads::Column::ConversationId.is_in(chunk.iter().copied()))
            .filter(reads::Column::UserId.eq(user))
            .all(conn)
            .await?
            .into_iter()
            .map(|r| (r.conversation_id, r.message_id))
            .collect();
        let mut after = Condition::any();
        for room in chunk {
            after = after.add(
                Condition::all()
                    .add(chat::Column::ConversationId.eq(*room))
                    .add(chat::Column::Id.gt(read.get(room).copied().unwrap_or(0))),
            );
        }
        // Same rule as `unread_for`: never one's own words, and a notice only
        // for the person it concerns or the whole room.
        let unread = Condition::all()
            .add(after)
            .add(chat::Column::RetractedAt.is_null())
            .add(
                Condition::any()
                    .add(chat::Column::Role.ne("user"))
                    .add(chat::Column::OwnerId.ne(user)),
            )
            .add(
                Condition::any()
                    .add(chat::Column::Role.ne("notice"))
                    .add(chat::Column::OwnerId.is_in([0, user])),
            );
        let totals: Vec<(i64, i64)> = chat::Entity::find()
            .select_only()
            .column(chat::Column::ConversationId)
            .column_as(
                Expr::expr(sea_orm::sea_query::Func::count(Expr::col(chat::Column::Id))),
                "count",
            )
            .filter(unread.clone())
            .group_by(chat::Column::ConversationId)
            .into_tuple()
            .all(conn)
            .await?;
        let mentioned: Vec<(i64, i64)> = chat::Entity::find()
            .select_only()
            .column(chat::Column::ConversationId)
            .column_as(
                Expr::expr(sea_orm::sea_query::Func::count(Expr::col(chat::Column::Id))),
                "count",
            )
            .filter(unread)
            .filter(chat::Column::Mentions.like(mention.as_str()))
            .group_by(chat::Column::ConversationId)
            .into_tuple()
            .all(conn)
            .await?;
        for (room, count) in totals {
            result.entry(room).or_insert((0, 0)).0 = count as usize;
        }
        for (room, count) in mentioned {
            result.entry(room).or_insert((0, 0)).1 = count as usize;
        }
    }
    Ok(result)
}

/// Whether a message can be unread for this person. Their own words never
/// are; a platform notice is news only to the person it concerns (owner 0
/// concerns the whole room), so one member's delegation report does not mark
/// the room unread for everyone else.
pub(super) fn unread_for(role: &str, owner: i64, user: Id) -> bool {
    match role {
        "user" => owner != i64::from(user),
        "notice" => owner == 0 || owner == i64::from(user),
        _ => true,
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/conversations/{id}/read", post(mark_read))
        .route(
            "/{workspace}/conversations/{id}/messages/{message}",
            axum::routing::patch(edit).delete(retract),
        )
        .route(
            "/{workspace}/conversations/{id}/messages/{message}/saved",
            axum::routing::put(save).delete(unsave),
        )
        .route(
            "/{workspace}/conversations/{id}/members",
            axum::routing::put(members),
        )
}
pub(super) async fn parent(conn: &impl ConnectionTrait, id: Id, parent: Option<Id>) -> Result<()> {
    if let Some(parent) = parent {
        let m = message(conn, id, parent).await?;
        if m.retracted_at.is_some() {
            return Err(conflict());
        }
    }
    Ok(())
}
async fn message(conn: &impl ConnectionTrait, id: Id, message: Id) -> Result<chat::Model> {
    chat::Entity::find_by_id(message)
        .filter(chat::Column::ConversationId.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
pub(super) async fn decorate(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    c: &conversations::Model,
    value: &mut Value,
) -> Result<()> {
    let read = reads::Entity::find_by_id((c.id, i64::from(scope.user.id)))
        .one(conn)
        .await?
        .map_or(0, |r| r.message_id);
    let saved: std::collections::HashSet<i64> = saves::Entity::find()
        .filter(saves::Column::ConversationId.eq(c.id))
        .filter(saves::Column::UserId.eq(scope.user.id))
        .all(conn)
        .await?
        .into_iter()
        .map(|s| s.message_id)
        .collect();
    // Only the page being returned, not the whole conversation.
    let page: Vec<i64> = value["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| serde_json::from_value::<Id>(m["id"].clone()).ok())
        .map(i64::from)
        .collect();
    let messages: HashMap<i64, chat::Model> = if page.is_empty() {
        HashMap::new()
    } else {
        chat::Entity::find()
            .filter(chat::Column::ConversationId.eq(c.id))
            .filter(chat::Column::Id.is_in(page))
            .all(conn)
            .await?
            .into_iter()
            .map(|m| (m.id, m))
            .collect()
    };
    value["last_read_id"] = json!(Id::from(read));
    if let Some(rows) = value["messages"].as_array_mut() {
        for v in rows {
            let id = serde_json::from_value::<Id>(v["id"].clone())
                .ok()
                .map(i64::from);
            if let Some(m) = id.and_then(|id| messages.get(&id)) {
                v["version"] = json!(m.version);
                v["edited_at"] = json!(m.edited_at);
                v["retracted_at"] = json!(m.retracted_at);
                if m.retracted_at.is_some() {
                    v["attachments"] = json!([]);
                }
                v["mentions"] = serde_json::from_str(&m.mentions).unwrap_or(json!([]));
                v["saved"] = json!(saved.contains(&m.id));
                v["unread"] = json!(
                    m.id > read
                        && m.retracted_at.is_none()
                        && unread_for(&m.role, m.owner_id, scope.user.id)
                );
            }
        }
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Read {
    pub message_id: Id,
}
async fn mark_read(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Read>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let room = find(&tx, &scope, id).await?;
    record_read(&tx, &scope, &room, body.message_id).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn record_read(
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    room: &conversations::Model,
    message_id: Id,
) -> Result<()> {
    let id = Id::from(room.id);
    message(tx, id, message_id).await?;
    let old = reads::Entity::find_by_id((i64::from(id), i64::from(scope.user.id)))
        .one(tx)
        .await?;
    let latest = old.map_or(i64::from(message_id), |r| {
        r.message_id.max(message_id.into())
    });
    reads::Entity::insert(
        reads::Model {
            conversation_id: id.into(),
            workspace_id: room.workspace_id,
            user_id: scope.user.id.into(),
            message_id: latest,
        }
        .into_active_model(),
    )
    .on_conflict(
        OnConflict::columns([reads::Column::ConversationId, reads::Column::UserId])
            .update_column(reads::Column::MessageId)
            .to_owned(),
    )
    .exec(tx)
    .await?;
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    prompt: String,
    version: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    version: i64,
}
async fn editable(
    scope: &Scope,
    conn: &impl ConnectionTrait,
    id: Id,
    msg: Id,
    version: i64,
) -> Result<chat::Model> {
    scope.require("conversations.run")?;
    let c = find(conn, scope, id).await?;
    let row = message(conn, id, msg).await?;
    if row.owner_id != i64::from(scope.user.id) || row.role != "user" {
        return Err(ApiError::missing());
    }
    if row.version != version || row.retracted_at.is_some() || c.state != "active" {
        return Err(conflict());
    }
    Box::pin(admission::change(conn, c.id)).await?;
    if has_active(conn, id).await? {
        return Err(error(StatusCode::CONFLICT, "conversations.busy"));
    }
    Ok(row)
}
async fn edit(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, msg)): Path<(String, Id, Id)>,
    Json(body): Json<Edit>,
) -> Result<Json<Value>> {
    if body.prompt.trim().is_empty()
        || !ferry_protocol::resources::allows(
            crate::accounts::resource_policy::load(&s.db)
                .await?
                .agent_prompt_bytes,
            body.prompt.len(),
        )
        || body.prompt.contains('\0')
    {
        return Err(invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut row = editable(&scope, &tx, id, msg, body.version).await?;
    row.prompt = body.prompt;
    row.edited_at = Some(db::now());
    row.version += 1;
    row.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "edit-message",
        "conversations",
        &id,
        json!({"message_id":msg}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
async fn retract(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, msg)): Path<(String, Id, Id)>,
    Json(body): Json<Version>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut row = editable(&scope, &tx, id, msg, body.version).await?;
    row.prompt.clear();
    row.targets = "[]".into();
    row.mentions = "[]".into();
    row.retracted_at = Some(db::now());
    row.version += 1;
    row.into_active_model().reset_all().update(&tx).await?;
    saves::Entity::delete_many()
        .filter(saves::Column::MessageId.eq(msg))
        .exec(&tx)
        .await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "retract-message",
        "conversations",
        &id,
        json!({"message_id":msg}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
async fn save(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, msg)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    find(&tx, &scope, id).await?;
    let row = message(&tx, id, msg).await?;
    if row.retracted_at.is_some() {
        return Err(conflict());
    }
    let key = (i64::from(msg), i64::from(scope.user.id));
    if saves::Entity::find_by_id(key).one(&tx).await?.is_none() {
        saves::Entity::insert(
            saves::Model {
                message_id: msg.into(),
                user_id: scope.user.id.into(),
                workspace_id: scope.workspace_id.into(),
                conversation_id: id.into(),
            }
            .into_active_model(),
        )
        .exec(&tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
async fn unsave(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, msg)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    find(&tx, &scope, id).await?;
    message(&tx, id, msg).await?;
    saves::Entity::delete_by_id((i64::from(msg), i64::from(scope.user.id)))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Members {
    version: Id,
    member_ids: Vec<Id>,
    agent_ids: Vec<Id>,
}
pub(super) async fn members(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(mut body): Json<Members>,
) -> Result<Json<Value>> {
    use crate::entities::{
        ai_chat_agents as agents, ai_chat_members as people, users, workspace_members,
    };
    scope.require("conversations.update")?;
    let c = find(&s.db, &scope, id).await?;
    if c.owner_id != i64::from(scope.user.id) || !groups::is_group(&s.db, id).await? {
        return Err(ApiError::missing());
    }
    body.member_ids.push(scope.user.id);
    body.member_ids.sort();
    body.member_ids.dedup();
    body.agent_ids.sort();
    body.agent_ids.dedup();
    if body.member_ids.len() > 100 || body.agent_ids.len() > 8 {
        return Err(invalid());
    }
    // The owner's member edit manages only the Agents the owner sponsors;
    // other developers add and remove their own Agents.
    let existing = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(id))
        .filter(agents::Column::AddedBy.eq(scope.user.id))
        .all(&s.db)
        .await?;
    let mut additions = vec![];
    for agent_id in &body.agent_ids {
        if existing
            .iter()
            .any(|a| a.agent_id == i64::from(*agent_id) && a.state != "removed")
        {
            continue;
        }
        let a = available(&s.db, &scope, *agent_id).await?;
        if a.visibility != "workspace" {
            return Err(error(
                StatusCode::CONFLICT,
                "conversations.groupAgentPrivate",
            ));
        }
        let create: Create =
            serde_json::from_value(json!({"agent_id":agent_id})).map_err(|_| invalid())?;
        let config = prepare_execution(&s, &scope, &a, &create).await?;
        additions.push((a, config));
    }
    let batch = worktrees::membership::additions(
        &s,
        &scope,
        id,
        additions.iter().map(|(a, _)| a.id.to_string()).collect(),
    )
    .await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let membership_version = people::Entity::find()
        .filter(people::Column::ConversationId.eq(id))
        .order_by_desc(people::Column::Id)
        .one(&tx)
        .await?
        .map_or(0, |m| m.id);
    if membership_version != i64::from(body.version) {
        return Err(conflict());
    }
    let managed = Box::pin(admission::managed(&tx, c.id)).await?;
    if !managed && has_active(&tx, id).await? {
        return Err(error(StatusCode::CONFLICT, "conversations.busy"));
    }
    for user in &body.member_ids {
        if *user == scope.user.id && scope.user.is_superadmin {
            continue;
        }
        if workspace_members::Entity::find()
            .filter(workspace_members::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(workspace_members::Column::UserId.eq(*user))
            .filter(workspace_members::Column::State.eq("active"))
            .count(&tx)
            .await?
            == 0
        {
            return Err(ApiError::missing());
        }
    }
    let previous_people: Vec<i64> = people::Entity::find()
        .select_only()
        .column(people::Column::UserId)
        .filter(people::Column::ConversationId.eq(id))
        .into_tuple()
        .all(&tx)
        .await?;
    let previous_agents: Vec<i64> = agents::Entity::find()
        .select_only()
        .column(agents::Column::AgentId)
        .filter(agents::Column::ConversationId.eq(id))
        .filter(agents::Column::State.ne("removed"))
        .into_tuple()
        .all(&tx)
        .await?;
    let next_people: Vec<i64> = body.member_ids.iter().copied().map(i64::from).collect();
    let next_agents: Vec<i64> = body.agent_ids.iter().copied().map(i64::from).collect();
    let people_names: HashMap<i64, String> = users::Entity::find()
        .select_only()
        .columns([users::Column::Id, users::Column::Name])
        .filter(users::Column::Id.is_in(previous_people.iter().chain(&next_people).copied()))
        .into_tuple::<(i64, String)>()
        .all(&tx)
        .await?
        .into_iter()
        .collect();
    let agent_names: HashMap<i64, String> = ai_agents::Entity::find()
        .select_only()
        .columns([ai_agents::Column::Id, ai_agents::Column::Name])
        .filter(ai_agents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(ai_agents::Column::Id.is_in(previous_agents.iter().chain(&next_agents).copied()))
        .into_tuple::<(i64, String)>()
        .all(&tx)
        .await?
        .into_iter()
        .collect();
    let changes = |before: &[i64], after: &[i64], names: &HashMap<i64, String>| {
        json!({
            "added": after.iter().copied().filter(|id| !before.contains(id))
                .map(|id| json!({"id":Id::from(id),"name":names.get(&id)})).collect::<Vec<_>>(),
            "removed": before.iter().copied().filter(|id| !after.contains(id))
                .map(|id| json!({"id":Id::from(id),"name":names.get(&id)})).collect::<Vec<_>>(),
        })
    };
    let membership = json!({
        "members": changes(&previous_people, &next_people, &people_names),
        "agents": changes(&previous_agents, &next_agents, &agent_names),
    });
    let title = c.title.clone();
    // Agents sponsored by people leaving the room leave with them.
    let leaving: Vec<i64> = people::Entity::find()
        .filter(people::Column::ConversationId.eq(id))
        .all(&tx)
        .await?
        .into_iter()
        .map(|p| p.user_id)
        .filter(|user| !body.member_ids.contains(&Id::from(*user)))
        .collect();
    let rows = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(id))
        .filter(agents::Column::State.ne("removed"))
        .order_by_asc(agents::Column::Id)
        .all(&tx)
        .await?;
    let targets = rows
        .iter()
        .filter(|a| {
            leaving.contains(&a.added_by)
                || (a.added_by == i64::from(scope.user.id)
                    && !body.agent_ids.contains(&Id::from(a.agent_id)))
        })
        .cloned()
        .collect::<Vec<_>>();
    if managed {
        if rows.len() - targets.len() + additions.len() > 8 {
            return Err(invalid());
        }
        if rows.iter().any(|a| {
            a.added_by == i64::from(scope.user.id)
                && !existing
                    .iter()
                    .any(|old| old.id == a.id && old.state != "removed")
        }) {
            return Err(conflict());
        }
        for (a, _) in &additions {
            if available(&tx, &scope, a.id.into()).await?.revision_id != a.revision_id {
                return Err(conflict());
            }
        }
    }
    let tx =
        worktrees::membership::detach(&s, &scope, tx, id, &targets, Some(body.version)).await?;
    let mut c = find(&tx, &scope, id).await?;
    let existing = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(id))
        .filter(agents::Column::AddedBy.eq(scope.user.id))
        .all(&tx)
        .await?;
    if managed {
        let current = agents::Entity::find()
            .filter(agents::Column::ConversationId.eq(id))
            .filter(agents::Column::State.ne("removed"))
            .order_by_asc(agents::Column::Id)
            .all(&tx)
            .await?;
        if current.len() != rows.len()
            || current
                .iter()
                .zip(&rows)
                .any(|(a, b)| (a.id, a.agent_id, a.added_by) != (b.id, b.agent_id, b.added_by))
        {
            return Err(conflict());
        }
        for user in &body.member_ids {
            if !groups::eligible_member(&tx, &scope, *user).await? {
                return Err(ApiError::missing());
            }
        }
        if existing.iter().any(|a| {
            a.state != "removed"
                && !body.agent_ids.contains(&Id::from(a.agent_id))
                && !targets.iter().any(|t| t.id == a.id)
        }) {
            return Err(conflict());
        }
    }
    for mut a in agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(id))
        .filter(agents::Column::AddedBy.is_in(leaving))
        .filter(agents::Column::State.ne("removed"))
        .all(&tx)
        .await?
    {
        let room_agent = Id::from(a.id);
        a.state = "removed".into();
        a.into_active_model().reset_all().update(&tx).await?;
        super::run::cancel_queued_for(&tx, room_agent, "conversations.sponsorUnavailable").await?;
    }
    people::Entity::delete_many()
        .filter(people::Column::ConversationId.eq(id))
        .exec(&tx)
        .await?;
    for user in body.member_ids {
        people::Entity::insert(
            people::Model {
                id: s.next_id()?.into(),
                workspace_id: scope.workspace_id.into(),
                conversation_id: id.into(),
                user_id: user.into(),
            }
            .into_active_model(),
        )
        .exec(&tx)
        .await?;
    }
    for mut a in existing {
        if !body.agent_ids.contains(&Id::from(a.agent_id)) {
            a.state = "removed".into();
            a.into_active_model().reset_all().update(&tx).await?;
        }
    }
    let mut added = vec![];
    for (a, config) in additions {
        if available(&tx, &scope, a.id.into()).await?.revision_id != a.revision_id {
            return Err(conflict());
        }
        let row = if let Some(mut old) = agents::Entity::find()
            .filter(agents::Column::ConversationId.eq(id))
            .filter(agents::Column::AgentId.eq(a.id))
            .filter(agents::Column::AddedBy.eq(scope.user.id))
            .one(&tx)
            .await?
        {
            if managed && old.state != "removed" {
                return Err(conflict());
            }
            old.state = "active".into();
            old.config = serde_json::to_string(&config).unwrap();
            old.binding = super::placement::UNBOUND.into();
            old.revision_id = a.revision_id;
            old.native_session_id.clear();
            // Explicit re-add starts a fresh context, matching the CLI snapshot lifecycle.
            crate::entities::ai_chat_api_sessions::Entity::delete_many()
                .filter(
                    crate::entities::ai_chat_api_sessions::Column::WorkspaceId
                        .eq(scope.workspace_id),
                )
                .filter(crate::entities::ai_chat_api_sessions::Column::ConversationId.eq(id))
                .filter(crate::entities::ai_chat_api_sessions::Column::AgentId.eq(a.id))
                .exec(&tx)
                .await?;
            old.clone()
                .into_active_model()
                .reset_all()
                .update(&tx)
                .await?;
            old
        } else {
            let row = agents::Model {
                id: s.next_id()?.into(),
                workspace_id: scope.workspace_id.into(),
                conversation_id: id.into(),
                agent_id: a.id,
                revision_id: a.revision_id,
                config: serde_json::to_string(&config).unwrap(),
                binding: super::placement::UNBOUND.into(),
                native_session_id: String::new(),
                state: "active".into(),
                added_by: scope.user.id.into(),
                approval_mode: super::approval::mode(&c.config)?,
            };
            agents::Entity::insert(row.clone().into_active_model())
                .exec(&tx)
                .await?;
            row
        };
        added.push(row);
    }
    worktrees::membership::install(
        &s,
        &tx,
        &scope,
        id,
        batch.as_ref(),
        added.iter().map(|a| (a.id, a.agent_id)).collect(),
    )
    .await?;
    for row in added {
        super::introductions::added(&s, &tx, &scope, id, row).await?;
    }
    c.version += 1;
    c.updated_at = db::now();
    c.into_active_model().reset_all().update(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "members",
        "conversations",
        &id,
        json!({"name":title,"membership":membership}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn delete(conn: &impl ConnectionTrait, id: Id) -> Result<()> {
    reads::Entity::delete_many()
        .filter(reads::Column::ConversationId.eq(id))
        .exec(conn)
        .await?;
    saves::Entity::delete_many()
        .filter(saves::Column::ConversationId.eq(id))
        .exec(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::admin;
    use crate::conversations::tests::{seeded, sent};
    #[tokio::test]
    async fn membership_audit_records_names_and_actual_deltas_in_the_write_transaction() {
        use crate::entities::{activity, ai_chat_agents as agents, ai_chat_members as people};
        let (_dir, s, id) = seeded().await;
        let c = find(&s.db, &admin(1), id).await.unwrap();
        let version = s.next_id().unwrap();
        people::Entity::insert(
            people::Model {
                id: version.into(),
                workspace_id: 1,
                conversation_id: id.into(),
                user_id: 2,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        agents::Entity::insert(
            agents::Model {
                id: s.next_id().unwrap().into(),
                workspace_id: 1,
                conversation_id: id.into(),
                agent_id: c.agent_id,
                revision_id: c.revision_id,
                config: c.config.clone(),
                binding: c.binding.clone(),
                native_session_id: String::new(),
                state: "active".into(),
                added_by: 1,
                approval_mode: "request".into(),
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let mut owner = admin(1);
        owner.user.is_superadmin = true;
        let request = || {
            Json(Members {
                version,
                member_ids: vec![],
                agent_ids: vec![],
            })
        };
        members(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), id)),
            request(),
        )
        .await
        .unwrap();
        let row = activity::Entity::find()
            .filter(activity::Column::ResourceId.eq(id))
            .filter(activity::Column::Action.eq("members"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let details: Value = serde_json::from_str(&row.details).unwrap();
        assert_eq!(details["name"], c.title);
        assert_eq!(details["membership"]["members"]["added"][0]["id"], "1");
        assert!(details["membership"]["members"]["added"][0]["name"].is_string());
        assert_eq!(details["membership"]["members"]["removed"][0]["id"], "2");
        assert_eq!(
            details["membership"]["agents"]["removed"][0]["id"],
            json!(Id::from(c.agent_id))
        );
        assert_eq!(
            details["membership"]["agents"]["removed"][0]["name"],
            "Test Agent"
        );
        assert!(
            members(State(s.clone()), owner, Path(("1".into(), id)), request())
                .await
                .is_err()
        );
        assert_eq!(
            activity::Entity::find()
                .filter(activity::Column::ResourceId.eq(id))
                .filter(activity::Column::Action.eq("members"))
                .count(&s.db)
                .await
                .unwrap(),
            1
        );
    }
    use sea_orm::sea_query::Expr;

    async fn idle(s: &AppState, id: Id) {
        turns::Entity::update_many()
            .col_expr(turns::Column::State, Expr::value("cancelled"))
            .filter(turns::Column::ConversationId.eq(id))
            .exec(&s.db)
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn chat_edit_retract_versions_and_execution_separation() {
        let (_dir, s, id) = seeded().await;
        let msg = sent(&s, id, "interaction").await;
        assert_eq!(
            edit(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id, msg)),
                Json(Edit {
                    prompt: "edited".into(),
                    version: 1
                })
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::CONFLICT
        );
        idle(&s, id).await;
        let mut other = admin(1);
        other.user.id = 2.into();
        assert_eq!(
            edit(
                State(s.clone()),
                other,
                Path(("1".into(), id, msg)),
                Json(Edit {
                    prompt: "intruder".into(),
                    version: 1
                })
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::NOT_FOUND
        );
        edit(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id, msg)),
            Json(Edit {
                prompt: "edited".into(),
                version: 1,
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            turns::Entity::find_by_id(msg)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .prompt,
            "hello"
        );
        assert_eq!(
            edit(
                State(s.clone()),
                admin(1),
                Path(("1".into(), id, msg)),
                Json(Edit {
                    prompt: "stale".into(),
                    version: 1
                })
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::CONFLICT
        );
        save(State(s.clone()), admin(1), Path(("1".into(), id, msg)))
            .await
            .unwrap();
        save(State(s.clone()), admin(1), Path(("1".into(), id, msg)))
            .await
            .unwrap();
        let view = detail(State(s.clone()), admin(1), Path(("1".into(), id)))
            .await
            .unwrap()
            .0;
        assert_eq!(view["messages"][0]["prompt"], "edited");
        assert_eq!(view["messages"][0]["saved"], true);
        assert_eq!(view["messages"][0]["version"], 2);
        retract(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id, msg)),
            Json(Version { version: 2 }),
        )
        .await
        .unwrap();
        let m = message(&s.db, id, msg).await.unwrap();
        assert!(m.retracted_at.is_some());
        assert!(m.prompt.is_empty());
        assert_eq!(saves::Entity::find().count(&s.db).await.unwrap(), 0);
        assert!(
            save(State(s.clone()), admin(1), Path(("1".into(), id, msg)))
                .await
                .is_err()
        );
        assert_eq!(
            turns::Entity::find_by_id(msg)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .prompt,
            "hello"
        );
    }
    #[tokio::test]
    async fn chat_reads_saves_mentions_are_personal_and_read_position_never_regresses() {
        use crate::entities::ai_chat_members;
        let (_dir, s, id) = seeded().await;
        let first = sent(&s, id, "first").await;
        idle(&s, id).await;
        let second = sent(&s, id, "second").await;
        idle(&s, id).await;
        ai_chat_members::Entity::insert(
            ai_chat_members::Model {
                id: 8,
                workspace_id: 1,
                conversation_id: id.into(),
                user_id: 2,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        chat::Entity::update_many()
            .col_expr(chat::Column::Mentions, Expr::value("[\"2\"]"))
            .filter(chat::Column::Id.eq(second))
            .exec(&s.db)
            .await
            .unwrap();
        let mut peer = admin(1);
        peer.user.id = 2.into();
        let c = find(&s.db, &peer, id).await.unwrap();
        let totals = counts(&s.db, &peer, std::slice::from_ref(&c))
            .await
            .unwrap();
        assert_eq!(totals[&c.id], (2, 1));
        save(
            State(s.clone()),
            peer.clone(),
            Path(("1".into(), id, first)),
        )
        .await
        .unwrap();
        assert_eq!(
            detail(State(s.clone()), admin(1), Path(("1".into(), id)))
                .await
                .unwrap()
                .0["messages"][0]["saved"],
            false
        );
        assert_eq!(
            detail(State(s.clone()), peer.clone(), Path(("1".into(), id)))
                .await
                .unwrap()
                .0["messages"][0]["saved"],
            true
        );
        mark_read(
            State(s.clone()),
            peer.clone(),
            Path(("1".into(), id)),
            Json(Read { message_id: second }),
        )
        .await
        .unwrap();
        mark_read(
            State(s.clone()),
            peer.clone(),
            Path(("1".into(), id)),
            Json(Read { message_id: first }),
        )
        .await
        .unwrap();
        assert_eq!(
            reads::Entity::find_by_id((i64::from(id), 2))
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .message_id,
            i64::from(second)
        );
        assert!(
            !counts(&s.db, &peer, &[c])
                .await
                .unwrap()
                .contains_key(&i64::from(id))
        );
    }
    #[tokio::test]
    async fn chat_reply_rejects_other_room_and_preserves_parent_after_restart_read() {
        let (_dir, s, id) = seeded().await;
        let root = sent(&s, id, "root").await;
        idle(&s, id).await;
        let (_, Json(reply)) = send(
            State(s.clone()),
            admin(1),
            Path(("1".into(), id)),
            Json(Send {
                draft_version: None,
                prompt: "reply".into(),
                client_id: "reply".into(),
                attachments: vec![],
                reply_to: Some(root),
            }),
        )
        .await
        .unwrap();
        let msg: Id = serde_json::from_value(reply["id"].clone()).unwrap();
        assert_eq!(
            message(&s.db, id, msg).await.unwrap().reply_to,
            Some(root.into())
        );
        assert!(parent(&s.db, 1.into(), Some(root)).await.is_err());
        assert!(parent(&s.db, id, Some(1.into())).await.is_err());
    }
}
