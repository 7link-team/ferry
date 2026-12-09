//! A workspace's own file limits, set by a platform administrator. `config`
//! holds the limits that differ from the platform's: a missing key follows the
//! platform, `null` is unlimited, a number is the workspace's own limit.
//! Only adds a table.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let mut table = super::create_table("workspace_resource_limits", m.get_database_backend());
        table
            .col(
                ColumnDef::new(Alias::new("workspace_id"))
                    .big_integer()
                    .not_null()
                    .primary_key(),
            )
            .col(
                ColumnDef::new(Alias::new("config"))
                    .string_len(2000)
                    .not_null()
                    .default("{}"),
            )
            .col(
                ColumnDef::new(Alias::new("updated_at"))
                    .big_integer()
                    .not_null()
                    .default(0_i64),
            );
        m.create_table(table.to_owned()).await
    }
}
