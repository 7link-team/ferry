use super::*;
use crate::{
    agents::tests::setup,
    entities::{hosts, workspaces},
};
use ferry_protocol::cluster::certificates::{
    create_authority, create_key, public_key, secret as random, sign, verify,
};
use sea_orm::PaginatorTrait;

struct Host {
    key: String,
    applicant: Applicant,
}

fn operator() -> LocalOperator {
    LocalOperator(machine_actor("test machine (local root)"))
}

#[test]
fn current_primary_overrides_the_bootstrap_role_for_database_access() {
    let folder = tempfile::tempdir().unwrap();
    let route = DatabaseRoute::new(folder.path());
    let path = folder.path().join("database-route.json");
    assert!(database_host(None, 1, "database"));
    assert!(!database_host(Some(&route), 1, "database"));
    std::fs::write(
        &path,
        br#"{"protected":false,"primary":"1","generation":"before"}"#,
    )
    .unwrap();
    assert!(database_host(Some(&route), 1, "database"));
    std::fs::write(
        &path,
        br#"{"protected":true,"primary":"2","generation":"after"}"#,
    )
    .unwrap();
    assert!(!database_host(Some(&route), 1, "database"));
    assert!(database_host(Some(&route), 2, "server"));
}

#[tokio::test]
async fn bootstrap_file_service_stays_admitted_after_database_switch() {
    let (dir, s) = setup().await;
    let (_, bootstrap) = first(&s).await;
    let invited = token(&s, 60).await;
    let joined = host("10.0.0.2");
    let now = db::now();
    let joined = decide(&s, &joined.ask(&invited, now), now)
        .await
        .unwrap()
        .unwrap();
    let route = DatabaseRoute::new(dir.path());
    let route_file = dir.path().join("database-route.json");
    for generation in [None, Some("after-switch")] {
        std::fs::write(
            &route_file,
            serde_json::to_vec(&serde_json::json!({
                "protected": true,
                "primary": joined.id,
                "generation": generation,
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(!database_host(
            Some(&route),
            bootstrap.id.parse().unwrap(),
            "database"
        ));
        assert_eq!(
            file_activation(&s.db, bootstrap.id.parse().unwrap())
                .await
                .unwrap(),
            FileActivation::Waiting
        );
        require_file_activation(&s.db, &bootstrap.id, Some(&route))
            .await
            .unwrap();
        let ordinary = require_file_activation(&s.db, &joined.id, Some(&route)).await;
        if generation.is_some() {
            ordinary.unwrap();
        } else {
            assert_eq!(ordinary.unwrap_err().0, StatusCode::CONFLICT);
        }
    }
}

fn signed(key: &str, id: &str, path: &str, payload: impl serde::Serialize) -> Json<SignedCall> {
    let mut proof = SignedCall {
        id: id.into(),
        sent_at: db::now(),
        payload: Secret(serde_json::to_string(&payload).unwrap()),
        signature: String::new(),
    };
    proof.signature = sign(key, &proof.message(path)).unwrap();
    Json(proof)
}

fn host(address: &str) -> Host {
    let key = create_key().unwrap();
    Host {
        applicant: Applicant {
            name: format!("host {address}"),
            place: Place {
                private: vec![address.parse().unwrap()],
                public: vec![],
                port: 443,
                cluster_port: 7443,
            },
            domain: None,
            public_key: public_key(&key).unwrap(),
            host_token: Secret(random().unwrap()),
        },
        key,
    }
}

impl Host {
    fn ask(&self, token: &str, clock: i64) -> SignedJoin {
        let request = serde_json::to_string(&Join {
            token: Secret(token.into()),
            replace: None,
            clock,
            node: self.applicant.clone(),
        })
        .unwrap();
        let nonce = random().unwrap();
        let signature = sign(&self.key, &SignedJoin::message(&nonce, &request)).unwrap();
        SignedJoin {
            nonce,
            request: Secret(request),
            signature,
        }
    }
}

async fn first(s: &AppState) -> (Host, Identity) {
    workspaces::Entity::delete_many().exec(&s.db).await.unwrap();
    let authority = create_authority("c-1").unwrap();
    let host = host("10.0.0.1");
    let body = Register {
        cluster_id: "c-1".into(),
        ca: authority.certificate,
        ca_key: Secret(authority.key),
        node: host.applicant.clone(),
    };
    let answer = register(State(s.clone()), operator(), Json(body.clone())).await;
    let identity = answer.unwrap().0;
    // With every start again.
    let answer = register(State(s.clone()), operator(), Json(body.clone())).await;
    assert_eq!(answer.unwrap().0, identity);
    let mut foreign = body;
    foreign.cluster_id = "c-2".into();
    let answer = register(State(s.clone()), operator(), Json(foreign)).await;
    assert_eq!(answer.unwrap_err().0, StatusCode::CONFLICT);
    (host, identity)
}

#[tokio::test]
async fn rotation_is_repeatable_and_refuses_multiple_members() {
    let (_dir, s) = setup().await;
    let (previous, own) = first(&s).await;
    let authority = create_authority("c-1").unwrap();
    let replacement = host("10.0.0.1");
    let next = certificates::issue(
        "c-1",
        &authority,
        &replacement.applicant.public_key,
        Some(&own.id),
        vec!["10.0.0.1".into()],
        certificates::NODE_DAYS,
    )
    .unwrap();
    let current = info::Entity::find_by_id(1)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let request = serde_json::json!({
        "rotation_id": "test-rotation",
        "cluster_id": "c-1",
        "member_id": own.id,
        "previous_ca": current.ca_certificate,
        "ca_certificate": authority.certificate,
        "ca_key": authority.key,
        "public_key": replacement.applicant.public_key,
        "certificate": next.certificate,
        "certificate_serial": next.serial,
        "certificate_until": next.valid_until,
        "host_token": replacement.applicant.host_token.0,
        "runner_key": random().unwrap(),
        "old_runner_key": null,
    });
    let invited = token(&s, 60).await;
    let proof = signed(&previous.key, &own.id, "/sync", ());
    authenticate_call(&s.db, "/sync", &proof.0).await.unwrap();
    for _ in 0..2 {
        let rotation = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(rotation::apply(&s, rotation).await.unwrap(), 0);
    }
    assert!(authenticate_call(&s.db, "/sync", &proof.0).await.is_err());
    let signed = signed(&replacement.key, &own.id, "/sync", ());
    authenticate_call(&s.db, "/sync", &signed.0).await.unwrap();
    let second = host("10.0.0.2");
    assert!(
        decide(&s, &second.ask(&invited, db::now()), db::now())
            .await
            .unwrap()
            .is_err()
    );
    let invited = token(&s, 60).await;
    decide(&s, &second.ask(&invited, db::now()), db::now())
        .await
        .unwrap()
        .unwrap();
    let error = rotation::apply(&s, serde_json::from_value(request).unwrap())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("multiple machines"));
}

async fn token(s: &AppState, minutes: u32) -> String {
    let body = NewToken {
        minutes,
        replace: None,
    };
    let answer = create_token(State(s.clone()), operator(), Json(body)).await;
    answer.unwrap().0.secret.0
}

async fn members(s: &AppState, key: &str, id: &str, version: i64) -> Synced {
    let body = Sync {
        telemetry: None,
        replicas: None,
        failover: None,
        backup: None,
        id: id.into(),
        paths: vec![],
        clock: None,
        clock_offset_ms: None,
        disks: Default::default(),
        version,
        ..Default::default()
    };
    sync(
        State(s.clone()),
        NodeProgram,
        signed(key, id, "/sync", body),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn signed_health_report_tracks_per_filesystem_limits_and_blocks_skewed_renewal() {
    use ferry_protocol::cluster::members::{Filesystem, Space};
    let (_dir, s) = setup().await;
    let (host, enrolled) = first(&s).await;
    let report = Sync {
        id: enrolled.id.clone(),
        paths: Vec::new(),
        clock: Some(db::now()),
        clock_offset_ms: Some(30_001),
        disks: [
            (
                Filesystem::State,
                Space {
                    available: 10,
                    total: 100,
                },
            ),
            (
                Filesystem::Docker,
                Space {
                    available: 9,
                    total: 100,
                },
            ),
            (
                Filesystem::Database,
                Space {
                    available: 0,
                    total: 0,
                },
            ),
        ]
        .into(),
        version: 0,
        ..Default::default()
    };
    let Json(Synced::Members(members)) = sync(
        State(s.clone()),
        NodeProgram,
        signed(&host.key, &enrolled.id, "/sync", &report),
    )
    .await
    .unwrap() else {
        panic!("expected membership")
    };
    let health = &members.active[0].health;
    assert_eq!(health.disks.len(), 2);
    assert!(health.disk_warning() && health.disk_blocked() && health.clock_skewed());
    let renewal = Renew {
        id: enrolled.id.clone(),
        public_key: host.applicant.public_key,
    };
    assert_eq!(
        renew(
            State(s.clone()),
            NodeProgram,
            signed(&host.key, &enrolled.id, "/renew", &renewal),
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    let recovered = Sync {
        clock_offset_ms: Some(-30_000),
        disks: [(
            Filesystem::Docker,
            Space {
                available: 10,
                total: 100,
            },
        )]
        .into(),
        ..report
    };
    let Json(Synced::Members(members)) = sync(
        State(s.clone()),
        NodeProgram,
        signed(&host.key, &enrolled.id, "/sync", &recovered),
    )
    .await
    .unwrap() else {
        panic!("expected membership")
    };
    let health = &members.active[0].health;
    assert!(health.disk_warning() && !health.disk_blocked() && !health.clock_skewed());
    renew(
        State(s),
        NodeProgram,
        signed(&host.key, &enrolled.id, "/renew", &renewal),
    )
    .await
    .unwrap();
}

#[test]
fn only_the_holder_of_the_master_key_is_a_node_program() {
    let secret = internal_secret("key");
    assert!(allowed(Some(&secret), Some(&secret)));
    assert!(!allowed(Some(&secret), Some(&internal_secret("other"))));
    assert!(!allowed(Some(&secret), None));
    assert!(!allowed(None, Some(&secret)), "no cluster, nobody");
    assert!(!allowed(None, None));
}

#[test]
fn displayed_copies_come_from_placement_until_the_database_needs_a_lease() {
    use ferry_protocol::cluster::members::{Replacement, ReplicaPlacement};
    let placement = ReplicaPlacement {
        assigned: vec!["2".into(), "3".into()],
        replacing: Some(Replacement {
            old: "3".into(),
            new: "4".into(),
        }),
    };
    let legacy = ownership::database_roles(None, &placement, &[]);
    assert_eq!(legacy.role(2), Some("copy"));
    assert_eq!(legacy.role(4), Some("copy"));
    let switching = serde_json::from_value(serde_json::json!({
        "protected": true, "requires_lease": true, "primary": null,
        "generation": null, "epoch": 2, "listed": ["1", "2", "3"]
    }))
    .unwrap();
    let roles = ownership::database_roles(Some(&switching), &placement, &[]);
    assert_eq!(roles.role(1), Some("copy"));
    assert_eq!(roles.role(4), None);
    let switched = serde_json::from_value(serde_json::json!({
        "protected": true, "requires_lease": true, "primary": "2",
        "generation": "open", "epoch": 2, "listed": ["1", "2", "3"]
    }))
    .unwrap();
    let roles = ownership::database_roles(Some(&switched), &placement, &[]);
    assert_eq!(roles.role(1), Some("copy"));
    assert_eq!(roles.role(2), Some("primary"));
}

#[tokio::test]
async fn workspace_owners_do_not_have_system_access_on_a_cluster() {
    use crate::{accounts::auth, entities::users};
    use axum::{body::Body, http::Request};
    use tower_service::Service;

    let (_dir, s) = setup().await;
    let mut app = routes().with_state(s.clone());
    let owner = auth::start_session(&s, &Id::from(1), &s.db).await.unwrap();
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .filter(users::Column::Id.eq(2))
        .exec(&s.db)
        .await
        .unwrap();
    let admin = auth::start_session(&s, &Id::from(2), &s.db).await.unwrap();
    let request = |method: &str, path: &str, token: &str| {
        Request::builder()
            .method(method)
            .uri(format!("/api/platform/{path}"))
            .header("cookie", format!("{}={token}", auth::COOKIE))
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap()
    };
    let overview = "ferry-system/overview";
    assert_eq!(
        app.call(request("GET", overview, &admin.token))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    crate::node::TEST_CLUSTER_MACHINE
        .scope((), async {
            for (method, path) in [
                ("GET", overview),
                ("GET", "ferry-system/backups"),
                ("POST", "ferry-system/backups/run"),
                ("PUT", "ferry-system/backups/target"),
                ("POST", "ferry-system/backups/recovery"),
                ("GET", "domain-certificate"),
                ("PUT", "domain-certificate"),
                ("GET", "machines"),
                ("GET", "machines/20"),
                ("POST", "machines/20/share"),
                ("POST", "machines/20/unshare"),
                ("POST", "machines/20/remove"),
                ("GET", "machines/20/unshare"),
                ("GET", "machines/20/remove"),
                ("POST", "machine-join-credentials"),
                ("GET", "machine-join-credentials/20"),
                ("GET", "workspaces/1/machine-controllers"),
            ] {
                let response = app.call(request(method, path, &owner.token)).await.unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
            }
            let response = app
                .call(request("GET", overview, &admin.token))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let response = app
                .call(request(
                    "POST",
                    "ferry-system/backups/recovery",
                    &admin.token,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let response = app
                .call(request("PUT", "domain-certificate", &admin.token))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        })
        .await;
}

#[tokio::test]
async fn a_token_takes_in_one_key_and_answers_it_again() {
    let (_dir, s) = setup().await;
    first(&s).await;
    let now = db::now();
    let secret = token(&s, 60).await;
    let new = host("10.0.0.2");
    let accepted = decide(&s, &new.ask(&secret, now), now)
        .await
        .unwrap()
        .unwrap();
    let again = decide(&s, &new.ask(&secret, now), now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(accepted, again, "a lost answer can be fetched");
    assert_eq!(active(&s.db).await.unwrap().len(), 2);

    let other = host("10.0.0.3");
    let answer = decide(&s, &other.ask(&secret, now), now).await.unwrap();
    assert_eq!(answer, Err(Refused::UsedToken));

    let late = now + JOIN_LIFETIME_MS - 1000;
    let answer = decide(&s, &new.ask(&secret, late), late).await.unwrap();
    assert_eq!(answer.unwrap(), accepted);
    let answer = decide(&s, &new.ask(&secret, late + 2000), late + 2000).await;
    assert_eq!(answer.unwrap(), Err(Refused::ExpiredToken));
}

#[tokio::test]
async fn what_is_wrong_with_a_request_is_said_and_uses_nothing_up() {
    let (_dir, s) = setup().await;
    first(&s).await;
    let now = db::now();
    let secret = token(&s, 60).await;
    let new = host("10.0.0.2");
    let refused =
        async |signed: SignedJoin, at: i64| decide(&s, &signed, at).await.unwrap().unwrap_err();

    assert_eq!(
        refused(new.ask(&random().unwrap(), now), now).await,
        Refused::UnknownToken
    );
    let late = now + 3_660_000;
    assert_eq!(
        refused(new.ask(&secret, late), late).await,
        Refused::ExpiredToken
    );
    assert_eq!(
        refused(new.ask(&secret, now + 31_000), now).await,
        Refused::Clock { ahead: 31_000 }
    );
    assert_eq!(
        refused(new.ask(&secret, now - 31_000), now).await,
        Refused::Clock { ahead: -31_000 }
    );

    // Somebody else's request, a request of another attempt, a changed one.
    let mut stolen = new.ask(&secret, now);
    stolen.signature = host("10.0.0.2").ask(&secret, now).signature;
    assert_eq!(refused(stolen, now).await, Refused::BadSignature);
    let mut replayed = new.ask(&secret, now);
    replayed.nonce = random().unwrap();
    assert_eq!(refused(replayed, now).await, Refused::BadSignature);
    let mut changed = new.ask(&secret, now);
    changed.request.0 = changed.request.0.replace("10.0.0.2", "10.0.0.9");
    assert_eq!(refused(changed, now).await, Refused::BadSignature);

    assert!(matches!(
        refused(host("10.0.0.1").ask(&secret, now), now).await,
        Refused::AddressTaken { .. }
    ));
    assert!(matches!(
        refused(host("127.0.0.1").ask(&secret, now), now).await,
        Refused::Invalid { .. }
    ));
    decide(&s, &new.ask(&secret, now), now)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_certificate_belongs_to_the_key_and_names_the_member() {
    let (_dir, s) = setup().await;
    let (host, identity) = first(&s).await;
    let body = Renew {
        id: identity.id.clone(),
        public_key: host.applicant.public_key.clone(),
    };
    let renewed = renew(
        State(s.clone()),
        NodeProgram,
        signed(&host.key, &identity.id, "/renew", &body),
    )
    .await
    .unwrap()
    .0;
    assert_ne!(renewed.serial, identity.issued.serial);
    assert!(renewed.valid_until >= identity.issued.valid_until);
    assert!(
        renew(
            State(s.clone()),
            NodeProgram,
            signed(&create_key().unwrap(), &identity.id, "/renew", &body)
        )
        .await
        .is_err()
    );
    assert!(verify(
        &host.applicant.public_key,
        b"x",
        &sign(&host.key, b"x").unwrap()
    ));
    let node = &active(&s.db).await.unwrap()[0];
    assert_eq!(node.certificate_serial, renewed.serial);
}

#[tokio::test]
async fn a_removed_member_is_told_so_and_everybody_else_hears_of_it() {
    let (_dir, s) = setup().await;
    let (seed, own) = first(&s).await;
    let now = db::now();
    let secret = token(&s, 60).await;
    let new = host("10.0.0.2");
    let joined = decide(&s, &new.ask(&secret, now), now)
        .await
        .unwrap()
        .unwrap();
    let Synced::Members(list) = members(&s, &seed.key, &own.id, 0).await else {
        panic!("a member");
    };
    assert_eq!(list.active.len(), 2);
    assert!(list.denied.is_empty());

    // The list is asked for before, and answered because of the removal.
    let waiting = {
        let (s, id) = (s.clone(), own.id.clone());
        tokio::spawn(async move { members(&s, &seed.key, &id, list.version).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    let gone = |id: &str| {
        Json(RemoveRequest {
            id: id.into(),
            confirm_lost: None,
        })
    };
    let kept = remove(State(s.clone()), operator(), gone(&own.id)).await;
    assert_eq!(kept.unwrap_err().0, StatusCode::CONFLICT, "it has the data");
    for _ in 0..2 {
        remove(State(s.clone()), operator(), gone(&joined.id))
            .await
            .unwrap();
    }
    let news = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let Synced::Members(list) = news.unwrap().unwrap() else {
        panic!("a member");
    };
    assert_eq!(list.active.len(), 1);
    assert_eq!(list.denied, [joined.issued.serial]);
    assert!(matches!(
        members(&s, &new.key, &joined.id, 0).await,
        Synced::Removed
    ));
    let answer = decide(&s, &new.ask(&secret, now), now).await.unwrap();
    assert_eq!(
        answer,
        Err(Refused::Removed),
        "its token does not bring it back"
    );
    // The address is free for another one.
    let secret = token(&s, 60).await;
    decide(&s, &host("10.0.0.2").ask(&secret, now), now)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn only_an_explicit_setup_opt_in_shares_the_first_machine() {
    let (_dir, s) = setup().await;
    hosts::Entity::delete_many().exec(&s.db).await.unwrap();
    first(&s).await;
    let now = db::now();
    let join = async |address: &str| {
        let secret = token(&s, 60).await;
        decide(&s, &host(address).ask(&secret, now), now)
            .await
            .unwrap()
            .unwrap();
    };
    join("10.0.0.2").await;
    assert_eq!(hosts::Entity::find().count(&s.db).await.unwrap(), 0);
    let user = Id::from(1);
    let workspace = async |slug: &str| {
        let body = serde_json::json!({"name": slug, "slug": slug});
        let body = serde_json::from_value(body).unwrap();
        let tx = s.db.begin().await.unwrap();
        crate::accounts::platform::lock(&tx).await.unwrap();
        crate::accounts::workspace::create_in(&s, user, body, &tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    workspace("first-one").await;
    join("10.0.0.3").await;
    assert_eq!(hosts::Entity::find().count(&s.db).await.unwrap(), 0);
    opt_in_at_setup(&s.db, user).await.unwrap();
    workspace("second-one").await;
    join("10.0.0.4").await;
    let workspace = workspaces::Entity::find()
        .filter(workspaces::Column::Slug.eq("second-one"))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let hosts = hosts::Entity::find().all(&s.db).await.unwrap();
    assert_eq!(hosts.len(), 1);
    assert!(hosts.iter().all(|host| host.workspace_id == workspace.id));
    assert!(
        active(&s.db)
            .await
            .unwrap()
            .iter()
            .all(|node| (node.host_id > 0) == (node.role == "database"))
    );
    let host = &hosts[0];
    crate::node::TEST_CLUSTER_MACHINE
        .scope((), async {
            ownership::check_host(&s.db, host.id.into(), workspace.id.into(), false)
                .await
                .unwrap();
            assert!(
                ownership::check_host(&s.db, host.id.into(), workspace.id.into(), true)
                    .await
                    .is_err()
            );
            assert!(
                ownership::check_host(&s.db, host.id.into(), 1.into(), false)
                    .await
                    .is_err()
            );
            assert!(ownership::protect_host(&s.db, host.id).await.is_err());
        })
        .await;
    let machine = active(&s.db)
        .await
        .unwrap()
        .into_iter()
        .find(|machine| machine.host_id == host.id)
        .unwrap();
    let tx = s.db.begin().await.unwrap();
    ownership::revoke_host(&s, &tx, &machine).await.unwrap();
    tx.commit().await.unwrap();
    assert!(
        hosts::Entity::find_by_id(host.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        nodes::Entity::find_by_id(machine.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .host_id,
        0
    );
}
