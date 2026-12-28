//! Owner-only terminal WebSockets and final checks for terminal responses.
use super::api::Caller;
use crate::{
    accounts::workspace::StreamCredential,
    cluster::{leases::RecordChange, terminal_operation, unavailable},
    entities::{hosts, terminal_conversations as tc},
    error::{ApiError, Result},
    hosts::runner::TerminalOperation,
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use ferry_protocol::terminal_conversation::{
    ChatReceipt, ChatResult, ChatText, ClientMessage, InputStatus, MAX_CHAT_BYTES, MAX_INPUT_BYTES,
    Phase, ServerMessage, ViewerAction, ViewerEvent, encode_page,
};
use futures::{Sink, SinkExt, StreamExt};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, future::poll_fn, pin::Pin, sync::Mutex, time::Duration};
use tokio::time::{Instant, timeout_at};

pub(crate) const CHECK_LIFE: Duration = Duration::from_millis(900);
const VIEWER_BYTES: usize = 256 * 1024;
const CLIENT_BYTES: usize = 6 * MAX_INPUT_BYTES + 1024;
const SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(10);
const VIEW_LEASE: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct ViewerSlot {
    #[serde(skip)]
    local_instance: usize,
    host: i64,
    conversation: i64,
    user: i64,
    socket: uuid::Uuid,
}

static VIEWERS: Mutex<BTreeSet<ViewerSlot>> = Mutex::new(BTreeSet::new());

struct HeldViewer(ViewerSlot);

fn check_capacity(slot: ViewerSlot, viewers: impl Iterator<Item = ViewerSlot>) -> Result<()> {
    let mut host = 0;
    let mut conversation = 0;
    let mut user = 0;
    for existing in viewers.filter(|existing| {
        existing.host == slot.host && existing.local_instance == slot.local_instance
    }) {
        host += 1;
        if existing.conversation == slot.conversation {
            conversation += 1;
            user += usize::from(existing.user == slot.user);
        }
    }
    if user >= 8 || conversation >= 32 || host >= 64 {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Terminal viewer limit reached".into(),
            None,
        ));
    }
    Ok(())
}

impl HeldViewer {
    fn reserve(slot: ViewerSlot) -> Result<Self> {
        let mut viewers = VIEWERS.lock().map_err(|_| unavailable())?;
        check_capacity(slot, viewers.iter().copied())?;
        viewers.insert(slot);
        Ok(Self(slot))
    }
}

#[cfg(test)]
#[test]
fn terminal_viewer_limits_count_the_conversation_and_host_independently() {
    let slot = |user, conversation, host| ViewerSlot {
        local_instance: 0,
        user,
        conversation,
        host,
        socket: uuid::Uuid::new_v4(),
    };
    // This exercises the aggregate limit independently of the owner-only
    // authorizer, which allows only one user to reach the upgrade today.
    let same_conversation: Vec<_> = (0..32).map(|user| slot(user, 1, 1)).collect();
    assert_eq!(
        check_capacity(slot(32, 1, 1), same_conversation.iter().copied())
            .unwrap_err()
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(check_capacity(slot(32, 2, 1), same_conversation.iter().copied()).is_ok());
    let same_host: Vec<_> = (0..64).map(|id| slot(id, id, 1)).collect();
    assert_eq!(
        check_capacity(slot(64, 64, 1), same_host.iter().copied())
            .unwrap_err()
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(check_capacity(slot(64, 64, 2), same_host.iter().copied()).is_ok());
}

#[derive(Clone, Copy)]
enum LeaseChange {
    Reserve,
    Renew,
    Release,
}

fn update_viewers(
    value: Option<&[u8]>,
    slot: ViewerSlot,
    change: LeaseChange,
    now: i64,
) -> Result<Vec<(ViewerSlot, i64)>> {
    let mut viewers: Vec<(ViewerSlot, i64)> = value
        .map(serde_json::from_slice)
        .transpose()
        .map_err(|_| unavailable())?
        .unwrap_or_default();
    viewers.retain(|(_, expiry)| *expiry > now);
    let expires = now + VIEW_LEASE.as_millis() as i64;
    match change {
        LeaseChange::Reserve => {
            check_capacity(slot, viewers.iter().map(|(viewer, _)| *viewer))?;
            viewers.push((slot, expires));
        }
        LeaseChange::Renew => {
            let (_, expiry) = viewers
                .iter_mut()
                .find(|(viewer, _)| *viewer == slot)
                .ok_or_else(unavailable)?;
            *expiry = expires;
        }
        LeaseChange::Release => viewers.retain(|(viewer, _)| *viewer != slot),
    }
    Ok(viewers)
}

#[cfg(test)]
#[test]
fn serialized_viewer_leases_keep_the_quota_and_expire() {
    let slot = ViewerSlot {
        local_instance: 0,
        host: 1,
        conversation: 2,
        user: 3,
        socket: uuid::Uuid::new_v4(),
    };
    let viewers: Vec<_> = (0..8)
        .map(|_| {
            (
                ViewerSlot {
                    socket: uuid::Uuid::new_v4(),
                    ..slot
                },
                100,
            )
        })
        .collect();
    let value = serde_json::to_vec(&viewers).unwrap();
    let refused = update_viewers(Some(&value), slot, LeaseChange::Reserve, 99).unwrap_err();
    assert_eq!(refused.0, StatusCode::TOO_MANY_REQUESTS);

    let viewers = update_viewers(Some(&value), slot, LeaseChange::Reserve, 100).unwrap();
    assert_eq!(viewers.len(), 1);
    let value = serde_json::to_vec(&viewers).unwrap();
    let renewed = update_viewers(Some(&value), slot, LeaseChange::Renew, 101).unwrap();
    assert_eq!(renewed[0].1, viewers[0].1 + 1);
    assert!(
        update_viewers(Some(&value), slot, LeaseChange::Release, 101)
            .unwrap()
            .is_empty()
    );
}

async fn cluster_slot(s: &AppState, slot: ViewerSlot, change: LeaseChange) -> Result<()> {
    use async_nats::jetstream::kv::Operation;
    use sea_orm::{
        ConnectionTrait,
        sea_query::{Alias, Query},
    };
    let cluster = s.cluster.as_ref().ok_or_else(unavailable)?;
    let key = format!("terminal-viewers.{}", slot.host);
    let now = Query::select()
        .expr_as(
            crate::db::now_expr(s.db.get_database_backend()),
            Alias::new("ms"),
        )
        .to_owned();
    for _ in 0..16 {
        let now: i64 =
            s.db.query_one(&now)
                .await?
                .ok_or_else(unavailable)?
                .try_get("", "ms")?;
        if let Some(node) = cluster.direct_node() {
            let record = node.shared_record(&key).await?;
            let value = record.as_ref().map(|record| record.value.as_bytes());
            let viewers = update_viewers(value, slot, change, now)?;
            let value = serde_json::to_string(&viewers).map_err(|_| unavailable())?;
            let edit = match record {
                Some(record) if viewers.is_empty() => RecordChange::Delete {
                    old: record.revision,
                },
                Some(record) => RecordChange::Replace {
                    old: record.revision,
                    value: &value,
                    fence: "",
                },
                None if viewers.is_empty() => return Ok(()),
                None => RecordChange::Insert {
                    value: &value,
                    fence: "",
                },
            };
            if node.edit_shared_record(&key, edit).await? {
                return Ok(());
            }
            continue;
        }
        let kv = cluster.nats_coordination()?;
        let entry = kv
            .entry(&key)
            .await
            .map_err(|_| unavailable())?
            .filter(|entry| entry.operation == Operation::Put);
        let value = entry.as_ref().map(|entry| entry.value.as_ref());
        let viewers = update_viewers(value, slot, change, now)?;
        let bytes = serde_json::to_vec(&viewers)
            .map_err(|_| unavailable())?
            .into();
        let stored = match entry {
            Some(entry) => kv.update(&key, bytes, entry.revision).await.is_ok(),
            None => kv.create(&key, bytes).await.is_ok(),
        };
        if stored {
            return Ok(());
        }
    }
    Err(unavailable())
}

#[cfg(test)]
#[tokio::test]
async fn terminal_viewer_limits_and_renewal_are_shared_by_direct_nodes() {
    let (_home, mut state) = crate::agents::tests::setup().await;
    let (left, right) = crate::cluster::direct::test_pair(&state.db).await;
    let slot = ViewerSlot {
        local_instance: 0,
        host: 1,
        conversation: 2,
        user: 3,
        socket: uuid::Uuid::new_v4(),
    };
    let node = std::sync::Arc::get_mut(&mut state).unwrap();
    node.cluster = Some(left.clone());
    cluster_slot(&state, slot, LeaseChange::Reserve)
        .await
        .unwrap();
    for _ in 0..7 {
        let extra = ViewerSlot {
            socket: uuid::Uuid::new_v4(),
            ..slot
        };
        cluster_slot(&state, extra, LeaseChange::Reserve)
            .await
            .unwrap();
    }

    std::sync::Arc::get_mut(&mut state).unwrap().cluster = Some(right.clone());
    let extra = ViewerSlot {
        socket: uuid::Uuid::new_v4(),
        ..slot
    };
    let refused = cluster_slot(&state, extra, LeaseChange::Reserve)
        .await
        .unwrap_err();
    assert_eq!(refused.0, StatusCode::TOO_MANY_REQUESTS);
    cluster_slot(&state, slot, LeaseChange::Renew)
        .await
        .unwrap();
    cluster_slot(&state, slot, LeaseChange::Release)
        .await
        .unwrap();
    cluster_slot(&state, extra, LeaseChange::Reserve)
        .await
        .unwrap();
    left.finish().await.unwrap();
    right.finish().await.unwrap();
}

async fn renew_cluster_slot(s: &AppState, slot: ViewerSlot) -> Result<()> {
    loop {
        tokio::time::sleep(VIEW_LEASE / 4).await;
        tokio::time::timeout(CHECK_LIFE, cluster_slot(s, slot, LeaseChange::Renew))
            .await
            .map_err(|_| unavailable())??;
    }
}

impl Drop for HeldViewer {
    fn drop(&mut self) {
        if let Ok(mut viewers) = VIEWERS.lock() {
            viewers.remove(&self.0);
        }
    }
}

pub(crate) async fn authorize(
    s: &AppState,
    workspace: Id,
    actor: Id,
    login: Id,
    id: Id,
    write: bool,
) -> Result<tc::Model> {
    let scope = StreamCredential::Session(login)
        .recheck(s, workspace, actor)
        .await?;
    super::require_membership(&s.db, workspace, actor).await?;
    let caller = Caller { scope, login };
    let row = caller.owned(&s.db, id).await?;
    if write {
        caller.run()?;
        let agent =
            crate::conversations::available(&s.db, &caller.scope, row.agent_id.into()).await?;
        if agent.revision_id != row.revision_id || row.phase != "running" {
            return Err(unavailable());
        }
    } else {
        caller.read()?;
    }
    Ok(row)
}

pub(crate) async fn current_fence(s: &AppState, row: &tc::Model) -> Result<u64> {
    hosts::Entity::find_by_id(row.host_id)
        .filter(hosts::Column::WorkspaceId.eq(row.workspace_id))
        .filter(hosts::Column::Connection.eq("runner"))
        .select_only()
        .column(hosts::Column::TerminalFence)
        .into_tuple::<i64>()
        .one(&s.db)
        .await?
        .filter(|fence| *fence > 0)
        .map(|fence| fence as u64)
        .ok_or_else(unavailable)
}

pub(super) async fn upgrade(
    State(s): State<AppState>,
    caller: Caller,
    Path((_, id)): Path<(Id, Id)>,
    headers: HeaderMap,
    upgrade: std::result::Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response> {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let scheme = if s.secure_cookie { "https" } else { "http" };
    if headers.get_all(header::ORIGIN).iter().count() != 1
        || !host.zip(origin).is_some_and(|(host, origin)| {
            host.parse::<axum::http::uri::Authority>().is_ok()
                && origin == format!("{scheme}://{host}")
        })
    {
        return Err(ApiError::forbidden());
    }
    let row = caller.owned(&s.db, id).await?;
    caller.read()?;
    let ws = match upgrade {
        Ok(ws) => ws,
        Err(error) => return Ok(error.into_response()),
    };
    let connection_id = uuid::Uuid::new_v4();
    let slot = ViewerSlot {
        local_instance: if s.cluster.is_none() {
            std::sync::Arc::as_ptr(&s) as usize
        } else {
            0
        },
        host: row.host_id,
        conversation: row.id,
        user: row.owner_id,
        socket: connection_id,
    };
    let clustered = s.cluster.is_some();
    let held = if clustered {
        tokio::time::timeout(CHECK_LIFE, cluster_slot(&s, slot, LeaseChange::Reserve))
            .await
            .map_err(|_| unavailable())??;
        None
    } else {
        Some(HeldViewer::reserve(slot)?)
    };
    Ok(ws
        .max_message_size(CLIENT_BYTES)
        .max_frame_size(CLIENT_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(VIEWER_BYTES)
        .on_upgrade(move |socket| async move {
            let (mut sink, mut source) = socket.split();
            let mut view = View {
                s: &s,
                caller: &caller,
                id,
                connection_id: connection_id.to_string(),
                generation: row.generation as u64,
                fence: None,
                pending: BTreeSet::new(),
            };
            let result = tokio::select! {
                result = view.bridge(&mut sink, &mut source) => result,
                result = renew_cluster_slot(&s, slot), if clustered => result,
            };
            if let Err(error) = result
                && matches!(
                    error.0,
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
                )
            {
                view.notify_revoked(&mut sink).await;
            }
            drop(sink);
            drop(source);
            drop(held);
            tokio::join!(view.detach(), async {
                if clustered {
                    let _ = tokio::time::timeout(
                        CHECK_LIFE,
                        cluster_slot(&s, slot, LeaseChange::Release),
                    )
                    .await;
                }
            });
        }))
}

#[derive(Deserialize)]
struct Reply {
    fence: u64,
    event: ViewerEvent,
}

struct View<'a> {
    s: &'a AppState,
    caller: &'a Caller,
    id: Id,
    connection_id: String,
    generation: u64,
    fence: Option<u64>,
    pending: BTreeSet<(u64, u64)>,
}

#[cfg(feature = "terminal-conversation-test")]
pub(super) async fn chat_trial(
    s: &AppState,
    caller: &Caller,
    id: Id,
    generation: u64,
    send_id: String,
    fault: Option<ferry_protocol::terminal_conversation::ChatFault>,
) -> Result<Response> {
    let view = View {
        s,
        caller,
        id,
        generation,
        connection_id: uuid::Uuid::new_v4().to_string(),
        fence: None,
        pending: BTreeSet::new(),
    };
    let started = Instant::now();
    let reply = timeout_at(started + CHECK_LIFE, async {
        let row = view.check(true).await?;
        view.exchange(&row, ViewerAction::ChatTrial { send_id, fault })
            .await
    })
    .await
    .map_err(|_| unavailable())??;
    let ViewerEvent::ChatTrial { reached, returned } = reply.event else {
        return Err(unavailable());
    };
    finish_read(
        s,
        caller,
        id,
        started,
        axum::Json(serde_json::json!({ "reached": reached, "returned": returned })).into_response(),
    )
    .await
}

pub(super) async fn chat_receipt(
    s: &AppState,
    caller: &Caller,
    id: Id,
    generation: u64,
    send_id: String,
    dismiss: bool,
) -> Result<Response> {
    let view = View {
        s,
        caller,
        id,
        generation,
        connection_id: uuid::Uuid::new_v4().to_string(),
        fence: None,
        pending: BTreeSet::new(),
    };
    let started = Instant::now();
    let reply = timeout_at(started + CHECK_LIFE, async {
        let row = view.check(dismiss).await?;
        let action = if dismiss {
            ViewerAction::ChatDismiss {
                send_id: send_id.clone(),
            }
        } else {
            ViewerAction::ChatLookup {
                send_id: send_id.clone(),
            }
        };
        view.exchange(&row, action).await
    })
    .await
    .map_err(|_| unavailable())??;
    let ViewerEvent::Chat { receipt } = reply.event else {
        return Err(unavailable());
    };
    if receipt.send_id != send_id {
        return Err(unavailable());
    }
    finish_read(s, caller, id, started, axum::Json(receipt).into_response()).await
}

pub(super) async fn send_chat(
    s: &AppState,
    caller: &Caller,
    id: Id,
    generation: u64,
    connection_id: String,
    send_id: String,
    text: String,
) -> Result<Response> {
    let mut view = View {
        s,
        caller,
        id,
        connection_id,
        generation,
        fence: None,
        pending: BTreeSet::new(),
    };
    let started = Instant::now();
    let row = timeout_at(started + CHECK_LIFE, view.check(true))
        .await
        .map_err(|_| unavailable())??;
    let initial = ViewerAction::ChatStart {
        send_id: send_id.clone(),
        // Admit an oversized request as invalid input without relaying its
        // body. The same ID still looks up any existing generation receipt.
        text: ChatText(if text.len() > MAX_CHAT_BYTES {
            String::new()
        } else {
            text
        }),
    };
    let mut result = ChatResult::Unconfirmed;
    let bounded = started + Duration::from_secs(60);
    let mut action = initial;
    while Instant::now() < bounded {
        let expired = (Instant::now() + CHECK_LIFE).min(bounded);
        let reply = match timeout_at(expired, view.exchange(&row, action.clone())).await {
            Ok(Ok(reply)) => reply,
            _ => break,
        };
        view.fence = Some(reply.fence);
        action = match reply.event {
            ViewerEvent::Chat { receipt } if receipt.send_id == send_id => {
                if receipt.result != ChatResult::Sending {
                    result = receipt.result;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(12)).await;
                ViewerAction::ChatPoll {
                    send_id: send_id.clone(),
                }
            }
            ViewerEvent::ChatCheck { challenge } => ViewerAction::ChatPermit {
                send_id: send_id.clone(),
                challenge,
            },
            // Busy explicitly means this step could not enter the lane.
            ViewerEvent::Busy => {
                tokio::time::sleep(Duration::from_millis(12)).await;
                action
            }
            ViewerEvent::Idle => {
                tokio::time::sleep(Duration::from_millis(12)).await;
                ViewerAction::ChatPoll {
                    send_id: send_id.clone(),
                }
            }
            _ => break,
        };
    }
    let finishing = Instant::now();
    let response = axum::Json(ChatReceipt { send_id, result }).into_response();
    finish_read(s, caller, id, finishing, response).await
}

impl View<'_> {
    async fn row(&self) -> Result<tc::Model> {
        self.check(false).await
    }

    async fn check(&self, write: bool) -> Result<tc::Model> {
        let row = authorize(
            self.s,
            self.caller.scope.workspace_id,
            self.caller.scope.user.id,
            self.caller.login,
            self.id,
            write,
        )
        .await?;
        if row.generation as u64 != self.generation {
            return Err(unavailable());
        }
        Ok(row)
    }

    async fn exchange(&self, row: &tc::Model, action: ViewerAction) -> Result<Reply> {
        let value = terminal_operation(
            self.s,
            row.workspace_id.into(),
            row.host_id.into(),
            TerminalOperation::View {
                actor: self.caller.scope.user.id,
                login: self.caller.login,
                id: self.id,
                generation: row.generation as u64,
                fence: self.fence,
                connection_id: self.connection_id.clone(),
                action,
            },
        )
        .await?;
        let reply: Reply = serde_json::from_value(value).map_err(|_| unavailable())?;
        if reply.fence == 0 || self.fence.is_some_and(|fence| fence != reply.fence) {
            return Err(unavailable());
        }
        Ok(reply)
    }

    async fn bridge(
        &mut self,
        sink: &mut futures::stream::SplitSink<WebSocket, Message>,
        source: &mut futures::stream::SplitStream<WebSocket>,
    ) -> Result<()> {
        let mut changes = self.s.subscribe_conversation(self.id.into());
        let started = Instant::now();
        let mut row = timeout_at(started + CHECK_LIFE, self.row())
            .await
            .map_err(|_| unavailable())??;
        self.state(sink, &row, started).await?;
        let mut poll = Instant::now();
        let subscribe_by = started + SUBSCRIBE_TIMEOUT;
        let mut subscribed = false;
        loop {
            let action = tokio::select! {
                _ = tokio::time::sleep_until(subscribe_by), if !subscribed => return Ok(()),
                frame = source.next() => {
                    let Some(Ok(frame)) = frame else { return Ok(()); };
                    match frame {
                        Message::Text(text) => {
                            // The socket caps the wire frame. The writer validates the decoded
                            // submission and consumes its sequence even when rejecting the size.
                            let message: ClientMessage = serde_json::from_str(&text)
                                .map_err(|_| ApiError::bad("Invalid terminal viewer frame"))?;
                            if message.generation() != row.generation as u64 {
                                return Err(unavailable());
                            }
                            if !subscribed && Instant::now() >= subscribe_by {
                                return Ok(());
                            }
                            subscribed |= matches!(message, ClientMessage::Subscribe { .. });
                            if !matches!(message, ClientMessage::Subscribe { .. }) && self.fence.is_none() {
                                return Err(unavailable());
                            }
                            ViewerAction::Client { message }
                        }
                        Message::Close(_) => return Ok(()),
                        Message::Ping(_) | Message::Pong(_) => continue,
                        Message::Binary(_) => return Err(ApiError::bad("Invalid terminal viewer frame")),
                    }
                }
                Some(kind) = changes.recv() => {
                    let started = Instant::now();
                    row = timeout_at(started + CHECK_LIFE, self.row()).await.map_err(|_| unavailable())??;
                    if row.phase != "running" {
                        self.finish_writer(sink, row.generation as u64, None).await?;
                        self.fence = None;
                    }
                    if kind == crate::state::WakeKind::State {
                        self.state(sink, &row, started).await?;
                    }
                    self.send(sink, started, None, ServerMessage::HistoryChanged {
                        generation: row.generation as u64,
                    }).await?;
                    continue;
                }
                _ = tokio::time::sleep_until(poll), if self.fence.is_some() => ViewerAction::Poll,
                _ = tokio::time::sleep(Duration::from_millis(700)), if self.fence.is_none() => {
                    let started = Instant::now();
                    row = timeout_at(started + CHECK_LIFE, self.row()).await.map_err(|_| unavailable())??;
                    continue;
                }
            };
            let mut started = Instant::now();
            let polling = matches!(action, ViewerAction::Poll);
            let input = match &action {
                ViewerAction::Client {
                    message:
                        ClientMessage::Input { epoch, seq, .. }
                        | ClientMessage::Resize { epoch, seq, .. },
                } => Some((*epoch, *seq)),
                _ => None,
            };
            let writes = matches!(&action, ViewerAction::Client { message } if message.writes());
            if row.phase != "running" && !writes && self.fence.is_none() {
                continue;
            }
            let answer = loop {
                row = timeout_at(started + CHECK_LIFE, self.check(writes))
                    .await
                    .map_err(|_| unavailable())??;
                let answer = timeout_at(started + CHECK_LIFE, self.exchange(&row, action.clone()))
                    .await
                    .map_err(|_| unavailable())
                    .and_then(|answer| answer);
                if !matches!(
                    &answer,
                    Ok(Reply {
                        event: ViewerEvent::Busy,
                        ..
                    })
                ) {
                    break answer;
                }
                // Busy means the Runner did not consume the sequence or ACK.
                // Keep exactly this submission ahead of all subsequent frames.
                tokio::time::sleep(Duration::from_millis(25)).await;
                started = Instant::now();
            };
            let Reply { fence, mut event } = match answer {
                Ok(answer) => answer,
                Err(error) => {
                    if let Some((epoch, seq)) = input {
                        self.pending.insert((epoch, seq));
                    }
                    return Err(error);
                }
            };
            self.fence = Some(fence);
            let mut checked = started;
            if let ViewerEvent::Check {
                epoch,
                seq,
                challenge,
            } = event
            {
                checked = Instant::now();
                let permit = ViewerAction::Permit {
                    epoch,
                    seq,
                    challenge,
                };
                event = timeout_at(checked + CHECK_LIFE, self.exchange(&row, permit))
                    .await
                    .map_err(|_| unavailable())??
                    .event;
            }
            if matches!(event, ViewerEvent::Idle)
                && let Some((epoch, seq)) = input
            {
                self.pending.insert((epoch, seq));
            }
            poll = match event {
                ViewerEvent::Idle if polling && checked == started => {
                    Instant::now() + Duration::from_millis(40)
                }
                ViewerEvent::Idle => Instant::now(),
                ViewerEvent::Page { message } => {
                    let resolved = match message {
                        ServerMessage::InputResult { epoch, seq, .. } => Some((epoch, seq)),
                        _ => None,
                    };
                    if let ServerMessage::WriterState { epoch, .. } = message {
                        self.finish_writer(sink, row.generation as u64, epoch)
                            .await?;
                    }
                    self.send(sink, checked, Some(fence), message).await?;
                    if let Some(resolved) = resolved {
                        self.pending.remove(&resolved);
                    }
                    Instant::now()
                }
                ViewerEvent::Closed
                | ViewerEvent::Busy
                | ViewerEvent::Check { .. }
                | ViewerEvent::ChatCheck { .. }
                | ViewerEvent::Chat { .. }
                | ViewerEvent::ChatTrial { .. } => {
                    if let Some((epoch, seq)) = input {
                        self.pending.insert((epoch, seq));
                    }
                    return Err(unavailable());
                }
            };
        }
    }

    async fn state(
        &self,
        sink: &mut (impl Sink<Message> + Unpin),
        row: &tc::Model,
        started: Instant,
    ) -> Result<()> {
        let phase = match row.phase.as_str() {
            "starting" => Phase::Starting,
            "running" => Phase::Running,
            "stopping" => Phase::Stopping,
            "unknown" => Phase::Unknown,
            "ended" => Phase::Ended,
            _ => return Err(ApiError::missing()),
        };
        self.send(
            sink,
            started,
            None,
            ServerMessage::State {
                generation: row.generation as u64,
                phase,
            },
        )
        .await
    }

    async fn send(
        &self,
        sink: &mut (impl Sink<Message> + Unpin),
        started: Instant,
        fence: Option<u64>,
        message: ServerMessage,
    ) -> Result<()> {
        let text = encode_page(&message).map_err(|_| unavailable())?;
        if text.len() + 14 > VIEWER_BYTES {
            return Err(unavailable());
        }
        let deadline = started + CHECK_LIFE;
        timeout_at(deadline, poll_fn(|cx| Pin::new(&mut *sink).poll_ready(cx)))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        timeout_at(deadline, async {
            let row = self.row().await?;
            if let Some(fence) = fence {
                if row.phase != "running" || current_fence(self.s, &row).await? != fence {
                    return Err(unavailable());
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| unavailable())??;
        if Instant::now() >= deadline {
            return Err(unavailable());
        }
        Pin::new(&mut *sink)
            .start_send(Message::Text(text.into()))
            .map_err(|_| unavailable())?;
        timeout_at(
            deadline,
            poll_fn(|cx| {
                if Instant::now() >= deadline {
                    return std::task::Poll::Ready(Err(unavailable()));
                }
                Pin::new(&mut *sink)
                    .poll_flush(cx)
                    .map_err(|_| unavailable())
            }),
        )
        .await
        .map_err(|_| unavailable())?
    }

    async fn finish_writer(
        &mut self,
        sink: &mut (impl Sink<Message> + Unpin),
        generation: u64,
        keep: Option<u64>,
    ) -> Result<()> {
        let started = Instant::now();
        for (epoch, seq) in std::mem::take(&mut self.pending) {
            if keep == Some(epoch) {
                self.pending.insert((epoch, seq));
                continue;
            }
            self.send(
                sink,
                started,
                None,
                ServerMessage::InputResult {
                    generation,
                    epoch,
                    seq,
                    status: InputStatus::Unknown,
                },
            )
            .await?;
        }
        Ok(())
    }

    async fn notify_revoked(&self, sink: &mut (impl Sink<Message> + Unpin)) {
        // Revoked carries no data and tells the page to clear what it already has.
        let message = ServerMessage::Revoked {
            generation: self.generation,
        };
        if let Ok(text) = encode_page(&message) {
            let _ = tokio::time::timeout(CHECK_LIFE, sink.send(Message::Text(text.into()))).await;
        }
    }

    async fn detach(&self) {
        if self.fence.is_none() {
            return;
        }
        let started = Instant::now();
        if let Ok(Ok(row)) = timeout_at(started + CHECK_LIFE, self.row()).await {
            let _ = timeout_at(
                started + CHECK_LIFE,
                self.exchange(&row, ViewerAction::Detach),
            )
            .await;
        }
    }
}

pub(super) async fn finish_read<T>(
    s: &AppState,
    caller: &Caller,
    id: Id,
    started: Instant,
    prepared: T,
) -> Result<T> {
    let deadline = started + CHECK_LIFE;
    if Instant::now() >= deadline {
        return Err(unavailable());
    }
    timeout_at(
        deadline,
        authorize(
            s,
            caller.scope.workspace_id,
            caller.scope.user.id,
            caller.login,
            id,
            false,
        ),
    )
    .await
    .map_err(|_| unavailable())??;
    if Instant::now() >= deadline {
        return Err(unavailable());
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounts::workspace::Scope,
        entities::{sessions, workspace_members},
    };
    use axum::http::StatusCode;
    use sea_orm::EntityTrait;
    use std::{
        future::Future,
        task::{Context, Poll},
    };
    use tokio::sync::oneshot;

    struct WaitingSink {
        entered: Option<oneshot::Sender<()>>,
        ready: oneshot::Receiver<()>,
        sent: bool,
    }

    impl Sink<Message> for WaitingSink {
        type Error = oneshot::error::RecvError;

        fn poll_ready(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::result::Result<(), Self::Error>> {
            if let Some(entered) = self.entered.take() {
                entered.send(()).unwrap();
            }
            Pin::new(&mut self.ready).poll(cx)
        }

        fn start_send(
            mut self: Pin<&mut Self>,
            _: Message,
        ) -> std::result::Result<(), Self::Error> {
            self.sent = true;
            Ok(())
        }

        fn poll_flush(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<std::result::Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::result::Result<(), Self::Error>> {
            self.poll_flush(cx)
        }
    }

    #[tokio::test]
    async fn terminal_stream_revocation_while_sink_waits_discards_encoded_frame() {
        let (_dir, s, row) = super::super::api::tests::fixture().await;
        let caller = Caller {
            scope: Scope::for_actor(&s, row.workspace_id.into(), row.owner_id.into())
                .await
                .unwrap(),
            login: row.login_id.into(),
        };
        let view = View {
            s: &s,
            caller: &caller,
            id: row.id.into(),
            generation: row.generation as u64,
            connection_id: uuid::Uuid::new_v4().to_string(),
            fence: None,
            pending: BTreeSet::new(),
        };
        let (entered, waiting) = oneshot::channel();
        let (unblock, ready) = oneshot::channel();
        let mut sink = WaitingSink {
            entered: Some(entered),
            ready,
            sent: false,
        };
        let revoke = async {
            waiting.await.unwrap();
            workspace_members::Entity::delete_many()
                .filter(workspace_members::Column::UserId.eq(row.owner_id))
                .filter(workspace_members::Column::WorkspaceId.eq(row.workspace_id))
                .exec(&s.db)
                .await
                .unwrap();
            unblock.send(()).unwrap();
        };
        let (result, _) = tokio::join!(
            view.send(
                &mut sink,
                Instant::now(),
                None,
                ServerMessage::Output {
                    generation: row.generation as u64,
                    seq: 1,
                    bytes: b"hidden".to_vec(),
                }
            ),
            revoke,
        );
        assert_eq!(result.unwrap_err().0, StatusCode::NOT_FOUND);
        assert!(!sink.sent);
    }

    #[tokio::test]
    async fn terminal_read_rechecks_login_after_encoding() {
        let (_dir, s, row) = super::super::api::tests::fixture().await;
        let caller = Caller {
            scope: Scope::for_actor(&s, row.workspace_id.into(), row.owner_id.into())
                .await
                .unwrap(),
            login: row.login_id.into(),
        };
        let started = Instant::now();
        let prepared = serde_json::to_vec(&row.title).unwrap();
        sessions::Entity::delete_by_id(row.login_id)
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            finish_read(&s, &caller, row.id.into(), started, prepared)
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
}
