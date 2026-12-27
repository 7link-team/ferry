use super::*;

pub struct Migration;

const TABLES: [&str; 6] = [
    "ai_chat_queue",
    "ai_turns",
    "ai_turn_steers",
    "deployment_revisions",
    "repository_analysis_jobs",
    "work_items",
];
const COLUMN: &str = "api_token_origin";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "machine_job_origin_v1"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for table in TABLES {
            if !m.has_column(table, COLUMN).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .add_column(
                            ColumnDef::new(Alias::new(COLUMN))
                                .big_integer()
                                .not_null()
                                .default(0_i64),
                        )
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for table in TABLES.into_iter().rev() {
            if m.has_column(table, COLUMN).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .drop_column(Alias::new(COLUMN))
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }
}
