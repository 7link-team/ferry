//! Shared release configuration for native clients.
use semver::Version;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Channel {
    pub repository: String,
    #[serde(default)]
    pub include_prereleases: bool,
    #[serde(default)]
    pub mobile: MobileChannel,
}
impl Channel {
    /// The channel a running build follows. A stable build is only offered
    /// stable releases, so a later prerelease never reaches it, unless the
    /// configuration opts in; a prerelease build keeps following prereleases.
    pub(crate) fn for_version(mut self, current: &Version) -> Self {
        self.include_prereleases |= !current.pre.is_empty();
        self
    }
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MobileChannel {
    pub package_name: String,
    pub ios_distribution_url: Option<String>,
}
#[derive(Deserialize)]
pub(crate) struct Release {
    pub tag_name: String,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
    #[serde(default)]
    pub body: Option<String>,
}
#[derive(Deserialize)]
pub(crate) struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub size: u64,
}
pub(crate) fn channel(app: &tauri::AppHandle) -> Result<Channel, String> {
    let channel: Channel = serde_json::from_value(
        app.config()
            .plugins
            .0
            .get("release")
            .cloned()
            .ok_or("未配置更新来源。")?,
    )
    .map_err(|_| "更新来源配置无效。")?;
    let parts: Vec<_> = channel.repository.split('/').collect();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
    {
        return Err("更新仓库配置无效。".into());
    }
    Ok(channel)
}

pub(crate) fn update_feedback_page(app: &tauri::AppHandle) -> Result<String, String> {
    Ok(format!(
        "https://github.com/{}/issues/new",
        channel(app)?.repository
    ))
}

use serde_json::{Value, json};
use tauri::Manager;

pub(crate) fn canonical(input: &str) -> Option<Version> {
    let value = input.strip_prefix('v').unwrap_or(input);
    if value.len() > 38 || !value.is_ascii() || value.contains('+') {
        return None;
    }
    let version = Version::parse(value).ok()?;
    ([version.major, version.minor, version.patch]
        .into_iter()
        .all(|n| n <= i32::MAX as u64)
        && matches!(version.pre.as_str(), "" | "alpha" | "beta"))
    .then_some(version)
}

fn android_version_code(version: &Version) -> u128 {
    // Tauri's default Android version code ignores the release channel.
    u128::from(version.major) * 1_000_000
        + u128::from(version.minor) * 1_000
        + u128::from(version.patch)
}

#[cfg(any(mobile, test))]
pub(crate) fn android_update_available(current: &Version, next: &Version) -> bool {
    next > current && android_version_code(next) > android_version_code(current)
}

#[cfg(any(mobile, test))]
pub(crate) fn official_release_page(input: &str) -> Option<String> {
    let version = canonical(input)?;
    Some(format!(
        "https://github.com/7link-team/ferry/releases/tag/v{version}"
    ))
}

pub(crate) fn matches_channel(tag: &str, prerelease: bool, selected: &str) -> bool {
    tag.starts_with('v')
        && canonical(tag).is_some_and(|v| {
            let name = if v.pre.is_empty() {
                "stable"
            } else {
                v.pre.as_str()
            };
            name == selected && prerelease == !v.pre.is_empty()
        })
}

pub(crate) fn target() -> Value {
    let arch = std::env::consts::ARCH;
    let (kind, os, package) = match std::env::consts::OS {
        "android" => ("android", "android", "tauri"),
        "ios" => ("ios", "ios", "tauri"),
        "windows" => ("desktop", "windows", "nsis"),
        "macos" => ("desktop", "darwin", "app"),
        "linux" => (
            "desktop",
            "linux",
            match tauri::utils::platform::bundle_type() {
                Some(tauri::utils::config::BundleType::Deb) => "deb",
                Some(tauri::utils::config::BundleType::AppImage) => "appimage",
                _ => "unsupported",
            },
        ),
        _ => return Value::Null,
    };
    json!({ "kind":kind, "os":os, "arch":arch, "package":package })
}

fn native_build(config: &tauri::Config) -> Option<String> {
    let build = match std::env::consts::OS {
        "android" => {
            // The Tauri Android template uses this default when no versionCode is set.
            if let Some(code) = config.bundle.android.version_code {
                code.to_string()
            } else {
                let v = canonical(config.version.as_deref()?)?;
                let code = android_version_code(&v);
                if !(1..=2_100_000_000).contains(&code) {
                    return None;
                }
                code.to_string()
            }
        }
        "ios" => config.bundle.ios.bundle_version.clone()?,
        "macos" => config.bundle.macos.bundle_version.clone()?,
        _ => return None,
    };
    valid_build(&build).then_some(build)
}

fn valid_build(build: &str) -> bool {
    !build.is_empty()
        && build.len() <= 64
        && build
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn shell_info(app: &tauri::AppHandle) -> Value {
    let version = &app.package_info().version;
    let Some(version) = canonical(&version.to_string()) else {
        return Value::Null;
    };
    let t = target();
    let mut info = json!({"kind":t["kind"], "version":version.to_string(), "os":match std::env::consts::OS {
        "macos"=>"macOS","windows"=>"Windows","linux"=>"Linux","android"=>"Android","ios"=>"iOS", other=>other
    }});
    if matches!(std::env::consts::ARCH, "aarch64" | "x86_64") {
        info["arch"] = t["arch"].clone();
    }
    if let Some(build) = native_build(app.config()) {
        info["build"] = Value::String(build);
    }
    info
}

pub(crate) fn launcher_script(config: &tauri::Config) -> String {
    format!(
        r#"if (window === top && (location.protocol === 'tauri:' || location.hostname === 'tauri.localhost')) {{
        Object.defineProperty(window,'__CLIENT_BUILD__',{{value:{}}});
        Object.defineProperty(window,'__CLIENT_TARGET__',{{value:Object.freeze({})}});
    }}"#,
        json!(native_build(config)),
        target()
    )
}

fn query_url(base: &str, target: &Value, selected: &str) -> Result<url::Url, String> {
    let mut url = url::Url::parse(base).map_err(|_| "connect")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(selected, "alpha" | "beta" | "stable")
    {
        return Err("invalidRequest".into());
    }
    url.set_query(None);
    url.set_fragment(None);
    url.set_path(&format!(
        "{}/api/client-updates",
        url.path().trim_end_matches('/')
    ));
    for key in ["kind", "os", "arch", "channel", "package"] {
        let value = if key == "channel" {
            selected
        } else {
            target[key].as_str().ok_or("unsupported")?
        };
        url.query_pairs_mut().append_pair(key, value);
    }
    Ok(url)
}

pub(crate) fn require_launcher(window: &tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(mobile)]
    return crate::mobile::native::require_settings(window);
    #[cfg(desktop)]
    {
        let url = window.url().map_err(|_| "settings_unavailable")?;
        if window.label() != "launcher"
            || !matches!(
                (url.scheme(), url.host_str()),
                ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
            )
            || !matches!(url.path(), "" | "/" | "/index.html")
            || url.port().is_some()
            || url.query().is_some()
        {
            return Err("settings_unavailable".into());
        }
        Ok(())
    }
}

#[cfg(mobile)]
#[derive(Default)]
enum Startup {
    #[default]
    Fresh,
    Checked(String, Result<Value, String>),
    Consumed,
}

#[derive(Default)]
pub(crate) struct Checks {
    generation: std::sync::atomic::AtomicU64,
    #[cfg(mobile)]
    startup: tokio::sync::Mutex<Startup>,
}
impl Checks {
    pub fn invalidate(&self) -> u64 {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }
    pub fn current(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[tauri::command]
pub(crate) async fn clear_update(window: tauri::WebviewWindow) -> Result<(), String> {
    require_launcher(&window)?;
    let checks = window.state::<Checks>();
    checks.invalidate();
    #[cfg(mobile)]
    if let Ok(mut saved) = checks.startup.try_lock() {
        if !matches!(&*saved, Startup::Fresh) {
            *saved = Startup::Consumed;
        }
    }
    Ok(())
}

async fn request(url: url::Url) -> Result<Value, String> {
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| "offline")?
        .get(url)
        .header("Cache-Control", "no-store")
        .send()
        .await
        .map_err(|_| "offline")?;
    let status = response.status().as_u16();
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.parse::<u32>().ok());
    if matches!(status, 404 | 405)
        || !response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| {
                s.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            })
    {
        return Err("legacy".into());
    }
    let body = response.json::<Value>().await.map_err(|_| "legacy")?;
    Ok(json!({"status":status,"body":body,"retry":retry}))
}

#[tauri::command]
pub(crate) async fn client_updates(
    window: tauri::WebviewWindow,
    channel: String,
    startup: Option<bool>,
) -> Result<Value, String> {
    require_launcher(&window)?;
    let settings = crate::connection::read_preferences(
        &window.path().app_local_data_dir().map_err(|_| "connect")?,
    )
    .map_err(|_| "connect")?
    .ok_or("connect")?;
    let base = settings.server_url.as_str();
    #[cfg(desktop)]
    let base = if base.is_empty() {
        crate::server::LOCAL_URL
    } else {
        base
    };
    let target = target();
    if !matches!(
        (target["os"].as_str(), target["arch"].as_str()),
        (Some("windows" | "linux"), Some("x86_64"))
            | (Some("darwin" | "android"), Some("aarch64" | "x86_64"))
            | (Some("ios"), Some("aarch64"))
    ) || target["package"] == "unsupported"
    {
        return Err("unsupported".into());
    }
    let url = query_url(base, &target, &channel)?;
    let checks = window.state::<Checks>();
    #[cfg(mobile)]
    if startup == Some(true) {
        let mut saved = checks.startup.lock().await;
        match &*saved {
            Startup::Checked(key, result) if key == url.as_str() => {
                let result = result.clone();
                *saved = Startup::Consumed;
                return result;
            }
            Startup::Fresh => {}
            _ => return Err("connect".into()),
        }
        checks.invalidate();
        let key = url.to_string();
        let result = request(url).await;
        *saved = Startup::Checked(key, result.clone());
        return result;
    }
    #[cfg(mobile)]
    {
        *checks.startup.lock().await = Startup::Consumed;
    }
    let _ = startup;
    checks.invalidate();
    request(url).await
}

#[cfg(mobile)]
#[derive(Deserialize)]
pub(crate) struct StartupNotice {
    channel: String,
    skip: Option<String>,
    label: String,
}

// The launcher document goes away on mobile. Keep the request in the process
// and expose only a link back to settings, never install IPC, in the workspace.
#[cfg(mobile)]
pub(crate) async fn mobile_notice(
    window: tauri::WebviewWindow,
    base: url::Url,
    notice: StartupNotice,
) {
    let t = target();
    if !matches!(t["arch"].as_str(), Some("aarch64" | "x86_64"))
        || (t["kind"] == "ios" && t["arch"] != "aarch64")
    {
        return;
    }
    let Ok(url) = query_url(base.as_str(), &t, &notice.channel) else {
        return;
    };
    let checks = window.state::<Checks>();
    let mut saved = checks.startup.lock().await;
    if matches!(&*saved, Startup::Fresh) {
        let key = url.to_string();
        let result = request(url.clone()).await;
        *saved = Startup::Checked(key, result);
    }
    let Startup::Checked(key, Ok(reply)) = &*saved else {
        return;
    };
    if key != url.as_str() || reply["status"] != 200 || t["kind"] != "android" {
        return;
    }
    let body = &reply["body"];
    let Some(next) = body["latest"].as_str().and_then(canonical) else {
        return;
    };
    let Some(current) = canonical(&window.app_handle().package_info().version.to_string()) else {
        return;
    };
    if !android_update_available(&current, &next)
        || body["schema"] != 1
        || body["state"] != "ok"
        || body["target"] != t
        || body["channel"] != notice.channel
        || !matches_channel(&format!("v{next}"), !next.pre.is_empty(), &notice.channel)
        || body["action"] != "release_page"
        || body["url"].as_str() != official_release_page(&next.to_string()).as_deref()
        || !body
            .get("notes")
            .is_some_and(|n| n.is_null() || n.as_str().is_some_and(|s| s.chars().count() <= 2000))
        || !body
            .get("build")
            .is_some_and(|b| b.is_null() || b.as_str().is_some_and(valid_build))
        || !body
            .get("server_version")
            .is_some_and(|s| s.is_null() || s.as_str().and_then(canonical).is_some())
        || notice.skip.as_deref() == Some(next.to_string().as_str())
    {
        return;
    }
    let message = serde_json::to_string(&format!("{} · {next}", notice.label)).unwrap();
    let origin = serde_json::to_string(&base.origin().ascii_serialization()).unwrap();
    let _=window.eval(format!(r#"(() => {{
        if (top !== window || location.origin !== {origin} || !document.body || document.getElementById('client-notice')) return;
        const link=document.createElement('a');
        link.id='client-notice';
        link.href='app-settings://connection';
        link.textContent={message};
        link.style.cssText='position:fixed;bottom:calc(64px + env(safe-area-inset-bottom));right:12px;max-width:calc(100vw - 24px);min-height:44px;padding:12px;overflow-wrap:anywhere;z-index:2147483646;background:var(--card,Canvas);color:var(--foreground,CanvasText);border:1px solid currentColor;border-radius:8px';
        document.body.append(link);
    }})();"#));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_requires_an_increasing_default_version_code() {
        let current = canonical("0.20.0-alpha").unwrap();
        for version in ["0.20.0-beta", "0.20.0"] {
            assert!(!android_update_available(
                &current,
                &canonical(version).unwrap()
            ));
        }
        assert!(android_update_available(
            &current,
            &canonical("0.20.1").unwrap()
        ));
        let current = canonical("1.0.1000").unwrap();
        assert!(!android_update_available(
            &current,
            &canonical("1.1.0").unwrap()
        ));
    }

    #[test]
    fn official_release_page_is_built_only_from_a_canonical_version() {
        assert_eq!(
            official_release_page("v1.2.3-beta").as_deref(),
            Some("https://github.com/7link-team/ferry/releases/tag/v1.2.3-beta")
        );
        for invalid in ["https://example.invalid", "1.2.3?query=1", "1.2.3-alpha.1"] {
            assert!(official_release_page(invalid).is_none());
        }
    }
    #[test]
    fn changed_service_or_channel_revokes_pending_generation() {
        let checks = Checks::default();
        let pending = checks.invalidate();
        assert_eq!(checks.current(), pending);
        checks.invalidate();
        assert_ne!(checks.current(), pending);
    }
    #[test]
    fn exact_versions_and_channels() {
        let max = "2147483647.2147483647.2147483647-alpha";
        assert_eq!(canonical(&format!("v{max}")).unwrap().to_string(), max);
        for bad in [
            "01.2.3",
            "1.2.3-rc",
            "1.2.3-alpha.1",
            "1.2.3+4",
            "2147483648.0.0",
            "vv1.2.3",
            "1.2.3 ",
        ] {
            assert!(canonical(bad).is_none(), "{bad}");
        }
        assert!(canonical("1.0.0-alpha") < canonical("1.0.0-beta"));
        assert!(canonical("1.0.0-beta") < canonical("1.0.0"));
        assert!(canonical("0.10.0-alpha") > canonical("0.9.9"));
        assert!(!matches_channel("v1.0.1-alpha", true, "stable"));
        assert!(!matches_channel("v1.0.1-beta", false, "beta"));
        assert!(matches_channel("v1.0.1-beta", true, "beta"));
    }
    #[test]
    fn query_is_anonymous_and_exact() {
        let target =
            serde_json::json!({"kind":"android","os":"android","arch":"aarch64","package":"tauri"});
        assert_eq!(
            query_url(
                "https://example.invalid/base/?token=secret#x",
                &target,
                "alpha"
            )
            .unwrap()
            .as_str(),
            "https://example.invalid/base/api/client-updates?kind=android&os=android&arch=aarch64&channel=alpha&package=tauri"
        );
        assert!(query_url("https://user:pass@example.invalid", &target, "alpha").is_err());
        assert!(query_url("https://example.invalid", &target, "alpha&x=1").is_err());
    }
    fn channel(include_prereleases: bool) -> Channel {
        Channel {
            repository: "example/client".into(),
            include_prereleases,
            mobile: MobileChannel::default(),
        }
    }
    #[test]
    fn stable_builds_follow_stable_releases_and_prereleases_follow_prereleases() {
        let stable = Version::parse("1.0.0").unwrap();
        let alpha = Version::parse("0.18.0-alpha").unwrap();
        assert!(!channel(false).for_version(&stable).include_prereleases);
        assert!(channel(false).for_version(&alpha).include_prereleases);
        assert!(channel(true).for_version(&stable).include_prereleases);
    }
}
