use crate::{
    entities::platform_state as platform,
    error::{ApiError, Result},
    i18n,
    state::AppState,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseBackend, DatabaseTransaction, EntityTrait, Set,
    Statement,
};
use serde::Serialize;
use std::collections::BTreeSet;

struct Work {
    table: &'static str,
    kind: &'static str,
    predicate: &'static str,
    pause: Option<&'static str>,
    schedule: Option<Schedule>,
}

struct Schedule {
    key: &'static str,
    label: &'static str,
    numeric_key: bool,
}

const fn group(
    table: &'static str,
    kind: &'static str,
    predicate: &'static str,
    pause: Option<&'static str>,
) -> Work {
    Work {
        table,
        kind,
        predicate,
        pause,
        schedule: None,
    }
}

const WORK: &[Work] = &[
    Work {
        schedule: Some(Schedule {
            key: "id",
            label: "name",
            numeric_key: true,
        }),
        ..group(
            "cron_jobs",
            "restore.cronJobs",
            "enabled <> 0",
            Some("enabled = 0"),
        )
    },
    Work {
        schedule: Some(Schedule {
            key: "key",
            label: "key",
            numeric_key: false,
        }),
        ..group(
            "scheduler_tasks",
            "restore.schedulerTasks",
            "enabled <> 0 AND removed = 0 AND `key` NOT IN ('retention.prune', 'recovery.orphans', 'conversations.housekeeping', 'holes.probe', 'cron.dispatch', 'insights.schedule', 'repositories.discover', 'marketplace.sync', 'collaboration.automation', 'alerts.evaluate', 'health.checks', 'repositories.poll')",
            Some("enabled = 0, assignment = ''"),
        )
    },
    group(
        "marketplace_sources",
        "restore.marketplace",
        "workspace_id = 0 AND enabled <> 0",
        Some("enabled = 0"),
    ),
    group(
        "holes",
        "restore.holes",
        "revoked_at = 0 AND expires_at > {now}",
        Some("revoked_at = {now}, revoked_by = 0"),
    ),
    group(
        "ai_external_agents",
        "restore.externalAgents",
        "token_hash <> ''",
        Some("token_hash = ''"),
    ),
    group(
        "api_tokens",
        "restore.apiTokens",
        "revoked_at = 0 AND (expires_at = 0 OR expires_at > {now})",
        Some("revoked_at = {now}, revoked_by = 0"),
    ),
    group(
        "knowledge_settings",
        "restore.knowledgeIndexing",
        "provider_id <> 0 AND model <> ''",
        Some("provider_id = 0, model = ''"),
    ),
    group(
        "alert_rules",
        "restore.alertRules",
        "enabled <> 0",
        Some("enabled = 0"),
    ),
    group(
        "health_checks",
        "restore.healthChecks",
        "enabled <> 0",
        Some("enabled = 0"),
    ),
    group(
        "work_item_rules",
        "restore.workItemRules",
        "enabled <> 0",
        Some("enabled = 0"),
    ),
    group(
        "ai_relay_summaries",
        "restore.relaySummaries",
        "1 = 1",
        None,
    ),
    group(
        "ai_chat_run_links",
        "restore.runFollowups",
        "notified_at IS NULL",
        Some("notified_at = 0"),
    ),
    group(
        "ai_chat_reminders",
        "restore.reminders",
        "state = 'scheduled'",
        Some("state = 'cancelled'"),
    ),
    group("cron_runs", "restore.cronRuns", "state = 'queued'", None),
    group(
        "pipeline_runs",
        "restore.pipelines",
        "state = 'queued'",
        None,
    ),
    group(
        "workflow_executions",
        "restore.workflows",
        "state = 'queued'",
        None,
    ),
    group(
        "repository_analysis_jobs",
        "restore.repositoryJobs",
        "generation > completed_generation AND retry_at < 9223372036854775807 AND state <> 'running'",
        None,
    ),
    group(
        "deployment_revisions",
        "restore.deployments",
        "state = 'queued'",
        None,
    ),
    group("ai_turns", "restore.agentTurns", "state = 'queued'", None),
    group(
        "ai_chat_queue",
        "restore.agentQueue",
        "state = 'queued'",
        None,
    ),
];

#[derive(Serialize)]
pub(super) struct Choice {
    id: String,
    label: String,
}

#[derive(Serialize)]
pub(super) struct Choices {
    id: &'static str,
    label: String,
    count: i64,
    entries: Vec<Choice>,
}

impl Choices {
    fn group(id: &'static str, kind: &'static str, count: i64) -> Self {
        Self {
            id,
            label: i18n::message(kind),
            count,
            entries: Vec::new(),
        }
    }
}

fn quote(backend: DatabaseBackend, column: &str) -> String {
    match backend {
        DatabaseBackend::MySql => format!("`{column}`"),
        _ => format!("\"{column}\""),
    }
}

impl Work {
    fn predicate(&self, backend: DatabaseBackend) -> String {
        self.predicate
            .replace("`key`", &quote(backend, "key"))
            .replace("{now}", &crate::db::now().to_string())
    }

    async fn choices(&self, db: &impl ConnectionTrait) -> Result<Choices> {
        let backend = db.get_database_backend();
        let table = self.table;
        let predicate = self.predicate(backend);
        let Some(schedule) = &self.schedule else {
            return Ok(Choices::group(
                table,
                self.kind,
                count(db, table, &predicate).await?,
            ));
        };

        let key = quote(backend, schedule.key);
        let label = quote(backend, schedule.label);
        let key = if schedule.numeric_key {
            let string_type = if backend == DatabaseBackend::MySql {
                "CHAR"
            } else {
                "TEXT"
            };
            format!("CAST({key} AS {string_type})")
        } else {
            key
        };
        let rows = db.query_all_raw(Statement::from_string(
            backend,
            format!("SELECT {key} AS work_id, {label} AS work_label FROM {table} WHERE {predicate} ORDER BY 2, 1"),
        ))
        .await?;
        let entries = rows
            .into_iter()
            .map(|row| {
                let key: String = row.try_get("", "work_id")?;
                Ok(Choice {
                    id: format!("{table}:{key}"),
                    label: row.try_get("", "work_label")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Choices {
            count: entries.len() as i64,
            entries,
            ..Choices::group(table, self.kind, 0)
        })
    }

    async fn apply(&self, tx: &DatabaseTransaction, approved: &mut BTreeSet<String>) -> Result<()> {
        let backend = tx.get_database_backend();
        let table = self.table;

        let predicate = self.predicate(backend);
        if let Some(schedule) = &self.schedule {
            let pause = self.pause.expect("schedules have a pause assignment");
            let key = quote(backend, schedule.key);
            let parameter = if backend == DatabaseBackend::Postgres {
                "$1"
            } else {
                "?"
            };
            for choice in self.choices(tx).await?.entries {
                if approved.remove(&choice.id) {
                    continue;
                }
                let (_, id) = choice.id.split_once(':').ok_or_else(ApiError::missing)?;
                let id = if schedule.numeric_key {
                    id.parse::<i64>()
                        .map_err(crate::error::internal_fault)?
                        .into()
                } else {
                    id.into()
                };
                tx.execute_raw(Statement::from_sql_and_values(
                    backend,
                    format!("UPDATE {table} SET {pause} WHERE {key} = {parameter} AND {predicate}"),
                    [id],
                ))
                .await?;
            }
        } else if self.choices(tx).await?.count == 0 || !approved.remove(table) {
            if let Some(pause) = self.pause {
                let pause = pause.replace("{now}", &crate::db::now().to_string());
                tx.execute_unprepared(&format!("UPDATE {table} SET {pause} WHERE {predicate}"))
                    .await?;
            } else {
                super::work_state::finish_unselected(tx, table, &predicate).await?;
            }
        }
        Ok(())
    }
}

pub(super) async fn choices(s: &AppState) -> Result<Vec<Choices>> {
    let mut choices = Vec::new();
    for kind in WORK {
        let choice = kind.choices(&s.db).await?;
        choices.push(choice);
    }
    choices.extend(integration_choices(s, &s.db).await?);
    choices.retain(|choice| choice.count > 0);
    Ok(choices)
}

pub(super) async fn apply_choices(
    s: &AppState,
    tx: &DatabaseTransaction,
    resume: &BTreeSet<String>,
) -> Result<()> {
    let mut approved = resume.clone();
    for kind in WORK {
        kind.apply(tx, &mut approved).await?;
    }
    apply_integrations(s, tx, &mut approved).await?;
    if !approved.is_empty() {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            i18n::Message::new("restore.selectionChanged"),
        ));
    }
    Ok(())
}

use crate::{
    accounts::mail,
    geoip,
    notifications::settings::Config as PushConfig,
    platform_monitor::retention::Limits,
    repositories::{analysis::insights, monitor},
};

const MAIL: &str = "mail";
const GEOIP: &str = "geoip";
const SSH_MONITOR: &str = "ssh_monitor";
const RUNNER_UPDATES: &str = "runner_updates";
const PUSH: &str = "push_outbox";
const PENDING_PUSH: &str = "state = 'pending'";
const REPOSITORY_MONITORS: &str = "repository_monitors";
const INSIGHT_EVENTS: &str = "code_insight_events";
const INSIGHT_SCHEDULES: &str = "code_insights";

async fn count(db: &impl ConnectionTrait, table: &str, predicate: &str) -> Result<i64> {
    let backend = db.get_database_backend();
    let count = if backend == DatabaseBackend::MySql {
        "CAST(COUNT(*) AS SIGNED)"
    } else {
        "COUNT(*)"
    };
    let row = db
        .query_one_raw(Statement::from_string(
            backend,
            format!("SELECT {count} AS work_count FROM {table} WHERE {predicate}"),
        ))
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(row.try_get("", "work_count")?)
}

async fn integration_choices(s: &AppState, db: &impl ConnectionTrait) -> Result<Vec<Choices>> {
    let (events, schedules) = insights::restore_candidates(db).await?;
    let mut choices = vec![
        Choices::group(
            REPOSITORY_MONITORS,
            "restore.repositoryMonitors",
            monitor::restore_count(s, db).await? as i64,
        ),
        Choices::group(INSIGHT_EVENTS, "restore.insightEvents", events as i64),
        Choices {
            entries: schedules
                .iter()
                .map(|(id, label)| Choice {
                    id: format!("{INSIGHT_SCHEDULES}:{id}"),
                    label: label.clone(),
                })
                .collect(),
            ..Choices::group(
                INSIGHT_SCHEDULES,
                "restore.insightSchedules",
                schedules.len() as i64,
            )
        },
    ];
    if let Some(row) = platform::Entity::find_by_id(1).one(db).await? {
        let ssh = Limits::read(row.monitor_config.as_deref())?
            .ssh_host_monitoring
            .unwrap_or(true);
        let runner_policy = if row.runner_auto_update != 0 {
            "connection = 'runner' AND runner_auto_update IN ('on', 'inherit')"
        } else {
            "connection = 'runner' AND runner_auto_update = 'on'"
        };
        choices.extend([
            Choices::group(
                MAIL,
                "restore.mail",
                i64::from(mail::Configuration::read(s, row.mail_config.as_deref())?.enabled),
            ),
            Choices::group(
                GEOIP,
                "restore.geoip",
                i64::from(geoip::Configuration::read(s, row.geoip_config.as_deref())?.enabled),
            ),
            Choices::group(
                SSH_MONITOR,
                "restore.sshMonitoring",
                if ssh {
                    count(db, "hosts", "connection = 'ssh'").await?
                } else {
                    0
                },
            ),
            Choices::group(
                RUNNER_UPDATES,
                "restore.runnerUpdates",
                count(db, "hosts", runner_policy)
                    .await?
                    .max(i64::from(row.runner_auto_update != 0)),
            ),
            Choices::group(
                PUSH,
                "restore.push",
                count(db, PUSH, PENDING_PUSH).await?.max(i64::from(
                    PushConfig::read(s, row.push_config.as_deref()).enabled,
                )),
            ),
        ]);
    }
    Ok(choices)
}

async fn apply_integrations(
    s: &AppState,
    tx: &DatabaseTransaction,
    approved: &mut BTreeSet<String>,
) -> Result<()> {
    let choices = integration_choices(s, tx).await?;
    let mut selected = BTreeSet::new();
    let mut schedules = BTreeSet::new();
    for group in choices.into_iter().filter(|group| group.count > 0) {
        if group.id == INSIGHT_SCHEDULES {
            for entry in group.entries {
                if approved.remove(&entry.id) {
                    let (_, id) = entry.id.split_once(':').ok_or_else(ApiError::missing)?;
                    schedules.insert(id.parse().map_err(crate::error::internal_fault)?);
                }
            }
        } else if approved.remove(group.id) {
            selected.insert(group.id);
        }
    }

    if !selected.contains(REPOSITORY_MONITORS) {
        monitor::restore_disable(s, tx).await?;
    }
    insights::restore_disable(s, tx, selected.contains(INSIGHT_EVENTS), &schedules).await?;
    if !selected.contains(PUSH) {
        super::work_state::finish_unselected(tx, PUSH, PENDING_PUSH).await?;
    }

    if let Some(row) = platform::Entity::find_by_id(1).one(tx).await? {
        let mut update: platform::ActiveModel = row.clone().into();
        if !selected.contains(PUSH) {
            let mut config = PushConfig::read(s, row.push_config.as_deref());
            if config.enabled {
                config.enabled = false;
                update.push_config = Set(Some(
                    serde_json::to_string(&config).map_err(crate::error::internal_fault)?,
                ));
            }
        }
        if !selected.contains(MAIL)
            && mail::Configuration::read(s, row.mail_config.as_deref())?.enabled
        {
            if mail::Configuration::read(s, row.mail_config.as_deref())?.required() {
                update.registration_enabled = Set(0);
            }
            update.mail_config = Set(mail::Configuration::update(
                s,
                row.mail_config.as_deref(),
                &serde_json::Map::from_iter([("mail_enabled".into(), false.into())]),
            )?);
        }
        if !selected.contains(GEOIP)
            && geoip::Configuration::read(s, row.geoip_config.as_deref())?.enabled
        {
            update.geoip_config = Set(geoip::Configuration::update(
                s,
                row.geoip_config.as_deref(),
                &serde_json::Map::from_iter([("geoip_enabled".into(), false.into())]),
            )?);
        }
        update.geoip_requested_at = Set(0);
        if !selected.contains(SSH_MONITOR) && count(tx, "hosts", "connection = 'ssh'").await? != 0 {
            let mut config = Limits::read(row.monitor_config.as_deref())?;
            config.ssh_host_monitoring = Some(false);
            update.monitor_config = Set(Some(
                serde_json::to_string(&config).map_err(crate::error::internal_fault)?,
            ));
        }
        if !selected.contains(RUNNER_UPDATES) {
            update.runner_auto_update = Set(0);
            tx.execute_unprepared(
                "UPDATE hosts SET runner_auto_update = 'off' WHERE connection = 'runner' AND runner_auto_update = 'on'",
            ).await?;
        }
        update.update(tx).await?;
    }
    Ok(())
}
