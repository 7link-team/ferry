//! Delivery planning: milestones hold iterations; tasks and defects sit in an
//! iteration, goals and requirements target a milestone. Only adds tables
//! and columns.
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
        for column in ["iteration_id", "milestone_id"] {
            if !m.has_column("work_items", column).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("work_items"))
                        .add_column(zero(column))
                        .to_owned(),
                )
                .await?;
            }
        }
        for (table, extra) in [("milestones", false), ("iterations", true)] {
            let mut create = super::create_table(table, backend);
            create
                .col(big("id").primary_key().to_owned())
                .col(big("workspace_id"))
                .col(
                    ColumnDef::new(Alias::new("name"))
                        .string_len(200)
                        .not_null(),
                )
                .col(
                    super::long_text("description", backend)
                        .not_null()
                        .to_owned(),
                )
                .col(text("status", 16, "planned"))
                .col(text("start_date", 10, ""))
                .col(text("due_date", 10, ""));
            if extra {
                create.col(zero("milestone_id"));
            }
            for audit in ["created", "updated", "deleted"] {
                create
                    .col(zero(&format!("{audit}_at")))
                    .col(zero(&format!("{audit}_by")));
            }
            m.create_table(create.to_owned()).await?;
        }
        let indexes: [(&str, &str, &[&str]); 4] = [
            (
                "work_items_iteration",
                "work_items",
                &["workspace_id", "iteration_id"],
            ),
            (
                "work_items_milestone",
                "work_items",
                &["workspace_id", "milestone_id"],
            ),
            (
                "milestones_workspace",
                "milestones",
                &["workspace_id", "deleted_at", "due_date"],
            ),
            (
                "iterations_milestone",
                "iterations",
                &["workspace_id", "milestone_id", "start_date"],
            ),
        ];
        for (index, table, columns) in indexes {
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
        for table in ["iterations", "milestones"] {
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
