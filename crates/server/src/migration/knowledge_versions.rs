//! Earlier versions of knowledge base documents, saved on each change.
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
        let table = "knowledge_doc_versions";
        let mut create = super::create_table(table, backend);
        create
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("doc_id"))
            .col(
                ColumnDef::new(Alias::new("title"))
                    .string_len(200)
                    .not_null(),
            )
            .col(super::long_text("body", backend).not_null().to_owned())
            .col(big("created_at"))
            .col(big("created_by"));
        m.create_table(create.to_owned()).await?;
        if !m.has_index(table, "knowledge_doc_versions_doc").await? {
            m.create_index(
                Index::create()
                    .name("knowledge_doc_versions_doc")
                    .table(Alias::new(table))
                    .col(Alias::new("doc_id"))
                    .col(Alias::new("created_at"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        m.drop_table(
            Table::drop()
                .table(Alias::new("knowledge_doc_versions"))
                .if_exists()
                .to_owned(),
        )
        .await
    }
}
