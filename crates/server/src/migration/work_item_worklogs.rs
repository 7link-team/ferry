//! Time logged on work items: who spent how long on which day, with an
//! optional note. An Agent's turn logs itself once (`turn_id` is unique).
//! Only adds a table.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let backend = m.get_database_backend();
        let big = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let mut create = super::create_table("work_item_worklogs", backend);
        create
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("work_item_id"))
            .col(
                ColumnDef::new(Alias::new("author_kind"))
                    .string_len(16)
                    .not_null()
                    .to_owned(),
            )
            .col(big("author_id"))
            .col(
                ColumnDef::new(Alias::new("minutes"))
                    .integer()
                    .not_null()
                    .to_owned(),
            )
            .col(
                ColumnDef::new(Alias::new("work_date"))
                    .string_len(10)
                    .not_null()
                    .to_owned(),
            )
            .col(
                ColumnDef::new(Alias::new("note"))
                    .string_len(2000)
                    .not_null()
                    .to_owned(),
            )
            .col(
                ColumnDef::new(Alias::new("turn_id"))
                    .big_integer()
                    .null()
                    .to_owned(),
            )
            .col(big("created_at"))
            .col(big("created_by"))
            .col(big("updated_at"));
        m.create_table(create.to_owned()).await?;
        for (index, columns, unique) in [
            (
                "work_item_worklogs_item",
                &["workspace_id", "work_item_id"][..],
                false,
            ),
            ("work_item_worklogs_turn", &["turn_id"][..], true),
        ] {
            if !m.has_index("work_item_worklogs", index).await? {
                let mut definition = Index::create();
                definition
                    .name(index)
                    .table(Alias::new("work_item_worklogs"));
                for column in columns {
                    definition.col(Alias::new(*column));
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
