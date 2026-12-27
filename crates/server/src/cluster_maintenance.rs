//! The node program owns the persistent fence on the read-only socket mount.
use crate::{i18n, schema};
use anyhow::Context;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use sea_orm::{DatabaseConnection, EntityTrait};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;

const MARKER: &str = "/run/ferry-database/maintenance";
const DRAIN_LIMIT: Duration = Duration::from_secs(50);

#[derive(Clone)]
pub(crate) struct Fence(Option<Arc<Marker>>);

struct Marker {
    path: PathBuf,
    closed: AtomicBool,
}

impl Fence {
    pub(crate) fn managed(managed: bool) -> Self {
        Self(managed.then(|| {
            Arc::new(Marker {
                path: MARKER.into(),
                closed: AtomicBool::new(false),
            })
        }))
    }

    pub(crate) fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn closed(&self) -> bool {
        let Some(marker) = &self.0 else {
            return false;
        };
        if marker.closed.load(Ordering::Acquire) {
            return true;
        }
        let closed = !matches!(
            marker.path.symlink_metadata(),
            Err(error) if error.kind() == ErrorKind::NotFound
                && marker.path.parent().is_some_and(Path::is_dir)
        );
        if closed {
            marker.closed.store(true, Ordering::Release);
        }
        marker.closed.load(Ordering::Acquire)
    }

    pub(crate) async fn wait(&self) {
        if !self.enabled() {
            std::future::pending::<()>().await;
        }
        while !self.closed() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub(crate) fn bound_drain(&self) {
        if self.enabled() {
            let fence = self.clone();
            tokio::spawn(async move {
                fence.wait().await;
                tokio::time::sleep(DRAIN_LIMIT).await;
                tracing::warn!("cluster maintenance drain timed out");
                std::process::exit(1);
            });
        }
    }
}

pub(crate) async fn gate(State(fence): State<Fence>, request: Request, next: Next) -> Response {
    if fence.closed() {
        return unavailable();
    }
    next.run(request).await
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::CACHE_CONTROL, "no-store")],
        i18n::message("server.clusterMaintenance"),
    )
        .into_response()
}

#[derive(Clone)]
struct Probe {
    db: DatabaseConnection,
    cluster_id: String,
}

async fn probe(State(state): State<Probe>, request: Request) -> Response {
    let path = request.uri().path();
    if !matches!(*request.method(), Method::GET | Method::HEAD)
        || !matches!(path, "/api/ready" | "/api/status")
    {
        return unavailable();
    }
    let live = path == "/api/status";
    let ready = !live && schema::verify(&state.db).await.is_ok();
    (
        if live || ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "ok": true,
            "ready": ready,
            "maintenance": true,
            "cluster_id": state.cluster_id,
            "version": env!("CARGO_PKG_VERSION"),
        })),
    )
        .into_response()
}

fn router(probe_state: Probe) -> Router {
    Router::new()
        .fallback(probe)
        .layer(middleware::from_fn(i18n::middleware))
        .with_state(probe_state)
}

pub(crate) async fn serve(
    db: DatabaseConnection,
    listener: TcpListener,
    member: Option<&str>,
) -> anyhow::Result<()> {
    let cluster_id = crate::entities::cluster_info::Entity::find_by_id(1)
        .one(&db)
        .await?
        .context("cluster_info is missing")?
        .cluster_id;
    let members = crate::members::active(&db)
        .await
        .map_err(|error| anyhow::anyhow!("{}", error.1))?;
    anyhow::ensure!(
        members
            .iter()
            .any(|row| member == Some(row.id.to_string().as_str())),
        "FERRY_CLUSTER_MEMBER is not an active cluster member"
    );
    tokio::select! {
        result = async { axum::serve(listener, router(Probe { db, cluster_id })).await } => result?,
        _ = crate::shutdown() => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::Database;

    fn fence(path: &Path) -> Fence {
        Fence(Some(Arc::new(Marker {
            path: path.to_owned(),
            closed: AtomicBool::new(false),
        })))
    }

    async fn listen(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (url, task)
    }

    #[tokio::test]
    async fn admitting_work_stops_on_the_first_request_and_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("maintenance");
        let running = fence(&path);
        let app = Router::new()
            .fallback(|| async { StatusCode::CREATED })
            .layer(middleware::from_fn_with_state(running.clone(), gate));
        let (url, task) = listen(app).await;
        let client = reqwest::Client::new();
        let write = || client.post(format!("{url}/api/workspaces")).send();
        assert_eq!(write().await.unwrap().status(), StatusCode::CREATED);
        std::fs::write(&path, []).unwrap();
        assert_eq!(
            write().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(fence(&path).closed(), "a new process observes the marker");
        tokio::time::timeout(Duration::from_secs(1), running.wait())
            .await
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            running.closed(),
            "an old process cannot reopen after draining"
        );
        assert!(!fence(&path).closed());
        assert!(fence(&dir.path().join("missing/maintenance")).closed());
        assert!(!Fence::managed(false).closed());
        task.abort();
    }

    #[tokio::test]
    async fn maintenance_serves_only_probes_and_readiness_reflects_the_database() {
        let db = Database::connect("sqlite::memory:").await.unwrap();
        let (url, task) = listen(router(Probe {
            db: db.clone(),
            cluster_id: "test".into(),
        }))
        .await;
        let client = reqwest::Client::new();
        for (method, path) in [
            (Method::POST, "/api/workspaces"),
            (Method::PATCH, "/api/workspaces/1/deployments/1"),
            (Method::DELETE, "/api/workspaces/1/cron-jobs/1"),
            (Method::POST, "/api/repository-events/1"),
            (Method::GET, "/api/runners/connect"),
            (Method::GET, "/api/runners/sessions/1"),
            (Method::GET, "/api/status/preview"),
            (Method::GET, "/api/cluster/node"),
            (Method::POST, "/api/ready"),
        ] {
            let response = client
                .request(method, format!("{url}{path}"))
                .header(header::ACCEPT_LANGUAGE, "en-US")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert!(
                response.text().await.unwrap().contains("maintenance"),
                "{path}"
            );
        }
        let ready = || client.get(format!("{url}/api/ready")).send();
        let before = ready().await.unwrap();
        assert_eq!(before.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            before.json::<serde_json::Value>().await.unwrap()["ready"],
            false
        );
        schema::migrate(&db, None).await.unwrap();
        let after = ready().await.unwrap();
        assert_eq!(after.status(), StatusCode::OK);
        let probe = after.json::<serde_json::Value>().await.unwrap();
        assert_eq!(probe["ready"], true);
        assert_eq!(probe["maintenance"], true);
        assert_eq!(probe["cluster_id"], "test");
        assert_eq!(probe["version"], env!("CARGO_PKG_VERSION"));
        task.abort();
    }
}
