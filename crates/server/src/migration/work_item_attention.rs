//! A work item can ask for a person: an Agent working on it in a
//! conversation marks it `attention = human` with a note (decide, approve,
//! claim it), and the conversation, the item and My work show the request
//! with quick actions until someone takes it. `origin_conversation_id` is
//! the conversation the work was tracked from; unlike the Agent's room
//! (`conversation_id`) it stays when the item is handed to someone else.
//! Only adds columns.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let text = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .default("")
                .to_owned()
        };
        let zero = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .default(0_i64)
                .to_owned()
        };
        for (column, def) in [
            ("attention", text("attention", 16)),
            ("attention_note", text("attention_note", 500)),
            ("attention_at", zero("attention_at")),
            ("attention_agent_id", zero("attention_agent_id")),
            ("origin_conversation_id", zero("origin_conversation_id")),
        ] {
            if !m.has_column("work_items", column).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("work_items"))
                        .add_column(def)
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }
}
