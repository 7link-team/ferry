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
        let mut table = super::create_table("ai_worker_delegations", m.get_database_backend());
        table
            .col(big("turn_id").primary_key().to_owned())
            .col(big("conversation_id"))
            .col(ColumnDef::new(Alias::new("mode")).string_len(16).not_null())
            .col(big("created_at"))
            .col(big("created_by").default(0).to_owned())
            .col(big("revoked_at").default(0).to_owned())
            .col(big("revoked_by").default(0).to_owned())
            .col(big("replacement_turn_id").default(0).to_owned());
        m.create_table(table.to_owned()).await?;
        if !m
            .has_index(
                "ai_worker_delegations",
                "ai_worker_delegations_conversation",
            )
            .await?
        {
            m.create_index(
                Index::create()
                    .name("ai_worker_delegations_conversation")
                    .table(Alias::new("ai_worker_delegations"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;
        }
        let sessions = "ai_chat_api_sessions";
        let old_identity = "ai_chat_api_sessions_identity";
        let new_identity = "ai_chat_api_sessions_delegation_identity";
        if !m.has_column(sessions, "delegation_turn_id").await? {
            m.alter_table(
                Table::alter()
                    .table(Alias::new(sessions))
                    .add_column(big("delegation_turn_id").default(0).to_owned())
                    .to_owned(),
            )
            .await?;
        }
        if !m.has_index(sessions, new_identity).await? {
            m.create_index(
                Index::create()
                    .name(new_identity)
                    .table(Alias::new(sessions))
                    .unique()
                    .col(Alias::new("workspace_id"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("agent_id"))
                    .col(Alias::new("delegation_turn_id"))
                    .to_owned(),
            )
            .await?;
        }
        if m.has_index(sessions, old_identity).await? {
            m.drop_index(
                Index::drop()
                    .name(old_identity)
                    .table(Alias::new(sessions))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Worker delegation and revocation records must be retained".into(),
        ))
    }
}
