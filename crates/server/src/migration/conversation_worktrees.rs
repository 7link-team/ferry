use super::*;
use sea_orm::{ConnectionTrait, Statement};
pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str {
        "conversation_worktrees"
    }
}

struct Definition {
    name: &'static str,
    columns: &'static [(&'static str, &'static str, bool, Option<i32>)],
    checks: &'static [&'static str],
    indexes: &'static [(&'static str, bool, &'static [&'static str])],
}
const TABLES: &[Definition] = &[
    Definition {
        name: "ai_chat_worktrees",
        columns: &[
            ("id", "BIGINT", false, None),
            ("workspace_id", "BIGINT", false, None),
            ("conversation_id", "BIGINT", false, None),
            ("chat_agent_id", "BIGINT", false, None),
            ("agent_id", "BIGINT", false, None),
            ("sponsor_id", "BIGINT", false, None),
            ("current_slot", "SMALLINT", true, None),
            ("host_id", "BIGINT", false, None),
            ("installation_id", "VARCHAR(36)", false, None),
            ("repo_identity", "VARCHAR(64)", false, None),
            ("branch", "VARCHAR(96)", false, None),
            ("source_json", "TEXT", false, None),
            ("binding_json", "TEXT", true, None),
            ("state", "VARCHAR(24)", false, None),
            ("version", "BIGINT", false, Some(1)),
            ("created_at", "BIGINT", false, None),
            ("created_by", "BIGINT", false, Some(0)),
            ("updated_at", "BIGINT", false, None),
            ("updated_by", "BIGINT", false, Some(0)),
        ],
        checks: &[
            "version > 0",
            "id>0 AND workspace_id>0 AND conversation_id>0 AND chat_agent_id>=0 AND agent_id>0 AND sponsor_id>0 AND host_id>0",
            "current_slot IS NULL OR current_slot=1",
            "state IN ('pending','ready','failed','orphaned','removed','recycling','recycled','restoring','purging')",
            "state IN ('pending','failed','orphaned','removed') OR binding_json IS NOT NULL",
        ],
        indexes: &[
            (
                "ux_w_current",
                true,
                &[
                    "workspace_id",
                    "conversation_id",
                    "chat_agent_id",
                    "current_slot",
                ],
            ),
            ("ux_w_branch", true, &["host_id", "repo_identity", "branch"]),
            ("ix_w_host", false, &["workspace_id", "host_id", "state"]),
        ],
    },
    Definition {
        name: "conversation_worktree_operations",
        columns: &[
            ("operation_id", "BIGINT", false, None),
            ("workspace_id", "BIGINT", false, None),
            ("conversation_id", "BIGINT", false, None),
            ("actor_id", "BIGINT", false, None),
            ("request_id", "VARCHAR(36)", false, None),
            ("fingerprint", "VARCHAR(64)", false, None),
            ("active_slot", "SMALLINT", true, None),
            ("state", "VARCHAR(24)", false, None),
            ("error_code", "VARCHAR(64)", true, None),
            ("version", "BIGINT", false, Some(1)),
            ("lease_owner", "VARCHAR(36)", true, None),
            ("lease_until", "BIGINT", false, Some(0)),
            ("worktree_id", "BIGINT", false, None),
            ("batch_index", "INTEGER", false, Some(0)),
            ("action", "VARCHAR(8)", false, None),
            ("intent_json", "TEXT", false, None),
            ("result_json", "TEXT", true, None),
            ("created_at", "BIGINT", false, None),
            ("created_by", "BIGINT", false, Some(0)),
            ("updated_at", "BIGINT", false, None),
            ("updated_by", "BIGINT", false, Some(0)),
        ],
        checks: &[
            "version > 0",
            "operation_id > 0 AND workspace_id > 0 AND conversation_id > 0 AND actor_id > 0",
            "active_slot IS NULL OR active_slot=1",
            "(lease_owner IS NULL AND lease_until=0) OR (lease_owner IS NOT NULL AND lease_until>0)",
            "worktree_id>0 AND batch_index>=0",
            "action IN ('create','commit','remove','recycle','restore','purge')",
            "(state IN ('pending','issued','recovering') AND active_slot IS NOT NULL) OR (state IN ('succeeded','failed') AND active_slot IS NULL)",
        ],
        indexes: &[
            (
                "ux_wo_request",
                true,
                &["workspace_id", "actor_id", "request_id", "batch_index"],
            ),
            ("ux_wo_live", true, &["worktree_id", "active_slot"]),
            (
                "ix_wo_claim",
                false,
                &["state", "lease_until", "operation_id"],
            ),
        ],
    },
];

fn schema(backend: DbBackend) -> Vec<(&'static Definition, SchemaStatement)> {
    let mut result = Vec::new();
    for d in TABLES {
        let mut table = create_table(d.name, backend);
        if backend == DbBackend::MySql {
            table.engine("InnoDB");
        }
        for (i, &(name, kind, nullable, default)) in d.columns.iter().enumerate() {
            let mut col = if kind == "TEXT" {
                long_text(name, backend)
            } else {
                let mut c = ColumnDef::new(Alias::new(name));
                c.custom(if kind == "INTEGER" && backend == DbBackend::MySql {
                    "INT"
                } else {
                    kind
                });
                c
            };
            if nullable {
                col.null();
            } else {
                col.not_null();
            }
            if i == 0 {
                col.primary_key();
            }
            if let Some(n) = default {
                col.default(n);
            }
            table.col(col);
        }
        for &check in d.checks {
            table.check(Expr::cust(check));
        }
        result.push((d, SchemaStatement::Table(table)));
        for &(name, unique, columns) in d.indexes {
            let mut index = Index::create();
            index.name(name).table(Alias::new(d.name));
            if unique {
                index.unique();
            }
            for &column in columns {
                index.col(Alias::new(column));
            }
            result.push((d, SchemaStatement::Index(d.name, name, index.to_owned())));
        }
    }
    result
}
fn drift() -> DbErr {
    DbErr::Custom("conversation_worktrees schema mismatch".into())
}
async fn catalog(m: &SchemaManager<'_>, sql: String) -> Result<Vec<String>, DbErr> {
    m.get_connection()
        .query_all_raw(Statement::from_string(m.get_database_backend(), sql))
        .await?
        .into_iter()
        .map(|row| row.try_get("", "signature"))
        .collect()
}
// SQLite preserves the body of the original CREATE statement in sqlite_master.
// It removes the optional creation guard and the statement terminator.
fn compact(s: &str) -> String {
    let s = s.trim().trim_end_matches(';');
    for header in ["CREATE TABLE ", "CREATE INDEX ", "CREATE UNIQUE INDEX "] {
        if let Some(body) = s
            .strip_prefix(header)
            .and_then(|rest| rest.strip_prefix("IF NOT EXISTS "))
        {
            return format!("{header}{body}");
        }
    }
    s.to_owned()
}
async fn verify(
    m: &SchemaManager<'_>,
    d: &Definition,
    stmt: &SchemaStatement,
) -> Result<(), DbErr> {
    let backend = m.get_database_backend();
    let t = d.name;
    let index = match stmt {
        SchemaStatement::Index(_, name, _) => Some(*name),
        _ => None,
    };
    if backend == DbBackend::Sqlite {
        let name = index.unwrap_or(t);
        let actual = catalog(
            m,
            format!("SELECT sql AS signature FROM sqlite_master WHERE name='{name}'"),
        )
        .await?;
        let expected = match stmt {
            SchemaStatement::Table(table) => table.to_string(SqliteQueryBuilder),
            SchemaStatement::Index(_, _, idx) => idx.to_string(SqliteQueryBuilder),
            _ => return Err(drift()),
        };
        if actual.len() != 1 || compact(&actual[0]) != compact(&expected) {
            return Err(drift());
        }
        return Ok(());
    }
    let pg = backend == DbBackend::Postgres;
    if let Some(name) = index {
        let (_, unique, cols) = d.indexes.iter().find(|i| i.0 == name).ok_or_else(drift)?;
        let sql = if pg {
            format!(
                "SELECT concat(CASE WHEN i.indisunique THEN '1' ELSE '0' END,':',a.attname) AS signature FROM pg_index i JOIN pg_class x ON x.oid=i.indexrelid CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY k(num,ord) JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.num WHERE i.indrelid='{t}'::regclass AND x.relname='{name}' AND i.indpred IS NULL AND i.indexprs IS NULL AND i.indisvalid ORDER BY k.ord"
            )
        } else {
            format!(
                "SELECT concat(1-non_unique,':',column_name) AS signature FROM information_schema.statistics WHERE table_schema=DATABASE() AND table_name='{t}' AND index_name='{name}' AND sub_part IS NULL ORDER BY seq_in_index"
            )
        };
        if catalog(m, sql).await?
            != cols
                .iter()
                .map(|c| format!("{}:{c}", u8::from(*unique)))
                .collect::<Vec<_>>()
        {
            return Err(drift());
        }
        return Ok(());
    }
    if !pg && catalog(m,format!("SELECT concat(engine,':',table_collation) AS signature FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name='{t}'")).await?!=["InnoDB:utf8mb4_bin"]{return Err(drift());}
    let schema = if pg { "current_schema()" } else { "DATABASE()" };
    // A column-level override can make the enum CHECK case-insensitive
    // even though the table default is binary.
    let collation = if pg {
        ""
    } else {
        "AND (collation_name IS NULL OR collation_name='utf8mb4_bin')"
    };
    let sql = format!(
        "SELECT concat(column_name,':',lower(data_type),':',CASE WHEN lower(data_type) IN ('varchar','character varying') THEN character_maximum_length ELSE 0 END,':',is_nullable,':',coalesce(column_default,'')) AS signature FROM information_schema.columns WHERE table_schema={schema} AND table_name='{t}' {collation} ORDER BY ordinal_position"
    );
    let actual = catalog(m, sql).await?;
    if actual.len() != d.columns.len() {
        return Err(drift());
    }
    for (a, &(name, kind, nullable, default)) in actual.iter().zip(d.columns) {
        let ty = match kind {
            "TEXT" if !pg => "longtext:0".to_owned(),
            "INTEGER" if !pg => "int:0".to_owned(),
            k if k.starts_with("VARCHAR") => format!(
                "{}:{}",
                if pg { "character varying" } else { "varchar" },
                &k[8..k.len() - 1]
            ),
            k => format!("{}:0", k.to_ascii_lowercase()),
        };
        if *a
            != format!(
                "{name}:{ty}:{}:{}",
                if nullable { "YES" } else { "NO" },
                default.map(|n| n.to_string()).unwrap_or_default()
            )
        {
            return Err(drift());
        }
    }
    let primary=catalog(m,format!("SELECT k.column_name AS signature FROM information_schema.key_column_usage k JOIN information_schema.table_constraints c USING (constraint_schema,table_name,constraint_name) WHERE k.table_schema={schema} AND k.table_name='{t}' AND c.constraint_type='PRIMARY KEY'")).await?;
    if primary != [d.columns[0].0] {
        return Err(drift());
    }
    let checks = if pg {
        catalog(m,format!("SELECT pg_get_expr(conbin,conrelid) AS signature FROM pg_constraint WHERE conrelid='{t}'::regclass AND contype='c' AND convalidated")).await?
    } else {
        // MySQL before 8.0.16 parsed CHECK without enforcing it. A missing
        // catalog or a NOT ENFORCED constraint must fail closed.
        catalog(
            m,
            format!(
                "SELECT c.check_clause AS signature FROM information_schema.check_constraints c \
             JOIN information_schema.table_constraints k USING(constraint_schema,constraint_name) \
             WHERE k.table_schema={schema} AND k.table_name='{t}' \
             AND k.constraint_type='CHECK' AND k.enforced='YES'"
            ),
        )
        .await
        .map_err(|err| {
            DbErr::Custom(format!(
                "conversation_worktrees requires enforced CHECK constraints (MySQL 8.0.16+): {err}"
            ))
        })?
    };
    if checks.len() != d.checks.len() {
        return Err(drift());
    }
    let mut actual = checks
        .iter()
        .map(|s| normalize_check(s, backend))
        .collect::<Result<Vec<_>, _>>()?;
    let mut expected = d
        .checks
        .iter()
        .map(|s| normalize_check(s, backend))
        .collect::<Result<Vec<_>, _>>()?;
    actual.sort();
    expected.sort();
    if actual != expected {
        return Err(drift());
    }
    Ok(())
}
/// Match only the expressions in TABLES. Quoted values are opaque; database
/// pretty printers add parentheses around individual comparisons, not new
/// boolean groupings. Preserve the latter even when the words are identical.
fn normalize_check(check: &str, backend: DbBackend) -> Result<Vec<String>, DbErr> {
    let mut tokens = Vec::<String>::new();
    // MySQL 8.4 escapes CHECK_CLAUSE for the catalog. Decode that layer
    // once, before finding literal boundaries. Reject unknown escapes.
    let mut decoded = String::new();
    let mut rest = if backend == DbBackend::MySql && check.contains('\\') {
        let mut chars = check.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some(c @ ('\\' | '\'')) => decoded.push(c),
                    _ => return Err(drift()),
                }
            } else {
                decoded.push(ch);
            }
        }
        decoded.as_str()
    } else {
        check
    };
    while !rest.is_empty() {
        rest = rest.trim_start();
        let Some(first) = rest.as_bytes().first().copied() else {
            break;
        };
        if first == b'\'' {
            let mut end = 1;
            loop {
                end += rest[end..].find('\'').ok_or_else(drift)? + 1;
                if !rest[end..].starts_with('\'') {
                    break;
                }
                end += 1;
            }
            tokens.push(rest[..end].to_owned());
            rest = &rest[end..];
        } else if backend == DbBackend::MySql && first == 96 {
            let end = rest[1..].find(char::from(96)).ok_or_else(drift)? + 1;
            tokens.push(rest[1..end].to_owned());
            rest = &rest[end + 1..];
        } else if first.is_ascii_alphanumeric() || first == b'_' {
            let len = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let word = rest[..len].to_ascii_lowercase();
            rest = &rest[len..];
            if backend == DbBackend::MySql && word == "_utf8mb4" && rest.starts_with('\'') {
                continue;
            }
            tokens.push(word);
        } else if first.is_ascii() {
            let len = if rest.starts_with("<>") || rest.starts_with(">=") || rest.starts_with("!=")
            {
                2
            } else {
                1
            };
            tokens.push(if rest.starts_with("!=") {
                "<>".into()
            } else {
                rest[..len].into()
            });
            rest = &rest[len..];
        } else {
            return Err(drift());
        }
    }
    // Only VARCHAR state/action comparisons acquire text casts. PostgreSQL
    // represents IN (...) as = ANY ((ARRAY[...] )::text[]).
    fn prefix(tokens: &[String], words: &[&str]) -> bool {
        tokens
            .iter()
            .take(words.len())
            .map(String::as_str)
            .eq(words.iter().copied())
    }
    if backend == DbBackend::Postgres {
        let mut i = 0;
        while i < tokens.len() {
            let tail = &tokens[i..];
            if prefix(tail, &["(", "state", ")", ":", ":", "text"])
                || prefix(tail, &["(", "action", ")", ":", ":", "text"])
            {
                let name = tokens[i + 1].clone();
                tokens.splice(i..i + 6, [name]);
            } else if tokens[i] == "("
                && tail.get(1).is_some_and(|token| token.starts_with('\''))
                && prefix(
                    &tail[2..],
                    &[":", ":", "character", "varying", ")", ":", ":", "text"],
                )
            {
                // A restored text array can cast each varchar literal separately.
                let literal = tail[1].clone();
                tokens.splice(i..i + 10, [literal]);
            } else if tokens[i].starts_with('\'') {
                if prefix(&tail[1..], &[":", ":", "character", "varying"]) {
                    tokens.drain(i + 1..i + 5);
                } else if prefix(&tail[1..], &[":", ":", "text"]) {
                    tokens.drain(i + 1..i + 4);
                }
            }
            i += 1;
        }
        let mut i = 0;
        while i + 1 < tokens.len() {
            if tokens[i] != "=" || tokens[i + 1] != "any" {
                i += 1;
                continue;
            }
            let end = i + tokens[i..]
                .iter()
                .position(|t| t == "]")
                .ok_or_else(drift)?;
            let (start, stop) = if prefix(&tokens[i..], &["=", "any", "(", "(", "array", "["])
                && prefix(&tokens[end..], &["]", ")", ":", ":", "text", "[", "]", ")"])
            {
                (i + 6, end + 8)
            } else if prefix(&tokens[i..], &["=", "any", "(", "array", "["])
                && prefix(&tokens[end..], &["]", ")"])
            {
                (i + 5, end + 2)
            } else {
                return Err(drift());
            };
            tokens.splice(end..stop, [")".to_owned()]);
            tokens.splice(i..start, ["in".into(), "(".into()]);
            i += 2;
        }
    }
    let mut result = Vec::new();
    let mut stack = Vec::new();
    for token in tokens {
        match token.as_str() {
            "(" => stack.push(result.len()),
            ")" => {
                let start = stack.pop().ok_or_else(drift)?;
                if start > 0 && result[start - 1] == "in" {
                    result.push(token);
                    continue;
                }
                if !result[start + 1..].iter().any(|t| t == "and" || t == "or") {
                    result.remove(start);
                    continue;
                }
            }
            _ => (),
        }
        result.push(token);
    }
    if !stack.is_empty() {
        return Err(drift());
    }
    while result.first().is_some_and(|t| t == "(") && result.last().is_some_and(|t| t == ")") {
        let mut depth = 0;
        if result[..result.len() - 1].iter().any(|t| {
            if t == "(" {
                depth += 1;
            } else if t == ")" {
                depth -= 1;
            }
            depth == 0
        }) {
            break;
        }
        result.pop();
        result.remove(0);
    }
    Ok(result)
}

/// Startup verification is read-only, including when an index is missing.
pub(super) async fn verify_installed(db: &sea_orm::DatabaseConnection) -> Result<(), DbErr> {
    let manager = SchemaManager::new(db);
    for (d, stmt) in schema(db.get_database_backend()) {
        verify(&manager, d, &stmt).await?;
    }
    Ok(())
}

async fn apply_statement(
    m: &SchemaManager<'_>,
    d: &Definition,
    stmt: SchemaStatement,
) -> Result<(), DbErr> {
    match &stmt {
        SchemaStatement::Table(table) => {
            if !m.has_table(d.name).await? {
                execute_schema(m, SchemaStatement::Table(table.clone())).await?;
            }
        }
        SchemaStatement::Index(table, name, index) => {
            execute_schema(m, SchemaStatement::Index(table, name, index.clone())).await?;
        }
        _ => return Err(drift()),
    }
    verify(m, d, &stmt).await
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        for (d, stmt) in schema(m.get_database_backend()) {
            apply_statement(m, d, stmt).await?;
        }
        Ok(())
    }
    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom("worktree history cannot be dropped".into()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) async fn partial_schema(db: &sea_orm::DatabaseConnection, stop: usize) {
        let m = SchemaManager::new(db);
        for (d, statement) in schema(db.get_database_backend()).into_iter().take(stop) {
            apply_statement(&m, d, statement).await.unwrap();
        }
    }

    const REGROUPED: &str =
        "((lease_owner IS NULL AND lease_until=0) OR lease_owner IS NOT NULL) AND lease_until>0";
    #[test]
    fn worktrees_wg1_mysql84_catalog_escapes_once() {
        let mysql = |s: &str| normalize_check(s, DbBackend::MySql).unwrap();
        assert_eq!(
            mysql(r"(`kind` in (_utf8mb4\'a\',_utf8mb4\'b\'))"),
            mysql("kind IN ('a','b')")
        );
        let escaped = r"(`kind` = _utf8mb4\'a\\b\')";
        assert_eq!(
            mysql(escaped),
            normalize_check(r"kind = 'a\b'", DbBackend::Postgres).unwrap()
        );
        assert_ne!(mysql(escaped), mysql("kind = 'ab'"));
        assert!(normalize_check(r"state = _utf8mb4\'read\y\'", DbBackend::MySql).is_err());
        assert_ne!(
            normalize_check(r"state = \'ready\'", DbBackend::Postgres).unwrap(),
            mysql("state = 'ready'")
        );
    }

    #[test]
    fn worktrees_wg1_check_grouping_and_literals_are_significant() {
        let lease = TABLES[1].checks[3];
        for backend in [DbBackend::Postgres, DbBackend::MySql] {
            let canonical = normalize_check(lease, backend).unwrap();
            assert_ne!(canonical, normalize_check(REGROUPED, backend).unwrap());
            assert_eq!(canonical,normalize_check("(((lease_owner IS NULL) AND (lease_until = 0)) OR ((lease_owner IS NOT NULL) AND (lease_until > 0)))",backend).unwrap());
            for other in ["Ready", "re ady", "read(y)", "rea''dy"] {
                assert_ne!(
                    normalize_check("state <> 'ready'", backend).unwrap(),
                    normalize_check(&format!("state <> '{other}'"), backend).unwrap()
                );
            }
        }
        assert_ne!(compact("CHECK(state='a b')"), compact("CHECK(state='ab')"));
        assert_ne!(
            compact("CHECK(state='IF NOT EXISTS')"),
            compact("CHECK(state='')")
        );
        for (expected, postgres, mysql) in [
            (
                TABLES[0].checks[3],
                "((state)::text = ANY ((ARRAY['pending'::character varying, 'ready'::character varying, 'failed'::character varying, 'orphaned'::character varying, 'removed'::character varying, 'recycling'::character varying, 'recycled'::character varying, 'restoring'::character varying, 'purging'::character varying])::text[]))",
                r"(`state` in (_utf8mb4\'pending\',_utf8mb4\'ready\',_utf8mb4\'failed\',_utf8mb4\'orphaned\',_utf8mb4\'removed\',_utf8mb4\'recycling\',_utf8mb4\'recycled\',_utf8mb4\'restoring\',_utf8mb4\'purging\'))",
            ),
            (
                TABLES[0].checks[4],
                "(((state)::text = ANY ((ARRAY['pending'::character varying, 'failed'::character varying, 'orphaned'::character varying, 'removed'::character varying])::text[])) OR (binding_json IS NOT NULL))",
                r"((`state` in (_utf8mb4\'pending\',_utf8mb4\'failed\',_utf8mb4\'orphaned\',_utf8mb4\'removed\')) or (`binding_json` is not null))",
            ),
            (
                TABLES[1].checks[5],
                "((action)::text = ANY ((ARRAY['create'::character varying, 'commit'::character varying, 'remove'::character varying, 'recycle'::character varying, 'restore'::character varying, 'purge'::character varying])::text[]))",
                r"(`action` in (_utf8mb4\'create\',_utf8mb4\'commit\',_utf8mb4\'remove\',_utf8mb4\'recycle\',_utf8mb4\'restore\',_utf8mb4\'purge\'))",
            ),
        ] {
            for (backend, actual) in [(DbBackend::Postgres, postgres), (DbBackend::MySql, mysql)] {
                let canonical = normalize_check(expected, backend).unwrap();
                assert_eq!(canonical, normalize_check(actual, backend).unwrap());
                let mut missing = actual.split(',').collect::<Vec<_>>();
                missing.remove(1);
                assert_ne!(
                    canonical,
                    normalize_check(&missing.join(","), backend).unwrap()
                );
                assert_ne!(
                    canonical,
                    normalize_check(
                        &actual
                            .replace("pending", "Pending")
                            .replace("create", "Create"),
                        backend
                    )
                    .unwrap()
                );
            }
        }
    }

    #[test]
    fn worktrees_wg1_postgres_dump_restore_check_casts() {
        let expected = TABLES[0].checks[4];
        let restored = "((((state)::text = ANY (ARRAY[('pending'::character varying)::text, ('failed'::character varying)::text, ('orphaned'::character varying)::text, ('removed'::character varying)::text])) OR (binding_json IS NOT NULL)))";
        let canonical = normalize_check(expected, DbBackend::Postgres).unwrap();
        assert_eq!(
            normalize_check(restored, DbBackend::Postgres).unwrap(),
            canonical
        );
        assert_ne!(
            normalize_check(
                &restored.replace("'pending'", "'Pending'"),
                DbBackend::Postgres
            )
            .unwrap(),
            canonical
        );
    }

    async fn forged_table(
        db: &sea_orm::DatabaseConnection,
        offset: usize,
        check: &str,
        replacement: &str,
    ) {
        let backend = db.get_database_backend();
        let m = SchemaManager::new(db);
        let (d, statement) = schema(backend).into_iter().nth(offset).unwrap();
        let SchemaStatement::Table(table) = &statement else {
            panic!()
        };
        let ddl = match backend {
            DbBackend::Sqlite => table.to_string(SqliteQueryBuilder),
            DbBackend::MySql => table.to_string(MysqlQueryBuilder),
            DbBackend::Postgres => table.to_string(PostgresQueryBuilder),
            _ => panic!(),
        };
        let forged = ddl.replace(check, replacement);
        assert_ne!(ddl, forged);
        db.execute_unprepared(&forged).await.unwrap();
        assert!(verify(&m, d, &statement).await.is_err());
        assert!(Migration.up(&m).await.is_err());
    }
    #[tokio::test]
    async fn worktrees_wg1_sqlite_regrouped_lease() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        partial_schema(&db, 4).await;
        forged_table(&db, 4, TABLES[1].checks[3], REGROUPED).await;
    }

    const INSERT_TREE: &str = "INSERT INTO ai_chat_worktrees(id,workspace_id,conversation_id,chat_agent_id,agent_id,sponsor_id,current_slot,host_id,installation_id,repo_identity,branch,source_json,state,created_at,updated_at) VALUES(1,2,3,0,4,5,1,6,'a','r','b','{}','pending',1,1)";

    // Only called on a dedicated, checked-empty database. Keep all fixtures for inspection.
    pub(crate) async fn registered_schema(db: &sea_orm::DatabaseConnection) {
        let before = Migrator::migrations()
            .iter()
            .position(|m| m.name() == "conversation_worktrees")
            .unwrap();
        Migrator::up(db, Some(before as u32)).await.unwrap();
        let m = SchemaManager::new(db);
        let count = schema(db.get_database_backend()).len();
        for stop in 0..=count {
            partial_schema(db, stop).await;
            assert_eq!(verify_installed(db).await.is_ok(), stop == count);
        }
        migrate_and_verify(db).await.unwrap();
        migrate_and_verify(db).await.unwrap();
        Migration.up(&m).await.unwrap();
        assert!(Migration.down(&m).await.is_err());

        db.execute_unprepared(INSERT_TREE).await.unwrap();
        let other = INSERT_TREE.replace("(1,2", "(7,2").replace("'b'", "'c'");
        assert!(db.execute_unprepared(&other).await.is_err());
        for state in ["ready", "recycling", "recycled", "restoring", "purging"] {
            let update = format!("UPDATE ai_chat_worktrees SET state='{state}'");
            assert!(
                db.execute_unprepared(&format!("{update}, binding_json=NULL"))
                    .await
                    .is_err()
            );
            db.execute_unprepared(&format!("{update}, binding_json='{{}}'"))
                .await
                .unwrap();
        }
        assert!(
            db.execute_unprepared("UPDATE ai_chat_worktrees SET state='Recycled'")
                .await
                .is_err()
        );
        let insert = "INSERT INTO conversation_worktree_operations(operation_id,workspace_id,conversation_id,actor_id,request_id,fingerprint,active_slot,state,worktree_id,action,intent_json,created_at,updated_at) VALUES(1,2,3,5,'req','fp',1,'pending',1,'recycle','{}',1,1)";
        db.execute_unprepared(insert).await.unwrap();
        for action in ["restore", "purge"] {
            db.execute_unprepared(&format!(
                "UPDATE conversation_worktree_operations SET action='{action}'"
            ))
            .await
            .unwrap();
        }
        assert!(
            db.execute_unprepared("UPDATE conversation_worktree_operations SET action='head'")
                .await
                .is_err()
        );
        if db.get_database_backend() == DbBackend::MySql {
            db.execute_unprepared(
                "ALTER TABLE ai_chat_worktrees ALTER CHECK ai_chat_worktrees_chk_1 NOT ENFORCED",
            )
            .await
            .unwrap();
            assert!(migrate_and_verify(db).await.is_err());
            db.execute_unprepared(
                "ALTER TABLE ai_chat_worktrees ALTER CHECK ai_chat_worktrees_chk_1 ENFORCED",
            )
            .await
            .unwrap();
            migrate_and_verify(db).await.unwrap();
        }
        db.execute_unprepared(
            "ALTER TABLE conversation_worktree_operations RENAME TO wg1_operations",
        )
        .await
        .unwrap();
        for (check, replacement) in [
            (TABLES[1].checks[3], REGROUPED),
            (
                TABLES[1].checks[5],
                "action IN ('create','commit','remove')",
            ),
        ] {
            forged_table(db, 4, check, replacement).await;
            Migrator::up(db, None).await.unwrap();
            assert!(migrate_and_verify(db).await.is_err());
            if replacement == REGROUPED {
                db.execute_unprepared(
                    "ALTER TABLE conversation_worktree_operations RENAME TO wg1_regrouped",
                )
                .await
                .unwrap();
            }
        }
        db.execute_unprepared("ALTER TABLE ai_chat_worktrees RENAME TO wg1_trees")
            .await
            .unwrap();
        forged_table(
            db,
            0,
            TABLES[0].checks[3],
            "state IN ('pending','ready','failed','orphaned','removed')",
        )
        .await;
        assert!(migrate_and_verify(db).await.is_err());
    }

    #[tokio::test]
    async fn worktrees_wg1_sqlite_registered_schema() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        registered_schema(&db).await;
    }

    #[tokio::test]
    async fn worktrees_wg1_restart_after_each_statement_and_refuse_drift() {
        for stop in 0..=8 {
            let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
            let m = SchemaManager::new(&db);
            db.execute_unprepared("CREATE TABLE legacy(id INTEGER); INSERT INTO legacy VALUES(12)")
                .await
                .unwrap();
            partial_schema(&db, stop).await;
            Migration.up(&m).await.unwrap();
            Migration.up(&m).await.unwrap();
            assert!(Migration.down(&m).await.is_err());
            let row = db
                .query_one_raw(sea_orm::Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT id FROM legacy",
                ))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.try_get::<i64>("", "id").unwrap(), 12);
            let insert = INSERT_TREE;
            db.execute_unprepared(insert).await.unwrap();
            let other = insert.replace("(1,2", "(7,2").replace("'b'", "'c'");
            assert!(db.execute_unprepared(&other).await.is_err());
            db.execute_unprepared("UPDATE ai_chat_worktrees SET current_slot=NULL")
                .await
                .unwrap();
            db.execute_unprepared(&other).await.unwrap();
            db.execute_unprepared(
                "DROP INDEX ux_w_current; CREATE INDEX ux_w_current ON ai_chat_worktrees(id)",
            )
            .await
            .unwrap();
            assert!(Migration.up(&m).await.is_err());
        }
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared("CREATE TABLE ai_chat_worktrees(id TEXT)")
            .await
            .unwrap();
        assert!(Migration.up(&SchemaManager::new(&db)).await.is_err());
    }
}
