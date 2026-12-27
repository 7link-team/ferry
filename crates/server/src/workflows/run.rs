//! Durable manual runs. The registered executors below are deliberately explicit:
//! a schema catalog entry alone never makes tenant code runnable.
use super::{
    graph,
    journal::{Activation, Journal, Output, Port, Source},
    plan,
};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    content_assets::{DEFAULT_QUOTA, Store},
    db,
    definitions::access::{self, Operation},
    entities::{
        asset_refs, definition_revisions, workflow_executions as runs, workflow_node_runs as nodes,
    },
    error::{ApiError, Json, Path, Query, Result},
    executions::{
        self,
        lease::{Execution, Kind, Lease},
    },
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use ferry_protocol::sandbox::{InputData, Item, NodeOutput, Paired};
#[cfg(test)]
use sea_orm::TransactionTrait;
use sea_orm::{
    ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Manual,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Revision {
    Draft,
    Published,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    mode: Mode,
    revision: Revision,
    version: i64,
    entry_node_id: String,
    #[serde(default)]
    inputs: Map<String, Value>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    version: u8,
    revision_id: i64,
    plan: plan::Plan,
    inputs: Map<String, Value>,
    vars: BTreeMap<String, String>,
    /// None preserves the revision/local semantics of historical executions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
}
fn error(key: &'static str, path: &str) -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("workflow.runNotReady")
            .with("path", path)
            .with_message("reason", Message::new(key)),
    )
}
fn context_aad(workspace: i64, id: i64) -> String {
    format!("workflow:{workspace}:{id}:execution:context")
}
/// Whether this server has an executor for the node as configured. The node
/// catalog uses the same test, so it never offers a node a run would reject.
pub(crate) fn runnable(spec: &Value) -> bool {
    matches!(
        spec["type"].as_str(),
        Some("core.trigger.manual" | "data.set" | "core.wait" | "core.stop" | "host.preview")
    ) || super::transform::supports(spec)
        || super::platform::supports(spec)
        || super::agent::supports(spec)
        || super::media::supports(spec)
        || super::report::supports(spec)
        || super::ai::supports(spec)
        || super::integration::supports(spec)
        || super::condition::supports(spec)
        || (spec["type"] == "core.merge" && spec["params"]["mode"] == "append")
}

fn supported(graph: &Value, plan: &plan::Plan) -> Result<()> {
    if graph
        .pointer("/settings/timeout_seconds")
        .and_then(Value::as_f64)
        .is_some_and(|seconds| seconds != 0.0)
    {
        return Err(error(
            "workflow.runTimeoutUnsupported",
            "/settings/timeout_seconds",
        ));
    }
    if graph.pointer("/settings/save_data").is_some() {
        return Err(error(
            "workflow.runSaveDataUnsupported",
            "/settings/save_data",
        ));
    }
    if graph
        .pointer("/settings/concurrency/scope")
        .and_then(Value::as_str)
        .is_some_and(|scope| scope != "none")
    {
        return Err(error(
            "workflow.runConcurrencyUnsupported",
            "/settings/concurrency",
        ));
    }
    if graph
        .pointer("/settings/error_workflow_id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
    {
        return Err(error(
            "workflow.runErrorWorkflowUnsupported",
            "/settings/error_workflow_id",
        ));
    }
    for node in &plan.nodes {
        let raw_spec = graph::node_at(graph, &node.path).ok_or_else(ApiError::missing)?;
        let effective_spec = super::host::effective(graph, raw_spec);
        let spec = &effective_spec;
        if spec["type"] == "host.command" {
            super::host::command_script(&spec["params"])?;
        }
        if super::host::requested(spec)
            && !super::integration::supports(spec)
            && !super::agent::supports(spec)
        {
            return Err(error("workflow.runImplementation", &node.path));
        }
        // Untargeted CLI Agents resolve their model's candidate Runner hosts.
        if super::host::requested(spec)
            && !super::agent::supports(spec)
            && spec
                .pointer("/settings/target_ref")
                .and_then(Value::as_str)
                .is_none()
        {
            return Err(error("workflow.hostTargetRequired", &node.path));
        }
        if !runnable(spec)
            || (spec["type"] == "core.wait"
                && !matches!(spec["params"]["mode"].as_str(), Some("duration" | "until")))
            || spec
                .pointer("/settings/on_error")
                .and_then(Value::as_str)
                .is_some_and(|policy| policy != "stop")
            || spec
                .pointer("/settings/mode")
                .and_then(Value::as_str)
                .is_some_and(|mode| !matches!(mode, "active" | "mute" | "bypass"))
            || spec
                .pointer("/settings/retry/max_tries")
                .and_then(Value::as_f64)
                .is_some_and(|tries| {
                    tries != 1.0
                        && !(super::agent::supports(spec)
                            && (1.0..=super::agent::MAX_TRIES as f64).contains(&tries))
                })
        {
            return Err(error("workflow.runImplementation", &node.path));
        }
        // Flat pins and bypass have no defined multi-port routing contract.
        if matches!(
            spec["type"].as_str(),
            Some("core.if" | "core.switch" | "host.preview")
        ) && (graph::pin_data(graph, spec, "manual").is_some()
            || spec.pointer("/settings/mode").and_then(Value::as_str) == Some("bypass")
            || spec
                .pointer("/settings/always_output")
                .and_then(Value::as_bool)
                == Some(true))
        {
            return Err(error("workflow.runImplementation", &node.path));
        }
        if spec["type"] == "core.merge"
            && spec.pointer("/settings/mode").and_then(Value::as_str) == Some("bypass")
        {
            return Err(error("workflow.runImplementation", &node.path));
        }
        if spec["type"] == "core.stop"
            && (graph::pin_data(graph, spec, "manual").is_some()
                || spec.pointer("/settings/mode").and_then(Value::as_str) == Some("bypass"))
        {
            return Err(error("workflow.runImplementation", &node.path));
        }
    }
    Ok(())
}
pub(super) struct NoExternalSchema;
impl jsonschema::Retrieve for NoExternalSchema {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<String>,
    ) -> std::result::Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external schema resources are not available".into())
    }
}
/// Publication checks current runtime support without executing tenant parameters.
/// Pins affect manual/test runs only and cannot supply production authority.
pub(super) fn publication_ready(graph: &Value) -> Result<()> {
    let mut production = graph.clone();
    production
        .as_object_mut()
        .ok_or_else(ApiError::missing)?
        .remove("pin_data");
    let nodes = production["nodes"]
        .as_array()
        .ok_or_else(ApiError::missing)?;
    let all = plan::Plan {
        version: 1,
        entry_node_id: String::new(),
        nodes: nodes
            .iter()
            .enumerate()
            .map(|(index, node)| plan::Node {
                id: node["id"].as_str().unwrap_or_default().into(),
                path: format!("/nodes/{index}"),
                inputs: vec![],
            })
            .collect(),
    };
    supported(&production, &all)?;
    let mut entries = 0;
    for node in nodes.iter().filter(|node| {
        node["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("core.trigger."))
    }) {
        plan::compile(
            &production.to_string(),
            node["id"].as_str().unwrap_or_default(),
        )?;
        entries += 1;
    }
    if entries == 0 {
        return Err(error("workflow.runEntry", "/nodes"));
    }
    Ok(())
}

fn input(
    spec: &Value,
    inputs: &Map<String, Value>,
    policy: &ferry_protocol::resources::ResourcePolicy,
) -> Result<()> {
    let value = Value::Object(inputs.clone());
    if !ferry_protocol::resources::allows(
        policy.workflow_packet_bytes,
        serde_json::to_vec(&json!({"json":value}))
            .map_err(|_| ApiError::missing())?
            .len(),
    ) {
        return Err(error("workflow.graphLimit", "/inputs"));
    }
    let validator = jsonschema::options()
        .with_retriever(NoExternalSchema)
        .build(&spec["params"]["input_schema"])
        .map_err(|_| error("workflow.runInputInvalid", "/inputs"))?;
    if !validator.is_valid(&value) {
        return Err(error("workflow.runInputInvalid", "/inputs"));
    }
    Ok(())
}
fn display_end_reason(reason: &str) -> String {
    match reason {
        "restore.interruptedWork" => crate::i18n::message("restore.interruptedWork"),
        "restore.skippedWork" => crate::i18n::message("restore.skippedWork"),
        _ => reason.to_owned(),
    }
}

fn summary(run: &runs::Model) -> Value {
    json!({"id":Id::from(run.id),"workspace_id":Id::from(run.workspace_id),"workflow_id":Id::from(run.workflow_id),"revision_id":Id::from(run.revision_id),"number":run.number,"mode":run.mode,"state":run.state,"trigger_kind":run.trigger_kind,"trigger_ref":run.trigger_ref,"triggered_by":Id::from(run.triggered_by),"version":run.version,"created_at":run.created_at,"started_at":run.started_at,"finished_at":run.finished_at,"waiting_ms":run.waiting_ms,"data_bytes":run.data_bytes,"end_reason":display_end_reason(&run.end_reason),"queue_reason":run.queue_reason})
}
pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<Request>,
) -> Result<(StatusCode, Json<Value>)> {
    create_as(s, scope, id, body, "manual").await
}

/// Resolve and validate a published target using the scheduler's current actor.
pub(crate) async fn schedule_request(
    conn: &impl sea_orm::ConnectionTrait,
    scope: &Scope,
    id: Id,
    entry: &str,
    inputs: &Map<String, Value>,
) -> Result<Request> {
    scope.require("workflows.run")?;
    let workflow = super::scoped(conn, scope.workspace_id, id).await?;
    access::require(conn, scope, &workflow, Operation::Run).await?;
    if workflow.lifecycle != "active" {
        return Err(super::conflict("workflow.archived"));
    }
    let revision_id = workflow
        .published_revision_id
        .ok_or_else(|| error("workflow.runImplementation", "/revision"))?;
    let revision = definition_revisions::Entity::find_by_id(revision_id)
        .filter(definition_revisions::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(definition_revisions::Column::SubjectKind.eq("workflow"))
        .filter(definition_revisions::Column::SubjectId.eq(id))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)?;
    let policy = crate::accounts::resource_policy::load(conn).await?;
    graph::validate_with_policy(&revision.definition, &policy)?;
    let graph: Value =
        serde_json::from_str(&revision.definition).map_err(|_| ApiError::missing())?;
    publication_ready(&graph)?;
    let node = graph["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node["id"] == entry && node["type"] == "core.trigger.manual")
        })
        .ok_or_else(|| error("workflow.runEntry", "/entry_node_id"))?;
    input(node, inputs, &policy)?;
    Ok(Request {
        mode: Mode::Manual,
        revision: Revision::Published,
        version: workflow.version,
        entry_node_id: entry.into(),
        inputs: inputs.clone(),
    })
}

pub(crate) async fn scheduled(
    s: AppState,
    scope: Scope,
    id: Id,
    entry: &str,
    inputs: &Map<String, Value>,
) -> Result<(StatusCode, Json<Value>)> {
    let body = schedule_request(&s.db, &scope, id, entry, inputs).await?;
    create_as(s, scope, id, body, "schedule").await
}

async fn create_as(
    s: AppState,
    scope: Scope,
    id: Id,
    body: Request,
    trigger: &'static str,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("workflows.run")?;
    let tx = access::snapshot(&s.db).await?;
    let scope = crate::accounts::workspace_admin::authorize(&tx, &scope, "workflows.run").await?;
    let workflow = super::scoped(&tx, scope.workspace_id, id).await?;
    access::require(&tx, &scope, &workflow, Operation::Run).await?;
    if workflow.version != body.version {
        return Err(super::conflict("execution.versionConflict"));
    }
    if workflow.lifecycle != "active" {
        return Err(super::conflict("workflow.archived"));
    }
    let revision_id = match body.revision {
        Revision::Draft => workflow.draft_revision_id,
        Revision::Published => workflow
            .published_revision_id
            .ok_or_else(|| error("workflow.runImplementation", "/revision"))?,
    };
    let revision = definition_revisions::Entity::find_by_id(revision_id)
        .filter(definition_revisions::Column::WorkspaceId.eq(workflow.workspace_id))
        .filter(definition_revisions::Column::SubjectKind.eq("workflow"))
        .filter(definition_revisions::Column::SubjectId.eq(workflow.id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let plan = plan::compile(&revision.definition, &body.entry_node_id)?;
    let mut graph: Value =
        serde_json::from_str(&revision.definition).map_err(|_| ApiError::missing())?;
    if trigger == "schedule" {
        graph
            .as_object_mut()
            .ok_or_else(ApiError::missing)?
            .remove("pin_data");
    }
    supported(&graph, &plan)?;
    let entry = graph::node_at(
        &graph,
        &plan
            .nodes
            .iter()
            .find(|n| n.id == body.entry_node_id)
            .unwrap()
            .path,
    )
    .unwrap();
    if entry["type"] != "core.trigger.manual" {
        return Err(error("workflow.runEntry", "/entry_node_id"));
    }
    let policy = crate::accounts::resource_policy::load(&tx).await?;
    input(entry, &body.inputs, &policy)?;
    let vars = crate::variables::snapshot_for_workflow(&s, &tx, scope.workspace_id).await?;
    let timezone = crate::accounts::workspace::business_timezone(&tx, scope.workspace_id)
        .await?
        .map(|zone| zone.name().to_owned());
    tx.commit().await?;
    let execution: i64 = s.next_id()?.into();
    let _mode = body.mode;
    let start = Start {
        version: 1,
        revision_id,
        plan,
        inputs: body.inputs,
        vars,
        timezone,
    };
    let plain = crate::definitions::canonical(
        &serde_json::to_string(&start).map_err(|_| ApiError::missing())?,
    )?;
    let backend = ArtifactStore::for_state(&s).await?;
    let store = Store {
        db: &s.db,
        backend: &backend,
        vault: &s.vault,
        ids: &s.ids,
        quota: DEFAULT_QUOTA,
    };
    let asset = store
        .stage(workflow.workspace_id, &plain, execution, "execution")
        .await?;
    let prepared = store.prepare(workflow.workspace_id, asset.id).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = crate::accounts::workspace_admin::authorize(&tx, &scope, "workflows.run").await?;
    let fresh = super::scoped(&tx, scope.workspace_id, id).await?;
    access::require(&tx, &scope, &fresh, Operation::Run).await?;
    let fresh_revision = match body.revision {
        Revision::Draft => Some(fresh.draft_revision_id),
        Revision::Published => fresh.published_revision_id,
    };
    if fresh.version != body.version || fresh_revision != Some(revision_id) {
        return Err(super::conflict("execution.versionConflict"));
    }
    if fresh.lifecycle != "active" {
        return Err(super::conflict("workflow.archived"));
    }
    prepared.attach(&store, &tx, "execution", execution).await?;
    let number = executions::next_workflow_number(&tx, scope.workspace_id).await?;
    let now = db::now();
    let mut context = json!({"version":1,"start_asset":asset.id,"origin_agent_id":crate::platform_tools::current_agent()});
    if crate::members::ownership::via_token() {
        context["api_token"] = json!(true);
    }
    let context = s.vault.seal(
        &context.to_string(),
        &context_aad(workflow.workspace_id, execution),
    )?;
    let run = runs::Model {
        id: execution,
        workspace_id: workflow.workspace_id,
        workflow_id: workflow.id,
        revision_id,
        number,
        mode: if trigger == "schedule" {
            "production"
        } else {
            "manual"
        }
        .into(),
        state: "queued".into(),
        trigger_kind: trigger.into(),
        trigger_ref: body.entry_node_id,
        triggered_by: scope.user.id.into(),
        parent_execution_id: 0,
        retry_of_id: 0,
        root_execution_id: execution,
        cost_micros: 0,
        data_bytes: asset.size,
        created_at: now,
        created_by: scope.user.id.into(),
        started_at: 0,
        started_by: 0,
        finished_at: 0,
        finished_by: 0,
        lease_owner: String::new(),
        lease_epoch: 0,
        priority: 0,
        not_before: None,
        end_reason: String::new(),
        concurrency_key: String::new(),
        concurrency_limit: 0,
        queue_reason: String::new(),
        context: Some(context),
        waiting_ms: 0,
        response_state: "not_applicable".into(),
        response_deadline_at: None,
        response_deadline_by: 0,
        response_delivered_at: None,
        response_delivered_by: 0,
        version: 1,
    };
    runs::Entity::insert(run.clone().into_active_model())
        .exec(&tx)
        .await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "run",
        "workflows",
        &id,
        json!({"execution_id":Id::from(execution),"revision_id":Id::from(revision_id)}),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(summary(&run))))
}
pub(crate) async fn authorized(
    tx: &sea_orm::DatabaseTransaction,
    scope: &Scope,
    id: Id,
) -> Result<runs::Model> {
    let scope = crate::accounts::workspace_admin::authorize(tx, scope, "workflows.read").await?;
    let run = runs::Entity::find_by_id(i64::from(id))
        .filter(runs::Column::WorkspaceId.eq(scope.workspace_id))
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let workflow = super::scoped(tx, scope.workspace_id, run.workflow_id.into()).await?;
    access::require(tx, &scope, &workflow, Operation::View).await?;
    Ok(run)
}
pub async fn get(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("workflows.read")?;
    let tx = access::snapshot(&s.db).await?;
    let run = authorized(&tx, &scope, id).await?;
    tx.commit().await?;
    let mut value = summary(&run);
    if run.state == "failed" {
        value["error"] = json!(super::journal::execution_failure(&s.vault, &run)?);
    }
    Ok(Json(value))
}

pub async fn cancel(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("workflows.run")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = crate::accounts::workspace_admin::authorize(&tx, &scope, "workflows.run").await?;
    let run = runs::Entity::find_by_id(i64::from(id))
        .filter(runs::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let workflow = super::scoped(&tx, scope.workspace_id, run.workflow_id.into()).await?;
    access::require(&tx, &scope, &workflow, Operation::Run).await?;
    let revoked = request_cancel_in(&tx, &run, scope.user.id.into()).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "cancel",
        "workflow-executions",
        &id,
        json!({}),
    )
    .await?;
    let run = runs::Entity::find_by_id(run.id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    tx.commit().await?;
    if let Some(revoked) = revoked {
        super::preview::ended(run.id, &revoked);
    }
    Ok(Json(summary(&run)))
}

/// `Some(previews revoked)` when the execution ended now; the caller passes
/// them to `preview::ended` once the transaction committed.
async fn request_cancel_in(
    tx: &sea_orm::DatabaseTransaction,
    run: &runs::Model,
    actor: i64,
) -> Result<Option<Vec<i64>>> {
    if !matches!(run.state.as_str(), "queued" | "waiting" | "running") {
        return Ok(None);
    }
    let immediate = run.state != "running";
    let mut update = runs::Entity::update_many()
        .col_expr(
            runs::Column::State,
            Expr::value(if immediate { "cancelled" } else { "cancelling" }),
        )
        .col_expr(
            runs::Column::Version,
            Expr::value(run.version.checked_add(1).ok_or_else(ApiError::missing)?),
        );
    if immediate {
        update = update
            .col_expr(runs::Column::EndReason, Expr::value("user_cancelled"))
            .col_expr(runs::Column::FinishedAt, Expr::value(db::now()))
            .col_expr(runs::Column::FinishedBy, Expr::value(actor));
    }
    if update
        .filter(runs::Column::Id.eq(run.id))
        .filter(runs::Column::WorkspaceId.eq(run.workspace_id))
        .filter(runs::Column::State.eq(&run.state))
        .filter(runs::Column::Version.eq(run.version))
        .exec(tx)
        .await?
        .rows_affected
        != 1
    {
        return Err(super::conflict("execution.versionConflict"));
    }
    if !immediate {
        return Ok(None);
    }
    finish_nodes(tx, run.id, "cancelled", "user_cancelled", actor, db::now()).await?;
    Ok(Some(
        crate::holes::revoke_source(tx, "workflow", run.id, None).await?,
    ))
}

pub(crate) async fn cancel_for_machine(
    tx: &sea_orm::DatabaseTransaction,
    workspace: i64,
    host: i64,
) -> Result<Vec<i64>> {
    use crate::entities::host_execution_slots as slots;
    let assigned: std::collections::HashSet<i64> = slots::Entity::find()
        .select_only()
        .column(slots::Column::RunId)
        .filter(slots::Column::HostId.eq(host))
        .filter(slots::Column::JobKey.like("workflow:%"))
        .filter(slots::Column::ExpiresAt.gt(db::now()))
        .into_tuple::<i64>()
        .all(tx)
        .await?
        .into_iter()
        .collect();
    let pending = runs::Entity::find()
        .filter(runs::Column::WorkspaceId.eq(workspace))
        .filter(runs::Column::State.is_in(["queued", "waiting", "running", "cancelling"]))
        .lock_exclusive()
        .all(tx)
        .await?;
    let mut previews = Vec::new();
    for execution in pending {
        let revision = definition_revisions::Entity::find_by_id(execution.revision_id)
            .filter(definition_revisions::Column::WorkspaceId.eq(workspace))
            .one(tx)
            .await?;
        if !assigned.contains(&execution.id)
            && !revision.is_some_and(|revision| super::names_host(&revision.definition, host, 0))
        {
            continue;
        }
        let state = if execution.state == "running" {
            "failed"
        } else {
            "cancelled"
        };
        let now = db::now();
        runs::Entity::update_many()
            .col_expr(runs::Column::State, Expr::value(state))
            .col_expr(runs::Column::EndReason, Expr::value("permission_revoked"))
            .col_expr(runs::Column::FinishedAt, Expr::value(now))
            .col_expr(runs::Column::FinishedBy, Expr::value(0_i64))
            .col_expr(
                runs::Column::Version,
                Expr::value(
                    execution
                        .version
                        .checked_add(1)
                        .ok_or_else(ApiError::missing)?,
                ),
            )
            .filter(runs::Column::Id.eq(execution.id))
            .filter(runs::Column::Version.eq(execution.version))
            .exec(tx)
            .await?;
        finish_nodes(tx, execution.id, state, "permission_revoked", 0, now).await?;
        previews.extend(crate::holes::revoke_source(tx, "workflow", execution.id, None).await?);
    }
    Ok(previews)
}

pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(raw): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>> {
    use crate::resources::resource::{self, ListQuery, Spec};
    scope.require("workflows.read")?;
    let tx = access::snapshot(&s.db).await?;
    let scope = crate::accounts::workspace_admin::authorize(&tx, &scope, "workflows.read").await?;
    let workflow = super::scoped(&tx, scope.workspace_id, id).await?;
    access::require(&tx, &scope, &workflow, Operation::View).await?;
    const SPEC: Spec = Spec {
        search: &[],
        filters: &["state", "mode"],
        sortable: &["number", "created_at", "started_at", "finished_at"],
        default_sort: "-number",
    };
    let query = ListQuery::parse(&SPEC, &raw)?;
    let (rows, total) = resource::list(
        &tx,
        &SPEC,
        runs::Entity::find().filter(runs::Column::WorkflowId.eq(id)),
        &scope.workspace_id,
        &query,
    )
    .await?;
    let revision_ids: Vec<_> = rows
        .iter()
        .map(|row: &runs::Model| row.revision_id)
        .collect();
    let revisions: BTreeMap<i64, i64> = definition_revisions::Entity::find()
        .select_only()
        .column(definition_revisions::Column::Id)
        .column(definition_revisions::Column::Number)
        .filter(definition_revisions::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(definition_revisions::Column::SubjectKind.eq("workflow"))
        .filter(definition_revisions::Column::SubjectId.eq(id))
        .filter(definition_revisions::Column::Id.is_in(revision_ids))
        .into_tuple()
        .all(&tx)
        .await?
        .into_iter()
        .collect();
    use crate::entities::users;
    let actors: BTreeMap<i64, String> = users::Entity::find()
        .select_only()
        .column(users::Column::Id)
        .column(users::Column::Name)
        .filter(users::Column::Id.is_in(rows.iter().map(|row| row.triggered_by)))
        .into_tuple()
        .all(&tx)
        .await?
        .into_iter()
        .collect();
    let items: Vec<_> = rows
        .iter()
        .map(|row| {
            let mut value = summary(row);
            value["revision_number"] = json!(revisions.get(&row.revision_id));
            value["triggered_by_name"] = json!(actors.get(&row.triggered_by));
            value
        })
        .collect();
    tx.commit().await?;
    Ok(Json(json!({"items":items,
        "total":total,"page":query.page,"page_size":query.page_size})))
}

pub async fn node_output(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, node)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("workflows.read")?;
    let tx = access::snapshot(&s.db).await?;
    let run = authorized(&tx, &scope, id).await?;
    let node = nodes::Entity::find_by_id(node)
        .filter(nodes::Column::ExecutionId.eq(run.id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if !matches!(
        node.state.as_str(),
        "succeeded" | "skipped" | "bypassed" | "cached" | "pinned" | "reused"
    ) {
        return Err(ApiError::missing());
    }
    let backend = ArtifactStore::for_connection(&s, &tx).await?;
    let store = Store {
        db: &s.db,
        backend: &backend,
        vault: &s.vault,
        ids: &s.ids,
        quota: DEFAULT_QUOTA,
    };
    let output: Output = super::journal::read_packet(
        &s.vault,
        Some(&store),
        &tx,
        &run,
        node.id,
        "output",
        &node.output,
        node.output_asset,
    )
    .await?;
    output.validate(output.ports.is_empty())?;
    tx.commit().await?;
    Ok(Json(
        serde_json::to_value(output).map_err(|_| ApiError::missing())?,
    ))
}

/// Inspect frozen inputs and resolved parameters without running any node again.
pub async fn node_data(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, node)): Path<(String, Id, Id)>,
) -> Result<Json<Value>> {
    scope.require("workflows.read")?;
    let tx = access::snapshot(&s.db).await?;
    let run = authorized(&tx, &scope, id).await?;
    let node = nodes::Entity::find_by_id(node)
        .filter(nodes::Column::ExecutionId.eq(run.id))
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let backend = ArtifactStore::for_connection(&s, &tx).await?;
    let store = Store {
        db: &s.db,
        backend: &backend,
        vault: &s.vault,
        ids: &s.ids,
        quota: DEFAULT_QUOTA,
    };
    let snapshot = super::journal::read_snapshot(&s.vault, Some(&store), &tx, &run, &node).await?;
    let mut items = Vec::new();
    let mut upstream = Vec::new();
    let mut bytes = 0;
    for source in &snapshot.sources {
        let row = nodes::Entity::find_by_id(source.node_run)
            .filter(nodes::Column::ExecutionId.eq(run.id))
            .one(&tx)
            .await?
            .ok_or_else(ApiError::missing)?;
        if row.attempt != source.attempt || row.iteration_hash != source.iteration_hash {
            return Err(crate::error::internal_fault(format!(
                "execution {} input source node {} attempt/iteration differs from its snapshot",
                run.id, source.node_run
            )));
        }
        let source_snapshot =
            super::journal::read_snapshot(&s.vault, Some(&store), &tx, &run, &row).await?;
        let output: Output = super::journal::read_packet(
            &s.vault,
            Some(&store),
            &tx,
            &run,
            row.id,
            "output",
            &row.output,
            row.output_asset,
        )
        .await?;
        output.validate(source_snapshot.outputless)?;
        let port = output
            .ports
            .iter()
            .find(|p| p.name == source.port && p.index == source.port_index)
            .ok_or_else(ApiError::missing)?;
        let canonical = crate::definitions::canonical(
            &serde_json::to_string(port).map_err(|_| ApiError::missing())?,
        )?;
        if hex::encode(Sha256::digest(canonical.as_bytes())) != source.output_sha256 {
            return Err(crate::error::internal_fault(format!(
                "execution {} input source node {} output digest differs from its snapshot",
                run.id, source.node_run
            )));
        }
        let offset: usize = output
            .ports
            .iter()
            .take_while(|p| p.name != port.name || p.index != port.index)
            .map(|p| p.items.len())
            .sum();
        for (index, mut item) in port.items.iter().cloned().enumerate() {
            item.paired = vec![Paired {
                node: row.node_id.clone(),
                iteration_hash: row.iteration_hash.clone(),
                index: offset + index,
            }];
            super::transform::append(&mut items, &mut bytes, item)?;
        }
        upstream.push(json!({"node":row.node_id,"iteration_hash":row.iteration_hash,"port":source.port,"index":source.port_index,
            "items":output.ports.iter().flat_map(|port|port.items.iter()).collect::<Vec<_>>()}));
    }
    let output = if matches!(
        node.state.as_str(),
        "succeeded" | "skipped" | "bypassed" | "cached" | "pinned" | "reused"
    ) {
        let output: Output = super::journal::read_packet(
            &s.vault,
            Some(&store),
            &tx,
            &run,
            node.id,
            "output",
            &node.output,
            node.output_asset,
        )
        .await?;
        output.validate(snapshot.outputless)?;
        Some(output)
    } else {
        None
    };
    tx.commit().await?;
    Ok(Json(
        json!({"input":{"items":items,"sources":upstream},"output":output,
        "resolved_params":snapshot.params,"frozen_at":snapshot.frozen_at_ms,
        "revision_id":Id::from(run.revision_id),"state":node.state,"end_reason":display_end_reason(&run.end_reason),
        "logs":node.logs,"logs_truncated":node.logs_truncated,"logs_updated_at":node.logs_updated_at}),
    ))
}

pub async fn node_runs(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("workflows.read")?;
    let tx = access::snapshot(&s.db).await?;
    let run = authorized(&tx, &scope, id).await?;
    let rows = nodes::Entity::find()
        .filter(nodes::Column::ExecutionId.eq(run.id))
        .order_by_asc(nodes::Column::StartedAt)
        .order_by_asc(nodes::Column::Id)
        .all(&tx)
        .await?;
    let items:Vec<_>=rows.iter().map(|n|json!({"id":Id::from(n.id),"node_id":n.node_id,"iteration":n.iteration_path,"attempt":n.attempt,"state":n.state,"items_in":n.items_in,"items_out":n.items_out,"version":n.version,"started_at":n.started_at,"finished_at":n.finished_at,"logs_updated_at":n.logs_updated_at,"logs_truncated":n.logs_truncated})).collect();
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":items.len(),"page":1,"page_size":items.len()}),
    ))
}

async fn current(s: &AppState, id: i64) -> Result<runs::Model> {
    runs::Entity::find_by_id(id)
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)
}
pub(super) fn failure_reason(error: &ApiError) -> &'static str {
    if let Some(message) = &error.2 {
        match message.key.as_str() {
            "workflow.integrationUnknown"
            | "workflow.integrationNotJson"
            | "workflow.integrationTooLarge"
            | "workflow.integrationSecretEcho" => return "integration_unknown",
            key if super::integration::is_remote(key) => return "integration_remote",
            "workflow.integrationInvalid" => return "integration_invalid",
            "workflow.platformTooLarge" => return "platform_too_large",
            "workflow.platformPageLimit" => return "platform_page_limit",
            "workflow.platformOperation"
            | "workflow.platformPathParam"
            | "workflow.platformQuery"
            | "workflow.platformPagination" => return "platform_invalid",
            "workflow.platformRequest"
                if !matches!(error.0, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) =>
            {
                return "platform_request";
            }
            "workflow.agentNoJson"
            | "workflow.agentInvalidOutput"
            | "workflow.agentOutputTooLarge" => return "agent_output",
            "workflow.agentToolLimit" | "workflow.agentOutputLimit" => return "agent_limit",
            "workflow.agentTimeout" => return "agent_timeout",
            "workflow.agentNotRunner"
            | "workflow.agentDirectoryMissing"
            | "workflow.agentCliMissing"
            | "workflow.agentRunnerUpgrade"
            | "workflow.agentLoginRequired"
            | "agents.upstreamAuthenticationFailed"
            | "models.noHost"
            | "models.noRunner"
            | "workflow.agentApproval"
            | "workflow.agentFailed"
            | "workflow.agentFailedCause" => return "agent_failed",
            "workflow.agentUnavailable"
            | "agents.modelRequired"
            | "workflow.agentApiModel"
            | "workflow.agentReadOnly"
            | "workflow.agentPrompt"
            | "workflow.agentSchema"
            | "workflow.agentInputTooLarge"
            | "workflow.agentHostRequired" => return "agent_invalid",
            "workflow.agentPermission" => return "agent_permission",
            _ => {}
        }
    }
    if error
        .2
        .as_ref()
        .is_some_and(|message| message.key == "workflow.nodeExecutionLimit")
    {
        return "budget_exceeded";
    }
    match error.0 {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "permission_revoked",
        _ => "node_failed",
    }
}
#[cfg(test)]
pub(crate) async fn notification_lock_case(s: &mut AppState) {
    use crate::pipelines::runs::notification_locks::race;
    let run = crate::migration::workflow_tests::execution(83);
    runs::Entity::insert(run.into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    let lease = Lease::claim(
        &s.db,
        Execution {
            kind: Kind::Workflow,
            workspace: 11,
            id: 83,
        },
        0,
        "notification-test",
        db::now(),
    )
    .await
    .unwrap()
    .unwrap();
    race(
        s,
        move |state| async move {
            finish_execution(&state, &lease, "failed", "node_failed")
                .await
                .unwrap();
        },
        |tx, _| async move {
            let run = runs::Entity::find_by_id(83)
                .one(&tx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(run.state, "failed");
            assert!(request_cancel_in(&tx, &run, 3).await.unwrap().is_none());
            tx.commit().await.unwrap();
        },
    )
    .await;
    let run = current(s, 83).await.unwrap();
    assert_eq!(run.state, "failed");
    assert_eq!(run.end_reason, "node_failed");

    // Cancellation wins the workspace first. Finishing must observe the
    // committed cancelling state and preserve the user cancellation reason.
    let mut run = crate::migration::workflow_tests::execution(84);
    run.number = 2;
    runs::Entity::insert(run.into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    let lease = Lease::claim(
        &s.db,
        Execution {
            kind: Kind::Workflow,
            workspace: 11,
            id: 84,
        },
        0,
        "notification-test",
        db::now(),
    )
    .await
    .unwrap()
    .unwrap();
    race(
        s,
        |state| async move {
            let tx = crate::variables::transaction(&state, 11.into())
                .await
                .unwrap();
            let run = runs::Entity::find_by_id(84)
                .one(&tx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(run.state, "running");
            assert!(request_cancel_in(&tx, &run, 3).await.unwrap().is_none());
            tx.commit().await.unwrap();
        },
        move |tx, state| async move {
            finish_in(tx, Some(&state), &lease, "failed", "node_failed")
                .await
                .unwrap();
        },
    )
    .await;
    let run = current(s, 84).await.unwrap();
    assert_eq!(run.state, "cancelled");
    assert_eq!(run.end_reason, "user_cancelled");
}

// Lease fixtures exercise the same fenced transition with a database only.
#[cfg(test)]
async fn finish(
    db: &sea_orm::DatabaseConnection,
    lease: &Lease,
    state: &str,
    reason: &str,
) -> Result<()> {
    finish_in(db.begin().await?, None, lease, state, reason).await
}

async fn finish_execution(s: &AppState, lease: &Lease, state: &str, reason: &str) -> Result<()> {
    let tx = crate::variables::transaction(s, lease.execution().workspace.into()).await?;
    finish_in(tx, Some(s), lease, state, reason).await
}

async fn finish_in(
    tx: sea_orm::DatabaseTransaction,
    s: Option<&AppState>,
    lease: &Lease,
    state: &str,
    reason: &str,
) -> Result<()> {
    let run = current_in(&tx, lease).await?;
    let (state, reason) = if run.state == "cancelling" {
        ("cancelled", "user_cancelled")
    } else {
        (state, reason)
    };
    let mut version = run.version;
    let now = db::now();
    if matches!(state, "failed" | "cancelled") {
        // Keep Journal's parent-before-child lock order. A stale owner must not
        // finish attempts belonging to the current execution owner.
        version = version.checked_add(1).ok_or_else(ApiError::missing)?;
        if runs::Entity::update_many()
            .col_expr(runs::Column::Version, Expr::value(version))
            .filter(executions::workflow_state_condition(
                lease,
                run.version,
                &run.state,
            ))
            .exec(&tx)
            .await?
            .rows_affected
            != 1
        {
            return Err(executions::ownership_lost());
        }
        finish_nodes(&tx, run.id, state, reason, 0, now).await?;
    }
    if runs::Entity::update_many()
        .col_expr(runs::Column::State, Expr::value(state))
        .col_expr(runs::Column::EndReason, Expr::value(reason))
        .col_expr(runs::Column::FinishedAt, Expr::value(now))
        .col_expr(runs::Column::FinishedBy, Expr::value(0_i64))
        .col_expr(
            runs::Column::Version,
            Expr::value(version.checked_add(1).ok_or_else(ApiError::missing)?),
        )
        .filter(executions::workflow_state_condition(
            lease, version, &run.state,
        ))
        .exec(&tx)
        .await?
        .rows_affected
        != 1
    {
        return Err(executions::ownership_lost());
    }
    let revoked = crate::holes::revoke_source(&tx, "workflow", run.id, None).await?;
    if state == "failed"
        && let Some(s) = s
    {
        use crate::notifications::events::{Event, publish_in};
        publish_in(s, &tx, Event::WorkflowFailure(run.workspace_id, run.id)).await?;
    }
    tx.commit().await?;
    super::preview::ended(run.id, &revoked);
    Ok(())
}

/// Keep the full failure message with the node that failed: the execution only
/// stores a short reason code, and the server log is not visible to users.
async fn record_failure(db: &sea_orm::DatabaseConnection, run_id: i64, message: &str) {
    let Ok(policy) = crate::accounts::resource_policy::load(db).await else {
        return;
    };
    let limit = ferry_protocol::resources::byte_limit(policy.log_output_bytes);
    let Ok(active) = nodes::Entity::find()
        .filter(nodes::Column::ExecutionId.eq(run_id))
        .filter(nodes::Column::State.is_in(["running", "waiting"]))
        .all(db)
        .await
    else {
        return;
    };
    for node in active {
        let mut logs = node.logs.clone().unwrap_or_default();
        if !logs.is_empty() && !logs.ends_with('\n') {
            logs.push('\n');
        }
        logs.push_str(&format!(
            "[{}] [error] {message}",
            chrono::Utc::now().to_rfc3339()
        ));
        let truncated = logs.len() > limit;
        if truncated {
            let mut cut = limit;
            while !logs.is_char_boundary(cut) {
                cut -= 1;
            }
            logs.truncate(cut);
        }
        // Best effort: a failed write must not hide the original failure.
        let _ = nodes::Entity::update_many()
            .col_expr(nodes::Column::Logs, Expr::value(logs))
            .col_expr(
                nodes::Column::LogsTruncated,
                Expr::value(truncated || node.logs_truncated),
            )
            .col_expr(nodes::Column::LogsUpdatedAt, Expr::value(db::now()))
            .filter(nodes::Column::Id.eq(node.id))
            .exec(db)
            .await;
    }
}

async fn finish_nodes(
    tx: &sea_orm::DatabaseTransaction,
    run_id: i64,
    state: &str,
    reason: &str,
    actor: i64,
    now: i64,
) -> Result<()> {
    let active = nodes::Entity::find()
        .filter(nodes::Column::ExecutionId.eq(run_id))
        .filter(nodes::Column::State.is_in(["running", "waiting"]))
        .all(tx)
        .await?;
    for node in active {
        let changed = nodes::Entity::update_many()
            .col_expr(nodes::Column::State, Expr::value(state))
            .col_expr(nodes::Column::Error, Expr::value(reason))
            .col_expr(nodes::Column::FinishedAt, Expr::value(now))
            .col_expr(nodes::Column::FinishedBy, Expr::value(actor))
            .col_expr(
                nodes::Column::Version,
                Expr::value(node.version.checked_add(1).ok_or_else(ApiError::missing)?),
            )
            .filter(nodes::Column::Id.eq(node.id))
            .filter(nodes::Column::ExecutionId.eq(run_id))
            .filter(nodes::Column::State.eq(&node.state))
            .filter(nodes::Column::Version.eq(node.version))
            .exec(tx)
            .await?
            .rows_affected;
        if changed != 1 {
            return Err(executions::ownership_lost());
        }
    }
    Ok(())
}
async fn current_in(tx: &sea_orm::DatabaseTransaction, lease: &Lease) -> Result<runs::Model> {
    runs::Entity::find_by_id(lease.execution().id)
        .filter(runs::Column::WorkspaceId.eq(lease.execution().workspace))
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(ApiError::missing)
}

fn dispatch<'a>(
    s: &'a AppState,
    backend: &'a ArtifactStore,
    lease: &'a Lease,
    stop: &'a tokio::sync::watch::Receiver<bool>,
) -> impl std::future::Future<Output = Result<()>> + 'a {
    // Allocate before the supervisor embeds the dispatcher and its task-local
    // execution scopes in its own async state.
    Box::pin(async move {
        let run = current(s, lease.execution().id).await?;
        let context: Value = serde_json::from_str(&s.vault.open_secret(
            run.context.as_deref().ok_or_else(ApiError::missing)?,
            &context_aad(run.workspace_id, run.id),
        )?)
        .map_err(|_| ApiError::missing())?;
        let dispatch = crate::members::ownership::with_token_origin(
            context["api_token"].as_bool().unwrap_or(false),
            dispatch_inner(s, backend, lease, stop),
        );
        if let Some(id) = context
            .get("origin_agent_id")
            .filter(|value| !value.is_null())
        {
            let agent_id: Id =
                serde_json::from_value(id.clone()).map_err(|_| ApiError::forbidden())?;
            let scope =
                Scope::for_actor(s, run.workspace_id.into(), run.triggered_by.into()).await?;
            crate::platform_tools::delegated_future(s, scope, agent_id, dispatch)
                .await
                // A run started by an Agent is bounded by the Agent role; say so rather
                // than reporting the user's own permission as revoked.
                .map_err(|error| {
                    if matches!(error.0, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                        ApiError::localized(
                            StatusCode::FORBIDDEN,
                            Message::new("workflow.agentPermission"),
                        )
                    } else {
                        error
                    }
                })
        } else {
            dispatch.await
        }
    })
}

async fn dispatch_inner(
    s: &AppState,
    backend: &ArtifactStore,
    lease: &Lease,
    stop: &tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    let policy = crate::accounts::resource_policy::load(&s.db).await?;
    let store = Store {
        db: &s.db,
        backend,
        vault: &s.vault,
        ids: &s.ids,
        quota: DEFAULT_QUOTA,
    };
    let journal = Journal {
        db: &s.db,
        vault: &s.vault,
        lease,
        assets: Some(&store),
        authority: Some(s),
    };
    let mut run = current(s, lease.execution().id).await?;
    if run.state == "cancelling" {
        return finish_execution(s, lease, "cancelled", "user_cancelled").await;
    }
    let context: Value = serde_json::from_str(&s.vault.open_secret(
        run.context.as_deref().ok_or_else(ApiError::missing)?,
        &context_aad(run.workspace_id, run.id),
    )?)
    .map_err(|_| ApiError::missing())?;
    let asset = context["start_asset"]
        .as_i64()
        .ok_or_else(ApiError::missing)?;
    if asset_refs::Entity::find_by_id((asset, "execution".to_owned(), run.id))
        .one(&s.db)
        .await?
        .is_none()
    {
        return Err(crate::error::internal_fault(format!(
            "execution {} start context asset {asset} has no execution reference",
            run.id
        )));
    }
    let start: Start = serde_json::from_str(&store.read(&s.db, run.workspace_id, asset).await?)
        .map_err(|_| ApiError::missing())?;
    crate::hosts::channel::with_timezone(start.timezone.clone(), async {
    if start.version != 1
        || start.revision_id != run.revision_id
        || start.plan.version != 1
        || start.plan.entry_node_id != run.trigger_ref
    {
        return Err(crate::error::internal_fault(format!(
            "execution {} start context does not match the execution (version/trigger)",
            run.id
        )));
    }
    let revision = definition_revisions::Entity::find_by_id(run.revision_id)
        .filter(definition_revisions::Column::WorkspaceId.eq(run.workspace_id))
        .filter(definition_revisions::Column::SubjectId.eq(run.workflow_id))
        .filter(definition_revisions::Column::SubjectKind.eq("workflow"))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    graph::validate_with_policy(&revision.definition, &policy)?;
    let graph: Value =
        serde_json::from_str(&revision.definition).map_err(|_| ApiError::missing())?;
    if plan::compile(&revision.definition, &run.trigger_ref)? != start.plan {
        return Err(crate::error::internal_fault(format!(
            "execution {} frozen plan differs from revision {}",
            run.id, run.revision_id
        )));
    }
    supported(&graph, &start.plan)?;
    if context.pointer("/journal/parked_at").is_some() {
        let due = super::preview::due(&s.db, run.id, &graph).await?;
        journal.wake(run.version, &due).await?;
        run = current(s, run.id).await?;
    }
    let hash = hex::encode(Sha256::digest(b"[]"));
    let mut completed: BTreeMap<String, (nodes::Model, Output)> = BTreeMap::new();
    let mut waiting = false;
    for planned in &start.plan.nodes {
        if *stop.borrow() {
            return Ok(());
        }
        let raw_spec = graph::node_at(&graph, &planned.path).ok_or_else(ApiError::missing)?;
        let effective_spec = super::host::effective(&graph, raw_spec);
        let spec = &effective_spec;
        let existing = nodes::Entity::find()
            .filter(nodes::Column::ExecutionId.eq(run.id))
            .filter(nodes::Column::NodeId.eq(&planned.id))
            .filter(nodes::Column::IterationHash.eq(&hash))
            .filter(nodes::Column::Attempt.eq(1_i64))
            .one(&s.db)
            .await?;
        if let Some(node) = &existing {
            if matches!(
                node.state.as_str(),
                "succeeded" | "skipped" | "bypassed" | "pinned"
            ) {
                completed.insert(
                    planned.id.clone(),
                    (node.clone(), journal.output(&s.db, &run, node).await?),
                );
                continue;
            }
            if node.state == "waiting" {
                waiting = true;
                continue;
            }
        }
        if planned
            .inputs
            .iter()
            .any(|input| !completed.contains_key(&input.source.node))
        {
            continue;
        }
        let mut sources = Vec::new();
        let mut items = Vec::new();
        let mode = spec
            .pointer("/settings/mode")
            .and_then(Value::as_str)
            .unwrap_or("active");
        let mut skipped = mode == "mute";
        let mut any_skipped = false;
        let mut any_items = false;
        let mut input_bytes = 0;
        for input in &planned.inputs {
            let (node, output) = &completed[&input.source.node];
            let port = output
                .ports
                .iter()
                .find(|port| port.name == input.source.port && port.index == input.source.index)
                .ok_or_else(ApiError::missing)?;
            let canonical = crate::definitions::canonical(
                &serde_json::to_string(port).map_err(|_| ApiError::missing())?,
            )?;
            sources.push(Source {
                node_run: node.id,
                attempt: node.attempt,
                iteration_hash: node.iteration_hash.clone(),
                port: port.name.clone(),
                port_index: port.index,
                output_sha256: hex::encode(Sha256::digest(canonical.as_bytes())),
            });
            any_skipped |= port.skipped;
            any_items |= !port.items.is_empty();
            let offset: usize = output
                .ports
                .iter()
                .take_while(|candidate| {
                    candidate.name != port.name || candidate.index != port.index
                })
                .map(|candidate| candidate.items.len())
                .sum();
            for (index, mut item) in port.items.iter().cloned().enumerate() {
                item.paired = vec![Paired {
                    node: node.node_id.clone(),
                    iteration_hash: node.iteration_hash.clone(),
                    index: offset + index,
                }];
                super::transform::append_with_policy(&mut items, &mut input_bytes, item, &policy)?;
            }
        }
        skipped |= if spec["type"] == "core.merge" && spec["params"]["wait"] == "any_items" {
            !any_items
        } else {
            any_skipped
        };
        let pin = graph::pin_data(&graph, spec, &run.mode);
        let selected = if spec
            .pointer("/settings/execute_once")
            .and_then(Value::as_bool)
            == Some(true)
        {
            items.len().min(1)
        } else {
            items.len()
        };
        let node_id = match &existing {
            Some(node) => node.id,
            None => s.next_id()?.into(),
        };
        let now = db::now();
        let params = if existing.is_some() {
            vec![]
        } else if skipped || mode == "bypass" || pin.is_some() {
            vec![]
        } else {
            let (clock, today) = super::expression::clock_with_timezone(
                &graph["settings"],
                start.timezone.as_deref(),
                now,
            )?;
            let upstream = completed
                .values()
                .map(|(node, output)| NodeOutput {
                    node: node.node_id.clone(),
                    name: graph["nodes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|spec| spec["id"] == node.node_id)
                        .unwrap()["name"]
                        .as_str()
                        .unwrap()
                        .into(),
                    iteration_hash: node.iteration_hash.clone(),
                    items: output
                        .ports
                        .iter()
                        .flat_map(|port| port.items.iter().cloned())
                        .collect(),
                })
                .collect();
            let selections = if spec["type"] == "data.set"
                || super::media::supports(spec)
                || super::report::supports(spec)
                || super::ai::supports(spec)
                || (super::integration::supports(spec) && spec["type"] != "host.command")
                || super::transform::per_item(spec)
                || super::platform::supports(spec)
                || super::condition::supports(spec)
            {
                (0..selected).map(Some).collect()
            } else {
                vec![None]
            };
            super::host::while_active(s, &run, graph::resolve_attempt_with_policy(spec,&planned.path,InputData{items:items.clone(),upstream},&selections,json!({"$vars":start.vars,"$node":{"id":spec["id"],"name":spec["name"],"type":spec["type"]},"$workflow":{"id":Id::from(run.workflow_id)},"$execution":{"id":Id::from(run.id),"mode":run.mode},"$now":clock,"$today":today}),true,&policy)).await?
        };
        let active = journal
            .activate(
                run.version,
                Activation {
                    id: node_id,
                    node_path: planned.path.clone(),
                    iteration: json!([]),
                    attempt: 1,
                    redo_round: 0,
                    params,
                    frozen_at_ms: now,
                    timezone: start.timezone.clone(),
                    sources,
                    seed: None,
                },
            )
            .await?;
        run = current(s, run.id).await?;
        let mut conditional =
            if super::condition::supports(spec) && !skipped && mode == "active" && pin.is_none() {
                Some(
                    super::host::while_active(
                        s,
                        &run,
                        super::condition::execute_with_policy(
                            spec,
                            &items[..selected],
                            &active.snapshot.params,
                            &policy,
                        ),
                    )
                    .await?,
                )
            } else {
                None
            };
        let result = if skipped || conditional.is_some() {
            vec![]
        } else if mode == "bypass" {
            items
        } else if let Some(pin) = pin {
            graph::pin_items(pin)?
        } else {
            match spec["type"].as_str().unwrap() {
                "core.trigger.manual" => vec![Item {
                    json: start.inputs.clone(),
                    binary: Default::default(),
                    paired: vec![],
                }],
                "data.set" => set(&items[..selected], &active.snapshot.params)?,
                _ if super::integration::supports(spec) => {
                    Box::pin(super::integration::execute(
                        s,
                        &run,
                        node_id,
                        spec,
                        &items[..selected],
                        &active.snapshot.params,
                    ))
                    .await?
                }
                _ if super::platform::supports(spec) => {
                    super::host::while_active(
                        s,
                        &run,
                        super::platform::execute(
                            s,
                            &run,
                            &items[..selected],
                            &active.snapshot.params,
                        ),
                    )
                    .await?
                }
                _ if super::agent::supports(spec) => {
                    Box::pin(super::agent::execute(
                        s,
                        &run,
                        node_id,
                        spec,
                        &items[..selected],
                        &active.snapshot.params,
                        json!({"$now":active.snapshot.now,"$today":active.snapshot.today,
                            "frozen_at_ms":active.snapshot.frozen_at_ms,"timezone":start.timezone}),
                    ))
                    .await?
                }
                _ if super::ai::supports(spec) => {
                    super::ai::execute(
                        s,
                        &store,
                        &run,
                        node_id,
                        spec,
                        &items[..selected],
                        &active.snapshot.params,
                    )
                    .await?
                }
                _ if super::report::supports(spec) => {
                    super::host::while_active(
                        s,
                        &run,
                        super::report::execute(
                            s,
                            &store,
                            &super::artifacts::Origin {
                                workspace: run.workspace_id,
                                workflow: run.workflow_id,
                                execution: run.id,
                                node: spec["id"].as_str().unwrap(),
                            },
                            &active.snapshot.now,
                            &items[..selected],
                            &active.snapshot.params,
                        ),
                    )
                    .await?
                }
                _ if super::media::supports(spec) => {
                    super::host::while_active(
                        s,
                        &run,
                        super::media::execute(
                            s,
                            &store,
                            run.workspace_id,
                            run.workflow_id,
                            run.id,
                            spec["id"].as_str().unwrap(),
                            spec,
                            &items[..selected],
                            &active.snapshot.params,
                        ),
                    )
                    .await?
                }
                "core.stop" => {
                    return Err(ApiError::localized(
                        StatusCode::BAD_REQUEST,
                        Message::new("workflow.nodeStopped"),
                    ));
                }
                "core.merge" => items.into_iter().take(selected).collect(),
                "host.preview" => {
                    match super::preview::execute(s, &run, &planned.id, &active.snapshot.params[0])
                        .await?
                    {
                        super::preview::Step::Wait(deadline) => {
                            journal
                                .wait(run.version, node_id, active.node.version, deadline)
                                .await?;
                            run = current(s, run.id).await?;
                            waiting = true;
                            continue;
                        }
                        super::preview::Step::Done(output) => {
                            conditional = Some(output);
                            vec![]
                        }
                    }
                }
                _ if super::transform::supports(spec) => super::transform::execute_with_policy(
                    spec,
                    &items[..selected],
                    &active.snapshot.params,
                    &policy,
                )?,
                "core.wait" => {
                    let params = &active.snapshot.params[0];
                    let deadline = if params["mode"] == "duration" {
                        active
                            .snapshot
                            .frozen_at_ms
                            .checked_add(
                                graph::port_index(&params["duration_ms"])
                                    .and_then(|value| i64::try_from(value).ok())
                                    .ok_or_else(|| error("workflow.graphSchema", &planned.path))?,
                            )
                            .ok_or_else(ApiError::missing)?
                    } else {
                        chrono::DateTime::parse_from_rfc3339(
                            params["until"].as_str().ok_or_else(ApiError::missing)?,
                        )
                        .map_err(|_| error("workflow.graphSchema", &planned.path))?
                        .timestamp_millis()
                    };
                    if deadline > db::now() {
                        journal
                            .wait(run.version, node_id, active.node.version, deadline)
                            .await?;
                        run = current(s, run.id).await?;
                        waiting = true;
                        continue;
                    }
                    items.into_iter().take(selected).collect()
                }
                _ => return Err(error("workflow.runImplementation", &planned.path)),
            }
        };
        if *stop.borrow() {
            return Ok(());
        }
        let output = if let Some(mut output) = conditional {
            for port in &mut output.ports {
                port.items = successful_output(spec, port.skipped, std::mem::take(&mut port.items));
            }
            output
        } else if skipped && matches!(spec["type"].as_str(), Some("core.if" | "core.switch")) {
            Output {
                version: 1,
                ports: super::condition::ports(spec)?,
            }
        } else if skipped && spec["type"] == "host.preview" {
            super::preview::skipped(spec)
        } else if spec["type"] == "core.stop" {
            Output {
                version: 1,
                ports: vec![],
            }
        } else {
            Output {
                version: 1,
                ports: vec![Port {
                    name: "main".into(),
                    index: 0,
                    skipped,
                    items: if pin.is_some() {
                        result
                    } else {
                        successful_output(spec, skipped, result)
                    },
                }],
            }
        };
        let done = journal
            .complete(run.version, node_id, active.node.version, output)
            .await?;
        run = current(s, run.id).await?;
        completed.insert(
            planned.id.clone(),
            (
                done.node.clone(),
                journal.output(&s.db, &run, &done.node).await?,
            ),
        );
    }
    if *stop.borrow() {
        return Ok(());
    }
    if completed.len() == start.plan.nodes.len() {
        finish_execution(s, lease, "succeeded", "").await?;
    } else if waiting {
        journal.park(run.version).await?;
    } else {
        return Err(error("workflow.runMissingInput", "/plan"));
    }
    Ok(())
    }).await
}
fn successful_output(spec: &Value, skipped: bool, mut items: Vec<Item>) -> Vec<Item> {
    if !skipped
        && spec
            .pointer("/settings/mode")
            .and_then(Value::as_str)
            .unwrap_or("active")
            == "active"
        && spec
            .pointer("/settings/always_output")
            .and_then(Value::as_bool)
            == Some(true)
        && items.is_empty()
    {
        items.push(Item {
            json: Map::new(),
            binary: Default::default(),
            paired: vec![],
        });
    }
    items
}

fn set(items: &[Item], params: &[Value]) -> Result<Vec<Item>> {
    if items.len() != params.len() {
        return Err(crate::error::internal_fault(format!(
            "node parameters resolved for {} of {} items",
            params.len(),
            items.len()
        )));
    }
    items
        .iter()
        .zip(params)
        .map(|(item, params)| {
            let mut result = item.clone();
            if params["keep_other_fields"] != true {
                result.json.clear();
            }
            let fields = params["fields"].as_array().ok_or_else(ApiError::missing)?;
            let mut paths = Vec::<Vec<&str>>::new();
            for field in fields {
                let path = field["path"].as_str().ok_or_else(ApiError::missing)?;
                let parts = super::transform::path(path)?;
                if paths
                    .iter()
                    .any(|prior| prior.starts_with(&parts) || parts.starts_with(prior))
                {
                    return Err(error("workflow.graphSchema", "/params/fields"));
                }
                paths.push(parts.clone());
                super::transform::write(&mut result.json, &parts, field["value"].clone())?;
            }
            Ok(result)
        })
        .collect()
}

pub(crate) async fn scheduler(
    s: AppState,
    mut stop: tokio::sync::watch::Receiver<bool>,
    mut drain: tokio::sync::watch::Receiver<bool>,
) {
    let boot = s
        .cluster
        .as_ref()
        .filter(|c| c.transport_name() == "direct")
        .map_or_else(
            || format!("{}:{}", s.instance_id, uuid::Uuid::new_v4()),
            |c| c.node.clone(),
        );
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        if *stop.borrow() || *drain.borrow() {
            break;
        }
        let policy = match crate::accounts::resource_policy::load(&s.db).await {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(%error, "workflow resource policy unavailable");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if s.scheduler.claiming()
            && policy
                .workflow_concurrent_runs
                .is_none_or(|limit| (tasks.len() as u64) < limit)
        {
            match claim(&s, &boot).await {
                Ok(Some(lease)) => {
                    let s = s.clone();
                    let stop = stop.clone();
                    tasks.spawn(async move {
                        let database = s.db.clone();
                        let token = lease.clone();
                        if let Err(error) = executions::supervise(lease, &database, stop, |stop| async move {
                            let backend=ArtifactStore::for_state(&s).await?;
                            if let Err(error) = dispatch(&s, &backend, &token, &stop).await {
                                tracing::warn!(execution=token.execution().id,%error,"workflow execution stopped");
                                if !*stop.borrow() {
                                    let journal = super::journal::Journal {
                                        db:&s.db, vault:&s.vault, lease:&token,
                                        assets:None, authority:None,
                                    };
                                    if let Err(failure) = journal.record_execution_failure(&error.stored()).await {
                                        tracing::warn!(execution=token.execution().id,%failure,"workflow diagnostic could not be persisted");
                                    }
                                    record_failure(&s.db, token.execution().id, &error.to_string()).await;
                                    finish_execution(&s, &token, "failed", failure_reason(&error)).await?;
                                }
                            }
                            Ok(())
                        }).await {
                            tracing::warn!(%error, "workflow supervision stopped");
                        }
                    });
                    continue;
                }
                Ok(None) => {}
                Err(error) => tracing::error!(%error,"workflow claim failed"),
            }
        }
        tokio::select! {_ = tokio::time::sleep(Duration::from_millis(100))=>{},_ = stop.changed()=>{},_ = drain.changed()=>{}}
    }
    while tasks.join_next().await.is_some() {}
}
pub(crate) async fn claim(s: &AppState, boot: &str) -> Result<Option<Lease>> {
    let mut candidates = runs::Entity::find()
        .filter(runs::Column::State.is_in(["queued", "running", "waiting", "cancelling"]))
        .order_by_desc(runs::Column::Priority)
        .order_by_asc(runs::Column::CreatedAt)
        .order_by_asc(runs::Column::Id)
        .paginate(&s.db, 500);
    // A page full of leased or future waiting executions must not hide runnable
    // executions behind it. Lease::claim_in remains the authoritative CAS.
    while let Some(page) = candidates.fetch_and_next().await? {
        for candidate in page {
            if matches!(candidate.state.as_str(), "running" | "cancelling")
                && crate::scheduler::nodes::direct_owner_alive(
                    s.cluster.as_deref(),
                    &candidate.lease_owner,
                )
                .await?
                    == Some(true)
            {
                continue;
            }
            let tx = crate::variables::transaction(s, candidate.workspace_id.into()).await?;
            if let Some(lease) = Lease::claim_in(
                &tx,
                Execution {
                    kind: Kind::Workflow,
                    workspace: candidate.workspace_id,
                    id: candidate.id,
                },
                candidate.lease_epoch,
                boot,
                db::now(),
            )
            .await?
            {
                tx.commit().await?;
                return Ok(Some(lease));
            }
            tx.rollback().await?;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
