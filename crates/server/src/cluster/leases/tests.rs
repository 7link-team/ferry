use super::*;
use sea_orm::{ConnectOptions, Database, DbBackend, TransactionTrait};
use sea_orm_migration::MigratorTrait;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

/// Tests share the database that is given to them.
pub(crate) static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const SHORT: Duration = Duration::from_millis(1500);

pub(in crate::cluster) struct Lab {
    _dir: Option<tempfile::TempDir>,
    _alone: tokio::sync::MutexGuard<'static, ()>,
    pub(in crate::cluster) db: DatabaseConnection,
}

impl Lab {
    /// SQLite, or the empty database `CLUSTER_LEASES_TEST_URL` names.
    pub(in crate::cluster) async fn new() -> Self {
        let alone = ALONE.lock().await;
        let (dir, url) = match std::env::var("CLUSTER_LEASES_TEST_URL") {
            Ok(url) => (None, url),
            Err(_) => {
                let dir = tempfile::tempdir().unwrap();
                let file = dir.path().join("test.sqlite");
                let url = format!("sqlite://{}?mode=rwc", file.display());
                (Some(dir), url)
            }
        };
        let options = crate::db::utc_options(ConnectOptions::new(url));
        let db = Database::connect(options).await.unwrap();
        crate::migration::Migrator::up(&db, None).await.unwrap();
        leases::Entity::delete_many().exec(&db).await.unwrap();
        Self {
            _dir: dir,
            _alone: alone,
            db,
        }
    }

    pub(in crate::cluster) fn server(&self, member: &str) -> Leases {
        let mut server = Leases::new(self.db.clone(), member.into()).unwrap();
        server.patience = SHORT;
        server
    }

    pub(in crate::cluster) fn with_patience(&self, member: &str, patience: Duration) -> Leases {
        let mut server = self.server(member);
        server.patience = patience;
        server
    }

    /// The database's clock jumps forward by this much.
    async fn jump(&self, by: i64) {
        let sql = format!("UPDATE cluster_leases SET expires_at = expires_at - ({by})");
        self.db.execute_unprepared(&sql).await.unwrap();
    }
}

async fn wait() {
    tokio::time::sleep(SHORT + Duration::from_millis(100)).await;
}

#[test]
fn a_holder_stops_before_anybody_may_take_its_place() {
    assert!(GIVE_UP + Duration::from_secs(5) <= PATIENCE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_has_one_holder_until_it_is_let_go() {
    let lab = Lab::new().await;
    let (a, b) = (lab.server("a"), lab.server("b"));
    let first = a.create("x", "one").await.unwrap().unwrap();
    assert_eq!(b.create("x", "two").await.unwrap(), None);
    assert_eq!(
        a.create("x", "again").await.unwrap(),
        None,
        "nor its holder"
    );
    let second = a.update("x", "more", first).await.unwrap().unwrap();
    assert_eq!(a.update("x", "old", first).await.unwrap(), None);
    assert!(!a.delete("x", first).await.unwrap());
    let shown = b.get("x").await.unwrap().unwrap();
    let expected = Lease {
        value: "more".into(),
        revision: second,
        over: false,
    };
    assert_eq!(shown, expected);
    assert!(a.delete("x", second).await.unwrap());
    assert_eq!(b.get("x").await.unwrap(), None);
    let third = b.create("x", "two").await.unwrap().unwrap();
    assert_eq!(a.update("x", "late", second).await.unwrap(), None);
    assert!(b.delete("x", third).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn of_many_at_once_exactly_one_gets_it() {
    let lab = Lab::new().await;
    for round in 0..10 {
        let name = format!("race-{round}");
        let tries = (1..9).map(|n: i32| {
            let (server, name) = (lab.server(&n.to_string()), name.clone());
            tokio::spawn(async move { server.create(&name, "mine").await.unwrap() })
        });
        let won = futures::future::join_all(tries).await;
        let won = won.into_iter().filter_map(Result::unwrap).count();
        assert_eq!(won, 1, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_did_not_change_while_it_was_watched_is_taken() {
    let lab = Lab::new().await;
    let (a, b, c) = (lab.server("a"), lab.server("b"), lab.server("c"));
    let mut held = a.create("x", "").await.unwrap().unwrap();
    assert_eq!(b.create("x", "").await.unwrap(), None);
    wait().await;
    held = a.update("x", "", held).await.unwrap().unwrap();
    assert_eq!(b.create("x", "").await.unwrap(), None, "it was renewed");
    wait().await;
    assert_eq!(
        c.create("x", "").await.unwrap(),
        None,
        "it only just looked"
    );
    let taken = b.create("x", "").await.unwrap().unwrap();
    assert_eq!(a.update("x", "", held).await.unwrap(), None);
    assert!(!a.delete("x", held).await.unwrap());
    assert!(b.update("x", "", taken).await.unwrap().is_some());
    assert_eq!(c.create("x", "").await.unwrap(), None, "a new holder");
}

#[tokio::test(flavor = "multi_thread")]
async fn of_those_who_waited_exactly_one_takes_it() {
    let lab = Lab::new().await;
    let a = lab.server("a");
    for round in 0..3 {
        let name = format!("left-{round}");
        let mut held = a.create(&name, "").await.unwrap();
        let waiting: Vec<_> = (0..6).map(|n| lab.server(&format!("w{n}"))).collect();
        for server in &waiting {
            assert_eq!(server.create(&name, "").await.unwrap(), None);
        }
        wait().await;
        // Its holder is back at the very same moment.
        let renewing = a.update(&name, "", held.take().unwrap());
        let taking = waiting.iter().map(|server| server.create(&name, ""));
        let (kept, taken) = tokio::join!(renewing, futures::future::join_all(taking));
        let taken = taken.into_iter().filter_map(Result::unwrap).count();
        assert_eq!(taken + usize::from(kept.unwrap().is_some()), 1, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_clock_of_the_database_decides_nothing() {
    let lab = Lab::new().await;
    let (a, b) = (lab.server("a"), lab.server("b"));
    let held = a.create("x", "").await.unwrap().unwrap();
    for by in [9_000, 13_000, 3 * 86_400_000, -7 * 86_400_000] {
        lab.jump(by).await;
        assert_eq!(b.create("x", "").await.unwrap(), None, "{by}");
        assert_eq!(b.sweep(Duration::ZERO).await.unwrap(), 0, "{by}");
        let shown = b.get("x").await.unwrap().unwrap();
        // The first two do not add up to a term; the last one leaves it far
        // ahead, as a clock that went back does.
        assert_eq!(shown.over, by > 13_000, "{by}");
    }
    assert!(a.update("x", "", held).await.unwrap().is_some());
    lab.jump(-86_400_000).await;
    wait().await;
    assert_eq!(b.create("x", "").await.unwrap(), None);
    wait().await;
    assert!(b.create("x", "").await.unwrap().is_some(), "nor blocks it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renewal_that_is_being_written_wins_against_whoever_waited() {
    let lab = Lab::new().await;
    if lab.db.get_database_backend() == DbBackend::Sqlite {
        return; // One writer: nobody waits for a row.
    }
    let (a, b) = (lab.server("a"), lab.server("b"));
    a.create("x", "").await.unwrap().unwrap();
    assert_eq!(b.create("x", "").await.unwrap(), None);
    wait().await;
    let renewal = lab.db.begin().await.unwrap();
    renewal
        .execute_unprepared("UPDATE cluster_leases SET revision = 7 WHERE name = 'x'")
        .await
        .unwrap();
    let taking = tokio::spawn(async move { b.create("x", "").await.unwrap() });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!taking.is_finished(), "it waits for the row");
    renewal.commit().await.unwrap();
    assert_eq!(taking.await.unwrap(), None);
    assert_eq!(lab.server("c").get("x").await.unwrap().unwrap().revision, 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn holders_come_first_after_the_database_was_away() {
    let lab = Lab::new().await;
    let (a, b) = (lab.server("a"), lab.server("b"));
    a.create("x", "").await.unwrap().unwrap();
    assert_eq!(b.create("x", "").await.unwrap(), None);
    wait().await;
    let refused = || DbErr::Custom("refused".into());
    assert!(b.answered::<()>(Err(refused())).is_err());
    assert!(b.watched().contains_key("x"), "it was there to refuse");
    let away = || DbErr::Conn(sea_orm::RuntimeErr::Internal("away".into()));
    assert!(b.answered::<()>(Err(away())).is_err());
    assert_eq!(b.create("x", "").await.unwrap(), None, "not at once");
    wait().await;
    assert!(b.create("x", "").await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_host_lets_go_of_its_own_only() {
    let lab = Lab::new().await;
    let (a, b) = (lab.server("a"), lab.server("b"));
    a.create("x", "").await.unwrap().unwrap();
    b.create("y", "").await.unwrap().unwrap();
    // One that crashed while it was letting go itself.
    let crashed = lab.server("a");
    let late = crashed.earlier().await.unwrap();
    let again = lab.server("a");
    assert_eq!(again.let_go_of_earlier().await.unwrap(), 1);
    let held = again.create("x", "").await.unwrap().unwrap();
    assert_eq!(again.create("y", "").await.unwrap(), None);
    assert_eq!(crashed.let_go(late).await.unwrap(), 0, "too late");
    assert!(again.update("x", "", held).await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_and_taking_at_once_never_lets_two_in() {
    let lab = Lab::new().await;
    let inside = Arc::new(AtomicI32::new(0));
    let tasks = (0..4).map(|n| {
        let (mut server, inside) = (lab.server(&format!("m{n}")), inside.clone());
        server.patience = PATIENCE; // Nobody is taken for gone when a write is slow.
        tokio::spawn(async move {
            let mut held = 0;
            for _ in 0..25 {
                if let Some(revision) = server.create("x", "").await.unwrap() {
                    assert_eq!(inside.fetch_add(1, SeqCst), 0, "somebody else is in");
                    let kept = server.update("x", "", revision).await.unwrap();
                    assert_eq!(inside.fetch_sub(1, SeqCst), 1);
                    assert!(server.delete("x", kept.unwrap()).await.unwrap());
                    held += 1;
                }
                server.sweep(Duration::ZERO).await.unwrap();
            }
            held
        })
    });
    let held = futures::future::join_all(tasks).await;
    let held: i32 = held.into_iter().map(Result::unwrap).sum();
    assert!(held > 0);
    assert!(lab.server("last").create("x", "").await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_left_behind_is_swept_by_a_later_sweep() {
    let lab = Lab::new().await;
    let a = lab.server("a");
    let day = Duration::from_secs(86_400);
    a.create("old", "").await.unwrap().unwrap();
    lab.jump(2 * 86_400_000).await;
    a.create("new", "").await.unwrap().unwrap();
    assert_eq!(a.sweep(day).await.unwrap(), 0, "seen for the first time");
    wait().await;
    assert_eq!(a.sweep(day).await.unwrap(), 1);
    assert_eq!(a.get("old").await.unwrap(), None);
    assert!(a.get("new").await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_is_looked_up_by_its_revision() {
    let lab = Lab::new().await;
    let a = lab.server("a");
    let held = a.create("x", "").await.unwrap().unwrap();
    let lost = || DbErr::Conn(sea_orm::RuntimeErr::Internal("lost".into()));
    assert_eq!(a.look_up("x", held, lost()).await.unwrap(), Some(held));
    assert!(a.look_up("x", new_revision(), lost()).await.is_err());
    assert!(a.look_up("y", held, lost()).await.is_err());
}

#[tokio::test]
async fn a_protected_readback_writes_a_fence_at_the_exact_revision() {
    let lab = Lab::new().await;
    let dir = tempfile::tempdir().unwrap();
    let a = lab.server("a").on_route(DatabaseRoute::new(dir.path()));
    let held = a.create("x", "").await.unwrap().unwrap();
    lab.db
        .execute_unprepared("UPDATE cluster_leases SET updated_at = 0 WHERE name = 'x'")
        .await
        .unwrap();
    let lost = || DbErr::Conn(sea_orm::RuntimeErr::Internal("lost".into()));
    assert!(a.look_up("x", new_revision(), lost()).await.is_err());
    let row = || leases::Entity::find_by_id("x").one(&lab.db);
    assert_eq!(row().await.unwrap().unwrap().updated_at, 0);
    assert_eq!(a.look_up("x", held, lost()).await.unwrap(), Some(held));
    assert!(row().await.unwrap().unwrap().updated_at > 0);
}

#[tokio::test]
async fn reopening_holds_takeover_but_allows_the_current_holder_to_renew() {
    let lab = Lab::new().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("database-route.json"),
        br#"{"protected":true,"primary":"1","generation":"first"}"#,
    )
    .unwrap();
    let a = lab.server("a");
    let b = lab.server("b").on_route(DatabaseRoute::new(dir.path()));
    let held = a.create("x", "").await.unwrap().unwrap();
    b.get("x").await.unwrap();
    b.watched().get_mut("x").unwrap().since = Instant::now() - TAKEOVER_WINDOW;
    std::fs::write(
        dir.path().join("database-route.json"),
        br#"{"protected":true,"primary":"1","generation":"second"}"#,
    )
    .unwrap();
    assert_eq!(b.create("x", "b").await.unwrap(), None);
    assert!(!b.remove_abandoned("x", held).await.unwrap());
    assert_eq!(b.sweep(Duration::ZERO).await.unwrap(), 0);
    assert!(a.update("x", "renewed", held).await.unwrap().is_some());
    assert_eq!(b.get("x").await.unwrap().unwrap().value, "renewed");
}

#[tokio::test(flavor = "multi_thread")]
async fn names_every_database_can_hold_are_the_only_ones() {
    let lab = Lab::new().await;
    let a = lab.server("a");
    assert!(a.create(&"n".repeat(191), "").await.unwrap().is_some());
    for bad in [String::new(), "n".repeat(192), "x ".into(), "x\0".into()] {
        assert!(a.create(&bad, "").await.is_err());
        assert!(a.get(&bad).await.is_err());
    }
    for bad in ["", "a ", &"m".repeat(65)] {
        assert!(Leases::new(lab.db.clone(), bad.into()).is_err(), "{bad:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_database_is_an_error_and_not_a_lost_lease() {
    let lab = Lab::new().await;
    let a = lab.server("a");
    let held = a.create("x", "").await.unwrap().unwrap();
    lab.db.clone().close().await.unwrap();
    assert!(a.update("x", "", held).await.is_err());
    assert!(a.create("y", "").await.is_err());
    assert!(a.delete("x", held).await.is_err());
    assert!(a.get("x").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_that_is_rarely_asked_for_is_still_watched() {
    let lab = Lab::new().await;
    let b = lab.server("b");
    lab.server("a").create("x", "").await.unwrap().unwrap();
    assert_eq!(b.create("x", "").await.unwrap(), None);
    let Some(long_ago) = Instant::now().checked_sub(FORGET * 2) else {
        return; // The computer was only just started.
    };
    for seen in b.watched().values_mut() {
        (seen.since, seen.looked) = (long_ago, long_ago);
    }
    assert!(b.create("x", "").await.unwrap().is_some());
}
