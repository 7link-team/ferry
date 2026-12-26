//! Which builds may use the shared database, and which one process may change it.
//!
//! Every start reads the applied migrations and `schema_state.oldest_version`,
//! the oldest build able to work with the current schema. Changing either is
//! done under one guard per database; see docs/design/ferry-high-availability.md.
use crate::entities::{locks, schema_state, worker_ids};
use anyhow::{Context, bail, ensure};
use sea_orm::{
    ActiveValue::Set, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait, entity::prelude::*,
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
const REVIEWED_MIGRATION: &str = "login_records_v1";
/// The oldest build that can run beside this one on this build's schema, at
/// every intermediate step of its migrations. Use the version being released
/// when any migration changes or removes what the previous release relies on.
const OLDEST_COMPATIBLE: &str = "0.20.0-alpha";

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
    if db.get_database_backend() == DbBackend::MySql && galera(db).await? {
        // Wait until this member has applied everything already committed.
        let tx = db.begin().await?;
        tx.execute_unprepared("SET SESSION wsrep_sync_wait = 1")
            .await?;
        let seen = read_from(&tx).await;
        tx.rollback().await?;
        return seen;
    }
    read_from(db).await
}
async fn galera(db: &DatabaseConnection) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::MySql,
            "SHOW GLOBAL VARIABLES LIKE 'wsrep_on'",
        ))
        .await?;
    Ok(match row {
        Some(row) => row.try_get_by_index::<String>(1)?.eq_ignore_ascii_case("on"),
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
    let floor = floor
        .map(|row| {
            Version::parse(&row.oldest_version)
                .map_err(|_| DbErr::Custom("schema_state.oldest_version is invalid".into()))
        })
        .transpose()?;
    Ok(Seen { applied, floor })
}

/// Refuses a database this build cannot use as it stands. Changes nothing.
pub async fn verify(db: &DatabaseConnection) -> anyhow::Result<()> {
    let plan = plan(&read(db).await?, &current(), &known())?;
    ensure!(
        plan.pending.is_empty(),
        "数据库尚未升级到当前版本，请先启动 Ferry 服务或运行 ferry-server admin migrate。"
    );
    Ok(())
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
    let backend = db.get_database_backend();
    ensure!(
        take_over.is_none() || backend == DbBackend::MySql,
        "--take-over 只用于 MySQL；其他数据库会自动接手。"
    );
    if backend == DbBackend::Sqlite {
        return sqlite(db).await;
    }
    if take_over.is_none() && !needed(db).await? {
        return Ok(InUse(None));
    }
    bootstrap(db).await?;
    if backend == DbBackend::Postgres {
        postgres(db).await?;
    } else {
        mysql(db, take_over).await?;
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

async fn postgres(db: &DatabaseConnection) -> anyhow::Result<()> {
    let mut progress = Progress::new();
    loop {
        let tx = db.begin().await?;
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
            if !needed(db).await? {
                return Ok(());
            }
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
        if prepare(db).await?.pending.is_empty() {
            tx.rollback().await?;
            return Ok(());
        }
        apply(&tx).await?;
        tx.commit().await?;
        return Ok(());
    }
}
async fn apply(tx: &DatabaseTransaction) -> anyhow::Result<()> {
    crate::migration::Migrator::up(tx, None)
        .await
        .context("数据库升级失败，改动已回滚；修复后重新运行当前版本")
}

async fn guard_owner(db: &DatabaseConnection) -> Result<Option<String>, DbErr> {
    Ok(locks::Entity::find_by_id(GUARD)
        .one(db)
        .await?
        .map(|row| row.owner))
}
/// The row never expires: MySQL may still be running a dead process's DDL.
async fn claim(db: &DatabaseConnection, owner: &str) -> Result<bool, DbErr> {
    let inserted = locks::Entity::insert(locks::ActiveModel {
        name: Set(GUARD.into()),
        owner: Set(owner.into()),
        acquired_at: Set(crate::db::now()),
        expires_at: Set(i64::MAX),
    })
    .exec_without_returning(db)
    .await;
    match inserted {
        Ok(_) => Ok(true),
        // Also covers an acknowledgement lost after the row was stored.
        Err(error) => match guard_owner(db).await? {
            Some(current) => Ok(current == owner),
            None if definite(&error) => Ok(false),
            None => Err(error),
        },
    }
}
async fn release(db: &DatabaseConnection, owner: &str) -> Result<(), DbErr> {
    locks::Entity::delete_many()
        .filter(locks::Column::Name.eq(GUARD))
        .filter(locks::Column::Owner.eq(owner))
        .exec(db)
        .await?;
    Ok(())
}
/// Did the statement certainly finish? After a lost connection it may still run.
fn definite(error: &DbErr) -> bool {
    use sea_orm::{RuntimeErr, sqlx};
    match error {
        DbErr::Exec(RuntimeErr::SqlxError(error)) | DbErr::Query(RuntimeErr::SqlxError(error)) => {
            match error.as_ref() {
                sqlx::Error::Database(error) => error
                    .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                    .is_none_or(|error| !matches!(error.number(), 1053 | 1927 | 2006 | 2013 | 3169)),
                _ => false,
            }
        }
        DbErr::Conn(_) | DbErr::ConnectionAcquire(_) => false,
        _ => true,
    }
}

async fn mysql(db: &DatabaseConnection, take_over: Option<TakeOver>) -> anyhow::Result<()> {
    let owner = uuid::Uuid::new_v4().simple().to_string();
    if let Some(request) = take_over {
        self::take_over(db, &owner, request).await?;
    } else {
        let mut progress = Progress::new();
        while !claim(db, &owner).await? {
            let holder = guard_owner(db).await?.unwrap_or_default();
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
            crate::migration::Migrator::up(db, None).await?;
        }
        anyhow::Ok(())
    }
    .await;
    let finished = match &result {
        Ok(()) => true,
        Err(error) => error.downcast_ref::<DbErr>().is_none_or(definite),
    };
    if finished {
        release(db, &owner).await?;
        return result.context("数据库升级失败；库结构可能已部分改动，不兼容的旧版本不能再启动。修复后重新运行当前版本，或恢复升级前的备份");
    }
    result.with_context(|| {
        format!("升级数据库时连接中断。确认旧语句已结束后运行：docker compose run --rm ferry admin migrate --take-over {owner}")
    })
}

async fn take_over(
    db: &DatabaseConnection,
    owner: &str,
    request: TakeOver,
) -> anyhow::Result<()> {
    ensure!(
        guard_owner(db).await?.as_deref() == Some(request.owner.as_str()),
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
    let changed = locks::Entity::update_many()
        .col_expr(locks::Column::Owner, Expr::value(owner))
        .col_expr(locks::Column::AcquiredAt, Expr::value(crate::db::now()))
        .filter(locks::Column::Name.eq(GUARD))
        .filter(locks::Column::Owner.eq(request.owner))
        .exec(db)
        .await?
        .rows_affected;
    ensure!(changed == 1, "数据库升级的持有者已变化，未接管。");
    Ok(())
}

async fn sqlite(db: &DatabaseConnection) -> anyhow::Result<InUse> {
    use fs2::FileExt;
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
        bootstrap(db).await?;
        prepare(db).await?;
        crate::migration::Migrator::up(db, None).await?;
        return Ok(InUse(None));
    }
    let mut name = PathBuf::from(path).canonicalize()?.into_os_string();
    name.push(".migrate.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(name)?;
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
    if raises(&seen) {
        set_floor(db, Some(&oldest())).await?;
    }
    if db.get_database_backend() != DbBackend::Sqlite {
        let live = excluded(db, !plan.pending.is_empty(), WATCH).await?;
        if !live.is_empty() {
            if raises(&seen) {
                set_floor(db, seen.floor.as_ref()).await?;
            }
            bail!(
                "以下 Ferry 副本与新版本不兼容且仍在运行，数据库未改动。请先停止它们：{}",
                live.join(", ")
            );
        }
    }
    Ok(plan)
}
async fn set_floor(db: &DatabaseConnection, version: Option<&Version>) -> Result<(), DbErr> {
    let Some(version) = version else {
        schema_state::Entity::delete_by_id(1).exec(db).await?;
        return Ok(());
    };
    schema_state::Entity::insert(schema_state::ActiveModel {
        id: Set(1),
        oldest_version: Set(version.to_string()),
        updated_at: Set(crate::db::now()),
        updated_by: Set(0),
    })
    .on_conflict(
        sea_orm::sea_query::OnConflict::column(schema_state::Column::Id)
            .update_columns([
                schema_state::Column::OldestVersion,
                schema_state::Column::UpdatedAt,
                schema_state::Column::UpdatedBy,
            ])
            .to_owned(),
    )
    .exec_without_returning(db)
    .await?;
    Ok(())
}

/// Replicas the target schema excludes that are seen heartbeating within
/// `watch`. Watching for a change avoids trusting any host's clock.
async fn excluded(
    db: &DatabaseConnection,
    migrating: bool,
    watch: Duration,
) -> anyhow::Result<Vec<String>> {
    let manager = SchemaManager::new(db);
    // Before `info` existed there was no way to identify a replica; those
    // releases are covered by the documented maintenance upgrade.
    if !manager.has_table("worker_ids").await? || !manager.has_column("worker_ids", "info").await? {
        return Ok(Vec::new());
    }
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
    let first = suspects(worker_ids::Entity::find().all(db).await?);
    if first.is_empty() {
        return Ok(Vec::new());
    }
    tracing::info!(replicas = ?first.values().map(|v| &v.1).collect::<Vec<_>>(), "checking whether older replicas are still running");
    let deadline = Instant::now() + watch;
    loop {
        tokio::time::sleep(Duration::from_secs(1).min(watch)).await;
        let live: Vec<_> = suspects(worker_ids::Entity::find().all(db).await?)
            .into_iter()
            .filter(|(id, (beat, _))| first.get(id).is_none_or(|(before, _)| before != beat))
            .map(|(_, (_, label))| label)
            .collect();
        if !live.is_empty() || Instant::now() >= deadline {
            return Ok(live);
        }
    }
}

#[cfg(test)]
mod tests;
