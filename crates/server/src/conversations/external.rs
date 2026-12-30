//! Workspace-managed identities whose bearer token can only post room events.
use super::*;
use crate::entities::{
    ai_chat_messages as chat, ai_external_agent_rooms as grants, ai_external_agents as agents,
};
use axum::{
    extract::{DefaultBodyLimit, Multipart},
    http::{HeaderMap, header},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/external-agents", get(list).post(create))
        .route(
            "/{workspace}/external-agents/{agent}/credentials",
            post(rotate).delete(revoke),
        )
        .route(
            "/{workspace}/conversations/{id}/external-agents",
            get(room_agents),
        )
        .route(
            "/{workspace}/conversations/{id}/external-agents/{agent}",
            axum::routing::put(grant).delete(ungrant),
        )
}

pub(crate) fn ingress() -> Router<AppState> {
    Router::new()
        .route(
            "/api/external-agents/{agent}/rooms/{room}/events",
            post(event),
        )
        .route(
            "/api/external-agents/{agent}/rooms/{room}/files",
            post(file_event).layer(DefaultBodyLimit::disable()),
        )
}

fn admin(scope: &Scope) -> Result<()> {
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    scope.require("members.update")
}

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn view(a: &agents::Model) -> Value {
    json!({"id": Id::from(a.id), "name":a.name, "active":!a.token_hash.is_empty(), "created_at":a.created_at})
}

async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    admin(&scope)?;
    let spec = crate::resources::resource::Spec {
        search: &["name"],
        filters: &[],
        sortable: &["name", "created_at"],
        default_sort: "name",
    };
    let query = crate::resources::resource::ListQuery::parse(&spec, &raw)?;
    let (rows, total) = crate::resources::resource::list::<agents::Entity, agents::Model>(
        &s.db,
        &spec,
        agents::Entity::find(),
        &scope.workspace_id,
        &query,
    )
    .await?;
    Ok(Json(
        json!({"items":rows.iter().map(view).collect::<Vec<_>>(),
        "total":total,"page":query.page,"page_size":query.page_size}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAgent {
    name: String,
}

async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<CreateAgent>,
) -> Result<Json<Value>> {
    admin(&scope)?;
    let name = body.name.trim();
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let token = new_token();
    let now = db::now();
    let id = s.next_id()?;
    let agent = agents::Model {
        id: id.into(),
        workspace_id: scope.workspace_id.into(),
        name: name.into(),
        token_hash: digest(&token),
        created_at: now,
        updated_at: now,
        created_by: scope.user.id.into(),
        updated_by: scope.user.id.into(),
    };
    let result = view(&agent);
    agents::Entity::insert(agent.into_active_model())
        .exec(&tx)
        .await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "create",
        "external-agents",
        &id,
        json!({"name":name}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"agent":result,"token":token})))
}

async fn find_agent(conn: &impl ConnectionTrait, workspace: Id, id: Id) -> Result<agents::Model> {
    agents::Entity::find_by_id(id)
        .filter(agents::Column::WorkspaceId.eq(workspace))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

async fn rotate(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    credentials(s, scope, id, Some(new_token())).await
}

async fn revoke(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    credentials(s, scope, id, None).await
}

async fn credentials(
    s: AppState,
    scope: Scope,
    id: Id,
    token: Option<String>,
) -> Result<Json<Value>> {
    admin(&scope)?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut row = find_agent(&tx, scope.workspace_id, id).await?;
    row.token_hash = token.as_deref().map(digest).unwrap_or_default();
    row.updated_at = db::now();
    row.updated_by = scope.user.id.into();
    let result = view(&row);
    row.into_active_model().reset_all().update(&tx).await?;
    let action = if token.is_some() {
        "rotate_credentials"
    } else {
        "revoke_credentials"
    };
    crate::hosts::activity_in(&s, &tx, &scope, action, "external-agents", &id, json!({})).await?;
    tx.commit().await?;
    Ok(Json(json!({"agent":result,"token":token})))
}

async fn room_agents(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    find(&s.db, &scope, id).await?;
    let ids = grants::Entity::find()
        .select_only()
        .column(grants::Column::AgentId)
        .filter(grants::Column::ConversationId.eq(id))
        .into_tuple::<i64>()
        .all(&s.db)
        .await?;
    let agents = agents::Entity::find()
        .filter(agents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(agents::Column::Id.is_in(ids))
        .order_by_asc(agents::Column::Name)
        .all(&s.db)
        .await?;
    Ok(Json(
        json!({"items":agents.iter().map(view).collect::<Vec<_>>(),"total":agents.len(),"page":1,"page_size":agents.len().max(1)}),
    ))
}

async fn grant(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, agent)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    change_grant(s, scope, room, agent, true).await
}

async fn ungrant(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, agent)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    change_grant(s, scope, room, agent, false).await
}

async fn change_grant(
    s: AppState,
    scope: Scope,
    room: Id,
    agent: Id,
    enabled: bool,
) -> Result<Json<Value>> {
    admin(&scope)?;
    scope.require("conversations.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let mut c = find(&tx, &scope, room).await?;
    if c.owner_id != i64::from(scope.user.id) || !groups::is_group(&tx, room).await? {
        return Err(ApiError::missing());
    }
    find_agent(&tx, scope.workspace_id, agent).await?;
    let key = (i64::from(room), i64::from(agent));
    let present = grants::Entity::find_by_id(key).one(&tx).await?.is_some();
    if present != enabled {
        if enabled {
            grants::Entity::insert(
                grants::Model {
                    conversation_id: room.into(),
                    agent_id: agent.into(),
                    created_at: db::now(),
                    created_by: scope.user.id.into(),
                }
                .into_active_model(),
            )
            .exec(&tx)
            .await?;
        } else {
            grants::Entity::delete_by_id(key).exec(&tx).await?;
        }
        c.version += 1;
        c.into_active_model().reset_all().update(&tx).await?;
        crate::hosts::activity_in(
            &s,
            &tx,
            &scope,
            "external_agent_access",
            "conversations",
            &room,
            json!({"agent_id":agent,"enabled":enabled}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"enabled":enabled})))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EventKind {
    Message,
    Status,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalEvent {
    event_id: String,
    kind: EventKind,
    text: String,
}

async fn event(
    State(s): State<AppState>,
    Path((agent, room)): Path<(Id, Id)>,
    headers: HeaderMap,
    Json(body): Json<ExternalEvent>,
) -> Result<Json<Value>> {
    let hash = bearer_hash(&headers)?;
    let identity = identity(&s.db, agent, &hash).await?;
    record_event(&s, &identity, room, body, None).await
}

async fn file_event(
    State(s): State<AppState>,
    Path((agent, room)): Path<(Id, Id)>,
    headers: HeaderMap,
    mut data: Multipart,
) -> Result<Json<Value>> {
    let hash = bearer_hash(&headers)?;
    let identity = identity(&s.db, agent, &hash).await?;
    let c = posting_room(&s.db, &identity, room).await?;
    let mut field = data
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if field.name() != Some("event") {
        return Err(invalid());
    }
    let mut metadata = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| invalid())? {
        if metadata.len().saturating_add(chunk.len()) > 2 * 1024 * 1024 {
            return Err(invalid());
        }
        metadata.extend_from_slice(&chunk);
    }
    drop(field);
    let body: ExternalEvent = serde_json::from_slice(&metadata).map_err(|_| invalid())?;
    if !matches!(body.kind, EventKind::Message) {
        return Err(invalid());
    }
    let field = data
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let file = files::ExternalUpload::stage(&s, &c, field).await?;
    if data.next_field().await.map_err(|_| invalid())?.is_some() {
        return Err(invalid());
    }
    record_event(&s, &identity, room, body, Some(file)).await
}

fn bearer_hash(headers: &HeaderMap) -> Result<String> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 64)
        .ok_or_else(ApiError::unauthorized)?;
    Ok(digest(token))
}

async fn identity(conn: &impl ConnectionTrait, agent: Id, hash: &str) -> Result<agents::Model> {
    let identity = agents::Entity::find_by_id(agent)
        .one(conn)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    if !bool::from(identity.token_hash.as_bytes().ct_eq(hash.as_bytes())) {
        return Err(ApiError::unauthorized());
    }
    Ok(identity)
}

async fn posting_room(
    conn: &impl ConnectionTrait,
    identity: &agents::Model,
    room: Id,
) -> Result<conversations::Model> {
    let c = conversations::Entity::find_by_id(room)
        .filter(conversations::Column::WorkspaceId.eq(identity.workspace_id))
        .filter(conversations::Column::State.eq("active"))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    Box::pin(admission::message(conn, &c)).await?;
    if grants::Entity::find_by_id((c.id, identity.id))
        .one(conn)
        .await?
        .is_none()
    {
        return Err(ApiError::missing());
    }
    Ok(c)
}

async fn record_event(
    s: &AppState,
    preliminary: &agents::Model,
    room: Id,
    body: ExternalEvent,
    file: Option<files::ExternalUpload>,
) -> Result<Json<Value>> {
    let agent = Id::from(preliminary.id);
    let attachments: Vec<_> = file.iter().map(files::ExternalUpload::attachment).collect();
    check_message(&body.text, &body.event_id, &attachments)?;
    if body.event_id.len() > 80 {
        return Err(invalid());
    }
    let prepared = match &file {
        Some(file) => Some(file.prepare(s).await?),
        None => None,
    };
    let tx = crate::variables::transaction(s, preliminary.workspace_id.into()).await?;
    let identity = identity(&tx, agent, &preliminary.token_hash).await?;
    let mut c = posting_room(&tx, &identity, room).await?;
    let policy = crate::accounts::resource_policy::load(&tx).await?;
    check_message_resources(&body.text, &attachments, &policy)?;
    let client_id = format!("external:{agent}:{}", body.event_id);
    let kind = match body.kind {
        EventKind::Message => "external_message",
        EventKind::Status => "external_status",
    };
    let metadata = json!({ "kind": kind }).to_string();
    if let Some(previous) = chat::Entity::find()
        .filter(chat::Column::ConversationId.eq(room))
        .filter(chat::Column::OwnerId.eq(0))
        .filter(chat::Column::Role.eq("relay"))
        .filter(chat::Column::ClientId.eq(&client_id))
        .one(&tx)
        .await?
    {
        let previous_attachments: Vec<Attachment> =
            serde_json::from_str(&previous.attachments).map_err(|_| invalid())?;
        let same_file = match &file {
            Some(file) => file.matches(&tx, &previous_attachments).await?,
            None => previous_attachments.is_empty(),
        };
        if previous.prompt != body.text
            || previous.text_items.as_deref() != Some(metadata.as_str())
            || !same_file
        {
            return Err(conflict());
        }
        return Ok(Json(json!({"message_id":Id::from(previous.id)})));
    }
    if let (Some(file), Some(prepared)) = (&file, &prepared) {
        file.attach(s, &tx, prepared).await?;
    }
    let message = s.next_id()?;
    let now = db::now();
    chat::Entity::insert(
        chat::Model {
            id: message.into(),
            workspace_id: identity.workspace_id,
            conversation_id: room.into(),
            owner_id: 0,
            created_at: now,
            client_id,
            prompt: body.text,
            attachments: serde_json::to_string(&attachments).map_err(|_| invalid())?,
            targets: "[]".into(),
            role: "relay".into(),
            agent_id: agent.into(),
            turn_id: None,
            reply_to: None,
            sender_name: identity.name,
            text_items: Some(metadata),
            version: 1,
            edited_at: None,
            retracted_at: None,
            mentions: "[]".into(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    c.version += 1;
    c.updated_at = now;
    c.into_active_model().reset_all().update(&tx).await?;
    tx.commit().await?;
    s.wake_conversation(room.into(), WakeKind::State).await;
    Ok(Json(json!({"message_id":message})))
}

pub(super) async fn delete(conn: &impl ConnectionTrait, room: Id) -> Result<()> {
    grants::Entity::delete_many()
        .filter(grants::Column::ConversationId.eq(room))
        .exec(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversations::tests::assert_wakes;

    #[tokio::test]
    async fn file_webhook_records_one_attachment_and_rejects_changed_replays() {
        use axum::{body::Body, extract::FromRequest, http::Request};

        let (_dir, s, room, mut owner, _, _, _) =
            super::super::tests::running_caller_and_target().await;
        owner
            .permissions
            .extend(["members.update".into(), "conversations.update".into()]);
        let Json(created) = create(
            State(s.clone()),
            owner.clone(),
            Json(CreateAgent {
                name: "Integration".into(),
            }),
        )
        .await
        .unwrap();
        let id: Id = serde_json::from_value(created["agent"]["id"].clone()).unwrap();
        let submit = |contents: &'static str| {
            let s = s.clone();
            let token = created["token"].as_str().unwrap().to_owned();
            async move {
                let request = Request::builder()
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
                    .body(Body::from(format!(concat!(
                        "--test\r\nContent-Disposition: form-data; name=\"event\"\r\n\r\n",
                        "{{\"event_id\":\"file-1\",\"kind\":\"message\",\"text\":\"\"}}\r\n",
                        "--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"report.txt\"\r\n",
                        "Content-Type: text/plain\r\n\r\n{}\r\n--test--\r\n",
                    ), contents))).unwrap();
                let headers = request.headers().clone();
                let payload = Multipart::from_request(request, &s).await.unwrap();
                file_event(State(s), Path((id, room)), headers, payload).await
            }
        };
        let mut wakes = s.subscribe_conversation(room.into());
        assert!(matches!(submit("report").await, Err(error) if error.0 == StatusCode::NOT_FOUND));
        change_grant(s.clone(), owner.clone(), room, id, true)
            .await
            .unwrap();
        let Json(first) = submit("report").await.unwrap();
        let Json(duplicate) = submit("report").await.unwrap();
        assert_eq!(first, duplicate);
        assert_wakes(&mut wakes, 1);
        assert!(matches!(submit("changed").await, Err(error) if error.0 == StatusCode::CONFLICT));

        let message: Id = serde_json::from_value(first["message_id"].clone()).unwrap();
        let saved = chat::Entity::find_by_id(message)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let attached: Vec<Attachment> = serde_json::from_str(&saved.attachments).unwrap();
        let [attachment] = attached.as_slice() else {
            panic!("expected one attachment")
        };
        assert_eq!(attachment.name, "report.txt");
        assert_eq!(attachment.size, 6);
        assert!(attachment.file_id.is_some());
        change_grant(s.clone(), owner, room, id, false)
            .await
            .unwrap();
        assert!(matches!(submit("report").await, Err(error) if error.0 == StatusCode::NOT_FOUND));
    }

    #[tokio::test]
    async fn p1_commit_external_identity_replays_events_and_revokes_each_access_path() {
        let (_dir, s, room, mut owner, mut member, _, _) =
            super::super::tests::running_caller_and_target().await;
        owner
            .permissions
            .extend(["members.update".into(), "conversations.update".into()]);
        let Json(created) = create(
            State(s.clone()),
            owner.clone(),
            Json(CreateAgent {
                name: "Integration".into(),
            }),
        )
        .await
        .unwrap();
        let id: Id = serde_json::from_value(created["agent"]["id"].clone()).unwrap();
        let token = created["token"].as_str().unwrap();
        let submit = |token: &str, target, text: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
            event(
                State(s.clone()),
                Path((id, target)),
                headers,
                Json(ExternalEvent {
                    event_id: "stable".into(),
                    kind: EventKind::Status,
                    text: text.into(),
                }),
            )
        };
        member.permissions.remove("members.update");
        assert!(
            matches!(change_grant(s.clone(), member.clone(), room, id, true).await, Err(error) if error.0 == StatusCode::FORBIDDEN)
        );
        member
            .permissions
            .extend(["members.update".into(), "conversations.update".into()]);
        assert!(
            matches!(change_grant(s.clone(), member, room, id, true).await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        let mut wakes = s.subscribe_conversation(room.into());
        assert!(
            matches!(submit(token, room, "Ready").await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        assert_wakes(&mut wakes, 0);
        change_grant(s.clone(), owner.clone(), room, id, true)
            .await
            .unwrap();
        let Json(first) = submit(token, room, "Ready").await.unwrap();
        assert_wakes(&mut wakes, 1);
        let Json(retry) = submit(token, room, "Ready").await.unwrap();
        assert_wakes(&mut wakes, 0);
        assert_eq!(first, retry);
        assert!(
            matches!(submit(token, room, "Changed").await, Err(error) if error.0 == StatusCode::CONFLICT)
        );
        assert_wakes(&mut wakes, 0);
        assert!(
            matches!(submit(token, 1.into(), "Ready").await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        change_grant(s.clone(), owner.clone(), room, id, false)
            .await
            .unwrap();
        assert!(
            matches!(submit(token, room, "Ready").await, Err(error) if error.0 == StatusCode::NOT_FOUND)
        );
        change_grant(s.clone(), owner.clone(), room, id, true)
            .await
            .unwrap();
        let Json(rotated) = credentials(s.clone(), owner.clone(), id, Some(new_token()))
            .await
            .unwrap();
        let second = rotated["token"].as_str().unwrap();
        assert!(
            matches!(submit(token, room, "Ready").await, Err(error) if error.0 == StatusCode::UNAUTHORIZED)
        );
        assert_eq!(submit(second, room, "Ready").await.unwrap().0, first);
        credentials(s.clone(), owner, id, None).await.unwrap();
        assert!(
            matches!(submit(second, room, "Ready").await, Err(error) if error.0 == StatusCode::UNAUTHORIZED)
        );
    }
}
