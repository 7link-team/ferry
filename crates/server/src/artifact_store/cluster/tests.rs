use super::*;
use sea_orm::{ConnectOptions, Database};
use sea_orm_migration::MigratorTrait;

struct Lab {
    _shared: Option<tokio::sync::MutexGuard<'static, ()>>,
    dir: tempfile::TempDir,
    store: ClusterStore,
}

impl Lab {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (shared, url) = match std::env::var("CLUSTER_LEASES_TEST_URL") {
            Ok(url) => (Some(crate::cluster::LEASE_TEST_DB.lock().await), url),
            Err(_) => (
                None,
                format!(
                    "sqlite://{}?mode=rwc",
                    dir.path().join("catalogue.sqlite").display()
                ),
            ),
        };
        let mut options = crate::db::utc_options(ConnectOptions::new(url));
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        crate::migration::Migrator::up(&db, None).await.unwrap();
        // Shared catalogue tests use isolated member IDs and globally unique names.
        let member = crate::db::now() ^ i64::from(rand::random::<u32>());
        let node = Node::start(db.clone(), &member.to_string()).await.unwrap();
        let store = ClusterStore::open(db, node, "test", dir.path())
            .await
            .unwrap();
        Self {
            _shared: shared,
            dir,
            store,
        }
    }

    async fn restart(&self) -> ClusterStore {
        leases::Entity::delete_by_id(format!("node.{}", self.store.node.id()))
            .exec(&self.store.db)
            .await
            .unwrap();
        let db = self.store.db.clone();
        let node = Node::start(db.clone(), &self.store.member.to_string())
            .await
            .unwrap();
        ClusterStore::open(db, node, "test", self.dir.path())
            .await
            .unwrap()
    }
}

fn location(name: &str) -> Path {
    Path::parse(format!("{}/{name}", id())).unwrap()
}

async fn file_member(db: &DatabaseConnection, member: i64, role: &str) {
    use crate::entities::cluster_nodes as members;
    members::Entity::insert(members::ActiveModel {
        id: Set(member),
        name: Set(member.to_string()),
        role: Set(role.into()),
        state: Set("active".into()),
        public_key: Set(id()),
        place: Set("{}".into()),
        certificate: Set(String::new()),
        host_token: Set(String::new()),
        paths: Set("[]".into()),
        ..Default::default()
    })
    .exec(db)
    .await
    .unwrap();
}

struct FileHost {
    store: Arc<ClusterStore>,
    _link: crate::cluster::link::Link,
    _members: tokio::sync::watch::Sender<std::collections::BTreeSet<String>>,
    _limit: tokio::sync::watch::Sender<Option<u64>>,
}

impl FileHost {
    fn attach(
        mut store: ClusterStore,
        hosts: &[i64],
        network: &Arc<crate::cluster::link::tests::Network>,
    ) -> Self {
        let (members, watch) =
            tokio::sync::watch::channel(hosts.iter().map(i64::to_string).collect());
        let (limit, size) = tokio::sync::watch::channel(None);
        let link = crate::cluster::link::Link::start(
            &store.node,
            network.connector(&store.member.to_string(), store.node.id()),
            watch,
            size,
        )
        .unwrap();
        store.attach_peers(link.file_peers());
        let store = Arc::new(store);
        link.serve_files(&store);
        Self {
            store,
            _link: link,
            _members: members,
            _limit: limit,
        }
    }
}

#[tokio::test]
async fn direct_files_confirm_on_the_database_host_and_repair_to_surviving_members() {
    use crate::entities::cluster_nodes as members;
    let lab = Lab::new().await;
    let db = &lab.store.db;
    let hosts = [lab.store.member, lab.store.member + 1, lab.store.member + 2];
    let second = lab.dir.path().join("file-second");
    let third = lab.dir.path().join("file-third");
    let b = Node::start(db.clone(), &hosts[1].to_string())
        .await
        .unwrap();
    let c = Node::start(db.clone(), &hosts[2].to_string())
        .await
        .unwrap();
    let b = ClusterStore::open(db.clone(), b, "test", &second)
        .await
        .unwrap();
    let c = ClusterStore::open(db.clone(), c, "test", &third)
        .await
        .unwrap();
    for (host, role) in hosts.into_iter().zip(["database", "server", "server"]) {
        file_member(db, host, role).await;
    }
    let network = Arc::new(crate::cluster::link::tests::Network::default());
    let a = FileHost::attach(lab.store.clone(), &hosts, &network);
    let b = FileHost::attach(b, &hosts, &network);
    let c = FileHost::attach(c, &hosts, &network);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !a.store.peers.as_ref().unwrap().connected(hosts[2]) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let key = location("direct");
    let data: Bytes = (0..160_000_u32)
        .map(|x| (x % 251) as u8)
        .collect::<Vec<_>>()
        .into();
    let receipt = b.store.put(&key, data.clone().into()).await.unwrap();
    let object = receipt.version.unwrap();
    let strict = replication::confirmation_rule(None, true).unwrap();
    strict.check(db, &object, None).await.unwrap();
    assert_eq!(
        c.store.get_range(&key, 31_000..76_000).await.unwrap(),
        data.slice(31_000..76_000)
    );
    assert_eq!(
        ClusterStore::removal_impact(db, hosts[1]).await.unwrap(),
        (1, 0)
    );
    a.store.drain(hosts[1]).await.unwrap();
    assert_eq!(
        ClusterStore::removal_impact(db, hosts[1]).await.unwrap(),
        (0, 0)
    );

    let copy = copies::Entity::find_by_id((object.clone(), hosts[2]))
        .one(db)
        .await
        .unwrap()
        .unwrap();
    fs::write(
        c.store.copy_path(&object, &copy.attempt_id).unwrap(),
        vec![0; data.len()],
    )
    .await
    .unwrap();
    assert!(c.store.scrub_next(&mut String::new()).await.unwrap());
    let copy = copies::Entity::find_by_id((object.clone(), hosts[2]))
        .one(db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(copy.state, "bad");
    a.store.drain(hosts[1]).await.unwrap();
    assert_eq!(
        c.store.get(&key).await.unwrap().bytes().await.unwrap(),
        data
    );

    // Role is read from the catalogue for each confirmation.
    members::Entity::update_many()
        .col_expr(members::Column::Role, Expr::value("server"))
        .filter(members::Column::Id.eq(hosts[0]))
        .exec(db)
        .await
        .unwrap();
    members::Entity::update_many()
        .col_expr(members::Column::Role, Expr::value("database"))
        .filter(members::Column::Id.eq(hosts[2]))
        .exec(db)
        .await
        .unwrap();
    let changed = location("database-moved");
    let object2 = b
        .store
        .put(&changed, Bytes::from_static(b"new primary host").into())
        .await
        .unwrap()
        .version
        .unwrap();
    assert_eq!(
        copies::Entity::find_by_id((object2, hosts[2]))
            .one(db)
            .await
            .unwrap()
            .unwrap()
            .state,
        DURABLE
    );

    let race = location("shared-name");
    let create = || PutOptions::from(PutMode::Create);
    let (one, two) = tokio::join!(
        a.store
            .put_opts(&race, Bytes::from_static(b"one").into(), create()),
        b.store
            .put_opts(&race, Bytes::from_static(b"two").into(), create()),
    );
    assert!(matches!(
        (one, two),
        (Ok(_), Err(Error::AlreadyExists { .. })) | (Err(Error::AlreadyExists { .. }), Ok(_))
    ));

    for key in [&key, &changed, &race] {
        a.store.delete(key).await.unwrap();
    }
    for host in [&a, &b, &c] {
        host.store.collect().await.unwrap();
    }
    for host in [&a, &b, &c] {
        host.store.node.finish().await.unwrap();
    }
    members::Entity::delete_many()
        .filter(members::Column::Id.is_in(hosts))
        .exec(db)
        .await
        .unwrap();
}

#[tokio::test]
async fn interrupted_and_invalid_replicas_cannot_confirm_and_each_retry_has_a_new_attempt() {
    use crate::entities::cluster_nodes as members;
    let lab = Lab::new().await;
    let db = &lab.store.db;
    let a = &lab.store;
    let member = a.member + 1;
    let node = Node::start(db.clone(), &member.to_string()).await.unwrap();
    let b = ClusterStore::open(
        db.clone(),
        node,
        "test",
        &lab.dir.path().join("file-receiver"),
    )
    .await
    .unwrap();
    file_member(db, a.member, "database").await;
    file_member(db, b.member, "server").await;
    let key = location("receiver-faults");
    let write = a.begin(&key).await.unwrap();
    let bytes = Bytes::from_static(b"complete");
    let body = stream::iter([Ok(bytes.clone())]).boxed();
    let (size, hash) = a
        .install_payload(&write.object, &write.copy, body, None)
        .await
        .unwrap();
    a.durable(&write, size, hash.clone()).await.unwrap();
    let strict = replication::confirmation_rule(None, true).unwrap();
    assert!(strict.check(db, &write.object, None).await.is_err());
    let rule = replication::confirmation_rule(Some(a.member), false).unwrap();
    rule.check(db, &write.object, None).await.unwrap();
    assert!(
        replication::confirmation_rule(Some(b.member), false)
            .unwrap()
            .check(db, &write.object, None)
            .await
            .is_err()
    );

    let mut attempts = HashSet::new();
    for payload in [
        Err(fault("dropped stream")),
        Ok(Bytes::from_static(b"short")),
        Ok(Bytes::from_static(b"too many bytes")),
        Ok(Bytes::from_static(b"mismatch")),
        Ok(bytes.clone()),
    ] {
        let (copy, _) = a
            .prepare_replica(&write.object, b.member, b.node.id(), &b.volume, false)
            .await
            .unwrap();
        assert!(attempts.insert(copy.attempt_id.clone()));
        assert!(
            b.receive_attempt(&write.object, &copy.attempt_id, b.node.id(), &a.volume)
                .await
                .is_err()
        );
        assert!(
            b.receive_attempt(&write.object, &copy.attempt_id, a.node.id(), &id())
                .await
                .is_err()
        );
        assert!(
            b.receive_attempt(&write.object, &id(), a.node.id(), &a.volume)
                .await
                .is_err()
        );
        let (_, len, hash) = b
            .receive_attempt(&write.object, &copy.attempt_id, a.node.id(), &a.volume)
            .await
            .unwrap();
        let full = payload.as_ref().is_ok_and(|value| value == &bytes);
        b.fail_writes
            .store(full, std::sync::atomic::Ordering::Relaxed);
        assert!(
            b.install_replica(&copy, len, &hash, stream::iter([payload]).boxed())
                .await
                .is_err()
        );
        assert!(strict.check(db, &write.object, None).await.is_err());
    }
    b.fail_writes
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let (copy, _) = a
        .prepare_replica(&write.object, b.member, b.node.id(), &b.volume, false)
        .await
        .unwrap();
    let (paused, waiting) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let task = {
        let b = b.clone();
        let hash = hash.clone();
        let body = stream::once(async move {
            paused.send(()).unwrap();
            resumed.await.unwrap();
            Ok(bytes)
        })
        .boxed();
        tokio::spawn(async move { b.install_replica(&copy, size as u64, &hash, body).await })
    };
    waiting.await.unwrap();
    leases::Entity::delete_by_id(format!("node.{}", b.node.id()))
        .exec(db)
        .await
        .unwrap();
    resume.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert!(strict.check(db, &write.object, None).await.is_err());

    drop(write);
    a.collect().await.unwrap();
    // A removed member's old attempt remains precise even when it cannot clean its volume.
    copies::Entity::delete_many()
        .filter(copies::Column::NodeId.eq(member))
        .exec(db)
        .await
        .unwrap();
    a.collect().await.unwrap();
    a.node.finish().await.unwrap();
    members::Entity::delete_many()
        .filter(members::Column::Id.is_in([a.member, member]))
        .exec(db)
        .await
        .unwrap();
}

#[tokio::test]
async fn name_cas_ranges_multipart_and_exact_utf8_keys() {
    let lab = Lab::new().await;
    let store = &lab.store;
    let path = location("data");
    let create = |value: &'static [u8]| {
        store.put_opts(
            &path,
            Bytes::from_static(value).into(),
            PutMode::Create.into(),
        )
    };
    let (a, b) = tokio::join!(create(b"first"), create(b"other"));
    assert!(
        matches!(
            (&a, &b),
            (Ok(_), Err(Error::AlreadyExists { .. })) | (Err(Error::AlreadyExists { .. }), Ok(_))
        ),
        "{a:?} {b:?}"
    );
    let old = store.get(&path).await.unwrap();
    let mut upload = store.put_multipart(&path).await.unwrap();
    let first = upload.put_part(Bytes::from_static(b"ab").into());
    let second = upload.put_part(Bytes::from_static(b"cd").into());
    second.await.unwrap();
    first.await.unwrap();
    let current = upload.complete().await.unwrap();
    assert_ne!(current.e_tag, old.meta.e_tag);
    assert_eq!(store.get_range(&path, 1..3).await.unwrap(), "bc");
    let artifact = super::super::ArtifactStore::clustered(Arc::new(store.clone()));
    let txn = store.db.begin().await.unwrap();
    let bytes = tokio::time::timeout(
        Duration::from_secs(5),
        artifact.get_on(Some(&txn), path.as_ref(), 4),
    )
    .await
    .expect("read must reuse the one connection held by the caller")
    .unwrap();
    assert_eq!(bytes, "abcd");
    txn.rollback().await.unwrap();
    assert_eq!(old.bytes().await.unwrap().len(), 5);

    let mut upload = store.put_multipart(&path).await.unwrap();
    let missing = upload.put_part(Bytes::from_static(b"missing").into());
    assert!(upload.complete().await.is_err());
    drop(missing);
    let mut upload = store.put_multipart(&path).await.unwrap();
    upload
        .put_part(Bytes::from_static(b"abort").into())
        .await
        .unwrap();
    upload.abort().await.unwrap();
    assert_eq!(
        store.get(&path).await.unwrap().bytes().await.unwrap(),
        "abcd"
    );
    let (one, two) = tokio::join!(
        store.put(&path, Bytes::from_static(b"one").into()),
        store.put(&path, Bytes::from_static(b"two").into())
    );
    assert_ne!(one.unwrap().version, two.unwrap().version);
    let bytes = store.get(&path).await.unwrap().bytes().await.unwrap();
    assert!(bytes == "one" || bytes == "two");

    store.delete(&path).await.unwrap();
    store.delete(&path).await.unwrap();
    assert!(matches!(
        store.head(&path).await,
        Err(Error::NotFound { .. })
    ));
    let recreated = create(b"").await.unwrap();
    assert_ne!(current.e_tag, recreated.e_tag);
    assert_eq!(store.head(&path).await.unwrap().size, 0);
    let directory = id();
    for name in ["Name", "name", "é", "e\u{301}"] {
        let key = Path::parse(format!("{directory}/{name}")).unwrap();
        store
            .put_opts(
                &key,
                Bytes::copy_from_slice(name.as_bytes()).into(),
                PutMode::Create.into(),
            )
            .await
            .unwrap();
        assert_eq!(
            store.get(&key).await.unwrap().bytes().await.unwrap(),
            name.as_bytes()
        );
        store.delete(&key).await.unwrap();
    }
    store.delete(&path).await.unwrap();
    store.collect().await.unwrap();
    store.node.finish().await.unwrap();
}

#[derive(Debug, Default)]
struct MissingReceipt(Mutex<Vec<i64>>);

#[async_trait::async_trait]
impl PeerFiles for MissingReceipt {
    async fn replicate(&self, _: &str, member: i64, _: bool) -> Result<()> {
        self.0.lock().unwrap().push(member);
        Err(fault("receiver acknowledgement was lost"))
    }

    async fn read(&self, _: &copies::Model, _: Range<u64>) -> Result<Body> {
        unreachable!()
    }

    fn connected(&self, _: i64) -> bool {
        true
    }
}

#[tokio::test]
async fn protected_route_keeps_the_old_name_without_a_confirmed_second_copy() {
    use crate::entities::cluster_nodes as members;

    let lab = Lab::new().await;
    let member = lab.store.member;
    let db = &lab.store.db;
    lab.store.node.finish().await.unwrap();
    let route = crate::cluster::database_route::DatabaseRoute::new(lab.dir.path());
    let update_route = |protected: bool, generation: Option<&str>| {
        std::fs::write(
            lab.dir.path().join("database-route.json"),
            serde_json::to_vec(&serde_json::json!({
                "primary": member.to_string(), "protected": protected, "generation": generation,
            }))
            .unwrap(),
        )
        .unwrap();
    };
    update_route(false, Some("before"));
    let node = Node::start_on_route(db.clone(), &member.to_string(), route)
        .await
        .unwrap();
    let mut store = ClusterStore::open(db.clone(), node, "test", lab.dir.path())
        .await
        .unwrap();
    for host in member..=member + 2 {
        file_member(db, host, "server").await;
    }
    let key = location("confirmation-modes");
    store
        .put(&key, Bytes::from_static(b"kept").into())
        .await
        .unwrap();
    update_route(false, None);
    assert!(store.confirmation(db).await.is_err());
    update_route(true, Some("after"));
    assert_eq!(store.status().await.unwrap()["confirmation"], "two_hosts");
    let peers = Arc::new(MissingReceipt::default());
    store.attach_peers(peers.clone());
    assert!(
        store
            .put(&key, Bytes::from_static(b"discard").into())
            .await
            .is_err()
    );
    assert_eq!(*peers.0.lock().unwrap(), vec![member + 1]);
    assert_eq!(
        store.get(&key).await.unwrap().bytes().await.unwrap(),
        "kept"
    );
    let version = store.head(&key).await.unwrap().version.unwrap();
    let copy = copies::Entity::find_by_id((version, member))
        .one(db)
        .await
        .unwrap()
        .unwrap();
    store.delete(&key).await.unwrap();
    store.collect().await.unwrap();
    let path = store.copy_path(&copy.object_id, &copy.attempt_id).unwrap();
    assert!(fs::try_exists(&path).await.unwrap());
    store.node.finish().await.unwrap();

    let node = Node::start(db.clone(), &member.to_string()).await.unwrap();
    let cleanup = ClusterStore::open(db.clone(), node, "test", lab.dir.path())
        .await
        .unwrap();
    cleanup.collect().await.unwrap();
    assert!(!fs::try_exists(&path).await.unwrap());
    cleanup.node.finish().await.unwrap();
    members::Entity::delete_many()
        .filter(members::Column::Id.is_in([member, member + 1, member + 2]))
        .exec(db)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_departed_host_returns_with_a_fresh_volume_and_keeps_what_exists_nowhere_else() {
    use crate::entities::cluster_nodes as members;
    let lab = Lab::new().await;
    let (db, old) = (&lab.store.db, lab.store.member);
    file_member(db, old, "server").await;
    let kept = location("only-here");
    let payload = Bytes::from_static(b"the last copy");
    lab.store.put(&kept, payload.into()).await.unwrap();
    lab.store.node.finish().await.unwrap();
    let new = Node::start(db.clone(), &(old + 1).to_string())
        .await
        .unwrap();
    let open = || ClusterStore::open(db.clone(), new.clone(), "test", lab.dir.path());
    let aside = lab.dir.path().join(format!("cluster-files.{old}"));

    assert!(open().await.is_err(), "the volume of an active member");
    assert!(!aside.exists());
    members::Entity::update_many()
        .col_expr(members::Column::State, Expr::value("removed"))
        .filter(members::Column::Id.eq(old))
        .exec(db)
        .await
        .unwrap();
    copies::Entity::delete_many()
        .filter(copies::Column::NodeId.eq(old))
        .exec(db)
        .await
        .unwrap();
    let store = open().await.unwrap();
    assert!(aside.join("volume").exists());
    let path = location("new");
    store
        .put(&path, Bytes::from_static(b"works").into())
        .await
        .unwrap();
    open().await.unwrap();

    store.delete(&path).await.unwrap();
    store.delete(&kept).await.unwrap();
    store.collect().await.unwrap();
    new.finish().await.unwrap();
    members::Entity::delete_by_id(old).exec(db).await.unwrap();
}

#[tokio::test]
async fn restart_keeps_only_published_objects_at_each_crash_point() {
    let lab = Lab::new().await;
    let mut store = lab.store.clone();
    let path = location("crash");
    for stage in 0..=5 {
        store
            .put(&path, Bytes::from_static(b"old").into())
            .await
            .unwrap();
        let attempt = store.begin(&path).await.unwrap();
        let object = attempt.object.clone();
        let physical = store.copy_path(&object, &attempt.copy).unwrap();
        let temporary = store
            .work_path(&object, &attempt.copy)
            .unwrap()
            .join("payload");
        if stage > 0 {
            let mut file = fs::File::create_new(&temporary).await.unwrap();
            file.write_all(b"new").await.unwrap();
            if stage > 1 {
                file.sync_all().await.unwrap();
            }
            drop(file);
        }
        if stage > 2 {
            install_file(&temporary, &physical).await.unwrap();
        }
        if stage > 3 {
            remove_work(temporary.parent().unwrap()).await.unwrap();
            store
                .durable(&attempt, 3, hex::encode(Sha256::digest(b"new")))
                .await
                .unwrap();
        }
        if stage > 4 {
            store
                .publish(&path, &attempt, PutMode::Overwrite, false)
                .await
                .unwrap();
        }
        drop(attempt);
        store.node.finish().await.unwrap();
        let db = store.db.clone();
        let node = Node::start(db.clone(), &store.member.to_string())
            .await
            .unwrap();
        store = ClusterStore::open(db, node, "test", lab.dir.path())
            .await
            .unwrap();
        store.collect().await.unwrap();
        let expected = if stage == 5 { b"new" } else { b"old" };
        assert_eq!(
            store
                .get(&path)
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .as_ref(),
            expected
        );
        assert_eq!(fs::try_exists(&physical).await.unwrap(), stage == 5);
    }
    store.delete(&path).await.unwrap();
    store.collect().await.unwrap();
    store.node.finish().await.unwrap();
}

#[tokio::test]
async fn paused_writer_and_failed_disk_leave_the_old_head_and_collect_exact_attempts() {
    let lab = Lab::new().await;
    let path = location("paused");
    let store = &lab.store;
    store
        .put(&path, Bytes::from_static(b"old").into())
        .await
        .unwrap();
    let suspended = store.begin(&path).await.unwrap();
    store.collect().await.unwrap();
    assert!(
        objects::Entity::find_by_id(&suspended.object)
            .one(&store.db)
            .await
            .unwrap()
            .is_some()
    );
    let recovered = lab.restart().await;
    recovered.collect().await.unwrap();
    assert!(
        store
            .publish(&path, &suspended, PutMode::Overwrite, false)
            .await
            .is_err()
    );
    let abandoned = recovered
        .copy_path(&suspended.object, &suspended.copy)
        .unwrap();
    // Simulate a late disk operation after its original attempt was collected.
    fs::create_dir_all(abandoned.parent().unwrap())
        .await
        .unwrap();
    fs::write(&abandoned, b"late").await.unwrap();
    let failed = recovered.begin(&path).await.unwrap();
    let body = stream::iter([Ok(Bytes::from_static(b"partial"))]).boxed();
    recovered
        .fail_writes
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(
        recovered
            .write(&path, &failed, PutMode::Overwrite, body, false)
            .await
            .is_err()
    );
    recovered
        .fail_writes
        .store(false, std::sync::atomic::Ordering::Relaxed);
    drop(failed);
    assert_eq!(
        recovered.get(&path).await.unwrap().bytes().await.unwrap(),
        "old"
    );
    recovered.collect().await.unwrap();
    assert!(!fs::try_exists(abandoned).await.unwrap());
    recovered.delete(&path).await.unwrap();
    recovered.collect().await.unwrap();
    recovered.node.finish().await.unwrap();
}

#[derive(Debug, Default)]
struct Peer(std::sync::Mutex<Bytes>);

#[async_trait::async_trait]
impl PeerFiles for Peer {
    async fn replicate(&self, _: &str, _: i64, _: bool) -> Result<()> {
        unreachable!()
    }

    async fn read(&self, _: &copies::Model, range: Range<u64>) -> Result<Body> {
        let bytes = self
            .0
            .lock()
            .unwrap()
            .slice(range.start as usize..range.end as usize);
        Ok(stream::iter([Ok(bytes)]).boxed())
    }

    fn connected(&self, _: i64) -> bool {
        true
    }
}

#[derive(Debug, Default)]
struct DroppedRange {
    ranges: Mutex<Vec<(String, i64, Range<u64>)>>,
}

#[async_trait::async_trait]
impl PeerFiles for DroppedRange {
    async fn replicate(&self, _: &str, _: i64, _: bool) -> Result<()> {
        unreachable!()
    }

    async fn read(&self, copy: &copies::Model, range: Range<u64>) -> Result<Body> {
        let mut calls = self.ranges.lock().unwrap();
        calls.push((copy.object_id.clone(), copy.node_id, range));
        let chunks = if calls.len() == 1 {
            vec![
                Ok(Bytes::from_static(b"first")),
                Err(fault("peer went away")),
            ]
        } else {
            vec![Ok(Bytes::from_static(b"rest"))]
        };
        Ok(stream::iter(chunks).boxed())
    }

    fn connected(&self, _: i64) -> bool {
        true
    }
}

#[tokio::test]
async fn interrupted_remote_range_resumes_at_the_next_byte_of_the_same_object() {
    use futures::TryStreamExt;
    let object = id();
    let copy = |node_id| copies::Model {
        object_id: object.clone(),
        node_id,
        attempt_id: id(),
        volume_id: id(),
        writer_boot: String::new(),
        state: DURABLE.into(),
        created_at: 0,
        created_by: 0,
        updated_at: 0,
        updated_by: 0,
    };
    let peers = Arc::new(DroppedRange::default());
    let body = replication::read_remote(peers.clone(), [copy(2), copy(3)].into_iter(), 19..28)
        .await
        .unwrap();
    assert_eq!(
        body.try_collect::<Vec<_>>()
            .await
            .unwrap()
            .concat()
            .as_slice(),
        b"firstrest"
    );
    assert_eq!(
        *peers.ranges.lock().unwrap(),
        [(object.clone(), 2, 19..28), (object.clone(), 3, 24..28),]
    );

    let peers = Arc::new(DroppedRange::default());
    let mut body = replication::read_remote(peers, [copy(2)].into_iter(), 19..28)
        .await
        .unwrap();
    assert_eq!(body.next().await.unwrap().unwrap(), "first");
    assert!(body.next().await.unwrap().is_err());
}

#[tokio::test]
async fn can_read_exact_ranges_from_the_peer_interface() {
    let lab = Lab::new().await;
    let mut store = lab.store.clone();
    let path = location("peer");
    let value = Bytes::from_static(b"hello");
    store.put(&path, value.clone().into()).await.unwrap();
    let row = ClusterStore::head_row(&store.db, &path)
        .await
        .unwrap()
        .unwrap();
    let mut copy = copies::Entity::find_by_id((row.id.clone(), store.member))
        .one(&store.db)
        .await
        .unwrap()
        .unwrap();
    fs::remove_file(store.copy_path(&row.id, &copy.attempt_id).unwrap())
        .await
        .unwrap();
    assert!(matches!(
        store.head(&path).await,
        Err(Error::Generic { .. })
    ));
    copy.node_id = -store.member;
    copy.attempt_id = id();
    let peer = Arc::new(Peer(Mutex::new(value)));
    copies::Entity::insert(sea_orm::IntoActiveModel::into_active_model(copy.clone()))
        .exec(&store.db)
        .await
        .unwrap();
    store.peers = Some(peer);
    assert_eq!(store.head(&path).await.unwrap().size, 5);
    assert_eq!(store.get_range(&path, 1..4).await.unwrap(), "ell");
    copies::Entity::delete_by_id((copy.object_id, copy.node_id))
        .exec(&store.db)
        .await
        .unwrap();
    store.delete(&path).await.unwrap();
    store.collect().await.unwrap();
    store.node.finish().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_servers_racing_for_a_name_leave_one_object_and_a_clear_answer() {
    let lab = Lab::new().await;
    let first = &lab.store;
    let directory = tempfile::tempdir().unwrap();
    let node = Node::start(first.db.clone(), "2").await.unwrap();
    let second = ClusterStore::open(first.db.clone(), node, "test", directory.path())
        .await
        .unwrap();
    for round in 0..12 {
        let path = location(&format!("race-{round}"));
        let mode = if round % 2 == 0 {
            PutMode::Create
        } else {
            PutMode::Overwrite
        };
        let put = |store: ClusterStore, body: &'static [u8]| {
            let (path, mode) = (path.clone(), mode.clone());
            tokio::spawn(async move {
                store
                    .put_opts(&path, Bytes::from_static(body).into(), mode.into())
                    .await
            })
        };
        let (a, b) = tokio::join!(put(first.clone(), b"first"), put(second.clone(), b"second"));
        let results = [a.unwrap(), b.unwrap()];
        let written = results.iter().filter(|result| result.is_ok()).count();
        if mode == PutMode::Create {
            assert_eq!(written, 1, "{results:?}");
            let refused = results.iter().find_map(|result| result.as_ref().err());
            assert!(
                matches!(refused, Some(Error::AlreadyExists { .. })),
                "{refused:?}"
            );
        } else {
            assert_eq!(written, 2, "{results:?}");
        }
        let ready = objects::Entity::find()
            .filter(objects::Column::HeadKey.eq(ClusterStore::key_hash(&path)))
            .all(&first.db)
            .await
            .unwrap();
        assert_eq!(ready.len(), 1);
    }
    second.node.finish().await.unwrap();
}

#[tokio::test]
async fn legacy_import_recovers_attempts_and_tombstones_without_resurrecting_names() {
    let lab = Lab::new().await;
    let local = object_store::local::LocalFileSystem::new_with_prefix(lab.dir.path()).unwrap();
    let key = id();
    let unchanged = Path::from(format!("assets/{key}/unchanged"));
    let deleted = Path::from(format!("assets/{key}/deleted"));
    let recreated = Path::from(format!("assets/{key}/recreated"));
    for location in [&unchanged, &deleted, &recreated] {
        local
            .put(location, Bytes::from_static(b"legacy").into())
            .await
            .unwrap();
    }

    let store = lab.restart().await;
    assert!(!store.import_complete());
    assert_eq!(store.get_range(&unchanged, 1..4).await.unwrap(), "ega");
    assert!(matches!(
        store
            .put_opts(
                &unchanged,
                Bytes::from_static(b"duplicate").into(),
                PutMode::Create.into()
            )
            .await,
        Err(Error::AlreadyExists { .. })
    ));
    let abandoned = store.begin(&unchanged).await.unwrap();
    let partial = stream::iter([Ok(Bytes::from_static(b"leg")), Err(fault("interrupted"))]).boxed();
    assert!(
        store
            .write(&unchanged, &abandoned, PutMode::Create, partial, true)
            .await
            .is_err()
    );
    drop(abandoned);
    for stage in 0..3 {
        let interrupted = store.begin(&unchanged).await.unwrap();
        let work = store
            .work_path(&interrupted.object, &interrupted.copy)
            .unwrap();
        let payload = work.join("payload");
        let mut file = fs::File::create_new(&payload).await.unwrap();
        file.write_all(b"legacy").await.unwrap();
        file.sync_all().await.unwrap();
        drop(file);
        if stage >= 1 {
            install_file(
                &payload,
                &store
                    .copy_path(&interrupted.object, &interrupted.copy)
                    .unwrap(),
            )
            .await
            .unwrap();
            remove_work(&work).await.unwrap();
        }
        if stage == 2 {
            store
                .durable(&interrupted, 6, hex::encode(Sha256::digest(b"legacy")))
                .await
                .unwrap();
        }
    }
    store.delete(&deleted).await.unwrap();
    store.delete(&recreated).await.unwrap();
    store
        .put_opts(
            &recreated,
            Bytes::from_static(b"new").into(),
            PutMode::Create.into(),
        )
        .await
        .unwrap();
    store.node.finish().await.unwrap();

    let store = lab.restart().await;
    assert!(!store.import_complete());
    assert!(matches!(
        store.get(&deleted).await,
        Err(Error::NotFound { .. })
    ));
    assert_eq!(
        store.get(&recreated).await.unwrap().bytes().await.unwrap(),
        "new"
    );
    let (first, second) = tokio::join!(
        store.import_object(&unchanged),
        store.import_object(&unchanged)
    );
    first.unwrap();
    second.unwrap();
    assert_eq!(
        store.get(&unchanged).await.unwrap().bytes().await.unwrap(),
        "legacy"
    );
    store.node.finish().await.unwrap();

    let store = lab.restart().await;
    assert!(!store.import_complete());
    store.import_pass(true).await.unwrap();
    store.complete_import().await.unwrap();
    assert!(store.import_complete());
    store.node.finish().await.unwrap();

    let store = lab.restart().await;
    assert!(store.import_complete());
    store.clear_tombstones().await.unwrap();
    assert!(matches!(
        store.get(&deleted).await,
        Err(Error::NotFound { .. })
    ));
    assert_eq!(
        store.get(&recreated).await.unwrap().bytes().await.unwrap(),
        "new"
    );
    assert_eq!(
        store.get(&unchanged).await.unwrap().bytes().await.unwrap(),
        "legacy"
    );
    assert_eq!(
        local.get(&deleted).await.unwrap().bytes().await.unwrap(),
        "legacy"
    );
    for location in [&unchanged, &recreated] {
        store.delete(location).await.unwrap();
    }
    store.collect().await.unwrap();
    store.node.finish().await.unwrap();
}

#[tokio::test]
async fn stale_importer_cannot_publish_after_tombstones_are_removed() {
    let lab = Lab::new().await;
    let local = object_store::local::LocalFileSystem::new_with_prefix(lab.dir.path()).unwrap();
    let deleted = Path::from(format!("assets/{}/deleted", id()));
    local
        .put(&deleted, Bytes::from_static(b"legacy").into())
        .await
        .unwrap();
    let store = lab.restart().await;
    let stale = ClusterStore::open(store.db.clone(), store.node.clone(), "test", lab.dir.path())
        .await
        .unwrap();
    let late = stale.begin(&deleted).await.unwrap();
    store.delete(&deleted).await.unwrap();
    store.import_pass(true).await.unwrap();
    store.complete_import().await.unwrap();
    store.clear_tombstones().await.unwrap();
    let body = stream::iter([Ok(Bytes::from_static(b"legacy"))]).boxed();
    assert!(matches!(
        stale
            .write(&deleted, &late, PutMode::Create, body, true)
            .await,
        Err(Error::AlreadyExists { .. })
    ));
    drop(late);
    assert!(matches!(
        store.get(&deleted).await,
        Err(Error::NotFound { .. })
    ));
    store.collect().await.unwrap();
    store.node.finish().await.unwrap();
}

#[tokio::test]
async fn pending_import_checks_value_file_pairs_before_completion() {
    let lab = Lab::new().await;
    let local = object_store::local::LocalFileSystem::new_with_prefix(lab.dir.path()).unwrap();
    let workspace = lab.store.member;
    let id = crate::db::now();
    let metadata = Path::from(format!("value-files/{workspace}/{id}/metadata.json"));
    let content = Path::from(format!("value-files/{workspace}/{id}/content"));
    let record = serde_json::json!({
        "id": id.to_string(),
        "url": format!("/api/workspaces/{workspace}/value-files/{id}"),
        "name": "example",
        "size": 3,
        "content_type": "text/plain",
        "resource": "settings",
    });
    local
        .put(&metadata, serde_json::to_vec(&record).unwrap().into())
        .await
        .unwrap();
    let store = lab.restart().await;
    assert!(store.import_pass(true).await.is_err());
    assert!(!store.import_complete());
    let workspace_text = workspace.to_string();
    let id_text = id.to_string();
    assert!(
        store
            .validate_attachment_head(
                &metadata,
                &workspace_text,
                &id_text,
                Some(("settings", &record))
            )
            .await
            .is_err()
    );
    // A caller can finish a value-file upload while the frozen tree is scanned.
    store
        .put(&content, Bytes::from_static(b"new").into())
        .await
        .unwrap();
    store.import_pass(true).await.unwrap();
    store
        .validate_attachment_head(
            &metadata,
            &workspace_text,
            &id_text,
            Some(("settings", &record)),
        )
        .await
        .unwrap();
    assert!(
        store
            .validate_attachment_head(
                &metadata,
                &workspace_text,
                &id_text,
                Some(("dictionaries", &record))
            )
            .await
            .is_err()
    );
    store.complete_import().await.unwrap();
    assert!(store.import_complete());
    for location in [&metadata, &content] {
        store.delete(location).await.unwrap();
    }
    store.collect().await.unwrap();
    store.node.finish().await.unwrap();
}
