//! Reviews of results: snapshots, comments and the rounds sent to an agent. Only adds tables.
use sea_orm::{ConnectionTrait, DbBackend};
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        for sql in TABLES {
            conn.execute_unprepared(&table(sql, manager.get_database_backend()))
                .await?;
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
            "Review history is retained on application rollback".into(),
        ))
    }
}

/// MySQL needs the long text type, and a collation that keeps case and accents apart.
fn table(sql: &str, backend: DbBackend) -> String {
    if backend != DbBackend::MySql {
        return sql.into();
    }
    let sql = sql.replace(" TEXT ", " LONGTEXT ");
    format!("{sql} DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin")
}

const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS result_reviews (
  id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL,
  subject_kind VARCHAR(24) NOT NULL, subject_id BIGINT NOT NULL,
  conversation_id BIGINT NOT NULL DEFAULT 0, work_item_id BIGINT NOT NULL DEFAULT 0,
  live_slot SMALLINT NULL, state VARCHAR(16) NOT NULL DEFAULT 'open',
  accepted_revision_id BIGINT NOT NULL DEFAULT 0, version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL,
  updated_by BIGINT NOT NULL DEFAULT 0, accepted_at BIGINT NOT NULL DEFAULT 0,
  accepted_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS result_review_revisions (
  id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, review_id BIGINT NOT NULL,
  number INTEGER NOT NULL,
  source_id BIGINT NOT NULL DEFAULT 0, source_key VARCHAR(160) NOT NULL DEFAULT '',
  content_hash VARCHAR(64) NOT NULL, asset_id BIGINT NOT NULL,
  truncated SMALLINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL,
  created_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS result_review_comments (
  id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, review_id BIGINT NOT NULL,
  number INTEGER NOT NULL,
  client_key VARCHAR(36) NOT NULL, state VARCHAR(16) NOT NULL DEFAULT 'open',
  body TEXT NOT NULL, body_by BIGINT NOT NULL DEFAULT 0,
  anchor_kind VARCHAR(24) NOT NULL, anchor_revision_id BIGINT NOT NULL,
  anchor_json TEXT NOT NULL,
  position_revision_id BIGINT NOT NULL, position_state VARCHAR(16) NOT NULL,
  position_json TEXT NOT NULL, version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL,
  updated_by BIGINT NOT NULL DEFAULT 0, resolved_at BIGINT NOT NULL DEFAULT 0,
  resolved_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS result_review_rounds (
  id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, review_id BIGINT NOT NULL,
  number INTEGER NOT NULL,
  request_id VARCHAR(36) NOT NULL, revision_id BIGINT NOT NULL,
  conversation_id BIGINT NOT NULL, chat_agent_id BIGINT NOT NULL DEFAULT 0,
  agent_id BIGINT NOT NULL,
  message_id BIGINT NOT NULL, turn_id BIGINT NOT NULL,
  created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0
)",
    "CREATE TABLE IF NOT EXISTS result_review_round_items (
  id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, round_id BIGINT NOT NULL,
  comment_id BIGINT NOT NULL, body TEXT NOT NULL,
  outcome VARCHAR(16) NOT NULL DEFAULT '', reply TEXT NOT NULL,
  replied_at BIGINT NOT NULL DEFAULT 0, replied_by BIGINT NOT NULL DEFAULT 0
)",
];

const INDEXES: &[(&str, &str, &str)] = &[
    (
        "result_reviews",
        "ux_rr_live",
        "CREATE UNIQUE INDEX ux_rr_live ON result_reviews(workspace_id,subject_kind,subject_id,live_slot)",
    ),
    (
        "result_reviews",
        "ix_rr_item",
        "CREATE INDEX ix_rr_item ON result_reviews(workspace_id,work_item_id)",
    ),
    (
        "result_reviews",
        "ix_rr_conversation",
        "CREATE INDEX ix_rr_conversation ON result_reviews(workspace_id,conversation_id)",
    ),
    (
        "result_review_revisions",
        "ux_rrv_number",
        "CREATE UNIQUE INDEX ux_rrv_number ON result_review_revisions(review_id,number)",
    ),
    (
        "result_review_revisions",
        "ix_rrv_source",
        "CREATE INDEX ix_rrv_source ON result_review_revisions(workspace_id,source_id)",
    ),
    (
        "result_review_comments",
        "ux_rrc_number",
        "CREATE UNIQUE INDEX ux_rrc_number ON result_review_comments(review_id,number)",
    ),
    (
        "result_review_comments",
        "ux_rrc_client",
        "CREATE UNIQUE INDEX ux_rrc_client ON result_review_comments(review_id,created_by,client_key)",
    ),
    (
        "result_review_rounds",
        "ux_rrr_number",
        "CREATE UNIQUE INDEX ux_rrr_number ON result_review_rounds(review_id,number)",
    ),
    (
        "result_review_rounds",
        "ux_rrr_request",
        "CREATE UNIQUE INDEX ux_rrr_request ON result_review_rounds(workspace_id,created_by,request_id)",
    ),
    (
        "result_review_rounds",
        "ix_rrr_turn",
        "CREATE INDEX ix_rrr_turn ON result_review_rounds(workspace_id,turn_id)",
    ),
    (
        "result_review_round_items",
        "ux_rri_comment",
        "CREATE UNIQUE INDEX ux_rri_comment ON result_review_round_items(round_id,comment_id)",
    ),
    (
        "result_review_round_items",
        "ix_rri_history",
        "CREATE INDEX ix_rri_history ON result_review_round_items(comment_id)",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collaboration::reviews::entities::*;
    use sea_orm::{Database, DatabaseConnection, EntityTrait, Iterable, QueryResult, Statement};

    async fn database() -> DatabaseConnection {
        let db = Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared("CREATE TABLE existing (id BIGINT PRIMARY KEY)")
            .await
            .unwrap();
        db
    }

    async fn rows(db: &DatabaseConnection, sql: String) -> Vec<QueryResult> {
        db.query_all_raw(Statement::from_string(DbBackend::Sqlite, sql))
            .await
            .unwrap()
    }

    async fn schema(db: &DatabaseConnection) -> Vec<(String, String)> {
        let sql = "SELECT name, COALESCE(sql,'') AS sql FROM sqlite_master ORDER BY name";
        rows(db, sql.into())
            .await
            .iter()
            .map(|row| {
                (
                    row.try_get("", "name").unwrap(),
                    row.try_get("", "sql").unwrap(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn result_review_migration_completes_after_any_interruption() {
        let db = database().await;
        Migration.up(&SchemaManager::new(&db)).await.unwrap();
        let complete = schema(&db).await;
        let named = |name: &str| complete.iter().any(|(found, _)| found == name);
        assert!(named("existing") && named("result_review_round_items"));
        assert!(INDEXES.iter().all(|(_, name, _)| named(name)));

        let statements: Vec<&str> = TABLES
            .iter()
            .copied()
            .chain(INDEXES.iter().map(|(_, _, sql)| *sql))
            .collect();
        for done in 0..=statements.len() {
            let db = database().await;
            for sql in &statements[..done] {
                db.execute_unprepared(sql).await.unwrap();
            }
            for _ in 0..2 {
                Migration.up(&SchemaManager::new(&db)).await.unwrap();
                assert_eq!(schema(&db).await, complete, "stopped after {done}");
            }
        }
        assert!(Migration.down(&SchemaManager::new(&db)).await.is_err());
        assert_eq!(schema(&db).await, complete);
    }

    #[test]
    fn result_review_tables_on_mysql() {
        for sql in TABLES {
            assert_eq!(table(sql, DbBackend::Postgres), *sql);
            let mysql = table(sql, DbBackend::MySql);
            assert!(mysql.ends_with(") DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin"));
            assert_eq!(
                mysql.matches("LONGTEXT").count(),
                sql.matches("TEXT").count()
            );
            // MySQL refuses a default on a text column.
            assert!(!mysql.contains("LONGTEXT NOT NULL DEFAULT"), "{mysql}");
        }
    }

    /// The entity has exactly the table's columns and can read a row.
    async fn mirrors<E: EntityTrait>(db: &DatabaseConnection, table: &str) {
        let (mut names, mut values) = (Vec::<String>::new(), Vec::new());
        for row in rows(
            db,
            format!("SELECT name, type FROM pragma_table_info('{table}')"),
        )
        .await
        {
            names.push(row.try_get("", "name").unwrap());
            let kind: String = row.try_get("", "type").unwrap();
            values.push(if kind.contains("INT") { "1" } else { "'x'" });
        }
        let columns: Vec<String> = E::Column::iter().map(|column| column.to_string()).collect();
        assert_eq!(columns, names, "{table}");
        db.execute_unprepared(&format!(
            "INSERT INTO {table} VALUES ({})",
            values.join(",")
        ))
        .await
        .unwrap();
        assert_eq!(E::find().all(db).await.unwrap().len(), 1, "{table}");
    }

    #[tokio::test]
    async fn result_review_entities_mirror_the_tables() {
        let db = database().await;
        Migration.up(&SchemaManager::new(&db)).await.unwrap();
        mirrors::<result_reviews::Entity>(&db, "result_reviews").await;
        mirrors::<result_review_revisions::Entity>(&db, "result_review_revisions").await;
        mirrors::<result_review_comments::Entity>(&db, "result_review_comments").await;
        mirrors::<result_review_rounds::Entity>(&db, "result_review_rounds").await;
        mirrors::<result_review_round_items::Entity>(&db, "result_review_round_items").await;
    }

    #[tokio::test]
    async fn result_review_allows_one_open_review_per_subject() {
        let db = database().await;
        Migration.up(&SchemaManager::new(&db)).await.unwrap();
        let insert = async |id: i64, slot: &str| {
            db.execute_unprepared(&format!(
                "INSERT INTO result_reviews (id,workspace_id,subject_kind,subject_id,live_slot,created_at,updated_at) \
                 VALUES ({id},1,'chat_file',7,{slot},1,1)"
            ))
            .await
        };
        for (id, slot) in [(1, "NULL"), (2, "NULL"), (3, "1")] {
            insert(id, slot).await.unwrap();
        }
        assert!(insert(4, "1").await.is_err());
    }
}
