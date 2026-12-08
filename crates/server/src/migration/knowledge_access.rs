//! Restricted knowledge-base nodes: `access` is empty (the whole workspace)
//! or `members` (only the listed members, plus the creator and managers);
//! everything below a restricted folder is restricted by it too. Only adds
//! columns.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for (column, len, default) in [("access", 16, ""), ("members", 4000, "[]")] {
            if !m.has_column("knowledge_docs", column).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("knowledge_docs"))
                        .add_column(
                            ColumnDef::new(Alias::new(column))
                                .string_len(len)
                                .not_null()
                                .default(default)
                                .to_owned(),
                        )
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
