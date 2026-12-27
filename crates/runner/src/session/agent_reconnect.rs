use super::*;
use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex},
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until, timeout},
};
use wire::agent::{RECONNECT_GRACE, RECONNECT_IO_TIMEOUT, RECONNECT_PING, RECONNECT_STALE};

type Attachment = (Socket, u64);
type Live = (mpsc::Sender<Attachment>, Option<wire::worktree::Execution>);
static RUNNING: LazyLock<Mutex<HashMap<String, Live>>> = LazyLock::new(Default::default);

struct Registration(String);

impl Drop for Registration {
    fn drop(&mut self) {
        RUNNING.lock().unwrap().remove(&self.0);
    }
}

pub(super) async fn start(
    socket: Socket,
    execution: String,
    request: wire::agent::Request,
    state_dir: &std::path::Path,
    shared: bool,
) -> anyhow::Result<()> {
    use std::collections::hash_map::Entry;
    let (attach, attachments) = mpsc::channel(1);
    match RUNNING.lock().unwrap().entry(execution.clone()) {
        Entry::Vacant(entry) => {
            entry.insert((attach, request.execution.clone()));
        }
        Entry::Occupied(_) => anyhow::bail!("Agent execution already exists"),
    }
    let _registration = Registration(execution);
    let (events, receiver) = mpsc::channel(16);
    let (inputs, commands) = mpsc::channel(16);
    let (stop, cancelled) = watch::channel(false);
    let execution = crate::agent::run_managed(state_dir, request, events, commands, cancelled);
    pump(
        socket,
        attachments,
        execution,
        receiver,
        inputs,
        stop,
        if shared {
            std::time::Duration::ZERO
        } else {
            RECONNECT_GRACE
        },
    )
    .await
}

pub(super) async fn attach(
    mut socket: Socket,
    execution: String,
    after: u64,
    state: &std::path::Path,
    host: &str,
    kind: wire::SessionKind,
) -> anyhow::Result<()> {
    let attach = RUNNING.lock().unwrap().get(&execution).cloned();
    if let Some((attach, managed)) = attach {
        if let Some(expected) = managed {
            anyhow::ensure!(kind == wire::SessionKind::Agent, "mismatch");
            crate::agent::worktree::validate_attach(state, host, &expected)?;
        }
        return attach
            .try_send((socket, after))
            .map_err(|_| anyhow::anyhow!("Agent attachment unavailable"));
    }
    send(
        &mut socket,
        &wire::Session::Failed {
            error: "Agent execution is no longer available".into(),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::agent::{Event, Input, Outcome};

    #[test]
    fn reconnect_replays_only_the_latest_buffered_command_output() {
        let snapshot =
            |sequence: u64, values: &[(&str, &str)]| wire::Session::AgentEventSequenced {
                sequence,
                event: Event::ToolOutputs {
                    items: values
                        .iter()
                        .map(|(id, text)| wire::agent::ToolOutputTail {
                            item_id: (*id).into(),
                            text: (*text).into(),
                            truncated: false,
                        })
                        .collect(),
                },
            };
        let mut events = VecDeque::from([
            snapshot(2, &[("one", "older\n"), ("two", "unchanged\n")]),
            snapshot(3, &[("one", "newest\n")]),
        ]);
        coalesce_output_replay(&mut events);
        assert!(matches!(&events[0], wire::Session::AgentEventSequenced {
            sequence: 2, event: Event::ToolOutputs { items }
        } if items.is_empty()));
        assert!(matches!(&events[1], wire::Session::AgentEventSequenced {
            sequence: 3, event: Event::ToolOutputs { items }
        } if items.len() == 2 && items[0].text == "newest\n" && items[1].text == "unchanged\n"));
    }

    async fn pair() -> (Socket, Socket) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let accepting = async {
            let (stream, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(stream))
                .await
                .unwrap()
        };
        let (client, runner) = tokio::join!(crate::transport::dial(&url), accepting);
        (client.unwrap(), runner)
    }

    async fn next(socket: &mut Socket) -> wire::Session {
        loop {
            let frame = timeout(Duration::from_secs(2), crate::transport::next_frame(socket))
                .await
                .unwrap()
                .unwrap();
            if !matches!(frame, wire::Session::AgentInputAck { sequence: 0 }) {
                return frame;
            }
        }
    }

    #[tokio::test]
    async fn reconnect_retains_execution_replays_only_unacknowledged_output_and_deduplicates_input()
    {
        let (mut server, runner) = pair().await;
        let (mut resumed, replacement) = pair().await;
        let (attach, attachments) = mpsc::channel(1);
        let (events, receiver) = mpsc::channel(1);
        let (inputs, mut commands) = mpsc::channel(1);
        let (stop, mut cancelled) = watch::channel(false);
        let (ran, effect) = tokio::sync::oneshot::channel();
        let execution = async move {
            events
                .send(Event::Session {
                    live_output: false,
                    native_session_id: "original".into(),
                })
                .await
                .unwrap();
            assert!(matches!(commands.recv().await, Some(Input::Steer { .. })));
            ran.send(()).unwrap();
            events
                .send(Event::Session {
                    live_output: false,
                    native_session_id: "still-original".into(),
                })
                .await
                .unwrap();
            tokio::select! {
                input = commands.recv() => panic!("duplicate CLI input: {input:?}"),
                _ = cancelled.wait_for(|value| *value) => {}
            }
            events
                .send(Event::Finished {
                    outcome: Outcome::Cancelled,
                    usage: None,
                    cause: None,
                    resets_at: None,
                })
                .await
                .unwrap();
            Ok(Outcome::Cancelled)
        };
        let execution = tokio::spawn(pump(
            runner,
            attachments,
            execution,
            receiver,
            inputs,
            stop,
            Duration::from_secs(2),
        ));
        assert!(matches!(
            next(&mut server).await,
            wire::Session::AgentAttached { input_ack: 0 }
        ));
        assert!(matches!(
            next(&mut server).await,
            wire::Session::AgentEventSequenced { sequence: 1, .. }
        ));
        send(&mut server, &wire::Session::AgentEventAck { sequence: 1 })
            .await
            .unwrap();
        let steer = wire::Session::AgentInputSequenced {
            sequence: 1,
            input: Input::Steer {
                text: "once".into(),
            },
        };
        send(&mut server, &steer).await.unwrap();
        effect.await.unwrap();
        drop(server);
        attach.send((replacement, 1)).await.unwrap();
        assert!(matches!(
            next(&mut resumed).await,
            wire::Session::AgentAttached { input_ack: 1 }
        ));
        send(&mut resumed, &steer).await.unwrap();
        send(
            &mut resumed,
            &wire::Session::AgentInputSequenced {
                sequence: 2,
                input: Input::Cancel,
            },
        )
        .await
        .unwrap();
        for sequence in 2..=3 {
            loop {
                if let wire::Session::AgentEventSequenced {
                    sequence: received, ..
                } = next(&mut resumed).await
                {
                    assert_eq!(received, sequence);
                    break;
                }
            }
            send(&mut resumed, &wire::Session::AgentEventAck { sequence })
                .await
                .unwrap();
        }
        timeout(Duration::from_secs(2), execution)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn reconnect_window_expiry_stops_the_original_execution() {
        let (mut server, runner) = pair().await;
        let (_attach, attachments) = mpsc::channel(1);
        let (events, receiver) = mpsc::channel(1);
        let (inputs, _commands) = mpsc::channel(1);
        let (stop, mut cancelled) = watch::channel(false);
        let execution = async move {
            cancelled.wait_for(|value| *value).await.unwrap();
            drop(events);
            Ok(Outcome::Cancelled)
        };
        let execution = tokio::spawn(pump(
            runner,
            attachments,
            execution,
            receiver,
            inputs,
            stop,
            Duration::from_millis(60),
        ));
        assert!(matches!(
            next(&mut server).await,
            wire::Session::AgentAttached { .. }
        ));
        drop(server);
        let result = timeout(Duration::from_secs(2), execution)
            .await
            .unwrap()
            .unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("reconnect window expired")
        );
    }

    #[tokio::test]
    async fn shared_agent_drops_its_execution_when_the_attachment_closes() {
        let (mut server, runner) = pair().await;
        let (_attach, attachments) = mpsc::channel(1);
        let (events, receiver) = mpsc::channel(1);
        let (inputs, _commands) = mpsc::channel(1);
        let (stop, _cancelled) = watch::channel(false);
        let (owned, dropped) = tokio::sync::oneshot::channel::<()>();
        let execution = async move {
            let _owned = owned;
            let _events = events;
            std::future::pending::<anyhow::Result<Outcome>>().await
        };
        let running = tokio::spawn(pump(
            runner,
            attachments,
            execution,
            receiver,
            inputs,
            stop,
            std::time::Duration::ZERO,
        ));
        assert!(matches!(
            next(&mut server).await,
            wire::Session::AgentAttached { .. }
        ));
        drop(server);
        timeout(wire::agent::RECONNECT_IO_TIMEOUT, running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(dropped.await.is_err());
    }
}

async fn send(socket: &mut Socket, frame: &wire::Session) -> anyhow::Result<()> {
    timeout(RECONNECT_IO_TIMEOUT, crate::transport::send(socket, frame)).await?
}

async fn receive(socket: Option<&mut Socket>) -> anyhow::Result<wire::Session> {
    match socket {
        Some(socket) => crate::transport::next_frame(socket).await,
        None => std::future::pending().await,
    }
}

// One task owns both the CLI and its current attachment. Replacing a socket
// fences its input immediately. A new socket cannot create a second execution.
// Keep the sequenced slots so the receiver can acknowledge a contiguous replay.
// A superseded output slot carries no items and never reaches the database.
fn coalesce_output_replay(events: &mut VecDeque<wire::Session>) {
    use wire::agent::Event;
    let mut latest: Option<&mut Vec<wire::agent::ToolOutputTail>> = None;
    let mut ended = std::collections::HashSet::new();
    for frame in events.iter_mut().rev() {
        let wire::Session::AgentEventSequenced { event, .. } = frame else {
            continue;
        };
        match event {
            Event::Finished { .. } => latest = None,
            Event::Tool { item_id, state, .. } if state != "running" => {
                ended.insert(item_id.clone());
            }
            Event::ToolOutputs { items } => {
                items.retain(|item| !ended.contains(&item.item_id));
                if let Some(newest) = latest.as_deref_mut() {
                    for item in items.drain(..) {
                        if newest.len() < 8
                            && !newest.iter().any(|entry| entry.item_id == item.item_id)
                        {
                            newest.push(item);
                        }
                    }
                } else {
                    latest = Some(items);
                }
            }
            _ => {}
        }
    }
}

async fn pump(
    socket: Socket,
    mut attachments: mpsc::Receiver<Attachment>,
    execution: impl std::future::Future<Output = anyhow::Result<wire::agent::Outcome>>,
    mut receiver: mpsc::Receiver<wire::agent::Event>,
    inputs: mpsc::Sender<wire::agent::Input>,
    stop: watch::Sender<bool>,
    grace: Duration,
) -> anyhow::Result<()> {
    let mut socket = Some(socket);
    let mut events = VecDeque::new();
    let mut input_ack = 0;
    let mut event_ack = 0;
    let mut sent = 0;
    let mut finished_at = None;
    let mut outcome = None;
    let mut events_done = false;
    let mut last_heard = Instant::now();
    let mut detached_at = last_heard;
    let mut hello = true;
    let mut heartbeat = tokio::time::interval(RECONNECT_PING);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(execution);
    loop {
        tokio::select! {
            result = &mut execution, if outcome.is_none() => {
                outcome = Some(result);
            }
            event = receiver.recv(), if !events_done && events.len() < 16 => {
                let sequence = event_ack + events.len() as u64 + 1;
                if let Some(event) = event {
                    if matches!(event, wire::agent::Event::Finished { .. }) {
                        finished_at = Some(sequence);
                    }
                    events.push_back(wire::Session::AgentEventSequenced { sequence, event });
                } else {
                    events_done = true;
                }
            }
            Some((replacement, after)) = attachments.recv() => {
                if (event_ack..=sent).contains(&after) {
                    events.drain(..(after - event_ack) as usize);
                    event_ack = after;
                    coalesce_output_replay(&mut events);
                    sent = after;
                    socket = Some(replacement);
                    last_heard = Instant::now();
                    hello = true;
                    tracing::debug!("Agent execution reattached");
                }
            }
            frame = receive(socket.as_mut()) => {
                last_heard = Instant::now();
                match frame {
                    Ok(wire::Session::AgentEventAck { sequence }) if (event_ack..=sent).contains(&sequence) => {
                        events.drain(..(sequence - event_ack) as usize);
                        event_ack = sequence;
                    }
                    Ok(wire::Session::AgentInputSequenced { sequence, input }) if sequence <= input_ack + 1 => {
                        if sequence > input_ack {
                            match input {
                                wire::agent::Input::Cancel => { stop.send_replace(true); }
                                _ if outcome.is_none() => {
                                    if inputs.try_send(input).is_err() {
                                        socket = None;
                                        detached_at = Instant::now();
                                        continue;
                                    }
                                }
                                _ => {}
                            }
                            input_ack = sequence;
                        }
                        if send(socket.as_mut().unwrap(), &wire::Session::AgentInputAck { sequence: input_ack }).await.is_err() {
                            socket = None;
                            detached_at = Instant::now();
                        }
                    }
                    _ => {
                        tracing::debug!("Agent attachment disconnected");
                        socket = None;
                        detached_at = Instant::now();
                    }
                }
            }
            _ = std::future::ready(()), if socket.is_some() && (hello || sent < event_ack + events.len() as u64) => {
                let result = if hello {
                    hello = false;
                    send(socket.as_mut().unwrap(), &wire::Session::AgentAttached { input_ack }).await
                } else {
                    let position = (sent - event_ack) as usize;
                    sent += 1;
                    send(socket.as_mut().unwrap(), &events[position]).await
                };
                if result.is_err() {
                    socket = None;
                    detached_at = Instant::now();
                }
            }
            _ = heartbeat.tick(), if socket.is_some() && !hello => {
                if last_heard.elapsed() >= RECONNECT_STALE ||
                    send(socket.as_mut().unwrap(), &wire::Session::AgentInputAck { sequence: input_ack }).await.is_err()
                {
                    socket = None;
                    detached_at = Instant::now();
                }
            }
            _ = sleep_until(detached_at + grace), if socket.is_none() => {
                if grace.is_zero() {
                    // On a shared machine, a closed attachment may revoke the actor's grant.
                    return Ok(());
                }
                stop.send_replace(true);
                if outcome.is_none() {
                    // Keep draining while the CLI shuts down, including when
                    // disconnection filled the retained output buffer.
                    let drain = async { while receiver.recv().await.is_some() {} };
                    let _ = tokio::join!(&mut execution, drain);
                }
                anyhow::bail!("Agent reconnect window expired");
            }
        }
        if events_done
            && finished_at.is_none()
            && let Some(result) = &outcome
        {
            let sequence = event_ack + events.len() as u64 + 1;
            // The driver can finish while the disconnected stream applies
            // backpressure and drops its best-effort Finished event.
            events.push_back(match result {
                Ok(outcome) => wire::Session::AgentEventSequenced {
                    sequence,
                    event: wire::agent::Event::Finished {
                        outcome: *outcome,
                        usage: None,
                        cause: None,
                        resets_at: None,
                    },
                },
                Err(error) => wire::Session::AgentFailureSequenced {
                    sequence,
                    error: error.to_string(),
                },
            });
            finished_at = Some(sequence);
        }
        if finished_at.is_some_and(|sequence| sequence <= event_ack) {
            return Ok(());
        }
    }
}
