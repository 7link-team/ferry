use super::{Body, HEADERS, Upstream};
use crate::cluster::{
    journal,
    node::{Health, Store},
};
use ferry_protocol::cluster::domain::{
    self, Certificate, Challenge, EntryReply, EntryReport, HTTP_PATH, Status,
};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, StatusCode, body::Bytes, header};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use tokio_rustls::rustls::{
    ServerConfig,
    crypto::CertifiedKey,
    server::{ClientHello, ResolvesServerCert},
};

const FILE: &str = "domain-certificate.json";
const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Default, Deserialize, Serialize)]
struct Saved {
    cluster: String,
    active: Option<Certificate>,
    staged: Option<Certificate>,
}

pub(in crate::cluster) struct DomainEntry {
    saved: watch::Sender<Saved>,
    challenge: watch::Sender<Option<Challenge>>,
    ready: watch::Sender<Vec<IpAddr>>,
    web: Mutex<Option<Web>>,
    store: Arc<Store>,
    https: Option<watch::Receiver<Health>>,
}

struct Web {
    domain: String,
    until: i64,
    key: Arc<CertifiedKey>,
    config: Option<(Arc<ServerConfig>, Arc<ServerConfig>)>,
}

#[derive(Debug)]
struct SelectCert {
    domain: String,
    key: Arc<CertifiedKey>,
    fallback: Arc<dyn ResolvesServerCert>,
}

impl ResolvesServerCert for SelectCert {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if hello
            .server_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(&self.domain))
        {
            return Some(self.key.clone());
        }
        self.fallback.resolve(hello)
    }
}

impl DomainEntry {
    pub(super) fn new(store: Arc<Store>, https: Option<watch::Receiver<Health>>) -> Arc<Self> {
        let cluster = store.get().cluster_id;
        let mut saved = std::fs::read(store.dir.join(FILE))
            .ok()
            .and_then(|bytes| journal::decode::<Saved>(&bytes).ok())
            .filter(|saved| saved.cluster == cluster)
            .unwrap_or_else(|| Saved {
                cluster,
                ..Saved::default()
            });
        let web = saved
            .active
            .as_ref()
            .and_then(|active| checked(active).ok());
        if web.is_none() {
            saved.active = None;
        }
        if saved
            .staged
            .as_ref()
            .is_some_and(|stage| checked(stage).is_err())
        {
            saved.staged = None;
        }
        Arc::new(Self {
            saved: watch::Sender::new(saved),
            challenge: watch::Sender::new(None),
            ready: watch::Sender::new(Vec::new()),
            web: Mutex::new(web),
            store,
            https,
        })
    }

    pub(super) fn web(&self, fallback: &Arc<ServerConfig>) -> Arc<ServerConfig> {
        let mut web = self
            .web
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(web) = web.as_mut().filter(|web| web.until > now()) else {
            return fallback.clone();
        };
        if let Some((peer, config)) = &web.config
            && Arc::ptr_eq(peer, fallback)
        {
            return config.clone();
        }
        let mut config = (**fallback).clone();
        config.cert_resolver = Arc::new(SelectCert {
            domain: web.domain.clone(),
            key: web.key.clone(),
            fallback: fallback.cert_resolver.clone(),
        });
        let config = Arc::new(config);
        web.config = Some((fallback.clone(), config.clone()));
        config
    }

    fn report(&self) -> EntryReport {
        let node = self.store.get();
        let ready = self.ready.borrow();
        let all_bound = !node.binds.is_empty() && node.binds.iter().all(|ip| ready.contains(ip));
        let https_ready = self
            .https
            .as_ref()
            .is_some_and(|health| *health.borrow() == Health::Ready);
        let saved = self.saved.borrow();
        let now = now();
        EntryReport {
            challenge: all_bound
                .then(|| self.challenge.borrow().clone())
                .flatten()
                .filter(|challenge| challenge.expires_at > now),
            staged: saved
                .staged
                .as_ref()
                .filter(|item| https_ready && item.valid_until > now)
                .map(|item| item.generation),
            active: saved
                .active
                .as_ref()
                .filter(|item| https_ready && item.valid_until > now)
                .map(|item| item.generation),
            claim: all_bound && https_ready,
        }
    }

    fn accept(&self, dir: &Path, reply: &EntryReply) -> anyhow::Result<()> {
        self.challenge.send_if_modified(|old| {
            let next = &reply.challenge;
            if old == next {
                return false;
            }
            old.clone_from(next);
            true
        });
        let mut saved = self.saved.borrow().clone();
        let staged = reply.staged.as_ref().or_else(|| {
            saved
                .staged
                .as_ref()
                .filter(|cert| Some(cert.generation) == reply.staging_generation)
        });
        let active = reply.active.as_ref();
        let changed_active = active.is_some_and(|active| saved.active.as_ref() != Some(active))
            || (reply.active_generation.is_none() && saved.active.is_some());
        if !changed_active && saved.staged.as_ref() == staged {
            return Ok(());
        }
        if let Some(stage) = staged.filter(|stage| saved.staged.as_ref() != Some(*stage)) {
            checked(stage)?;
        }
        let web = active.filter(|_| changed_active).map(checked).transpose()?;
        if changed_active {
            saved.active.clone_from(&reply.active);
        }
        saved.staged = staged.cloned();
        journal::write_versioned(dir, FILE, &saved)?;
        if changed_active {
            *self
                .web
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = web;
        }
        self.saved.send_replace(saved);
        Ok(())
    }
}

fn checked(certificate: &Certificate) -> anyhow::Result<Web> {
    let (key, until) = domain::validation::check(certificate)?;
    anyhow::ensure!(
        until == certificate.valid_until,
        "certificate expiry does not match"
    );
    Ok(Web {
        domain: certificate.domain.clone(),
        key: Arc::new(key),
        until,
        config: None,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

pub(in crate::cluster) fn start_domain(
    dir: &Path,
    store: Arc<Store>,
    upstream: Arc<Upstream>,
    https: watch::Receiver<Health>,
) -> Arc<DomainEntry> {
    let entry = DomainEntry::new(store, Some(https));
    tokio::spawn(bind_all(entry.clone()));
    tokio::spawn(synchronize(dir.to_owned(), entry.clone(), upstream));
    entry
}

async fn synchronize(dir: PathBuf, entry: Arc<DomainEntry>, upstream: Arc<Upstream>) {
    loop {
        let node = entry.store.get();
        if node.removed {
            return;
        }
        if !node.id.is_empty() {
            let report = entry.report();
            if let Ok(reply) = upstream
                .call_as::<EntryReply>(&node, domain::ENTRY, &report)
                .await
            {
                if entry.accept(&dir, &reply).is_err() {
                    tracing::warn!(
                        "{}",
                        crate::cluster::i18n::text("clusterDomainCertificateInvalid")
                    );
                }
            }
        }
        tokio::time::sleep(INTERVAL).await;
    }
}

pub(in crate::cluster) async fn set_domain_certificate(
    store: &Store,
    upstream: &Upstream,
    request: &domain::Request,
) -> anyhow::Result<Status> {
    upstream.call_as(&store.get(), domain::LOCAL, request).await
}

async fn bind_all(entry: Arc<DomainEntry>) {
    let mut listeners = BTreeMap::<IpAddr, JoinHandle<()>>::new();
    loop {
        let node = entry.store.get();
        listeners.retain(|ip, task| {
            let keep = !node.removed && node.binds.contains(ip) && !task.is_finished();
            if !keep {
                task.abort();
            }
            keep
        });
        if node.removed {
            entry.ready.send_replace(Vec::new());
            return;
        }
        for ip in &node.binds {
            // Port 80 can be the address of the Compose installation moved here.
            let taken = node.compose.as_ref().is_some_and(|old| old.port == 80);
            if !taken
                && !listeners.contains_key(ip)
                && let Ok(listener) = TcpListener::bind(SocketAddr::new(*ip, 80)).await
            {
                listeners.insert(*ip, tokio::spawn(serve_http(listener, entry.clone())));
            }
        }
        entry
            .ready
            .send_replace(listeners.keys().copied().collect());
        tokio::time::sleep(INTERVAL).await;
    }
}

async fn serve_http(listener: TcpListener, entry: Arc<DomainEntry>) {
    while let Ok((stream, _)) = listener.accept().await {
        let local = stream.local_addr().ok();
        let entry = entry.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(|request| {
                let entry = entry.clone();
                async move {
                    let challenge = entry.challenge.borrow().clone();
                    let saved = entry.saved.borrow();
                    let node = entry.store.get();
                    let domain = saved
                        .active
                        .as_ref()
                        .filter(|certificate| certificate.valid_until > now())
                        .map(|certificate| certificate.domain.as_str())
                        .or(node.arguments.domain.as_deref());
                    let ip = local.map(|address| address.ip());
                    let addressed_ip = request_host(&request)
                        .and_then(|host| {
                            host.host().trim_matches(['[', ']']).parse::<IpAddr>().ok()
                        })
                        .filter(|ip| {
                            node.arguments.private_ip.contains(ip)
                                || node.arguments.public_ip.contains(ip)
                        })
                        .or(ip);
                    Ok::<_, Infallible>(answer(
                        &request,
                        challenge.as_ref(),
                        domain,
                        addressed_ip,
                        node.arguments.port,
                    ))
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADERS)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

fn request_host<B>(request: &Request<B>) -> Option<hyper::http::uri::Authority> {
    request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse().ok())
}

fn answer<B>(
    request: &Request<B>,
    challenge: Option<&Challenge>,
    domain: Option<&str>,
    local: Option<IpAddr>,
    port: u16,
) -> Response<Body> {
    let response = |status, body| {
        let mut response = Response::new(Full::new(body).map_err(|never| match never {}).boxed());
        *response.status_mut() = status;
        response
    };
    if let Some(token) = request.uri().path().strip_prefix(HTTP_PATH) {
        let host = request_host(request);
        let found = challenge.filter(|challenge| {
            challenge.expires_at > now()
                && challenge.token == token
                && host
                    .as_ref()
                    .is_some_and(|host| host.host().eq_ignore_ascii_case(&challenge.domain))
        });
        return match found {
            Some(challenge) if request.method() == hyper::Method::GET => {
                let mut reply = response(
                    StatusCode::OK,
                    Bytes::copy_from_slice(challenge.value.as_bytes()),
                );
                reply.headers_mut().insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("text/plain"),
                );
                reply
            }
            _ => response(StatusCode::NOT_FOUND, Bytes::new()),
        };
    }
    let host = domain
        .filter(|name| domain::domain_name(name))
        .map(|name| format!("{name}:{port}"))
        .or_else(|| local.map(|ip| SocketAddr::new(ip, port).to_string()));
    let path = request
        .uri()
        .path_and_query()
        .map_or("/", |path| path.as_str());
    let target =
        host.and_then(|host| header::HeaderValue::from_str(&format!("https://{host}{path}")).ok());
    let Some(target) = target else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    let mut reply = response(StatusCode::PERMANENT_REDIRECT, Bytes::new());
    reply.headers_mut().insert(header::LOCATION, target);
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unsetting_the_domain_clears_the_saved_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let entry = DomainEntry::new(crate::cluster::node_tests::prepared(dir.path()).await, None);
        entry.saved.send_modify(|saved| {
            saved.active = Some(Certificate {
                generation: 1,
                domain: "entry.example".into(),
                certificate: String::new(),
                private_key: ferry_protocol::cluster::Secret(String::new()),
                valid_until: i64::MAX,
            });
        });
        let mut reply = EntryReply {
            status: Status {
                active_domain: Some("entry.example".into()),
                ..Status::default()
            },
            challenge: None,
            staging_generation: None,
            staged: None,
            active_generation: Some(1),
            active: None,
        };
        entry.accept(dir.path(), &reply).unwrap();
        assert!(entry.saved.borrow().active.is_some());
        reply.status.active_domain = None;
        reply.active_generation = None;
        entry.accept(dir.path(), &reply).unwrap();
        assert!(entry.saved.borrow().active.is_none());
    }

    #[test]
    fn matching_host_and_live_token_are_required_and_other_paths_redirect() {
        let challenge = Challenge {
            generation: 3,
            token: "test-token".into(),
            value: "test-token.test-proof".into(),
            domain: "cluster.example".into(),
            expires_at: i64::MAX,
        };
        let get = |path: &str, host: &str| {
            let request = Request::get(path)
                .header(header::HOST, host)
                .body(())
                .unwrap();
            answer(
                &request,
                Some(&challenge),
                Some("cluster.example"),
                None,
                8443,
            )
        };
        let path = format!("{HTTP_PATH}test-token");
        assert_eq!(get(&path, "Cluster.example").status(), StatusCode::OK);
        assert_eq!(get(&path, "other.example").status(), StatusCode::NOT_FOUND);
        assert_eq!(
            get(&format!("{HTTP_PATH}other"), "cluster.example").status(),
            StatusCode::NOT_FOUND
        );
        let redirect = get("/hello?next=1", "untrusted.example");
        assert_eq!(redirect.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            redirect.headers()[header::LOCATION],
            "https://cluster.example:8443/hello?next=1"
        );
        let expired = Challenge {
            expires_at: 0,
            ..challenge
        };
        let request = Request::get(&path)
            .header(header::HOST, "cluster.example")
            .body(())
            .unwrap();
        assert_eq!(
            answer(&request, Some(&expired), None, None, 443).status(),
            StatusCode::NOT_FOUND
        );
    }
}
