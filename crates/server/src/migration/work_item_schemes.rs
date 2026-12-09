//! Custom fields and status workflows per work item kind. A scheme row holds
//! a kind's field definitions and workflow as JSON (no row: no custom fields,
//! built-in flow); field values live one row per item; `work_items.stage` is
//! the item's workflow status ("" without a workflow), while `status` keeps
//! the built-in category progress and reports read. Adds two tables and a
//! column; nothing existing changes.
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

        let mut schemes = super::create_table("work_item_schemes", backend);
        schemes
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(ColumnDef::new(Alias::new("kind")).string_len(16).not_null())
            .col(super::long_text("fields", backend).not_null().to_owned())
            .col(super::long_text("workflow", backend).not_null().to_owned())
            .col(zero("created_at"))
            .col(zero("created_by"))
            .col(zero("updated_at"))
            .col(zero("updated_by"));
        m.create_table(schemes.to_owned()).await?;
        if !m
            .has_index("work_item_schemes", "work_item_schemes_kind")
            .await?
        {
            m.create_index(
                Index::create()
                    .name("work_item_schemes_kind")
                    .table(Alias::new("work_item_schemes"))
                    .col(Alias::new("workspace_id"))
                    .col(Alias::new("kind"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        }

        let mut values = super::create_table("work_item_field_values", backend);
        values
            .col(big("work_item_id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(super::long_text("data", backend).not_null().to_owned())
            .col(zero("updated_at"))
            .col(zero("updated_by"));
        m.create_table(values.to_owned()).await?;

        if !m.has_column("work_items", "stage").await? {
            m.alter_table(
                Table::alter()
                    .table(Alias::new("work_items"))
                    .add_column(
                        ColumnDef::new(Alias::new("stage"))
                            .string_len(40)
                            .not_null()
                            .default(""),
                    )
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
