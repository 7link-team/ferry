//! Test management in collaboration: a library of test cases, test plans
//! for an iteration or milestone, the cases each plan runs, and every
//! recorded result. Only adds tables.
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
                .default(0)
                .to_owned()
        };
        let string = |field: &str, len: u32| {
            ColumnDef::new(Alias::new(field))
                .string_len(len)
                .not_null()
                .to_owned()
        };
        let audit = |table: &mut TableCreateStatement, deletable: bool| {
            table
                .col(big("created_at"))
                .col(big("created_by"))
                .col(big("updated_at"))
                .col(big("updated_by"));
            if deletable {
                table.col(big("deleted_at")).col(big("deleted_by"));
            }
        };

        let mut cases = super::create_table("test_cases", backend);
        cases
            .col(
                ColumnDef::new(Alias::new("id"))
                    .big_integer()
                    .not_null()
                    .primary_key()
                    .to_owned(),
            )
            .col(big("workspace_id"))
            .col(string("title", 200))
            .col(string("module", 64))
            .col(
                super::long_text("preconditions", backend)
                    .not_null()
                    .to_owned(),
            )
            .col(super::long_text("steps", backend).not_null().to_owned())
            .col(string("priority", 16))
            .col(big("requirement_id"))
            .col(super::long_text("tags", backend).not_null().to_owned());
        audit(&mut cases, true);
        m.create_table(cases.to_owned()).await?;

        let mut plans = super::create_table("test_plans", backend);
        plans
            .col(
                ColumnDef::new(Alias::new("id"))
                    .big_integer()
                    .not_null()
                    .primary_key()
                    .to_owned(),
            )
            .col(big("workspace_id"))
            .col(string("name", 200))
            .col(big("iteration_id"))
            .col(big("milestone_id"));
        audit(&mut plans, true);
        m.create_table(plans.to_owned()).await?;

        let mut members = super::create_table("test_plan_cases", backend);
        members
            .col(
                ColumnDef::new(Alias::new("id"))
                    .big_integer()
                    .not_null()
                    .primary_key()
                    .to_owned(),
            )
            .col(big("workspace_id"))
            .col(big("plan_id"))
            .col(big("case_id"))
            .col(big("created_at"))
            .col(big("created_by"));
        m.create_table(members.to_owned()).await?;

        let mut results = super::create_table("test_results", backend);
        results
            .col(
                ColumnDef::new(Alias::new("id"))
                    .big_integer()
                    .not_null()
                    .primary_key()
                    .to_owned(),
            )
            .col(big("workspace_id"))
            .col(big("plan_id"))
            .col(big("case_id"))
            .col(string("result", 16))
            .col(string("note", 2000))
            .col(string("executor_kind", 16))
            .col(big("executor_id"))
            .col(big("defect_id"))
            .col(big("executed_at"))
            .col(big("executed_by"))
            .col(big("updated_at"))
            .col(big("updated_by"));
        m.create_table(results.to_owned()).await?;

        for (table, index, columns, unique) in [
            (
                "test_cases",
                "test_cases_workspace",
                &["workspace_id", "deleted_at"][..],
                false,
            ),
            (
                "test_cases",
                "test_cases_requirement",
                &["workspace_id", "requirement_id"][..],
                false,
            ),
            (
                "test_plans",
                "test_plans_workspace",
                &["workspace_id", "deleted_at"][..],
                false,
            ),
            (
                "test_plan_cases",
                "test_plan_cases_once",
                &["plan_id", "case_id"][..],
                true,
            ),
            (
                "test_results",
                "test_results_plan",
                &["workspace_id", "plan_id"][..],
                false,
            ),
            (
                "test_results",
                "test_results_case",
                &["workspace_id", "case_id"][..],
                false,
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
