use super::*;
use sea_orm::{ConnectOptions, Database};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}
fn seen(applied: &[&str], floor: Option<&str>) -> Seen {
    Seen {
        applied: names(applied),
        floor: floor.map(|floor| Version::parse(floor).unwrap()),
        stamp: 0,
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
        dir.join("shared.sqlite")
            .display()
            .to_string()
            .replace('\\', "/")
    );
    Database::connect(ConnectOptions::new(url)).await.unwrap()
}

#[tokio::test]
async fn managed_server_refuses_pending_migrations_without_applying_them() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_database(dir.path()).await;
    let before = report(&db).await.unwrap();
    assert_eq!(before["ready"], false);
    assert_eq!(before["floor"], serde_json::Value::Null);
    assert_eq!(before["pending"], serde_json::json!(known()));
    assert!(start(&db, true).await.is_err());
    assert_eq!(report(&db).await.unwrap(), before);
    drop(migrate(&db, None).await.unwrap());
    let ready = report(&db).await.unwrap();
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["pending"], serde_json::json!([]));
    assert_eq!(ready["head"], REVIEWED_MIGRATION);
    assert_eq!(ready["floor"], OLDEST_COMPATIBLE);
    let _held = start(&db, true).await.unwrap();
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
    let third = migrate(&c, None).await.unwrap();
    verify(&a).await.unwrap();
    drop(third);
    // A short command also keeps the file from being migrated.
    let command = hold(&a).await.unwrap();
    let file = sqlite_lock_file(&c).await.unwrap().unwrap();
    assert!(fs2::FileExt::try_lock_exclusive(&file).is_err());
    drop(command);
    fs2::FileExt::try_lock_exclusive(&file).unwrap();
    assert!(hold(&a).await.is_err());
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
    let stamp = read(&db).await.unwrap().stamp;
    let raised = set_floor(&db, Some(stamp), Some(&version("99.0.0")))
        .await
        .unwrap();
    // A process that lost the guard still holds the old stamp: it cannot
    // lower, restore or remove what the next holder wrote.
    for floor in [Some(version("1.0.0")), None] {
        assert!(set_floor(&db, Some(stamp), floor.as_ref()).await.is_err());
        assert!(set_floor(&db, None, Some(&oldest())).await.is_err());
    }
    assert_eq!(read(&db).await.unwrap().stamp, raised);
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
    worker(
        &db,
        1,
        now,
        r#"{"version":"0.19.0-alpha","hostname":"crashed"}"#,
    )
    .await;
    worker(
        &db,
        2,
        0,
        r#"{"version":"0.19.0-alpha","hostname":"stopped"}"#,
    )
    .await;
    worker(
        &db,
        3,
        now,
        r#"{"version":"0.19.0-alpha","hostname":"running"}"#,
    )
    .await;
    let modern = format!(r#"{{"version":"{CURRENT}","{WORKER_FLAG}":true,"hostname":"peer"}}"#);
    worker(&db, 4, now, &modern).await;
    // A compatible replica without schema fencing is a danger only when migrating.
    let released = format!(r#"{{"version":"{OLDEST_COMPATIBLE}","hostname":"released"}}"#);
    worker(&db, 5, now, &released).await;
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
    let live = excluded(&db, async || workers(&db).await, false, watch)
        .await
        .unwrap()
        .join(";");
    assert!(
        live.contains("running") && !live.contains("released"),
        "{live}"
    );
    let live = excluded(&db, async || workers(&db).await, true, watch)
        .await
        .unwrap()
        .join(";");
    assert!(
        live.contains("running") && live.contains("released"),
        "{live}"
    );
    for other in ["crashed", "stopped", "peer"] {
        assert!(!live.contains(other), "{live}");
    }
    task.abort();
    let _ = task.await;
    // Watched and silent: released, so nobody has to watch them again.
    let watch = Duration::from_secs(1);
    let gone = excluded(&db, async || workers(&db).await, true, watch);
    assert!(gone.await.unwrap().is_empty());
    for row in workers(&db).await.unwrap() {
        assert_eq!(row.heartbeat_at == 0, row.worker_id != 4, "{row:?}");
    }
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

    // An older replica is running. A start that finds the floor already raised
    // refuses too, as does the one raising it, which puts the floor back.
    let now = crate::db::now();
    worker(&a, 900, now, r#"{"version":"0.0.1","hostname":"old"}"#).await;
    let beating = b.clone();
    let beat = tokio::spawn(async move {
        for step in 1.. {
            tokio::time::sleep(Duration::from_millis(300)).await;
            worker_ids::Entity::update_many()
                .col_expr(worker_ids::Column::HeartbeatAt, Expr::value(now + step))
                .filter(worker_ids::Column::WorkerId.eq(900))
                .exec(&beating)
                .await
                .unwrap();
        }
    });
    let error = migrate(&c, None).await.err().unwrap();
    assert!(error.to_string().contains("old (#900"), "{error}");
    a.execute_unprepared("UPDATE schema_state SET oldest_version = '0.0.1'")
        .await
        .unwrap();
    assert!(verify(&a).await.is_err(), "the floor is not in place");
    let mut options = crate::db::utc_options(ConnectOptions::new(url.clone()));
    options.map_sqlx_postgres_opts(|options| {
        options.options([("default_transaction_isolation", "repeatable read")])
    });
    let snapshots = Database::connect(options).await.unwrap();
    let error = migrate(&snapshots, None).await.err().unwrap();
    assert!(error.to_string().contains("old (#900"), "{error}");
    assert_eq!(read(&a).await.unwrap().floor, Some(version("0.0.1")));
    beat.abort();
    let _ = beat.await;
    worker_ids::Entity::delete_by_id(900)
        .exec(&a)
        .await
        .unwrap();
    migrate(&a, None).await.unwrap();
    verify(&a).await.unwrap();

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

        // One backend connection is enough to upgrade.
        let mut options = crate::db::utc_options(ConnectOptions::new(url.clone()));
        options
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(5));
        let single = Database::connect(options).await.unwrap();
        a.execute_unprepared(&forget).await.unwrap();
        a.execute_unprepared("DELETE FROM schema_state")
            .await
            .unwrap();
        migrate(&single, None).await.unwrap();
        verify(&a).await.unwrap();
        assert_eq!(read(&a).await.unwrap().floor, Some(oldest()));
        return;
    }
    // MySQL killed after its DDL but before the migration row: the guard stays.
    a.execute_unprepared(&forget).await.unwrap();
    assert!(lock::claim_until_released(&b, GUARD, "dead").await.unwrap());
    assert!(
        !lock::claim_until_released(&a, GUARD, "other")
            .await
            .unwrap()
    );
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
    assert_eq!(
        lock::holder(&a, GUARD).await.unwrap().as_deref(),
        Some("dead")
    );
    migrate(&a, request("dead", true)).await.unwrap();
    verify(&a).await.unwrap();
    assert_eq!(lock::holder(&a, GUARD).await.unwrap(), None);

    // Stopped inside a migration that cannot be resumed: refuse, change nothing.
    a.execute_unprepared(&format!(
        "DELETE FROM seaql_migrations WHERE version = '{}'",
        NOT_RESUMABLE[0]
    ))
    .await
    .unwrap();
    assert!(lock::claim_until_released(&b, GUARD, "dead").await.unwrap());
    let error = migrate(&a, request("dead", true)).await.err().unwrap();
    assert!(error.to_string().contains(NOT_RESUMABLE[0]), "{error}");
    assert_eq!(
        lock::holder(&a, GUARD).await.unwrap().as_deref(),
        Some("dead")
    );
}
