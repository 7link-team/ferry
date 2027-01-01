//! Native service installation and protected configuration for the runner.

mod progress;
mod stop;
pub(crate) mod supervisor;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    server: String,
    token: Option<String>,
    state_dir: PathBuf,
    service_name: String,
    user_service: bool,
    #[serde(default)]
    terminal_conversations: bool,
}

/// Whether two files have identical bytes (the installer and the installed service binary).
fn same_contents(left: &Path, right: &Path) -> anyhow::Result<bool> {
    use std::io::Read;
    if std::fs::metadata(left)?.len() != std::fs::metadata(right)?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (std::fs::File::open(left)?, std::fs::File::open(right)?);
    let (mut a, mut b) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let read = left.read(&mut a)?;
        if read == 0 {
            return Ok(true);
        }
        right.read_exact(&mut b[..read])?;
        if a[..read] != b[..read] {
            return Ok(false);
        }
    }
}

fn regular_file(path: &Path) -> anyhow::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(
                meta.is_file() && !meta.file_type().is_symlink(),
                "服务配置必须是普通文件：{}",
                path.display()
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let uid = unsafe { libc::geteuid() };
                anyhow::ensure!(
                    (meta.uid() == uid || meta.uid() == 0) && meta.mode() & 0o022 == 0,
                    "服务文件所有者或写权限不安全：{}",
                    path.display()
                );
            }
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

impl Settings {
    fn load(path: &Path) -> anyhow::Result<Self> {
        anyhow::ensure!(regular_file(path)?, "服务配置不存在：{}", path.display());
        let value: Self =
            serde_json::from_slice(&std::fs::read(path)?).context("无法读取服务配置")?;
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> anyhow::Result<()> {
        validate_name(&self.service_name)?;
        crate::transport::ws_url(&self.server, "/api/runners/connect")?;
        anyhow::ensure!(
            !self.server.chars().any(char::is_control),
            "服务地址不能包含控制字符"
        );
        anyhow::ensure!(self.state_dir.is_absolute(), "服务状态目录必须是绝对路径");
        anyhow::ensure!(
            self.token
                .as_ref()
                .is_some_and(|token| !token.trim().is_empty())
                || crate::enrollment::Enrolment::load(&self.state_dir).is_some(),
            "首次安装需要注册令牌"
        );
        Ok(())
    }

    fn store(&self, path: &Path) -> anyhow::Result<()> {
        self.validate()?;
        if regular_file(path)? {
            let old = Self::load(path)?;
            anyhow::ensure!(
                old.server.trim_end_matches('/') == self.server.trim_end_matches('/')
                    && old.state_dir == self.state_dir
                    && old.service_name == self.service_name
                    && old.user_service == self.user_service,
                "已有服务连接到其他地址或状态目录；为保护主机身份，不能通过重复安装覆盖配置"
            );
            return Ok(());
        }
        let parent = path.parent().context("服务配置目录无效")?;
        std::fs::create_dir_all(parent)?;
        // tempfile creates with 0600 on Unix; publish only a complete, synced file.
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        pending.write_all(&serde_json::to_vec(self)?)?;
        pending.as_file().sync_all()?;
        match pending.persist_noclobber(path) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                self.store(path)
            }
            Err(error) => Err(error.error.into()),
        }
    }

    fn validate_rebind(&self, old: &Self) -> anyhow::Result<()> {
        self.validate()?;
        anyhow::ensure!(
            old.state_dir == self.state_dir
                && old.service_name == self.service_name
                && old.user_service == self.user_service,
            "已有服务使用其他状态目录、服务名称或服务范围，不能重新绑定"
        );
        anyhow::ensure!(self.token.is_some(), "重新绑定需要新令牌");
        Ok(())
    }

    fn rebind(&self, path: &Path) -> anyhow::Result<bool> {
        self.validate()?;
        if !regular_file(path)? {
            return Ok(false);
        }
        let old = Self::load(path)?;
        self.validate_rebind(&old)?;
        if old.token == self.token
            && old.server.trim_end_matches('/') == self.server.trim_end_matches('/')
        {
            return Ok(false);
        }
        // Explicit --rebind carries a fresh enrolment token. Never send the old
        // server's key to the new server; enrol into the host selected by that token.
        match std::fs::remove_file(crate::enrollment::Enrolment::path(&self.state_dir)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.replace(path)?;
        Ok(true)
    }

    fn replace(&self, path: &Path) -> anyhow::Result<()> {
        let mut pending =
            tempfile::NamedTempFile::new_in(path.parent().context("服务配置目录无效")?)?;
        pending.write_all(&serde_json::to_vec(self)?)?;
        pending.as_file().sync_all()?;
        pending.persist(path)?;
        Ok(())
    }
}

fn validate_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name.len() <= 80
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')),
        "服务名称只允许字母、数字、横线、下划线和点，必须以字母或数字开头（最多80位）"
    );
    Ok(())
}

use clap::{Args, Parser, Subcommand};
use std::process::Command;

#[derive(Parser)]
#[command(about = "安装和管理主机代理系统服务")]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Install the current runner as an automatically started native service.
    Install {
        #[command(flatten)]
        service: Identity,
        #[arg(long)]
        server: String,
        #[arg(long, env = "FERRY_TOKEN", hide_env_values = true)]
        token: Option<String>,
        #[arg(long)]
        rebind: bool,
        #[arg(long)]
        state_dir: Option<PathBuf>,
        /// Enable terminal conversations on a Windows x64 service installation.
        #[arg(
            long,
            env = "FERRY_TERMINAL_CONVERSATIONS",
            num_args = 0..=1,
            default_missing_value = "true",
            require_equals = true
        )]
        terminal_conversations: Option<bool>,
        /// Seconds an old service may take to stop before it is forced to.
        /// Default: 600 while its tasks are running, 60 otherwise (Windows
        /// current-user installation: 30).
        #[arg(long, value_name = "SECONDS")]
        stop_timeout: Option<u64>,
    },
    /// Verify a signed update for this runner without modifying the service.
    VerifyUpdate {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        signature: PathBuf,
        #[arg(long)]
        artifact: PathBuf,
        #[arg(long)]
        version: String,
    },
    Start(Identity),
    Stop(Identity),
    Status(Identity),
    /// Remove the service registration, preserving host identity and data.
    Uninstall(Identity),
    #[command(hide = true)]
    Worker {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        failed_version: Option<String>,
    },
    #[command(hide = true)]
    Run {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        name: String,
    },
    /// Windows current-user installation: the supervisor under its keeper.
    #[cfg(windows)]
    #[command(hide = true)]
    Supervise {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        name: String,
    },
}
#[derive(Args)]
struct Identity {
    #[arg(long, default_value = "ferry-runner-agent")]
    name: String,
    /// Install for the current user instead of the machine (Windows logon task,
    /// systemd --user or LaunchAgent); no administrator rights are needed.
    #[arg(long)]
    user: bool,
}

pub fn dispatch() -> anyhow::Result<bool> {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("service")) {
        return Ok(false);
    }
    let mut action = Cli::parse_from(std::env::args_os().skip(1)).action;
    match &mut action {
        Action::Install {
            service,
            state_dir: None,
            ..
        }
        | Action::Start(service)
        | Action::Stop(service)
        | Action::Status(service)
        | Action::Uninstall(service) => service.resolve_legacy()?,
        _ => {}
    }
    match action {
        Action::Install {
            service,
            server,
            token,
            rebind,
            state_dir,
            stop_timeout,
            terminal_conversations,
        } => {
            validate_name(&service.name)?;
            let state_dir = state_dir.unwrap_or(service.default_state_dir()?);
            let settings = Settings {
                server,
                token,
                state_dir,
                service_name: service.name.clone(),
                user_service: service.user,
                terminal_conversations: false,
            };
            service.install(&settings, rebind, stop_timeout, terminal_conversations)?;
        }
        Action::VerifyUpdate {
            manifest,
            signature,
            artifact,
            version,
        } => {
            crate::update::verify_files(&manifest, &signature, &artifact, &version)?;
            println!("更新签名、版本、平台及文件完整性验证通过");
        }
        Action::Start(service) => service.control("start")?,
        Action::Stop(service) => service.control("stop")?,
        Action::Status(service) => service.control("status")?,
        Action::Uninstall(service) => service.uninstall()?,
        Action::Worker {
            config,
            name,
            failed_version,
        } => {
            let settings = Settings::load(&config)?;
            anyhow::ensure!(settings.service_name == name, "服务名称与安装配置不一致");
            let (stop, stopped) = tokio::sync::watch::channel(false);
            let (confirm, confirmation) = tokio::sync::watch::channel(false);
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::stdin().lock().lines() {
                    if matches!(line.as_deref(), Ok("confirm")) {
                        confirm.send_replace(true);
                    } else {
                        break;
                    }
                }
                stop.send_replace(true);
            });
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(crate::runtime::run_with_shutdown(
                    crate::cli::Config {
                        server: settings.server,
                        token: settings.token,
                        state_dir: settings.state_dir,
                        terminal_conversations: settings.terminal_conversations,
                        managed: true,
                        installation_scope: Some(
                            if settings.user_service {
                                "user"
                            } else {
                                "system"
                            }
                            .into(),
                        ),
                        confirmation: Some(confirmation),
                        // Set by the supervisor after a failed activation; never a flag,
                        // so older workers started after a rollback ignore it.
                        failed_reason: failed_version.as_ref().and_then(|_| {
                            std::env::var("FERRY_FAILED_REASON")
                                .ok()
                                .map(|reason| {
                                    reason
                                        .chars()
                                        .filter(|c| !c.is_control())
                                        .take(200)
                                        .collect()
                                })
                                .filter(|reason: &String| !reason.is_empty())
                        }),
                        failed_version,
                    },
                    stopped,
                ))?;
        }
        #[cfg(windows)]
        Action::Supervise { config, name } => {
            validate_name(&name)?;
            let settings = Settings::load(&config)?;
            anyhow::ensure!(
                settings.service_name == name && settings.user_service,
                "服务名称与安装配置不一致"
            );
            windows_user::supervise(config, name)?;
        }
        Action::Run { config, name } => {
            validate_name(&name)?;
            #[cfg(windows)]
            if Settings::load(&config)?.user_service {
                windows_user::run(config, name)?;
            } else {
                windows::run(config, name)?;
            }
            #[cfg(not(windows))]
            {
                let settings = Settings::load(&config)?;
                anyhow::ensure!(settings.service_name == name, "服务名称与安装配置不一致");
                supervisor::foreground(config)?;
            }
        }
    }
    Ok(true)
}

fn command(command: &mut Command) -> anyhow::Result<()> {
    // Arguments can include paths but never enrolment tokens or private keys.
    let status = command.status().context("无法调用系统服务管理器")?;
    anyhow::ensure!(status.success(), "系统服务命令执行失败：{status}");
    Ok(())
}

#[cfg(unix)]
fn secure_directory(root: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = unsafe { libc::geteuid() };
    let real = std::fs::canonicalize(root)?;
    // Check both lexical ancestors and symlink destinations: chmod on the leaf
    // alone cannot stop an untrusted parent owner from replacing the directory.
    for path in root.ancestors().chain(real.ancestors()) {
        let metadata = std::fs::symlink_metadata(path)?;
        anyhow::ensure!(
            metadata.uid() == uid || metadata.uid() == 0,
            "服务目录或父目录属于其他用户：{}",
            path.display()
        );
        if !metadata.file_type().is_symlink() {
            let shared_sticky_parent =
                path != root && path != real && metadata.mode() & 0o1000 != 0;
            anyhow::ensure!(
                metadata.mode() & 0o022 == 0 || shared_sticky_parent,
                "服务目录或父目录允许其他用户写入：{}",
                path.display()
            );
        }
    }
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(unix)]
fn check_registration(path: &Path, content: &str) -> anyhow::Result<bool> {
    if regular_file(path)? {
        let existing = std::fs::read(path)?;
        #[cfg(target_os = "macos")]
        let matches = matches_launchd_registration(&existing, content);
        #[cfg(not(target_os = "macos"))]
        let matches = existing == content.as_bytes();
        anyhow::ensure!(
            matches,
            "已有同名系统服务使用不同配置，拒绝覆盖：{}",
            path.display()
        );
        return Ok(true);
    }
    Ok(false)
}

#[cfg(unix)]
fn write_registration(path: &Path, content: &str) -> anyhow::Result<()> {
    if check_registration(path, content)? {
        return Ok(());
    }
    let parent = path.parent().context("服务注册路径无效")?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(content.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o644))?;
    }
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

/// Where the machine-wide service of this name keeps its state by default.
pub(crate) fn system_state_dir(name: &str) -> anyhow::Result<PathBuf> {
    validate_name(name)?;
    let mut service = Identity {
        name: name.to_owned(),
        user: false,
    };
    service.resolve_legacy()?;
    service.default_state_dir()
}

/// Installs and starts a machine-wide service with the given state.
#[cfg(target_os = "linux")]
pub(crate) fn preflight_system(name: &str, root: &Path) -> anyhow::Result<()> {
    validate_name(name)?;
    let service = Identity {
        name: name.into(),
        user: false,
    };
    let legacy = root.join("runner-service");
    let binary = if regular_file(&legacy)? {
        legacy
    } else {
        root.join("ferry-runner-service")
    };
    let config = root.join("service.json");
    if regular_file(&config)? {
        let current = Settings::load(&config)?;
        anyhow::ensure!(
            current.service_name == name && current.state_dir == root && !current.user_service,
            "状态目录已有其他系统服务配置"
        );
    }
    let (path, unit) = service.registration(&binary, &config, true)?;
    check_registration(&path, &unit)?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn control_system(name: &str, action: &str) -> anyhow::Result<()> {
    Identity {
        name: name.into(),
        user: false,
    }
    .control(action)
}

#[cfg(target_os = "linux")]
pub(crate) fn uninstall_system(name: &str) -> anyhow::Result<()> {
    validate_name(name)?;
    let service = Identity {
        name: name.into(),
        user: false,
    };
    if regular_file(&service.unit_path()?)? {
        service.uninstall()?;
    }
    Ok(())
}

pub(crate) fn install_system(
    name: &str,
    server: String,
    token: String,
    state_dir: PathBuf,
) -> anyhow::Result<()> {
    let settings = Settings {
        server,
        token: Some(token),
        state_dir,
        service_name: name.to_owned(),
        user_service: false,
        terminal_conversations: false,
    };
    let service = Identity {
        name: name.to_owned(),
        user: false,
    };
    service.install(&settings, false, None, None)
}

impl Identity {
    fn resolve_legacy(&mut self) -> anyhow::Result<()> {
        if self.name == "ferry-runner-agent" {
            let legacy = Self {
                name: "runner-agent".into(),
                user: self.user,
            };
            if !regular_file(&self.default_state_dir()?.join("service.json"))?
                && regular_file(&legacy.default_state_dir()?.join("service.json"))?
            {
                self.name = legacy.name;
            }
        }
        Ok(())
    }

    fn default_state_dir(&self) -> anyhow::Result<PathBuf> {
        if self.user {
            #[cfg(windows)]
            return Ok(PathBuf::from(
                std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA未设置")?,
            )
            .join(&self.name));
            #[cfg(not(windows))]
            {
                let home = std::env::var_os("HOME").context("无法确定用户目录")?;
                return Ok(PathBuf::from(home)
                    .join(if cfg!(target_os = "macos") {
                        "Library/Application Support"
                    } else {
                        ".local/state"
                    })
                    .join(&self.name));
            }
        }
        #[cfg(windows)]
        return Ok(
            PathBuf::from(std::env::var_os("ProgramData").context("ProgramData未设置")?)
                .join(&self.name),
        );
        #[cfg(not(windows))]
        Ok(PathBuf::from("/var/lib").join(&self.name))
    }

    fn install(
        &self,
        settings: &Settings,
        rebind: bool,
        stop_timeout: Option<u64>,
        terminal_conversations: Option<bool>,
    ) -> anyhow::Result<()> {
        validate_name(&self.name)?;
        settings.validate()?;
        anyhow::ensure!(
            terminal_conversations != Some(true) || cfg!(all(windows, target_arch = "x86_64")),
            "terminal conversations require a Windows x64 Runner"
        );
        let root = &settings.state_dir;
        #[cfg(unix)]
        {
            std::fs::create_dir_all(root)?;
            anyhow::ensure!(
                !std::fs::symlink_metadata(root)?.file_type().is_symlink(),
                "服务状态目录不能是符号链接"
            );
            secure_directory(root)?;
        }
        #[cfg(windows)]
        windows::secure_directory(root, self.user)?;
        let config = root.join("service.json");
        let mut current = regular_file(&config)?
            .then(|| Settings::load(&config))
            .transpose()?;
        let mut settings = settings.clone();
        if let Some(enabled) = terminal_conversations {
            settings.terminal_conversations = enabled;
        } else if let Some(current) = &current {
            settings.terminal_conversations = current.terminal_conversations;
        }
        let mut progress = progress::Progress::stdout();
        progress.begin("停止旧 Runner 服务");
        let mut rebinding = false;
        if rebind && let Some(old) = &current {
            settings.validate_rebind(old)?;
            rebinding = old.token != settings.token
                || old.server.trim_end_matches('/') != settings.server.trim_end_matches('/');
        }
        let legacy_binary = root.join(if cfg!(windows) {
            "runner-service.exe"
        } else {
            "runner-service"
        });
        let binary = if regular_file(&legacy_binary)? {
            legacy_binary
        } else {
            root.join(if cfg!(windows) {
                "ferry-runner-service.exe"
            } else {
                "ferry-runner-service"
            })
        };
        #[cfg(target_os = "linux")]
        let cluster_node = crate::cluster::local::service_owner(root, &self.name)? == Some(true);
        #[cfg(target_os = "linux")]
        {
            let (path, unit) = self.registration(&binary, &config, cluster_node)?;
            check_registration(&path, &unit)?;
        }
        #[cfg(target_os = "macos")]
        check_registration(
            &self.plist_path()?,
            &self.registration_plist(&binary, &config)?,
        )?;
        if !rebinding {
            settings.store(&config)?;
        }
        let terminal_changed = current
            .as_ref()
            .is_some_and(|old| old.terminal_conversations != settings.terminal_conversations);
        supervisor::check_installed(root)?;
        // Reinstalling a different (normally newer) runner must replace the
        // service binary even when the connection settings are unchanged.
        let present = regular_file(&binary)?;
        let differs = present && !same_contents(&std::env::current_exe()?, &binary)?;
        let staged = if rebinding || differs || !present {
            let mut temporary = tempfile::NamedTempFile::new_in(root)?;
            std::io::copy(
                &mut std::fs::File::open(std::env::current_exe()?)?,
                temporary.as_file_mut(),
            )?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                temporary
                    .as_file()
                    .set_permissions(std::fs::Permissions::from_mode(0o700))?;
            }
            temporary.as_file().sync_all()?;
            Some(temporary)
        } else {
            None
        };
        if rebinding || differs || terminal_changed {
            self.stop_old(&mut progress, stop_timeout, rebinding, &binary)?;
        } else {
            progress.finish("无需停止");
        }
        progress.begin("安装程序文件与配置");
        if rebinding {
            settings.rebind(&config)?;
        } else if terminal_changed && let Some(old) = &mut current {
            old.terminal_conversations = settings.terminal_conversations;
            old.replace(&config)?;
        }
        if let Some(temporary) = staged {
            if rebinding || differs {
                temporary.persist(&binary).map_err(|e| e.error)?;
            } else {
                temporary.persist_noclobber(&binary).map_err(|e| e.error)?;
            }
        }
        // Older versions staged by earlier automatic updates must not take over again.
        supervisor::reconcile_installed(root, env!("CARGO_PKG_VERSION"))?;
        // Service-manager tools may print on their own.
        progress.clear();
        self.register(&binary, &config)?;
        progress.finish("完成");
        progress.begin("启动 Runner 服务");
        self.start_new(&mut progress)
    }
}

#[cfg(target_os = "linux")]
impl Identity {
    fn unit_path(&self) -> anyhow::Result<PathBuf> {
        Ok(if self.user {
            PathBuf::from(std::env::var_os("HOME").context("无法确定用户目录")?)
                .join(".config/systemd/user")
        } else {
            PathBuf::from("/etc/systemd/system")
        }
        .join(format!("{}.service", self.name)))
    }
    fn systemctl(&self) -> Command {
        let mut cmd = Command::new("systemctl");
        if self.user {
            cmd.arg("--user");
        }
        cmd
    }
    fn registration(
        &self,
        binary: &Path,
        config: &Path,
        cluster_node: bool,
    ) -> anyhow::Result<(PathBuf, String)> {
        fn quote(path: &Path) -> anyhow::Result<String> {
            let text = path.to_str().context("服务路径不是UTF-8")?;
            anyhow::ensure!(!text.chars().any(char::is_control), "服务路径包含控制字符");
            Ok(format!(
                "\"{}\"",
                text.replace('\\', "\\\\")
                    .replace('\"', "\\\"")
                    .replace('%', "%%")
                    .replace('$', "$$")
            ))
        }
        let unit = format!(
            "[Unit]\nDescription=Ferry Runner host execution agent\nAfter=network-online.target\nWants=network-online.target\nStartLimitIntervalSec=0\n[Service]\nType=simple\nExecStart={} service run --config {} --name {}\nRestart=on-failure\nRestartSec=5\nKillMode=mixed\nTimeoutStopSec={}\nUMask=0077\n[Install]\nWantedBy={}\n",
            quote(binary)?,
            quote(config)?,
            self.name,
            if cluster_node { "110s" } else { "infinity" },
            if self.user {
                "default.target"
            } else {
                "multi-user.target"
            }
        );
        let path = self.unit_path()?;
        let unit = if binary
            .file_stem()
            .is_some_and(|name| name == "runner-service")
        {
            unit.replace(
                "Description=Ferry Runner host execution agent",
                "Description=Host execution agent",
            )
        } else {
            unit
        };
        Ok((path, unit))
    }
    fn register(&self, binary: &Path, config: &Path) -> anyhow::Result<()> {
        let cluster_node = config
            .parent()
            .map(|root| crate::cluster::local::service_owner(root, &self.name))
            .transpose()?
            .flatten()
            == Some(true);
        let (path, unit) = self.registration(binary, config, cluster_node)?;
        write_registration(&path, &unit)?;
        command(self.systemctl().arg("daemon-reload"))?;
        command(
            self.systemctl()
                .args(["enable", &format!("{}.service", self.name)]),
        )
    }
    fn control(&self, action: &str) -> anyhow::Result<()> {
        validate_name(&self.name)?;
        command(
            self.systemctl()
                .args([action, &format!("{}.service", self.name)]),
        )
    }
    fn uninstall(&self) -> anyhow::Result<()> {
        validate_name(&self.name)?;
        command(
            self.systemctl()
                .args(["disable", "--now", &format!("{}.service", self.name)]),
        )?;
        std::fs::remove_file(self.unit_path()?)?;
        command(self.systemctl().arg("daemon-reload"))
    }
}

#[cfg(any(target_os = "macos", test))]
fn matches_launchd_registration(existing: &[u8], expected: &str) -> bool {
    if existing == expected.as_bytes() {
        return true;
    }
    // v0.20.0-alpha emitted exactly this extra key. Keep a matching legacy
    // file untouched so the previous binary can still register on rollback.
    const MARKER: &str = "<key>ThrottleInterval</key><integer>5</integer>";
    const LEGACY: &[u8] = b"<key>ExitTimeOut</key><integer>0</integer>";
    let Some((prefix, suffix)) = expected.split_once(MARKER) else {
        return false;
    };
    suffix.starts_with("<key>StandardOutPath</key>")
        && existing
            .strip_prefix(prefix.as_bytes())
            .and_then(|bytes| bytes.strip_prefix(MARKER.as_bytes()))
            .and_then(|bytes| bytes.strip_prefix(LEGACY))
            == Some(suffix.as_bytes())
}

#[cfg(target_os = "macos")]
impl Identity {
    fn domain(&self) -> String {
        if self.user {
            format!("gui/{}", unsafe { libc::geteuid() })
        } else {
            "system".into()
        }
    }
    fn plist_path(&self) -> anyhow::Result<PathBuf> {
        Ok(if self.user {
            PathBuf::from(std::env::var_os("HOME").context("无法确定用户目录")?)
                .join("Library/LaunchAgents")
        } else {
            PathBuf::from("/Library/LaunchDaemons")
        }
        .join(format!("{}.plist", self.name)))
    }
    fn registration_plist(&self, binary: &Path, config: &Path) -> anyhow::Result<String> {
        fn xml(text: &str) -> String {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\"', "&quot;")
                .replace('\'', "&apos;")
        }
        let args = [
            binary.to_str().context("服务路径不是UTF-8")?,
            "service",
            "run",
            "--config",
            config.to_str().context("配置路径不是UTF-8")?,
            "--name",
            &self.name,
        ];
        let log = config.parent().unwrap().join("service.log");
        Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict><key>Label</key><string>{}</string><key>ProgramArguments</key><array>{}</array><key>RunAtLoad</key><true/><key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict><key>ThrottleInterval</key><integer>5</integer><key>StandardOutPath</key><string>{}</string><key>StandardErrorPath</key><string>{}</string></dict></plist>",
            xml(&self.name),
            args.iter()
                .map(|arg| format!("<string>{}</string>", xml(arg)))
                .collect::<String>(),
            xml(&log.to_string_lossy()),
            xml(&log.to_string_lossy())
        ))
    }
    fn register(&self, binary: &Path, config: &Path) -> anyhow::Result<()> {
        let path = self.plist_path()?;
        write_registration(&path, &self.registration_plist(binary, config)?)?;
        command(Command::new("plutil").arg("-lint").arg(&path))?;
        let target = format!("{}/{}", self.domain(), self.name);
        if !Command::new("launchctl")
            .args(["print", &target])
            .output()?
            .status
            .success()
        {
            command(
                Command::new("launchctl")
                    .arg("bootstrap")
                    .arg(self.domain())
                    .arg(path),
            )?;
        }
        Ok(())
    }
    fn control(&self, action: &str) -> anyhow::Result<()> {
        validate_name(&self.name)?;
        let target = format!("{}/{}", self.domain(), self.name);
        match action {
            "start" => {
                if !Command::new("launchctl")
                    .args(["print", &target])
                    .output()?
                    .status
                    .success()
                {
                    command(
                        Command::new("launchctl")
                            .arg("bootstrap")
                            .arg(self.domain())
                            .arg(self.plist_path()?),
                    )?;
                }
                command(Command::new("launchctl").args(["kickstart", &target]))
            }
            "stop" => self.stop_and_unload(),
            _ => command(Command::new("launchctl").args(["print", &target])),
        }
    }
    fn uninstall(&self) -> anyhow::Result<()> {
        self.control("stop")?;
        match std::fs::remove_file(self.plist_path()?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_user;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_service_opt_in_is_explicit_and_legacy_settings_default_to_off() {
        let mut data = serde_json::json!({
            "server": "https://ops.example.invalid",
            "token": "fixture-token",
            "state_dir": "/ferry",
            "service_name": "fixture-agent",
            "user_service": true
        });
        let legacy: Settings = serde_json::from_value(data.clone()).unwrap();
        assert!(!legacy.terminal_conversations);
        data["terminal_conversations"] = serde_json::json!(true);
        let settings: Settings = serde_json::from_value(data).unwrap();
        assert!(settings.terminal_conversations);
        assert_eq!(
            serde_json::to_value(settings).unwrap()["terminal_conversations"],
            true
        );
        for (flag, expected) in [
            ("--terminal-conversations", true),
            ("--terminal-conversations=false", false),
        ] {
            let cli = Cli::parse_from([
                "service",
                "install",
                "--server",
                "https://ops.example.invalid",
                flag,
            ]);
            assert!(
                matches!(cli.action, Action::Install { terminal_conversations: Some(enabled), .. } if enabled == expected)
            );
        }
    }

    fn scratch() -> std::path::PathBuf {
        tempfile::Builder::new()
            .prefix("runner-service-test-")
            .tempdir()
            .unwrap()
            .keep()
    }

    #[test]
    fn reinstall_preserves_enrolment_and_does_not_replace_pending_token() {
        let dir = scratch();
        let settings = Settings {
            server: "https://ops.example.invalid".into(),
            token: Some("first-token".into()),
            state_dir: dir.clone(),
            service_name: "fixture-agent".into(),
            user_service: true,
            terminal_conversations: false,
        };
        settings.store(&dir.join("service.json")).unwrap();
        std::fs::write(
            dir.join("runner.json"),
            br#"{"host_id":"123","key":"existing-key"}"#,
        )
        .unwrap();
        let replacement = Settings {
            token: Some("must-not-replace".into()),
            ..settings.clone()
        };
        replacement.store(&dir.join("service.json")).unwrap();
        let saved = Settings::load(&dir.join("service.json")).unwrap();
        assert_eq!(saved.token.as_deref(), Some("first-token"));
        assert_eq!(
            std::fs::read_to_string(dir.join("runner.json")).unwrap(),
            r#"{"host_id":"123","key":"existing-key"}"#
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explicit_rebind_replaces_token_and_removes_stale_key() {
        let dir = scratch();
        let settings = Settings {
            server: "https://ops.example.invalid".into(),
            token: Some("old".into()),
            state_dir: dir.clone(),
            service_name: "fixture-agent".into(),
            user_service: true,
            terminal_conversations: false,
        };
        let path = dir.join("service.json");
        settings.store(&path).unwrap();
        std::fs::write(
            dir.join("runner.json"),
            br#"{"host_id":"123","key":"old-key"}"#,
        )
        .unwrap();
        let replacement = Settings {
            token: Some("new".into()),
            ..settings
        };
        assert!(replacement.rebind(&path).unwrap());
        assert_eq!(Settings::load(&path).unwrap().token.as_deref(), Some("new"));
        assert!(!dir.join("runner.json").exists());
        assert!(!replacement.rebind(&path).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explicit_rebind_allows_server_move_without_reusing_old_identity() {
        let dir = scratch();
        let original = Settings {
            server: "http://127.0.0.1:5173".into(),
            token: Some("old".into()),
            state_dir: dir.clone(),
            service_name: "fixture-agent".into(),
            user_service: true,
            terminal_conversations: false,
        };
        let path = dir.join("service.json");
        original.store(&path).unwrap();
        std::fs::write(
            dir.join("runner.json"),
            br#"{"host_id":"123","key":"old-key"}"#,
        )
        .unwrap();
        let replacement = Settings {
            server: "http://127.0.0.1:4291".into(),
            token: Some("fresh-host-token".into()),
            ..original.clone()
        };
        // An ordinary reinstall remains unable to redirect an existing identity.
        assert!(replacement.store(&path).is_err());
        assert!(replacement.rebind(&path).unwrap());
        let saved = Settings::load(&path).unwrap();
        assert_eq!(saved.server, replacement.server);
        assert_eq!(saved.token, replacement.token);
        assert!(!dir.join("runner.json").exists());
        assert!(!replacement.rebind(&path).unwrap());
        for invalid in [
            Settings {
                state_dir: dir.join("other"),
                ..replacement.clone()
            },
            Settings {
                service_name: "other".into(),
                ..replacement.clone()
            },
            Settings {
                user_service: false,
                ..replacement.clone()
            },
            Settings {
                token: None,
                ..replacement.clone()
            },
        ] {
            assert!(invalid.rebind(&path).is_err());
            assert_eq!(Settings::load(&path).unwrap().server, replacement.server);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reinstall_cannot_redirect_registered_identity_to_another_server() {
        let dir = scratch();
        let settings = Settings {
            server: "https://ops.example.invalid".into(),
            token: Some("token".into()),
            state_dir: dir.clone(),
            service_name: "fixture-agent".into(),
            user_service: true,
            terminal_conversations: false,
        };
        settings.store(&dir.join("service.json")).unwrap();
        let other = Settings {
            server: "https://different.example.invalid".into(),
            ..settings
        };
        assert!(other.store(&dir.join("service.json")).is_err());
        assert_eq!(
            Settings::load(&dir.join("service.json")).unwrap().server,
            "https://ops.example.invalid"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn service_credentials_are_private_and_symlink_targets_are_not_overwritten() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = scratch();
        let settings = Settings {
            server: "https://ops.example.invalid".into(),
            token: Some("token".into()),
            state_dir: dir.clone(),
            service_name: "fixture-agent".into(),
            user_service: true,
            terminal_conversations: false,
        };
        let path = dir.join("service.json");
        settings.store(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let link = dir.join("link.json");
        symlink(&path, &link).unwrap();
        assert!(settings.store(&link).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_state_directory_cannot_be_claimed_by_two_services() {
        let dir = scratch();
        let first = Settings {
            server: "https://ops.example.invalid".into(),
            token: Some("first".into()),
            state_dir: dir.clone(),
            service_name: "first-agent".into(),
            user_service: true,
            terminal_conversations: false,
        };
        first.store(&dir.join("service.json")).unwrap();
        let other = Settings {
            service_name: "second-agent".into(),
            ..first.clone()
        };
        assert!(other.store(&dir.join("service.json")).is_err());
        let system = Settings {
            user_service: false,
            ..first
        };
        assert!(system.store(&dir.join("service.json")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn writable_parent_cannot_replace_privileged_agent_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch();
        let child = dir.join("state");
        std::fs::create_dir(&child).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(secure_directory(&child).is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        secure_directory(&child).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_existing_registration_fails_preflight() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.service");
        assert!(!check_registration(&path, "ExecStart=/first").unwrap());
        write_registration(&path, "ExecStart=/first").unwrap();
        assert!(check_registration(&path, "ExecStart=/first").unwrap());
        assert!(check_registration(&path, "ExecStart=/other").is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "ExecStart=/first");
    }

    #[test]
    fn launchd_accepts_only_the_same_current_or_shipped_legacy_registration() {
        let current = concat!(
            "<dict><key>Label</key><string>ferry-runner</string>",
            "<key>ProgramArguments</key><array><string>/var/lib/ferry/runner</string></array>",
            "<key>ThrottleInterval</key><integer>5</integer>",
            "<key>StandardOutPath</key><string>/var/lib/ferry/service.log</string></dict>",
        );
        let legacy = current.replace(
            "<key>StandardOutPath</key>",
            "<key>ExitTimeOut</key><integer>0</integer><key>StandardOutPath</key>",
        );
        assert!(matches_launchd_registration(current.as_bytes(), current));
        assert!(matches_launchd_registration(legacy.as_bytes(), current));
        for different in [
            legacy.replace("/var/lib/ferry/runner", "/opt/other-runner"),
            legacy.replace("<integer>0</integer>", "<integer>1</integer>"),
            current.replace("/var/lib/ferry/service.log", "/tmp/other.log"),
        ] {
            assert!(!matches_launchd_registration(different.as_bytes(), current));
        }
    }

    #[test]
    fn service_names_cannot_escape_native_service_paths() {
        for name in ["../other", "a/b", "a b", "a\nExecStart=bad", "", "-option"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name("runner-test.123").is_ok());
    }
}
