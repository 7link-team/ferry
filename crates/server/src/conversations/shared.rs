//! Cross-workspace invitations and a chat-only view of the shared room.
use super::*;
use crate::entities::{
    ai_chat_members as members, ai_chat_messages as chat, ai_shared_channels as channels, users,
    workspace_members, workspaces,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/shared-channels", get(incoming))
        .route(
            "/{workspace}/shared-channels/{share}",
            get(history).patch(change),
        )
        .route("/{workspace}/shared-channels/{share}/messages", post(send))
        .route("/{workspace}/shared-channels/{share}/read", post(read))
        .route(
            "/{workspace}/shared-channels/{share}/files",
            post(upload).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/shared-channels/{share}/files/{file}",
            get(download).delete(remove_file),
        )
        .route(
            "/{workspace}/conversations/{id}/shared-channels",
            get(outgoing).post(invite),
        )
        .route(
            "/{workspace}/conversations/{id}/shared-channels/{share}",
            axum::routing::delete(revoke),
        )
}

fn human(scope: &Scope, permission: &str) -> Result<()> {
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    scope.require(permission)
}

async fn owner_room(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    room: Id,
) -> Result<conversations::Model> {
    human(scope, "members.update")?;
    scope.require("conversations.update")?;
    let c = find(conn, scope, room).await?;
    if c.owner_id != i64::from(scope.user.id) || !groups::is_group(conn, room).await? {
        return Err(ApiError::missing());
    }
    Ok(c)
}

fn selected(row: &channels::Model) -> Vec<Id> {
    serde_json::from_str(&row.member_ids).unwrap_or_default()
}

async fn active_users(
    conn: &impl ConnectionTrait,
    workspace: Id,
    ids: &[Id],
) -> Result<Vec<users::Model>> {
    let active = workspace_members::Entity::find()
        .select_only()
        .column(workspace_members::Column::UserId)
        .filter(workspace_members::Column::WorkspaceId.eq(workspace))
        .filter(workspace_members::Column::State.eq("active"))
        .filter(workspace_members::Column::UserId.is_in(ids.iter().copied()))
        .into_tuple::<i64>()
        .all(conn)
        .await?;
    Ok(users::Entity::find()
        .filter(users::Column::Active.eq(1))
        .filter(users::Column::Id.is_in(active))
        .order_by_asc(users::Column::Name)
        .all(conn)
        .await?)
}

pub(super) async fn access(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    share: Id,
) -> Result<(channels::Model, conversations::Model)> {
    human(scope, "conversations.read")?;
    let row = channels::Entity::find_by_id(share)
        .filter(channels::Column::TargetWorkspaceId.eq(scope.workspace_id))
        .filter(channels::Column::State.eq("active"))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    if !selected(&row).contains(&scope.user.id)
        || active_users(conn, scope.workspace_id, &[scope.user.id])
            .await?
            .is_empty()
    {
        return Err(ApiError::missing());
    }
    let room = room(conn, &row).await?;
    Ok((row, room))
}

async fn room(conn: &impl ConnectionTrait, row: &channels::Model) -> Result<conversations::Model> {
    conversations::Entity::find_by_id(row.conversation_id)
        .filter(conversations::Column::WorkspaceId.eq(row.source_workspace_id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

fn view(row: &channels::Model) -> Value {
    json!({"id":Id::from(row.id),"target_workspace":Id::from(row.target_workspace_id),
        "source_workspace":Id::from(row.source_workspace_id),"state":row.state,"version":row.version})
}

fn envelope(items: Vec<Value>) -> Json<Value> {
    Json(json!({"total":items.len(),"page":1,"page_size":items.len().max(1),"items":items}))
}

async fn outgoing(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    owner_room(&s.db, &scope, id).await?;
    let rows = channels::Entity::find()
        .filter(channels::Column::ConversationId.eq(id))
        .order_by_asc(channels::Column::Id)
        .all(&s.db)
        .await?;
    Ok(envelope(rows.iter().map(view).collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invite {
    target_workspace: Id,
}

async fn invite(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Invite>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = owner_room(&tx, &scope, id).await?;
    if c.state != "active" || scope.workspace_id == body.target_workspace {
        return Err(conflict());
    }
    if workspaces::Entity::find_by_id(body.target_workspace)
        .one(&tx)
        .await?
        .is_none()
    {
        return Err(ApiError::missing());
    }
    let old = channels::Entity::find()
        .filter(channels::Column::ConversationId.eq(id))
        .filter(channels::Column::TargetWorkspaceId.eq(body.target_workspace))
        .one(&tx)
        .await?;
    let now = db::now();
    let mut row = if let Some(mut old) = old {
        if old.state != "revoked" {
            return Ok(Json(view(&old)));
        }
        old.version += 1;
        old
    } else {
        channels::Model {
            id: s.next_id()?.into(),
            conversation_id: c.id,
            source_workspace_id: scope.workspace_id.into(),
            target_workspace_id: body.target_workspace.into(),
            state: String::new(),
            member_ids: "[]".into(),
            created_at: now,
            created_by: scope.user.id.into(),
            updated_at: now,
            updated_by: scope.user.id.into(),
            version: 1,
        }
    };
    row.state = "pending".into();
    row.member_ids = "[]".into();
    let result = view(&row);
    save(&s, &tx, &scope, row, "invite_shared_channel").await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn incoming(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    human(&scope, "conversations.read")?;
    let rows = channels::Entity::find()
        .filter(channels::Column::TargetWorkspaceId.eq(scope.workspace_id))
        .filter(channels::Column::State.ne("revoked"))
        .order_by_desc(channels::Column::Id)
        .all(&s.db)
        .await?;
    let administrator = scope.require("members.update").is_ok();
    let mut items = Vec::new();
    for row in rows {
        let member = row.state == "active" && selected(&row).contains(&scope.user.id);
        if !administrator && !member {
            continue;
        }
        let c = room(&s.db, &row).await?;
        let mut item = view(&row);
        item["title"] = json!(c.title);
        item["updated_at"] = json!(c.updated_at.max(row.updated_at));
        item["can_open"] = json!(
            member
                && !active_users(&s.db, scope.workspace_id, &[scope.user.id])
                    .await?
                    .is_empty()
        );
        if administrator {
            item["member_ids"] = json!(selected(&row));
        }
        items.push(item);
    }
    Ok(envelope(items))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    version: i64,
    #[serde(default)]
    revoke: bool,
    #[serde(default)]
    member_ids: Vec<Id>,
}

async fn change(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(mut body): Json<Decision>,
) -> Result<Json<Value>> {
    human(&scope, "members.update")?;
    let prior = channels::Entity::find_by_id(id)
        .filter(channels::Column::TargetWorkspaceId.eq(scope.workspace_id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let tx = crate::variables::transaction(&s, prior.source_workspace_id.into()).await?;
    let current_scope = Scope::for_actor_in(&tx, scope.workspace_id, scope.user.id).await?;
    human(&current_scope, "members.update")?;
    let mut row = channels::Entity::find_by_id(id)
        .filter(channels::Column::TargetWorkspaceId.eq(scope.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if row.state == "revoked" || row.version != body.version {
        return Err(conflict());
    }
    room(&tx, &row).await?;
    if body.revoke {
        row.state = "revoked".into();
        row.member_ids = "[]".into();
    } else {
        body.member_ids.sort_unstable();
        body.member_ids.dedup();
        if body.member_ids.is_empty() || body.member_ids.len() > 100 {
            return Err(invalid());
        }
        if active_users(&tx, scope.workspace_id, &body.member_ids)
            .await?
            .len()
            != body.member_ids.len()
        {
            return Err(ApiError::missing());
        }
        row.state = "active".into();
        row.member_ids = serde_json::to_string(&body.member_ids).map_err(|_| invalid())?;
    }
    row.version += 1;
    let result = view(&row);
    save(&s, &tx, &scope, row, "decide_shared_channel").await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn revoke(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, share)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    owner_room(&tx, &scope, id).await?;
    let mut row = channels::Entity::find_by_id(share)
        .filter(channels::Column::ConversationId.eq(id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if row.state != "revoked" {
        row.state = "revoked".into();
        row.member_ids = "[]".into();
        row.version += 1;
        save(&s, &tx, &scope, row, "revoke_shared_channel").await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

async fn save(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    mut row: channels::Model,
    action: &str,
) -> Result<()> {
    row.updated_at = db::now();
    row.updated_by = scope.user.id.into();
    let resource = Id::from(row.conversation_id);
    let metadata = view(&row);
    if row.version == 1 {
        channels::Entity::insert(row.into_active_model())
            .exec(tx)
            .await?;
    } else {
        row.into_active_model().reset_all().update(tx).await?;
    }
    crate::hosts::activity_in(s, tx, scope, action, "conversations", &resource, metadata).await
}

pub(super) async fn guests(conn: &impl ConnectionTrait, room: Id) -> Result<Vec<users::Model>> {
    let rows = channels::Entity::find()
        .filter(channels::Column::ConversationId.eq(room))
        .filter(channels::Column::State.eq("active"))
        .all(conn)
        .await?;
    let mut people = Vec::new();
    for row in rows {
        people.extend(active_users(conn, row.target_workspace_id.into(), &selected(&row)).await?);
    }
    people.sort_unstable_by_key(|user| user.id);
    people.dedup_by_key(|user| user.id);
    Ok(people)
}

#[derive(Default, Deserialize)]
struct HistoryQuery {
    before: Option<Id>,
}

async fn history(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, share)): Path<(String, Id)>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>> {
    let conn = history_snapshot(&s.db).await?;
    let (_, c) = access(&conn, &scope, share).await?;
    let id = Id::from(c.id);
    let mut value = json!({"title":c.title,"state":c.state,"viewer_id":scope.user.id});
    let people = members::Entity::find()
        .filter(members::Column::ConversationId.eq(id))
        .all(&conn)
        .await?;
    let mut people = users::Entity::find()
        .filter(users::Column::Active.eq(1))
        .filter(users::Column::Id.is_in(people.iter().map(|m| m.user_id)))
        .all(&conn)
        .await?;
    people.extend(guests(&conn, id).await?);
    people.sort_unstable_by_key(|user| user.id);
    people.dedup_by_key(|user| user.id);
    value["members"] = json!(
        people
            .iter()
            .map(|u| json!({"id":Id::from(u.id),"name":u.name}))
            .collect::<Vec<_>>()
    );
    message_page(
        &conn,
        &scope,
        &c,
        &mut value,
        query.before.map(i64::from),
        HistoryView::Shared,
        HISTORY_BYTES,
    )
    .await?;
    conn.commit().await?;
    access(&s.db, &scope, share).await?;
    Ok(Json(value))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    prompt: String,
    client_id: String,
    #[serde(default)]
    mentions: Vec<Id>,
    #[serde(default)]
    attachments: Vec<Attachment>,
}

async fn check_attachments(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    room: &conversations::Model,
    attachments: &[Attachment],
) -> Result<()> {
    for id in attachments
        .iter()
        .filter_map(|attachment| attachment.file_id)
    {
        let file = files::resolve(conn, room.workspace_id.into(), room.id.into(), id).await?;
        if file.owner_id != i64::from(scope.user.id)
            && !files::references(conn, room.id.into(), id)
                .await?
                .iter()
                .any(|message| message.retracted_at.is_none())
        {
            return Err(ApiError::missing());
        }
    }
    Ok(())
}

async fn send(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, share)): Path<(String, Id)>,
    Json(mut body): Json<Send>,
) -> Result<Json<Value>> {
    human(&scope, "conversations.run")?;
    check_message(&body.prompt, &body.client_id, &body.attachments)?;
    if body.mentions.len() > 100 {
        return Err(invalid());
    }
    let (grant, room) = access(&s.db, &scope, share).await?;
    let storage_scope = Scope {
        workspace_id: room.workspace_id.into(),
        ..scope.clone()
    };
    check_message_resources(
        &body.prompt,
        &body.attachments,
        &crate::accounts::resource_policy::load(&s.db).await?,
    )?;
    check_attachments(&s.db, &scope, &room, &body.attachments).await?;
    files::canonicalize(&s, &storage_scope, room.id.into(), &mut body.attachments).await?;
    let tx = crate::variables::transaction(&s, grant.source_workspace_id.into()).await?;
    let (_, mut c) = access(&tx, &scope, share).await?;
    Box::pin(admission::message(&tx, &c)).await?;
    check_message_resources(
        &body.prompt,
        &body.attachments,
        &crate::accounts::resource_policy::load(&tx).await?,
    )?;
    check_attachments(&tx, &scope, &c, &body.attachments).await?;
    body.mentions.sort_unstable();
    body.mentions.dedup();
    super::groups::validate_mentions(&tx, &c, &body.mentions).await?;
    let mentions = serde_json::to_string(&body.mentions).map_err(|_| invalid())?;
    let attachments = serde_json::to_string(&body.attachments).map_err(|_| invalid())?;
    if let Some(old) = chat::Entity::find()
        .filter(chat::Column::ConversationId.eq(c.id))
        .filter(chat::Column::Role.eq("user"))
        .filter(chat::Column::OwnerId.eq(scope.user.id))
        .filter(chat::Column::ClientId.eq(&body.client_id))
        .one(&tx)
        .await?
    {
        if old.prompt != body.prompt
            || old.mentions != mentions
            || old.attachments != attachments
            || old.targets != "[]"
            || old.reply_to.is_some()
        {
            return Err(conflict());
        }
        return Ok(Json(json!({"id":Id::from(old.id)})));
    }
    if c.state != "active" {
        return Err(error(StatusCode::CONFLICT, "conversations.archived"));
    }
    let id = s.next_id()?;
    let now = db::now();
    chat::Entity::insert(
        chat::Model {
            id: id.into(),
            workspace_id: c.workspace_id,
            conversation_id: c.id,
            owner_id: scope.user.id.into(),
            created_at: now,
            client_id: body.client_id,
            prompt: body.prompt,
            attachments,
            targets: "[]".into(),
            role: "user".into(),
            agent_id: 0,
            turn_id: None,
            reply_to: None,
            sender_name: scope.user.name,
            text_items: None,
            version: 1,
            edited_at: None,
            retracted_at: None,
            mentions,
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    c.version += 1;
    c.updated_at = now;
    let conversation_id = c.id;
    c.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    s.wake_conversation(conversation_id, WakeKind::State).await;
    Ok(Json(json!({"id":id})))
}

async fn read(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, share)): Path<(String, Id)>,
    Json(body): Json<interactions::Read>,
) -> Result<Json<Value>> {
    let (grant, _) = access(&s.db, &scope, share).await?;
    let tx = crate::variables::transaction(&s, grant.source_workspace_id.into()).await?;
    let (_, c) = access(&tx, &scope, share).await?;
    interactions::record_read(&tx, &scope, &c, body.message_id).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

async fn download(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, share, file)): Path<(String, Id, Id)>,
    Query(query): Query<files::Download>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response> {
    let (_, c) = access(&s.db, &scope, share).await?;
    let references = files::references(&s.db, c.id.into(), file).await?;
    if !references.iter().any(|m| m.retracted_at.is_none()) {
        return Err(ApiError::missing());
    }
    let f = files::resolve(&s.db, c.workspace_id.into(), c.id.into(), file).await?;
    access(&s.db, &scope, share).await?;
    files::respond(&s, f, query, headers).await
}

async fn upload(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, share)): Path<(String, Id)>,
    data: axum::extract::Multipart,
) -> Result<(StatusCode, Json<Value>)> {
    human(&scope, "conversations.run")?;
    let (_, c) = access(&s.db, &scope, share).await?;
    files::upload_room(s, scope, c, Some(share), data).await
}

async fn remove_file(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, share, file)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    human(&scope, "conversations.run")?;
    let (grant, _) = access(&s.db, &scope, share).await?;
    let tx = crate::variables::transaction(&s, grant.source_workspace_id.into()).await?;
    let (_, room) = access(&tx, &scope, share).await?;
    files::remove_in(&tx, &room, scope.user.id, file).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn delete(conn: &impl ConnectionTrait, room: Id) -> Result<()> {
    channels::Entity::delete_many()
        .filter(channels::Column::ConversationId.eq(room))
        .exec(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversations::tests::assert_wakes;
    use axum::{
        body::Body,
        extract::{FromRequest, Multipart},
        http::Request,
    };

    async fn upload_file(
        s: &AppState,
        scope: Scope,
        room: conversations::Model,
        share: Option<Id>,
    ) -> Attachment {
        let request = Request::builder()
            .header("content-type", "multipart/form-data; boundary=test")
            .body(Body::from(concat!(
                "--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"notes.txt\"\r\n",
                "Content-Type: text/plain\r\n\r\nnotes\r\n--test--\r\n",
            )))
            .unwrap();
        let multipart = Multipart::from_request(request, s).await.unwrap();
        let (_, Json(file)) = files::upload_room(s.clone(), scope, room, share, multipart)
            .await
            .unwrap();
        serde_json::from_value(file).unwrap()
    }

    #[tokio::test]
    async fn p1_commit_shared_channel_restricts_history_send_and_reads_to_selected_target_members()
    {
        let (_dir, s, room_id, mut owner, mut guest, _, _) =
            super::super::tests::running_caller_and_target().await;
        owner
            .permissions
            .extend(["members.update".into(), "conversations.update".into()]);
        let mut target = workspaces::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        target.id = s.next_id().unwrap().into();
        let target_id = Id::from(target.id);
        target.name = "Other workspace".into();
        target.slug = "other-workspace".into();
        target.join_code = "different-join-code".into();
        workspaces::Entity::insert(target.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        let mut target_role = crate::entities::workspace_roles::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        target_role.id = s.next_id().unwrap().into();
        target_role.workspace_id = target_id.into();
        let role_id = target_role.id;
        guest
            .permissions
            .extend(["members.update".into(), "conversations.run".into()]);
        target_role.permissions = serde_json::to_string(&guest.permissions).unwrap();
        crate::entities::workspace_roles::Entity::insert(target_role.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        let mut membership = workspace_members::Entity::find_by_id(3)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        membership.id = s.next_id().unwrap().into();
        membership.workspace_id = target_id.into();
        membership.role_id = role_id;
        workspace_members::Entity::insert(membership.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        guest.workspace_id = target_id;
        let Json(invitation) = invite(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), room_id)),
            Json(Invite {
                target_workspace: guest.workspace_id,
            }),
        )
        .await
        .unwrap();
        let share: Id = serde_json::from_value(invitation["id"].clone()).unwrap();
        let target_path = || Path((target_id.to_string(), share));
        assert!(
            matches!(history(State(s.clone()), guest.clone(), target_path(), Query(HistoryQuery::default())).await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        change(
            State(s.clone()),
            guest.clone(),
            target_path(),
            Json(Decision {
                version: 1,
                revoke: false,
                member_ids: vec![guest.user.id],
            }),
        )
        .await
        .unwrap();
        assert!(find(&s.db, &guest, room_id).await.is_err());
        assert!(access(&s.db, &owner, share).await.is_err());
        let (_, room) = access(&s.db, &guest, share).await.unwrap();
        let file_path = |file| Path((target_id.to_string(), share, file));
        let own_draft = upload_file(&s, guest.clone(), room.clone(), Some(share))
            .await
            .file_id
            .unwrap();
        remove_file(State(s.clone()), guest.clone(), file_path(own_draft))
            .await
            .unwrap();
        assert!(
            files::resolve(&s.db, room.workspace_id.into(), room_id, own_draft)
                .await
                .is_err()
        );

        let another_owner = upload_file(&s, owner.clone(), room.clone(), None)
            .await
            .file_id
            .unwrap();
        assert!(matches!(
            remove_file(State(s.clone()), guest.clone(), file_path(another_owner)).await,
            Err(error) if error.0 == StatusCode::NOT_FOUND
        ));
        assert!(
            files::resolve(&s.db, room.workspace_id.into(), room_id, another_owner)
                .await
                .is_ok()
        );

        let attachment = upload_file(&s, guest.clone(), room, Some(share)).await;
        let file_id = attachment.file_id.unwrap();
        let request = || {
            Json(Send {
                prompt: "hello from the shared workspace".into(),
                client_id: "shared-once".into(),
                mentions: vec![owner.user.id],
                attachments: vec![attachment.clone()],
            })
        };
        let mut wakes = s.subscribe_conversation(room_id.into());
        let Json(first) = send(State(s.clone()), guest.clone(), target_path(), request())
            .await
            .unwrap();
        assert_wakes(&mut wakes, 1);
        assert_eq!(
            send(State(s.clone()), guest.clone(), target_path(), request())
                .await
                .unwrap()
                .0,
            first
        );
        assert_wakes(&mut wakes, 0);
        assert!(matches!(
            remove_file(State(s.clone()), guest.clone(), file_path(file_id)).await,
            Err(error) if error.0 == StatusCode::CONFLICT
        ));
        assert!(
            download(
                State(s.clone()),
                guest.clone(),
                file_path(file_id),
                Query(serde_json::from_value(json!({})).unwrap()),
                axum::http::HeaderMap::new(),
            )
            .await
            .is_ok()
        );
        let Json(snapshot) = history(
            State(s.clone()),
            guest.clone(),
            target_path(),
            Query(HistoryQuery::default()),
        )
        .await
        .unwrap();
        assert_eq!(
            snapshot["messages"].as_array().unwrap().last().unwrap()["prompt"],
            "hello from the shared workspace"
        );
        assert!(snapshot.get("config").is_none());
        assert!(snapshot.get("turns").is_none());
        let message_id = serde_json::from_value(first["id"].clone()).unwrap();
        read(
            State(s.clone()),
            guest.clone(),
            target_path(),
            Json(interactions::Read { message_id }),
        )
        .await
        .unwrap();
        let Json(snapshot) = history(
            State(s.clone()),
            guest.clone(),
            target_path(),
            Query(HistoryQuery::default()),
        )
        .await
        .unwrap();
        assert_eq!(snapshot["last_read_id"], first["id"]);

        let mut large = chat::Entity::find_by_id(i64::from(message_id))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        large.id = s.next_id().unwrap().into();
        large.client_id = "large-shared-message".into();
        large.prompt = "文".repeat(400_000);
        let before = Id::from(large.id);
        chat::Entity::insert(large.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        let Json(newest) = history(
            State(s.clone()),
            guest.clone(),
            target_path(),
            Query(HistoryQuery::default()),
        )
        .await
        .unwrap();
        assert_eq!(newest["messages"].as_array().unwrap().len(), 1);
        assert_eq!(newest["messages"][0]["id"], json!(before));
        assert_eq!(newest["has_earlier"], true);
        let Json(older) = history(
            State(s.clone()),
            guest.clone(),
            target_path(),
            Query(HistoryQuery {
                before: Some(before),
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            older["messages"].as_array().unwrap().last().unwrap()["id"],
            first["id"]
        );
        assert!(older.get("turns").is_none());
        revoke(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), room_id, share)),
        )
        .await
        .unwrap();
        assert!(
            matches!(send(State(s.clone()), guest.clone(), target_path(), request()).await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        assert_wakes(&mut wakes, 0);
        assert!(
            matches!(history(State(s.clone()), guest, target_path(), Query(HistoryQuery::default())).await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
    }
}
