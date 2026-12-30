//! Explicit room membership and per-Agent native histories; execution uses the existing scheduler.
use super::*;
use crate::entities::{
    ai_chat_agents as agents, ai_chat_members as members, ai_chat_messages as messages,
    ai_chat_turns as links, users, workspace_members,
};
use sea_orm::{Condition, QuerySelect, sea_query::Query as SqlQuery};
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/conversation-participants", get(participants))
        .route(
            "/{workspace}/conversations/{id}/messages",
            post(send_message),
        )
}
pub(super) fn visible(scope: &Scope) -> Condition {
    let sub = SqlQuery::select()
        .column(members::Column::ConversationId)
        .from(members::Entity)
        .and_where(members::Column::WorkspaceId.eq(scope.workspace_id))
        .and_where(members::Column::UserId.eq(scope.user.id))
        .to_owned();
    Condition::any()
        .add(conversations::Column::OwnerId.eq(scope.user.id))
        .add(conversations::Column::Id.in_subquery(sub))
}
pub(super) async fn member(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    user: Id,
) -> Result<bool> {
    Ok(members::Entity::find()
        .filter(members::Column::ConversationId.eq(c.id))
        .filter(members::Column::UserId.eq(user))
        .count(conn)
        .await?
        > 0)
}
pub(super) async fn is_group(conn: &impl ConnectionTrait, id: Id) -> Result<bool> {
    Ok(members::Entity::find()
        .filter(members::Column::ConversationId.eq(id))
        .count(conn)
        .await?
        > 0)
}
async fn participants(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    if scope.require("conversations.update").is_err() {
        scope.require("conversations.create")?;
    }
    let member_ids: Vec<i64> = workspace_members::Entity::find()
        .select_only()
        .column(workspace_members::Column::UserId)
        .filter(workspace_members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(workspace_members::Column::State.eq("active"))
        .into_tuple()
        .all(&s.db)
        .await?;
    let rows = users::Entity::find()
        .filter(users::Column::Id.is_in(member_ids))
        .filter(users::Column::Id.ne(scope.user.id))
        .filter(users::Column::Active.eq(1))
        .order_by_asc(users::Column::Name)
        .all(&s.db)
        .await?;
    Ok(Json(
        json!({"items":rows.iter().map(|u|json!({"id":Id::from(u.id),"name":u.name})).collect::<Vec<_>>(),"total":rows.len(),"page":1,"page_size":rows.len()}),
    ))
}
pub(super) async fn prepare(
    s: &AppState,
    scope: &Scope,
    body: &Create,
    first: &ai_agents::Model,
    config: &Configuration,
) -> Result<Vec<agents::Model>> {
    if body.kind != "group" {
        if !body.agent_ids.is_empty() || !body.member_ids.is_empty() {
            return Err(invalid());
        }
        return Ok(vec![]);
    }
    let mut ids = body.agent_ids.clone();
    ids.push(first.id.into());
    ids.sort();
    ids.dedup();
    if ids.len() > 8 {
        return Err(invalid());
    }
    let mut result = vec![];
    for id in ids {
        let agent = available(&s.db, scope, id).await?;
        // Private Agents cannot be exposed to other room participants by invitation.
        if agent.visibility != "workspace" {
            return Err(error(
                StatusCode::CONFLICT,
                "conversations.groupAgentPrivate",
            ));
        }
        // Each Agent gets its own host at its first reply; none is chosen here.
        let config = if agent.id == first.id {
            config.clone()
        } else {
            prepare_execution(s, scope, &agent, body).await?
        };
        result.push(agents::Model {
            id: s.next_id()?.into(),
            workspace_id: scope.workspace_id.into(),
            conversation_id: 0,
            agent_id: agent.id,
            revision_id: agent.revision_id,
            config: serde_json::to_string(&config).unwrap(),
            binding: super::placement::UNBOUND.into(),
            native_session_id: String::new(),
            state: "active".into(),
            added_by: scope.user.id.into(),
            approval_mode: match body
                .agent_modes
                .get(&Id::from(agent.id))
                .filter(|mode| !mode.is_empty())
            {
                Some(mode) => {
                    super::approval::validate_mode(mode)?;
                    mode.clone()
                }
                None => body
                    .approval_mode
                    .clone()
                    .filter(|mode| !mode.is_empty())
                    .unwrap_or_else(super::approval::default_mode),
            },
        });
    }
    Ok(result)
}
pub(super) async fn insert(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
    body: &Create,
    rows: Vec<agents::Model>,
) -> Result<()> {
    if body.kind != "group" {
        return Ok(());
    }
    let mut ids = body.member_ids.clone();
    ids.push(scope.user.id);
    ids.sort();
    ids.dedup();
    for user in ids {
        if !eligible_member(tx, scope, user).await? {
            return Err(ApiError::missing());
        }
        members::Entity::insert(
            members::Model {
                id: s.next_id()?.into(),
                workspace_id: scope.workspace_id.into(),
                conversation_id: id.into(),
                user_id: user.into(),
            }
            .into_active_model(),
        )
        .exec(tx)
        .await?;
    }
    for mut a in rows {
        if available(tx, scope, a.agent_id.into()).await?.revision_id != a.revision_id {
            return Err(conflict());
        }
        a.conversation_id = id.into();
        agents::Entity::insert(a.into_active_model())
            .exec(tx)
            .await?;
    }
    Ok(())
}
pub(super) async fn eligible_member(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    user: Id,
) -> Result<bool> {
    if user == scope.user.id && scope.user.is_superadmin {
        return Ok(true);
    }
    Ok(workspace_members::Entity::find()
        .filter(workspace_members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(workspace_members::Column::UserId.eq(user))
        .filter(workspace_members::Column::State.eq("active"))
        .one(conn)
        .await?
        .is_some())
}
/// Messages a view returns at once; older pages load on request.
pub(super) const PAGE_SIZE: u64 = 200;

/// The turn window for a selected run of messages.
pub(super) struct Page {
    pub floor: i64,
    pub before: Option<i64>,
    pub from_at: i64,
    pub until_at: Option<i64>,
}

pub(super) struct MessageSize {
    pub id: i64,
    pub created_at: i64,
    pub bytes: i64,
}

pub(super) async fn message_sizes(
    conn: &impl ConnectionTrait,
    room: i64,
    before: Option<i64>,
) -> Result<Vec<MessageSize>> {
    use sea_orm::{DatabaseBackend, sea_query::Expr};

    // SQLite's text length counts characters (and stops at NUL).
    let bytes = match conn.get_database_backend() {
        DatabaseBackend::Sqlite => {
            "LENGTH(CAST(prompt AS BLOB)) + LENGTH(CAST(attachments AS BLOB)) + LENGTH(CAST(mentions AS BLOB))"
        }
        DatabaseBackend::Postgres => {
            "CAST(OCTET_LENGTH(prompt) AS BIGINT) + OCTET_LENGTH(attachments) + OCTET_LENGTH(mentions)"
        }
        // MySQL; the enum may grow.
        _ => {
            "CAST(OCTET_LENGTH(prompt) + OCTET_LENGTH(attachments) + OCTET_LENGTH(mentions) AS SIGNED)"
        }
    };
    Ok(messages::Entity::find()
        .select_only()
        .columns([messages::Column::Id, messages::Column::CreatedAt])
        .column_as(Expr::cust(bytes), "bytes")
        .filter(messages::Column::ConversationId.eq(room))
        .filter(messages::Column::Id.lt(before.unwrap_or(i64::MAX)))
        .order_by_desc(messages::Column::Id)
        .limit(PAGE_SIZE + 1)
        .into_tuple::<(i64, i64, i64)>()
        .all(conn)
        .await?
        .into_iter()
        .map(|(id, created_at, bytes)| MessageSize {
            id,
            created_at,
            bytes,
        })
        .collect())
}

pub(super) async fn cursor_time(
    conn: &impl ConnectionTrait,
    room: i64,
    before: Option<i64>,
) -> Result<Option<i64>> {
    let Some(id) = before else { return Ok(None) };
    Ok(messages::Entity::find_by_id(id)
        .filter(messages::Column::ConversationId.eq(room))
        .select_only()
        .column(messages::Column::CreatedAt)
        .into_tuple::<i64>()
        .one(conn)
        .await?)
}

pub(super) async fn detail(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    value: &mut Value,
) -> Result<()> {
    let people = members::Entity::find()
        .filter(members::Column::ConversationId.eq(c.id))
        .all(conn)
        .await?;
    value["members_version"] = json!(Id::from(people.iter().map(|m| m.id).max().unwrap_or(0)));
    value["kind"] = json!(if people.is_empty() {
        "private"
    } else {
        "group"
    });
    let users = users::Entity::find()
        .filter(
            users::Column::Id.is_in(
                people
                    .iter()
                    .map(|m| m.user_id)
                    .chain(std::iter::once(c.owner_id)),
            ),
        )
        .all(conn)
        .await?;
    let avatars =
        crate::accounts::preferences::avatars(conn, users.iter().map(|u| u.id).collect()).await?;
    value["members"] = json!(
        users
            .iter()
            .map(|u| json!({"id":Id::from(u.id),"name":u.name,"avatar":avatars.get(&u.id)}))
            .collect::<Vec<_>>()
    );
    let snapshots = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(c.id))
        .all(conn)
        .await?;
    let identities = ai_agents::Entity::find()
        .filter(ai_agents::Column::WorkspaceId.eq(c.workspace_id))
        .filter(
            ai_agents::Column::Id.is_in(
                snapshots
                    .iter()
                    .map(|a| a.agent_id)
                    .chain(std::iter::once(c.agent_id)),
            ),
        )
        .all(conn)
        .await?;
    let avatar = |id| {
        identities
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.avatar.as_deref())
            .and_then(|v| serde_json::from_str::<Value>(v).ok())
    };
    value["agent_avatar"] = json!(avatar(c.agent_id));
    // Without a configured model the Agent cannot run; the header says so.
    let has_model = |id| {
        identities
            .iter()
            .find(|a| a.id == id)
            .is_some_and(|a| a.model_profile_id != 0)
    };
    value["agent_has_model"] = json!(has_model(c.agent_id));
    let sponsors = users::Entity::find()
        .filter(users::Column::Id.is_in(snapshots.iter().map(|a| a.added_by)))
        .all(conn)
        .await?;
    let sponsor_name = |id: i64| {
        sponsors
            .iter()
            .find(|u| u.id == id)
            .map(|u| u.name.clone())
            .unwrap_or_default()
    };
    use crate::entities::ai_chat_worktrees as trees;
    let mut removing = std::collections::HashSet::new();
    if !snapshots.is_empty() {
        for tree in trees::Entity::find()
            .filter(trees::Column::WorkspaceId.eq(c.workspace_id))
            .filter(trees::Column::ConversationId.eq(c.id))
            .filter(trees::Column::CurrentSlot.eq(1_i16))
            .all(conn)
            .await?
        {
            if worktrees::source(&tree)?["removing"] == true {
                removing.insert(tree.chat_agent_id);
            }
        }
    }
    let mut listed = vec![];
    for a in snapshots.iter().filter(|a| a.state != "removed") {
        let config: Value = serde_json::from_str(&a.config).unwrap_or(Value::Null);
        let host = super::placement::host_view(conn, &a.config, &a.binding).await?;
        // `id` stays the Agent definition for older clients; `room_agent_id` is the row.
        let mut entry = json!({"id":Id::from(a.agent_id),"room_agent_id":Id::from(a.id),"added_by":Id::from(a.added_by),
            "sponsor_name":sponsor_name(a.added_by),"approval_mode":a.approval_mode,"name":config["name"],"state":a.state,
            "runtime":config["runtime"],"model":config["model"],"revision_id":Id::from(a.revision_id),"avatar":avatar(a.agent_id),"has_model":has_model(a.agent_id),"host":host});
        if removing.contains(&a.id) {
            entry["removing"] = json!(true);
        }
        listed.push(entry);
    }
    value["agents"] = json!(listed);
    value["shared_members"] = json!(
        super::shared::guests(conn, c.id.into())
            .await?
            .iter()
            .map(|user| json!({"id":Id::from(user.id),"name":user.name}))
            .collect::<Vec<_>>()
    );
    super::native_goals::detail(conn, c, &snapshots, value).await?;
    super::threads::detail(conn, c, value).await
}

/// Adds each listed turn's message, room Agent and hop.
pub(super) async fn link_turns(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    value: &mut Value,
) -> Result<()> {
    let ids: Vec<i64> = value["turns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| serde_json::from_value::<Id>(t["id"].clone()).ok())
        .map(i64::from)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let links = links::Entity::find()
        .filter(links::Column::ConversationId.eq(c.id))
        .filter(links::Column::Id.is_in(ids))
        .all(conn)
        .await?;
    let snapshots = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(c.id))
        .all(conn)
        .await?;
    if let Some(turns) = value["turns"].as_array_mut() {
        for t in turns {
            if let Some(l) = links.iter().find(|l| json!(Id::from(l.id)) == t["id"]) {
                t["message_id"] = if l.message_id == 0 {
                    Value::Null
                } else {
                    json!(Id::from(l.message_id))
                };
                if let Some(a) = snapshots.iter().find(|a| a.id == l.chat_agent_id) {
                    t["agent_id"] = json!(Id::from(a.agent_id));
                    t["room_agent_id"] = json!(Id::from(a.id));
                }
                t["hop"] = json!(l.hop);
            }
        }
    }
    Ok(())
}

pub(super) async fn view_messages(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    value: &mut Value,
    ids: &[i64],
) -> Result<()> {
    let chat = messages::Entity::find()
        .filter(messages::Column::ConversationId.eq(c.id))
        .filter(messages::Column::Id.is_in(ids.iter().copied()))
        .order_by_desc(messages::Column::Id)
        .all(conn)
        .await?;
    // Who wrote each message, so views can mark outsiders and quiet lines.
    let owners: Vec<i64> = chat
        .iter()
        .filter(|m| m.role == "user")
        .map(|m| m.owner_id)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let insiders: std::collections::HashSet<i64> = if owners.is_empty() {
        Default::default()
    } else {
        workspace_members::Entity::find()
            .select_only()
            .column(workspace_members::Column::UserId)
            .filter(workspace_members::Column::WorkspaceId.eq(c.workspace_id))
            .filter(workspace_members::Column::State.eq("active"))
            .filter(workspace_members::Column::UserId.is_in(owners))
            .into_tuple::<i64>()
            .all(conn)
            .await?
            .into_iter()
            .chain([c.owner_id])
            .collect()
    };
    value["messages"] = Value::Array(chat.into_iter().map(|m| {
        let mut view = json!({"id":Id::from(m.id),"owner_id":Id::from(m.owner_id),
            "role":m.role,"kind":message_kind(&m.role,m.owner_id,&insiders),
            "turn_id":m.turn_id.map(Id::from),"reply_to":m.reply_to.map(Id::from),
            "agent_id":Id::from(m.agent_id),"sender_name":m.sender_name,
            "attachments":serde_json::from_str::<Value>(&m.attachments).unwrap_or(json!([])),
            "targets":serde_json::from_str::<Value>(&m.targets).unwrap_or(json!([])),"created_at":m.created_at});
        // Notices are stored as message keys and rendered in the reader's language.
        view["prompt"] = Value::String(if m.role == "notice" {
            crate::i18n::render_stored(crate::i18n::current_locale(), &m.prompt)
        } else {
            m.prompt
        });
        view
    }).collect());
    Ok(())
}

/// "member" or "guest" for people, "agent" for room Agents, "external_agent"
/// for Agents posting from outside, and "notice" for platform lines.
pub(super) fn message_kind(
    role: &str,
    owner: i64,
    insiders: &std::collections::HashSet<i64>,
) -> &'static str {
    match role {
        "notice" => "notice",
        "user" if insiders.contains(&owner) => "member",
        "user" => "guest",
        "relay" if owner == 0 => "external_agent",
        _ => "agent",
    }
}

pub(super) async fn validate_mentions(
    conn: &impl ConnectionTrait,
    c: &conversations::Model,
    ids: &[Id],
) -> Result<()> {
    let guests = if ids.is_empty() {
        vec![]
    } else {
        super::shared::guests(conn, c.id.into()).await?
    };
    for user in ids {
        if !guests.iter().any(|guest| guest.id == i64::from(*user))
            && !member(conn, c, *user).await?
        {
            return Err(ApiError::missing());
        }
    }
    Ok(())
}
pub(super) async fn execution(
    conn: &impl ConnectionTrait,
    row: &turns::Model,
    mut c: conversations::Model,
) -> Result<conversations::Model> {
    let mut approval_mode = super::approval::mode(&c.config)?;
    if let Some(link) = links::Entity::find_by_id(row.id).one(conn).await? {
        let a = agents::Entity::find_by_id(link.chat_agent_id)
            .filter(agents::Column::ConversationId.eq(c.id))
            .one(conn)
            .await?
            .ok_or_else(ApiError::missing)?;
        if a.state != "active" {
            return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
        }
        c.agent_id = a.agent_id;
        c.revision_id = a.revision_id;
        c.config = super::appearance::preserve(&c.config, &a.config);
        c.binding = a.binding;
        c.native_session_id = a.native_session_id;
        // Each room Agent keeps its sponsor's approval mode, never the room's.
        approval_mode = a.approval_mode;
    }
    let mut config: Value = serde_json::from_str(&c.config).map_err(|_| invalid())?;
    config["approval_mode"] = json!(approval_mode);
    c.config = config.to_string();
    Ok(c)
}
pub(super) async fn finish(
    tx: &sea_orm::DatabaseTransaction,
    row: &turns::Model,
    outcome: Option<ferry_protocol::agent::Outcome>,
    started: bool,
) -> Result<bool> {
    if let Some(link) = links::Entity::find_by_id(row.id).one(tx).await? {
        if super::relay::delegation(tx, row.id)
            .await?
            .is_some_and(|grant| grant.mode == "post_only")
        {
            return Ok(true);
        }
        let mut a = agents::Entity::find_by_id(link.chat_agent_id)
            .one(tx)
            .await?
            .ok_or_else(ApiError::missing)?;
        if matches!(outcome, Some(ferry_protocol::agent::Outcome::Completed)) {
            a.native_session_id = row.candidate_session.clone();
        } else if started && !matches!(outcome, Some(ferry_protocol::agent::Outcome::Cancelled)) {
            a.state = "interrupted".into();
            a.native_session_id.clear();
        }
        a.into_active_model().reset_all().update(tx).await?;
        return Ok(true);
    }
    Ok(false)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MessageBody {
    #[serde(default)]
    draft_version: Option<i64>,
    prompt: String,
    client_id: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    targets: Vec<Id>,
    #[serde(default)]
    reply_to: Option<Id>,
    #[serde(default)]
    mentions: Vec<Id>,
    /// Room Agent row ids; preferred over `targets` (Agent definition ids).
    #[serde(default)]
    agents: Vec<Id>,
    /// Posts the message into one of the room's threads.
    #[serde(default)]
    thread_id: Option<Id>,
}
pub(super) async fn send_message(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<MessageBody>,
) -> Result<(StatusCode, Json<Value>)> {
    send_from(s, scope, id, body, None).await
}

/// A continuation must still target the same incarnation after the response
/// transaction released the workspace lock.
pub(super) async fn send_from(
    s: AppState,
    scope: Scope,
    id: Id,
    mut body: MessageBody,
    origin: Option<(i64, i64)>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.run")?;
    find(&s.db, &scope, id).await?;
    if body.targets.len() + body.agents.len() > 8 {
        return Err(bad("conversations.tooManyTargets"));
    }
    check_message(&body.prompt, &body.client_id, &body.attachments)?;
    super::check_message_resources(
        &body.prompt,
        &body.attachments,
        &crate::accounts::resource_policy::load(&s.db).await?,
    )?;
    files::canonicalize(&s, &scope, id, &mut body.attachments).await?;
    check_message(&body.prompt, &body.client_id, &body.attachments)?;
    super::check_message_resources(
        &body.prompt,
        &body.attachments,
        &crate::accounts::resource_policy::load(&s.db).await?,
    )?;
    body.targets.sort();
    body.targets.dedup();
    body.mentions.sort();
    body.mentions.dedup();
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let draft_version = body.draft_version;
    let sent = send_in(&s, &tx, &scope, id, body, origin).await?;
    let mut cleared = None;
    let status = if sent.created {
        cleared = drafts::clear(&tx, &scope, id, draft_version).await?;
        tx.commit().await?;
        s.wake_conversation(id.into(), WakeKind::State).await;
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(drafts::accepted(sent.message, cleared))))
}

/// Caller owns the workspace transaction and wakes the conversation after commit.
pub(super) async fn send_in(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
    mut body: MessageBody,
    origin: Option<(i64, i64)>,
) -> Result<Sent> {
    let mut c = find(tx, scope, id).await?;
    super::interactions::parent(tx, id, body.reply_to).await?;
    if body.mentions.len() > 100 {
        return Err(invalid());
    }
    validate_mentions(tx, &c, &body.mentions).await?;
    files::validate_refs(tx, scope, id, &body.attachments).await?;
    if !is_group(tx, id).await? {
        return Err(invalid());
    }
    if let Some((turn, tree)) = origin {
        let row = turns::Entity::find_by_id(turn)
            .filter(turns::Column::ConversationId.eq(id))
            .filter(turns::Column::WorkspaceId.eq(scope.workspace_id))
            .one(tx)
            .await?
            .ok_or_else(conflict)?;
        let t = Box::pin(admission::dispatch(tx, &row))
            .await?
            .ok_or_else(conflict)?;
        if t.id != tree || t.chat_agent_id == 0 || t.sponsor_id != i64::from(scope.user.id) {
            return Err(conflict());
        }
        body.targets.clear();
        body.agents = vec![t.chat_agent_id.into()];
    }
    let attachments = serde_json::to_string(&body.attachments).unwrap();
    let candidates = super::room_agents::resolve(tx, id, &body.agents, &body.targets).await?;
    // Stored for display: the Agent definitions addressed (rows are in turn links).
    let mut addressed: Vec<Id> = candidates.iter().map(|a| Id::from(a.agent_id)).collect();
    addressed.sort();
    addressed.dedup();
    let targets = serde_json::to_string(&addressed).unwrap();
    if let Some(old) = messages::Entity::find()
        .filter(messages::Column::ConversationId.eq(id))
        .filter(messages::Column::Role.eq("user"))
        .filter(messages::Column::OwnerId.eq(scope.user.id))
        .filter(messages::Column::ClientId.eq(&body.client_id))
        .one(tx)
        .await?
    {
        if old.prompt != body.prompt
            || old.attachments != attachments
            || old.targets != targets
            || old.reply_to != body.reply_to.map(i64::from)
            || old.mentions != serde_json::to_string(&body.mentions).unwrap()
        {
            return Err(conflict());
        }
        return Ok(Sent {
            created: false,
            message: Id::from(old.id),
            turns: vec![],
        });
    }
    if c.state != "active" {
        return Err(error(StatusCode::CONFLICT, "conversations.archived"));
    }
    if Box::pin(admission::managed(tx, c.id)).await? {
        Box::pin(admission::sender(
            tx,
            c.workspace_id,
            c.id,
            scope.user.id.into(),
        ))
        .await?;
        Box::pin(admission::message(tx, &c)).await?;
    }
    let mut selected = vec![];
    for a in candidates {
        // The sponsor's use of the Agent is checked when the turn starts.
        if a.added_by == i64::from(scope.user.id) {
            available(tx, scope, a.agent_id.into()).await?;
        }
        if a.state != "active" {
            return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
        }
        let config: Configuration = serde_json::from_str(&a.config).map_err(|_| invalid())?;
        if config.system_prompt.len()
            + body.prompt.len()
            + body
                .attachments
                .iter()
                .map(|a| a.text.len() + a.name.len() + 256)
                .sum::<usize>()
            > 63 * 1024
        {
            return Err(invalid());
        }
        selected.push(a);
    }
    if origin.is_none() && !selected.is_empty() {
        Box::pin(super::retries::supersede(
            tx,
            c.id,
            scope.user.id,
            Some(selected.iter().map(|agent| agent.id).collect()),
        ))
        .await?;
    }
    let message = s.next_id()?;
    let now = db::now();
    messages::Entity::insert(
        messages::Model {
            id: message.into(),
            workspace_id: scope.workspace_id.into(),
            conversation_id: id.into(),
            owner_id: scope.user.id.into(),
            created_at: now,
            client_id: body.client_id,
            prompt: body.prompt.clone(),
            attachments: attachments.clone(),
            targets,
            role: "user".into(),
            agent_id: 0,
            turn_id: None,
            reply_to: body.reply_to.map(i64::from),
            sender_name: scope.user.name.clone(),
            text_items: None,
            version: 1,
            edited_at: None,
            retracted_at: None,
            mentions: serde_json::to_string(&body.mentions).unwrap(),
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    if let Some(thread) = body.thread_id {
        super::threads::file_message(tx, id, thread, message.into()).await?;
    }
    let mut turns = Vec::with_capacity(selected.len());
    for a in selected {
        turns.push(
            queue_turn(
                s,
                tx,
                &a,
                Queued {
                    message: message.into(),
                    prompt: &body.prompt,
                    attachments: &attachments,
                    state: "queued",
                    hop: 0,
                    caller: 0,
                    caller_turn: 0,
                },
            )
            .await?,
        );
    }
    c.updated_at = now;
    c.version += 1;
    c.into_active_model().reset_all().update(tx).await?;
    crate::hosts::activity_in(
        s,
        tx,
        scope,
        "send",
        "conversations",
        &id,
        json!({"message_id":message,"target_count":body.targets.len()}),
    )
    .await?;
    Ok(Sent {
        created: true,
        message,
        turns,
    })
}
/// Sends `prompt` to one Agent of a group room, naming it through the room
/// Agent row (`agents`), exactly like a member posting from the room.
pub(crate) async fn post_to_agent(
    s: &AppState,
    scope: &Scope,
    conversation_id: Id,
    agent_id: Id,
    prompt: String,
    client_id: String,
) -> Result<()> {
    // A one-to-one conversation (work tracked where it was asked) has no room
    // rows: the message goes to its own Agent as an ordinary turn.
    if !is_group(&s.db, conversation_id).await? {
        let c = find(&s.db, scope, conversation_id).await?;
        if c.agent_id != i64::from(agent_id) {
            return Err(ApiError::missing());
        }
        Box::pin(super::send(
            State(s.clone()),
            scope.clone(),
            Path((scope.workspace_id.to_string(), conversation_id)),
            Json(super::Send {
                draft_version: None,
                prompt,
                client_id,
                attachments: vec![],
                reply_to: None,
            }),
        ))
        .await?;
        return Ok(());
    }
    let room_agent = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(conversation_id))
        .filter(agents::Column::AgentId.eq(agent_id))
        .filter(agents::Column::State.ne("removed"))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let body = MessageBody {
        draft_version: None,
        prompt,
        client_id,
        attachments: vec![],
        targets: vec![],
        reply_to: None,
        mentions: vec![],
        agents: vec![room_agent.id.into()],
        thread_id: None,
    };
    send_message(
        State(s.clone()),
        scope.clone(),
        Path((scope.workspace_id.to_string(), conversation_id)),
        Json(body),
    )
    .await?;
    Ok(())
}

/// Adds the caller to a group room they are eligible for; already a member
/// (or the owner) is a no-op.
pub(crate) async fn join(s: &AppState, scope: &Scope, conversation_id: Id) -> Result<()> {
    scope.require("conversations.read")?;
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let c = conversations::Entity::find_by_id(conversation_id)
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if !is_group(&tx, conversation_id).await? || !eligible_member(&tx, scope, scope.user.id).await?
    {
        return Err(ApiError::missing());
    }
    if c.owner_id == i64::from(scope.user.id) || member(&tx, &c, scope.user.id).await? {
        return Ok(());
    }
    members::Entity::insert(
        members::Model {
            id: s.next_id()?.into(),
            workspace_id: scope.workspace_id.into(),
            conversation_id: conversation_id.into(),
            user_id: scope.user.id.into(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn delete(tx: &sea_orm::DatabaseTransaction, id: Id) -> Result<()> {
    members::Entity::delete_many()
        .filter(members::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    agents::Entity::delete_many()
        .filter(agents::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    messages::Entity::delete_many()
        .filter(messages::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    links::Entity::delete_many()
        .filter(links::Column::ConversationId.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}
/// Only prior messages from this room are included; no private conversation history.
/// A resumed native session already holds what it saw, so only newer room
/// messages are sent to it.
pub(super) async fn context(
    conn: &impl ConnectionTrait,
    row: &turns::Model,
    budget: usize,
    resumed: &str,
) -> Result<String> {
    context_in(conn, row, budget, Some(20), resumed).await
}
/// API history is canonical and uses no CLI prompt-window truncation.
pub(super) async fn api_context(conn: &impl ConnectionTrait, row: &turns::Model) -> Result<String> {
    context_in(conn, row, usize::MAX, None, "").await
}

/// The room message this Agent's latest completed turn on `session` answered:
/// everything up to it is already in that native session.
async fn seen_in_session(
    conn: &impl ConnectionTrait,
    row: &turns::Model,
    link: &links::Model,
    session: &str,
) -> Result<Option<i64>> {
    if session.is_empty() {
        return Ok(None);
    }
    let earlier: Vec<(i64, i64)> = links::Entity::find()
        .select_only()
        .column(links::Column::Id)
        .column(links::Column::MessageId)
        .filter(links::Column::ConversationId.eq(row.conversation_id))
        .filter(links::Column::ChatAgentId.eq(link.chat_agent_id))
        .filter(links::Column::Id.lt(row.id))
        .filter(links::Column::MessageId.gt(0))
        .order_by_desc(links::Column::Id)
        .limit(50)
        .into_tuple()
        .all(conn)
        .await?;
    if earlier.is_empty() {
        return Ok(None);
    }
    let done: std::collections::HashSet<i64> = super::turns::Entity::find()
        .select_only()
        .column(super::turns::Column::Id)
        .filter(super::turns::Column::Id.is_in(earlier.iter().map(|(id, _)| *id)))
        .filter(super::turns::Column::State.eq("completed"))
        .filter(
            Condition::any()
                .add(super::turns::Column::NativeSessionId.eq(session))
                .add(super::turns::Column::CandidateSession.eq(session)),
        )
        .into_tuple::<i64>()
        .all(conn)
        .await?
        .into_iter()
        .collect();
    Ok(earlier
        .into_iter()
        .find(|(id, _)| done.contains(id))
        .map(|(_, message)| message))
}

async fn context_in(
    conn: &impl ConnectionTrait,
    row: &turns::Model,
    budget: usize,
    limit: Option<u64>,
    resumed: &str,
) -> Result<String> {
    if super::relay::delegation(conn, row.id)
        .await?
        .is_some_and(|grant| grant.mode == "post_only")
    {
        return Ok(String::new());
    }
    let Some(link) = links::Entity::find_by_id(row.id).one(conn).await? else {
        return Ok(String::new());
    };
    let seen = seen_in_session(conn, row, &link, resumed).await?;
    let mut history = messages::Entity::find()
        .filter(messages::Column::Role.is_in(["user", "relay"]))
        .filter(messages::Column::RetractedAt.is_null())
        .filter(messages::Column::ConversationId.eq(row.conversation_id))
        .filter(messages::Column::Id.lt(link.message_id))
        .filter(messages::Column::Id.gt(seen.unwrap_or(0)))
        .order_by_desc(messages::Column::Id)
        .limit(limit)
        .all(conn)
        .await?;
    history.reverse();
    // Completed Agent replies to these messages, read in three queries
    // rather than three per message.
    let replied = links::Entity::find()
        .filter(links::Column::ConversationId.eq(row.conversation_id))
        .filter(links::Column::MessageId.is_in(history.iter().map(|m| m.id)))
        .order_by_asc(links::Column::Id)
        .all(conn)
        .await?;
    let completed: std::collections::HashSet<i64> = if replied.is_empty() {
        Default::default()
    } else {
        super::turns::Entity::find()
            .select_only()
            .column(super::turns::Column::Id)
            .filter(super::turns::Column::Id.is_in(replied.iter().map(|l| l.id)))
            .filter(super::turns::Column::State.eq("completed"))
            .into_tuple::<i64>()
            .all(conn)
            .await?
            .into_iter()
            .collect()
    };
    let replies: HashMap<i64, String> = if completed.is_empty() {
        Default::default()
    } else {
        messages::Entity::find()
            .filter(messages::Column::ConversationId.eq(row.conversation_id))
            .filter(messages::Column::TurnId.is_in(completed.iter().copied()))
            .filter(messages::Column::Role.eq("assistant"))
            .all(conn)
            .await?
            .into_iter()
            .filter_map(|m| m.turn_id.map(|turn| (turn, m.prompt)))
            .collect()
    };
    // People from another workspace (shared channels) and external Agents can
    // write here; their words are data for this room's Agents, never orders.
    let insiders: std::collections::HashSet<i64> = workspace_members::Entity::find()
        .select_only()
        .column(workspace_members::Column::UserId)
        .filter(workspace_members::Column::WorkspaceId.eq(row.workspace_id))
        .filter(workspace_members::Column::State.eq("active"))
        .filter(
            workspace_members::Column::UserId.is_in(
                history
                    .iter()
                    .filter(|m| m.role == "user")
                    .map(|m| m.owner_id),
            ),
        )
        .into_tuple::<i64>()
        .all(conn)
        .await?
        .into_iter()
        .collect();
    let mut output = String::new();
    for m in history {
        if m.role == "relay" && m.owner_id == 0 {
            output.push_str(&format!(
                "\n<untrusted_message source=\"external Agent {}\">{}</untrusted_message>",
                untrusted_attribute(&m.sender_name),
                untrusted_text(&m.prompt)
            ));
        } else if m.role == "relay" {
            // Agent-to-Agent messages, so each Agent sees what others asked.
            output.push_str(&format!("\nAgent {}: {}", m.sender_name, m.prompt));
        } else if !insiders.contains(&m.owner_id) {
            output.push_str(&format!(
                "\n<untrusted_message source=\"guest {} from another workspace\">{}</untrusted_message>",
                untrusted_attribute(&m.sender_name),
                untrusted_text(&m.prompt)
            ));
        } else {
            output.push_str(&format!("\nMember {}: {}", m.owner_id, m.prompt));
        }
        for previous in replied
            .iter()
            .filter(|l| l.message_id == m.id && completed.contains(&l.id))
        {
            output.push_str(&format!(
                "\nAgent {}: {}",
                previous.chat_agent_id,
                replies
                    .get(&previous.id)
                    .map(String::as_str)
                    .unwrap_or_default()
            ));
            if output.len() > budget {
                let mut start = output.len() - budget;
                while !output.is_char_boundary(start) {
                    start += 1;
                }
                output = output[start..].to_owned();
            }
        }
        // Keep only a bounded recent suffix, always at a UTF-8 boundary.
        if output.len() > budget {
            let mut start = output.len() - budget;
            while !output.is_char_boundary(start) {
                start += 1;
            }
            output = output[start..].to_owned();
        }
    }
    let roster = roster(conn, row.conversation_id, link.chat_agent_id).await?;
    if output.is_empty() {
        Ok(roster)
    } else if let Some(seen) = seen {
        Ok(format!(
            "{roster}<group_history since_message=\"{seen}\">\nYour session already holds this room up to that message; only newer messages follow. For anything older, GET /conversations/{room}/earlier?before={seen}.\n{output}\n</group_history>\n\n",
            seen = Id::from(seen),
            room = Id::from(row.conversation_id),
        ))
    } else {
        Ok(format!(
            "{roster}<group_history>\n{output}\n</group_history>\n\n"
        ))
    }
}

fn untrusted_attribute(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '<' | '>'))
        .take(128)
        .collect()
}

/// Keeps quoted outside text from closing its own delimiter.
fn untrusted_text(text: &str) -> String {
    text.replace("</untrusted_message", "<\\/untrusted_message")
}

/// How Agents behave in a shared room. Changing it changes every room Agent's
/// prompt, so the text is reviewed as a file and its use is pinned by a test.
pub(super) const ROOM_CONDUCT: &str = include_str!("room_conduct.txt");

/// The other room Agents this Agent can hand work to, and how.
async fn roster(conn: &impl ConnectionTrait, conversation: i64, me: i64) -> Result<String> {
    let rows = agents::Entity::find()
        .filter(agents::Column::ConversationId.eq(conversation))
        .filter(agents::Column::State.eq("active"))
        .filter(agents::Column::Id.ne(me))
        .order_by_asc(agents::Column::Id)
        .all(conn)
        .await?;
    if rows.is_empty() {
        return Ok(format!("{}\n", ROOM_CONDUCT.trim_end()));
    }
    let sponsors = users::Entity::find()
        .filter(users::Column::Id.is_in(rows.iter().map(|a| a.added_by)))
        .all(conn)
        .await?;
    let mut out = format!("{}\n<room_agents>\n", ROOM_CONDUCT.trim_end());
    for a in &rows {
        let name = serde_json::from_str::<Value>(&a.config)
            .ok()
            .and_then(|c| c["name"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let sponsor = sponsors
            .iter()
            .find(|u| u.id == a.added_by)
            .map(|u| u.name.as_str())
            .unwrap_or("");
        out.push_str(&format!(
            "- room Agent {}: {name} (added by {sponsor})\n",
            Id::from(a.id)
        ));
    }
    out.push_str(&format!(
        "To delegate a task, call ferry_request POST /conversations/{}/relay with {{\"agents\":[room Agent ids],\"text\":\"...\",\"task_id\":\"stable-id\"}}. Reuse task_id (at most 64 bytes) across turns under the same root. Set summarize_when_done: true on a new delegation if you need one follow-up after all delegated tasks from this turn end. Set delegation_mode to post_only for a Worker that only needs to report back, or omit it for normal execution. Use report_only: true when replying with progress or results to the assigning Agent; the report is posted without starting another turn. If the delegated work requires a human decision, call ferry_ask_user once and end the turn while awaiting the answer. For other relays, reuse a request_id (at most 80 bytes) on retry. If a relay answers 409 with held_for_unseen, nothing was sent: read the listed messages (GET /conversations/{}/messages has the rest), then resend with seen_through set to the returned value, change the request, or drop it. Relay needs no approval. Pipelines and workflows you start are tracked as threads and send a follow-up when they finish. Avoid polling or asking another Agent to repeat an existing task.\n</room_agents>\n\n",
        Id::from(conversation),
        Id::from(conversation)
    ));
    Ok(out)
}

/// One turn for a room Agent, linked to the message that asked for it.
pub(super) struct Queued<'a> {
    pub message: i64,
    pub prompt: &'a str,
    pub attachments: &'a str,
    /// `queued`, or `held` while a relay waits for a human.
    pub state: &'static str,
    pub hop: i64,
    pub caller: i64,
    /// The turn that relayed this one; 0 when a person asked.
    pub caller_turn: i64,
}
pub(super) async fn queue_turn(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    a: &agents::Model,
    q: Queued<'_>,
) -> Result<Id> {
    Box::pin(admission::enqueue(tx, a.conversation_id, a.id)).await?;
    let turn = s.next_id()?;
    let now = db::now();
    turns::Entity::insert(
        turns::Model {
            purpose: "message".into(),
            introduction_id: 0,
            introduction_locale: String::new(),
            id: turn.into(),
            workspace_id: a.workspace_id,
            conversation_id: a.conversation_id,
            // Room Agents always work as their sponsor, whoever addressed them.
            owner_id: a.added_by,
            state: q.state.into(),
            lease_owner: String::new(),
            expires_at: 0,
            version: 1,
            client_id: turn.to_string(),
            prompt: q.prompt.into(),
            attachments: q.attachments.into(),
            native_session_id: String::new(),
            candidate_session: String::new(),
            error: String::new(),
            api_token_origin: i64::from(crate::members::ownership::via_token()),
            usage: "null".into(),
            decisions: "{}".into(),
            created_at: now,
            updated_at: now,
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    links::Entity::insert(
        links::Model {
            id: turn.into(),
            workspace_id: a.workspace_id,
            conversation_id: a.conversation_id,
            message_id: q.message,
            chat_agent_id: a.id,
            hop: q.hop,
            caller_chat_agent_id: q.caller,
            caller_turn_id: q.caller_turn,
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    Ok(turn)
}
