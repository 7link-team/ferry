//! The workspace file tree: directories and files under a workspace root and
//! each member's personal root, saved versions, the recycle bin, a per
//! workspace revision and replayable copy/move operations. Only adds tables;
//! library uploads join the tree when the tree is first read.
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
        let text = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .default("")
                .to_owned()
        };
        let mut nodes = super::create_table("file_nodes", backend);
        nodes
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(zero("parent_id"))
            .col(zero("root_id"))
            .col(text("scope", 16))
            .col(zero("owner_id"))
            .col(text("kind", 16))
            .col(text("name", 400))
            .col(text("name_key", 64))
            .col(text("ext", 255))
            .col(zero("current_version_id"))
            .col(zero("size"))
            .col(text("mime", 200))
            .col(zero("revision"))
            .col(text("state", 16))
            .col(
                ColumnDef::new(Alias::new("live_slot"))
                    .big_integer()
                    .null()
                    .to_owned(),
            )
            .col(zero("trash_batch_id"))
            .col(zero("trash_root"))
            .col(zero("created_by"))
            .col(zero("created_at"))
            .col(zero("updated_by"))
            .col(zero("updated_at"));
        m.create_table(nodes.to_owned()).await?;
        let mut versions = super::create_table("file_versions", backend);
        versions
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("node_id"))
            .col(zero("number"))
            .col(zero("file_id"))
            .col(zero("source_version_id"))
            .col(zero("created_by"))
            .col(zero("created_at"));
        m.create_table(versions.to_owned()).await?;
        let mut batches = super::create_table("file_trash_batches", backend);
        batches
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(zero("root_id"))
            .col(text("reason", 16))
            .col(text("state", 16))
            .col(zero("node_count"))
            .col(zero("root_count"))
            .col(zero("deleted_by"))
            .col(zero("deleted_at"))
            .col(zero("restored_at"));
        m.create_table(batches.to_owned()).await?;
        let mut spaces = super::create_table("file_spaces", backend);
        spaces
            .col(big("workspace_id").primary_key().to_owned())
            .col(zero("revision"));
        m.create_table(spaces.to_owned()).await?;
        let mut operations = super::create_table("file_operations", backend);
        operations
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(zero("user_id"))
            .col(text("idempotency_key", 128))
            .col(text("request_hash", 64))
            .col(super::long_text("result", backend).not_null().to_owned())
            .col(zero("created_at"));
        m.create_table(operations.to_owned()).await?;
        let indexes: [(&str, &str, &[&str], bool); 6] = [
            (
                "file_nodes_live_name",
                "file_nodes",
                &["workspace_id", "parent_id", "name_key", "live_slot"],
                true,
            ),
            (
                "file_nodes_parent",
                "file_nodes",
                &["parent_id", "state"],
                false,
            ),
            ("file_nodes_batch", "file_nodes", &["trash_batch_id"], false),
            (
                "file_nodes_root",
                "file_nodes",
                &["workspace_id", "root_id", "trash_root"],
                false,
            ),
            (
                "file_versions_node",
                "file_versions",
                &["node_id", "number"],
                false,
            ),
            (
                "file_operations_key",
                "file_operations",
                &["workspace_id", "user_id", "idempotency_key"],
                true,
            ),
        ];
        for (name, table, columns, unique) in indexes {
            if !m.has_index(table, name).await? {
                let mut definition = Index::create();
                definition.name(name).table(Alias::new(table));
                if unique {
                    definition.unique();
                }
                for column in columns {
                    definition.col(Alias::new(*column));
                }
                m.create_index(definition.to_owned()).await?;
            }
        }
        if !m.has_index("file_versions", "file_versions_file").await? {
            m.create_index(
                Index::create()
                    .name("file_versions_file")
                    .table(Alias::new("file_versions"))
                    .col(Alias::new("file_id"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
