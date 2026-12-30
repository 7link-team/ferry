//! Node-driven backups. Only the node launches PostgreSQL tools. Until the
//! node reports the dump finished, this process owns the exported snapshot.
mod storage;

use crate::{
    artifact_store::cluster::{
        LEGACY_IMPORT_MARKER, LEGACY_STORAGE_PREFIXES, install_file, sync_dir, valid_id,
        verify_catalogue_volume,
    },
    entities::{cluster_info, cluster_nodes, file_copies, file_objects, locks, variables},
    vault::Vault,
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    AccessMode, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend,
    EntityTrait, IntoActiveModel, IsolationLevel, QueryFilter, QueryOrder, Statement,
    TransactionTrait,
    sea_query::{Expr, ExprTrait},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::Path,
    time::Duration,
};
use storage::{Repository, transfer_local, write_new};
use tokio::{fs, time};

const FORMAT: u32 = 1;
const KEEP: usize = 7;
const HOLD: &str = "backup.file-collection";
const HOLD_MS: i64 = 30_000;
const BARRIER: i64 = 0x6665_7272_7962_616b;
const MANIFEST: &str = "manifest.json";
const DUMP: &str = "database.dump";

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn hex_id(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Digest {
    bytes: u64,
    sha256: String,
}

impl Digest {
    fn verify(&self, bytes: u64, hash: Sha256) -> Result<()> {
        ensure!(
            self.bytes == bytes && self.sha256 == hex::encode(hash.finalize()),
            "backup payload checksum or length mismatch"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Object {
    id: String,
    digest: Digest,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    format: u32,
    id: String,
    version: String,
    schema: Vec<String>,
    postgres_version: i32,
    cluster_id: String,
    created_at: i64,
    database_bytes: u64,
    database_disk_bytes: u64,
    database_sha256: String,
    objects_bytes: u64,
    objects: Vec<Object>,
    key_ids: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    manifest: Manifest,
    sha256: String,
}

impl Manifest {
    pub(crate) fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "format": self.format,
            "id": self.id,
            "version": self.version,
            "schema": self.schema,
            "postgres_version": self.postgres_version,
            "cluster_id": self.cluster_id,
            "created_at": self.created_at,
            "database_bytes": self.database_bytes,
            "database_disk_bytes": self.database_disk_bytes,
            "objects_bytes": self.objects_bytes,
            "key_ids": self.key_ids,
        })
    }

    fn read(bytes: &[u8], id: &str) -> Result<Self> {
        let envelope: Envelope =
            serde_json::from_slice(bytes).context("invalid backup manifest")?;
        ensure!(
            envelope.sha256 == sha(&serde_json::to_vec(&envelope.manifest)?),
            "backup manifest checksum mismatch"
        );
        let manifest = envelope.manifest;
        ensure!(
            manifest.format == FORMAT && manifest.id == id && valid_id(id),
            "unsupported backup format or ID"
        );
        ensure!(
            uuid::Uuid::parse_str(&manifest.cluster_id).is_ok(),
            "invalid backup cluster ID"
        );
        ensure!(
            manifest.created_at > 0
                && !manifest.schema.is_empty()
                && manifest.database_bytes > 0
                && manifest.database_disk_bytes > 0
                && hex_id(&manifest.database_sha256, 64),
            "invalid backup database descriptor"
        );
        ensure!(
            !manifest.key_ids.is_empty() && manifest.key_ids.iter().all(|id| hex_id(id, 64)),
            "invalid recovery key list"
        );
        let mut ids = BTreeSet::new();
        let mut hashes = BTreeMap::new();
        let mut bytes = 0_u64;
        for object in &manifest.objects {
            ensure!(
                valid_id(&object.id) && hex_id(&object.digest.sha256, 64) && ids.insert(&object.id),
                "invalid backup object descriptor"
            );
            let size = hashes
                .entry(&object.digest.sha256)
                .or_insert(object.digest.bytes);
            ensure!(
                *size == object.digest.bytes,
                "backup object digest has inconsistent lengths"
            );
            bytes = bytes
                .checked_add(object.digest.bytes)
                .context("backup object length overflow")?;
        }
        ensure!(
            bytes == manifest.objects_bytes,
            "backup objects length mismatch"
        );
        Ok(manifest)
    }

    fn database(&self) -> Digest {
        Digest {
            bytes: self.database_bytes,
            sha256: self.database_sha256.clone(),
        }
    }

    fn object_key(&self, object: &Object) -> String {
        format!("objects/{}/{}", self.cluster_id, object.digest.sha256)
    }

    fn check_keys(&self, vault: &Vault) -> Result<()> {
        let available = vault.key_ids();
        ensure!(
            self.key_ids.iter().all(|id| available.contains(id)),
            "recovery file is missing a required Vault key"
        );
        Ok(())
    }
}

async fn query(db: &impl ConnectionTrait, sql: impl Into<String>) -> Result<sea_orm::QueryResult> {
    Ok(db
        .query_one_raw(Statement::from_string(DbBackend::Postgres, sql))
        .await?
        .context("backup database query returned no rows")?)
}

fn postgres(db: &DatabaseConnection) -> Result<()> {
    ensure!(
        db.get_database_backend() == DbBackend::Postgres,
        "cluster backup requires PostgreSQL"
    );
    Ok(())
}

pub(crate) fn vault(data: &Path) -> Result<Vault> {
    let keys = crate::vault::KeySources::read()?;
    ensure!(
        keys.current().is_some(),
        "backup needs the configured cluster Vault key"
    );
    Vault::open_with(data, true, keys)
}

/// The shared transaction lock lives across filesystem deletion. The exclusive
/// lock used to install the hold therefore waits for in-flight collectors.
pub(crate) async fn collection_guard(
    db: &DatabaseConnection,
) -> Result<Option<DatabaseTransaction>> {
    let tx = db.begin().await?;
    let locked: bool = query(
        &tx,
        format!("SELECT pg_try_advisory_xact_lock_shared({BARRIER}) AS locked"),
    )
    .await?
    .try_get("", "locked")?;
    if !locked
        || locks::Entity::find_by_id(HOLD)
            .filter(
                Expr::col(locks::Column::ExpiresAt).gte(crate::db::now_expr(DbBackend::Postgres)),
            )
            .one(&tx)
            .await?
            .is_some()
    {
        return Ok(None);
    }
    Ok(Some(tx))
}

async fn acquire(db: &DatabaseConnection, owner: &str) -> Result<()> {
    let tx = db.begin().await?;
    query(&tx, format!("SELECT pg_advisory_xact_lock({BARRIER})")).await?;
    ensure!(
        crate::lock::acquire_live(&tx, HOLD, owner, HOLD_MS).await?,
        "another backup holds the file collector"
    );
    tx.commit().await?;
    Ok(())
}

async fn renew(db: &impl ConnectionTrait, owner: &str) -> Result<()> {
    ensure!(
        crate::lock::renew_live(db, HOLD, owner, HOLD_MS).await? == 1,
        "backup lost its file collection hold"
    );
    Ok(())
}

async fn keep_held(db: &DatabaseConnection, owner: &str) -> Result<()> {
    loop {
        time::sleep(Duration::from_secs(5)).await;
        time::timeout(Duration::from_secs(5), renew(db, owner)).await??;
    }
}

async fn schema(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    db.query_all_raw(Statement::from_string(
        DbBackend::Postgres,
        "SELECT version FROM seaql_migrations ORDER BY version",
    ))
    .await?
    .iter()
    .map(|row| Ok(row.try_get("", "version")?))
    .collect()
}

async fn catalogue(db: &impl ConnectionTrait) -> Result<Vec<Object>> {
    file_objects::Entity::find()
        .filter(file_objects::Column::State.eq("ready"))
        .filter(file_objects::Column::HeadKey.is_not_null())
        .order_by_asc(file_objects::Column::Id)
        .all(db)
        .await?
        .into_iter()
        .map(|row| {
            let bytes = u64::try_from(row.byte_len.context("published object has no size")?)?;
            let sha256 = row.sha256.context("published object has no checksum")?;
            ensure!(
                valid_id(&row.id) && hex_id(&sha256, 64),
                "invalid object in file catalogue"
            );
            Ok(Object {
                id: row.id,
                digest: Digest { bytes, sha256 },
            })
        })
        .collect()
}

async fn cluster(db: &impl ConnectionTrait) -> Result<cluster_info::Model> {
    cluster_info::Entity::find_by_id(1)
        .one(db)
        .await?
        .context("missing cluster identity")
}

/// Budget all writes together if two bind mounts live on the same filesystem.
fn space(paths: &[(&Path, u64)]) -> Result<()> {
    let mut filesystems = BTreeMap::<_, (u64, u64)>::new();
    for &(path, bytes) in paths {
        let mut ancestor = path;
        let metadata = loop {
            match std::fs::metadata(ancestor) {
                Ok(metadata) => break metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    ancestor = ancestor
                        .parent()
                        .context("backup path has no existing ancestor")?;
                }
                Err(error) => return Err(error.into()),
            }
        };
        #[cfg(unix)]
        let device = {
            use std::os::unix::fs::MetadataExt;
            metadata.dev()
        };
        #[cfg(not(unix))]
        let device = {
            let _ = metadata;
            ancestor
                .components()
                .next()
                .context("missing backup drive")?
        };
        let available = fs2::available_space(ancestor)?;
        let budget = filesystems.entry(device).or_insert((0, available));
        budget.0 = budget
            .0
            .checked_add(bytes)
            .context("backup disk budget overflow")?;
        budget.1 = std::cmp::Ord::min(budget.1, available);
        ensure!(
            budget.0 <= budget.1,
            "insufficient backup space on {} (need {}, have {})",
            ancestor.display(),
            budget.0,
            budget.1
        );
    }
    Ok(())
}

pub(crate) async fn create(
    db: &DatabaseConnection,
    data: &Path,
    vault: &Vault,
    target: &str,
    credentials: Option<&Path>,
    control: &Path,
    requested_id: Option<String>,
) -> Result<Manifest> {
    postgres(db)?;
    crate::schema::verify(db).await?;
    let repository = Repository::open(target, credentials)?;
    ensure!(
        control.is_absolute() && fs::metadata(control).await?.is_dir(),
        "backup control directory is invalid"
    );
    for name in [
        DUMP,
        "dump.done",
        "snapshot.json",
        "payloads.done",
        "publish.ready",
    ] {
        ensure!(
            !fs::try_exists(control.join(name)).await?,
            "backup control directory is not fresh"
        );
    }
    let upgrade = requested_id.is_some();
    let id = requested_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    ensure!(hex_id(&id, 32), "invalid backup ID");
    let manifest_key = format!("{id}/{MANIFEST}");
    if upgrade && repository.exists(&manifest_key).await? {
        let manifest = Manifest::read(&repository.manifest(&manifest_key).await?, &id)?;
        ensure!(
            cluster(db).await?.cluster_id == manifest.cluster_id,
            "backup cluster mismatch"
        );
        verify_version(&manifest)?;
        manifest.check_keys(vault)?;
        return Ok(manifest);
    }
    acquire(db, &id).await?;
    let snapshot = async {
        // A terminated backup may leave its dump without publishing the manifest.
        if upgrade && matches!(&repository, Repository::Local(_)) {
            repository.remove(&format!("{id}/{DUMP}")).await?;
        }
        prepare(db, data, vault, &repository, control, &id).await
    };
    let prepared = tokio::select! {
        outcome = snapshot => outcome,
        error = keep_held(db, &id) => Err(error.expect_err("renewal loop returned")),
    };
    // Keep collectors blocked while the final publication runs. Renewing in
    // this transaction also rejects a lease that lapsed after the last check.
    let result = async {
        let (manifest, bytes) = prepared?;
        renew(db, &id).await?;
        let tx = db.begin().await?;
        query(&tx, format!("SELECT pg_advisory_xact_lock({BARRIER})")).await?;
        renew(&tx, &id).await?;
        time::timeout(
            Duration::from_secs(10),
            repository.publish(&format!("{id}/{MANIFEST}"), bytes),
        )
        .await??;
        tx.commit().await?;
        let retention = tokio::select! {
            outcome = async {
                repository.clear_upload_journal(&manifest).await?;
                expire(&repository, &manifest).await
            } => outcome,
            error = keep_held(db, &id) => error,
        };
        if let Err(error) = retention {
            tracing::warn!(%error, "backup retention failed");
        }
        Ok(manifest)
    }
    .await;
    if let Err(error) = crate::lock::release(db, HOLD, &id).await {
        tracing::warn!(%error, "backup hold release failed");
    }
    result
}

pub(crate) async fn publish_upgrade_record(
    target: &str,
    credentials: Option<&Path>,
    id: &str,
    record: &Path,
) -> Result<()> {
    ensure!(hex_id(id, 32), "invalid upgrade operation ID");
    let repository = Repository::open(target, credentials)?;
    let key = format!("upgrade/{id}.json");
    let bytes = fs::read(record).await?;
    if !repository.exists(&key).await? {
        repository.publish(&key, bytes.clone()).await?;
    }
    ensure!(
        repository.manifest(&key).await?.as_ref() == bytes.as_slice(),
        "upgrade recovery record differs from the published record"
    );
    Ok(())
}

async fn verify_legacy_import(
    snapshot: &DatabaseTransaction,
    data: &Path,
    root: &Path,
    marker: &str,
    member: i64,
    volume: &str,
) -> Result<()> {
    let local_member = std::env::var_os("FERRY_CLUSTER_MEMBER");
    if let Some(local_member) = &local_member {
        ensure!(
            local_member.to_str().and_then(|id| id.parse::<i64>().ok()) == Some(member),
            "backup file volume belongs to a different member than the protected primary"
        );
    }
    let imported = root.join(LEGACY_IMPORT_MARKER);
    match fs::read_to_string(&imported).await {
        Ok(identity) => {
            ensure!(
                identity == marker,
                "file catalogue import marker belongs to another volume"
            );
            return Ok(());
        }
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(error)
                .with_context(|| format!("read legacy import marker {}", imported.display()));
        }
        Err(_) => {}
    }

    // Only the protected primary selected by the Runner may use an activated
    // joined volume that never held a legacy store.
    ensure!(
        local_member.is_some(),
        "missing legacy import marker {} for backup file volume",
        imported.display()
    );
    let joined = cluster_nodes::Entity::find_by_id(member)
        .filter(cluster_nodes::Column::State.eq("active"))
        .filter(cluster_nodes::Column::Role.eq("server"))
        .one(snapshot)
        .await?
        .is_some();
    ensure!(
        joined
            && crate::members::file_activation(snapshot, member)
                .await?
                .working(),
        "missing legacy import marker {} for member without an active joined file store",
        imported.display()
    );
    for path in
        std::iter::once(imported).chain(LEGACY_STORAGE_PREFIXES.map(|prefix| data.join(prefix)))
    {
        match fs::symlink_metadata(&path).await {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
            Ok(_) => anyhow::bail!(
                "legacy storage entry {} requires a completed import",
                path.display()
            ),
        }
    }
    verify_catalogue_volume(snapshot, member, volume).await
}

async fn prepare(
    db: &DatabaseConnection,
    data: &Path,
    vault: &Vault,
    repository: &Repository,
    control: &Path,
    id: &str,
) -> Result<(Manifest, Vec<u8>)> {
    let snapshot = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;
    let row = query(&snapshot, "SELECT pg_export_snapshot() AS snapshot, pg_database_size(current_database()) AS disk_bytes, current_setting('server_version_num')::int AS postgres_version, CAST(FLOOR(EXTRACT(EPOCH FROM transaction_timestamp()) * 1000) AS BIGINT) AS created_at, pg_is_in_recovery() AS standby").await?;
    ensure!(
        !row.try_get::<bool>("", "standby")?,
        "backup must run on the primary database machine"
    );
    let cluster = cluster(&snapshot).await?;
    ensure!(
        uuid::Uuid::parse_str(&cluster.cluster_id).is_ok(),
        "invalid cluster identity"
    );
    let root = data.join("cluster-files");
    let volume_marker = root.join("volume");
    let marker = fs::read_to_string(&volume_marker)
        .await
        .with_context(|| format!("read backup file volume marker {}", volume_marker.display()))?;
    let prefix = format!("{}/", cluster.cluster_id);
    let (member, volume) = marker
        .strip_prefix(&prefix)
        .and_then(|id| id.split_once('/'))
        .filter(|(_, id)| valid_id(id))
        .context("backup file volume identity mismatch")?;
    let member: i64 = member
        .parse()
        .context("invalid backup file volume member")?;
    verify_legacy_import(&snapshot, data, &root, &marker, member, volume).await?;
    let objects = catalogue(&snapshot).await?;
    let copies: BTreeMap<_, _> = file_copies::Entity::find()
        .filter(file_copies::Column::NodeId.eq(member))
        .filter(file_copies::Column::State.eq("durable"))
        .filter(file_copies::Column::VolumeId.eq(volume))
        .all(&snapshot)
        .await?
        .into_iter()
        .map(|row| (row.object_id, row.attempt_id))
        .collect();
    let objects_bytes = objects
        .iter()
        .try_fold(0_u64, |total, object| {
            total.checked_add(object.digest.bytes)
        })
        .context("backup object length overflow")?;
    let database_disk_bytes = u64::try_from(row.try_get::<i64>("", "disk_bytes")?)?;
    let dump_budget = database_disk_bytes
        .saturating_mul(2)
        .saturating_add(4 * 1024 * 1024);
    repository
        .preflight(control, dump_budget, &cluster.cluster_id)
        .await?;
    let mut manifest = Manifest {
        format: FORMAT,
        id: id.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        schema: schema(&snapshot).await?,
        postgres_version: row.try_get("", "postgres_version")?,
        cluster_id: cluster.cluster_id,
        created_at: row.try_get("", "created_at")?,
        database_bytes: 0,
        database_disk_bytes,
        database_sha256: String::new(),
        objects_bytes,
        objects,
        key_ids: vault.key_ids(),
    };
    let mut checked = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let mut missing_bytes = 0_u64;
    for object in &manifest.objects {
        let attempt = copies
            .get(&object.id)
            .filter(|attempt| valid_id(attempt))
            .context("snapshot has an object without a durable local copy")?;
        let file = root.join(&object.id).join(attempt);
        ensure!(
            fs::metadata(&file)
                .await
                .with_context(|| format!("inspect local backup payload {}", file.display()))?
                .len()
                == object.digest.bytes,
            "local object size differs from the catalogue"
        );
        let key = manifest.object_key(object);
        if checked.insert(key.clone()) && !repository.exists(&key).await? {
            missing_bytes = missing_bytes
                .checked_add(object.digest.bytes)
                .context("backup object length overflow")?;
            missing.insert(key);
        }
    }
    if let Repository::Local(directory) = repository {
        let target_budget = dump_budget
            .saturating_add(missing_bytes)
            .saturating_add(serde_json::to_vec(&manifest)?.len() as u64 + 4096);
        space(&[(control, dump_budget), (directory, target_budget)])?;
    }
    write_new(
        &control.join("snapshot.json"),
        &serde_json::to_vec(&serde_json::json!({
            "snapshot": row.try_get::<String>("", "snapshot")?,
            "dump_bytes": dump_budget,
            "objects_bytes": missing_bytes,
        }))?,
    )
    .await?;
    while !fs::try_exists(control.join("dump.done")).await? {
        time::sleep(Duration::from_millis(150)).await;
    }
    snapshot.commit().await?;
    let mut verified = BTreeSet::new();
    for object in &manifest.objects {
        let key = manifest.object_key(object);
        if verified.insert(key.clone()) {
            if missing.contains(&key) {
                let file = root.join(&object.id).join(&copies[&object.id]);
                repository
                    .upload(&manifest, &key, &file, &object.digest)
                    .await?;
            } else {
                repository.verify(&key, &object.digest, None).await?;
            }
        }
    }
    let dump = control.join(DUMP);
    let digest = transfer_local(&dump, None, None).await?;
    ensure!(
        digest.bytes > 0 && digest.bytes <= dump_budget,
        "backup dump is empty or exceeds the disk budget"
    );
    repository
        .upload(&manifest, &format!("{id}/{DUMP}"), &dump, &digest)
        .await?;
    manifest.database_bytes = digest.bytes;
    manifest.database_sha256 = digest.sha256;
    let envelope = Envelope {
        sha256: sha(&serde_json::to_vec(&manifest)?),
        manifest,
    };
    let bytes = serde_json::to_vec(&envelope)?;
    write_new(&control.join("payloads.done"), b"").await?;
    while !fs::try_exists(control.join("publish.ready")).await? {
        time::sleep(Duration::from_millis(150)).await;
    }
    Ok((envelope.manifest, bytes))
}

async fn expire(repository: &Repository, newest: &Manifest) -> Result<()> {
    let mut manifests = repository.cluster_manifests(&newest.cluster_id).await?;
    manifests.sort_unstable_by(|a, b| {
        (b.id == newest.id, b.created_at, &b.id).cmp(&(a.id == newest.id, a.created_at, &a.id))
    });
    let retained: BTreeSet<_> = manifests
        .iter()
        .take(KEEP)
        .flat_map(|manifest| {
            manifest
                .objects
                .iter()
                .map(|object| manifest.object_key(object))
        })
        .collect();
    let mut retired = BTreeSet::new();
    for manifest in manifests.iter().skip(KEEP) {
        repository
            .remove(&format!("{}/{MANIFEST}", manifest.id))
            .await?;
        repository
            .remove(&format!("{}/{DUMP}", manifest.id))
            .await?;
        retired.extend(
            manifest
                .objects
                .iter()
                .map(|object| manifest.object_key(object)),
        );
    }
    for key in retired.difference(&retained) {
        repository.remove(key).await?;
    }
    Ok(())
}

async fn open(
    source: &str,
    credentials: Option<&Path>,
) -> Result<(Repository, Manifest, bytes::Bytes)> {
    let (root, id) = if source.starts_with("s3://") {
        source.trim_end_matches('/').rsplit_once('/')
    } else {
        let path = Path::new(source);
        path.parent()
            .and_then(Path::to_str)
            .zip(path.file_name().and_then(|id| id.to_str()))
    }
    .context("backup source must name a published backup")?;
    ensure!(valid_id(id), "invalid backup ID");
    let repository = Repository::open(root, credentials)?;
    let bytes = repository
        .manifest(&format!("{id}/{MANIFEST}"))
        .await
        .context("backup has no published manifest")?;
    let manifest = Manifest::read(&bytes, id)?;
    Ok((repository, manifest, bytes))
}

fn verify_version(manifest: &Manifest) -> Result<()> {
    ensure!(
        manifest.version == env!("CARGO_PKG_VERSION"),
        "backup needs Ferry {}",
        manifest.version
    );
    Ok(())
}

pub(crate) async fn verify(
    source: &str,
    credentials: Option<&Path>,
    control: Option<&Path>,
    stage: bool,
    vault: Option<&Vault>,
    database: Option<&DatabaseConnection>,
) -> Result<Manifest> {
    let (repository, manifest, bytes) = open(source, credentials).await?;
    if vault.is_some() || database.is_some() || control.is_some() {
        verify_version(&manifest)?;
    }
    if let Some(vault) = vault {
        manifest.check_keys(vault)?;
    }
    if let Some(db) = database {
        verify_database(
            db,
            &manifest,
            vault.context("checking the database requires Vault keys")?,
        )
        .await?;
    }
    let staged = if stage {
        Some(
            control
                .context("staging requires a control directory")?
                .join("backup"),
        )
    } else {
        None
    };
    if let Some(control) = control {
        let required = if stage {
            manifest
                .database_bytes
                .saturating_add(manifest.objects_bytes)
                .saturating_add(bytes.len() as u64)
        } else {
            manifest.database_bytes
        };
        space(&[(control, required)])?;
    }
    let dump_key = format!("{}/{DUMP}", manifest.id);
    let dump = control.map(|path| path.join(DUMP));
    repository
        .verify(&dump_key, &manifest.database(), dump.as_deref())
        .await?;
    if let (Some(directory), Some(dump)) = (&staged, &dump) {
        let stage_dump = directory.join(&dump_key);
        fs::create_dir_all(stage_dump.parent().context("backup staging directory")?).await?;
        fs::hard_link(dump, &stage_dump).await?;
        sync_dir(stage_dump.parent().context("backup staging directory")?).await?;
    }
    let mut checked = BTreeSet::new();
    for object in &manifest.objects {
        let key = manifest.object_key(object);
        if checked.insert(key.clone()) {
            let output = staged.as_ref().map(|directory| directory.join(&key));
            repository
                .verify(&key, &object.digest, output.as_deref())
                .await?;
        }
    }
    if let Some(directory) = staged {
        write_new(&directory.join(&manifest.id).join(MANIFEST), &bytes).await?;
    }
    Ok(manifest)
}

async fn verify_database(
    db: &DatabaseConnection,
    manifest: &Manifest,
    vault: &Vault,
) -> Result<()> {
    postgres(db)?;
    crate::schema::verify(db).await?;
    ensure!(
        schema(db).await? == manifest.schema,
        "restored database schema differs from the backup"
    );
    let cluster = cluster(db).await?;
    ensure!(
        cluster.cluster_id == manifest.cluster_id,
        "restored database belongs to another cluster"
    );
    ensure!(
        catalogue(db).await? == manifest.objects,
        "restored file catalogue differs from the backup"
    );
    if let Some(secret) = variables::Entity::find()
        .filter(variables::Column::Kind.eq("secret"))
        .one(db)
        .await?
    {
        let aad = crate::vault::aad(
            &secret.workspace_id.to_string(),
            "variables",
            &secret.id.to_string(),
        );
        vault
            .open_secret(&secret.value, &aad)
            .map_err(|_| anyhow::anyhow!("cannot decrypt restored secret"))?;
    } else {
        vault
            .open_secret(&cluster.spec, &crate::members::spec_aad())
            .map_err(|_| anyhow::anyhow!("cannot decrypt restored cluster secret"))?;
    }
    Ok(())
}

async fn restore_source(
    db: &DatabaseConnection,
    source: &str,
    credentials: Option<&Path>,
    vault: &Vault,
) -> Result<(Repository, Manifest)> {
    let (repository, manifest, _) = open(source, credentials).await?;
    verify_version(&manifest)?;
    manifest.check_keys(vault)?;
    repository
        .verify(
            &format!("{}/{DUMP}", manifest.id),
            &manifest.database(),
            None,
        )
        .await?;
    verify_database(db, &manifest, vault).await?;
    Ok((repository, manifest))
}

pub(crate) async fn restore_upgrade(
    db: &DatabaseConnection,
    data: &Path,
    source: &str,
    credentials: Option<&Path>,
    node_id: i64,
    vault: &Vault,
) -> Result<Manifest> {
    let (repository, manifest) = restore_source(db, source, credentials, vault).await?;
    let marker = fs::read_to_string("/old-data/cluster-files/volume").await?;
    let prefix = format!("{}/{node_id}/", manifest.cluster_id);
    let volume = marker
        .strip_prefix(&prefix)
        .filter(|volume| valid_id(volume))
        .context("upgrade rollback file volume identity mismatch")?;
    let attempts: BTreeMap<_, _> = file_copies::Entity::find()
        .filter(file_copies::Column::NodeId.eq(node_id))
        .filter(file_copies::Column::State.eq("durable"))
        .filter(file_copies::Column::VolumeId.eq(volume))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.object_id, row.attempt_id))
        .collect();
    let root = data.join("cluster-files");
    space(&[(
        &root,
        manifest.objects_bytes.saturating_add(4 * 1024 * 1024),
    )])?;
    fs::create_dir(&root)
        .await
        .context("restore needs an empty file volume")?;
    for object in &manifest.objects {
        let attempt = attempts
            .get(&object.id)
            .filter(|attempt| valid_id(attempt))
            .context("backup has no durable local file attempt")?;
        let file = root.join(&object.id).join(attempt);
        repository
            .verify(&manifest.object_key(object), &object.digest, Some(&file))
            .await?;
    }
    write_new(&root.join("volume"), marker.as_bytes()).await?;
    write_new(&root.join(LEGACY_IMPORT_MARKER), marker.as_bytes()).await?;
    Ok(manifest)
}

pub(crate) async fn restore(
    db: &DatabaseConnection,
    data: &Path,
    source: &str,
    credentials: Option<&Path>,
    identity: &crate::restore::Identity,
    node_id: i64,
    vault: &Vault,
) -> Result<Manifest> {
    let (repository, manifest) = restore_source(db, source, credentials, vault).await?;
    ensure!(
        identity.cluster_id != manifest.cluster_id,
        "restore needs a new cluster identity"
    );
    let root = data.join("cluster-files");
    space(&[(
        &root,
        manifest.objects_bytes.saturating_add(4 * 1024 * 1024),
    )])?;
    fs::create_dir(&root)
        .await
        .context("restore needs an empty file volume")?;
    let volume = uuid::Uuid::new_v4().simple().to_string();
    let mut copied = Vec::with_capacity(manifest.objects.len());
    for object in &manifest.objects {
        let attempt = uuid::Uuid::new_v4().simple().to_string();
        let file = root.join(&object.id).join(&attempt);
        let key = manifest.object_key(object);
        repository.verify(&key, &object.digest, Some(&file)).await?;
        copied.push((&object.id, attempt));
    }
    let marker = format!("{}/{node_id}/{volume}", identity.cluster_id);
    write_new(&root.join("volume"), marker.as_bytes()).await?;
    write_new(&root.join(LEGACY_IMPORT_MARKER), marker.as_bytes()).await?;
    install_recovered_copies(db, identity, node_id, vault, &volume, copied).await?;
    Ok(manifest)
}

pub(crate) async fn recover_copy(
    db: &DatabaseConnection,
    data: &Path,
    identity: &crate::restore::Identity,
    node_id: i64,
    old_cluster: &str,
    vault: &Vault,
) -> Result<Vec<String>> {
    let source_cluster = cluster(db).await?;
    ensure!(
        source_cluster.cluster_id == old_cluster && identity.cluster_id != old_cluster,
        "database copy has the wrong cluster identity"
    );
    let source = Path::new("/survivor/cluster-files");
    let root = data.join("cluster-files");
    fs::create_dir(&root).await?;
    let volume = uuid::Uuid::new_v4().simple().to_string();
    let mut copied = Vec::new();
    let mut missing = Vec::new();
    let objects = catalogue(db).await?;
    for object in &objects {
        if let Some(source) = verified_copy(&source.join(&object.id), &object.digest).await? {
            let attempt = uuid::Uuid::new_v4().simple().to_string();
            transfer_local(
                &source,
                Some(&root.join(&object.id).join(&attempt)),
                Some(&object.digest),
            )
            .await?;
            copied.push((&object.id, attempt));
        } else {
            missing.push(object.id.clone());
        }
    }
    let marker = format!("{}/{node_id}/{volume}", identity.cluster_id);
    write_new(&root.join("volume"), marker.as_bytes()).await?;
    write_new(&root.join(LEGACY_IMPORT_MARKER), marker.as_bytes()).await?;
    install_recovered_copies(db, identity, node_id, vault, &volume, copied).await?;
    Ok(missing)
}

async fn verified_copy(dir: &Path, expected: &Digest) -> Result<Option<std::path::PathBuf>> {
    match fs::symlink_metadata(dir).await {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let mut entries = fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if entry.file_type().await?.is_file()
            && entry.file_name().to_str().is_some_and(valid_id)
            && transfer_local(&path, None, Some(expected)).await.is_ok()
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

async fn install_recovered_copies(
    db: &DatabaseConnection,
    identity: &crate::restore::Identity,
    node_id: i64,
    vault: &Vault,
    volume: &str,
    copied: Vec<(&String, String)>,
) -> Result<()> {
    let tx = db.begin().await?;
    crate::restore::prepare(&tx, identity, node_id, vault).await?;
    let now = crate::db::now();
    for (object_id, attempt_id) in copied {
        file_copies::Entity::insert(
            file_copies::Model {
                object_id: object_id.clone(),
                node_id,
                attempt_id,
                volume_id: volume.to_owned(),
                writer_boot: format!("{node_id}.restore"),
                state: "durable".into(),
                created_at: now,
                created_by: 0,
                updated_at: now,
                updated_by: 0,
            }
            .into_active_model(),
        )
        .exec(&tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
