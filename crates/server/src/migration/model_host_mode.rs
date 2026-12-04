//! A CLI model's host mode ("dynamic" | "fixed") and the fixed host's working
//! directory ("" = a Runner-managed directory per conversation).
use sea_orm_migration::prelude::*;
#[derive(DeriveMigrationName)]
pub struct Migration;
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for (name, length, default) in [("host_mode", 16, "dynamic"), ("cwd", 1024, "")] {
            if !m.has_column("ai_model_profiles", name).await? {
                m.alter_table(
                    Table::alter()
                        .table(Alias::new("ai_model_profiles"))
                        .add_column(
                            ColumnDef::new(Alias::new(name))
                                .string_len(length)
                                .not_null()
                                .default(default),
                        )
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }
    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom("不自动删除业务数据".into()))
    }
}
