use super::*;
use sea_orm::{ConnectOptions, Database};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}
fn seen(applied: &[&str], floor: Option<&str>) -> Seen {
    Seen {
        applied: names(applied),
        floor: floor.map(|floor| Version::parse(floor).unwrap()),
    }
}
fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

#[test]
fn compatibility_is_reviewed_with_every_new_migration() {
    assert_eq!(
        known().last().map(String::as_str),
        Some(REVIEWED_MIGRATION),
        "a migration was added: reconsider OLDEST_COMPATIBLE, then update REVIEWED_MIGRATION"
    );
    assert!(oldest() <= current(), "a build must accept its own floor");
    for name in NOT_RESUMABLE {
        assert!(known().contains(&name.to_owned()), "{name}");
    }
}

#[test]
fn only_builds_at_or_above_the_floor_may_use_newer_schemas() {
    let mine = names(&["a", "b"]);
    let allowed = |seen: Seen, v: &str| plan(&seen, &version(v), &mine);
    assert_eq!(allowed(seen(&[], None), "1.0.0").unwrap().pending, mine);
    // An unknown newer migration needs a stated floor and nothing pending.
    assert!(allowed(seen(&["a", "b", "c"], None), "1.0.0").is_err());
    assert!(allowed(seen(&["a", "b", "c"], Some("1.0.0")), "1.0.0").is_ok());
    assert!(allowed(seen(&["a", "c"], Some("1.0.0")), "1.0.0").is_err());
    // The floor also covers DDL applied without its migration row.
    assert!(allowed(seen(&["a", "b"], Some("1.1.0")), "1.0.0").is_err());
    // Compared as versions, not text, and a prerelease precedes its release.
    assert!(allowed(seen(&["a", "b"], Some("0.9.0")), "0.10.0").is_ok());
    assert!(allowed(seen(&["a", "b"], Some("1.0.0")), "1.0.0-alpha").is_err());
}

async fn file_database(dir: &std::path::Path) -> DatabaseConnection {
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.join("shared.sqlite").display().to_string().replace('\\', "/")
    );
    Database::connect(ConnectOptions::new(url)).await.unwrap()
}

#[tokio::test]
async fn sqlite_processes_share_one_file_and_only_an_unused_file_is_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let a = file_database(dir.path()).await;
    let b = file_database(dir.path()).await;
    let (first, second) = tokio::join!(migrate(&a, None), migrate(&b, None));
    let (first, second) = (first.unwrap(), second.unwrap());
    verify(&a).await.unwrap();
    let state = read(&a).await.unwrap();
    assert_eq!(state.applied.len(), known().len());
    assert_eq!(state.floor, Some(oldest()));

    // Both are in use, so a pending migration must wait for them to stop.
    a.execute_unprepared(&format!(
        "DELETE FROM seaql_migrations WHERE version = '{REVIEWED_MIGRATION}'"
    ))
    .await
    .unwrap();
    assert!(verify(&a).await.is_err());
    let c = file_database(dir.path()).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(2), migrate(&c, None))
            .await
            .is_err()
    );
    assert!(verify(&a).await.is_err(), "nothing may change while in use");
    drop((first, second));
    migrate(&c, None).await.unwrap();
    verify(&a).await.unwrap();
}

#[tokio::test]
async fn a_raised_floor_or_newer_schema_stops_this_build() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_database(dir.path()).await;
    migrate(&db, None).await.unwrap();
    db.execute_unprepared("INSERT INTO seaql_migrations VALUES ('from_the_future_v1', 1)")
        .await
        .unwrap();
    // Declared compatible: starts, and never lowers or rewrites anything.
    migrate(&db, None).await.unwrap();
    verify(&db).await.unwrap();
    set_floor(&db, Some(&version("99.0.0"))).await.unwrap();
    assert!(verify(&db).await.is_err());
    assert!(migrate(&db, None).await.is_err());
    assert_eq!(read(&db).await.unwrap().floor, Some(version("99.0.0")));
}

async fn worker(db: &DatabaseConnection, id: i64, beat: i64, info: &str) {
    worker_ids::Entity::insert(worker_ids::ActiveModel {
        worker_id: Set(id),
        instance_id: Set(format!("test-{id}")),
        heartbeat_at: Set(beat),
        info: Set(Some(info.into())),
    })
    .exec_without_returning(db)
    .await
    .unwrap();
}

#[tokio::test]
async fn only_running_replicas_the_schema_excludes_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_database(dir.path()).await;
    migrate(&db, None).await.unwrap();
    let now = crate::db::now();
    worker(&db, 1, now, r#"{"version":"0.19.0-alpha","hostname":"crashed"}"#).await;
    worker(&db, 2, 0, r#"{"version":"0.19.0-alpha","hostname":"stopped"}"#).await;
    worker(&db, 3, now, r#"{"version":"0.19.0-alpha","hostname":"running"}"#).await;
    let modern = format!(r#"{{"version":"{CURRENT}","{WORKER_FLAG}":true,"hostname":"peer"}}"#);
    worker(&db, 4, now, &modern).await;
    // The last release cannot check for itself: a danger only when migrating.
    let released = r#"{"version":"0.20.0-alpha","hostname":"released"}"#;
    worker(&db, 5, now, released).await;
    let beating = db.clone();
    let task = tokio::spawn(async move {
        for step in 1..40 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            for id in [3, 4, 5] {
                worker_ids::Entity::update_many()
                    .col_expr(worker_ids::Column::HeartbeatAt, Expr::value(now + step))
                    .filter(worker_ids::Column::WorkerId.eq(id))
                    .exec(&beating)
                    .await
                    .unwrap();
            }
        }
    });
    let watch = Duration::from_secs(2);
    let live = excluded(&db, false, watch).await.unwrap().join(";");
    assert!(live.contains("running") && !live.contains("released"), "{live}");
    let live = excluded(&db, true, watch).await.unwrap().join(";");
    assert!(live.contains("running") && live.contains("released"), "{live}");
    for other in ["crashed", "stopped", "peer"] {
        assert!(!live.contains(other), "{live}");
    }
    task.abort();
}

/// PostgreSQL and MySQL: needs an empty disposable database in
/// `FERRY_SCHEMA_TEST_DATABASE_URL`. Not run without one.
#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL or MySQL database"]
async fn real_database_guard() {
    let url = std::env::var("FERRY_SCHEMA_TEST_DATABASE_URL").expect("database URL");
    let open = || Database::connect(crate::db::utc_options(ConnectOptions::new(url.clone())));
    let (a, b, c) = (
        open().await.unwrap(),
        open().await.unwrap(),
        open().await.unwrap(),
    );
    // Empty database, three starters.
    let (x, y, z) = tokio::join!(migrate(&a, None), migrate(&b, None), migrate(&c, None));
    x.unwrap();
    y.unwrap();
    z.unwrap();
    let state = read(&a).await.unwrap();
    assert_eq!(state.applied.len(), known().len());
    assert_eq!(state.floor, Some(oldest()));
    let workers = tokio::join!(
        crate::worker::Worker::allocate(&a, "a"),
        crate::worker::Worker::allocate(&b, "b"),
        crate::worker::Worker::allocate(&c, "c")
    );
    let ids: HashSet<_> = [
        workers.0.unwrap().id(),
        workers.1.unwrap().id(),
        workers.2.unwrap().id(),
    ]
    .into();
    assert_eq!(ids.len(), 3);
    let forget = format!("DELETE FROM seaql_migrations WHERE version = '{REVIEWED_MIGRATION}'");

    if a.get_database_backend() == DbBackend::Postgres {
        // A dead holder's connection closes, which frees the lock by itself.
        a.execute_unprepared(&forget).await.unwrap();
        let holder = b.begin().await.unwrap();
        holder
            .execute_unprepared(&format!("SELECT pg_advisory_xact_lock({PG_LOCK})"))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), migrate(&a, None))
                .await
                .is_err()
        );
        assert!(verify(&a).await.is_err());
        drop(holder);
        migrate(&a, None).await.unwrap();
        verify(&a).await.unwrap();
        return;
    }
    // MySQL killed after its DDL but before the migration row: the guard stays.
    a.execute_unprepared(&forget).await.unwrap();
    assert!(claim(&b, "dead").await.unwrap());
    assert!(!claim(&a, "other").await.unwrap());
    assert!(
        tokio::time::timeout(Duration::from_secs(3), migrate(&a, None))
            .await
            .is_err()
    );
    let request = |owner: &str, confirmed| {
        Some(TakeOver {
            owner: owner.into(),
            confirmed,
        })
    };
    assert!(migrate(&a, request("wrong", true)).await.is_err());
    assert!(migrate(&a, request("dead", false)).await.is_err());
    assert_eq!(guard_owner(&a).await.unwrap().as_deref(), Some("dead"));
    migrate(&a, request("dead", true)).await.unwrap();
    verify(&a).await.unwrap();
    assert_eq!(guard_owner(&a).await.unwrap(), None);

    // Stopped inside a migration that cannot be resumed: refuse, change nothing.
    a.execute_unprepared(&format!(
        "DELETE FROM seaql_migrations WHERE version = '{}'",
        NOT_RESUMABLE[0]
    ))
    .await
    .unwrap();
    assert!(claim(&b, "dead").await.unwrap());
    let error = migrate(&a, request("dead", true)).await.err().unwrap();
    assert!(error.to_string().contains(NOT_RESUMABLE[0]), "{error}");
    assert_eq!(guard_owner(&a).await.unwrap().as_deref(), Some("dead"));
}
