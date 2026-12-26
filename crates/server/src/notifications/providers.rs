#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::post};
    #[tokio::test]
    async fn fixed_payload_and_provider_responses() {
        let app = Router::new()
            .route(
                "/token",
                post(|| async { Json(json!({"access_token":"auth"})) }),
            )
            .route(
                "/v1/projects/test/messages:send",
                post(|Json(v): Json<Value>| async move {
                    assert_eq!(v["message"]["data"], json!({"v":"1","b":"b","e":"e"}));
                    assert_eq!(v["message"]["notification"], json!({"body":"notice"}));
                    Json(json!({"name":"accepted"}))
                }),
            )
            .route(
                "/3/device/aa",
                post(|Json(v): Json<Value>| async move {
                    assert_eq!(v, json!({"v":"1","b":"b","e":"e","aps":{"alert":"notice"}}));
                    StatusCode::GONE
                }),
            )
            .route(
                "/push",
                post(|Json(v): Json<Value>| async move {
                    assert_eq!(v, json!({"v":"1","b":"b","e":"e"}));
                    StatusCode::NO_CONTENT
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let p = Packet {
            binding: "b",
            event: "e",
            token: "aa",
            notice: "notice",
            expires: crate::db::now() + 60000,
        };
        let client = Client { base: Some(base) };
        let allow = || async { Ok(true) };
        assert_eq!(
            client
                .fcm(&p, "test", "assertion", allow())
                .await
                .unwrap()
                .unwrap()
                .code,
            "accepted"
        );
        assert_eq!(
            client
                .apns(&p, false, "topic", "auth", allow())
                .await
                .unwrap()
                .unwrap()
                .code,
            "invalid_token"
        );
        assert_eq!(
            client.unified(&p, allow()).await.unwrap().unwrap().code,
            "accepted"
        );
        server.abort();
    }
    #[tokio::test]
    async fn every_push_checks_after_auth_and_before_network() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        let revoked = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let oauth = revoked.clone();
        let sent = calls.clone();
        let app = Router::new()
            .route(
                "/token",
                post(move || async move {
                    oauth.store(true, Ordering::SeqCst);
                    Json(json!({"access_token":"auth"}))
                }),
            )
            .fallback(move || async move {
                sent.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let p = Packet {
            binding: "b",
            event: "e",
            token: "aa",
            notice: "notice",
            expires: db::now() + 60000,
        };
        let client = Client { base: Some(base) };
        let checks = AtomicUsize::new(0);
        let check = || async {
            checks.fetch_add(1, Ordering::SeqCst);
            Ok(!revoked.load(Ordering::SeqCst))
        };
        assert!(
            client
                .fcm(&p, "test", "assertion", check())
                .await
                .unwrap()
                .is_none()
        );
        assert!(revoked.load(Ordering::SeqCst));
        assert!(
            client
                .apns(&p, false, "topic", "auth", check())
                .await
                .unwrap()
                .is_none()
        );
        assert!(client.unified(&p, check()).await.unwrap().is_none());
        assert_eq!(checks.load(Ordering::SeqCst), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[test]
    fn only_confirmed_invalidations() {
        assert_eq!(retry_after("90"), 90000);
        assert_eq!(retry_after("-5"), 0);
        assert_eq!(classify("fcm", 429, &json!({})).code, "rate_limited");
        assert_eq!(classify("apns", 503, &json!({})).code, "provider_error");
        assert_eq!(classify("fcm", 404, &json!({})).code, "rejected");
        assert_eq!(classify("fcm", 200, &json!({})).code, "unknown");
        assert_eq!(classify("fcm",404,&json!({"error":{"details":[{"@type":"type.googleapis.com/google.firebase.fcm.v1.FcmError","errorCode":"UNREGISTERED"}]}})).code,"invalid_token");
        assert_eq!(
            classify("apns", 403, &json!({"reason":"DeviceTokenNotForTopic"})).code,
            "rejected"
        );
        assert_eq!(
            classify("apns", 403, &json!({"reason":"InvalidProviderToken"})).code,
            "auth"
        );
        assert_eq!(classify("unifiedpush", 401, &json!({})).code, "rejected");
    }
}

use super::settings::{Apns, Config, Fcm};
use crate::{db, state::AppState};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use ring::{rand::SystemRandom, signature};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

pub(super) struct Report {
    pub code: &'static str,
    pub status: Option<i32>,
    pub after_ms: i64,
}
impl Report {
    pub fn new(code: &'static str) -> Self {
        Self {
            code,
            status: None,
            after_ms: 0,
        }
    }
    pub fn outcome(&self) -> &'static str {
        match self.code {
            "accepted" => "accepted",
            "invalid_token" | "rejected" => "permanent",
            "auth" | "rate_limited" | "provider_error" => "temporary",
            _ => "unknown",
        }
    }
}

fn classify(provider: &str, status: u16, v: &Value) -> Report {
    let code = match (provider, status) {
        ("apns", 200) | ("unifiedpush", 200..=299) => "accepted",
        ("fcm", 200..=299) if v["name"].as_str().is_some_and(|n| !n.is_empty()) => "accepted",
        ("apns", 410) | ("unifiedpush", 404 | 410) => "invalid_token",
        ("fcm", 404)
            if v["error"]["details"].as_array().is_some_and(|items| {
                items.iter().any(|i| {
                    i["@type"] == "type.googleapis.com/google.firebase.fcm.v1.FcmError"
                        && i["errorCode"] == "UNREGISTERED"
                })
            }) =>
        {
            "invalid_token"
        }
        ("apns", 403)
            if matches!(
                v["reason"].as_str(),
                Some("ExpiredProviderToken" | "InvalidProviderToken" | "MissingProviderToken")
            ) =>
        {
            "auth"
        }
        ("fcm", 401)
            if v["error"]["status"] == "UNAUTHENTICATED"
                && !v["error"]["details"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|i| i["errorCode"] == "THIRD_PARTY_AUTH_ERROR")
                }) =>
        {
            "auth"
        }
        ("oauth", 400 | 401)
            if matches!(
                v["error"].as_str(),
                Some("invalid_grant" | "invalid_client" | "unauthorized_client")
            ) =>
        {
            "auth"
        }
        (_, 429) => "rate_limited",
        (_, 408) => "timeout",
        (_, 500..=599) => "provider_error",
        (_, 200..=299) => "unknown",
        _ => "rejected",
    };
    Report {
        status: Some(status.into()),
        ..Report::new(code)
    }
}
fn retry_after(v: &str) -> i64 {
    if !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()) {
        return v.parse::<i64>().unwrap_or(i64::MAX).saturating_mul(1000);
    }
    httpdate::parse_http_date(v)
        .ok()
        .and_then(|d| d.duration_since(SystemTime::now()).ok())
        .map_or(0, |d| d.as_millis() as i64 + 1)
}
async fn response(provider: &str, request: reqwest::RequestBuilder) -> (Report, Value) {
    let Ok(mut r) = request.send().await else {
        return (Report::new("unknown"), Value::Null);
    };
    let status = r.status().as_u16();
    let after_ms = r
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map_or(0, retry_after);
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = r.chunk().await {
        if chunk.len() > 65536 - bytes.len() {
            bytes.clear();
            break;
        }
        bytes.extend_from_slice(&chunk)
    }
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let mut result = classify(provider, status, &v);
    result.after_ms = after_ms;
    (result, v)
}

fn der(key: &str) -> Option<Vec<u8>> {
    let body = key
        .trim()
        .strip_prefix("-----BEGIN PRIVATE KEY-----")?
        .strip_suffix("-----END PRIVATE KEY-----")?;
    STANDARD
        .decode(body.split_ascii_whitespace().collect::<String>())
        .ok()
}
fn signing_input(header: Value, claims: Value) -> String {
    format!(
        "{}.{}",
        URL.encode(header.to_string()),
        URL.encode(claims.to_string())
    )
}
const OAUTH: &str = "https://oauth2.googleapis.com/token";
fn assertion(c: &Fcm) -> Option<String> {
    let now = db::now() / 1000;
    let input = signing_input(
        json!({"alg":"RS256","typ":"JWT"}),
        json!({"iss":c.client_email,"aud":OAUTH,"scope":"https://www.googleapis.com/auth/firebase.messaging","iat":now,"exp":now+3600}),
    );
    let key = signature::RsaKeyPair::from_pkcs8(&der(&c.private_key)?).ok()?;
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &signature::RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut signature,
    )
    .ok()?;
    Some(format!("{input}.{}", URL.encode(signature)))
}
fn apns_auth(c: &Apns) -> Option<String> {
    let rng = SystemRandom::new();
    let key = signature::EcdsaKeyPair::from_pkcs8(
        &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        &der(&c.key)?,
        &rng,
    )
    .ok()?;
    let input = signing_input(
        json!({"alg":"ES256","kid":c.key_id}),
        json!({"iss":c.team_id,"iat":db::now()/1000}),
    );
    let sig = key.sign(&rng, input.as_bytes()).ok()?;
    Some(format!("{input}.{}", URL.encode(sig.as_ref())))
}

pub(super) struct Packet<'a> {
    pub binding: &'a str,
    pub event: &'a str,
    pub token: &'a str,
    pub notice: &'a str,
    pub expires: i64,
}
impl Packet<'_> {
    fn data(&self) -> Value {
        json!({"v":"1","b":self.binding,"e":self.event})
    }
}

// None means the final authorization declined the push. It is not a
// provider response and must not be written back as one.
type PushResult = crate::error::Result<Option<Report>>;

#[derive(Default)]
struct Client {
    #[cfg(test)]
    base: Option<String>,
}
impl Client {
    fn post(&self, host: &str, path: &str, h2: bool) -> Option<reqwest::RequestBuilder> {
        let mut client = reqwest::Client::builder()
            .use_rustls_tls()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connection_verbose(false)
            .pool_max_idle_per_host(0);
        #[cfg(test)]
        if let Some(base) = &self.base {
            return Some(client.build().ok()?.post(format!("{base}{path}")));
        }
        if h2 {
            client = client.http2_prior_knowledge()
        }
        Some(
            client
                .https_only(true)
                .build()
                .ok()?
                .post(format!("https://{host}{path}")),
        )
    }
    async fn oauth(&self, assertion: &str) -> Result<String, Report> {
        let req = self
            .post("oauth2.googleapis.com", "/token", false)
            .ok_or_else(|| Report::new("unknown"))?;
        let (report, v) = response(
            "oauth",
            req.form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion),
            ]),
        )
        .await;
        if report.status != Some(200) {
            return Err(report);
        }
        v["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or(report)
    }
    async fn fcm(
        &self,
        p: &Packet<'_>,
        project: &str,
        assertion: &str,
        check: impl Future<Output = crate::error::Result<bool>>,
    ) -> PushResult {
        let auth = match self.oauth(assertion).await {
            Ok(token) => token,
            Err(report) => return Ok(Some(report)),
        };
        let project =
            percent_encoding::utf8_percent_encode(project, percent_encoding::NON_ALPHANUMERIC);
        let Some(req) = self.post(
            "fcm.googleapis.com",
            &format!("/v1/projects/{project}/messages:send"),
            false,
        ) else {
            return Ok(Some(Report::new("unknown")));
        };
        if !check.await? {
            return Ok(None);
        }
        let ttl = (p.expires - db::now()) / 1000;
        if p.expires <= db::now() {
            return Ok(Some(Report::new("expired")));
        }
        let body = json!({"message":{"token":p.token,"data":p.data(),"notification":{"body":p.notice},"android":{"ttl":format!("{ttl}s")}}});
        Ok(Some(
            response("fcm", req.bearer_auth(auth).json(&body)).await.0,
        ))
    }
    async fn apns(
        &self,
        p: &Packet<'_>,
        sandbox: bool,
        topic: &str,
        auth: &str,
        check: impl Future<Output = crate::error::Result<bool>>,
    ) -> PushResult {
        let host = if sandbox {
            "api.sandbox.push.apple.com"
        } else {
            "api.push.apple.com"
        };
        let Some(req) = self.post(host, &format!("/3/device/{}", p.token), true) else {
            return Ok(Some(Report::new("unknown")));
        };
        if !check.await? {
            return Ok(None);
        }
        if p.expires <= db::now() {
            return Ok(Some(Report::new("expired")));
        }
        let mut body = p.data();
        body["aps"] = json!({"alert":p.notice});
        Ok(Some(
            response(
                "apns",
                req.bearer_auth(auth)
                    .header("apns-topic", topic)
                    .header("apns-push-type", "alert")
                    .header("apns-expiration", (p.expires / 1000).to_string())
                    .json(&body),
            )
            .await
            .0,
        ))
    }
    // No distributor is approved in this release. Only a test binary can route this protocol.
    #[cfg(test)]
    async fn unified(
        &self,
        p: &Packet<'_>,
        check: impl Future<Output = crate::error::Result<bool>>,
    ) -> PushResult {
        if self.base.is_none() {
            return Ok(Some(Report::new("rejected")));
        }
        if !check.await? {
            return Ok(None);
        }
        if p.expires <= db::now() {
            return Ok(Some(Report::new("expired")));
        }
        Ok(Some(
            response(
                "unifiedpush",
                self.post("", "/push", false).unwrap().json(&p.data()),
            )
            .await
            .0,
        ))
    }
}

pub(super) async fn send(
    s: &AppState,
    cfg: &Config,
    provider: &str,
    p: &Packet<'_>,
    check: impl Future<Output = crate::error::Result<bool>>,
) -> PushResult {
    if p.expires <= db::now() {
        return Ok(Some(Report::new("expired")));
    }
    let client = Client::default();
    let future = async {
        match provider {
            "fcm" => {
                if let Some(c) = cfg.fcm_credentials(s)
                    && let Some(jwt) = assertion(&c)
                {
                    return client.fcm(p, &c.project_id, &jwt, check).await;
                }
            }
            "apns" => {
                if let Some(c) = cfg.apns_credentials(s)
                    && let Some(jwt) = apns_auth(&c)
                {
                    return client
                        .apns(p, c.environment == "sandbox", &c.bundle_id, &jwt, check)
                        .await;
                }
            }
            _ => {}
        }
        Ok(Some(Report::new("rejected")))
    };
    tokio::time::timeout(
        Duration::from_millis((p.expires - db::now()).clamp(0, 10000) as u64),
        future,
    )
    .await
    .unwrap_or_else(|_| Ok(Some(Report::new("timeout"))))
}
