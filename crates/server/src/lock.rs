//! Portable conflict-safe INSERT-then-UPDATE locks. Callers release explicitly, or roll back
//! the enclosing transaction on error (worker allocation uses that path).
use sea_orm::{
    ActiveValue::Set, Condition, IntoActiveModel, QueryFilter, QuerySelect, entity::prelude::*,
};

use crate::entities::locks::{ActiveModel, Column, Entity, Model};

pub async fn acquire(
    db: &impl ConnectionTrait,
    name: &str,
    owner: &str,
    now: i64,
    ttl: i64,
) -> Result<bool, DbErr> {
    if ttl <= 0 {
        return Err(DbErr::Custom("lock TTL must be positive".into()));
    }
    let expires = now
        .checked_add(ttl)
        .ok_or_else(|| DbErr::Custom("lock expiry overflow".into()))?;
    // Nodes polling a shared key mostly find it held by someone else. Answer
    // that from a plain read, without an UPDATE or locking read that would
    // queue behind the holder. A stale snapshot can only report "busy" too
    // early, the same answer contention gives; any other state goes on below.
    // Not on SQLite: a transaction that reads first cannot later wait for the
    // single writer lock ("database is locked"), and it has no row locks to
    // avoid anyway.
    if db.get_database_backend() != sea_orm::DatabaseBackend::Sqlite
        && Entity::find_by_id(name)
            .one(db)
            .await?
            .is_some_and(|row| row.owner != owner && row.expires_at >= now)
    {
        return Ok(false);
    }
    // Insert before updating: an UPDATE of a missing key takes a MySQL RR gap
    // lock, so concurrent inserts of different lock names can deadlock.
    Entity::insert(
        Model {
            name: name.into(),
            owner: owner.into(),
            acquired_at: now,
            expires_at: expires,
        }
        .into_active_model(),
    )
    .on_conflict_do_nothing()
    .exec_without_returning(db)
    .await?;
    let changed = Entity::update_many()
        .col_expr(Column::Owner, Expr::value(owner))
        .col_expr(Column::AcquiredAt, Expr::value(now))
        .col_expr(Column::ExpiresAt, Expr::value(expires))
        .filter(Column::Name.eq(name))
        .filter(
            Condition::any()
                .add(Column::Owner.eq(owner))
                .add(Column::ExpiresAt.lt(now)),
        )
        .exec(db)
        .await?
        .rows_affected;
    if changed == 1 {
        return Ok(true);
    }
    // A duplicate must not abort PostgreSQL callers' enclosing transactions.
    // Check ownership instead of affected rows: MySQL's no-op upsert may report
    // a matched row. A locking read also sees current ownership under MySQL RR.
    Ok(Entity::find_by_id(name)
        .lock_exclusive()
        .one(db)
        .await?
        .is_some_and(|row| row.owner == owner))
}
/// Content object I/O fences use one database clock for acquisition and renewal.
/// The ordinary host-timestamp lock API retains its existing scheduling policy.
pub(crate) async fn acquire_live(
    db: &impl ConnectionTrait,
    name: &str,
    owner: &str,
    ttl: i64,
) -> Result<bool, DbErr> {
    if ttl <= 0 {
        return Err(DbErr::Custom("lock TTL must be positive".into()));
    }
    // A placeholder is only an insert-before-update rendezvous. Claiming the
    // owner and live interval is one SQL statement evaluated after any waits.
    Entity::insert(
        Model {
            name: name.into(),
            owner: owner.into(),
            acquired_at: 0,
            expires_at: 0,
        }
        .into_active_model(),
    )
    .on_conflict_do_nothing()
    .exec_without_returning(db)
    .await?;
    let now = crate::db::now_expr(db.get_database_backend());
    let changed = Entity::update_many()
        .col_expr(Column::Owner, Expr::value(owner))
        .col_expr(Column::AcquiredAt, now.clone())
        .col_expr(
            Column::ExpiresAt,
            sea_orm::sea_query::ExprTrait::add(now.clone(), ttl),
        )
        .filter(Column::Name.eq(name))
        .filter(Condition::any().add(Column::Owner.eq(owner)).add(
            sea_orm::sea_query::ExprTrait::lt(Expr::col(Column::ExpiresAt), now),
        ))
        .exec(db)
        .await?
        .rows_affected;
    if changed == 1 {
        return Ok(true);
    }
    // MySQL may report a no-op UPDATE as zero; check live ownership under lock.
    Ok(Entity::find_by_id(name)
        .filter(Column::Owner.eq(owner))
        .filter(sea_orm::sea_query::ExprTrait::gte(
            Expr::col(Column::ExpiresAt),
            crate::db::now_expr(db.get_database_backend()),
        ))
        .lock_exclusive()
        .one(db)
        .await?
        .is_some())
}

pub async fn release(db: &impl ConnectionTrait, name: &str, owner: &str) -> Result<u64, DbErr> {
    Ok(Entity::delete_many()
        .filter(Column::Name.eq(name))
        .filter(Column::Owner.eq(owner))
        .exec(db)
        .await?
        .rows_affected)
}
pub async fn renew(
    db: &impl ConnectionTrait,
    name: &str,
    owner: &str,
    now: i64,
    ttl: i64,
) -> Result<u64, DbErr> {
    if ttl <= 0 {
        return Err(DbErr::Custom("lock TTL must be positive".into()));
    }
    let expires = now
        .checked_add(ttl)
        .ok_or_else(|| DbErr::Custom("lock expiry overflow".into()))?;
    Ok(Entity::update_many()
        .set(ActiveModel {
            expires_at: Set(expires),
            ..Default::default()
        })
        .filter(Column::Name.eq(name))
        .filter(Column::Owner.eq(owner))
        .exec(db)
        .await?
        .rows_affected)
}

/// A long-running I/O owner must not resurrect a lease after its fence expired.
pub async fn renew_live(
    db: &impl ConnectionTrait,
    name: &str,
    owner: &str,
    ttl: i64,
) -> Result<u64, DbErr> {
    if ttl <= 0 {
        return Err(DbErr::Custom("lock TTL must be positive".into()));
    }
    let now = crate::db::now_expr(db.get_database_backend());
    Ok(Entity::update_many()
        .col_expr(
            Column::ExpiresAt,
            sea_orm::sea_query::ExprTrait::add(now.clone(), ttl),
        )
        .filter(Column::Name.eq(name))
        .filter(Column::Owner.eq(owner))
        .filter(sea_orm::sea_query::ExprTrait::gte(
            Expr::col(Column::ExpiresAt),
            now,
        ))
        .exec(db)
        .await?
        .rows_affected)
}

/// Takes a lock that never expires, for work whose effects can outlive its
/// process, such as DDL the database is still running. Only the owner or an
/// operator who knows the owner is gone ends it.
pub(crate) async fn claim_until_released(
    db: &sea_orm::DatabaseConnection,
    name: &str,
    owner: &str,
) -> Result<bool, DbErr> {
    let mut attempt = 0;
    loop {
        let inserted = Entity::insert(ActiveModel {
            name: Set(name.into()),
            owner: Set(owner.into()),
            acquired_at: Set(crate::db::now()),
            expires_at: Set(i64::MAX),
        })
        .exec_without_returning(db)
        .await;
        let error = match inserted {
            Ok(_) => return Ok(true),
            Err(error) => error,
        };
        // Its own row when an earlier acknowledgement was lost.
        if duplicate(&error) {
            return Ok(holder(db, name).await?.as_deref() == Some(owner));
        }
        // Lost a conflict with another cluster member, or no answer: only
        // another insert tells whether the row exists.
        if attempt == 10 || (definite(&error) && !conflict(&error)) {
            return Err(error);
        }
        attempt += 1;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
pub(crate) async fn holder(
    db: &sea_orm::DatabaseConnection,
    name: &str,
) -> Result<Option<String>, DbErr> {
    Ok(Entity::find_by_id(name).one(db).await?.map(|row| row.owner))
}
/// Hands the lock over if `from` still holds it.
pub(crate) async fn transfer(
    db: &sea_orm::DatabaseConnection,
    name: &str,
    from: &str,
    to: &str,
) -> Result<bool, DbErr> {
    let changed = Entity::update_many()
        .col_expr(Column::Owner, Expr::value(to))
        .col_expr(Column::AcquiredAt, Expr::value(crate::db::now()))
        .filter(Column::Name.eq(name))
        .filter(Column::Owner.eq(from))
        .exec(db)
        .await?
        .rows_affected;
    Ok(changed == 1)
}
pub(crate) fn duplicate(error: &DbErr) -> bool {
    matches!(
        error.sql_err(),
        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
    )
}
/// Did the statement certainly finish? After a lost connection it may still run.
pub(crate) fn definite(error: &DbErr) -> bool {
    match error {
        DbErr::Exec(sea_orm::RuntimeErr::SqlxError(source))
        | DbErr::Query(sea_orm::RuntimeErr::SqlxError(source)) => {
            matches!(
                source.as_ref(),
                sea_orm::sqlx::Error::Database(database)
                    if !database.code().as_deref().is_some_and(unknown_sqlstate)
            )
                && !mysql_code(error)
                    .is_some_and(|code| matches!(code, 1053 | 1927 | 2006 | 2013 | 3169))
        }
        DbErr::Conn(_) | DbErr::ConnectionAcquire(_) => false,
        _ => true,
    }
}

fn unknown_sqlstate(code: &str) -> bool {
    code.starts_with("08") || matches!(code, "40003" | "57P01" | "57P02")
}

/// MySQL rolled the statement back in favour of a concurrent one.
pub(crate) fn conflict(error: &DbErr) -> bool {
    mysql_code(error).is_some_and(|code| matches!(code, 1205 | 1213))
}
fn mysql_code(error: &DbErr) -> Option<u16> {
    use sea_orm::{RuntimeErr, sqlx};
    let (DbErr::Exec(RuntimeErr::SqlxError(error)) | DbErr::Query(RuntimeErr::SqlxError(error))) =
        error
    else {
        return None;
    };
    let sqlx::Error::Database(error) = error.as_ref() else {
        return None;
    };
    error
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .map(|error| error.number())
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn connection_and_shutdown_sqlstates_do_not_prove_rollback() {
        for code in ["08006", "40003", "57P01", "57P02"] {
            assert!(super::unknown_sqlstate(code));
        }
        for code in ["23505", "40001", "40P01"] {
            assert!(!super::unknown_sqlstate(code));
        }
    }

    #[tokio::test]
    async fn a_lock_without_expiry_reports_failures_instead_of_waiting() {
        let (_dir, db) = database().await;
        assert!(claim_until_released(&db, "x", "a").await.unwrap());
        assert!(claim_until_released(&db, "x", "a").await.unwrap());
        assert!(!claim_until_released(&db, "x", "b").await.unwrap());
        assert!(!transfer(&db, "x", "b", "c").await.unwrap());
        assert!(transfer(&db, "x", "a", "b").await.unwrap());
        assert_eq!(holder(&db, "x").await.unwrap().as_deref(), Some("b"));
        // The database refuses the write itself, held or not.
        db.execute_unprepared(
            "CREATE TRIGGER refuse BEFORE INSERT ON locks BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .await
        .unwrap();
        assert!(claim_until_released(&db, "x", "a").await.is_err());
        release(&db, "x", "b").await.unwrap();
        assert!(claim_until_released(&db, "x", "a").await.is_err());
    }
    use super::*;
    use sea_orm::{Database, DatabaseConnection};
    use sea_orm_migration::MigratorTrait;
    pub async fn database() -> (tempfile::TempDir, DatabaseConnection) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!(
            "sqlite://{}?mode=rwc",
            dir.path().join("test.sqlite").display()
        );
        let db = Database::connect(url).await.unwrap();
        crate::migration::Migrator::up(&db, None).await.unwrap();
        (dir, db)
    }
    #[tokio::test]
    async fn a_lock_held_elsewhere_is_refused_without_a_write_and_taken_once_expired() {
        let (_dir, db) = database().await;
        let now = crate::db::now();
        assert!(acquire(&db, "shared", "a", now, 30_000).await.unwrap());
        assert!(!acquire(&db, "shared", "b", now + 1, 30_000).await.unwrap());
        let row = Entity::find_by_id("shared")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.owner.as_str(), row.expires_at), ("a", now + 30_000));
        // The holder renews; another owner takes it after expiry.
        assert!(acquire(&db, "shared", "a", now + 10, 30_000).await.unwrap());
        assert!(
            acquire(&db, "shared", "b", now + 40_011, 30_000)
                .await
                .unwrap()
        );
        let row = Entity::find_by_id("shared")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.owner.as_str(), row.expires_at), ("b", now + 70_011));
    }
    #[tokio::test]
    async fn content_clock_acquisition_is_live_after_a_database_writer_wait() {
        use sea_orm::TransactionTrait;
        let (_dir, db) = database().await;
        let blocking = db.begin().await.unwrap();
        assert!(
            acquire(&blocking, "writer", "held", crate::db::now(), 60000)
                .await
                .unwrap()
        );
        let (acquired, released_at) =
            tokio::join!(acquire_live(&db, "content-clock", "first", 1000), async {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                blocking.commit().await.unwrap();
                crate::db::now()
            });
        assert!(acquired.unwrap());
        let row = Entity::find_by_id("content-clock")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert!(
            row.acquired_at >= released_at - 100,
            "acquisition used a timestamp captured before waiting"
        );
        assert!(row.expires_at >= released_at + 900);
        assert!(
            !acquire_live(&db, "content-clock", "another-host", 1000)
                .await
                .unwrap()
        );
        assert_eq!(
            renew_live(&db, "content-clock", "another-host", 1000)
                .await
                .unwrap(),
            0
        );
        Entity::update_many()
            .col_expr(Column::ExpiresAt, Expr::value(crate::db::now() - 1))
            .filter(Column::Name.eq("content-clock"))
            .exec(&db)
            .await
            .unwrap();
        assert_eq!(
            renew_live(&db, "content-clock", "first", 1000)
                .await
                .unwrap(),
            0
        );
        assert!(
            acquire_live(&db, "content-clock", "successor", 1000)
                .await
                .unwrap()
        );
        assert_eq!(release(&db, "content-clock", "first").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn concurrent_acquisition_has_one_winner() {
        let (_dir, db) = database().await;
        let (a, b) = tokio::join!(
            acquire(&db, "test", "a", 1000, 100),
            acquire(&db, "test", "b", 1000, 100)
        );
        assert_ne!(a.unwrap(), b.unwrap());
    }
    #[tokio::test]
    async fn non_owner_cannot_release_or_renew() {
        let (_dir, db) = database().await;
        assert!(acquire(&db, "test", "a", 1000, 100).await.unwrap());
        assert_eq!(release(&db, "test", "b").await.unwrap(), 0);
        assert_eq!(renew(&db, "test", "b", 1000, 500).await.unwrap(), 0);
        let row = Entity::find_by_id("test").one(&db).await.unwrap().unwrap();
        assert_eq!(row.owner, "a");
        assert_eq!(row.expires_at, 1100);
        assert!(!acquire(&db, "test", "b", 1100, 100).await.unwrap());
        assert_eq!(renew(&db, "test", "a", 1050, 100).await.unwrap(), 1);
        assert!(!acquire(&db, "test", "b", 1101, 100).await.unwrap());
        assert!(acquire(&db, "test", "b", 1151, 100).await.unwrap());
        assert_eq!(release(&db, "test", "a").await.unwrap(), 0);
        assert_eq!(release(&db, "test", "b").await.unwrap(), 1);
        assert!(acquire(&db, "test", "a", 1151, 100).await.unwrap());
    }

    #[tokio::test]
    async fn contention_does_not_abort_the_enclosing_transaction() {
        use sea_orm::TransactionTrait;
        let (_dir, db) = database().await;
        assert!(acquire(&db, "occupied", "first", 1000, 100).await.unwrap());
        let tx = db.begin().await.unwrap();
        assert!(!acquire(&tx, "occupied", "second", 1000, 100).await.unwrap());
        assert!(
            acquire(&tx, "available", "second", 1000, 100)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        assert_eq!(
            Entity::find_by_id("occupied")
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .owner,
            "first"
        );
        assert_eq!(
            Entity::find_by_id("available")
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .owner,
            "second"
        );
    }
}
