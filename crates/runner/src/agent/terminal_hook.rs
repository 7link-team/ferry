//! Claude launch arguments and the one-shot, local SessionStart handshake.
#![allow(dead_code)] // The terminal entry point and relay are disabled.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{ffi::OsString, path::PathBuf};

#[derive(Serialize, Deserialize)]
struct Payload {
    hook_event_name: String,
    session_id: String,
    cwd: PathBuf,
    transcript_path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum EventName {
    SessionStart,
    UserPromptSubmit,
    Stop,
    PermissionRequest,
    Notification,
    PreToolUse,
    PostToolUse,
    SessionEnd,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EventKind {
    PermissionPrompt,
    Other,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventMetadata {
    pub(crate) hook_event_name: EventName,
    session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) prompt_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) kind: Option<EventKind>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum HookPayload {
    Bind(Payload),
    Event(EventMetadata),
}

fn hook_payload(input: &str) -> Result<HookPayload> {
    // Claude includes prompt, tool arguments and other private data in stdin.
    // Deserialize a closed projection before serializing anything to the pipe.
    #[derive(Deserialize)]
    struct Name<'a> {
        #[serde(borrow)]
        hook_event_name: std::borrow::Cow<'a, str>,
        source: Option<std::borrow::Cow<'a, str>>,
    }
    let name: Name<'_> = serde_json::from_str(input).context("invalid Claude hook event")?;
    if name.hook_event_name == "SessionStart"
        && !matches!(name.source.as_deref(), Some("compact" | "clear"))
    {
        let payload = serde_json::from_str(input).context("invalid SessionStart payload")?;
        return Ok(HookPayload::Bind(payload));
    }
    #[derive(Deserialize)]
    struct EventInput<'a> {
        hook_event_name: EventName,
        session_id: String,
        #[serde(borrow)]
        prompt: Option<std::borrow::Cow<'a, str>>,
        #[serde(borrow)]
        notification_type: Option<std::borrow::Cow<'a, str>>,
    }
    let event: EventInput<'_> =
        serde_json::from_str(input).context("invalid Claude hook metadata")?;
    let session =
        uuid::Uuid::parse_str(&event.session_id).context("invalid Claude hook session")?;
    ensure!(
        session.to_string() == event.session_id,
        "noncanonical Claude hook session"
    );
    let prompt_hash = match event.hook_event_name {
        EventName::UserPromptSubmit => {
            let prompt = event.prompt.context("Claude hook has no prompt")?;
            Some(format!("{:x}", Sha256::digest(prompt.as_bytes())))
        }
        _ => None,
    };
    let kind = match event.hook_event_name {
        EventName::Notification
            if event.notification_type.as_deref() == Some("permission_prompt") =>
        {
            Some(EventKind::PermissionPrompt)
        }
        EventName::Notification => Some(EventKind::Other),
        _ => None,
    };
    Ok(HookPayload::Event(EventMetadata {
        hook_event_name: event.hook_event_name,
        session_id: event.session_id,
        prompt_hash,
        kind,
    }))
}

fn claude_args(model: Option<&str>, native_id: &str, fixed_command: &str) -> Result<Vec<OsString>> {
    let id = uuid::Uuid::parse_str(native_id)?;
    ensure!(
        id.hyphenated().to_string() == native_id,
        "invalid terminal native identity"
    );
    let settings = serde_json::json!({
        "hooks": {"SessionStart": [{"hooks": [
            {"type":"command", "command": fixed_command, "timeout":18}
        ]}]}
    })
    .to_string();
    let mut args = Vec::new();
    if let Some(model) = model {
        super::validate_native_argument(model)?;
        args.extend(["--model".into(), OsString::from(model)]);
    }
    args.extend(
        [
            "--permission-mode",
            "default",
            "--session-id",
            native_id,
            "--settings",
            &settings,
        ]
        .into_iter()
        .map(OsString::from),
    );
    Ok(args)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use windows::*;

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows {
    use super::*;
    use crate::session::terminal::{journal::Binding, windows::JobProcess};
    use std::{
        ffi::OsString,
        fs::{File, OpenOptions},
        io::{self, Read},
        mem::{size_of, size_of_val},
        os::windows::{
            ffi::OsStringExt,
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::{Path, PathBuf},
        ptr::null_mut,
        time::Duration,
    };
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
        net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
        time::timeout,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_TIMEOUT},
        Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        },
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetNamedPipeClientProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
    }

    const MAX_REQUEST: usize = 64 * 1024;
    const PIPE_WAIT: Duration = Duration::from_secs(18);

    #[derive(Serialize, Deserialize)]
    struct Message {
        nonce: String,
        payload: HookPayload,
    }

    pub(crate) struct Launch {
        pub(crate) executable: PathBuf,
        pub(crate) cwd: PathBuf,
        pub(crate) args: Vec<OsString>,
        root: PathBuf,
        native: String,
        binding: Option<Binding>,
        model: Option<String>,
        pub(crate) chat: bool,
    }

    pub(crate) struct Listener {
        pipe: NamedPipeServer,
        nonce: String,
    }

    pub(crate) struct Request {
        pipe: NamedPipeServer,
        process: OwnedHandle,
        message: Message,
    }

    #[derive(Clone)]
    pub(crate) struct RecordSource {
        root: PathBuf,
        path: PathBuf,
        native: String,
        cwd: PathBuf,
    }

    impl Launch {
        pub(crate) fn preflight(path: &Path) -> Result<(PathBuf, PathBuf)> {
            let userprofile = std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .context("terminal Windows user profile unavailable")?;
            let cwd = std::fs::canonicalize(path)?;
            ensure!(cwd.is_dir(), "terminal cwd is not a directory");
            record_root(&userprofile, &cwd)?;
            let executable = userprofile.join(".local/bin/claude.exe");
            ensure!(
                executable.is_absolute() && executable.is_file(),
                "terminal Claude executable unavailable"
            );
            Ok((cwd, executable))
        }

        pub(crate) fn prepare(binding: &Binding, model: Option<&str>) -> Result<(Self, Listener)> {
            let userprofile = std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .context("terminal Windows user profile unavailable")?;
            let cwd = std::fs::canonicalize(&binding.cwd)?;
            let root = record_root(&userprofile, &cwd)?;
            let executable = userprofile.join(".local/bin/claude.exe");
            ensure!(
                executable.is_absolute() && executable.is_file(),
                "terminal Claude executable unavailable"
            );
            ensure!(
                record_candidates(&root, &binding.native_id)?.is_empty(),
                "terminal native record already exists"
            );
            let runner = std::env::current_exe()?;
            let runner = runner
                .to_str()
                .context("terminal hook executable path is not Unicode")?;
            ensure!(
                !runner.contains(['"', '%', '!', '\r', '\n']),
                "terminal hook executable path cannot be quoted"
            );
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            let command = format!("\"{runner}\" terminal-session-start {nonce}");
            let args = claude_args(model, &binding.native_id, &command)?;
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(pipe_name(&nonce))?;
            Ok((
                Self {
                    executable,
                    cwd,
                    args,
                    root,
                    native: binding.native_id.clone(),
                    binding: Some(binding.clone()),
                    model: model.map(str::to_owned),
                    chat: false,
                },
                Listener { pipe, nonce },
            ))
        }

        pub(crate) fn model(&self) -> Option<&str> {
            self.model.as_deref()
        }

        pub(crate) fn enable_chat(&mut self, version: &str) -> Result<()> {
            if version.split_whitespace().next() != Some("2.1.358") {
                return Ok(());
            }
            let arg = self.args.last_mut().context("missing Claude settings")?;
            let mut settings: serde_json::Value =
                serde_json::from_str(arg.to_str().context("invalid Claude settings")?)?;
            let mut hook = settings["hooks"]["SessionStart"].clone();
            hook[0]["hooks"][0]["async"] = serde_json::Value::Bool(true);
            for name in [
                "SessionStart",
                "UserPromptSubmit",
                "Stop",
                "PermissionRequest",
                "Notification",
                "PreToolUse",
                "PostToolUse",
                "SessionEnd",
            ] {
                settings["hooks"][name] = hook.clone();
            }
            *arg = settings.to_string().into();
            self.chat = true;
            Ok(())
        }

        pub(crate) fn check_unclaimed(&self) -> Result<()> {
            ensure!(
                record_candidates(&self.root, &self.native)?.is_empty(),
                "terminal native record already exists"
            );
            Ok(())
        }

        pub(crate) fn spawn(
            &self,
            binding: &Binding,
            output: impl FnMut(&[u8]) -> Vec<Vec<u8>> + Send + 'static,
            admit: impl FnOnce() -> bool,
        ) -> Result<Option<JobProcess>> {
            ensure!(
                self.binding.as_ref() == Some(binding),
                "terminal launch binding changed"
            );
            JobProcess::spawn_guarded(
                binding.key.clone(),
                &self.executable,
                &self.args,
                &self.cwd,
                output,
                admit,
            )
        }
    }

    impl Listener {
        pub(crate) async fn receive(self) -> Result<Request> {
            timeout(PIPE_WAIT, self.next(|| {}))
                .await
                .context("terminal hook did not connect")?
        }

        pub(crate) async fn next(mut self, connected: impl FnOnce()) -> Result<Request> {
            self.pipe.connect().await?;
            connected();
            timeout(PIPE_WAIT, async {
                let pid = client_pid(&self.pipe)?;
                let process = process_handle(pid)?;
                let message: Message = serde_json::from_slice(&read_packet(&mut self.pipe).await?)
                    .map_err(|_| anyhow::anyhow!("invalid terminal hook payload"))?;
                ensure!(
                    message.nonce == self.nonce
                        && client_pid(&self.pipe)? == pid
                        && unsafe { WaitForSingleObject(process.as_raw_handle(), 0) }
                            == WAIT_TIMEOUT,
                    "terminal hook peer changed"
                );
                Ok(Request {
                    pipe: self.pipe,
                    process,
                    message,
                })
            })
            .await
            .context("terminal hook did not connect")?
        }
    }

    impl Request {
        pub(crate) fn next_listener(&self) -> Result<Listener> {
            Ok(Listener {
                pipe: ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(pipe_name(&self.message.nonce))?,
                nonce: self.message.nonce.clone(),
            })
        }

        fn verify_peer(&self, job: &JobProcess) -> Result<()> {
            ensure!(
                job.contains_process(&self.process)? && same_user(&self.process)?,
                "terminal hook peer is outside the Runner user or Job"
            );
            Ok(())
        }

        pub(crate) fn verify(&self, launch: &Launch, job: &JobProcess) -> Result<RecordSource> {
            self.verify_peer(job)?;
            let HookPayload::Bind(payload) = &self.message.payload else {
                anyhow::bail!("terminal hook cannot bind the record");
            };
            ensure!(
                payload.hook_event_name == "SessionStart" && payload.session_id == launch.native,
                "terminal hook event or native identity mismatch"
            );
            ensure!(
                std::fs::canonicalize(&payload.cwd)? == launch.cwd,
                "terminal hook cwd mismatch"
            );
            let filename = format!("{}.jsonl", launch.native);
            ensure!(
                payload
                    .transcript_path
                    .file_name()
                    .is_some_and(|name| name == filename.as_str()),
                "terminal hook transcript name mismatch"
            );
            let parent = payload
                .transcript_path
                .parent()
                .context("terminal hook transcript needs a parent")?;
            let parent = match std::fs::canonicalize(parent) {
                Ok(parent) => parent,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let grandparent = parent
                        .parent()
                        .context("terminal hook transcript needs a root")?;
                    let project = parent
                        .file_name()
                        .context("terminal hook transcript needs a project")?;
                    std::fs::canonicalize(grandparent)?.join(project)
                }
                Err(error) => return Err(error.into()),
            };
            ensure!(
                parent.parent() == Some(launch.root.as_path()),
                "terminal hook transcript is outside the record root"
            );
            let source = RecordSource {
                root: launch.root.clone(),
                path: parent.join(filename),
                native: launch.native.clone(),
                cwd: launch.cwd.clone(),
            };
            // Validates an existing file before acknowledging. A future file must
            // satisfy the same test when it first appears.
            source.open()?;
            Ok(source)
        }

        pub(crate) fn verify_event(
            &self,
            launch: &Launch,
            job: &JobProcess,
        ) -> Result<&EventMetadata> {
            self.verify_peer(job)?;
            let HookPayload::Event(event) = &self.message.payload else {
                anyhow::bail!("expected terminal follow-up hook");
            };
            ensure!(
                event.session_id == launch.native,
                "terminal hook native identity mismatch"
            );
            ensure!(
                match (
                    event.hook_event_name,
                    event.prompt_hash.as_deref(),
                    &event.kind
                ) {
                    (EventName::UserPromptSubmit, Some(hash), None) =>
                        hash.len() == 64
                            && hash
                                .bytes()
                                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
                    (EventName::Notification, None, Some(_)) => true,
                    (EventName::UserPromptSubmit | EventName::Notification, _, _) => false,
                    (_, None, None) => true,
                    _ => false,
                },
                "invalid terminal hook metadata"
            );
            Ok(event)
        }

        pub(crate) async fn acknowledge(mut self) -> Result<()> {
            timeout(PIPE_WAIT, async {
                self.pipe.write_u8(1).await?;
                // Keep the server end open until the hook consumes the ACK.
                ensure!(
                    self.pipe.read_u8().await? == 1,
                    "terminal hook did not confirm acknowledgment"
                );
                // Dropping it closes the handle only when the runtime next polls;
                // the hook, and Claude behind it, would wait for that.
                self.pipe.disconnect()?;
                Ok(())
            })
            .await
            .context("terminal hook acknowledgment timed out")?
        }
    }

    impl RecordSource {
        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        pub(crate) fn recover_verified(binding: &Binding, path: PathBuf) -> Result<Self> {
            let cwd = std::fs::canonicalize(&binding.cwd)?;
            let filename = format!("{}.jsonl", binding.native_id);
            let parent = path.parent().context("terminal record project missing")?;
            let root = parent.parent().context("terminal record root missing")?;
            ensure!(
                root.is_absolute()
                    && std::fs::canonicalize(root)? == root
                    && path.file_name() == Some(std::ffi::OsStr::new(&filename))
                    && parent.file_name().is_some(),
                "stored terminal source is outside the record binding"
            );
            Ok(Self {
                root: root.to_owned(),
                path,
                native: binding.native_id.clone(),
                cwd,
            })
        }

        /// Find a legacy source so the owner can compare its open handle
        /// with the file identity already persisted in the journal.
        pub(crate) fn recover(binding: &Binding) -> Result<Self> {
            let profile = std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .context("terminal Windows user profile unavailable")?;
            let cwd = std::fs::canonicalize(&binding.cwd)?;
            let root = record_root(&profile, &cwd)?;
            let mut paths = record_candidates(&root, &binding.native_id)?;
            ensure!(
                paths.len() == 1,
                "terminal record cannot be recovered uniquely"
            );
            Ok(Self {
                root,
                path: paths.pop().expect("unique record path"),
                native: binding.native_id.clone(),
                cwd,
            })
        }

        pub(crate) fn open(&self) -> Result<Option<(File, String)>> {
            let candidates = record_candidates(&self.root, &self.native)?;
            if candidates.is_empty() {
                return Ok(None);
            }
            ensure!(
                candidates.len() == 1 && candidates[0] == self.path,
                "nonunique or changed terminal record path"
            );
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            checked(unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) })?;
            ensure!(
                info.nNumberOfLinks == 1
                    && info.dwFileAttributes
                        & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                        == 0,
                "unsafe terminal record file"
            );
            let mut name = vec![0; 32768];
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                    0,
                )
            } as usize;
            ensure!(
                length > 0 && length < name.len(),
                "cannot resolve terminal record handle"
            );
            let resolved = PathBuf::from(OsString::from_wide(&name[..length]));
            ensure!(
                resolved == self.path,
                "terminal record moved outside its binding"
            );

            let mut id = FILE_ID_INFO::default();
            checked(unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileIdInfo,
                    (&mut id as *mut FILE_ID_INFO).cast(),
                    size_of::<FILE_ID_INFO>() as u32,
                )
            })?;
            ensure!(
                id.FileId.Identifier != [0; 16],
                "terminal record has no file identity"
            );
            let mut digest = Sha256::new();
            digest.update(id.VolumeSerialNumber.to_le_bytes());
            digest.update(id.FileId.Identifier);
            Ok(Some((file, format!("{:x}", digest.finalize()))))
        }

        pub(crate) fn matches_cwd(&self, value: &str) -> bool {
            std::fs::canonicalize(value).is_ok_and(|path| path == self.cwd)
        }
    }

    fn record_root(profile: &Path, cwd: &Path) -> Result<PathBuf> {
        let config = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| profile.join(".claude"));
        let config = if config.is_absolute() {
            config
        } else {
            cwd.join(config)
        };
        Ok(std::fs::canonicalize(config.join("projects"))?)
    }

    /// Dispatch from the fixed runner subcommand using its stdin as supplied by Claude.
    pub(crate) async fn hook_main(nonce: &str) -> Result<()> {
        ensure!(
            nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "invalid terminal hook identity"
        );
        let mut bytes = Vec::new();
        std::io::stdin()
            .take((MAX_REQUEST + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_REQUEST,
            "terminal hook payload too large"
        );
        let payload = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|input| hook_payload(input).ok());
        match payload {
            Some(payload @ HookPayload::Bind(_)) => exchange(nonce, payload).await,
            Some(payload @ HookPayload::Event(_)) => {
                // Follow-up events are observations. A missing listener or
                // stalled pipe must not produce an error in Claude.
                let _ = timeout(Duration::from_millis(50), exchange(nonce, payload)).await;
                Ok(())
            }
            None => anyhow::bail!("invalid Claude hook payload"),
        }
    }

    async fn exchange(nonce: &str, payload: HookPayload) -> Result<()> {
        let message = serde_json::to_vec(&Message {
            nonce: nonce.into(),
            payload,
        })?;
        let mut pipe = ClientOptions::new().open(pipe_name(nonce))?;
        timeout(PIPE_WAIT, async {
            write_packet(&mut pipe, &message).await?;
            ensure!(pipe.read_u8().await? == 1, "terminal hook refused");
            pipe.write_u8(1).await?;
            match pipe.read(&mut [0]).await {
                Ok(0) => {}
                Err(error)
                    if error.kind() == io::ErrorKind::BrokenPipe
                        || error.raw_os_error() == Some(ERROR_PIPE_NOT_CONNECTED as i32) => {}
                _ => anyhow::bail!("terminal hook acknowledgment did not finish"),
            }
            Ok(())
        })
        .await
        .context("terminal hook acknowledgment timed out")?
    }

    fn pipe_name(nonce: &str) -> String {
        format!(r"\\.\pipe\terminal-session-start-{nonce}")
    }

    async fn read_packet(pipe: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
        let length = pipe.read_u32_le().await? as usize;
        ensure!(
            (1..=MAX_REQUEST).contains(&length),
            "invalid terminal hook packet length"
        );
        let mut bytes = vec![0; length];
        pipe.read_exact(&mut bytes).await?;
        Ok(bytes)
    }

    async fn write_packet(pipe: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<()> {
        ensure!(
            (1..=MAX_REQUEST).contains(&bytes.len()),
            "invalid terminal hook packet length"
        );
        pipe.write_u32_le(bytes.len() as u32).await?;
        pipe.write_all(bytes).await?;
        Ok(())
    }

    fn checked(value: i32) -> io::Result<()> {
        if value == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn client_pid(pipe: &NamedPipeServer) -> Result<u32> {
        let mut pid = 0;
        checked(unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) })?;
        ensure!(pid != 0, "terminal hook process identity unavailable");
        Ok(pid)
    }

    fn process_handle(pid: u32) -> io::Result<OwnedHandle> {
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn user_token(process: HANDLE) -> io::Result<OwnedHandle> {
        let mut token = null_mut();
        checked(unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) })?;
        Ok(unsafe { OwnedHandle::from_raw_handle(token) })
    }

    fn token_user(token: &OwnedHandle) -> io::Result<Vec<usize>> {
        let mut size = 0;
        unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size) };
        if size < size_of::<TOKEN_USER>() as u32 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0; (size as usize).div_ceil(size_of::<usize>())];
        checked(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer.as_slice()) as u32,
                &mut size,
            )
        })?;
        Ok(buffer)
    }

    fn same_user(process: &OwnedHandle) -> io::Result<bool> {
        let client = token_user(&user_token(process.as_raw_handle())?)?;
        let runner = token_user(&user_token(unsafe { GetCurrentProcess() })?)?;
        let client_sid = unsafe { (*client.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let runner_sid = unsafe { (*runner.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        Ok(unsafe { EqualSid(client_sid, runner_sid) } != 0)
    }

    fn record_candidates(root: &Path, native: &str) -> Result<Vec<PathBuf>> {
        let name = format!("{native}.jsonl");
        let mut paths = Vec::new();
        for entry in std::fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let candidate = entry.path().join(&name);
                match std::fs::symlink_metadata(&candidate) {
                    Ok(_) => paths.push(candidate),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(paths)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[derive(Serialize, Deserialize)]
        struct Fixture {
            nonce: String,
            payload: Payload,
        }

        #[test]
        #[ignore = "spawned inside the terminal Job"]
        fn session_start_fixture() {
            let fixture: Fixture =
                serde_json::from_slice(&std::fs::read("hook.json").unwrap()).unwrap();
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(exchange(&fixture.nonce, HookPayload::Bind(fixture.payload)))
                .unwrap();
            std::fs::write("hook-ack", b"").unwrap();
        }

        #[tokio::test]
        async fn terminal_review_verified_hook_record_appears_after_job_exit() {
            verified_hook_after_exit(true).await;
        }

        #[tokio::test]
        async fn terminal_review_verified_hook_without_file_settles_after_job_exit() {
            verified_hook_after_exit(false).await;
        }

        async fn verified_hook_after_exit(file_appears: bool) {
            use crate::session::terminal::{
                journal::{Journal, Proof, Stage, tests::binding},
                owner::{Owners, Status},
            };
            use ferry_protocol::terminal_conversation::{
                Cursor, FromRunner, Identity, StartPermit,
            };

            let dir = tempfile::tempdir().unwrap();
            let cwd = std::fs::canonicalize(dir.path()).unwrap();
            let root = cwd.join("projects");
            let project = root.join("fixture");
            std::fs::create_dir_all(&project).unwrap();
            let native = "00000000-0000-4000-8000-000000000001";
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(pipe_name(&nonce))
                .unwrap();
            let fixture = Fixture {
                nonce: nonce.clone(),
                payload: Payload {
                    hook_event_name: "SessionStart".into(),
                    session_id: native.into(),
                    cwd: cwd.clone(),
                    transcript_path: project.join(format!("{native}.jsonl")),
                },
            };
            std::fs::write(cwd.join("hook.json"), serde_json::to_vec(&fixture).unwrap()).unwrap();
            let launch = Launch {
                executable: std::env::current_exe().unwrap(),
                cwd: cwd.clone(),
                args: vec![],
                root,
                native: native.into(),
                binding: None,
                model: None,
                chat: false,
            };
            let mut binding = binding();
            binding.cwd = cwd.to_str().unwrap().into();
            let mut id = Identity {
                installation_id: binding.key.installation_id.clone(),
                conversation_id: binding.key.conversation_id,
                generation: binding.key.generation,
                request_id: binding.request_id.clone(),
                fence: 1,
            };
            let owner = Owners::new(dir.path());
            assert!(owner.open_channel(id.fence));
            let challenge = owner.reserve(&id, binding.clone()).unwrap().unwrap();
            let permit = StartPermit {
                native_id: binding.native_id.clone(),
                cwd: binding.cwd.clone(),
                request_hash: binding.request_hash.clone(),
                workspace_id: binding.workspace_id,
                owner_id: binding.owner_id,
                login_id: binding.login_id,
                agent_id: binding.agent_id,
                revision_id: binding.revision_id,
                model: None,
                sql_now_ms: 1000,
                deadline_ms: 2000,
            };
            let args = [
                "--ignored".into(),
                "--exact".into(),
                format!(
                    "{}::session_start_fixture",
                    module_path!().split_once("::").unwrap().1
                )
                .into(),
            ];
            assert_eq!(
                owner
                    .start(
                        &id,
                        &challenge.nonce,
                        &permit,
                        || Ok(()),
                        |binding| {
                            JobProcess::spawn(
                                binding.key.clone(),
                                &launch.executable,
                                &args,
                                &cwd,
                                |_| {},
                            )
                        }
                    )
                    .unwrap(),
                Status::Attached,
            );
            let path = &fixture.payload.transcript_path;
            assert!(!path.exists());
            let request = Listener { pipe, nonce }.receive().await.unwrap();
            owner.bind_hook(&id, &launch, &request).unwrap();
            request.acknowledge().await.unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while !cwd.join("hook-ack").is_file() && std::time::Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(cwd.join("hook-ack").is_file());
            let Status::Absent(proof) = owner.stop(&id).unwrap() else {
                panic!("expected durable exit proof");
            };
            assert!(matches!(proof, Proof::JobEmpty { .. }));
            let mut cursor = Cursor {
                file_key: None,
                offset: 0,
                prefix_hash: None,
            };
            let mut reader = None;
            assert_eq!(owner.record_tick(&id, &cursor, &mut reader).unwrap(), None);
            drop(owner);
            id.fence += 1;
            let owner = Owners::new(dir.path());
            assert!(owner.open_channel(id.fence));
            assert_eq!(
                owner.inventory(&id, &binding).unwrap(),
                Status::Absent(proof)
            );
            assert_eq!(owner.record_tick(&id, &cursor, &mut reader).unwrap(), None);
            if !file_appears {
                tokio::time::sleep(Duration::from_millis(250)).await;
                assert_eq!(
                    owner.record_tick(&id, &cursor, &mut reader).unwrap(),
                    Some(FromRunner::RecordSeal {
                        cursor,
                        blocked_reason: None
                    })
                );
                assert!(!path.exists());
                assert_eq!(owner.try_exit(&id), Some(proof));
                return;
            }
            let line = format!(
                "{}\n",
                serde_json::json!({
                    "type": "user", "sessionId": native,
                    "uuid": "00000000-0000-4000-8000-000000000002", "parentUuid": null,
                    "cwd": binding.cwd, "message": { "role": "user", "content": "late record" }
                })
            );
            std::fs::write(path, &line).unwrap();
            let receipt_path = dir
                .path()
                .join("terminal-conversations")
                .join(format!("{}.json", id.conversation_id));
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
            let existing = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&receipt_path)
                .unwrap();
            assert!(owner.record_tick(&id, &cursor, &mut reader).is_err());
            drop(existing);
            let Some(FromRunner::Bound { file_key }) =
                owner.record_tick(&id, &cursor, &mut reader).unwrap()
            else {
                panic!("expected first binding after exit");
            };
            let receipt = Journal::open(&receipt_path, &binding.key).unwrap();
            assert!(matches!(receipt.stage(), Stage::Proven {
                proof: stored, file_key: Some(key), ..
            } if stored == &proof && key == &file_key));
            cursor.file_key = Some(file_key);
            let exclusive = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            assert!(owner.record_tick(&id, &cursor, &mut reader).is_err());
            drop(exclusive);
            let Some(FromRunner::RecordLine { after, blocks, .. }) =
                owner.record_tick(&id, &cursor, &mut reader).unwrap()
            else {
                panic!("expected the late line");
            };
            assert_eq!(after.offset, line.len() as u64);
            assert_eq!(blocks[0].body, "late record");
            assert_eq!(
                owner.record_tick(&id, &after, &mut reader).unwrap(),
                Some(FromRunner::RecordSeal {
                    cursor: after,
                    blocked_reason: None
                }),
            );
        }

        #[test]
        fn terminal_record_windows_handle_identity_changes_on_replacement() {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let folder = root.join("project");
            std::fs::create_dir(&folder).unwrap();
            let native = "00000000-0000-4000-8000-000000000001";
            let path = folder.join(format!("{native}.jsonl"));
            let source = RecordSource {
                root,
                path: path.clone(),
                native: native.into(),
                cwd: folder.clone(),
            };
            assert!(source.open().unwrap().is_none());
            std::fs::write(&path, b"fixture").unwrap();
            let (original, first) = source.open().unwrap().unwrap();
            std::fs::rename(&path, folder.join("original.jsonl")).unwrap();
            std::fs::write(&path, b"fixture").unwrap();
            let (_, second) = source.open().unwrap().unwrap();
            assert_ne!(first, second);
            drop(original);
            let alias = folder.join("alias.jsonl");
            std::fs::hard_link(&path, &alias).unwrap();
            assert!(source.open().is_err());
            std::fs::remove_file(alias).unwrap();
            let second_project = source.root.join("another-project");
            std::fs::create_dir(&second_project).unwrap();
            std::fs::write(second_project.join(format!("{native}.jsonl")), b"fixture").unwrap();
            assert!(source.open().is_err());
        }

        #[tokio::test]
        async fn terminal_hook_pipe_pid_is_kernel_peer() {
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(pipe_name(&nonce))
                .unwrap();
            let mut client = ClientOptions::new().open(pipe_name(&nonce)).unwrap();
            pipe.connect().await.unwrap();
            let pid = client_pid(&pipe).unwrap();
            assert_eq!(pid, std::process::id());
            assert!(same_user(&process_handle(pid).unwrap()).unwrap());
            client.write_u32_le((MAX_REQUEST + 1) as u32).await.unwrap();
            let mut pipe = pipe;
            assert!(read_packet(&mut pipe).await.is_err());
        }

        #[tokio::test]
        async fn terminal_hook_requires_peer_inside_exact_job() {
            let dir = tempfile::tempdir().unwrap();
            let cwd = std::fs::canonicalize(dir.path()).unwrap();
            let root = cwd.join("projects");
            let project = root.join("fixture");
            std::fs::create_dir_all(&project).unwrap();
            let native = "00000000-0000-4000-8000-000000000001";
            let executable =
                PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
            let launch = Launch {
                executable,
                cwd: cwd.clone(),
                args: vec![],
                root,
                native: native.into(),
                binding: None,
                model: None,
                chat: false,
            };
            let key = crate::session::terminal::journal::Key {
                deployment_id: "fixture".into(),
                installation_id: "fixture".into(),
                host_id: 1,
                conversation_id: 1,
                generation: 1,
            };
            let mut job = JobProcess::spawn(
                key,
                &launch.executable,
                &["/D".into(), "/K".into()],
                &cwd,
                |_| {},
            )
            .unwrap();
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(pipe_name(&nonce))
                .unwrap();
            let _client = ClientOptions::new().open(pipe_name(&nonce)).unwrap();
            pipe.connect().await.unwrap();
            let mut request = Request {
                process: process_handle(client_pid(&pipe).unwrap()).unwrap(),
                pipe,
                message: Message {
                    nonce,
                    payload: HookPayload::Bind(Payload {
                        hook_event_name: "SessionStart".into(),
                        session_id: native.into(),
                        cwd,
                        transcript_path: project.join(format!("{native}.jsonl")),
                    }),
                },
            };
            assert!(request.verify(&launch, &job).is_err());
            let outside = process_handle(client_pid(&request.pipe).unwrap()).unwrap();
            // Exercise the positive Job/account path with a real process handle.
            request.process = process_handle(job.pid()).unwrap();
            assert!(request.verify(&launch, &job).is_ok());
            request.message.payload = HookPayload::Event(EventMetadata {
                hook_event_name: EventName::PermissionRequest,
                session_id: native.into(),
                prompt_hash: None,
                kind: None,
            });
            assert!(request.verify_event(&launch, &job).is_ok());
            assert!(request.verify(&launch, &job).is_err());
            let HookPayload::Event(event) = &mut request.message.payload else {
                unreachable!();
            };
            event.session_id = "00000000-0000-4000-8000-000000000002".into();
            assert!(request.verify_event(&launch, &job).is_err());
            let HookPayload::Event(event) = &mut request.message.payload else {
                unreachable!();
            };
            event.session_id = native.into();
            event.prompt_hash = Some("unexpected metadata".into());
            assert!(request.verify_event(&launch, &job).is_err());
            let HookPayload::Event(event) = &mut request.message.payload else {
                unreachable!();
            };
            event.prompt_hash = None;
            request.process = outside;
            assert!(request.verify_event(&launch, &job).is_err());
            job.stop_and_drain(Duration::from_secs(5)).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_follow_up_hook_serializes_only_allowlisted_metadata() {
        const SESSION: &str = "00000000-0000-4000-8000-000000000001";
        let input = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": SESSION,
            "prompt": "abc",
            "notification_type": "permission_prompt",
            "cwd": "private-path",
            "transcript_path": "private-record",
            "tool_input": {"command": "private-command"},
            "message": "private-message"
        });
        let HookPayload::Event(event) = hook_payload(&input.to_string()).unwrap() else {
            panic!("expected prompt metadata");
        };
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": SESSION,
                "prompt_hash": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            })
        );
        for (hook, notification, kind) in [
            ("Stop", "unknown text", None),
            ("PermissionRequest", "unknown text", None),
            (
                "Notification",
                "permission_prompt",
                Some("permission_prompt"),
            ),
            ("Notification", "unknown text", Some("other")),
            ("PreToolUse", "unknown text", None),
            ("PostToolUse", "unknown text", None),
            ("SessionEnd", "unknown text", None),
        ] {
            let input = serde_json::json!({
                "hook_event_name": hook, "session_id": SESSION, "prompt": "abc",
                "notification_type": notification
            });
            let HookPayload::Event(event) = hook_payload(&input.to_string()).unwrap() else {
                panic!("expected follow-up metadata");
            };
            let mut expected = serde_json::json!({"hook_event_name": hook, "session_id": SESSION});
            if let Some(kind) = kind {
                expected["kind"] = serde_json::json!(kind);
            }
            assert_eq!(serde_json::to_value(event).unwrap(), expected);
        }
        assert!(hook_payload(&input.to_string().replace(SESSION, "unverified")).is_err());
        assert!(hook_payload(&input.to_string().replace("UserPromptSubmit", "Unknown")).is_err());
    }

    #[test]
    fn terminal_claude_argv_only_contains_the_measured_product_options() {
        let argv = claude_args(
            Some("claude-sonnet-4-6"),
            "00000000-0000-4000-8000-000000000001",
            "fixed-hook",
        )
        .unwrap();
        assert_eq!(
            &argv[..7],
            [
                "--model",
                "claude-sonnet-4-6",
                "--permission-mode",
                "default",
                "--session-id",
                "00000000-0000-4000-8000-000000000001",
                "--settings"
            ]
        );
        let settings: serde_json::Value = serde_json::from_str(argv[7].to_str().unwrap()).unwrap();
        assert_eq!(
            settings,
            serde_json::json!({"hooks":{"SessionStart":[{"hooks":[
                {"type":"command","command":"fixed-hook","timeout":18}
            ]}]}})
        );
        assert!(
            claude_args(
                Some("--unsafe"),
                "00000000-0000-4000-8000-000000000001",
                "fixed-hook"
            )
            .is_err()
        );
        let default =
            claude_args(None, "00000000-0000-4000-8000-000000000001", "fixed-hook").unwrap();
        assert_eq!(default, argv[2..]);
    }
}

#[cfg(test)]
#[test]
fn terminal_session_start_source_preserves_initial_bind_only() {
    for source in ["startup", "compact", "clear"] {
        let packet = serde_json::json!({
            "hook_event_name": "SessionStart", "source": source,
            "session_id": "00000000-0000-4000-8000-000000000001",
            "cwd": "/work", "transcript_path": "/record.jsonl",
        });
        let payload = hook_payload(&packet.to_string()).unwrap();
        if source == "startup" {
            assert!(matches!(payload, HookPayload::Bind(_)));
        } else {
            let HookPayload::Event(event) = payload else {
                panic!("follow-up SessionStart must not bind");
            };
            assert_eq!(event.hook_event_name, EventName::SessionStart);
            let value = serde_json::to_value(event).unwrap();
            assert!(value.get("transcript_path").is_none());
        }
    }
}
