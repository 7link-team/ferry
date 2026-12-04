//! Distributed scheduler: built-in task settings, one run log for every
//! trigger, and the node (worker id + process boot) that owns a running cron
//! run, deployment revision or alert delivery, so orphans can be recovered
//! without restarting anything.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let backend = m.get_database_backend();
        let big = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .default(0)
                .to_owned()
        };
        let text = |name: &str, len: u32| {
            ColumnDef::new(Alias::new(name))
                .string_len(len)
                .not_null()
                .default("")
                .to_owned()
        };
        let mut tasks = super::create_table("scheduler_tasks", backend);
        tasks
            .col(
                ColumnDef::new(Alias::new("key"))
                    .string_len(64)
                    .not_null()
                    .primary_key(),
            )
            .col(big("enabled"))
            .col(text("schedule_kind", 16))
            .col(text("schedule", 128))
            .col(text("timezone", 64))
            .col(text("routing", 32))
            .col(big("timeout_ms"))
            .col(big("max_retries"))
            .col(big("retry_delay_ms"))
            .col(big("log_success"))
            .col(super::long_text("params", backend).not_null().to_owned())
            .col(big("next_trigger_at"))
            .col(
                super::long_text("assignment", backend)
                    .not_null()
                    .to_owned(),
            )
            .col(big("removed"))
            .col(big("version"))
            .col(big("updated_at"))
            .col(big("updated_by"));
        m.create_table(tasks).await?;
        let mut runs = super::create_table("scheduler_runs", backend);
        runs.col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        )
        .col(text("task_kind", 16))
        .col(text("task_key", 64))
        .col(big("job_id"))
        .col(big("workspace_id"))
        .col(text("trigger", 16))
        .col(big("node"))
        .col(text("node_boot", 64))
        .col(big("shard_index"))
        .col(big("shard_total"))
        .col(text("state", 16))
        .col(big("scheduled_at"))
        .col(big("dispatched_at"))
        .col(big("started_at"))
        .col(big("finished_at"))
        .col(big("attempt"))
        .col(super::long_text("message", backend).not_null().to_owned())
        .col(big("ref_id"))
        .col(big("triggered_by"));
        m.create_table(runs).await?;
        for (name, columns) in [
            ("idx_scheduler_runs_node_state", &["node", "state"][..]),
            (
                "idx_scheduler_runs_task",
                &["task_kind", "task_key", "scheduled_at"][..],
            ),
            (
                "idx_scheduler_runs_job",
                &["workspace_id", "job_id", "scheduled_at"][..],
            ),
            ("idx_scheduler_runs_state", &["state", "scheduled_at"][..]),
        ] {
            if !m.has_index("scheduler_runs", name).await? {
                let mut index = Index::create();
                index.name(name).table(Alias::new("scheduler_runs"));
                for column in columns {
                    index.col(Alias::new(*column));
                }
                m.create_index(index.to_owned()).await?;
            }
        }
        for (table, node, boot) in [
            ("cron_runs", "node", "node_boot"),
            ("deployment_revisions", "node", "node_boot"),
            ("alert_events", "delivery_node", "delivery_boot"),
        ] {
            if !m.has_column(table, node).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .add_column(big(node))
                        .to_owned(),
                )
                .await?;
            }
            if !m.has_column(table, boot).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .add_column(text(boot, 64))
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _m: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use sea_orm_migration::{MigratorTrait, SchemaManager};

    #[tokio::test]
    async fn scheduler_migration_adds_tables_and_owner_columns() {
        let (_dir, db) = crate::lock::tests::database().await;
        let m = SchemaManager::new(&db);
        assert!(m.has_table("scheduler_tasks").await.unwrap());
        assert!(m.has_table("scheduler_runs").await.unwrap());
        for (table, column) in [
            ("cron_runs", "node"),
            ("cron_runs", "node_boot"),
            ("deployment_revisions", "node"),
            ("deployment_revisions", "node_boot"),
            ("alert_events", "delivery_node"),
            ("alert_events", "delivery_boot"),
        ] {
            assert!(
                m.has_column(table, column).await.unwrap(),
                "{table}.{column}"
            );
        }
        for index in [
            "idx_scheduler_runs_node_state",
            "idx_scheduler_runs_task",
            "idx_scheduler_runs_job",
            "idx_scheduler_runs_state",
        ] {
            assert!(
                m.has_index("scheduler_runs", index).await.unwrap(),
                "{index}"
            );
        }
        crate::migration::Migrator::up(&db, None).await.unwrap();
    }
}
