//! `GET /dashboard/statistics`: execution trends for the workspace dashboard.
//! Every part is counted only when the caller may read its resource. Rows are
//! grouped by quarter hour in SQL, the finest step any time zone needs, and
//! folded into the workspace's calendar days here.
use crate::{
    accounts::{workspace, workspace::Scope},
    db,
    entities::{
        alert_events, cron_runs, deployment_revisions, pipeline_runs, work_items,
        workflow_executions,
    },
    error::{ApiError, Json, Query, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use chrono::{Datelike, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use sea_orm::{
    ColumnTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter, QuerySelect,
    sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const TOP: usize = 5;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default)]
    days: Option<i64>,
}

/// (quarter hour, state, rows, rows with a duration, total duration ms)
type Bucket = (i64, String, i64, i64, i64);

/// The calendar window and the equally long one before it.
struct Window {
    zone: Tz,
    first: NaiveDate,
    days: i64,
}

impl Window {
    fn new(zone: Tz, now: i64, days: i64) -> Result<Self> {
        let today = local(zone, now)?.date_naive();
        Ok(Self {
            zone,
            first: today - chrono::Duration::days(days - 1),
            days,
        })
    }
    /// A query bound no later than the first local midnight of both windows.
    fn since(&self) -> i64 {
        (self.first - chrono::Duration::days(self.days + 1))
            .and_time(chrono::NaiveTime::MIN)
            .and_utc()
            .timestamp_millis()
    }
    /// Day offset from the window's first day; negative in the previous one.
    fn day(&self, at: i64) -> Result<i64> {
        Ok((local(self.zone, at)?.date_naive() - self.first).num_days())
    }
}

fn local(zone: Tz, at: i64) -> Result<chrono::DateTime<Tz>> {
    Utc.timestamp_millis_opt(at)
        .single()
        .map(|time| time.with_timezone(&zone))
        .ok_or_else(ApiError::missing)
}

fn outcome(state: &str) -> usize {
    match state {
        "succeeded" => 0,
        "failed" | "timed_out" => 1,
        _ => 2,
    }
}

/// One execution kind: per-day outcomes and durations, plus previous totals.
struct Series {
    outcomes: [Vec<i64>; 3],
    durations: Vec<(i64, i64)>,
    previous: [i64; 3],
}

impl Series {
    fn fold(window: &Window, rows: &[Bucket], heatmap: &mut [Vec<i64>]) -> Result<Self> {
        let days = window.days as usize;
        let mut series = Self {
            outcomes: std::array::from_fn(|_| vec![0; days]),
            durations: vec![(0, 0); days],
            previous: [0; 3],
        };
        for (at, state, count, timed, total) in rows {
            let day = window.day(*at)?;
            let kind = outcome(state);
            if (0..window.days).contains(&day) {
                series.outcomes[kind][day as usize] += count;
                if kind == 0 {
                    let slot = &mut series.durations[day as usize];
                    *slot = (slot.0 + timed, slot.1 + total);
                }
                let time = local(window.zone, *at)?;
                heatmap[time.weekday().num_days_from_monday() as usize][time.hour() as usize] +=
                    count;
            } else if (-window.days..0).contains(&day) {
                series.previous[kind] += count;
            }
        }
        Ok(series)
    }
    fn json(&self) -> Value {
        let average = |&(count, total): &(i64, i64)| (count > 0).then(|| total / count);
        json!({
            "succeeded": self.outcomes[0], "failed": self.outcomes[1], "other": self.outcomes[2],
            // Successful runs only; a day without any has no average.
            "duration_ms": self.durations.iter().map(average).collect::<Vec<_>>(),
            "duration_total": {"count": self.durations.iter().map(|row| row.0).sum::<i64>(),
                "ms": self.durations.iter().map(|row| row.1).sum::<i64>()},
            "previous": {"succeeded": self.previous[0], "failed": self.previous[1], "other": self.previous[2]},
        })
    }
}

/// SUM is NUMERIC on PostgreSQL and DECIMAL on MySQL, so it is cast back.
fn sum(db: &DatabaseConnection, value: &str) -> sea_orm::sea_query::SimpleExpr {
    let integer = if db.get_database_backend() == DbBackend::MySql {
        "SIGNED"
    } else {
        "BIGINT"
    };
    Expr::cust(format!(
        "CAST(SUM(CASE WHEN started_at > 0 AND finished_at >= started_at THEN {value} ELSE 0 END) AS {integer})"
    ))
}

const QUARTER: &str = "created_at - created_at % 900000";

macro_rules! buckets {
    ($s:expr, $scope:expr, $entity:ident, $since:expr) => {
        $entity::Entity::find()
            .select_only()
            .column_as(Expr::cust(QUARTER), "bucket")
            .column($entity::Column::State)
            .column_as($entity::Column::Id.count(), "total")
            .column_as(sum(&$s.db, "1"), "timed")
            .column_as(sum(&$s.db, "finished_at - started_at"), "duration")
            .filter($entity::Column::WorkspaceId.eq($scope.workspace_id))
            .filter($entity::Column::CreatedAt.gte($since))
            .group_by(Expr::cust(QUARTER))
            .group_by($entity::Column::State)
            .into_tuple::<Bucket>()
            .all(&$s.db)
            .await?
    };
}

pub async fn statistics(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    scope.require("dashboard.read")?;
    let days = params.days.unwrap_or(30);
    if ![7, 30, 90].contains(&days) {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("dashboard.daysInvalid"),
        ));
    }
    Ok(Json(statistics_at(&s, &scope, days, db::now()).await?))
}

async fn statistics_at(s: &AppState, scope: &Scope, days: i64, now: i64) -> Result<Value> {
    let zone = workspace::business_timezone(&s.db, scope.workspace_id)
        .await?
        .unwrap_or(Tz::UTC);
    let window = Window::new(zone, now, days)?;
    let since = window.since();
    let can = |permission: &str| scope.permissions.contains(permission);
    let mut heatmap = vec![vec![0_i64; 24]; 7];
    let mut series = serde_json::Map::new();
    macro_rules! series {
        ($entity:ident, $key:literal, $permission:literal) => {
            if can($permission) {
                let rows = buckets!(s, scope, $entity, since);
                series.insert(
                    $key.into(),
                    Series::fold(&window, &rows, &mut heatmap)?.json(),
                );
            }
        };
    }
    series!(pipeline_runs, "pipeline-runs", "pipelines.read");
    series!(
        deployment_revisions,
        "deployment-revisions",
        "deployments.read"
    );
    series!(workflow_executions, "workflow-executions", "workflows.read");
    series!(cron_runs, "cron-runs", "cron-jobs.read");

    let alerts = if can("alerts.read") {
        let bucket = "triggered_at - triggered_at % 900000";
        let rows = alert_events::Entity::find()
            .select_only()
            .column_as(Expr::cust(bucket), "bucket")
            .column_as(alert_events::Column::Id.count(), "total")
            .filter(alert_events::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(alert_events::Column::TriggeredAt.gte(since))
            .group_by(Expr::cust(bucket))
            .into_tuple::<(i64, i64)>()
            .all(&s.db)
            .await?;
        let mut daily = vec![0_i64; days as usize];
        for (at, count) in rows {
            let day = window.day(at)?;
            if (0..days).contains(&day) {
                daily[day as usize] += count;
            }
        }
        Some(daily)
    } else {
        None
    };

    let work = if can("collaboration.read") {
        Some(
            work_items::Entity::find()
                .select_only()
                .column(work_items::Column::Status)
                .column_as(work_items::Column::Id.count(), "total")
                .filter(work_items::Column::WorkspaceId.eq(scope.workspace_id))
                .filter(work_items::Column::DeletedAt.eq(0))
                .group_by(work_items::Column::Status)
                .into_tuple::<(String, i64)>()
                .all(&s.db)
                .await?
                .into_iter()
                .collect::<BTreeMap<_, _>>(),
        )
    } else {
        None
    };

    let failing = if can("pipelines.read") {
        // Exact start of the window: this list is not folded by day.
        let start = window
            .zone
            .from_local_datetime(&window.first.and_time(chrono::NaiveTime::MIN))
            .earliest()
            .map_or(since, |time| time.timestamp_millis());
        let rows = pipeline_runs::Entity::find()
            .select_only()
            .column(pipeline_runs::Column::PipelineId)
            .column_as(pipeline_runs::Column::PipelineName.max(), "name")
            .column(pipeline_runs::Column::State)
            .column_as(pipeline_runs::Column::Id.count(), "total")
            .filter(pipeline_runs::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(pipeline_runs::Column::CreatedAt.gte(start))
            .group_by(pipeline_runs::Column::PipelineId)
            .group_by(pipeline_runs::Column::State)
            .into_tuple::<(i64, String, String, i64)>()
            .all(&s.db)
            .await?;
        let mut pipelines = BTreeMap::<i64, (String, i64, i64)>::new();
        for (id, name, state, count) in rows {
            let row = pipelines.entry(id).or_default();
            row.0 = name.max(std::mem::take(&mut row.0));
            row.1 += count;
            if outcome(&state) == 1 {
                row.2 += count;
            }
        }
        let mut rows: Vec<_> = pipelines.into_iter().filter(|(_, row)| row.2 > 0).collect();
        rows.sort_by_key(|(id, row)| (std::cmp::Reverse(row.2), *id));
        Some(
            rows.into_iter()
                .take(TOP)
                .map(|(id, (name, total, failed))| json!({"id":Id::from(id),"name":name,"total":total,"failed":failed}))
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    let dates: Vec<String> = window
        .first
        .iter_days()
        .take(days as usize)
        .map(|day| day.format("%Y-%m-%d").to_string())
        .collect();
    Ok(json!({
        "timezone": zone.name(), "dates": dates, "series": series, "heatmap": heatmap,
        "alerts": alerts, "work_items": work, "failing_pipelines": failing, "as_of": now,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::{admin, setup};
    use sea_orm::ConnectionTrait;

    /// 2026-11-10 (Tuesday) 17:00 UTC is already Wednesday in Kuala Lumpur.
    const NOW: i64 = 1_794_330_000_000;

    async fn run(s: &AppState, id: i64, workspace: i64, state: &str, at: i64, ms: i64) {
        let row = cron_runs::Model {
            id,
            workspace_id: workspace,
            job_id: 1,
            job_name: "job".into(),
            scope: "workspace".into(),
            config: "{}".into(),
            target_kind: "host".into(),
            target_ref: 1,
            state: state.into(),
            trigger_kind: "schedule".into(),
            triggered_by: 1,
            scheduled_at: at,
            started_at: at,
            finished_at: at + ms,
            attempt: 1,
            output: String::new(),
            downstream_id: 0,
            downstream_kind: String::new(),
            version: 1,
            created_at: at,
            updated_at: at,
            node: 0,
            node_boot: String::new(),
        };
        use sea_orm::IntoActiveModel;
        cron_runs::Entity::insert(row.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn executions_fold_into_workspace_days_and_the_previous_window() {
        let (_dir, s) = setup().await;
        s.db.execute_unprepared("UPDATE workspaces SET timezone='Asia/Kuala_Lumpur' WHERE id=1")
            .await
            .unwrap();
        let hour = 3_600_000;
        run(&s, 1, 1, "succeeded", NOW, 2_000).await;
        run(&s, 2, 1, "succeeded", NOW + 60_000, 4_000).await;
        run(&s, 3, 1, "failed", NOW - 2 * hour, 9_000).await;
        run(&s, 4, 1, "skipped", NOW - 24 * hour, 0).await;
        run(&s, 5, 1, "failed", NOW - 8 * 24 * hour, 1_000).await;
        run(&s, 6, 1, "failed", NOW - 40 * 24 * hour, 1_000).await;
        run(&s, 7, 2, "failed", NOW, 1_000).await;
        let value = statistics_at(&s, &admin(1), 7, NOW + hour).await.unwrap();
        assert_eq!(value["timezone"], "Asia/Kuala_Lumpur");
        assert_eq!(value["dates"][0], "2026-11-05");
        assert_eq!(value["dates"][6], "2026-11-11");
        let cron = &value["series"]["cron-runs"];
        assert_eq!(cron["succeeded"], json!([0, 0, 0, 0, 0, 0, 2]));
        assert_eq!(cron["failed"], json!([0, 0, 0, 0, 0, 1, 0]));
        assert_eq!(cron["other"], json!([0, 0, 0, 0, 0, 1, 0]));
        assert_eq!(cron["duration_ms"][6], 3_000);
        assert!(cron["duration_ms"][5].is_null());
        assert_eq!(cron["previous"]["failed"], 1);
        // Wednesday 01:00 and Tuesday 23:00 local time.
        assert_eq!(value["heatmap"][2][1], 2);
        assert_eq!(value["heatmap"][1][23], 1);
    }

    #[tokio::test]
    async fn each_part_needs_its_own_read_permission() {
        let (_dir, s) = setup().await;
        let mut scope = admin(1);
        scope.permissions = ["dashboard.read".to_owned()].into_iter().collect();
        let value = statistics_at(&s, &scope, 30, NOW).await.unwrap();
        assert_eq!(value["series"], json!({}));
        for part in ["alerts", "work_items", "failing_pipelines"] {
            assert!(value[part].is_null(), "{part}");
        }
        scope.permissions.clear();
        assert!(
            statistics(State(s.clone()), scope, Query(Params::default()))
                .await
                .is_err()
        );
        assert!(
            statistics(State(s), admin(1), Query(Params { days: Some(9999) }))
                .await
                .is_err()
        );
    }
}
