use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let name = "ai_chat_reminders";
        let big = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let mut table = super::create_table(name, m.get_database_backend());
        table.col(big("id").primary_key().to_owned());
        for column in [
            "workspace_id",
            "conversation_id",
            "turn_id",
            "requested_due_at",
            "due_at",
            "created_at",
            "updated_at",
        ] {
            table.col(big(column));
        }
        for column in [
            "requested_due_by",
            "due_by",
            "created_by",
            "triggered_at",
            "triggered_by",
            "updated_by",
        ] {
            table.col(big(column).default(0).to_owned());
        }
        table
            .col(big("version").default(1).to_owned())
            .col(
                ColumnDef::new(Alias::new("request_id"))
                    .string_len(128)
                    .not_null(),
            )
            .col(
                ColumnDef::new(Alias::new("title"))
                    .string_len(256)
                    .not_null(),
            )
            .col(
                ColumnDef::new(Alias::new("state"))
                    .string_len(16)
                    .not_null()
                    .default("scheduled"),
            );
        m.create_table(table.to_owned()).await?;
        for (index, columns, unique) in [
            ("ai_chat_reminders_request", ["turn_id", "request_id"], true),
            ("ai_chat_reminders_due", ["state", "due_at"], false),
            (
                "ai_chat_reminders_recipient",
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
        Ok(())
    }
}
