//! Stage one. Schema metadata is checked on re-entry after partially committed DDL.
use super::*;
use sea_orm::{ConnectionTrait, Statement};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_identity_preserves_literals_and_boolean_groups() {
        assert_eq!(
            check_text(
                "((attempts between 0 and 6) and (version >= 0) and (expires_at > created_at))"
            ),
            check_text("attempts BETWEEN 0 AND 6 AND version >= 0 AND expires_at > created_at")
        );
        assert_eq!(
            check_text(
                "((state)::text = ANY ((ARRAY['pending'::character varying, 'sent'::character varying])::text[]))"
            ),
            check_text("state IN ('pending','sent')")
        );
        for bad in [
            "state='act ive'",
            "state='ACTIVE'",
            "state='act(ive)'",
            "state='active '",
        ] {
            assert_ne!(check_text("state='active'"), check_text(bad));
        }
        assert_ne!(
            check_text("id>0 AND (member_id>0 OR user_id>0)"),
            check_text("(id>0 AND member_id>0) OR user_id>0")
        );
        assert_eq!(
            check_text("(categories >= 0) AND (categories <= 127)"),
            check_text("categories BETWEEN 0 AND 127")
        );
        assert_eq!(
            check_text("((state)::text = 'active'::text)"),
            check_text("state='active'")
        );
    }

    #[test]
    fn index_catalog_includes_every_key_part() {
        for (backend, first, second, descending, prefix, nonunique) in [
            (
                DbBackend::Postgres,
                "workspace_id:0:1",
                "token_hash:0:1",
                "id:3:1",
                "token_hash:1:1",
                "token_hash:0:0",
            ),
            (
                DbBackend::MySql,
                "workspace_id:A:0:BTREE:0",
                "token_hash:A:0:BTREE:0",
                "id:D:0:BTREE:0",
                "token_hash:A:8:BTREE:0",
                "token_hash:A:0:BTREE:1",
            ),
        ] {
            let matches = |parts: &[&str]| {
                index_matches(
                    backend,
                    true,
                    &["workspace_id", "token_hash"],
                    &parts.iter().map(|s| String::from(*s)).collect::<Vec<_>>(),
                )
            };
            assert!(matches(&[first, second]));
            assert!(!matches(&[first, second, descending]));
            assert!(!matches(&[second, first]));
            assert!(!matches(&[first, prefix]));
            assert!(!matches(&[first, nonunique]));
            assert!(!matches(&[first]));
        }
    }

    #[test]
    fn mysql_catalog_text_equals_its_definition() {
        // As MySQL 8.4 returns it from information_schema.check_constraints.
        let stored = r"((`kind` in (_utf8mb4\'approval\',_utf8mb4\'question\')) and (`source_ref` <> _utf8mb4\'\'))";
        let wanted = "kind IN ('approval','question') AND source_ref<>''";
        assert_eq!(check_text(&mysql_clause(stored)), check_text(wanted));
        assert_ne!(
            check_text(&mysql_clause(&stored.replace("question", "Question"))),
            check_text(wanted)
        );
    }

    #[tokio::test]
    async fn sqlite_rejects_spaces_inside_literals() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared("CREATE TABLE platform_state(id INTEGER PRIMARY KEY)")
            .await
            .unwrap();
        let table = TABLES
            .iter()
            .find(|d| d.name == "push_devices")
            .unwrap()
            .table(DbBackend::Sqlite);
        let sql = table
            .to_string(SqliteQueryBuilder)
            .replace("'active'", "'act ive'");
        db.execute_unprepared(&sql).await.unwrap();
        assert!(Migration.up(&SchemaManager::new(&db)).await.is_err());
    }

    #[tokio::test]
    #[ignore = "requires NOTIFICATION_SCHEMA_TEST_URL pointing to an empty dedicated PostgreSQL or MySQL database"]
    async fn server_rejects_different_checks_and_indexes() {
        let db = sea_orm::Database::connect(
            std::env::var("NOTIFICATION_SCHEMA_TEST_URL").expect("dedicated empty database"),
        )
        .await
        .expect("test database");
        let backend = db.get_database_backend();
        assert!(matches!(backend, DbBackend::MySql | DbBackend::Postgres));
        let m = SchemaManager::new(&db);
        db.execute_unprepared("CREATE TABLE platform_state(id BIGINT PRIMARY KEY)")
            .await
            .unwrap();
        Migration.up(&m).await.unwrap();
        Migration.up(&m).await.unwrap();
        let drop_index = if backend == DbBackend::MySql {
            "DROP INDEX ux_pd_token ON push_devices"
        } else {
            "DROP INDEX ux_pd_token"
        };
        db.execute_unprepared(drop_index).await.unwrap();
        db.execute_unprepared(
            "CREATE UNIQUE INDEX ux_pd_token ON push_devices(workspace_id,token_hash,id DESC)",
        )
        .await
        .unwrap();
        let err = Migration.up(&m).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("incompatible notification schema: ux_pd_token")
        );
        db.execute_unprepared(drop_index).await.unwrap();
        db.execute_unprepared("CREATE INDEX ux_pd_token ON push_devices(user_id)")
            .await
            .unwrap();
        assert!(Migration.up(&m).await.is_err());
        db.execute_unprepared(drop_index).await.unwrap();
        Migration.up(&m).await.unwrap();
        let table = TABLES
            .iter()
            .find(|d| d.name == "push_devices")
            .unwrap()
            .table(backend);
        let ddl = if backend == DbBackend::MySql {
            table.to_string(MysqlQueryBuilder)
        } else {
            table.to_string(PostgresQueryBuilder)
        };
        // Preserve the compatible table and its indexes; install a same-name incompatible table.
        db.execute_unprepared("ALTER TABLE push_devices RENAME TO prior_devices")
            .await
            .unwrap();
        db.execute_unprepared(&ddl.replace("'active'", "'ACTIVE'"))
            .await
            .unwrap();
        let error = Migration.up(&m).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("incompatible notification schema: push_devices")
        );
    }

    #[tokio::test]
    async fn resume_only_compatible_ddl() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared("CREATE TABLE platform_state(id INTEGER PRIMARY KEY); INSERT INTO platform_state VALUES(1)").await.unwrap();
        let m = SchemaManager::new(&db);
        Migration.up(&m).await.unwrap();
        db.execute_unprepared("DROP INDEX ux_pd_token")
            .await
            .unwrap();
        Migration.up(&m).await.unwrap();
        assert!(m.has_index("push_devices", "ux_pd_token").await.unwrap());
        assert!(db.execute_unprepared("INSERT INTO notification_preferences(workspace_id,member_id,user_id,categories,updated_at) VALUES(1,1,1,128,1)").await.is_err());
        assert!(Migration.down(&m).await.is_err());
        db.execute_unprepared(
            "DROP INDEX ux_pd_token; CREATE INDEX ux_pd_token ON push_devices(user_id)",
        )
        .await
        .unwrap();
        assert!(Migration.up(&m).await.is_err());
        db.execute_unprepared(
            "DROP INDEX ux_pd_token; ALTER TABLE notification_requests ADD COLUMN extra INTEGER",
        )
        .await
        .unwrap();
        assert!(Migration.up(&m).await.is_err());
    }
}

pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str {
        "notification_service"
    }
}

struct Definition {
    name: &'static str,
    // name, SQL type, nullable, integer default
    columns: &'static [(&'static str, &'static str, bool, Option<i64>)],
    primary: &'static [&'static str],
    checks: &'static [&'static str],
    indexes: &'static [(&'static str, bool, &'static [&'static str])],
}
const TABLES: &[Definition] = &[
    Definition {
        name: "notification_preferences",
        columns: &[
            ("workspace_id", "bigint", false, None),
            ("member_id", "bigint", false, None),
            ("user_id", "bigint", false, None),
            ("categories", "integer", false, Some(0)),
            ("version", "bigint", false, Some(1)),
            ("updated_at", "bigint", false, None),
            ("updated_by", "bigint", false, Some(0)),
        ],
        primary: &["workspace_id", "member_id"],
        checks: &[
            "workspace_id>0 AND member_id>0 AND user_id>0 AND version>0",
            "categories BETWEEN 0 AND 127",
        ],
        indexes: &[],
    },
    Definition {
        name: "notification_requests",
        columns: &[
            ("id", "bigint", false, None),
            ("workspace_id", "bigint", false, None),
            ("kind", "varchar(32)", false, None),
            ("source_id", "bigint", false, None),
            ("source_ref", "text", true, None),
            ("dedup_key", "varchar(64)", false, None),
            ("finished_at", "bigint", true, None),
            ("finished_by", "bigint", false, Some(0)),
            ("created_at", "bigint", false, None),
            ("created_by", "bigint", false, Some(0)),
        ],
        primary: &["id"],
        checks: &[
            "id>0 AND workspace_id>0 AND source_id>0",
            "(kind IN ('approval','question','pipeline_approval') AND source_ref IS NOT NULL AND source_ref<>'') OR (kind NOT IN ('approval','question','pipeline_approval') AND source_ref IS NULL)",
        ],
        indexes: &[
            ("ux_nr_key", true, &["workspace_id", "dedup_key"]),
            ("ix_nr_time", false, &["finished_at", "id"]),
        ],
    },
    Definition {
        name: "notification_recipients",
        columns: &[
            ("workspace_id", "bigint", false, None),
            ("notification_id", "bigint", false, None),
            ("member_id", "bigint", false, None),
            ("user_id", "bigint", false, None),
            ("created_at", "bigint", false, None),
            ("created_by", "bigint", false, Some(0)),
            ("read_at", "bigint", true, None),
            ("read_by", "bigint", false, Some(0)),
            ("deleted_at", "bigint", true, None),
            ("deleted_by", "bigint", false, Some(0)),
        ],
        primary: &["notification_id", "member_id"],
        checks: &["workspace_id>0 AND notification_id>0 AND member_id>0 AND user_id>0"],
        indexes: &[
            (
                "ix_nt_box",
                false,
                &[
                    "workspace_id",
                    "member_id",
                    "deleted_at",
                    "created_at",
                    "notification_id",
                ],
            ),
            (
                "ix_nt_unread",
                false,
                &["workspace_id", "member_id", "deleted_at", "read_at"],
            ),
        ],
    },
    Definition {
        name: "push_devices",
        columns: &[
            ("id", "bigint", false, None),
            ("workspace_id", "bigint", false, None),
            ("member_id", "bigint", false, None),
            ("user_id", "bigint", false, None),
            ("session_id", "bigint", false, None),
            ("installation_id", "varchar(36)", false, None),
            ("binding_id", "varchar(32)", false, None),
            ("platform", "varchar(16)", true, None),
            ("provider", "varchar(16)", true, None),
            ("token_sealed", "text", true, None),
            ("token_hash", "varchar(64)", true, None),
            ("token_version", "bigint", false, Some(1)),
            ("version", "bigint", false, None),
            ("locale", "varchar(16)", false, None),
            ("timezone", "varchar(64)", false, None),
            ("categories", "integer", false, Some(0)),
            ("quiet_start", "integer", true, None),
            ("quiet_end", "integer", true, None),
            ("state", "varchar(16)", false, None),
            ("created_at", "bigint", false, None),
            ("created_by", "bigint", false, Some(0)),
            ("updated_at", "bigint", false, None),
            ("updated_by", "bigint", false, Some(0)),
            ("revoked_at", "bigint", true, None),
            ("revoked_by", "bigint", false, Some(0)),
        ],
        primary: &["id"],
        checks: &[
            "id > 0 AND workspace_id > 0 AND member_id > 0 AND user_id > 0 AND session_id > 0 AND token_version > 0 AND version > 0",
            "(platform IS NOT NULL AND provider IS NOT NULL AND ((platform='ios' AND provider='apns') OR (platform='android' AND provider IN ('fcm','unifiedpush')))) OR (state<>'active' AND platform IS NULL AND provider IS NULL)",
            "locale IN ('zh-CN','zh-TW','en-US','ja-JP','ko-KR','ms-MY')",
            "categories BETWEEN 0 AND 127",
            "(quiet_start IS NULL AND quiet_end IS NULL) OR (quiet_start IS NOT NULL AND quiet_end IS NOT NULL AND quiet_start BETWEEN 0 AND 1439 AND quiet_end BETWEEN 0 AND 1439 AND quiet_start <> quiet_end)",
            "(state='active' AND token_sealed IS NOT NULL AND token_hash IS NOT NULL AND revoked_at IS NULL) OR (state IN ('revoked','invalid') AND token_sealed IS NULL AND token_hash IS NULL AND revoked_at IS NOT NULL)",
        ],
        indexes: &[
            ("ux_pd_install", true, &["workspace_id", "installation_id"]),
            ("ux_pd_binding", true, &["binding_id"]),
            ("ux_pd_token", true, &["workspace_id", "token_hash"]),
            ("ix_pd_session", false, &["session_id"]),
            (
                "ix_pd_members",
                false,
                &["workspace_id", "state", "user_id"],
            ),
            ("ix_pd_retention", false, &["state", "updated_at"]),
        ],
    },
    Definition {
        name: "push_outbox",
        columns: &[
            ("id", "bigint", false, None),
            ("workspace_id", "bigint", false, None),
            ("device_id", "bigint", false, None),
            ("binding_id", "varchar(32)", false, None),
            ("channel_epoch", "bigint", false, None),
            ("event_id", "varchar(32)", false, None),
            ("notification_id", "bigint", false, None),
            ("member_id", "bigint", false, None),
            ("user_id", "bigint", false, None),
            ("provider", "varchar(16)", false, None),
            ("state", "varchar(16)", false, None),
            ("attempts", "integer", false, Some(0)),
            ("next_at", "bigint", false, None),
            ("next_by", "bigint", false, Some(0)),
            ("expires_at", "bigint", false, None),
            ("expires_by", "bigint", false, Some(0)),
            ("lease_owner", "varchar(64)", true, None),
            ("lease_until", "bigint", false, Some(0)),
            ("version", "bigint", false, Some(0)),
            ("last_code", "varchar(64)", true, None),
            ("created_at", "bigint", false, None),
            ("created_by", "bigint", false, Some(0)),
            ("updated_at", "bigint", false, None),
            ("updated_by", "bigint", false, Some(0)),
            ("sent_at", "bigint", true, None),
            ("sent_by", "bigint", false, Some(0)),
        ],
        primary: &["id"],
        checks: &[
            "id > 0 AND workspace_id > 0 AND device_id > 0 AND notification_id > 0 AND channel_epoch > 0",
            "member_id>0 AND user_id>0 AND provider IN ('apns','fcm','unifiedpush')",
            "state IN ('pending','leased','sent','cancelled','dead')",
            "attempts BETWEEN 0 AND 6 AND version >= 0 AND expires_at > created_at",
            "state<>'pending' OR attempts<6",
            "(state='leased' AND lease_owner IS NOT NULL AND lease_until > 0) OR (state<>'leased' AND lease_owner IS NULL AND lease_until=0)",
            "(state='sent' AND sent_at IS NOT NULL) OR (state<>'sent' AND sent_at IS NULL)",
        ],
        indexes: &[
            ("ux_po_event", true, &["event_id"]),
            ("ux_po_dedup", true, &["binding_id", "notification_id"]),
            (
                "ix_po_binding",
                false,
                &["device_id", "binding_id", "state"],
            ),
            ("ix_po_due", false, &["state", "next_at", "id"]),
            ("ix_po_lease", false, &["state", "lease_until", "id"]),
            ("ix_po_retention", false, &["state", "updated_at"]),
            ("ix_po_parent", false, &["notification_id", "state", "id"]),
            ("ix_po_list", false, &["workspace_id", "created_at", "id"]),
        ],
    },
    Definition {
        name: "notification_attempts",
        columns: &[
            ("outbox_id", "bigint", false, None),
            ("attempt_no", "integer", false, None),
            ("token_version", "bigint", false, None),
            ("outcome", "varchar(16)", false, None),
            ("http_status", "integer", true, None),
            ("reason_code", "varchar(64)", true, None),
            ("duration_ms", "integer", true, None),
            ("started_at", "bigint", false, None),
            ("started_by", "bigint", false, Some(0)),
            ("finished_at", "bigint", true, None),
            ("finished_by", "bigint", false, Some(0)),
        ],
        primary: &["outbox_id", "attempt_no"],
        checks: &[
            "outbox_id>0 AND attempt_no BETWEEN 1 AND 6",
            "token_version>0",
            "http_status BETWEEN 100 AND 599 AND duration_ms>=0",
            "outcome IN ('started','accepted','temporary','permanent','unknown')",
            "(outcome='started' AND finished_at IS NULL) OR (outcome<>'started' AND finished_at IS NOT NULL)",
        ],
        indexes: &[],
    },
];
fn incompatible(name: &str) -> DbErr {
    DbErr::Custom(format!("incompatible notification schema: {name}"))
}

impl Definition {
    fn table(&self, backend: DbBackend) -> TableCreateStatement {
        let mut table = create_table(self.name, backend);
        if backend == DbBackend::MySql {
            table.engine("InnoDB");
        }
        for &(name, ty, nullable, default) in self.columns {
            let mut col = ColumnDef::new(Alias::new(name));
            match ty {
                "bigint" => col.big_integer(),
                "integer" => col.integer(),
                "text" => col.text(),
                width => col.string_len(
                    width[8..width.len() - 1]
                        .parse()
                        .expect("static varchar length"),
                ),
            };
            if nullable {
                col.null();
            } else {
                col.not_null();
            }
            if let Some(value) = default {
                col.default(value);
            }
            table.col(col);
        }
        let mut pk = Index::create();
        for &key in self.primary {
            pk.col(Alias::new(key));
        }
        table.primary_key(&mut pk);
        for &check in self.checks {
            table.check(Expr::cust(check));
        }
        table
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let backend = m.get_database_backend();
        if m.has_column("platform_state", "push_config").await? {
            let sql = match backend {
                DbBackend::Sqlite => {
                    "SELECT name FROM pragma_table_info('platform_state') WHERE name='push_config' AND lower(type)='text' AND [notnull]=0 AND dflt_value IS NULL"
                }
                DbBackend::Postgres => {
                    "SELECT column_name FROM information_schema.columns WHERE table_schema=current_schema() AND table_name='platform_state' AND column_name='push_config' AND data_type='text' AND is_nullable='YES' AND column_default IS NULL"
                }
                DbBackend::MySql => {
                    "SELECT column_name FROM information_schema.columns WHERE table_schema=DATABASE() AND table_name='platform_state' AND column_name='push_config' AND data_type='text' AND is_nullable='YES' AND column_default IS NULL"
                }
                _ => return Err(incompatible("backend")),
            };
            if m.get_connection()
                .query_one_raw(Statement::from_string(backend, sql))
                .await?
                .is_none()
            {
                return Err(incompatible("platform_state.push_config"));
            }
        } else {
            m.alter_table(
                Table::alter()
                    .table(Alias::new("platform_state"))
                    .add_column(ColumnDef::new(Alias::new("push_config")).text().null())
                    .to_owned(),
            )
            .await?;
        }
        for d in TABLES {
            let table = d.table(backend);
            if !m.has_table(d.name).await? {
                m.create_table(table).await?;
            } else if backend == DbBackend::Sqlite {
                sqlite_definition(
                    m,
                    d.name,
                    &table.to_string(sea_orm::sea_query::SqliteQueryBuilder),
                )
                .await?;
            } else {
                verify_table(m, d).await?
            }
            for &(name, unique, columns) in d.indexes {
                let mut idx = Index::create();
                idx.name(name).table(Alias::new(d.name));
                if unique {
                    idx.unique();
                }
                for &col in columns {
                    idx.col(Alias::new(col));
                }
                if !m.has_index(d.name, name).await? {
                    m.create_index(idx).await?;
                } else if backend == DbBackend::Sqlite {
                    sqlite_definition(
                        m,
                        name,
                        &idx.to_string(sea_orm::sea_query::SqliteQueryBuilder),
                    )
                    .await?;
                } else {
                    verify_index(m, d.name, name, unique, columns).await?
                }
            }
        }
        Ok(())
    }
    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "notification data and migration registration must be retained".into(),
        ))
    }
}

// Only identifiers from TABLES enter catalog queries. No application data is read.
async fn sqlite_definition(m: &SchemaManager<'_>, name: &str, expected: &str) -> Result<(), DbErr> {
    let row = m
        .get_connection()
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            format!("SELECT sql FROM sqlite_master WHERE name='{name}'"),
        ))
        .await?
        .ok_or_else(|| incompatible(name))?;
    let normalize = |s: &str| {
        let mut tokens = sql_tokens(s);
        if tokens.get(0).map(String::as_str) == Some("create")
            && tokens.get(1).map(String::as_str) == Some("table")
            && tokens
                .get(2..5)
                .is_some_and(|v| v == ["if", "not", "exists"])
        {
            tokens.drain(2..5);
        }
        if tokens.last().is_some_and(|s| s == ";") {
            tokens.pop();
        }
        tokens
    };
    if normalize(&row.try_get::<String>("", "sql")?) != normalize(expected) {
        return Err(incompatible(name));
    }
    Ok(())
}
async fn metadata(m: &SchemaManager<'_>, sql: String) -> Result<Vec<String>, DbErr> {
    m.get_connection()
        .query_all_raw(Statement::from_string(m.get_database_backend(), sql))
        .await?
        .into_iter()
        .map(|r| r.try_get("", "definition"))
        .collect()
}
// Compare every key part in ordinal order. Filtering unsupported parts out
// of the catalog query could turn a longer index into an apparent match.
fn index_matches(backend: DbBackend, unique: bool, columns: &[&str], rows: &[String]) -> bool {
    let suffix = match backend {
        DbBackend::MySql => format!(":A:0:BTREE:{}", u8::from(!unique)),
        DbBackend::Postgres => format!(":0:{}", u8::from(unique)),
        _ => return false,
    };
    rows.len() == columns.len()
        && rows
            .iter()
            .zip(columns)
            .all(|(row, column)| row.strip_suffix(suffix.as_str()) == Some(*column))
}

async fn verify_index(
    m: &SchemaManager<'_>,
    table: &str,
    name: &str,
    unique: bool,
    columns: &[&str],
) -> Result<(), DbErr> {
    let sql = if m.get_database_backend() == DbBackend::MySql {
        format!(
            "SELECT concat(column_name,':',collation,':',coalesce(sub_part,0),':',index_type,':',non_unique) AS definition FROM information_schema.statistics WHERE table_schema=DATABASE() AND table_name='{table}' AND index_name='{name}' ORDER BY seq_in_index"
        )
    } else {
        format!(
            "SELECT concat(pg_get_indexdef(i.indexrelid,n,true),':',i.indoption[n-1],':',i.indisunique::int) AS definition FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid CROSS JOIN LATERAL generate_series(1,i.indnatts) n WHERE i.indrelid='{table}'::regclass AND c.relname='{name}' AND i.indisvalid AND i.indpred IS NULL AND i.indexprs IS NULL AND i.indnkeyatts=i.indnatts ORDER BY n"
        )
    };
    if !index_matches(
        m.get_database_backend(),
        unique,
        columns,
        &metadata(m, sql).await?,
    ) {
        return Err(incompatible(name));
    }
    Ok(())
}

// Tokenize only the DDL vocabulary used here. Quoted bytes (including escaped
// delimiters) never participate in whitespace, keyword or operator rewriting.
fn sql_tokens(mut text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    while !text.is_empty() {
        let c = text.chars().next().unwrap();
        if c.is_ascii_whitespace() {
            text = &text[1..];
            continue;
        }
        let len = if matches!(c, '\'' | '"' | '`') {
            let mut end = 1;
            while end < text.len() {
                let ch = text.as_bytes()[end];
                end += 1;
                if ch == c as u8 {
                    if text.as_bytes().get(end) == Some(&ch) {
                        end += 1
                    } else {
                        break;
                    }
                }
            }
            end
        } else if c.is_ascii_alphanumeric() || c == '_' {
            text.bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count()
        } else if ["::", "<>", "<=", ">="]
            .iter()
            .any(|op| text.starts_with(*op))
        {
            2
        } else {
            c.len_utf8()
        };
        let (word, rest) = text.split_at(len);
        tokens.push(if matches!(c, '\'' | '"' | '`') {
            word.to_owned()
        } else {
            word.to_ascii_lowercase()
        });
        text = rest;
    }
    tokens
}

// MySQL stores a CHECK clause escaped once more: `\'` for a quote, `\\` for a backslash.
fn mysql_clause(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.extend(chars.next()),
            c => text.push(c),
        }
    }
    text
}

// Strip a pair only when it encloses the entire expression. Rebuild the
// AND/OR tree with explicit precedence, retaining every atomic predicate.
fn check_group(mut words: &[&str], parent: &str) -> String {
    while words.first() == Some(&"(") && words.last() == Some(&")") {
        let mut depth = 0;
        if words[..words.len() - 1].iter().any(|w| {
            match *w {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            depth <= 0
        }) {
            break;
        }
        words = &words[1..words.len() - 1];
    }
    for op in ["or", "and"] {
        let mut depth = 0;
        let mut parts = Vec::new();
        let mut start = 0;
        for (i, w) in words.iter().enumerate() {
            match *w {
                "(" => depth += 1,
                ")" => depth -= 1,
                v if depth == 0 && v == op => {
                    parts.push(check_group(&words[start..i], op));
                    start = i + 1;
                }
                _ => {}
            }
        }
        if !parts.is_empty() {
            parts.push(check_group(&words[start..], op));
            let joined = parts.join(&format!(" {op} "));
            return if parent == op {
                joined
            } else {
                format!("({joined})")
            };
        }
    }
    words.join(" ")
}

fn check_text(raw: &str) -> String {
    let tokens = sql_tokens(raw);
    let mut source = tokens.iter().map(String::as_str).collect::<Vec<_>>();
    for word in &mut source {
        if let Some(name) = (*word).strip_prefix('`').and_then(|s| s.strip_suffix('`'))
            && name.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
        {
            *word = name;
        }
    }
    let mut words: Vec<&str> = Vec::new();
    let mut rest = &source[..];
    while !rest.is_empty() {
        match rest {
            // PostgreSQL emits the varchar comparisons as text and IN as ANY(ARRAY).
            ["(", col, ")", "::", "text", tail @ ..]
                if matches!(
                    *col,
                    "state" | "provider" | "platform" | "locale" | "kind" | "outcome"
                ) =>
            {
                words.push(col);
                rest = tail;
            }
            ["_utf8mb4", lit, tail @ ..] if lit.starts_with('\'') => {
                words.push(lit);
                rest = tail;
            }
            [lit, "::", "character", "varying", tail @ ..] if lit.starts_with('\'') => {
                words.push(lit);
                rest = tail;
            }
            [lit, "::", "text", tail @ ..] if lit.starts_with('\'') => {
                words.push(lit);
                rest = tail;
            }
            [op, quantifier, "(", "(", "array", "[", tail @ ..]
                if (*op == "=" && *quantifier == "any")
                    || (*op == "<>" && *quantifier == "all") =>
            {
                if *op == "<>" {
                    words.push("not")
                }
                words.extend(["in", "("]);
                rest = tail;
            }
            ["]", ")", "::", "text", "[", "]", ")", tail @ ..] => {
                words.push(")");
                rest = tail;
            }
            [col, "between", lo, "and", hi, tail @ ..]
                if lo.parse::<u32>().is_ok() && hi.parse::<u32>().is_ok() =>
            {
                words.extend([*col, ">=", *lo, "and", *col, "<=", *hi]);
                rest = tail;
            }
            [word, tail @ ..] => {
                words.push(word);
                rest = tail;
            }
            [] => break,
        }
    }
    check_group(&words, "")
}
async fn verify_table(m: &SchemaManager<'_>, d: &Definition) -> Result<(), DbErr> {
    let name = d.name;
    let mysql = m.get_database_backend() == DbBackend::MySql;
    let schema = if mysql {
        "DATABASE()"
    } else {
        "current_schema()"
    };
    if mysql&&metadata(m,format!("SELECT engine AS definition FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name='{name}' AND table_collation='utf8mb4_bin'")).await?!=["InnoDB"]{return Err(incompatible(name))}
    let ty = if mysql {
        "IF(column_type='int','integer',column_type)"
    } else {
        "CASE WHEN data_type='character varying' THEN concat('varchar(',character_maximum_length,')') ELSE data_type END"
    };
    let cols=metadata(m,format!("SELECT concat(column_name,':',{ty},':',is_nullable,':',coalesce(column_default,'')) AS definition FROM information_schema.columns WHERE table_schema={schema} AND table_name='{name}' ORDER BY ordinal_position")).await?;
    let expected = d
        .columns
        .iter()
        .map(|(k, ty, nullable, default)| {
            format!(
                "{k}:{ty}:{}:{}",
                if *nullable { "YES" } else { "NO" },
                default.map(|n| n.to_string()).unwrap_or_default()
            )
        })
        .collect::<Vec<_>>();
    if cols != expected {
        return Err(incompatible(name));
    }
    let primary=metadata(m,format!("SELECT k.column_name AS definition FROM information_schema.key_column_usage k JOIN information_schema.table_constraints t ON t.constraint_schema=k.constraint_schema AND t.table_name=k.table_name AND t.constraint_name=k.constraint_name WHERE t.table_schema={schema} AND t.table_name='{name}' AND t.constraint_type='PRIMARY KEY' ORDER BY k.ordinal_position")).await?;
    if primary != d.primary {
        return Err(incompatible(name));
    }
    let sql = if mysql {
        format!(
            "SELECT c.check_clause AS definition FROM information_schema.check_constraints c JOIN information_schema.table_constraints t ON t.constraint_schema=c.constraint_schema AND t.constraint_name=c.constraint_name WHERE t.table_schema=DATABASE() AND t.table_name='{name}' AND t.constraint_type='CHECK' AND t.enforced='YES'"
        )
    } else {
        format!(
            "SELECT pg_get_expr(conbin,conrelid) AS definition FROM pg_constraint WHERE conrelid='{name}'::regclass AND contype='c' AND convalidated"
        )
    };
    let mut checks = metadata(m, sql)
        .await?
        .iter()
        .map(|v| {
            if mysql {
                check_text(&mysql_clause(v))
            } else {
                check_text(v)
            }
        })
        .collect::<Vec<_>>();
    let mut expected = d.checks.iter().map(|v| check_text(v)).collect::<Vec<_>>();
    checks.sort();
    expected.sort();
    if checks != expected {
        return Err(incompatible(name));
    }
    Ok(())
}
