use sea_orm::entity::prelude::*;

#[derive(Clone, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "ai_step_outputs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub turn_id: i64,
    #[sea_orm(primary_key, auto_increment = false)]
    pub item_id: String,
    pub workspace_id: i64,
    pub conversation_id: i64,
    pub body: String,
    pub truncated: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub created_by: i64,
    pub updated_by: i64,
}

impl std::fmt::Debug for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepOutput").finish_non_exhaustive()
    }
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
