//! Workspace-scoped goals, measurements and alignment. Existing work items keep their schema.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        use sea_orm::ConnectionTrait;
        let conn = manager.get_connection();
        for sql in TABLES {
            conn.execute_unprepared(sql).await?;
        }
        for (table, name, sql) in INDEXES {
            if !manager.has_index(table, name).await? {
                conn.execute_unprepared(sql).await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Goal history is retained on application rollback".into(),
        ))
    }
}

const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS okr_teams (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, name VARCHAR(120) NOT NULL,
  state VARCHAR(16) NOT NULL DEFAULT 'active', version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS okr_team_members (
  team_id BIGINT NOT NULL, user_id BIGINT NOT NULL, workspace_id BIGINT NOT NULL,
  team_role VARCHAR(16) NOT NULL DEFAULT 'member', state VARCHAR(16) NOT NULL DEFAULT 'active',
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY(team_id,user_id)
)",
    "CREATE TABLE IF NOT EXISTS okr_objectives (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, owner_id BIGINT NOT NULL,
  team_id BIGINT NOT NULL DEFAULT 0, parent_kr_id BIGINT NOT NULL DEFAULT 0,
  scope VARCHAR(16) NOT NULL, visibility VARCHAR(16) NOT NULL DEFAULT 'scoped',
  title VARCHAR(200) NOT NULL, description TEXT NOT NULL,
  period_kind VARCHAR(16) NOT NULL, start_date VARCHAR(10) NOT NULL,
  end_date VARCHAR(10) NOT NULL, timezone VARCHAR(80) NOT NULL,
  state VARCHAR(16) NOT NULL DEFAULT 'draft', closure_note TEXT NOT NULL,
  version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
  closed_at BIGINT NOT NULL DEFAULT 0, closed_by BIGINT NOT NULL DEFAULT 0,
  archived_at BIGINT NOT NULL DEFAULT 0, archived_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS okr_key_results (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, objective_id BIGINT NOT NULL,
  title VARCHAR(200) NOT NULL, measure_kind VARCHAR(16) NOT NULL, unit VARCHAR(32) NOT NULL,
  definition TEXT NOT NULL, baseline_value BIGINT NOT NULL, target_value BIGINT NOT NULL,
  final_update_id BIGINT NOT NULL DEFAULT 0, state VARCHAR(16) NOT NULL DEFAULT 'active',
  version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS okr_updates (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, key_result_id BIGINT NOT NULL,
  actual_value BIGINT NOT NULL, observation_date VARCHAR(10) NOT NULL,
  source VARCHAR(300) NOT NULL, evidence_url VARCHAR(2048) NOT NULL, note TEXT NOT NULL,
  corrects_id BIGINT NOT NULL DEFAULT 0, client_id VARCHAR(80) NOT NULL,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS okr_delivery_links (
  workspace_id BIGINT NOT NULL, key_result_id BIGINT NOT NULL,
  target_id BIGINT NOT NULL, target_kind VARCHAR(16) NOT NULL, active BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY(workspace_id,key_result_id,target_kind,target_id)
)",
];

const INDEXES: &[(&str, &str, &str)] = &[
    (
        "okr_teams",
        "okr_teams_ws",
        "CREATE INDEX okr_teams_ws ON okr_teams(workspace_id,state)",
    ),
    (
        "okr_team_members",
        "okr_team_members_user",
        "CREATE INDEX okr_team_members_user ON okr_team_members(workspace_id,user_id,state)",
    ),
    (
        "okr_objectives",
        "okr_objectives_period",
        "CREATE INDEX okr_objectives_period ON okr_objectives(workspace_id,state,scope,period_kind,start_date)",
    ),
    (
        "okr_objectives",
        "okr_objectives_owner",
        "CREATE INDEX okr_objectives_owner ON okr_objectives(workspace_id,owner_id,state)",
    ),
    (
        "okr_objectives",
        "okr_objectives_team",
        "CREATE INDEX okr_objectives_team ON okr_objectives(workspace_id,team_id,state)",
    ),
    (
        "okr_objectives",
        "okr_objectives_parent",
        "CREATE INDEX okr_objectives_parent ON okr_objectives(workspace_id,parent_kr_id,id)",
    ),
    (
        "okr_key_results",
        "okr_key_results_objective",
        "CREATE INDEX okr_key_results_objective ON okr_key_results(workspace_id,objective_id,state)",
    ),
    (
        "okr_updates",
        "okr_updates_history",
        "CREATE INDEX okr_updates_history ON okr_updates(workspace_id,key_result_id,observation_date,id)",
    ),
    (
        "okr_updates",
        "okr_updates_correction",
        "CREATE INDEX okr_updates_correction ON okr_updates(workspace_id,key_result_id,corrects_id)",
    ),
    (
        "okr_updates",
        "okr_updates_client",
        "CREATE UNIQUE INDEX okr_updates_client ON okr_updates(workspace_id,key_result_id,client_id)",
    ),
    (
        "okr_delivery_links",
        "okr_delivery_links_target",
        "CREATE INDEX okr_delivery_links_target ON okr_delivery_links(workspace_id,target_kind,target_id,active)",
    ),
];
