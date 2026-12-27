//! The host's web entry: ends TLS and hands requests to a ready server.
//! HTTP/1.1 on both sides, so that upgrades and streamed bodies
//! pass through as they are.

mod domain;
pub(super) use domain::{DomainEntry, set_domain_certificate, start_domain};

use super::{
    certificates::Tls,
    channel::{Peers, Purpose},
    node::Store,
};
use anyhow::Context;
use ferry_protocol::cluster::{
    certificates,
    members::{INTERNAL, SignedCall},
};
use futures_util::future::BoxFuture;
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1::SendRequest,
    header::{self, HeaderName, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use tokio_rustls::TlsAcceptor;

type Body = BoxBody<Bytes, hyper::Error>;
type Lookup = Box<dyn Fn() -> BoxFuture<'static, anyhow::Result<SocketAddr>> + Send + Sync>;

fn signed_call(
    node: &super::node::Node,
    path: &str,
    body: &impl Serialize,
    sent_at: i64,
) -> anyhow::Result<SignedCall> {
    let mut proof = SignedCall {
        id: node.id.clone(),
        sent_at,
        payload: ferry_protocol::cluster::Secret(serde_json::to_string(body)?),
        signature: String::new(),
    };
    proof.signature = certificates::sign(&node.certificates.node_key, &proof.message(path))?;
    Ok(proof)
}

const HANDSHAKE: Duration = Duration::from_secs(10);
const HEADERS: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(5);
/// Above the time the server lets a report wait for news.
const CALL: Duration = Duration::from_secs(25);
const RETRY_SECONDS: &str = "5";
const RECOVERY_PAGE: &str = include_str!("recovery.html");

pub(super) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// The server that does the work: on this host, or on the one it is on.
pub(super) struct Upstream {
    way: Way,
    trusted_proxies: Vec<ipnet::IpNet>,
    /// Shown to the server by this program itself, never for a browser.
    keys: watch::Receiver<(String, String)>,
}

enum Way {
    /// Its container may come back with another address, which is looked up
    /// again whenever the known one does not answer.
    Local {
        lookup: Lookup,
        known: Mutex<Option<SocketAddr>>,
    },
    Routed {
        local: Arc<Upstream>,
        peers: Arc<Peers>,
    },
    Web {
        local: Arc<Upstream>,
        peers: Arc<Peers>,
    },
}

/// An answer of the server that is not the one hoped for.
#[derive(Debug)]
pub(super) struct Failed {
    pub(super) status: u16,
    text: String,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "服务端回答 {}：{}", self.status, self.text)
    }
}
impl std::error::Error for Failed {}

impl Upstream {
    pub(super) fn local(lookup: Lookup, store: &Store) -> Self {
        let known = Mutex::new(None);
        Self::by(Way::Local { lookup, known }, store)
    }

    pub(super) fn routed(local: Arc<Self>, peers: Arc<Peers>, store: &Store) -> Self {
        Self::by(Way::Routed { local, peers }, store)
    }

    pub(super) fn web(local: Arc<Self>, peers: Arc<Peers>, store: &Store) -> Self {
        Self::by(Way::Web { local, peers }, store)
    }

    #[cfg(test)]
    pub(super) fn fixed(address: SocketAddr, store: &Store) -> Self {
        let lookup = move || -> BoxFuture<'static, _> { Box::pin(async move { Ok(address) }) };
        Self::local(Box::new(lookup), store)
    }

    fn by(way: Way, store: &Store) -> Self {
        Self {
            way,
            trusted_proxies: store.get().arguments.trusted_proxy,
            keys: store.watch_operator_keys(),
        }
    }

    pub(super) async fn connect(&self) -> anyhow::Result<Box<dyn Io>> {
        match &self.way {
            Way::Routed { local, peers } => {
                let store = peers.store();
                super::failover::route::ready(store)?;
                if store.is_primary(false) {
                    local.connect_local().await
                } else {
                    Ok(Box::new(peers.dial(Purpose::Server).await?))
                }
            }
            Way::Local { .. } => self.connect_local().await,
            Way::Web { local, peers } => {
                anyhow::ensure!(
                    !peers.removed() && !peers.store().get().removed,
                    "此主机已被移出集群"
                );
                super::failover::route::ready(peers.store())?;
                match local.connect_ready().await {
                    Ok(stream) => Ok(stream),
                    Err(_) => Ok(Box::new(peers.dial_web().await?)),
                }
            }
        }
    }

    async fn connect_local(&self) -> anyhow::Result<Box<dyn Io>> {
        let Way::Local { lookup, known } = &self.way else {
            anyhow::bail!("本机服务端未配置");
        };
        let address = *known.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(address) = address
            && let Ok(stream) = open(address).await
        {
            return Ok(Box::new(stream));
        }
        let address = lookup().await?;
        let stream = open(address).await?;
        *known.lock().unwrap_or_else(|e| e.into_inner()) = Some(address);
        Ok(Box::new(stream))
    }

    pub(super) async fn connect_ready(&self) -> anyhow::Result<Box<dyn Io>> {
        tokio::time::timeout(CONNECT, async {
            let mut sender = speak(self.connect_local().await?).await?;
            let request = Request::get("/api/ready")
                .header(header::HOST, "localhost")
                .body(Full::<Bytes>::default())?;
            let response = sender.send_request(request).await?;
            anyhow::ensure!(response.status().is_success(), "本机服务端尚未就绪");
            self.connect_local().await
        })
        .await
        .context("本机服务端没有回应")?
    }

    /// What anybody may ask the server.
    pub(super) async fn get(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        let request = Request::get(path).header(header::HOST, "localhost");
        self.ask(request.body(Full::default())?).await
    }

    /// Asks the server something as this program.
    pub(super) async fn call<B: Serialize, A: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> anyhow::Result<A> {
        let (secret, operator_secret) = self.keys.borrow().clone();
        self.call_with(path, body, &secret, &operator_secret).await
    }

    async fn call_with<B: Serialize, A: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        secret: &str,
        operator_secret: &str,
    ) -> anyhow::Result<A> {
        let body = Full::new(Bytes::from(serde_json::to_vec(body)?));
        let mut request = Request::post(format!("{INTERNAL}{path}"))
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {secret}"))
            .header("x-ferry-request", "1");
        if matches!(
            path,
            "/register"
                | "/tokens"
                | "/remove"
                | "/remove/prepare"
                | ferry_protocol::cluster::domain::LOCAL
        ) && !operator_secret.is_empty()
        {
            request = request.header("x-ferry-local-operator", operator_secret);
        }
        let request = request.body(body)?;
        self.ask(request).await
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn verify_rotated_master(
        &self,
        node: &super::node::Node,
        old: &str,
    ) -> anyhow::Result<()> {
        use ferry_protocol::cluster::members::{Sync, Synced, internal_secret};
        let proof = signed_call(
            node,
            "/sync",
            &Sync {
                id: node.id.clone(),
                paths: node
                    .members
                    .active
                    .iter()
                    .find(|member| member.id == node.id)
                    .map(|member| member.paths.clone())
                    .unwrap_or_default(),
                clock: None,
                clock_offset_ms: None,
                disks: Default::default(),
                version: 0,
                ..Default::default()
            },
            super::members::now(),
        )?;
        let current: Synced = self.call("/sync", &proof).await?;
        anyhow::ensure!(
            matches!(current, Synced::Members(_)),
            "{}",
            super::recovery::message("runner.rotationIdentity")
        );
        let refused = self
            .call_with::<_, Synced>("/sync", &proof, &internal_secret(old), "")
            .await
            .err()
            .and_then(|error| error.downcast::<Failed>().ok());
        anyhow::ensure!(
            refused.is_some_and(|error| error.status == 404),
            "{}",
            super::recovery::message("runner.rotationIdentity")
        );
        Ok(())
    }

    pub(super) async fn call_as<A: DeserializeOwned>(
        &self,
        node: &super::node::Node,
        path: &str,
        body: &impl Serialize,
    ) -> anyhow::Result<A> {
        self.call_as_at(node, path, body, super::members::now())
            .await
    }

    pub(super) async fn call_as_at<A: DeserializeOwned>(
        &self,
        node: &super::node::Node,
        path: &str,
        body: &impl Serialize,
        sent_at: i64,
    ) -> anyhow::Result<A> {
        self.call(path, &signed_call(node, path, body, sent_at)?)
            .await
    }

    async fn ask<A: DeserializeOwned>(&self, request: Request<Full<Bytes>>) -> anyhow::Result<A> {
        let asking = async {
            let mut sender = speak(self.connect().await?).await?;
            let response = sender.send_request(request).await?;
            let status = response.status();
            let bytes = response.into_body().collect().await?.to_bytes();
            anyhow::Ok((status, bytes))
        };
        let (status, bytes) = tokio::time::timeout(CALL, asking)
            .await
            .context("服务端没有回应")??;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            return Err(anyhow::Error::new(Failed {
                status: status.as_u16(),
                text: text.chars().take(200).collect(),
            }));
        }
        serde_json::from_slice(&bytes).context("服务端的回答无法识别")
    }
}

async fn speak<B>(stream: Box<dyn Io>) -> anyhow::Result<SendRequest<B>>
where
    B: hyper::body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        if let Err(error) = connection.with_upgrades().await {
            tracing::debug!(%error, "到 Ferry 服务端的连接结束");
        }
    });
    Ok(sender)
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
    tls: watch::Receiver<Arc<Tls>>,
    upstream: Arc<Upstream>,
    state: std::path::PathBuf,
    domain: Arc<DomainEntry>,
) -> anyhow::Result<Infallible> {
    serve_entry(listener, Some((tls, domain)), upstream, state).await
}

pub(super) async fn serve_http(
    listener: TcpListener,
    upstream: Arc<Upstream>,
    state: std::path::PathBuf,
) -> anyhow::Result<Infallible> {
    serve_entry(listener, None, upstream, state).await
}

async fn serve_entry(
    listener: TcpListener,
    tls: Option<(watch::Receiver<Arc<Tls>>, Arc<DomainEntry>)>,
    upstream: Arc<Upstream>,
    state: std::path::PathBuf,
) -> anyhow::Result<Infallible> {
    let state = Arc::new(state);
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
        // Of this moment: a renewed certificate needs no restart.
        let acceptor = tls
            .as_ref()
            .map(|(tls, domain)| TlsAcceptor::from(domain.web(&tls.borrow().web)));
        let upstream = upstream.clone();
        let state = state.clone();
        tokio::spawn(async move {
            let _ = stream.set_nodelay(true);
            let plain = acceptor.is_none();
            let stream: Box<dyn Io> = if let Some(acceptor) = acceptor {
                let Ok(Ok(stream)) = tokio::time::timeout(HANDSHAKE, acceptor.accept(stream)).await
                else {
                    return;
                };
                Box::new(stream)
            } else {
                Box::new(stream)
            };
            let client = peer.ip().to_canonical();
            let service = service_fn(|request| {
                let upstream = upstream.clone();
                #[cfg(target_os = "linux")]
                let state = state.clone();
                async move {
                    #[cfg(target_os = "linux")]
                    if super::upgrade::entry_closed(&state) {
                        let text = super::upgrade::message("upgradeMaintenance");
                        let body = Full::new(Bytes::from_static(text.as_bytes()));
                        let mut response =
                            Response::new(body.map_err(|never| match never {}).boxed());
                        *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                        response
                            .headers_mut()
                            .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
                        response
                            .headers_mut()
                            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                        return Ok::<_, Infallible>(response);
                    }
                    Ok::<_, Infallible>(answer(request, client, &upstream, plain).await)
                }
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

async fn answer(
    request: Request<Incoming>,
    client: IpAddr,
    upstream: &Upstream,
    plain: bool,
) -> Response<Body> {
    let path = request.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let head = request.method() == Method::HEAD;
    let document = !api
        && (request.method() == Method::GET || head)
        && (path == "/"
            || request
                .headers()
                .get_all(header::ACCEPT)
                .iter()
                .any(|value| {
                    value.to_str().is_ok_and(|value| {
                        value.split(',').any(|media| {
                            media
                                .split(';')
                                .next()
                                .unwrap_or_default()
                                .trim()
                                .eq_ignore_ascii_case("text/html")
                        })
                    })
                }));
    forward(request, client, upstream, plain)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(error = %format!("{error:#}"), "Ferry 服务端没有回应");
            recovery(document, api, head)
        })
}

fn recovery(document: bool, api: bool, head: bool) -> Response<Body> {
    let (content_type, text) = if document {
        ("text/html; charset=utf-8", RECOVERY_PAGE)
    } else if api {
        (
            "application/json",
            r#"{"error":"The service is recovering."}"#,
        )
    } else {
        ("text/plain; charset=utf-8", "The service is recovering.\n")
    };
    let bytes = if head {
        Bytes::new()
    } else {
        Bytes::from_static(text.as_bytes())
    };
    Response::builder()
        .status(StatusCode::SERVICE_UNAVAILABLE)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, text.len().to_string())
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::RETRY_AFTER, RETRY_SECONDS)
        .header("x-error-code", "service_recovering")
        .body(Full::new(bytes).map_err(|never| match never {}).boxed())
        .expect("static recovery response")
}

async fn forward(
    mut request: Request<Incoming>,
    client: IpAddr,
    upstream: &Upstream,
    plain: bool,
) -> anyhow::Result<Response<Body>> {
    let upgrade = upgrade_of(request.headers());
    let near = upgrade.is_some().then(|| hyper::upgrade::on(&mut request));
    // The programs of the cluster have their own way to these.
    if request.uri().path().starts_with(INTERNAL) {
        let mut response = Response::new(BoxBody::default());
        *response.status_mut() = StatusCode::NOT_FOUND;
        return Ok(response);
    }
    // The target of a proxy request names a server; ours is always the same.
    let path = request.uri().path_and_query();
    *request.uri_mut() = path.map_or("/", |path| path.as_str()).parse()?;
    clean_request(
        request.headers_mut(),
        client,
        &upstream.trusted_proxies,
        upgrade.as_ref(),
        plain,
    )?;

    let mut sender = speak(upstream.connect().await?).await?;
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
    trusted_proxies: &[ipnet::IpNet],
    upgrade: Option<&HeaderValue>,
    plain: bool,
) -> anyhow::Result<()> {
    strip_connection(headers);
    let forwarded: Vec<_> = if plain {
        let mut chain: Vec<_> = headers.get_all("x-forwarded-for").iter().cloned().collect();
        if chain.is_empty() {
            chain.extend(headers.get("x-real-ip").cloned());
        }
        chain
    } else {
        Vec::new()
    };
    // The old entry hands the whole chain on; the server judges its proxies.
    let client = if plain {
        client
    } else {
        forwarded_client(headers, client, trusted_proxies)
    };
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
    for hop in forwarded {
        headers.append("x-forwarded-for", hop);
    }
    headers.append("x-forwarded-for", client.to_string().parse()?);
    headers.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if plain { "http" } else { "https" }),
    );
    if let Some(upgrade) = upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, upgrade.clone());
    }
    Ok(())
}

fn forwarded_client(headers: &HeaderMap, peer: IpAddr, proxies: &[ipnet::IpNet]) -> IpAddr {
    let peer = peer.to_canonical();
    let trusted = |ip: IpAddr| proxies.iter().any(|network| network.contains(&ip));
    if !trusted(peer) {
        return peer;
    }
    let mut hops = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        let Ok(value) = value.to_str() else {
            return peer;
        };
        if value.len() > 4096 {
            return peer;
        }
        for hop in value.split(',') {
            let Ok(ip) = hop.trim().parse::<IpAddr>() else {
                return peer;
            };
            hops.push(ip.to_canonical());
            if hops.len() > 32 {
                return peer;
            }
        }
    }
    let mut client = peer;
    for hop in hops.into_iter().rev() {
        if !trusted(client) {
            break;
        }
        client = hop;
    }
    client
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::{certificates::Certificates, node_tests::prepared};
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

    #[test]
    fn keeps_the_compose_proxy_chain_with_the_actual_peer_last() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("192.0.2.10"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        let peer = "192.0.2.20".parse().unwrap();
        let mut cluster = headers.clone();

        clean_request(&mut headers, peer, &[], None, true).unwrap();
        let chain: Vec<_> = headers
            .get_all("x-forwarded-for")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(chain, vec!["192.0.2.10", "192.0.2.20"]);
        assert_eq!(headers["x-forwarded-proto"], "http");

        clean_request(&mut cluster, peer, &[], None, false).unwrap();
        assert_eq!(cluster.get_all("x-forwarded-for").iter().count(), 1);
        assert_eq!(cluster["x-forwarded-for"], "192.0.2.20");
    }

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
        let dir = tempfile::tempdir().unwrap();
        let store = prepared(dir.path()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let entry = listener.local_addr().unwrap();
        let upstream = Arc::new(Upstream::fixed(server, &store));
        let domain = DomainEntry::new(store.clone(), None);
        tokio::spawn(serve(
            listener,
            store.watch_tls(),
            upstream,
            dir.path().to_owned(),
            domain,
        ));
        Lab {
            entry,
            certificates: store.get().certificates,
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

    #[test]
    fn only_trusted_proxies_can_supply_the_client_address() {
        let peer = "10.0.0.1".parse().unwrap();
        let proxies = ["10.0.0.0/24".parse().unwrap()];
        let mut headers = HeaderMap::new();
        headers.append("x-forwarded-for", HeaderValue::from_static("192.0.2.5"));
        headers.append(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.1, 10.0.0.2"),
        );
        headers.insert("x-real-ip", HeaderValue::from_static("192.0.2.6"));

        let mut direct = headers.clone();
        clean_request(&mut direct, peer, &[], None, false).unwrap();
        assert_eq!(direct["x-forwarded-for"], "10.0.0.1");
        assert!(!direct.contains_key("x-real-ip"));

        let mut proxied = headers.clone();
        clean_request(&mut proxied, peer, &proxies, None, false).unwrap();
        assert_eq!(proxied["x-forwarded-for"], "203.0.113.1");
        assert_eq!(proxied.get_all("x-forwarded-for").iter().count(), 1);

        headers.append("x-forwarded-for", HeaderValue::from_static("invalid"));
        clean_request(&mut headers, peer, &proxies, None, false).unwrap();
        assert_eq!(headers["x-forwarded-for"], "10.0.0.1");
    }

    #[tokio::test]
    async fn the_paths_of_node_programs_are_not_reached_from_outside() {
        let app = Router::new().fallback(any(|| async { "reached" }));
        let lab = lab(app).await;
        let ask = async |path: &str| {
            let request = lab.client().post(lab.url(path));
            request.send().await.unwrap().text().await.unwrap()
        };
        assert_eq!(ask("/api/setup").await, "reached");
        for path in ["/sync", "/join?x=1", "", "/../cluster/sync"] {
            assert_eq!(ask(&format!("{INTERNAL}{path}")).await, "", "{path}");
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
        let dir = tempfile::tempdir().unwrap();
        let store = prepared(dir.path()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let entry = listener.local_addr().unwrap();
        let known = place.clone();
        let lookup = move || -> BoxFuture<'static, _> {
            let address = *known.lock().unwrap();
            Box::pin(async move { Ok(address) })
        };
        let upstream = Arc::new(Upstream::local(Box::new(lookup), &store));
        let lab = Lab {
            entry,
            certificates: store.get().certificates,
        };
        let domain = DomainEntry::new(store.clone(), None);
        tokio::spawn(serve(
            listener,
            store.watch_tls(),
            upstream,
            dir.path().to_owned(),
            domain,
        ));
        let client = lab.client();
        let answer = client
            .get(lab.url("/workspaces/1?tab=active"))
            .header(header::ACCEPT, "text/html,application/xhtml+xml,*/*;q=0.8")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            answer.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(answer.headers()[header::RETRY_AFTER], RETRY_SECONDS);
        let page = answer.text().await.unwrap();
        assert!(page.contains(&format!(
            r#"http-equiv="refresh" content="{RETRY_SECONDS}""#
        )));
        assert!(page.contains(r#"lang="zh-CN""#));
        assert!(page.contains(r#"lang="en""#));
        assert_eq!(page.matches("ferry cluster status").count(), 2);
        assert!(!page.contains("127.0.0.1"));
        assert!(!page.contains("src="));

        let answer = client
            .post(lab.url("/api/workspaces/1"))
            .header(header::ACCEPT, "text/html")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(answer.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(answer.headers()["x-error-code"], "service_recovering");
        assert_eq!(
            answer.json::<serde_json::Value>().await.unwrap(),
            serde_json::json!({"error":"The service is recovering."})
        );

        let answer = client.get(lab.url("/assets/main.js")).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            answer.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        let answer = client.head(lab.url("/api/ready")).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(answer.bytes().await.unwrap().is_empty());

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
