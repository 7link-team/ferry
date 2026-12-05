use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let big = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let name = "ai_external_agents";
        let mut agents = super::create_table(name, m.get_database_backend());
        agents
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(
                ColumnDef::new(Alias::new("name"))
                    .string_len(128)
                    .not_null(),
            )
            .col(
                ColumnDef::new(Alias::new("token_hash"))
                    .string_len(64)
                    .not_null()
                    .default(""),
            )
            .col(big("created_at"))
            .col(big("created_by").default(0).to_owned())
            .col(big("updated_at"))
            .col(big("updated_by").default(0).to_owned());
        m.create_table(agents.to_owned()).await?;
        if !m.has_index(name, "ai_external_agents_workspace").await? {
            m.create_index(
                Index::create()
                    .name("ai_external_agents_workspace")
                    .table(Alias::new(name))
                    .col(Alias::new("workspace_id"))
                    .to_owned(),
            )
            .await?;
        }
        let mut grants = super::create_table("ai_external_agent_rooms", m.get_database_backend());
        grants
            .col(big("conversation_id"))
            .col(big("agent_id"))
            .col(big("created_at"))
            .col(big("created_by").default(0).to_owned())
            .primary_key(
                Index::create()
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("agent_id")),
            );
        m.create_table(grants.to_owned()).await
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
