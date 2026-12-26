//! The launcher owns the bundled service; remote workspaces have no native permissions.
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{Manager, webview::PageLoadEvent};

pub const LOCAL_URL: &str = "http://127.0.0.1:4290";

#[derive(Default)]
pub struct Runtime {
    child: Mutex<Option<Child>>,
    draining: AtomicBool,
    workspace: Mutex<Option<Workspace>>,
    pub(crate) opening: tokio::sync::Mutex<()>,
}
#[derive(Clone)]
struct Workspace {
    label: String,
    server_url: String,
}

impl Runtime {
    pub fn workspace(&self, app: &tauri::AppHandle) -> Option<tauri::WebviewWindow> {
        let selection = self.workspace.lock().unwrap().clone()?;
        app.get_webview_window(&selection.label)
    }

    pub async fn drain(&self) -> Result<(), String> {
        {
            let mut guard = self.child.lock().unwrap();
            if let Some(child) = guard.as_mut() {
                // EOF is the private, cross-platform shutdown signal. No network endpoint.
                self.draining.store(true, Ordering::Release);
                child.stdin.take();
            } else {
                return Ok(());
            }
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        loop {
            {
                let mut guard = self.child.lock().unwrap();
                if let Some(child) = guard.as_mut() {
                    if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                        guard.take();
                        self.draining.store(false, Ordering::Release);
                        return if status.success() {
                            Ok(())
                        } else {
                            Err(format!("本地服务未正常退出（{status}），已取消升级。"))
                        };
                    }
                } else {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(
                    "本地任务仍在结束中，未强制停止服务，也未安装更新。稍后可重新检查更新。".into(),
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn stop(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

pub use crate::connection::Preferences;
use crate::connection::{read_preferences, save_preferences};

#[tauri::command]
pub async fn connection_settings(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<Preferences>, String> {
    if window.label() != "launcher" {
        return Err("只能从连接设置窗口读取连接设置。".into());
    }
    let result = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())
        .and_then(|data| read_preferences(&data));
    if !matches!(&result, Ok(Some(_))) {
        window.show().map_err(|e| e.to_string())?;
    }
    result
}

fn spawn_server(
    executable: &Path,
    data: &Path,
    bind: &str,
    workers: Option<&Path>,
) -> Result<Child, String> {
    // Never mistake a service already listening on this port for our child.
    let probe = std::net::TcpListener::bind(bind)
        .map_err(|e| format!("本地服务端口 {bind} 不可用：{e}"))?;
    drop(probe);
    std::fs::create_dir_all(data).map_err(|e| format!("无法创建本地数据目录：{e}"))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("server.log"))
        .map_err(|e| format!("无法打开服务日志：{e}"))?;
    let mut command = Command::new(executable);
    command
        .args(["--desktop-control", "--bind", bind, "--data-dir"])
        .arg(data)
        .current_dir(data)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(log);
    if let Some(workers) = workers {
        command.env("ACTIONS_WORKER_DIR", workers);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
        .spawn()
        .map_err(|e| format!("无法启动本地服务：{e}"))
}

async fn wait_ready(runtime: &Runtime, data: &Path, target: &str) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|e| e.to_string())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        {
            let mut guard = runtime.child.lock().unwrap();
            let child = guard.as_mut().ok_or("本地服务已停止。")?;
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Err(format!(
                    "本地服务启动失败（{status}）。请查看 {}",
                    data.join("server.log").display()
                ));
            }
        }
        if let Ok(response) = client.get(format!("{target}/api/status")).send().await {
            if response.status().is_success() {
                if let Ok(status) = response.json::<serde_json::Value>().await {
                    let identity =
                        std::fs::read_to_string(data.join("instance-id")).unwrap_or_default();
                    if !identity.trim().is_empty()
                        && status["ok"] == true
                        && status["instance_id"].as_str() == Some(identity.trim())
                    {
                        return Ok(());
                    }
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "本地服务未能在 30 秒内就绪，请查看 {}",
                data.join("server.log").display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(serde::Serialize)]
pub struct WorkspaceOpened {
    changed: bool,
    error: Option<String>,
}

#[tauri::command]
pub async fn open_workspace(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    server_url: String,
    confirm_switch: Option<bool>,
) -> Result<WorkspaceOpened, String> {
    if window.label() != "launcher" {
        return Err("只能从连接设置窗口打开工作空间。".into());
    }
    let result =
        open_workspace_inner(&app, &window, server_url, confirm_switch == Some(true)).await;
    if !matches!(&result, Ok(opened) if opened.error.is_none()) {
        let _ = window.show();
        let _ = window.set_focus();
    }
    result
}
async fn open_workspace_inner(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
    server_url: String,
    confirmed: bool,
) -> Result<WorkspaceOpened, String> {
    let runtime = app.state::<Runtime>();
    let _opening = runtime.opening.lock().await;
    let target = server_url.trim();
    let local = target.is_empty();
    let mut url = url::Url::parse(if local { LOCAL_URL } else { target })
        .map_err(|_| "服务地址格式不正确。".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("服务地址必须是 HTTP 或 HTTPS 地址。".into());
    }
    let data = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let active = runtime.workspace.lock().unwrap().clone();
    let previous = active
        .as_ref()
        .and_then(|workspace| app.get_webview_window(&workspace.label));
    let changed = match &active {
        Some(workspace) => workspace.server_url != target,
        None => read_preferences(&data)
            .ok()
            .flatten()
            .is_some_and(|settings| settings.server_url != target),
    };
    if previous.is_some() && changed && !confirmed {
        return Err("navigation_confirmation".into());
    }
    let mut restarted = false;
    if local {
        {
            let mut guard = runtime.child.lock().unwrap();
            let running = match guard.as_mut() {
                Some(child) => child.try_wait().map_err(|e| e.to_string())?.is_none(),
                None => false,
            };
            if running && runtime.draining.load(Ordering::Acquire) {
                return Err("本地服务仍在等待任务结束，请稍后再打开工作空间。".into());
            }
            if !running {
                runtime.draining.store(false, Ordering::Release);
                restarted = true;
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let sidecar =
                    exe.with_file_name(format!("ferry-server{}", std::env::consts::EXE_SUFFIX));
                *guard = Some(spawn_server(
                    &sidecar,
                    &data,
                    "127.0.0.1:4290",
                    Some(
                        &app.path()
                            .resource_dir()
                            .map_err(|e| e.to_string())?
                            .join("actions-workers"),
                    ),
                )?);
            }
        }
        if let Err(error) = wait_ready(&runtime, &data, LOCAL_URL).await {
            runtime.stop();
            return Err(error);
        }
        // Only the owned, identity-checked sidecar may supply setup proof.
        // A fragment is never sent in HTTP requests or server access logs.
        match std::fs::read_to_string(data.join("setup-token")) {
            Ok(token) if !token.trim().is_empty() => {
                url.set_fragment(Some(&format!("setup={}", token.trim())))
            }
            Ok(_) => return Err("初始化凭据为空，请重启本地服务。".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("无法读取初始化凭据：{error}")),
        }
    }

    if let Some(workspace) = previous.as_ref().filter(|_| !changed && !restarted) {
        workspace.show().map_err(|e| e.to_string())?;
        workspace.unminimize().map_err(|e| e.to_string())?;
        workspace.set_focus().map_err(|e| e.to_string())?;
        save_preferences(
            &data,
            &Preferences {
                server_url: target.into(),
            },
        )?;
        window.hide().map_err(|e| e.to_string())?;
        return Ok(WorkspaceOpened {
            changed: false,
            error: None,
        });
    }

    if previous.is_some() && !confirmed {
        return Err("navigation_confirmation".into());
    }
    // Stage another window while the active workspace still owns its document.
    let label = if active
        .as_ref()
        .is_some_and(|workspace| workspace.label == "workspace")
    {
        "workspace-alternate"
    } else {
        "workspace"
    };
    let expected_origin = url.origin();
    let script = shell_script(&expected_origin, &crate::release::shell_info(app));
    let blank = url::Url::parse("about:blank").unwrap();
    let (loaded, load) = tokio::sync::oneshot::channel();
    let loaded = Mutex::new(Some(loaded));
    let workspace =
        tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::External(blank))
            .initialization_script(script)
            .on_page_load(move |_, page| {
                if matches!(page.event(), PageLoadEvent::Finished)
                    && page.url().as_str() != "about:blank"
                    && let Some(loaded) = loaded.lock().unwrap().take()
                {
                    let _ = loaded.send(page.url().clone());
                }
            })
            .title("Ferry")
            .inner_size(1280.0, 800.0)
            .visible(false)
            .build()
            .map_err(|e| e.to_string())?;
    let replacement = async {
        if let Some(previous) = previous.as_ref() {
            check_workspace_leave(previous).await?;
        }
        let document_loaded = async {
            if !local {
                verify_remote_server(&url).await?;
            }
            workspace.navigate(url).map_err(|_| "navigation_failed")?;
            if previous.is_none() {
                // No working window depends on how long this page takes. The server answered as
                // Ferry, and the bundled one already passed its instance identity check.
                return Ok(());
            }
            let loaded = load.await.map_err(|_| "navigation_failed")?;
            if !workspace_origin_matches(&expected_origin, &loaded) {
                return Err("navigation_failed".into());
            }
            let (send, receive) = tokio::sync::oneshot::channel();
            let send = Mutex::new(Some(send));
            let origin = serde_json::to_string(&loaded.origin().ascii_serialization()).unwrap();
            // WebView2 also reports completion for its opaque error page.
            workspace
                .eval_with_callback(format!("window.origin === {origin}"), move |result| {
                    if let Some(send) = send.lock().unwrap().take() {
                        let _ = send.send(result == "true");
                    }
                })
                .map_err(|_| "navigation_failed")?;
            if matches!(receive.await, Ok(true)) {
                Ok::<_, String>(())
            } else {
                Err("navigation_failed".into())
            }
        };
        if !matches!(
            tokio::time::timeout(Duration::from_secs(15), document_loaded).await,
            Ok(Ok(()))
        ) {
            return Err("navigation_failed".into());
        }
        if let Some(previous) = previous.as_ref() {
            // The old page can acquire a draft or start an upload during loading.
            check_workspace_leave(previous).await?;
            if !workspace
                .url()
                .is_ok_and(|loaded| workspace_origin_matches(&expected_origin, &loaded))
            {
                return Err("navigation_failed".into());
            }
            close_workspace(app, previous).await?;
        }
        Ok::<_, String>(())
    }
    .await;
    if let Err(error) = replacement {
        let _ = workspace.destroy();
        return Err(error);
    }

    *runtime.workspace.lock().unwrap() = Some(Workspace {
        label: label.into(),
        server_url: target.into(),
    });
    let handle = app.clone();
    workspace.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed)
            && handle
                .state::<Runtime>()
                .workspace
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|active| active.label == label)
        {
            if let Some(launcher) = handle.get_webview_window("launcher") {
                let _ = launcher.show();
                let _ = launcher.set_focus();
            }
        }
    });
    let saved = save_preferences(
        &data,
        &Preferences {
            server_url: target.into(),
        },
    );
    if changed {
        app.state::<crate::release::Checks>().invalidate();
    }
    // Once the old window is gone, report the committed switch even if a later operation fails.
    let error = workspace
        .show()
        .and_then(|_| workspace.set_focus())
        .map_err(|e| e.to_string())
        .and(saved)
        .and_then(|_| window.hide().map_err(|e| e.to_string()))
        .err();
    Ok(WorkspaceOpened { changed, error })
}

/// The selected origin, or the same host after its server moved the visitor from HTTP to HTTPS.
fn workspace_origin_matches(expected: &url::Origin, loaded: &url::Url) -> bool {
    let actual = loaded.origin();
    if &actual == expected {
        return true;
    }
    matches!(
        (expected, &actual),
        (
            url::Origin::Tuple(from, host, 80),
            url::Origin::Tuple(to, same, 443),
        ) if from == "http" && to == "https" && host == same
    )
}

async fn verify_remote_server(target: &url::Url) -> Result<(), String> {
    let expected = target.origin();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if workspace_origin_matches(&expected, attempt.url()) && attempt.previous().len() < 10 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "navigation_failed")?;
    crate::connection::verify_server(&client, target).await
}

async fn check_workspace_leave(previous: &tauri::WebviewWindow) -> Result<(), String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let send = Mutex::new(Some(send));
    previous
        .eval_with_callback(
            "window.dispatchEvent(new Event('client-shell:before-leave', {cancelable:true})) && \
         window.dispatchEvent(new Event('beforeunload', {cancelable:true}))",
            move |result| {
                if let Some(send) = send.lock().unwrap().take() {
                    let _ = send.send(result == "true");
                }
            },
        )
        .map_err(|_| "navigation_blocked")?;
    if !matches!(
        tokio::time::timeout(Duration::from_secs(3), receive).await,
        Ok(Ok(true))
    ) {
        return Err("navigation_blocked".into());
    }
    Ok(())
}

async fn close_workspace(
    app: &tauri::AppHandle,
    previous: &tauri::WebviewWindow,
) -> Result<(), String> {
    previous.close().map_err(|e| e.to_string())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while app.get_webview_window(previous.label()).is_some() {
        if tokio::time::Instant::now() >= deadline {
            return Err("navigation_failed".into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

fn shell_script(origin: &url::Origin, info: &serde_json::Value) -> String {
    format!(
        r#"(() => {{
        if (window !== top || !/^https?:$/.test(location.protocol)) return;
        const original = location.origin === {} ? Object.freeze({}) : null; let info=original;
        Object.defineProperty(window,'__CLIENT_SHELL__', {{get:()=>info}});
        addEventListener('pagehide',()=>{{info=null;}});
        addEventListener('pageshow',e=>{{if(e.persisted) info=original;}});
    }})();"#,
        serde_json::to_string(&origin.ascii_serialization()).unwrap(),
        info
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_requires_the_selected_origin() {
        let target = url::Url::parse("https://server.example.invalid/base").unwrap();
        for (loaded, matches) in [
            ("https://server.example.invalid/sign-in", true),
            ("https://other.example.invalid/", false),
            ("http://server.example.invalid/", false),
            ("https://server.example.invalid:8443/", false),
            ("about:blank", false),
        ] {
            assert_eq!(
                workspace_origin_matches(&target.origin(), &url::Url::parse(loaded).unwrap()),
                matches,
                "{loaded}"
            );
        }
    }

    #[test]
    fn a_saved_http_address_may_move_to_https_on_the_same_host() {
        let saved = url::Url::parse("http://server.example.invalid/").unwrap();
        for (loaded, matches) in [
            ("https://server.example.invalid/sign-in", true),
            ("https://www.server.example.invalid/", false),
            ("https://server.example.invalid:8443/", false),
        ] {
            assert_eq!(
                workspace_origin_matches(&saved.origin(), &url::Url::parse(loaded).unwrap()),
                matches,
                "{loaded}"
            );
        }
        let custom = url::Url::parse("http://server.example.invalid:8080/").unwrap();
        let secure = url::Url::parse("https://server.example.invalid/").unwrap();
        assert!(!workspace_origin_matches(&custom.origin(), &secure));
    }

    #[tokio::test]
    async fn remote_switch_requires_a_successful_status_from_the_selected_origin() {
        use std::io::{BufRead, BufReader, Write};
        for (status, body, matches) in [
            ("200 OK", r#"{"ok":true}"#, true),
            ("200 OK", r#"{"ok":false}"#, false),
            ("404 Not Found", r#"{"ok":true}"#, false),
            ("200 OK", "<html>Error</html>", false),
            (
                "302 Found\r\nLocation: http://localhost:1/api/status",
                "",
                false,
            ),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let target = url::Url::parse(&format!(
                "http://{}/base?query#fragment",
                listener.local_addr().unwrap()
            ))
            .unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = String::new();
                BufReader::new(&stream).read_line(&mut request).unwrap();
                assert!(request.starts_with("GET /base/api/status "));
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            assert_eq!(
                verify_remote_server(&target).await.is_ok(),
                matches,
                "{status} {body}"
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn connection_selection_survives_reload_and_migrates_update_resume() {
        let data = std::env::temp_dir().join(format!("desktop-preferences-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        assert!(read_preferences(&data).unwrap().is_none());
        std::fs::write(
            data.join("update-resume.json"),
            br#"{"server_url":"https://old.example.invalid"}"#,
        )
        .unwrap();
        assert_eq!(
            read_preferences(&data).unwrap().unwrap().server_url,
            "https://old.example.invalid"
        );
        for target in ["", "https://remote.example.invalid/base", ""] {
            save_preferences(
                &data,
                &Preferences {
                    server_url: target.into(),
                },
            )
            .unwrap();
            assert!(!data.join("update-resume.json").exists());
            assert_eq!(read_preferences(&data).unwrap().unwrap().server_url, target);
        }
        std::fs::write(data.join("connection.json"), "broken").unwrap();
        assert!(read_preferences(&data).is_err());
        save_preferences(&data, &Preferences::default()).unwrap();
        assert_eq!(read_preferences(&data).unwrap().unwrap().server_url, "");
        std::fs::remove_dir_all(data).unwrap();
    }

    /// Start the bundled server on a fresh loopback port. A `:0` port comes
    /// from the ephemeral range, so a parallel test probing `127.0.0.1:0` (see
    /// `missing_sidecar_is_actionable`) or an outbound connection can take it
    /// between our release and the server's bind. Only such collisions are
    /// retried; any other failure is reported unchanged.
    async fn start_on_free_port(runtime: &Runtime, executable: &Path, data: &Path) -> String {
        let taken = || {
            std::fs::read_to_string(data.join("server.log"))
                .map(|log| {
                    let log = log.to_ascii_lowercase();
                    log.contains("address already in use")
                        || log.contains("os error 48")
                        || log.contains("os error 98")
                        || log.contains("os error 10048")
                })
                .unwrap_or(false)
        };
        let mut last = String::new();
        for _ in 0..20 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let bind = listener.local_addr().unwrap().to_string();
            drop(listener);
            match spawn_server(executable, data, &bind, None) {
                Ok(child) => *runtime.child.lock().unwrap() = Some(child),
                Err(error) if error.contains("不可用") => {
                    last = error;
                    continue;
                }
                Err(error) => panic!("{error}"),
            }
            match wait_ready(runtime, data, &format!("http://{bind}")).await {
                Ok(()) => return bind,
                Err(error) if error.contains("启动失败") && taken() => last = error,
                Err(error) => panic!("{error}"),
            }
        }
        panic!("no usable loopback port after 20 attempts: {last}");
    }

    // Run against the real built server, including migrations and restart persistence.
    #[tokio::test]
    #[ignore = "requires DESKTOP_TEST_SERVER pointing to a built server"]
    async fn bundled_service_lifecycle() {
        let executable = std::env::var_os("DESKTOP_TEST_SERVER").expect("DESKTOP_TEST_SERVER");
        let data = std::env::temp_dir().join(format!("desktop-lifecycle-{}", std::process::id()));
        let runtime = Runtime::default();
        let bind = start_on_free_port(&runtime, Path::new(&executable), &data).await;
        let target = format!("http://{bind}");
        let identity = std::fs::read_to_string(data.join("instance-id")).unwrap();
        assert!(data.join("ferry.sqlite").exists());
        assert!(data.join("master.key").exists());
        let token = std::fs::read_to_string(data.join("setup-token")).unwrap();
        let client = reqwest::Client::new();
        let initialized = client.post(format!("{target}/api/setup"))
            .header("X-Ferry-Request", "1")
            .json(&serde_json::json!({"token": token, "email": "desktop@example.invalid", "name": "Desktop admin", "password": "temporary-desktop-password"}))
            .send().await.unwrap();
        assert!(initialized.status().is_success());
        assert!(initialized.headers().contains_key("set-cookie"));
        assert!(!data.join("setup-token").exists());
        // A second process cannot silently attach to the already running service.
        assert!(
            spawn_server(Path::new(&executable), &data, &bind, None)
                .unwrap_err()
                .contains("不可用")
        );
        runtime.drain().await.unwrap();
        assert!(std::net::TcpStream::connect(&bind).is_err());
        // Restart from the same data directory; identity and setup must persist.
        let bind = start_on_free_port(&runtime, Path::new(&executable), &data).await;
        let target = format!("http://{bind}");
        assert_eq!(
            identity,
            std::fs::read_to_string(data.join("instance-id")).unwrap()
        );
        assert!(!data.join("setup-token").exists());
        let setup: serde_json::Value = client
            .get(format!("{target}/api/setup"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(setup["required"], false);
        runtime.drain().await.unwrap();
        assert!(
            std::fs::read_to_string(data.join("server.log"))
                .unwrap()
                .contains("服务已安全关闭")
        );
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn missing_sidecar_is_actionable() {
        let data = std::env::temp_dir().join(format!("desktop-missing-{}", std::process::id()));
        assert!(
            spawn_server(Path::new("/missing/server"), &data, "127.0.0.1:0", None)
                .unwrap_err()
                .contains("无法启动本地服务")
        );
        std::fs::remove_dir_all(data).unwrap();
    }
}
