use super::create_table;
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const TABLE: &str = "ai_chat_drafts";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let backend = manager.get_database_backend();
        let mut table = create_table(TABLE, backend);
        for name in [
            "conversation_id",
            "user_id",
            "workspace_id",
            "created_at",
            "updated_at",
        ] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer().not_null());
        }
        for (name, default) in [("version", 1_i64), ("created_by", 0), ("updated_by", 0)] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .big_integer()
                    .not_null()
                    .default(default),
            );
        }
        let mut body = ColumnDef::new(Alias::new("body"));
        if backend == sea_orm::DbBackend::MySql {
            body.custom("mediumtext");
        } else {
            body.text();
        }
        table.col(body.not_null()).primary_key(
            Index::create()
                .col(Alias::new("conversation_id"))
                .col(Alias::new("user_id")),
        );
        for (field, parent) in [
            ("conversation_id", "ai_conversations"),
            ("user_id", "users"),
        ] {
            table.foreign_key(
                ForeignKey::create()
                    .name(format!("fk_chat_drafts_{field}"))
                    .from(Alias::new(TABLE), Alias::new(field))
                    .to(Alias::new(parent), Alias::new("id"))
                    .on_delete(ForeignKeyAction::Cascade),
            );
        }
        manager.create_table(table).await?;
        if !manager
            .has_index(TABLE, "idx_ai_chat_drafts_updated")
            .await?
        {
            manager
                .create_index(
                    Index::create()
                        .name("idx_ai_chat_drafts_updated")
                        .table(Alias::new(TABLE))
                        .col(Alias::new("updated_at"))
                        .to_owned(),
                )
                .await?;
        }
        // The legacy direct steer route needs a durable receipt across retries and nodes.
        if !manager.has_column("ai_turn_steers", "client_id").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new("ai_turn_steers"))
                        .add_column(
                            ColumnDef::new(Alias::new("client_id"))
                                .string_len(128)
                                .null(),
                        )
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager.has_column("ai_turn_steers", "client_id").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new("ai_turn_steers"))
                        .drop_column(Alias::new("client_id"))
                        .to_owned(),
                )
                .await?;
        }
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new(TABLE))
                    .if_exists()
                    .to_owned(),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn p4_drafts_migration_round_trip_keeps_legacy_steers_table() {
        let (_dir, db) = crate::lock::tests::database().await;
        let manager = SchemaManager::new(&db);
        assert!(
            manager
                .has_index(TABLE, "idx_ai_chat_drafts_updated")
                .await
                .unwrap()
        );
        Migration.down(&manager).await.unwrap();
        assert!(!manager.has_table(TABLE).await.unwrap());
        assert!(manager.has_table("ai_turn_steers").await.unwrap());
        assert!(
            !manager
                .has_column("ai_turn_steers", "client_id")
                .await
                .unwrap()
        );
        Migration.down(&manager).await.unwrap();
        Migration.up(&manager).await.unwrap();
        assert!(
            manager
                .has_column("ai_turn_steers", "client_id")
                .await
                .unwrap()
        );
        assert!(
            manager
                .has_index(TABLE, "idx_ai_chat_drafts_updated")
                .await
                .unwrap()
        );
    }
}

#[cfg(test)]
mod mysql_down_tests {
    use super::*;

    #[tokio::test]
    async fn mysql_down_can_resume_after_dropping_the_steer_column() {
        let Ok(url) = std::env::var("FERRY_DRAFTS_TEST_MYSQL") else {
            eprintln!("SKIP MySQL draft rollback: FERRY_DRAFTS_TEST_MYSQL is unset");
            return;
        };
        let db = sea_orm::Database::connect(url).await.unwrap();
        let manager = SchemaManager::new(&db);
        assert!(!manager.has_table(TABLE).await.unwrap());
        assert!(
            !manager.has_table("ai_turn_steers").await.unwrap(),
            "use an empty, dedicated test database"
        );
        for name in [TABLE, "ai_turn_steers"] {
            let mut table = create_table(name, manager.get_database_backend());
            table.col(ColumnDef::new(Alias::new("id")).big_integer().primary_key());
            manager.create_table(table).await.unwrap();
        }
        // The table remains but MySQL has already committed dropping the column.
        Migration.down(&manager).await.unwrap();
        Migration.down(&manager).await.unwrap();
        assert!(!manager.has_table(TABLE).await.unwrap());
        assert!(manager.has_table("ai_turn_steers").await.unwrap());
        manager
            .drop_table(Table::drop().table(Alias::new("ai_turn_steers")).to_owned())
            .await
            .unwrap();
    }
}
