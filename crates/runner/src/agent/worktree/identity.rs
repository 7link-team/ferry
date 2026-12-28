use super::*;
use std::fs::File;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Id(u64, u64);
#[cfg(all(test, target_os = "linux"))]
thread_local! {
    pub(super) static NO_OPENAT2:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
}

/// A trusted anchor may itself be on a separate mount. Descendant walks
/// use beneath() to additionally forbid crossing mounts, including binds.
#[cfg(target_os = "linux")]
pub(super) fn open(path: &Path) -> Result<File> {
    #[cfg(test)]
    if NO_OPENAT2.get() {
        return Err(std::io::Error::from_raw_os_error(libc::ENOSYS).into());
    }
    walk(&File::open("/")?, path.strip_prefix("/")?, false, None)
}
#[cfg(target_os = "linux")]
fn walk(root: &File, relative: &Path, local: bool, upload: Option<(bool, u32)>) -> Result<File> {
    use std::os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    };
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        "unsafe"
    );
    let name = std::ffi::CString::new(if relative.as_os_str().is_empty() {
        b".".as_slice()
    } else {
        relative.as_os_str().as_bytes()
    })?;
    // struct open_how: flags, mode, RESOLVE_BENEATH|NO_SYMLINKS|NO_XDEV
    let (flags, mode) = match upload {
        None => (libc::O_RDONLY, 0),
        Some((true, mode)) => (libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, mode & 0o7777),
        Some((false, _)) => (libc::O_WRONLY, 0),
    };
    let how = [
        (libc::O_CLOEXEC | flags | libc::O_NONBLOCK | libc::O_NOFOLLOW) as u64,
        mode as u64,
        if local { 0x0d } else { 0x0c },
    ];
    // SAFETY: both pointers remain live and the kernel returns an owned descriptor.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            name.as_ptr(),
            how.as_ptr(),
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let file = unsafe { File::from_raw_fd(fd as i32) };
    let m = file.metadata()?;
    ensure!(m.is_dir() || (m.is_file() && m.nlink() == 1), "unsafe");
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: stat is read only after successful initialization.
    ensure!(
        unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } == 0,
        "unsafe"
    );
    ensure!(
        matches!(
            unsafe { stat.assume_init() }.f_type as u64,
            0xef53 | 0x58465342 | 0x9123683e | 0x794c7630 | 0x01021994
        ),
        "unsupported"
    );
    Ok(file)
}
#[cfg(not(target_os = "linux"))]
pub(super) fn open(_: &Path) -> Result<File> {
    bail!("unsupported")
}

pub(super) fn beneath(anchor: &Path, path: &Path) -> Result<File> {
    #[cfg(target_os = "linux")]
    {
        walk(&open(anchor)?, path.strip_prefix(anchor)?, true, None)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (anchor, path);
        bail!("unsupported")
    }
}
#[cfg(target_os = "linux")]
pub(super) fn open_relative(directory: &File, relative: &Path) -> Result<File> {
    walk(directory, relative, true, None)
}

pub(super) fn upload(path: &Path, mode: u32) -> Result<File> {
    #[cfg(target_os = "linux")]
    {
        let parent = path.parent().context("unsafe")?;
        let dir = open(parent)?;
        let expected = if absent(path)? { None } else { Some(id(path)?) };
        // Never pass O_TRUNC. Creation is exclusive, and an existing inode
        // must still be the one we verified when opening the writable fd.
        let file = walk(
            &dir,
            path.strip_prefix(parent)?,
            true,
            Some((expected.is_none(), mode)),
        )?;
        ensure!(file_id(&dir)? == id(parent)?, "unsafe");
        truncate_verified(&file, path, expected)?;
        Ok(file)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, mode);
        bail!("unsupported")
    }
}
#[cfg(target_os = "linux")]
pub(super) fn truncate_verified(file: &File, path: &Path, expected: Option<Id>) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let entry = fs::symlink_metadata(path)?;
    let actual = Id(entry.dev(), entry.ino());
    let m = file.metadata()?;
    ensure!(
        entry.is_file()
            && m.is_file()
            && m.nlink() == 1
            && Id(m.dev(), m.ino()) == actual
            && expected.is_none_or(|old| old == actual),
        "unsafe"
    );
    file.set_len(0)?;
    Ok(())
}
pub(super) fn persistent(file: &File) -> Result<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: kernel initializes stat on success.
        ensure!(
            unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } == 0,
            "unsafe"
        );
        ensure!(
            matches!(
                unsafe { stat.assume_init() }.f_type as u64,
                0xef53 | 0x58465342 | 0x9123683e
            ),
            "cross_volume"
        );
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
        let mount = info
            .lines()
            .find_map(|l| l.strip_prefix("mnt_id:"))
            .context("unsafe")?
            .trim()
            .parse()?;
        Ok((mount, file.metadata()?.dev()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        bail!("unsupported")
    }
}
#[cfg(unix)]
pub(super) fn file_id(file: &File) -> Result<Id> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(Id(m.dev(), m.ino()))
}
pub(super) fn id(path: &Path) -> Result<Id> {
    #[cfg(unix)]
    {
        file_id(&open(path)?)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        bail!("unsupported")
    }
}
pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub(super) fn absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}
pub(super) fn plain(path: &Path) -> Result<()> {
    scan(path, path, false)
}
pub(super) fn scan(anchor: &Path, path: &Path, worktree: bool) -> Result<()> {
    let file = beneath(anchor, path)?;
    if file.metadata()?.is_dir() {
        for entry in fs::read_dir(path)? {
            let p = entry?.path();
            let name = p.file_name().and_then(|s| s.to_str()).context("unsafe")?;
            if worktree && !(path == anchor && name == ".git") {
                valid_name(name)?;
                ensure!(!name.eq_ignore_ascii_case(".gitmodules"), "unsafe");
            }
            scan(anchor, &p, worktree)?;
        }
    }
    Ok(())
}
pub(super) fn valid_name(path: &str) -> Result<()> {
    ensure!(!path.is_empty(), "unsafe");
    for part in path.split('/') {
        let low = part.to_ascii_lowercase();
        let stem = low.split('.').next().unwrap();
        ensure!(
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && !part.chars().any(char::is_control)
                && low != ".git"
                && !low.starts_with("git~")
                && low != ".gitattributes"
                && !matches!(stem, "con" | "prn" | "aux" | "nul")
                && !(stem.len() == 4
                    && (stem.starts_with("com") || stem.starts_with("lpt"))
                    && stem.as_bytes()[3].is_ascii_digit()),
            "unsafe"
        );
    }
    Ok(())
}
pub(super) fn mkdir(path: &Path) -> Result<Id> {
    match fs::create_dir(path) {
        Ok(()) => open(path.parent().context("unsafe")?)?.sync_all()?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    ensure!(open(path)?.metadata()?.is_dir(), "unsafe");
    id(path)
}
pub(super) fn lock(state: &Path, key: &str) -> Result<DirectoryLock> {
    Ok(DirectoryLock(acquire(state, key, 0)?))
}
pub(super) fn journal_lock(state: &Path) -> Result<DirectoryLock> {
    Ok(DirectoryLock(acquire(state, "journal", 2000)?))
}
// Only Git writers can outlive the Runner. A successful lock acquisition
// is required even after waiting for an inherited descriptor to close.
pub(super) fn writer_file(state: &Path, repo: &str) -> Result<File> {
    acquire(state, &format!("git-writer/{repo}"), 150)
}
fn acquire(state: &Path, key: &str, wait_ms: u64) -> Result<File> {
    use std::{
        fs::TryLockError,
        time::{Duration, Instant},
    };
    let f = lock_file(state, key)?;
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => bail!("busy"),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}
fn lock_file(state: &Path, key: &str) -> Result<File> {
    let dir = state.join("worktree-locks");
    mkdir(&dir)?;
    beneath(state, &dir)?;
    let path = dir.join(w::digest(&json!(key)));
    match File::create_new(&path) {
        Ok(file) => {
            file.sync_all()?;
            open(&dir)?.sync_all()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    beneath(state, &path)
}
