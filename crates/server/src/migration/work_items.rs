//! Collaboration work items (goals, tasks, defects) and their append-only
//! history. Same DDL on SQLite, MySQL and PostgreSQL; the unique index is not
//! conditional, so a logically deleted row keeps its number.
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
        let text = |field: &str, len: u32, default: &str| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .default(default)
                .to_owned()
        };
        let items = "work_items";
        let mut table = super::create_table(items, backend);
        table
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("number"))
            .col(ColumnDef::new(Alias::new("kind")).string_len(16).not_null())
            .col(zero("parent_id"))
            .col(
                ColumnDef::new(Alias::new("title"))
                    .string_len(200)
                    .not_null(),
            )
            .col(
                super::long_text("description", backend)
                    .not_null()
                    .to_owned(),
            )
            .col(text("status", 16, "todo"))
            .col(text("priority", 8, "medium"))
            .col(text("severity", 8, ""))
            .col(text("assignee_kind", 8, ""))
            .col(zero("assignee_id"))
            .col(text("start_date", 10, ""))
            .col(text("due_date", 10, ""))
            .col(
                ColumnDef::new(Alias::new("estimate_minutes"))
                    .integer()
                    .not_null()
                    .default(0),
            )
            .col(text("blocked_reason", 500, ""))
            .col(zero("conversation_id"))
            .col(ColumnDef::new(Alias::new("rank")).string_len(32).not_null());
        for audit in ["created", "updated", "closed", "deleted"] {
            table
                .col(zero(&format!("{audit}_at")))
                .col(zero(&format!("{audit}_by")));
        }
        m.create_table(table.to_owned()).await?;

        let events = "work_item_events";
        let mut table = super::create_table(events, backend);
        table
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("work_item_id"))
            .col(
                ColumnDef::new(Alias::new("action"))
                    .string_len(16)
                    .not_null(),
            )
            .col(super::long_text("detail", backend).not_null().to_owned())
            .col(zero("created_at"))
            .col(zero("created_by"));
        m.create_table(table.to_owned()).await?;

        let indexes: [(&str, &str, &[&str], bool); 6] = [
            (
                "work_items_number",
                items,
                &["workspace_id", "number"],
                true,
            ),
            (
                "work_items_status",
                items,
                &["workspace_id", "deleted_at", "status"],
                false,
            ),
            (
                "work_items_parent",
                items,
                &["workspace_id", "parent_id"],
                false,
            ),
            (
                "work_items_assignee",
                items,
                &["workspace_id", "assignee_kind", "assignee_id"],
                false,
            ),
            (
                "work_items_conversation",
                items,
                &["conversation_id"],
                false,
            ),
            (
                "work_item_events_item",
                events,
                &["work_item_id", "created_at"],
                false,
            ),
        ];
        for (index, table, columns, unique) in indexes {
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

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for table in ["work_item_events", "work_items"] {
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
