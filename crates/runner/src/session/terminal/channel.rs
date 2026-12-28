//! The terminal lane shares the authenticated Runner session rendezvous.
use super::{
    journal::{Binding, Key, Proof},
    owner::{Owners, Status},
};
use crate::agent::{terminal_hook::Launch, terminal_native_gate, terminal_record::Record};
use anyhow::{Context, Result, ensure};
use ferry_protocol::{
    SessionHello,
    resources::ResourcePolicy,
    terminal_conversation::{
        ChannelFromRunner as Out, ChannelToRunner as In, Cursor, ExitProof, Frame, FromRunner,
        Identity, MAX_CHUNK_BYTES, Presence, Reservation, ToRunner, decode_page, encode_page,
    },
};
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const REQUEST_TIME: Duration = Duration::from_secs(5);
type ClaimReply = oneshot::Sender<Result<HashSet<Uuid>>>;
type Lookup = (Vec<String>, ClaimReply);
static LOOKUPS: LazyLock<Mutex<Option<mpsc::Sender<Lookup>>>> = LazyLock::new(Default::default);
static INSTALLED: OnceLock<bool> = OnceLock::new();

pub(crate) fn install_native_gate() -> Result<()> {
    ensure!(
        *INSTALLED.get_or_init(|| terminal_native_gate::install(lookup).is_ok()),
        "native lookup unavailable"
    );
    Ok(())
}

fn lookup(
    ids: &[Uuid],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<HashSet<Uuid>>> + Send + '_>> {
    Box::pin(async {
        let sender = LOOKUPS
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .context("terminal native lookup disconnected")?;
        let (answer, reply) = oneshot::channel();
        sender.try_send((ids.iter().map(Uuid::to_string).collect(), answer))?;
        timeout(REQUEST_TIME, reply).await??
    })
}

struct LookupSlot(mpsc::Sender<Lookup>);

impl Drop for LookupSlot {
    fn drop(&mut self) {
        if let Ok(mut slot) = LOOKUPS.lock() {
            if slot
                .as_ref()
                .is_some_and(|sender| sender.same_channel(&self.0))
            {
                *slot = None;
            }
        }
    }
}

fn reservation(r: Reservation, id: &Identity, deployment: &str, host: i64) -> Binding {
    Binding {
        key: Key {
            deployment_id: deployment.into(),
            installation_id: id.installation_id.clone(),
            host_id: host,
            conversation_id: id.conversation_id,
            generation: id.generation,
        },
        request_id: id.request_id.clone(),
        native_id: r.native_id,
        request_hash: r.request_hash,
        workspace_id: r.workspace_id,
        owner_id: r.owner_id,
        login_id: r.login_id,
        agent_id: r.agent_id,
        revision_id: r.revision_id,
        cwd: r.cwd,
    }
}

fn conversation(identity: Identity, message: FromRunner) -> Out {
    Out::Conversation {
        frame: Frame { identity, message },
    }
}

fn proof(status: Status) -> (Presence, Option<(ExitProof, Option<u32>)>) {
    let proof = match status {
        Status::Attached => return (Presence::Attached, None),
        Status::Unknown => return (Presence::Unknown, None),
        Status::Absent(Proof::NeverStarted) => (ExitProof::NeverStarted, None),
        Status::Absent(Proof::JobEmpty { exit_code }) => (ExitProof::JobEmpty, Some(exit_code)),
        Status::Absent(Proof::BootChanged) => (ExitProof::BootChanged, None),
    };
    (Presence::ProvenAbsent, Some(proof))
}

#[derive(PartialEq, Eq)]
struct ExecutableStamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl ExecutableStamp {
    fn read(path: &Path) -> std::io::Result<Self> {
        let metadata = path.metadata()?;
        Ok(Self {
            path: path.to_owned(),
            size: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

type PreparedClaude = Mutex<Option<(ExecutableStamp, String)>>;

async fn prepare(cwd: String, prepared: &PreparedClaude) -> Result<(String, String)> {
    let (cwd, executable, stamp) = tokio::task::spawn_blocking(move || {
        let (cwd, executable) = Launch::preflight(cwd.as_ref())?;
        let stamp = ExecutableStamp::read(&executable).ok();
        Ok::<_, anyhow::Error>((cwd, executable, stamp))
    })
    .await??;
    let version = claude_version(&cwd, &executable).await?;
    if let Some(stamp) = stamp
        && let Ok(mut prepared) = prepared.lock()
    {
        *prepared = Some((stamp, version.clone()));
    }
    // Keep the verified directory internally and send its ordinary host path.
    let cwd = crate::agent::native_path(&cwd)
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("terminal cwd is not Unicode"))?;
    Ok((cwd, version))
}

async fn claude_version(cwd: &Path, executable: &Path) -> Result<String> {
    let mut child = tokio::process::Command::new(executable)
        .current_dir(cwd)
        .arg("--version")
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let mut version = Vec::new();
    timeout(REQUEST_TIME, async {
        child
            .stdout
            .take()
            .context("missing Claude version output")?
            .take(512)
            .read_to_end(&mut version)
            .await?;
        ensure!(
            version.len() < 512 && child.wait().await?.success(),
            "Claude version unavailable"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let version = String::from_utf8(version)?.trim().to_owned();
    ensure!(!version.is_empty(), "Claude version unavailable");
    Ok(version)
}

struct Lane {
    id: Identity,
    binding: Binding,
    cursor: Option<Cursor>,
    exit_ack: bool,
    confirmed_exit: bool,
    reader: Arc<Mutex<Option<Record>>>,
    record_retry: Retry,
    record_running: bool,
    exit_retry: Retry,
    stop: Stop,
    stop_mark: Arc<AtomicBool>,
}

impl Lane {
    fn request_stop(&mut self) {
        self.stop_mark.store(true, Ordering::Release);
        self.stop.request();
    }
}

#[derive(Default)]
struct Retry(Option<(tokio::time::Instant, Duration)>);

impl Retry {
    fn ready(&self) -> bool {
        self.0
            .is_none_or(|(at, _)| tokio::time::Instant::now() >= at)
    }

    fn sent(&mut self) {
        let delay = self.0.map_or(Duration::from_millis(250), |(_, last)| {
            (last * 2).min(Duration::from_secs(8))
        });
        self.0 = Some((tokio::time::Instant::now() + delay, delay));
    }
}

#[derive(Default)]
enum Stop {
    #[default]
    Idle,
    Pending(Retry),
    Running,
}

impl Stop {
    fn request(&mut self) {
        if matches!(self, Self::Idle) {
            *self = Self::Pending(Retry::default());
        }
    }
}

fn next_stop(
    lanes: &mut HashMap<i64, Lane>,
    after: &mut i64,
) -> Option<(Identity, Binding, Retry)> {
    let lane = lanes
        .values_mut()
        .filter(|lane| matches!(&lane.stop, Stop::Pending(retry) if retry.ready()))
        .min_by_key(|lane| {
            let id = lane.id.conversation_id;
            (id <= *after, id)
        })?;
    let Stop::Pending(retry) = std::mem::replace(&mut lane.stop, Stop::Running) else {
        unreachable!("selected pending stop");
    };
    *after = lane.id.conversation_id;
    Some((lane.id.clone(), lane.binding.clone(), retry))
}

pub(super) fn send_rights(owners: &Owners, fence: u64, after: &mut i64, out: &mpsc::Sender<Out>) {
    while out.capacity() > 8 {
        let Ok(slot) = out.try_reserve() else { break };
        let Some(frame) = owners.next_rights(fence, after) else {
            break;
        };
        slot.send(Out::Conversation { frame });
    }
}

fn lane_for_frame<'a>(
    lanes: &'a mut HashMap<i64, Lane>,
    id: &Identity,
    message: &ToRunner,
) -> Result<Option<&'a mut Lane>> {
    match lanes.get_mut(&id.conversation_id) {
        Some(lane) if lane.id == *id => Ok(Some(lane)),
        None if matches!(
            message,
            ToRunner::RecordDone | ToRunner::RecordAck { .. } | ToRunner::ExitAck
        ) =>
        {
            Ok(None)
        }
        _ => anyhow::bail!("unknown terminal lane"),
    }
}

fn acknowledge(lane: &mut Lane, message: ToRunner) -> Option<ToRunner> {
    match message {
        ToRunner::RecordAck { cursor } => {
            if lane
                .cursor
                .as_ref()
                .is_some_and(|current| current.offset <= cursor.offset)
            {
                if lane.cursor.as_ref() != Some(&cursor) {
                    lane.record_retry = Retry::default();
                }
                lane.cursor = Some(cursor);
            }
        }
        ToRunner::RecordDone => lane.cursor = None,
        ToRunner::ExitAck => lane.exit_ack = true,
        message => return Some(message),
    }
    None
}
struct ChannelLifetime(Arc<Owners>, u64);

impl Drop for ChannelLifetime {
    fn drop(&mut self) {
        self.0.close_channel(self.1);
    }
}

pub(crate) async fn run(
    url: &str,
    hello: SessionHello,
    policy: ResourcePolicy,
    deployment: &str,
    installation: &str,
    owners: Arc<Owners>,
) -> Result<()> {
    let host = hello.host_id.parse()?;
    let mut socket =
        crate::session::dial_session(url, &policy, crate::session::SESSION_DIAL_DELAYS).await?;
    crate::transport::send(&mut socket, &hello).await?;
    run_session(socket, host, deployment, installation, owners).await
}

async fn run_session(
    mut socket: tokio_tungstenite::WebSocketStream<
        impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    >,
    host: i64,
    deployment: &str,
    installation: &str,
    owners: Arc<Owners>,
) -> Result<()> {
    let open = timeout(REQUEST_TIME, socket.next())
        .await?
        .context("terminal channel closed")??;
    let Message::Text(open) = open else {
        anyhow::bail!("missing terminal open")
    };
    let In::Open {
        fence,
        installation: target,
    } = decode_page(&open)?
    else {
        anyhow::bail!("missing terminal open");
    };
    ensure!(target == installation, "wrong terminal installation");
    let owner = Arc::clone(&owners);
    let _lifetime = tokio::task::spawn_blocking(move || {
        ensure!(owner.open_channel(fence), "stale terminal open");
        Ok::<_, anyhow::Error>(ChannelLifetime(owner, fence))
    })
    .await??;
    let deployment = format!("{:x}", Sha256::digest(deployment.as_bytes()));
    install_native_gate()?;
    let (sender, mut lookups) = mpsc::channel(16);
    *LOOKUPS
        .lock()
        .map_err(|_| anyhow::anyhow!("terminal lookup lock unavailable"))? = Some(sender.clone());
    let _slot = LookupSlot(sender);
    socket
        .send(Message::Text(
            encode_page(&Out::Opened { native_gate: true })?.into(),
        ))
        .await?;
    let (mut sink, mut source) = socket.split();
    let (control, mut controls) = mpsc::channel::<Out>(32);
    let (priority, mut priorities) = mpsc::channel::<Out>(16);
    let (record, mut records) = mpsc::channel::<String>(1);
    let (viewer, mut viewer_frames) = mpsc::channel::<Out>(4);
    let (input, mut input_frames) = mpsc::channel::<Out>(4);
    let writer = async move {
        let mut pending: Option<(String, usize)> = None;
        loop {
            let text = tokio::select! {
                biased;
                Some(frame) = priorities.recv() => encode_page(&frame)?,
                Some(frame) = controls.recv() => encode_page(&frame)?,
                text = async {
                    tokio::select! {
                        Some(frame) = viewer_frames.recv() => encode_page(&frame).map(Some),
                        Some(frame) = input_frames.recv() => encode_page(&frame).map(Some),
                        _ = std::future::ready(()), if pending.is_some() => {
                    let (record, offset) = pending.as_mut().expect("record in progress");
                    let mut end = (*offset + MAX_CHUNK_BYTES).min(record.len());
                    while !record.is_char_boundary(end) {
                        end -= 1;
                    }
                    let last = end == record.len();
                    let text = encode_page(&Out::RecordPart {
                        first: *offset == 0, last, text: record[*offset..end].to_owned(),
                    })?;
                    *offset = end;
                    if last { pending = None; }
                            Ok(Some(text))
                        }
                        Some(text) = records.recv(), if pending.is_none() => {
                            pending = Some((text, 0));
                            Ok(None)
                        }
                        else => Ok(None),
                    }
                } => match text? {
                    Some(text) => text,
                    None => continue,
                },
            };
            timeout(REQUEST_TIME, sink.send(Message::Text(text.into()))).await??;
        }
    };
    tokio::pin!(writer);
    let mut lanes = HashMap::<i64, Lane>::new();
    let mut claims = HashMap::<String, ClaimReply>::new();
    let mut jobs = tokio::task::JoinSet::<Result<()>>::new();
    let prepared = Arc::new(PreparedClaude::default());
    let mut viewers = tokio::task::JoinSet::new();
    let mut inputs = tokio::task::JoinSet::new();
    let mut record_jobs = tokio::task::JoinSet::new();
    let mut stops = tokio::task::JoinSet::<(i64, Retry, bool)>::new();
    let mut stop_after = 0;
    let mut rights_after = 0;
    let mut rights = tokio::task::JoinSet::<Result<()>>::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut record_index = 0;
    loop {
        tokio::select! {
            result = &mut writer => return result,
            Some(_) = jobs.join_next(), if !jobs.is_empty() => {}
            Some(_) = viewers.join_next(), if !viewers.is_empty() => {}
            Some(_) = inputs.join_next(), if !inputs.is_empty() => {}
            Some(done) = stops.join_next(), if !stops.is_empty() => {
                if let Ok((id, mut retry, initiated)) = done
                    && let Some(lane) = lanes.get_mut(&id)
                {
                    lane.stop = if initiated {
                        Stop::Idle
                    } else {
                        retry.sent();
                        Stop::Pending(retry)
                    };
                }
            }
            Some(_) = rights.join_next(), if !rights.is_empty() => {}
            Some(completed) = record_jobs.join_next(), if !record_jobs.is_empty() => {
                if let Ok((id, idle)) = completed
                    && let Some(lane) = lanes.get_mut(&id)
                {
                    lane.record_running = false;
                    if idle { lane.record_retry = Retry::default(); }
                }
            }
            Some((ids, reply)) = lookups.recv() => {
                claims.retain(|_, reply| !reply.is_closed());
                if claims.len() >= 16 { continue; }
                let request_id = Uuid::new_v4().to_string();
                if control.try_send(Out::NativeClaims { request_id: request_id.clone(), ids }).is_ok() {
                    claims.insert(request_id, reply);
                }
            }
            incoming = source.next() => {
                let Some(incoming) = incoming else { return Ok(()) };
                let text = match incoming? {
                    Message::Text(text) => text,
                    Message::Close(_) => return Ok(()),
                    _ => continue,
                };
                ensure!(owners.current_channel(fence), "terminal channel replaced");
                match decode_page(&text)? {
                    In::Prepare { request_id, cwd } => {
                        if jobs.len() >= 32 { continue; }
                        let sender = control.clone();
                        let prepared = Arc::clone(&prepared);
                        jobs.spawn(async move {
                            let result = match prepare(cwd, &prepared).await {
                                Ok((cwd, cli_version)) => Out::Prepared { request_id, cwd, cli_version },
                                Err(_) => Out::Refused { request_id, reason: "preflight failed".into() },
                            };
                            sender.try_send(result)?;
                            Ok(())
                        });
                    }
                    In::NativeClaimed { request_id, ids } => {
                        if let Some(reply) = claims.remove(&request_id) {
                            let _ = reply.send(ids.iter().map(|id| Uuid::parse_str(id).map_err(Into::into)).collect());
                        }
                    }
                    In::Conversation { frame: Frame { identity: id, message }, reservation: r, record_cursor } => {
                        ensure!(id.fence == fence && id.installation_id == installation, "wrong terminal channel identity");
                        if let ToRunner::View { request_id, connection_id, action } = message {
                            ensure!(r.is_none() && record_cursor.is_none()
                                && Uuid::parse_str(&request_id).is_ok()
                                && Uuid::parse_str(&connection_id).is_ok(), "invalid terminal viewer request");
                            use ferry_protocol::terminal_conversation::ViewerAction;
                            let chat = (cfg!(feature = "terminal-conversation-test") && matches!(action, ViewerAction::ChatTrial { .. }))
                                || matches!(action, ViewerAction::ChatStart { .. } | ViewerAction::ChatPoll { .. }
                                    | ViewerAction::ChatLookup { .. } | ViewerAction::ChatDismiss { .. }
                                    | ViewerAction::ChatPermit { .. });
                            let stop = lanes.get(&id.conversation_id)
                                .filter(|lane| lane.id == id)
                                .map(|lane| Arc::clone(&lane.stop_mark));
                            if matches!(action, ViewerAction::Permit { .. } | ViewerAction::ChatPermit { .. }) {
                                if inputs.len() < 8 {
                                    let owners = Arc::clone(&owners);
                                    let input = input.clone();
                                    inputs.spawn_blocking(move || {
                                        let event = if chat {
                                            stop.map_or_else(|| Ok(ferry_protocol::terminal_conversation::ViewerEvent::Closed),
                                                |stop| owners.chat_view(&id, connection_id, action, &stop))
                                        } else { owners.view(&id, connection_id, action) }
                                            .unwrap_or(ferry_protocol::terminal_conversation::ViewerEvent::Closed);
                                        let _ = input.try_send(conversation(id, FromRunner::Viewed { request_id, event }));
                                    });
                                }
                            } else if viewers.len() < 8 && let Ok(reply) = viewer.clone().try_reserve_owned() {
                                let owners = Arc::clone(&owners);
                                viewers.spawn_blocking(move || {
                                    let event = if chat {
                                        stop.map_or_else(|| Ok(ferry_protocol::terminal_conversation::ViewerEvent::Closed),
                                            |stop| owners.chat_view(&id, connection_id, action, &stop))
                                    } else { owners.view(&id, connection_id, action) }
                                        .unwrap_or(ferry_protocol::terminal_conversation::ViewerEvent::Closed);
                                    reply.send(conversation(id, FromRunner::Viewed { request_id, event }));
                                });
                            }
                            continue;
                        }
                        let mut binding = None;
                        if let Some(r) = r {
                            let next = reservation(r, &id, &deployment, host);
                            if let Some(lane) = lanes.get_mut(&id.conversation_id) {
                                ensure!(lane.id == id && lane.binding == next, "terminal reservation changed");
                                if record_cursor.is_some() && lane.cursor.is_none() && !lane.exit_ack {
                                    lane.cursor = record_cursor;
                                }
                            } else {
                                lanes.insert(id.conversation_id, Lane {
                                    id: id.clone(), binding: next.clone(), cursor: record_cursor,
                                    exit_ack: false, confirmed_exit: false, reader: Arc::new(Mutex::new(None)),
                                    record_retry: Retry::default(), record_running: false, exit_retry: Retry::default(),
                                    stop: Stop::default(),
                                    stop_mark: Arc::default(),
                                });
                            }
                            binding = Some(next);
                        }
                        let Some(lane) = lane_for_frame(&mut lanes, &id, &message)? else { continue };
                        let Some(message) = acknowledge(lane, message) else { continue };
                        if let ToRunner::Archive { confirmed } = message {
                            lane.confirmed_exit = confirmed;
                            lane.exit_ack = true;
                            continue;
                        }
                        ensure!(matches!(message, ToRunner::Start | ToRunner::Admission { .. }
                            | ToRunner::Attach { .. } | ToRunner::Inventory | ToRunner::InventoryCheck { .. }
                            | ToRunner::Stop | ToRunner::Rights { .. } | ToRunner::Seal { .. }),
                            "unsupported terminal control frame");
                        if matches!(message, ToRunner::Stop) {
                            lane.request_stop();
                            continue;
                        }
                        let (workers, limit) = if matches!(message, ToRunner::Rights { .. }) {
                            (&mut rights, 8)
                        } else {
                            (&mut jobs, 32)
                        };
                        if workers.len() >= limit { continue; }
                        let owners = Arc::clone(&owners);
                        let sender = control.clone();
                        let priority = priority.clone();
                        let binding = binding.unwrap_or_else(|| lane.binding.clone());
                        let stop_mark = Arc::clone(&lane.stop_mark);
                        let prepared = Arc::clone(&prepared);
                        workers.spawn_blocking(move || {
                            if owners.current_channel(id.fence) {
                                for reply in dispatch(&owners, id, binding, message, &stop_mark, &prepared)? {
                                    if matches!(&reply, Out::Conversation { frame, .. }
                                        if matches!(frame.message, FromRunner::Exit { .. }))
                                    {
                                        let _ = priority.try_send(reply);
                                    } else {
                                        let _ = sender.try_send(reply);
                                    }
                                }
                            }
                            Ok(())
                        });
                    }
                    In::Open { .. } => anyhow::bail!("duplicate terminal open"),
                }
            }
            _ = tick.tick() => {
                ensure!(owners.current_channel(fence), "terminal channel replaced");
                lanes.retain(|_, lane| {
                    !lane.exit_ack || lane.cursor.is_some() || lane.record_running
                        || !matches!(lane.stop, Stop::Idle)
                        || !owners.forget_finished(&lane.id, lane.confirmed_exit)
                });
                while stops.len() < 8 {
                    let Some((id, binding, retry)) = next_stop(&mut lanes, &mut stop_after) else { break };
                    let owners = Arc::clone(&owners);
                    stops.spawn_blocking(move || {
                        let initiated = owners.try_stop_reserved(&id, &binding).unwrap_or(false);
                        (id.conversation_id, retry, initiated)
                    });
                }
                send_rights(&owners, fence, &mut rights_after, &priority);
                for lane in lanes.values_mut().filter(|lane| !lane.exit_ack && lane.exit_retry.ready()) {
                    if let Some(p) = owners.try_exit(&lane.id) {
                        let (_, Some((proof, exit_code))) = proof(Status::Absent(p)) else { unreachable!() };
                        let _ = priority.try_send(conversation(lane.id.clone(), FromRunner::Exit { proof, exit_code }));
                        lane.exit_retry.sent();
                    }
                }
                if record_jobs.len() < 4 {
                    let ready: Vec<_> = lanes.values_mut()
                        .filter(|lane| (lane.cursor.is_some() || lane.confirmed_exit) && !lane.record_running && lane.record_retry.ready())
                        .collect();
                    let index = record_index % ready.len().max(1);
                    if let Some(lane) = ready.into_iter().nth(index) {
                        lane.record_running = true;
                        lane.record_retry.sent();
                        record_index = record_index.wrapping_add(1);
                        let (id, cursor) = (lane.id.clone(), lane.cursor.clone());
                        let confirmed = lane.confirmed_exit;
                        let binding = lane.binding.clone();
                        let reader = Arc::clone(&lane.reader);
                        let owners = Arc::clone(&owners);
                        let record = record.clone();
                        record_jobs.spawn_blocking(move || {
                            let conversation_id = id.conversation_id;
                            let read = || -> Result<bool> {
                                if !owners.current_channel(id.fence) { return Ok(true); }
                                if confirmed {
                                    owners.archive_confirmed(&id, &binding)?;
                                }
                                let Some(cursor) = cursor else { return Ok(true) };
                                if record.capacity() == 0 { return Ok(false); }
                                let Ok(mut reader) = reader.try_lock() else { return Ok(false) };
                                if !confirmed {
                                    owners.inventory(&id, &binding)?;
                                }
                                if let Some(frame) = owners.record_tick(&id, &cursor, &mut reader)? {
                                    let _ = record.try_send(encode_page(&conversation(id, frame))?);
                                    return Ok(false);
                                }
                                Ok(true)
                            };
                            (conversation_id, read().unwrap_or(false))
                        });
                    }
                }
            }
        }
    }
}

fn dispatch(
    owners: &Arc<Owners>,
    id: Identity,
    binding: Binding,
    message: ToRunner,
    stop_mark: &AtomicBool,
    prepared: &PreparedClaude,
) -> Result<Vec<Out>> {
    if let ToRunner::Seal { request_id } = message {
        let alive = owners.seal_start(&id, &binding)?;
        return Ok(vec![conversation(
            id,
            FromRunner::Sealed { request_id, alive },
        )]);
    }
    let inventory = matches!(message, ToRunner::Inventory);
    let inventory_request = match &message {
        ToRunner::InventoryCheck { request_id } => Some(request_id.clone()),
        _ => None,
    };
    let attachment = match &message {
        ToRunner::Attach { connection_id, .. } => Some(connection_id.clone()),
        _ => None,
    };
    let status = match message {
        ToRunner::Start => {
            if let Some(challenge) = owners.reserve(&id, binding)? {
                return Ok(vec![conversation(
                    id,
                    FromRunner::AdmissionCheck {
                        challenge: challenge.nonce,
                    },
                )]);
            }
            owners.attach(&id)?
        }
        ToRunner::Admission {
            challenge,
            permit: Some(permit),
        } => {
            let (mut launch, listener) = Launch::prepare(&binding, permit.model.as_deref())?;
            // Prepare already measures the executable. Spawning a version
            // probe here could consume the entire admission window.
            if let Ok(stamp) = ExecutableStamp::read(&launch.executable)
                && let Ok(prepared) = prepared.try_lock()
                && let Some((measured, version)) = prepared.as_ref()
                && *measured == stamp
            {
                launch.enable_chat(version)?;
            }
            owners.start_claude(
                &id,
                &challenge,
                &permit,
                Arc::new(launch),
                listener,
                stop_mark,
            )?
        }
        ToRunner::Admission { permit: None, .. } => return Ok(Vec::new()),
        ToRunner::Attach { .. } => owners.reconcile(&id, &binding)?,
        ToRunner::Archive { .. } => return Ok(Vec::new()),
        ToRunner::Inventory | ToRunner::InventoryCheck { .. } => owners.inventory(&id, &binding)?,
        ToRunner::Rights { challenge, verdict } => {
            let Some(status) = owners.finish_rights(&id, &challenge, verdict)? else {
                return Ok(Vec::new());
            };
            if !matches!(status, Status::Absent(_)) {
                return Ok(Vec::new());
            }
            status
        }
        _ => anyhow::bail!("unsupported terminal control frame"),
    };
    let (state, proof) = proof(status);
    let message = if let Some(request_id) = inventory_request {
        FromRunner::InventoryResult {
            request_id,
            state,
            proof: proof.map(|(proof, _)| proof),
        }
    } else if let Some(connection_id) = attachment {
        FromRunner::AttachResult {
            connection_id,
            state,
            proof: proof.map(|(proof, _)| proof),
        }
    } else if inventory {
        FromRunner::Inventory {
            state,
            proof: proof.map(|(proof, _)| proof),
        }
    } else {
        FromRunner::Presence {
            state,
            proof: proof.map(|(proof, _)| proof),
        }
    };
    let mut replies = vec![conversation(id.clone(), message)];
    if let Some((proof, exit_code)) = proof {
        replies.push(conversation(id, FromRunner::Exit { proof, exit_code }));
    }
    Ok(replies)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane_fixture(conversation_id: i64) -> Lane {
        let id = Identity {
            installation_id: "install".into(),
            conversation_id,
            generation: 1,
            fence: 1,
            request_id: "00000000-0000-7000-8000-000000000001".into(),
        };
        let binding = reservation(
            Reservation {
                native_id: "00000000-0000-4000-8000-000000000001".into(),
                request_hash: "a".repeat(64),
                workspace_id: 1,
                owner_id: 1,
                login_id: 1,
                agent_id: 1,
                revision_id: 1,
                cwd: "fixture".into(),
            },
            &id,
            "deployment",
            1,
        );
        Lane {
            id,
            binding,
            cursor: Some(Cursor {
                offset: 0,
                prefix_hash: None,
                file_key: None,
            }),
            exit_ack: true,
            confirmed_exit: false,
            reader: Arc::new(Mutex::new(None)),
            record_retry: Retry::default(),
            record_running: false,
            exit_retry: Retry::default(),
            stop: Stop::default(),
            stop_mark: Arc::default(),
        }
    }

    #[test]
    fn terminal_review_stop_received_before_admission_and_during_launch_setup() {
        use super::super::windows::{JobProcess, test_cmd};
        use ferry_protocol::terminal_conversation::StartPermit;
        let dir = tempfile::tempdir().unwrap();
        let owner = Owners::new(dir.path());
        assert!(owner.open_channel(1));
        for (conversation, early_stop) in [(1, true), (2, false)] {
            let mut lane = lane_fixture(conversation);
            let identity = lane.id.clone();
            let binding = lane.binding.clone();
            let challenge = owner.reserve(&identity, binding.clone()).unwrap().unwrap();
            let permit = StartPermit {
                native_id: binding.native_id.clone(),
                cwd: binding.cwd.clone(),
                request_hash: binding.request_hash.clone(),
                workspace_id: binding.workspace_id,
                owner_id: binding.owner_id,
                login_id: binding.login_id,
                agent_id: binding.agent_id,
                revision_id: binding.revision_id,
                model: None,
                sql_now_ms: 1_000,
                deadline_ms: 2_000,
            };
            if early_stop {
                lane.request_stop();
            }
            let stop_mark = Arc::clone(&lane.stop_mark);
            let (cmd, cwd) = test_cmd();
            assert_eq!(
                owner
                    .start_guarded(
                        &identity,
                        &challenge.nonce,
                        &permit,
                        &stop_mark,
                        || Ok(()),
                        |binding, admit| {
                            assert!(!early_stop, "an already queued Stop must refuse Admission");
                            JobProcess::spawn_guarded(
                                binding.key.clone(),
                                &cmd,
                                &["/D".into(), "/K".into()],
                                &cwd,
                                |_| Vec::new(),
                                || {
                                    lane.request_stop();
                                    admit()
                                },
                            )
                        }
                    )
                    .unwrap(),
                Status::Unknown
            );
            assert!(owner.try_stop_reserved(&identity, &binding).unwrap());
            assert_eq!(owner.try_exit(&identity), Some(Proof::NeverStarted));
        }
    }

    #[tokio::test]
    async fn terminal_channel_refreshes_rights_on_its_tick_without_subscribers() {
        use super::super::windows::{JobProcess, test_cmd};
        use ferry_protocol::terminal_conversation::{RightsVerdict, StartPermit};
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

        let dir = tempfile::tempdir().unwrap();
        let owners = Arc::new(Owners::new(dir.path()));
        let Lane {
            id, mut binding, ..
        } = lane_fixture(9);
        let deployment = "rights-tick-fixture";
        binding.key.deployment_id = format!("{:x}", Sha256::digest(deployment.as_bytes()));
        let challenge = owners.reserve(&id, binding.clone()).unwrap().unwrap();
        let permit = StartPermit {
            native_id: binding.native_id.clone(),
            cwd: binding.cwd.clone(),
            request_hash: binding.request_hash.clone(),
            workspace_id: binding.workspace_id,
            owner_id: binding.owner_id,
            login_id: binding.login_id,
            agent_id: binding.agent_id,
            revision_id: binding.revision_id,
            model: None,
            sql_now_ms: 1000,
            deadline_ms: 2000,
        };
        let (exe, cwd) = test_cmd();
        assert_eq!(
            owners
                .start(
                    &id,
                    &challenge.nonce,
                    &permit,
                    || Ok(()),
                    |binding| {
                        JobProcess::spawn(
                            binding.key.clone(),
                            &exe,
                            &["/D".into(), "/K".into()],
                            &cwd,
                            |_| {},
                        )
                    }
                )
                .unwrap(),
            Status::Attached
        );
        let reservation = Reservation {
            native_id: binding.native_id,
            cwd: binding.cwd,
            request_hash: binding.request_hash,
            workspace_id: binding.workspace_id,
            owner_id: binding.owner_id,
            login_id: binding.login_id,
            agent_id: binding.agent_id,
            revision_id: binding.revision_id,
        };
        let (server, runner) = tokio::io::duplex(64 * 1024);
        let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let runner = WebSocketStream::from_raw_socket(runner, Role::Client, None).await;
        let peer = tokio::spawn(run_session(
            runner,
            1,
            deployment,
            "install",
            owners.clone(),
        ));
        let open = In::Open {
            fence: 1,
            installation: "install".into(),
        };
        server
            .send(Message::Text(encode_page(&open).unwrap().into()))
            .await
            .unwrap();
        let inventory = In::Conversation {
            frame: Frame {
                identity: id.clone(),
                message: ToRunner::Inventory,
            },
            reservation: Some(reservation),
            record_cursor: None,
        };
        server
            .send(Message::Text(encode_page(&inventory).unwrap().into()))
            .await
            .unwrap();
        timeout(Duration::from_secs(4), async {
            let mut allowed = false;
            loop {
                let text = server.next().await.unwrap().unwrap().into_text().unwrap();
                let Out::Conversation { frame } = decode_page(&text).unwrap() else {
                    continue;
                };
                assert_eq!(frame.identity, id);
                match frame.message {
                    FromRunner::RightsCheck { challenge } => {
                        let verdict = if allowed {
                            RightsVerdict::Revoked
                        } else {
                            RightsVerdict::Allowed
                        };
                        allowed = true;
                        let reply = In::Conversation {
                            frame: Frame {
                                identity: id.clone(),
                                message: ToRunner::Rights { challenge, verdict },
                            },
                            reservation: None,
                            record_cursor: None,
                        };
                        server
                            .send(Message::Text(encode_page(&reply).unwrap().into()))
                            .await
                            .unwrap();
                    }
                    FromRunner::Exit { .. } => {
                        assert!(allowed);
                        assert!(matches!(owners.try_exit(&id), Some(Proof::JobEmpty { .. })));
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("periodic rights renewal must stop an unviewed Job on denial");
        peer.abort();
        let _ = peer.await;
    }

    #[test]
    fn terminal_review_stop_markers_merge_and_serve_in_turn() {
        let mut lanes: HashMap<_, _> = (1..=9)
            .map(|id| {
                let mut lane = lane_fixture(id);
                lane.stop.request();
                lane.stop.request();
                (id, lane)
            })
            .collect();
        let mut after = 0;
        for expected in 1..=8 {
            let (id, _, retry) = next_stop(&mut lanes, &mut after).unwrap();
            assert_eq!(id.conversation_id, expected);
            let lane = lanes.get_mut(&expected).unwrap();
            lane.stop.request(); // duplicate while the attempt is running
            assert!(matches!(lane.stop, Stop::Running));
            lane.stop = Stop::Pending(retry); // still busy, eligible on its next turn
        }
        assert_eq!(
            next_stop(&mut lanes, &mut after).unwrap().0.conversation_id,
            9
        );
        assert_eq!(
            next_stop(&mut lanes, &mut after).unwrap().0.conversation_id,
            1
        );
    }

    #[test]
    fn terminal_review_repeated_record_done_after_lane_reclamation() {
        let lane = lane_fixture(1);
        let id = lane.id.clone();
        let mut lanes = HashMap::from([(id.conversation_id, lane)]);
        let ack = ToRunner::RecordDone;
        let lane = lane_for_frame(&mut lanes, &id, &ack).unwrap().unwrap();
        assert!(acknowledge(lane, ack.clone()).is_none());
        lanes.retain(|_, lane| !lane.exit_ack || lane.cursor.is_some());
        assert!(lanes.is_empty());
        assert!(lane_for_frame(&mut lanes, &id, &ack).unwrap().is_none());
        assert!(lane_for_frame(&mut lanes, &id, &ToRunner::Stop).is_err());
    }
}
