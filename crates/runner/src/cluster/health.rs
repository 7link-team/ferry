use ferry_protocol::cluster::members::MAX_CLOCK_OFFSET_MS;
use tokio::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct Clock {
    server_ms: i64,
    at: Instant,
}

impl Clock {
    pub(super) fn sample(server_ms: i64, started: Instant, received: Instant) -> Self {
        Self {
            server_ms,
            at: started + (received - started) / 2,
        }
    }

    pub(super) fn now(self) -> i64 {
        self.server_ms
            .saturating_add(self.at.elapsed().as_millis() as i64)
    }

    pub(super) fn within_limit(self, wall: i64) -> bool {
        self.now().abs_diff(wall) <= MAX_CLOCK_OFFSET_MS
    }
}

#[cfg(target_os = "linux")]
pub(super) use disk::{free_space, monitor};

#[cfg(target_os = "linux")]
mod disk {
    use crate::cluster::{backup, container, database, host::Host, i18n, node::Store};
    use ferry_protocol::cluster::members::{Filesystem, MemberRole, Space};
    use std::{
        collections::BTreeMap,
        fs::{self, File, OpenOptions},
        io::{self, ErrorKind},
        os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
        path::Path,
        sync::Arc,
        time::Duration,
    };

    const RESERVE: &str = "disk-reserve";
    const RELEASED: &str = "disk-reserve.released";
    const GIB: i64 = 1 << 30;

    fn lock(dir: &Path) -> io::Result<File> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join("disk-reserve.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn reserve(dir: &Path, bytes: i64) -> io::Result<()> {
        let _guard = lock(dir)?;
        let path = dir.join(RESERVE);
        if dir.join(RELEASED).try_exists()? || path.try_exists()? {
            return Ok(());
        }
        let staging = dir.join("disk-reserve.tmp");
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&staging)?;
        let status = unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, bytes) };
        if status != 0 {
            let _ = fs::remove_file(staging);
            return Err(io::Error::from_raw_os_error(status));
        }
        file.sync_all()?;
        fs::rename(staging, path)?;
        File::open(dir)?.sync_all()
    }

    pub(in crate::cluster) fn free_space(dir: &Path) -> io::Result<()> {
        let _guard = lock(dir)?;
        for name in [RESERVE, "disk-reserve.tmp"] {
            match fs::remove_file(dir.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(RELEASED))?
            .sync_all()?;
        File::open(dir)?.sync_all()
    }

    fn local_space(path: &Path) -> Option<Space> {
        let existing = path.ancestors().find(|part| part.exists())?;
        backup::filesystem_space(existing)
            .ok()
            .filter(|value| value.valid())
    }

    async fn measure(
        host: &impl Host,
        dir: &Path,
        database: Option<&str>,
        backup: Option<&Path>,
        image: Option<&str>,
    ) -> BTreeMap<Filesystem, Space> {
        let database = async {
            match database {
                Some(name) => host.disk_usage(Some(name), None).await.ok(),
                None => None,
            }
        };
        let (docker, database) = tokio::join!(host.disk_usage(None, image), database);
        [
            (Filesystem::Docker, docker.ok()),
            (Filesystem::State, local_space(dir)),
            (Filesystem::Database, database),
            (Filesystem::Backup, backup.and_then(local_space)),
        ]
        .into_iter()
        .filter_map(|(kind, value)| value.map(|value| (kind, value)))
        .collect()
    }

    pub(in crate::cluster) async fn monitor(
        store: Arc<Store>,
        dir: std::path::PathBuf,
        host: impl Host,
    ) {
        let reserve_dir = dir.clone();
        if let Ok(Err(error)) =
            tokio::task::spawn_blocking(move || reserve(&reserve_dir, GIB)).await
        {
            tracing::warn!(%error, "{}", i18n::text("clusterReserveFailed"));
        }
        loop {
            let node = store.get();
            let primary = node.role == MemberRole::Database;
            let database = if primary {
                Some(container::name(database::ROLE))
            } else {
                node.replicas.disk_container()
            };
            let backup = primary
                .then(|| backup::local_target(&dir).ok().flatten())
                .flatten();
            let mut disks = measure(
                &host,
                &dir,
                database.as_deref(),
                backup.as_deref(),
                Some(&node.pinned),
            )
            .await;
            let previous = store.disks.borrow().clone();
            for (kind, value) in &previous {
                let still_present = match kind {
                    Filesystem::Docker | Filesystem::State => true,
                    Filesystem::Database => database.is_some(),
                    Filesystem::Backup => backup.is_some(),
                };
                if still_present {
                    disks.entry(*kind).or_insert(*value);
                }
            }
            for (filesystem, space) in &disks {
                if space.below(15)
                    && !previous
                        .get(filesystem)
                        .is_some_and(|space| space.below(15))
                {
                    tracing::warn!(
                        ?filesystem,
                        available = space.available,
                        total = space.total,
                        "{}",
                        i18n::text("clusterDiskWarning")
                    );
                }
            }
            store.disks.send_replace(disks);
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::cluster::fixture::Fake;

        #[tokio::test]
        async fn reports_named_filesystems_from_the_host_and_containers() {
            let dir = tempfile::tempdir().unwrap();
            let host = Fake::new(dir.path().to_owned());
            let results = measure(
                &host,
                dir.path(),
                Some("postgres"),
                Some(&dir.path().join("not-created")),
                None,
            )
            .await;
            assert_eq!(results.len(), 4);
            assert_eq!(results[&Filesystem::Docker], results[&Filesystem::Database]);
            // State and the backup path's existing ancestor share a filesystem,
            // but other processes can allocate blocks between these real reads.
            let (state, backup) = (results[&Filesystem::State], results[&Filesystem::Backup]);
            assert!(state.valid() && backup.valid());
            assert_eq!(state.total, backup.total);
        }

        #[test]
        fn release_is_idempotent_and_does_not_reallocate() {
            use std::os::unix::fs::MetadataExt;
            let dir = tempfile::tempdir().unwrap();
            let bytes = 64 * 1024;
            reserve(dir.path(), bytes).unwrap();
            let file = fs::metadata(dir.path().join(RESERVE)).unwrap();
            assert_eq!(file.dev(), fs::metadata(dir.path()).unwrap().dev());
            assert!(file.blocks() * 512 >= bytes as u64);
            free_space(dir.path()).unwrap();
            free_space(dir.path()).unwrap();
            reserve(dir.path(), bytes).unwrap();
            assert!(!dir.path().join(RESERVE).exists());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn clock_check_detects_a_jump_after_the_sample() {
        let start = Instant::now();
        tokio::time::advance(Duration::from_millis(200)).await;
        let clock = Clock::sample(100_100, start, Instant::now());
        assert_eq!(clock.now(), 100_200);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(clock.within_limit(131_200));
        assert!(!clock.within_limit(131_201));
        assert!(!clock.within_limit(71_199));
    }
}
