//! The host's web entry: ends TLS and hands every request to the server on
//! this host. HTTP/1.1 on both sides, so that upgrades and streamed bodies
//! pass through as they are.

use super::certificates::Certificates;
use anyhow::Context;
use futures_util::future::BoxFuture;
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{
    HeaderMap, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderName, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

type Body = BoxBody<Bytes, hyper::Error>;
type Lookup = Box<dyn Fn() -> BoxFuture<'static, anyhow::Result<SocketAddr>> + Send + Sync>;

const HANDSHAKE: Duration = Duration::from_secs(10);
const HEADERS: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(5);

/// The server on this host. Its container may come back with another address,
/// which is looked up again whenever the known one does not answer.
pub(super) struct Upstream {
    lookup: Lookup,
    known: Mutex<Option<SocketAddr>>,
}

impl Upstream {
    pub(super) fn new(lookup: Lookup) -> Self {
        Self {
            lookup,
            known: Mutex::new(None),
        }
    }

    async fn connect(&self) -> anyhow::Result<TcpStream> {
        let known = *self.known.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(address) = known
            && let Ok(stream) = open(address).await
        {
            return Ok(stream);
        }
        let address = (self.lookup)().await?;
        let stream = open(address).await?;
        *self.known.lock().unwrap_or_else(|e| e.into_inner()) = Some(address);
        Ok(stream)
    }
}

async fn open(address: SocketAddr) -> anyhow::Result<TcpStream> {
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect(address))
        .await
        .with_context(|| format!("{address} 没有回应"))??;
    stream.set_nodelay(true)?;
    Ok(stream)
}

pub(super) async fn serve(
    listener: TcpListener,
    certificates: &Certificates,
    upstream: Arc<Upstream>,
) -> anyhow::Result<Infallible> {
    let acceptor = TlsAcceptor::from(certificates.server()?);
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of descriptors, or a client that left again at once.
                tracing::warn!(%error, "网页入口无法接受连接");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (acceptor, upstream) = (acceptor.clone(), upstream.clone());
        tokio::spawn(async move {
            let _ = stream.set_nodelay(true);
            let Ok(Ok(stream)) = tokio::time::timeout(HANDSHAKE, acceptor.accept(stream)).await
            else {
                return;
            };
            let client = peer.ip().to_canonical();
            let service = service_fn(|request| {
                let upstream = upstream.clone();
                async move { Ok::<_, Infallible>(answer(request, client, &upstream).await) }
            });
            let result = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADERS)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
            if let Err(error) = result {
                tracing::debug!(%error, "网页连接结束");
            }
        });
    }
}

async fn answer(request: Request<Incoming>, client: IpAddr, upstream: &Upstream) -> Response<Body> {
    forward(request, client, upstream)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(error = %format!("{error:#}"), "本机 Ferry 没有回应");
            let text = "Ferry is not available on this host right now.\n";
            let body = Full::new(Bytes::from_static(text.as_bytes()));
            let mut response = Response::new(body.map_err(|never| match never {}).boxed());
            *response.status_mut() = StatusCode::BAD_GATEWAY;
            let seconds = HeaderValue::from_static("5");
            response.headers_mut().insert(header::RETRY_AFTER, seconds);
            response
        })
}

async fn forward(
    mut request: Request<Incoming>,
    client: IpAddr,
    upstream: &Upstream,
) -> anyhow::Result<Response<Body>> {
    let upgrade = upgrade_of(request.headers());
    let near = upgrade.is_some().then(|| hyper::upgrade::on(&mut request));
    // The target of a proxy request names a server; ours is always the same.
    let path = request.uri().path_and_query();
    *request.uri_mut() = path.map_or("/", |path| path.as_str()).parse()?;
    clean_request(request.headers_mut(), client, upgrade.as_ref())?;

    let stream = upstream.connect().await?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        if let Err(error) = connection.with_upgrades().await {
            tracing::debug!(%error, "到本机 Ferry 的连接结束");
        }
    });
    let mut response = sender.send_request(request).await?;
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        let near = near.context("没有请求切换协议")?;
        let far = hyper::upgrade::on(&mut response);
        tokio::spawn(async move {
            let (Ok(near), Ok(far)) = tokio::join!(near, far) else {
                return;
            };
            let (mut near, mut far) = (TokioIo::new(near), TokioIo::new(far));
            let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
        });
    } else {
        strip_connection(response.headers_mut());
    }
    Ok(response.map(BodyExt::boxed))
}

fn upgrade_of(headers: &HeaderMap) -> Option<HeaderValue> {
    let asked = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    headers.get(header::UPGRADE).filter(|_| asked).cloned()
}

/// Headers that only concern one connection, including those it names itself.
fn strip_connection(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|token| token.trim().parse().ok())
        .collect();
    let fixed = [
        header::CONNECTION,
        header::UPGRADE,
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::PROXY_AUTHORIZATION,
        HeaderName::from_static("keep-alive"),
        HeaderName::from_static("proxy-connection"),
    ];
    for name in fixed.iter().chain(&named) {
        // Without its length the body could not be told from what follows.
        if name != header::CONTENT_LENGTH && name != header::HOST {
            headers.remove(name);
        }
    }
}

/// The server believes these headers because they come from here, so nothing
/// of what the client says about itself may be left.
fn clean_request(
    headers: &mut HeaderMap,
    client: IpAddr,
    upgrade: Option<&HeaderValue>,
) -> anyhow::Result<()> {
    strip_connection(headers);
    let claimed: Vec<HeaderName> = headers
        .keys()
        .filter(|name| {
            let name = name.as_str();
            name == "forwarded" || name == "x-real-ip" || name.starts_with("x-forwarded-")
        })
        .cloned()
        .collect();
    for name in claimed {
        headers.remove(name);
    }
    headers.insert("x-forwarded-for", client.to_string().parse()?);
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    if let Some(upgrade) = upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, upgrade.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::certificates;
    use axum::{
        Router,
        body::Body as AxumBody,
        extract::{ConnectInfo, WebSocketUpgrade, ws},
        routing::{any, get, post},
    };
    use futures_util::{SinkExt, StreamExt};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::{Connector, tungstenite::Message};

    struct Lab {
        entry: SocketAddr,
        certificates: Certificates,
    }

    async fn lab(app: Router) -> Lab {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        tokio::spawn(async move {
            let app = app.into_make_service_with_connect_info::<SocketAddr>();
            axum::serve(server, app).await.unwrap();
        });
        behind(address).await
    }

    async fn behind(server: SocketAddr) -> Lab {
        let certificates = certificates::create("c", vec!["127.0.0.1".into()]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let entry = listener.local_addr().unwrap();
        let upstream = Upstream::new(Box::new(move || Box::pin(async move { Ok(server) })));
        let used = certificates.clone();
        tokio::spawn(async move { serve(listener, &used, Arc::new(upstream)).await });
        Lab {
            entry,
            certificates,
        }
    }

    impl Lab {
        fn client(&self) -> reqwest::Client {
            let ca = reqwest::Certificate::from_pem(self.certificates.ca.as_bytes()).unwrap();
            reqwest::Client::builder()
                .no_proxy()
                .tls_built_in_root_certs(false)
                .add_root_certificate(ca)
                .build()
                .unwrap()
        }

        fn url(&self, path: &str) -> String {
            format!("https://{}{path}", self.entry)
        }
    }

    #[tokio::test]
    async fn a_client_cannot_say_where_it_comes_from() {
        let app = Router::new().route(
            "/{*path}",
            any(
                |ConnectInfo(_): ConnectInfo<SocketAddr>, headers: HeaderMap| async move {
                    let mut lines: Vec<_> = headers
                        .iter()
                        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
                        .collect();
                    lines.sort();
                    lines.join("\n")
                },
            ),
        );
        let lab = lab(app).await;
        let request = lab
            .client()
            .get(lab.url("/headers"))
            .header("x-forwarded-for", "198.51.100.7")
            .header("X-Forwarded-For", "198.51.100.8")
            .header("x-forwarded-host", "evil.example")
            .header("x-real-ip", "198.51.100.9")
            .header("forwarded", "for=198.51.100.10")
            .header("connection", "x-forwarded-for, x-secret, host")
            .header("x-secret", "hop")
            .header("cookie", "a=b");
        let text = request.send().await.unwrap().text().await.unwrap();
        assert!(
            !text.contains("198.51.100") && !text.contains("evil"),
            "{text}"
        );
        assert!(!text.contains("x-secret"), "{text}");
        for line in [
            "x-forwarded-for: 127.0.0.1",
            "x-forwarded-proto: https",
            "cookie: a=b",
            &format!("host: {}", lab.entry),
        ] {
            assert!(text.lines().any(|found| found == line), "{line}: {text}");
        }
    }

    #[tokio::test]
    async fn websockets_pass_in_both_directions() {
        let app = Router::new().route(
            "/ws",
            get(|upgrade: WebSocketUpgrade| async {
                upgrade.on_upgrade(|mut socket| async move {
                    while let Some(Ok(message)) = socket.recv().await {
                        if matches!(message, ws::Message::Close(_))
                            || socket.send(message).await.is_err()
                        {
                            break;
                        }
                    }
                })
            }),
        );
        let lab = lab(app).await;
        let stream = TcpStream::connect(lab.entry).await.unwrap();
        let url = format!("wss://{}/ws", lab.entry);
        let connector = Connector::Rustls(lab.certificates.client().unwrap());
        let (mut socket, _) =
            tokio_tungstenite::client_async_tls_with_config(url, stream, None, Some(connector))
                .await
                .unwrap();
        for size in [1, 70_000, 3_000_000] {
            let sent = Message::binary(vec![7_u8; size]);
            socket.send(sent.clone()).await.unwrap();
            assert_eq!(socket.next().await.unwrap().unwrap(), sent);
        }
        socket.close(None).await.unwrap();
    }

    /// Neither side holds a body in memory: the first part arrives while the
    /// rest has not even been produced.
    #[tokio::test]
    async fn large_bodies_stream_in_both_directions() {
        const PARTS: usize = 256;
        const PART: usize = 256 * 1024;
        let (seen, mut first) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new()
            .route(
                "/up",
                post(move |body: AxumBody| async move {
                    let (mut digest, mut size) = (Sha256::new(), 0);
                    let mut stream = body.into_data_stream();
                    while let Some(part) = stream.next().await {
                        let part = part.unwrap();
                        let _ = seen.send(());
                        size += part.len();
                        digest.update(&part);
                    }
                    format!("{size} {:x}", digest.finalize())
                }),
            )
            .route(
                "/down",
                get(|| async {
                    let parts = futures_util::stream::iter(0..PARTS)
                        .map(|part| Ok::<_, Infallible>(vec![part as u8; PART]));
                    AxumBody::from_stream(parts)
                }),
            );
        let lab = lab(app).await;
        let mut digest = Sha256::new();
        for part in 0..PARTS {
            digest.update(vec![part as u8; PART]);
        }
        let digest = format!("{:x}", digest.finalize());

        let (parts, body) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(1);
        let body = futures_util::stream::unfold(body, |mut body| async move {
            Some((body.recv().await?, body))
        });
        let request = lab
            .client()
            .post(lab.url("/up"))
            .body(reqwest::Body::wrap_stream(body));
        let answer = tokio::spawn(request.send());
        parts.send(Ok(vec![0; PART])).await.unwrap();
        let waited = tokio::time::timeout(Duration::from_secs(10), first.recv()).await;
        waited.expect("the server sees the beginning of an unfinished upload");
        for part in 1..PARTS {
            parts.send(Ok(vec![part as u8; PART])).await.unwrap();
        }
        drop(parts);
        let text = answer.await.unwrap().unwrap().text().await.unwrap();
        assert_eq!(text, format!("{} {digest}", PARTS * PART));

        let response = lab.client().get(lab.url("/down")).send().await.unwrap();
        let mut stream = response.bytes_stream();
        let mut received = Sha256::new();
        while let Some(part) = stream.next().await {
            received.update(part.unwrap());
        }
        assert_eq!(format!("{:x}", received.finalize()), digest);
    }

    #[tokio::test]
    async fn a_server_that_is_away_is_said_so_and_found_again_elsewhere() {
        let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let place = Arc::new(Mutex::new(gone.local_addr().unwrap()));
        drop(gone);
        let certificates = certificates::create("c", vec!["127.0.0.1".into()]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let entry = listener.local_addr().unwrap();
        let known = place.clone();
        let upstream = Upstream::new(Box::new(move || {
            let address = *known.lock().unwrap();
            Box::pin(async move { Ok(address) })
        }));
        let lab = Lab {
            entry,
            certificates: certificates.clone(),
        };
        tokio::spawn(async move { serve(listener, &certificates, Arc::new(upstream)).await });
        let answer = lab.client().get(lab.url("/")).send().await.unwrap();
        assert_eq!(answer.status(), 502);

        for body in ["one", "two"] {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            *place.lock().unwrap() = server.local_addr().unwrap();
            let app = Router::new().route("/", get(move || async move { body }));
            let serving = tokio::spawn(async move { axum::serve(server, app).await });
            let answer = lab.client().get(lab.url("/")).send().await.unwrap();
            assert_eq!(answer.text().await.unwrap(), body);
            serving.abort();
        }
    }

    /// Two lengths for one body are how requests get smuggled past a proxy.
    #[tokio::test]
    async fn an_ambiguous_body_never_reaches_the_server() {
        let reached = Arc::new(Mutex::new(false));
        let seen = reached.clone();
        let app = Router::new().fallback(any(move |body: String| async move {
            *seen.lock().unwrap() |= body.contains("smuggled");
            "ok"
        }));
        let lab = lab(app).await;
        let stream = TcpStream::connect(lab.entry).await.unwrap();
        let connector = tokio_rustls::TlsConnector::from(lab.certificates.client().unwrap());
        let name = lab.entry.ip().into();
        let mut stream = connector.connect(name, stream).await.unwrap();
        let request =
            "POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 8\r\nContent-Length: 40\r\n\r\nsmuggled";
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = vec![0; 64];
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut answer)).await;
        let read = read.unwrap().unwrap_or(0);
        let answer = String::from_utf8_lossy(&answer[..read]);
        assert!(
            answer.is_empty() || answer.starts_with("HTTP/1.1 400"),
            "{answer}"
        );
        assert!(!*reached.lock().unwrap());
    }
}
