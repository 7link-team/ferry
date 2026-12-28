//! Owner-only HTTP operations for the terminal conversation resource.
use super::store;
use crate::{
    accounts::{
        auth::{self, Account},
        workspace::Scope,
    },
    entities::terminal_conversations as tc,
    error::{ApiError, Json, Query, Result},
    snowflake::Id,
    state::{AppState, WakeKind},
};
use axum::{
    Router,
    extract::{FromRequestParts, Path, State},
    http::{StatusCode, request::Parts},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, TransactionTrait};
use serde::Deserialize;
use serde_json::{Value, json};

const ROOT: &str = "/{workspace}/terminal-conversations";

pub(crate) fn routes() -> Router<AppState> {
    resource_routes()
        .route_layer(middleware::from_fn(require_feature))
        .route(&format!("{ROOT}/capability"), get(capability))
}

fn resource_routes() -> Router<AppState> {
    let routes = Router::new()
        .route(ROOT, post(create))
        .route(&format!("{ROOT}/{{id}}"), get(detail).delete(remove))
        .route(
            &format!("{ROOT}/{{id}}/messages"),
            get(messages).post(send_message),
        )
        .route(
            &format!("{ROOT}/{{id}}/stream"),
            get(super::stream::upgrade),
        )
        .route(
            &format!("{ROOT}/{{id}}/message-receipts/{{request_id}}"),
            get(message_receipt).delete(dismiss_message_receipt),
        )
        .route(&format!("{ROOT}/{{id}}/stops"), post(stop))
        .route(
            &format!("{ROOT}/{{id}}/exit-confirmations"),
            post(confirm_exit),
        );
    #[cfg(feature = "terminal-conversation-test")]
    let routes = routes.route(&format!("{ROOT}/{{id}}/chat-trials"), post(chat_trial));
    routes
}

async fn require_feature(
    request: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response> {
    if !super::enabled() {
        return Err(ApiError::missing());
    }
    Ok(next.run(request).await)
}

pub(crate) struct Caller {
    pub(super) scope: Scope,
    pub(super) login: Id,
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self> {
        if parts
            .extensions
            .get::<crate::platform_tools::DelegatedScope>()
            .is_some()
            || crate::platform_tools::current_agent().is_some()
        {
            return Err(ApiError::forbidden());
        }
        // Only the browser session credential is eligible, including for GETs.
        if auth::cookie(&parts.headers, auth::COOKIE).is_none() {
            return Err(ApiError::unauthorized());
        }
        let account = Account::from_request_parts(parts, s).await?;
        let Path(params) =
            Path::<std::collections::HashMap<String, String>>::from_request_parts(parts, s)
                .await
                .map_err(|_| ApiError::missing())?;
        let workspace = params
            .get("workspace")
            .and_then(|id| id.parse::<Id>().ok())
            .filter(|id| i64::from(*id) > 0)
            .ok_or_else(ApiError::missing)?;
        let scope = Scope::for_actor(s, workspace, account.user.id).await?;
        super::require_membership(&s.db, scope.workspace_id, scope.user.id).await?;
        Ok(Self {
            scope,
            login: account.session_id,
        })
    }
}

impl Caller {
    pub(crate) fn read(&self) -> Result<()> {
        self.scope.require("conversations.read")?;
        self.scope.require("hosts.terminal")
    }

    pub(crate) async fn recheck_list(&self, s: &AppState, workspace: Id, actor: Id) -> Result<()> {
        use crate::accounts::workspace::StreamCredential;
        let scope = StreamCredential::Session(self.login)
            .recheck(s, workspace, actor)
            .await?;
        super::require_membership(&s.db, workspace, actor).await?;
        scope.require("conversations.read")?;
        scope.require("hosts.terminal")
    }

    pub(super) fn run(&self) -> Result<()> {
        self.read()?;
        for permission in ["conversations.run", "ai-agents.read", "ai-agents.use"] {
            self.scope.require(permission)?;
        }
        Ok(())
    }

    pub(super) async fn owned(&self, db: &impl ConnectionTrait, id: Id) -> Result<tc::Model> {
        tc::Entity::find_by_id(i64::from(id))
            .filter(tc::Column::WorkspaceId.eq(self.scope.workspace_id))
            .filter(tc::Column::OwnerId.eq(self.scope.user.id))
            .filter(tc::Column::Phase.ne("deleted"))
            .one(db)
            .await?
            .ok_or_else(ApiError::missing)
    }
}

#[derive(Deserialize)]
struct Target {
    host_id: Option<Id>,
    agent_id: Option<Id>,
}

async fn capability(
    State(s): State<AppState>,
    caller: Caller,
    Query(target): Query<Target>,
) -> Result<Json<Value>> {
    caller.read()?;
    if let Some(agent) = target.agent_id {
        use crate::entities::hosts;
        caller.run()?;
        caller.scope.require("conversations.create")?;
        let workspace = caller.scope.workspace_id;
        if super::enabled()
            && let Ok(agent) = crate::conversations::available(&s.db, &caller.scope, agent).await
            && let Ok((host, _)) = store::claude_target(&s.db, workspace, &agent).await
            && target.host_id.is_none_or(|id| i64::from(id) == host)
            && let Some(host) = hosts::Entity::find_by_id(host)
                .filter(hosts::Column::WorkspaceId.eq(workspace))
                .one(&s.db)
                .await?
        {
            let available =
                crate::cluster::target_advertises_terminal(&s, workspace, host.id.into())
                    .await
                    .unwrap_or(false);
            return Ok(Json(
                json!({"terminal_v1": available, "host": {"id": Id::from(host.id), "name": host.name, "state": host.state}}),
            ));
        }
        return Ok(Json(json!({"terminal_v1": false})));
    }
    let allowed = match target.host_id {
        Some(host) if super::enabled() => {
            crate::cluster::target_advertises_terminal(&s, caller.scope.workspace_id, host)
                .await
                .unwrap_or(false)
        }
        None if super::enabled() => crate::cluster::servers_advertise_terminal(&s)
            .await
            .unwrap_or(false),
        _ => false,
    };
    Ok(Json(json!({"terminal_v1": allowed})))
}

fn view(row: &tc::Model) -> Value {
    json!({
        "id": Id::from(row.id),
        "host_id": Id::from(row.host_id),
        "agent_id": Id::from(row.agent_id),
        "generation": row.generation,
        "title": row.title,
        "cwd": row.cwd,
        "phase": row.phase,
        "exit_proof": row.exit_proof,
        "record_state": row.record_state,
        "record_error": row.record_error,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "ended_at": row.ended_at,
    })
}

async fn detail(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
) -> Result<Response> {
    let started = tokio::time::Instant::now();
    let row = caller.owned(&s.db, id).await?;
    caller.read()?;
    use crate::entities::ai_agents;
    let agent = ai_agents::Entity::find_by_id(row.agent_id)
        .filter(ai_agents::Column::WorkspaceId.eq(row.workspace_id))
        .one(&s.db)
        .await?;
    let mut value = view(&row);
    value["agent_name"] = json!(agent.map(|agent| agent.name));
    let response = Json(value).into_response();
    super::stream::finish_read(&s, &caller, id, started, response).await
}

#[derive(Deserialize)]
struct History {
    line_offset: Option<i64>,
    block_no: Option<i32>,
    limit: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendMessage {
    generation: u64,
    request_id: uuid::Uuid,
    text: String,
}

async fn send_message(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
    headers: axum::http::HeaderMap,
    Json(input): Json<SendMessage>,
) -> Result<Response> {
    let connection = headers
        .get("x-terminal-connection")
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|value| uuid::Uuid::parse_str(value).ok())
                .ok_or_else(|| ApiError::bad("Invalid terminal connection"))
        })
        .transpose()?
        .unwrap_or_else(uuid::Uuid::new_v4);
    super::stream::send_chat(
        &s,
        &caller,
        id,
        input.generation,
        connection.to_string(),
        input.request_id.to_string(),
        input.text,
    )
    .await
}

#[derive(Deserialize)]
struct ReceiptQuery {
    generation: u64,
}

async fn message_receipt(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id, request_id)): Path<(Id, Id, uuid::Uuid)>,
    Query(query): Query<ReceiptQuery>,
) -> Result<Response> {
    super::stream::chat_receipt(
        &s,
        &caller,
        id,
        query.generation,
        request_id.to_string(),
        false,
    )
    .await
}

async fn dismiss_message_receipt(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id, request_id)): Path<(Id, Id, uuid::Uuid)>,
    Query(query): Query<ReceiptQuery>,
) -> Result<Response> {
    super::stream::chat_receipt(
        &s,
        &caller,
        id,
        query.generation,
        request_id.to_string(),
        true,
    )
    .await
}

#[cfg(feature = "terminal-conversation-test")]
#[derive(Deserialize)]
struct ChatTrial {
    generation: u64,
    request_id: uuid::Uuid,
    fault: Option<ferry_protocol::terminal_conversation::ChatFault>,
}

#[cfg(feature = "terminal-conversation-test")]
async fn chat_trial(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
    Json(input): Json<ChatTrial>,
) -> Result<Response> {
    super::stream::chat_trial(
        &s,
        &caller,
        id,
        input.generation,
        input.request_id.to_string(),
        input.fault,
    )
    .await
}

async fn messages(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
    Query(query): Query<History>,
) -> Result<axum::response::Response> {
    let started = tokio::time::Instant::now();
    let tx = s.db.begin().await?;
    let row = caller.owned(&tx, id).await?;
    caller.read()?;
    let after = match (query.line_offset, query.block_no) {
        (None, None) => None,
        (Some(offset), Some(block)) => Some((offset, block)),
        _ => {
            return Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("request.query"),
            ));
        }
    };
    let page = store::history(&tx, &row, after, query.limit.unwrap_or(100)).await?;
    tx.commit().await?;
    let items: Vec<_> = page
        .into_iter()
        .map(|item| {
            json!({
                "line_offset": item.line_offset,
                "block_no": item.block_no,
                "role": item.role,
                "body": item.body,
                "created_at": item.created_at,
            })
        })
        .collect();
    let response = Json(json!({"items": items})).into_response();
    super::stream::finish_read(&s, &caller, id, started, response).await
}

async fn remove(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
) -> Result<StatusCode> {
    caller.owned(&s.db, id).await?;
    caller.read()?;
    caller.scope.require("conversations.update")?;
    store::delete(
        &s,
        caller.scope.workspace_id,
        caller.scope.user.id,
        caller.login,
        id,
    )
    .await?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    generation: i64,
    confirmed: bool,
}

async fn stop(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<Generation>,
) -> Result<StatusCode> {
    let row = caller.owned(&s.db, id).await?;
    caller.run()?;
    if !body.confirmed {
        return Err(ApiError::forbidden());
    }
    store::stop(
        &s,
        caller.scope.workspace_id,
        caller.scope.user.id,
        caller.login,
        id,
        body.generation,
    )
    .await?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    // The durable stop is the acceptance point. The owner sweep redelivers
    // when this node cannot reach the current channel.
    let _ = crate::cluster::terminal_operation(
        &s,
        caller.scope.workspace_id,
        row.host_id.into(),
        crate::hosts::runner::TerminalOperation::Stop { id },
    )
    .await;
    Ok(StatusCode::ACCEPTED)
}

async fn confirm_exit(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
    Json(body): Json<Generation>,
) -> Result<StatusCode> {
    let row = caller.owned(&s.db, id).await?;
    caller.run()?;
    caller.scope.require("hosts.update")?;
    if !body.confirmed || body.generation != row.generation {
        return Err(ApiError::forbidden());
    }
    crate::cluster::terminal_operation(
        &s,
        caller.scope.workspace_id,
        row.host_id.into(),
        crate::hosts::runner::TerminalOperation::Confirm {
            id,
            generation: body.generation,
            actor: caller.scope.user.id,
            login: caller.login,
        },
    )
    .await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    host_id: Id,
    agent_id: Id,
    revision_id: Id,
    request_id: String,
    title: String,
    cwd: String,
}

async fn create(
    State(s): State<AppState>,
    caller: Caller,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<Value>)> {
    caller.read()?;
    caller.scope.require("conversations.create")?;
    let response = crate::cluster::terminal_operation(
        &s,
        caller.scope.workspace_id,
        body.host_id,
        crate::hosts::runner::TerminalOperation::Create {
            actor: caller.scope.user.id,
            login: caller.login,
            agent: body.agent_id,
            revision: body.revision_id.into(),
            request: body.request_id,
            title: body.title,
            cwd: body.cwd,
        },
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(response)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::entities::{sessions, users, worker_ids, workspace_members};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use sea_orm::{IntoActiveModel, sea_query::Expr};
    use tower_service::Service;

    const PATH: &str = "/1/terminal-conversations/900";

    pub(crate) async fn fixture() -> (tempfile::TempDir, AppState, tc::Model) {
        let (dir, s) = crate::agents::tests::setup().await;
        for id in [1_i64, 2] {
            users::Entity::update_many()
                .col_expr(users::Column::IsSuperadmin, Expr::value(1))
                .filter(users::Column::Id.eq(id))
                .exec(&s.db)
                .await
                .unwrap();
            sessions::Entity::insert(
                sessions::Model {
                    id,
                    token_hash: crate::tokens::fingerprint(&format!("terminal-test-{id}")),
                    user_id: id,
                    workspace_id: id,
                    created_at: 0,
                    seen_at: 0,
                    expires_at: crate::db::now() + 120_000,
                    ip: String::new(),
                    client_kind: None,
                    client_version: None,
                    client_build: None,
                    client_info: None,
                    client_changed_at: 0,
                    client_changed_by: 0,
                    user_agent: String::new(),
                }
                .into_active_model(),
            )
            .exec(&s.db)
            .await
            .unwrap();
        }
        // Both callers have access to both workspaces. Only the row filters
        // can hide the other workspace's row and the other user's row.
        for (user, workspace) in [(1_i64, 2_i64), (2, 1)] {
            let mut membership = workspace_members::Entity::find_by_id(user)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            membership.id = 900 + user;
            membership.workspace_id = workspace;
            membership.role_id = workspace;
            workspace_members::Entity::insert(membership.into_active_model())
                .exec(&s.db)
                .await
                .unwrap();
        }
        let row = tc::Model {
            id: 900,
            workspace_id: 1,
            owner_id: 1,
            login_id: 1,
            host_id: 1,
            agent_id: 1,
            revision_id: 1,
            installation_id: "install".into(),
            title: "Terminal".into(),
            cwd: "/cwd".into(),
            request_id: "00000000-0000-7000-8000-000000000001".into(),
            native_id: Some("00000000-0000-4000-8000-000000000001".into()),
            request_hash: "a".repeat(64),
            generation: 1,
            phase: "starting".into(),
            start_deadline: crate::db::now() + 120_000,
            exit_proof: None,
            record_state: "waiting".into(),
            record_error: None,
            file_key: None,
            next_offset: 0,
            prefix_hash: None,
            chain_head: None,
            created_at: 0,
            updated_at: 0,
            ended_at: None,
            created_by: 1,
            updated_by: 0,
            ended_by: 0,
        };
        tc::Entity::insert(row.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        (dir, s, row)
    }

    async fn request(
        app: &mut Router,
        method: &str,
        path: &str,
        user: i64,
        body: &str,
    ) -> (StatusCode, Vec<u8>) {
        let response = app
            .call(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("cookie", format!("{}=terminal-test-{user}", auth::COOKIE))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap();
        (
            response.status(),
            to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap()
                .to_vec(),
        )
    }

    #[tokio::test]
    async fn terminal_chat_post_hides_foreign_and_unknown_conversations() {
        let (_dir, s, _) = fixture().await;
        let mut app = resource_routes().with_state(s);
        let body = r#"{"generation":1,"request_id":"00000000-0000-4000-8000-000000000001","text":"fixture"}"#;
        let (foreign, _) = request(&mut app, "POST", &format!("{PATH}/messages"), 2, body).await;
        let (unknown, _) = request(
            &mut app,
            "POST",
            "/1/terminal-conversations/999999/messages",
            1,
            body,
        )
        .await;
        assert_eq!(foreign, StatusCode::NOT_FOUND);
        assert_eq!(unknown, foreign);
    }

    #[tokio::test]
    async fn terminal_stream_requires_origin_and_hides_other_users() {
        use ferry_protocol::terminal_conversation::{Phase, ServerMessage, decode_page};
        use futures::StreamExt;
        use tokio_tungstenite::{
            connect_async,
            tungstenite::{Error, client::IntoClientRequest},
        };

        let (_dir, s, row) = fixture().await;
        let app = resource_routes().with_state(s.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let request = |user, origin: Option<&str>| {
            let mut request = format!("ws://{address}{PATH}/stream")
                .into_client_request()
                .unwrap();
            request.headers_mut().insert(
                "cookie",
                format!("{}=terminal-test-{user}", auth::COOKIE)
                    .parse()
                    .unwrap(),
            );
            if let Some(origin) = origin {
                request
                    .headers_mut()
                    .insert("origin", origin.parse().unwrap());
            }
            request
        };
        let origin = format!("http://{address}");
        let other_scheme = format!("https://{address}");
        let same = Some(origin.as_str());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for (user, origin, expected) in [
                (2, same, StatusCode::NOT_FOUND),
                (1, None, StatusCode::FORBIDDEN),
                (1, Some(other_scheme.as_str()), StatusCode::FORBIDDEN),
                (1, Some("http://other.test"), StatusCode::FORBIDDEN),
            ] {
                let Err(Error::Http(response)) = connect_async(request(user, origin)).await else {
                    panic!("forbidden viewer upgraded");
                };
                assert_eq!(response.status(), expected);
            }
            let (mut socket, _) = connect_async(request(1, same)).await.unwrap();
            let state = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(
                decode_page::<ServerMessage>(&state).unwrap(),
                ServerMessage::State {
                    generation: row.generation as u64,
                    phase: Phase::Starting,
                }
            );
            s.wake_conversation_local(row.id, WakeKind::Event);
            let changed = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(
                decode_page::<ServerMessage>(&changed).unwrap(),
                ServerMessage::HistoryChanged {
                    generation: row.generation as u64,
                }
            );
        })
        .await
        .unwrap();
        server.abort();
    }

    fn viewer_request(
        address: std::net::SocketAddr,
    ) -> tokio_tungstenite::tungstenite::http::Request<()> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://{address}{PATH}/stream")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "cookie",
            format!("{}=terminal-test-1", auth::COOKIE).parse().unwrap(),
        );
        request
            .headers_mut()
            .insert("origin", format!("http://{address}").parse().unwrap());
        request
    }

    #[tokio::test]
    async fn terminal_stream_caps_upgrade_and_closes_unsubscribed_viewers() {
        use futures::StreamExt;
        use std::time::Duration;
        use tokio_tungstenite::{connect_async, tungstenite::Error};
        let (_dir, s, _) = fixture().await;
        let app = resource_routes().with_state(s);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut sockets = Vec::new();
        for _ in 0..8 {
            let (mut socket, _) = connect_async(viewer_request(address)).await.unwrap();
            assert!(socket.next().await.unwrap().unwrap().is_text());
            sockets.push(socket);
        }
        let Err(Error::Http(error)) = connect_async(viewer_request(address)).await else {
            panic!("ninth unregistered viewer upgraded");
        };
        assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
        let result = tokio::time::timeout(Duration::from_secs(12), sockets[0].next())
            .await
            .unwrap();
        assert!(!matches!(result, Some(Ok(frame)) if frame.is_text()));
        assert!(
            connect_async(viewer_request(address)).await.is_ok(),
            "expired upgrade still occupies a slot"
        );
        server.abort();
    }

    #[tokio::test]
    async fn terminal_stream_real_slow_socket_drops_the_buffer_and_fast_viewer_keeps_reading() {
        use ferry_protocol::terminal_conversation::{ServerMessage, decode_page};
        use futures::StreamExt;
        use std::{
            io,
            net::SocketAddr,
            pin::Pin,
            sync::{
                Arc, Mutex,
                atomic::{AtomicBool, Ordering},
            },
            task::{Context, Poll, Waker},
            time::Duration,
        };
        use tokio::{
            io::{AsyncRead, AsyncWrite, ReadBuf},
            net::{TcpListener, TcpStream},
            sync::Notify,
        };
        use tokio_tungstenite::connect_async;

        // Hold transport writes after the handshake. Both clients still use
        // real Axum upgrades and tungstenite framing on TCP.
        struct Gate {
            pause: AtomicBool,
            blocked: Notify,
            waker: Mutex<Option<Waker>>,
        }
        struct Socket(TcpStream, Option<Arc<Gate>>);
        impl AsyncRead for Socket {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_read(cx, buf)
            }
        }
        impl AsyncWrite for Socket {
            fn poll_write(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                bytes: &[u8],
            ) -> Poll<io::Result<usize>> {
                if let Some(gate) = &self.1
                    && gate.pause.load(Ordering::Acquire)
                {
                    *gate.waker.lock().unwrap() = Some(cx.waker().clone());
                    gate.blocked.notify_one();
                    return Poll::Pending;
                }
                Pin::new(&mut self.0).poll_write(cx, bytes)
            }
            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_flush(cx)
            }
            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_shutdown(cx)
            }
        }
        struct Listener(TcpListener, Option<Arc<Gate>>);
        impl axum::serve::Listener for Listener {
            type Io = Socket;
            type Addr = SocketAddr;
            async fn accept(&mut self) -> (Socket, SocketAddr) {
                let (socket, address) = axum::serve::Listener::accept(&mut self.0).await;
                (Socket(socket, self.1.take()), address)
            }
            fn local_addr(&self) -> io::Result<SocketAddr> {
                self.0.local_addr()
            }
        }
        let (_dir, s, row) = fixture().await;
        let app = resource_routes().with_state(s.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let gate = Arc::new(Gate {
            pause: AtomicBool::new(false),
            blocked: Notify::new(),
            waker: Mutex::new(None),
        });
        let io = Listener(listener, Some(gate.clone()));
        let server = tokio::spawn(async move { axum::serve(io, app).await.unwrap() });
        let (mut slow, _) = connect_async(viewer_request(address)).await.unwrap();
        assert!(slow.next().await.unwrap().unwrap().is_text());
        let (mut fast, _) = connect_async(viewer_request(address)).await.unwrap();
        assert!(fast.next().await.unwrap().unwrap().is_text());
        gate.pause.store(true, Ordering::Release);
        s.wake_conversation_local(row.id, WakeKind::Event);
        tokio::time::timeout(Duration::from_secs(2), async {
            gate.blocked.notified().await;
            let message = fast.next().await.unwrap().unwrap().into_text().unwrap();
            assert!(matches!(
                decode_page::<ServerMessage>(&message).unwrap(),
                ServerMessage::HistoryChanged { .. }
            ));
            let message = tokio::select! {
                message = slow.next() => message,
                _ = tokio::time::sleep(Duration::from_millis(1100)) => {
                    gate.pause.store(false, Ordering::Release);
                    if let Some(waker) = gate.waker.lock().unwrap().take() {
                        waker.wake();
                    }
                    slow.next().await
                }
            };
            assert!(
                !matches!(message, Some(Ok(frame)) if frame.is_text()),
                "late frame reached slow reader"
            );
        })
        .await
        .expect("slow upgrade must close at its flush deadline");
        server.abort();
    }

    #[tokio::test]
    async fn terminal_http_hides_foreign_users_and_workspaces() {
        let (_dir, s, _) = fixture().await;
        let mut app = resource_routes().with_state(s);
        for (method, suffix, body, own_status) in [
            ("GET", "", "", StatusCode::OK),
            ("GET", "/messages", "", StatusCode::OK),
            ("DELETE", "", "", StatusCode::CONFLICT),
            (
                "POST",
                "/stops",
                r#"{"generation":1,"confirmed":true}"#,
                StatusCode::ACCEPTED,
            ),
        ] {
            let unknown = request(
                &mut app,
                method,
                &format!("/1/terminal-conversations/901{suffix}"),
                1,
                body,
            )
            .await;
            assert_eq!(unknown.0, StatusCode::NOT_FOUND);
            assert_eq!(
                request(&mut app, method, &format!("{PATH}{suffix}"), 2, body).await,
                unknown
            );
            assert_eq!(
                request(
                    &mut app,
                    method,
                    &format!("/2/terminal-conversations/900{suffix}"),
                    1,
                    body
                )
                .await,
                unknown
            );
            assert_eq!(
                request(&mut app, method, &format!("{PATH}{suffix}"), 1, body)
                    .await
                    .0,
                own_status
            );
        }
    }

    #[tokio::test]
    async fn terminal_http_production_routes_remain_off() {
        let (_dir, s, _) = fixture().await;
        let mut app = routes().with_state(s);
        assert_eq!(
            request(&mut app, "GET", PATH, 1, "").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            request(&mut app, "GET", &format!("{PATH}/stream"), 1, "")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let (status, body) = request(
            &mut app,
            "GET",
            "/1/terminal-conversations/capability",
            1,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"terminal_v1": false})
        );
    }

    #[tokio::test]
    async fn terminal_http_tombstone_has_the_same_response_as_unknown() {
        let (_dir, s, row) = fixture().await;
        tc::Entity::update_many()
            .col_expr(tc::Column::Phase, Expr::value("ended"))
            .col_expr(tc::Column::ExitProof, Expr::value("never_started"))
            .col_expr(tc::Column::RecordState, Expr::value("complete"))
            .col_expr(tc::Column::EndedAt, Expr::value(1_i64))
            .filter(tc::Column::Id.eq(row.id))
            .exec(&s.db)
            .await
            .unwrap();
        let mut app = resource_routes().with_state(s);
        assert_eq!(
            request(&mut app, "DELETE", PATH, 1, "").await.0,
            StatusCode::NO_CONTENT
        );
        let unknown = request(&mut app, "GET", "/1/terminal-conversations/901", 1, "").await;
        assert_eq!(unknown.0, StatusCode::NOT_FOUND);
        assert_eq!(request(&mut app, "GET", PATH, 1, "").await, unknown);
    }

    #[tokio::test]
    async fn terminal_capability_an_old_live_node_closes_consensus() {
        let (_dir, s, _) = fixture().await;
        let now = crate::db::now();
        assert!(
            !crate::cluster::servers_advertise_terminal(&s)
                .await
                .unwrap()
        );
        for (worker_id, instance_id, info) in [
            (
                1,
                s.instance_id.as_str(),
                Some(r#"{"terminal_v1":true}"#.to_owned()),
            ),
            (2, "old-node", None),
        ] {
            worker_ids::Entity::insert(
                worker_ids::Model {
                    worker_id,
                    instance_id: instance_id.to_owned(),
                    heartbeat_at: now,
                    info,
                }
                .into_active_model(),
            )
            .exec(&s.db)
            .await
            .unwrap();
            assert_eq!(
                crate::cluster::servers_advertise_terminal(&s)
                    .await
                    .unwrap(),
                worker_id == 1
            );
        }
        worker_ids::Entity::update_many()
            .col_expr(worker_ids::Column::HeartbeatAt, Expr::value(0))
            .filter(worker_ids::Column::WorkerId.eq(2))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(
            crate::cluster::servers_advertise_terminal(&s)
                .await
                .unwrap()
        );
    }
}
