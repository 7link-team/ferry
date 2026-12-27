use super::*;
use crate::{
    accounts::api_tokens,
    entities::push_outbox,
    repositories::{analysis, monitor},
};
use sea_orm::{DatabaseBackend, Statement};

const FIXTURE_ID: i64 = 91;
const API_TOKEN: &str = "fy_pat_restore_fixture";
const GROUPS: &[(&str, &str, &[(&str, &str)])] = &[
    (
        "cron_jobs",
        "cron_jobs:91",
        &[
            ("enabled", "1"),
            ("next_run_at", "1"),
            ("name", "'fixture'"),
        ],
    ),
    (
        "marketplace_sources",
        "marketplace_sources",
        &[
            ("workspace_id", "0"),
            ("enabled", "1"),
            ("sync_interval", "1"),
            ("next_sync_at", "1"),
        ],
    ),
    ("holes", "holes", &[("expires_at", "9223372036854775807")]),
    (
        "ai_external_agents",
        "ai_external_agents",
        &[("token_hash", "'fixture'")],
    ),
    (
        "api_tokens",
        "api_tokens",
        &[("name", "'fixture'"), ("token_hash", "'fixture'")],
    ),
    (
        "knowledge_settings",
        "knowledge_settings",
        &[("provider_id", "91"), ("model", "'fixture'")],
    ),
    ("alert_rules", "alert_rules", &[("enabled", "1")]),
    (
        "health_checks",
        "health_checks",
        &[("enabled", "1"), ("due_at", "1")],
    ),
    ("work_item_rules", "work_item_rules", &[("enabled", "1")]),
    (
        "ai_relay_summaries",
        "ai_relay_summaries",
        &[("caller_turn_id", "91")],
    ),
    (
        "ai_chat_run_links",
        "ai_chat_run_links",
        &[("notified_at", "NULL")],
    ),
    (
        "ai_chat_reminders",
        "ai_chat_reminders",
        &[("state", "'scheduled'"), ("due_at", "1")],
    ),
    ("cron_runs", "cron_runs", &[("state", "'queued'")]),
    ("pipeline_runs", "pipeline_runs", &[("state", "'queued'")]),
    (
        "workflow_executions",
        "workflow_executions",
        &[("state", "'queued'"), ("not_before", "1")],
    ),
    (
        "repository_analysis_jobs",
        "repository_analysis_jobs",
        &[("state", "'queued'"), ("generation", "1")],
    ),
    (
        "deployment_revisions",
        "deployment_revisions",
        &[("state", "'queued'")],
    ),
    (
        "ai_turns",
        "ai_turns",
        &[("state", "'queued'"), ("conversation_id", "91")],
    ),
    ("ai_chat_queue", "ai_chat_queue", &[("state", "'queued'")]),
    (
        "push_outbox",
        "push_outbox",
        &[
            ("state", "'pending'"),
            ("next_at", "1"),
            ("expires_at", "9223372036854775807"),
            ("provider", "'apns'"),
            ("channel_epoch", "1"),
            ("device_id", "91"),
            ("member_id", "1"),
            ("notification_id", "91"),
        ],
    ),
];

// Use the migrated schema for inert required metadata. Each fixture spells out
// the values that make its row eligible for scheduling or ingress.
async fn seed(s: &AppState, table: &str, fields: &[(&str, &str)]) {
    let columns =
        s.db.query_all_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            format!("PRAGMA table_info({table})"),
        ))
        .await
        .unwrap();
    assert!(!columns.is_empty(), "{table}");
    let mut names = Vec::new();
    let mut values = Vec::new();
    for column in columns {
        let name: String = column.try_get("", "name").unwrap();
        let kind: String = column.try_get("", "type").unwrap();
        let required: i32 = column.try_get("", "notnull").unwrap();
        let primary: i32 = column.try_get("", "pk").unwrap();
        let default: Option<String> = column.try_get("", "dflt_value").unwrap();
        let integer = kind.contains("INT");
        let value = fields
            .iter()
            .find(|(field, _)| *field == name)
            .map(|(_, value)| *value)
            .or_else(|| match name.as_str() {
                "id" => Some("91"),
                "workspace_id" | "user_id" | "version" => Some("1"),
                _ if default.is_some() || (required == 0 && primary == 0) => None,
                _ if integer => Some("0"),
                _ => Some("''"),
            });
        if let Some(value) = value {
            names.push(format!("\"{name}\""));
            values.push(value);
        }
    }
    s.db.execute_unprepared(&format!(
        "INSERT INTO {table} ({}) VALUES ({})",
        names.join(","),
        values.join(",")
    ))
    .await
    .unwrap_or_else(|error| panic!("{table}: {error}"));
}

async fn seed_integrations(s: &AppState) {
    seed(
        s,
        "hosts",
        &[("connection", "'ssh'"), ("name", "'fixture'")],
    )
    .await;
    seed(
        s,
        "repository_connections",
        &[("provider", "'github'"), ("state", "'connected'")],
    )
    .await;
    let config = monitor::restore_test_config(s, 1, FIXTURE_ID, "github").unwrap();
    let config = format!("'{config}'");
    seed(s, "repository_monitors", &[("config", &config)]).await;
    seed(
        s,
        "repository_poll_states",
        &[("config_version", "1"), ("next_poll_at", "1")],
    )
    .await;
    seed(
        s,
        "code_insights",
        &[
            ("config", "'{\"update_mode\":\"scheduled\"}'"),
            ("next_run_at", "1"),
        ],
    )
    .await;
    s.db.execute_unprepared(
        "INSERT INTO code_insights (id, workspace_id, user_id, name, description, config, coverage_start, version, created_at, updated_at)
         SELECT 92, workspace_id, user_id, 'Event', description, '{\"update_mode\":\"event\"}', coverage_start, version, created_at, updated_at
         FROM code_insights WHERE id = 91",
    ).await.unwrap();
    let mail = crate::accounts::mail::Configuration::update(
        s, None, json!({"mail_enabled": true, "mail_host": "localhost", "mail_from": "test@example.invalid"}).as_object().unwrap(),
    ).unwrap();
    let geoip = crate::geoip::Configuration::update(
        s,
        None,
        json!({"geoip_enabled": true}).as_object().unwrap(),
    )
    .unwrap();
    crate::entities::platform_state::ActiveModel {
        id: Set(1),
        mail_config: Set(mail),
        geoip_config: Set(geoip),
        geoip_requested_at: Set(1),
        runner_auto_update: Set(1),
        push_config: Set(Some(
            json!({
                "enabled": true,
                "apns": {"enabled": false, "epoch": 1, "paused": false, "sealed": null},
                "fcm": {"enabled": false, "epoch": 1, "paused": false, "sealed": null},
                "unifiedpush": {"enabled": false, "epoch": 1}
            })
            .to_string(),
        )),
        ..Default::default()
    }
    .update(&s.db)
    .await
    .unwrap();
}

async fn api_token_headers(s: &AppState) -> header::HeaderMap {
    crate::entities::api_tokens::ActiveModel {
        id: Set(FIXTURE_ID),
        token_hash: Set(crate::tokens::fingerprint(API_TOKEN)),
        ..Default::default()
    }
    .update(&s.db)
    .await
    .unwrap();
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {API_TOKEN}").parse().unwrap(),
    );
    headers
}

async fn prepare_fixture(s: &AppState) {
    seed(s, "cluster_info", &[("id", "1"), ("cluster_id", "'old'")]).await;
    let identity: Identity = serde_json::from_value(json!({
        "cluster_id": "new", "ca_certificate": "certificate", "ca_key": "fixture key",
        "applicant": {
            "name": "Restored host", "domain": null, "public_key": "fixture",
            "host_token": "a".repeat(64),
            "private": ["192.0.2.1"], "public": [], "port": 443, "cluster_port": 7443
        },
        "issued": {"certificate": "leaf", "serial": "serial", "valid_until": i64::MAX}
    }))
    .unwrap();
    let tx = s.db.begin().await.unwrap();
    prepare(&tx, &identity, 42, &s.vault).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(state(&s.db).await.unwrap(), Some(("new".into(), false)));
}

async fn release_fixture(s: &AppState, choice: Option<&str>) {
    let tx = s.db.begin().await.unwrap();
    let selected = choice.into_iter().map(str::to_owned).collect();
    release_work(s, &tx, 1, selected).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(state(&s.db).await.unwrap(), Some(("new".into(), true)));
}

async fn choices(s: &AppState) -> BTreeSet<String> {
    let groups = serde_json::to_value(work::choices(s).await.unwrap()).unwrap();
    groups
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| {
            let entries = group["entries"].as_array().unwrap();
            if entries.is_empty() {
                vec![group["id"].as_str().unwrap().to_owned()]
            } else {
                entries
                    .iter()
                    .map(|entry| entry["id"].as_str().unwrap().to_owned())
                    .collect()
            }
        })
        .collect()
}

#[tokio::test]
async fn no_approval_prevents_due_work_from_dispatching() {
    let (_dir, s) = crate::agents::tests::setup().await;
    seed(&s, "ai_conversations", &[]).await;
    for (table, _, fields) in GROUPS {
        seed(&s, table, fields).await;
    }
    let api_headers = api_token_headers(&s).await;
    seed_integrations(&s).await;
    seed(&s, "hosts", &[
        ("id", "92"), ("name", "'old Runner'"), ("connection", "'runner'"),
        ("runner_key_hash", "'old-key'"),
        ("agent_update", "'{\"request\":\"fixture\",\"version\":\"1\",\"state\":\"updating\",\"message\":\"\",\"owner\":\"old\"}'"),
    ]).await;
    seed(
        &s,
        "workflow_executions",
        &[
            ("id", "92"),
            ("number", "92"),
            ("state", "'waiting'"),
            ("not_before", "1"),
        ],
    )
    .await;
    seed(
        &s,
        "scheduler_runs",
        &[
            ("state", "'queued'"),
            ("task_key", "'retention.prune'"),
            ("node", "0"),
            ("node_boot", "''"),
        ],
    )
    .await;
    seed(&s, "notification_deliveries", &[("state", "'retry'")]).await;
    prepare_fixture(&s).await;
    let before = choices(&s).await;
    for (_, id, _) in GROUPS {
        assert!(before.contains(*id), "{id}");
    }
    for id in [
        "scheduler_tasks:deployments.reconcile",
        "code_insights:91",
        "code_insight_events",
        "repository_monitors",
        "runner_updates",
        "ssh_monitor",
        "mail",
        "geoip",
    ] {
        assert!(before.contains(id), "{id}");
    }

    let outbox = push_outbox::Entity::find_by_id(FIXTURE_ID)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    release_fixture(&s, None).await;
    assert!(api_tokens::authenticate(&s, &api_headers).await.is_err());
    let (_stop, mut stopped) = watch::channel(false);
    assert!(
        crate::notifications::worker::claim(&s, &outbox)
            .await
            .unwrap()
            .is_none()
    );
    crate::notifications::worker::scan(&s, &stopped)
        .await
        .unwrap();
    assert!(
        crate::pipelines::runs::claim(&s, "restored")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        crate::workflows::run::claim(&s, "restored")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        crate::conversations::run::claim(&s, FIXTURE_ID.into())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!analysis::restore_claim_once(&s, FIXTURE_ID).await.unwrap());
    assert!(
        !monitor::polling::restore_claim_once(&s, FIXTURE_ID)
            .await
            .unwrap()
    );
    crate::deployments::dispatch(&s, &mut stopped)
        .await
        .unwrap();
    crate::cron_jobs::dispatch(&s, &s.scheduler).await.unwrap();
    assert!(
        crate::cron_jobs::queued_runs(&s, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        crate::monitoring::due_checks(&s, &s.scheduler)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        crate::notifications::alerts::enabled_rules(&s)
            .await
            .unwrap()
            .is_empty()
    );
    crate::scheduler::executor::execute_with(
        &s,
        &s.scheduler,
        crate::scheduler::Dispatch {
            key: "retention.prune".into(),
            run_id: FIXTURE_ID,
            shard: None,
            params: json!({}),
        },
        |_, _| Box::pin(async { panic!("a restored scheduler run was claimed") }),
    )
    .await;
    crate::holes::probe_task(&s).await.unwrap();
    crate::conversations::run::housekeeping(&s, 0).await;
    crate::conversations::run::housekeeping(&s, 3).await;
    crate::conversations::run::housekeeping(&s, 7).await;
    crate::marketplace::platform::sync_due(&s).await.unwrap();
    analysis::discover_due(&s).await.unwrap();
    analysis::insights::schedule_due(&s).await.unwrap();
    crate::collaboration::automation::scan_due(&s)
        .await
        .unwrap();
    crate::collaboration::search::index_pass(&s).await.unwrap();
    crate::geoip::round(&s).await.unwrap();
    assert!(choices(&s).await.is_empty());
    let runner = crate::entities::hosts::Entity::find_by_id(92)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert!(runner.runner_key_hash.is_empty());
    let update: Value = serde_json::from_str(runner.agent_update.as_deref().unwrap()).unwrap();
    assert_eq!(update["state"], "failed");
    assert_eq!(update["auto"]["next_retry_at"], i64::MAX);
    let waiting = crate::entities::workflow_executions::Entity::find_by_id(92)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.state, "failed");
    for (table, state) in [
        ("notification_deliveries", "failed"),
        ("scheduler_runs", "failed"),
        ("deployment_revisions", "failed"),
        ("push_outbox", "cancelled"),
    ] {
        let row =
            s.db.query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                format!("SELECT state FROM {table} WHERE id = {FIXTURE_ID}"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.try_get::<String>("", "state").unwrap(),
            state,
            "{table}"
        );
    }
}

async fn only_selected_group_remains_eligible(id: &str) {
    let (_dir, s) = crate::agents::tests::setup().await;
    if let Some((table, _, fields)) = GROUPS.iter().find(|(_, choice, _)| *choice == id) {
        seed(&s, table, fields).await;
    }
    if id == "push_outbox" || !GROUPS.iter().any(|(_, choice, _)| *choice == id) {
        seed_integrations(&s).await;
    }
    let api_headers = if id == "api_tokens" {
        Some(api_token_headers(&s).await)
    } else {
        None
    };
    prepare_fixture(&s).await;
    assert!(choices(&s).await.contains(id));
    release_fixture(&s, Some(id)).await;
    assert_eq!(choices(&s).await, BTreeSet::from([id.to_owned()]));
    match id {
        "cron_runs" => assert_eq!(
            crate::cron_jobs::queued_runs(&s, None).await.unwrap()[0].id,
            FIXTURE_ID
        ),
        "health_checks" => assert_eq!(
            crate::monitoring::due_checks(&s, &s.scheduler)
                .await
                .unwrap()[0]
                .id,
            FIXTURE_ID
        ),
        "alert_rules" => assert_eq!(
            crate::notifications::alerts::enabled_rules(&s)
                .await
                .unwrap()[0]
                .id,
            FIXTURE_ID
        ),
        "repository_monitors" => assert!(
            monitor::polling::restore_claim_once(&s, FIXTURE_ID)
                .await
                .unwrap()
        ),
        "api_tokens" => assert!(
            api_tokens::authenticate(&s, &api_headers.unwrap())
                .await
                .is_ok()
        ),
        _ => {}
    }
}

macro_rules! selected_groups {
    ($($test:ident: $id:literal),+ $(,)?) => {
        $(
            #[tokio::test]
            async fn $test() {
                only_selected_group_remains_eligible($id).await;
            }
        )+
    };
}

selected_groups! {
    selected_cron_schedule: "cron_jobs:91",
    selected_scheduler_schedule: "scheduler_tasks:deployments.reconcile",
    selected_marketplace: "marketplace_sources",
    selected_holes: "holes",
    selected_external_agents: "ai_external_agents",
    selected_api_tokens: "api_tokens",
    selected_knowledge: "knowledge_settings",
    selected_alerts: "alert_rules",
    selected_health: "health_checks",
    selected_work_item_rules: "work_item_rules",
    selected_relay_summaries: "ai_relay_summaries",
    selected_followups: "ai_chat_run_links",
    selected_reminders: "ai_chat_reminders",
    selected_cron_runs: "cron_runs",
    selected_pipeline_runs: "pipeline_runs",
    selected_workflow_executions: "workflow_executions",
    selected_repository_jobs: "repository_analysis_jobs",
    selected_deployments: "deployment_revisions",
    selected_agent_turns: "ai_turns",
    selected_agent_queue: "ai_chat_queue",
    selected_push: "push_outbox",
    selected_monitor: "repository_monitors",
    selected_insight_events: "code_insight_events",
    selected_insight_schedule: "code_insights:91",
    selected_mail: "mail",
    selected_geoip: "geoip",
    selected_ssh_monitor: "ssh_monitor",
    selected_runner_updates: "runner_updates",
}
