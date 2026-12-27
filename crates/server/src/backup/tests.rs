use super::*;

#[tokio::test]
async fn upgrade_recovery_record_is_immutable_and_replayable() {
    let target = tempfile::tempdir().unwrap();
    let record = tempfile::NamedTempFile::new().unwrap();
    let id = "c755ed769ce24d329c6c2fef9e9d445f";
    let location = target.path().to_str().unwrap();
    std::fs::write(record.path(), b"first").unwrap();
    publish_upgrade_record(location, None, id, record.path())
        .await
        .unwrap();
    publish_upgrade_record(location, None, id, record.path())
        .await
        .unwrap();
    std::fs::write(record.path(), b"second").unwrap();
    assert!(
        publish_upgrade_record(location, None, id, record.path())
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(target.path().join(format!("upgrade/{id}.json"))).unwrap(),
        b"first"
    );
}

#[tokio::test]
async fn surviving_files_must_match_the_recovered_catalogue() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = example(1);
    let digest = &manifest.objects[0].digest;
    let missing = dir.path().join("missing");
    assert!(verified_copy(&missing, digest).await.unwrap().is_none());

    let invalid = dir.path().join("invalid-attempt");
    let damaged = dir.path().join(format!("{:032x}", 1));
    fs::write(invalid, b"file").await.unwrap();
    fs::write(damaged, b"fail").await.unwrap();
    assert!(verified_copy(dir.path(), digest).await.unwrap().is_none());

    let good = dir.path().join(format!("{:032x}", 2));
    fs::write(&good, b"file").await.unwrap();
    assert_eq!(verified_copy(dir.path(), digest).await.unwrap(), Some(good));
}

fn example(number: u8) -> Manifest {
    Manifest {
        format: FORMAT,
        id: format!("{number:032x}"),
        version: env!("CARGO_PKG_VERSION").into(),
        schema: vec!["example".into()],
        postgres_version: 170002,
        cluster_id: "0a3a75462d2547afbf6ac1748355dd07".into(),
        created_at: i64::from(number),
        database_bytes: 4,
        database_disk_bytes: 4096,
        database_sha256: sha(b"dump"),
        objects_bytes: 4,
        objects: vec![Object {
            id: format!("{number:032x}"),
            digest: Digest {
                bytes: 4,
                sha256: sha(b"file"),
            },
        }],
        key_ids: vec![sha(b"test key")],
    }
}

fn encoded(manifest: Manifest) -> Vec<u8> {
    let sha256 = sha(&serde_json::to_vec(&manifest).unwrap());
    serde_json::to_vec(&Envelope { manifest, sha256 }).unwrap()
}

#[test]
fn invalid_and_changed_descriptors_are_rejected() {
    let manifest = example(1);
    let id = manifest.id.clone();
    let good = encoded(manifest);
    assert!(Manifest::read(&good, &id).is_ok());
    assert!(Manifest::read(&good, &example(2).id).is_err());
    let mut envelope: serde_json::Value = serde_json::from_slice(&good).unwrap();
    envelope["manifest"]["database_bytes"] = 8.into();
    assert!(Manifest::read(&serde_json::to_vec(&envelope).unwrap(), &id).is_err());
    let mut bad_path = example(1);
    bad_path.objects[0].id = "../outside".into();
    assert!(Manifest::read(&encoded(bad_path), &id).is_err());
    let mut bad_size = example(1);
    bad_size.objects_bytes += 1;
    assert!(Manifest::read(&encoded(bad_size), &id).is_err());
    let mut bad_format = example(1);
    bad_format.format += 1;
    assert!(Manifest::read(&encoded(bad_format), &id).is_err());
}

#[tokio::test]
async fn only_published_intact_backups_can_be_staged() {
    let target = tempfile::tempdir().unwrap();
    let control = tempfile::tempdir().unwrap();
    let manifest = example(1);
    let source = target.path().join(&manifest.id);
    let source = source.to_str().unwrap();
    let dump = format!("{}/{DUMP}", manifest.id);
    let object = manifest.object_key(&manifest.objects[0]);
    write_new(&target.path().join(&dump), b"dump")
        .await
        .unwrap();
    write_new(&target.path().join(&object), b"file")
        .await
        .unwrap();
    assert!(verify(source, None, None, false, None, None).await.is_err());
    let id = manifest.id.clone();
    write_new(&target.path().join(&id).join(MANIFEST), &encoded(manifest))
        .await
        .unwrap();
    verify(source, None, Some(control.path()), true, None, None)
        .await
        .unwrap();
    let offline = control.path().join("backup").join(id);
    verify(offline.to_str().unwrap(), None, None, false, None, None)
        .await
        .unwrap();
    fs::write(target.path().join(&object), b"fIle")
        .await
        .unwrap();
    assert!(verify(source, None, None, false, None, None).await.is_err());
    verify(offline.to_str().unwrap(), None, None, false, None, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_digest_never_publishes_a_payload() {
    let target = tempfile::tempdir().unwrap();
    let source = target.path().join("input");
    let output = target.path().join("output");
    fs::write(&source, b"bad").await.unwrap();
    let expected = Digest {
        bytes: 3,
        sha256: sha(b"new"),
    };
    assert!(
        transfer_local(&source, Some(&output), Some(&expected))
            .await
            .is_err()
    );
    assert!(!output.exists());
    write_new(&output, b"old").await.unwrap();
    fs::write(&source, b"new").await.unwrap();
    assert!(
        transfer_local(&source, Some(&output), Some(&expected))
            .await
            .is_err()
    );
    assert_eq!(fs::read(output).await.unwrap(), b"old");
}

#[tokio::test]
async fn retention_preserves_objects_shared_by_newer_backups() {
    let target = tempfile::tempdir().unwrap();
    let repo = Repository::Local(target.path().into());
    let oldest = example(1);
    let object_key = oldest.object_key(&oldest.objects[0]);
    write_new(&target.path().join(&object_key), b"file")
        .await
        .unwrap();
    for i in 1..=9 {
        let mut manifest = example(i);
        if i == 2 {
            manifest.objects[0].digest.sha256 = sha(b"old!");
            let name = manifest.object_key(&manifest.objects[0]);
            write_new(&target.path().join(name), b"old!").await.unwrap();
        }
        let id = manifest.id.clone();
        write_new(&target.path().join(id).join(MANIFEST), &encoded(manifest))
            .await
            .unwrap();
    }
    expire(&repo, &example(9)).await.unwrap();
    assert_eq!(repo.manifests().await.unwrap().len(), KEEP);
    assert!(repo.exists(&object_key).await.unwrap());
    let mut second = example(2);
    second.objects[0].digest.sha256 = sha(b"old!");
    assert!(
        !repo
            .exists(&second.object_key(&second.objects[0]))
            .await
            .unwrap()
    );
}

#[test]
fn space_budget_cannot_double_count_one_filesystem() {
    let path = tempfile::tempdir().unwrap();
    let available = fs2::available_space(path.path()).unwrap();
    assert!(available > 0);
    // Leave room for unrelated writes and deletions between the free-space queries.
    let request = available - available / 4;
    assert!(space(&[(path.path(), request)]).is_ok());
    assert!(
        space(&[
            (path.path(), request),
            (&path.path().join("second"), request)
        ])
        .is_err()
    );
}

#[tokio::test]
async fn interrupted_s3_parts_are_aborted_on_the_next_backup() {
    use axum::{
        Router,
        body::{Bytes, to_bytes},
        extract::{Query, Request, State},
        http::{Method, StatusCode},
        response::IntoResponse,
    };
    use object_store::{RetryConfig, aws::AmazonS3Builder, path::Path as ObjectPath};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Bucket {
        objects: BTreeMap<String, Bytes>,
        accepted_parts: usize,
        incomplete: bool,
        allow_abort: bool,
    }

    async fn s3(
        State(bucket): State<Arc<Mutex<Bucket>>>,
        Query(query): Query<BTreeMap<String, String>>,
        request: Request,
    ) -> axum::response::Response {
        let key = request
            .uri()
            .path()
            .trim_start_matches("/bucket/")
            .to_owned();
        let method = request.method().clone();
        let body = to_bytes(request.into_body(), 9 * 1024 * 1024)
            .await
            .unwrap();
        let mut bucket = bucket.lock().unwrap();
        match method {
            Method::POST if query.contains_key("uploads") => {
                bucket.incomplete = true;
                "<InitiateMultipartUploadResult><UploadId>old-upload</UploadId></InitiateMultipartUploadResult>"
                    .into_response()
            }
            Method::PUT if query.contains_key("partNumber") => {
                assert!(bucket.incomplete);
                if query["partNumber"] == "1" {
                    assert_eq!(body.len(), 8 * 1024 * 1024);
                    bucket.accepted_parts += 1;
                    ([("etag", "\"part-one\"")], StatusCode::OK).into_response()
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
            }
            Method::DELETE if query.contains_key("uploadId") => {
                assert_eq!(query["uploadId"], "old-upload");
                if bucket.allow_abort {
                    assert!(bucket.incomplete);
                    bucket.incomplete = false;
                    StatusCode::NO_CONTENT.into_response()
                } else {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                }
            }
            Method::PUT => {
                bucket.objects.insert(key, body);
                ([("etag", "\"object\"")], StatusCode::OK).into_response()
            }
            Method::HEAD => {
                assert!(key.ends_with(MANIFEST));
                match bucket.objects.get(&key) {
                    Some(bytes) => (
                        [
                            ("etag", "\"object\"".to_owned()),
                            ("last-modified", "Sun, 27 Dec 2026 00:00:00 GMT".to_owned()),
                            ("content-length", bytes.len().to_string()),
                        ],
                        StatusCode::OK,
                    )
                        .into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
            Method::GET if query.get("list-type").is_some_and(|kind| kind == "2") => {
                let prefix = query.get("prefix").map_or("", String::as_str);
                let mut xml = String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
                for (key, bytes) in bucket
                    .objects
                    .iter()
                    .filter(|(key, _)| key.starts_with(prefix))
                {
                    xml.push_str(&format!(
                        "<Contents><Key>{key}</Key><LastModified>2026-12-27T00:00:00Z</LastModified><ETag>&quot;object&quot;</ETag><Size>{}</Size></Contents>",
                        bytes.len(),
                    ));
                }
                xml.push_str("</ListBucketResult>");
                xml.into_response()
            }
            Method::GET => {
                let bytes = bucket.objects.get(&key).unwrap().clone();
                (
                    [
                        ("etag", "\"object\""),
                        ("last-modified", "Sun, 27 Dec 2026 00:00:00 GMT"),
                    ],
                    bytes,
                )
                    .into_response()
            }
            Method::DELETE => {
                bucket.objects.remove(&key);
                StatusCode::NO_CONTENT.into_response()
            }
            _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        }
    }

    let bucket = Arc::new(Mutex::new(Bucket::default()));
    let app = Router::new().fallback(s3).with_state(bucket.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let repository = || Repository::S3 {
        store: AmazonS3Builder::new()
            .with_endpoint(&endpoint)
            .with_allow_http(true)
            .with_region("us-east-1")
            .with_bucket_name("bucket")
            .with_access_key_id("fixture")
            .with_secret_access_key("fixture")
            .with_retry(RetryConfig {
                max_retries: 0,
                ..Default::default()
            })
            .build()
            .unwrap(),
        prefix: ObjectPath::from("prefix"),
    };
    let manifest = example(1);
    let name = format!("{}/{DUMP}", manifest.id);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("dump");
    let bytes = vec![b'x'; 8 * 1024 * 1024 + 1];
    fs::write(&file, &bytes).await.unwrap();
    let digest = Digest {
        bytes: bytes.len() as u64,
        sha256: sha(&bytes),
    };

    assert!(
        repository()
            .upload(&manifest, &name, &file, &digest)
            .await
            .is_err()
    );
    {
        let bucket = bucket.lock().unwrap();
        assert_eq!(bucket.accepted_parts, 1);
        assert!(bucket.incomplete);
        assert_eq!(bucket.objects.len(), 1);
        assert!(
            bucket
                .objects
                .keys()
                .all(|key| key.starts_with("prefix/incomplete/"))
        );
    }
    assert!(repository().manifests().await.unwrap().is_empty());
    bucket.lock().unwrap().allow_abort = true;
    assert!(
        repository()
            .preflight(dir.path(), u64::MAX, &manifest.cluster_id)
            .await
            .unwrap_err()
            .to_string()
            .contains("insufficient backup space")
    );
    assert!(bucket.lock().unwrap().incomplete);
    repository()
        .preflight(dir.path(), digest.bytes, &manifest.cluster_id)
        .await
        .unwrap();
    assert!(!bucket.lock().unwrap().incomplete);
    assert!(bucket.lock().unwrap().objects.is_empty());
    assert!(repository().manifests().await.unwrap().is_empty());

    let published = example(2);
    let shared = published.object_key(&published.objects[0]);
    let orphan = sha(b"orphan");
    let abandoned = format!("prefix/incomplete/{}/{}", manifest.cluster_id, manifest.id);
    let published_key = format!("prefix/{}/{}", published.id, MANIFEST);
    let shared_key = format!("prefix/{shared}");
    let foreign_journal = format!(
        "prefix/incomplete/{}/{}/{}",
        example(3).id,
        manifest.id,
        DUMP
    );
    {
        let mut bucket = bucket.lock().unwrap();
        bucket.objects.extend([
            (published_key.clone(), encoded(published).into()),
            (shared_key.clone(), Bytes::from_static(b"file")),
            (format!("prefix/{name}"), Bytes::from_static(b"dump")),
            (
                format!("prefix/objects/{}/{orphan}", manifest.cluster_id),
                Bytes::from_static(b"orphan"),
            ),
            (format!("{abandoned}/{DUMP}"), Bytes::from_static(b"null")),
            (
                format!("{abandoned}/{}", manifest.objects[0].digest.sha256),
                Bytes::from_static(b"null"),
            ),
            (format!("{abandoned}/{orphan}"), Bytes::from_static(b"null")),
            (foreign_journal.clone(), Bytes::from_static(b"null")),
        ]);
    }
    repository()
        .preflight(dir.path(), digest.bytes, &manifest.cluster_id)
        .await
        .unwrap();
    assert_eq!(
        bucket
            .lock()
            .unwrap()
            .objects
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([published_key, shared_key, foreign_journal]),
    );
    server.abort();
}
