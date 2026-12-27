//! Rows of the review tables. States and outcomes are the words listed in the design.

pub(crate) mod result_reviews {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "result_reviews")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub subject_kind: String,
        pub subject_id: i64,
        pub conversation_id: i64,
        pub work_item_id: i64,
        /// 1 while the review is open, else NULL: at most one open review per subject.
        pub live_slot: Option<i16>,
        pub state: String,
        pub accepted_revision_id: i64,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub accepted_at: i64,
        pub accepted_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod result_review_revisions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "result_review_revisions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub review_id: i64,
        pub number: i32,
        pub source_id: i64,
        pub source_key: String,
        pub content_hash: String,
        pub asset_id: i64,
        pub truncated: i16,
        pub created_at: i64,
        pub created_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod result_review_comments {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "result_review_comments")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub review_id: i64,
        pub number: i32,
        pub client_key: String,
        pub state: String,
        pub body: String,
        /// Who wrote the current text: reopening may replace the author's.
        pub body_by: i64,
        pub anchor_kind: String,
        pub anchor_revision_id: i64,
        /// Where the comment was made; never changes.
        pub anchor_json: String,
        pub position_revision_id: i64,
        pub position_state: String,
        /// Where it is in `position_revision_id`; `{"reason":…}` when it is lost.
        pub position_json: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub resolved_at: i64,
        pub resolved_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod result_review_rounds {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "result_review_rounds")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub review_id: i64,
        pub number: i32,
        pub request_id: String,
        pub revision_id: i64,
        pub conversation_id: i64,
        pub chat_agent_id: i64,
        pub agent_id: i64,
        pub message_id: i64,
        /// Written with the message in one transaction; the row never changes.
        pub turn_id: i64,
        pub created_at: i64,
        pub created_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod result_review_round_items {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "result_review_round_items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub round_id: i64,
        pub comment_id: i64,
        pub body: String,
        pub outcome: String,
        pub reply: String,
        pub replied_at: i64,
        pub replied_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
