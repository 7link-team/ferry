//! The first server reads a frozen local tree while publishing into the cluster catalogue.

use super::*;
use crate::entities::{
    asset_refs, cluster_nodes, content_assets, dictionaries, pipeline_artifacts, settings,
};
use futures::TryStreamExt;
use object_store::{GetRange, local::LocalFileSystem};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const PREFIXES: [&str; 3] = ["assets", "artifacts", "value-files"];
const TOMBSTONE: &str = "tombstone";
pub(crate) const COMPLETE: &str = "legacy-import-v1";
const MARKER_TEMP: &str = ".legacy-import-writing";

#[derive(Clone)]
pub(super) struct Legacy {
    local: Arc<LocalFileSystem>,
    owned: bool,
    pending: Arc<AtomicBool>,
}

impl Legacy {
    pub(super) async fn open(
        data: &FsPath,
        db: &DatabaseConnection,
        member: i64,
        route: Option<&crate::cluster::database_route::DatabaseRoute>,
    ) -> anyhow::Result<Self> {
        let root = data.join("cluster-files");
        let complete = match std::fs::read(root.join(COMPLETE)) {
            Ok(marker) => {
                anyhow::ensure!(
                    marker == std::fs::read(root.join("volume"))?,
                    "legacy import marker volume mismatch"
                );
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let mut owned = complete;
        for prefix in PREFIXES.into_iter().filter(|_| !complete) {
            match std::fs::symlink_metadata(data.join(prefix)) {
                Ok(metadata) => {
                    anyhow::ensure!(
                        metadata.is_dir(),
                        "legacy storage prefix is not a directory"
                    );
                    owned = true;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if !owned {
            // A lost legacy tree must fail reference validation on the database host.
            let row = cluster_nodes::Entity::find_by_id(member)
                .filter(cluster_nodes::Column::State.eq("active"))
                .one(db)
                .await?;
            // Protected copies already use the shared catalogue.
            owned = route
                .is_none_or(|route| route.decision().is_some_and(|decision| !decision.protected))
                && row.is_some_and(|row| crate::members::database_host(route, member, &row.role));
        }
        Ok(Self {
            local: Arc::new(LocalFileSystem::new_with_prefix(data)?),
            owned,
            pending: Arc::new(AtomicBool::new(owned && !complete)),
        })
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    fn contains(location: &Path) -> bool {
        location
            .as_ref()
            .split_once('/')
            .is_some_and(|(prefix, _)| PREFIXES.contains(&prefix))
    }

    async fn exists(&self, location: &Path) -> Result<bool> {
        if !self.pending() || !Self::contains(location) {
            return Ok(false);
        }
        match self.local.head(location).await {
            Ok(_) => Ok(true),
            Err(Error::NotFound { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

impl ClusterStore {
    pub(crate) fn import_complete(&self) -> bool {
        !self.legacy.pending()
    }

    pub(super) async fn legacy_read(
        &self,
        location: &Path,
        mut options: GetOptions,
        prefix: Option<u64>,
    ) -> Result<Option<GetResult>> {
        if options.version.is_some() || !Legacy::contains(location) {
            return Ok(None);
        }
        if let Some(prefix) = prefix {
            match self.legacy.local.head(location).await {
                Ok(meta) if meta.size != 0 && prefix != 0 => {
                    options.range = Some(GetRange::Bounded(0..prefix.min(meta.size)));
                }
                Ok(_) => {}
                Err(Error::NotFound { .. }) => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        match self.legacy.local.get_opts(location, options).await {
            Ok(mut result) => {
                if prefix == Some(0) {
                    result.range = 0..0;
                }
                Ok(Some(result))
            }
            Err(Error::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn replace_head(
        &self,
        txn: &DatabaseTransaction,
        location: &Path,
        mode: &PutMode,
        legacy_import: bool,
    ) -> Result<()> {
        let exists = || Error::AlreadyExists {
            path: location.to_string(),
            source: "cluster storage head exists".into(),
        };
        if legacy_import && !self.import_pending().await? {
            return Err(exists());
        }
        match Self::head_row(txn, location).await? {
            Some(old) => {
                if *mode == PutMode::Create && (legacy_import || old.state != TOMBSTONE) {
                    return Err(exists());
                }
                Self::retire_head(txn, old).await?;
            }
            None if *mode == PutMode::Create
                && !legacy_import
                && self.legacy.exists(location).await? =>
            {
                return Err(exists());
            }
            None => {}
        }
        Ok(())
    }

    async fn import_pending(&self) -> Result<bool> {
        if !self.legacy.pending() {
            return Ok(false);
        }
        match fs::read_to_string(self.root.join(COMPLETE)).await {
            Ok(marker) if marker == self.volume_identity => Ok(false),
            Ok(_) => Err(fault("legacy import marker volume mismatch")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(fault(error)),
        }
    }

    pub(super) async fn delete_head(&self, location: &Path) -> Result<()> {
        let mut tries = 1;
        loop {
            match self.try_delete_head(location).await {
                Err(error) if tries < PUBLISH_TRIES && lost_race(&error) => {
                    tokio::time::sleep(Duration::from_millis(20 * tries)).await;
                    tries += 1;
                }
                result => return result,
            }
        }
    }

    async fn try_delete_head(&self, location: &Path) -> Result<()> {
        let txn = self.transaction().await?;
        if let Some(row) = Self::head_row(&txn, location).await? {
            if row.state == TOMBSTONE {
                if self.node.database_route().is_some() {
                    return txn.commit().await.map_err(fault);
                }
                return Ok(());
            }
            Self::retire_head(&txn, row).await?;
        }
        if self.legacy.exists(location).await? {
            let now = crate::db::now();
            let hash = Self::key_hash(location);
            objects::Entity::insert(objects::ActiveModel {
                id: Set(id()),
                object_key: Set(location.as_ref().as_bytes().to_vec()),
                head_key: Set(Some(hash.clone())),
                key_hash: Set(hash),
                state: Set(TOMBSTONE.into()),
                writer_boot: Set(self.node.id().to_owned()),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            })
            .exec(&txn)
            .await
            .map_err(fault)?;
        }
        txn.commit().await.map_err(fault)
    }

    pub(crate) fn start_import(self: &Arc<Self>, state: &crate::state::AppState) {
        if !self.legacy.owned {
            return;
        }
        let store = Arc::downgrade(self);
        let state = Arc::downgrade(state);
        tokio::spawn(async move {
            while let (Some(store), Some(state)) = (store.upgrade(), state.upgrade()) {
                if !store.node.held() {
                    break;
                }
                let result = async {
                    if store.legacy.pending() {
                        store.import_pass(false).await?;
                        store.validate_import(&state).await?;
                        store.import_pass(true).await?;
                        store.validate_value_references().await?;
                        store.complete_import().await?;
                    }
                    store.clear_tombstones().await
                }
                .await;
                match result {
                    Ok(()) => break,
                    Err(error) => tracing::warn!(%error, "legacy file import is pending"),
                }
                drop(state);
                drop(store);
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }

    pub(super) async fn import_pass(&self, validate_attachments: bool) -> Result<()> {
        for prefix in PREFIXES {
            let prefix = Path::from(prefix);
            let mut entries = self.legacy.local.list(Some(&prefix));
            while let Some(entry) = entries.try_next().await? {
                let location = &entry.location;
                if Self::head_row(&self.db, location).await?.is_none() {
                    self.import_object(location).await?;
                }
                if validate_attachments {
                    self.validate_attachment(location).await?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn import_object(&self, location: &Path) -> Result<()> {
        if !self.legacy.pending() {
            return Ok(());
        }
        let source = self.legacy.local.get(location).await?;
        let attempt = self.begin(location).await?;
        match self
            .write(
                location,
                &attempt,
                PutMode::Create,
                source.into_stream(),
                true,
            )
            .await
        {
            Ok(_) | Err(Error::AlreadyExists { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn validate_import(&self, state: &crate::state::AppState) -> Result<()> {
        // Validate everything through the catalogue. Source fallback could mask a missing import.
        let mut catalogue = self.clone();
        catalogue.legacy.pending = Arc::new(AtomicBool::new(false));
        let backend = super::super::ArtifactStore::clustered(Arc::new(catalogue));
        let assets = crate::content_assets::Store {
            db: &self.db,
            backend: &backend,
            vault: &state.vault,
            ids: &state.ids,
            quota: 0,
        };
        let mut after = 0;
        loop {
            let batch = content_assets::Entity::find()
                .filter(content_assets::Column::Id.gt(after))
                .order_by_asc(content_assets::Column::Id)
                .limit(100)
                .all(&self.db)
                .await
                .map_err(fault)?;
            if batch.is_empty() {
                break;
            }
            for row in batch {
                after = row.id;
                let referenced = asset_refs::Entity::find()
                    .filter(asset_refs::Column::AssetId.eq(row.id))
                    .one(&self.db)
                    .await
                    .map_err(fault)?
                    .is_some();
                if row.pinned != 0 || referenced {
                    if let Err(error) = assets.read_file(&self.db, row.workspace_id, row.id).await
                        && content_assets::Entity::find_by_id(row.id)
                            .one(&self.db)
                            .await
                            .map_err(fault)?
                            .is_some()
                    {
                        return Err(fault(format!(
                            "legacy asset reference {}: {}",
                            row.id, error.1
                        )));
                    }
                }
            }
        }
        let mut after = 0;
        loop {
            let batch = pipeline_artifacts::Entity::find()
                .filter(pipeline_artifacts::Column::Id.gt(after))
                .order_by_asc(pipeline_artifacts::Column::Id)
                .limit(100)
                .all(&self.db)
                .await
                .map_err(fault)?;
            if batch.is_empty() {
                return Ok(());
            }
            for row in batch {
                after = row.id;
                let location = Path::from(format!("artifacts/{}/{}", row.run_id, row.id));
                match Self::head_row(&self.db, &location).await? {
                    Some(head) if head.state == TOMBSTONE => continue,
                    Some(head)
                        if head.byte_len == Some(row.size)
                            && head.sha256.as_deref() == Some(row.sha256.as_str()) =>
                    {
                        continue;
                    }
                    _ => {}
                }
                if pipeline_artifacts::Entity::find_by_id(row.id)
                    .one(&self.db)
                    .await
                    .map_err(fault)?
                    .is_some()
                {
                    return Err(fault(format!(
                        "legacy artifact reference {} is missing or invalid",
                        row.id
                    )));
                }
            }
        }
    }

    async fn validate_attachment(&self, location: &Path) -> Result<()> {
        let mut parts = location.as_ref().split('/');
        let (Some("value-files"), Some(workspace), Some(id), Some("metadata.json"), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Ok(());
        };
        self.validate_attachment_head(location, workspace, id, None)
            .await
    }

    async fn validate_value_references(&self) -> Result<()> {
        for kind in ["settings", "dictionaries"] {
            let mut after = 0;
            loop {
                let types = ["image", "video", "file"];
                let batch: Vec<(i64, i64, Option<String>)> = if kind == "settings" {
                    settings::Entity::find()
                        .select_only()
                        .column(settings::Column::Id)
                        .column(settings::Column::WorkspaceId)
                        .column(settings::Column::ValueJson)
                        .filter(settings::Column::ValueType.is_in(types))
                        .filter(settings::Column::Id.gt(after))
                        .order_by_asc(settings::Column::Id)
                        .limit(100)
                        .into_tuple()
                        .all(&self.db)
                        .await
                } else {
                    dictionaries::Entity::find()
                        .select_only()
                        .column(dictionaries::Column::Id)
                        .column(dictionaries::Column::WorkspaceId)
                        .column(dictionaries::Column::ValueJson)
                        .filter(dictionaries::Column::ValueType.is_in(types))
                        .filter(dictionaries::Column::Id.gt(after))
                        .order_by_asc(dictionaries::Column::Id)
                        .limit(100)
                        .into_tuple()
                        .all(&self.db)
                        .await
                }
                .map_err(fault)?;
                if batch.is_empty() {
                    break;
                }
                for (row, workspace, value) in batch {
                    after = row;
                    let workspace = workspace.to_string();
                    let attachments: Vec<serde_json::Value> =
                        serde_json::from_str(value.as_deref().unwrap_or("[]")).map_err(fault)?;
                    for attachment in &attachments {
                        let id = serde_json::from_value::<crate::snowflake::Id>(
                            attachment["id"].clone(),
                        )
                        .map_err(fault)?
                        .to_string();
                        let location =
                            Path::from(format!("value-files/{workspace}/{id}/metadata.json"));
                        self.validate_attachment_head(
                            &location,
                            &workspace,
                            &id,
                            Some((kind, attachment)),
                        )
                        .await?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) async fn validate_attachment_head(
        &self,
        location: &Path,
        workspace: &str,
        id: &str,
        reference: Option<(&str, &serde_json::Value)>,
    ) -> Result<()> {
        let Some(metadata) = Self::head_row(&self.db, location).await? else {
            return Err(fault("legacy attachment metadata is missing"));
        };
        if metadata.state == TOMBSTONE {
            return if reference.is_none() {
                Ok(())
            } else {
                Err(fault(
                    "legacy attachment metadata was deleted while referenced",
                ))
            };
        }
        let record = self
            .get_opts(
                location,
                GetOptions {
                    version: Some(metadata.id.clone()),
                    ..Default::default()
                },
            )
            .await?
            .bytes()
            .await?;
        let length = crate::maintenance::files::imported_attachment_length(
            &record, workspace, id, reference,
        )
        .map_err(fault)?;
        let content = Path::from(format!("value-files/{workspace}/{id}/content"));
        let content = Self::head_row(&self.db, &content).await?;
        if content.is_some_and(|head| head.byte_len == Some(length) && head.state == READY) {
            return Ok(());
        }
        // A concurrent removal may have retired this particular metadata head.
        if reference.is_some()
            || Self::head_row(&self.db, location)
                .await?
                .is_some_and(|head| head.id == metadata.id)
        {
            return Err(fault(
                "legacy attachment content is missing or has the wrong length",
            ));
        }
        Ok(())
    }

    pub(super) async fn complete_import(&self) -> Result<()> {
        let txn = self.transaction().await?;
        if !self.legacy.pending() {
            return Ok(());
        }
        let marker = self.root.join(COMPLETE);
        let temporary = self.root.join(MARKER_TEMP);
        remove_file(&temporary).await.map_err(fault)?;
        match fs::read_to_string(&marker).await {
            Ok(identity) if identity == self.volume_identity => {
                sync_dir(&self.root).await.map_err(fault)?;
            }
            Ok(_) => return Err(fault("legacy import marker volume mismatch")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut file = fs::File::create_new(&temporary).await.map_err(fault)?;
                file.write_all(self.volume_identity.as_bytes())
                    .await
                    .map_err(fault)?;
                file.sync_all().await.map_err(fault)?;
                drop(file);
                install_file(&temporary, &marker).await.map_err(fault)?;
                remove_file(&temporary).await.map_err(fault)?;
            }
            Err(error) => return Err(fault(error)),
        }
        self.legacy.pending.store(false, Ordering::Release);
        txn.commit().await.map_err(fault)
    }

    pub(super) async fn clear_tombstones(&self) -> Result<()> {
        remove_file(&self.root.join(MARKER_TEMP))
            .await
            .map_err(fault)?;
        sync_dir(&self.root).await.map_err(fault)?;
        loop {
            let txn = self.transaction().await?;
            let batch = objects::Entity::find()
                .filter(objects::Column::State.eq(TOMBSTONE))
                .filter(objects::Column::WriterBoot.like(format!("{}.%", self.member)))
                .limit(100)
                .all(&txn)
                .await
                .map_err(fault)?;
            if batch.is_empty() {
                return Ok(());
            }
            for row in batch {
                Self::retire_head(&txn, row).await?;
            }
            txn.commit().await.map_err(fault)?;
        }
    }
}
