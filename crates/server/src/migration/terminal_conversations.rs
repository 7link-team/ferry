//! Isolated storage for terminal conversations and their record mirror.
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use sea_orm_migration::prelude::*;

const CONVERSATIONS: &str = "terminal_conversations";
const MESSAGES: &str = "terminal_messages";

const CONVERSATION_DDL: &str = r"CREATE TABLE terminal_conversations (
 id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL, owner_id BIGINT NOT NULL, login_id BIGINT NOT NULL,
 host_id BIGINT NOT NULL, agent_id BIGINT NOT NULL, revision_id BIGINT NOT NULL,
 installation_id VARCHAR(128) NOT NULL, title VARCHAR(256) NOT NULL, cwd TEXT NOT NULL,
 request_id CHAR(36) NOT NULL, native_id CHAR(36) DEFAULT NULL UNIQUE, request_hash CHAR(64) NOT NULL,
 generation BIGINT NOT NULL DEFAULT 1 CHECK (generation = 1),
 phase VARCHAR(16) NOT NULL DEFAULT 'starting'
   CHECK (phase IN ('starting','running','stopping','unknown','ended','deleted')),
 start_deadline BIGINT NOT NULL CHECK (start_deadline > 0),
 exit_proof VARCHAR(20) DEFAULT NULL
   CHECK (exit_proof IN ('never_started','job_empty','boot_changed','confirmed')),
 record_state VARCHAR(12) NOT NULL DEFAULT 'waiting'
   CHECK (record_state IN ('waiting','reading','blocked','complete')),
 record_error VARCHAR(32) DEFAULT NULL,
 file_key CHAR(64) DEFAULT NULL, next_offset BIGINT NOT NULL DEFAULT 0 CHECK (next_offset >= 0),
 prefix_hash CHAR(64) DEFAULT NULL, chain_head CHAR(36) DEFAULT NULL,
 created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, ended_at BIGINT DEFAULT NULL,
 created_by BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
 ended_by BIGINT NOT NULL DEFAULT 0,
 UNIQUE (workspace_id,owner_id,request_id),
 CHECK ((record_state = 'blocked' AND record_error IS NOT NULL)
     OR (record_state <> 'blocked' AND record_error IS NULL)),
 CHECK (id > 0 AND workspace_id > 0 AND owner_id > 0),
 CHECK ((phase = 'deleted' AND native_id IS NULL
         AND login_id = 0 AND host_id = 0 AND agent_id = 0 AND revision_id = 0)
     OR (phase <> 'deleted' AND native_id IS NOT NULL
         AND login_id > 0 AND host_id > 0 AND agent_id > 0 AND revision_id > 0)),
 CHECK (created_at >= 0 AND updated_at >= 0 AND ended_at >= 0
        AND created_by >= 0 AND updated_by >= 0 AND ended_by >= 0),
 CHECK (next_offset = 0 OR (file_key IS NOT NULL AND prefix_hash IS NOT NULL)),
 CHECK ((phase = 'ended' AND exit_proof IS NOT NULL AND ended_at IS NOT NULL)
     OR (phase <> 'ended' AND exit_proof IS NULL AND ended_at IS NULL))
)";

const MESSAGE_DDL: &str = r"CREATE TABLE terminal_messages (
 conversation_id BIGINT NOT NULL, line_offset BIGINT NOT NULL CHECK (line_offset >= 0),
 block_no INTEGER NOT NULL CHECK (block_no BETWEEN 0 AND 127), source_uuid CHAR(36) NOT NULL,
 role VARCHAR(9) NOT NULL CHECK (role IN ('user','assistant')), body TEXT NOT NULL,
 created_at BIGINT NOT NULL CHECK (created_at >= 0),
 created_by BIGINT NOT NULL DEFAULT 0 CHECK (created_by >= 0),
 PRIMARY KEY (conversation_id,line_offset,block_no),
 UNIQUE (conversation_id,source_uuid,block_no),
 FOREIGN KEY (conversation_id) REFERENCES terminal_conversations(id) ON DELETE CASCADE
)";

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if !manager.has_column("hosts", "terminal_fence").await? {
            db.execute_unprepared(
                "ALTER TABLE hosts ADD COLUMN terminal_fence BIGINT NOT NULL DEFAULT 0",
            )
            .await?;
        }
        let suffix = if manager.get_database_backend() == DbBackend::MySql {
            " ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin"
        } else {
            ""
        };
        for (table, ddl) in [(CONVERSATIONS, CONVERSATION_DDL), (MESSAGES, MESSAGE_DDL)] {
            if !manager.has_table(table).await? {
                db.execute_unprepared(&format!("{ddl}{suffix}")).await?;
            }
        }
        for (index, columns) in [
            ("tc_list", "workspace_id,owner_id,updated_at,id"),
            ("tc_host", "workspace_id,host_id,phase"),
            ("tc_agent", "workspace_id,agent_id,phase"),
        ] {
            if !manager.has_index(CONVERSATIONS, index).await? {
                db.execute_unprepared(&format!(
                    "CREATE INDEX {index} ON {CONVERSATIONS}({columns})"
                ))
                .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Callers must stop all writers before rollback.
        let db = manager.get_connection();
        let backend = manager.get_database_backend();
        for table in [MESSAGES, CONVERSATIONS] {
            if manager.has_table(table).await?
                && db
                    .query_one_raw(Statement::from_string(
                        backend,
                        format!("SELECT 1 FROM {table} LIMIT 1"),
                    ))
                    .await?
                    .is_some()
            {
                return Err(DbErr::Custom(
                    "Terminal conversation tables must be empty before rollback".into(),
                ));
            }
        }
        for table in [MESSAGES, CONVERSATIONS] {
            db.execute_unprepared(&format!("DROP TABLE IF EXISTS {table}"))
                .await?;
        }
        if manager.has_column("hosts", "terminal_fence").await? {
            db.execute_unprepared("ALTER TABLE hosts DROP COLUMN terminal_fence")
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{Database, DatabaseConnection};

    const INSERT: &str = "INSERT INTO terminal_conversations
        (id,workspace_id,owner_id,login_id,host_id,agent_id,revision_id,
         installation_id,title,cwd,request_id,native_id,request_hash,start_deadline,created_at,updated_at)
        VALUES (1,2,3,4,5,6,7,'install','title','cwd',
        '00000000-0000-7000-8000-000000000001','00000000-0000-4000-8000-000000000001',
        '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',30,0,0)";

    async fn contract(db: &DatabaseConnection) {
        use crate::terminal_conversations::native_id_claimed;

        db.execute_unprepared("CREATE TABLE hosts (id BIGINT NOT NULL PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_unprepared("INSERT INTO hosts (id) VALUES (1)")
            .await
            .unwrap();
        let manager = SchemaManager::new(db);
        assert!(!manager.has_table(CONVERSATIONS).await.unwrap());
        assert!(!manager.has_table(MESSAGES).await.unwrap());
        Migration.up(&manager).await.unwrap();
        Migration.up(&manager).await.unwrap();
        db.execute_unprepared("INSERT INTO hosts (id) VALUES (2)")
            .await
            .unwrap();
        let fence_rows = db
            .query_all_raw(Statement::from_string(
                db.get_database_backend(),
                "SELECT terminal_fence FROM hosts ORDER BY id",
            ))
            .await
            .unwrap();
        assert_eq!(fence_rows.len(), 2);
        for row in fence_rows {
            assert_eq!(row.try_get::<i64>("", "terminal_fence").unwrap(), 0);
        }
        assert!(
            db.execute_unprepared("UPDATE hosts SET terminal_fence=NULL")
                .await
                .is_err()
        );
        db.execute_unprepared(INSERT).await.unwrap();
        let native_id = uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap();
        assert!(native_id_claimed(db, native_id).await.unwrap());

        let backend = db.get_database_backend();
        let defaults = db.query_one_raw(Statement::from_string(backend,
            "SELECT generation,phase,record_state,next_offset,created_by,updated_by,ended_by,
            exit_proof,ended_at,record_error,file_key,prefix_hash,chain_head FROM terminal_conversations"))
            .await.unwrap().unwrap();
        assert_eq!(defaults.try_get::<i64>("", "generation").unwrap(), 1);
        assert_eq!(defaults.try_get::<String>("", "phase").unwrap(), "starting");
        assert_eq!(
            defaults.try_get::<String>("", "record_state").unwrap(),
            "waiting"
        );
        for column in ["next_offset", "created_by", "updated_by", "ended_by"] {
            assert_eq!(defaults.try_get::<i64>("", column).unwrap(), 0);
        }
        for column in [
            "exit_proof",
            "record_error",
            "file_key",
            "prefix_hash",
            "chain_head",
        ] {
            assert_eq!(
                defaults.try_get::<Option<String>>("", column).unwrap(),
                None
            );
        }
        assert_eq!(
            defaults.try_get::<Option<i64>>("", "ended_at").unwrap(),
            None
        );

        for assignment in [
            "id=0",
            "workspace_id=0",
            "owner_id=0",
            "login_id=0",
            "host_id=0",
            "agent_id=0",
            "revision_id=0",
            "native_id=NULL",
            "phase='deleted'",
            "generation=2",
            "phase='invalid'",
            "start_deadline=0",
            "phase='ended'",
            "exit_proof='job_empty'",
            "ended_at=1",
            "record_state='blocked'",
            "record_state='invalid'",
            "record_error='bad_line'",
            "next_offset=-1",
            "next_offset=1",
            "created_at=-1",
            "updated_at=-1",
            "created_by=-1",
            "updated_by=-1",
            "ended_by=-1",
        ] {
            assert!(
                db.execute_unprepared(&format!("UPDATE terminal_conversations SET {assignment}"))
                    .await
                    .is_err(),
                "{assignment}"
            );
        }
        let duplicate = INSERT.replace("VALUES (1,", "VALUES (8,");
        assert!(
            db.execute_unprepared(
                &duplicate.replace("4000-8000-000000000001", "4000-8000-000000000002")
            )
            .await
            .is_err()
        );
        assert!(
            db.execute_unprepared(
                &duplicate.replace("7000-8000-000000000001", "7000-8000-000000000002")
            )
            .await
            .is_err()
        );

        let message = "INSERT INTO terminal_messages
            (conversation_id,line_offset,block_no,source_uuid,role,body,created_at)
            VALUES (1,0,0,'00000000-0000-4000-8000-000000000003','user','text',0)";
        assert!(
            db.execute_unprepared(&message.replace("VALUES (1,", "VALUES (8,"))
                .await
                .is_err()
        );
        db.execute_unprepared(message).await.unwrap();
        assert!(db.execute_unprepared(message).await.is_err());
        assert!(
            db.execute_unprepared(&message.replace("VALUES (1,0,", "VALUES (1,1,"))
                .await
                .is_err()
        );
        for assignment in [
            "role='system'",
            "line_offset=-1",
            "block_no=-1",
            "block_no=128",
            "created_at=-1",
            "created_by=-1",
        ] {
            assert!(
                db.execute_unprepared(&format!("UPDATE terminal_messages SET {assignment}"))
                    .await
                    .is_err(),
                "{assignment}"
            );
        }
        let defaults = db
            .query_one_raw(Statement::from_string(
                backend,
                "SELECT created_by FROM terminal_messages",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(defaults.try_get::<i64>("", "created_by").unwrap(), 0);
        assert!(Migration.down(&manager).await.is_err());
        db.execute_unprepared(
            "UPDATE terminal_conversations SET phase='ended',exit_proof='job_empty',ended_at=10",
        )
        .await
        .unwrap();
        assert!(native_id_claimed(db, native_id).await.unwrap());
        db.execute_unprepared("UPDATE terminal_conversations SET phase='deleted',login_id=0,host_id=0,agent_id=0,revision_id=0,native_id=NULL,exit_proof=NULL,ended_at=NULL").await.unwrap();
        assert!(!native_id_claimed(db, native_id).await.unwrap());
        db.execute_unprepared(
            &duplicate.replace("7000-8000-000000000001", "7000-8000-000000000002"),
        )
        .await
        .unwrap();
        db.execute_unprepared("DELETE FROM terminal_conversations")
            .await
            .unwrap();
        assert!(
            db.query_one_raw(Statement::from_string(
                backend,
                "SELECT 1 FROM terminal_messages"
            ))
            .await
            .unwrap()
            .is_none()
        );
        Migration.down(&manager).await.unwrap();
        assert!(!manager.has_column("hosts", "terminal_fence").await.unwrap());
        let rows = db
            .query_all_raw(Statement::from_string(backend, "SELECT id FROM hosts"))
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(!manager.has_table(MESSAGES).await.unwrap());
        assert!(!manager.has_table(CONVERSATIONS).await.unwrap());
        db.execute_unprepared("DROP TABLE hosts").await.unwrap();
    }

    #[tokio::test]
    async fn terminal_schema_sqlite() {
        let mut options = sea_orm::ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared("PRAGMA foreign_keys=ON")
            .await
            .unwrap();
        contract(&db).await;
    }

    #[tokio::test]
    #[ignore = "requires a dedicated empty PostgreSQL or MySQL 8.0.16+ database"]
    async fn terminal_schema_external() {
        let url = std::env::var("FERRY_TERMINAL_TEST_DATABASE_URL").unwrap();
        let db = Database::connect(url).await.unwrap();
        assert!(matches!(
            db.get_database_backend(),
            DbBackend::Postgres | DbBackend::MySql
        ));
        contract(&db).await;
    }
}
