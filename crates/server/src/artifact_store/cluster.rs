//! Immutable objects on Direct member volumes. The database owns names.
use bytes::Bytes;
use futures::{
    StreamExt,
    stream::{self, BoxStream},
};
use object_store::{
    Attributes, Error, GetOptions, GetResult, GetResultPayload, ListResult, MultipartUpload,
    ObjectMeta, ObjectStore, PutMode, PutMultipartOptions, PutOptions, PutPayload, PutResult,
    Result, UploadPart, path::Path,
};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, QueryFilter, QueryOrder, QuerySelect, TransactionTrait, sea_query::Expr,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fmt, io,
    ops::Range,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};

use crate::{
    cluster::ownership::Node,
    entities::{cluster_leases as leases, file_copies as copies, file_objects as objects},
};

mod import;
mod replication;
pub(crate) use import::{COMPLETE as LEGACY_IMPORT_MARKER, PREFIXES as LEGACY_STORAGE_PREFIXES};
pub(crate) use replication::file_body;

const WRITING: &str = "writing";
const READY: &str = "ready";
const RETIRED: &str = "retired";
const DURABLE: &str = "durable";
const RETIRING: &str = "retiring";
const PUBLISH_TRIES: u64 = 5;

pub(crate) type Body = BoxStream<'static, Result<Bytes>>;

/// The receiving side must verify the whole digest and record durability before returning.
#[async_trait::async_trait]
pub(crate) trait PeerFiles: fmt::Debug + Send + Sync {
    async fn replicate(&self, object: &str, member: i64, repair: bool) -> Result<()>;

    async fn read(&self, copy: &copies::Model, range: Range<u64>) -> Result<Body>;

    async fn read_repair(&self, copy: &copies::Model, range: Range<u64>) -> Result<Body> {
        self.read(copy, range).await
    }

    fn connected(&self, member: i64) -> bool;
}

#[derive(Clone)]
pub(crate) struct ClusterStore {
    db: DatabaseConnection,
    node: Arc<Node>,
    member: i64,
    root: PathBuf,
    volume: String,
    volume_identity: String,
    in_progress: Arc<Mutex<HashSet<String>>>,
    peers: Option<Arc<dyn PeerFiles>>,
    legacy: import::Legacy,
    repair: Arc<replication::Repair>,
    #[cfg(test)]
    fail_writes: Arc<std::sync::atomic::AtomicBool>,
}

impl fmt::Display for ClusterStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cluster")
    }
}

impl fmt::Debug for ClusterStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClusterStore")
            .field("member", &self.member)
            .finish()
    }
}

pub(crate) fn fault(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    Error::Generic {
        store: "cluster",
        source: source.into(),
    }
}

fn lost_race(error: &Error) -> bool {
    let Error::Generic { source, .. } = error else {
        return false;
    };
    source
        .downcast_ref::<sea_orm::DbErr>()
        .is_some_and(|error| {
            crate::lock::conflict(error)
                || matches!(
                    error.sql_err(),
                    Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
                )
        })
}

fn unsupported() -> Error {
    Error::NotSupported {
        source: "operation is unavailable in cluster storage".into(),
    }
}

fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) async fn verify_catalogue_volume(
    db: &impl ConnectionTrait,
    member: i64,
    volume: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        copies::Entity::find()
            .filter(copies::Column::NodeId.eq(member))
            .filter(copies::Column::VolumeId.ne(volume))
            .one(db)
            .await?
            .is_none(),
        "cluster file volume does not match the catalogue"
    );
    Ok(())
}

pub(crate) async fn sync_dir(path: &FsPath) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path).await?.sync_all().await?;
    // Windows does not expose FlushFileBuffers for directory handles.
    // Final names are installed with MOVEFILE_WRITE_THROUGH.
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(crate) async fn install_file(from: &FsPath, to: &FsPath) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
        let wide = |path: &FsPath| {
            path.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let (from, to) = (wide(from), wide(to));
        tokio::task::spawn_blocking(move || {
            if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        })
        .await
        .map_err(io::Error::other)??;
    }
    #[cfg(not(windows))]
    {
        // Link is an atomic no-clobber install on the same volume.
        fs::hard_link(from, to).await?;
    }
    sync_dir(to.parent().expect("volume path has a parent")).await
}

#[derive(Debug)]
struct Attempt {
    object: String,
    copy: String,
    active: Arc<Mutex<HashSet<String>>>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.object);
    }
}

impl ClusterStore {
    pub(crate) async fn open(
        db: DatabaseConnection,
        node: Arc<Node>,
        cluster: &str,
        data: &FsPath,
    ) -> anyhow::Result<Self> {
        let (member, _) = node
            .id()
            .split_once('.')
            .ok_or_else(|| anyhow::anyhow!("invalid Direct node id"))?;
        let member: i64 = member.parse()?;
        let root = data.join("cluster-files");
        fs::create_dir_all(&root).await?;
        let marker = root.join("volume");
        let prefix = format!("{cluster}/{member}/");
        Self::set_departed_aside(&db, &root, cluster, member).await?;
        let volume = match fs::read_to_string(&marker).await {
            Ok(marker) => {
                let volume = marker
                    .strip_prefix(&prefix)
                    .filter(|id| valid_id(id))
                    .ok_or_else(|| anyhow::anyhow!("cluster file volume identity mismatch"))?;
                volume.to_owned()
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                anyhow::ensure!(
                    copies::Entity::find()
                        .filter(copies::Column::NodeId.eq(member))
                        .one(&db)
                        .await?
                        .is_none(),
                    "cluster file volume is missing"
                );
                let volume = id();
                let temporary = root.join(format!(".volume-{volume}"));
                let mut file = fs::File::create_new(&temporary).await?;
                file.write_all(format!("{prefix}{volume}").as_bytes())
                    .await?;
                file.sync_all().await?;
                drop(file);
                install_file(&temporary, &marker).await?;
                remove_file(&temporary).await?;
                sync_dir(data).await?;
                volume
            }
            Err(error) => return Err(error.into()),
        };
        verify_catalogue_volume(&db, member, &volume).await?;
        let legacy = import::Legacy::open(data, &db, member, node.database_route()).await?;
        Ok(Self {
            db,
            node,
            member,
            root,
            volume_identity: format!("{prefix}{volume}"),
            volume,
            in_progress: Default::default(),
            peers: None,
            legacy,
            repair: Arc::default(),
            #[cfg(test)]
            fail_writes: Default::default(),
        })
    }

    /// A host that was removed and has joined again finds the files of the
    /// member it used to be. The catalogue no longer knows them.
    async fn set_departed_aside(
        db: &DatabaseConnection,
        root: &FsPath,
        cluster: &str,
        member: i64,
    ) -> anyhow::Result<()> {
        use crate::entities::cluster_nodes as members;
        let marker = match fs::read_to_string(root.join("volume")).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            marker => marker?,
        };
        let departed = marker
            .strip_prefix(&format!("{cluster}/"))
            .and_then(|rest| rest.split_once('/'))
            .and_then(|(id, _)| id.parse::<i64>().ok())
            .filter(|id| *id != member);
        let Some(departed) = departed else {
            return Ok(());
        };
        let removed = members::Entity::find_by_id(departed).one(db).await?;
        if removed.is_none_or(|row| row.state != "removed") {
            return Ok(());
        }
        let aside = root.with_file_name(format!("cluster-files.{departed}"));
        fs::rename(root, &aside).await?;
        fs::create_dir_all(root).await?;
        sync_dir(root.parent().expect("volume path has a parent")).await?;
        let only_here = objects::Entity::find()
            .filter(objects::Column::State.eq(READY))
            .filter(
                objects::Column::Id.not_in_subquery(
                    sea_orm::sea_query::Query::select()
                        .column(copies::Column::ObjectId)
                        .from(copies::Entity)
                        .and_where(copies::Column::State.eq(DURABLE))
                        .to_owned(),
                ),
            )
            .one(db)
            .await?;
        if only_here.is_some() {
            tracing::warn!(path = %aside.display(), "some files have no copy left; those of the departed member are kept");
        } else {
            fs::remove_dir_all(&aside).await?;
        }
        Ok(())
    }

    pub(crate) fn attach_peers(&mut self, peers: Arc<dyn PeerFiles>) {
        self.peers = Some(peers);
    }

    pub(crate) fn start_collection(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(store) = weak.upgrade() {
                if !store.node.held() {
                    break;
                }
                if let Err(error) = store.collect().await {
                    tracing::warn!(%error, "cluster file collection failed");
                }
                drop(store);
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }

    async fn transaction(&self) -> Result<DatabaseTransaction> {
        self.verify_volume().await?;
        let txn = self.db.begin().await.map_err(fault)?;
        self.node.fence_transaction(&txn).await.map_err(fault)?;
        Ok(txn)
    }

    async fn catalogue_transaction(&self) -> Result<DatabaseTransaction> {
        if self.peers.is_none() {
            return self.transaction().await;
        }
        self.verify_volume().await?;
        let txn = self.db.begin().await.map_err(fault)?;
        crate::members::lock(&txn).await.map_err(fault)?;
        self.node.fence_transaction(&txn).await.map_err(fault)?;
        Ok(txn)
    }

    async fn verify_volume(&self) -> Result<()> {
        let marker = fs::read_to_string(self.root.join("volume"))
            .await
            .map_err(fault)?;
        if marker != self.volume_identity {
            return Err(fault("cluster file volume identity mismatch"));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn test_store(db: DatabaseConnection, data: &FsPath) -> super::ArtifactStore {
        let node = Node::start(db.clone(), "1").await.unwrap();
        let store = Arc::new(Self::open(db, node, "test", data).await.unwrap());
        super::ArtifactStore::clustered(store)
    }

    #[cfg(all(test, windows))]
    pub(crate) async fn file_for_test(&self, key: &str) -> PathBuf {
        let location = Path::parse(key).unwrap();
        let row = Self::head_row(&self.db, &location).await.unwrap().unwrap();
        let copy = copies::Entity::find_by_id((row.id, self.member))
            .one(&self.db)
            .await
            .unwrap()
            .unwrap();
        self.copy_path(&copy.object_id, &copy.attempt_id).unwrap()
    }

    fn object_dir(&self, object: &str) -> Result<PathBuf> {
        if !valid_id(object) {
            return Err(fault("invalid object identifier in cluster file catalogue"));
        }
        Ok(self.root.join(object))
    }

    fn copy_path(&self, object: &str, copy: &str) -> Result<PathBuf> {
        if !valid_id(copy) {
            return Err(fault(
                "invalid attempt identifier in cluster file catalogue",
            ));
        }
        Ok(self.object_dir(object)?.join(copy))
    }

    fn work_path(&self, object: &str, copy: &str) -> Result<PathBuf> {
        Ok(self.copy_path(object, copy)?.with_extension("writing"))
    }

    fn key_hash(location: &Path) -> String {
        hex::encode(Sha256::digest(location.as_ref().as_bytes()))
    }

    async fn head_row(
        db: &impl ConnectionTrait,
        location: &Path,
    ) -> Result<Option<objects::Model>> {
        let row = objects::Entity::find()
            .filter(objects::Column::HeadKey.eq(Self::key_hash(location)))
            .one(db)
            .await
            .map_err(fault)?;
        if row
            .as_ref()
            .is_some_and(|row| row.object_key != location.as_ref().as_bytes())
        {
            return Err(fault("cluster storage key digest collision"));
        }
        Ok(row)
    }

    async fn require_upload_space(&self) -> Result<()> {
        use crate::members::health;
        health::require_disk(&self.db, &self.member.to_string())
            .await
            .map_err(fault)?;
        let filesystem = ferry_protocol::cluster::members::Space {
            available: fs2::available_space(&self.root).map_err(fault)?,
            total: fs2::total_space(&self.root).map_err(fault)?,
        };
        if filesystem.below(10) {
            return Err(fault(health::disk_error()));
        }
        Ok(())
    }

    async fn begin(&self, location: &Path) -> Result<Attempt> {
        let attempt = Attempt {
            object: id(),
            copy: id(),
            active: self.in_progress.clone(),
        };
        attempt
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(attempt.object.clone());
        let txn = self.transaction().await?;
        let now = crate::db::now();
        let boot = self.node.id().to_owned();
        objects::Entity::insert(objects::ActiveModel {
            id: Set(attempt.object.clone()),
            object_key: Set(location.as_ref().as_bytes().to_vec()),
            key_hash: Set(Self::key_hash(location)),
            state: Set(WRITING.into()),
            writer_boot: Set(boot.clone()),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        })
        .exec(&txn)
        .await
        .map_err(fault)?;
        copies::Entity::insert(copies::ActiveModel {
            object_id: Set(attempt.object.clone()),
            node_id: Set(self.member),
            attempt_id: Set(attempt.copy.clone()),
            volume_id: Set(self.volume.clone()),
            writer_boot: Set(boot),
            state: Set(WRITING.into()),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        })
        .exec(&txn)
        .await
        .map_err(fault)?;
        txn.commit().await.map_err(fault)?;

        let directory = self.object_dir(&attempt.object)?;
        fs::create_dir(&directory).await.map_err(fault)?;
        sync_dir(&self.root).await.map_err(fault)?;
        fs::create_dir(self.work_path(&attempt.object, &attempt.copy)?)
            .await
            .map_err(fault)?;
        sync_dir(&directory).await.map_err(fault)?;
        Ok(attempt)
    }

    async fn durable(&self, attempt: &Attempt, size: i64, sha256: String) -> Result<()> {
        let txn = self.transaction().await?;
        let now = crate::db::now();
        let object = objects::Entity::update_many()
            .col_expr(objects::Column::ByteLen, Expr::value(size))
            .col_expr(objects::Column::Sha256, Expr::value(sha256))
            .col_expr(objects::Column::UpdatedAt, Expr::value(now))
            .filter(objects::Column::Id.eq(&attempt.object))
            .filter(objects::Column::WriterBoot.eq(self.node.id()))
            .filter(objects::Column::State.eq(WRITING))
            .exec(&txn)
            .await
            .map_err(fault)?;
        let copy = copies::Entity::update_many()
            .col_expr(copies::Column::State, Expr::value(DURABLE))
            .col_expr(copies::Column::UpdatedAt, Expr::value(now))
            .filter(copies::Column::ObjectId.eq(&attempt.object))
            .filter(copies::Column::NodeId.eq(self.member))
            .filter(copies::Column::AttemptId.eq(&attempt.copy))
            .filter(copies::Column::VolumeId.eq(&self.volume))
            .filter(copies::Column::WriterBoot.eq(self.node.id()))
            .filter(copies::Column::State.eq(WRITING))
            .exec(&txn)
            .await
            .map_err(fault)?;
        if object.rows_affected != 1 || copy.rows_affected != 1 {
            return Err(fault(
                "file attempt was retired before durability confirmation",
            ));
        }
        txn.commit().await.map_err(fault)
    }

    async fn retire_head(txn: &DatabaseTransaction, row: objects::Model) -> Result<()> {
        let changed = objects::Entity::update_many()
            .col_expr(objects::Column::HeadKey, Expr::value(None::<String>))
            .col_expr(objects::Column::State, Expr::value(RETIRED))
            .col_expr(objects::Column::UpdatedAt, Expr::value(crate::db::now()))
            .filter(objects::Column::Id.eq(row.id))
            .filter(objects::Column::HeadKey.eq(row.key_hash))
            .filter(objects::Column::State.eq(row.state))
            .exec(txn)
            .await
            .map_err(fault)?;
        if changed.rows_affected != 1 {
            return Err(fault("cluster storage head changed"));
        }
        Ok(())
    }

    /// Again when another server took the name, or the database gave way to
    /// another transaction, between looking and writing: then it is decided by
    /// what is there now.
    async fn publish(
        &self,
        location: &Path,
        attempt: &Attempt,
        mode: PutMode,
        legacy_import: bool,
    ) -> Result<PutResult> {
        let mut tries = 1;
        loop {
            match self
                .try_publish(location, attempt, &mode, legacy_import)
                .await
            {
                Err(error) if tries < PUBLISH_TRIES && lost_race(&error) => {
                    tokio::time::sleep(Duration::from_millis(20 * tries)).await;
                    tries += 1;
                }
                Err(error) if mode == PutMode::Create && lost_race(&error) => {
                    self.check_new_name(location).await?;
                    return Err(error);
                }
                result => return result,
            }
        }
    }

    async fn check_new_name(&self, location: &Path) -> Result<()> {
        if Self::head_row(&self.db, location)
            .await?
            .is_some_and(|row| row.state == READY)
        {
            return Err(Error::AlreadyExists {
                path: location.to_string(),
                source: "cluster storage head exists".into(),
            });
        }
        Ok(())
    }

    async fn try_publish(
        &self,
        location: &Path,
        attempt: &Attempt,
        mode: &PutMode,
        legacy_import: bool,
    ) -> Result<PutResult> {
        let txn = self.catalogue_transaction().await?;
        let copy = copies::Entity::find_by_id((attempt.object.clone(), self.member))
            .filter(copies::Column::AttemptId.eq(&attempt.copy))
            .filter(copies::Column::VolumeId.eq(&self.volume))
            .filter(copies::Column::WriterBoot.eq(self.node.id()))
            .filter(copies::Column::State.eq(DURABLE))
            .one(&txn)
            .await
            .map_err(fault)?;
        if copy.is_none() {
            return Err(fault("cluster storage attempt is no longer durable"));
        }
        self.confirmation(&txn)
            .await?
            .check(&txn, &attempt.object, Some(self.node.id()))
            .await?;
        self.replace_head(&txn, location, mode, legacy_import)
            .await?;
        let changed = objects::Entity::update_many()
            .col_expr(
                objects::Column::HeadKey,
                Expr::value(Self::key_hash(location)),
            )
            .col_expr(objects::Column::State, Expr::value(READY))
            .col_expr(objects::Column::UpdatedAt, Expr::value(crate::db::now()))
            .filter(objects::Column::Id.eq(&attempt.object))
            .filter(objects::Column::ObjectKey.eq(location.as_ref().as_bytes().to_vec()))
            .filter(objects::Column::State.eq(WRITING))
            .filter(objects::Column::WriterBoot.eq(self.node.id()))
            .exec(&txn)
            .await
            .map_err(fault)?;
        if changed.rows_affected != 1 {
            return Err(fault("cluster storage attempt lost before publication"));
        }
        txn.commit().await.map_err(fault)?;
        Ok(PutResult {
            e_tag: Some(attempt.object.clone()),
            version: Some(attempt.object.clone()),
        })
    }

    async fn write(
        &self,
        location: &Path,
        attempt: &Attempt,
        mode: PutMode,
        body: Body,
        legacy_import: bool,
    ) -> Result<PutResult> {
        let (size, digest) = self
            .install_payload(&attempt.object, &attempt.copy, body, None)
            .await?;
        self.durable(attempt, size, digest).await?;
        if mode == PutMode::Create {
            self.check_new_name(location).await?;
        }
        if let Err(error) = self.confirm_upload(&attempt.object).await {
            if mode == PutMode::Create {
                self.check_new_name(location).await?;
            }
            return Err(error);
        }
        self.publish(location, attempt, mode, legacy_import).await
    }

    async fn install_payload(
        &self,
        object: &str,
        attempt: &str,
        mut body: Body,
        expected: Option<(u64, &str)>,
    ) -> Result<(i64, String)> {
        let work = self.work_path(object, attempt)?;
        let temporary = work.join("payload");
        let mut file = fs::File::create_new(&temporary).await.map_err(fault)?;
        let mut digest = Sha256::new();
        let mut size = 0i64;
        while let Some(bytes) = body.next().await {
            let bytes = bytes?;
            size = size
                .checked_add(bytes.len() as i64)
                .ok_or_else(|| fault("object size overflow"))?;
            if expected.is_some_and(|(length, _)| size as u64 > length) {
                return Err(fault("file stream exceeds catalogue length"));
            }
            #[cfg(test)]
            if self.fail_writes.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(fault(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "injected full disk",
                )));
            }
            file.write_all(&bytes).await.map_err(fault)?;
            digest.update(&bytes);
        }
        let digest = hex::encode(digest.finalize());
        if expected.is_some_and(|(length, hash)| size as u64 != length || digest != hash) {
            return Err(fault("file length or digest differs from catalogue"));
        }
        file.sync_all().await.map_err(fault)?;
        drop(file);
        if !self.node.held() {
            return Err(fault("cluster node lease expired before file installation"));
        }
        install_file(&temporary, &self.copy_path(object, attempt)?)
            .await
            .map_err(fault)?;
        remove_work(&work).await.map_err(fault)?;
        Ok((size, digest))
    }

    pub(super) async fn read_on(
        &self,
        db: &impl ConnectionTrait,
        location: &Path,
        options: GetOptions,
    ) -> Result<GetResult> {
        self.read_catalogue(db, location, options, None).await
    }

    pub(super) async fn header(
        &self,
        db: Option<&impl ConnectionTrait>,
        location: &Path,
        length: usize,
    ) -> Result<Option<Bytes>> {
        let length = Some(length as u64);
        let result = match db {
            Some(db) => {
                self.read_catalogue(db, location, GetOptions::default(), length)
                    .await
            }
            None => {
                self.read_catalogue(&self.db, location, GetOptions::default(), length)
                    .await
            }
        };
        match result {
            Ok(result) if result.range.is_empty() => Ok(Some(Bytes::new())),
            Ok(result) => result.bytes().await.map(Some),
            Err(Error::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn read_catalogue(
        &self,
        db: &impl ConnectionTrait,
        location: &Path,
        options: GetOptions,
        prefix: Option<u64>,
    ) -> Result<GetResult> {
        let legacy = self.legacy.pending();
        let mut row = Self::head_row(db, location).await?;
        if legacy && row.is_none() {
            let old = self.legacy_read(location, options.clone(), prefix).await;
            if self.legacy.pending() {
                if let Some(result) = old? {
                    return Ok(result);
                }
            } else {
                row = Self::head_row(db, location).await?;
            }
        }
        let row = row
            .filter(|row| {
                row.state == READY && options.version.as_ref().is_none_or(|v| v == &row.id)
            })
            .ok_or_else(|| Error::NotFound {
                path: location.to_string(),
                source: "cluster storage head not found".into(),
            })?;
        let size = row
            .byte_len
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| fault("invalid size of published object"))?;
        let meta = ObjectMeta {
            location: location.clone(),
            last_modified: chrono::DateTime::from_timestamp_millis(row.updated_at)
                .ok_or_else(|| fault("invalid cluster file audit timestamp"))?,
            size,
            e_tag: Some(row.id.clone()),
            version: Some(row.id.clone()),
        };
        options.check_preconditions(&meta)?;
        let range = options
            .range
            .map(|value| value.as_range(size))
            .transpose()
            .map_err(fault)?
            .unwrap_or(0..size.min(prefix.unwrap_or(size)));
        let copies = copies::Entity::find()
            .filter(copies::Column::ObjectId.eq(&row.id))
            .filter(copies::Column::State.eq(DURABLE))
            .all(db)
            .await
            .map_err(fault)?;
        let result = |payload| GetResult {
            payload,
            meta: meta.clone(),
            range: range.clone(),
            attributes: Attributes::default(),
        };
        let local_volume = self.verify_volume().await.is_ok();
        for copy in &copies {
            if local_volume && copy.node_id == self.member && copy.volume_id == self.volume {
                let path = self.copy_path(&row.id, &copy.attempt_id)?;
                if let Ok(file) = fs::File::open(&path).await
                    && file
                        .metadata()
                        .await
                        .is_ok_and(|metadata| metadata.len() == size)
                {
                    return Ok(result(GetResultPayload::File(file.into_std().await, path)));
                }
            }
        }
        if let Some(peers) = &self.peers {
            let remote = copies
                .into_iter()
                .filter(|copy| copy.node_id != self.member);
            let requested = if options.head { 0..0 } else { range.clone() };
            if let Some(body) = replication::read_remote(peers.clone(), remote, requested).await {
                return Ok(result(GetResultPayload::Stream(body)));
            }
        }
        Err(fault("published cluster file has no available copy"))
    }

    pub(crate) async fn collect(&self) -> Result<()> {
        if !self.node.may_reclaim() {
            return Ok(());
        }
        let _gate = if self.db.get_database_backend() == sea_orm::DbBackend::Postgres {
            let Some(gate) = crate::backup::collection_guard(&self.db)
                .await
                .map_err(fault)?
            else {
                return Ok(());
            };
            Some(gate)
        } else {
            None
        };
        let mut after = String::new();
        loop {
            let batch = objects::Entity::find()
                .filter(objects::Column::State.is_in([WRITING, RETIRED]))
                .filter(objects::Column::Id.gt(&after))
                .order_by_asc(objects::Column::Id)
                .limit(100)
                .all(&self.db)
                .await
                .map_err(fault)?;
            if batch.is_empty() {
                break;
            }
            for row in batch {
                after.clone_from(&row.id);
                self.collect_object(&row.id).await?;
            }
        }
        self.scan_orphans().await
    }

    async fn collect_object(&self, id: &str) -> Result<()> {
        let txn = self.transaction().await?;
        if !self.node.may_reclaim() {
            return Ok(());
        }
        let Some(row) = objects::Entity::find_by_id(id)
            .one(&txn)
            .await
            .map_err(fault)?
        else {
            return Ok(());
        };
        if row.state == WRITING {
            let live = if row.writer_boot == self.node.id() {
                self.in_progress
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(id)
            } else {
                leases::Entity::find_by_id(format!("node.{}", row.writer_boot))
                    .one(&txn)
                    .await
                    .map_err(fault)?
                    .is_some()
            };
            if live {
                return Ok(());
            }
            let changed = objects::Entity::update_many()
                .col_expr(objects::Column::State, Expr::value(RETIRED))
                .col_expr(objects::Column::UpdatedAt, Expr::value(crate::db::now()))
                .filter(objects::Column::Id.eq(id))
                .filter(objects::Column::State.eq(WRITING))
                .filter(objects::Column::WriterBoot.eq(row.writer_boot))
                .exec(&txn)
                .await
                .map_err(fault)?;
            if changed.rows_affected != 1 {
                return Ok(());
            }
        } else if row.state != RETIRED {
            return Ok(());
        }
        let copy = copies::Entity::find_by_id((id.to_owned(), self.member))
            .filter(copies::Column::VolumeId.eq(&self.volume))
            .one(&txn)
            .await
            .map_err(fault)?;
        if let Some(copy) = &copy {
            copies::Entity::update_many()
                .col_expr(copies::Column::State, Expr::value(RETIRING))
                .col_expr(copies::Column::UpdatedAt, Expr::value(crate::db::now()))
                .filter(copies::Column::AttemptId.eq(&copy.attempt_id))
                .exec(&txn)
                .await
                .map_err(fault)?;
        }
        txn.commit().await.map_err(fault)?;

        if let Some(copy) = copy {
            if !self.node.may_reclaim() {
                return Ok(());
            }
            self.unlink(id, &copy.attempt_id).await?;
            let txn = self.transaction().await?;
            copies::Entity::delete_many()
                .filter(copies::Column::AttemptId.eq(copy.attempt_id))
                .filter(copies::Column::State.eq(RETIRING))
                .exec(&txn)
                .await
                .map_err(fault)?;
            txn.commit().await.map_err(fault)?;
        }

        let txn = self.transaction().await?;
        if copies::Entity::find()
            .filter(copies::Column::ObjectId.eq(id))
            .one(&txn)
            .await
            .map_err(fault)?
            .is_none()
        {
            objects::Entity::delete_many()
                .filter(objects::Column::Id.eq(id))
                .filter(objects::Column::State.eq(RETIRED))
                .exec(&txn)
                .await
                .map_err(fault)?;
        }
        txn.commit().await.map_err(fault)
    }

    async fn unlink(&self, object: &str, copy: &str) -> Result<()> {
        remove_file(&self.copy_path(object, copy)?)
            .await
            .map_err(fault)?;
        remove_work(&self.work_path(object, copy)?)
            .await
            .map_err(fault)?;
        let directory = self.object_dir(object)?;
        match sync_dir(&directory).await {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(fault(error)),
        }
        match fs::remove_dir(&directory).await {
            Ok(()) => sync_dir(&self.root).await.map_err(fault)?,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                ) => {}
            Err(error) => return Err(fault(error)),
        }
        Ok(())
    }

    async fn scan_orphans(&self) -> Result<()> {
        let mut directories = fs::read_dir(&self.root).await.map_err(fault)?;
        while let Some(dir) = directories.next_entry().await.map_err(fault)? {
            let name = dir.file_name();
            let Some(object) = name.to_str().filter(|id| valid_id(id)) else {
                continue;
            };
            if !dir.file_type().await.map_err(fault)?.is_dir() {
                continue;
            }
            let mut entries = match fs::read_dir(dir.path()).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(fault(error)),
            };
            while let Some(entry) = entries.next_entry().await.map_err(fault)? {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let attempt = name.strip_suffix(".writing").unwrap_or(name);
                if !valid_id(attempt) {
                    continue;
                }
                let txn = self.transaction().await?;
                if !self.node.may_reclaim() {
                    return Ok(());
                }
                let copy = copies::Entity::find()
                    .filter(copies::Column::ObjectId.eq(object))
                    .filter(copies::Column::AttemptId.eq(attempt))
                    .one(&txn)
                    .await
                    .map_err(fault)?;
                txn.commit().await.map_err(fault)?;
                if copy.is_none() && self.node.may_reclaim() {
                    self.unlink(object, attempt).await?;
                }
            }
        }
        Ok(())
    }
}

async fn remove_file(path: &FsPath) -> io::Result<()> {
    match fs::remove_file(path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

async fn remove_work(path: &FsPath) -> io::Result<()> {
    match fs::remove_dir_all(path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[derive(Debug)]
struct Upload {
    store: ClusterStore,
    location: Path,
    attempt: Option<Attempt>,
    work: PathBuf,
    parts: usize,
}

impl Upload {
    fn take(&mut self) -> Result<Attempt> {
        self.attempt
            .take()
            .ok_or_else(|| fault("multipart upload has ended"))
    }
}

#[async_trait::async_trait]
impl MultipartUpload for Upload {
    fn put_part(&mut self, data: PutPayload) -> UploadPart {
        if self.attempt.is_none() {
            return Box::pin(async { Err(fault("multipart upload has ended")) });
        }
        let path = self.work.join(format!("part-{}", self.parts));
        let finished = path.with_extension("complete");
        self.parts += 1;
        Box::pin(async move {
            let mut file = fs::File::create_new(&path).await.map_err(fault)?;
            for bytes in data {
                file.write_all(&bytes).await.map_err(fault)?;
            }
            file.flush().await.map_err(fault)?;
            drop(file);
            fs::rename(path, finished).await.map_err(fault)?;
            Ok(())
        })
    }

    async fn complete(&mut self) -> Result<PutResult> {
        let attempt = self.take()?;
        let work = self.work.clone();
        // A part is visible here only after its writer has closed the complete file.
        let files = stream::iter(
            (0..self.parts).map(move |index| work.join(format!("part-{index}.complete"))),
        );
        let body = futures::TryStreamExt::try_flatten(files.then(|path| async move {
            let file = fs::File::open(path).await.map_err(fault)?;
            Ok::<_, Error>(stream::try_unfold(file, |mut file| async move {
                let mut buffer = vec![0; 64 * 1024];
                let count = file.read(&mut buffer).await.map_err(fault)?;
                buffer.truncate(count);
                Ok((count != 0).then(|| (Bytes::from(buffer), file)))
            }))
        }))
        .boxed();
        self.store
            .write(&self.location, &attempt, PutMode::Overwrite, body, false)
            .await
    }

    async fn abort(&mut self) -> Result<()> {
        self.attempt.take();
        Ok(())
    }
}

#[async_trait::async_trait]
impl ObjectStore for ClusterStore {
    async fn put_opts(
        &self,
        location: &Path,
        data: PutPayload,
        opts: PutOptions,
    ) -> Result<PutResult> {
        if matches!(opts.mode, PutMode::Update(_)) {
            return Err(unsupported());
        }
        self.require_upload_space().await?;
        let attempt = self.begin(location).await?;
        self.write(
            location,
            &attempt,
            opts.mode,
            stream::iter(data.into_iter().map(Ok)).boxed(),
            false,
        )
        .await
    }

    async fn put_multipart_opts(
        &self,
        location: &Path,
        _: PutMultipartOptions,
    ) -> Result<Box<dyn MultipartUpload>> {
        self.require_upload_space().await?;
        let attempt = self.begin(location).await?;
        let work = self.work_path(&attempt.object, &attempt.copy)?;
        Ok(Box::new(Upload {
            store: self.clone(),
            location: location.clone(),
            attempt: Some(attempt),
            work,
            parts: 0,
        }))
    }

    async fn get_opts(&self, location: &Path, options: GetOptions) -> Result<GetResult> {
        self.read_on(&self.db, location, options).await
    }

    async fn delete(&self, location: &Path) -> Result<()> {
        self.delete_head(location).await
    }

    fn list(&self, _: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
        stream::once(async { Err(unsupported()) }).boxed()
    }

    async fn list_with_delimiter(&self, _: Option<&Path>) -> Result<ListResult> {
        Err(unsupported())
    }

    async fn copy(&self, _: &Path, _: &Path) -> Result<()> {
        Err(unsupported())
    }

    async fn copy_if_not_exists(&self, _: &Path, _: &Path) -> Result<()> {
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests;
