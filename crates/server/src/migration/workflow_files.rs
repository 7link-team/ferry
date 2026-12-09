//! Files workflow runs produce, by name: the file library lists them read-only
//! under each workflow and run. Files from runs before this table have no
//! recorded name and stay out of the list. Only adds a table.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let big = |field: &str| {
            ColumnDef::new(Alias::new(field))
                .big_integer()
                .not_null()
                .default(0_i64)
                .to_owned()
        };
        let text = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .default("")
                .to_owned()
        };
        let mut table = super::create_table("workflow_files", m.get_database_backend());
        table
            .col(
                ColumnDef::new(Alias::new("id"))
                    .big_integer()
                    .not_null()
                    .primary_key(),
            )
            .col(big("workspace_id"))
            .col(big("workflow_id"))
            .col(big("execution_id"))
            .col(text("node_id", 200))
            .col(big("asset_id"))
            .col(text("name", 400))
            .col(text("mime", 200))
            .col(big("size"))
            .col(big("created_at"));
        m.create_table(table.to_owned()).await?;
        if !m.has_index("workflow_files", "workflow_files_run").await? {
            m.create_index(
                Index::create()
                    .name("workflow_files_run")
                    .table(Alias::new("workflow_files"))
                    .col(Alias::new("workspace_id"))
                    .col(Alias::new("workflow_id"))
                    .col(Alias::new("execution_id"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }
}
