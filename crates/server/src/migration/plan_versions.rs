//! An optional version label (1.0.0, 0.3) on milestones and iterations, shown
//! on the roadmap. Existing rows get an empty label.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["milestones", "iterations"] {
            if !manager.has_column(table, "version").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new(table))
                            .add_column(
                                ColumnDef::new(Alias::new("version"))
                                    .string_len(40)
                                    .not_null()
                                    .default(""),
                            )
                            .to_owned(),
                    )
                    .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Plan versions are retained; automatic destructive rollback is not supported".into(),
        ))
    }
}
