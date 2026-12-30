use super::*;
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, QueryTrait};

pub(crate) struct Migration;

const TABLE: &str = "ai_turn_retries";
const DUE_INDEX: &str = "ai_turn_retries_due";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "ai_turn_retries_v1"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let mut table = create_table(TABLE, m.get_database_backend());
        table.col(
            ColumnDef::new(Alias::new("turn_id"))
                .big_integer()
                .not_null()
                .primary_key(),
        );
        for name in ["attempt_count", "round"] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .integer()
                    .not_null()
                    .default(0),
            );
        }
        for name in ["next_attempt_at", "deadline_at"] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer());
        }
        for name in ["created_at", "updated_at"] {
            table.col(ColumnDef::new(Alias::new(name)).big_integer().not_null());
        }
        for name in [
            "predecessor_call_id",
            "next_attempt_by",
            "deadline_by",
            "created_by",
            "updated_by",
        ] {
            table.col(
                ColumnDef::new(Alias::new(name))
                    .big_integer()
                    .not_null()
                    .default(0),
            );
        }
        table.col(ColumnDef::new(Alias::new("kind")).string_len(32).not_null());
        table.foreign_key(
            ForeignKey::create()
                .name("fk_ai_turn_retries_turn")
                .from(Alias::new(TABLE), Alias::new("turn_id"))
                .to(Alias::new("ai_turns"), Alias::new("id"))
                .on_delete(ForeignKeyAction::Cascade),
        );
        m.create_table(table.to_owned()).await?;
        execute_schema(
            m,
            SchemaStatement::Index(
                TABLE,
                DUE_INDEX,
                Index::create()
                    .name(DUE_INDEX)
                    .table(Alias::new(TABLE))
                    .col(Alias::new("next_attempt_at"))
                    .col(Alias::new("turn_id"))
                    .to_owned(),
            ),
        )
        .await
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        if !m.has_table(TABLE).await? {
            return Ok(());
        }
        use crate::entities::{ai_turn_retries as retries, ai_turns as turns};
        let claimed = retries::Entity::find()
            .select_only()
            .column(retries::Column::TurnId)
            .into_query();
        if turns::Entity::find()
            .filter(
                Condition::any()
                    .add(turns::Column::State.eq("retry_wait"))
                    .add(
                        Condition::all()
                            .add(turns::Column::State.is_in(["running", "stopping"]))
                            .add(turns::Column::Id.in_subquery(claimed)),
                    ),
            )
            .one(m.get_connection())
            .await?
            .is_some()
        {
            return Err(DbErr::Custom(
                "Stop or finish pending and executing conversation retries before reverting".into(),
            ));
        }
        m.drop_table(
            Table::drop()
                .table(Alias::new(TABLE))
                .if_exists()
                .to_owned(),
        )
        .await
    }
}
