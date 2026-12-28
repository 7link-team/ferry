use super::{SchemaStatement, create_table, execute_schema};
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const TABLE: &str = "ai_chat_upload_receipts";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let mut table = create_table(TABLE, manager.get_database_backend());
        let mut key = Index::create();
        for name in ["workspace_id", "conversation_id", "owner_id", "share_id"] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer().not_null());
            key.col(Alias::new(name));
        }
        table
            .col(
                ColumnDef::new(Alias::new("upload_id"))
                    .string_len(36)
                    .not_null(),
            )
            .primary_key(key.col(Alias::new("upload_id")))
            .col(ColumnDef::new(Alias::new("file_id")).big_integer())
            .col(
                ColumnDef::new(Alias::new("created_at"))
                    .big_integer()
                    .not_null(),
            )
            .col(
                ColumnDef::new(Alias::new("created_by"))
                    .big_integer()
                    .not_null()
                    .default(0),
            );
        execute_schema(manager, SchemaStatement::Table(table)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new(TABLE)).to_owned())
            .await
    }
}
