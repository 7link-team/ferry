//! Table mirrors. HTTP responses explicitly wrap identifiers in `Id`.

pub mod health_checks {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "health_checks")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub kind: String,
        pub role: String,
        pub deployment_id: i64,
        pub host_id: i64,
        pub service_name: String,
        pub settings: String,
        pub enabled: i64,
        pub run_as: i64,
        pub result: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub checked_at: i64,
        pub checked_by: i64,
        pub due_at: i64,
        pub due_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod health_observations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "health_observations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub check_id: i64,
        pub result: String,
        pub observed_at: i64,
        pub observed_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_model_profiles {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_model_profiles")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub kind: String,
        pub runtime: String,
        pub provider_id: i64,
        pub models: String,
        pub default_model: String,
        pub max_output_tokens: Option<i64>,
        pub tool_version: String,
        pub state: String,
        #[sea_orm(column_type = "Text", nullable)]
        pub cli_options: Option<String>,
        /// Ordered Runner host ids (JSON); empty = any ready Runner.
        pub hosts: String,
        /// IANA zone a CLI model's executions run in; empty follows the runner.
        pub timezone: String,
        /// "dynamic": `hosts` are preferences; "fixed": runs only on `hosts[0]`.
        pub host_mode: String,
        /// Fixed host only: the working directory; empty = Runner-managed.
        pub cwd: String,
        pub revision_id: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_chat_members {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_members")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub user_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_reads {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_reads")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub conversation_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub user_id: i64,
        pub workspace_id: i64,
        pub message_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_saves {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_saves")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub message_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub user_id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_worktrees {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_worktrees")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub chat_agent_id: i64,
        pub agent_id: i64,
        pub sponsor_id: i64,
        pub current_slot: Option<i16>,
        pub host_id: i64,
        pub installation_id: String,
        pub repo_identity: String,
        pub branch: String,
        pub source_json: String,
        pub binding_json: Option<String>,
        pub state: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod conversation_worktree_operations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "conversation_worktree_operations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub operation_id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub actor_id: i64,
        pub request_id: String,
        pub fingerprint: String,
        pub active_slot: Option<i16>,
        pub state: String,
        pub error_code: Option<String>,
        pub version: i64,
        pub lease_owner: Option<String>,
        pub lease_until: i64,
        pub worktree_id: i64,
        pub batch_index: i32,
        pub action: String,
        pub intent_json: String,
        pub result_json: Option<String>,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_agents {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_agents")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub agent_id: i64,
        pub revision_id: i64,
        pub config: String,
        pub binding: String,
        pub native_session_id: String,
        pub state: String,
        /// The developer who added this Agent; its turns run as this user.
        pub added_by: i64,
        pub approval_mode: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_messages {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_messages")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub owner_id: i64,
        pub created_at: i64,
        pub client_id: String,
        pub prompt: String,
        pub attachments: String,
        pub targets: String,
        pub role: String,
        pub agent_id: i64,
        pub turn_id: Option<i64>,
        pub reply_to: Option<i64>,
        pub sender_name: String,
        pub text_items: Option<String>,
        pub version: i64,
        pub edited_at: Option<i64>,
        pub retracted_at: Option<i64>,
        pub mentions: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_turn_steers {
    use sea_orm::entity::prelude::*;
    /// A message for a running turn: pending until the Runner takes it, then
    /// delivered, or queued as an ordinary message if the turn ended first.
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_turn_steers")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub turn_id: i64,
        pub client_id: Option<String>,
        pub text: String,
        pub state: String,
        pub api_token_origin: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_chat_turns {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_turns")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub message_id: i64,
        pub chat_agent_id: i64,
        /// Agent-to-Agent relay depth; 0 when a human started the chain.
        pub hop: i64,
        /// The room Agent that relayed this turn; 0 for a human.
        pub caller_chat_agent_id: i64,
        /// The turn that relayed this one; 0 for a human or a relay recorded
        /// before execution trees existed.
        pub caller_turn_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_worker_delegations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_worker_delegations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub turn_id: i64,
        pub conversation_id: i64,
        pub mode: String,
        pub created_at: i64,
        pub created_by: i64,
        pub revoked_at: i64,
        pub revoked_by: i64,
        pub replacement_turn_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_actions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_actions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub conversation_id: i64,
        pub turn_id: i64,
        pub request_id: String,
        pub state: String,
        pub payload: String,
        pub targets: String,
        pub created_at: i64,
        pub created_by: i64,
        pub decided_at: i64,
        pub decided_by: i64,
        pub result_conversation_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_reminders {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_reminders")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub turn_id: i64,
        pub request_id: String,
        pub title: String,
        pub state: String,
        pub requested_due_at: i64,
        pub requested_due_by: i64,
        pub due_at: i64,
        pub due_by: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub triggered_at: i64,
        pub triggered_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_relay_summaries {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_relay_summaries")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub caller_turn_id: i64,
        pub conversation_id: i64,
        pub workspace_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::ai_turns::Entity",
            from = "Column::CallerTurnId",
            to = "super::ai_turns::Column::Id"
        )]
        Caller,
    }
    impl Related<super::ai_turns::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Caller.def()
        }
    }
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_threads {
    use sea_orm::entity::prelude::*;
    /// A pipeline or workflow created (linked) or run from a room.
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_threads")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub kind: String,
        pub resource_id: i64,
        pub linked: i16,
        pub created_by: i64,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_external_agents {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_external_agents")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub token_hash: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_external_agent_rooms {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_external_agent_rooms")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub conversation_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub agent_id: i64,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_shared_channels {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_shared_channels")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub conversation_id: i64,
        pub source_workspace_id: i64,
        pub target_workspace_id: i64,
        pub state: String,
        pub member_ids: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_run_links {
    use sea_orm::entity::prelude::*;
    /// A pipeline run or workflow execution started from a room; `id` is the run id.
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_run_links")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub thread_id: i64,
        pub kind: String,
        pub turn_id: i64,
        pub chat_agent_id: i64,
        pub hop: i64,
        pub notified_at: Option<i64>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_thread_items {
    use sea_orm::entity::prelude::*;
    /// Which room messages belong to a thread.
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_thread_items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub message_id: i64,
        pub thread_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_chat_files {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_files")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub owner_id: i64,
        pub asset_id: i64,
        pub size: i64,
        pub created_at: i64,
        pub name: String,
        pub mime: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_chat_drafts;
pub mod ai_chat_queue;
pub mod ai_chat_upload_receipts;
pub mod ai_step_outputs;

pub mod terminal_conversations {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "terminal_conversations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub owner_id: i64,
        pub login_id: i64,
        pub host_id: i64,
        pub agent_id: i64,
        pub revision_id: i64,
        pub installation_id: String,
        pub title: String,
        pub cwd: String,
        pub request_id: String,
        pub native_id: Option<String>,
        pub request_hash: String,
        pub generation: i64,
        pub phase: String,
        pub start_deadline: i64,
        pub exit_proof: Option<String>,
        pub record_state: String,
        pub record_error: Option<String>,
        pub file_key: Option<String>,
        pub next_offset: i64,
        pub prefix_hash: Option<String>,
        pub chain_head: Option<String>,
        pub created_at: i64,
        pub updated_at: i64,
        pub ended_at: Option<i64>,
        pub created_by: i64,
        pub updated_by: i64,
        pub ended_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::terminal_messages::Entity")]
        Messages,
    }

    impl Related<super::terminal_messages::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Messages.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod terminal_messages {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "terminal_messages")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub conversation_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub line_offset: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub block_no: i32,
        pub source_uuid: String,
        pub role: String,
        pub body: String,
        pub created_at: i64,
        pub created_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::terminal_conversations::Entity",
            from = "Column::ConversationId",
            to = "super::terminal_conversations::Column::Id",
            on_delete = "Cascade"
        )]
        Conversation,
    }

    impl Related<super::terminal_conversations::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Conversation.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_native_goals {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_native_goals")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub workspace_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub conversation_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub chat_agent_id: i64,
        pub turn_id: i64,
        pub native_session_id: String,
        pub goal: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_conversations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_conversations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub owner_id: i64,
        pub agent_id: i64,
        pub revision_id: i64,
        pub next_sequence: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub title: String,
        pub state: String,
        pub config: String,
        pub binding: String,
        pub native_session_id: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_turns {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_turns")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub owner_id: i64,
        pub api_token_origin: i64,
        pub expires_at: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub state: String,
        pub lease_owner: String,
        pub client_id: String,
        pub prompt: String,
        pub attachments: String,
        pub native_session_id: String,
        pub candidate_session: String,
        pub error: String,
        pub usage: String,
        pub decisions: String,
        pub purpose: String,
        pub introduction_id: i64,
        pub introduction_locale: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_turn_retries {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_turn_retries")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub turn_id: i64,
        pub attempt_count: i32,
        pub round: i32,
        pub predecessor_call_id: i64,
        pub kind: String,
        pub next_attempt_at: Option<i64>,
        pub next_attempt_by: i64,
        pub deadline_at: Option<i64>,
        pub deadline_by: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_events {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_events")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub turn_id: i64,
        pub sequence: i64,
        pub created_at: i64,
        pub payload: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod holes {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "holes")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub host_id: i64,
        pub name: String,
        pub target_port: i64,
        pub target_host: String,
        /// "http" or "https".
        pub target_scheme: String,
        /// HTTPS without certificate verification (self-signed devices).
        pub target_tls_insecure: bool,
        pub strip_prefix: bool,
        pub token_hash: String,
        pub token_sealed: String,
        pub ingress_config: Option<String>,
        pub expires_at: i64,
        pub revoked_at: i64,
        pub revoked_by: i64,
        pub probe_state: String,
        pub probe_error: String,
        pub probed_at: i64,
        pub probed_by: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
        pub source_kind: String,
        pub source_id: i64,
        pub source_ref: String,
        pub review_state: String,
        pub reviewed_at: i64,
        pub reviewed_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_agents {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_agents")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub model_profile_id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub avatar: Option<String>,
        pub role: String,
        pub description: String,
        pub runtime: String,
        pub model: String,
        pub host_id: i64,
        pub owner_id: i64,
        pub cwd: String,
        pub system_prompt: String,
        pub permission: String,
        pub visibility: String,
        pub state: String,
        pub revision_id: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod platform_state {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "platform_state")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub initialized: i64,
        pub registration_enabled: i64,
        pub runner_auto_update: i64,
        pub repository_oauth: Option<String>,
        pub access_config: Option<String>,
        pub file_storage: Option<String>,
        pub footer_html: Option<String>,
        pub page_scripts: Option<String>,
        pub site_config: Option<String>,
        pub conversation_config: Option<String>,
        pub resource_config: Option<String>,
        pub session_config: Option<String>,
        pub mail_config: Option<String>,
        pub monitor_config: Option<String>,
        pub login_security: Option<String>,
        pub push_config: Option<String>,
        pub geoip_config: Option<String>,
        #[sea_orm(default_value = 0)]
        pub geoip_requested_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod cluster_info {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "cluster_info")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub cluster_id: String,
        #[sea_orm(column_type = "Text")]
        pub ca_certificate: String,
        #[sea_orm(column_type = "Text")]
        pub spec: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod cluster_nodes {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "cluster_nodes")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub name: String,
        pub role: String,
        pub state: String,
        #[sea_orm(column_type = "Text")]
        pub place: String,
        pub domain: String,
        pub public_key: String,
        #[sea_orm(column_type = "Text")]
        pub certificate: String,
        pub certificate_serial: String,
        pub certificate_until: i64,
        #[sea_orm(column_type = "Text")]
        pub host_token: String,
        pub host_id: i64,
        #[sea_orm(column_type = "Text")]
        pub paths: String,
        pub seen_at: i64,
        pub seen_by: i64,
        pub removed_at: i64,
        pub removed_by: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod file_objects {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "file_objects")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub object_key: Vec<u8>,
        pub key_hash: String,
        pub head_key: Option<String>,
        pub state: String,
        pub writer_boot: String,
        pub byte_len: Option<i64>,
        pub sha256: Option<String>,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod file_copies {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "file_copies")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub object_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub node_id: i64,
        pub attempt_id: String,
        pub volume_id: String,
        pub writer_boot: String,
        pub state: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod cluster_tokens {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "cluster_tokens")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub token_hash: String,
        pub public_key: String,
        pub node_id: i64,
        pub expires_at: i64,
        pub expires_by: i64,
        pub used_at: i64,
        pub used_by: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod cluster_leases {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "cluster_leases")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub name: String,
        #[sea_orm(column_type = "Text")]
        pub value: String,
        pub fence: String,
        pub member: String,
        pub revision: i64,
        pub expires_at: i64,
        pub expires_by: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod login_records {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "login_records")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub user_id: i64,
        pub result: String,
        pub method: String,
        pub reason: String,
        pub ip: String,
        pub user_agent: String,
        pub country: String,
        pub region: String,
        pub city: String,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod geoip_updates {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "geoip_updates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub worker_id: i64,
        pub hostname: String,
        pub name: String,
        pub origin: String,
        pub result: String,
        pub built_before: i64,
        pub built_at: i64,
        pub source: String,
        #[sea_orm(column_type = "Text")]
        pub detail: String,
        pub duration_ms: i64,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod login_guards {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "login_guards")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub count: i64,
        pub payload: Option<String>,
        pub expires_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod email_codes {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "email_codes")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub code_hash: String,
        pub count: i64,
        pub expires_at: i64,
        pub updated_at: i64,
        pub config_tag: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod users {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "users")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub email: String,
        pub name: String,
        pub password_hash: String,
        pub last_login_at: Option<i64>,
        pub last_login_ip: Option<String>,
        pub is_superadmin: i64,
        pub version: i64,
        pub active: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod account_email_verifications {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "account_email_verifications")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub user_id: i64,
        pub email: String,
        pub verified_at: i64,
        pub verified_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod user_otp {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "user_otp")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub user_id: i64,
        pub payload: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sessions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "sessions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub token_hash: String,
        pub user_id: i64,
        pub workspace_id: i64,
        pub created_at: i64,
        pub seen_at: i64,
        pub expires_at: i64,
        pub ip: String,
        pub client_kind: Option<String>,
        pub client_version: Option<String>,
        pub client_build: Option<String>,
        pub client_info: Option<String>,
        pub client_changed_at: i64,
        pub client_changed_by: i64,
        pub user_agent: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Personal API tokens; only the fingerprint of the secret is stored.
pub mod api_tokens {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "api_tokens")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub user_id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub token_hash: String,
        pub prefix: String,
        pub expires_at: i64,
        pub last_used_at: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub revoked_at: i64,
        pub revoked_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Argon2 hashes of a user's previous passwords.
pub mod password_history {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "password_history")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub user_id: i64,
        pub password_hash: String,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod session_refresh_tokens {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "session_refresh_tokens")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub session_id: i64,
        pub token_hash: String,
        pub previous_hash: Option<String>,
        pub access_ttl_ms: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub rotated_at: i64,
        pub rotated_by: i64,
        pub expires_at: i64,
        pub expires_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workspaces {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workspaces")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub slug: String,
        pub name: String,
        pub avatar: Option<String>,
        pub timezone: Option<String>,
        pub owner_id: i64,
        pub join_code: String,
        pub pipeline_run_number: i64,
        pub workflow_execution_number: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workspace_roles {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workspace_roles")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub permissions: String,
        pub builtin: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workspace_members {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workspace_members")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub role_id: i64,
        pub state: String,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod activity {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "activity")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub actor_id: i64,
        pub actor_name: String,
        pub action: String,
        pub resource: String,
        pub resource_id: i64,
        pub details: String,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod host_groups {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "host_groups")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub parent_id: i64,
        pub position: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod hosts {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "hosts")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub address: String,
        pub port: i64,
        pub username: String,
        pub connection: String,
        pub state: String,
        pub group_id: i64,
        pub description: String,
        pub host_key: String,
        pub runner_key_hash: String,
        pub terminal_fence: i64,
        pub enroll_token: String,
        pub enroll_token_hash: String,
        pub jump_host_id: i64,
        pub seen_at: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
        pub os: String,
        pub arch: String,
        pub agent_version: String,
        pub agent_update: Option<String>,
        pub runner_auto_update: String,
        pub metrics: String,
        pub credential_id: i64,
        /// IANA zone for processes the runner starts; empty keeps the host's own.
        pub timezone: String,
        /// The host's own zone as last reported by its runner.
        pub detected_timezone: String,
        /// 1 when the connected runner can apply a time zone.
        pub timezone_supported: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod tags {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "tags")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub color: String,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod host_tags {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "host_tags")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub host_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub tag_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod runner_tokens {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "runner_tokens")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub host_id: i64,
        pub token_hash: String,
        pub expires_at: i64,
        pub used_at: i64,
        pub used_by: i64,
        pub created_by: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod credentials {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "credentials")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub scope: String,
        pub kind: String,
        pub username: String,
        pub description: String,
        pub secret: String,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repositories {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repositories")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub provider: String,
        pub url: String,
        pub default_branch: String,
        pub credential_id: i64,
        pub description: String,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod definition_acl {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "definition_acl")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub subject_kind: String,
        pub subject_id: i64,
        pub user_id: i64,
        pub role: String,
        pub created_at: i64,
        pub created_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workflows {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workflows")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub group_id: i64,
        pub description: String,
        pub definition: String,
        pub draft_revision_id: i64,
        pub published_revision_id: Option<i64>,
        pub settings: String,
        pub owner_id: Option<i64>,
        pub trigger_run_as: Option<i64>,
        pub lifecycle: String,
        pub archived_at: Option<i64>,
        pub archived_by: i64,
        pub created_by: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workflow_executions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workflow_executions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub workflow_id: i64,
        pub revision_id: i64,
        pub number: i64,
        pub mode: String,
        pub state: String,
        pub trigger_kind: String,
        pub trigger_ref: String,
        pub triggered_by: i64,
        pub parent_execution_id: i64,
        pub retry_of_id: i64,
        pub root_execution_id: i64,
        pub cost_micros: i64,
        pub data_bytes: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub started_at: i64,
        pub started_by: i64,
        pub finished_at: i64,
        pub finished_by: i64,
        pub lease_owner: String,
        pub lease_epoch: i64,
        pub priority: i64,
        pub not_before: Option<i64>,
        pub end_reason: String,
        pub concurrency_key: String,
        pub concurrency_limit: i64,
        pub queue_reason: String,
        pub context: Option<String>,
        pub waiting_ms: i64,
        pub response_state: String,
        pub response_deadline_at: Option<i64>,
        pub response_deadline_by: i64,
        pub response_delivered_at: Option<i64>,
        pub response_delivered_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workflow_integration_calls {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workflow_integration_calls")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub execution_id: i64,
        pub node_run_id: i64,
        pub item_index: i64,
        pub credential_id: i64,
        pub request_hash: String,
        pub state: String,
        pub result: Option<String>,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workflow_node_runs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workflow_node_runs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub execution_id: i64,
        pub node_id: String,
        pub iteration_path: String,
        pub iteration_hash: String,
        pub attempt: i64,
        pub state: String,
        pub items_in: i64,
        pub items_out: i64,
        pub output: String,
        pub output_asset: Option<i64>,
        pub logs: Option<String>,
        pub logs_truncated: bool,
        pub logs_updated_at: i64,
        pub error: String,
        pub cache_key: String,
        pub cache_hit_from: Option<i64>,
        pub cost_micros: i64,
        pub started_at: i64,
        pub started_by: i64,
        pub finished_at: i64,
        pub finished_by: i64,
        pub resolved_params: Option<String>,
        pub seed: Option<i64>,
        pub redo_round: i64,
        pub error_policy: String,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipelines {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipelines")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub owner_id: Option<i64>,
        pub name: String,
        pub group_id: i64,
        pub application_id: i64,
        pub repository_id: i64,
        pub definition: String,
        pub target_kind: String,
        pub target_ref: i64,
        pub description: String,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// One row: the oldest build able to use the current schema.
pub mod schema_state {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "schema_state")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub oldest_version: String,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod locks {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "locks")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub name: String,
        pub owner: String,
        pub acquired_at: i64,
        pub expires_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod worker_ids {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "worker_ids")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub worker_id: i64,
        pub instance_id: String,
        pub heartbeat_at: i64,
        pub info: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_runs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_runs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub pipeline_id: i64,
        pub revision_id: i64,
        pub environment_id: i64,
        pub environment_name: String,
        pub host_id: i64,
        /// Names when the run started; "" for runs recorded before snapshots.
        pub pipeline_name: String,
        pub host_name: String,
        pub triggered_by_name: String,
        /// workflow_dispatch inputs as JSON; None when the run had none.
        pub inputs: Option<String>,
        /// Evaluated GitHub concurrency group; "" when the workflow has none.
        pub concurrency_group: String,
        pub lease_owner: String,
        pub lease_epoch: i64,
        pub not_before: Option<i64>,
        pub number: i64,
        pub state: String,
        pub trigger_kind: String,
        pub triggered_by: i64,
        pub definition: String,
        pub variable_snapshot: Option<String>,
        pub repo_url: String,
        pub branch: String,
        pub commit: String,
        pub credential_id: i64,
        pub created_at: i64,
        pub started_at: i64,
        pub finished_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod definition_publications {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "definition_publications")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub subject_kind: String,
        pub subject_id: i64,
        pub revision_id: i64,
        pub name: String,
        pub name_key: String,
        pub change_note: Option<String>,
        pub run_as: i64,
        pub request_key: Option<String>,
        pub created_at: i64,
        pub created_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod definition_revisions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "definition_revisions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub subject_kind: String,
        pub subject_id: i64,
        pub number: i64,
        pub definition: String,
        pub message: Option<String>,
        pub created_by: i64,
        pub created_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_run_steps {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_run_steps")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub run_id: i64,
        pub step_index: i64,
        pub name: String,
        pub state: String,
        pub exit_code: Option<i32>,
        pub started_at: i64,
        pub finished_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_run_logs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_run_logs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub run_id: i64,
        pub seq: i64,
        pub step_index: i64,
        pub stream: String,
        pub chunk: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod deployments {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployments")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub category: String,
        pub manifest: String,
        pub preview_artifact: String,
        pub mode: String,
        pub target_kind: String,
        pub target_ref: i64,
        pub workdir: String,
        pub description: String,
        pub state: String,
        pub revision_number: i64,
        pub current_revision: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
        /// Instance binding JSON; set only when `target_kind` is `blueprint`.
        #[sea_orm(column_type = "Text", nullable)]
        pub blueprint_binding: Option<String>,
        /// Deployment spec (`ferry/deploy-v1`) the manifest and binding derive from, if any.
        #[sea_orm(column_type = "Text", nullable)]
        pub deploy_spec: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod deployment_revisions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployment_revisions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub deployment_id: i64,
        pub number: i64,
        pub action: String,
        pub source_revision: i64,
        pub manifest: String,
        pub rendered: String,
        pub artifact: String,
        pub variable_snapshot: Option<String>,
        pub expected_hash: String,
        pub state: String,
        pub output: String,
        pub triggered_by: i64,
        pub api_token_origin: i64,
        pub started_at: i64,
        pub finished_at: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
        /// Worker id and process boot running this revision (0/"" = none).
        pub node: i64,
        pub node_boot: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod variables {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "variables")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub scope: String,
        pub scope_ref: i64,
        pub kind: String,
        pub description: String,
        pub value: String,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod app_templates {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "app_templates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub content: String,
        pub parameters: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub origin_source_id: i64,
        pub origin_key: String,
        pub origin_version: String,
        pub origin_digest: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_templates {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_templates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub content: String,
        pub parameters: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod settings {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "settings")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub key: String,
        pub category: String,
        pub value_type: String,
        pub value_json: Option<String>,
        pub schema_json: Option<String>,
        pub value: i64,
        pub name: String,
        pub description: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod dictionaries {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "dictionaries")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub key: String,
        pub category: String,
        pub value_type: String,
        pub value_json: Option<String>,
        pub schema_json: Option<String>,
        pub name: String,
        pub description: String,
        pub builtin: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod dictionary_items {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "dictionary_items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub dictionary_id: i64,
        pub value: String,
        pub label: String,
        pub position: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod cron_jobs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "cron_jobs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub scope: String,
        pub config: String,
        pub target_kind: String,
        pub target_ref: i64,
        pub enabled: i64,
        pub run_as: i64,
        pub run_as_name: String,
        pub next_run_at: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod cron_runs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "cron_runs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub job_id: i64,
        pub job_name: String,
        pub scope: String,
        pub config: String,
        pub target_kind: String,
        pub target_ref: i64,
        pub state: String,
        pub trigger_kind: String,
        pub triggered_by: i64,
        pub scheduled_at: i64,
        pub started_at: i64,
        pub finished_at: i64,
        pub attempt: i64,
        pub output: String,
        pub downstream_id: i64,
        pub downstream_kind: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        /// Worker id and process boot running this run (0/"" = none).
        pub node: i64,
        pub node_boot: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod alert_rules {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "alert_rules")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub target_kind: String,
        pub target_ref: i64,
        pub metric: String,
        pub threshold: i64,
        pub enabled: i64,
        pub run_as: i64,
        pub webhook: String,
        pub notification_channel_id: i64,
        pub last_error: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod alert_events {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "alert_events")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub rule_id: i64,
        pub rule_name: String,
        pub target_kind: String,
        pub target_ref: i64,
        pub state: String,
        pub message: String,
        pub triggered_at: i64,
        pub recovered_at: i64,
        pub trigger_delivery: String,
        pub recovery_delivery: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        /// Worker id and process boot delivering this event (0/"" = none).
        pub delivery_node: i64,
        pub delivery_boot: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod marketplace_sources {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "marketplace_sources")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub repository_id: i64,
        pub config: String,
        pub state: String,
        pub last_error: String,
        pub synced_at: i64,
        pub run_as: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub trust: String,
        pub enabled: i64,
        pub sync_interval: i64,
        pub next_sync_at: i64,
        pub sync_owner: String,
        pub sync_lease_until: i64,
        pub created_by: i64,
        pub updated_by: i64,
        pub synced_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod marketplace_entries {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "marketplace_entries")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub source_id: i64,
        pub entry_key: String,
        pub name: String,
        pub description: String,
        pub content: String,
        pub parameters: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub package_version: String,
        pub kind: String,
        pub meta: Option<String>,
        pub files: Option<String>,
        pub readme: Option<String>,
        pub search_text: Option<String>,
        pub compatible: i64,
        pub digest: String,
        pub created_by: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_oauth_flows {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_oauth_flows")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub provider: String,
        pub state_hash: String,
        pub proof: String,
        pub expires_at: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_connections {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_connections")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub provider: String,
        pub name: String,
        pub description: String,
        pub credential_id: i64,
        pub account: String,
        pub refresh_secret: String,
        pub expires_at: i64,
        pub state: String,
        pub last_error: String,
        pub client_id: String,
        pub config_fingerprint: String,
        pub token_config: Option<String>,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_monitors {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_monitors")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub config: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_poll_states {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_poll_states")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub config_version: i64,
        pub snapshot: String,
        pub last_polled_at: i64,
        pub next_poll_at: i64,
        pub last_error: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_events {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_events")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub connection_id: i64,
        pub delivery_key: String,
        pub event: String,
        pub repository: String,
        pub reference: String,
        pub actor: String,
        pub action: String,
        pub delivery: String,
        pub created_at: i64,
        /// Structured detail JSON; absent for events recorded before it existed.
        pub detail: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_artifacts {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_artifacts")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub pipeline_id: i64,
        pub run_id: i64,
        pub path: String,
        pub sha256: String,
        pub size: i64,
        pub mode: i64,
        pub created_at: i64,
        pub expires_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod config_templates {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "config_templates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub content: String,
        pub parameters: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub origin_source_id: i64,
        pub origin_key: String,
        pub origin_version: String,
        pub origin_digest: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod deployment_artifact_refs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployment_artifact_refs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub revision_id: i64,
        pub artifact_id: i64,
        pub run_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod deployment_revision_targets {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployment_revision_targets")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub revision_id: i64,
        pub host_id: i64,
        pub position: i64,
        pub artifact: String,
        pub expected_hash: String,
        pub state: String,
        pub output: String,
        pub started_at: i64,
        pub finished_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod deployment_target_states {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployment_target_states")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub deployment_id: i64,
        pub host_id: i64,
        pub current_revision: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Failover timeline of a deployment; `detail` is JSON carrying a stored message.
pub mod deployment_events {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployment_events")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub deployment_id: i64,
        pub kind: String,
        pub instance: String,
        pub host_id: i64,
        pub detail: String,
        pub revision_id: i64,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// An instance fenced on a lost host; `cleared_at` 0 while the fence is in force.
pub mod deployment_fences {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "deployment_fences")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub deployment_id: i64,
        pub host_id: i64,
        pub instance: String,
        pub created_at: i64,
        pub cleared_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Encrypted, actor-bound pending imports. Consumed rows retain only result IDs.
pub mod resource_imports {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "resource_imports")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub actor_id: i64,
        pub resource: String,
        pub payload: String,
        pub result: String,
        pub created_at: i64,
        pub committed_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_run_jobs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_run_jobs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub run_id: i64,
        pub job_key: String,
        pub host_id: i64,
        pub state: String,
        pub outputs: Option<String>,
        /// `<workspace>:<group>` of the job's GitHub concurrency; "" for none.
        pub concurrency_group: String,
        pub started_at: i64,
        pub finished_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod pipeline_contexts {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_contexts")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub kind: String,
        pub name: String,
        pub description: String,
        pub position: i64,
        pub target_kind: String,
        pub target_ref: i64,
        /// Environments only: 1 when jobs declaring it wait for approval.
        pub requires_approval: i64,
        pub created_at: i64,
        pub updated_at: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod pipeline_links {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "pipeline_links")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub pipeline_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub kind: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub reference_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_configs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_configs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub config: String,
        pub coverage_start: i64,
        pub next_reconcile_at: i64,
        pub last_error: String,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_repositories {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_repositories")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub identity: String,
        pub provider: String,
        pub path: String,
        pub url: String,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_sources {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_sources")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub connection_id: i64,
        pub repository_id: i64,
        pub remote_path: String,
        pub coverage_start: i64,
        pub config_version: i64,
        pub state: String,
        pub last_error: String,
        pub synced_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_refs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_refs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub source_id: i64,
        pub name: String,
        pub head: String,
        pub present: i64,
        pub generation: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_commits {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_commits")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub repository_id: i64,
        pub sha: String,
        pub parents: String,
        pub message: String,
        pub message_type: String,
        pub author_name: String,
        pub author_email: String,
        pub author_date: i64,
        pub committer_date: i64,
        pub is_merge: i64,
        pub additions: i64,
        pub deletions: i64,
        pub effectives: i64,
        pub language_stats: String,
        pub analysis_version: i64,
        pub complete: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_ref_commits {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_ref_commits")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub source_id: i64,
        pub ref_id: i64,
        pub commit_id: i64,
        pub generation: i64,
        pub current: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_jobs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_jobs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub generation: i64,
        pub api_token_origin: i64,
        pub completed_generation: i64,
        pub state: String,
        pub cursor: String,
        pub retry_at: i64,
        pub lease_owner: String,
        pub lease_until: i64,
        pub last_error: String,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_people {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_people")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub display_name: String,
        pub version: i64,
        pub raw_identity_id: Option<i64>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_identities {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_identities")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub fingerprint: String,
        pub raw_name: String,
        pub raw_email: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_commit_authors {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_commit_authors")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub commit_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub user_id: i64,
        pub workspace_id: i64,
        pub repository_id: i64,
        pub identity_id: i64,
        pub contributor_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod code_insights {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "code_insights")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub name: String,
        pub description: String,
        pub config: String,
        pub coverage_start: i64,
        pub next_run_at: i64,
        pub version: i64,
        pub created_at: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod code_insight_repositories {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "code_insight_repositories")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub insight_id: i64,
        pub connection_id: i64,
        pub repository: String,
        pub all_repositories: i64,
        pub pipeline_id: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod repository_analysis_commit_identities {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "repository_analysis_commit_identities")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub commit_id: i64,
        pub workspace_id: i64,
        pub identity_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod code_insight_people {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "code_insight_people")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub insight_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub display_name: String,
        pub version: i64,
        pub raw_identity_id: Option<i64>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod code_insight_identity_links {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "code_insight_identity_links")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub insight_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub identity_id: i64,
        pub workspace_id: i64,
        pub contributor_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Execution policy is independent of transport/enrolment state.
pub mod host_execution_policies {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "host_execution_policies")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub host_id: i64,
        pub workspace_id: i64,
        pub enabled: bool,
        pub shared: bool,
        pub capacity: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod host_execution_slots {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "host_execution_slots")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub host_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub slot: i64,
        pub owner: String,
        pub run_id: i64,
        pub job_key: String,
        pub expires_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ai_providers {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_providers")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub credential_id: i64,
        pub base_url: String,
        pub protocol: String,
        pub currency: String,
        pub timezone: String,
        pub monthly_limit_micros: i64,
        pub qps: i64,
        pub concurrency: i64,
        pub prices: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod ai_calls {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_calls")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub provider_id: i64,
        pub credential_id: i64,
        pub execution_id: i64,
        pub node_run_id: i64,
        /// Non-workflow provenance; workflow rows retain zero.
        pub conversation_id: i64,
        pub conversation_turn_id: i64,
        pub operation_key: String,
        pub currency: String,
        pub period_key: String,
        pub state: String,
        pub reserved_micros: i64,
        pub actual_micros: i64,
        pub price_snapshot: String,
        pub result: Option<String>,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod platform_observations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "platform_observations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub at: i64,
        pub event_day: i64,
        pub user_id: i64,
        pub instance_id: String,
        pub kind: String,
        pub method: String,
        pub route: String,
        pub file_path: String,
        pub status: i32,
        pub elapsed_ms: i64,
        pub response_bytes: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod content_assets {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "assets")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub sha256: String,
        pub size: i64,
        pub mime: String,
        pub kind: String,
        pub width: Option<i64>,
        pub height: Option<i64>,
        pub duration_ms: Option<i64>,
        pub thumbnail_asset_id: Option<i64>,
        pub execution_id: Option<i64>,
        pub node_id: Option<String>,
        pub pinned: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub version: i64,
        pub provenance: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod asset_refs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "asset_refs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub asset_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub owner_kind: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub owner_id: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod asset_gc_jobs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "asset_gc_jobs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub asset_id: i64,
        pub storage_key: String,
        pub state: String,
        pub eligible_at: i64,
        pub eligible_by: i64,
        pub attempt: i64,
        pub error: Option<String>,
        pub updated_at: i64,
        pub updated_by: i64,
        pub version: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod notification_channels {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_channels")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub description: String,
        pub provider: String,
        pub enabled: i64,
        pub config: String,
        pub role_ids: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod notification_templates {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_templates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub language: String,
        pub subject: String,
        pub body: String,
        pub format: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod notification_deliveries {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_deliveries")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub channel_id: i64,
        pub template_id: i64,
        pub actor_id: i64,
        pub agent_id: i64,
        pub source: String,
        pub source_id: String,
        pub client_id: String,
        pub request_hash: String,
        pub state: String,
        pub subject: String,
        pub body: String,
        pub result: String,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Canonical provider history. Never serialized into a public resource view.
pub mod ai_chat_api_sessions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "ai_chat_api_sessions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub conversation_id: i64,
        pub agent_id: i64,
        pub delegation_turn_id: i64,
        pub model_profile_id: i64,
        pub provider_id: i64,
        pub model: String,
        pub encrypted_history: String,
        pub last_turn_id: i64,
        pub version: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod scheduler_tasks {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "scheduler_tasks")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub key: String,
        pub enabled: i64,
        pub schedule_kind: String,
        pub schedule: String,
        pub timezone: String,
        pub routing: String,
        pub timeout_ms: i64,
        pub max_retries: i64,
        pub retry_delay_ms: i64,
        pub log_success: i64,
        pub params: String,
        pub next_trigger_at: i64,
        pub assignment: String,
        pub removed: i64,
        pub version: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod scheduler_runs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "scheduler_runs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub task_kind: String,
        pub task_key: String,
        pub job_id: i64,
        pub workspace_id: i64,
        pub trigger: String,
        pub node: i64,
        pub node_boot: String,
        pub shard_index: i64,
        pub shard_total: i64,
        pub state: String,
        pub scheduled_at: i64,
        pub dispatched_at: i64,
        pub started_at: i64,
        pub finished_at: i64,
        pub attempt: i64,
        pub message: String,
        pub ref_id: i64,
        pub triggered_by: i64,
        pub sealed_params: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod work_items {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "work_items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub number: i64,
        pub kind: String,
        pub parent_id: i64,
        pub title: String,
        pub description: String,
        pub status: String,
        pub priority: String,
        pub severity: String,
        pub assignee_kind: String,
        pub assignee_id: i64,
        pub start_date: String,
        pub due_date: String,
        pub api_token_origin: i64,
        pub estimate_minutes: i32,
        pub blocked_reason: String,
        pub conversation_id: i64,
        pub rank: String,
        pub iteration_id: i64,
        pub milestone_id: i64,
        /// `human` while the item waits for a person; empty otherwise.
        pub attention: String,
        pub attention_note: String,
        pub attention_at: i64,
        /// The Agent that asked, 0 when a person flagged it.
        pub attention_agent_id: i64,
        /// The conversation the work was tracked from, 0 for none.
        pub origin_conversation_id: i64,
        /// The workflow status key; "" when the kind has no workflow.
        pub stage: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub closed_at: i64,
        pub closed_by: i64,
        pub deleted_at: i64,
        pub deleted_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod knowledge_settings {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "knowledge_settings")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub workspace_id: i64,
        pub provider_id: i64,
        pub model: String,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod knowledge_index {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "knowledge_index")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub source_kind: String,
        pub source_id: i64,
        pub hash: String,
        pub model: String,
        pub state: String,
        pub error: String,
        pub chunks: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod knowledge_chunks {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "knowledge_chunks")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub source_kind: String,
        pub source_id: i64,
        pub seq: i64,
        pub text: String,
        pub embedding: String,
        pub model: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod test_cases {
    use sea_orm::entity::prelude::*;
    /// A test case in the workspace's library (`collaboration::testing`).
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "test_cases")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub title: String,
        /// The library folder it is filed under; empty for none.
        pub module: String,
        pub preconditions: String,
        /// JSON array of `{"step", "expected"}`.
        pub steps: String,
        pub priority: String,
        /// The requirement (work item) it verifies; 0 for none.
        pub requirement_id: i64,
        /// JSON array of strings.
        pub tags: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub deleted_at: i64,
        pub deleted_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod test_plans {
    use sea_orm::entity::prelude::*;
    /// A test plan for one iteration or one milestone.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "test_plans")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        pub iteration_id: i64,
        pub milestone_id: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub deleted_at: i64,
        pub deleted_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod test_plan_cases {
    use sea_orm::entity::prelude::*;
    /// A case selected into a plan; once per plan.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "test_plan_cases")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub plan_id: i64,
        pub case_id: i64,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod test_results {
    use sea_orm::entity::prelude::*;
    /// One execution of a case in a plan; the newest per case is its result.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "test_results")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub plan_id: i64,
        pub case_id: i64,
        /// `passed`, `failed`, `blocked` or `skipped`.
        pub result: String,
        pub note: String,
        /// `user` or `agent`: who ran it.
        pub executor_kind: String,
        pub executor_id: i64,
        /// The defect raised from this result; 0 for none.
        pub defect_id: i64,
        pub executed_at: i64,
        pub executed_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_collaborators {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_collaborators")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub work_item_id: i64,
        pub kind: String,
        pub member_id: i64,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_links {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_links")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        /// `blocks`: source blocks target; `duplicates`: source duplicates target.
        pub source_id: i64,
        pub target_id: i64,
        /// `blocks`, `relates` or `duplicates`.
        pub kind: String,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_worklogs {
    use sea_orm::entity::prelude::*;
    /// Time spent on a work item by a person or an Agent.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_worklogs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub work_item_id: i64,
        /// `user` or `agent`.
        pub author_kind: String,
        pub author_id: i64,
        pub minutes: i32,
        /// `YYYY-MM-DD` in the workspace calendar.
        pub work_date: String,
        pub note: String,
        /// The Agent turn this entry measures; unique, so a turn logs once.
        pub turn_id: Option<i64>,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_views {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_views")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        /// The member who saved it; only they see it unless `shared`.
        pub owner_id: i64,
        /// 1: every member sees it; changed with `collaboration.update`.
        pub shared: i32,
        pub name: String,
        /// JSON object of list filters (`collaboration::views::FIELDS`).
        pub filters: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_view_defaults {
    use sea_orm::entity::prelude::*;
    /// A member's default view in a workspace; one row per member.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_view_defaults")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub view_id: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_rules {
    use sea_orm::entity::prelude::*;
    /// An automation rule of work items: when `trigger_config`, if
    /// `conditions`, then `actions` (JSON, see `collaboration::automation`).
    /// Its actions run as `updated_by`, the member who last saved it.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_rules")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        /// 1: runs; 0: kept but never runs.
        pub enabled: i32,
        pub trigger_config: String,
        pub conditions: String,
        pub actions: String,
        /// The sentence the rule was drafted from; empty when built by hand.
        pub source_text: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_rule_runs {
    use sea_orm::entity::prelude::*;
    /// One time a rule ran (or was held back) on a work item.
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_rule_runs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub rule_id: i64,
        /// The rule's name at the time, kept after it is renamed or deleted.
        pub rule_name: String,
        pub work_item_id: i64,
        pub work_item_number: i64,
        /// The trigger type that fired (`created`, `status_changed` …).
        pub trigger_name: String,
        /// Fires once per key: `today:2026-12-09` for due dates; empty otherwise.
        pub trigger_key: String,
        /// How many rule runs led to this one (0: a person's or Agent's change).
        pub depth: i32,
        /// `succeeded`, `failed` or `skipped`.
        pub result: String,
        /// A stored i18n message or plain text; empty on success.
        pub error: String,
        /// JSON array of what each action did.
        pub detail: String,
        pub created_at: i64,
        /// The member the actions ran as.
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_events {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "work_item_events")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub work_item_id: i64,
        pub action: String,
        pub detail: String,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod collab_files {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "collab_files")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub owner_id: i64,
        pub asset_id: i64,
        pub size: i64,
        pub name: String,
        pub mime: String,
        pub created_at: i64,
        pub origin: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod knowledge_docs {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "knowledge_docs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub parent_id: i64,
        pub kind: String,
        pub title: String,
        pub body: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub deleted_at: i64,
        pub deleted_by: i64,
        pub access: String,
        pub members: String,
        pub status: String,
        pub source_item_id: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod knowledge_doc_versions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "knowledge_doc_versions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub doc_id: i64,
        pub title: String,
        pub body: String,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod milestones {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "milestones")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        /// Optional version label, e.g. 1.0.0.
        pub version: String,
        pub description: String,
        /// Markdown release notes; `None` until someone writes them.
        pub release_notes: Option<String>,
        pub status: String,
        pub start_date: String,
        pub due_date: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub deleted_at: i64,
        pub deleted_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod iterations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "iterations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub name: String,
        /// Optional version label, e.g. 1.0.0.
        pub version: String,
        pub description: String,
        pub status: String,
        pub start_date: String,
        pub due_date: String,
        pub milestone_id: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub deleted_at: i64,
        pub deleted_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// A directory or file in the workspace file tree. Roots have `parent_id = 0`
/// and a `scope` (`workspace` or `personal`); every other node belongs to the
/// root in `root_id`. `live_slot` is 1 while active and NULL in the recycle
/// bin, so names are unique among live siblings only.
pub mod file_nodes {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "file_nodes")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub parent_id: i64,
        pub root_id: i64,
        pub scope: String,
        pub owner_id: i64,
        pub kind: String,
        pub name: String,
        pub name_key: String,
        pub ext: String,
        pub current_version_id: i64,
        pub size: i64,
        pub mime: String,
        pub revision: i64,
        pub state: String,
        pub live_slot: Option<i64>,
        pub trash_batch_id: i64,
        pub trash_root: i64,
        pub created_by: i64,
        pub created_at: i64,
        pub updated_by: i64,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// One saved content of a file node; the bytes are the `collab_files` row.
pub mod file_versions {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "file_versions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub node_id: i64,
        pub number: i64,
        pub file_id: i64,
        pub source_version_id: i64,
        pub created_by: i64,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// Nodes moved to the recycle bin together, restored together.
pub mod file_trash_batches {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "file_trash_batches")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub root_id: i64,
        pub reason: String,
        pub state: String,
        pub node_count: i64,
        pub root_count: i64,
        pub deleted_by: i64,
        pub deleted_at: i64,
        pub restored_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// A workspace's file tree revision, raised by every change.
pub mod file_spaces {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "file_spaces")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub workspace_id: i64,
        pub revision: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// A workspace's own file limits (missing key: the platform's; null: unlimited).
pub mod workspace_resource_limits {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workspace_resource_limits")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub workspace_id: i64,
        pub config: String,
        pub updated_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// A file a workflow run produced, by the name the node gave it.
pub mod workflow_files {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "workflow_files")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub workflow_id: i64,
        pub execution_id: i64,
        pub node_id: String,
        pub asset_id: i64,
        pub name: String,
        pub mime: String,
        pub size: i64,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

/// A finished copy or move, replayed for a repeated idempotency key.
pub mod file_operations {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "file_operations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub user_id: i64,
        pub idempotency_key: String,
        pub request_hash: String,
        pub result: String,
        pub created_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_imports {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_imports")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        /// `jira`, `pingcode` or `csv`.
        pub source: String,
        pub source_instance: String,
        /// The item's key in the source, e.g. `PROJ-123`.
        pub external_key: String,
        pub work_item_id: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_schemes {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_schemes")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub kind: String,
        /// JSON array of field definitions.
        pub fields: String,
        /// JSON workflow, "" for the built-in flow.
        pub workflow: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod work_item_field_values {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "work_item_field_values")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub work_item_id: i64,
        pub workspace_id: i64,
        /// JSON object: field key -> value.
        pub data: String,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod notification_preferences {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_preferences")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub workspace_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub member_id: i64,
        pub user_id: i64,
        pub categories: i32,
        pub version: i64,
        pub updated_at: i64,
        pub updated_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod notification_requests {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_requests")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub kind: String,
        pub source_id: i64,
        pub source_ref: Option<String>,
        pub dedup_key: String,
        pub finished_at: Option<i64>,
        pub finished_by: i64,
        pub created_at: i64,
        pub created_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod notification_recipients {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_recipients")]
    pub struct Model {
        pub workspace_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub notification_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub member_id: i64,
        pub user_id: i64,
        pub created_at: i64,
        pub created_by: i64,
        pub read_at: Option<i64>,
        pub read_by: i64,
        pub deleted_at: Option<i64>,
        pub deleted_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod push_devices {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "push_devices")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub member_id: i64,
        pub user_id: i64,
        pub session_id: i64,
        pub installation_id: String,
        pub binding_id: String,
        pub platform: Option<String>,
        pub provider: Option<String>,
        pub token_sealed: Option<String>,
        pub token_hash: Option<String>,
        pub token_version: i64,
        pub version: i64,
        pub locale: String,
        pub timezone: String,
        pub categories: i32,
        pub quiet_start: Option<i32>,
        pub quiet_end: Option<i32>,
        pub state: String,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub revoked_at: Option<i64>,
        pub revoked_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod push_outbox {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "push_outbox")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub workspace_id: i64,
        pub device_id: i64,
        pub binding_id: String,
        pub channel_epoch: i64,
        pub event_id: String,
        pub notification_id: i64,
        pub member_id: i64,
        pub user_id: i64,
        pub provider: String,
        pub state: String,
        pub attempts: i32,
        pub next_at: i64,
        pub next_by: i64,
        pub expires_at: i64,
        pub expires_by: i64,
        pub lease_owner: Option<String>,
        pub lease_until: i64,
        pub version: i64,
        pub last_code: Option<String>,
        pub created_at: i64,
        pub created_by: i64,
        pub updated_at: i64,
        pub updated_by: i64,
        pub sent_at: Option<i64>,
        pub sent_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod notification_attempts {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
    #[sea_orm(table_name = "notification_attempts")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub outbox_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub attempt_no: i32,
        pub token_version: i64,
        pub outcome: String,
        pub http_status: Option<i32>,
        pub reason_code: Option<String>,
        pub duration_ms: Option<i32>,
        pub started_at: i64,
        pub started_by: i64,
        pub finished_at: Option<i64>,
        pub finished_by: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
