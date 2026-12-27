//! The updater against a local web server: nothing here leaves the machine.
use super::{
    feeds::{Archive, Feed, Source},
    readers::tests::xdb,
    resolve::Kind,
    update::Updater,
    *,
};
use chrono::{DateTime, Duration as Days, Utc};
use std::sync::Mutex;

#[derive(Default)]
struct Origin {
    /// Path → status, ETag and body.
    files: Mutex<std::collections::HashMap<String, (u16, String, Vec<u8>)>>,
    /// Method, path and `If-None-Match` of each request.
    requests: Mutex<Vec<(String, String, String)>>,
}
impl Origin {
    fn put(&self, path: &str, etag: &str, body: Vec<u8>) {
        let mut files = self.files.lock().unwrap();
        files.insert(path.into(), (200, etag.into(), body));
    }
    fn fail(&self, path: &str, status: u16) {
        self.files.lock().unwrap().get_mut(path).unwrap().0 = status;
    }
    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

async fn serve(origin: Arc<Origin>) -> String {
    use axum::{extract::Request, response::IntoResponse};
    let app = axum::Router::new().fallback(move |request: Request| {
        let origin = origin.clone();
        async move {
            let path = request.uri().path().to_owned();
            let held = request.headers().get("if-none-match");
            let held = held.map_or(String::new(), |value| value.to_str().unwrap().into());
            origin.requests.lock().unwrap().push((
                request.method().to_string(),
                path.clone(),
                held.clone(),
            ));
            let file = origin.files.lock().unwrap().get(&path).cloned();
            let Some((status, etag, body)) = file else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let status = StatusCode::from_u16(status).unwrap();
            if status == 200 && !etag.is_empty() && etag == held {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            (status, [("etag", etag)], body).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

/// A database that places every address in `city`, released at `built_at`.
fn database(city: &str, built_at: u32) -> Vec<u8> {
    let mut file = xdb(&format!("Malaysia|Penang|{city}|TM|MY"), false);
    file[4..8].copy_from_slice(&built_at.to_le_bytes());
    file
}

struct Bench {
    dir: tempfile::TempDir,
    origin: Arc<Origin>,
    address: String,
    updater: Updater,
    store: Store,
    now: DateTime<Utc>,
}
impl Bench {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let origin = Arc::new(Origin::default());
        Self {
            address: serve(origin.clone()).await,
            updater: Updater::new(dir.path().into(), 24 * 3_600_000).unwrap(),
            store: Store::default(),
            now: "2026-12-09T08:00:00Z".parse().unwrap(),
            dir,
            origin,
        }
    }
    fn feed(&self, archive: Archive, paths: &[&str]) -> Feed {
        Feed {
            name: "test",
            kind: Kind::Ip2Region,
            archive,
            extension: "xdb",
            sources: paths
                .iter()
                .map(|path| Source::Url(format!("{}{path}?token=secret", self.address)))
                .collect(),
            login: None,
            probes: &["8.8.8.8", "1.1.1.1"],
            head_first: false,
            scheduled: false,
        }
    }
    async fn check(&self, feed: &Feed) -> anyhow::Result<Option<update::Outcome>> {
        self.updater.check(feed, &self.store, self.now, false).await
    }
    fn city(&self) -> String {
        self.store
            .locate_text("60.48.10.10")
            .map_or(String::new(), |place| place.city)
    }
    /// Files other than the state.
    fn files(&self) -> usize {
        std::fs::read_dir(self.dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().extension().is_none_or(|kind| kind != "json"))
            .count()
    }
}

#[tokio::test]
async fn a_database_is_downloaded_checked_replaced_and_reopened() {
    let mut bench = Bench::new().await;
    let feed = bench.feed(Archive::Raw, &["/db"]);
    bench
        .origin
        .put("/db", "\"1\"", database("George Town", 1000));
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.city(), "George Town");

    assert_eq!(bench.check(&feed).await.unwrap(), None);
    assert_eq!(bench.origin.count(), 1, "nothing is asked before it is due");

    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.origin.requests.lock().unwrap()[1].2, "\"1\"");
    assert_eq!((bench.city().as_str(), bench.files()), ("George Town", 1));

    // A lookup under way keeps the old copy while the new one takes over.
    let reading = bench.store.databases.read().unwrap()[0].2.clone();
    bench
        .origin
        .put("/db", "\"2\"", database("Kepala Batas", 2000));
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.city(), "Kepala Batas");
    let old = reading.lookup("8.8.8.8".parse().unwrap()).unwrap();
    assert_eq!(old.city, "George Town");
    drop(reading);

    // After a restart the stored copy answers without the network.
    let restarted = Store::default();
    bench.updater.load(&feed, &restarted).await;
    let place = restarted.locate_text("60.48.10.10").unwrap();
    assert_eq!(place.city, "Kepala Batas");

    // Leftovers go with the next update.
    bench.origin.put("/db", "\"3\"", database("Ipoh", 3000));
    drop(restarted);
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    bench.origin.put("/db", "\"4\"", database("Taiping", 4000));
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert!(bench.files() <= 2);
}

#[tokio::test]
async fn bad_downloads_keep_the_working_copy_and_back_off() {
    let mut bench = Bench::new().await;
    let feed = bench.feed(Archive::Raw, &["/db"]);
    bench.origin.put("/db", "\"1\"", database("Masai", 1000));
    bench.check(&feed).await.unwrap();
    let mut empty = database("Masai", 2000);
    let text = empty.len() - "Malaysia|Penang|Masai|TM|MY".len();
    empty[text..].fill(b'?');
    let cases: [(&str, u16, Vec<u8>); 5] = [
        ("in the future", 200, database("Masai", u32::MAX)),
        ("HTTP 503", 503, vec![]),
        ("not an ip2region database", 200, vec![b'x'; 9000]),
        ("known addresses", 200, empty),
        ("size limit", 200, vec![0; 2_000_000]),
    ];
    bench.updater.max_bytes = 1_000_000;
    for (want, status, body) in cases {
        bench.origin.put("/db", "\"2\"", body);
        bench.origin.fail("/db", status);
        bench.now += Days::hours(25);
        let error = bench.check(&feed).await.unwrap_err().to_string();
        assert!(error.contains(want), "{error}");
        assert!(!error.contains("secret"), "{error}");
        assert_eq!((bench.city().as_str(), bench.files()), ("Masai", 1));
        let state = std::fs::read_to_string(bench.dir.path().join("test.json")).unwrap();
        assert!(!state.contains("secret"));
    }
    // Fifth failure in a row: the next try is 160 minutes away, not a day.
    let asked = bench.origin.count();
    bench.now += Days::minutes(150);
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.origin.count(), asked);
    bench.origin.put("/db", "\"3\"", database("Kluang", 3000));
    bench.now += Days::minutes(20);
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.city(), "Kluang");
    assert_eq!(bench.updater.state(&feed).error, "");
}

#[tokio::test]
async fn other_sources_step_in_but_never_bring_back_older_data() {
    let mut bench = Bench::new().await;
    let mut feed = bench.feed(Archive::Raw, &["/gone", "/mirror"]);
    bench
        .origin
        .put("/mirror", "\"m\"", database("Inanam", 2000));
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.city(), "Inanam");

    // The repository moved the file: it is found by name.
    feed.sources = vec![
        feed.sources[0].clone(),
        Source::Repository {
            listing: format!("{}/tree", bench.address),
            files: format!("{}/files/", bench.address),
            part: "v4",
        },
    ];
    let tree = json!({"tree":[{"path":"new/place/ip2region_v4.xdb","type":"blob"}]});
    bench.origin.put("/tree", "", tree.to_string().into_bytes());
    let moved = "/files/new/place/ip2region_v4.xdb";
    bench.origin.put(moved, "\"a\"", database("Older", 1000));
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!((bench.city().as_str(), bench.files()), ("Inanam", 1));

    // A lagging first source does not hide a newer one behind it.
    let sources = feed.sources.clone();
    bench.origin.put("/ahead", "", database("Ahead", 2500));
    feed.sources = bench.feed(Archive::Raw, &["/mirror", "/ahead"]).sources;
    bench
        .origin
        .put("/mirror", "\"old\"", database("Older", 1000));
    bench.now += Days::hours(25);
    let outcome = bench.check(&feed).await.unwrap().unwrap();
    assert_eq!(
        (outcome.updated, outcome.built_before, outcome.built_at),
        (true, 2000, 2500)
    );
    assert_eq!(bench.city(), "Ahead");
    feed.sources = sources;

    bench.origin.put(moved, "\"a\"", database("Same", 2500));
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!((bench.city().as_str(), bench.files()), ("Ahead", 1));

    // Known not to be newer, so the next check transfers nothing.
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!(
        bench.origin.requests.lock().unwrap().last().unwrap().2,
        "\"a\""
    );

    bench.origin.put(moved, "\"b\"", database("Newer", 3000));
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.city(), "Newer");

    // A stored copy that no longer opens is fetched again at once.
    let file = bench.dir.path().join(bench.updater.state(&feed).file);
    bench.store = Store::default();
    std::fs::write(file, "damaged").unwrap();
    bench.updater.load(&feed, &bench.store).await;
    assert_eq!(bench.city(), "");
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.city(), "Newer");
}

#[tokio::test]
async fn archives_are_unpacked_and_counted_downloads_ask_first() {
    use std::io::Write;
    let content = database("Seputeh", 1000);
    let pack = |kind: Archive, name: &str| -> Vec<u8> {
        let gzip = || flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        match kind {
            Archive::Gzip => {
                let mut out = gzip();
                out.write_all(&content).unwrap();
                out.finish().unwrap()
            }
            Archive::TarGzip => {
                let mut out = tar::Builder::new(gzip());
                for (path, data) in [
                    ("db_2026/LICENSE.txt".to_owned(), &b"text"[..]),
                    (format!("db_2026/{name}"), &content[..]),
                ] {
                    let mut header = tar::Header::new_gnu();
                    header.set_size(data.len() as u64);
                    header.set_mode(0o644);
                    out.append_data(&mut header, path, data).unwrap();
                }
                out.into_inner().unwrap().finish().unwrap()
            }
            Archive::Zip => {
                let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
                let options = zip::write::SimpleFileOptions::default();
                for (path, data) in [("README.TXT", &b"text"[..]), (name, &content[..])] {
                    out.start_file(path, options).unwrap();
                    out.write_all(data).unwrap();
                }
                out.finish().unwrap().into_inner()
            }
            Archive::Raw => content.clone(),
        }
    };
    for kind in [Archive::Gzip, Archive::TarGzip, Archive::Zip] {
        for name in ["DB.XDB", "other.txt"] {
            let bench = Bench::new().await;
            bench.origin.put("/db", "", pack(kind, name));
            let result = bench.check(&bench.feed(kind, &["/db"])).await;
            let usable = kind == Archive::Gzip || name == "DB.XDB";
            assert_eq!(result.is_ok(), usable, "{kind:?} {name}: {result:?}");
            assert_eq!(bench.city() == "Seputeh", usable);
            assert_eq!(bench.files(), usize::from(usable));
        }
    }
    let mut bench = Bench::new().await;
    let mut feed = bench.feed(Archive::Raw, &["/db"]);
    (feed.head_first, feed.scheduled) = (true, true);
    bench.origin.put("/db", "\"1\"", content.clone());
    bench.check(&feed).await.unwrap();
    bench.now += Days::hours(25);
    bench.check(&feed).await.unwrap();
    assert_eq!(bench.origin.count(), 1, "no release came out");
    bench.now += Days::days(10);
    bench.check(&feed).await.unwrap();
    let last = bench
        .origin
        .requests
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!((last.0.as_str(), bench.origin.count()), ("HEAD", 2));
}

#[test]
fn only_public_addresses_are_located() {
    for (ip, want) in [
        ("8.8.8.8", true),
        ("100.128.0.1", true),
        ("2001:4860:4860::8888", true),
        ("10.0.0.1", false),
        ("127.0.0.1", false),
        ("169.254.1.1", false),
        ("100.64.0.1", false),
        ("203.0.113.5", false),
        ("::1", false),
        ("fe80::1", false),
        ("fd00::1", false),
        ("2001:db8::1", false),
    ] {
        assert_eq!(public(ip.parse().unwrap()), want, "{ip}");
    }
    let store = Store::default();
    store.locate_text("::ffff:192.168.1.1");
    assert!(!store.wanted.load(Ordering::Relaxed));
    store.locate_text("::ffff:8.8.8.8");
    assert!(store.wanted.load(Ordering::Relaxed));
}

#[tokio::test]
async fn settings_seal_credentials_and_keep_them_when_left_empty() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let patch = |value: Value| value.as_object().unwrap().clone();
    let first = patch(
        json!({"geoip_maxmind_account":" 42 ","geoip_maxmind_key":"license",
        "geoip_ip2location_token":"token","geoip_update_hours":12,"login_history_days":30}),
    );
    let stored = Configuration::update(&s, None, &first).unwrap().unwrap();
    assert!(!stored.contains("license"));
    let same = patch(json!({"geoip_maxmind_key":"","geoip_ip2location_token":""}));
    let kept = Configuration::update(&s, Some(&stored), &same).unwrap();
    assert_eq!(kept.as_deref(), Some(stored.as_str()));
    let config = Configuration::read(&s, kept.as_deref()).unwrap();
    assert_eq!(config.maxmind(), Some(("42".into(), "license".into())));
    let view = config.view().to_string();
    assert!(!view.contains("license") && !view.contains("\"token\""));
    let cleared = patch(json!({"geoip_maxmind_account":""}));
    let cleared = Configuration::update(&s, Some(&stored), &cleared).unwrap();
    let cleared = Configuration::read(&s, cleared.as_deref()).unwrap();
    assert_eq!(cleared.maxmind_key, "");
    for bad in [
        json!({"geoip_update_hours":0}),
        json!({"geoip_update_hours":721}),
        json!({"login_history_days":0}),
        json!({"geoip_enabled":"yes"}),
        json!({"geoip_maxmind_key":5}),
        json!({"geoip_maxmind_account":"a\nb"}),
    ] {
        assert!(
            Configuration::update(&s, None, &patch(bad.clone())).is_err(),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn nothing_is_downloaded_before_a_public_address_or_while_off() {
    let (_dir, s) = crate::agents::tests::setup().await;
    round(&s).await.unwrap();
    assert!(!s.data_dir.join("geoip").exists());
    let off = json!({"geoip_enabled":false}).as_object().unwrap().clone();
    let off = Configuration::update(&s, None, &off).unwrap();
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::GeoipConfig,
            sea_orm::sea_query::Expr::value(off),
        )
        .exec(&s.db)
        .await
        .unwrap();
    s.geoip.locate_text("8.8.8.8");
    round(&s).await.unwrap();
    assert!(!s.data_dir.join("geoip").exists());
}

/// A disk that refuses the state file must not turn retries into a flood.
#[tokio::test]
async fn an_unwritable_folder_is_retried_slowly() {
    let mut bench = Bench::new().await;
    let feed = bench.feed(Archive::Raw, &["/db"]);
    bench.origin.put("/db", "", database("Masai", 1000));
    let blocked = bench.dir.path().join("file");
    std::fs::write(&blocked, "").unwrap();
    bench.updater.dir = blocked.clone();
    assert!(bench.check(&feed).await.is_err());
    assert_eq!(bench.check(&feed).await.unwrap(), None);
    std::fs::remove_file(blocked).unwrap();
    bench.now += Days::minutes(11);
    assert!(bench.check(&feed).await.unwrap().unwrap().updated);
}

#[tokio::test]
async fn every_check_is_recorded_for_a_day() {
    use crate::entities::geoip_updates as updates;
    let (_dir, s) = crate::agents::tests::setup().await;
    let took = std::time::Duration::from_millis(1500);
    let done = |updated| {
        Ok(Some(update::Outcome {
            updated,
            built_before: 1,
            built_at: 2,
            source: "one.example".into(),
            problems: "other.example: HTTP 503".into(),
        }))
    };
    history::note(&s, "dbip", false, took, &Ok(None)).await;
    history::note(&s, "dbip", false, took, &done(true)).await;
    history::note(&s, "dbip", true, took, &done(false)).await;
    let error = Err(anyhow::anyhow!("x".repeat(5000)));
    history::note(&s, "dbip", true, took, &error).await;
    let rows = updates::Entity::find().all(&s.db).await.unwrap();
    let seen: Vec<_> = rows
        .iter()
        .map(|row| (row.origin.as_str(), row.result.as_str(), row.built_at))
        .collect();
    assert_eq!(
        seen,
        [
            ("schedule", "updated", 2000),
            ("manual", "unchanged", 2000),
            ("manual", "failed", 0)
        ]
    );
    assert_eq!((rows[0].duration_ms, rows[2].detail.len()), (1500, 2000));
    for (id, hours) in [(rows[0].id, 25), (rows[1].id, 23)] {
        updates::Entity::update_many()
            .col_expr(
                updates::Column::CreatedAt,
                sea_orm::sea_query::Expr::value(db::now() - hours * 3_600_000),
            )
            .filter(updates::Column::Id.eq(id))
            .exec(&s.db)
            .await
            .unwrap();
    }
    history::prune(&s).await.unwrap();
    let left = updates::Entity::find().all(&s.db).await.unwrap();
    assert!(left.len() == 2 && left.iter().all(|row| row.id != rows[0].id));
}

#[test]
fn data_behind_another_online_node_is_marked() {
    let node = |online: bool, built_at: i64, loaded: bool| json!({"online":online,"databases":[{"name":"dbip","loaded":loaded,"built_at":built_at}]});
    let mut nodes = [
        node(true, 1, true),
        node(true, 2, true),
        node(false, 3, true),
        node(true, 0, false),
        json!({"online":true,"databases":null}),
    ];
    mark_outdated(&mut nodes);
    let marked = |at: usize| nodes[at]["databases"][0]["outdated"].clone();
    assert_eq!(
        [marked(0), marked(1), marked(2), marked(3)],
        [true, false, false, false]
    );
    assert!(nodes[4]["databases"].is_null());
}

#[tokio::test]
async fn a_request_reaches_every_node_once_and_old_releases_are_told_apart() {
    use crate::entities::worker_ids;
    use sea_orm::IntoActiveModel;
    let (_dir, s) = crate::agents::tests::setup().await;
    let admin = || {
        crate::accounts::platform::Admin(crate::accounts::auth::Account {
            user: crate::agents::tests::admin(1).user,
            session_id: 0.into(),
            token_id: None,
            token_workspace: None,
        })
    };
    let node = |worker_id, instance: &str, info: Value| worker_ids::Model {
        worker_id,
        instance_id: instance.into(),
        heartbeat_at: db::now(),
        info: Some(info.to_string()),
    };
    let held = json!({"updating":true,"reported_at":5,"databases":[{"name":"dbip","loaded":true,"built_at":9}]});
    for row in [
        node(901, &s.instance_id, json!({"version":"2"})),
        node(902, "other", json!({"version":"2","geoip":held})),
        node(903, "old", json!({"version":"1"})),
    ] {
        worker_ids::Entity::insert(row.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
    }
    let all = overview(State(s.clone()), admin()).await.unwrap().0;
    let find = |id: i64| {
        let nodes = all["nodes"].as_array().unwrap();
        nodes
            .iter()
            .find(|node| node["worker_id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(find(901)["current"], true);
    assert_eq!(find(901)["databases"].as_array().unwrap().len(), 3);
    assert_eq!(
        (&find(902)["updating"], &find(902)["reported_at"]),
        (&json!(true), &json!(5))
    );
    assert!(find(903)["databases"].is_null());

    // Off, so that acting on a request needs no network here.
    let set = |column, value: sea_orm::sea_query::SimpleExpr| {
        platform_state::Entity::update_many()
            .col_expr(column, value)
            .exec(&s.db)
    };
    update_now(State(s.clone()), admin()).await.unwrap();
    assert!(s.geoip.forced.swap(false, Ordering::Relaxed));
    let off = json!({"geoip_enabled":false}).as_object().unwrap().clone();
    let off = Configuration::update(&s, None, &off).unwrap();
    use sea_orm::sea_query::Expr;
    set(platform_state::Column::GeoipConfig, Expr::value(off))
        .await
        .unwrap();
    assert_eq!(
        update_now(State(s.clone()), admin()).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    // Another node, or this one after a restart, acts on it once while recent.
    let now = db::now();
    for (requests, want) in [
        (&[now][..], [true].as_slice()),
        (&[now, now, now + 5], &[true, false, true]),
        (&[now - RECENT - 1], &[false]),
        (&[0], &[false]),
    ] {
        let store = Store::default();
        for (asked, want) in requests.iter().zip(want) {
            store.notice(*asked, now);
            assert_eq!(store.forced.swap(false, Ordering::Relaxed), *want);
        }
    }
}

/// Downloads the feeds that need no account (about 110 MB).
#[tokio::test]
#[ignore = "downloads real databases"]
async fn public_feeds_download_and_agree() {
    let dir = tempfile::tempdir().unwrap();
    let updater = Updater::new(dir.path().into(), 86_400_000).unwrap();
    let store = Store::default();
    let mut problems = Vec::new();
    for feed in feeds::feeds(&Configuration::default(), Utc::now(), |_| None) {
        // Every address is tried on its own: a dead one must not hide.
        for source in feed.sources.clone() {
            let one = Feed {
                sources: vec![source.clone()],
                ..feed.clone()
            };
            let result = updater.check(&one, &store, Utc::now(), true).await;
            println!("{} {source:?}: {result:?}", feed.name);
            if result.is_err() {
                problems.push(format!("{source:?}"));
            }
        }
        assert!(store.loaded(feed.name), "{}", feed.name);
    }
    for (ip, want) in [
        ("60.48.10.10", "MY"),
        ("1.80.1.1", "CN"),
        ("8.8.8.8", "US"),
        ("2400:3200::1", "CN"),
    ] {
        let place = store.locate_text(ip).unwrap();
        println!("{ip}: {place:?}");
        assert_eq!(place.country, want);
    }
    println!("addresses that failed: {problems:?}");
}
