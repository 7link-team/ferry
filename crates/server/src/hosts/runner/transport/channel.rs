//! Host operations carried on dedicated Runner sessions.
use super::*;

mod agent_reconnect;

pub(super) struct PendingSession(pub(super) String);

impl Drop for PendingSession {
    fn drop(&mut self) {
        pending().remove(&self.0);
    }
}

#[cfg(test)]
mod resource_policy_tests {
    use super::*;
    #[test]
    fn legacy_runner_commands_require_upgrade_instead_of_silently_clamping_unlimited_to_one_second()
    {
        let error = require_resource_policy(wire::SessionKind::Exec, false).unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert_eq!(error.2.unwrap().key, "runner.resourcePolicyUpgrade");
        require_resource_policy(wire::SessionKind::Exec, true).unwrap();
        require_resource_policy(wire::SessionKind::Forward, false).unwrap();
        require_resource_policy(wire::SessionKind::Monitor, false).unwrap();
    }
}

// ----------------------------------------------------------- HostChannel

/// The runner predates preview forwarding.
pub(crate) fn forward_unsupported() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        crate::i18n::Message::new("holes.runnerUpgrade"),
    )
}

fn require_resource_policy(kind: wire::SessionKind, supported: bool) -> Result<()> {
    if !supported
        && matches!(
            kind,
            wire::SessionKind::Agent | wire::SessionKind::AgentWorktree | wire::SessionKind::Exec
        )
    {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new(if kind == wire::SessionKind::Agent {
                "runner.agentUpgrade"
            } else {
                "runner.resourcePolicyUpgrade"
            }),
        ));
    }
    Ok(())
}

/// Old Runners cannot apply a process time zone. The workspace zone is a
/// default, never a precondition: their commands run in the host's own zone.
fn note_process_timezone(kind: wire::SessionKind, zone: Option<&str>, supported: bool) {
    if !supported
        && matches!(kind, wire::SessionKind::Exec | wire::SessionKind::Terminal)
        && let Some(zone) = zone
    {
        tracing::info!(
            zone,
            "Runner cannot apply TZ; running in the host time zone"
        );
    }
}

#[derive(Clone)]
pub struct RunnerChannel {
    db: sea_orm::DatabaseConnection,
    workspace: Id,
    require_recycle: bool,
    native_installation: Option<String>,
    _lease: crate::hosts::runner::reservations::Lease,
    cluster: Option<Arc<crate::cluster::Cluster>>,
    host_id: String,
    timezone: Option<String>,
    policy: wire::resources::ResourcePolicy,
    /// Only for error messages: an operator reads names, not ids.
    name: String,
}

pub(crate) async fn cluster_open(
    host: &str,
    session: &str,
    kind: wire::SessionKind,
    resource_policy: Option<wire::resources::ResourcePolicy>,
    timezone: Option<&str>,
    installation: Option<&str>,
    fence: Option<&str>,
    require_recycle: bool,
) -> Result<()> {
    if kind == wire::SessionKind::TerminalConversation {
        return Err(crate::cluster::unavailable());
    }
    let registration = live().get(host).cloned().ok_or_else(|| {
        crate::cluster::diagnostic("websocket", "open", "registration_missing");
        crate::cluster::unavailable()
    })?;
    check_registration(&registration, kind, installation, fence, require_recycle)?;
    if installation.is_some() && resource_policy.is_none() {
        return Err(unsupported());
    }
    if !registration
        .ready
        .load(std::sync::atomic::Ordering::Acquire)
    {
        crate::cluster::diagnostic("websocket", "open", "agent_not_ready");
        return Err(crate::cluster::unavailable());
    }
    if kind == wire::SessionKind::Monitor && !registration.supports_monitor {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("runner.monitorUnsupported"),
        ));
    }
    if kind == wire::SessionKind::Agent && !registration.supports_agent {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("runner.agentUpgrade"),
        ));
    }
    note_process_timezone(kind, timezone, registration.supports_process_timezone);
    require_resource_policy(kind, registration.supports_resource_policy)?;
    if kind == wire::SessionKind::AgentProbe && !registration.supports_agent_probe {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("agents.probeUnsupported"),
        ));
    }
    if kind == wire::SessionKind::NativeSessions && !registration.supports_native_sessions {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("runner.agentUpgrade"),
        ));
    }
    if kind == wire::SessionKind::Forward && !registration.supports_forward {
        return Err(forward_unsupported());
    }
    registration
        .control
        .send(wire::Control::OpenSession {
            resource_policy,
            session: session.into(),
            kind,
        })
        .await
        .map_err(|_| crate::cluster::unavailable())
}

/// When this server began to take work. Unset in tests.
static SERVING: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// How long after that a missing Runner is taken to be reconnecting.
const RECONNECTING: std::time::Duration = std::time::Duration::from_secs(15);
pub fn serving() {
    let _ = SERVING.set(std::time::Instant::now());
}

async fn connected(s: &AppState, host: &Host) -> Result<bool> {
    let id = host.id.to_string();
    let Some(cluster) = &s.cluster else {
        return Ok(live()
            .get(&id)
            .is_some_and(|r| r.ready.load(std::sync::atomic::Ordering::Acquire)));
    };
    match cluster.owner(&id).await? {
        Some(owner) if owner.workspace != host.workspace_id => Err(ApiError::missing()),
        owner => Ok(owner.is_some()),
    }
}

/// A host heard from this long before is not on its way back.
const RECENTLY: i64 = 10 * 60_000;

/// Queued work is taken as soon as a server starts, before any Runner is back.
fn starting(serving: Option<std::time::Instant>) -> bool {
    serving.is_some_and(|since| since.elapsed() < RECONNECTING)
}
/// Whether the host was connected shortly before; never for one that has yet
/// to connect at all.
async fn seen_recently(s: &AppState, host: &Host) -> Result<bool> {
    use crate::entities::hosts::{Column, Entity};
    use sea_orm::{EntityTrait, QuerySelect};
    let seen: Option<i64> = Entity::find_by_id(i64::from(host.id))
        .select_only()
        .column(Column::SeenAt)
        .into_tuple()
        .one(&s.db)
        .await?;
    Ok(seen.is_some_and(|at| at > crate::db::now() - RECENTLY))
}

/// The factory arm for `connection = 'runner'`. Fails fast when the agent is
/// not connected, so the operator gets a readable HTTP error instead of a
/// socket that opens and immediately closes.
pub async fn open(s: &AppState, host: &Host) -> Result<Box<dyn HostChannel>> {
    crate::members::ownership::check_host(
        &s.db,
        host.id,
        host.workspace_id,
        crate::members::ownership::via_token(),
    )
    .await?;
    while !connected(s, host).await? {
        if !starting(SERVING.get().copied()) || !seen_recently(s, host).await? {
            return Err(offline(&host.name));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let lease =
        crate::hosts::runner::reservations::lease_with(s.cluster.as_ref(), &host.id.to_string())
            .await?;
    Ok(Box::new(RunnerChannel {
        _lease: lease,
        db: s.db.clone(),
        workspace: host.workspace_id,
        require_recycle: false,
        native_installation: None,
        policy: crate::accounts::resource_policy::load(&s.db).await?,
        cluster: s.cluster.clone(),
        host_id: host.id.to_string(),
        timezone: None,
        name: host.name.clone(),
    }))
}

impl RunnerChannel {
    async fn check_host(
        &self,
        registration: &str,
        fence: Option<&str>,
        invalid_binding: fn() -> ApiError,
    ) -> Result<()> {
        let host = self.host_id.parse::<i64>().map_err(|_| invalid_binding())?;
        let mut query = hosts::Entity::find_by_id(host)
            .filter(hosts::Column::WorkspaceId.eq(self.workspace))
            .filter(hosts::Column::Connection.eq("runner"))
            .filter(hosts::Column::RunnerKeyHash.eq(registration));
        if let Some(fence) = fence {
            query = query.filter(
                self.cluster
                    .as_ref()
                    .ok_or_else(invalid_binding)?
                    .fence_condition(&self.host_id, fence),
            );
        }
        if registration.is_empty() || !self._lease.valid() {
            return Err(invalid_binding());
        }
        let host = query.one(&self.db).await?.ok_or_else(invalid_binding)?;
        crate::members::ownership::usable(&self.db, &host, self.workspace.into()).await
    }

    async fn check_owner(
        &self,
        owner: &crate::cluster::Owner,
        installation: Option<&str>,
    ) -> Result<()> {
        let info = owner.info.as_ref().ok_or_else(unsupported)?;
        if owner.workspace != self.workspace
            || installation.is_none()
            || installation != info.worktree.installation_id.as_deref()
            || !remote_supported(info, self.require_recycle)
        {
            return Err(unsupported());
        }
        self.check_host(info.registration(), Some(&owner.fence), unsupported)
            .await
    }

    async fn check_local(
        &self,
        registration: &Arc<Live>,
        kind: wire::SessionKind,
        installation: Option<&str>,
    ) -> Result<()> {
        self.check_host(&registration.key_hash, None, unsupported)
            .await?;
        if !live()
            .get(&self.host_id)
            .is_some_and(|current| Arc::ptr_eq(current, registration))
        {
            return Err(unsupported());
        }
        check_registration(registration, kind, installation, None, self.require_recycle)
    }

    fn note_process_timezone(&self, kind: wire::SessionKind, supported: bool) {
        note_process_timezone(kind, self.timezone.as_deref(), supported);
    }

    /// Asks the runner to dial a dedicated connection and waits for it.
    #[tracing::instrument(skip(self), fields(host_id = %self.host_id))]
    async fn session(&self, kind: wire::SessionKind) -> Result<Socket> {
        self.checked_session(kind, self.native_installation.as_deref())
            .await
    }
    async fn checked_session(
        &self,
        kind: wire::SessionKind,
        installation: Option<&str>,
    ) -> Result<Socket> {
        self.checked_session_with_background_support(kind, installation)
            .await
            .map(|(socket, _, _, _)| socket)
    }

    async fn checked_session_with_background_support(
        &self,
        kind: wire::SessionKind,
        installation: Option<&str>,
    ) -> Result<(Socket, bool, bool, bool)> {
        if kind == wire::SessionKind::TerminalConversation {
            return Err(crate::cluster::unavailable());
        }
        if !self._lease.valid() {
            crate::cluster::diagnostic("reservation", "open", "lease_invalid");
            return Err(crate::cluster::unavailable());
        }
        if let Some(cluster) = &self.cluster {
            let owner = cluster
                .owner(&self.host_id)
                .await
                .inspect_err(|_| {
                    crate::cluster::diagnostic(
                        cluster.transport_name(),
                        "open",
                        "ownership_lookup_failed",
                    );
                })?
                .ok_or_else(|| {
                    crate::cluster::diagnostic(cluster.transport_name(), "open", "owner_missing");
                    offline(&self.name)
                })?;
            let requires_installation =
                installation.is_some() || kind == wire::SessionKind::AgentWorktree;
            if crate::members::ownership::is_machine(
                &self.db,
                self.host_id.parse().map_err(|_| unsupported())?,
            )
            .await?
            {
                let unavailable: fn() -> ApiError = if requires_installation {
                    unsupported
                } else {
                    crate::cluster::unavailable
                };
                let info = owner.info.as_ref().ok_or_else(unavailable)?;
                self.check_host(info.registration(), Some(&owner.fence), unavailable)
                    .await?;
            }
            if requires_installation {
                self.check_owner(&owner, installation).await?;
            }
            self.note_process_timezone(
                kind,
                owner
                    .info
                    .as_ref()
                    .is_some_and(|info| info.supports_process_timezone),
            );
            let id = cluster.session_id(secret);
            require_resource_policy(
                kind,
                owner
                    .info
                    .as_ref()
                    .is_some_and(|info| info.supports_resource_policy),
            )?;
            let route = crate::cluster::SessionRoute {
                host: self.host_id.clone(),
                owner: owner.clone(),
            };
            // A preview connection can stay open for hours.
            let lease = (kind != wire::SessionKind::Forward).then(|| self._lease.clone());
            let pending = cluster.new_session(&id, &route, lease).await?;
            let _: Value = cluster
                .rpc(
                    &owner.node,
                    &crate::cluster::Request::Open {
                        host: self.host_id.clone(),
                        fence: owner.fence.clone(),
                        installation_id: installation.map(str::to_owned),
                        require_recycle: self.require_recycle,
                        session: id.clone(),
                        kind,
                        resource_policy: Some(self.policy.clone()),
                        timezone: self.timezone.clone(),
                    },
                )
                .await
                .inspect_err(|_| {
                    crate::cluster::diagnostic(
                        cluster.transport_name(),
                        "open",
                        "owner_rpc_failed",
                    );
                })?;
            let socket = cluster.wait_session(&id, pending).await.inspect_err(|_| {
                crate::cluster::diagnostic(cluster.transport_name(), "wait", "session_not_ready");
            })?;
            if installation.is_some() {
                let current = cluster
                    .owner(&self.host_id)
                    .await?
                    .ok_or_else(unsupported)?;
                if current.fence != owner.fence {
                    return Err(unsupported());
                }
                self.check_owner(&current, installation).await?;
            }
            return Ok((
                socket,
                owner
                    .info
                    .as_ref()
                    .is_some_and(|info| info.supports_claude_background),
                owner
                    .info
                    .as_ref()
                    .is_some_and(|info| info.supports_agent_live_output),
                owner
                    .info
                    .is_some_and(|info| info.supports_agent_codex_goal),
            ));
        }
        let registration = live()
            .get(&self.host_id)
            .cloned()
            .ok_or_else(|| offline(&self.name))?;
        check_registration(
            &registration,
            kind,
            installation,
            None,
            self.require_recycle,
        )?;
        if installation.is_some() {
            self.check_host(&registration.key_hash, None, unsupported)
                .await?;
        }
        if kind == wire::SessionKind::Monitor && !registration.supports_monitor {
            return Err(ApiError::localized(
                StatusCode::CONFLICT,
                crate::i18n::Message::new("runner.monitorUpgrade"),
            ));
        }
        if kind == wire::SessionKind::Agent && !registration.supports_agent {
            return Err(ApiError::localized(
                StatusCode::CONFLICT,
                crate::i18n::Message::new("runner.agentUpgrade"),
            ));
        }
        self.note_process_timezone(kind, registration.supports_process_timezone);
        require_resource_policy(kind, registration.supports_resource_policy)?;
        if kind == wire::SessionKind::AgentProbe && !registration.supports_agent_probe {
            return Err(ApiError::localized(
                StatusCode::CONFLICT,
                crate::i18n::Message::new("agents.probeUnsupported"),
            ));
        }
        if kind == wire::SessionKind::Forward && !registration.supports_forward {
            return Err(forward_unsupported());
        }
        let id = secret();
        let (socket, dialled) = oneshot::channel();
        pending().insert(
            id.clone(),
            Pending {
                terminal: false,
                host_id: self.host_id.clone(),
                socket,
            },
        );
        let _pending = PendingSession(id.clone());
        let asked = registration
            .control
            .send(wire::Control::OpenSession {
                resource_policy: Some(self.policy.clone()),
                session: id.clone(),
                kind,
            })
            .await;
        if asked.is_err() {
            crate::cluster::diagnostic("websocket", "open", "control_channel_closed");
            return Err(offline(&self.name));
        }
        match tokio::time::timeout(DIAL_TIMEOUT, dialled).await {
            Ok(Ok(Ok(socket))) => {
                if installation.is_some() {
                    self.check_local(&registration, kind, installation).await?;
                }
                Ok((
                    socket,
                    registration.supports_claude_background,
                    registration.supports_agent_live_output,
                    registration.supports_agent_codex_goal,
                ))
            }
            Ok(Ok(Err(error))) => {
                crate::cluster::diagnostic("websocket", "wait", "session_rejected");
                Err(error)
            }
            // Dropped sender or timeout: either way nothing will arrive.
            Ok(Err(_)) | Err(_) => {
                crate::cluster::diagnostic("websocket", "wait", "session_not_ready");
                Err(offline(&self.name))
            }
        }
    }

    /// Opens a session, sends one request and returns its first answer, with
    /// the socket in case the answer is a header followed by bytes.
    async fn ask(
        &self,
        kind: wire::SessionKind,
        request: wire::Session,
        within: Duration,
    ) -> Result<(wire::Session, Socket)> {
        let mut socket = self.session(kind).await?;
        send_frame(&mut socket, &request).await?;
        let answer = if within.is_zero() {
            next_frame(&mut socket).await?
        } else {
            tokio::time::timeout(within, next_frame(&mut socket))
                .await
                .map_err(|_| timed_out())??
        };
        if let wire::Session::Failed { error } = answer {
            return Err(remote_failed(error));
        }
        Ok((answer, socket))
    }
}

#[async_trait::async_trait]
impl HostChannel for RunnerChannel {
    fn set_timezone(&mut self, timezone: Option<String>) -> Result<()> {
        self.timezone = timezone;
        Ok(())
    }

    async fn agent(
        &self,
        mut request: wire::agent::Request,
        reconnect: bool,
        events: tokio::sync::mpsc::Sender<wire::agent::Event>,
        mut inputs: tokio::sync::mpsc::Receiver<wire::agent::Input>,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        let recoverable = if !reconnect {
            false
        } else if let Some(cluster) = &self.cluster {
            cluster
                .owner(&self.host_id)
                .await?
                .and_then(|owner| owner.info)
                .is_some_and(|info| info.supports_agent_reconnect)
        } else {
            live()
                .get(&self.host_id)
                .is_some_and(|registration| registration.supports_agent_reconnect)
        };
        // Carry the same requirement into every recoverable attach. An
        // outstanding execution prevents a concurrent move of this tree.
        let managed;
        let channel = if let Some(execution) = &request.execution {
            if execution.host_id != self.host_id
                || execution.workspace_id != self.workspace.to_string()
            {
                return Err(unsupported());
            }
            let tree_id = execution
                .tree
                .worktree_id
                .parse::<i64>()
                .map_err(|_| unsupported())?;
            managed = Self {
                require_recycle: crate::conversations::requires_recycle(&self.db, tree_id).await?,
                ..self.clone()
            };
            &managed
        } else {
            self
        };
        if recoverable {
            return channel
                .recoverable_agent(request, events, inputs, cancel)
                .await;
        }
        let (
            mut socket,
            supports_claude_background,
            supports_agent_live_output,
            supports_agent_codex_goal,
        ) = channel
            .checked_session_with_background_support(
                wire::SessionKind::Agent,
                request
                    .execution
                    .as_ref()
                    .map(|e| e.installation_id.as_str()),
            )
            .await?;
        negotiate_agent_features(
            &mut request,
            supports_agent_live_output,
            supports_agent_codex_goal,
        );
        if !supports_claude_background {
            request.claude_background = None;
        }
        let within = request
            .resource_policy
            .as_ref()
            .and_then(|policy| policy.task_timeout_seconds);
        let deadline =
            tokio::time::sleep(Duration::from_secs(within.unwrap_or(0).saturating_add(85)));
        tokio::pin!(deadline);
        send_frame(&mut socket, &wire::Session::AgentStart { request }).await?;
        let mut stopping = false;
        loop {
            if *cancel.borrow() && !stopping {
                send_frame(
                    &mut socket,
                    &wire::Session::AgentInput {
                        input: wire::agent::Input::Cancel,
                    },
                )
                .await?;
                stopping = true;
            }
            tokio::select! {
                _ = cancel.changed(), if !stopping => {
                    send_frame(&mut socket, &wire::Session::AgentInput { input: wire::agent::Input::Cancel }).await?;
                    stopping = true;
                }
                input = inputs.recv(), if !stopping => match input {
                    Some(input) => send_frame(&mut socket, &wire::Session::AgentInput { input }).await?,
                    None => { send_frame(&mut socket, &wire::Session::AgentInput { input: wire::agent::Input::Cancel }).await?; stopping = true; }
                },
                _ = &mut deadline, if within.is_some() => return Err(ApiError::localized(StatusCode::GATEWAY_TIMEOUT, crate::i18n::Message::new("runner.cleanupTimeout"))),
                frame = next_frame(&mut socket) => match frame? {
                    wire::Session::AgentEvent { event } => {
                        let finished = matches!(event, wire::agent::Event::Finished { .. });
                        // Backpressure must never strand an owned remote process.
                        tokio::select! {
                            sent = events.send(event) => if sent.is_err() { return Err(runner_extra("runner.eventDeliveryFailed")); },
                            _ = cancel.changed(), if !stopping => {
                                send_frame(&mut socket, &wire::Session::AgentInput { input: wire::agent::Input::Cancel }).await?;
                                stopping = true;
                            }
                        }
                        if finished { return Ok(()); }
                    }
                    wire::Session::Failed { error } => return Err(remote_failed(error)),
                    _ => return Err(garbled()),
                }
            }
        }
    }
    async fn agent_probe(
        &self,
        runtime: wire::agent::Runtime,
        cwd: &str,
        binding: Option<&wire::agent::Binding>,
    ) -> Result<wire::agent::Probe> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::AgentProbe,
                wire::Session::AgentProbe {
                    runtime,
                    cwd: cwd.into(),
                    workspace: None,
                    binding: binding.cloned(),
                },
                Duration::from_secs(35),
            )
            .await?;
        match answer {
            wire::Session::AgentProbeResult { status } => Ok(status),
            _ => Err(garbled()),
        }
    }
    async fn native_sessions(
        &self,
        runtime: wire::agent::Runtime,
        limit: u32,
    ) -> Result<Vec<wire::agent::NativeSession>> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::NativeSessions,
                wire::Session::NativeSessions { runtime, limit },
                Duration::from_secs(35),
            )
            .await?;
        match answer {
            wire::Session::NativeSessionsResult { sessions } => Ok(sessions),
            _ => Err(garbled()),
        }
    }
    async fn native_transcript(
        &self,
        runtime: wire::agent::Runtime,
        session_id: &str,
    ) -> Result<wire::agent::NativeTranscript> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::NativeSessions,
                wire::Session::NativeTranscript {
                    runtime,
                    session_id: session_id.into(),
                },
                Duration::from_secs(35),
            )
            .await?;
        match answer {
            wire::Session::NativeTranscriptResult { transcript } => Ok(transcript),
            _ => Err(garbled()),
        }
    }
    async fn forward(&self, address: &str, port: u16) -> Result<crate::cluster::Socket> {
        // The runner tries IPv4 then IPv6 loopback, five seconds each; a
        // private-network target is resolved and checked on the runner.
        let (answer, socket) = self
            .ask(
                wire::SessionKind::Forward,
                wire::Session::ForwardStart {
                    port,
                    host: address.to_owned(),
                },
                Duration::from_secs(15),
            )
            .await?;
        match answer {
            wire::Session::ForwardReady => Ok(socket),
            _ => Err(garbled()),
        }
    }
    async fn agent_workspace(
        &self,
        runtime: wire::agent::Runtime,
        key: &str,
    ) -> Result<wire::agent::Probe> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::AgentProbe,
                wire::Session::AgentProbe {
                    runtime,
                    cwd: String::new(),
                    workspace: Some(key.into()),
                    binding: None,
                },
                Duration::from_secs(360),
            )
            .await?;
        match answer {
            wire::Session::AgentProbeResult { status } => Ok(status),
            _ => Err(garbled()),
        }
    }
    async fn monitor(&self) -> Result<wire::HostMonitor> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::Monitor,
                wire::Session::Monitor,
                Duration::from_secs(15),
            )
            .await?;
        match answer {
            wire::Session::MonitorResult { metrics } => Ok(metrics),
            _ => Err(garbled()),
        }
    }
    async fn exec(&self, command: &str, timeout: Duration) -> Result<Output> {
        let seconds = timeout.as_secs();
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::Exec,
                wire::Session::ExecStart {
                    timezone: self.timezone.clone(),
                    command: command.to_owned(),
                    timeout_seconds: seconds,
                },
                // The runner enforces the timeout; this is the backstop for a
                // runner that dies holding the command.
                if timeout.is_zero() {
                    Duration::ZERO
                } else {
                    timeout + REQUEST_TIMEOUT
                },
            )
            .await?;
        match answer {
            wire::Session::ExecDone {
                code,
                stdout,
                stderr,
            } => Ok(Output {
                code,
                stdout,
                stderr,
            }),
            _ => Err(garbled()),
        }
    }

    async fn exec_stream(
        &self,
        command: &str,
        timeout: Duration,
        output: tokio::sync::mpsc::Sender<(String, Vec<u8>)>,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<i32> {
        let mut socket = self.session(wire::SessionKind::Exec).await?;
        send_frame(
            &mut socket,
            &wire::Session::ExecStreamStart {
                timezone: self.timezone.clone(),
                command: command.into(),
                timeout_seconds: timeout.as_secs(),
            },
        )
        .await?;
        let deadline = tokio::time::sleep(timeout + Duration::from_secs(85));
        tokio::pin!(deadline);
        let mut stopping = false;
        loop {
            if *cancel.borrow() && !stopping {
                send_frame(&mut socket, &wire::Session::ExecCancel).await?;
                stopping = true;
            }
            tokio::select! {
                _ = cancel.changed(), if !stopping => {
                    send_frame(&mut socket, &wire::Session::ExecCancel).await?;
                    stopping = true;
                }
                _ = &mut deadline, if !timeout.is_zero() => {
                    let _ = socket.send(Message::Close(None)).await;
                    return Err(ApiError::localized(StatusCode::GATEWAY_TIMEOUT, crate::i18n::Message::new("runner.cleanupTimeout")));
                }
                frame = next_frame(&mut socket) => match frame? {
                    wire::Session::ExecOutput {stream, data} => {
                        if !["stdout", "stderr"].contains(&stream.as_str()) || data.len() > 65536 {return Err(garbled());}
                        if !stopping {
                            let should_stop = tokio::select! {
                                sent = output.send((stream, data)) => sent.is_err(),
                                _ = cancel.changed() => true,
                                _ = &mut deadline, if !timeout.is_zero() => return Err(ApiError::localized(StatusCode::GATEWAY_TIMEOUT, crate::i18n::Message::new("runner.cleanupTimeout"))),
                            };
                            if should_stop {
                                send_frame(&mut socket, &wire::Session::ExecCancel).await?;
                                stopping = true;
                            }
                        }
                    }
                    wire::Session::ExecExit {code} => return Ok(code),
                    wire::Session::Failed {error} => return Err(remote_failed(error)),
                    _ => return Err(garbled()),
                }
            }
        }
    }

    async fn open_pty(&self, size: PtySize) -> Result<Box<dyn Pty>> {
        let size = size.sane();
        let mut socket = self.session(wire::SessionKind::Terminal).await?;
        send_frame(
            &mut socket,
            &wire::Session::TerminalStart {
                timezone: self.timezone.clone(),
                cols: size.cols,
                rows: size.rows,
            },
        )
        .await?;
        // One task owns the socket and the two directions meet it through
        // channels: `Pty::read` is selected over in `remote::pump`, and an
        // mpsc receiver is cancel-safe where a half-read frame would not be.
        let (output, from_host) = mpsc::channel(32);
        let (to_host, input) = mpsc::channel(32);
        let lease = self._lease.clone();
        tokio::spawn(async move {
            let _lease = lease;
            pump_pty(socket, output, input).await;
        });
        Ok(Box::new(RunnerPty {
            output: from_host,
            input: to_host,
        }))
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<DirEntry>> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::Files,
                wire::Session::ListDir {
                    path: path.to_owned(),
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        match answer {
            wire::Session::DirEntries { entries } => Ok(entries
                .into_iter()
                .map(|entry| DirEntry {
                    name: entry.name,
                    kind: entry.kind,
                    size: entry.size,
                    mode: entry.mode,
                    modified_at: entry.modified_at,
                })
                .collect()),
            _ => Err(garbled()),
        }
    }

    async fn create_file(&self, path: &str) -> Result<()> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::Files,
                wire::Session::CreateFile {
                    path: path.to_owned(),
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        match answer {
            wire::Session::Done => Ok(()),
            _ => Err(garbled()),
        }
    }

    async fn create_dir(&self, path: &str) -> Result<()> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::Files,
                wire::Session::CreateDir {
                    path: path.to_owned(),
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        match answer {
            wire::Session::Done => Ok(()),
            _ => Err(garbled()),
        }
    }

    async fn read_file(&self, path: &str) -> Result<(FileMeta, ByteStream)> {
        let (answer, socket) = self
            .ask(
                wire::SessionKind::Download,
                wire::Session::ReadFile {
                    path: path.to_owned(),
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        let wire::Session::FileMeta {
            size,
            mode,
            modified_at,
        } = answer
        else {
            return Err(garbled());
        };
        // One frame at a time: the server's memory stays at one chunk no
        // matter how large the file is.
        let stream =
            futures::stream::unfold(Some((socket, self._lease.clone())), |state| async move {
                let (mut socket, lease) = state?;
                loop {
                    match socket.recv().await {
                        Some(Ok(Message::Binary(bytes))) => {
                            return Some((Ok(bytes), Some((socket, lease))));
                        }
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<wire::Session>(&text) {
                                Ok(wire::Session::Eof) => return None,
                                Ok(wire::Session::Failed { error }) => {
                                    return Some((Err(remote_failed(error)), None));
                                }
                                _ => continue,
                            }
                        }
                        Some(Ok(_)) => continue,
                        // Closing without `Eof` means a truncated file. Reporting
                        // it as an error is the difference between a failed
                        // download and a silently short one.
                        Some(Err(_)) | None => {
                            return Some((
                                Err(ApiError::localized(
                                    StatusCode::BAD_GATEWAY,
                                    crate::i18n::Message::new("runner.downloadClosed"),
                                )),
                                None,
                            ));
                        }
                    }
                }
            });
        Ok((
            FileMeta {
                size,
                mode,
                modified_at,
            },
            Box::pin(stream),
        ))
    }

    async fn write_file(&self, path: &str, mode: u32, mut body: ByteStream) -> Result<()> {
        let mut socket = self.session(wire::SessionKind::Upload).await?;
        send_frame(
            &mut socket,
            &wire::Session::WriteFile {
                path: path.to_owned(),
                mode,
            },
        )
        .await?;
        while let Some(chunk) = body.next().await {
            let mut chunk = chunk?;
            while !chunk.is_empty() {
                // Awaiting each send is the backpressure: the uploader cannot
                // run ahead of the host, so nothing queues up here.
                let piece = chunk.split_to(chunk.len().min(CHUNK));
                socket
                    .send(Message::Binary(piece))
                    .await
                    .map_err(remote_failed)?;
            }
        }
        send_frame(&mut socket, &wire::Session::Eof).await?;
        match tokio::time::timeout(REQUEST_TIMEOUT, next_frame(&mut socket))
            .await
            .map_err(|_| timed_out())??
        {
            wire::Session::Done => Ok(()),
            wire::Session::Failed { error } => Err(remote_failed(error)),
            _ => Err(garbled()),
        }
    }

    async fn delete_file(&self, path: &str) -> Result<()> {
        let (answer, _socket) = self
            .ask(
                wire::SessionKind::Files,
                wire::Session::DeleteFile {
                    path: path.to_owned(),
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        match answer {
            wire::Session::Done => Ok(()),
            _ => Err(garbled()),
        }
    }
}

// ------------------------------------------------------------------ 终端

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_server_that_just_started_waits_for_a_runner() {
        let now = std::time::Instant::now();
        assert!(starting(Some(now)));
        assert!(!starting(Some(now - RECONNECTING)));
        assert!(!starting(None));
    }

    #[tokio::test]
    async fn only_a_host_heard_from_lately_is_expected_back() {
        use crate::entities::hosts;
        use sea_orm::{ActiveValue::Set, EntityTrait};
        let (_dir, s) = crate::agents::tests::setup().await;
        let now = crate::db::now();
        for (id, seen, expected) in [
            (71, 0, false),
            (72, now - RECENTLY - 1, false),
            (73, now - 5_000, true),
        ] {
            hosts::Entity::insert(hosts::ActiveModel {
                id: Set(id),
                workspace_id: Set(1),
                name: Set(format!("host-{id}")),
                connection: Set("runner".into()),
                seen_at: Set(seen),
                created_at: Set(0),
                updated_at: Set(0),
                ..Default::default()
            })
            .exec(&s.db)
            .await
            .unwrap();
            let host = Host {
                id: id.into(),
                workspace_id: 1.into(),
                credential_id: 0.into(),
                name: String::new(),
                address: String::new(),
                port: 0,
                username: String::new(),
                connection: "runner".into(),
                host_key: String::new(),
            };
            assert_eq!(seen_recently(&s, &host).await.unwrap(), expected, "{id}");
        }
    }

    #[tokio::test]
    async fn legacy_runner_refuses_agent_before_opening_local_or_cluster_session() {
        let host = uuid::Uuid::new_v4().to_string();
        let (control, mut commands) = mpsc::channel(4);
        let (disconnect, _) = watch::channel(false);
        live().insert(
            host.clone(),
            Arc::new(Live {
                terminal: Default::default(),
                owner: None,
                owner_revision: Default::default(),
                key_hash: String::new(),
                control,
                disconnect,
                managed: false,
                installation_scope: None,
                supports_monitor: true,
                supports_agent: false,
                supports_agent_probe: false,
                supports_forward: false,
                supports_timezone: false,
                supports_process_timezone: false,
                supports_resource_policy: false,
                version: "legacy".into(),
                ready: std::sync::atomic::AtomicBool::new(true),
                failed_version: Mutex::new(None),
                failed_reason: Mutex::new(None),
                update_error: Mutex::new(None),
                supports_agent_steer: false,
                supports_native_questions: false,
                supports_claude_background: false,
                supports_agent_live_output: false,
                supports_agent_codex_goal: false,
                supports_agent_worktree: false,
                supports_agent_worktree_recycle: false,
                supports_agent_worktree_evidence: false,
                supports_agent_worktree_result_diff: false,
                supports_agent_worktree_status: false,
                supports_agent_worktree_index: false,
                supports_agent_worktree_search: false,
                installation_id: None,
                supports_agent_reconnect: false,
                supports_native_sessions: false,
            }),
        );
        let channel = RunnerChannel {
            db: Default::default(),
            workspace: 1_i64.into(),
            require_recycle: false,
            native_installation: None,
            policy: Default::default(),
            _lease: crate::hosts::runner::reservations::lease(&host).await,
            cluster: None,
            host_id: host.clone(),
            timezone: None,
            name: "fixture".into(),
        };
        let local = channel
            .session(wire::SessionKind::Agent)
            .await
            .err()
            .expect("legacy local runner must refuse Agent");
        assert!(
            channel
                .checked_session(wire::SessionKind::AgentWorktree, Some("unnegotiated"))
                .await
                .is_err()
        );
        assert!(
            channel
                .checked_session(wire::SessionKind::Agent, Some("unnegotiated"))
                .await
                .is_err()
        );
        assert!(
            cluster_open(
                &host,
                "unused",
                wire::SessionKind::AgentWorktree,
                None,
                None,
                Some("unnegotiated"),
                None,
                false
            )
            .await
            .is_err()
        );
        let remote = cluster_open(
            &host,
            "unused",
            wire::SessionKind::Agent,
            None,
            None,
            None,
            None,
            false,
        )
        .await
        .unwrap_err();
        assert!(
            commands.try_recv().is_err(),
            "unsupported work must never be dispatched"
        );
        live().remove(&host);
        for error in [local, remote] {
            assert_eq!(error.0, StatusCode::CONFLICT);
            for locale in crate::i18n::Locale::ALL {
                assert_eq!(
                    error.render(locale),
                    crate::i18n::render(locale, &crate::i18n::Message::new("runner.agentUpgrade"))
                );
            }
        }
    }

    #[test]
    fn result_diff_old_runner_is_refused_before_dispatch() {
        let old: crate::cluster::RunnerInfo = serde_json::from_value(json!({
            "supports_agent_worktree":true, "supports_agent_worktree_evidence":true,
            "managed":false, "ready":true, "version":"legacy"
        }))
        .unwrap();
        let capability = old.worktree.supports_agent_worktree_result_diff;
        assert!(!capability);
        assert!(
            json!(old)
                .get("supports_agent_worktree_result_diff")
                .is_none()
        );
        assert!(diff_evidence(false, capability, true).unwrap());
        let error = diff_evidence(true, capability, true).unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        let message = error.2.unwrap();
        assert_eq!(message.key, "conversationExecution.resultDiffUpgrade");
        let translations: std::collections::HashSet<_> = crate::i18n::Locale::ALL
            .map(|locale| crate::i18n::render(locale, &message))
            .into_iter()
            .collect();
        assert_eq!(translations.len(), 6);
        assert!(translations.contains("Update the Runner to view the result diff."));
        assert!(!diff_evidence(true, true, true).unwrap());
    }

    #[test]
    fn r10_cluster_recycle_requires_a_ready_capable_owner() {
        let mut info: crate::cluster::RunnerInfo = serde_json::from_value(json!({
            "supports_agent_worktree":true, "supports_agent":true, "supports_resource_policy":true,
            "managed":false, "ready":true, "version":"fixture"
        }))
        .unwrap();
        assert!(remote_supported(&info, false));
        assert!(!remote_supported(&info, true));
        info.worktree.supports_agent_worktree_recycle = true;
        assert!(remote_supported(&info, true));
        info.ready = false;
        assert!(!remote_supported(&info, true));
        info.ready = true;
        info.worktree.supports_agent_worktree = false;
        assert!(!remote_supported(&info, true));
    }

    #[tokio::test]
    async fn r10_recycle_checks_negotiation_and_fence_before_dispatch() {
        let host = secret();
        let installation = uuid::Uuid::new_v4().to_string();
        let (control, mut commands) = mpsc::channel(2);
        let (disconnect, _rx) = watch::channel(false);
        let mut reg = Live {
            terminal: Default::default(),
            owner: None,
            owner_revision: Default::default(),
            key_hash: secret(),
            control,
            disconnect,
            managed: false,
            installation_scope: None,
            supports_monitor: false,
            supports_agent: true,
            supports_agent_probe: false,
            supports_forward: false,
            supports_timezone: false,
            supports_process_timezone: false,
            supports_resource_policy: true,
            supports_agent_steer: false,
            supports_native_questions: false,
            supports_claude_background: false,
            supports_agent_live_output: false,
            supports_agent_codex_goal: false,
            supports_agent_reconnect: true,
            supports_native_sessions: false,
            supports_agent_worktree: true,
            supports_agent_worktree_recycle: false,
            supports_agent_worktree_evidence: false,
            supports_agent_worktree_result_diff: false,
            supports_agent_worktree_status: false,
            supports_agent_worktree_index: false,
            supports_agent_worktree_search: false,
            installation_id: Some(installation.clone()),
            version: "fixture".into(),
            ready: true.into(),
            failed_version: Mutex::new(None),
            failed_reason: Mutex::new(None),
            update_error: Mutex::new(None),
        };
        reg.supports_agent_worktree = false;
        let owner = crate::cluster::Owner {
            node: "n".into(),
            fence: "f".into(),
            workspace: 1.into(),
            info: Some(reg.cluster_info()),
        };
        let mut ordinary = json!(owner);
        let info = ordinary["info"].as_object_mut().unwrap();
        assert_eq!(info["runner_registration"], reg.key_hash);
        assert!(info.get("registration").is_none());
        assert!(info.get("supports_agent_worktree").is_none());
        assert!(info.get("installation_id").is_none());

        let current: crate::cluster::Owner = serde_json::from_value(ordinary.clone()).unwrap();
        let current = current.info.unwrap();
        assert_eq!(current.registration(), reg.key_hash);
        assert!(!remote_supported(&current, false));
        check_registration(&reg, wire::SessionKind::Exec, None, None, false).unwrap();

        ordinary["info"]
            .as_object_mut()
            .unwrap()
            .remove("runner_registration");
        let legacy: crate::cluster::Owner = serde_json::from_value(ordinary.clone()).unwrap();
        assert!(legacy.info.as_ref().unwrap().registration().is_empty());
        assert_eq!(json!(legacy), ordinary);

        reg.supports_agent_worktree = true;
        let negotiated = json!(reg.cluster_info());
        assert_eq!(negotiated["registration"], reg.key_hash);
        assert!(negotiated.get("runner_registration").is_none());
        assert_eq!(negotiated["installation_id"], installation);
        assert_eq!(negotiated["supports_agent_worktree"], true);
        assert_eq!(negotiated["supports_agent"], true);
        assert!(negotiated.get("supports_agent_worktree_recycle").is_none());
        assert!(negotiated.get("supports_agent_worktree_evidence").is_none());
        reg.supports_agent_worktree_evidence = true;
        assert_eq!(
            json!(reg.cluster_info())["supports_agent_worktree_evidence"],
            true
        );
        let kind = wire::SessionKind::AgentWorktree;
        check_registration(&reg, kind, Some(&installation), None, false).unwrap();
        assert!(check_registration(&reg, kind, Some(&installation), None, true).is_err());
        assert!(
            check_registration(
                &reg,
                wire::SessionKind::Agent,
                Some(&installation),
                None,
                true
            )
            .is_err()
        );
        reg.supports_agent_worktree_recycle = true;
        let native = wire::SessionKind::NativeSessions;
        assert!(check_registration(&reg, native, Some(&installation), None, true).is_err());
        reg.supports_native_sessions = true;
        assert!(check_registration(&reg, native, Some("other"), None, true).is_err());
        check_registration(&reg, native, Some(&installation), None, true).unwrap();
        reg.supports_agent_worktree = false;
        assert!(check_registration(&reg, kind, Some(&installation), None, true).is_err());
        reg.supports_agent_worktree = true;
        check_registration(&reg, kind, Some(&installation), None, true).unwrap();
        reg.supports_resource_policy = false;
        assert!(check_registration(&reg, kind, Some(&installation), None, true).is_err());
        reg.supports_resource_policy = true;
        reg.owner = Some(crate::cluster::Owner {
            node: "node".into(),
            fence: "current".into(),
            workspace: 1_i64.into(),
            info: None,
        });
        live().insert(host.clone(), Arc::new(reg));
        for (id, fence) in [(&installation[..], "stale"), ("other", "current")] {
            assert!(
                cluster_open(
                    &host,
                    "test",
                    kind,
                    Some(Default::default()),
                    None,
                    Some(id),
                    Some(fence),
                    true
                )
                .await
                .is_err()
            );
        }
        assert!(commands.try_recv().is_err());
        cluster_open(
            &host,
            "test",
            kind,
            Some(Default::default()),
            None,
            Some(&installation),
            Some("current"),
            true,
        )
        .await
        .unwrap();
        assert!(matches!(
            commands.try_recv(),
            Ok(wire::Control::OpenSession {
                kind: wire::SessionKind::AgentWorktree,
                ..
            })
        ));
        live().remove(&host);
    }

    #[tokio::test]
    async fn legacy_runner_monitor_does_not_send_an_unknown_session_kind() {
        let host_id = "legacy-monitor-fixture";
        let (control, mut receiver) = mpsc::channel(1);
        let (disconnect, _) = watch::channel(false);
        live().insert(
            host_id.into(),
            Arc::new(Live {
                terminal: Default::default(),
                owner: None,
                owner_revision: Default::default(),
                key_hash: String::new(),
                control,
                disconnect,
                managed: false,
                installation_scope: None,
                supports_monitor: false,
                supports_agent: false,
                supports_agent_probe: false,
                supports_forward: false,
                supports_timezone: false,
                supports_process_timezone: false,
                supports_resource_policy: false,
                version: "0.1.0-alpha.13".into(),
                ready: std::sync::atomic::AtomicBool::new(true),
                failed_version: Mutex::new(None),
                failed_reason: Mutex::new(None),
                update_error: Mutex::new(None),
                supports_agent_steer: false,
                supports_native_questions: false,
                supports_claude_background: false,
                supports_agent_live_output: false,
                supports_agent_codex_goal: false,
                supports_agent_worktree: false,
                supports_agent_worktree_recycle: false,
                supports_agent_worktree_evidence: false,
                supports_agent_worktree_result_diff: false,
                supports_agent_worktree_status: false,
                supports_agent_worktree_index: false,
                supports_agent_worktree_search: false,
                installation_id: None,
                supports_agent_reconnect: false,
                supports_native_sessions: false,
            }),
        );
        let channel = RunnerChannel {
            db: Default::default(),
            workspace: 1_i64.into(),
            require_recycle: false,
            native_installation: None,
            policy: Default::default(),
            _lease: crate::hosts::runner::reservations::lease(host_id).await,
            cluster: None,
            host_id: host_id.into(),
            timezone: None,
            name: "旧版主机".into(),
        };
        let error = channel.monitor().await.unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert!(
            error
                .render(crate::i18n::Locale::ZhCn)
                .contains("升级 ferry-runner")
        );
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        live().remove(host_id);
    }
}

fn unsupported() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        crate::i18n::Message::new("conversationExecution.unsupported"),
    )
}
fn check_registration(
    live: &Live,
    kind: wire::SessionKind,
    installation: Option<&str>,
    fence: Option<&str>,
    require_recycle: bool,
) -> Result<()> {
    if !require_recycle && installation.is_none() && kind != wire::SessionKind::AgentWorktree {
        return Ok(());
    }
    if !live.ready.load(std::sync::atomic::Ordering::Acquire)
        || !live.supports_agent
        || !live.supports_agent_worktree
        || (kind == wire::SessionKind::NativeSessions && !live.supports_native_sessions)
        || (require_recycle && !live.supports_agent_worktree_recycle)
        || !live.supports_resource_policy
        || installation.is_none()
        || installation != live.installation_id.as_deref()
        || fence != live.owner.as_ref().map(|o| o.fence.as_str())
    {
        return Err(unsupported());
    }
    Ok(())
}

fn remote_supported(info: &crate::cluster::RunnerInfo, require_recycle: bool) -> bool {
    info.ready
        && info.worktree.supports_agent_worktree
        && info.worktree.supports_agent
        && info.supports_resource_policy
        && (!require_recycle || info.worktree.supports_agent_worktree_recycle)
}

pub(crate) async fn worktree_installation(s: &AppState, host: &hosts::Model) -> Result<String> {
    installation(s, host, false).await
}

pub(crate) async fn recycle_installation(s: &AppState, host: &hosts::Model) -> Result<String> {
    installation(s, host, true).await
}

async fn installation(s: &AppState, host: &hosts::Model, require_recycle: bool) -> Result<String> {
    if host.connection != "runner" || host.runner_key_hash.is_empty() {
        return Err(unsupported());
    }
    let id = host.id.to_string();
    let offline = || {
        ApiError::localized(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::i18n::Message::new("conversationExecution.failed"),
        )
    };
    let installation = if let Some(cluster) = &s.cluster {
        let owner = cluster.owner(&id).await?.ok_or_else(offline)?;
        let info = owner.info.ok_or_else(offline)?;
        if !info.ready {
            return Err(offline());
        }
        if owner.workspace != Id::from(host.workspace_id)
            || info.registration() != host.runner_key_hash
            || !remote_supported(&info, require_recycle)
        {
            return Err(unsupported());
        }
        info.worktree.installation_id
    } else {
        let reg = live().get(&id).cloned().ok_or_else(offline)?;
        if !reg.ready.load(std::sync::atomic::Ordering::Acquire) {
            return Err(offline());
        }
        check_registration(
            &reg,
            wire::SessionKind::AgentWorktree,
            reg.installation_id.as_deref(),
            None,
            require_recycle,
        )?;
        if reg.key_hash != host.runner_key_hash {
            return Err(unsupported());
        }
        reg.installation_id.clone()
    };
    installation
        .filter(|id| {
            uuid::Uuid::parse_str(id)
                .is_ok_and(|v| v.get_version_num() == 4 && v.to_string() == *id)
        })
        .ok_or_else(unsupported)
}

pub(crate) struct WorktreeChannel {
    installation: String,
    key_hash: String,
    socket: Socket,
    _channel: RunnerChannel,
    fence: Option<String>,
    registration: Option<Arc<Live>>,
}

fn diff_evidence(
    result_view: bool,
    result_supported: bool,
    evidence_supported: bool,
) -> Result<bool> {
    if result_view && !result_supported {
        return Err(result_diff_upgrade());
    }
    Ok(!result_view && evidence_supported)
}

impl WorktreeChannel {
    pub(crate) fn fence(&self) -> Option<&str> {
        self.fence.as_deref()
    }
    async fn current(&mut self) -> Result<(bool, bool, bool, bool, bool)> {
        let channel = &self._channel;
        let installation = Some(self.installation.as_str());
        if let Some(cluster) = &channel.cluster {
            let owner = cluster
                .owner(&channel.host_id)
                .await?
                .ok_or_else(unsupported)?;
            if self.fence.as_deref() != Some(owner.fence.as_str())
                || owner
                    .info
                    .as_ref()
                    .is_none_or(|i| i.registration() != self.key_hash)
            {
                return Err(unsupported());
            }
            channel.check_owner(&owner, installation).await?;
            let info = owner.info.ok_or_else(unsupported)?;
            Ok((
                info.worktree.supports_agent_worktree_evidence,
                info.worktree.supports_agent_worktree_search,
                info.worktree.supports_agent_worktree_result_diff,
                info.worktree.supports_agent_worktree_status,
                info.worktree.supports_agent_worktree_index,
            ))
        } else {
            let reg = self.registration.as_ref().ok_or_else(unsupported)?;
            channel
                .check_local(reg, wire::SessionKind::AgentWorktree, installation)
                .await?;
            Ok((
                reg.supports_agent_worktree_evidence,
                reg.supports_agent_worktree_search,
                reg.supports_agent_worktree_result_diff,
                reg.supports_agent_worktree_status,
                reg.supports_agent_worktree_index,
            ))
        }
    }
    pub(crate) async fn send(&mut self, mut frame: wire::Session) -> Result<()> {
        use wire::worktree::Request::*;
        let (
            evidence_supported,
            search_supported,
            result_diff_supported,
            status_supported,
            index_supported,
        ) = self.current().await?;
        match &mut frame {
            wire::Session::AgentWorktree(req) => {
                match req {
                    Probe { ref_search, .. } if !search_supported => *ref_search = None,
                    Diff {
                        evidence,
                        result_view,
                        status_fallback,
                        ..
                    } => {
                        *evidence =
                            diff_evidence(*result_view, result_diff_supported, evidence_supported)?;
                        *status_fallback &= status_supported && !*result_view;
                    }
                    OrphanEvidence { .. } if !evidence_supported => return Err(unsupported()),
                    IndexPreview { .. } | IndexUpdate { .. } if !index_supported => {
                        return Err(unsupported());
                    }
                    Inspect { original, .. } if original == "index_update" && !index_supported => {
                        return Err(unsupported());
                    }
                    Commit { index_token, .. }
                        if !evidence_supported
                            && index_token.starts_with(wire::worktree::EVIDENCE_INDEX_PREFIX) =>
                    {
                        return Err(unsupported());
                    }
                    _ => {}
                }
                let needs_recycle = match req {
                    Head { .. } | Recycle { .. } | Restore { .. } => true,
                    Inspect { original, .. } => match original.as_str() {
                        "restore" | "recycle" => true,
                        "create" | "commit" | "remove" | "turn" | "index_update" => false,
                        _ => return Err(unsupported()),
                    },
                    Remove {
                        recheck_only: false,
                        ..
                    } => return Err(unsupported()),
                    OrphanEvidence { .. } | IndexPreview { .. } | IndexUpdate { .. } => false,
                    Probe { .. } | Create { .. } | Diff { .. } | Commit { .. } | Remove { .. } => {
                        false
                    }
                };
                if needs_recycle && !self._channel.require_recycle {
                    return Err(unsupported());
                }
            }
            wire::Session::ExecutionPermit(permit)
                if permit.installation_id == self.installation => {}
            _ => return Err(unsupported()),
        }
        send_frame(&mut self.socket, &frame).await
    }
    pub(crate) async fn receive(&mut self) -> Result<wire::Session> {
        let frame = next_frame(&mut self.socket).await?;
        let (
            evidence_supported,
            search_supported,
            result_diff_supported,
            status_supported,
            index_supported,
        ) = self.current().await?;
        if !index_supported
            && matches!(&frame, wire::Session::AgentWorktreeResult(r)
                if r.path_token.is_some() || r.index_outcome.is_some())
        {
            return Err(unsupported());
        }
        if !status_supported
            && matches!(&frame, wire::Session::AgentWorktreeResult(r) if r.worktree_status.is_some())
        {
            return Err(unsupported());
        }
        if !result_diff_supported
            && matches!(&frame, wire::Session::AgentWorktreeResult(r) if r.result_diff.is_some())
        {
            return Err(result_diff_upgrade());
        }
        if !evidence_supported
            && matches!(&frame, wire::Session::AgentWorktreeResult(r)
                if r.staged_complete.is_some() || r.orphan_evidence.is_some())
        {
            return Err(unsupported());
        }
        if !search_supported
            && matches!(&frame, wire::Session::AgentWorktreeResult(r) if r.base_info.is_some())
        {
            return Err(unsupported());
        }
        Ok(frame)
    }
}
async fn protected_channel(
    s: &AppState,
    host: &hosts::Model,
    require_recycle: bool,
) -> Result<RunnerChannel> {
    let id = host.id.to_string();
    Ok(RunnerChannel {
        native_installation: None,
        db: s.db.clone(),
        workspace: host.workspace_id.into(),
        require_recycle,
        _lease: crate::hosts::runner::reservations::lease_with(s.cluster.as_ref(), &id).await?,
        policy: crate::accounts::resource_policy::load(&s.db).await?,
        cluster: s.cluster.clone(),
        host_id: id,
        timezone: crate::accounts::workspace::business_timezone(&s.db, host.workspace_id.into())
            .await?
            .map(|tz| tz.name().to_owned()),
        name: host.name.clone(),
    })
}

pub(crate) async fn native_channel(
    s: &AppState,
    host: &hosts::Model,
    origin: Option<&(String, bool)>,
) -> Result<Box<dyn HostChannel>> {
    let Some((expected, recycle)) = origin else {
        return crate::hosts::remote::open(s, &host.workspace_id.into(), &host.id.into()).await;
    };
    if installation(s, host, *recycle).await? != *expected {
        return Err(unsupported());
    }
    let mut channel = protected_channel(s, host, *recycle).await?;
    channel.native_installation = Some(expected.clone());
    if let Some(zone) = crate::hosts::channel::execution_timezone() {
        channel.set_timezone(zone)?;
    }
    Ok(Box::new(channel))
}
pub(crate) async fn worktree_channel(
    s: &AppState,
    host: &hosts::Model,
    installation: &str,
    require_recycle: bool,
) -> Result<WorktreeChannel> {
    if self::installation(s, host, require_recycle).await? != installation {
        return Err(unsupported());
    }
    let id = host.id.to_string();
    let (fence, registration) = if let Some(cluster) = &s.cluster {
        let owner = cluster.owner(&id).await?.ok_or_else(unsupported)?;
        if owner.workspace != Id::from(host.workspace_id)
            || owner.info.as_ref().is_none_or(|i| {
                i.registration() != host.runner_key_hash
                    || i.worktree.installation_id.as_deref() != Some(installation)
            })
        {
            return Err(unsupported());
        }
        (Some(owner.fence), None)
    } else {
        let registered = live().get(&id).cloned().ok_or_else(unsupported)?;
        if registered.key_hash != host.runner_key_hash {
            return Err(unsupported());
        }
        (None, Some(registered))
    };
    let channel = protected_channel(s, host, require_recycle).await?;
    let socket = channel
        .checked_session(wire::SessionKind::AgentWorktree, Some(installation))
        .await?;
    let mut connection = WorktreeChannel {
        installation: installation.to_owned(),
        key_hash: host.runner_key_hash.clone(),
        fence,
        registration,
        socket,
        _channel: channel,
    };
    connection.current().await?;
    Ok(connection)
}

/// The session may have moved to a different Runner since admission.
fn negotiate_agent_features(
    request: &mut ferry_protocol::agent::Request,
    supports_live_output: bool,
    supports_codex_goal: bool,
) {
    let disable_output = request.live_output && !supports_live_output;
    let disable_goal = request.codex_goal && !supports_codex_goal;
    if !disable_output && !disable_goal {
        return;
    }
    if disable_output {
        request.live_output = false;
        request.live_output_secrets.clear();
    }
    if disable_goal {
        request.codex_goal = false;
    }
    if request.execution.is_some() {
        let fingerprint = ferry_protocol::worktree::agent_fingerprint(request);
        if let Some(execution) = &mut request.execution {
            execution.fingerprint = fingerprint;
        }
    }
}

#[cfg(test)]
#[test]
fn e3_old_runner_does_not_receive_new_request_fields() {
    let old = serde_json::json!({
        "runtime": "codex", "binding": null, "prompt": "test", "cwd": "", "model": null,
        "native_session_id": null, "permission": "on_request", "timeout_seconds": 0
    });
    let request: ferry_protocol::agent::Request = serde_json::from_value(old).unwrap();
    assert!(!request.live_output);
    let mut upgraded = request.clone();
    upgraded.live_output = true;
    upgraded.live_output_secrets.0.push("/private".into());
    negotiate_agent_features(&mut upgraded, true, true);
    assert!(upgraded.live_output);
    negotiate_agent_features(&mut upgraded, false, false);
    assert_eq!(
        serde_json::to_value(upgraded).unwrap(),
        serde_json::to_value(request).unwrap()
    );
}
