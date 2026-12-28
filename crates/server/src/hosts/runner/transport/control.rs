//! Long-lived authenticated control connections and heartbeat metrics.
use super::*;
use axum::response::IntoResponse;
use futures::FutureExt;

/// How often the server probes a quiet control connection.
const HEARTBEAT_SECONDS: u64 = 20;
/// How often a runner reports load/memory/disk. Doubles as its heartbeat.
const METRICS_SECONDS: u64 = 30;
/// Probes allowed to go unanswered before the connection is considered dead.
const MISSED_PROBES: u32 = 3;
const TERMINAL_DRAIN: Duration = Duration::from_secs(2);

/// Rejected is terminal for existing agents. Infrastructure failures must close
/// the socket without that frame so the agent can retry with its stored key.
async fn authentication_failure(socket: &mut Socket, error: &ApiError) {
    if error.0.is_server_error() {
        tracing::warn!(reason=%error.1, "Runner authentication temporarily unavailable");
        let _ = socket.send(Message::Close(None)).await;
    } else {
        reject(socket, error).await;
    }
}

/// `GET /api/runners/connect` — the runner's control connection. Deliberately
/// not behind the session cookie: a runner is not a browser, and it proves
/// itself with the `Hello` frame instead.
pub async fn connect(State(s): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    let policy = match crate::accounts::resource_policy::load(&s.db).await {
        Ok(policy) => policy,
        Err(error) => return error.into_response(),
    };
    let locale = crate::i18n::current_locale();
    upgrade
        .max_message_size(wire::resources::byte_limit(policy.websocket_message_bytes))
        .max_frame_size(wire::resources::byte_limit(policy.websocket_message_bytes))
        .on_upgrade(move |socket| crate::i18n::with_locale(locale, control(s, socket.into())))
}

async fn control(s: AppState, mut socket: Socket) {
    let hello: wire::Hello = match handshake(&mut socket).await {
        Ok(hello) => hello,
        Err(error) => return reject(&mut socket, &error).await,
    };
    if hello.version != wire::VERSION {
        return reject(
            &mut socket,
            &ApiError::localized(
                StatusCode::BAD_REQUEST,
                crate::i18n::Message::new("runnerExtra.protocolMismatch")
                    .with("expected", wire::VERSION.to_string())
                    .with("actual", hello.version.to_string()),
            ),
        )
        .await;
    }

    let (host_id, credential) = match &hello.auth {
        wire::Auth::Enroll { token } => match enrol(&s, &hello, token).await {
            Ok(pair) => pair,
            Err(error) => return authentication_failure(&mut socket, &error).await,
        },
        wire::Auth::Key { host_id, key } => (host_id.clone(), key.clone()),
    };
    // Keep the registration that actually authenticated this connection. A
    // separate host lookup could pick up a concurrently rotated credential.
    let row = match verify_key(&s, &host_id, &credential).await {
        Ok(row) => row,
        Err(error) => return authentication_failure(&mut socket, &error).await,
    };
    let row_id = match host_id.parse::<Id>() {
        Ok(id) => id,
        Err(_) => return reject(&mut socket, &runner_extra("runnerExtra.hostIdInvalid")).await,
    };
    // Deliver the newly issued key before attempting a transient cluster lease.
    // A closed socket is retryable by existing Runners; Rejected is permanent.
    let enrolling = matches!(hello.auth, wire::Auth::Enroll { .. });
    if enrolling
        && send_frame(
            &mut socket,
            &wire::Control::Welcome {
                host_id: host_id.clone(),
                key: Some(credential),
                heartbeat_seconds: HEARTBEAT_SECONDS,
                metrics_seconds: METRICS_SECONDS,
            },
        )
        .await
        .is_err()
    {
        return;
    }
    let (owner, owner_revision) = if let Some(cluster) = &s.cluster {
        let mut acquired = cluster
            .acquire_owner(&s, &host_id, row.workspace_id.into(), secret())
            .await;
        // The same Runner (its key was just verified) reconnecting to this node
        // while its previous connection is still registered here means that
        // connection is dead but not yet noticed (e.g. a network path that cut
        // TLS mid-stream). End it and take over now, instead of refusing the
        // reconnect until the old ownership expires, which turned every brief
        // network blip into a minute-long outage.
        if acquired.is_err() {
            let stale = live().get(&host_id).cloned().filter(|old| {
                old.key_hash == row.runner_key_hash
                    && old
                        .owner
                        .as_ref()
                        .is_some_and(|owner| owner.node == cluster.node)
            });
            if let Some(old) = stale {
                tracing::info!(%host_id, "runner reconnected; replacing its unresponsive connection");
                let _ = old.disconnect.send(true);
                for _ in 0..50 {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    acquired = cluster
                        .acquire_owner(&s, &host_id, row.workspace_id.into(), secret())
                        .await;
                    if acquired.is_ok() {
                        break;
                    }
                }
            }
        }
        match acquired {
            Ok((owner, revision)) => (Some(owner), revision),
            Err(error) => {
                tracing::warn!(%host_id, reason=%error.1, "Cluster ownership temporarily unavailable");
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
        }
    } else {
        (None, Default::default())
    };
    if !enrolling
        && send_frame(
            &mut socket,
            &wire::Control::Welcome {
                host_id: host_id.clone(),
                key: None,
                heartbeat_seconds: HEARTBEAT_SECONDS,
                metrics_seconds: METRICS_SECONDS,
            },
        )
        .await
        .is_err()
    {
        if let (Some(cluster), Some(owner)) = (&s.cluster, &owner) {
            cluster
                .release_runner_owner(&host_id, owner, owner_revision)
                .await;
        }
        return;
    }
    // Deliver quotas before publishing the live registration: an immediate session
    // must never race the first heartbeat's settings refresh.
    if hello.supports_resource_policy {
        let policy = match crate::accounts::resource_policy::load(&s.db).await {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(%host_id, %error, "resource policy unavailable during handshake");
                let _ = socket.send(Message::Close(None)).await;
                if let (Some(cluster), Some(owner)) = (&s.cluster, &owner) {
                    cluster
                        .release_runner_owner(&host_id, owner, owner_revision)
                        .await;
                }
                return;
            }
        };
        if send_frame(
            &mut socket,
            &wire::Control::Settings {
                timezone: crate::hosts::runner::timezone_setting(&row.timezone),
                resource_policy: Some(policy),
            },
        )
        .await
        .is_err()
        {
            if let (Some(cluster), Some(owner)) = (&s.cluster, &owner) {
                cluster
                    .release_runner_owner(&host_id, owner, owner_revision)
                    .await;
            }
            return;
        }
    }
    let (control, inbox) = mpsc::channel(16);
    let (disconnect, disconnect_rx) = watch::channel(false);
    let managed_updates =
        hello.managed_updates && hello.installation_scope.as_deref() != Some("cluster");
    let registration = Arc::new(Live {
        terminal: TerminalPeer::new(hello.terminal_v1),
        owner,
        owner_revision: owner_revision.into(),
        key_hash: row.runner_key_hash,
        control,
        disconnect,
        managed: managed_updates,
        installation_scope: hello
            .installation_scope
            .as_deref()
            .filter(|scope| matches!(*scope, "system" | "user" | "foreground" | "cluster"))
            .map(str::to_owned),
        supports_monitor: hello.supports_monitor,
        supports_agent: hello.supports_agent,
        supports_agent_probe: hello.supports_agent_probe,
        supports_forward: hello.supports_forward,
        supports_timezone: hello.supports_timezone,
        supports_process_timezone: hello.supports_process_timezone,
        supports_resource_policy: hello.supports_resource_policy,
        supports_agent_steer: hello.supports_agent_steer,
        supports_native_questions: hello.supports_native_questions,
        supports_claude_background: hello.supports_claude_background,
        supports_agent_live_output: hello.supports_agent_live_output,
        supports_agent_codex_goal: hello.supports_agent_codex_goal,
        supports_agent_reconnect: hello.supports_agent_reconnect,
        supports_agent_worktree: hello.supports_agent_worktree,
        supports_agent_worktree_recycle: hello.supports_agent_worktree_recycle,
        supports_agent_worktree_evidence: hello.supports_agent_worktree_evidence,
        supports_agent_worktree_result_diff: hello.supports_agent_worktree_result_diff,
        supports_agent_worktree_status: hello.supports_agent_worktree_status,
        supports_agent_worktree_index: hello.supports_agent_worktree_index,
        supports_agent_worktree_search: hello.supports_agent_worktree_search,
        installation_id: hello.installation_id.clone(),
        supports_native_sessions: hello.supports_native_sessions,
        version: hello.agent_version.clone(),
        ready: std::sync::atomic::AtomicBool::new(!managed_updates),
        failed_version: Mutex::new(None),
        failed_reason: Mutex::new(None),
        update_error: Mutex::new(None),
    });
    // A replaced connection's own loop ends when its sender is dropped here,
    // so a half-dead socket cannot keep a host looking online.
    let isolate = s.cluster.is_none() && crate::terminal_conversations::enabled();
    match replace_registration(&host_id, &registration, isolate, TERMINAL_DRAIN).await {
        Ok(Some(old)) => {
            let _ = old.disconnect.send(true);
        }
        Ok(None) => {}
        Err(error) => return authentication_failure(&mut socket, &error).await,
    }
    // Enrolment already wrote the facts; a reconnect refreshes them.
    if matches!(hello.auth, wire::Auth::Key { .. }) {
        let mut update = hosts::Entity::update_many()
            .col_expr(hosts::Column::State, Expr::value("online"))
            .col_expr(hosts::Column::SeenAt, Expr::value(db::now()))
            .col_expr(hosts::Column::Os, Expr::value(hello.os.clone()))
            .col_expr(hosts::Column::Arch, Expr::value(hello.arch.clone()))
            .col_expr(
                hosts::Column::AgentVersion,
                Expr::value(hello.agent_version.clone()),
            );
        if let Some(address) = reported_address(&hello.ip_address) {
            update = update.col_expr(hosts::Column::Address, Expr::value(address));
        }
        if let Some(owner) = &registration.owner {
            update = update.filter(
                s.cluster
                    .as_ref()
                    .expect("cluster owner requires a cluster")
                    .fence_condition(&host_id, &owner.fence),
            );
        }
        let _ = update
            .filter(hosts::Column::RunnerKeyHash.eq(&registration.key_hash))
            .filter(hosts::Column::Id.eq(row_id))
            .exec(&s.db)
            .await;
    }
    // Enrolment and reconnects alike: what this runner can do with time zones.
    {
        let detected = hello.timezone.trim();
        let detected = if detected.len() <= 64 && detected.parse::<chrono_tz::Tz>().is_ok() {
            detected
        } else {
            ""
        };
        let mut update = hosts::Entity::update_many()
            .col_expr(hosts::Column::DetectedTimezone, Expr::value(detected))
            .col_expr(
                hosts::Column::TimezoneSupported,
                Expr::value(i64::from(hello.supports_timezone)),
            );
        if let Some(owner) = &registration.owner {
            update = update.filter(
                s.cluster
                    .as_ref()
                    .expect("cluster owner requires a cluster")
                    .fence_condition(&host_id, &owner.fence),
            );
        }
        let _ = update
            .filter(hosts::Column::RunnerKeyHash.eq(&registration.key_hash))
            .filter(hosts::Column::Id.eq(row_id))
            .exec(&s.db)
            .await;
    }
    tracing::info!(%host_id, hostname = %hello.hostname, "runner 控制连接已建立");
    let drained = pump_control(
        &s,
        &host_id,
        socket,
        inbox,
        disconnect_rx,
        row.workspace_id.into(),
        registration.clone(),
        hello.terminal_v1,
    )
    .await;

    // Only tear down the registration if it is still ours: a reconnect that
    // replaced us must not be marked offline by our own exit.
    if isolate && !drained {
        drop(isolate_registration(host_id, registration));
        return;
    }
    let _terminal_guard = if isolate {
        Some(registration.terminal.lifetime.write().await)
    } else {
        None
    };
    let still_ours = remove_registration(&host_id, &registration);
    if still_ours && drained {
        let mut update = hosts::Entity::update_many()
            .col_expr(hosts::Column::State, Expr::value("offline"))
            .filter(hosts::Column::Id.eq(row_id))
            .filter(hosts::Column::RunnerKeyHash.eq(&registration.key_hash));
        if let Some(owner) = &registration.owner {
            update = update.filter(
                s.cluster
                    .as_ref()
                    .expect("cluster owner requires a cluster")
                    .fence_condition(&host_id, &owner.fence),
            );
        }
        let _ = update.exec(&s.db).await;
        if let (Some(cluster), Some(owner)) = (&s.cluster, &registration.owner) {
            cluster
                .release_runner_owner(&host_id, owner, registration.owner_revision.load())
                .await;
        }
        tracing::info!(%host_id, "runner 控制连接已断开");
    }
}

fn remove_registration(host: &str, registration: &Arc<Live>) -> bool {
    let mut map = live();
    let ours = map
        .get(host)
        .is_some_and(|current| Arc::ptr_eq(current, registration));
    if ours {
        map.remove(host);
    }
    ours
}

pub(super) fn isolate_registration(
    host: String,
    registration: Arc<Live>,
) -> tokio::task::JoinHandle<()> {
    registration
        .ready
        .store(false, std::sync::atomic::Ordering::Release);
    tokio::spawn(async move {
        registration.terminal.wait_for_commits().await;
        let _guard = registration.terminal.lifetime.write().await;
        remove_registration(&host, &registration);
    })
}

pub(super) async fn replace_registration(
    host: &str,
    registration: &Arc<Live>,
    isolate: bool,
    drain: Duration,
) -> Result<Option<Arc<Live>>> {
    if !isolate {
        return Ok(live().insert(host.to_owned(), registration.clone()));
    }
    loop {
        let previous = {
            let mut map = live();
            let Some(previous) = map.get(host).cloned() else {
                return Ok(map.insert(host.to_owned(), registration.clone()));
            };
            previous
        };
        let _ = previous.disconnect.send(true);
        if !previous.terminal.close(drain).await {
            return Err(crate::cluster::unavailable());
        }
        let _guard = previous.terminal.lifetime.write().await;
        let mut map = live();
        if map
            .get(host)
            .is_some_and(|current| Arc::ptr_eq(current, &previous))
        {
            return Ok(map.insert(host.to_owned(), registration.clone()));
        }
    }
}

/// The last heartbeat's numbers, small enough for the `hosts.metrics` column.
/// Short keys on purpose: MySQL stores that column as `VARCHAR(255)`.
fn metrics_json(
    load1: f64,
    cpu_percent: f64,
    mem_used: u64,
    mem_total: u64,
    disk_used: u64,
    disk_total: u64,
) -> String {
    json!({
        "load1": (load1 * 100.0).round() / 100.0,
        "cpu_percent": (cpu_percent * 10.0).round() / 10.0,
        "mem_used": mem_used,
        "mem_total": mem_total,
        "disk_used": disk_used,
        "disk_total": disk_total,
    })
    .to_string()
}

impl Live {
    pub(super) fn cluster_info(&self) -> crate::cluster::RunnerInfo {
        let worktree = if self.supports_agent_worktree {
            crate::cluster::WorktreeInfo {
                supports_agent_worktree: true,
                supports_agent_worktree_recycle: self.supports_agent_worktree_recycle,
                supports_agent_worktree_evidence: self.supports_agent_worktree_evidence,
                supports_agent_worktree_result_diff: self.supports_agent_worktree_result_diff,
                supports_agent_worktree_status: self.supports_agent_worktree_status,
                supports_agent_worktree_index: self.supports_agent_worktree_index,
                supports_agent_worktree_search: self.supports_agent_worktree_search,
                supports_agent: self.supports_agent,
                installation_id: self.installation_id.clone(),
                registration: self.key_hash.clone(),
            }
        } else {
            Default::default()
        };
        let runner_registration = if self.supports_agent_worktree {
            String::new()
        } else {
            self.key_hash.clone()
        };
        crate::cluster::RunnerInfo {
            worktree,
            runner_registration,
            supports_resource_policy: self.supports_resource_policy,
            supports_agent_steer: self.supports_agent_steer,
            supports_native_questions: self.supports_native_questions,
            supports_claude_background: self.supports_claude_background,
            supports_agent_live_output: self.supports_agent_live_output,
            supports_agent_codex_goal: self.supports_agent_codex_goal,
            terminal_v1: false,
            terminal_installation_id: None,
            supports_agent_reconnect: self.supports_agent_reconnect,
            supports_process_timezone: self.supports_process_timezone,
            managed: self.managed,
            installation_scope: self.installation_scope.clone(),
            ready: self.ready.load(std::sync::atomic::Ordering::Acquire),
            version: self.version.clone(),
            failed_version: self
                .failed_version
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
            failed_reason: self
                .failed_reason
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
        }
    }
}

// The first lease renewal must finish before any recovery SQL. Dropping the
// set on pump exit aborts the worker even when it is waiting for a DB lock.
async fn start_recovery(
    renew: &mut tokio::time::Interval,
    first_renewal: impl Future<Output = bool>,
    mut disconnect: watch::Receiver<bool>,
    work: impl Future<Output = ()> + Send + 'static,
) -> Option<tokio::task::JoinSet<()>> {
    renew.tick().await;
    if !first_renewal.await {
        return None;
    }
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(async move {
        tokio::select! {
            biased;
            _ = disconnect.changed() => (),
            _ = work => (),
        }
    });
    Some(tasks)
}

async fn renew_control(
    s: &AppState,
    host_id: &str,
    row_id: Id,
    registration: &Live,
    terminal_v1: bool,
) -> bool {
    let Some(cluster) = &s.cluster else {
        return true;
    };

    match hosts::Entity::find_by_id(i64::from(row_id))
        .filter(hosts::Column::RunnerKeyHash.eq(&registration.key_hash))
        .one(&s.db)
        .await
    {
        Ok(Some(_)) => {}
        Err(_) if cluster.direct_held() => return true,
        _ => return false,
    }

    let mut owner = registration.owner.as_ref().unwrap().clone();
    let mut info = registration.cluster_info();
    info.terminal_v1 =
        terminal_v1 && crate::terminal_conversations::enabled() && registration.terminal.opened();
    if info.terminal_v1 {
        info.terminal_installation_id = registration.installation_id.clone();
    }
    owner.info = Some(info);
    let revision = registration.owner_revision.load();
    match cluster.renew_owner(s, host_id, &owner, revision).await {
        Ok(revision) => registration.owner_revision.store(revision),
        Err(error) if cluster.direct_held() && crate::cluster::database_unavailable(&error) => {}
        Err(_) => return false,
    }

    true
}

async fn supervise_terminal<F, E>(host: Id, mut attempt: impl FnMut() -> F, mut delay: Duration)
where
    F: Future<Output = std::result::Result<(), E>>,
{
    loop {
        let started = tokio::time::Instant::now();
        let outcome = match std::panic::AssertUnwindSafe(async { attempt().await })
            .catch_unwind()
            .await
        {
            Ok(Ok(())) => "closed",
            Ok(Err(_)) => "failed",
            Err(_) => "panicked",
        };
        if started.elapsed() >= Duration::from_secs(30) {
            delay = Duration::from_secs(1);
        }
        tracing::warn!(%host, outcome, retry_ms = delay.as_millis() as u64, "terminal channel ended");
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(8));
    }
}

pub(super) async fn with_terminal_task(
    peer: &TerminalPeer,
    terminal: Option<impl Future<Output = ()> + Send + 'static>,
    control: impl Future<Output = ()>,
) -> bool {
    let mut tasks = tokio::task::JoinSet::new();
    if let Some(terminal) = terminal {
        tasks.spawn(terminal);
    }
    control.await;
    peer.stop();
    tasks.shutdown().await;
    peer.close(TERMINAL_DRAIN).await
}

pub(super) async fn write_metrics(
    db: &impl sea_orm::ConnectionTrait,
    host_id: &str,
    row_id: Id,
    key_hash: &str,
    owner: Option<sea_orm::sea_query::SimpleExpr>,
    metrics: String,
) -> Result<()> {
    // Heartbeats leave the version used by open operator forms intact.
    let mut update = hosts::Entity::update_many()
        .col_expr(hosts::Column::State, Expr::value("online"))
        .col_expr(hosts::Column::SeenAt, Expr::value(db::now()))
        .col_expr(hosts::Column::Metrics, Expr::value(metrics))
        .filter(hosts::Column::Id.eq(row_id))
        .filter(hosts::Column::RunnerKeyHash.eq(key_hash));
    if let Some(owner) = owner {
        update = update.filter(owner);
    }
    update.exec(db).await?;
    Ok(())
}
async fn wait_owner_revocation(
    revoked: &mut Option<futures::stream::BoxStream<'static, bytes::Bytes>>,
    registration: &Live,
) {
    let Some(revoked) = revoked else {
        return std::future::pending().await;
    };
    loop {
        let notice = revoked.next().await;
        if notice.is_none_or(|notice| {
            registration
                .owner
                .as_ref()
                .is_some_and(|owner| notice.as_ref() == owner.fence.as_bytes())
        }) {
            return;
        }
    }
}

async fn send_control(
    sender: &mut crate::cluster::SocketWriter<'_>,
    frame: &wire::Control,
) -> Result<()> {
    let text = serde_json::to_string(frame).map_err(|_| garbled())?;
    sender
        .send(Message::Text(text.into()), None)
        .await
        .map_err(connection_failed)
}

pub(super) async fn read_control(
    mut socket: crate::cluster::SocketReader<'_>,
    inbox: mpsc::Sender<Message>,
) {
    while let Some(Ok(message)) = socket.recv().await {
        if matches!(message, Message::Close(_)) || inbox.try_send(message).is_err() {
            break;
        }
        // Let a ready control loop consume the frame before reading a burst.
        tokio::task::yield_now().await;
    }
}

async fn pump_control(
    s: &AppState,
    host_id: &str,
    mut socket: Socket,
    mut inbox: mpsc::Receiver<wire::Control>,
    mut disconnect: watch::Receiver<bool>,
    workspace_id: Id,
    registration: Arc<Live>,
    terminal_v1: bool,
) -> bool {
    let Ok(row_id) = host_id.parse::<Id>() else {
        return true;
    };
    let mut probe = tokio::time::interval(Duration::from_secs(HEARTBEAT_SECONDS));
    probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let workspace = hosts::Entity::find_by_id(i64::from(row_id))
        .one(&s.db)
        .await
        .ok()
        .flatten()
        .map(|h| Id::from(h.workspace_id));
    let mut unanswered = 0;
    // The host time zone last sent to this runner; None until the first send.
    let mut timezone_sent: Option<Option<String>> = None;
    let mut policy_sent: Option<wire::resources::ResourcePolicy> = None;
    let mut renew = tokio::time::interval(crate::cluster::RENEW_EVERY);
    let mut revoked = if let Some(cluster) = &s.cluster {
        match cluster.subscribe_revoke(host_id).await {
            Ok(value) => Some(value),
            Err(_) => return true,
        }
    } else {
        None
    };
    let recovery = {
        let s = s.clone();
        let host_id = host_id.to_owned();
        let registration = registration.clone();
        async move {
            let current = || {
                live()
                    .get(&host_id)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &registration))
            };
            if !current() {
                return;
            }
            if let Err(error) = Box::pin(crate::conversations::admission::reconnect(
                &s,
                workspace_id,
                row_id,
                &registration.key_hash,
                registration.installation_id.as_deref(),
                registration.owner.as_ref().map(|o| o.fence.as_str()),
                &current,
            ))
            .await
            {
                tracing::warn!(error=%error.1,"Cannot verify worktree installation");
            }
            if let Err(error) = crate::conversations::run::resume_waiting_while(&s, current).await {
                tracing::warn!(error = %error.1, "Cannot retry turns waiting for a host");
            }
        }
    };
    let Some(recovery_tasks) = start_recovery(
        &mut renew,
        renew_control(s, host_id, row_id, &registration, terminal_v1),
        disconnect.clone(),
        recovery,
    )
    .await
    else {
        return true;
    };
    let terminal = (crate::terminal_conversations::enabled() && terminal_v1).then(|| {
        let s = s.clone();
        let registration = registration.clone();
        let mut disconnect = disconnect.clone();
        async move {
            tokio::select! {
                biased;
                _ = disconnect.wait_for(|stop| *stop) => registration.terminal.stop(),
                _ = supervise_terminal(row_id, || {
                    super::terminal_conversation::serve(&s, workspace_id, row_id, &registration)
                }, Duration::from_secs(1)) => {},
            }
        }
    });
    let terminal_enabled = terminal.is_some();
    let mut terminal_disconnect = disconnect.clone();
    let mut terminal_revoked = if terminal_enabled {
        revoked.take()
    } else {
        None
    };
    let (mut sender, reader) = socket.split();
    let (mut inline_reader, background_reader) = if terminal_enabled {
        (None, Some(reader))
    } else {
        (Some(reader), None)
    };
    // The terminal-enabled connection keeps reading Close even while a
    // control SQL write waits on a terminal commit.
    let (incoming, mut messages) = mpsc::channel(8);
    let control = async {
        loop {
            tokio::select! {
                _ = wait_owner_revocation(&mut revoked, &registration), if !terminal_enabled => break,
                _ = renew.tick(), if s.cluster.is_some() => {
                    if !renew_control(s, host_id, row_id, &registration, terminal_v1).await { break; }
                },
                _ = disconnect.changed() => {
                    tracing::info!(%host_id, "runner 控制连接收到重置通知");
                    break;
                },
                outgoing = inbox.recv() => match outgoing {
                    Some(frame) => {
                        if let wire::Control::Settings { timezone, resource_policy } = &frame {
                            if let Some(policy) = resource_policy { policy_sent = Some(policy.clone()); }
                            timezone_sent = Some(timezone.clone());
                        }
                        if let Err(error) = send_control(&mut sender, &frame).await {
                            tracing::info!(%host_id, %error, "runner 控制帧发送失败");
                            break;
                        }
                    },
                    // Dropped sender: this connection was replaced.
                    None => {
                        tracing::info!(%host_id, "runner 控制连接被新连接替换");
                        break;
                    },
                },
                incoming = async {
                    if let Some(reader) = &mut inline_reader {
                        reader.recv().await
                    } else {
                        messages.recv().await.map(Ok)
                    }
                } => {
                    let Some(message) = incoming else {
                        tracing::info!(%host_id, "runner 控制连接已到达流末尾");
                        break;
                    };
                    let Ok(message) = message else {
                        tracing::info!(%host_id, error = %message.unwrap_err(), "runner 控制连接读取失败");
                        break;
                    };
                    unanswered = 0;
                    match message {
                        Message::Text(text) => match serde_json::from_str::<wire::Report>(&text) {
                            Ok(wire::Report::Pong) => {}
                            Ok(wire::Report::UpdateHealth { version, failed_version, failed_reason }) => {
                                if registration.managed && version == registration.version {
                                    *registration.failed_reason.lock().unwrap_or_else(|e|e.into_inner()) = failed_reason.filter(|_| failed_version.is_some());
                                    *registration.failed_version.lock().unwrap_or_else(|e|e.into_inner()) = failed_version;
                                    registration.ready.store(true, std::sync::atomic::Ordering::Release);
                                }
                            }
                            Ok(wire::Report::UpdateFailed { request, error, message }) => {
                                let stored = stored_update_failure(&error, message);
                                *registration.update_error.lock().unwrap_or_else(|e|e.into_inner()) = Some((request, stored));
                            }
                            Ok(wire::Report::Metrics { load1, cpu_percent, memory_used, memory_total, disk_used, disk_total }) => {
                                let _ = write_metrics(&s.db, host_id, row_id, &registration.key_hash,
                                    s.cluster.as_ref().zip(registration.owner.as_ref()).map(|(cluster, owner)| cluster.fence_condition(host_id, &owner.fence)),
                                    metrics_json(load1, cpu_percent, memory_used, memory_total, disk_used, disk_total),
                                ).await;
                            }
                            Ok(wire::Report::SessionFailed { session, error, message }) => {
                                if let Some(waiting) = claim_pending(&session, host_id) {
                                    let _ = waiting.socket.send(Err(session_failed(error, message)));
                                }
                            }
                            // Nothing here sends a cluster plan yet, so none is answered.
                            Ok(wire::Report::ClusterStatus { .. }) => {}
                            Err(error) => tracing::warn!(%host_id, %error, "无法解析 runner 上报帧"),
                        },
                        // The control connection carries no bulk data, by design.
                        Message::Binary(_) => tracing::warn!(%host_id, "控制连接收到二进制帧，已忽略"),
                        Message::Close(frame) => {
                            tracing::info!(%host_id, ?frame, "runner 主动关闭控制连接");
                            break;
                        },
                        _ => {}
                    }
                }
                _ = probe.tick() => {
                    let allowed = if let Some(workspace) = workspace {
                        crate::maintenance::setting(&s.db,workspace,"heartbeat_timeout_seconds").await.map(|n|(n as u64).div_ceil(HEARTBEAT_SECONDS) as u32).unwrap_or(MISSED_PROBES)
                    } else { MISSED_PROBES };
                    if unanswered >= allowed {
                        tracing::warn!(%host_id, "runner 连续 {allowed} 次心跳无响应，断开连接");
                        break;
                    }
                    unanswered += 1;
                    // The first tick fires at once, so a connecting runner gets its
                    // setting right after Welcome; later ticks pick up a change made
                    // through another replica. Never sent to runners that would
                    // reject the frame.
                    if registration.supports_timezone || registration.supports_resource_policy {
                        if let Ok(Some(row)) = hosts::Entity::find_by_id(i64::from(row_id)).one(&s.db).await {
                            let wanted = crate::hosts::runner::timezone_setting(&row.timezone);
                            let policy = if registration.supports_resource_policy {
                                match crate::accounts::resource_policy::load(&s.db).await {
                                    Ok(policy) => Some(Some(policy)),
                                    Err(error) if s.cluster.as_ref().is_some_and(|cluster| cluster.direct_held())
                                        && crate::cluster::database_unavailable(&error) => None,
                                    Err(error) => {
                                        tracing::warn!(%host_id, %error, "resource policy unavailable; closing connection for retry");
                                        break;
                                    }
                                }
                            } else { Some(None) };
                            if let Some(policy) = policy
                                && (timezone_sent.as_ref() != Some(&wanted) || policy.as_ref() != policy_sent.as_ref())
                            {
                                if let Err(error) = send_control(&mut sender, &wire::Control::Settings {
                                    timezone: wanted.clone(), resource_policy: policy.clone(),
                                }).await {
                                    tracing::info!(%host_id, %error, "runner settings send failed");
                                    break;
                                }
                                timezone_sent = Some(wanted);
                                policy_sent = policy;
                            }
                        }
                    }
                    if let Err(error) = send_control(&mut sender, &wire::Control::Ping).await {
                        tracing::info!(%host_id, %error, "runner 心跳发送失败");
                        break;
                    }
                }
            }
        }
    };
    let drained = with_terminal_task(&registration.terminal, terminal, async {
        if let Some(reader) = background_reader {
            tokio::select! {
                biased;
                _ = read_control(reader, incoming) => {}
                _ = terminal_disconnect.wait_for(|stop| *stop) => {}
                _ = wait_owner_revocation(&mut terminal_revoked, &registration) => {}
                _ = control => {}
            }
        } else {
            control.await;
        }
    })
    .await;
    drop(inline_reader);
    drop(sender);
    drop(recovery_tasks);
    if !drained {
        tracing::warn!(%host_id, "terminal commit drain timed out; leaving Runner lease to expire");
    } else if terminal_enabled {
        let _ = tokio::time::timeout(TERMINAL_DRAIN, socket.send(Message::Close(None))).await;
    } else {
        let _ = socket.send(Message::Close(None)).await;
    }
    drained
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_review_supervisor_reopens_after_panic() {
        let (started, mut attempts) = mpsc::unbounded_channel();
        let mut attempt = 0;
        let task = tokio::spawn(supervise_terminal(
            1.into(),
            move || {
                attempt += 1;
                let n = attempt;
                let started = started.clone();
                async move {
                    started.send((n, tokio::time::Instant::now())).unwrap();
                    match n {
                        1 => panic!("synthetic terminal task panic"),
                        2 => Ok::<_, ()>(()),
                        _ => std::future::pending().await,
                    }
                }
            },
            Duration::from_millis(20),
        ));
        let (a, b, c) = tokio::time::timeout(Duration::from_secs(2), async {
            (
                attempts.recv().await.unwrap(),
                attempts.recv().await.unwrap(),
                attempts.recv().await.unwrap(),
            )
        })
        .await
        .unwrap();
        assert_eq!((a.0, b.0, c.0), (1, 2, 3));
        assert!(b.1 - a.1 >= Duration::from_millis(20));
        assert!(c.1 - b.1 >= Duration::from_millis(40));
        task.abort();
    }

    #[tokio::test]
    async fn worktrees_first_renewal_precedes_locked_recovery_and_replacement_stops_it() {
        use crate::entities::ai_turns as turns;
        use sea_orm::PaginatorTrait;
        let (_dir, s, _) = crate::conversations::waiting_fixture(205).await;
        let lock = crate::variables::transaction(&s, Id::from(1))
            .await
            .unwrap();
        let (replace, disconnect) = watch::channel(false);
        let (entered, started) = oneshot::channel();
        let mut renewed = false;
        let state = s.clone();
        // SQLite has one writer. Observe entry into the renewal callback while
        // the workspace transaction still holds the only connection.
        let mut task = tokio::time::timeout(
            crate::cluster::RENEW_EVERY,
            start_recovery(
                &mut tokio::time::interval(crate::cluster::RENEW_EVERY),
                async {
                    renewed = true;
                    true
                },
                disconnect,
                async move {
                    entered.send(()).unwrap();
                    crate::conversations::run::resume_waiting(&state)
                        .await
                        .unwrap();
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(renewed);
        tokio::time::timeout(crate::cluster::RENEW_EVERY, started)
            .await
            .unwrap()
            .unwrap();
        replace.send(true).unwrap();
        tokio::time::timeout(crate::cluster::RENEW_EVERY, task.join_next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        lock.rollback().await.unwrap();
        assert_eq!(
            turns::Entity::find()
                .filter(turns::Column::State.eq("waiting"))
                .count(&s.db)
                .await
                .unwrap(),
            205
        );
    }

    #[tokio::test]
    #[ignore = "requires NATS_TEST_URL pointing at an isolated JetStream server"]
    async fn worktrees_first_renewal_advances_owner_before_backlog() {
        let (_dir, s, _) = crate::conversations::waiting_fixture(205).await;
        let url = std::env::var("NATS_TEST_URL").unwrap();
        let prefix = format!("test_{}", uuid::Uuid::new_v4().simple());
        let cluster = crate::cluster::Cluster::connect(&url, &prefix, 1, s.db.clone())
            .await
            .unwrap();
        let (owner, revision) = cluster
            .acquire_owner(&s, "1", 1.into(), secret())
            .await
            .unwrap();
        let lock = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let (_keep, disconnect) = watch::channel(false);
        let (attempt, attempted) = oneshot::channel();
        let state = s.clone();
        let mut next = revision;
        let mut tick = tokio::time::interval(crate::cluster::RENEW_EVERY);
        let start = start_recovery(
            &mut tick,
            async {
                attempt.send(()).unwrap();
                next = cluster
                    .renew_owner(&s, "1", &owner, revision)
                    .await
                    .unwrap();
                next > revision
            },
            disconnect,
            async move {
                assert_eq!(
                    crate::conversations::run::resume_waiting(&state)
                        .await
                        .unwrap(),
                    205
                );
            },
        );
        // SQLite serializes all writers. Release its writer only once the
        // renewal has been polled, so any preceding recovery SQL deadlocks.
        let mut tasks = tokio::time::timeout(crate::cluster::RENEW_EVERY, async {
            let (tasks, ()) = tokio::join!(start, async {
                attempted.await.unwrap();
                lock.rollback().await.unwrap();
            });
            tasks.unwrap()
        })
        .await
        .unwrap();
        assert!(next > revision);
        tasks.join_next().await.unwrap().unwrap();
        cluster.release("1", next).await;
    }

    #[test]
    fn metrics_stay_inside_the_column_they_are_stored_in() {
        let worst = metrics_json(
            u64::MAX as f64,
            100.0,
            u64::MAX,
            u64::MAX,
            u64::MAX,
            u64::MAX,
        );
        assert!(
            worst.len() <= 255,
            "MySQL stores hosts.metrics as VARCHAR(255), got {} chars: {worst}",
            worst.len()
        );
        let normal = metrics_json(0.567, 42.0, 1 << 30, 1 << 34, 1 << 36, 1 << 38);
        assert!(normal.contains("\"load1\":0.57"), "{normal}");
    }
}
