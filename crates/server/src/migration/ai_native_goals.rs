use super::{SchemaStatement, create_table, execute_schema, long_text};
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const TABLE: &str = "ai_native_goals";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let backend = manager.get_database_backend();
        let mut table = create_table(TABLE, backend);
        for name in [
            "workspace_id",
            "conversation_id",
            "chat_agent_id",
            "turn_id",
        ] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer().not_null());
        }
        table
            .col(
                ColumnDef::new(Alias::new("native_session_id"))
                    .string_len(256)
                    .not_null(),
            )
            .col(long_text("goal", backend).not_null())
            .primary_key(
                Index::create()
                    .col(Alias::new("workspace_id"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("chat_agent_id")),
            );
        execute_schema(manager, SchemaStatement::Table(table)).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new(TABLE)).to_owned())
            .await
    }
}
