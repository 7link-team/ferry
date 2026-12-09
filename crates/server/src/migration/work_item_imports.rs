//! Where imported work items came from: the original key (e.g. `PROJ-123`)
//! per source, so importing the same file again updates instead of
//! duplicating. Only adds a table.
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
        let text = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .to_owned()
        };
        let mut create = super::create_table("work_item_imports", backend);
        create
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(text("source", 16))
            .col(text("external_key", 128))
            .col(big("work_item_id"))
            .col(big("created_at"))
            .col(big("created_by"))
            .col(big("updated_at"))
            .col(big("updated_by"));
        m.create_table(create.to_owned()).await?;
        for (index, columns, unique) in [
            (
                "work_item_imports_key",
                &["workspace_id", "source", "external_key"][..],
                true,
            ),
            (
                "work_item_imports_item",
                &["workspace_id", "work_item_id"][..],
                false,
            ),
        ] {
            if !m.has_index("work_item_imports", index).await? {
                let mut definition = Index::create();
                definition
                    .name(index)
                    .table(Alias::new("work_item_imports"));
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
