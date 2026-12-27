use super::{SchemaStatement, create_table, execute_schema};
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const TABLE: &str = "ai_step_outputs";
const INDEX: &str = "idx_ai_step_outputs_conversation";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let mut table = create_table(TABLE, manager.get_database_backend());
        for name in [
            "turn_id",
            "workspace_id",
            "conversation_id",
            "created_at",
            "updated_at",
        ] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer().not_null());
        }
        for name in ["created_by", "updated_by"] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .big_integer()
                    .not_null()
                    .default(0_i64),
            );
        }
        table
            .col(
                ColumnDef::new(Alias::new("item_id"))
                    .string_len(256)
                    .not_null(),
            )
            .col(ColumnDef::new(Alias::new("body")).text().not_null())
            .col(
                ColumnDef::new(Alias::new("truncated"))
                    .boolean()
                    .not_null()
                    .default(false),
            )
            .primary_key(
                Index::create()
                    .col(Alias::new("turn_id"))
                    .col(Alias::new("item_id")),
            );
        execute_schema(manager, SchemaStatement::Table(table)).await?;
        execute_schema(
            manager,
            SchemaStatement::Index(
                TABLE,
                INDEX,
                Index::create()
                    .name(INDEX)
                    .table(Alias::new(TABLE))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            ),
        )
        .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new(TABLE)).to_owned())
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::ai_step_outputs as outputs;
    use sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter};

    async fn exercise(db: &sea_orm::DatabaseConnection) {
        let manager = SchemaManager::new(db);
        Migration.up(&manager).await.unwrap();
        manager
            .drop_index(
                Index::drop()
                    .name(INDEX)
                    .table(Alias::new(TABLE))
                    .to_owned(),
            )
            .await
            .unwrap();
        assert!(manager.has_table(TABLE).await.unwrap());
        assert!(!manager.has_index(TABLE, INDEX).await.unwrap());
        Migration.up(&manager).await.unwrap();
        Migration.up(&manager).await.unwrap();
        assert!(manager.has_index(TABLE, INDEX).await.unwrap());
        for item in ["Item", "item"] {
            outputs::Entity::insert(
                outputs::Model {
                    turn_id: 1,
                    item_id: item.into(),
                    workspace_id: 2,
                    conversation_id: 3,
                    body: "tail\n".into(),
                    truncated: false,
                    created_at: 1,
                    updated_at: 1,
                    created_by: 0,
                    updated_by: 0,
                }
                .into_active_model(),
            )
            .exec_without_returning(db)
            .await
            .unwrap();
        }
        assert_eq!(outputs::Entity::find().all(db).await.unwrap().len(), 2);
        outputs::Entity::delete_many()
            .filter(outputs::Column::ConversationId.eq(3_i64))
            .exec(db)
            .await
            .unwrap();
        assert!(outputs::Entity::find().all(db).await.unwrap().is_empty());
        Migration.down(&manager).await.unwrap();
        assert!(!manager.has_table(TABLE).await.unwrap());
    }

    #[tokio::test]
    async fn e3_migration_resumes_after_the_table_before_the_index() {
        let (_dir, db) = crate::lock::tests::database().await;
        exercise(&db).await;
        assert!(
            SchemaManager::new(&db)
                .has_table("ai_chat_drafts")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn e3_migration_resumes_on_server_databases() {
        for key in ["FERRY_E3_TEST_POSTGRES", "FERRY_E3_TEST_MYSQL"] {
            let Ok(url) = std::env::var(key) else {
                eprintln!("SKIP e3 migration: {key} is unset");
                continue;
            };
            let db = sea_orm::Database::connect(url).await.unwrap();
            assert!(
                !SchemaManager::new(&db).has_table(TABLE).await.unwrap(),
                "{key} must point to a dedicated test database without {TABLE}"
            );
            exercise(&db).await;
        }
    }
}
