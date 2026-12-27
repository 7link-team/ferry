//! Read-only checks on the Compose service and offline commands on the copy.

use crate::{
    artifact_store::{ArtifactStore, Configuration},
    entities::{
        asset_refs, cluster_info, content_assets, credentials, dictionaries, pipeline_artifacts,
        platform_state, settings, variables, worker_ids,
    },
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    AccessMode, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait,
    IsolationLevel, QueryFilter, Statement, TransactionTrait,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    Inspect,
    Snapshot,
    Verify,
    Prepare { identity: PathBuf, node_id: i64 },
    Release { cluster_id: String, at: i64 },
}

pub(crate) async fn run(db: &DatabaseConnection, data: &Path, action: Action) -> Result<()> {
    ensure!(
        db.get_database_backend() == DbBackend::Postgres,
        "PostgreSQL is required"
    );
    match action {
        Action::Inspect | Action::Snapshot => {
            crate::schema::verify_import_source(db).await?;
            ensure!(
                cluster_info::Entity::find_by_id(1).one(db).await?.is_none(),
                "source is already a managed cluster"
            );
            let inspect = matches!(action, Action::Inspect);
            let instance = if inspect {
                Some(std::fs::read_to_string(data.join("instance-id"))?)
            } else {
                None
            };
            let since = crate::db::now() - crate::snowflake::TTL.as_millis() as i64;
            let mut workers =
                worker_ids::Entity::find().filter(worker_ids::Column::HeartbeatAt.gt(since));
            if let Some(instance) = instance {
                workers = workers.filter(worker_ids::Column::InstanceId.ne(instance.trim()));
            }
            ensure!(
                workers.one(db).await?.is_none(),
                "another Ferry process is using the source database"
            );
            let vault = crate::backup::vault(data)?;
            let s3 = files(db, data, &vault).await?;
            let pg = db.query_one_raw(sql(
                "SELECT pg_database_size(current_database()) AS bytes, current_setting('server_version_num')::integer AS version"
            )).await?.context("database is unavailable")?;
            let bytes: i64 = pg.try_get("", "bytes")?;
            let postgres: i32 = pg.try_get("", "version")?;
            let counts = if matches!(action, Action::Snapshot) {
                counts(db).await?
            } else {
                Value::Null
            };
            println!(
                "{}",
                json!({ "bytes": bytes, "postgres": postgres, "s3": s3, "counts": counts })
            );
        }
        Action::Verify => {
            crate::schema::verify(db).await?;
            let vault = crate::backup::vault(data)?;
            if let Some(row) = credentials::Entity::find().one(db).await? {
                vault.open_secret(
                    &row.secret,
                    &crate::vault::aad(
                        &row.workspace_id.to_string(),
                        "credentials",
                        &row.id.to_string(),
                    ),
                )?;
            } else if let Some(row) = variables::Entity::find()
                .filter(variables::Column::Kind.eq("secret"))
                .one(db)
                .await?
            {
                vault.open_secret(
                    &row.value,
                    &crate::vault::aad(
                        &row.workspace_id.to_string(),
                        "variables",
                        &row.id.to_string(),
                    ),
                )?;
            }
            println!("{}", counts(db).await?);
        }
        Action::Prepare { identity, node_id } => {
            let vault = crate::backup::vault(data)?;
            let identity = serde_json::from_slice(&std::fs::read(identity)?)?;
            let tx = db.begin().await?;
            crate::restore::prepare_import(&tx, &identity, node_id, &vault).await?;
            tx.commit().await?;
        }
        Action::Release { cluster_id, at } => {
            crate::restore::release_import(db, &cluster_id, at).await?
        }
    }
    Ok(())
}

fn sql(query: impl Into<String>) -> Statement {
    Statement::from_string(DbBackend::Postgres, query)
}

async fn counts(db: &DatabaseConnection) -> Result<Value> {
    let tx = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;
    let mut counts = BTreeMap::new();
    // PostgreSQL quotes both identifiers before the names are used as SQL.
    for row in tx
        .query_all_raw(sql("SELECT format('%I.%I', n.nspname, c.relname) AS name
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r','p') AND n.nspname NOT IN ('pg_catalog','information_schema')
           AND n.nspname !~ '^pg_'"))
        .await?
    {
        let name: String = row.try_get("", "name")?;
        let row = tx
            .query_one_raw(sql(format!("SELECT count(*) AS rows FROM ONLY {name}")))
            .await?
            .context("table count is unavailable")?;
        counts.insert(name, row.try_get::<i64>("", "rows")?);
    }
    tx.commit().await?;
    Ok(json!({ "schema": crate::schema::report(db).await?, "tables": counts }))
}

async fn files(db: &DatabaseConnection, data: &Path, vault: &crate::vault::Vault) -> Result<bool> {
    let platform = platform_state::Entity::find_by_id(1)
        .one(db)
        .await?
        .context("missing platform settings")?;
    let (s3, backend) = Configuration::for_import(vault, platform.file_storage.as_deref(), data)?;
    let ids = crate::snowflake::Generator::new(0, Instant::now())?;
    let assets = crate::content_assets::Store {
        db,
        backend: &backend,
        vault,
        ids: &ids,
        quota: 0,
    };
    for row in content_assets::Entity::find().all(db).await? {
        if row.pinned != 0
            || asset_refs::Entity::find()
                .filter(asset_refs::Column::AssetId.eq(row.id))
                .one(db)
                .await?
                .is_some()
        {
            assets.read_file(db, row.workspace_id, row.id).await?;
        }
    }
    for row in pipeline_artifacts::Entity::find().all(db).await? {
        let (size, hash) = backend
            .import_digest(&format!("artifacts/{}/{}", row.run_id, row.id))
            .await?;
        ensure!(
            size == row.size && hash == row.sha256,
            "pipeline artifact differs from its record"
        );
    }
    for row in settings::Entity::find()
        .filter(settings::Column::ValueType.is_in(["image", "video", "file"]))
        .all(db)
        .await?
    {
        attachments(
            &backend,
            "settings",
            row.workspace_id,
            row.value_json.as_deref(),
        )
        .await?;
    }
    for row in dictionaries::Entity::find()
        .filter(dictionaries::Column::ValueType.is_in(["image", "video", "file"]))
        .all(db)
        .await?
    {
        attachments(
            &backend,
            "dictionaries",
            row.workspace_id,
            row.value_json.as_deref(),
        )
        .await?;
    }
    Ok(s3)
}

async fn attachments(
    backend: &ArtifactStore,
    kind: &str,
    workspace: i64,
    value: Option<&str>,
) -> Result<()> {
    for reference in serde_json::from_str::<Vec<Value>>(value.unwrap_or("[]"))? {
        let id: crate::snowflake::Id = serde_json::from_value(reference["id"].clone())?;
        let prefix = format!("value-files/{workspace}/{id}");
        let metadata = backend
            .get(&format!("{prefix}/metadata.json"), 1024 * 1024)
            .await?;
        let length = crate::maintenance::files::imported_attachment_length(
            &metadata,
            &workspace.to_string(),
            &id.to_string(),
            Some((kind, &reference)),
        )?;
        let (size, _) = backend.import_digest(&format!("{prefix}/content")).await?;
        ensure!(size == length, "attachment length differs from its record");
    }
    Ok(())
}
