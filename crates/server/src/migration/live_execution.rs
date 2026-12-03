//! Live execution tree: a relayed turn records the turn that relayed it, and
//! a message for a running turn (a steer) is kept until it is delivered or
//! becomes an ordinary queued message. Historical relays keep 0 (no caller
//! turn known) and are shown as their own roots; nothing is backfilled.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

pub(crate) const STEER_INDEX: &str = "idx_ai_turn_steers_turn_state";
pub(crate) const CALLER_INDEX: &str = "idx_ai_chat_turns_caller_turn";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let backend = m.get_database_backend();
        let number = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .default(0)
                .to_owned()
        };
        if !m.has_column("ai_chat_turns", "caller_turn_id").await? {
            m.alter_table(
                Table::alter()
                    .table(Alias::new("ai_chat_turns"))
                    .add_column(number("caller_turn_id"))
                    .to_owned(),
            )
            .await?;
        }
        if !m.has_index("ai_chat_turns", CALLER_INDEX).await? {
            m.create_index(
                Index::create()
                    .name(CALLER_INDEX)
                    .table(Alias::new("ai_chat_turns"))
                    .col(Alias::new("caller_turn_id"))
                    .to_owned(),
            )
            .await?;
        }
        let big = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .to_owned()
        };
        let mut steers = super::create_table("ai_turn_steers", backend);
        steers
            .col(big("id").primary_key().to_owned())
            .col(big("workspace_id"))
            .col(big("conversation_id"))
            .col(big("turn_id"))
            .col(super::long_text("text", backend).not_null().to_owned())
            .col(
                ColumnDef::new(Alias::new("state"))
                    .string_len(16)
                    .not_null(),
            )
            .col(big("created_at"))
            .col(number("created_by"))
            .col(big("updated_at"))
            .col(number("updated_by"));
        m.create_table(steers.to_owned()).await?;
        if !m.has_index("ai_turn_steers", STEER_INDEX).await? {
            m.create_index(
                Index::create()
                    .name(STEER_INDEX)
                    .table(Alias::new("ai_turn_steers"))
                    .col(Alias::new("turn_id"))
                    .col(Alias::new("state"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Execution links and steers are retained; automatic destructive rollback is not supported"
                .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm_migration::MigratorTrait;

    #[tokio::test]
    async fn live_execution_migration_adds_caller_turn_and_steer_table() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        crate::migration::Migrator::up(&db, None).await.unwrap();
        let m = SchemaManager::new(&db);
        assert!(
            m.has_column("ai_chat_turns", "caller_turn_id")
                .await
                .unwrap()
        );
        assert!(m.has_index("ai_chat_turns", CALLER_INDEX).await.unwrap());
        for column in [
            "id",
            "workspace_id",
            "conversation_id",
            "turn_id",
            "text",
            "state",
            "created_at",
            "created_by",
            "updated_at",
            "updated_by",
        ] {
            assert!(
                m.has_column("ai_turn_steers", column).await.unwrap(),
                "{column}"
            );
        }
        assert!(m.has_index("ai_turn_steers", STEER_INDEX).await.unwrap());
        // Running it again is harmless.
        Migration.up(&m).await.unwrap();
    }
}
