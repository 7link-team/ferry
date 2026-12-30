//! Windows x64 creation and evidence for one terminal Job.
#![allow(dead_code)] // Package 4 owns the live Job and serializes decisions.

use super::journal::Key;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, OsString, c_void},
    fs::File,
    io::{self, Read, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::SECURITY_ATTRIBUTES,
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
        JobObjects::*,
        Threading::*,
    },
};

// The existing windows-sys feature set does not expose Win32_System_Pipes.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreatePipe(
        read: *mut HANDLE,
        write: *mut HANDLE,
        attributes: *const SECURITY_ATTRIBUTES,
        size: u32,
    ) -> i32;
    fn CancelSynchronousIo(thread: HANDLE) -> i32;
}

/// Bound a synchronous input write. Repeated cancellation also covers the
/// interval between registering the current thread and entering WriteFile.
pub(super) fn write_input(
    input: &mut File,
    bytes: &[u8],
    deadline: Instant,
    authorized: impl FnOnce() -> bool,
) -> io::Result<usize> {
    let writer = unsafe { BorrowedHandle::borrow_raw(GetCurrentThread()) }.try_clone_to_owned()?;
    thread::scope(|scope| {
        let (done, wait) = mpsc::sync_channel::<()>(1);
        thread::Builder::new().spawn_scoped(scope, move || {
            let mut remaining = deadline.saturating_duration_since(Instant::now());
            while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(remaining) {
                unsafe { CancelSynchronousIo(writer.as_raw_handle()) };
                remaining = Duration::from_millis(2);
            }
        })?;
        let result = if Instant::now() < deadline && authorized() {
            input.write(bytes)
        } else {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "terminal input check expired",
            ))
        };
        drop(done);
        result
    })
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        key: *mut c_void,
        path: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        length: *mut u32,
    ) -> u32;
}

/// Windows counts its starts here. The boot identifier of
/// NtQuerySystemInformation names the boot entry and never changes, and the
/// boot time moves with the clock, so neither tells one start from another.
pub(super) fn boot_identifier() -> Result<[u8; 16]> {
    const LOCAL_MACHINE: *mut c_void = 0x8000_0002_u32 as i32 as isize as *mut c_void;
    const ONLY_DWORD: u32 = 0x10;
    let path = wide_c_string(OsStr::new(
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters",
    ))?;
    let name = wide_c_string(OsStr::new("BootId"))?;
    let mut count = 0_u32;
    let mut length = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            LOCAL_MACHINE,
            path.as_ptr(),
            name.as_ptr(),
            ONLY_DWORD,
            null_mut(),
            (&mut count as *mut u32).cast(),
            &mut length,
        )
    };
    ensure!(
        status == 0 && count != 0,
        "Windows boot count unavailable (error {status})"
    );
    let mut id = [0; 16];
    id[..4].copy_from_slice(&count.to_le_bytes());
    Ok(id)
}

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read = null_mut();
    let mut write = null_mut();
    // A null security descriptor makes both handles non-inheritable.
    checked(unsafe { CreatePipe(&mut read, &mut write, null(), 0) })?;
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

struct Attributes {
    _storage: Vec<usize>,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        checked(unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) })?;
        Ok(Self {
            _storage: storage,
            list,
        })
    }

    fn set(&mut self, attribute: u32, value: *const c_void, size: usize) -> io::Result<()> {
        checked(unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                attribute as usize,
                value,
                size,
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

struct PseudoConsole(HPCON);

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

struct Pty {
    input: Option<Arc<Mutex<File>>>,
    console: Option<PseudoConsole>,
    closing: Option<thread::JoinHandle<()>>,
    drain: Option<thread::JoinHandle<io::Result<()>>>,
    replies: Option<thread::JoinHandle<()>>,
    stopping: Arc<AtomicBool>,
    reply_failed: Arc<AtomicBool>,
}

impl Pty {
    fn open(
        mut on_output: impl FnMut(&[u8]) -> Vec<Vec<u8>> + Send + 'static,
    ) -> Result<(Self, [OwnedHandle; 2])> {
        let (read_input, input_end) = pipe()?;
        let (read_output, write_output) = pipe()?;
        let input = Arc::new(Mutex::new(File::from(input_end)));
        let stopping = Arc::new(AtomicBool::new(false));
        let reply_failed = Arc::new(AtomicBool::new(false));
        let (send, receive) = mpsc::sync_channel::<Vec<u8>>(16);
        let writer = Arc::clone(&input);
        let writer_stop = Arc::clone(&stopping);
        let writer_failed = Arc::clone(&reply_failed);
        let replies = thread::Builder::new()
            .name("terminal-replies".into())
            .spawn(move || {
                while let Ok(reply) = receive.recv() {
                    if writer_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if !writer.lock().is_ok_and(|mut input| {
                        writer_stop.load(Ordering::Acquire)
                            || write_input(
                                &mut input,
                                &reply,
                                Instant::now() + Duration::from_millis(900),
                                || !writer_stop.load(Ordering::Acquire),
                            )
                            .is_ok_and(|written| written == reply.len())
                    }) {
                        writer_failed.store(true, Ordering::Release);
                        break;
                    }
                }
            })?;
        let reader_stop = Arc::clone(&stopping);
        let reader_failed = Arc::clone(&reply_failed);
        // Keep reading even during ClosePseudoConsole, which may flush output before it returns.
        let drain = thread::Builder::new()
            .name("terminal-output".into())
            .spawn(move || {
                let mut output = File::from(read_output);
                let mut buffer = [0; 16 * 1024];
                loop {
                    match output.read(&mut buffer) {
                        Ok(0) => return Ok(()),
                        Ok(bytes) => {
                            let replies = on_output(&buffer[..bytes]);
                            if !replies.is_empty()
                                && !reader_stop.load(Ordering::Acquire)
                                && send.try_send(replies.concat()).is_err()
                            {
                                reader_failed.store(true, Ordering::Release);
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                        Err(error) => return Err(error),
                    }
                }
            })?;
        let mut handle = 0;
        let result = unsafe {
            CreatePseudoConsole(
                COORD { X: 120, Y: 30 },
                read_input.as_raw_handle(),
                write_output.as_raw_handle(),
                0,
                &mut handle,
            )
        };
        ensure!(
            result == 0,
            "CreatePseudoConsole failed (HRESULT {result:#x})"
        );
        Ok((
            Self {
                input: Some(input),
                console: Some(PseudoConsole(handle)),
                closing: None,
                drain: Some(drain),
                replies: Some(replies),
                stopping,
                reply_failed,
            },
            [read_input, write_output],
        ))
    }

    fn finish(&mut self, deadline: Instant) -> Result<()> {
        drop(self.input.take());
        if let Some(console) = &self.console {
            let handle = console.0;
            self.closing = Some(
                thread::Builder::new()
                    .name("terminal-close".into())
                    .spawn(move || drop(PseudoConsole(handle)))?,
            );
            // The worker owns closing the handle after a successful spawn.
            std::mem::forget(self.console.take().expect("terminal console"));
        }
        while [
            self.closing
                .as_ref()
                .is_none_or(thread::JoinHandle::is_finished),
            self.drain
                .as_ref()
                .is_none_or(thread::JoinHandle::is_finished),
            self.replies
                .as_ref()
                .is_none_or(thread::JoinHandle::is_finished),
        ]
        .contains(&false)
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "terminal drain timed out");
            thread::sleep(remaining.min(Duration::from_millis(5)));
        }
        if let Some(closing) = self.closing.take() {
            closing
                .join()
                .map_err(|_| anyhow::anyhow!("terminal console closer panicked"))?;
        }
        if let Some(drain) = self.drain.take() {
            drain
                .join()
                .map_err(|_| anyhow::anyhow!("terminal output reader panicked"))??;
        }
        if let Some(replies) = self.replies.take() {
            replies
                .join()
                .map_err(|_| anyhow::anyhow!("terminal reply writer panicked"))?;
        }
        Ok(())
    }
}

/// The proof borrows the owner so the same Job handle stays open until the
/// caller verifies its durable receipt.
pub(crate) struct JobEmpty<'a> {
    owner: &'a JobProcess,
    exit_code: u32,
}

impl JobEmpty<'_> {
    pub(super) fn key(&self) -> &Key {
        &self.owner.key
    }

    pub(crate) fn exit_code(&self) -> u32 {
        self.exit_code
    }
}

pub(crate) struct JobProcess {
    // On owner loss, close the Job before dropping ConPTY.
    job: OwnedHandle,
    root: OwnedHandle,
    pty: Pty,
    key: Key,
    pid: u32,
}

pub(super) struct InputStop {
    job: OwnedHandle,
    stopping: Arc<AtomicBool>,
}

impl InputStop {
    pub(super) fn terminate(&self) -> Result<()> {
        self.stopping.store(true, Ordering::Release);
        checked(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
            .context("cannot terminate terminal Job with input in flight")
    }
}

impl JobProcess {
    /// Called by the owner after reserving this generation. The output callback
    /// runs on a blocking reader thread and must return promptly.
    pub(crate) fn spawn(
        key: Key,
        executable: &Path,
        args: &[OsString],
        cwd: &Path,
        mut on_output: impl FnMut(&[u8]) + Send + 'static,
    ) -> Result<Self> {
        Self::spawn_with_replies(key, executable, args, cwd, move |bytes| {
            on_output(bytes);
            Vec::new()
        })
    }

    pub(crate) fn spawn_with_replies(
        key: Key,
        executable: &Path,
        args: &[OsString],
        cwd: &Path,
        on_output: impl FnMut(&[u8]) -> Vec<Vec<u8>> + Send + 'static,
    ) -> Result<Self> {
        Self::spawn_guarded(key, executable, args, cwd, on_output, || true)
            .map(|job| job.expect("unconditional launch"))
    }

    pub(crate) fn spawn_guarded(
        key: Key,
        executable: &Path,
        args: &[OsString],
        cwd: &Path,
        on_output: impl FnMut(&[u8]) -> Vec<Vec<u8>> + Send + 'static,
        admit: impl FnOnce() -> bool,
    ) -> Result<Option<Self>> {
        ensure!(
            executable.is_absolute() && cwd.is_absolute(),
            "terminal requires absolute executable and cwd"
        );
        let application = wide_c_string(executable.as_os_str())?;
        let cwd = wide_c_string(cwd.as_os_str())?;
        let mut command = command_line(executable.as_os_str(), args)?;
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error()).context("CreateJobObjectW failed");
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        checked(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })
        .context("cannot set terminal Job limits")?;

        let (pty, child_pipe_ends) = Pty::open(on_output)?;
        let jobs = [job.as_raw_handle()];
        let mut attributes = Attributes::new()?;
        attributes.set(
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            jobs.as_ptr().cast(),
            size_of_val(&jobs),
        )?;
        let console = pty.console.as_ref().unwrap().0;
        // PSEUDOCONSOLE takes the HPCON value as lpValue; JOB_LIST takes an array address.
        attributes.set(
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            console as *const c_void,
            size_of::<HPCON>(),
        )?;
        let mut startup = STARTUPINFOEXW {
            lpAttributeList: attributes.list,
            ..Default::default()
        };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // The measured probe uses STARTF_USESTDHANDLES with three null handles.
        // The surrounding Runner may itself have redirected standard handles.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        let mut info = PROCESS_INFORMATION::default();
        if !admit() {
            // The pipe handles must close before disposing of the pseudoconsole.
            drop(child_pipe_ends);
            return Ok(None);
        }
        checked(unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                null(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })
        .context("cannot create terminal process inside its Job")?;
        let root = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        drop(unsafe { OwnedHandle::from_raw_handle(info.hThread) });
        drop(child_pipe_ends);
        Ok(Some(Self {
            job,
            root,
            pty,
            key,
            pid: info.dwProcessId,
        }))
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn input(&self) -> Option<&Arc<Mutex<File>>> {
        self.pty.input.as_ref()
    }

    pub(super) fn input_stop(&self) -> Result<InputStop> {
        Ok(InputStop {
            job: self.job.try_clone()?,
            stopping: Arc::clone(&self.pty.stopping),
        })
    }

    pub(super) fn input_stopping(&self) -> bool {
        self.pty.stopping.load(Ordering::Acquire)
    }

    pub(crate) fn reply_failed(&self) -> bool {
        self.pty.reply_failed.load(Ordering::Acquire)
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        ensure!(
            (20..=300).contains(&cols) && (5..=120).contains(&rows),
            "invalid terminal size"
        );
        let console = self
            .pty
            .console
            .as_ref()
            .context("terminal console is closed")?;
        let result = unsafe {
            ResizePseudoConsole(
                console.0,
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
            )
        };
        ensure!(
            result == 0,
            "ResizePseudoConsole failed (HRESULT {result:#x})"
        );
        Ok(())
    }

    pub(crate) fn contains_process(&self, process: &OwnedHandle) -> Result<bool> {
        let mut member = 0;
        checked(unsafe {
            IsProcessInJob(
                process.as_raw_handle(),
                self.job.as_raw_handle(),
                &mut member,
            )
        })?;
        Ok(member != 0)
    }

    pub(crate) fn active_processes(&self) -> Result<u32> {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        checked(unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        })?;
        Ok(accounting.ActiveProcesses)
    }

    pub(crate) fn root_exited(&self, timeout: Duration) -> Result<bool> {
        wait_process(&self.root, timeout)
    }

    fn root_exit_code(&self) -> Result<u32> {
        let mut code = 0;
        checked(unsafe { GetExitCodeProcess(self.root.as_raw_handle(), &mut code) })?;
        Ok(code)
    }

    /// Seal input and request termination even if persisting the intent failed.
    pub(super) fn begin_stop(&mut self) -> Result<()> {
        self.pty.stopping.store(true, Ordering::Release);
        drop(self.pty.input.take());
        if self.active_processes()? != 0 {
            checked(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
                .context("cannot terminate terminal Job")?;
        }
        Ok(())
    }

    pub(crate) fn stop_and_drain(&mut self, timeout: Duration) -> Result<JobEmpty<'_>> {
        self.begin_stop()?;
        let start = Instant::now();
        ensure!(self.root_exited(timeout)?, "terminal root exit is unproven");
        while self.active_processes()? != 0 {
            let remaining = timeout.saturating_sub(start.elapsed());
            ensure!(!remaining.is_zero(), "terminal Job emptiness is unproven");
            thread::sleep(remaining.min(Duration::from_millis(20)));
        }
        let exit_code = self.root_exit_code()?;
        // Each finish attempt joins only handles it still owns. An output
        // failure can delay the receipt without invalidating later Job proof.
        self.pty.finish(start + timeout)?;
        Ok(JobEmpty {
            owner: self,
            exit_code,
        })
    }

    #[cfg(test)]
    pub(super) fn test_handle(&self) -> OwnedHandle {
        self.root.try_clone().unwrap()
    }
}

fn wait_process(process: &OwnedHandle, timeout: Duration) -> Result<bool> {
    let milliseconds = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    match unsafe { WaitForSingleObject(process.as_raw_handle(), milliseconds) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()).context("cannot wait for terminal root"),
    }
}

fn wide_c_string(value: &OsStr) -> Result<Vec<u16>> {
    let mut wide: Vec<_> = value.encode_wide().collect();
    ensure!(!wide.contains(&0), "terminal argument contains NUL");
    wide.push(0);
    Ok(wide)
}

fn command_line(executable: &OsStr, args: &[OsString]) -> Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut command = Vec::new();
    for (index, arg) in std::iter::once(executable)
        .chain(args.iter().map(OsString::as_os_str))
        .enumerate()
    {
        if index != 0 {
            command.push(b' ' as u16);
        }
        let quoted = arg.is_empty() || arg.encode_wide().any(|ch| ch == 32 || ch == 9);
        if quoted {
            command.push(QUOTE);
        }
        let mut slashes = 0;
        for ch in arg.encode_wide() {
            ensure!(ch != 0, "terminal argument contains NUL");
            if ch == SLASH {
                slashes += 1;
                continue;
            }
            let escaped = if ch == QUOTE {
                slashes * 2 + 1
            } else {
                slashes
            };
            command.extend(std::iter::repeat_n(SLASH, escaped));
            command.push(ch);
            slashes = 0;
        }
        command.extend(std::iter::repeat_n(
            SLASH,
            if quoted { slashes * 2 } else { slashes },
        ));
        if quoted {
            command.push(QUOTE);
        }
    }
    command.push(0);
    ensure!(
        command.len() <= 32767,
        "terminal command line exceeds Windows limit"
    );
    Ok(command)
}

#[cfg(test)]
pub(super) fn test_cmd() -> (std::path::PathBuf, std::path::PathBuf) {
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    (system.join("cmd.exe"), system)
}

#[cfg(test)]
pub(super) fn wait_test_process(process: &OwnedHandle) {
    assert!(wait_process(process, Duration::from_secs(5)).unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_blocked_pipe_write_obeys_authorization_deadline() {
        let (reader, writer) = pipe().unwrap();
        let (send, receive) = mpsc::sync_channel(1);
        let writing = thread::spawn(move || {
            let mut writer = File::from(writer);
            let result = write_input(
                &mut writer,
                &vec![b'x'; 1024 * 1024],
                Instant::now() + Duration::from_millis(250),
                || true,
            );
            send.send(result).unwrap();
        });
        // The idle reader fills the actual Windows pipe. Dropping it lets the
        // test exit even if the deadline guard is broken.
        let result = receive.recv_timeout(Duration::from_secs(3));
        drop(reader);
        writing.join().unwrap();
        let error = result
            .expect("synchronous WriteFile remained blocked")
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(995)); // ERROR_OPERATION_ABORTED
    }

    #[test]
    fn boot_identity_is_the_count_windows_keeps() {
        let shown = std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters",
                "/v",
                "BootId",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&shown.stdout).into_owned();
        let hex = text.split_whitespace().last().unwrap();
        let count = u32::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap();
        assert_eq!(boot_identifier().unwrap()[..4], count.to_le_bytes());
    }
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};

    const DETACHED: &str = "session::terminal::windows::tests::detached_fixture";
    const SLEEP: &str = "session::terminal::windows::tests::sleep_fixture";
    const CONPTY: &str = "session::terminal::windows::tests::conpty_fixture";
    const CONPTY_READY: &str = "terminal-ready-fixture";
    const CONPTY_RESIZED: &str = "terminal-resized-fixture";

    #[test]
    #[ignore = "spawned by the terminal resize/reply test"]
    fn conpty_fixture() {
        use windows_sys::Win32::System::Console::{
            CONSOLE_SCREEN_BUFFER_INFO, ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleScreenBufferInfo,
            GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
        };
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        checked(unsafe { SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT) }).unwrap();
        println!("{CONPTY_READY}");
        std::io::stdout().flush().unwrap();
        let start = Instant::now();
        loop {
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            checked(unsafe { GetConsoleScreenBufferInfo(output, &mut info) }).unwrap();
            let window = info.srWindow;
            if window.Right - window.Left + 1 == 80 && window.Bottom - window.Top + 1 == 20 {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "ConPTY did not resize: window is {}x{}",
                window.Right - window.Left + 1,
                window.Bottom - window.Top + 1
            );
            thread::sleep(Duration::from_millis(20));
        }
        println!("{CONPTY_RESIZED}");
        std::io::stdout().flush().unwrap();
        let mut reply = [0; 7];
        std::io::stdin().read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"\x1b[?1;2c");
    }

    #[test]
    fn terminal_conpty_resize_and_reply_reach_child() {
        use crate::session::terminal::output::{TerminalState, Vt};
        let executable = std::env::current_exe().unwrap();
        let cwd = std::env::current_dir().unwrap();
        let key = super::super::journal::tests::binding().key;
        let mut vt = Vt::new();
        let output = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&output);
        let (ready, child_ready) = mpsc::sync_channel(1);
        let mut ready = Some(ready);
        let mut sent = false;
        let mut job = JobProcess::spawn_with_replies(
            key,
            &executable,
            &[
                "--ignored".into(),
                "--exact".into(),
                CONPTY.into(),
                "--nocapture".into(),
            ],
            &cwd,
            move |chunk| {
                let mut replies = vt.advance(chunk, &mut Vec::new());
                let mut output = recorded.lock().unwrap();
                output.extend_from_slice(chunk);
                if ready.is_some()
                    && output
                        .windows(CONPTY_READY.len())
                        .any(|window| window == CONPTY_READY.as_bytes())
                {
                    let _ = ready.take().unwrap().send(());
                }
                if !sent
                    && output
                        .windows(CONPTY_RESIZED.len())
                        .any(|window| window == CONPTY_RESIZED.as_bytes())
                {
                    sent = true;
                    assert!(vt.advance(b"\x1b[", &mut Vec::new()).is_empty());
                    replies.extend(vt.advance(b"c", &mut Vec::new()));
                }
                replies
            },
        )
        .unwrap();
        child_ready
            .recv_timeout(Duration::from_secs(4))
            .expect("ConPTY fixture did not start reading its console");
        job.resize(80, 20).unwrap();
        assert!(job.root_exited(Duration::from_secs(8)).unwrap());
        assert!(!job.reply_failed());
        assert_eq!(
            job.stop_and_drain(Duration::from_secs(5))
                .unwrap()
                .exit_code(),
            0,
            "ConPTY fixture output: {}",
            String::from_utf8_lossy(&output.lock().unwrap())
        );
    }

    #[test]
    #[ignore = "spawned by the terminal Job test"]
    fn detached_fixture() {
        let executable = std::env::current_exe().unwrap();
        let child = |flags| {
            Command::new(&executable)
                .args(["--ignored", "--exact", SLEEP])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        // Explicit escape must fail, while a descendant detached from the console stays in the Job.
        if let Ok(mut unexpected) = child(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB) {
            let _ = unexpected.kill();
            let _ = unexpected.wait();
            panic!("Job allowed breakaway");
        }
        child(DETACHED_PROCESS).unwrap();
    }

    #[test]
    #[ignore = "spawned by the detached fixture"]
    fn sleep_fixture() {
        thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn terminal_job_proves_empty_after_detached_grandchild() {
        let executable = std::env::current_exe().unwrap();
        let cwd = std::env::current_dir().unwrap();
        let key = super::super::journal::tests::binding().key;
        let mut job = JobProcess::spawn(
            key,
            &executable,
            &["--ignored".into(), "--exact".into(), DETACHED.into()],
            &cwd,
            |_| {},
        )
        .unwrap();
        assert!(job.root_exited(Duration::from_secs(10)).unwrap());
        assert_eq!(job.root_exit_code().unwrap(), 0);
        // The process handle can signal before the Job's accounting drops the root.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let active = job.active_processes().unwrap();
            if active == 1 {
                break;
            }
            assert_eq!(
                active, 2,
                "expected the detached grandchild to remain in the Job"
            );
            assert!(
                Instant::now() < deadline,
                "Job accounting did not retire the root"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let proof = job.stop_and_drain(Duration::from_secs(5)).unwrap();
        assert_eq!(proof.exit_code(), 0);
        assert_eq!(job.active_processes().unwrap(), 0);
    }

    #[test]
    fn terminal_review_failed_drain_can_settle_on_retry() {
        let key = super::super::journal::tests::binding().key;
        let (exe, cwd) = test_cmd();
        let mut job = JobProcess::spawn(
            key,
            &exe,
            &["/D".into(), "/C".into(), "echo terminal-drain-test".into()],
            &cwd,
            |_| {},
        )
        .unwrap();
        let drain = job.pty.drain.take().unwrap();
        job.pty.drain = Some(thread::spawn(move || {
            drain.join().unwrap()?;
            Err(io::Error::other("synthetic drain failure"))
        }));
        assert!(job.root_exited(Duration::from_secs(5)).unwrap());
        let Err(error) = job.stop_and_drain(Duration::from_secs(5)) else {
            panic!("the injected drain failure must delay the first receipt");
        };
        assert_eq!(error.to_string(), "synthetic drain failure");
        assert_eq!(
            job.stop_and_drain(Duration::from_secs(5))
                .unwrap()
                .exit_code(),
            0
        );
    }

    #[test]
    fn terminal_review_blocked_drain_times_out_and_can_be_joined_later() {
        let key = super::super::journal::tests::binding().key;
        let (exe, cwd) = test_cmd();
        let mut job = JobProcess::spawn(
            key,
            &exe,
            &["/D".into(), "/C".into(), "exit 0".into()],
            &cwd,
            |_| {},
        )
        .unwrap();
        let drain = job.pty.drain.take().unwrap();
        let (release, blocked) = mpsc::channel();
        job.pty.drain = Some(thread::spawn(move || {
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            drain.join().unwrap()
        }));
        assert!(job.root_exited(Duration::from_secs(5)).unwrap());
        let result = job.stop_and_drain(Duration::from_millis(50));
        release.send(()).unwrap();
        assert!(matches!(result, Err(error) if error.to_string() == "terminal drain timed out"));
        assert_eq!(
            job.stop_and_drain(Duration::from_secs(5))
                .unwrap()
                .exit_code(),
            0
        );
    }

    #[test]
    fn terminal_job_drains_real_conpty_output() {
        let key = super::super::journal::tests::binding().key;
        let (exe, cwd) = test_cmd();
        let output = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&output);
        let mut job = JobProcess::spawn(
            key,
            &exe,
            &["/D".into(), "/C".into(), "echo terminal-job-test".into()],
            &cwd,
            move |chunk| captured.lock().unwrap().extend_from_slice(chunk),
        )
        .unwrap();
        assert!(job.root_exited(Duration::from_secs(5)).unwrap());
        assert_eq!(
            job.stop_and_drain(Duration::from_secs(5))
                .unwrap()
                .exit_code(),
            0
        );
        assert!(String::from_utf8_lossy(&output.lock().unwrap()).contains("terminal-job-test"));
    }
}
