//! What a supervisor and a load balancer see of this process: the liveness
//! and readiness probes, and client connections being closed when it stops.
use crate::{snowflake, state::AppState};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header, uri::Authority},
    middleware::Next,
    response::{IntoResponse, Response},
    serve::Listener,
};
use futures::{FutureExt, future::BoxFuture};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::watch,
};

/// Worker heartbeats are written every 10 s: one may be missed.
const DATABASE_STALE: Duration = Duration::from_secs(25);
/// Cluster heartbeats are written every 5 s: two may be missed.
const CLUSTER_STALE: Duration = Duration::from_secs(15);

/// Answers the probes ahead of every layer that reads the database, or
/// a probe behind them would report a database outage as a dead process. Only
/// for an IP address or `localhost`; any other name may be a preview domain,
/// whose `/api/status` belongs to the user's application.
pub async fn probes(State(s): State<AppState>, request: Request, next: Next) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD) && direct(request.headers()) {
        let answer = match request.uri().path() {
            "/api/status" => Some(crate::status(State(s)).await.into_response()),
            "/api/ready" => Some(ready(State(s)).await),
            _ => None,
        };
        if let Some(mut response) = answer {
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
            return response;
        }
    }
    next.run(request).await
}

fn direct(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Authority>().ok())
        .is_some_and(|authority| {
            let host = authority.host();
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<IpAddr>()
                    .is_ok()
        })
}

/// Whether to send this process traffic. Reads no database: a check reports
/// how long ago the matching heartbeat was last confirmed.
pub async fn ready(State(s): State<AppState>) -> Response {
    let database = s.ids.renewed_within(DATABASE_STALE);
    let worker = s.ids.renewed_within(snowflake::TTL);
    // The NATS check is informational. Direct servers stop taking traffic
    // when they lose their own node lease.
    let cluster = s
        .cluster
        .as_ref()
        .map(|cluster| cluster.confirmed_within(CLUSTER_STALE) && cluster.replicated());
    let direct_lost = s
        .cluster
        .as_ref()
        .is_some_and(|cluster| cluster.direct_lost());
    let ready = database && worker && s.scheduler.claiming() && !direct_lost;
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let checks = serde_json::json!({"database":database,"worker":worker,"cluster":cluster});
    (
        status,
        axum::Json(serde_json::json!({
            "ready": ready,
            "checks": checks,
            "cluster_id": s.cluster.as_ref().map(|cluster| cluster.id()),
        })),
    )
        .into_response()
}

/// Answers the probes and nothing else until the process is told to stop.
pub async fn stand_by(
    s: &AppState,
    worker: &crate::worker::Worker,
    listener: TcpListener,
    fence: &crate::cluster_maintenance::Fence,
) -> anyhow::Result<()> {
    tracing::info!(address = %listener.local_addr()?, worker = worker.id(), "Ferry 服务已就位，等待接手");
    let mut app: axum::Router = axum::Router::new()
        .route("/api/status", axum::routing::get(crate::status))
        .route("/api/ready", axum::routing::get(ready))
        .fallback(|| async { StatusCode::SERVICE_UNAVAILABLE })
        .with_state(s.clone());
    if fence.enabled() {
        app = app
            .layer(axum::middleware::from_fn_with_state(
                fence.clone(),
                crate::cluster_maintenance::gate,
            ))
            .layer(axum::middleware::from_fn(crate::i18n::middleware));
    }
    let fence = fence.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = fence.wait() => {}
                _ = crate::shutdown() => {}
            }
        })
        .await?;
    Ok(())
}

/// A listener whose open connections all fail once `close` turns true.
/// axum's graceful shutdown waits for clients without limit.
pub struct Closable {
    listener: TcpListener,
    close: watch::Receiver<bool>,
}

impl Closable {
    pub fn new(listener: TcpListener, close: watch::Receiver<bool>) -> Self {
        Self { listener, close }
    }
}

impl Listener for Closable {
    type Io = Connection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (stream, address) = Listener::accept(&mut self.listener).await;
        let connection = Connection {
            stream,
            read: Closing::new(self.close.clone()),
            write: Closing::new(self.close.clone()),
        };
        (connection, address)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// Resolves when connections must close; `None` once it has.
struct Closing(Option<BoxFuture<'static, ()>>);

impl Closing {
    fn new(mut close: watch::Receiver<bool>) -> Self {
        Self(Some(
            async move {
                let _ = close.wait_for(|close| *close).await;
            }
            .boxed(),
        ))
    }
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if let Some(waiting) = &mut self.0 {
            if waiting.poll_unpin(cx).is_pending() {
                return Ok(());
            }
            self.0 = None;
        }
        Err(io::ErrorKind::ConnectionAborted.into())
    }
}

/// Reading and writing may happen on different tasks, so each is woken by its
/// own signal.
pub struct Connection {
    stream: TcpStream,
    read: Closing,
    write: Closing,
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.read.check(cx)?;
        Pin::new(&mut self.stream).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.write.check(cx)?;
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        parts: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.write.check(cx)?;
        Pin::new(&mut self.stream).poll_write_vectored(cx, parts)
    }
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, middleware, routing::get, serve::ListenerExt};
    use serde_json::Value;
    use std::time::Instant;

    /// The probe layer around a layer that fails, as one does when it cannot
    /// read the database.
    async fn server(s: &AppState) -> SocketAddr {
        let app = Router::new()
            .route("/api/status", get(|| async { "user application" }))
            .layer(middleware::from_fn(|request: Request, next: Next| async {
                if request.headers().contains_key("x-pass") {
                    next.run(request).await
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
            }))
            .layer(middleware::from_fn_with_state(s.clone(), probes));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        address
    }

    async fn ask(address: SocketAddr, path: &str, host: &str) -> (StatusCode, String) {
        let response = reqwest::Client::new()
            .get(format!("http://{address}{path}"))
            .header("host", host)
            .header("x-pass", "1")
            .send()
            .await
            .unwrap();
        (response.status(), response.text().await.unwrap())
    }

    #[tokio::test]
    async fn probes_answer_before_other_layers_and_only_for_an_address() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let address = server(&s).await;
        // Without the pass header the inner layer fails every request.
        for path in ["/api/status", "/api/ready"] {
            let response = reqwest::get(format!("http://{address}{path}"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
        for host in ["127.0.0.1", "10.0.0.8:4290", "[::1]:4290", "LocalHost:4290"] {
            let (status, body) = ask(address, "/api/status", host).await;
            assert_eq!(status, StatusCode::OK, "{host}");
            assert!(body.contains("\"instance_id\":\"agents-test\""), "{host}");
        }
        for host in [
            "token.preview.example",
            "token.localhost",
            "1.2.3.4.example",
        ] {
            let (_, body) = ask(address, "/api/status", host).await;
            assert_eq!(body, "user application", "{host}");
        }
    }

    #[tokio::test]
    async fn readiness_follows_the_heartbeat_and_the_stop_signal() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let read = || async {
            let response = ready(State(s.clone())).await;
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        };
        assert_eq!(
            read().await,
            (
                StatusCode::OK,
                serde_json::json!({"ready":true,"checks":{"database":true,"worker":true,"cluster":null},"cluster_id":null})
            )
        );
        // The last confirmed write is 26 s old: IDs are still safe to issue,
        // but the database no longer takes writes.
        let ago = |seconds| Instant::now() - Duration::from_secs(seconds);
        s.ids.heartbeat(ago(26));
        let (status, body) = read().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["checks"]["database"], false);
        assert_eq!(body["checks"]["worker"], true);
        s.ids.heartbeat(ago(61));
        assert_eq!(read().await.1["checks"]["worker"], false);
        s.ids.heartbeat(ago(0));
        assert_eq!(read().await.0, StatusCode::OK);
        s.scheduler.stop_claiming();
        let (status, body) = read().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["ready"], false);
        assert_eq!(body["checks"]["database"], true);
    }

    #[tokio::test]
    async fn a_client_that_never_finishes_cannot_hold_the_server_open() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (close, closed) = watch::channel(false);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/",
            axum::routing::post(
                |axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<SocketAddr>,
                 body: String| async move { format!("{} {body}", peer.ip()) },
            ),
        );
        let mut serving = tokio::spawn(async move {
            axum::serve(
                Closable::new(listener, closed).tap_io(|_| {}),
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
        });
        let answer = reqwest::Client::new()
            .post(format!("http://{address}"))
            .body("hello")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.text().await.unwrap(), "127.0.0.1 hello");
        // Announces a body and never sends it.
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        stop.send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(500), &mut serving)
                .await
                .is_err(),
            "graceful shutdown alone waits for the client"
        );
        close.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), serving)
            .await
            .expect("closing ends the wait")
            .unwrap()
            .unwrap();
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut rest))
            .await
            .expect("the client sees the connection close");
    }
}
