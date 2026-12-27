use super::{active, changed, known, lock, nodes, set_host, share_with};
use crate::{
    accounts::{
        platform::{self, Admin},
        reauth::{Operation, Reauthenticated},
        workspace::Scope,
    },
    entities::{ai_agents, cron_jobs, deployments, holes, hosts, pipelines, users, workspaces},
    error::{ApiError, Json, Path, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    TransactionTrait,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, time::Duration};
use tokio::time::{Instant, sleep_until, timeout_at};

pub(crate) async fn wait_for_revocation<T, F: Future<Output = Result<T>>>(
    mut check: impl FnMut() -> F,
) {
    let mut expires = Instant::now() + Duration::from_secs(30);
    loop {
        sleep_until((Instant::now() + Duration::from_secs(1)).min(expires)).await;
        let started = Instant::now();
        if started >= expires {
            return;
        }
        let deadline = (started + Duration::from_secs(3)).min(expires);
        match timeout_at(deadline, check()).await {
            Ok(Ok(_)) if Instant::now() < expires => {
                expires = Instant::now() + Duration::from_secs(30);
            }
            Ok(Ok(_)) => return,
            Ok(Err(error)) if !error.0.is_server_error() => return,
            _ => {}
        }
    }
}

tokio::task_local! {
    static API_TOKEN: bool;
}

pub(crate) async fn credential_context(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let token = request
        .headers()
        .contains_key(axum::http::header::AUTHORIZATION)
        && crate::accounts::auth::cookie(request.headers(), crate::accounts::auth::COOKIE)
            .is_none();
    with_token_origin(token, next.run(request)).await
}

pub(crate) fn via_token() -> bool {
    API_TOKEN.try_with(|token| *token).unwrap_or(false)
}

pub(crate) async fn with_token_origin<T>(token: bool, work: impl Future<Output = T>) -> T {
    API_TOKEN.scope(token || via_token(), work).await
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/platform/reauth", post(crate::accounts::reauth::issue))
        .route("/api/platform/machines", get(list))
        .route("/api/platform/machine-join-alerts", get(join_alerts))
        .route("/api/platform/machines/{id}/share", post(share))
        .route("/api/platform/machines/{id}/unshare", post(unshare))
        .route(
            "/api/platform/machines/{id}/remove",
            post(super::remove_platform),
        )
        .route(
            "/api/platform/machine-join-credentials",
            post(super::create_token_platform),
        )
}

async fn join_alerts(State(s): State<AppState>, _: Admin) -> Result<Json<Value>> {
    use crate::entities::activity;
    let rows = activity::Entity::find()
        .filter(activity::Column::WorkspaceId.eq(0))
        .filter(activity::Column::Resource.eq("machines"))
        .filter(activity::Column::Action.eq("join"))
        .order_by_desc(activity::Column::Id)
        .limit(50)
        .all(&s.db)
        .await?;
    let items: Vec<_> = rows.into_iter().map(|row| {
        let details = serde_json::from_str::<Value>(&row.details).unwrap_or_default();
        json!({"id": Id::from(row.id), "name": row.actor_name, "fingerprint": details["fingerprint"], "created_at": row.created_at})
    }).collect();
    Ok(Json(json!({"items": items})))
}

pub(super) async fn notify_join(s: &AppState, name: &str, fingerprint: &str) -> Result<()> {
    use crate::entities::platform_state;
    let settings = platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mail = crate::accounts::mail::Configuration::read(s, settings.mail_config.as_deref())?;
    if !mail.available() {
        return Ok(());
    }
    let policy = crate::accounts::resource_policy::load(&s.db).await?;
    for administrator in users::Entity::find()
        .filter(users::Column::Active.eq(1))
        .filter(users::Column::IsSuperadmin.eq(1))
        .all(&s.db)
        .await?
    {
        if let Err(error) = mail
            .send_machine_joined(&administrator.email, name, fingerprint, &policy)
            .await
        {
            tracing::warn!(admin = administrator.id, status = %error.0, "machine join notification failed");
        }
    }
    Ok(())
}

pub(crate) fn enabled() -> bool {
    crate::node::is_cluster_machine()
}

async fn member(conn: &impl ConnectionTrait, host: i64) -> Result<Option<nodes::Model>> {
    if !enabled() || host <= 0 {
        return Ok(None);
    }
    Ok(nodes::Entity::find()
        .filter(nodes::Column::HostId.eq(host))
        .one(conn)
        .await?)
}

pub(crate) async fn protect_host(conn: &impl ConnectionTrait, host: i64) -> Result<()> {
    if member(conn, host).await?.is_some() {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

pub(crate) async fn check_host(
    conn: &impl ConnectionTrait,
    host: Id,
    workspace: Id,
    api_token: bool,
) -> Result<()> {
    if let Some(machine) = member(conn, host.into()).await? {
        if api_token
            || machine.state != "active"
            || i64::from(workspace) <= 0
            || hosts::Entity::find_by_id(i64::from(host))
                .filter(hosts::Column::WorkspaceId.eq(workspace))
                .one(conn)
                .await?
                .is_none()
        {
            return Err(ApiError::forbidden());
        }
    }
    Ok(())
}

pub(crate) async fn usable(
    conn: &impl ConnectionTrait,
    host: &hosts::Model,
    workspace: Id,
) -> Result<()> {
    if host.workspace_id != i64::from(workspace) {
        return Err(ApiError::forbidden());
    }
    check_host(conn, host.id.into(), workspace, via_token()).await
}

pub(crate) async fn require_machine_share(
    conn: &impl ConnectionTrait,
    host: i64,
    workspace: i64,
) -> Result<()> {
    if workspace <= 0
        || !member(conn, host)
            .await?
            .is_some_and(|machine| machine.state == "active")
        || hosts::Entity::find_by_id(host)
            .filter(hosts::Column::WorkspaceId.eq(workspace))
            .one(conn)
            .await?
            .is_none()
    {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

pub(crate) async fn is_machine(conn: &impl ConnectionTrait, host: i64) -> Result<bool> {
    Ok(member(conn, host).await?.is_some())
}

pub(crate) async fn preview_destination(
    conn: &impl ConnectionTrait,
    address: &str,
    port: u16,
) -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    let members = active(conn).await?;
    if members.is_empty() {
        return Ok(());
    }
    let address = address.trim_end_matches('.');
    let internal = matches!(port, 4290 | 5432) || reserved_name(address);
    let member_port = members.iter().any(|row| {
        let Ok(place) = serde_json::from_str::<super::Place>(&row.place) else {
            return false;
        };
        place.addresses().any(|socket| {
            socket.port() == port
                && (socket.ip().to_string() == address || row.domain.eq_ignore_ascii_case(address))
        })
    });
    if internal || member_port {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

pub(crate) fn reserved_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "ferry-cluster" || name.starts_with("ferry-cluster-")
}

pub(crate) async fn deployment_target(
    conn: &impl ConnectionTrait,
    host: Id,
    workspace: Id,
    artifact: &str,
) -> Result<()> {
    check_host(conn, host, workspace, via_token()).await?;
    if !is_machine(conn, host.into()).await? {
        return Ok(());
    }
    let artifact: Value = serde_json::from_str(artifact).map_err(std::io::Error::other)?;
    fn uses_cluster_resources(value: &Value) -> bool {
        match value {
            Value::String(value) => value
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .any(reserved_name),
            Value::Array(values) => values.iter().any(uses_cluster_resources),
            Value::Object(values) => values.iter().any(|(key, value)| {
                reserved_name(key)
                    || (key == "published" && matches!(value.as_u64(), Some(4290 | 5432 | 7443)))
                    || uses_cluster_resources(value)
            }),
            _ => false,
        }
    }
    if uses_cluster_resources(&artifact) {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

async fn controllers(s: &AppState, workspace: Id) -> Result<Vec<Value>> {
    let mut people = Vec::new();
    for person in users::Entity::find()
        .filter(users::Column::Active.eq(1))
        .all(&s.db)
        .await?
    {
        match Scope::for_actor(s, workspace, person.id.into()).await {
            Ok(scope)
                if [
                    "hosts.terminal",
                    "hosts.files",
                    "deployments.apply",
                    "pipelines.run",
                    "conversations.run",
                ]
                .iter()
                .any(|permission| scope.permissions.contains(*permission)) =>
            {
                people.push(json!({"id": Id::from(person.id), "name": person.name}));
            }
            Ok(_) => {}
            Err(error) if matches!(error.0, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(people)
}

async fn list(State(s): State<AppState>, _: Admin) -> Result<Json<Value>> {
    let machines = active(&s.db).await?;
    if machines.is_empty() {
        return Ok(Json(json!({"items": []})));
    }
    let health = super::health::all(&s.db).await?;
    let mut items = Vec::new();
    let now = crate::db::now();
    for node in machines {
        let share = if let Some(host) = hosts::Entity::find_by_id(node.host_id)
            .filter(hosts::Column::WorkspaceId.gt(0))
            .one(&s.db)
            .await?
        {
            let workspace = Id::from(host.workspace_id);
            Some(json!({
                "workspace_id": workspace,
                "host_id": Id::from(host.id),
                "controllers": controllers(&s, workspace).await?,
            }))
        } else {
            None
        };
        let health = health.get(&node.id.to_string()).map(|health| {
            json!({
                "clock_offset_ms": health.clock_offset_ms,
                "clock_skewed": health.clock_skewed(),
                "disks": health.disks,
                "disk_warning": health.disk_warning(),
                "disk_blocked": health.disk_blocked(),
            })
        });
        items.push(json!({
            "id": Id::from(node.id), "name": node.name, "role": node.role, "share": share,
            "fingerprint": super::fingerprint(&node.public_key),
            "state": if node.seen_at > now - super::ONLINE_MS { "online" } else { "offline" },
            "health": health,
        }));
    }
    let removed: Vec<_> = nodes::Entity::find()
        .filter(nodes::Column::State.eq("removed"))
        .order_by_asc(nodes::Column::Id)
        .all(&s.db)
        .await?
        .into_iter()
        .map(|node| {
            json!({
                "id": Id::from(node.id), "name": node.name, "role": node.role, "state": "removed",
            })
        })
        .collect();
    Ok(Json(json!({
        "items": items,
        "removed": removed,
        "replica_placement": super::replacement::placement(&s.db).await?,
    })))
}

#[derive(Deserialize)]
struct Share {
    workspace_id: Id,
    confirm_name: String,
}

async fn share(
    State(s): State<AppState>,
    proof: Reauthenticated,
    Path(id): Path<Id>,
    Json(body): Json<Share>,
) -> Result<Json<Value>> {
    proof.require(Operation::ShareMachine, Some(id))?;
    let tx = s.db.begin().await?;
    platform::lock(&tx).await?;
    platform::check_admin(&tx, &proof.admin).await?;
    known(lock(&tx).await?)?;
    let node = nodes::Entity::find_by_id(i64::from(id))
        .filter(nodes::Column::State.eq("active"))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if body.confirm_name != node.name {
        return Err(ApiError::forbidden());
    }
    if node.host_id > 0 {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            crate::i18n::Message::new("cluster.machineAlreadyShared"),
        ));
    }
    workspaces::Entity::find_by_id(i64::from(body.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let host = share_with(&s, &tx, &node, body.workspace_id).await?;
    platform::audit(
        &s,
        &tx,
        &proof.admin.0.user,
        "share",
        "machines",
        id,
        json!({"workspace_id": body.workspace_id, "host_id": Id::from(host)}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"host_id": Id::from(host)})))
}

#[derive(Deserialize)]
struct Unshare {
    #[serde(default)]
    confirm: bool,
}

async fn unshare(
    State(s): State<AppState>,
    proof: Reauthenticated,
    Path(id): Path<Id>,
    Json(body): Json<Unshare>,
) -> Result<(StatusCode, Json<Value>)> {
    proof.require(Operation::UnshareMachine, Some(id))?;
    let tx = s.db.begin().await?;
    platform::lock(&tx).await?;
    platform::check_admin(&tx, &proof.admin).await?;
    known(lock(&tx).await?)?;
    let node = nodes::Entity::find_by_id(i64::from(id))
        .filter(nodes::Column::State.eq("active"))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let host = hosts::Entity::find_by_id(node.host_id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if !body.confirm {
        let dependencies = dependencies(&tx, &host).await?;
        if !dependencies.is_empty() {
            platform::audit(
                &s,
                &tx,
                &proof.admin.0.user,
                "unshare-refused",
                "machines",
                id,
                json!({"dependencies": dependencies.len()}),
            )
            .await?;
            tx.commit().await?;
            return Ok((
                StatusCode::CONFLICT,
                Json(json!({"dependencies": dependencies})),
            ));
        }
    }
    let previews = revoke_host(&s, &tx, &node).await?;
    platform::audit(
        &s,
        &tx,
        &proof.admin.0.user,
        "unshare",
        "machines",
        id,
        json!({"workspace_id": Id::from(host.workspace_id), "host_id": Id::from(host.id)}),
    )
    .await?;
    tx.commit().await?;
    crate::holes::close_all(&previews);
    Ok((StatusCode::OK, Json(json!({"id": id}))))
}

async fn dependencies(conn: &impl ConnectionTrait, host: &hosts::Model) -> Result<Vec<Value>> {
    use crate::entities::{definition_revisions, host_groups, host_tags, tags, workflows};
    use sea_orm::{Condition, sea_query::Expr};
    let mut uses = Vec::new();
    if let Some(group) = host_groups::Entity::find_by_id(host.group_id)
        .filter(host_groups::Column::WorkspaceId.eq(host.workspace_id))
        .one(conn)
        .await?
    {
        uses.push(json!({"kind": "host-group", "id": Id::from(group.id), "name": group.name}));
    }
    let links = host_tags::Entity::find()
        .filter(host_tags::Column::HostId.eq(host.id))
        .all(conn)
        .await?;
    let tags = tags::Entity::find()
        .filter(tags::Column::WorkspaceId.eq(host.workspace_id))
        .filter(tags::Column::Id.is_in(links.iter().map(|link| link.tag_id)))
        .all(conn)
        .await?;
    let labels: Vec<_> = tags.iter().map(|tag| tag.name.clone()).collect();
    for tag in tags {
        uses.push(json!({"kind": "tag", "id": Id::from(tag.id), "name": tag.name}));
    }
    for row in workflows::Entity::find()
        .filter(workflows::Column::WorkspaceId.eq(host.workspace_id))
        .all(conn)
        .await?
    {
        let mut targeted = crate::workflows::names_host(&row.definition, host.id, host.group_id);
        if !targeted && let Some(id) = row.published_revision_id {
            let revision = definition_revisions::Entity::find_by_id(id)
                .filter(definition_revisions::Column::WorkspaceId.eq(host.workspace_id))
                .one(conn)
                .await?;
            targeted = revision.is_some_and(|revision| {
                crate::workflows::names_host(&revision.definition, host.id, host.group_id)
            });
        }
        if targeted {
            uses.push(json!({"kind": "workflow", "id": Id::from(row.id), "name": row.name}));
        }
    }
    let target = |kind: Expr, reference: Expr, group_kind: Expr, group_ref: Expr| {
        let direct = Condition::all().add(kind).add(reference);
        if host.group_id == 0 {
            return direct;
        }
        Condition::any()
            .add(direct)
            .add(Condition::all().add(group_kind).add(group_ref))
    };
    for row in deployments::Entity::find()
        .filter(deployments::Column::WorkspaceId.eq(host.workspace_id))
        .all(conn)
        .await?
    {
        let associated = match row.target_kind.as_str() {
            "host" => row.target_ref == host.id,
            "host-group" => host.group_id > 0 && row.target_ref == host.group_id,
            "blueprint" => row
                .blueprint_binding
                .as_deref()
                .and_then(|value| crate::blueprint::binding::parse(value).ok())
                .is_some_and(|binding| {
                    binding.manager == Some(host.id.into())
                        || binding
                            .roles
                            .values()
                            .flatten()
                            .any(|instance| instance.host_id == host.id.into())
                }),
            _ => false,
        };
        if associated {
            uses.push(json!({"kind": "deployment", "id": Id::from(row.id), "name": row.name}));
        }
    }
    for row in pipelines::Entity::find()
        .filter(pipelines::Column::WorkspaceId.eq(host.workspace_id))
        .all(conn)
        .await?
    {
        use crate::pipelines::actions;
        let associated = match row.target_kind.as_str() {
            "host" => row.target_ref == host.id,
            "host-group" => host.group_id > 0 && row.target_ref == host.group_id,
            _ => false,
        };
        let document = actions::document(&row.definition);
        let jobs = document
            .as_ref()
            .and_then(|document| actions::parse(document).ok());
        let filtered = document.as_ref().is_some_and(|doc| {
            doc.executor_bindings.iter().any(|binding| {
                let target = binding.target_ref.parse::<i64>().ok();
                match binding.target_kind.as_str() {
                    "host" => target == Some(host.id),
                    "host-group" => host.group_id > 0 && target == Some(host.group_id),
                    "pool" => jobs.as_ref().is_some_and(|(jobs, _)| {
                        jobs.iter().any(|job| {
                            job.key == binding.job_id
                                && crate::hosts::execution::matches(host, &job.labels, &labels)
                        })
                    }),
                    _ => false,
                }
            })
        });
        if associated || filtered {
            uses.push(json!({"kind": "pipeline", "id": Id::from(row.id), "name": row.name}));
            if row.repository_id > 0
                || document.is_some_and(|doc| !doc.checkout_bindings.is_empty())
            {
                uses.push(json!({"kind": "repository-checkout", "id": Id::from(row.id), "name": row.name}));
            }
        }
    }
    for row in cron_jobs::Entity::find()
        .filter(cron_jobs::Column::WorkspaceId.eq(host.workspace_id))
        .filter(target(
            cron_jobs::Column::TargetKind.eq("host"),
            cron_jobs::Column::TargetRef.eq(host.id),
            cron_jobs::Column::TargetKind.eq("host-group"),
            cron_jobs::Column::TargetRef.eq(host.group_id),
        ))
        .all(conn)
        .await?
    {
        uses.push(json!({"kind": "cron-job", "id": Id::from(row.id), "name": row.name}));
    }
    for row in ai_agents::Entity::find()
        .filter(ai_agents::Column::WorkspaceId.eq(host.workspace_id))
        .all(conn)
        .await?
    {
        let workspace = Id::from(host.workspace_id);
        if row.host_id == host.id
            || crate::models::cli_hosts(conn, workspace, &row)
                .await?
                .contains(&host.id)
            || crate::models::fixed_host(conn, workspace, &row)
                .await?
                .is_some_and(|fixed| fixed.host == host.id)
        {
            uses.push(json!({"kind": "agent", "id": Id::from(row.id), "name": row.name}));
        }
    }
    for row in holes::Entity::find()
        .filter(holes::Column::WorkspaceId.eq(host.workspace_id))
        .filter(holes::Column::HostId.eq(host.id))
        .all(conn)
        .await?
    {
        uses.push(json!({"kind": "preview", "id": Id::from(row.id), "name": row.name}));
    }
    if let Err(error) =
        crate::hosts::host_is_free(conn, &host.workspace_id.into(), &host.id.into()).await
    {
        if error.0 != StatusCode::CONFLICT {
            return Err(error);
        }
        uses.push(json!({"kind": "host_reference", "id": Id::from(host.id), "reason": error.2}));
    }
    Ok(uses)
}

pub(super) async fn revoke_host(
    s: &AppState,
    conn: &sea_orm::DatabaseTransaction,
    node: &nodes::Model,
) -> Result<Vec<i64>> {
    use crate::entities::{host_tags, runner_tokens};
    let mut previews = Vec::new();
    if let Some(host) = hosts::Entity::find_by_id(node.host_id).one(conn).await? {
        crate::accounts::workspace_admin::lock_workspace(conn, host.workspace_id.into()).await?;
        runner_tokens::Entity::delete_many()
            .filter(runner_tokens::Column::HostId.eq(host.id))
            .exec(conn)
            .await?;
        host_tags::Entity::delete_many()
            .filter(host_tags::Column::HostId.eq(host.id))
            .exec(conn)
            .await?;
        let scope = Scope {
            workspace_id: host.workspace_id.into(),
            user: crate::accounts::auth::User {
                id: 0.into(),
                email: String::new(),
                name: node.name.clone(),
                is_superadmin: false,
            },
            permissions: Default::default(),
        };
        previews =
            crate::pipelines::runs::cancel_for_machine(s, conn, host.workspace_id, host.id).await?;
        crate::cron_jobs::cancel_for_machine(conn, host.workspace_id, host.id, host.group_id)
            .await?;
        crate::deployments::cancel_for_machine(conn, host.workspace_id, host.id).await?;
        crate::conversations::cancel_machine_turns(s, conn, host.workspace_id, host.id).await?;
        previews.extend(
            crate::workflows::run::cancel_for_machine(conn, host.workspace_id, host.id).await?,
        );
        previews.extend(crate::holes::delete_for_host(s, conn, &scope, host.id.into()).await?);
        hosts::Entity::delete_by_id(host.id).exec(conn).await?;
    }
    set_host(conn, node.id, 0).await?;
    changed(conn).await?;
    Ok(previews)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn an_ordinary_server_checks_hosts_without_a_membership_table() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        assert!(!is_machine(&db, 17).await.unwrap());
        check_host(&db, 17.into(), 1.into(), true).await.unwrap();
    }

    #[tokio::test]
    async fn a_blocked_database_read_expires_the_grant() {
        use sea_orm::{ConnectOptions, ConnectionTrait, Database};
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        let occupied = db.begin().await.unwrap();
        tokio::time::pause();
        let start = Instant::now();
        wait_for_revocation(|| async {
            db.execute_unprepared("SELECT 1").await?;
            Ok(())
        })
        .await;
        assert_eq!(start.elapsed(), Duration::from_secs(30));
        tokio::time::resume();
        occupied.rollback().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_checks_expire_at_thirty_seconds() {
        let start = Instant::now();
        wait_for_revocation(std::future::pending::<Result<()>>).await;
        assert_eq!(start.elapsed(), Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn the_deadline_extends_from_the_last_answer() {
        let attempts = Cell::new(0);
        let start = Instant::now();
        wait_for_revocation(|| {
            let first = attempts.replace(1) == 0;
            async move {
                if first {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Ok(())
                } else {
                    std::future::pending::<Result<()>>().await
                }
            }
        })
        .await;
        assert_eq!(start.elapsed(), Duration::from_secs(33));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stall_and_a_database_error_do_not_revoke_but_denial_does() {
        let attempts = Cell::new(0);
        let start = Instant::now();
        wait_for_revocation(|| {
            let attempt = attempts.get();
            attempts.set(attempt + 1);
            async move {
                match attempt {
                    0 => std::future::pending().await,
                    1 => Err(sea_orm::DbErr::Custom("database unavailable".into()).into()),
                    2 => Ok(()),
                    _ => Err(ApiError::forbidden()),
                }
            }
        })
        .await;
        assert_eq!(attempts.get(), 4);
        assert_eq!(start.elapsed(), Duration::from_secs(7));
    }
}
