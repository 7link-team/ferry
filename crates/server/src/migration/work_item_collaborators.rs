//! Collaborators: people and Agents working on an item besides its one
//! assignee, who stays answerable for it. Only adds a table.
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
        let mut create = super::create_table("work_item_collaborators", backend);
        create
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("work_item_id"))
            .col(
                ColumnDef::new(Alias::new("kind"))
                    .string_len(16)
                    .not_null()
                    .to_owned(),
            )
            .col(big("member_id"))
            .col(big("created_at"))
            .col(big("created_by"));
        m.create_table(create.to_owned()).await?;
        for (index, columns) in [
            ("work_item_collaborators_item", &["work_item_id"][..]),
            (
                "work_item_collaborators_member",
                &["workspace_id", "kind", "member_id"][..],
            ),
        ] {
            if !m.has_index("work_item_collaborators", index).await? {
                let mut definition = Index::create();
                definition
                    .name(index)
                    .table(Alias::new("work_item_collaborators"));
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
