use crate::accounts::auth::{TrustedProxies, login_ip};
use axum::{
    Extension,
    extract::{ConnectInfo, RawQuery},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
struct Target {
    kind: &'static str,
    os: &'static str,
    arch: &'static str,
    package: &'static str,
}

#[derive(Serialize)]
struct UpdateResponse {
    schema: u8,
    state: &'static str,
    server_version: &'static str,
    channel: Option<&'static str>,
    target: Option<Target>,
    latest: Option<String>,
    build: Option<String>,
    notes: Option<String>,
    action: Option<&'static str>,
    url: Option<String>,
}

const CHANNELS: [&str; 3] = ["alpha", "beta", "stable"];
const OFFICIAL_RELEASE_REPO: &str = "7link-team/ferry";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Version([u32; 3], usize);
impl Version {
    pub(crate) fn parse(input: &str) -> Option<Self> {
        if input.len() > 39 || !input.is_ascii() {
            return None;
        }
        let raw = input.strip_prefix('v').unwrap_or(input);
        let (core, rank) = if let Some(core) = raw.strip_suffix("-alpha") {
            (core, 0)
        } else if let Some(core) = raw.strip_suffix("-beta") {
            (core, 1)
        } else {
            (raw, 2)
        };
        let mut parts = core.split('.');
        let mut nums = [0; 3];
        for n in &mut nums {
            let part = parts.next()?;
            if part.len() > 1 && part.starts_with('0') || !part.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            *n = part.parse().ok()?;
            if *n > i32::MAX as u32 {
                return None;
            }
        }
        parts.next().is_none().then_some(Self(nums, rank))
    }
    fn channel(self) -> &'static str {
        CHANNELS[self.1]
    }
}
impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")?;
        if self.channel() != "stable" {
            write!(f, "-{}", self.channel())?;
        }
        Ok(())
    }
}

impl Target {
    const fn new(
        kind: &'static str,
        os: &'static str,
        arch: &'static str,
        package: &'static str,
    ) -> Self {
        Self {
            kind,
            os,
            arch,
            package,
        }
    }
}

const NATIVE: [Target; 7] = [
    Target::new("desktop", "windows", "x86_64", "nsis"),
    Target::new("desktop", "darwin", "aarch64", "app"),
    Target::new("desktop", "darwin", "x86_64", "app"),
    Target::new("desktop", "linux", "x86_64", "appimage"),
    Target::new("desktop", "linux", "x86_64", "deb"),
    Target::new("android", "android", "aarch64", "tauri"),
    Target::new("android", "android", "x86_64", "tauri"),
];

fn query(raw: &str) -> Option<(Target, &'static str)> {
    if raw.len() > 128 || !raw.is_ascii() || raw.contains('%') {
        return None;
    }
    let mut fields = HashMap::new();
    for field in raw.split('&') {
        let (k, v) = field.split_once('=')?;
        if v.is_empty() || fields.insert(k, v).is_some() {
            return None;
        }
    }
    if fields.len() != 5 {
        return None;
    }
    let channel = CHANNELS
        .into_iter()
        .find(|c| fields.get("channel") == Some(c))?;
    let target = NATIVE
        .into_iter()
        .chain([
            Target::new("web", "any", "any", "web"),
            Target::new("android", "android", "aarch64", "flutter"),
            Target::new("android", "android", "x86_64", "flutter"),
            Target::new("ios", "ios", "aarch64", "flutter"),
            Target::new("ios", "ios", "aarch64", "tauri"),
        ])
        .find(|t| {
            fields.get("kind") == Some(&t.kind)
                && fields.get("os") == Some(&t.os)
                && fields.get("arch") == Some(&t.arch)
                && fields.get("package") == Some(&t.package)
        })?;
    Some((target, channel))
}

#[derive(Default)]
struct Limits {
    start: Option<Instant>,
    total: u16,
    sources: HashMap<IpAddr, u16>,
}

impl Limits {
    fn take(&mut self, ip: IpAddr, now: Instant) -> Option<u64> {
        let window = Duration::from_secs(60);
        let start = *self.start.get_or_insert(now);
        if now.duration_since(start) >= window {
            self.start = Some(now);
            self.sources.clear();
            self.total = 0;
        }
        if self.total >= 600
            || self.sources.get(&ip).copied().unwrap_or(0) >= 60
            || (self.sources.len() >= 4096 && !self.sources.contains_key(&ip))
        {
            return Some(60 - now.duration_since(start).as_secs());
        }
        self.total += 1;
        *self.sources.entry(ip).or_default() += 1;
        None
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
    body: Option<String>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
}

fn package_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        // Every build of the server has this file; some have no package.json.
        let app: serde_json::Value =
            serde_json::from_str(include_str!("../../../desktop/tauri.conf.json"))
                .expect("valid tauri.conf.json");
        app["productName"]
            .as_str()
            .expect("product name")
            .to_lowercase()
    })
}

impl Release {
    fn has_package(&self, t: Target, v: Version) -> Result<bool, ()> {
        let uploaded = || {
            self.assets
                .iter()
                .filter(|a| a.state == "uploaded" && a.size > 0)
        };
        let mut matches = uploaded().filter(|a| match t.package {
            "nsis" => a.name.ends_with("_x64-setup.exe"),
            "app" => a.name == format!("updater-{}-apple-darwin.app.tar.gz", t.arch),
            "appimage" => a.name.ends_with("_amd64.AppImage"),
            "deb" => a.name.ends_with("_amd64.deb"),
            "tauri" => {
                let abi = if t.arch == "aarch64" {
                    "arm64-v8a"
                } else {
                    "x86_64"
                };
                a.name == format!("{}-v{v}-android-{abi}.apk", package_name())
            }
            _ => false,
        });
        let Some(asset) = matches.next() else {
            return Ok(false);
        };
        if matches.next().is_some() {
            return Err(());
        }
        if t.kind == "desktop" {
            for required in ["latest.json".to_owned(), format!("{}.sig", asset.name)] {
                match uploaded().filter(|a| a.name == required).count() {
                    0 => return Ok(false),
                    1 => {}
                    _ => return Err(()),
                }
            }
        }
        Ok(true)
    }
}

type Catalog = HashMap<(Target, &'static str), (Version, Option<String>)>;

fn collect(
    releases: Vec<Release>,
    seen: &mut HashSet<Version>,
    catalog: &mut Catalog,
) -> Result<(), ()> {
    if releases.len() > 100 {
        return Err(());
    }
    for release in releases {
        let Some(version) = Version::parse(&release.tag_name) else {
            continue;
        };
        if release.draft
            || !release.tag_name.starts_with('v')
            || release.prerelease != (version.channel() != "stable")
        {
            continue;
        }
        if !seen.insert(version) {
            return Err(());
        }
        for target in NATIVE {
            let key = (target, version.channel());
            if release.has_package(target, version)?
                && catalog.get(&key).is_none_or(|(old, _)| *old < version)
            {
                let notes = release
                    .body
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.chars().take(2000).collect());
                catalog.insert(key, (version, notes));
            }
        }
    }
    Ok(())
}

const PAGE_BYTES: usize = 8 * 1024 * 1024;
async fn fetch(base: &str) -> Result<Catalog, ()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .user_agent("client-update-check")
        .https_only(!cfg!(test))
        .build()
        .map_err(|_| ())?;
    let mut catalog = Catalog::new();
    let mut seen = HashSet::new();
    for page in 1..=4 {
        let mut response = client
            .get(format!("{base}/releases?per_page=100&page={page}"))
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|_| ())?;
        if response.status() != StatusCode::OK
            || response
                .content_length()
                .is_some_and(|n| n > PAGE_BYTES as u64)
        {
            return Err(());
        }
        let mut next = false;
        for link in response.headers().get_all(header::LINK) {
            for entry in link.to_str().map_err(|_| ())?.split(',') {
                let (_, relation) = entry.split_once(';').ok_or(())?;
                let rel = relation
                    .trim()
                    .strip_prefix("rel=")
                    .ok_or(())?
                    .trim_matches('"');
                match rel {
                    "next" => next = true,
                    "last" | "prev" | "first" => {}
                    _ => return Err(()),
                }
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
            if bytes.len() + chunk.len() > PAGE_BYTES {
                return Err(());
            }
            bytes.extend_from_slice(&chunk);
        }
        let releases: Vec<Release> = serde_json::from_slice(&bytes).map_err(|_| ())?;
        if next && releases.is_empty() {
            return Err(());
        }
        collect(releases, &mut seen, &mut catalog)?;
        if !next {
            return Ok(catalog);
        }
    }
    Err(())
}

struct Cached {
    expires: Instant,
    catalog: Result<Catalog, ()>,
}

pub(crate) struct Service {
    enabled: bool,
    channels: Vec<&'static str>,
    limits: std::sync::Mutex<Limits>,
    cache: Arc<Mutex<Option<Cached>>>,
    #[cfg(test)]
    base: String,
}

pub(crate) fn channels(input: &str) -> Result<Vec<&'static str>, String> {
    let mut values = Vec::new();
    for name in input.split(',') {
        if let Some(value) = CHANNELS
            .into_iter()
            .find(|c| *c == name && !values.contains(c))
        {
            values.push(value);
        } else {
            return Err("expected a nonempty subset of alpha,beta,stable".into());
        }
    }
    Ok(values)
}

impl Service {
    pub(crate) fn new(enabled: bool, channels: Vec<&'static str>) -> Self {
        Self {
            enabled,
            channels,
            limits: Default::default(),
            cache: Default::default(),
            #[cfg(test)]
            base: String::new(),
        }
    }

    async fn lookup(&self, target: Target, channel: &'static str) -> UpdateResponse {
        let mut out = UpdateResponse::empty(Some((target, channel)), "unsupported");
        if !self.enabled {
            out.state = "disabled";
            return out;
        }
        if !self.channels.contains(&channel) {
            return out;
        }
        if target.kind == "web" {
            let Some((version, build)) = crate::assets::client_build() else {
                out.state = "unavailable";
                return out;
            };
            if version.channel() == channel {
                out.latest = Some(version.to_string());
                out.build = Some(build);
                out.state = "ok";
                out.action = Some("reload");
            }
            return out;
        }
        if !NATIVE.contains(&target) {
            return out;
        }
        let mut guard = self.cache.clone().lock_owned().await;
        if guard.as_ref().is_none_or(|c| c.expires <= Instant::now()) {
            #[cfg(not(test))]
            let base = format!("https://api.github.com/repos/{OFFICIAL_RELEASE_REPO}");
            #[cfg(test)]
            let base = self.base.clone();
            // The task owns the lock until completion even if the caller disconnects.
            tokio::spawn(async move {
                let catalog = tokio::time::timeout(Duration::from_secs(12), fetch(&base))
                    .await
                    .unwrap_or(Err(()));
                let ttl = if catalog.is_ok() { 900 } else { 300 };
                *guard = Some(Cached {
                    expires: Instant::now() + Duration::from_secs(ttl),
                    catalog,
                });
            });
            guard = self.cache.clone().lock_owned().await;
        }
        let Some(Cached {
            catalog: Ok(catalog),
            ..
        }) = guard.as_ref()
        else {
            out.state = "unavailable";
            return out;
        };
        if let Some((version, notes)) = catalog.get(&(target, channel)) {
            out.state = "ok";
            out.latest = Some(version.to_string());
            out.notes = notes.clone();
            if target.kind == "desktop" {
                out.action = Some("desktop_updater");
            } else {
                out.action = Some("release_page");
                out.url = Some(format!(
                    "https://github.com/{OFFICIAL_RELEASE_REPO}/releases/tag/v{version}"
                ));
            }
        }
        out
    }
}

impl UpdateResponse {
    fn empty(query: Option<(Target, &'static str)>, state: &'static str) -> Self {
        Self {
            schema: 1,
            state,
            server_version: env!("CARGO_PKG_VERSION"),
            channel: query.map(|(_, c)| c),
            target: query.map(|(t, _)| t),
            latest: None,
            build: None,
            notes: None,
            action: None,
            url: None,
        }
    }
}

pub(crate) async fn check(
    Extension(service): Extension<Arc<Service>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(proxies): Extension<TrustedProxies>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Response {
    let parsed = raw.as_deref().and_then(query);
    let ip = login_ip(peer.ip(), &headers, &proxies);
    let retry = service.limits.lock().unwrap().take(ip, Instant::now());
    let (status, body) = if retry.is_some() {
        (
            StatusCode::TOO_MANY_REQUESTS,
            UpdateResponse::empty(parsed, "rate_limited"),
        )
    } else if let Some((target, channel)) = parsed {
        let result = service.lookup(target, channel).await;
        (
            if result.state == "unavailable" {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            },
            result,
        )
    } else {
        (
            StatusCode::BAD_REQUEST,
            UpdateResponse::empty(None, "invalid_request"),
        )
    };
    let mut response = (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(body),
    )
        .into_response();
    if let Some(seconds) = retry {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strict_versions_and_channel_order() {
        let parse = |v| Version::parse(v).unwrap();
        assert!(parse("1.0.0-alpha") < parse("1.0.0-beta"));
        assert!(parse("1.0.0-beta") < parse("1.0.0"));
        assert!(parse("0.10.0-alpha") > parse("0.9.9"));
        assert_eq!(
            parse("v2147483647.2147483647.2147483647-alpha")
                .to_string()
                .len(),
            38
        );
        for bad in [
            "01.2.3",
            "2147483648.1.2",
            "1.2.3-rc",
            "1.2.3+4",
            "1.2.3-alpha.1",
            " 1.2.3",
            "1.2.3\n",
            "vv1.2.3",
            "+1.2.3",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    const APK: &str = "kind=android&os=android&arch=aarch64&channel=alpha&package=tauri";

    #[test]
    fn exact_query_and_limits() {
        assert!(query(APK).is_some());
        for invalid in [
            format!("{APK}&kind=android"),
            format!("{APK}&x=x"),
            APK.replace("alpha", "%61lpha"),
            APK.replace("aarch64", "any"),
            APK.replace("tauri", ""),
            APK.replace("android", "ios").replace("aarch64", "x86_64"),
        ] {
            assert!(query(&invalid).is_none());
        }
        let mut limits = Limits::default();
        let now = Instant::now();
        for i in 1..=10 {
            for _ in 0..60 {
                assert_eq!(limits.take(IpAddr::from([10, 0, 0, i]), now), None);
            }
            assert_eq!(limits.take(IpAddr::from([10, 0, 0, i]), now), Some(60));
        }
        assert_eq!(
            limits.take(
                IpAddr::from([10, 0, 0, 11]),
                now + Duration::from_millis(59999)
            ),
            Some(1)
        );
        assert_eq!(
            limits.take(IpAddr::from([10, 0, 0, 11]), now + Duration::from_secs(60)),
            None
        );
    }

    #[tokio::test]
    async fn fake_only_shared_cache_and_incomplete_pages() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let hits = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app=axum::Router::new().route("/releases",axum::routing::get(move |uri:axum::http::Uri| {
            let n=hits.fetch_add(1,Ordering::SeqCst);
            async move {
                assert_eq!(uri.query(),Some("per_page=100&page=1"));
                if n>0 {return StatusCode::BAD_GATEWAY.into_response();}
                let asset=|version:&str|serde_json::json!({
                    "draft":false,"tag_name":format!("v{version}"),"prerelease":true,
                    "body":"\u{6587}".repeat(2001),"assets":[{"name":format!("{}-v{version}-android-arm64-v8a.apk",package_name()),"size":23,"state":"uploaded"}]
                });
                axum::Json(vec![asset("1.9.0-alpha"),asset("1.10.0-alpha"),asset("2.0.0-beta")]).into_response()
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut service = Service::new(true, CHANNELS.to_vec());
        service.base = base;
        let (target, channel) = query(APK).unwrap();
        let other = query(&APK.replace("aarch64", "x86_64")).unwrap().0;
        let (a, b) = tokio::join!(
            service.lookup(target, channel),
            service.lookup(other, channel)
        );
        assert_eq!(a.latest.as_deref(), Some("1.10.0-alpha"));
        assert_eq!(a.notes.unwrap().chars().count(), 2000);
        assert_eq!(
            a.url.unwrap(),
            format!("https://github.com/{OFFICIAL_RELEASE_REPO}/releases/tag/v1.10.0-alpha")
        );
        assert_eq!(b.state, "unsupported");
        assert_eq!(service.lookup(target, "stable").await.state, "unsupported");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        service.enabled = false;
        assert_eq!(service.lookup(target, channel).await.state, "disabled");
        service.enabled = true;
        *service.cache.lock().await = None;
        for _ in 0..2 {
            assert_eq!(service.lookup(target, channel).await.state, "unavailable");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[test]
    fn channels_and_signed_package_selection() {
        assert!(channels("alpha,beta").is_ok());
        for bad in ["", "alpha,", "alpha,alpha", "Stable", "beta, stable"] {
            assert!(channels(bad).is_err());
        }
        let release = |names: &[&str]| {
            serde_json::from_value::<Release>(json!({
            "tag_name":"v2.0.0","draft":false,"prerelease":false,
            "assets":names.iter().map(|name|json!({"name":name,"size":1,"state":"uploaded"})).collect::<Vec<_>>()
        })).unwrap()
        };
        let v = Version::parse("2.0.0").unwrap();
        let t = NATIVE[0];
        let exe = "tool_x64-setup.exe";
        let sig = "tool_x64-setup.exe.sig";
        assert_eq!(release(&[exe, "latest.json"]).has_package(t, v), Ok(false));
        assert_eq!(release(&[exe, sig]).has_package(t, v), Ok(false));
        assert_eq!(
            release(&[exe, sig, "latest.json"]).has_package(t, v),
            Ok(true)
        );
        assert_eq!(
            release(&[exe, sig, "latest.json", "other_x64-setup.exe"]).has_package(t, v),
            Err(())
        );
        let mut catalog = Catalog::new();
        let mut seen = HashSet::new();
        assert!(
            collect(
                (0..101).map(|_| release(&[])).collect(),
                &mut seen,
                &mut catalog
            )
            .is_err()
        );
        assert!(collect(vec![release(&[]), release(&[])], &mut seen, &mut catalog).is_err());
    }

    #[tokio::test]
    async fn anonymous_wire_contract_and_untrusted_forwarding() {
        let service = Arc::new(Service::new(true, vec!["alpha"]));
        let mut headers = HeaderMap::new();
        let peer = SocketAddr::from(([127, 0, 0, 1], 50123));
        for i in 1..=61 {
            headers.insert("x-forwarded-for", format!("192.0.2.{i}").parse().unwrap());
            let raw = if i == 1 {
                "kind=unknown"
            } else {
                "kind=ios&os=ios&arch=aarch64&package=flutter&channel=alpha"
            };
            let response = check(
                Extension(service.clone()),
                ConnectInfo(peer),
                Extension(TrustedProxies::default()),
                RawQuery(Some(raw.into())),
                headers.clone(),
            )
            .await;
            let (status, state) = match i {
                1 => (400, "invalid_request"),
                61 => (429, "rate_limited"),
                _ => (200, "unsupported"),
            };
            assert_eq!(response.status().as_u16(), status);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            if i == 61 {
                assert!(
                    response.headers()[header::RETRY_AFTER]
                        .to_str()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap()
                        > 0
                );
            }
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["schema"], 1);
            assert_eq!(body["state"], state);
            assert_eq!(body["server_version"], env!("CARGO_PKG_VERSION"));
            if i > 1 {
                assert_eq!(body["target"]["package"], "flutter");
                assert_eq!(body["channel"], "alpha");
            }
            for key in ["latest", "build", "notes", "action", "url"] {
                assert_eq!(body.get(key), Some(&serde_json::Value::Null));
            }
        }
        assert!(service.cache.lock().await.is_none());
    }

    #[tokio::test]
    async fn next_links_never_choose_the_destination_or_exceed_four_pages() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let hits = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut service = Service::new(true, CHANNELS.to_vec());
        service.base = format!("http://{}", listener.local_addr().unwrap());
        let app=axum::Router::new().route("/releases",axum::routing::get(move |uri:axum::http::Uri|{
            let page=hits.fetch_add(1,Ordering::SeqCst)+1;
            async move {
                assert_eq!(uri.query().unwrap(),format!("per_page=100&page={page}"));
                ([(header::LINK,r#"<http://127.0.0.1:1/untrusted>; rel="next""#)],axum::Json(vec![json!({
                    "tag_name":format!("v1.0.{page}"),"draft":false,"prerelease":false,"assets":[]
                })]))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = service.lookup(NATIVE[0], "stable").await;
        assert_eq!(result.state, "unavailable");
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        assert!(result.latest.is_none() && result.action.is_none());
        server.abort();
    }
}
