//! ACME HTTP-01 over the existing HTTPS client and P-256 signer.
use super::domain::{Grant, OrderChange};
use crate::error::ApiError;
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use ferry_protocol::cluster::{
    Secret, certificates,
    domain::{Challenge, DIRECTORY_ENV, Failure},
};
use reqwest::{Client, Response, Url, header, redirect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{net::IpAddr, time::Duration};

const DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";
const WAIT: Duration = Duration::from_secs(2);
const REQUEST: Duration = Duration::from_secs(8);
const MAX_REPLY: usize = 128 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Directory {
    new_nonce: String,
    new_account: String,
    new_order: String,
}

#[derive(Serialize)]
struct Jwk {
    crv: &'static str,
    kty: &'static str,
    x: String,
    y: String,
}

struct Account {
    http: Client,
    origin: Url,
    directory: Directory,
    key: Secret,
    jwk: Jwk,
    kid: Option<String>,
}

#[derive(Deserialize)]
struct Order {
    status: String,
    #[serde(default)]
    authorizations: Vec<String>,
    #[serde(default)]
    finalize: String,
    certificate: Option<String>,
}

#[derive(Deserialize)]
struct Authorization {
    status: String,
    identifier: Identifier,
    #[serde(default)]
    wildcard: bool,
    #[serde(default)]
    challenges: Vec<HttpChallenge>,
}

#[derive(Deserialize)]
struct Identifier {
    #[serde(rename = "type")]
    kind: String,
    value: String,
}

#[derive(Deserialize)]
struct HttpChallenge {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    token: String,
}

fn http() -> anyhow::Result<Client> {
    let mut builder = Client::builder()
        .timeout(REQUEST)
        .redirect(redirect::Policy::none())
        .no_proxy();
    for certificate in rustls_native_certs::load_native_certs().certs {
        if let Ok(certificate) = reqwest::Certificate::from_der(certificate.as_ref()) {
            builder = builder.add_root_certificate(certificate);
        }
    }
    Ok(builder.build()?)
}

fn directory_url(text: &str) -> anyhow::Result<Url> {
    let url = Url::parse(text)?;
    let local = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && local),
        "invalid ACME directory scheme"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "invalid ACME directory URL"
    );
    Ok(url)
}

async fn body(mut response: Response, limit: usize) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= limit,
            "ACME response is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn location(response: &Response) -> anyhow::Result<String> {
    Ok(response
        .headers()
        .get(header::LOCATION)
        .context("missing ACME location")?
        .to_str()?
        .to_owned())
}

impl Account {
    async fn open(url: &str, key: Secret) -> anyhow::Result<Self> {
        let origin = directory_url(url)?;
        let http = http()?;
        let response = http.get(origin.clone()).send().await?;
        ensure!(response.status().is_success(), "ACME directory unavailable");
        let directory = serde_json::from_slice(&body(response, MAX_REPLY).await?)?;
        let (x, y) = certificates::p256_coordinates(&key.0)?;
        let jwk = Jwk {
            crv: "P-256",
            kty: "EC",
            x: BASE64.encode(x),
            y: BASE64.encode(y),
        };
        Ok(Self {
            http,
            origin,
            directory,
            key,
            jwk,
            kid: None,
        })
    }

    fn endpoint(&self, url: &str) -> anyhow::Result<Url> {
        let url = directory_url(url)?;
        ensure!(
            url.origin() == self.origin.origin(),
            "unexpected ACME origin"
        );
        Ok(url)
    }

    async fn post(&self, url: &str, payload: Option<Value>) -> anyhow::Result<Response> {
        self.post_checked(url, payload, || std::future::ready(Ok(true)))
            .await
    }

    async fn post_checked<Fut>(
        &self,
        url: &str,
        payload: Option<Value>,
        mut permitted: impl FnMut() -> Fut,
    ) -> anyhow::Result<Response>
    where
        Fut: Future<Output = Result<bool, ApiError>>,
    {
        let endpoint = self.endpoint(url)?;
        let encoded = match payload {
            Some(payload) => BASE64.encode(serde_json::to_vec(&payload)?),
            None => String::new(),
        };
        for _ in 0..3 {
            let response = self
                .http
                .head(self.endpoint(&self.directory.new_nonce)?)
                .send()
                .await?;
            ensure!(response.status().is_success(), "ACME nonce request failed");
            let nonce = response
                .headers()
                .get("replay-nonce")
                .context("missing ACME nonce")?
                .to_str()?;
            let mut protected = json!({"alg": "ES256", "nonce": nonce, "url": endpoint.as_str()});
            match &self.kid {
                Some(kid) => protected["kid"] = json!(kid),
                None => protected["jwk"] = serde_json::to_value(&self.jwk)?,
            }
            let protected = BASE64.encode(serde_json::to_vec(&protected)?);
            let signed = format!("{protected}.{encoded}");
            let signature =
                BASE64.encode(certificates::sign_es256(&self.key.0, signed.as_bytes())?);
            ensure!(
                matches!(permitted().await, Ok(true)),
                "ACME submission is no longer permitted"
            );
            let response = self
                .http
                .post(endpoint.clone())
                .header(header::CONTENT_TYPE, "application/jose+json")
                .json(&json!({"protected": protected, "payload": encoded, "signature": signature}))
                .send()
                .await?;
            if response.status().is_success() {
                return Ok(response);
            }
            let problem: Value = serde_json::from_slice(&body(response, MAX_REPLY).await?)?;
            ensure!(
                problem["type"] == "urn:ietf:params:acme:error:badNonce",
                "ACME request refused"
            );
        }
        anyhow::bail!("ACME nonce repeatedly refused")
    }

    async fn register(&mut self) -> anyhow::Result<()> {
        let response = self
            .post(
                &self.directory.new_account,
                Some(json!({"termsOfServiceAgreed": true})),
            )
            .await?;
        let account = location(&response)?;
        self.endpoint(&account)?;
        self.kid = Some(account);
        Ok(())
    }

    async fn order(&self, domain: &str) -> anyhow::Result<(String, Order)> {
        let response = self
            .post(
                &self.directory.new_order,
                Some(json!({
                    "identifiers": [{"type": "dns", "value": domain}]
                })),
            )
            .await?;
        let url = location(&response)?;
        Ok((
            url,
            serde_json::from_slice(&body(response, MAX_REPLY).await?)?,
        ))
    }

    async fn read<T: serde::de::DeserializeOwned>(&self, url: &str) -> anyhow::Result<T> {
        Ok(serde_json::from_slice(
            &body(self.post(url, None).await?, MAX_REPLY).await?,
        )?)
    }
}

pub(super) async fn issue<F, Fut>(grant: Grant, mut update: F) -> Result<(), Failure>
where
    F: FnMut(OrderChange) -> Fut,
    Fut: Future<Output = Result<bool, ApiError>>,
{
    let directory = std::env::var(DIRECTORY_ENV).unwrap_or_else(|_| DIRECTORY.to_owned());
    issue_at(&directory, grant, &mut update).await
}

async fn permission<F, Fut>(update: &mut F, change: OrderChange) -> Result<(), Failure>
where
    F: FnMut(OrderChange) -> Fut,
    Fut: Future<Output = Result<bool, ApiError>>,
{
    match update(change).await {
        Ok(true) => Ok(()),
        _ => Err(Failure::LeaseExpired),
    }
}

async fn issue_at<F, Fut>(directory: &str, grant: Grant, update: &mut F) -> Result<(), Failure>
where
    F: FnMut(OrderChange) -> Fut,
    Fut: Future<Output = Result<bool, ApiError>>,
{
    permission(update, OrderChange::CheckLease).await?;
    let mut account = Account::open(directory, grant.account_key)
        .await
        .map_err(|_| Failure::Directory)?;
    permission(update, OrderChange::CheckLease).await?;
    account.register().await.map_err(|_| Failure::Order)?;
    permission(update, OrderChange::CheckLease).await?;
    let (url, mut order) = account
        .order(&grant.domain)
        .await
        .map_err(|_| Failure::Order)?;
    permission(
        update,
        OrderChange::Open {
            order_url: url.clone(),
        },
    )
    .await?;
    if order.status == "pending" {
        let [authorization] = order.authorizations.as_slice() else {
            return Err(Failure::Order);
        };
        let auth: Authorization = account
            .read(authorization)
            .await
            .map_err(|_| Failure::Order)?;
        if auth.wildcard || auth.identifier.kind != "dns" || auth.identifier.value != grant.domain {
            return Err(Failure::Order);
        }
        if auth.status == "pending" {
            let challenge = auth
                .challenges
                .into_iter()
                .find(|challenge| challenge.kind == "http-01")
                .ok_or(Failure::Order)?;
            let thumbprint = BASE64.encode(Sha256::digest(
                serde_json::to_vec(&account.jwk).map_err(|_| Failure::Order)?,
            ));
            let challenge_body = Challenge {
                generation: grant.generation,
                domain: grant.domain.clone(),
                value: format!("{}.{thumbprint}", challenge.token),
                token: challenge.token,
                expires_at: 0,
            };
            if !challenge_body.valid() {
                return Err(Failure::Order);
            }
            permission(update, OrderChange::Challenge(challenge_body.clone())).await?;
            let mut ready = false;
            for _ in 0..40 {
                permission(update, OrderChange::CheckLease).await?;
                if update(OrderChange::CheckChallenge)
                    .await
                    .map_err(|_| Failure::LeaseExpired)?
                {
                    ready = true;
                    break;
                }
                tokio::time::sleep(WAIT).await;
            }
            if !ready {
                return Err(Failure::EntriesUnavailable);
            }
            account
                .post_checked(&challenge.url, Some(json!({})), || {
                    update(OrderChange::CheckChallenge)
                })
                .await
                .map_err(|_| Failure::Validation)?;
        } else if auth.status != "valid" {
            return Err(Failure::Validation);
        }
    }
    let mut private_key = None;
    for _ in 0..60 {
        permission(update, OrderChange::CheckLease).await?;
        match order.status.as_str() {
            "ready" if private_key.is_none() => {
                let (key, csr) =
                    certificates::domain_csr(&grant.domain).map_err(|_| Failure::Order)?;
                let response = account
                    .post_checked(
                        &order.finalize,
                        Some(json!({"csr": BASE64.encode(csr)})),
                        || update(OrderChange::CheckLease),
                    )
                    .await
                    .map_err(|_| Failure::Order)?;
                private_key = Some(Secret(key));
                order = serde_json::from_slice(
                    &body(response, MAX_REPLY)
                        .await
                        .map_err(|_| Failure::Order)?,
                )
                .map_err(|_| Failure::Order)?;
                continue;
            }
            "pending" | "ready" | "processing" => {}
            "valid" => {
                let remote = order.certificate.as_deref().ok_or(Failure::Order)?;
                let response = account
                    .post(remote, None)
                    .await
                    .map_err(|_| Failure::Order)?;
                let pem = body(response, MAX_REPLY)
                    .await
                    .map_err(|_| Failure::IssuedCertificateInvalid)?;
                let certificate =
                    String::from_utf8(pem).map_err(|_| Failure::IssuedCertificateInvalid)?;
                let private_key = private_key.ok_or(Failure::Order)?;
                return permission(
                    update,
                    OrderChange::Stage {
                        certificate,
                        private_key,
                    },
                )
                .await;
            }
            _ => return Err(Failure::Validation),
        }
        tokio::time::sleep(WAIT).await;
        order = account.read(&url).await.map_err(|_| Failure::Order)?;
    }
    Err(Failure::Validation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::{StatusCode, Uri},
        response::{IntoResponse, Response as HttpResponse},
        routing::{get, head, post},
    };
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    };

    const DOMAIN: &str = "cluster.example";
    const TOKEN: &str = "0123456789abcdefghijkl";

    #[derive(Default)]
    struct Progress {
        ready: AtomicBool,
        submitted: AtomicBool,
        staged: AtomicBool,
        nonce: AtomicUsize,
        public_key: Mutex<Vec<u8>>,
        thumbprint: Mutex<String>,
    }

    #[derive(Clone)]
    struct Mock {
        base: String,
        progress: Arc<Progress>,
    }

    impl Mock {
        fn url(&self, path: &str) -> String {
            format!("{}{path}", self.base)
        }

        fn location(&self, path: &str, value: Value) -> HttpResponse {
            (
                StatusCode::CREATED,
                [(header::LOCATION, self.url(path))],
                Json(value),
            )
                .into_response()
        }
    }

    async fn directory(State(mock): State<Mock>) -> Json<Value> {
        Json(json!({
            "newNonce": mock.url("/nonce"),
            "newAccount": mock.url("/account"),
            "newOrder": mock.url("/order"),
        }))
    }

    async fn nonce(State(mock): State<Mock>) -> HttpResponse {
        let nonce = mock.progress.nonce.fetch_add(1, Relaxed) + 1;
        (
            StatusCode::NO_CONTENT,
            [("replay-nonce", BASE64.encode(nonce.to_be_bytes()))],
        )
            .into_response()
    }

    async fn signed(State(mock): State<Mock>, uri: Uri, Json(input): Json<Value>) -> HttpResponse {
        let token = input["protected"].as_str().unwrap();
        let payload = input["payload"].as_str().unwrap();
        let signature = BASE64.decode(input["signature"].as_str().unwrap()).unwrap();
        let protected: Value = serde_json::from_slice(&BASE64.decode(token).unwrap()).unwrap();
        assert_eq!(protected["alg"], "ES256");
        assert_eq!(protected["url"], mock.url(uri.path()));
        assert_eq!(
            protected["nonce"],
            BASE64.encode(mock.progress.nonce.load(Relaxed).to_be_bytes())
        );
        if uri.path() == "/account" {
            let jwk = &protected["jwk"];
            assert_eq!(jwk["crv"], "P-256");
            assert_eq!(jwk["kty"], "EC");
            let mut key = vec![4];
            key.extend(BASE64.decode(jwk["x"].as_str().unwrap()).unwrap());
            key.extend(BASE64.decode(jwk["y"].as_str().unwrap()).unwrap());
            *mock.progress.public_key.lock().unwrap() = key;
            let thumbprint = BASE64.encode(Sha256::digest(serde_json::to_vec(jwk).unwrap()));
            *mock.progress.thumbprint.lock().unwrap() = thumbprint;
        } else {
            assert_eq!(protected["kid"], mock.url("/account/1"));
        }
        UnparsedPublicKey::new(
            &ECDSA_P256_SHA256_FIXED,
            mock.progress.public_key.lock().unwrap().as_slice(),
        )
        .verify(format!("{token}.{payload}").as_bytes(), &signature)
        .unwrap();
        let value = || serde_json::from_slice::<Value>(&BASE64.decode(payload).unwrap()).unwrap();
        match uri.path() {
            "/account" => {
                assert_eq!(value(), json!({"termsOfServiceAgreed": true}));
                mock.location("/account/1", json!({}))
            }
            "/order" => {
                assert_eq!(
                    value(),
                    json!({"identifiers": [{"type": "dns", "value": DOMAIN}]})
                );
                mock.location(
                    "/order/1",
                    json!({"status": "pending", "authorizations": [mock.url("/authorization")]}),
                )
            }
            "/authorization" => {
                assert!(payload.is_empty());
                Json(json!({"status": "pending", "identifier": {"type": "dns", "value": DOMAIN},
                    "challenges": [{"type": "http-01", "url": mock.url("/challenge"), "token": TOKEN}]})).into_response()
            }
            "/challenge" => {
                assert_eq!(value(), json!({}));
                assert!(mock.progress.ready.load(Relaxed));
                mock.progress.submitted.store(true, Relaxed);
                Json(json!({"status": "processing"})).into_response()
            }
            "/order/1" => {
                assert!(payload.is_empty());
                assert!(mock.progress.submitted.load(Relaxed));
                Json(json!({"status": "ready", "finalize": mock.url("/finalize")})).into_response()
            }
            "/finalize" => {
                let csr = BASE64.decode(value()["csr"].as_str().unwrap()).unwrap();
                assert!(
                    csr.windows(DOMAIN.len())
                        .any(|bytes| bytes == DOMAIN.as_bytes())
                );
                Json(json!({"status": "valid", "certificate": mock.url("/certificate")}))
                    .into_response()
            }
            "/certificate" => {
                assert!(payload.is_empty());
                "mock certificate".into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    #[tokio::test]
    async fn signs_acme_requests_and_waits_for_the_entry_gate_before_submitting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let progress = Arc::new(Progress::default());
        let mock = Mock {
            base: base.clone(),
            progress: progress.clone(),
        };
        let router = Router::new()
            .route("/directory", get(directory))
            .route("/nonce", head(nonce))
            .route("/{action}", post(signed))
            .route("/{action}/{id}", post(signed))
            .with_state(mock);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let grant = Grant {
            generation: 7,
            domain: DOMAIN.into(),
            account_key: Secret(certificates::create_key().unwrap()),
        };
        let mut checks = 0;
        let mut update = |change| {
            let allowed = match change {
                OrderChange::Challenge(challenge) => {
                    assert_eq!(challenge.token, TOKEN);
                    assert_eq!(
                        challenge.value,
                        format!("{TOKEN}.{}", progress.thumbprint.lock().unwrap())
                    );
                    assert_eq!(challenge.generation, 7);
                    true
                }
                OrderChange::CheckChallenge => {
                    assert!(!progress.submitted.load(Relaxed));
                    checks += 1;
                    progress.ready.store(checks >= 2, Relaxed);
                    checks >= 2
                }
                OrderChange::Stage {
                    certificate,
                    private_key,
                } => {
                    assert_eq!(certificate, "mock certificate");
                    assert!(progress.submitted.load(Relaxed));
                    assert!(certificates::p256_coordinates(&private_key.0).is_ok());
                    progress.staged.store(true, Relaxed);
                    true
                }
                OrderChange::Open { .. } | OrderChange::CheckLease => true,
                OrderChange::Failed(_) => false,
            };
            std::future::ready(Ok(allowed))
        };
        let result = issue_at(&format!("{base}/directory"), grant, &mut update).await;
        server.abort();
        assert_eq!(result, Ok(()));
        assert!(progress.staged.load(Relaxed));
    }
}
