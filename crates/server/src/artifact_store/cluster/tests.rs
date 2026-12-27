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
                .publish(&path, &attempt, PutMode::Overwrite)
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
            .publish(&path, &suspended, PutMode::Overwrite)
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
            .write(&path, &failed, PutMode::Overwrite, body)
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
    async fn send(&self, _: &copies::Model, size: u64, sha256: &str, body: Body) -> Result<()> {
        use futures::TryStreamExt;
        let chunks: Vec<Bytes> = body.try_collect().await?;
        let bytes = Bytes::from(chunks.concat());
        assert_eq!(bytes.len() as u64, size);
        assert_eq!(hex::encode(Sha256::digest(&bytes)), sha256);
        *self.0.lock().unwrap() = bytes;
        Ok(())
    }

    async fn read(&self, _: &copies::Model, range: Range<u64>) -> Result<Body> {
        let bytes = self
            .0
            .lock()
            .unwrap()
            .slice(range.start as usize..range.end as usize);
        Ok(stream::iter([Ok(bytes)]).boxed())
    }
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
    let peer = Arc::new(Peer::default());
    peer.send(
        &copy,
        5,
        &hex::encode(Sha256::digest(&value)),
        stream::iter([Ok(value)]).boxed(),
    )
    .await
    .unwrap();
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
