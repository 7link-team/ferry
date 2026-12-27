use super::*;
use sea_orm::{ConnectionTrait, Statement};

#[derive(DeriveMigrationName)]
pub struct Migration;

const COLUMNS: [&str; 6] = [
    "client_kind",
    "client_version",
    "client_build",
    "client_info",
    "client_changed_at",
    "client_changed_by",
];

pub(super) fn statements(backend: DbBackend) -> impl Iterator<Item = SchemaStatement> {
    COLUMNS.into_iter().map(move |name| {
        let mut column = ColumnDef::new(Alias::new(name));
        match name {
            "client_kind" => column.string_len(7).null(),
            "client_version" => column.string_len(38).null(),
            "client_build" => column.string_len(64).null(),
            "client_info" => {
                column = long_text(name, backend);
                column.null()
            }
            _ => column.big_integer().not_null().default(0),
        };
        SchemaStatement::Column(
            "sessions",
            name,
            Table::alter()
                .table(Alias::new("sessions"))
                .add_column(column)
                .to_owned(),
        )
    })
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for statement in statements(m.get_database_backend()) {
            execute_schema(m, statement).await?;
        }
        Ok(())
    }

    // Explicit down discards the snapshots. Application rollback keeps the columns.
    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        if m.get_database_backend() == DbBackend::Sqlite {
            let row = m
                .get_connection()
                .query_one_raw(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT sqlite_version() AS version".to_owned(),
                ))
                .await?
                .ok_or_else(|| DbErr::Custom("Missing SQLite version".into()))?;
            let version: String = row.try_get("", "version")?;
            if !semver::Version::parse(&version).is_ok_and(|v| v >= semver::Version::new(3, 35, 0))
            {
                return Err(DbErr::Custom(
                    "DROP COLUMN requires SQLite 3.35 or later".into(),
                ));
            }
        }
        for name in COLUMNS.into_iter().rev() {
            if m.has_column("sessions", name).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("sessions"))
                        .drop_column(Alias::new(name))
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct PreviousMigrator;

    #[async_trait::async_trait]
    impl MigratorTrait for PreviousMigrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            let mut migrations = Migrator::migrations();
            // Later migrations stay: they do not depend on these columns.
            let all = migrations.len();
            migrations.retain(|migration| migration.name() != Migration.name());
            assert_eq!(migrations.len() + 1, all);
            migrations
        }
    }

    #[tokio::test]
    async fn rollback_registration_preserves_columns_and_supports_reupgrade() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        PreviousMigrator::up(&db, None).await.unwrap();
        Migrator::up(&db, None).await.unwrap();
        db.execute_unprepared(
            "INSERT INTO sessions (id, user_id, token_hash, created_at, seen_at, expires_at, ip, user_agent, \
             client_kind, client_version, client_changed_by) \
             VALUES (17, 23, 'rollback-fixture', 1, 1, 2, '', '', 'desktop', '1.2.3', 23)",
        )
        .await
        .unwrap();
        assert!(PreviousMigrator::up(&db, None).await.is_err());

        // Verify the documented rollback against the preceding migration graph.
        assert_eq!(Migration.name(), "client_info");
        let result = db
            .execute_unprepared("DELETE FROM seaql_migrations WHERE version = 'client_info'")
            .await
            .unwrap();
        assert_eq!(result.rows_affected(), 1);
        PreviousMigrator::up(&db, None).await.unwrap();
        let schema = SchemaManager::new(&db);
        for name in COLUMNS {
            assert!(schema.has_column("sessions", name).await.unwrap());
        }
        Migrator::up(&db, None).await.unwrap();
        assert!(
            Migrator::get_pending_migrations(&db)
                .await
                .unwrap()
                .is_empty()
        );
        let row = db
            .query_one_raw(Statement::from_string(
                db.get_database_backend(),
                "SELECT client_kind, client_version, client_changed_by FROM sessions WHERE id = 17",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<String>("", "client_kind").unwrap(), "desktop");
        assert_eq!(
            row.try_get::<String>("", "client_version").unwrap(),
            "1.2.3"
        );
        assert_eq!(row.try_get::<i64>("", "client_changed_by").unwrap(), 23);
    }

    #[tokio::test]
    async fn resumes_after_partial_ddl_without_backfill() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared(
            "CREATE TABLE sessions (id BIGINT PRIMARY KEY, client_kind VARCHAR(7) NULL)",
        )
        .await
        .unwrap();
        db.execute_unprepared("INSERT INTO sessions (id) VALUES (1)")
            .await
            .unwrap();
        let m = SchemaManager::new(&db);
        Migration.up(&m).await.unwrap();
        Migration.up(&m).await.unwrap();
        let row = db
            .query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT * FROM sessions WHERE id=1".to_owned(),
            ))
            .await
            .unwrap()
            .unwrap();
        for key in [
            "client_kind",
            "client_version",
            "client_build",
            "client_info",
        ] {
            assert_eq!(row.try_get::<Option<String>>("", key).unwrap(), None);
        }
        for key in ["client_changed_at", "client_changed_by"] {
            assert_eq!(row.try_get::<i64>("", key).unwrap(), 0);
        }
    }
}
