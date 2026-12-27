use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "ai_chat_queue")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    pub workspace_id: i64,
    pub conversation_id: i64,
    pub client_id: String,
    pub api_token_origin: i64,
    pub position: i64,
    pub state: String,
    pub reason: String,
    pub prompt: String,
    pub attachments: String,
    pub approval_mode: String,
    pub model_revision_id: i64,
    pub reply_to: i64,
    pub turn_id: i64,
    pub steer_id: i64,
    pub editing_token: String,
    pub editing_until: i64,
    pub version: i64,
    pub created_at: i64,
    pub created_by: i64,
    pub updated_at: i64,
    pub updated_by: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}
