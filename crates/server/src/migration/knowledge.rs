//! Collaboration files (images, videos and attachments in descriptions and
//! documents) and the knowledge base's folder/document tree. Same DDL on
//! SQLite, MySQL and PostgreSQL.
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
        let zero = |field: &str| big(field).default(0).to_owned();
        let text = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .to_owned()
        };
        let files = "collab_files";
        let mut table = super::create_table(files, backend);
        table
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("owner_id"))
            .col(big("asset_id"))
            .col(big("size"))
            .col(text("name", 255))
            .col(text("mime", 128))
            .col(zero("created_at"));
        m.create_table(table.to_owned()).await?;

        let docs = "knowledge_docs";
        let mut table = super::create_table(docs, backend);
        table
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(zero("parent_id"))
            .col(text("kind", 8))
            .col(text("title", 200))
            .col(super::long_text("body", backend).not_null().to_owned());
        for audit in ["created", "updated", "deleted"] {
            table
                .col(zero(&format!("{audit}_at")))
                .col(zero(&format!("{audit}_by")));
        }
        m.create_table(table.to_owned()).await?;

        for (index, table, columns) in [
            (
                "collab_files_workspace",
                files,
                &["workspace_id", "created_at"][..],
            ),
            (
                "knowledge_docs_parent",
                docs,
                &["workspace_id", "deleted_at", "parent_id"][..],
            ),
        ] {
            if !m.has_index(table, index).await? {
                let mut definition = Index::create();
                definition.name(index).table(Alias::new(table));
                for column in columns {
                    definition.col(Alias::new(*column));
                }
                m.create_index(definition.to_owned()).await?;
            }
        }
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for table in ["knowledge_docs", "collab_files"] {
            m.drop_table(
                Table::drop()
                    .table(Alias::new(table))
                    .if_exists()
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }
}
