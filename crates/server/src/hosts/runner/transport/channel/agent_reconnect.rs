use super::*;
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};
use wire::agent::{
    Event, Input, RECONNECT_GRACE, RECONNECT_IO_TIMEOUT, RECONNECT_PING, RECONNECT_STALE, Request,
};

impl RunnerChannel {
    pub(super) async fn recoverable_agent(
        &self,
        request: Request,
        events: mpsc::Sender<Event>,
        inputs: mpsc::Receiver<Input>,
        cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let within = request
            .resource_policy
            .as_ref()
            .and_then(|policy| policy.task_timeout_seconds);
        let execution = self.run_recoverable_agent(request, events, inputs, cancel);
        if let Some(seconds) = within {
            timeout(Duration::from_secs(seconds.saturating_add(85)), execution)
                .await
                .map_err(|_| {
                    ApiError::localized(
                        StatusCode::GATEWAY_TIMEOUT,
                        crate::i18n::Message::new("runner.cleanupTimeout"),
                    )
                })?
        } else {
            execution.await
        }
    }

    async fn run_recoverable_agent(
        &self,
        mut request: Request,
        events: mpsc::Sender<Event>,
        mut inputs: mpsc::Receiver<Input>,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let execution = secret();
        let installation = request
            .execution
            .as_ref()
            .map(|e| e.installation_id.clone());
        let (
            mut socket,
            supports_claude_background,
            supports_agent_live_output,
            supports_agent_codex_goal,
        ) = self
            .checked_session_with_background_support(
                wire::SessionKind::Agent,
                installation.as_deref(),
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
        // This is the only start frame. Even ambiguous failures reattach using
        // its key. A rejected attachment can never launch another CLI.
        let start = send(
            &mut socket,
            &wire::Session::AgentStartRecoverable {
                execution: execution.clone(),
                request,
            },
        )
        .await;
        let mut state = Delivery::default();
        let mut disconnected = None;
        if start.is_err() {
            disconnected = Some(Instant::now());
        }
        loop {
            if let Some(since) = disconnected.take() {
                socket = timeout(RECONNECT_GRACE.saturating_sub(since.elapsed()), async {
                    loop {
                        if let Ok(mut socket) = self
                            .checked_session(wire::SessionKind::Agent, installation.as_deref())
                            .await
                        {
                            let frame = wire::Session::AgentAttach {
                                execution: execution.clone(),
                                after: state.event_ack,
                            };
                            if send(&mut socket, &frame).await.is_ok() {
                                return socket;
                            }
                        }
                        sleep(Duration::from_secs(1)).await;
                    }
                })
                .await
                .map_err(|_| runner_extra("runner.sessionClosed"))?;
                disconnected = Some(since);
            }
            match state
                .pump(
                    &mut socket,
                    &events,
                    &mut inputs,
                    &mut cancel,
                    &mut disconnected,
                )
                .await
            {
                Some(result) => return result,
                None => {
                    disconnected.get_or_insert_with(Instant::now);
                }
            }
        }
    }
}

async fn send(socket: &mut Socket, frame: &wire::Session) -> Result<()> {
    timeout(RECONNECT_IO_TIMEOUT, send_frame(socket, frame))
        .await
        .map_err(|_| timed_out())?
}

#[derive(Default)]
struct Delivery {
    event_ack: u64,
    input_ack: u64,
    pending: Option<Input>,
    stopping: bool,
}

impl Delivery {
    fn acknowledge_input(&mut self, sequence: u64) -> bool {
        if sequence == self.input_ack {
            return true;
        }
        if sequence != self.input_ack + 1 || self.pending.is_none() {
            return false;
        }
        self.input_ack = sequence;
        self.pending = None;
        true
    }

    async fn send_pending(&self, socket: &mut Socket) -> Result<()> {
        if let Some(input) = &self.pending {
            send(
                socket,
                &wire::Session::AgentInputSequenced {
                    sequence: self.input_ack + 1,
                    input: input.clone(),
                },
            )
            .await?;
        }
        Ok(())
    }

    // None means the transport can be reattached. Protocol failures and
    // terminal outcomes leave through Some and cannot restart the execution.
    async fn pump(
        &mut self,
        socket: &mut Socket,
        events: &mpsc::Sender<Event>,
        inputs: &mut mpsc::Receiver<Input>,
        cancel: &mut watch::Receiver<bool>,
        disconnected: &mut Option<Instant>,
    ) -> Option<Result<()>> {
        let handshake = timeout(RECONNECT_IO_TIMEOUT, next_frame(socket))
            .await
            .ok()?
            .ok()?;
        match handshake {
            wire::Session::AgentAttached { input_ack } if self.acknowledge_input(input_ack) => {}
            wire::Session::Failed { error } => return Some(Err(remote_failed(error))),
            _ => return Some(Err(garbled())),
        }
        if disconnected.take().is_some() {
            tracing::info!("Runner Agent connection recovered");
        }
        // The attachment receipt tells us this input has not reached the
        // Runner. Cancellation takes precedence over retrying it.
        if *cancel.borrow() {
            self.stopping = true;
            self.pending = Some(Input::Cancel);
        }
        self.send_pending(socket).await.ok()?;
        let mut last_heard = Instant::now();
        let mut heartbeat = tokio::time::interval(RECONNECT_PING);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if !self.stopping && self.pending.is_none() && *cancel.borrow() {
                self.stopping = true;
                self.pending = Some(Input::Cancel);
                self.send_pending(socket).await.ok()?;
            }
            tokio::select! {
                _ = cancel.changed(), if !self.stopping && self.pending.is_none() => {
                    self.stopping = true;
                    self.pending = Some(Input::Cancel);
                    self.send_pending(socket).await.ok()?;
                }
                input = inputs.recv(), if !self.stopping && self.pending.is_none() => {
                    let input = input.unwrap_or(Input::Cancel);
                    self.stopping = matches!(input, Input::Cancel);
                    self.pending = Some(input);
                    self.send_pending(socket).await.ok()?;
                }
                frame = next_frame(socket) => {
                    last_heard = Instant::now();
                    match frame.ok()? {
                        wire::Session::AgentInputAck { sequence } if self.acknowledge_input(sequence) => {}
                        wire::Session::AgentEventSequenced { sequence, event } if sequence == self.event_ack + 1 => {
                            let finished = matches!(event, Event::Finished { .. });
                            if events.send(event).await.is_err() {
                                return Some(Err(runner_extra("runner.eventDeliveryFailed")));
                            }
                            self.event_ack = sequence;
                            let ack = send(socket, &wire::Session::AgentEventAck { sequence }).await;
                            if finished {
                                return Some(Ok(()));
                            }
                            ack.ok()?;
                        }
                        wire::Session::AgentFailureSequenced { sequence, error } if sequence == self.event_ack + 1 => {
                            let _ = send(socket, &wire::Session::AgentEventAck { sequence }).await;
                            return Some(Err(remote_failed(error)));
                        }
                        _ => return Some(Err(garbled())),
                    }
                }
                _ = heartbeat.tick() => {
                    if last_heard.elapsed() >= RECONNECT_STALE {
                        return None;
                    }
                    send(socket, &wire::Session::AgentEventAck { sequence: self.event_ack }).await.ok()?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    #[tokio::test]
    async fn server_keeps_output_cursor_and_unconfirmed_input_across_a_socket_cut() {
        let (accepted, mut sockets) = mpsc::channel(1);
        let router = axum::Router::new().route(
            "/",
            axum::routing::get(move |upgrade: axum::extract::ws::WebSocketUpgrade| {
                let accepted = accepted.clone();
                async move {
                    upgrade.on_upgrade(move |socket| async move {
                        let _ = accepted.send(Socket::from(socket)).await;
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let (mut peer, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        let mut first = sockets.recv().await.unwrap();
        let (mut replacement, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        let mut second = sockets.recv().await.unwrap();
        let (event_tx, mut event_rx) = mpsc::channel(4);
        let (input_tx, mut inputs) = mpsc::channel(1);
        let (_stop, mut cancel) = watch::channel(false);
        input_tx
            .send(Input::Steer {
                text: "once".into(),
            })
            .await
            .unwrap();
        let mut delivery = Delivery::default();
        let mut disconnected = None;
        let cut = async move {
            for frame in [
                wire::Session::AgentAttached { input_ack: 0 },
                wire::Session::AgentEventSequenced {
                    sequence: 1,
                    event: Event::Session {
                        live_output: false,
                        native_session_id: "same".into(),
                    },
                },
            ] {
                peer.send(WsMessage::Text(
                    serde_json::to_string(&frame).unwrap().into(),
                ))
                .await
                .unwrap();
            }
            let (mut event_seen, mut input_seen) = (false, false);
            while !event_seen || !input_seen {
                let message = peer.next().await.unwrap().unwrap().into_text().unwrap();
                match serde_json::from_str::<wire::Session>(&message).unwrap() {
                    wire::Session::AgentEventAck { sequence: 1 } => event_seen = true,
                    wire::Session::AgentInputSequenced { sequence: 1, .. } => input_seen = true,
                    _ => {}
                }
            }
            // The peer accepted the input and disappeared before acknowledging it.
        };
        let (result, _) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                delivery.pump(
                    &mut first,
                    &event_tx,
                    &mut inputs,
                    &mut cancel,
                    &mut disconnected
                ),
                cut
            )
        })
        .await
        .unwrap();
        assert!(result.is_none());
        assert_eq!(delivery.event_ack, 1);
        assert!(delivery.pending.is_some());
        let finish = async move {
            for frame in [
                wire::Session::AgentAttached { input_ack: 1 },
                wire::Session::AgentEventSequenced {
                    sequence: 2,
                    event: Event::Finished {
                        outcome: wire::agent::Outcome::Completed,
                        usage: None,
                        cause: None,
                        resets_at: None,
                    },
                },
            ] {
                replacement
                    .send(WsMessage::Text(
                        serde_json::to_string(&frame).unwrap().into(),
                    ))
                    .await
                    .unwrap();
            }
            loop {
                let message = replacement
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .into_text()
                    .unwrap();
                match serde_json::from_str::<wire::Session>(&message).unwrap() {
                    wire::Session::AgentInputSequenced { .. } => {
                        panic!("confirmed input was sent again")
                    }
                    wire::Session::AgentEventAck { sequence: 2 } => break,
                    _ => {}
                }
            }
        };
        let (result, _) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                delivery.pump(
                    &mut second,
                    &event_tx,
                    &mut inputs,
                    &mut cancel,
                    &mut disconnected
                ),
                finish
            )
        })
        .await
        .unwrap();
        assert!(matches!(result, Some(Ok(()))));
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            Event::Session { .. }
        ));
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            Event::Finished { .. }
        ));
        assert!(event_rx.try_recv().is_err());
        server.abort();
    }
}
