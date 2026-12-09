//! Saved filter views of the work-item list: personal or shared with the
//! workspace, and each member's default view. Only adds tables.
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
        let mut views = super::create_table("work_item_views", backend);
        views
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("owner_id"))
            .col(
                ColumnDef::new(Alias::new("shared"))
                    .integer()
                    .not_null()
                    .default(0)
                    .to_owned(),
            )
            .col(
                ColumnDef::new(Alias::new("name"))
                    .string_len(64)
                    .not_null()
                    .to_owned(),
            )
            .col(super::long_text("filters", backend).not_null().to_owned())
            .col(big("created_at"))
            .col(big("created_by"))
            .col(big("updated_at"))
            .col(big("updated_by"));
        m.create_table(views.to_owned()).await?;
        let mut defaults = super::create_table("work_item_view_defaults", backend);
        defaults
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("user_id"))
            .col(big("view_id"))
            .col(big("updated_at"))
            .col(big("updated_by"));
        m.create_table(defaults.to_owned()).await?;
        for (table, index, columns, unique) in [
            (
                "work_item_views",
                "work_item_views_owner",
                &["workspace_id", "owner_id"][..],
                false,
            ),
            (
                "work_item_view_defaults",
                "work_item_view_defaults_user",
                &["workspace_id", "user_id"][..],
                true,
            ),
        ] {
            if !m.has_index(table, index).await? {
                let mut definition = Index::create();
                definition.name(index).table(Alias::new(table));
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
