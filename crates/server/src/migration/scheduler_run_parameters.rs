use super::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "scheduler_run_parameters_v1"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        if !m.has_column("scheduler_runs", "sealed_params").await? {
            m.alter_table(
                Table::alter()
                    .table(Alias::new("scheduler_runs"))
                    .add_column(long_text("sealed_params", m.get_database_backend()).null())
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Scheduler run parameters are retained on application rollback".into(),
        ))
    }
}
