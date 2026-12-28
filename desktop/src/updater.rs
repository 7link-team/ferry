//! Signed desktop updates. Only the local launcher may check/install them.
use crate::release::{Asset, Release, channel};
use semver::Version;
use serde::Serialize;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tauri::{Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct UpdateState {
    pending: tokio::sync::Mutex<Option<(u64, Update)>>,
    busy: AtomicBool,
    installing: AtomicBool,
}
struct Busy<'a>(&'a AtomicBool);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
impl UpdateState {
    pub fn installing(&self) -> bool {
        self.installing.load(Ordering::Acquire)
    }
    fn begin(&self) -> Result<Busy<'_>, String> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "正在检查或安装更新，请稍候。".to_string())?;
        Ok(Busy(&self.busy))
    }
}
#[derive(Serialize)]
pub struct UpdateInfo {
    current_version: String,
    version: Option<String>,
    notes: Option<String>,
}
fn launcher(label: &str) -> Result<(), String> {
    if label != "launcher" {
        return Err("只能从本机连接设置窗口管理应用更新。".into());
    }
    Ok(())
}

#[tauri::command]
pub fn release_page(app: tauri::AppHandle, window: tauri::WebviewWindow) -> Result<String, String> {
    launcher(window.label())?;
    crate::release::require_launcher(&window)?;
    Ok(format!(
        "https://github.com/{}/releases",
        channel(&app)?.repository
    ))
}

#[tauri::command]
pub fn open_release_page(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    open_browser(release_page(app, window)?)
        .map_err(|_| "无法打开浏览器，请复制发布页地址。".to_string())
}

#[tauri::command]
pub fn open_update_feedback(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    launcher(window.label())?;
    crate::release::require_launcher(&window)?;
    open_browser(crate::release::update_feedback_page(&app)?)
        .map_err(|_| "无法打开浏览器。".to_string())
}

fn open_browser(url: String) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut command = std::process::Command::new("rundll32.exe");
        command
            .creation_flags(0x08000000)
            .arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    command.arg(url).spawn()?;
    Ok(())
}

#[tauri::command]
pub async fn show_update(window: tauri::WebviewWindow) -> Result<(), String> {
    crate::release::require_launcher(&window)?;
    window.show().map_err(|e| e.to_string())?;
    window.unminimize().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())
}

fn matches_package(
    url: &url::Url,
    repository: &str,
    version: &Version,
    target: &serde_json::Value,
) -> bool {
    let Some(file) = url
        .path()
        .strip_prefix(&format!("/{repository}/releases/download/v{version}/"))
    else {
        return false;
    };
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || file.contains('/')
    {
        return false;
    }
    matches_filename(file, target)
}

fn matches_filename(file: &str, target: &serde_json::Value) -> bool {
    match target["package"].as_str() {
        Some("nsis") => file.ends_with("_x64-setup.exe"),
        Some("deb") => file.ends_with("_amd64.deb"),
        Some("appimage") => file.ends_with("_amd64.AppImage"),
        Some("app") => {
            file == format!(
                "updater-{}-apple-darwin.app.tar.gz",
                target["arch"].as_str().unwrap_or_default()
            )
        }
        _ => false,
    }
}

fn has_signed_package(release: &Release, target: &serde_json::Value) -> bool {
    let mut packages = release
        .assets
        .iter()
        .filter(|asset| matches_filename(&asset.name, target));
    let Some(package) = packages.next() else {
        return false;
    };
    if packages.next().is_some() || package.size == 0 {
        return false;
    }
    let signature = format!("{}.sig", package.name);
    ["latest.json", signature.as_str()].iter().all(|name| {
        let mut assets = release.assets.iter().filter(|a| a.name == *name);
        assets.next().is_some_and(|a| a.size > 0) && assets.next().is_none()
    })
}

fn select_release<'a>(
    releases: &'a [Release],
    current: &Version,
    prereleases: bool,
) -> Option<(&'a Asset, Version)> {
    releases
        .iter()
        .filter(|r| !r.draft && (prereleases || !r.prerelease))
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.strip_prefix('v')?).ok()?;
            if version <= *current || (!prereleases && !version.pre.is_empty()) {
                return None;
            }
            let asset = r.assets.iter().find(|a| a.name == "latest.json")?;
            Some((asset, version))
        })
        .max_by(|a, b| a.1.cmp(&b.1))
}
#[tauri::command]
pub async fn check_update(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UpdateState>,
    selected: Option<String>,
    expected: Option<String>,
) -> Result<UpdateInfo, String> {
    launcher(window.label())?;
    crate::release::require_launcher(&window)?;
    let _busy = state.begin()?;
    *state.pending.lock().await = None;
    let current = app.package_info().version.clone();
    let checks = app.state::<crate::release::Checks>();
    let generation = checks.invalidate();
    let channel = channel(&app)?.for_version(&current);
    let exact = crate::release::canonical(&current.to_string()).is_some();
    if exact {
        let version = expected.as_deref().ok_or("update_missing")?;
        if !crate::release::matches_channel(
            &format!("v{version}"),
            selected.as_deref() != Some("stable"),
            selected.as_deref().ok_or("update_missing")?,
        ) {
            return Err("update_missing".into());
        }
    } else if !current.pre.as_str().starts_with("alpha.") {
        return Err("update_missing".into());
    }
    let mut releases = Vec::new();
    for page in 1..=4 {
        let batch: Vec<Release> = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?
            .get(format!(
                "https://api.github.com/repos/{}/releases?per_page=100&page={page}",
                channel.repository
            ))
            .header("User-Agent", format!("desktop-updater/{current}"))
            .send()
            .await
            .map_err(|_| "无法连接更新服务，请检查网络。")?
            .error_for_status()
            .map_err(|e| format!("更新服务返回错误：{e}"))?
            .json()
            .await
            .map_err(|_| "更新服务返回格式无效。")?;

        let finished = batch.len() < 100;
        releases.extend(batch);
        if finished {
            break;
        }
        if page == 4 {
            return Err("update_unavailable".into());
        }
    }
    if exact {
        let target = crate::release::target();
        releases.retain(|r| {
            has_signed_package(r, &target)
                && crate::release::matches_channel(
                    &r.tag_name,
                    r.prerelease,
                    selected.as_deref().unwrap(),
                )
        });
    }
    let Some((asset, version)) =
        select_release(&releases, &current, exact || channel.include_prereleases)
    else {
        return Ok(UpdateInfo {
            current_version: current.to_string(),
            version: None,
            notes: None,
        });
    };
    if exact
        && (expected.as_deref() != Some(version.to_string().as_str())
            || asset.browser_download_url
                != format!(
                    "https://github.com/{}/releases/download/v{version}/latest.json",
                    channel.repository
                ))
    {
        return Err("update_missing".into());
    }
    let endpoint = url::Url::parse(&asset.browser_download_url).map_err(|_| "更新地址无效。")?;
    if endpoint.scheme() != "https"
        || endpoint.host_str() != Some("github.com")
        || !endpoint
            .path()
            .starts_with(&format!("/{}/releases/download/", channel.repository))
    {
        return Err("更新地址与配置仓库不一致。".into());
    }
    let update = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .map_err(|e| e.to_string())?
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| format!("检查签名更新失败：{e}"))?
        .ok_or("该版本没有适用本平台的更新。")?;
    if checks.current() != generation
        || (exact
            && !matches_package(
                &update.download_url,
                &channel.repository,
                &version,
                &crate::release::target(),
            ))
    {
        return Err("update_missing".into());
    }
    if update.version != version.to_string() {
        return Err("更新清单与版本标签不一致。".into());
    }
    let info = UpdateInfo {
        current_version: current.to_string(),
        version: Some(update.version.clone()),
        notes: update.body.clone(),
    };
    *state.pending.lock().await = Some((generation, update));
    Ok(info)
}
#[derive(Clone, Serialize)]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}
#[tauri::command]
pub async fn install_update(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UpdateState>,
) -> Result<(), String> {
    launcher(window.label())?;
    crate::release::require_launcher(&window)?;
    let _busy = state.begin()?;
    let runtime = app.state::<crate::server::Runtime>();
    let _opening = runtime.opening.lock().await;
    state.installing.store(true, Ordering::Release);
    let installing = Busy(&state.installing);
    let update = state
        .pending
        .lock()
        .await
        .take()
        .filter(|(generation, _)| *generation == app.state::<crate::release::Checks>().current())
        .map(|(_, update)| update)
        .ok_or("请先检查更新。")?;
    let mut downloaded = 0;
    let bytes = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                let _ = window.emit("update-progress", Progress { downloaded, total });
            },
            || {},
        )
        .await
        .map_err(|e| format!("更新未安装：{e}。请重新检查更新后再试。"))?;
    let _ = window.emit("update-stage", "正在等待本地任务完成并安全关闭服务…");
    let resume = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("update-resume.json");
    if let Some(workspace) = runtime.workspace(&app) {
        std::fs::create_dir_all(resume.parent().ok_or("更新恢复路径无效。")?)
            .map_err(|e| e.to_string())?;
        let target = workspace
            .url()
            .map_err(|e| e.to_string())?
            .origin()
            .ascii_serialization();
        std::fs::write(
            &resume,
            serde_json::to_vec(&crate::server::Preferences {
                server_url: if target == crate::server::LOCAL_URL {
                    String::new()
                } else {
                    target
                },
            })
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(error) = runtime.drain().await {
        let _ = std::fs::remove_file(&resume);
        return Err(error);
    }
    let _ = window.emit("update-stage", "正在安装更新，完成后将自动启动…");
    update.install(bytes).map_err(|e| {
        let _ = std::fs::remove_file(&resume);
        format!("更新未安装：{e}。可重新打开工作空间或重试更新。")
    })?;
    // Official updater replaces only the application bundle; service data lives elsewhere.
    drop(installing);
    drop(_busy);
    app.restart();
}
#[cfg(test)]
mod tests {
    use super::*;
    fn release(v: &str, pre: bool, draft: bool, asset: bool) -> Release {
        Release {
            tag_name: v.into(),
            prerelease: pre,
            draft,
            body: None,
            assets: if asset {
                vec![Asset {
                    name: "latest.json".into(),
                    browser_download_url: "https://example.invalid/latest.json".into(),
                    digest: None,
                    size: 0,
                }]
            } else {
                vec![]
            },
        }
    }
    #[test]
    fn missing_or_ambiguous_companions_are_excluded() {
        let target = serde_json::json!({"package":"deb"});
        let mut r = release("v1.0.0", false, false, true);
        r.assets[0].size = 1;
        for name in [
            "client_amd64.deb",
            "client_amd64.deb.sig",
            "another_amd64.deb",
        ] {
            r.assets.push(Asset {
                name: name.into(),
                browser_download_url: format!("https://example.invalid/{name}"),
                size: 1,
                digest: None,
            });
            assert_eq!(has_signed_package(&r, &target), name.ends_with(".sig"));
        }
    }
    #[test]
    fn native_package_exactly_matches_notice_target_and_tag() {
        let version = Version::parse("1.0.0-beta").unwrap();
        let target = serde_json::json!({"package":"deb","arch":"x86_64"});
        let matches = |file: &str| {
            matches_package(
                &url::Url::parse(&format!(
                    "https://github.com/example/client/releases/download/{file}"
                ))
                .unwrap(),
                "example/client",
                &version,
                &target,
            )
        };
        assert!(matches("v1.0.0-beta/client_amd64.deb"));
        for bad in [
            "v1.0.0/client_amd64.deb",
            "v1.0.0-beta/client_amd64.AppImage",
            "v1.0.0-beta/client_arm64.deb",
            "v1.0.0-beta/client_amd64.deb?q=1",
        ] {
            assert!(!matches(bad));
        }
    }
    #[test]
    fn semver_prerelease_order_and_stable_channel() {
        let rs = vec![
            release("v0.1.0-alpha.2", true, false, true),
            release("v0.1.0-alpha.10", true, false, true),
            release("v0.1.0-alpha.99", true, true, true),
            release("v0.2.0", false, false, false),
        ];
        let current = Version::parse("0.1.0-alpha.1").unwrap();
        assert_eq!(
            select_release(&rs, &current, true).unwrap().1.to_string(),
            "0.1.0-alpha.10"
        );
        assert!(select_release(&rs, &current, false).is_none());
        assert!(select_release(&rs, &Version::parse("0.1.0").unwrap(), true).is_none());
    }
    #[test]
    fn business_window_cannot_update_and_operations_are_serial() {
        assert!(launcher("workspace").is_err());
        assert!(launcher("launcher").is_ok());
        let state = UpdateState::default();
        let first = state.begin().unwrap();
        assert!(state.begin().is_err());
        drop(first);
        assert!(state.begin().is_ok());
    }
    #[tokio::test]
    #[ignore = "run e2e/upgrade/test-updater.py to create temporary signed artifacts"]
    async fn signed_download_rejects_tampering_and_relabelled_versions() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::{Arc, atomic::AtomicUsize},
        };
        let dir = std::path::PathBuf::from(
            std::env::var("UPDATER_TEST_DIR").expect("signed fixture directory"),
        );
        let payload = std::fs::read(dir.join("payload.bin")).unwrap();
        let signature = std::fs::read_to_string(dir.join("payload.bin.sig")).unwrap();
        let key = std::fs::read_to_string(dir.join("test.key.pub")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let mode = Arc::new(AtomicUsize::new(0));
        let server_mode = mode.clone();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let expected = payload.clone();
        let thread = std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // macOS inherits the listener's nonblocking flag on accepted sockets.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 8192];
                let n = stream.read(&mut request).unwrap();
                let scenario = server_mode.load(Ordering::Acquire);
                let body = if String::from_utf8_lossy(&request[..n]).contains("GET /manifest") {
                    serde_json::to_vec(&serde_json::json!({"version":if scenario==2 {"9.9.10"}else{"9.9.9"},"platforms":{"fixture":{"url":format!("http://{address}/payload"),"signature":signature.trim()}}})).unwrap()
                } else if scenario == 1 {
                    b"tampered".to_vec()
                } else {
                    payload.clone()
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert("updater".into(),serde_json::json!({"pubkey":key.trim(),"requireSignedVersion":true,"dangerousInsecureTransportProtocol":true}));
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();
        let mut results = Vec::new();
        for scenario in 0..3 {
            mode.store(scenario, Ordering::Release);
            let update = app
                .updater_builder()
                .target("fixture")
                .no_proxy()
                .executable_path(dir.join("Fixture.app/Contents/MacOS/Fixture"))
                .endpoints(vec![format!("http://{address}/manifest").parse().unwrap()])
                .unwrap()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap()
                .check()
                .await
                .unwrap()
                .unwrap();
            results.push(update.download(|_, _| {}, || {}).await);
        }
        stopping.store(true, Ordering::Release);
        thread.join().unwrap();
        assert_eq!(results[0].as_ref().unwrap(), &expected);
        assert!(
            results[1].is_err(),
            "modified download must fail signature verification"
        );
        assert!(
            results[2].is_err(),
            "old signed payload must not be relabelled as a newer version"
        );
    }
}
