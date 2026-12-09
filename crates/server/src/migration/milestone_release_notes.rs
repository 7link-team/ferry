//! Release notes on a milestone: Markdown drafted from its finished work and
//! edited by people or an Agent. Existing milestones have none.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !manager.has_column("milestones", "release_notes").await? {
            let backend = manager.get_database_backend();
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new("milestones"))
                        .add_column(super::long_text("release_notes", backend).null().to_owned())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Release notes are retained; automatic destructive rollback is not supported".into(),
        ))
    }
}
