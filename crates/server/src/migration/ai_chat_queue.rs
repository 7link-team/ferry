//! Durable messages waiting in a private conversation.
use super::{create_table, long_text};
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        const TABLE: &str = "ai_chat_queue";
        let backend = manager.get_database_backend();
        let mut table = create_table(TABLE, backend);
        table.col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        );
        for name in [
            "workspace_id",
            "conversation_id",
            "position",
            "model_revision_id",
            "created_at",
            "updated_at",
        ] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer().not_null());
        }
        for (name, length) in [("client_id", 128), ("state", 16), ("approval_mode", 16)] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .string_len(length)
                    .not_null(),
            );
        }
        for name in ["reason", "editing_token"] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .string_len(64)
                    .not_null()
                    .default(""),
            );
        }
        for name in ["prompt", "attachments"] {
            table.col(long_text(name, backend).not_null());
        }
        for name in [
            "reply_to",
            "turn_id",
            "steer_id",
            "editing_until",
            "created_by",
            "updated_by",
        ] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .big_integer()
                    .not_null()
                    .default(0_i64),
            );
        }
        table.col(
            ColumnDef::new(Alias::new("version"))
                .big_integer()
                .not_null()
                .default(1_i64),
        );
        manager.create_table(table).await?;
        for (name, columns, unique) in [
            (
                "uq_ai_chat_queue_client",
                &["conversation_id", "client_id"][..],
                true,
            ),
            (
                "idx_ai_chat_queue_order",
                &["conversation_id", "state", "position"][..],
                false,
            ),
            (
                "idx_ai_chat_queue_state",
                &["state", "updated_at"][..],
                false,
            ),
        ] {
            if !manager.has_index(TABLE, name).await? {
                let mut index = Index::create();
                index.name(name).table(Alias::new(TABLE));
                for column in columns {
                    index.col(Alias::new(*column));
                }
                if unique {
                    index.unique();
                }
                manager.create_index(index.to_owned()).await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Unsent messages are retained on application rollback".into(),
        ))
    }
}
