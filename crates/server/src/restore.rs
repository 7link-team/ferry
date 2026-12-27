use crate::{
    accounts::platform::Admin,
    db,
    entities::cluster_leases as records,
    error::{ApiError, Json, Result},
    i18n,
    state::AppState,
};
use axum::{
    Extension, Router,
    extract::State,
    http::{StatusCode, header},
    middleware,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use ferry_protocol::cluster::members::{Applicant, Issued};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DatabaseTransaction, EntityTrait,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, net::SocketAddr};
use tokio::{net::TcpListener, sync::watch};

#[cfg(test)]
#[path = "restore/release_tests.rs"]
mod release_tests;
mod work;
pub(crate) mod work_state;

const RECORD: &str = "restore.isolation";

#[derive(Deserialize)]
pub(crate) struct Identity {
    pub cluster_id: String,
    pub ca_certificate: String,
    pub ca_key: String,
    pub applicant: Applicant,
    pub issued: Issued,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    cluster_id: String,
    release: Option<Release>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Release {
    at: i64,
    by: i64,
    resume: BTreeSet<String>,
}

pub(crate) async fn state(db: &impl ConnectionTrait) -> anyhow::Result<Option<(String, bool)>> {
    let Some(row) = records::Entity::find_by_id(RECORD).one(db).await? else {
        return Ok(None);
    };
    let mark: Marker = serde_json::from_str(&row.value)?;
    let cluster = crate::entities::cluster_info::Entity::find_by_id(1)
        .one(db)
        .await?;
    anyhow::ensure!(
        !mark.cluster_id.is_empty() && cluster.is_some_and(|row| row.cluster_id == mark.cluster_id),
        "invalid restore isolation record"
    );
    Ok(Some((mark.cluster_id, mark.release.is_some())))
}

pub(crate) async fn deployment_reconcile_enabled(s: &AppState) -> Result<bool> {
    if s.cluster
        .as_ref()
        .is_none_or(|cluster| cluster.transport_name() != "direct")
        || records::Entity::find_by_id(RECORD)
            .one(&s.db)
            .await?
            .is_none()
    {
        return Ok(true);
    }
    Ok(
        crate::entities::scheduler_tasks::Entity::find_by_id("deployments.reconcile")
            .one(&s.db)
            .await?
            .is_some_and(|row| row.enabled != 0 && row.removed == 0),
    )
}
pub(crate) async fn prepare(
    tx: &DatabaseTransaction,
    identity: &Identity,
    node_id: i64,
    vault: &crate::vault::Vault,
) -> anyhow::Result<()> {
    prepare_inner(tx, identity, node_id, vault, false).await
}

pub(crate) async fn prepare_import(
    tx: &DatabaseTransaction,
    identity: &Identity,
    node_id: i64,
    vault: &crate::vault::Vault,
) -> anyhow::Result<()> {
    prepare_inner(tx, identity, node_id, vault, true).await
}

async fn prepare_inner(
    tx: &DatabaseTransaction,
    identity: &Identity,
    node_id: i64,
    vault: &crate::vault::Vault,
    importing: bool,
) -> anyhow::Result<()> {
    for table in [
        "file_copies",
        "cluster_tokens",
        "cluster_nodes",
        "cluster_leases",
        "worker_ids",
        "host_execution_slots",
        "deployment_fences",
        "locks",
        "runner_tokens",
        "session_refresh_tokens",
        "sessions",
        "login_guards",
        "repository_oauth_flows",
        "email_codes",
    ] {
        tx.execute_unprepared(&format!("DELETE FROM {table}"))
            .await?;
    }
    let runner_keys = if importing {
        ""
    } else {
        "runner_key_hash = '', "
    };
    tx.execute_unprepared(&format!(
        "UPDATE hosts SET {runner_keys}enroll_token = '', enroll_token_hash = '', \
         state = 'offline' WHERE connection = 'runner'"
    ))
    .await?;
    crate::scheduler::leader::seed(tx).await?;
    work_state::prepare(tx).await?;
    if importing {
        for (table, predicate) in [
            ("pipeline_runs", "state = 'queued'"),
            ("workflow_executions", "state = 'queued'"),
            ("cron_runs", "state = 'queued'"),
            ("push_outbox", "state = 'pending'"),
        ] {
            work_state::finish_unselected(tx, table, predicate).await?;
        }
    }
    work_state::finish_unselected(
        tx,
        "notification_deliveries",
        "state IN ('pending', 'retry', 'retrying')",
    )
    .await?;
    crate::hosts::runner::prepare_restore(tx).await?;
    clear_interrupted_integrations(tx).await?;
    crate::members::install_restored_member(tx, identity, node_id, vault, importing).await?;
    let now = db::now();
    records::Entity::insert(records::ActiveModel {
        name: Set(RECORD.into()),
        value: Set(serde_json::to_string(&Marker {
            cluster_id: identity.cluster_id.clone(),
            release: None,
        })?),
        revision: Set(1),
        fence: Set(String::new()),
        member: Set(String::new()),
        expires_at: Set(i64::MAX),
        expires_by: Set(0),
        created_at: Set(now),
        created_by: Set(0),
        updated_at: Set(now),
        updated_by: Set(0),
    })
    .exec(tx)
    .await?;
    Ok(())
}

pub(crate) async fn release_import(
    db: &sea_orm::DatabaseConnection,
    cluster_id: &str,
    at: i64,
) -> anyhow::Result<()> {
    let tx = db.begin().await?;
    let record = records::Entity::find_by_id(RECORD)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut marker: Marker = serde_json::from_str(&record.value)?;
    anyhow::ensure!(
        marker.cluster_id == cluster_id,
        "import isolation identity differs"
    );
    if let Some(release) = &marker.release {
        anyhow::ensure!(
            release.at == at && release.by == 0,
            "import activation differs"
        );
        return Ok(());
    }
    marker.release = Some(Release {
        at,
        by: 0,
        resume: BTreeSet::new(),
    });
    let mut record: records::ActiveModel = record.into();
    record.value = Set(serde_json::to_string(&marker)?);
    record.updated_at = Set(at);
    record.updated_by = Set(0);
    record.update(&tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn clear_interrupted_integrations(tx: &DatabaseTransaction) -> anyhow::Result<()> {
    use crate::entities::{marketplace_sources as feeds, repository_connections as connections};
    use sea_orm::{ColumnTrait, QueryFilter, sea_query::Expr};
    let message = |key| i18n::store_message(&i18n::Message::new(key));
    feeds::Entity::update_many()
        .col_expr(feeds::Column::State, Expr::value("failed"))
        .col_expr(
            feeds::Column::LastError,
            Expr::value(message("marketplace.interrupted")),
        )
        .col_expr(feeds::Column::SyncOwner, Expr::value(""))
        .col_expr(feeds::Column::SyncLeaseUntil, Expr::value(0))
        .filter(feeds::Column::State.eq("syncing"))
        .exec(tx)
        .await?;
    connections::Entity::update_many()
        .col_expr(connections::Column::State, Expr::value("reauthorize"))
        .col_expr(
            connections::Column::LastError,
            Expr::value(message("repository.authorization.interrupted")),
        )
        .filter(connections::Column::State.eq("refreshing"))
        .exec(tx)
        .await?;
    Ok(())
}
async fn status(State(s): State<AppState>, Admin(admin): Admin) -> Result<Json<Value>> {
    admin.require_session()?;
    Ok(Json(
        json!({"isolated": true, "work": work::choices(&s).await?}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    old_installation_off: bool,
    resume: BTreeSet<String>,
}

async fn release(
    State(s): State<AppState>,
    Extension(restart): Extension<watch::Sender<bool>>,
    admin: Admin,
    Json(approval): Json<Approval>,
) -> Result<Json<Value>> {
    admin.0.require_session()?;
    if !approval.old_installation_off {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            i18n::Message::new("restore.confirm"),
        ));
    }
    let tx = s.db.begin().await?;
    crate::accounts::platform::lock(&tx).await?;
    crate::accounts::platform::check_admin(&tx, &admin).await?;
    release_work(&s, &tx, i64::from(admin.0.user.id), approval.resume).await?;
    tx.commit().await?;
    restart.send_replace(true);
    Ok(Json(json!({"restarting": true})))
}

async fn release_work(
    s: &AppState,
    tx: &DatabaseTransaction,
    by: i64,
    resume: BTreeSet<String>,
) -> Result<()> {
    let record = records::Entity::find_by_id(RECORD)
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut marker: Marker =
        serde_json::from_str(&record.value).map_err(crate::error::internal_fault)?;
    if marker.release.is_some() {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            i18n::Message::new("restore.released"),
        ));
    }
    work::apply_choices(s, tx, &resume).await?;
    let now = db::now();
    marker.release = Some(Release {
        at: now,
        by,
        resume,
    });
    let mut record: records::ActiveModel = record.into();
    record.value = Set(serde_json::to_string(&marker).map_err(crate::error::internal_fault)?);
    record.updated_at = Set(now);
    record.updated_by = Set(by);
    record.update(tx).await?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct SignIn;

fn router(s: AppState, cluster_id: String, restart: watch::Sender<bool>) -> Router {
    Router::new()
        .route(
            "/api/ready",
            get(move || async move {
                Json(json!({"ready": true, "restoring": true, "cluster_id": cluster_id}))
            }),
        )
        .route("/api/restore/login", post(crate::accounts::auth::login))
        .route("/api/restore/otp", post(crate::accounts::otp::login))
        .route("/api/restore", get(status))
        .route("/api/restore/release", post(release))
        .route(
            "/restore.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("restore/page.js"),
                )
            }),
        )
        .fallback(|request: axum::extract::Request| async move {
            if request.uri().path().starts_with("/api/") {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            page().into_response()
        })
        .layer(Extension(SignIn))
        .layer(Extension(restart))
        .layer(Extension(crate::accounts::auth::TrustedProxies::default()))
        .layer(middleware::from_fn(crate::guard))
        .layer(middleware::from_fn(i18n::middleware))
        .with_state(s)
}

pub(crate) async fn serve(
    s: AppState,
    listener: TcpListener,
    cluster_id: String,
) -> anyhow::Result<()> {
    let (restart, mut receiver) = watch::channel(false);
    axum::serve(
        listener,
        router(s, cluster_id, restart).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = crate::shutdown() => {},
            _ = receiver.wait_for(|restart| *restart) => {},
        }
    })
    .await?;
    Ok(())
}

pub(crate) async fn handover(listener: TcpListener, cluster_id: String) -> anyhow::Result<()> {
    // Only the node program can reconnect us to the ordinary network.
    let app = Router::new()
        .route("/api/ready", get(move || async move {
            Json(json!({
                "ready": true, "restoring": false, "restore_released": true, "cluster_id": cluster_id
            }))
        }))
        .fallback(|| async { StatusCode::SERVICE_UNAVAILABLE });
    axum::serve(listener, app)
        .with_graceful_shutdown(crate::shutdown())
        .await?;
    Ok(())
}

fn page() -> Html<String> {
    let text = i18n::message;
    Html(format!(
        include_str!("restore/page.html"),
        lang = i18n::current_locale().tag(),
        title = text("restore.title"),
        instruction = text("restore.instruction"),
        email = text("restore.email"),
        password = text("restore.password"),
        otp = text("restore.otp"),
        recovery_code = text("restore.recoveryCode"),
        login = text("restore.login"),
        choose = text("restore.choose"),
        select_all = text("restore.selectAll"),
        empty_work = text("restore.emptyWork"),
        confirm = text("restore.confirm"),
        release = text("restore.release"),
        restarting = text("restore.restarting"),
        failed = text("restore.failed"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower_service::Service;

    #[tokio::test]
    async fn isolated_router_rejects_normal_and_internal_routes() {
        let (_dir, state) = crate::agents::tests::setup().await;
        let (restart, _) = watch::channel(false);
        let mut app = router(state, "test-cluster".into(), restart);
        for (method, path, expected) in [
            ("GET", "/api/ready", StatusCode::OK),
            ("GET", "/", StatusCode::OK),
            ("GET", "/en-US/platform/ferry-system", StatusCode::OK),
            (
                "GET",
                "/api/platform/ferry-system/overview",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            ("GET", "/api/restore", StatusCode::UNAUTHORIZED),
            (
                "GET",
                "/api/runners/connect",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "GET",
                "/api/client-updates",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "POST",
                "/api/repository-events/1",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "POST",
                "/api/internal/cluster/sync",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            ("POST", "/api/restore/release", StatusCode::UNAUTHORIZED),
        ] {
            let response = app
                .call(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::HOST, "localhost")
                        .header("x-ferry-request", "1")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{method} {path}");
            if path == "/en-US/platform/ferry-system" {
                let body = axum::body::to_bytes(response.into_body(), 32 * 1024)
                    .await
                    .unwrap();
                let html = std::str::from_utf8(&body).unwrap();
                assert!(html.contains(&format!("<h1>{}</h1>", i18n::message("restore.title"))));
                assert!(html.contains(&i18n::message("restore.instruction")));
                assert!(html.contains("id=\"release\""));
            }
        }
    }

    #[tokio::test]
    async fn malformed_marker_fails_closed() {
        let (_dir, s) = crate::agents::tests::setup().await;
        assert_eq!(state(&s.db).await.unwrap(), None);
        records::Entity::insert(records::ActiveModel {
            name: Set(RECORD.into()),
            value: Set("corrupt".into()),
            revision: Set(1),
            fence: Set(String::new()),
            member: Set(String::new()),
            expires_at: Set(i64::MAX),
            expires_by: Set(0),
            created_at: Set(0),
            created_by: Set(0),
            updated_at: Set(0),
            updated_by: Set(0),
        })
        .exec(&s.db)
        .await
        .unwrap();
        assert!(state(&s.db).await.is_err());
    }

    #[tokio::test]
    async fn only_selected_work_is_resumed() {
        let (_dir, s) = crate::agents::tests::setup().await;
        s.db.execute_unprepared(
            "INSERT INTO scheduler_tasks \
             (key,enabled,schedule_kind,schedule,timezone,routing,timeout_ms,max_retries,\
              retry_delay_ms,log_success,params,next_trigger_at,assignment,removed,version,updated_at,updated_by) \
             VALUES ('chosen',1,'cron','* * * * *','UTC','leader',1000,0,0,0,'{}',1,'[]',0,1,0,0), \
                    ('other',1,'cron','* * * * *','UTC','leader',1000,0,0,0,'{}',1,'[]',0,1,0,0)",
        ).await.unwrap();
        let tx = s.db.begin().await.unwrap();
        assert!(
            work::apply_choices(&s, &tx, &BTreeSet::from(["scheduler_tasks:missing".into()]))
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        let tx = s.db.begin().await.unwrap();
        work::apply_choices(&s, &tx, &BTreeSet::from(["scheduler_tasks:chosen".into()]))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        use crate::entities::scheduler_tasks::Entity as Tasks;
        assert_eq!(
            Tasks::find_by_id("chosen")
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .enabled,
            1
        );
        assert_eq!(
            Tasks::find_by_id("other")
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .enabled,
            0
        );
    }

    #[tokio::test]
    async fn restore_sets_identity_and_isolation_in_one_transaction() {
        use crate::entities::{cluster_info, cluster_nodes};
        let (_dir, s) = crate::agents::tests::setup().await;
        cluster_info::Entity::insert(cluster_info::ActiveModel {
            id: Set(1),
            cluster_id: Set("old".into()),
            ca_certificate: Set("old certificate".into()),
            spec: Set("old spec".into()),
            version: Set(8),
            created_at: Set(0),
            created_by: Set(0),
            updated_at: Set(0),
            updated_by: Set(0),
        })
        .exec(&s.db)
        .await
        .unwrap();
        let identity = Identity {
            cluster_id: "new".into(),
            ca_certificate: "new certificate".into(),
            ca_key: "fixture CA key".into(),
            applicant: Applicant {
                name: "Restored host".into(),
                place: ferry_protocol::cluster::members::Place {
                    private: vec!["192.0.2.1".parse().unwrap()],
                    public: Vec::new(),
                    port: 443,
                    cluster_port: 7443,
                },
                domain: None,
                public_key: "fixture".into(),
                host_token: ferry_protocol::cluster::Secret("a".repeat(64)),
            },
            issued: Issued {
                certificate: "leaf".into(),
                serial: "serial".into(),
                valid_until: i64::MAX,
            },
        };
        let tx = s.db.begin().await.unwrap();
        prepare(&tx, &identity, 42, &s.vault).await.unwrap();
        assert_eq!(state(&tx).await.unwrap(), Some(("new".into(), false)));
        let member = cluster_nodes::Entity::find_by_id(42)
            .one(&tx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(member.certificate_serial, identity.issued.serial);
        tx.rollback().await.unwrap();
        assert_eq!(state(&s.db).await.unwrap(), None);
        assert_eq!(
            cluster_info::Entity::find_by_id(1)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .cluster_id,
            "old"
        );
    }
}
