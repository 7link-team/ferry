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

#[cfg(test)]
pub(crate) mod tests {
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
