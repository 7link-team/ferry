use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let name = "ai_chat_actions";
        let big = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let mut table = super::create_table(name, m.get_database_backend());
        table
            .col(big("id").primary_key().to_owned())
            .col(big("conversation_id"))
            .col(big("turn_id"))
            .col(
                ColumnDef::new(Alias::new("request_id"))
                    .string_len(128)
                    .not_null(),
            )
            .col(
                ColumnDef::new(Alias::new("state"))
                    .string_len(16)
                    .not_null()
                    .default("pending"),
            )
            .col(ColumnDef::new(Alias::new("payload")).text().not_null())
            .col(ColumnDef::new(Alias::new("targets")).text().not_null())
            .col(big("created_at"))
            .col(big("created_by").default(0).to_owned())
            .col(big("decided_at").default(0).to_owned())
            .col(big("decided_by").default(0).to_owned())
            .col(big("result_conversation_id").default(0).to_owned());
        m.create_table(table.to_owned()).await?;
        for (index, columns, unique) in [
            ("ai_chat_actions_request", ["turn_id", "request_id"], true),
            (
                "ai_chat_actions_recipient",
                ["conversation_id", "created_by"],
                false,
            ),
        ] {
            if !m.has_index(name, index).await? {
                let mut definition = Index::create();
                definition.name(index).table(Alias::new(name));
                for column in columns {
                    definition.col(Alias::new(column));
                }
                if unique {
                    definition.unique();
                }
                m.create_index(definition.to_owned()).await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        // Keep human decisions for a subsequent upgrade.
        Ok(())
    }
}
