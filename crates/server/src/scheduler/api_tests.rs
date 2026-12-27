use super::*;
use crate::{
    accounts::auth::{Account, User},
    entities::{activity, cron_jobs as jobs, cron_runs, users, workspace_members, workspace_roles},
};
use axum::http::StatusCode;
use sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter};

async fn setup() -> (tempfile::TempDir, AppState) {
    let (dir, s) = crate::agents::tests::setup().await;
    crate::scheduler::leader::seed(&s.db).await.unwrap();
    users::Entity::insert(
        users::Model {
            id: 9,
            email: "admin@example.invalid".into(),
            name: "Platform Admin".into(),
            password_hash: "test".into(),
            last_login_at: None,
            last_login_ip: None,
            is_superadmin: 1,
            version: 1,
            active: 1,
            created_at: 0,
            updated_at: 0,
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    // The fixture's members point at role 1; give it every permission.
    let all: Vec<&str> = crate::accounts::workspace::PERMISSIONS
        .iter()
        .map(|p| p.0)
        .collect();
    workspace_roles::Entity::insert(
        workspace_roles::Model {
            id: 1,
            workspace_id: 1,
            name: "Owner".into(),
            permissions: serde_json::to_string(&all).unwrap(),
            builtin: 1,
            created_at: 0,
            updated_at: 0,
            version: 1,
        }
        .into_active_model(),
    )
    .exec(&s.db)
    .await
    .unwrap();
    (dir, s)
}

fn admin(id: i64) -> Admin {
    Admin(Account {
        user: User {
            id: id.into(),
            email: format!("user{id}@example.invalid"),
            name: if id == 9 {
                "Platform Admin".into()
            } else {
                format!("Owner {id}")
            },
            is_superadmin: true,
        },
        session_id: 1.into(),
        token_id: None,
        token_workspace: None,
    })
}

async fn job(s: &AppState, id: i64) -> jobs::Model {
    let config = crate::cron_jobs::tests::body("0 9 * * *", "UTC");
    let row = jobs::Model {
        id,
        workspace_id: 1,
        name: format!("job {id}"),
        description: String::new(),
        scope: "host".into(),
        config: serde_json::to_string(&config).unwrap(),
        target_kind: "host".into(),
        target_ref: 1,
        enabled: 1,
        run_as: 1,
        run_as_name: "Owner 1".into(),
        next_run_at: 0,
        version: 1,
        created_at: 0,
        updated_at: 0,
    };
    jobs::Entity::insert(row.clone().into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    row
}

fn status(error: ApiError) -> StatusCode {
    axum::response::IntoResponse::into_response(error).status()
}

fn query(pairs: &[(&str, &str)]) -> Query<HashMap<String, String>> {
    Query(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    )
}

#[tokio::test]
async fn non_admin_is_forbidden() {
    let (_dir, s) = setup().await;
    // The session claims superadmin, the account row does not.
    let error = overview(State(s.clone()), admin(2)).await.unwrap_err();
    assert_eq!(status(error), StatusCode::FORBIDDEN);
    let error = list_tasks(State(s), admin(2), query(&[]))
        .await
        .unwrap_err();
    assert_eq!(status(error), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn builtin_update_rejects_disallowed_routing_and_short_interval() {
    let (_dir, s) = setup().await;
    let patch =
        |body: serde_json::Value| Json(serde_json::from_value::<BuiltinPatch>(body).unwrap());
    let error = update_builtin(
        State(s.clone()),
        admin(9),
        Path("alerts.evaluate".into()),
        patch(json!({"version":1,"routing":"first"})),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::BAD_REQUEST);
    let error = update_builtin(
        State(s.clone()),
        admin(9),
        Path("retention.prune".into()),
        patch(json!({"version":1,"schedule_kind":"interval","schedule":"1000"})),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::BAD_REQUEST);
    let error = update_builtin(
        State(s.clone()),
        admin(9),
        Path("retention.prune".into()),
        patch(json!({"version":1,"params":{"unknown":1}})),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::BAD_REQUEST);
    let error = update_builtin(
        State(s.clone()),
        admin(9),
        Path("retention.prune".into()),
        patch(json!({"version":7,"enabled":false})),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::CONFLICT);
    let Json(done) = update_builtin(
        State(s.clone()),
        admin(9),
        Path("retention.prune".into()),
        patch(json!({"version":1,"routing":"round_robin","schedule":"120000"})),
    )
    .await
    .unwrap();
    assert_eq!(done["version"], 2);
    let audits = activity::Entity::find()
        .filter(activity::Column::WorkspaceId.eq(0))
        .filter(activity::Column::Action.eq("scheduler-task-update"))
        .count(&s.db)
        .await
        .unwrap();
    assert_eq!(audits, 1);
}

#[tokio::test]
async fn workspace_schedule_edit_keeps_run_as_and_audits_as_platform() {
    let (_dir, s) = setup().await;
    job(&s, 50).await;
    let Json(done) = update_workspace(
        State(s.clone()),
        admin(9),
        Path(50.into()),
        Json(WorkspacePatch {
            version: 1,
            enabled: Some(false),
            schedule: Some("30 8 * * *".into()),
            timezone: Some("Asia/Shanghai".into()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(done["version"], 2);
    let row = jobs::Entity::find_by_id(50)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((row.run_as, row.enabled, row.next_run_at), (1, 0, 0));
    let config: crate::cron_jobs::Body = serde_json::from_str(&row.config).unwrap();
    assert_eq!(
        (
            config.schedule.as_str(),
            config.timezone.as_str(),
            config.enabled
        ),
        ("30 8 * * *", "Asia/Shanghai", false)
    );
    let workspace: Vec<activity::Model> = activity::Entity::find()
        .filter(activity::Column::WorkspaceId.eq(1))
        .all(&s.db)
        .await
        .unwrap();
    assert_eq!(workspace.len(), 1);
    assert_eq!(workspace[0].action, "schedule-update");
    assert_eq!(workspace[0].actor_id, 9);
    let details: serde_json::Value = serde_json::from_str(&workspace[0].details).unwrap();
    assert_eq!(details["by"], "platform");
    let platform = activity::Entity::find()
        .filter(activity::Column::WorkspaceId.eq(0))
        .count(&s.db)
        .await
        .unwrap();
    assert_eq!(platform, 1);
    // A stale version is refused.
    let error = update_workspace(
        State(s),
        admin(9),
        Path(50.into()),
        Json(WorkspacePatch {
            version: 1,
            enabled: Some(true),
            schedule: None,
            timezone: None,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::CONFLICT);
}

#[tokio::test]
async fn run_once_is_refused_when_run_as_lost_permission() {
    let (_dir, s) = setup().await;
    job(&s, 51).await;
    workspace_members::Entity::delete_many()
        .filter(workspace_members::Column::UserId.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let error = run_workspace(State(s.clone()), admin(9), Path(51.into()))
        .await
        .unwrap_err();
    assert_eq!(status(error), StatusCode::FORBIDDEN);
    assert_eq!(cron_runs::Entity::find().count(&s.db).await.unwrap(), 0);
}

#[tokio::test]
async fn run_once_runs_as_run_as() {
    let (_dir, s) = setup().await;
    job(&s, 52).await;
    let (code, Json(done)) = run_workspace(State(s.clone()), admin(9), Path(52.into()))
        .await
        .unwrap();
    assert_eq!(code, StatusCode::ACCEPTED);
    let runs = cron_runs::Entity::find().all(&s.db).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(done["id"], runs[0].id.to_string());
    // The run executes as run_as: execution builds its scope from triggered_by.
    assert_eq!(
        (runs[0].triggered_by, runs[0].trigger_kind.as_str()),
        (1, "manual")
    );
    // The administrator who asked is recorded in the scheduler log.
    let record = crate::entities::scheduler_runs::Entity::find()
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            record.task_kind.as_str(),
            record.trigger.as_str(),
            record.triggered_by,
            record.ref_id,
            record.job_id
        ),
        ("workspace", "manual", 9, runs[0].id, 52)
    );
    let row = jobs::Entity::find_by_id(52)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.run_as, 1);
    let workspace = activity::Entity::find()
        .filter(activity::Column::WorkspaceId.eq(1))
        .filter(activity::Column::Action.eq("run-now"))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(workspace.actor_id, 9);
}

#[tokio::test]
async fn resident_tasks_cannot_run_once() {
    let (_dir, s) = setup().await;
    s.scheduler.set_active(true);
    let error = run_builtin(
        State(s.clone()),
        admin(9),
        Path("alerts.evaluate".into()),
        Json(RunBody::default()),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::BAD_REQUEST);
    let params = json!({"snapshot":"queued-parameter-fixture"});
    crate::entities::scheduler_tasks::Entity::update_many()
        .col_expr(
            crate::entities::scheduler_tasks::Column::Params,
            Expr::value(params.to_string()),
        )
        .filter(crate::entities::scheduler_tasks::Column::Key.eq("retention.prune"))
        .exec(&s.db)
        .await
        .unwrap();
    let (code, _) = run_builtin(
        State(s.clone()),
        admin(9),
        Path("retention.prune".into()),
        Json(RunBody::default()),
    )
    .await
    .unwrap();
    assert_eq!(code, StatusCode::ACCEPTED);
    let run = crate::entities::scheduler_runs::Entity::find()
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            run.task_key.as_str(),
            run.trigger.as_str(),
            run.triggered_by
        ),
        ("retention.prune", "manual", 9)
    );
    let sealed = run.sealed_params.as_deref().unwrap();
    assert!(!sealed.contains("queued-parameter-fixture"));
    assert_eq!(
        s.vault
            .open_secret(sealed, &format!("scheduler-run:{}", run.id))
            .unwrap(),
        params.to_string()
    );
}

#[tokio::test]
async fn tasks_page_spans_builtin_then_workspace() {
    let (_dir, s) = setup().await;
    for id in [60, 61, 62] {
        job(&s, id).await;
    }
    let Json(page) = list_tasks(
        State(s),
        admin(9),
        query(&[("page", "2"), ("page_size", "10")]),
    )
    .await
    .unwrap();
    assert_eq!(page["total"], 16);
    let items = page["items"].as_array().unwrap();
    let kinds: Vec<&str> = items
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "builtin",
            "builtin",
            "builtin",
            "workspace",
            "workspace",
            "workspace"
        ]
    );
    assert_eq!(items[3]["workspace_name"], "Workspace 1");
    assert_eq!(items[3]["routing"], "claim");
}

#[tokio::test]
async fn manual_builtin_run_is_refused_while_the_scheduler_is_off() {
    let (_dir, s) = setup().await;
    let error = run_builtin(
        State(s.clone()),
        admin(9),
        Path("retention.prune".into()),
        Json(RunBody::default()),
    )
    .await
    .unwrap_err();
    assert_eq!(status(error), StatusCode::CONFLICT);
    assert_eq!(
        crate::entities::scheduler_runs::Entity::find()
            .count(&s.db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn workspace_runs_in_the_log_show_their_cron_run_state() {
    let (_dir, s) = setup().await;
    job(&s, 53).await;
    let (_, Json(done)) = run_workspace(State(s.clone()), admin(9), Path(53.into()))
        .await
        .unwrap();
    let run: i64 = done["id"].as_str().unwrap().parse().unwrap();
    cron_runs::Entity::update_many()
        .col_expr(
            cron_runs::Column::State,
            sea_orm::sea_query::Expr::value("failed"),
        )
        .col_expr(
            cron_runs::Column::Output,
            sea_orm::sea_query::Expr::value("exit 1"),
        )
        .filter(cron_runs::Column::Id.eq(run))
        .exec(&s.db)
        .await
        .unwrap();
    let Json(page) = list_runs(
        State(s.clone()),
        admin(9),
        query(&[("task_kind", "workspace")]),
    )
    .await
    .unwrap();
    assert_eq!(page["items"][0]["state"], "failed");
    let Json(view) = overview(State(s), admin(9)).await.unwrap();
    assert_eq!(view["runs_24h"]["failed"], 1);
}
