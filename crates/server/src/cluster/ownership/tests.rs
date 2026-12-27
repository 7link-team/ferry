use super::*;
use crate::cluster::leases::tests::Lab;
use sea_orm::{ConnectionTrait, TransactionTrait};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::SeqCst};

const POLL: Duration = Duration::from_millis(10);
const PATIENCE: Duration = Duration::from_millis(100);

fn timing() -> Timing {
    Timing {
        renew: Duration::from_millis(300),
        give_up: Duration::from_secs(5),
        reconcile: Duration::from_millis(80),
        idle: Duration::from_millis(65),
        poll: POLL,
        ..Timing::default()
    }
}

async fn start(lab: &Lab, member: &str) -> Arc<Node> {
    Node::start_with(
        lab.with_patience(member, Duration::from_secs(8)),
        member,
        timing(),
    )
    .await
    .unwrap()
}

async fn until(mut condition: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition().await {
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .expect("condition was never satisfied");
}

async fn reservations(node: &Node, host: &str) -> Reservations {
    node.leases
        .record(&format!("reservation.{host}"))
        .await
        .unwrap()
        .map(|record| decode(&record.value).unwrap())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_of_many_nodes_acquires_and_ownership_is_fenced() {
    let lab = Lab::new().await;
    let mut nodes = Vec::new();
    for index in 0..8 {
        nodes.push(start(&lab, &format!("n{index}")).await);
    }
    let attempts = nodes.iter().enumerate().map(|(index, node)| async move {
        node.acquire_owner("7", 1.into(), format!("f{index}"))
            .await
            .ok()
            .map(|won| (index, won))
    });
    let winners: Vec<_> = futures::future::join_all(attempts)
        .await
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(winners.len(), 1);
    let (index, (owner, revision)) = &winners[0];
    let node = &nodes[*index];
    assert!(
        node.acquire_owner("7", 1.into(), "again".into())
            .await
            .is_err()
    );
    assert!(!node.revoke("7", "wrong").await.unwrap());
    assert!(
        !nodes[(*index + 1) % nodes.len()]
            .release("7", *revision)
            .await
            .unwrap()
    );
    assert_eq!(
        node.update_owner("7", owner, *revision).await.unwrap(),
        *revision
    );
    let mut changed = owner.clone();
    changed.info = Some(super::super::RunnerInfo {
        supports_process_timezone: true,
        ..serde_json::from_str(r#"{"managed":false,"ready":true,"version":"test"}"#).unwrap()
    });
    let revised = node.update_owner("7", &changed, *revision).await.unwrap();
    assert_ne!(revised, *revision);
    assert!(!node.release("7", *revision).await.unwrap());
    assert!(
        node.owner("7")
            .await
            .unwrap()
            .unwrap()
            .info
            .unwrap()
            .supports_process_timezone
    );
    assert!(
        nodes[(*index + 1) % nodes.len()]
            .revoke("7", &owner.fence)
            .await
            .unwrap()
    );
    assert!(node.owner("7").await.unwrap().is_none());
    assert!(
        node.acquire_owner("7", 1.into(), "fresh".into())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn its_lease_must_be_removed_before_a_dead_nodes_records_are_replaced() {
    let lab = Lab::new().await;
    let old = Node::start_with(
        lab.server("old"),
        "old",
        Timing {
            renew: Duration::from_secs(3600),
            clock: Box::new(|| Duration::ZERO),
            ..timing()
        },
    )
    .await
    .unwrap();
    let other = Node::start_with(lab.with_patience("other", PATIENCE), "other", timing())
        .await
        .unwrap();
    let (owner, revision) = old
        .acquire_owner("7", 1.into(), "old".into())
        .await
        .unwrap();
    let guard = old.reserve("7", false).await.unwrap();
    assert!(
        other
            .acquire_owner("7", 1.into(), "early".into())
            .await
            .is_err()
    );
    assert!(other.leases.get(&old.lease).await.unwrap().is_some());
    tokio::time::sleep(PATIENCE + POLL).await;
    let (new, _) = other
        .acquire_owner("7", 1.into(), "new".into())
        .await
        .unwrap();
    assert!(other.leases.get(&old.lease).await.unwrap().is_none());
    assert_eq!(new.node, other.id());
    assert!(!other.node_alive(old.id()).await.unwrap());
    let row = other.leases.record("reservation.7").await.unwrap().unwrap();
    assert_eq!(
        old.leases
            .edit_record(
                Some(&old.lease),
                "reservation.7",
                RecordChange::Delete { old: row.revision }
            )
            .await
            .unwrap(),
        None
    );
    assert!(old.update_owner("7", &owner, revision).await.is_err());
    assert!(old.release("7", revision).await.is_err());
    assert!(old.reserve("7", true).await.is_err());
    assert!(!guard.valid());
    assert!(other.reserve("7", true).await.unwrap().valid());
}

#[tokio::test]
async fn removal_races_renewal_by_revision() {
    let lab = Lab::new().await;
    let holder = lab.server("holder");
    let key = "node.holder.old";
    let revision = holder.create_once(key, "").await.unwrap().unwrap();
    let contenders: Vec<_> = (0..5)
        .map(|i| lab.with_patience(&format!("watcher{i}"), PATIENCE))
        .collect();
    for watcher in &contenders {
        assert!(
            !watcher
                .remove_abandoned(key, watcher.get(key).await.unwrap().unwrap().revision)
                .await
                .unwrap()
        );
    }
    tokio::time::sleep(PATIENCE + POLL).await;
    let remove = contenders
        .iter()
        .map(|watcher| watcher.remove_abandoned(key, revision));
    let (renewed, removed) = tokio::join!(
        holder.update(key, "", revision),
        futures::future::join_all(remove)
    );
    let renewed = renewed.unwrap();
    assert_eq!(
        usize::from(renewed.is_some())
            + removed
                .into_iter()
                .filter(|won| *won.as_ref().unwrap())
                .count(),
        1
    );
    assert_eq!(
        holder.get(key).await.unwrap().map(|lease| lease.revision),
        renewed
    );
}

#[tokio::test]
async fn restarting_the_member_removes_only_its_earlier_lease() {
    let lab = Lab::new().await;
    let old = start(&lab, "member").await;
    let other = start(&lab, "other").await;
    let (_, revision) = old
        .acquire_owner("7", 1.into(), "old".into())
        .await
        .unwrap();
    let new = start(&lab, "member").await;
    assert_ne!(old.id(), new.id());
    assert!(new.held());
    assert!(!new.node_alive(old.id()).await.unwrap());
    assert!(new.node_alive(other.id()).await.unwrap());
    assert_eq!(
        new.leases
            .record("owner.7")
            .await
            .unwrap()
            .unwrap()
            .revision as u64,
        revision.0
    );
    assert!(new.acquire_owner("7", 1.into(), "new".into()).await.is_ok());
    assert!(old.owner("7").await.is_err());
}

#[tokio::test]
async fn a_pause_invalidates_everything_and_a_late_renewal_cannot_revive_it() {
    let lab = Lab::new().await;
    let clock = Arc::new(AtomicU64::new(0));
    let shifted = clock.clone();
    let node = Node::start_with(
        lab.server("node"),
        "node",
        Timing {
            clock: Box::new(move || Duration::from_millis(shifted.load(SeqCst))),
            ..timing()
        },
    )
    .await
    .unwrap();
    let (owner, revision) = node
        .acquire_owner("7", 1.into(), "owner".into())
        .await
        .unwrap();
    let guard = node.reserve("7", false).await.unwrap();
    let mut lost = node.lost();
    assert!(guard.valid());
    clock.store(5_000, SeqCst);
    assert!(!guard.valid());
    lost.changed().await.unwrap();
    assert!(*lost.borrow_and_update());
    assert!(!node.check_grant(Some(Duration::from_secs(5)), false));
    assert!(!lost.has_changed().unwrap());
    assert!(
        node.acquire_owner("other", 1.into(), "new".into())
            .await
            .is_err()
    );
    assert!(node.update_owner("7", &owner, revision).await.is_err());
    assert!(node.owner("7").await.is_err());
    assert!(node.release("7", revision).await.is_err());
    assert!(node.revoke("7", "owner").await.is_err());
    assert!(node.reserve("7", false).await.is_err());
    assert!(node.node_alive(node.id()).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readers_share_one_entry_and_writers_exclude_every_other_guard_under_load() {
    let lab = Lab::new().await;
    let a = start(&lab, "a").await;
    let b = start(&lab, "b").await;
    let first = a.reserve("7", false).await.unwrap();
    let revision = a
        .leases
        .record("reservation.7")
        .await
        .unwrap()
        .unwrap()
        .revision;
    let second = a.reserve("7", false).await.unwrap();
    assert_eq!(reservations(&a, "7").await.readers.len(), 1);
    assert_eq!(
        a.leases
            .record("reservation.7")
            .await
            .unwrap()
            .unwrap()
            .revision,
        revision
    );
    drop((first, second));
    let inside = AtomicI32::new(0);
    let tasks = (0..6).map(|index| {
        let node = if index % 2 == 0 { &a } else { &b };
        let inside = &inside;
        async move {
            let write = index < 2;
            for _ in 0..12 {
                let guard = node.reserve("7", write).await.unwrap();
                assert!(guard.valid());
                if write {
                    assert_eq!(inside.compare_exchange(0, -1, SeqCst, SeqCst), Ok(0));
                } else {
                    assert!(inside.fetch_add(1, SeqCst) >= 0);
                }
                tokio::task::yield_now().await;
                if write {
                    assert_eq!(inside.swap(0, SeqCst), -1);
                } else {
                    assert!(inside.fetch_sub(1, SeqCst) > 0);
                }
                drop(guard);
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(15), futures::future::join_all(tasks))
        .await
        .unwrap();
    assert_eq!(inside.load(SeqCst), 0);
    until(async || a.leases.record("reservation.7").await.unwrap().is_none()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_waiting_writer_precedes_other_writers_and_new_local_and_remote_readers() {
    let lab = Lab::new().await;
    let a = start(&lab, "a").await;
    let b = start(&lab, "b").await;
    let c = start(&lab, "c").await;
    let read = a.reserve("7", false).await.unwrap();
    let write = tokio::spawn({
        let b = b.clone();
        async move { b.reserve("7", true).await.unwrap() }
    });
    until(async || reservations(&a, "7").await.waiting.as_deref() == Some(b.id())).await;
    let local = tokio::spawn({
        let a = a.clone();
        async move { a.reserve("7", false).await.unwrap() }
    });
    let remote = tokio::spawn({
        let c = c.clone();
        async move { c.reserve("7", false).await.unwrap() }
    });
    let second = tokio::spawn({
        let c = c.clone();
        async move { c.reserve("7", true).await.unwrap() }
    });
    tokio::time::sleep(POLL * 3).await;
    assert!(!local.is_finished() && !remote.is_finished() && !second.is_finished());
    drop(read);
    let write = tokio::time::timeout(Duration::from_secs(5), write)
        .await
        .unwrap()
        .unwrap();
    assert!(write.valid());
    assert!(!local.is_finished() && !remote.is_finished() && !second.is_finished());
    until(async || reservations(&a, "7").await.waiting.as_deref() == Some(c.id())).await;
    drop(write);
    let second = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .unwrap();
    assert!(second.valid());
    drop(second);
    let (local, remote) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(local, remote)
    })
    .await
    .unwrap();
    assert!(local.unwrap().valid() && remote.unwrap().valid());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_waiters_and_a_cancelled_in_flight_claim_are_reconciled() {
    let lab = Lab::new().await;
    let a = start(&lab, "a").await;
    let b = start(&lab, "b").await;
    let read = a.reserve("7", false).await.unwrap();
    let wait = tokio::spawn({
        let b = b.clone();
        async move { b.reserve("7", true).await }
    });
    until(async || reservations(&a, "7").await.waiting.as_deref() == Some(b.id())).await;
    wait.abort();
    assert!(wait.await.err().unwrap().is_cancelled());
    until(async || reservations(&a, "7").await.waiting.is_none()).await;
    drop(read);

    let hold = lab.db.begin().await.unwrap();
    hold.execute_unprepared(&format!(
        "UPDATE cluster_leases SET fence = 'blocked' WHERE name = '{}'",
        b.lease
    ))
    .await
    .unwrap();
    let claim = tokio::spawn({
        let b = b.clone();
        async move { b.reserve("8", true).await }
    });
    until(async || locked(&b.reservations).contains_key("reservation.8")).await;
    tokio::time::sleep(POLL * 3).await;
    assert!(!claim.is_finished());
    claim.abort();
    assert!(claim.await.err().unwrap().is_cancelled());
    hold.commit().await.unwrap();
    until(async || !locked(&b.reservations).contains_key("reservation.8")).await;
    assert!(b.leases.record("reservation.8").await.unwrap().is_none());
}

#[tokio::test]
async fn reconciliation_restores_a_missing_entry_and_invalidates_on_conflict() {
    let lab = Lab::new().await;
    let a = start(&lab, "a").await;
    let b = start(&lab, "b").await;
    let read = a.reserve("7", false).await.unwrap();
    let row = a.leases.record("reservation.7").await.unwrap().unwrap();
    a.leases
        .edit_record(
            None,
            "reservation.7",
            RecordChange::Delete { old: row.revision },
        )
        .await
        .unwrap()
        .unwrap();
    until(async || reservations(&a, "7").await.readers.contains(a.id())).await;
    assert!(read.valid());
    let row = a.leases.record("reservation.7").await.unwrap().unwrap();
    let value = encode(&Reservations {
        writer: Some(b.id().into()),
        ..Reservations::default()
    })
    .unwrap();
    a.leases
        .edit_record(
            None,
            "reservation.7",
            RecordChange::Replace {
                old: row.revision,
                value: &value,
                fence: "",
            },
        )
        .await
        .unwrap()
        .unwrap();
    until(async || !read.valid()).await;
}

#[tokio::test]
async fn failed_releases_are_retried_after_the_database_recovers() {
    let lab = Lab::new().await;
    let a = start(&lab, "a").await;
    let (_, revision) = a.acquire_owner("7", 1.into(), "old".into()).await.unwrap();
    let write = a.reserve("7", true).await.unwrap();
    lab.db
        .execute_unprepared("ALTER TABLE cluster_leases RENAME TO cluster_leases_away")
        .await
        .unwrap();
    let release = a.release("7", revision).await;
    let held_during_outage = a.held() && write.valid();
    drop(write);
    tokio::time::sleep(a.timing.reconcile * 2).await;
    let queued = locked(&a.owner_cleanup).contains(&("owner.7".into(), revision.0 as i64));
    lab.db
        .execute_unprepared("ALTER TABLE cluster_leases_away RENAME TO cluster_leases")
        .await
        .unwrap();
    assert!(release.is_err());
    assert!(held_during_outage);
    assert!(queued);
    until(async || {
        a.leases.record("reservation.7").await.unwrap().is_none()
            && a.leases.record("owner.7").await.unwrap().is_none()
    })
    .await;
}

#[tokio::test]
async fn an_unreachable_database_does_not_report_loss_before_give_up() {
    let lab = Lab::new().await;
    let clock = Arc::new(AtomicU64::new(0));
    let shifted = clock.clone();
    let a = Node::start_with(
        lab.server("a"),
        "a",
        Timing {
            clock: Box::new(move || Duration::from_millis(shifted.load(SeqCst))),
            renew: POLL,
            ..timing()
        },
    )
    .await
    .unwrap();
    let mut lost = a.lost();
    let guard = a.reserve("7", false).await.unwrap();
    lab.db.clone().close().await.unwrap();
    tokio::time::sleep(POLL * 4).await;
    clock.store(4_999, SeqCst);
    assert!(guard.valid() && a.held());
    assert!(!lost.has_changed().unwrap());
    assert!(a.reserve("8", true).await.is_err());
    clock.store(5_000, SeqCst);
    tokio::time::timeout(Duration::from_secs(2), lost.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(*lost.borrow());
    assert!(!guard.valid());
}

#[tokio::test]
async fn shared_records_survive_lease_apis_even_with_a_wrong_expiry() {
    let lab = Lab::new().await;
    let a = lab.with_patience("a", PATIENCE);
    let key = "node.arbitrary.name";
    let first = a
        .edit_record(
            None,
            key,
            RecordChange::Insert {
                value: "one",
                fence: "f",
            },
        )
        .await
        .unwrap()
        .unwrap();
    lab.db
        .execute_unprepared("UPDATE cluster_leases SET expires_at = 0")
        .await
        .unwrap();
    for _ in 0..2 {
        assert_eq!(a.create(key, "lease").await.unwrap(), None);
        assert_eq!(a.create_once(key, "lease").await.unwrap(), None);
        assert!(a.get(key).await.unwrap().is_none());
        assert_eq!(a.update(key, "lease", first).await.unwrap(), None);
        assert!(!a.delete(key, first).await.unwrap());
        assert_eq!(a.sweep(Duration::ZERO).await.unwrap(), 0);
        assert_eq!(a.let_go_of_earlier().await.unwrap(), 0);
        tokio::time::sleep(PATIENCE + POLL).await;
    }
    let record = a.record(key).await.unwrap().unwrap();
    assert_eq!(
        (&*record.value, &*record.fence, record.revision),
        ("one", "f", first)
    );
    let second = a
        .edit_record(
            None,
            key,
            RecordChange::Replace {
                old: first,
                value: "two",
                fence: "g",
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        a.edit_record(None, key, RecordChange::Delete { old: first })
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        a.edit_record(None, key, RecordChange::Delete { old: second })
            .await
            .unwrap(),
        Some(second)
    );
    assert!(a.record(key).await.unwrap().is_none());
}

#[tokio::test]
async fn sweep_preserves_records_for_existing_hosts_and_active_nodes() {
    let (_dir, fixture) = crate::agents::tests::setup().await;
    let db = &fixture.db;
    let watcher = Node::start(db.clone(), "watcher").await.unwrap();
    let leaving = Node::start(db.clone(), "leaving").await.unwrap();
    leaving
        .acquire_owner("1", 1.into(), "existing".into())
        .await
        .unwrap();
    leaving
        .acquire_owner("7", 1.into(), "missing".into())
        .await
        .unwrap();
    let reservation = leaving.reserve("7", false).await.unwrap();
    watcher.sweep().await.unwrap();
    assert!(watcher.leases.record("owner.7").await.unwrap().is_some());
    assert!(
        watcher
            .leases
            .record("reservation.7")
            .await
            .unwrap()
            .is_some()
    );

    leaving.finish().await.unwrap();
    assert!(!reservation.valid());
    assert!(!watcher.node_alive(leaving.id()).await.unwrap());
    watcher.sweep().await.unwrap();
    assert!(watcher.leases.record("owner.1").await.unwrap().is_some());
    assert!(watcher.leases.record("owner.7").await.unwrap().is_none());
    assert!(
        watcher
            .leases
            .record("reservation.7")
            .await
            .unwrap()
            .is_none()
    );
}
