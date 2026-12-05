use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let name = "ai_shared_channels";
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
            .col(big("source_workspace_id"))
            .col(big("target_workspace_id"))
            .col(
                ColumnDef::new(Alias::new("state"))
                    .string_len(16)
                    .not_null()
                    .default("pending"),
            )
            .col(ColumnDef::new(Alias::new("member_ids")).text().not_null())
            .col(big("created_at"))
            .col(big("created_by").default(0).to_owned())
            .col(big("updated_at"))
            .col(big("updated_by").default(0).to_owned())
            .col(big("version").default(1).to_owned());
        m.create_table(table.to_owned()).await?;
        for (index, columns, unique) in [
            (
                "ai_shared_channels_target",
                ["target_workspace_id", "state"],
                false,
            ),
            (
                "ai_shared_channels_room",
                ["conversation_id", "target_workspace_id"],
                true,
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
        Ok(())
    }
}
