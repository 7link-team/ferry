//! Keeps the databases current without ever interrupting lookups: a download
//! goes to its own file, is opened and checked there, and only then replaces
//! the copy in use. Any failure leaves the working copy in place.
use super::{
    Store,
    feeds::{Archive, Feed, Source, find_file, released_since},
    readers::Database,
};
use anyhow::{Context, bail, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const MINUTE: i64 = 60_000;
/// First and longest wait after a failure; it doubles in between.
const RETRY: i64 = 10 * MINUTE;
const RETRY_LIMIT: i64 = 6 * 60 * MINUTE;
const MAX_BYTES: u64 = 1 << 30;

/// What is remembered about a feed between checks and restarts.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct State {
    pub file: String,
    /// Digest of the address the file came from; the address may hold a token.
    source: String,
    etag: String,
    last_modified: String,
    /// Release time stated inside the file, in seconds.
    pub built_at: i64,
    pub updated_at: i64,
    pub checked_at: i64,
    tried_at: i64,
    failures: u32,
    pub error: String,
}

/// How a check that reached a source ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub updated: bool,
    /// Release times before and after, in seconds; zero without a copy.
    pub built_before: i64,
    pub built_at: i64,
    /// Host that answered; empty when no release was expected yet.
    pub source: String,
    /// What went wrong at the sources tried before it.
    pub problems: String,
}

pub struct Updater {
    pub dir: PathBuf,
    pub client: reqwest::Client,
    pub interval_ms: i64,
    pub max_bytes: u64,
}

enum Fetched {
    Unchanged,
    /// Downloaded, but no newer than the copy in use.
    Same {
        etag: String,
        last_modified: String,
    },
    /// Older than the copy in use; another source may be ahead of it.
    Older,
    New {
        file: String,
        built_at: i64,
        etag: String,
        last_modified: String,
        database: Database,
    },
}

impl Updater {
    pub fn new(dir: PathBuf, interval_ms: i64) -> anyhow::Result<Self> {
        Ok(Self {
            dir,
            interval_ms,
            max_bytes: MAX_BYTES,
            client: reqwest::Client::builder()
                .user_agent("geoip-updater")
                // An address can hold a token; it must not follow a redirect.
                .referer(false)
                .connect_timeout(Duration::from_secs(15))
                // A stalled transfer ends; a slow one that still moves does not.
                .read_timeout(Duration::from_secs(60))
                .timeout(Duration::from_secs(3600))
                .build()?,
        })
    }

    fn state_path(&self, feed: &Feed) -> PathBuf {
        self.dir.join(format!("{}.json", feed.name))
    }

    /// A missing or damaged state file only means the feed is fetched again.
    pub fn state(&self, feed: &Feed) -> State {
        std::fs::read(self.state_path(feed))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    fn save(&self, feed: &Feed, state: &State) -> anyhow::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer_pretty(&mut file, state)?;
        file.as_file().sync_all()?;
        file.persist(self.state_path(feed))?;
        // Makes the renames themselves survive a power loss.
        #[cfg(unix)]
        std::fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    /// Opens the stored copy, so lookups work before the first check ends and
    /// while the providers are unreachable.
    pub async fn load(&self, feed: &Feed, store: &Store) {
        let state = self.state(feed);
        if state.file.is_empty() || store.loaded(feed.name) {
            return;
        }
        let (path, kind) = (self.dir.join(&state.file), feed.kind);
        let opened = tokio::task::spawn_blocking(move || Database::open(kind, &path)).await;
        match opened.map_err(anyhow::Error::from).and_then(|db| db) {
            Ok(database) => store.install(feed.name, feed.kind, database),
            Err(error) => {
                tracing::warn!(feed = feed.name, %error, "stored IP location database is unusable; it will be downloaded again");
            }
        }
    }

    /// When the next check is due, for the monitoring page.
    pub fn next_at(&self, state: &State) -> i64 {
        let (since, wait) = self.wait(state);
        since + wait
    }

    fn due(&self, state: &State, now: i64) -> bool {
        let (since, wait) = self.wait(state);
        // A clock set back must not stop updates.
        since > now || now - since >= wait
    }

    fn wait(&self, state: &State) -> (i64, i64) {
        if state.failures > 0 {
            let doubled = RETRY << (state.failures - 1).min(10);
            (
                state.tried_at,
                doubled.min(RETRY_LIMIT).min(self.interval_ms),
            )
        } else {
            (state.checked_at, self.interval_ms)
        }
    }

    /// Checks one feed when it is time to, or right away with `force`; `None`
    /// means it was not time yet.
    pub async fn check(
        &self,
        feed: &Feed,
        store: &Store,
        now: DateTime<Utc>,
        force: bool,
    ) -> anyhow::Result<Option<Outcome>> {
        let state = self.state(feed);
        let installed = store.loaded(feed.name);
        let now_ms = now.timestamp_millis();
        // A lost copy is fetched again at once, but not over and over.
        let lost = !installed && state.failures == 0;
        if !force && (store.held(feed.name, now_ms, RETRY) || !lost && !self.due(&state, now_ms)) {
            return Ok(None);
        }
        let started = std::time::Instant::now();
        let result = self.attempt(feed, store, now, force, state).await;
        let ended = now_ms + started.elapsed().as_millis() as i64;
        // The state file cannot be relied on to slow retries down: a full or
        // read-only disk is one of the ways to fail.
        store.hold(feed.name, result.is_err().then_some(ended));
        result.map(Some)
    }

    async fn attempt(
        &self,
        feed: &Feed,
        store: &Store,
        now: DateTime<Utc>,
        force: bool,
        mut state: State,
    ) -> anyhow::Result<Outcome> {
        std::fs::create_dir_all(&self.dir)?;
        let installed = store.loaded(feed.name);
        let now_ms = now.timestamp_millis();
        let mut outcome = Outcome {
            built_before: if installed { state.built_at } else { 0 },
            built_at: state.built_at,
            ..Default::default()
        };
        let started = std::time::Instant::now();
        let updated = DateTime::from_timestamp_millis(state.updated_at).unwrap_or_default();
        if installed && !force && feed.scheduled && !released_since(updated, now) {
            state.checked_at = now_ms;
            (state.failures, state.error) = (0, String::new());
            self.save(feed, &state)?;
            return Ok(outcome);
        }
        let mut errors = Vec::new();
        let mut older = String::new();
        for source in &feed.sources {
            let result = match self.resolve(source).await {
                Ok(url) => {
                    let id = digest(&url);
                    self.fetch(
                        feed,
                        &url,
                        &state,
                        installed && id == state.source,
                        installed,
                    )
                    .await
                    .map(|fetched| (id, fetched))
                }
                Err(error) => Err(error),
            };
            let (id, fetched) = match result {
                Ok((_, Fetched::Older)) => {
                    older = host(source);
                    continue;
                }
                Ok(done) => done,
                Err(error) => {
                    errors.push(format!("{}: {error:#}", host(source)));
                    continue;
                }
            };
            state.checked_at = now_ms;
            (state.failures, state.error) = (0, String::new());
            (outcome.source, outcome.problems) = (host(source), errors.join("; "));
            if let Fetched::Same {
                etag,
                last_modified,
            } = fetched
            {
                // The next check can ask this address whether anything changed.
                state = State {
                    etag,
                    last_modified,
                    source: id,
                    ..state
                };
            } else if let Fetched::New {
                file,
                built_at,
                etag,
                last_modified,
                database,
            } = fetched
            {
                state = State {
                    file,
                    built_at,
                    etag,
                    last_modified,
                    source: id,
                    updated_at: now_ms,
                    ..state
                };
                // On disk first: a restart must find what lookups were using.
                self.save(feed, &state)?;
                // Lookups running now finish on the old copy; later ones use this.
                store.install(feed.name, feed.kind, database);
                self.prune(feed, &state.file);
                tracing::info!(feed = feed.name, built_at, "IP location database updated");
                (outcome.updated, outcome.built_at) = (true, built_at);
                return Ok(outcome);
            }
            self.save(feed, &state)?;
            return Ok(outcome);
        }
        if !older.is_empty() {
            state.checked_at = now_ms;
            (state.failures, state.error) = (0, String::new());
            self.save(feed, &state)?;
            (outcome.source, outcome.problems) = (older, errors.join("; "));
            return Ok(outcome);
        }
        // The wait starts when the attempt ends, however long it took.
        state.tried_at = now_ms + started.elapsed().as_millis() as i64;
        state.failures = state.failures.saturating_add(1);
        state.error = errors.join("; ");
        self.save(feed, &state)?;
        bail!(state.error)
    }

    async fn resolve(&self, source: &Source) -> anyhow::Result<String> {
        match source {
            Source::Url(url) => Ok(url.clone()),
            Source::Repository {
                listing,
                files,
                part,
            } => {
                let response = self
                    .client
                    .get(listing)
                    .send()
                    .await
                    .map_err(reqwest::Error::without_url)?;
                ensure!(
                    response.status().is_success(),
                    "HTTP {}",
                    response.status().as_u16()
                );
                let listing = response.json().await.map_err(reqwest::Error::without_url)?;
                let path = find_file(&listing, part).context("the repository has no database")?;
                Ok(format!("{files}{path}"))
            }
        }
    }

    async fn fetch(
        &self,
        feed: &Feed,
        url: &str,
        state: &State,
        same_source: bool,
        installed: bool,
    ) -> anyhow::Result<Fetched> {
        let request = |method| {
            let mut request = self.client.request(method, url);
            if let Some((user, password)) = &feed.login {
                request = request.basic_auth(user, Some(password));
            }
            if same_source {
                if !state.etag.is_empty() {
                    request = request.header("if-none-match", &state.etag);
                }
                if !state.last_modified.is_empty() {
                    request = request.header("if-modified-since", &state.last_modified);
                }
            }
            request.send()
        };
        let header = |response: &reqwest::Response, name: &str| {
            let value = response.headers().get(name);
            value
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        if same_source
            && feed.head_first
            && let Ok(head) = request(reqwest::Method::HEAD).await
        {
            let same = |name, stored: &str| !stored.is_empty() && header(&head, name) == stored;
            if head.status() == 304
                || head.status() == 200
                    && (same("etag", &state.etag) || same("last-modified", &state.last_modified))
            {
                return Ok(Fetched::Unchanged);
            }
        }
        let mut response = request(reqwest::Method::GET)
            .await
            .map_err(reqwest::Error::without_url)?;
        if response.status() == 304 && same_source {
            return Ok(Fetched::Unchanged);
        }
        ensure!(
            response.status() == 200,
            "HTTP {}",
            response.status().as_u16()
        );
        let (etag, last_modified) = (
            header(&response, "etag"),
            header(&response, "last-modified"),
        );
        // Removed on every way out, including a cancelled download.
        let mut download = tempfile::NamedTempFile::new_in(&self.dir)?;
        let mut size = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            size += chunk.len() as u64;
            ensure!(size <= self.max_bytes, "download exceeds the size limit");
            std::io::Write::write_all(&mut download, &chunk)?;
        }
        let (feed, dir, max) = (feed.clone(), self.dir.clone(), self.max_bytes);
        // Compared only with a copy that works; a broken one sets no standard.
        let current = installed.then(|| state.clone());
        tokio::task::spawn_blocking(move || {
            let unpacked = unpack(&feed, download, &dir, max)?;
            // Checked under its temporary name, then again under the final one.
            let built_at = {
                let database = Database::open(feed.kind, unpacked.path())?;
                probe(&feed, &database)?;
                database.built_at()
            };
            // A date far ahead would make every later release look old.
            ensure!(
                built_at <= Utc::now().timestamp() + 7 * 86_400,
                "file claims a release date in the future"
            );
            if let Some(current) = current {
                // A mirror may lag behind; never go back to older data.
                if built_at < current.built_at {
                    return Ok(Fetched::Older);
                }
                if built_at == current.built_at {
                    return Ok(Fetched::Same {
                        etag,
                        last_modified,
                    });
                }
                let before =
                    std::fs::metadata(dir.join(&current.file)).map_or(0, |file| file.len());
                let after = unpacked.as_file().metadata()?.len();
                ensure!(
                    after >= before / 2,
                    "file shrank from {before} to {after} bytes"
                );
            }
            unpacked.as_file().sync_all()?;
            let file = format!(
                "{}-{}.{}",
                feed.name,
                uuid::Uuid::new_v4().simple(),
                feed.extension
            );
            let path = dir.join(&file);
            unpacked.persist(&path)?;
            Ok(Fetched::New {
                database: Database::open(feed.kind, &path)?,
                file,
                built_at,
                etag,
                last_modified,
            })
        })
        .await?
    }

    /// Removes a feed's earlier files. One still being read on Windows stays
    /// until the next update.
    fn prune(&self, feed: &Feed, keep: &str) {
        let prefix = format!("{}-", feed.name);
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) && name.ends_with(feed.extension) && name != keep {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn digest(url: &str) -> String {
    use sha2::Digest;
    hex::encode(&sha2::Sha256::digest(url.as_bytes())[..16])
}

/// Names a source in errors without its query, which may hold a token.
fn host(source: &Source) -> String {
    let (Source::Url(url) | Source::Repository { listing: url, .. }) = source;
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "address".into())
}

fn probe(feed: &Feed, database: &Database) -> anyhow::Result<()> {
    let found = feed
        .probes
        .iter()
        .filter_map(|ip| ip.parse().ok())
        .filter(|ip| database.lookup(*ip).is_some())
        .count();
    ensure!(
        found * 2 > feed.probes.len(),
        "file locates {found} of {} known addresses",
        feed.probes.len()
    );
    Ok(())
}

fn unpack(
    feed: &Feed,
    mut download: tempfile::NamedTempFile,
    dir: &Path,
    max: u64,
) -> anyhow::Result<tempfile::NamedTempFile> {
    let write = |source: &mut dyn Read| -> anyhow::Result<tempfile::NamedTempFile> {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let written = std::io::copy(&mut source.take(max + 1), &mut file)?;
        ensure!(written <= max, "database exceeds the size limit");
        Ok(file)
    };
    let wanted = |path: &Path| {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(feed.extension))
    };
    std::io::Seek::rewind(&mut download)?;
    match feed.archive {
        Archive::Raw => Ok(download),
        Archive::Gzip => write(&mut flate2::read::MultiGzDecoder::new(download)),
        Archive::TarGzip => {
            let mut archive = tar::Archive::new(flate2::read::MultiGzDecoder::new(download));
            for entry in archive.entries()? {
                let mut entry = entry?;
                if entry.header().entry_type().is_file() && wanted(&entry.path()?) {
                    return write(&mut entry);
                }
            }
            bail!("archive has no database")
        }
        Archive::Zip => {
            let mut archive = zip::ZipArchive::new(download)?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index)?;
                if entry.is_file() && wanted(Path::new(entry.name()?.as_ref())) {
                    return write(&mut entry);
                }
            }
            bail!("archive has no database")
        }
    }
}

/// The databases in use, looked up without waiting for an update.
pub(super) type Loaded = Vec<(&'static str, super::resolve::Kind, Arc<Database>)>;
