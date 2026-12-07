//! Account self-service security: login session device details, personal API
//! tokens and password history. Only adds tables and columns.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for (column, length) in [("ip", 64), ("user_agent", 255)] {
            if !m.has_column("sessions", column).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("sessions"))
                        .add_column(
                            ColumnDef::new(Alias::new(column))
                                .string_len(length)
                                .not_null()
                                .default(""),
                        )
                        .to_owned(),
                )
                .await?;
            }
        }
        let big = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let stamp = |field: &str| big(field).default(0_i64).to_owned();
        let backend = m.get_database_backend();
        let mut tokens = super::create_table("api_tokens", backend);
        tokens
            .col(big("id").primary_key().to_owned())
            .col(big("user_id"))
            .col(big("workspace_id"))
            .col(ColumnDef::new(Alias::new("name")).string_len(80).not_null())
            .col(
                ColumnDef::new(Alias::new("token_hash"))
                    .string_len(64)
                    .not_null(),
            )
            .col(
                ColumnDef::new(Alias::new("prefix"))
                    .string_len(16)
                    .not_null(),
            )
            .col(stamp("expires_at"))
            .col(stamp("last_used_at"))
            .col(stamp("created_at"))
            .col(stamp("created_by"))
            .col(stamp("revoked_at"))
            .col(stamp("revoked_by"))
            .index(
                Index::create()
                    .name("api_tokens_hash")
                    .unique()
                    .col(Alias::new("token_hash")),
            );
        m.create_table(tokens.to_owned()).await?;
        let mut history = super::create_table("password_history", backend);
        history
            .col(big("id").primary_key().to_owned())
            .col(big("user_id"))
            .col(
                ColumnDef::new(Alias::new("password_hash"))
                    .string_len(255)
                    .not_null(),
            )
            .col(stamp("created_at"))
            .col(stamp("created_by"));
        m.create_table(history.to_owned()).await?;
        for (table, name, columns) in [
            ("api_tokens", "api_tokens_user", &["user_id"][..]),
            (
                "password_history",
                "password_history_user",
                &["user_id", "created_at"][..],
            ),
        ] {
            if !m.has_index(table, name).await? {
                let mut index = Index::create();
                index.name(name).table(Alias::new(table));
                for column in columns {
                    index.col(Alias::new(*column));
                }
                m.create_index(index.to_owned()).await?;
            }
        }
        Ok(())
    }

    /// Dropping these tables would silently revoke every API token and forget
    /// password history, so rollback is refused once either holds rows.
    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let conn = m.get_connection();
        for table in ["api_tokens", "password_history"] {
            if m.has_table(table).await?
                && conn
                    .query_one_raw(sea_orm::Statement::from_string(
                        m.get_database_backend(),
                        format!("SELECT id FROM {table} LIMIT 1"),
                    ))
                    .await?
                    .is_some()
            {
                return Err(DbErr::Custom(format!(
                    "Revoke and remove {table} rows before rollback"
                )));
            }
        }
        for table in ["api_tokens", "password_history"] {
            m.drop_table(
                Table::drop()
                    .if_exists()
                    .table(Alias::new(table))
                    .to_owned(),
            )
            .await?;
        }
        for column in ["user_agent", "ip"] {
            if m.has_column("sessions", column).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("sessions"))
                        .drop_column(Alias::new(column))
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
    use sea_orm::{ConnectionTrait, Database, DbBackend, Statement};

    #[tokio::test]
    async fn adds_security_tables_keeps_sessions_and_is_repeatable() {
        let db = Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared(
            "CREATE TABLE sessions (id BIGINT PRIMARY KEY, token_hash VARCHAR(255) NOT NULL, user_id BIGINT NOT NULL, workspace_id BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, seen_at BIGINT NOT NULL, expires_at BIGINT NOT NULL)",
        )
        .await
        .unwrap();
        db.execute_unprepared("INSERT INTO sessions VALUES (1,'h',7,0,1,2,3)")
            .await
            .unwrap();
        let m = SchemaManager::new(&db);
        Migration.up(&m).await.unwrap();
        Migration.up(&m).await.unwrap();
        let row = db
            .query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT user_id, ip, user_agent FROM sessions WHERE id=1",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<i64>("", "user_id").unwrap(), 7);
        assert_eq!(row.try_get::<String>("", "ip").unwrap(), "");
        assert_eq!(row.try_get::<String>("", "user_agent").unwrap(), "");
        db.execute_unprepared(
            "INSERT INTO api_tokens (id,user_id,workspace_id,name,token_hash,prefix) VALUES (1,7,9,'ci','abc','fy_pat_abcde')",
        )
        .await
        .unwrap();
        let token = db
            .query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT expires_at,last_used_at,created_at,created_by,revoked_at,revoked_by FROM api_tokens",
            ))
            .await
            .unwrap()
            .unwrap();
        for column in [
            "expires_at",
            "last_used_at",
            "created_at",
            "created_by",
            "revoked_at",
            "revoked_by",
        ] {
            assert_eq!(token.try_get::<i64>("", column).unwrap(), 0, "{column}");
        }
        // The token hash is unique.
        assert!(
            db.execute_unprepared(
                "INSERT INTO api_tokens (id,user_id,workspace_id,name,token_hash,prefix) VALUES (2,7,9,'ci','abc','x')",
            )
            .await
            .is_err()
        );
        db.execute_unprepared(
            "INSERT INTO password_history (id,user_id,password_hash) VALUES (1,7,'$argon2id$x')",
        )
        .await
        .unwrap();
        for index in [
            ("api_tokens", "api_tokens_user"),
            ("password_history", "password_history_user"),
        ] {
            assert!(m.has_index(index.0, index.1).await.unwrap(), "{index:?}");
        }
        assert!(Migration.down(&m).await.is_err(), "rollback keeps tokens");
        db.execute_unprepared("DELETE FROM api_tokens")
            .await
            .unwrap();
        db.execute_unprepared("DELETE FROM password_history")
            .await
            .unwrap();
        Migration.down(&m).await.unwrap();
        Migration.up(&m).await.unwrap();
    }
}
