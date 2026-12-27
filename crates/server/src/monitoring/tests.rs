use super::*;

#[tokio::test]
async fn deployment_list_reuses_health_with_permissions_and_workspace_isolation() {
    let (_dir, s, _) = fixture("http://127.0.0.1:1/".into()).await;
    s.db.execute_unprepared("INSERT INTO workspaces(id,slug,name,owner_id,join_code,pipeline_run_number,workflow_execution_number,created_at,updated_at) VALUES(2,'other','Other',1,'',0,0,0,0); INSERT INTO deployments(id,workspace_id,name,category,manifest,preview_artifact,mode,target_kind,target_ref,workdir,description,state,revision_number,current_revision,created_at,updated_at,version) VALUES(10,1,'Own app','','','', 'docker','host',1,'/app','','idle',0,0,0,0,1),(20,2,'Other app','','','', 'docker','host',2,'/app','','idle',0,0,0,0,1)").await.unwrap();
    let mut scope = Scope {
        workspace_id: 1.into(),
        user: crate::accounts::auth::User {
            id: 1.into(),
            email: "checks@example.invalid".into(),
            name: "Checks".into(),
            is_superadmin: false,
        },
        permissions: ["deployments.read".into()].into_iter().collect(),
    };
    let Json(without) =
        crate::deployments::list(State(s.clone()), scope.clone(), Query(HashMap::new()))
            .await
            .unwrap();
    assert_eq!(without["total"], 1);
    assert_eq!(without["items"][0]["name"], "Own app");
    assert!(without["items"][0].get("health").is_none());
    assert!(
        applications(State(s.clone()), scope.clone(), Query(HashMap::new()))
            .await
            .is_err()
    );
    scope.permissions.insert("alerts.read".into());
    let Json(with) =
        crate::deployments::list(State(s.clone()), scope.clone(), Query(HashMap::new()))
            .await
            .unwrap();
    let Json(health) = applications(State(s.clone()), scope.clone(), Query(HashMap::new()))
        .await
        .unwrap();
    assert_eq!(with["total"], 1);
    for field in ["health", "healthy_instances", "expected_instances"] {
        assert_eq!(with["items"][0][field], health["items"][0][field]);
    }
    assert!(
        super::application(
            State(s.clone()),
            scope.clone(),
            Path(("1".into(), 20.into()))
        )
        .await
        .is_err()
    );
    scope.workspace_id = 2.into();
    let Json(other) = crate::deployments::list(State(s), scope, Query(HashMap::new()))
        .await
        .unwrap();
    assert_eq!(other["total"], 1);
    assert_eq!(other["items"][0]["name"], "Other app");
}

#[test]
fn swarm_managers_do_not_multiply_cluster_replicas_or_hide_conflicts() {
    let sample = |name: &str, expected, healthy, unknown| runtime::Service {
        name: name.into(),
        expected,
        healthy,
        observed: expected,
        unknown,
    };
    let merged = runtime::cluster_services(vec![
        sample("web", 3, 3, 0),
        sample("web", 3, 2, 0),
        sample("db", 1, 1, 0),
        sample("db", 1, 0, 1),
    ]);
    assert_eq!(
        merged.iter().map(|service| service.expected).sum::<u32>(),
        4
    );
    let web = merged.iter().find(|service| service.name == "web").unwrap();
    assert_eq!((web.expected, web.healthy, web.unknown), (3, 2, 0));
    let db = merged.iter().find(|service| service.name == "db").unwrap();
    assert_eq!((db.expected, db.healthy, db.unknown), (1, 0, 1));
}

#[test]
fn independent_swarm_clusters_keep_their_own_replica_demand() {
    let mut first = row();
    first.kind = "runtime".into();
    first.role = "service".into();
    first.host_id = 10;
    let result = CheckResult {
        confirmed: "up".into(),
        observation: Observation {
            outcome: "up".into(),
            runtime_scope: "swarm:first".into(),
            services: vec![runtime::Service {
                name: "web".into(),
                expected: 3,
                healthy: 3,
                observed: 3,
                unknown: 0,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    first.result = serde_json::to_string(&result).unwrap();
    let mut second = first.clone();
    second.id = 2;
    second.host_id = 20;
    assert_eq!(runtime::aggregate(&[&first, &second], 1001).expected, 3);
    let mut other = result;
    other.observation.runtime_scope = "swarm:second".into();
    second.result = serde_json::to_string(&other).unwrap();
    assert_eq!(runtime::aggregate(&[&first, &second], 1001).expected, 6);
}

async fn fixture(address: String) -> (tempfile::TempDir, AppState, checks::Model) {
    use sea_orm::{Database, IntoActiveModel};
    use sea_orm_migration::MigratorTrait;
    use std::sync::Arc;
    let directory = tempfile::tempdir().unwrap();
    let db = Database::connect(format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("checks.sqlite").display()
    ))
    .await
    .unwrap();
    crate::migration::Migrator::up(&db, None).await.unwrap();
    db.execute_unprepared("INSERT INTO users (id,email,name,password_hash,is_superadmin,active,version,created_at,updated_at) VALUES (1,'checks@example.invalid','Checks','unused',1,1,1,0,0); INSERT INTO workspaces(id,slug,name,owner_id,join_code,pipeline_run_number,workflow_execution_number,created_at,updated_at) VALUES(1,'checks','Checks',1,'',0,0,0,0)").await.unwrap();
    let state = Arc::new(crate::state::State {
        ids: Arc::new(crate::snowflake::Generator::new(1, std::time::Instant::now()).unwrap()),
        db,
        data_dir: directory.path().into(),
        instance_id: "checks-test".into(),
        server_mode: true,
        secure_cookie: false,
        bind: "127.0.0.1:0".parse().unwrap(),
        vault: crate::vault::Vault::open(directory.path(), true).unwrap(),
        cluster: None,
        conversation_changed: Default::default(),
        host_monitor: Default::default(),
        geoip: Default::default(),
        scheduler: Default::default(),
        monitor: Default::default(),
    });
    let mut check = row();
    check.deployment_id = 0;
    check.checked_at = 0;
    check.settings = serde_json::to_string(&Settings {
        address,
        ..Default::default()
    })
    .unwrap();
    checks::Entity::insert(check.clone().into_active_model())
        .exec(&state.db)
        .await
        .unwrap();
    (directory, state, check)
}

#[tokio::test]
async fn competing_collectors_take_one_sample_and_revoked_actor_cannot_probe() {
    use axum::{Router, routing::get};
    use sea_orm::PaginatorTrait;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(
        axum::serve(
            listener,
            Router::new().route(
                "/",
                get(move || {
                    let count = count.clone();
                    async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        "ok"
                    }
                }),
            ),
        )
        .into_future(),
    );
    let (_directory, state, check) = fixture(format!("http://{address}/")).await;
    let client = reqwest::Client::new();
    let results =
        futures::future::join_all((0..4).map(|_| collect_one(&state, &client, check.clone())))
            .await;
    assert!(results.into_iter().all(|result| result.is_ok()));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        observations::Entity::find().count(&state.db).await.unwrap(),
        1
    );
    state
        .db
        .execute_unprepared(
            "UPDATE users SET active=0 WHERE id=1; UPDATE health_checks SET due_at=0 WHERE id=1",
        )
        .await
        .unwrap();
    let revoked = checks::Entity::find_by_id(1)
        .one(&state.db)
        .await
        .unwrap()
        .unwrap();
    collect_one(&state, &client, revoked).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let result = checks::Entity::find_by_id(1)
        .one(&state.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(super::state(&result, db::now()), "unknown");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn editing_while_probe_is_in_flight_rejects_its_late_result_and_history() {
    use axum::{Router, routing::get};
    use sea_orm::PaginatorTrait;
    use std::sync::Arc;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let a = started.clone();
    let b = release.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(
        axum::serve(
            listener,
            Router::new().route(
                "/",
                get(move || {
                    let a = a.clone();
                    let b = b.clone();
                    async move {
                        a.notify_one();
                        b.notified().await;
                        "ok"
                    }
                }),
            ),
        )
        .into_future(),
    );
    let (_directory, state, check) = fixture(format!("http://{address}/")).await;
    let copy = state.clone();
    let worker =
        tokio::spawn(async move { collect_one(&copy, &reqwest::Client::new(), check).await });
    tokio::time::timeout(Duration::from_secs(10), started.notified())
        .await
        .unwrap();
    state.db.execute_unprepared("UPDATE health_checks SET version=2,enabled=0,result='{}',checked_at=0,due_at=0 WHERE id=1").await.unwrap();
    release.notify_one();
    worker.await.unwrap().unwrap();
    let stored = checks::Entity::find_by_id(1)
        .one(&state.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.version, 2);
    assert_eq!(stored.checked_at, 0);
    assert_eq!(stored.result, "{}");
    assert_eq!(
        observations::Entity::find().count(&state.db).await.unwrap(),
        0
    );
    server.abort();
    let _ = server.await;
}

fn row() -> checks::Model {
    checks::Model {
        id: 1,
        workspace_id: 1,
        name: "test".into(),
        description: String::new(),
        kind: "http".into(),
        role: "entry".into(),
        deployment_id: 1,
        host_id: 0,
        service_name: String::new(),
        settings: serde_json::to_string(&Settings::default()).unwrap(),
        enabled: 1,
        run_as: 1,
        result: "{}".into(),
        version: 1,
        created_at: 0,
        created_by: 1,
        updated_at: 0,
        updated_by: 1,
        checked_at: 1000,
        checked_by: 0,
        due_at: 0,
        due_by: 0,
    }
}
fn observed(outcome: &str) -> Observation {
    Observation {
        outcome: outcome.into(),
        ..Default::default()
    }
}

#[test]
fn confirmed_failure_requires_full_recovery_and_unknown_is_not_recovery() {
    let settings = Settings::default();
    let mut result = CheckResult::default();
    result = transition(&result, observed("up"), &settings);
    assert_eq!(result.confirmed, "up");
    for index in 1..=3 {
        result = transition(&result, observed("down"), &settings);
        assert_eq!(result.confirmed, if index == 3 { "down" } else { "up" });
    }
    result = transition(&result, observed("up"), &settings);
    assert_eq!(result.confirmed, "down");
    result = transition(&result, observed("unknown"), &settings);
    assert_eq!(result.confirmed, "down");
    assert_eq!(result.successes, 0);
    // Unknown breaks continuity and cannot itself produce an alert recovery.
    let mut check = row();
    check.result = serde_json::to_string(&result).unwrap();
    assert_eq!(state(&check, 1001), "unknown");
    result = transition(&result, observed("up"), &settings);
    assert_eq!(result.confirmed, "down");
    result = transition(&result, observed("up"), &settings);
    assert_eq!(result.confirmed, "up");
}
#[test]
fn paused_stale_and_unobserved_never_claim_health() {
    let mut check = row();
    check.result = serde_json::to_string(&transition(
        &CheckResult::default(),
        observed("up"),
        &Settings::default(),
    ))
    .unwrap();
    assert_eq!(state(&check, 1001), "up");
    assert_eq!(state(&check, 91001), "stale");
    check.enabled = 0;
    assert_eq!(state(&check, 1001), "paused");
    check.enabled = 1;
    check.checked_at = 0;
    assert_eq!(state(&check, 1001), "unknown");
}
#[test]
fn validates_numeric_bounds_and_addresses_without_command_or_url_credentials() {
    let mut settings = Settings::default();
    settings.address = "https://example.invalid/health".into();
    assert!(settings.validate("http").is_ok());
    for address in [
        "file:///etc/passwd",
        "https://user:secret@example.invalid/",
        "https://example.invalid/#x",
    ] {
        settings.address = address.into();
        assert!(settings.validate("http").is_err());
    }
    for address in ["localhost:1234", "[::1]:1234"] {
        settings.address = address.into();
        assert!(settings.validate("tcp").is_ok());
    }
    for address in [
        "localhost:0",
        "localhost",
        "host:1234/path",
        "host:1234?x=1",
        "user:pass@host:1",
    ] {
        settings.address = address.into();
        assert!(settings.validate("tcp").is_err());
    }
    settings.address = "localhost:1234".into();
    settings.interval_seconds = 0;
    assert!(settings.validate("tcp").is_err());
    settings.interval_seconds = 30;
    settings.stale_seconds = 34;
    assert!(settings.validate("tcp").is_err());
}
#[tokio::test]
async fn real_http_and_tcp_success_failure_body_and_timeout() {
    use axum::{Router, routing::get};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route("/ok", get(|| async { "healthy" }))
                .route(
                    "/slow",
                    get(|| async {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        "late"
                    }),
                )
                .route(
                    "/redirect",
                    get(|| async { axum::response::Redirect::temporary("/ok") }),
                ),
        )
        .into_future(),
    );
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut settings = Settings {
        address: format!("http://{address}/ok"),
        body_contains: "healthy".into(),
        ..Default::default()
    };
    assert_eq!(
        network_probe(&client, "http", &settings).await.outcome,
        "up"
    );
    settings.body_contains = "missing".into();
    assert_eq!(
        network_probe(&client, "http", &settings).await.reason,
        "monitoring.bodyMismatch"
    );
    settings.body_contains.clear();
    settings.address = format!("http://{address}/redirect");
    assert_eq!(
        network_probe(&client, "http", &settings).await.reason,
        "monitoring.statusMismatch"
    );
    settings.address = format!("http://{address}/slow");
    settings.timeout_seconds = 1;
    assert_eq!(
        network_probe(&client, "http", &settings).await.reason,
        "monitoring.timeout"
    );
    settings.address = address.to_string();
    assert_eq!(network_probe(&client, "tcp", &settings).await.outcome, "up");
    server.abort();
    let _ = server.await;
    assert_eq!(
        network_probe(&client, "tcp", &settings).await.outcome,
        "down"
    );
}
#[test]
fn runtime_parsing_distinguishes_process_container_health_and_unavailable_evidence() {
    let native = runtime::parse(
        "native",
        "web",
        "node1",
        "LoadState=loaded\nActiveState=active\nSubState=running\nMainPID=42\n",
    )
    .unwrap();
    assert_eq!(native[0].state, "up");
    assert_eq!(native[0].evidence, "process");
    assert!(runtime::parse("native", "web", "node1", "").is_err());
    let containers = runtime::parse(
        "docker",
        "web",
        "node1",
        r#"{"ID":"abc","State":"running","Status":"Up 1 minute (unhealthy)"}"#,
    )
    .unwrap();
    assert_eq!(containers[0].state, "down");
    let tasks = runtime::parse(
        "stack",
        "web",
        "manager",
        r#"{"ID":"task1","Node":"worker2","CurrentState":"Running 2 minutes ago"}"#,
    )
    .unwrap();
    assert_eq!(tasks[0].node, "worker2");
    assert_eq!(tasks[0].evidence, "task");
}
#[test]
fn application_entry_success_cannot_hide_a_service_failure_or_stale_observer() {
    let mut entry = row();
    entry.result = serde_json::to_string(&transition(
        &CheckResult::default(),
        observed("up"),
        &Settings::default(),
    ))
    .unwrap();
    let mut runtime = row();
    runtime.id = 2;
    runtime.kind = "runtime".into();
    runtime.role = "service".into();
    runtime.host_id = 3;
    let mut observation = observed("down");
    observation.services = vec![
        runtime::Service {
            name: "web".into(),
            expected: 3,
            healthy: 2,
            observed: 3,
            unknown: 0,
        },
        runtime::Service {
            name: "db".into(),
            expected: 1,
            healthy: 1,
            observed: 1,
            unknown: 0,
        },
    ];
    runtime.result = serde_json::to_string(&CheckResult {
        confirmed: "down".into(),
        failures: 3,
        observation,
        ..Default::default()
    })
    .unwrap();
    let summary = runtime::aggregate(&[&entry, &runtime], 1001);
    assert_eq!(summary.state, "degraded");
    assert_eq!(summary.healthy, 3);
    assert_eq!(summary.expected, 4);
    runtime.checked_at = 1;
    assert_eq!(
        runtime::aggregate(&[&entry, &runtime], 91000).state,
        "unknown"
    );
    assert_eq!(runtime::aggregate(&[&entry], 1001).state, "unknown");
}

// ---------------------------------------------------------------- blueprint deployments

fn application(services: &[(&str, u32)]) -> String {
    let services: Vec<Value> = services
        .iter()
        .map(|(name, replicas)| json!({"name": name, "image": "nats:2", "replicas": replicas}))
        .collect();
    json!({"apiVersion": "ferry/v2", "kind": "Application",
           "metadata": {"name": "nats"}, "services": services})
    .to_string()
}

/// Workspace 1 hosts `base`..`base+4` (`base+4` is in no deployment) and, in workspace 2,
/// host `base+9`. Blueprint deployment `base` (docker) runs `nats-0` on `base` and `nats-1`
/// on `base+1`; deployment `base+1` (stack, managed by `base+2`) pins `nats-0`/`nats-1` to
/// `base`/`base+1` and replicates the stateless `gateway`; deployment `base+3` has never
/// been deployed.
async fn blueprint_fixture(base: i64) -> (tempfile::TempDir, AppState) {
    use crate::entities::{deployment_revisions as revisions, deployment_target_states, hosts};
    use sea_orm::IntoActiveModel;
    let (dir, s) = crate::platform_tools::tests::setup().await;
    for (id, workspace) in (0..5).map(|i| (base + i, 1)).chain([(base + 9, 2)]) {
        crate::hosts::fake::register(id);
        hosts::Entity::insert(hosts::ActiveModel {
            id: Set(id),
            workspace_id: Set(workspace),
            name: Set(format!("Host {id}")),
            address: Set("192.0.2.1".into()),
            port: Set(22),
            username: Set("test".into()),
            connection: Set("fake".into()),
            state: Set("online".into()),
            group_id: Set(0),
            description: Set(String::new()),
            host_key: Set(String::new()),
            runner_key_hash: Set(String::new()),
            terminal_fence: Set(0),
            enroll_token: Set(String::new()),
            enroll_token_hash: Set(String::new()),
            seen_at: Set(0),
            created_at: Set(0),
            updated_at: Set(0),
            version: Set(1),
            os: Set("linux".into()),
            arch: Set(String::new()),
            agent_version: Set(String::new()),
            metrics: Set(String::new()),
            credential_id: Set(0),
            ..Default::default()
        })
        .exec(&s.db)
        .await
        .unwrap();
    }
    let bound = |hosts: &[i64]| -> Vec<Value> {
        hosts
            .iter()
            .map(|h| json!({"hostId": h.to_string(), "address": "10.0.0.1"}))
            .collect()
    };
    let docker = json!({"driver": "docker", "roles": {"nats": bound(&[base, base + 1])}});
    let stack = json!({"driver": "stack", "manager": (base + 2).to_string(),
                       "roles": {"nats": bound(&[base, base + 1]),
                                 "gateway": bound(&[base, base + 1])}});
    let rendered = |targets: Vec<(i64, String)>| {
        json!({"targets": targets.into_iter().map(|(host, manifest)|
            json!({"host_id": host.to_string(), "manifest": manifest, "files": []}))
            .collect::<Vec<_>>()})
        .to_string()
    };
    let deployments = [
        (
            base,
            "docker",
            docker,
            rendered(vec![
                (base, application(&[("nats-0", 1)])),
                (base + 1, application(&[("nats-1", 1)])),
            ]),
            vec![base, base + 1],
        ),
        (
            base + 1,
            "stack",
            stack,
            rendered(vec![(
                base + 2,
                application(&[("nats-0", 1), ("nats-1", 1), ("gateway", 2)]),
            )]),
            vec![base + 2],
        ),
    ];
    for (id, mode, binding, rendered, targets) in deployments {
        let revision = id + 100;
        deployments::Entity::insert(
            deployments::Model {
                id,
                workspace_id: 1,
                name: format!("bp-{id}"),
                category: String::new(),
                manifest: "{\"kind\":\"Blueprint\"}".into(),
                preview_artifact: String::new(),
                mode: mode.into(),
                target_kind: "blueprint".into(),
                target_ref: 0,
                workdir: "/srv".into(),
                description: String::new(),
                state: "succeeded".into(),
                revision_number: 1,
                current_revision: revision,
                created_at: 0,
                updated_at: 0,
                version: 1,
                blueprint_binding: Some(binding.to_string()),
                deploy_spec: None,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        revisions::Entity::insert(
            revisions::Model {
                node: 0,
                node_boot: String::new(),
                id: revision,
                workspace_id: 1,
                deployment_id: id,
                number: 1,
                action: "deploy".into(),
                source_revision: 0,
                manifest: "{\"kind\":\"Blueprint\"}".into(),
                rendered,
                artifact: String::new(),
                variable_snapshot: None,
                expected_hash: String::new(),
                state: "succeeded".into(),
                output: String::new(),
                api_token_origin: 0,
                triggered_by: 1,
                started_at: 0,
                finished_at: 0,
                created_at: 0,
                updated_at: 0,
                version: 1,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        for (index, host) in (0..).zip(targets) {
            deployment_target_states::Entity::insert(deployment_target_states::ActiveModel {
                id: Set(revision * 10 + index),
                workspace_id: Set(1),
                deployment_id: Set(id),
                host_id: Set(host),
                current_revision: Set(revision),
            })
            .exec(&s.db)
            .await
            .unwrap();
        }
    }
    let mut never = deployments::Entity::find_by_id(base)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    never.id = base + 3;
    never.current_revision = 0;
    never.state = "draft".into();
    deployments::Entity::insert(never.into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    (dir, s)
}

fn admin() -> Scope {
    crate::agents::tests::admin(1)
}

async fn create_check(s: &AppState, body: Value) -> Result<(StatusCode, Json<Value>)> {
    create(
        State(s.clone()),
        admin(),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
}

fn runtime_body(deployment: i64, host: i64) -> Value {
    json!({"name": "runtime", "kind": "runtime", "role": "service",
           "deployment_id": deployment.to_string(), "host_id": host.to_string()})
}

fn service_body(deployment: i64, service: &str) -> Value {
    json!({"name": "svc", "kind": "http", "role": "service", "address": "http://example.invalid/",
           "deployment_id": deployment.to_string(), "service_name": service})
}

fn error_key(error: ApiError) -> String {
    error.2.map(|m| m.key).unwrap_or(error.1)
}

async fn health_of(s: &AppState, deployment: i64) -> Value {
    let Json(value) = applications(
        State(s.clone()),
        admin(),
        Query(HashMap::from([(
            "id".into(),
            Id::from(deployment).to_string(),
        )])),
    )
    .await
    .unwrap();
    value["items"][0].clone()
}

fn placed(item: &Value) -> Vec<(String, String, String)> {
    item["placement"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["name"].as_str().unwrap().to_owned(),
                entry["host_name"].as_str().unwrap().to_owned(),
                entry["state"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn blueprint_application_lists_instances_per_host() {
    let base = 7100;
    let (_dir, s) = blueprint_fixture(base).await;
    // One collector on the first docker host, observing its own instance as healthy.
    let mut check = row();
    check.id = 9;
    check.kind = "runtime".into();
    check.role = "service".into();
    check.deployment_id = base;
    check.host_id = base;
    check.checked_at = db::now();
    let mut observation = observed("up");
    observation.revision_id = Id::from(base + 100).to_string();
    observation.services = vec![runtime::Service {
        name: "nats-0".into(),
        expected: 1,
        healthy: 1,
        observed: 1,
        unknown: 0,
    }];
    check.result = serde_json::to_string(&CheckResult {
        confirmed: "up".into(),
        observation,
        ..Default::default()
    })
    .unwrap();
    {
        use sea_orm::IntoActiveModel;
        checks::Entity::insert(check.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
    }
    let docker = health_of(&s, base).await;
    assert_eq!(
        placed(&docker),
        [
            ("nats-0".into(), format!("Host {base}"), "up".into()),
            (
                "nats-1".into(),
                format!("Host {}", base + 1),
                "unknown".into()
            ),
        ]
    );
    assert_eq!(docker["expected_instances"], 2);
    assert_eq!(docker["healthy_instances"], 1);
    // The second host has no collector: a coverage gap, never a claim of health.
    assert_eq!(docker["unmonitored_hosts"], 1);
    assert_eq!(docker["health"], "unknown");

    // A stack runs on its manager; stable instances report their pinned hosts, the
    // stateless role one entry on the manager.
    let stack = health_of(&s, base + 1).await;
    assert_eq!(
        placed(&stack),
        [
            ("nats-0".into(), format!("Host {base}"), "unknown".into()),
            (
                "nats-1".into(),
                format!("Host {}", base + 1),
                "unknown".into()
            ),
            (
                "gateway".into(),
                format!("Host {}", base + 2),
                "unknown".into()
            ),
        ]
    );
    assert_eq!(stack["expected_instances"], 4);
    assert_eq!(stack["unmonitored_hosts"], 1);

    // Never deployed: nothing to list, and not an error.
    let never = health_of(&s, base + 3).await;
    assert_eq!(never["placement"], json!([]));
    assert_eq!(never["health"], "unknown");
}

#[tokio::test]
async fn runtime_check_allowed_for_blueprint_target_host() {
    let base = 7200;
    let (_dir, s) = blueprint_fixture(base).await;
    for host in [base, base + 1] {
        create_check(&s, runtime_body(base, host)).await.unwrap();
    }
    // A workspace host the current revision does not deploy to.
    let error = create_check(&s, runtime_body(base, base + 4))
        .await
        .unwrap_err();
    assert_eq!(error_key(error), "monitoring.bindingInvalid");
    // Another workspace's host stays invisible.
    assert!(
        create_check(&s, runtime_body(base, base + 9))
            .await
            .is_err()
    );
    // A stack: only its manager target; pinned worker hosts have no target state to observe.
    create_check(&s, runtime_body(base + 1, base + 2))
        .await
        .unwrap();
    for host in [base, base + 1, base + 4] {
        let error = create_check(&s, runtime_body(base + 1, host))
            .await
            .unwrap_err();
        assert_eq!(error_key(error), "monitoring.bindingInvalid");
    }
    // Never deployed: no targets yet.
    let error = create_check(&s, runtime_body(base + 3, base))
        .await
        .unwrap_err();
    assert_eq!(error_key(error), "monitoring.bindingInvalid");
}

#[tokio::test]
async fn service_check_validates_against_compiled_manifests() {
    let base = 7300;
    let (_dir, s) = blueprint_fixture(base).await;
    for (deployment, service) in [(base, "nats-0"), (base, "nats-1"), (base + 1, "gateway")] {
        create_check(&s, service_body(deployment, service))
            .await
            .unwrap();
    }
    // The role name and an instance the revision does not deploy are not services.
    for (deployment, service) in [(base, "nats"), (base, "nats-2"), (base + 3, "nats-0")] {
        let error = create_check(&s, service_body(deployment, service))
            .await
            .unwrap_err();
        assert_eq!(error_key(error), "monitoring.bindingInvalid", "{service}");
    }
}

#[tokio::test]
async fn runtime_probe_reads_blueprint_target_manifest() {
    let base = 7400;
    let (_dir, s) = blueprint_fixture(base).await;
    crate::hosts::fake::get(base + 1).respond(
        "docker container ls",
        "{\"ID\":\"c1\",\"State\":\"running\",\"Status\":\"Up 1 minute\"}\n",
    );
    let mut check = row();
    check.kind = "runtime".into();
    check.role = "service".into();
    check.deployment_id = base;
    check.host_id = base + 1;
    let observation = runtime::probe(&s, &admin(), &check, &Settings::default())
        .await
        .unwrap();
    assert_eq!(observation.outcome, "up", "{observation:?}");
    assert_eq!(observation.revision_id, Id::from(base + 100).to_string());
    let names: Vec<_> = observation
        .services
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["nats-1"]);
}

async fn more_checks(state: &AppState, check: &checks::Model, count: i64) {
    use sea_orm::IntoActiveModel;
    for id in 2..=count {
        let mut row = check.clone();
        row.id = id;
        row.name = format!("check-{id}");
        checks::Entity::insert(row.into_active_model())
            .exec(&state.db)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn health_checks_are_split_between_shards() {
    let (_directory, state, check) = fixture("tcp://127.0.0.1:1".into()).await;
    more_checks(&state, &check, 8).await;
    let (one, two) = crate::scheduler::handle::tests::pair("health.checks");
    let ids = |rows: Vec<checks::Model>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
    let first = ids(due_checks(&state, &one).await.unwrap());
    let second = ids(due_checks(&state, &two).await.unwrap());
    assert!(
        !first.is_empty() && !second.is_empty(),
        "{first:?} {second:?}"
    );
    let mut all = [first, second].concat();
    all.sort_unstable();
    assert_eq!(all, (1..=8).collect::<Vec<_>>());
}

#[tokio::test]
async fn inactive_handle_processes_everything() {
    let (_directory, state, check) = fixture("tcp://127.0.0.1:1".into()).await;
    more_checks(&state, &check, 5).await;
    let rows = due_checks(&state, &Default::default()).await.unwrap();
    assert_eq!(rows.len(), 5);
}

#[tokio::test]
async fn overlapping_shards_still_claim_once() {
    use sea_orm::PaginatorTrait;
    let (_directory, state, _check) = fixture("tcp://127.0.0.1:1".into()).await;
    // A hand-over moment: both nodes believe they own the same check.
    let (one, two) = (
        crate::scheduler::Handle::new(1, "a".into()),
        crate::scheduler::Handle::new(2, "b".into()),
    );
    for handle in [&one, &two] {
        handle.set_active(true);
        handle.set_assignment("health.checks", 1, vec![handle.worker_id()]);
    }
    let client = reqwest::Client::new();
    let rows = futures::future::join(due_checks(&state, &one), due_checks(&state, &two)).await;
    let (first, second) = (rows.0.unwrap(), rows.1.unwrap());
    assert_eq!((first.len(), second.len()), (1, 1));
    let results = futures::future::join(
        collect_one(&state, &client, first[0].clone()),
        collect_one(&state, &client, second[0].clone()),
    )
    .await;
    assert!(results.0.is_ok() && results.1.is_ok());
    assert_eq!(
        observations::Entity::find().count(&state.db).await.unwrap(),
        1
    );
}

// ------------------------------------------------------------ certificates

/// The monitor's egress in tests: no redirects, like the scheduler's client.
static EGRESS: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
});
const TEST_CA: &[u8] = include_bytes!("fixtures/ca.der");
const TEST_LEAF: &[u8] = include_bytes!("fixtures/leaf.der");

/// A local TLS service with a certificate for localhost/127.0.0.1 issued by
/// the test root; it answers any HTTP request with 200 "ok".
async fn tls_service() -> u16 {
    serve_tls(&[TEST_LEAF], include_bytes!("fixtures/leaf.key.der"), &[]).await
}
/// A TLS service sending `chain` (stapling `ocsp` when not empty) that
/// answers any HTTP request with 200 "ok".
async fn serve_tls(chain: &[&[u8]], key: &[u8], ocsp: &[u8]) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::rustls::{
        self,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    };
    let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert_with_ocsp(
        chain
            .iter()
            .map(|der| CertificateDer::from(der.to_vec()))
            .collect(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec())),
        ocsp.to_vec(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match tls.read(&mut byte).await {
                        Ok(1) => head.push(byte[0]),
                        _ => return,
                    }
                }
                let _ = tls
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
                let _ = tls.shutdown().await;
            });
        }
    });
    port
}
fn test_roots() -> tokio_rustls::rustls::RootCertStore {
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots
        .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
            TEST_CA.to_vec(),
        ))
        .unwrap();
    roots
}
fn tls_settings(port: u16) -> Settings {
    Settings {
        address: format!("127.0.0.1:{port}"),
        tls: true,
        server_name: "localhost".into(),
        revocation: "off".into(),
        ..Default::default()
    }
}
async fn tls_probe(
    settings: &Settings,
    roots: &tokio_rustls::rustls::RootCertStore,
    now: i64,
) -> Observation {
    certificate::observe(observed("up"), "tcp", settings, None, roots, &EGRESS, now).await
}

#[test]
fn parses_names_and_both_x509_time_forms() {
    let certificate = certificate::parse(TEST_LEAF).unwrap();
    assert_eq!(certificate.subject, "CN=localhost");
    assert_eq!(certificate.issuer, "CN=Ferry Test Root, O=Ferry Tests");
    assert_eq!(certificate.names, ["localhost", "127.0.0.1"]);
    // notBefore is a UTCTime, notAfter (after 2049) a GeneralizedTime.
    let year = |ms: i64| {
        use chrono::Datelike;
        chrono::DateTime::from_timestamp_millis(ms).unwrap().year()
    };
    assert!(year(certificate.not_before) >= 2026);
    assert!(year(certificate.not_after) >= 2100);
    assert!(certificate::parse(&TEST_LEAF[..100]).is_none());
    assert!(certificate::parse(b"not a certificate").is_none());
}

#[tokio::test]
async fn certificate_states_by_time_name_and_trust() {
    let port = tls_service().await;
    let roots = test_roots();
    let public = &*certificate::PUBLIC_ROOTS;
    let facts = certificate::parse(TEST_LEAF).unwrap();
    let day = 86_400_000;
    let settings = tls_settings(port);

    let valid = tls_probe(&settings, &roots, db::now()).await;
    assert_eq!((valid.outcome.as_str(), valid.reason.as_str()), ("up", ""));
    let certificate = valid.certificate.unwrap();
    assert_eq!(certificate.state, "valid");
    assert!(certificate.trusted && certificate.name_matches);
    assert!(certificate.days_left > 30);

    let soon = tls_probe(&settings, &roots, facts.not_after - 20 * day).await;
    assert_eq!(soon.outcome, "up");
    assert_eq!(soon.reason, "monitoring.certificateWarning");
    let certificate = soon.certificate.unwrap();
    assert_eq!(
        (certificate.state.as_str(), certificate.days_left),
        ("warning", 20)
    );

    let critical = tls_probe(&settings, &roots, facts.not_after - 3 * day).await;
    assert_eq!(critical.outcome, "down");
    assert_eq!(critical.reason, "monitoring.certificateExpiring");

    let expired = tls_probe(&settings, &roots, facts.not_after + day).await;
    assert_eq!(expired.reason, "monitoring.certificateExpired");
    assert_eq!(expired.certificate.unwrap().state, "expired");
    let early = tls_probe(&settings, &roots, facts.not_before - day).await;
    assert_eq!(early.reason, "monitoring.certificateNotYetValid");

    let mut other = settings.clone();
    other.server_name = "other.example".into();
    let mismatch = tls_probe(&other, &roots, db::now()).await;
    assert_eq!(mismatch.reason, "monitoring.certificateMismatch");
    assert!(mismatch.certificate.unwrap().trusted);

    let untrusted = tls_probe(&settings, public, db::now()).await;
    assert_eq!(untrusted.reason, "monitoring.certificateUntrusted");
    // Verification off: an internal issuer (or name) passes, expiry is still judged.
    let mut internal = settings.clone();
    internal.certificate_verify = false;
    let accepted = tls_probe(&internal, public, db::now()).await;
    assert_eq!(accepted.outcome, "up");
    let certificate = accepted.certificate.unwrap();
    assert_eq!(certificate.state, "valid");
    assert!(!certificate.trusted);
    internal.server_name = "other.example".into();
    assert_eq!(tls_probe(&internal, public, db::now()).await.outcome, "up");
    let lapsed = tls_probe(&internal, public, facts.not_after + day).await;
    assert_eq!(lapsed.reason, "monitoring.certificateExpired");

    // Thresholds are configurable; zero turns the windows off.
    let mut quiet = settings.clone();
    quiet.certificate_warning_days = 0;
    quiet.certificate_critical_days = 0;
    let late = tls_probe(&quiet, &roots, facts.not_after - 3 * day).await;
    assert_eq!((late.outcome.as_str(), late.reason.as_str()), ("up", ""));

    // Plain TCP checks and http:// checks read no certificate.
    let mut plain = settings.clone();
    plain.tls = false;
    assert!(
        tls_probe(&plain, &roots, db::now())
            .await
            .certificate
            .is_none()
    );
    let http = Settings {
        address: format!("http://127.0.0.1:{port}/"),
        ..Default::default()
    };
    let observation = certificate::observe(
        observed("up"),
        "http",
        &http,
        None,
        &roots,
        &EGRESS,
        db::now(),
    )
    .await;
    assert!(observation.certificate.is_none());
}

#[tokio::test]
async fn a_passing_certificate_is_reused_for_an_hour_and_failures_are_reread() {
    let port = tls_service().await;
    let roots = test_roots();
    let now = db::now();
    let settings = tls_settings(port);
    let first = tls_probe(&settings, &roots, now).await.certificate.unwrap();
    assert_eq!(first.read_at, now);
    // Nothing listens here: a reused certificate needs no handshake.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let gone = tls_settings(closed);
    let later = now + certificate::REUSE_MS - 1000;
    let reused = certificate::observe(
        observed("up"),
        "tcp",
        &gone,
        Some(first.clone()),
        &roots,
        &EGRESS,
        later,
    )
    .await;
    assert_eq!(reused.outcome, "up");
    let certificate = reused.certificate.unwrap();
    assert_eq!(certificate.read_at, now);
    // Days left are judged again at every probe.
    assert_eq!(
        certificate.days_left,
        (first.not_after - later).div_euclid(86_400_000)
    );
    // After an hour it is read again; the closed port now fails the check.
    let stale = certificate::observe(
        observed("up"),
        "tcp",
        &gone,
        Some(first.clone()),
        &roots,
        &EGRESS,
        now + certificate::REUSE_MS + 1000,
    )
    .await;
    assert_eq!(stale.outcome, "down");
    assert_eq!(stale.reason, "monitoring.connectionFailed");
    // The last certificate stays visible while it cannot be read.
    assert_eq!(stale.certificate.unwrap().read_at, now);
    // A failing certificate is never reused.
    let mut failing = first.clone();
    failing.state = "untrusted".into();
    let reread = certificate::observe(
        observed("up"),
        "tcp",
        &settings,
        Some(failing),
        &roots,
        &EGRESS,
        later,
    )
    .await;
    assert_eq!(reread.certificate.unwrap().read_at, later);
    // A check that is already down keeps its own reason and reads nothing.
    let down = certificate::observe(
        Observation {
            outcome: "down".into(),
            reason: "monitoring.timeout".into(),
            ..Default::default()
        },
        "tcp",
        &gone,
        Some(first),
        &roots,
        &EGRESS,
        later,
    )
    .await;
    assert_eq!(down.reason, "monitoring.timeout");
    assert_eq!(down.certificate.unwrap().read_at, now);
}

#[tokio::test]
async fn https_check_names_the_certificate_problem_or_tracks_an_internal_one() {
    let port = tls_service().await;
    let public = &*certificate::PUBLIC_ROOTS;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut settings = Settings {
        address: format!("https://localhost:{port}/"),
        revocation: "off".into(),
        ..Default::default()
    };
    assert!(settings.validate("http").is_ok());
    let failed = network_probe(&client, "http", &settings).await;
    assert_eq!(failed.reason, "monitoring.connectionFailed");
    let named =
        certificate::observe(failed, "http", &settings, None, public, &EGRESS, db::now()).await;
    assert_eq!(named.outcome, "down");
    assert_eq!(named.reason, "monitoring.certificateUntrusted");
    settings.certificate_verify = false;
    let probed = network_probe(&client, "http", &settings).await;
    assert_eq!(
        (probed.outcome.as_str(), probed.status_code),
        ("up", Some(200))
    );
    let tracked =
        certificate::observe(probed, "http", &settings, None, public, &EGRESS, db::now()).await;
    assert_eq!(tracked.outcome, "up");
    let certificate = tracked.certificate.unwrap();
    assert_eq!(certificate.subject, "CN=localhost");
    assert!(certificate.name_matches && !certificate.trusted);
}

#[test]
fn certificate_settings_are_validated() {
    let mut settings = Settings {
        address: "https://example.invalid/".into(),
        ..Default::default()
    };
    settings.tls = true;
    assert!(settings.validate("http").is_err());
    settings.tls = false;
    settings.certificate_critical_days = 40;
    assert!(settings.validate("http").is_err());
    settings.certificate_critical_days = 7;
    settings.certificate_warning_days = 4000;
    assert!(settings.validate("http").is_err());
    settings.certificate_warning_days = 30;
    assert!(settings.validate("http").is_ok());
    let mut tcp = Settings {
        address: "10.0.0.1:443".into(),
        server_name: "db.internal".into(),
        ..Default::default()
    };
    assert!(tcp.validate("tcp").is_err());
    tcp.tls = true;
    assert!(tcp.validate("tcp").is_ok());
    tcp.server_name = "bad name!".into();
    assert!(tcp.validate("tcp").is_err());
    // Rows saved before certificate monitoring verify with the default windows.
    let old: Settings = serde_json::from_str(r#"{"address":"https://example.invalid/"}"#).unwrap();
    assert!(old.certificate_verify && !old.tls);
    assert_eq!(
        (old.certificate_warning_days, old.certificate_critical_days),
        (30, 7)
    );
}

#[test]
fn certificate_alert_follows_the_last_certificate() {
    let mut check = row();
    let now = 2000;
    assert!(certificate_alert(&check, now).is_none());
    let mut result = CheckResult {
        confirmed: "up".into(),
        observation: observed("up"),
        ..Default::default()
    };
    result.observation.certificate = Some(certificate::Certificate {
        state: "warning".into(),
        days_left: 12,
        ..Default::default()
    });
    check.result = serde_json::to_string(&result).unwrap();
    let (firing, message) = certificate_alert(&check, now).unwrap();
    assert!(firing);
    let text = crate::i18n::render(crate::i18n::Locale::EnUs, &message);
    assert!(
        text.contains("12") && !text.contains("monitoring."),
        "{text}"
    );
    result.observation.certificate.as_mut().unwrap().state = "valid".into();
    check.result = serde_json::to_string(&result).unwrap();
    assert!(!certificate_alert(&check, now).unwrap().0);
    check.enabled = 0;
    assert!(certificate_alert(&check, now).is_none());
}

// ----------------------------------------------- chains, private CAs, revocation
//
// fixtures/chain: root → intermediate (expires 2109, before the leaves) →
// leaves for localhost ("good" and "revoked", serials 2001/2002). The leaves
// name http://ocsp.ferry.test/int and http://crl.ferry.test/int.crl, the
// intermediate http://crl.ferry.test/root.crl. The OCSP responses: good
// (signed by the intermediate), revoked (signed by a delegated responder),
// unknown, and forged (signed by a key the intermediate never certified).

const CHAIN_ROOT_PEM: &str = include_str!("fixtures/chain/root.pem");
const CHAIN_INT: &[u8] = include_bytes!("fixtures/chain/int.der");
const CHAIN_GOOD: &[u8] = include_bytes!("fixtures/chain/good.der");
const CHAIN_REVOKED: &[u8] = include_bytes!("fixtures/chain/revoked.der");
const CHAIN_KEY: &[u8] = include_bytes!("fixtures/chain/leaf.key.der");
const OCSP_GOOD: &[u8] = include_bytes!("fixtures/chain/ocsp-good.der");
const OCSP_REVOKED: &[u8] = include_bytes!("fixtures/chain/ocsp-revoked.der");
const OCSP_UNKNOWN: &[u8] = include_bytes!("fixtures/chain/ocsp-unknown.der");
const OCSP_FORGED: &[u8] = include_bytes!("fixtures/chain/ocsp-forged.der");
const INT_CRL: &[u8] = include_bytes!("fixtures/chain/int.crl");
const ROOT_CRL: &[u8] = include_bytes!("fixtures/chain/root.crl");

/// The CA's OCSP responder and CRL server. The monitor's client reaches it
/// as its HTTP proxy, so the URLs in the certificates resolve here. An empty
/// answer is served as 503.
#[derive(Default)]
struct Responder {
    ocsp: std::sync::Mutex<Vec<u8>>,
    int_crl: std::sync::Mutex<Vec<u8>>,
    root_crl: std::sync::Mutex<Vec<u8>>,
    ocsp_hits: std::sync::atomic::AtomicUsize,
    crl_hits: std::sync::atomic::AtomicUsize,
    requests: std::sync::Mutex<Vec<Vec<u8>>>,
}
impl Responder {
    fn set(&self, ocsp: &[u8], int_crl: &[u8], root_crl: &[u8]) {
        *self.ocsp.lock().unwrap() = ocsp.to_vec();
        *self.int_crl.lock().unwrap() = int_crl.to_vec();
        *self.root_crl.lock().unwrap() = root_crl.to_vec();
    }
    fn hits(&self) -> (usize, usize) {
        use std::sync::atomic::Ordering::SeqCst;
        (self.ocsp_hits.load(SeqCst), self.crl_hits.load(SeqCst))
    }
}
async fn responder() -> (std::sync::Arc<Responder>, reqwest::Client) {
    use axum::{body::Bytes, extract::State, routing::get, routing::post};
    use std::sync::{Arc, atomic::Ordering::SeqCst};
    fn answer(body: Vec<u8>) -> axum::response::Response {
        use axum::response::IntoResponse;
        if body.is_empty() {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else {
            body.into_response()
        }
    }
    let state = Arc::new(Responder::default());
    let app = Router::new()
        .route(
            "/int",
            post(|State(r): State<Arc<Responder>>, body: Bytes| async move {
                r.ocsp_hits.fetch_add(1, SeqCst);
                r.requests.lock().unwrap().push(body.to_vec());
                answer(r.ocsp.lock().unwrap().clone())
            }),
        )
        .route(
            "/int.crl",
            get(|State(r): State<Arc<Responder>>| async move {
                r.crl_hits.fetch_add(1, SeqCst);
                answer(r.int_crl.lock().unwrap().clone())
            }),
        )
        .route(
            "/root.crl",
            get(|State(r): State<Arc<Responder>>| async move {
                answer(r.root_crl.lock().unwrap().clone())
            }),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .proxy(reqwest::Proxy::http(format!("http://{address}")).unwrap())
        .build()
        .unwrap();
    (state, client)
}
fn chain_settings(port: u16, revocation: &str) -> Settings {
    Settings {
        address: format!("127.0.0.1:{port}"),
        tls: true,
        server_name: "localhost".into(),
        ca_bundle: CHAIN_ROOT_PEM.into(),
        ca_only: true,
        revocation: revocation.into(),
        ..Default::default()
    }
}
async fn chain_probe(
    settings: &Settings,
    client: &reqwest::Client,
    cached: Option<certificate::Certificate>,
    now: i64,
) -> Observation {
    certificate::observe(
        observed("up"),
        "tcp",
        settings,
        cached,
        &certificate::PUBLIC_ROOTS,
        client,
        now,
    )
    .await
}

#[tokio::test]
async fn a_private_ca_bundle_is_validated_and_trusted() {
    let pem = CHAIN_ROOT_PEM.to_owned();
    let mut settings = Settings {
        address: "https://example.invalid/".into(),
        ca_bundle: pem.clone(),
        ..Default::default()
    };
    assert!(settings.validate("http").is_ok());
    let rejected = |bundle: String, ca_only: bool| {
        let settings = Settings {
            address: "https://example.invalid/".into(),
            ca_bundle: bundle,
            ca_only,
            ..Default::default()
        };
        error_key(settings.validate("http").unwrap_err())
    };
    assert_eq!(
        rejected("not pem".into(), false),
        "monitoring.caBundleInvalid"
    );
    assert_eq!(
        rejected(
            format!("{pem}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"),
            false
        ),
        "monitoring.caBundleCertificateInvalid"
    );
    assert_eq!(
        rejected(
            format!("{pem}-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"),
            false
        ),
        "monitoring.caBundlePrivateKey"
    );
    assert_eq!(
        rejected(pem.repeat(120), false),
        "monitoring.caBundleTooLarge"
    );
    assert_eq!(rejected(String::new(), true), "monitoring.caBundleRequired");
    settings.revocation = "sometimes".into();
    assert!(settings.validate("http").is_err());

    // Trusted only through the bundle; with or without the public roots.
    let port = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, &[]).await;
    let mut tls = chain_settings(port, "off");
    tls.ca_bundle.clear();
    tls.ca_only = false;
    let untrusted = chain_probe(&tls, &EGRESS, None, db::now()).await;
    assert_eq!(untrusted.reason, "monitoring.certificateUntrusted");
    tls.ca_bundle = pem.clone();
    for ca_only in [false, true] {
        tls.ca_only = ca_only;
        let trusted = chain_probe(&tls, &EGRESS, None, db::now()).await;
        assert_eq!(
            (trusted.outcome.as_str(), trusted.reason.as_str()),
            ("up", "")
        );
        assert!(trusted.certificate.unwrap().trusted);
    }
    // The HTTPS request trusts the bundle too.
    let https = Settings {
        address: format!("https://localhost:{port}/"),
        ca_bundle: pem.clone(),
        ca_only: true,
        revocation: "off".into(),
        ..Default::default()
    };
    let probed = network_probe(&EGRESS, "http", &https).await;
    assert_eq!(
        (probed.outcome.as_str(), probed.status_code),
        ("up", Some(200))
    );
    let public = Settings {
        ca_bundle: String::new(),
        ca_only: false,
        ..https
    };
    assert_eq!(
        network_probe(&EGRESS, "http", &public).await.reason,
        "monitoring.connectionFailed"
    );
}

#[tokio::test]
async fn the_chain_is_shown_and_an_intermediate_expiring_first_drives_expiry() {
    let port = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, &[]).await;
    let settings = chain_settings(port, "off");
    let intermediate = certificate::parse(CHAIN_INT).unwrap();
    let leaf = certificate::parse(CHAIN_GOOD).unwrap();
    assert!(intermediate.not_after < leaf.not_after);
    let day = 86_400_000;

    let valid = chain_probe(&settings, &EGRESS, None, db::now()).await;
    let certificate = valid.certificate.unwrap();
    assert_eq!(certificate.chain.len(), 2);
    assert_eq!(certificate.chain[0].subject, "CN=localhost");
    assert_eq!(
        certificate.chain[1].subject,
        "CN=Ferry Chain Intermediate, O=Ferry Tests"
    );
    assert_eq!(
        certificate.chain[1].issuer,
        "CN=Ferry Chain Root, O=Ferry Tests"
    );
    assert!(certificate.chain[1].expires_first && !certificate.chain[0].expires_first);
    assert_eq!(
        certificate.days_left,
        (intermediate.not_after - db::now()).div_euclid(day)
    );
    assert!(certificate.chain[0].days_left > certificate.chain[1].days_left);

    let soon = chain_probe(&settings, &EGRESS, None, intermediate.not_after - 20 * day).await;
    assert_eq!(
        (soon.outcome.as_str(), soon.reason.as_str()),
        ("up", "monitoring.intermediateWarning")
    );
    let critical = chain_probe(&settings, &EGRESS, None, intermediate.not_after - 3 * day).await;
    assert_eq!(critical.reason, "monitoring.intermediateExpiring");
    let expired = chain_probe(&settings, &EGRESS, None, intermediate.not_after + day).await;
    assert_eq!(expired.reason, "monitoring.intermediateExpired");
    let certificate = expired.certificate.unwrap();
    assert_eq!(certificate.state, "expired");
    // The leaf itself is still valid then; only the intermediate lapsed.
    assert!(certificate.chain[0].days_left > 0 && certificate.chain[1].days_left < 0);
    // The alert speaks of the chain's expiry too.
    let mut check = row();
    check.result = serde_json::to_string(&CheckResult {
        confirmed: "down".into(),
        observation: critical,
        ..Default::default()
    })
    .unwrap();
    assert!(certificate_alert(&check, 2000).unwrap().0);
}

#[tokio::test]
async fn ocsp_requests_name_the_certificate_like_openssl() {
    let leaf = certificate::x509(CHAIN_GOOD).unwrap();
    let issuer = certificate::x509(CHAIN_INT).unwrap();
    assert_eq!(leaf.ocsp, ["http://ocsp.ferry.test/int"]);
    assert_eq!(leaf.crl, ["http://crl.ferry.test/int.crl"]);
    assert_eq!(
        revocation::request(&leaf, &issuer.key),
        include_bytes!("fixtures/chain/good.req")
    );
}

#[tokio::test]
async fn crl_tells_revoked_from_good_and_checks_the_intermediate() {
    let (responder, client) = responder().await;
    responder.set(&[], INT_CRL, ROOT_CRL);
    let good_port = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, &[]).await;
    let good = chain_probe(&chain_settings(good_port, "soft"), &client, None, db::now()).await;
    assert_eq!((good.outcome.as_str(), good.reason.as_str()), ("up", ""));
    let revocation = good.certificate.unwrap().revocation.unwrap();
    assert_eq!(
        (revocation.status.as_str(), revocation.method.as_str()),
        ("good", "crl")
    );
    assert!(revocation.valid_until <= db::now() + 86_400_000);

    let revoked_port = serve_tls(&[CHAIN_REVOKED, CHAIN_INT], CHAIN_KEY, &[]).await;
    let revoked = chain_probe(
        &chain_settings(revoked_port, "soft"),
        &client,
        None,
        db::now(),
    )
    .await;
    assert_eq!(revoked.outcome, "down");
    assert_eq!(revoked.reason, "monitoring.certificateRevoked");
    let certificate = revoked.certificate.unwrap();
    assert_eq!(certificate.state, "revoked");
    let revocation = certificate.revocation.unwrap();
    assert_eq!(revocation.method, "crl");
    assert_eq!(revocation.revoked_reason, "keyCompromise");
    assert!(revocation.revoked_at > 1_700_000_000_000 && revocation.revoked_at <= db::now());
    assert!(revocation.subject.is_empty());

    // The root's CRL revoking the intermediate would be found the same way;
    // a CRL signed by another key is not believed.
    responder.set(&[], ROOT_CRL, ROOT_CRL);
    let forged = chain_probe(&chain_settings(good_port, "soft"), &client, None, db::now()).await;
    let revocation = forged.certificate.unwrap().revocation.unwrap();
    assert_eq!(revocation.status, "unknown");
    assert_eq!(revocation.reason, "monitoring.revocationSignatureInvalid");
}

#[tokio::test]
async fn ocsp_good_revoked_unknown_and_forged_responses() {
    let (responder, client) = responder().await;
    let good_port = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, &[]).await;
    let revoked_port = serve_tls(&[CHAIN_REVOKED, CHAIN_INT], CHAIN_KEY, &[]).await;
    let status = |observation: &Observation| {
        let revocation = observation
            .certificate
            .as_ref()
            .unwrap()
            .revocation
            .clone()
            .unwrap();
        (revocation.status, revocation.method, revocation.reason)
    };

    responder.set(OCSP_GOOD, &[], &[]);
    let good = chain_probe(&chain_settings(good_port, "hard"), &client, None, db::now()).await;
    assert_eq!(good.outcome, "up");
    assert_eq!(status(&good), ("good".into(), "ocsp".into(), String::new()));
    assert_eq!(responder.hits(), (1, 0));

    // Signed by a delegated responder certified for OCSP signing.
    responder.set(OCSP_REVOKED, &[], &[]);
    let revoked = chain_probe(
        &chain_settings(revoked_port, "soft"),
        &client,
        None,
        db::now(),
    )
    .await;
    assert_eq!(revoked.reason, "monitoring.certificateRevoked");
    assert_eq!(status(&revoked).0, "revoked");
    assert_eq!(
        revoked
            .certificate
            .unwrap()
            .revocation
            .unwrap()
            .revoked_reason,
        "keyCompromise"
    );

    // Unknown to the responder and no CRL: soft-fail stays up, hard-fail does not.
    responder.set(OCSP_UNKNOWN, &[], &[]);
    let soft = chain_probe(&chain_settings(good_port, "soft"), &client, None, db::now()).await;
    assert_eq!(
        (soft.outcome.as_str(), soft.reason.as_str()),
        ("up", "monitoring.revocationUnknown")
    );
    assert_eq!(
        status(&soft),
        (
            "unknown".into(),
            String::new(),
            "monitoring.revocationNotKnown".into()
        )
    );
    let hard = chain_probe(&chain_settings(good_port, "hard"), &client, None, db::now()).await;
    assert_eq!(
        (hard.outcome.as_str(), hard.reason.as_str()),
        ("down", "monitoring.revocationUnknown")
    );
    assert_eq!(hard.certificate.unwrap().state, "revocation-unknown");

    // A forged response is rejected; the CRL then answers.
    responder.set(OCSP_FORGED, INT_CRL, ROOT_CRL);
    let forged = chain_probe(&chain_settings(good_port, "hard"), &client, None, db::now()).await;
    assert_eq!(forged.outcome, "up");
    assert_eq!(
        status(&forged),
        ("good".into(), "crl".into(), String::new())
    );
    // A response for another certificate does not answer for this one.
    responder.set(OCSP_REVOKED, &[], &[]);
    let other = chain_probe(&chain_settings(good_port, "soft"), &client, None, db::now()).await;
    assert_eq!(status(&other).2, "monitoring.revocationResponseInvalid");

    // Nothing reachable: soft stays up and says why, hard fails.
    responder.set(&[], &[], &[]);
    let soft = chain_probe(&chain_settings(good_port, "soft"), &client, None, db::now()).await;
    assert_eq!(soft.outcome, "up");
    assert_eq!(status(&soft).2, "monitoring.revocationUnavailable");
    let hard = chain_probe(&chain_settings(good_port, "hard"), &client, None, db::now()).await;
    assert_eq!(hard.outcome, "down");
    // Off: nothing is fetched and nothing is shown.
    let (ocsp, crl) = responder.hits();
    let off = chain_probe(&chain_settings(good_port, "off"), &client, None, db::now()).await;
    assert!(off.certificate.unwrap().revocation.is_none());
    assert_eq!(responder.hits(), (ocsp, crl));
}

#[tokio::test]
async fn a_stapled_response_needs_no_fetch() {
    let (responder, client) = responder().await;
    let port = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, OCSP_GOOD).await;
    let stapled = chain_probe(&chain_settings(port, "hard"), &client, None, db::now()).await;
    assert_eq!(stapled.outcome, "up");
    let revocation = stapled.certificate.unwrap().revocation.unwrap();
    assert_eq!(
        (revocation.status.as_str(), revocation.method.as_str()),
        ("good", "ocsp-stapled")
    );
    assert_eq!(responder.hits(), (0, 0));
    // A stapled answer for another certificate is not taken; the responder is asked.
    let wrong = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, OCSP_REVOKED).await;
    responder.set(OCSP_GOOD, &[], &[]);
    let asked = chain_probe(&chain_settings(wrong, "hard"), &client, None, db::now()).await;
    assert_eq!(
        asked.certificate.unwrap().revocation.unwrap().method,
        "ocsp"
    );
    assert_eq!(responder.hits(), (1, 0));
}

#[tokio::test]
async fn revocation_results_are_reused_until_they_need_a_refresh() {
    let (responder, client) = responder().await;
    responder.set(OCSP_GOOD, &[], &[]);
    let port = serve_tls(&[CHAIN_GOOD, CHAIN_INT], CHAIN_KEY, &[]).await;
    let settings = chain_settings(port, "soft");
    let now = db::now();
    let first = chain_probe(&settings, &client, None, now).await.certificate;
    assert_eq!(responder.hits(), (1, 0));
    // Within the hour nothing is read again.
    let reused = chain_probe(&settings, &client, first.clone(), now + 60_000).await;
    assert_eq!(reused.certificate.as_ref().unwrap().read_at, now);
    // After the hour the certificate is read again, but its status still holds.
    let reread = chain_probe(&settings, &client, first.clone(), now + 2 * 3_600_000).await;
    assert_eq!(
        reread.certificate.as_ref().unwrap().read_at,
        now + 2 * 3_600_000
    );
    assert_eq!(responder.hits(), (1, 0));
    // A status is refreshed after at most a day.
    chain_probe(&settings, &client, reread.certificate, now + 25 * 3_600_000).await;
    assert_eq!(responder.hits(), (2, 0));

    // An undetermined status is retried after a while, not on every probe.
    responder.set(&[], &[], &[]);
    let unknown = chain_probe(&settings, &client, None, now).await.certificate;
    let hits = responder.hits();
    chain_probe(&settings, &client, unknown.clone(), now + 60_000).await;
    assert_eq!(responder.hits(), hits);
    chain_probe(
        &settings,
        &client,
        unknown,
        now + revocation::RETRY_MS + 1000,
    )
    .await;
    assert_eq!(responder.hits().0, hits.0 + 1);
}
