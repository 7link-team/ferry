//! The workspace file library and the knowledge index. Uploads made straight
//! to the library are kept (`origin = library`); documents can be drafts an
//! Agent's finished work proposed (`status = draft`, `source_item_id`); and,
//! when a workspace picks an embedding model, documents and text files are
//! split into chunks with vectors for semantic search. Only adds tables and
//! columns.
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
        let zero = |field: &str| big(field).default(0_i64).to_owned();
        let text = |field: &str, len: u32, default: &str| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .default(default)
                .to_owned()
        };
        for (table, column, def) in [
            ("collab_files", "origin", text("origin", 16, "")),
            ("knowledge_docs", "status", text("status", 16, "")),
            ("knowledge_docs", "source_item_id", zero("source_item_id")),
        ] {
            if !m.has_column(table, column).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .add_column(def)
                        .to_owned(),
                )
                .await?;
            }
        }
        // One row per workspace: the embedding model, when semantic search is on.
        let mut settings = super::create_table("knowledge_settings", backend);
        settings
            .col(big("workspace_id").primary_key().to_owned())
            .col(zero("provider_id"))
            .col(text("model", 200, ""))
            .col(zero("updated_at"))
            .col(zero("updated_by"));
        m.create_table(settings.to_owned()).await?;
        // What has been indexed: a source is re-indexed when its hash or the
        // model changes.
        let mut index = super::create_table("knowledge_index", backend);
        index
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(text("source_kind", 16, ""))
            .col(big("source_id"))
            .col(text("hash", 64, ""))
            .col(text("model", 200, ""))
            .col(text("state", 16, ""))
            .col(text("error", 500, ""))
            .col(zero("chunks"))
            .col(zero("updated_at"));
        m.create_table(index.to_owned()).await?;
        let mut chunks = super::create_table("knowledge_chunks", backend);
        chunks
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(text("source_kind", 16, ""))
            .col(big("source_id"))
            .col(zero("seq"))
            .col(super::long_text("text", backend).not_null().to_owned())
            .col(super::long_text("embedding", backend).not_null().to_owned())
            .col(text("model", 200, ""));
        m.create_table(chunks.to_owned()).await?;
        let indexes: [(&str, &str, &[&str]); 2] = [
            (
                "knowledge_index_source",
                "knowledge_index",
                &["workspace_id", "source_kind", "source_id"],
            ),
            (
                "knowledge_chunks_source",
                "knowledge_chunks",
                &["workspace_id", "source_kind", "source_id"],
            ),
        ];
        for (name, table, columns) in indexes {
            if !m.has_index(table, name).await? {
                let mut definition = Index::create();
                definition.name(name).table(Alias::new(table));
                for column in columns {
                    definition.col(Alias::new(*column));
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
