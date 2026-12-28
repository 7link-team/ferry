//! Which builds may use the shared database, and which one process may change it.
//!
//! Every start reads the applied migrations and `schema_state.oldest_version`,
//! the oldest build able to work with the current schema. Changing either is
//! done under one guard per database; see docs/design/ferry-high-availability.md.
use crate::{
    entities::{schema_state, worker_ids},
    lock,
};
use anyhow::{Context, bail, ensure};
use sea_orm::{
    ActiveValue::Set, DatabaseConnection, DatabaseTransaction, DbBackend, IsolationLevel,
    Statement, TransactionTrait, entity::prelude::*,
};
use sea_orm_migration::{MigratorTrait, SchemaManager};
use semver::Version;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    path::PathBuf,
    time::{Duration, Instant},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The newest migration `OLDEST_COMPATIBLE` was reviewed against. A test fails
/// when a migration is added, until both values are reconsidered.
#[cfg(test)]
const REVIEWED_MIGRATION: &str = "ai_chat_upload_receipts";
/// The oldest build that can run beside this one on this build's schema, at
/// every intermediate step of its migrations. Use the version being released
/// when any migration changes or removes what the previous release relies on.
const OLDEST_COMPATIBLE: &str = "0.20.1-alpha";

/// Published migrations MySQL cannot resume: they create indexes unconditionally.
const NOT_RESUMABLE: [&str; 4] = [
    "ai_agents_v1",
    "ai_model_profiles_v1",
    "holes_v1",
    "notification_center_v1",
];
const GUARD: &str = "schema-migration";
const PG_LOCK: i64 = 0x6665_7272_7973_6368; // "ferrysch"
const WATCH: Duration = Duration::from_secs(70);
const FORGET_MS: i64 = 24 * 3_600_000;
/// Marks a worker row written by a build that re-checks the schema itself.
pub const WORKER_FLAG: &str = "schema_state";

/// Keeps a SQLite file marked as in use, so no other process migrates it.
pub struct InUse(#[allow(dead_code)] Option<File>);

#[derive(Debug, Clone, PartialEq)]
struct Seen {
    applied: Vec<String>,
    floor: Option<Version>,
    /// `updated_at` of the floor row: changes with every write of it.
    stamp: i64,
}
#[derive(Debug, PartialEq)]
struct Plan {
    pending: Vec<String>,
}

fn known() -> Vec<String> {
    crate::migration::Migrator::migrations()
        .iter()
        .map(|migration| migration.name().to_owned())
        .collect()
}
fn current() -> Version {
    Version::parse(CURRENT).expect("package version is semver")
}
fn oldest() -> Version {
    Version::parse(OLDEST_COMPATIBLE).expect("OLDEST_COMPATIBLE is semver")
}

/// May `version` use this database, and what would it have to apply first?
fn plan(seen: &Seen, version: &Version, known: &[String]) -> anyhow::Result<Plan> {
    if let Some(floor) = &seen.floor {
        ensure!(
            version >= floor,
            "数据库要求 Ferry {floor} 或更高版本，当前为 {version}，拒绝启动。请使用新版本；如需退回旧版本，请先恢复升级前的备份。"
        );
    }
    let applied: HashSet<_> = seen.applied.iter().collect();
    let mine: HashSet<_> = known.iter().collect();
    let pending: Vec<_> = known
        .iter()
        .filter(|name| !applied.contains(name))
        .cloned()
        .collect();
    let unknown: Vec<_> = seen
        .applied
        .iter()
        .filter(|name| !mine.contains(name))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        ensure!(
            seen.floor.is_some() && pending.is_empty(),
            "数据库已由更新的 Ferry 版本升级（{}），当前版本 {version} 不能使用。请使用新版本。",
            unknown.join(", ")
        );
        tracing::warn!(migrations = ?unknown, "database was upgraded by a newer compatible version");
    }
    Ok(Plan { pending })
}

/// Reads migration names before the floor. The floor is always committed before
/// a schema change, so seeing a new migration implies seeing its floor.
async fn read(db: &DatabaseConnection) -> Result<Seen, DbErr> {
    let Some(tx) = causal(db).await? else {
        return read_from(db).await;
    };
    let seen = read_from(&tx).await;
    end_causal(tx).await?;
    seen
}
/// On Galera, a transaction whose reads wait until this member has applied
/// everything already committed on the others.
async fn causal(db: &DatabaseConnection) -> Result<Option<DatabaseTransaction>, DbErr> {
    if db.get_database_backend() != DbBackend::MySql || !galera(db).await? {
        return Ok(None);
    }
    let tx = db.begin().await?;
    tx.execute_unprepared("SET SESSION wsrep_sync_wait = 1")
        .await?;
    Ok(Some(tx))
}
async fn end_causal(tx: DatabaseTransaction) -> Result<(), DbErr> {
    // The connection returns to the pool: do not slow its later reads.
    tx.execute_unprepared("SET SESSION wsrep_sync_wait = DEFAULT")
        .await?;
    tx.rollback().await
}
async fn workers(db: &DatabaseConnection) -> Result<Vec<worker_ids::Model>, DbErr> {
    let Some(tx) = causal(db).await? else {
        return workers_from(db).await;
    };
    let rows = workers_from(&tx).await;
    end_causal(tx).await?;
    rows
}
async fn workers_from<C>(db: &C) -> Result<Vec<worker_ids::Model>, DbErr>
where
    C: ConnectionTrait,
    for<'a> &'a C: sea_orm_migration::IntoSchemaManagerConnection<'a>,
{
    let manager = SchemaManager::new(db);
    // Before `info` existed there was no way to identify a replica; those
    // releases are covered by the documented maintenance upgrade.
    if !manager.has_table("worker_ids").await? || !manager.has_column("worker_ids", "info").await? {
        return Ok(Vec::new());
    }
    worker_ids::Entity::find().all(db).await
}
async fn galera(db: &DatabaseConnection) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::MySql,
            "SHOW GLOBAL VARIABLES LIKE 'wsrep_on'",
        ))
        .await?;
    Ok(match row {
        Some(row) => row
            .try_get_by_index::<String>(1)?
            .eq_ignore_ascii_case("on"),
        None => false,
    })
}
async fn read_from<C>(db: &C) -> Result<Seen, DbErr>
where
    C: ConnectionTrait,
    for<'a> &'a C: sea_orm_migration::IntoSchemaManagerConnection<'a>,
{
    let manager = SchemaManager::new(db);
    let applied = if manager.has_table("seaql_migrations").await? {
        db.query_all_raw(Statement::from_string(
            db.get_database_backend(),
            "SELECT version FROM seaql_migrations ORDER BY version",
        ))
        .await?
        .iter()
        .map(|row| row.try_get("", "version"))
        .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let floor = if manager.has_table("schema_state").await? {
        schema_state::Entity::find_by_id(1).one(db).await?
    } else {
        None
    };
    let stamp = floor.as_ref().map_or(0, |row| row.updated_at);
    let floor = floor
        .map(|row| {
            Version::parse(&row.oldest_version)
                .map_err(|_| DbErr::Custom("schema_state.oldest_version is invalid".into()))
        })
        .transpose()?;
    Ok(Seen {
        applied,
        floor,
        stamp,
    })
}

/// Refuses a database this build cannot use as it stands. Changes nothing.
pub async fn verify(db: &DatabaseConnection) -> anyhow::Result<()> {
    let seen = read(db).await?;
    let plan = plan(&seen, &current(), &known())?;
    ensure!(
        plan.pending.is_empty() && !raises(&seen),
        "数据库尚未升级到当前版本，请先启动 Ferry 服务或运行 ferry-server admin migrate。"
    );
    Ok(())
}

pub(crate) async fn verify_import_source(db: &DatabaseConnection) -> anyhow::Result<()> {
    verify(db).await?;
    ensure!(
        lock::holder(db, GUARD).await?.is_none(),
        "database maintenance is unfinished"
    );
    Ok(())
}

/// Standalone services own their schema; a managed server uses only what the
/// node program's explicit migration has already committed.
pub(crate) async fn start(db: &DatabaseConnection, managed: bool) -> anyhow::Result<InUse> {
    if managed {
        let in_use = hold(db).await?;
        crate::migration::verify_installed(db).await?;
        Ok(in_use)
    } else {
        migrate(db, None).await
    }
}

pub(crate) async fn report(db: &DatabaseConnection) -> anyhow::Result<serde_json::Value> {
    let seen = read(db).await?;
    let ours = known();
    let plan = plan(&seen, &current(), &ours);
    let pending: Vec<_> = ours
        .iter()
        .filter(|name| !seen.applied.contains(name))
        .collect();
    Ok(serde_json::json!({
        "version": CURRENT,
        "head": ours.last(),
        "floor": seen.floor.as_ref().map(ToString::to_string),
        "oldest_compatible": OLDEST_COMPATIBLE,
        "pending": pending,
        "applied": seen.applied,
        "compatible": plan.is_ok(),
        "ready": plan.is_ok() && pending.is_empty() && !raises(&seen),
    }))
}

/// `verify` for a short command, whose SQLite file stays unmigrated meanwhile.
pub async fn hold(db: &DatabaseConnection) -> anyhow::Result<InUse> {
    let file = if db.get_database_backend() == DbBackend::Sqlite {
        sqlite_lock_file(db).await?
    } else {
        None
    };
    if let Some(file) = &file {
        ensure!(
            fs2::FileExt::try_lock_shared(file).is_ok(),
            "另一个进程正在升级数据库，请稍后重试。"
        );
    }
    verify(db).await?;
    Ok(InUse(file))
}

/// Only for MySQL: continue a migration whose process is known to be gone.
pub struct TakeOver {
    pub owner: String,
    pub confirmed: bool,
}

/// Brings the schema to this build, or waits for the process doing so.
pub async fn migrate(
    db: &DatabaseConnection,
    take_over: Option<TakeOver>,
) -> anyhow::Result<InUse> {
    let in_use = upgrade(db, take_over).await?;
    // Only here, not in `verify`: that one runs with every heartbeat, also
    // while a newer build is changing these tables.
    crate::migration::verify_installed(db).await?;
    Ok(in_use)
}

async fn upgrade(db: &DatabaseConnection, take_over: Option<TakeOver>) -> anyhow::Result<InUse> {
    let backend = db.get_database_backend();
    ensure!(
        take_over.is_none() || backend == DbBackend::MySql,
        "--take-over 只用于 MySQL；其他数据库会自动接手。"
    );
    if backend == DbBackend::Sqlite {
        return sqlite(db).await;
    }
    if take_over.is_some() || needed(db).await? {
        bootstrap(db).await?;
        if backend == DbBackend::Postgres {
            postgres(db).await?;
        } else {
            mysql(db, take_over).await?;
        }
    }
    // Every process checks for itself: whoever raised the floor may still be
    // looking, and puts it back when it finds an older replica running.
    let live = excluded(db, async || workers(db).await, false, WATCH).await?;
    if !live.is_empty() {
        return Err(still_running(&live));
    }
    Ok(InUse(None))
}

/// Whether the schema or its floor must change, after checking this build may.
async fn needed(db: &DatabaseConnection) -> anyhow::Result<bool> {
    let seen = read(db).await?;
    let plan = plan(&seen, &current(), &known())?;
    Ok(!plan.pending.is_empty() || raises(&seen))
}
fn raises(seen: &Seen) -> bool {
    seen.floor.as_ref().is_none_or(|floor| *floor < oldest())
}

/// The two tables the guard needs, created outside the migrator: a migration
/// row unknown to released versions would stop them from starting.
async fn bootstrap(db: &DatabaseConnection) -> anyhow::Result<()> {
    let mut attempt = 0;
    loop {
        // Concurrent CREATE TABLE IF NOT EXISTS can still collide on PostgreSQL.
        match crate::migration::create_guard_tables(&SchemaManager::new(db)).await {
            Ok(()) => return Ok(()),
            Err(error) if attempt == 5 => return Err(error.into()),
            Err(_) => attempt += 1,
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

struct Progress {
    started: Instant,
    logged: Instant,
}
impl Progress {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            logged: now - Duration::from_secs(10),
        }
    }
    fn waiting(&mut self, holder: &str) {
        if self.logged.elapsed() >= Duration::from_secs(10) {
            self.logged = Instant::now();
            tracing::info!(
                holder,
                seconds = self.started.elapsed().as_secs(),
                "waiting for another process to finish upgrading the database"
            );
        }
    }
}

/// Everything happens in transactions holding the advisory lock, so a process
/// that lost the lock can write nothing. Raising the floor is one of its own:
/// it must be visible to starting replicas before running ones are counted.
async fn postgres(db: &DatabaseConnection) -> anyhow::Result<()> {
    let mut progress = Progress::new();
    // The floor before this process raised it, and the stamp of that write.
    let mut raised: Option<(Option<Version>, i64)> = None;
    loop {
        // Each look at the replicas must see their latest heartbeats.
        let tx = db
            .begin_with_config(Some(IsolationLevel::ReadCommitted), None)
            .await?;
        let locked = tx
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                format!("SELECT pg_try_advisory_xact_lock({PG_LOCK}) AS locked, current_setting('server_version_num')::int AS version"),
            ))
            .await?
            .context("advisory lock returned no row")?;
        if !locked.try_get::<bool>("", "locked")? {
            tx.rollback().await?;
            progress.waiting("postgresql");
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        // Everything commits together, so one slow step must not end the lock.
        tx.execute_unprepared(
            "SET LOCAL statement_timeout = 0; SET LOCAL idle_in_transaction_session_timeout = 0",
        )
        .await?;
        if locked.try_get::<i32>("", "version")? >= 170_000 {
            tx.execute_unprepared("SET LOCAL transaction_timeout = 0")
                .await?;
        }
        let seen = read_from(&tx).await?;
        let plan = plan(&seen, &current(), &known())?;
        if raises(&seen) {
            let expected = seen.floor.is_some().then_some(seen.stamp);
            let stamp = set_floor(&tx, expected, Some(&oldest())).await?;
            tx.commit().await?;
            raised = Some((seen.floor, stamp));
            continue;
        }
        let mine = raised.as_ref().filter(|(_, stamp)| *stamp == seen.stamp);
        if plan.pending.is_empty() && mine.is_none() {
            tx.rollback().await?;
            return Ok(());
        }
        let live = excluded(
            &tx,
            async || workers_from(&tx).await,
            !plan.pending.is_empty(),
            WATCH,
        )
        .await?;
        if !live.is_empty() {
            if let Some((before, stamp)) = mine {
                set_floor(&tx, Some(*stamp), before.as_ref()).await?;
            }
            tx.commit().await?;
            return Err(still_running(&live));
        }
        if !plan.pending.is_empty() {
            apply(&tx).await?;
        }
        tx.commit().await?;
        return Ok(());
    }
}
async fn apply(tx: &DatabaseTransaction) -> anyhow::Result<()> {
    crate::migration::Migrator::up(tx, None)
        .await
        .context("数据库升级失败，改动已回滚；修复后重新运行当前版本")
}

async fn mysql(db: &DatabaseConnection, take_over: Option<TakeOver>) -> anyhow::Result<()> {
    let owner = uuid::Uuid::new_v4().simple().to_string();
    if let Some(request) = take_over {
        self::take_over(db, &owner, request).await?;
    } else {
        let mut progress = Progress::new();
        while !lock::claim_until_released(db, GUARD, &owner).await? {
            let holder = lock::holder(db, GUARD).await?.unwrap_or_default();
            if progress.logged.elapsed() >= Duration::from_secs(10) && !holder.is_empty() {
                tracing::warn!(
                    "如果正在升级数据库的进程已经停止，请运行：docker compose run --rm ferry admin migrate --take-over {holder}"
                );
            }
            progress.waiting(&holder);
            tokio::time::sleep(Duration::from_secs(1)).await;
            if !needed(db).await? {
                return Ok(());
            }
        }
    }
    let result = async {
        if !prepare(db).await?.pending.is_empty() {
            crate::migration::Migrator::up(db, None).await.context(
                "数据库升级失败；库结构可能已部分改动，不兼容的旧版本不能再启动。修复后重新运行当前版本，或恢复升级前的备份",
            )?;
        }
        anyhow::Ok(())
    }
    .await;
    let finished = match &result {
        Ok(()) => true,
        Err(error) => error.downcast_ref::<DbErr>().is_none_or(lock::definite),
    };
    if finished {
        lock::release(db, GUARD, &owner).await?;
        return result;
    }
    result.with_context(|| {
        format!("升级数据库时连接中断。确认旧语句已结束后运行：docker compose run --rm ferry admin migrate --take-over {owner}")
    })
}

async fn take_over(db: &DatabaseConnection, owner: &str, request: TakeOver) -> anyhow::Result<()> {
    ensure!(
        lock::holder(db, GUARD).await?.as_deref() == Some(request.owner.as_str()),
        "没有由 {} 持有的数据库升级，未做任何改动。",
        request.owner
    );
    let plan = plan(&read(db).await?, &current(), &known())?;
    if let Some(name) = plan
        .pending
        .first()
        .filter(|name| NOT_RESUMABLE.contains(&name.as_str()))
    {
        bail!(
            "升级停在 {name}，这一步不能续跑，未做任何改动。新安装请重建空数据库后重新启动；旧版本升级请恢复升级前的备份后重试。"
        );
    }
    let running = db
        .query_all_raw(Statement::from_string(
            DbBackend::MySql,
            "SELECT CAST(ID AS CHAR) AS id, CAST(TIME AS CHAR) AS seconds, LEFT(INFO, 200) AS query FROM information_schema.PROCESSLIST WHERE INFO IS NOT NULL AND ID <> CONNECTION_ID()",
        ))
        .await?;
    for row in &running {
        eprintln!(
            "运行中的语句 {}（{} 秒）：{}",
            row.try_get::<String>("", "id").unwrap_or_default(),
            row.try_get::<String>("", "seconds").unwrap_or_default(),
            row.try_get::<String>("", "query").unwrap_or_default()
        );
    }
    ensure!(
        request.confirmed,
        "尚未接管。请确认原升级进程已停止，且上面没有它留下的语句（集群中每个数据库节点都要检查），再加上 --confirm-stopped 重新运行。"
    );
    ensure!(
        lock::transfer(db, GUARD, &request.owner, owner).await?,
        "数据库升级的持有者已变化，未接管。"
    );
    Ok(())
}

/// Next to the database file; `None` for a database in memory.
async fn sqlite_lock_file(db: &DatabaseConnection) -> anyhow::Result<Option<File>> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT file FROM pragma_database_list WHERE name = 'main'",
        ))
        .await?;
    let path: String = match row {
        Some(row) => row.try_get("", "file")?,
        None => String::new(),
    };
    if path.is_empty() {
        return Ok(None);
    }
    let mut name = PathBuf::from(path).canonicalize()?.into_os_string();
    name.push(".migrate.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(name)?;
    Ok(Some(file))
}

async fn sqlite(db: &DatabaseConnection) -> anyhow::Result<InUse> {
    use fs2::FileExt;
    let Some(file) = sqlite_lock_file(db).await? else {
        bootstrap(db).await?;
        prepare(db).await?;
        crate::migration::Migrator::up(db, None).await?;
        return Ok(InUse(None));
    };
    let mut progress = Progress::new();
    loop {
        if needed(db).await? {
            // Exclusive also proves that no current build is using this file.
            if file.try_lock_exclusive().is_ok() {
                bootstrap(db).await?;
                if !prepare(db).await?.pending.is_empty() {
                    crate::migration::Migrator::up(db, None).await?;
                }
                FileExt::unlock(&file)?;
            }
        } else if FileExt::try_lock_shared(&file).is_ok() {
            return Ok(InUse(Some(file)));
        }
        ensure!(
            progress.started.elapsed() < WATCH,
            "另一个 Ferry 进程正在使用同一个 SQLite 数据库，不能升级。请先停止它。"
        );
        progress.waiting("sqlite");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Under the guard: check again, raise the floor, then make sure no process
/// that the new schema excludes is still running. Changes no schema.
async fn prepare(db: &DatabaseConnection) -> anyhow::Result<Plan> {
    let seen = read(db).await?;
    let plan = plan(&seen, &current(), &known())?;
    // Written even when unchanged: a process that lost the guard without
    // noticing, then resumes, finds another stamp and can write nothing.
    let floor = seen
        .floor
        .clone()
        .map_or(oldest(), |floor| floor.max(oldest()));
    let stamp = set_floor(db, seen.floor.is_some().then_some(seen.stamp), Some(&floor)).await?;
    if db.get_database_backend() != DbBackend::Sqlite {
        let live = excluded(
            db,
            async || workers(db).await,
            !plan.pending.is_empty(),
            WATCH,
        )
        .await?;
        if !live.is_empty() {
            if raises(&seen) {
                set_floor(db, Some(stamp), seen.floor.as_ref()).await?;
            }
            return Err(still_running(&live));
        }
    }
    Ok(plan)
}
fn still_running(live: &[String]) -> anyhow::Error {
    anyhow::anyhow!(
        "以下 Ferry 副本与新版本不兼容且仍在运行，数据库未改动。请先停止它们：{}",
        live.join(", ")
    )
}
/// Replaces the floor row last written with stamp `expected` (`None`: there is
/// no row), or fails. Returns the new stamp.
async fn set_floor(
    db: &impl ConnectionTrait,
    expected: Option<i64>,
    version: Option<&Version>,
) -> anyhow::Result<i64> {
    use schema_state::{ActiveModel, Column, Entity};
    let stamp = crate::db::now().max(expected.unwrap_or(0) + 1);
    let written = match (expected, version) {
        (None, None) => true,
        (None, Some(version)) => {
            let inserted = Entity::insert(ActiveModel {
                id: Set(1),
                oldest_version: Set(version.to_string()),
                updated_at: Set(stamp),
                updated_by: Set(0),
            })
            .exec_without_returning(db)
            .await;
            match inserted {
                Ok(_) => true,
                Err(error) if lock::duplicate(&error) => false,
                Err(error) => return Err(error.into()),
            }
        }
        (Some(expected), None) => {
            let deleted = Entity::delete_many()
                .filter(Column::Id.eq(1))
                .filter(Column::UpdatedAt.eq(expected))
                .exec(db)
                .await?;
            deleted.rows_affected == 1
        }
        (Some(expected), Some(version)) => {
            let updated = Entity::update_many()
                .col_expr(Column::OldestVersion, Expr::value(version.to_string()))
                .col_expr(Column::UpdatedAt, Expr::value(stamp))
                .filter(Column::Id.eq(1))
                .filter(Column::UpdatedAt.eq(expected))
                .exec(db)
                .await?;
            updated.rows_affected == 1
        }
    };
    ensure!(
        written,
        "另一个进程同时改动了数据库版本要求，本进程未改动数据库。请重新运行。"
    );
    Ok(stamp)
}

/// Replicas the target schema excludes that are seen heartbeating within
/// `watch`. Watching for a change avoids trusting any host's clock.
async fn excluded(
    db: &impl ConnectionTrait,
    read: impl AsyncFn() -> Result<Vec<worker_ids::Model>, DbErr>,
    migrating: bool,
    watch: Duration,
) -> anyhow::Result<Vec<String>> {
    let suspects = |rows: Vec<worker_ids::Model>| -> BTreeMap<i64, (i64, String)> {
        rows.into_iter()
            .filter(|row| row.heartbeat_at > crate::db::now() - FORGET_MS)
            .filter_map(|row| {
                let info: serde_json::Value = row
                    .info
                    .as_deref()
                    .and_then(|info| serde_json::from_str(info).ok())
                    .unwrap_or_default();
                let version = info["version"].as_str().unwrap_or("unknown").to_owned();
                let checks = info[WORKER_FLAG].as_bool() == Some(true);
                let old = Version::parse(&version).map_or(migrating, |v| v < oldest());
                (old || (migrating && !checks)).then(|| {
                    let host = info["hostname"].as_str().unwrap_or("-");
                    let label = format!("{host} (#{}, {version})", row.worker_id);
                    (row.worker_id, (row.heartbeat_at, label))
                })
            })
            .collect()
    };
    let first = suspects(read().await?);
    if first.is_empty() {
        return Ok(Vec::new());
    }
    tracing::info!(replicas = ?first.values().map(|v| &v.1).collect::<Vec<_>>(), "checking whether older replicas are still running");
    let deadline = Instant::now() + watch;
    loop {
        tokio::time::sleep(Duration::from_secs(1).min(watch)).await;
        let current = suspects(read().await?);
        let live: Vec<_> = current
            .iter()
            .filter(|(id, (beat, _))| first.get(id).is_none_or(|(before, _)| before != beat))
            .map(|(_, (_, label))| label.clone())
            .collect();
        if !live.is_empty() {
            return Ok(live);
        }
        if Instant::now() < deadline {
            continue;
        }
        // Silent throughout: release them, so the next start need not watch and
        // one that does come back checks the schema first. A heartbeat arriving
        // just now prevents the release and shows in another look.
        let mut all = true;
        for (id, (beat, _)) in &current {
            all &= worker_ids::Entity::update_many()
                .col_expr(worker_ids::Column::HeartbeatAt, Expr::value(0_i64))
                .filter(worker_ids::Column::WorkerId.eq(*id))
                .filter(worker_ids::Column::HeartbeatAt.eq(*beat))
                .exec(db)
                .await?
                .rows_affected
                == 1;
        }
        if all {
            return Ok(live);
        }
    }
}

#[cfg(test)]
mod tests;
