//! Extends import identity while retaining the previous namespace for existing rows.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = || Alias::new("work_item_imports");
        if !manager
            .has_column("work_item_imports", "source_instance")
            .await?
        {
            manager
                .alter_table(
                    Table::alter()
                        .table(table())
                        .add_column(
                            ColumnDef::new(Alias::new("source_instance"))
                                .string_len(128)
                                .not_null()
                                .default(""),
                        )
                        .to_owned(),
                )
                .await?;
        }
        if !manager
            .has_index("work_item_imports", "work_item_imports_instance_key")
            .await?
        {
            manager
                .create_index(
                    Index::create()
                        .name("work_item_imports_instance_key")
                        .table(table())
                        .col(Alias::new("workspace_id"))
                        .col(Alias::new("source"))
                        .col(Alias::new("source_instance"))
                        .col(Alias::new("external_key"))
                        .unique()
                        .to_owned(),
                )
                .await?;
        }
        if manager
            .has_index("work_item_imports", "work_item_imports_key")
            .await?
        {
            manager
                .drop_index(
                    Index::drop()
                        .name("work_item_imports_key")
                        .table(table())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Import instances require a forward migration".into(),
        ))
    }
}
