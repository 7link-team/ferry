use super::*;

pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str {
        "cluster_files_v1"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let (text, state, bytes, engine) = match m.get_database_backend() {
            DbBackend::Sqlite => ("TEXT", "TEXT", "BLOB", ""),
            DbBackend::Postgres => ("VARCHAR(64)", "VARCHAR(16)", "BYTEA", ""),
            DbBackend::MySql => (
                "VARCHAR(64) CHARACTER SET ascii COLLATE ascii_bin",
                "VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin",
                "LONGBLOB",
                " ENGINE=InnoDB",
            ),
            _ => return Err(DbErr::Custom("unsupported database".into())),
        };
        let audit = "
            created_at BIGINT NOT NULL,
            created_by BIGINT NOT NULL DEFAULT 0,
            updated_at BIGINT NOT NULL,
            updated_by BIGINT NOT NULL DEFAULT 0";
        let db = m.get_connection();
        db.execute_unprepared(&format!(
            "CREATE TABLE IF NOT EXISTS file_objects (
                id {text} NOT NULL PRIMARY KEY,
                object_key {bytes} NOT NULL,
                key_hash {text} NOT NULL,
                head_key {text} UNIQUE,
                state {state} NOT NULL CHECK (state IN ('writing','ready','retired','tombstone')),
                writer_boot {text} NOT NULL,
                byte_len BIGINT CHECK (byte_len >= 0),
                sha256 {text},
                {audit},
                CHECK ((state IN ('ready','tombstone') AND head_key IS NOT NULL AND head_key = key_hash)
                    OR (state IN ('writing','retired') AND head_key IS NULL)),
                CHECK (state <> 'ready' OR (byte_len IS NOT NULL AND sha256 IS NOT NULL))
            ){engine}"
        )).await?;
        db.execute_unprepared(&format!(
            "CREATE TABLE IF NOT EXISTS file_copies (
                object_id {text} NOT NULL,
                node_id BIGINT NOT NULL,
                attempt_id {text} NOT NULL UNIQUE,
                volume_id {text} NOT NULL,
                writer_boot {text} NOT NULL,
                state {state} NOT NULL CHECK (state IN ('writing','durable','bad','retiring')),
                {audit},
                PRIMARY KEY (object_id, node_id),
                FOREIGN KEY (object_id) REFERENCES file_objects(id)
            ){engine}"
        ))
        .await?;
        for (table, index, columns) in [
            ("file_objects", "file_objects_state", &["state", "id"][..]),
            ("file_objects", "file_objects_key", &["key_hash", "id"][..]),
            (
                "file_copies",
                "file_copies_node",
                &["node_id", "state", "object_id"][..],
            ),
        ] {
            if !m.has_index(table, index).await? {
                let mut statement = Index::create();
                statement.name(index).table(Alias::new(table));
                for &column in columns {
                    statement.col(Alias::new(column));
                }
                m.create_index(statement.to_owned()).await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Cluster file data is retained on application rollback".into(),
        ))
    }
}
