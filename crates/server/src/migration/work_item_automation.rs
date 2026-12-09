//! Automation rules of work items (when → if → then) and the log of every
//! time one ran. Only adds tables.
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
        let string = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .to_owned()
        };
        let mut rules = super::create_table("work_item_rules", backend);
        rules
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(string("name", 64))
            .col(
                ColumnDef::new(Alias::new("enabled"))
                    .integer()
                    .not_null()
                    .default(1)
                    .to_owned(),
            )
            .col(
                super::long_text("trigger_config", backend)
                    .not_null()
                    .to_owned(),
            )
            .col(
                super::long_text("conditions", backend)
                    .not_null()
                    .to_owned(),
            )
            .col(super::long_text("actions", backend).not_null().to_owned())
            .col(
                super::long_text("source_text", backend)
                    .not_null()
                    .to_owned(),
            )
            .col(big("created_at"))
            .col(big("created_by"))
            .col(big("updated_at"))
            .col(big("updated_by"));
        m.create_table(rules.to_owned()).await?;
        let mut runs = super::create_table("work_item_rule_runs", backend);
        runs.col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("rule_id"))
            .col(string("rule_name", 64))
            .col(big("work_item_id"))
            .col(big("work_item_number"))
            .col(string("trigger_name", 32))
            .col(string("trigger_key", 64))
            .col(
                ColumnDef::new(Alias::new("depth"))
                    .integer()
                    .not_null()
                    .default(0)
                    .to_owned(),
            )
            .col(string("result", 16))
            .col(super::long_text("error", backend).not_null().to_owned())
            .col(super::long_text("detail", backend).not_null().to_owned())
            .col(big("created_at"))
            .col(big("created_by"));
        m.create_table(runs.to_owned()).await?;
        for (table, index, columns) in [
            (
                "work_item_rules",
                "work_item_rules_workspace",
                &["workspace_id", "enabled"][..],
            ),
            (
                "work_item_rule_runs",
                "work_item_rule_runs_workspace",
                &["workspace_id", "created_at"][..],
            ),
            (
                "work_item_rule_runs",
                "work_item_rule_runs_once",
                &["rule_id", "work_item_id", "trigger_key"][..],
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

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
