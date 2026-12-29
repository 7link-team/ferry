//! Workflow operations use the same SSH/Agent channel, reservations and slots as Actions.
use crate::{
    accounts::workspace::Scope,
    entities::workflow_executions,
    error::{ApiError, Result},
    hosts::{channel::HostChannel, execution},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::http::StatusCode;
use bytes::Bytes;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr};
use serde_json::{Value, json};
use std::time::Duration;

#[cfg(test)]
const NODE_LOG_LIMIT: usize = 256 * 1024;
#[derive(Default)]
pub(super) struct NodeLog {
    text: String,
    limit: Option<u64>,
    truncated: bool,
    pub(super) dirty: bool,
}
impl NodeLog {
    pub(super) fn with_limit(limit: Option<u64>) -> Self {
        Self {
            limit,
            ..Default::default()
        }
    }
    /// Lifecycle metadata only; callers never include prompts, credentials or bodies.
    pub(super) fn event(&mut self, event: &str, fields: serde_json::Value) {
        self.push(
            "event",
            serde_json::json!({"event":event,"data":fields})
                .to_string()
                .as_bytes(),
        );
    }
    pub(super) fn push(&mut self, stream: &str, bytes: &[u8]) {
        if bytes.is_empty() || self.truncated {
            return;
        }
        let limit = ferry_protocol::resources::byte_limit(self.limit);
        let entry = format!(
            "[{}] [{}] {}\n",
            chrono::Utc::now().to_rfc3339(),
            stream,
            String::from_utf8_lossy(&bytes[..bytes.len().min(limit)])
        );
        let mut end = entry.len().min(limit.saturating_sub(self.text.len()));
        while !entry.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&entry[..end]);
        self.truncated = end < entry.len() || bytes.len() > limit;
        self.dirty = true;
    }
    pub(super) async fn flush(&mut self, s: &AppState, node: Option<i64>) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(id) = node {
            use crate::entities::workflow_node_runs as nodes;
            nodes::Entity::update_many()
                .col_expr(nodes::Column::Logs, Expr::value(self.text.clone()))
                .col_expr(nodes::Column::LogsTruncated, Expr::value(self.truncated))
                .col_expr(nodes::Column::LogsUpdatedAt, Expr::value(crate::db::now()))
                .filter(nodes::Column::Id.eq(id))
                .filter(nodes::Column::State.eq("running"))
                .exec(&s.db)
                .await?;
        }
        self.dirty = false;
        Ok(())
    }
}

pub(super) fn invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("workflow.hostExecutionFailed"),
    )
}
pub(super) fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Apply a graph default only to operations which explicitly support hosts.
pub(super) fn effective(graph: &Value, node: &Value) -> Value {
    let mut node = node.clone();
    if node.pointer("/settings/runtime").is_none_or(Value::is_null)
        && super::graph::manifest(&node).is_some_and(|m| {
            m["runtime"]["allowed"]
                .as_array()
                .is_some_and(|a| a.contains(&json!("host")))
        })
    {
        if let Some(default) = graph.pointer("/settings/execution") {
            if !node["settings"].is_object() {
                node["settings"] = json!({});
            }
            for key in ["runtime", "target_kind", "target_ref"] {
                if let Some(value) = default.get(key) {
                    if key != "runtime"
                        || super::graph::manifest(&node).is_some_and(|m| {
                            m["runtime"]["allowed"]
                                .as_array()
                                .is_some_and(|a| a.contains(value))
                        })
                    {
                        node["settings"][key] = value.clone();
                    }
                }
            }
        }
    }
    node
}
pub(super) fn requested(node: &Value) -> bool {
    node.pointer("/settings/runtime")
        .and_then(Value::as_str)
        .or_else(|| super::graph::manifest(node).and_then(|m| m["runtime"]["default"].as_str()))
        == Some("host")
}

pub(super) async fn active(s: &AppState, run: &workflow_executions::Model) -> Result<()> {
    execution_scope(s, run).await?.require("hosts.terminal")
}

pub(super) async fn execution_scope(
    s: &AppState,
    run: &workflow_executions::Model,
) -> Result<Scope> {
    if crate::executions::stop_requested() {
        return Err(crate::executions::ownership_lost());
    }
    let scope = Scope::for_actor(s, run.workspace_id.into(), run.triggered_by.into()).await?;
    scope.require("workflows.run")?;
    let workflow = super::scoped(&s.db, scope.workspace_id, run.workflow_id.into()).await?;
    crate::definitions::access::require(
        &s.db,
        &scope,
        &workflow,
        crate::definitions::access::Operation::Run,
    )
    .await?;
    if workflow.lifecycle != "active"
        || workflow_executions::Entity::find_by_id(run.id)
            .one(&s.db)
            .await?
            .is_none_or(|r| r.state != "running")
    {
        return Err(ApiError::forbidden());
    }
    Ok(scope)
}

/// Stop server-side work when its execution or authority is revoked. Native CLI
/// sessions retain their own acknowledged cancellation and cleanup path.
pub(super) fn while_active<'a, T: 'a>(
    s: &'a AppState,
    run: &'a workflow_executions::Model,
    work: impl std::future::Future<Output = Result<T>> + 'a,
) -> impl std::future::Future<Output = Result<T>> + 'a {
    // Box before constructing the guard future: large operation state must not
    // be embedded in every caller's async state or copied on its worker stack.
    let work = Box::pin(work);
    async move {
        execution_scope(s, run).await?;
        let (_idle, idle) = tokio::sync::watch::channel(false);
        let mut stop = crate::executions::stop_signal().unwrap_or(idle);
        let monitor = async {
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Err(error) = execution_scope(s, run).await {
                    return error;
                }
            }
        };
        tokio::select! {
            result = work => result,
            error = monitor => Err(error),
            _ = stop.changed() => Err(crate::executions::ownership_lost()),
        }
    }
}

/// Opens the host with a fresh private directory for scripts. Windows hosts run
/// them through Git's sh.
pub(super) async fn private_channel(
    s: &AppState,
    workspace: i64,
    row: &crate::entities::hosts::Model,
) -> Result<(Box<dyn HostChannel>, String)> {
    let ch = crate::hosts::remote::open(s, &Id::from(workspace), &Id::from(row.id)).await?;
    if row.os == "windows" {
        let shell = crate::hosts::windows_shell::GitShell::open(ch).await?;
        let private = shell.private_dir("ferry-workflow").await?;
        Ok((Box::new(shell), private))
    } else {
        let private = format!("/tmp/workflow-{}", uuid::Uuid::new_v4());
        let output = ch
            .exec(
                &format!("umask 077; mkdir {}", quote(&private)),
                Duration::from_secs(15),
            )
            .await?;
        if output.code != 0 {
            return Err(invalid());
        }
        Ok((ch, private))
    }
}

/// The script is transferred privately: credentials never appear in command arguments.
pub(super) async fn execute(
    s: &AppState,
    run: &workflow_executions::Model,
    node: &Value,
    script: &str,
    log_output: bool,
) -> Result<Value> {
    execute_with_credential(s, run, node, script, log_output, None).await
}

pub(super) async fn execute_with_credential(
    s: &AppState,
    run: &workflow_executions::Model,
    node: &Value,
    script: &str,
    log_output: bool,
    credential: Option<&(String, String, String)>,
) -> Result<Value> {
    let policy = crate::accounts::resource_policy::load(&s.db).await?;
    if !ferry_protocol::resources::allows(policy.command_bytes, script.len()) {
        return Err(invalid());
    }
    let log_node = if log_output {
        use crate::entities::workflow_node_runs as nodes;
        nodes::Entity::find()
            .filter(nodes::Column::ExecutionId.eq(run.id))
            .filter(nodes::Column::NodeId.eq(node["id"].as_str().unwrap_or("")))
            .filter(nodes::Column::State.eq("running"))
            .order_by_desc(nodes::Column::Id)
            .one(&s.db)
            .await?
            .map(|row| row.id)
    } else {
        None
    };
    let target = target(node).ok_or_else(invalid)?;
    // Keep the command exchange out of the host lease's async state.
    on_host(s, run, node, target, |row, lease| Box::pin(async move {
            let (ch, private) = private_channel(s, run.workspace_id, &row).await?;
            let result = async {
                let path = format!("{private}/operation.sh");
                let environment = if credential.is_some() { crate::pipelines::runs::credential_environment(ch.as_ref(), &private, credential).await? } else { String::new() };
                let bytes = Bytes::from(format!("{environment}\n{script}"));
                ch.write_file(&path, 0o700, Box::pin(futures::stream::once(async move {Ok(bytes)}))).await?;
                let (cancel, receiver) = tokio::sync::watch::channel(false);
                let (sender, mut output) = tokio::sync::mpsc::channel(16);
                let command = format!("sh {}", quote(&path));
                let task = ch.exec_stream(&command, Duration::from_secs(policy.task_timeout_seconds.unwrap_or(0)), sender, receiver);
                tokio::pin!(task);
                let mut stdout = Vec::new();
                let mut node_log = NodeLog::with_limit(policy.log_output_bytes);
                let mut log_tick = tokio::time::interval(Duration::from_millis(250));
                let mut stderr_len = 0usize;
                let mut failure = None;
                let mut output_open = true;
                let mut check = tokio::time::interval(Duration::from_millis(500));
                let mut renewal = tokio::time::interval(Duration::from_secs(10));
                let mut code = loop {
                    tokio::select! {
                        result = &mut task => break result?,
                        chunk = output.recv(), if output_open => if let Some((kind, bytes)) = chunk {
                            if log_node.is_some() { node_log.push(&kind, &bytes); }
                            if kind == "stdout" {
                                if !ferry_protocol::resources::allows(policy.command_output_bytes, stdout.len().saturating_add(stderr_len).saturating_add(bytes.len())) { failure.get_or_insert_with(invalid); let _ = cancel.send(true); }
                                else { stdout.extend_from_slice(&bytes); }
                            } else { stderr_len += bytes.len(); if !ferry_protocol::resources::allows(policy.command_output_bytes, stderr_len.saturating_add(stdout.len())) { failure.get_or_insert_with(invalid); let _=cancel.send(true); } }
                        } else { output_open = false; },
                        _ = log_tick.tick(), if log_node.is_some() && node_log.dirty => if let Err(error) = node_log.flush(s, log_node).await { failure.get_or_insert(error); let _ = cancel.send(true); },
                        _ = check.tick() => if let Err(error) = active(s, run).await { failure.get_or_insert(error); let _ = cancel.send(true); },
                        _ = renewal.tick() => if !lease.renew(&s.db).await.unwrap_or(false) { failure.get_or_insert_with(crate::executions::ownership_lost); let _=cancel.send(true); },
                    }
                };
                // Drain chunks queued immediately before process completion.
                while let Ok((kind, bytes)) = output.try_recv() {
                    if log_node.is_some() { node_log.push(&kind, &bytes); }
                    if kind == "stdout" { if !ferry_protocol::resources::allows(policy.command_output_bytes, stdout.len().saturating_add(stderr_len).saturating_add(bytes.len())) {code=-1;} else {stdout.extend_from_slice(&bytes);} }
                    else { stderr_len += bytes.len(); if !ferry_protocol::resources::allows(policy.command_output_bytes, stderr_len.saturating_add(stdout.len())) { code = -1; } }
                }
                node_log.flush(s, log_node).await?;
                if let Some(error) = failure { return Err(error); }
                active(s, run).await?;
                if code != 0 { return Err(invalid()); }
                Ok(json!({"stdout":String::from_utf8(stdout).map_err(|_| invalid())?,"execution_host":{"id":Id::from(row.id),"name":row.name,"connection":row.connection}}))
            }.await;
            // Only the freshly generated private directory is removed.
            let cleaned = ch.exec(&format!("rm -rf -- {}", quote(&private)), Duration::from_secs(30)).await?;
            if cleaned.code != 0 { return Err(invalid()); }
            result
    })).await
}

/// The node's explicit host or host group target.
pub(super) fn target(node: &Value) -> Option<(i64, bool)> {
    let target = node
        .pointer("/settings/target_ref")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v > 0)?;
    let group = node
        .pointer("/settings/target_kind")
        .and_then(Value::as_str)
        == Some("host_group");
    Some((target, group))
}

/// Holds an execution slot on `target` (a host, or a member of a host group) for
/// the duration of `body`, after any exclusive reservation of that host ends.
/// The body renews the lease while it runs; the slot is always released.
pub(super) async fn on_host<T, F, Fut>(
    s: &AppState,
    run: &workflow_executions::Model,
    node: &Value,
    (target, group): (i64, bool),
    body: F,
) -> Result<T>
where
    F: FnOnce(crate::entities::hosts::Model, std::sync::Arc<execution::Lease>) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let lease = loop {
        active(s, run).await?;
        let tx = crate::variables::transaction(s, run.workspace_id.into()).await?;
        if crate::members::ownership::enabled() && !group {
            use crate::entities::hosts;
            let host = hosts::Entity::find_by_id(target)
                .filter(hosts::Column::WorkspaceId.eq(run.workspace_id))
                .one(&tx)
                .await?
                .ok_or_else(ApiError::missing)?;
            crate::members::ownership::usable(&tx, &host, run.workspace_id.into()).await?;
        }
        let candidates = execution::candidates(
            &tx,
            run.workspace_id,
            if group { 0 } else { target },
            if group { target } else { 0 },
            false,
            &[],
        )
        .await?;
        if candidates.is_empty() {
            return Err(invalid());
        }
        let mut chosen = None;
        for (host, policy, load) in candidates {
            if load < policy.capacity as usize {
                if let Some(lease) = execution::try_acquire(
                    &tx,
                    host.id,
                    policy.capacity,
                    run.id,
                    &format!("workflow:{}", node["id"].as_str().unwrap_or_default()),
                )
                .await?
                {
                    chosen = Some(lease);
                    break;
                }
            }
        }
        tx.commit().await?;
        if let Some(lease) = chosen {
            break lease;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let lease = std::sync::Arc::new(lease);
    let machine = crate::members::ownership::is_machine(&s.db, lease.host).await;
    let work = async {
        let (_idle, idle) = tokio::sync::watch::channel(false);
        let mut stop = crate::executions::stop_signal().unwrap_or(idle);
        let lease_ref = &*lease;
        let mut renewed = std::time::Instant::now();
        let guards = crate::hosts::runner::reservations::wait_for_reservation(
            crate::hosts::runner::reservations::reserve_with(
                s.cluster.as_ref(),
                vec![lease.host.to_string()],
            ),
            &mut stop,
            || {
                let renew = renewed.elapsed() >= Duration::from_secs(10);
                if renew {
                    renewed = std::time::Instant::now();
                }
                async move {
                    active(s, run).await?;
                    if renew && !lease_ref.renew(&s.db).await? {
                        return Err(crate::executions::ownership_lost());
                    }
                    Ok(true)
                }
            },
        )
        .await?
        .ok_or_else(crate::executions::ownership_lost)?;
        guards
            .run(async {
                active(s, run).await?;
                if !lease.renew(&s.db).await? {
                    return Err(crate::executions::ownership_lost());
                }
                let row = crate::entities::hosts::Entity::find_by_id(lease.host)
                    .one(&s.db)
                    .await?
                    .ok_or_else(invalid)?;
                body(row, lease.clone()).await
            })
            .await
    };
    let result = match machine {
        Ok(false) => work.await,
        Ok(true) => tokio::select! {
            result = work => result,
            _ = crate::members::ownership::wait_for_revocation(|| async {
                active(s, run).await?;
                crate::members::ownership::require_machine_share(&s.db, lease.host, run.workspace_id).await
            }) => Err(ApiError::forbidden()),
        },
        Err(error) => Err(error),
    };
    lease.release(&s.db).await?;
    result
}

/// Batch command inputs are data, never interpolated into executable script text.
pub(super) fn command_script(params: &Value) -> Result<String> {
    if !matches!(params["shell"].as_str(), Some("auto" | "sh"))
        || !params["input_assets"]
            .as_object()
            .is_some_and(|assets| assets.is_empty())
    {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("workflow.runImplementation"),
        ));
    }
    let mut script = String::from("#!/bin/sh\nset -eu\n");
    for (key, value) in params["input_env"].as_object().ok_or_else(invalid)? {
        if key.is_empty()
            || !key.bytes().enumerate().all(|(index, byte)| {
                byte.is_ascii_alphabetic() || byte == b'_' || (index > 0 && byte.is_ascii_digit())
            })
        {
            return Err(invalid());
        }
        let text = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        if text.contains('\0') {
            return Err(invalid());
        }
        script.push_str(&format!("export FERRY_INPUT_{key}={}\n", quote(&text)));
    }
    script.push_str(
        params["command"]
            .as_str()
            .filter(|value| !value.trim().is_empty() && !value.contains("{{"))
            .ok_or_else(invalid)?,
    );
    script.push('\n');
    Ok(script)
}

pub(super) fn git_script(operation: &str, params: &Value) -> Result<String> {
    let anonymous = params["auth_mode"] == "anonymous" && params.get("connection_id").is_none();
    if anonymous && !super::graph::anonymous_git_url(params["url"].as_str().unwrap_or_default()) {
        return Err(invalid());
    }
    let git = "git -c core.hooksPath=/dev/null -c protocol.file.allow=never -c protocol.ext.allow=never -c http.followRedirects=false";
    let url = || -> Result<String> {
        let raw = params["url"].as_str().ok_or_else(invalid)?;
        let url = reqwest::Url::parse(raw).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https" | "ssh")
            || url.host_str().is_none()
            || url.password().is_some()
            || (matches!(url.scheme(), "http" | "https") && !url.username().is_empty())
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        Ok(quote(raw))
    };
    let directory = || -> Result<String> {
        let directory = params["directory"].as_str().ok_or_else(invalid)?;
        crate::hosts::channel::check_path(directory)?;
        Ok(quote(directory))
    };
    let remote = || -> Result<String> {
        if params.get("url").is_some() {
            url()
        } else {
            Ok("origin".into())
        }
    };
    let reference = |key: &str| -> Result<String> {
        let raw = params[key].as_str().ok_or_else(invalid)?;
        if raw.is_empty()
            || raw.len() > 512
            || raw.starts_with('-')
            || raw.chars().any(char::is_control)
            || raw.contains([':', '\\', '~', '^', '?', '*', '[', ' '])
            || raw.contains("..")
            || raw.contains("@{")
            || raw.ends_with('.')
            || raw.ends_with('/')
        {
            return Err(invalid());
        }
        Ok(quote(raw))
    };
    let message = || -> Result<String> {
        let text = params["message"]
            .as_str()
            .filter(|v| !v.trim().is_empty() && v.len() <= 102400 && !v.contains('\0'))
            .ok_or_else(invalid)?;
        Ok(quote(text))
    };
    let identity = || -> Result<String> {
        let name = params["author_name"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 200 && !v.chars().any(char::is_control))
            .ok_or_else(invalid)?;
        let email = params["author_email"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 320 && !v.chars().any(char::is_control))
            .ok_or_else(invalid)?;
        Ok(format!(
            "-c user.name={} -c user.email={} -c commit.gpgsign=false",
            quote(name),
            quote(email)
        ))
    };
    let command = match operation {
        "remote_refs" => format!("{git} ls-remote --heads --tags -- {}", url()?),
        "clone" => format!(
            "{git} clone --depth {} -- {} {}",
            params["depth"].as_u64().unwrap_or(1).clamp(1, 10000),
            url()?,
            directory()?
        ),
        "status" => format!("{git} -C {} status --porcelain=v1 --branch", directory()?),
        "log" => format!(
            "{git} -C {} log -n {} --format='%H%x09%an%x09%ae%x09%aI%x09%s' --",
            directory()?,
            params["limit"].as_u64().unwrap_or(20).clamp(1, 100)
        ),
        "branches" => format!("{git} -C {} branch --all --no-color", directory()?),
        "tags" => format!("{git} -C {} tag --list", directory()?),
        "fetch" => format!(
            "{git} -C {} fetch --no-recurse-submodules -- {}",
            directory()?,
            remote()?
        ),
        "pull" => format!(
            "{git} -C {} pull --ff-only --no-recurse-submodules -- {} {}",
            directory()?,
            remote()?,
            reference("ref")?
        ),
        "push" => format!(
            "{git} -C {} push --porcelain -- {} {}",
            directory()?,
            remote()?,
            quote(&format!(
                "HEAD:refs/heads/{}",
                params["branch"].as_str().ok_or_else(invalid)?
            ))
        ),
        "checkout" => format!(
            "{git} -C {} switch -- {}",
            directory()?,
            reference("branch")?
        ),
        "create_branch" => format!(
            "{git} -C {} branch -- {} {}",
            directory()?,
            reference("branch")?,
            reference("ref")?
        ),
        "delete_branch" => format!(
            "{git} -C {} branch -d -- {}",
            directory()?,
            reference("branch")?
        ),
        "create_tag" => format!(
            "{git} -C {} tag -- {} {}",
            directory()?,
            reference("tag")?,
            reference("ref")?
        ),
        "delete_tag" => format!("{git} -C {} tag -d -- {}", directory()?, reference("tag")?),
        "diff" => format!(
            "{git} -C {} diff --no-ext-diff --no-textconv {} {} --",
            directory()?,
            reference("from")?,
            reference("to")?
        ),
        "show" => format!(
            "{git} -C {} show --no-ext-diff --no-textconv --format=fuller --stat {} --",
            directory()?,
            reference("ref")?
        ),
        "add" => {
            let path = params["path"].as_str().ok_or_else(invalid)?;
            if path.is_empty()
                || path.len() > 4096
                || path.starts_with('/')
                || path.contains(['\\', ':', '\0'])
                || path.split('/').any(|v| v == "..")
            {
                return Err(invalid());
            }
            format!("{git} -C {} add -- {}", directory()?, quote(path))
        }
        "commit" => format!(
            "{git} {} -C {} commit -m {}",
            identity()?,
            directory()?,
            message()?
        ),
        "merge" => format!(
            "{git} -C {} merge --ff-only -- {}",
            directory()?,
            reference("ref")?
        ),
        "cherry_pick" => format!(
            "{git} {} -C {} cherry-pick -- {}",
            identity()?,
            directory()?,
            reference("ref")?
        ),
        "revert" => format!(
            "{git} {} -C {} revert --no-edit -- {}",
            identity()?,
            directory()?,
            reference("ref")?
        ),
        "reset" => {
            let mode = params["mode"].as_str().unwrap_or("soft");
            if !matches!(mode, "soft" | "mixed" | "hard") {
                return Err(invalid());
            }
            format!(
                "{git} -C {} reset --{mode} {} --",
                directory()?,
                reference("ref")?
            )
        }
        "stash" => format!("{git} -C {} stash push -m {}", directory()?, message()?),
        "stash_list" => format!("{git} -C {} stash list", directory()?),
        "stash_pop" => format!("{git} -C {} stash pop", directory()?),
        "remotes" => format!("{git} -C {} remote -v", directory()?),
        _ => return Err(invalid()),
    };
    if operation == "push" {
        reference("branch")?;
    }
    let isolation = if anonymous {
        let mut isolation = "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_COUNT=0\nunset GIT_CONFIG_PARAMETERS GIT_ASKPASS SSH_ASKPASS GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR\nexport HOME=\"$(dirname \"$0\")\" XDG_CONFIG_HOME=\"$(dirname \"$0\")\"\n".to_owned();
        if operation == "remote_refs" {
            isolation.push_str("cd \"$HOME\"\n");
        }
        // Never inherit repository-local credentials, URL rewrites or config includes.
        if matches!(operation, "fetch" | "pull" | "push") {
            isolation.push_str(&format!("if git -C {} config --local --name-only --get-regexp '^(credential\\.|http\\.|url\\.|include\\.|includeif\\.|core\\.askpass)' >/dev/null; then exit 1; else test \"$?\" = 1 || exit 1; fi\n", directory()?));
        }
        isolation
    } else {
        String::new()
    };
    Ok(format!(
        "#!/bin/sh\nset -eu\nexport GIT_TERMINAL_PROMPT=0 GIT_OPTIONAL_LOCKS=0\n{isolation}{command}\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{ColumnTrait, ConnectionTrait, IntoActiveModel, QueryFilter};

    #[test]
    fn command_inputs_are_data_and_unsupported_shells_are_rejected() {
        let value = "$(printf INJECTED); 'quoted'\nnext line";
        let params = json!({"command":"printf '%s' \"$FERRY_INPUT_MESSAGE\"", "shell":"sh", "input_env":{"MESSAGE":value}, "input_assets":{}});
        let script = command_script(&params).unwrap();
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), value);
        for patch in [
            json!({"shell":"powershell"}),
            json!({"input_assets":{"file":"123"}}),
            json!({"input_env":{"X;bad":"injection"}}),
            json!({"command":"echo {{ unsafe }}"}),
        ] {
            let mut bad = params.clone();
            for (key, value) in patch.as_object().unwrap() {
                bad[key] = value.clone();
            }
            assert!(command_script(&bad).is_err());
        }
    }

    #[test]
    fn anonymous_git_ignores_host_auth_and_refuses_local_auth_configuration() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            process::Command,
        };
        let temp = tempfile::tempdir().unwrap();
        let private = temp.path().join("private");
        std::fs::create_dir(&private).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/repo.git", listener.local_addr().unwrap());
        let request = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(error) => panic!("anonymous Git did not connect: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut raw = Vec::new();
            while raw.len() < 16384 && !raw.ends_with(b"\r\n\r\n") {
                let mut chunk = [0; 1024];
                let count = stream.read(&mut chunk).unwrap();
                if count == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..count]);
            }
            stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=git\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            String::from_utf8_lossy(&raw).to_ascii_lowercase()
        });
        let poison = temp.path().join("poison");
        std::fs::create_dir(&poison).unwrap();
        std::fs::write(
            poison.join(".gitconfig"),
            "[http]\n extraHeader = Authorization: Bearer PRIVATE_HOST_TOKEN\n",
        )
        .unwrap();
        let script = private.join("anonymous.sh");
        std::fs::write(
            &script,
            git_script("remote_refs", &json!({"url":url,"auth_mode":"anonymous"})).unwrap(),
        )
        .unwrap();
        let output = Command::new("sh")
            .arg(&script)
            .env("HOME", &poison)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!request.join().unwrap().contains("authorization:"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE_HOST_TOKEN"));
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg(&root)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&root)
                .args([
                    "config",
                    "http.extraHeader",
                    "Authorization: Bearer PRIVATE_LOCAL_TOKEN"
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        let directory = if cfg!(windows) {
            let out = Command::new("cygpath")
                .arg("-u")
                .arg(&root)
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        } else {
            root.to_string_lossy().into_owned()
        };
        std::fs::write(&script,git_script("fetch",&json!({"url":"https://example.invalid/repo.git","directory":directory,"auth_mode":"anonymous"})).unwrap()).unwrap();
        let output = Command::new("sh").arg(&script).output().unwrap();
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE_LOCAL_TOKEN"));
    }

    #[test]
    fn default_logs_keep_output_beyond_former_quota() {
        let mut log = NodeLog::default();
        log.push("stdout", &vec![b'x'; 256 * 1024 + 1]);
        assert!(log.text.len() > 256 * 1024);
        assert!(!log.truncated);
    }

    #[test]
    fn node_logs_bound_unicode_and_stop_growing_after_truncation() {
        let mut log = NodeLog::with_limit(Some(NODE_LOG_LIMIT as u64));
        log.push("stderr", "failure 中文".repeat(NODE_LOG_LIMIT).as_bytes());
        assert!(log.truncated);
        assert!(log.text.len() <= NODE_LOG_LIMIT);
        assert!(log.text.contains("[stderr] failure 中文"));
        let frozen = log.text.clone();
        log.dirty = false;
        log.push("stdout", b"must not keep writing");
        assert_eq!(log.text, frozen);
        assert!(!log.dirty);
    }

    #[test]
    fn node_logs_keep_both_streams_and_ignore_empty_chunks() {
        let mut log = NodeLog::default();
        log.push("stdout", b"");
        assert!(!log.dirty);
        log.push("stdout", b"first");
        log.push("stderr", b"second");
        assert!(log.text.contains("[stdout] first"));
        assert!(log.text.contains("[stderr] second"));
        assert!(!log.truncated);
    }

    async fn waiting_fixture() -> (
        tempfile::TempDir,
        super::super::journal::tests::Fixture,
        AppState,
        i64,
    ) {
        use crate::entities::{users, workspaces};
        use sea_orm::Set;
        let fixture = super::super::journal::tests::Fixture::new().await;
        users::Entity::insert(users::ActiveModel {
            id: Set(3),
            email: Set("host-wait@example.invalid".into()),
            name: Set("Host wait".into()),
            password_hash: Set(String::new()),
            is_superadmin: Set(1),
            active: Set(1),
            version: Set(1),
            created_at: Set(0),
            updated_at: Set(0),
            last_login_at: Set(None),
            last_login_ip: Set(None),
        })
        .exec(&fixture.db)
        .await
        .unwrap();
        workspaces::Entity::insert(workspaces::ActiveModel {
            avatar: sea_orm::Set(None),
            timezone: Set(None),
            id: Set(11),
            slug: Set("host-wait".into()),
            name: Set("Host wait".into()),
            owner_id: Set(3),
            join_code: Set("host-wait".into()),
            pipeline_run_number: Set(0),
            workflow_execution_number: Set(0),
            created_at: Set(0),
            updated_at: Set(0),
        })
        .exec(&fixture.db)
        .await
        .unwrap();
        let host = i64::from(rand::random::<u32>()) + 100;
        fixture.db.execute_unprepared(&format!("INSERT INTO hosts (id,workspace_id,name,address,port,username,connection,state,group_id,description,host_key,runner_key_hash,enroll_token,enroll_token_hash,jump_host_id,seen_at,created_at,updated_at,version,os,arch,agent_version,metrics,credential_id) VALUES ({host},11,'host wait','127.0.0.1',22,'fixture','runner','online',0,'','','','','',0,0,0,0,1,'linux','x86_64','','',0)")).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = std::sync::Arc::new(crate::state::State {
            ids: std::sync::Arc::new(
                crate::snowflake::Generator::new(1, std::time::Instant::now()).unwrap(),
            ),
            db: fixture.db.clone(),
            data_dir: dir.path().into(),
            instance_id: "host-wait".into(),
            server_mode: false,
            secure_cookie: false,
            bind: "127.0.0.1:0".parse().unwrap(),
            vault: crate::vault::Vault::open(dir.path(), false).unwrap(),
            cluster: None,
            conversation_changed: Default::default(),
            host_monitor: Default::default(),
            geoip: Default::default(),
            scheduler: Default::default(),
            monitor: Default::default(),
        });
        (dir, fixture, s, host)
    }

    async fn slot(s: &AppState, host: i64) -> Option<crate::entities::host_execution_slots::Model> {
        use crate::entities::host_execution_slots as slots;
        slots::Entity::find()
            .filter(slots::Column::HostId.eq(host))
            .one(&s.db)
            .await
            .unwrap()
    }

    async fn blocked(
        s: &AppState,
        run: workflow_executions::Model,
        host: i64,
    ) -> tokio::task::JoinHandle<Result<Value>> {
        let state = s.clone();
        let node =
            json!({"id":"git","settings":{"target_ref":host.to_string(),"target_kind":"host"}});
        let task = tokio::spawn(async move { execute(&state, &run, &node, "exit 0", false).await });
        for _ in 0..100 {
            if slot(s, host).await.is_some() {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        task.abort();
        panic!("workflow never acquired its execution slot");
    }

    #[tokio::test]
    async fn cancelling_while_waiting_for_exclusive_reservation_releases_the_slot() {
        let (_dir, fixture, s, host) = waiting_fixture().await;
        let _upgrade = crate::hosts::runner::reservations::exclusive(&host.to_string()).await;
        let mut task = blocked(&s, fixture.run().await, host).await;
        s.db.execute_unprepared("UPDATE workflow_executions SET state='cancelling'")
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), &mut task).await;
        if result.is_err() {
            task.abort();
            let _ = task.await;
        }
        let result = result
            .expect("cancellation must not wait for the upgrade to finish")
            .unwrap();
        assert_eq!(result.unwrap_err().0, StatusCode::FORBIDDEN);
        assert!(slot(&s, host).await.is_none());
    }

    #[tokio::test]
    async fn revoked_actor_while_waiting_for_upgrade_releases_the_slot() {
        let (_dir, fixture, s, host) = waiting_fixture().await;
        let _upgrade = crate::hosts::runner::reservations::exclusive(&host.to_string()).await;
        let mut task = blocked(&s, fixture.run().await, host).await;
        s.db.execute_unprepared("UPDATE users SET active=0 WHERE id=3")
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), &mut task).await;
        if result.is_err() {
            task.abort();
            let _ = task.await;
        }
        assert!(
            result
                .expect("revocation must not wait for the upgrade")
                .unwrap()
                .is_err()
        );
        assert!(slot(&s, host).await.is_none());
    }

    #[tokio::test]
    async fn exclusive_reservation_wait_renews_the_execution_slot() {
        let (_dir, fixture, s, host) = waiting_fixture().await;
        let _upgrade = crate::hosts::runner::reservations::exclusive(&host.to_string()).await;
        let mut task = blocked(&s, fixture.run().await, host).await;
        let before = slot(&s, host).await.unwrap().expires_at;
        tokio::time::sleep(Duration::from_secs(11)).await;
        let renewed = slot(&s, host).await.unwrap().expires_at;
        s.db.execute_unprepared("UPDATE workflow_executions SET state='cancelling'")
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), &mut task).await;
        if result.is_err() {
            task.abort();
            let _ = task.await;
        }
        assert!(
            renewed > before,
            "waiting for an upgrade must retain capacity ownership"
        );
        assert!(result.unwrap().unwrap().is_err());
        assert!(slot(&s, host).await.is_none());
    }

    #[tokio::test]
    async fn stolen_slot_cannot_open_a_channel_after_the_upgrade_finishes() {
        let (_dir, fixture, s, host) = waiting_fixture().await;
        let upgrade = crate::hosts::runner::reservations::exclusive(&host.to_string()).await;
        let mut task = blocked(&s, fixture.run().await, host).await;
        let mut successor = slot(&s, host).await.unwrap().into_active_model();
        successor.owner = sea_orm::Set("successor".into());
        crate::entities::host_execution_slots::Entity::update(successor)
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(slot(&s, host).await.unwrap().owner, "successor");
        drop(upgrade);
        let result = tokio::time::timeout(Duration::from_secs(2), &mut task).await;
        if result.is_err() {
            task.abort();
            let _ = task.await;
        }
        let error = result.unwrap().unwrap().unwrap_err();
        assert_eq!(error.2.unwrap().key, "execution.leaseLost");
        assert_eq!(slot(&s, host).await.unwrap().owner, "successor");
    }
    #[test]
    fn git_rejects_local_transports_and_embedded_secrets_and_quotes_host_paths() {
        for url in [
            "file:///etc/passwd",
            "ext::sh -c evil",
            "https://token@example.org/repo",
            "https://user:secret@example.org/repo",
        ] {
            assert!(git_script("remote_refs", &json!({"url":url})).is_err());
        }
        assert!(git_script("log", &json!({"directory":"../outside"})).is_err());
        let script = git_script(
            "log",
            &json!({"directory":"/srv/repo'; touch /tmp/escape #","limit":20}),
        )
        .unwrap();
        assert!(script.contains("'/srv/repo'\\''; touch /tmp/escape #'"));
        assert!(script.contains("protocol.file.allow=never"));
    }
    #[test]
    fn git_write_operations_reject_option_and_path_injection() {
        for value in [
            "--upload-pack=evil",
            "HEAD:refs/heads/main",
            "../outside",
            "x\nmain",
            "main^",
            "x@{1}",
        ] {
            for (op, key) in [
                ("checkout", "branch"),
                ("push", "branch"),
                ("create_branch", "branch"),
                ("delete_tag", "tag"),
                ("merge", "ref"),
                ("reset", "ref"),
            ] {
                let mut params = json!({"directory":"/srv/repo","ref":"HEAD","mode":"soft"});
                params[key] = json!(value);
                assert!(git_script(op, &params).is_err(), "{op}: {value}");
            }
        }
        for path in ["../outside", "/etc/passwd", "C:/outside", "a/../../b"] {
            assert!(git_script("add", &json!({"directory":"/srv/repo","path":path})).is_err());
        }
        assert!(
            git_script(
                "reset",
                &json!({"directory":"/srv/repo","ref":"HEAD","mode":"hard;evil"})
            )
            .is_err()
        );
        assert!(
            git_script(
                "commit",
                &json!({"directory":"/srv/repo","message":"write"})
            )
            .is_err()
        );
    }

    #[test]
    fn git_generated_scripts_execute_a_real_local_repository_lifecycle() {
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repository with spaces");
        std::fs::create_dir(&root).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        run(&["init", "-b", "main"]);
        run(&["config", "core.autocrlf", "false"]);
        run(&["config", "user.name", "Fixture"]);
        run(&["config", "user.email", "fixture@example.invalid"]);
        let directory = if cfg!(windows) {
            let out = Command::new("cygpath")
                .arg("-u")
                .arg(&root)
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        } else {
            root.to_string_lossy().into_owned()
        };
        let apply = |op: &str, mut params: Value| {
            params["directory"] = json!(directory);
            let script = git_script(op, &params).unwrap();
            let out = Command::new("sh")
                .args(["-c", &script])
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{op}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        let identity = json!({"author_name":"Workflow","author_email":"workflow@example.invalid","message":"Initial"});
        std::fs::write(root.join("proof.txt"), "initial\n").unwrap();
        apply("add", json!({"path":"proof.txt"}));
        apply("commit", identity.clone());
        apply(
            "create_branch",
            json!({"branch":"feature/demo","ref":"HEAD"}),
        );
        apply("checkout", json!({"branch":"feature/demo"}));
        std::fs::write(root.join("proof.txt"), "feature\n").unwrap();
        apply("add", json!({"path":"."}));
        apply("commit", identity.clone());
        let feature = run(&["rev-parse", "HEAD"]);
        assert!(apply("diff", json!({"from":"main","to":"HEAD"})).contains("+feature"));
        assert!(apply("show", json!({"ref":"HEAD"})).contains("Workflow"));
        apply("create_tag", json!({"tag":"v1.0.0","ref":"HEAD"}));
        assert!(apply("tags", json!({})).contains("v1.0.0"));
        apply("delete_tag", json!({"tag":"v1.0.0"}));
        apply("checkout", json!({"branch":"main"}));
        apply("merge", json!({"ref":"feature/demo"}));
        let mut params = identity.clone();
        params["ref"] = json!(feature);
        apply("revert", params.clone());
        assert_eq!(
            std::fs::read_to_string(root.join("proof.txt")).unwrap(),
            "initial\n"
        );
        let reverted = run(&["rev-parse", "HEAD"]);
        apply("cherry_pick", params);
        assert_eq!(
            std::fs::read_to_string(root.join("proof.txt")).unwrap(),
            "feature\n"
        );
        std::fs::write(root.join("proof.txt"), "temporary\n").unwrap();
        apply("stash", json!({"message":"temporary"}));
        assert!(apply("stash_list", json!({})).contains("temporary"));
        apply("stash_pop", json!({}));
        assert_eq!(
            std::fs::read_to_string(root.join("proof.txt")).unwrap(),
            "temporary\n"
        );
        for mode in ["soft", "mixed", "hard"] {
            apply("reset", json!({"mode":mode,"ref":reverted}));
        }
        assert_eq!(
            std::fs::read_to_string(root.join("proof.txt")).unwrap(),
            "initial\n"
        );
        apply("delete_branch", json!({"branch":"feature/demo"}));
        assert!(!apply("branches", json!({})).contains("feature/demo"));
        assert!(apply("log", json!({"limit":10})).contains("Workflow"));
        assert!(apply("status", json!({})).contains("main"));
        apply("remotes", json!({}));
    }
    #[test]
    fn workflow_defaults_apply_only_to_supported_nodes_and_node_overrides_win() {
        let graph = json!({"settings":{"execution":{"runtime":"host","target_ref":"7","target_kind":"host"}}});
        let http = json!({"type":"integration.github.repository.get","type_version":1});
        assert_eq!(effective(&graph, &http)["settings"]["target_ref"], "7");
        let node = json!({"type":"integration.github.repository.get","type_version":1,"settings":{"runtime":"server"}});
        assert_eq!(effective(&graph, &node)["settings"]["runtime"], "server");
        assert!(
            effective(&graph, &json!({"type":"data.set","type_version":1}))["settings"].is_null()
        );
    }
}
