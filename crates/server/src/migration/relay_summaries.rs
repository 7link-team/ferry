use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let name = "ai_relay_summaries";
        let big = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let mut table = super::create_table(name, m.get_database_backend());
        table
            .col(big("caller_turn_id").primary_key().to_owned())
            .col(big("conversation_id"))
            .col(big("workspace_id"));
        m.create_table(table.to_owned()).await?;
        if !m.has_index(name, "ai_relay_summaries_room").await? {
            m.create_index(
                Index::create()
                    .name("ai_relay_summaries_room")
                    .table(Alias::new(name))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
