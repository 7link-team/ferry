use super::*;
use crate::state::WakeKind;
use ferry_protocol::agent::{
    ClaudeBackground, Event, FailureCause, Input, Outcome, Permission, Request,
};
use std::time::Duration;
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::Instant,
};
const LEASE: i64 = 30_000;
/// Longest admission, including choosing a host among several Runners.
const ADMISSION: Duration = Duration::from_secs(390);

/// Runs admission while keeping the turn's lease, which lasts only `LEASE`.
/// Renewal runs beside the work, never inside it, so a transaction the work
/// holds cannot block it. A requested stop is acted on right after admission.
async fn renewing<T>(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let renew = {
        let (s, row, owner) = (s.clone(), row.clone(), owner.to_owned());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis((LEASE / 3) as u64));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                if heartbeat(&s, &row, &owner).await.is_err() {
                    break;
                }
            }
        })
    };
    let result = work.await;
    renew.abort();
    let _ = renew.await;
    result
}
/// Standing guidance for every turn: a workflow the user asks for must fetch and
/// process its own data, so it keeps working without the conversation.

#[cfg(test)]
mod platform_tests;

/// Both conversation engines receive the workspace business clock. This only
/// supplies prompt context and never changes the server or host operating system.
pub(super) async fn workspace_clock_context(
    conn: &impl sea_orm::ConnectionTrait,
    workspace: Id,
    at: i64,
) -> Result<String> {
    clock_context(
        crate::accounts::workspace::business_timezone(conn, workspace).await?,
        at,
    )
}

fn clock_context(zone: Option<chrono_tz::Tz>, at: i64) -> Result<String> {
    let Some(zone) = zone else {
        return Ok(String::new());
    };
    let (now, today) =
        crate::workflows::expression::clock_with_timezone(&json!({}), Some(zone.name()), at)?;
    Ok(format!(
        "<workspace_runtime_context source=\"workspace business clock\">\n{}\n</workspace_runtime_context>\n\n",
        json!({"$now":now,"$today":today,"frozen_at_ms":at,"timezone":zone.name()})
    ))
}

/// Where this turn's CLI runs, so the Agent can tell its own machine from the
/// node a platform host command targets.
pub(super) fn host_context(host: &crate::entities::hosts::Model) -> String {
    format!(
        "<execution_host source=\"platform\">\n{}\n</execution_host>\n\n",
        json!({
            "host_id": Id::from(host.id),
            "name": host.name,
            "os": host.os,
            "arch": host.arch,
            "note": "Your own shell and file tools act on this host. A platform host command acts on the node named in its request path, which may be a different host."
        })
    )
}

/// How long a provider keeps a prompt cache warm, at most.
const RECYCLE_IDLE_MS: i64 = 60 * 60 * 1000;
/// Above this, re-reading a session whose cache went cold costs more than
/// starting a new one from the conversation's own history.
const RECYCLE_CONTEXT_TOKENS: u64 = 128_000;

/// Whether to start a new native session instead of resuming a large one that
/// has sat idle past its cache: the next request would re-read the whole
/// context at full price. Ferry's history carries the conversation over.
pub(super) async fn recycle(conn: &impl ConnectionTrait, row: &turns::Model) -> Result<bool> {
    if row.native_session_id.is_empty() {
        return Ok(false);
    }
    let Some(previous) = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(row.conversation_id))
        .filter(turns::Column::Id.ne(row.id))
        .filter(turns::Column::State.eq("completed"))
        .filter(
            sea_orm::Condition::any()
                .add(turns::Column::NativeSessionId.eq(&row.native_session_id))
                .add(turns::Column::CandidateSession.eq(&row.native_session_id)),
        )
        .order_by_desc(turns::Column::Id)
        .one(conn)
        .await?
    else {
        return Ok(false);
    };
    let context = serde_json::from_str::<Option<ferry_protocol::agent::Usage>>(&previous.usage)
        .ok()
        .flatten()
        .and_then(|usage| usage.context_tokens);
    Ok(
        context.is_some_and(|tokens| tokens > RECYCLE_CONTEXT_TOKENS)
            && db::now() - previous.updated_at > RECYCLE_IDLE_MS,
    )
}

/// `/conversations/{id}/{action}` exactly; other paths that merely end the
/// same way belong to other platform APIs.
fn conversation_action(path: &str, action: &str) -> bool {
    path.strip_prefix("/conversations/")
        .and_then(|rest| rest.strip_suffix(action))
        .and_then(|rest| rest.strip_suffix('/'))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// One turn's text: platform rules, then the Agent's configured instructions and
/// the user's message, each delimited and labelled so the model never mistakes
/// the configuration (set by an administrator) for the user's own words.
pub(super) fn turn_prompt(
    platform: &str,
    system: &str,
    message: &str,
    attachments: &[Attachment],
) -> String {
    let mut prompt = if platform.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<platform_instructions source=\"platform settings\">\n{}\n</platform_instructions>\n\n",
            platform.trim()
        )
    };
    if !system.trim().is_empty() {
        prompt.push_str("<agent_instructions source=\"agent configuration set by a workspace administrator, not the user's words\">\n");
        prompt.push_str(system.trim_end());
        prompt.push_str("\n</agent_instructions>\n\n");
    }
    let mut user = message.to_owned();
    for a in attachments {
        if !a.text.is_empty() {
            user.push_str(&format!(
                "\n\n<attached_text name={:?}>\n{}\n</attached_text>",
                a.name, a.text
            ));
        } else {
            user.push_str(&format!("\n\n<attachment name={:?} mime={:?} size={}>File stored in chat; its contents are NOT available to this text-only runtime. Do not claim to have read it.</attachment>",a.name,a.mime,a.size));
        }
    }
    if user.trim().is_empty() {
        user.push_str("A message with attachments was sent.");
    }
    prompt.push_str("<user_message>\n");
    prompt.push_str(user.trim_start_matches('\n'));
    prompt.push_str("\n</user_message>");
    prompt
}

async fn platform_call_with_slots(
    s: AppState,
    row: turns::Model,
    owner: String,
    request_id: String,
    name: String,
    arguments: Value,
    mut approved: Option<bool>,
    slots: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    cli_host: Option<Id>,
) -> (String, Value) {
    let _slot = match slots.as_ref() {
        Some(slots) => match slots.acquire().await {
            Ok(slot) => Some(slot),
            Err(_) => {
                return (
                    request_id,
                    json!({"ok":false,"error":"tool execution closed"}),
                );
            }
        },
        None => None,
    };
    // What was asked, kept with the result for a readable history: never the
    // body, and the path without its query string.
    let mut summary = json!({
        "tool": name,
        "method": arguments["method"].as_str().unwrap_or(if name == "ferry_discover" { "GET" } else { "" }),
        "path": arguments["path"].as_str().map(|path| path.split('?').next().unwrap_or("").to_owned()),
    });
    let result: Result<Option<Value>> = crate::members::ownership::with_token_origin(row.api_token_origin != 0, async {
        if request_id.is_empty() || request_id.len() > 128 || !["ferry_discover", "ferry_request", "ferry_ask_user"].contains(&name.as_str()) { return Err(invalid()); }
        let (tx, current, c) = leased(&s, &row, &owner).await?;
        if current.state != "running" { return Err(conflict()); }
        Box::pin(admission::dispatch(&tx,&current)).await?;
        let grant = super::relay::delegation(&tx, current.id).await?;
        if grant.as_ref().is_some_and(|grant| grant.revoked_at != 0) {
            return Err(ApiError::forbidden());
        }
        let post_only = grant.is_some_and(|grant| grant.mode == "post_only");
        if super::questions::blocks_platform_calls(&current) { return Err(error(StatusCode::CONFLICT,"conversations.questionPending")); }
        let execution = groups::execution(&tx, &current, c).await?;
        tx.rollback().await?;
        let scope = actor(&s, &current, &execution).await?;
        let agent = available(&s.db, &scope, execution.agent_id.into()).await?;
        if name == "ferry_ask_user" {
            return Ok(Some(super::questions::record(&s,&row,&owner,&request_id,arguments).await?));
        }
        if post_only {
            if name != "ferry_request" {
                return Err(ApiError::forbidden());
            }
            let call: crate::platform_tools::Call =
                serde_json::from_value(arguments.clone()).map_err(|_| invalid())?;
            call.validate()?;
            return super::relay::intercept(&s, &current, &call).await?
                .map(Some).ok_or_else(ApiError::forbidden);
        }
        let scope = crate::platform_tools::authorized_scope(&s, scope, &agent).await?;
        if name == "ferry_discover" {
            let mut catalogue = crate::platform_tools::catalogue(&scope, arguments["search"].as_str().unwrap_or(""), arguments["offset"].as_u64().unwrap_or(0).min(10000) as usize);
            catalogue["conversation_actions"] = json!([{
                "path":format!("/conversations/{}/action-cards", Id::from(current.conversation_id)),
                "method":"POST",
                "body":{"title":"Group title", "agent_ids":["workspace Agent ID"], "member_ids":["workspace user ID"]},
                "description":"Propose a group chat for the turn owner to review and create. Supply one to eight workspace Agents. Title and member_ids are optional."
            }, {
                "path":format!("/conversations/{}/reminders", Id::from(current.conversation_id)),
                "method":"POST",
                "body":{"title":"Reminder title","due_at":"RFC3339 date and time with UTC offset"},
                "description":"Schedule a one-time reminder for the turn owner. Use the workspace business time zone to resolve a local time."
            }, {
                "path":format!("/conversations/{}/work-items", Id::from(current.conversation_id)),
                "method":"POST",
                "body":{"id":"omit to create; an item of this conversation to update","title":"What is being done","description":"Markdown","kind":"task|defect|requirement","status":"todo|in_progress|review","attention":"human or empty","attention_note":"what the person must decide or do","assignee_kind":"user|agent","assignee_id":"workspace member or Agent ID","parent_id":"work item ID","due_date":"YYYY-MM-DD"},
                "description":"Track the task you are doing in this conversation as a work item, without approval. Create one when the user asks for real work (not a quick question), then keep it current: status in_progress while working, review when done (a person accepts it). When a person must decide, approve or act, set attention to human with attention_note, and assign that person if you know who; clear attention when resolved. Find this conversation's items with GET /work-items?origin_conversation_id=this conversation ID. Only items of this conversation can be changed here."
            }]);
            if super::review_delivery::answers_round(&s.db, &current).await?
                && let Some(actions) = catalogue["conversation_actions"].as_array_mut()
            {
                actions.push(super::review_delivery::description(current.conversation_id));
            }
            return Ok(Some(catalogue));
        }
        let call: crate::platform_tools::Call = serde_json::from_value(arguments.clone()).map_err(|_| invalid())?;
        call.validate()?;
        if call.method == "POST" && conversation_action(&call.path, "action-cards") {
            let card = super::actions::propose(&s, &current, &owner, &request_id, &call.path, call.body).await?;
            return Ok(Some(json!({"status":200,"ok":true,"data":card})));
        }
        if call.method == "POST" && conversation_action(&call.path, "work-items") {
            if call.path != format!("/conversations/{}/work-items", Id::from(current.conversation_id)) {
                return Err(ApiError::forbidden());
            }
            let item = Box::pin(crate::collaboration::agent::track(&s, scope, current.conversation_id.into(), agent.id.into(), call.body)).await?;
            return Ok(Some(json!({"status":200,"ok":true,"data":item})));
        }
        if call.method == "POST" && conversation_action(&call.path, "review-replies") {
            if call.path != format!("/conversations/{}/review-replies", Id::from(current.conversation_id)) {
                return Err(ApiError::forbidden());
            }
            let saved = Box::pin(crate::platform_tools::as_agent(agent.id.into(), super::review_delivery::reply(&s, &current, &owner, call.body))).await?;
            return Ok(Some(json!({"status":200,"ok":true,"data":saved})));
        }
        if call.method == "POST" && conversation_action(&call.path, "reminders") {
            let reminder = super::reminders::propose(&s, &current, &owner, &request_id, &call.path, call.body).await?;
            return Ok(Some(json!({"status":200,"ok":true,"data":reminder})));
        }
        // Relays to other room Agents are conversation actions, not workspace writes.
        if let Some(result) = super::relay::intercept(&s, &current, &call).await? {
            return Ok(Some(result));
        }
        if !call.read_only() && approved.is_none() {
            let aad = format!("platform:{}:{}:{}",row.workspace_id,row.id,request_id);
            let sealed = s.vault.seal(&arguments.to_string(), &aad)?;
            let mut display = arguments;
            crate::platform_tools::redact(&mut display);
            display["_sealed"] = json!(sealed);
            let mode=super::approval::mode(&execution.config)?;
            let automatic=super::approval::automatic(&mode,&call);
            append_with_policy(&s,&row,&owner,Event::Approval { parent_item_id:None, request_id:request_id.clone(), tool:"ferry_request".into(), input:display },!automatic).await?;
            if automatic {
                super::approval::decide_automatically(&s,&row,&owner,&request_id,&mode).await?;
                approved=Some(true);
            } else { return Ok(None); }
        }
        if approved == Some(false) {
            return Ok(Some(json!({"status":403,"ok":false,"error":"The user declined this platform operation. No operation was executed."})));
        }
        let (method, path) = (call.method.clone(), call.path.clone());
        if method == "POST"
            && let Some(target) = summary["path"].as_str()
                .and_then(|path| path.strip_prefix("/nodes/"))
                .and_then(|path| path.strip_suffix("/commands"))
                .and_then(|id| id.parse::<Id>().ok())
        {
            summary["command_target_id"] = json!(target);
            if let Some(host) = cli_host {
                summary["cli_host_id"] = json!(host);
            }
        }
        let value = crate::platform_tools::dispatch_as_agent(&s, scope, call, agent.id.into()).await?;
        super::threads::record(&s, &current, &method, &path, &value).await;
        Ok(Some(value))
    }).await;
    let value = match result {
        Ok(Some(value)) => value,
        Ok(None) => return (request_id, Value::Null),
        Err(error) => crate::platform_tools::denial(&error),
    };
    if let Some(allowed) = approved {
        let _ = append(
            &s,
            &row,
            &owner,
            Event::DecisionSent {
                request_id: request_id.clone(),
                allowed,
            },
        )
        .await;
    }
    let _ = append(
        &s,
        &row,
        &owner,
        Event::PlatformResult {
            request_id: request_id.clone(),
            result: value.clone(),
            call: Some(summary),
        },
    )
    .await;
    (request_id, value)
}

pub(super) async fn platform_call(
    s: AppState,
    row: turns::Model,
    owner: String,
    request_id: String,
    name: String,
    arguments: Value,
    approved: Option<bool>,
) -> (String, Value) {
    platform_call_with_slots(
        s, row, owner, request_id, name, arguments, approved, None, None,
    )
    .await
}

pub(super) async fn approved_platform_call(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    id: &str,
) -> Result<Option<Value>> {
    let (tx, current, _) = leased(s, row, owner).await?;
    Box::pin(admission::dispatch(&tx, &current)).await?;
    let decisions: Value = serde_json::from_str(&current.decisions).map_err(|_| invalid())?;
    let item = &decisions[id];
    if item["tool"] != "ferry_request" || !item["input"]["_sealed"].is_string() {
        return Ok(None);
    }
    if item["dispatching"] != true || item["sent"] == true {
        return Err(conflict());
    }
    let aad = format!("platform:{}:{}:{}", row.workspace_id, row.id, id);
    let sealed = item["input"]["_sealed"].as_str().ok_or_else(invalid)?;
    let plain = s.vault.open_secret(sealed, &aad)?;
    Ok(Some(serde_json::from_str(&plain).map_err(|_| invalid())?))
}

/// Room run reports and undelivered steers every call; turns waiting for
/// their fixed host every sixth call (a Runner coming online also retries
/// them at once). `round` counts calls.
pub(crate) async fn housekeeping(s: &AppState, round: u64) {
    if super::step_outputs::sweep(&s.db).await.is_err() {
        tracing::warn!("Cannot sweep command output snapshots");
    }
    if let Err(error) = super::relay::sweep_summaries(s).await {
        tracing::warn!(%error, "Cannot deliver relay summaries");
    }
    if let Err(error) = super::reminders::sweep(s).await {
        tracing::warn!(%error, "Cannot deliver conversation reminders");
    }
    if let Err(error) = super::threads::sweep(s).await {
        tracing::warn!(%error, "Cannot report room runs");
    }
    if round % 12 == 7
        && let Err(error) = super::relay::sweep_stalled(s).await
    {
        tracing::warn!(%error, "Cannot report stalled delegations");
    }
    if round % 6 == 3
        && let Err(error) = resume_waiting(s).await
    {
        tracing::warn!(error = %error.1, "Cannot retry turns waiting for a host");
    }
    if round % 12 == 8 && super::drafts::sweep(&s.db, db::now()).await.is_err() {
        tracing::warn!("Cannot sweep conversation drafts");
    }
    if let Err(error) = super::steers::settle(s).await {
        tracing::warn!(error = %error.1, "Cannot settle undelivered steers");
    } else if let Err(error) = super::queue::sweep(s).await {
        tracing::warn!(error = %error.1, "Cannot sweep conversation queues");
    }
}

async fn verify_expired(s: &AppState) -> Result<()> {
    use sea_orm::sea_query::{Expr, ExprTrait};
    let expired=turns::Entity::find()
        .filter(turns::Column::State.is_in(["running","stopping"]))
        .filter(ExprTrait::lte(Expr::col(turns::Column::ExpiresAt),db::now_expr(s.db.get_database_backend())))
        .filter(Expr::cust("EXISTS (SELECT 1 FROM ai_chat_worktrees wt WHERE wt.conversation_id=ai_turns.conversation_id)"))
        .order_by_asc(turns::Column::Id)
        .all(&s.db).await?;
    for row in expired {
        let s = s.clone();
        tokio::spawn(async move {
            if let Err(e) = Box::pin(worktrees::recover_turn(&s, &row)).await {
                tracing::warn!(error=%e.1,"Cannot verify expired worktree turn");
            }
        });
    }
    Ok(())
}

pub async fn scheduler(s: AppState, mut stop: watch::Receiver<bool>) {
    let mut tasks = JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks: u64 = 0;
    loop {
        tokio::select! {
            _=stop.changed()=>break,
            Some(result)=tasks.join_next(),if !tasks.is_empty()=>if let Err(e)=result{tracing::error!(error=%e,"Conversation worker stopped");},
            _=tick.tick()=>{
                if *stop.borrow(){break;}
                if !s.scheduler.claiming(){continue;}
                ticks += 1;
                // Every 5 s, unless the scheduler runs it on one node.
                if ticks % 10 == 0 && !s.scheduler.active() {
                    housekeeping(&s, ticks / 10).await;
                }
                let policy = match crate::accounts::resource_policy::load(&s.db).await { Ok(policy) => policy, Err(error) => {tracing::warn!(%error,"Cannot read conversation resource policy");continue;} };
                if ticks%2==0{
                    if let Err(e)=Box::pin(worktrees::poll(&s)).await{tracing::warn!(error=%e.1,"Cannot poll worktree operations");}
                    if let Err(e)=verify_expired(&s).await{tracing::warn!(error=%e.1,"Cannot scan expired worktree turns");}
                }
                if policy.conversation_concurrent_runs.is_some_and(|limit| tasks.len() as u64 >= limit) {continue;}
                let rows=admission::candidates(&s,policy.conversation_concurrent_runs.map(|limit|limit.saturating_sub(tasks.len() as u64))).await;
                match rows {
                    Ok(rows)=>for row in rows {
                        let s=s.clone();let stop=stop.clone();
                        tasks.spawn(async move {
                            if let Err(e)=execute(s.clone(),row.id.into(),stop).await {tracing::warn!(error=%e.1,"Conversation execution interrupted");}
                            if let Err(e) = super::steers::settle(&s).await {
                                tracing::warn!(error = %e.1, "Cannot settle undelivered steers");
                            } else if let Err(e) = super::queue::dispatch(&s, row.conversation_id).await {
                                tracing::warn!(error = %e.1, "Cannot dispatch conversation queue");
                            }
                        });
                    },
                    Err(e)=>tracing::warn!(error=%e,"Cannot poll conversation turns"),
                }
            }
        }
    }
    // Drain includes the remote cancellation/cleanup receipt, independent of HTTP.
    while tasks.join_next().await.is_some() {}
}
pub(super) async fn direct_turn_owner_alive(s: &AppState, owner: &str) -> Result<bool> {
    let Some((boot, _attempt)) = owner.split_once(':') else {
        return Ok(false);
    };
    Ok(
        crate::scheduler::nodes::direct_owner_alive(s.cluster.as_deref(), boot).await?
            == Some(true),
    )
}

pub(crate) async fn claim(
    s: &AppState,
    id: Id,
) -> Result<Option<(turns::Model, conversations::Model, String)>> {
    let Some(initial) = turns::Entity::find_by_id(id).one(&s.db).await? else {
        return Ok(None);
    };
    if active(&initial.state) && direct_turn_owner_alive(s, &initial.lease_owner).await? {
        return Ok(None);
    }
    let tx = crate::variables::transaction(s, initial.workspace_id.into()).await?;
    let mut row = turns::Entity::find_by_id(id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let mut c = conversations::Entity::find_by_id(row.conversation_id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    if s.cluster
        .as_ref()
        .is_some_and(|c| c.transport_name() == "direct")
        && row.lease_owner != initial.lease_owner
    {
        return Ok(None);
    }
    let managed = Box::pin(admission::turn(&tx, &row)).await?.is_some();
    if managed && row.state != "queued" {
        tx.rollback().await?;
        if matches!(row.state.as_str(), "running" | "stopping") {
            Box::pin(worktrees::recover_turn(s, &row)).await?;
        }
        return Ok(None);
    }
    if managed {
        Box::pin(admission::dispatch(&tx, &row)).await?;
        if turns::Entity::find_by_id(row.id)
            .filter(sea_orm::sea_query::Expr::cust(admission::SCHEDULABLE))
            .one(&tx)
            .await?
            .is_none()
        {
            return Ok(None);
        }
    }
    let retry = if row.state == super::retries::WAITING {
        let Some(retry) = super::retries::due(&tx, row.id).await? else {
            return Ok(None);
        };
        let authorized = if c.state == "active" {
            api_authorized_in(&tx, &row, &c).await.map(|_| ())
        } else {
            Err(error(StatusCode::CONFLICT, "conversations.archived"))
        };
        if let Err(e) = authorized {
            if e.0.is_server_error() {
                return Err(e);
            }
            super::retries::clear(&tx, row.id, false).await?;
            row.state = "cancelled".into();
            row.error = e.stored();
            row.version += 1;
            row.updated_at = db::now();
            let ended = row.into_active_model().reset_all().update(&tx).await?;
            notify_ended(s, &tx, &ended).await?;
            tx.commit().await?;
            s.wake_conversation(ended.conversation_id, WakeKind::State)
                .await;
            return Ok(None);
        }
        Some(retry)
    } else {
        None
    };
    if row.state != "queued" && retry.is_none() {
        if active(&row.state) && row.expires_at < db::now() {
            row.state = "interrupted".into();
            mark_ended_undecided(&mut row);
            row.error = crate::i18n::store_message(&Message::new("conversations.interrupted"));
            row.version += 1;
            row.updated_at = db::now();
            let api = groups::execution(&tx, &row, c.clone())
                .await
                .ok()
                .and_then(|execution| serde_json::from_str::<Configuration>(&execution.config).ok())
                .is_some_and(|config| config.runtime == Runtime::Api);
            if api {
                crate::workflows::ai::conversation_interrupted_in(&tx, &row).await?;
            } else if !groups::finish(&tx, &row, None, true).await? {
                c.state = "interrupted".into();
                c.native_session_id.clear();
            }
            c.version += 1;
            let ended = row.into_active_model().reset_all().update(&tx).await?;
            c.into_active_model().reset_all().update(&tx).await?;
            notify_ended(s, &tx, &ended).await?;
            tx.commit().await?;
            s.wake_conversation(ended.conversation_id, WakeKind::State)
                .await;
        }
        return Ok(None);
    }
    if row.purpose == "introduction"
        && !crate::accounts::conversation_policy::Configuration::load(&tx)
            .await?
            .introduction_enabled
    {
        row.state = "cancelled".into();
        row.error = crate::i18n::store_message(&Message::new("conversations.introductionDisabled"));
        row.version += 1;
        row.updated_at = db::now();
        let ended = row.into_active_model().reset_all().update(&tx).await?;
        notify_ended(s, &tx, &ended).await?;
        tx.commit().await?;
        s.wake_conversation(ended.conversation_id, WakeKind::State)
            .await;
        return Ok(None);
    }
    if let Err(e) = super::introductions::validate(&tx, &row, &c).await {
        row.state = "failed".into();
        row.error = e.stored();
        row.version += 1;
        row.updated_at = db::now();
        let ended = row.into_active_model().reset_all().update(&tx).await?;
        notify_ended(s, &tx, &ended).await?;
        tx.commit().await?;
        s.wake_conversation(ended.conversation_id, WakeKind::State)
            .await;
        return Ok(None);
    }
    // One turn at a time per room Agent (and per private conversation), in
    // order; different room Agents run in parallel on their own hosts.
    let room_agent = crate::entities::ai_chat_turns::Entity::find_by_id(row.id)
        .one(&tx)
        .await?
        .map(|link| link.chat_agent_id);
    let same_agent: Option<Vec<i64>> = match room_agent {
        Some(agent) => {
            // Room Agents working in the same directory take turns too: the Runner
            // allows one Agent per directory, so parallel turns there would fail.
            let peers = sharing_directory(&tx, c.id, agent).await?;
            Some(
                crate::entities::ai_chat_turns::Entity::find()
                    .select_only()
                    .column(crate::entities::ai_chat_turns::Column::Id)
                    .filter(crate::entities::ai_chat_turns::Column::ChatAgentId.is_in(peers))
                    .into_tuple()
                    .all(&tx)
                    .await?,
            )
        }
        None => None,
    };
    let mut earlier = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(c.id))
        .filter(turns::Column::Id.ne(row.id));
    if let Some(ids) = same_agent {
        earlier = earlier.filter(turns::Column::Id.is_in(ids));
    }
    if earlier
        .filter(
            sea_orm::Condition::any()
                .add(turns::Column::State.is_in(["running", "stopping"]))
                .add(
                    sea_orm::Condition::all()
                        .add(turns::Column::State.is_in([
                            "queued",
                            "waiting",
                            super::retries::WAITING,
                        ]))
                        .add(turns::Column::Id.lt(row.id)),
                ),
        )
        .count(&tx)
        .await?
        > 0
    {
        return Ok(None);
    }
    let execution = match groups::execution(&tx, &row, c.clone()).await {
        Ok(value) => value,
        Err(e) => {
            row.state = "failed".into();
            row.error = e.stored();
            row.version += 1;
            let ended = row.into_active_model().reset_all().update(&tx).await?;
            notify_ended(s, &tx, &ended).await?;
            tx.commit().await?;
            s.wake_conversation(ended.conversation_id, WakeKind::State)
                .await;
            return Ok(None);
        }
    };
    if let Some(link) = crate::entities::ai_chat_turns::Entity::find_by_id(row.id)
        .one(&tx)
        .await?
        && !sponsor_available(&tx, &row, &c, &execution).await
    {
        // Pause the Agent instead of failing each of its queued turns later.
        crate::entities::ai_chat_agents::Entity::update_many()
            .col_expr(
                crate::entities::ai_chat_agents::Column::State,
                sea_orm::sea_query::Expr::value("paused"),
            )
            .filter(crate::entities::ai_chat_agents::Column::Id.eq(link.chat_agent_id))
            .exec(&tx)
            .await?;
        cancel_queued_for(
            &tx,
            link.chat_agent_id.into(),
            "conversations.sponsorUnavailable",
        )
        .await?;
        tx.commit().await?;
        s.wake_conversation(row.conversation_id, WakeKind::State)
            .await;
        return Ok(None);
    }
    let version = row.version;
    row.native_session_id = execution.native_session_id.clone();
    let attempt = uuid::Uuid::new_v4().to_string();
    let owner = s
        .cluster
        .as_ref()
        .filter(|c| c.transport_name() == "direct")
        .map_or_else(
            || attempt.clone(),
            |cluster| format!("{}:{attempt}", cluster.node),
        );
    row.state = "running".into();
    row.lease_owner = owner.clone();
    row.expires_at = db::now() + LEASE;
    row.version += 1;
    row.updated_at = db::now();
    if let Some(retry) = retry {
        super::retries::claimed(&tx, retry).await?;
        row.error.clear();
    }
    if managed {
        use sea_orm::sea_query::{Expr, ExprTrait};
        use turns::Column as T;
        if turns::Entity::update_many()
            .col_expr(T::Version, Expr::value(row.version))
            .col_expr(T::State, Expr::value("running"))
            .col_expr(T::LeaseOwner, Expr::value(owner.clone()))
            .col_expr(
                T::NativeSessionId,
                Expr::value(row.native_session_id.clone()),
            )
            .col_expr(
                T::ExpiresAt,
                db::now_expr(tx.get_database_backend()).add(LEASE),
            )
            .col_expr(T::UpdatedAt, db::now_expr(tx.get_database_backend()))
            .filter(T::Id.eq(row.id))
            .filter(T::State.eq("queued"))
            .filter(T::Version.eq(version))
            .filter(T::LeaseOwner.eq(""))
            .exec(&tx)
            .await?
            .rows_affected
            != 1
        {
            return Err(conflict());
        }
        Box::pin(worktrees::bump(&tx, row.conversation_id)).await?;
    } else {
        row.clone()
            .into_active_model()
            .reset_all()
            .update(&tx)
            .await?;
    }
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, WakeKind::State)
        .await;
    Ok(Some((row, execution, owner)))
}
async fn actor(s: &AppState, row: &turns::Model, c: &conversations::Model) -> Result<Scope> {
    let scope = Scope::for_actor(s, row.workspace_id.into(), row.owner_id.into()).await?;
    scope.require("conversations.run")?;
    scope.require("conversations.read")?;
    find(&s.db, &scope, c.id.into()).await?;
    available(&s.db, &scope, c.agent_id.into()).await?;
    Ok(scope)
}
pub(super) async fn leased(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
) -> Result<(
    sea_orm::DatabaseTransaction,
    turns::Model,
    conversations::Model,
)> {
    let tx = crate::variables::transaction(s, row.workspace_id.into()).await?;
    let current = turns::Entity::find_by_id(row.id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    let managed = Box::pin(admission::turn(&tx, &current)).await?.is_some();
    let expired = if managed {
        row.version != current.version
            || turns::Entity::find_by_id(row.id)
                .filter(sea_orm::sea_query::ExprTrait::gt(
                    sea_orm::sea_query::Expr::col(turns::Column::ExpiresAt),
                    db::now_expr(tx.get_database_backend()),
                ))
                .one(&tx)
                .await?
                .is_none()
    } else {
        current.expires_at <= db::now()
    };
    if current.lease_owner != owner || expired || !active(&current.state) {
        return Err(error(StatusCode::CONFLICT, "conversations.leaseLost"));
    }
    let c = conversations::Entity::find_by_id(row.conversation_id)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    super::introductions::validate(&tx, &current, &c).await?;
    Ok((tx, current, c))
}
/// Live chat authority, also used immediately before API transport dispatch.
pub(crate) async fn api_authorized(s: &AppState, row: &turns::Model, owner: &str) -> Result<Scope> {
    let (tx, current, c) = leased(s, row, owner).await?;
    if current.state != "running" {
        return Err(conflict());
    }
    let scope = api_authorized_in(&tx, &current, &c).await?;
    tx.rollback().await?;
    Ok(scope)
}
pub(super) async fn api_authorized_in(
    conn: &impl ConnectionTrait,
    row: &turns::Model,
    c: &conversations::Model,
) -> Result<Scope> {
    let scope = Scope::for_actor_in(conn, row.workspace_id.into(), row.owner_id.into()).await?;
    scope.require("conversations.run")?;
    scope.require("credentials.use")?;
    scope.require("conversations.read")?;
    find(conn, &scope, c.id.into()).await?;
    let execution = groups::execution(conn, row, c.clone()).await?;
    usable(conn, &scope, execution.agent_id.into()).await?;
    Ok(scope)
}
#[test]
fn only_manual_undecided_items_notify() {
    let mut item = json!({"tool":"command","decision":null});
    assert!(manual_item(&item));
    for flag in ["automatic", "ended_undecided", "decision"] {
        let mut copy = item.clone();
        copy[flag] = json!(true);
        assert!(!manual_item(&copy));
    }
    item["tool"] = json!("ferry_ask_user");
    assert!(!manual_item(&item));
}
pub(super) fn manual_item(item: &Value) -> bool {
    item["tool"]
        .as_str()
        .is_some_and(|tool| !tool.is_empty() && tool != "ferry_ask_user")
        && item.get("decision") == Some(&Value::Null)
        && item["automatic"] != true
        && item["ended_undecided"] != true
}
/// The workspace lock serializes events but cannot stop the database clock.
/// Fence the write itself as well as the read in leased().
pub(super) async fn save_turn(
    tx: &sea_orm::DatabaseTransaction,
    current: turns::Model,
    managed: bool,
    owner: &str,
    generation: i64,
) -> Result<()> {
    if !managed {
        current.into_active_model().reset_all().update(tx).await?;
        return Ok(());
    }
    use sea_orm::sea_query::{Expr, ExprTrait};
    use turns::Column as T;
    let mut update = turns::Entity::update_many()
        .col_expr(T::State, Expr::value(current.state))
        .col_expr(T::CandidateSession, Expr::value(current.candidate_session))
        .col_expr(T::Usage, Expr::value(current.usage))
        .col_expr(T::Error, Expr::value(current.error))
        .col_expr(T::Decisions, Expr::value(current.decisions))
        .col_expr(T::Version, Expr::value(current.version))
        .col_expr(T::UpdatedAt, db::now_expr(tx.get_database_backend()));
    if current.lease_owner.is_empty() {
        update = update
            .col_expr(T::LeaseOwner, Expr::value(""))
            .col_expr(T::ExpiresAt, Expr::value(0_i64));
    }
    if update
        .filter(T::Id.eq(current.id))
        .filter(T::WorkspaceId.eq(current.workspace_id))
        .filter(T::ConversationId.eq(current.conversation_id))
        .filter(T::State.is_in(["running", "stopping"]))
        .filter(T::LeaseOwner.eq(owner))
        .filter(T::Version.eq(generation))
        .filter(ExprTrait::gt(
            Expr::col(T::ExpiresAt),
            db::now_expr(tx.get_database_backend()),
        ))
        .exec(tx)
        .await?
        .rows_affected
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}
pub(super) async fn append(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    event: Event,
) -> Result<()> {
    let manual = matches!(&event,Event::Approval{tool,..} if !tool.starts_with("ferry_"));
    append_with_policy(s, row, owner, event, manual).await
}
#[cfg(test)]
tokio::task_local! {
    static BEFORE_SAVE: std::sync::Arc<tokio::sync::Barrier>;
}

async fn append_with_policy(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    event: Event,
    manual: bool,
) -> Result<()> {
    let (tx, mut current, mut c) = leased(s, row, owner).await?;
    let tree = Box::pin(admission::dispatch(&tx, &current)).await?;
    let kind = match &event {
        Event::Approval { .. } | Event::DecisionSent { .. } | Event::NativeGoal { .. } => {
            WakeKind::State
        }
        Event::Tool { name, state, .. } if name == "approval" && state == "expired" => {
            WakeKind::State
        }
        _ => WakeKind::Event,
    };
    let approval = Box::pin(record_event(
        s,
        &tx,
        &mut current,
        &mut c,
        tree.as_ref(),
        event,
        manual,
    ))
    .await?;
    #[cfg(test)]
    if let Ok(gate) = BEFORE_SAVE.try_with(Clone::clone) {
        gate.wait().await;
        gate.wait().await;
    }
    save_turn(&tx, current, tree.is_some(), owner, row.version).await?;
    c.into_active_model().reset_all().update(&tx).await?;
    if let Some(request) = approval {
        use crate::notifications::events::{Event as Notice, publish_in};
        publish_in(s, &tx, Notice::Approval(row.workspace_id, row.id, request)).await?;
    }
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, kind).await;
    Ok(())
}

/// Returns the approval that now waits for a person, if this event asks for one.
pub(super) async fn record_event(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    current: &mut turns::Model,
    c: &mut conversations::Model,
    tree: Option<&crate::entities::ai_chat_worktrees::Model>,
    mut event: Event,
    manual: bool,
) -> Result<Option<String>> {
    if let Event::Tool {
        input: Some(input), ..
    } = &mut event
    {
        crate::platform_tools::redact(input);
    }
    if matches!(event, Event::ToolOutputs { .. }) {
        return Err(invalid());
    }
    if let Event::NativeGoal {
        native_session_id,
        mut goal,
    } = event
    {
        if let (Some(tree), Some(value)) = (tree, goal.as_mut()) {
            let mut public = serde_json::to_value(&*value).map_err(|_| invalid())?;
            worktrees::public_event(&mut public, tree, current)?;
            *value = serde_json::from_value(public).map_err(|_| invalid())?;
        }
        super::native_goals::record(tx, c, current, &native_session_id, goal.as_ref()).await?;
        return Ok(None);
    }
    if let Event::Session {
        native_session_id, ..
    } = &event
        && !current.native_session_id.is_empty()
        && current.native_session_id != *native_session_id
    {
        super::native_goals::bind(tx, c, current, native_session_id).await?;
    }
    super::step_outputs::close_event(tx, current.id, &event).await?;
    let mut public_event = serde_json::to_value(&event).map_err(|_| invalid())?;
    if let Some(input) = public_event.get_mut("input").and_then(Value::as_object_mut) {
        input.remove("_sealed");
    }

    if let Some(tree) = tree {
        if matches!(event, Event::Finished { .. }) {
            Box::pin(flush_text(s, tx, current, c, tree)).await?;
        }
        worktrees::public_event(&mut public_event, tree, current)?;
        match &mut event {
            Event::Text {
                item_id,
                parent_item_id,
                text,
                replace,
            } => {
                *text = worktrees::fragment(
                    s,
                    tree,
                    current,
                    item_id,
                    parent_item_id.as_deref(),
                    text,
                    *replace,
                )?;
                public_event["text"] = json!(text);
            }
            Event::Approval { input, .. } => {
                let sealed = input.get("_sealed").cloned();
                *input = public_event["input"].clone();
                if let Some(sealed) = sealed {
                    input["_sealed"] = sealed;
                }
            }
            _ => (),
        }
    }

    persist_event(
        s,
        tx,
        current,
        c,
        tree.is_some(),
        event,
        public_event,
        manual,
    )
    .await
}

pub(super) async fn flush_text(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    current: &mut turns::Model,
    c: &mut conversations::Model,
    tree: &crate::entities::ai_chat_worktrees::Model,
) -> Result<()> {
    for event in worktrees::flush(s, tree, current)? {
        let mut public = serde_json::to_value(&event).map_err(|_| invalid())?;
        worktrees::public_event(&mut public, tree, current)?;
        persist_event(s, tx, current, c, true, event, public, false).await?;
    }
    Ok(())
}

/// The transaction revoking the generation owns the last accepted text.
pub(super) async fn flush_revoked(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    current: &mut turns::Model,
) -> Result<()> {
    if current.usage == "null" {
        return Ok(());
    }
    let Some(tree) = admission::turn(tx, current).await? else {
        return Ok(());
    };
    let mut c = conversations::Entity::find_by_id(current.conversation_id)
        .filter(conversations::Column::WorkspaceId.eq(current.workspace_id))
        .one(tx)
        .await?
        .ok_or_else(conflict)?;
    let sequence = c.next_sequence;
    Box::pin(flush_text(s, tx, current, &mut c, &tree)).await?;
    if sequence != c.next_sequence {
        c.into_active_model().reset_all().update(tx).await?;
    }
    Ok(())
}

async fn persist_event(
    s: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    current: &mut turns::Model,
    c: &mut conversations::Model,
    managed: bool,
    event: Event,
    public_event: Value,
    manual: bool,
) -> Result<Option<String>> {
    // Older peers can decode this as a tool. Store it as an expiry, so it
    // neither creates a second step nor pretends a decision was delivered.
    let mut public_event = public_event;
    if let Event::Tool {
        item_id,
        name,
        state,
        parent_item_id,
        ..
    } = &event
        && name == "approval"
        && state == "expired"
    {
        let mut decisions: Value =
            serde_json::from_str(&current.decisions).map_err(|_| invalid())?;
        let item = decisions.get_mut(item_id).ok_or_else(invalid)?;
        let question = super::questions::native(item);
        if !(question
            || matches!(
                item["tool"].as_str(),
                Some("item/commandExecution/requestApproval" | "item/fileChange/requestApproval")
            ))
            || item["parent_item_id"].as_str() != parent_item_id.as_deref()
            || item["sent"] == true
        {
            return Err(invalid());
        }
        if item["decision"].is_null() {
            item["ended_undecided"] = json!(true);
        }
        if !question || item["resolved"].is_null() {
            item["resolved"] = json!(if question { "abandoned" } else { "dismissed" });
        }
        current.decisions = decisions.to_string();
        public_event = json!({"type":"approval_expired","request_id":public_event["item_id"],"parent_item_id":public_event["parent_item_id"]});
    }
    let payload = serde_json::to_string(&public_event).map_err(|_| invalid())?;
    let event_id = s.next_id()?;
    let mut approval = None;
    match &event {
        // A sub-agent's words are part of its own process, not the reply.
        Event::Text {
            parent_item_id: Some(_),
            ..
        } => {}
        Event::Text {
            item_id,
            text,
            replace,
            ..
        } => {
            let execution = groups::execution(tx, current, c.clone()).await?;
            messages::append_text(
                tx,
                &current,
                &execution,
                event_id.into(),
                item_id,
                text,
                *replace,
            )
            .await?;
        }
        Event::Session {
            native_session_id, ..
        } => current.candidate_session = native_session_id.clone(),
        Event::Approval {
            parent_item_id,
            request_id,
            tool,
            input,
        } => {
            if tool == "ferry_ask_user" && super::questions::pending(&current) {
                return Err(error(StatusCode::CONFLICT, "conversations.questionPending"));
            }
            if tool == "ferry_ask_user"
                && input.get("questions").is_some()
                && !serde_json::from_value::<ferry_protocol::agent::NativeQuestions>(input.clone())
                    .is_ok_and(|questions| questions.valid())
            {
                return Err(bad("conversations.questionInvalid"));
            }
            let mut decisions: Value =
                serde_json::from_str(&current.decisions).map_err(|_| invalid())?;
            if decisions.get(request_id).is_some() {
                return Err(invalid());
            }
            decisions[request_id] =
                json!({"tool":tool,"input":input,"decision":null,"dispatching":false,"sent":false});
            if super::questions::native(&decisions[request_id]) {
                decisions[request_id]["question_lease"] =
                    json!(crate::hosts::runner::fingerprint(&current.lease_owner));
            }
            if let Some(parent) = parent_item_id {
                decisions[request_id]["parent_item_id"] = json!(parent);
            }
            // YOLO covers the CLI's own commands and edits too, not only platform
            // calls; questions to the user and platform calls keep their own paths.
            if !tool.starts_with("ferry_") {
                let execution = groups::execution(tx, current, c.clone()).await?;
                if super::approval::mode(&execution.config)? == "yolo" {
                    let item = &mut decisions[request_id];
                    item["decision"] = json!(true);
                    item["automatic"] = json!(true);
                    item["approval_mode"] = json!("yolo");
                    item["decided_by"] = json!(Id::from(current.owner_id));
                    let scope = Scope::for_actor_in(
                        tx,
                        current.workspace_id.into(),
                        current.owner_id.into(),
                    )
                    .await?;
                    crate::hosts::activity_in(s,tx,&scope,"decision","conversations",&Id::from(current.conversation_id),
                        json!({"turn_id":Id::from(current.id),"request_id":request_id,"allow":true,"automatic":true,"approval_mode":"yolo"})).await?;
                }
            }
            if manual && manual_item(&decisions[request_id]) {
                approval = Some(request_id.clone());
            }
            current.decisions = decisions.to_string();
        }
        Event::DecisionSent {
            request_id,
            allowed,
        } => {
            let mut decisions: Value =
                serde_json::from_str(&current.decisions).map_err(|_| invalid())?;
            let item = decisions.get_mut(request_id).ok_or_else(invalid)?;
            if item["dispatching"] != true {
                return Err(invalid());
            }
            if super::questions::native(item) {
                if !allowed
                    || item["response"]["action"] != "continue"
                    || !item["resolved"].is_null()
                {
                    return Err(invalid());
                }
                item["resolved"] = json!("answered");
            } else if item["decision"] != json!(allowed) {
                return Err(invalid());
            }
            item["sent"] = json!(true);
            current.decisions = decisions.to_string();
        }
        Event::Finished { usage, .. } => current.usage = serde_json::to_string(usage).unwrap(),
        _ => {}
    }
    c.next_sequence = c.next_sequence.checked_add(1).ok_or_else(invalid)?;
    c.updated_at = db::now();
    events::Entity::insert(
        events::Model {
            id: event_id.into(),
            workspace_id: current.workspace_id,
            conversation_id: c.id,
            turn_id: current.id,
            sequence: c.next_sequence,
            payload,
            created_at: db::now(),
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    if !managed {
        current.version += 1;
    }
    current.updated_at = db::now();
    Ok(approval)
}
pub(super) async fn heartbeat(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
) -> Result<(bool, Vec<Input>)> {
    let (tx, mut current, c) = leased(s, row, owner).await?;
    // Resolve the current account and grants in the same serialized transaction.
    let scope =
        Scope::for_actor_in(&tx, current.workspace_id.into(), current.owner_id.into()).await?;
    let execution = groups::execution(&tx, &current, c.clone()).await;
    let permitted = scope
        .require("conversations.run")
        .and_then(|_| scope.require("conversations.read"))
        .is_ok()
        && find(&tx, &scope, c.id.into()).await.is_ok()
        && match execution {
            Ok(c) => usable(&tx, &scope, c.agent_id.into()).await.is_ok(),
            Err(_) => false,
        };
    let managed = Box::pin(admission::turn(&tx, &current)).await?.is_some();
    let cancel = current.state == "stopping"
        || !permitted
        || (managed && Box::pin(admission::dispatch(&tx, &current)).await.is_err());
    let mut decisions: Value = serde_json::from_str(&current.decisions).map_err(|_| invalid())?;
    let mut inputs = vec![];
    if !cancel {
        for (id, item) in decisions.as_object_mut().ok_or_else(invalid)? {
            if super::questions::native(item) {
                if item["dispatching"] == false
                    && item["resolved"].is_null()
                    && item["response"]["action"] == "continue"
                    && super::questions::lease_matches(item, owner)
                {
                    let answers = serde_json::from_value(item["response"]["answers"].clone())
                        .map_err(|_| invalid())?;
                    item["dispatching"] = json!(true);
                    inputs.push(Input::QuestionAnswer {
                        request_id: id.clone(),
                        answers,
                    });
                }
                continue;
            }
            if let Some(allow) = item["decision"].as_bool() {
                if item["dispatching"] == false && !item["resolved"].is_string() {
                    item["dispatching"] = json!(true);
                    inputs.push(Input::Decision {
                        request_id: id.clone(),
                        allow,
                    });
                }
            }
        }
    }
    current.decisions = decisions.to_string();
    current.expires_at = db::now() + LEASE;
    if !managed {
        current.version += 1;
    }
    if cancel {
        current.state = "stopping".into();
    }
    if managed {
        use sea_orm::sea_query::{Expr, ExprTrait};
        use turns::Column as T;
        let now = db::now_expr(tx.get_database_backend());
        if turns::Entity::update_many()
            .col_expr(T::ExpiresAt, now.clone().add(LEASE))
            .col_expr(T::UpdatedAt, now.clone())
            .col_expr(T::Decisions, Expr::value(current.decisions))
            .col_expr(T::State, Expr::value(current.state))
            .filter(T::Id.eq(row.id))
            .filter(T::State.is_in(["running", "stopping"]))
            .filter(T::LeaseOwner.eq(owner))
            .filter(T::Version.eq(row.version))
            .filter(ExprTrait::gt(Expr::col(T::ExpiresAt), now))
            .exec(&tx)
            .await?
            .rows_affected
            != 1
        {
            return Err(conflict());
        }
    } else {
        current.into_active_model().reset_all().update(&tx).await?;
    }
    tx.commit().await?;
    s.monitor.record_conversation_lease_renewal();
    Ok((cancel, inputs))
}
/// "{cli} failed on {host}" for a private conversation's bound host; a group
/// turn or an unbound conversation gets the general message.
async fn failed_on(conn: &impl ConnectionTrait, c: &conversations::Model) -> Message {
    let general = Message::new("conversations.executionFailed");
    if groups::is_group(conn, c.id.into()).await.unwrap_or(true) {
        return general;
    }
    let Ok(config) = serde_json::from_str::<Configuration>(&c.config) else {
        return general;
    };
    let Ok(runtime) = config.runtime.cli() else {
        return general;
    };
    let host = crate::entities::hosts::Entity::find_by_id(i64::from(config.host_id))
        .filter(crate::entities::hosts::Column::WorkspaceId.eq(c.workspace_id))
        .one(conn)
        .await
        .ok()
        .flatten();
    match host {
        Some(host) => Message::new("conversations.executionFailedOn")
            .with("cli", crate::agent_hosts::cli_name(runtime))
            .with("host", host.name),
        None => general,
    }
}
/// An approval nobody decided before its turn ended was never executed.
/// Record that on the decision itself, so the conversation can say so and
/// offer to continue, instead of inferring it from the turn's state.
pub(super) fn mark_ended_undecided(turn: &mut turns::Model) {
    let Ok(mut decisions) = serde_json::from_str::<Value>(&turn.decisions) else {
        return;
    };
    let mut changed = false;
    for item in decisions
        .as_object_mut()
        .into_iter()
        .flat_map(|map| map.values_mut())
    {
        if super::questions::native(item) && item["resolved"].is_null() {
            item["resolved"] = json!("abandoned");
            changed = true;
        } else if item["decision"].is_null()
            && item["ended_undecided"] != true
            && !super::questions::native(item)
        {
            item["ended_undecided"] = json!(true);
            changed = true;
        }
    }
    if changed {
        turn.decisions = decisions.to_string();
    }
}

pub(crate) fn settle_restored_decisions(raw: &str) -> String {
    let Ok(Value::Object(mut decisions)) = serde_json::from_str(raw) else {
        return raw.to_owned();
    };
    for item in decisions.values_mut().filter(|item| item.is_object()) {
        if item["tool"] == "ferry_ask_user"
            && (item["resolved"].is_null() || item["resolved"] == "paused")
        {
            item["resolved"] = json!("abandoned");
        } else if item["decision"].is_null() && item["resolved"].is_null() {
            item["resolved"] = json!("dismissed");
        }
        if item["continuing"] == true {
            item["continuing"] = json!(false);
        }
    }
    Value::Object(decisions).to_string()
}

fn cli_failure(cause: Option<FailureCause>, resets_at: Option<u64>) -> Option<String> {
    let cause = cause.filter(|cause| *cause != FailureCause::Unknown)?;
    let mut message = Message::new("execution.cliFailed").with_message(
        "cause",
        Message::new(format!("workflow.agentCause.{}", cause.key())),
    );
    if let Some(at) = resets_at
        .filter(|_| cause == FailureCause::UsageLimit)
        .and_then(|at| i64::try_from(at).ok())
        .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
    {
        message.key = "execution.cliFailedWithReset".into();
        message = message.with(
            "resets_at",
            at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
    }
    Some(crate::i18n::store_message(&message))
}

pub(super) fn cli_failure_reset(message: &Message) -> Option<u64> {
    if message.key != "execution.cliFailedWithReset"
        || message.children.get("cause")?.key != "workflow.agentCause.usage_limit"
    {
        return None;
    }
    let at = chrono::DateTime::parse_from_rfc3339(message.params.get("resets_at")?).ok()?;
    u64::try_from(at.timestamp()).ok()
}

pub(super) async fn finish(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    outcome: Option<Outcome>,
    failure: &str,
    started: bool,
) -> Result<()> {
    let (tx, mut current, mut c) = leased(s, row, owner).await?;
    let tree = Box::pin(admission::turn(&tx, &current)).await?;
    let managed = tree.is_some();
    super::step_outputs::delete_turn(&tx, current.id).await?;
    if let Some(tree) = tree {
        Box::pin(flush_text(s, &tx, &mut current, &mut c, &tree)).await?;
        if started && outcome.is_none() {
            // Unknown execution still occupies the slot. The emitted stream
            // is closed independently of the Runner's recovery evidence.
            save_turn(&tx, current, true, owner, row.version).await?;
            c.into_active_model().reset_all().update(&tx).await?;
            tx.commit().await?;
            s.wake_conversation(row.conversation_id, WakeKind::State)
                .await;
            return Err(conflict());
        }
        if matches!(outcome, Some(Outcome::Completed)) {
            Box::pin(admission::dispatch(&tx, &current)).await?;
        }
        current.lease_owner.clear();
    }
    let started = started || managed;
    current.state = match outcome {
        Some(Outcome::Completed) => "completed",
        Some(Outcome::Cancelled) => "cancelled",
        Some(Outcome::TimedOut) => "timed_out",
        Some(Outcome::Failed) => "failed",
        None if started => "interrupted",
        None => "failed",
    }
    .into();
    let unexplained = failure.is_empty() && matches!(outcome, Some(Outcome::Failed));
    current.error = if crate::i18n::decode_stored(failure).is_some_and(|message| {
        matches!(
            message.key.as_str(),
            "execution.cliFailed"
                | "execution.cliFailedWithReset"
                | "execution.machinePermissionRevoked"
        )
    }) {
        failure.into()
    } else if managed && (!failure.is_empty() || unexplained) {
        crate::i18n::store_message(&Message::new("conversationExecution.failed"))
    } else if unexplained {
        // The Runner gave no reason: name the CLI and host so the user knows where to look.
        let message = failed_on(&tx, &c).await;
        tracing::warn!(
            conversation = c.id,
            turn = current.id,
            "CLI turn failed without a reported reason"
        );
        crate::i18n::store_message(&message)
    } else if failure.starts_with("conversations.") {
        crate::i18n::store_message(&Message::new(failure))
    } else {
        failure.into()
    };
    current.expires_at = 0;
    current.version += 1;
    current.updated_at = db::now();
    mark_ended_undecided(&mut current);
    if matches!(outcome, Some(Outcome::Completed)) && current.candidate_session.is_empty() {
        return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
    }
    let group = groups::finish(&tx, &current, outcome, started).await?;
    if !group && matches!(outcome, Some(Outcome::Completed)) {
        if current.candidate_session.is_empty() {
            return Err(error(StatusCode::CONFLICT, "conversations.interrupted"));
        }
        c.native_session_id = current.candidate_session.clone();
    } else if !group && started && !matches!(outcome, Some(Outcome::Cancelled)) {
        // A failed/unknown turn may have modified native history or external data.
        if !managed || c.state != "archived" {
            c.state = "interrupted".into();
        }
        c.native_session_id.clear();
    }
    c.updated_at = db::now();
    c.version += 1;
    let (conversation, turn, state) = (c.id, current.id, current.state.clone());
    let reflected = current.purpose != "introduction";
    save_turn(&tx, current, managed, owner, row.version).await?;
    c.into_active_model().reset_all().update(&tx).await?;
    notify_ended(s, &tx, row).await?;
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, WakeKind::State)
        .await;
    // Work items handed to this room mirror its outcome; never fail the turn for it.
    if reflected
        && let Err(error) =
            crate::collaboration::agent::on_turn_finished(s, conversation.into(), turn, &state)
                .await
    {
        tracing::warn!(conversation, %error, "work item did not reflect the finished turn");
    }
    Ok(())
}
/// The turn's fixed host is away: it waits, not failed and not started, until
/// `resume_waiting` queues it again. Stopped meanwhile, it is cancelled.
async fn wait_for_host(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    message: &Message,
) -> Result<()> {
    let (tx, mut current, _) = leased(s, row, owner).await?;
    if current.state != "running" {
        drop(tx);
        return finish(s, row, owner, Some(Outcome::Cancelled), "", false).await;
    }
    let managed = Box::pin(admission::dispatch(&tx, &current))
        .await?
        .is_some();
    if managed {
        Box::pin(worktrees::bump(&tx, current.conversation_id)).await?;
    }
    current.state = "waiting".into();
    current.error = crate::i18n::store_message(message);
    current.expires_at = 0;
    current.lease_owner = String::new();
    current.version += 1;
    current.updated_at = db::now();
    save_turn(&tx, current, managed, owner, row.version).await?;
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, WakeKind::State)
        .await;
    Ok(())
}

pub(crate) async fn resume_waiting(s: &AppState) -> Result<u64> {
    resume_waiting_while(s, || true).await
}

pub(crate) async fn resume_waiting_while(s: &AppState, active: impl Fn() -> bool) -> Result<u64> {
    use sea_orm::sea_query::{Expr, ExprTrait};
    if !active() {
        return Ok(0);
    }
    // Ordinary conversations retry in a single statement, including on the periodic sweep.
    let mut count = turns::Entity::update_many()
        .col_expr(turns::Column::State, Expr::value("queued"))
        .col_expr(turns::Column::Error, Expr::value(""))
        .col_expr(
            turns::Column::Version,
            Expr::col(turns::Column::Version).add(1_i64),
        )
        .col_expr(turns::Column::UpdatedAt, Expr::value(db::now()))
        .filter(turns::Column::State.eq("waiting"))
        .filter(Expr::cust("NOT EXISTS (SELECT 1 FROM ai_chat_worktrees wt WHERE wt.conversation_id=ai_turns.conversation_id)"))
        .exec(&s.db)
        .await?
        .rows_affected;

    // Advance past refused rows too. Only managed turns need workspace serialization.
    let mut after = 0_i64;
    while active() {
        let page = turns::Entity::find()
            .select_only()
            .columns([turns::Column::Id, turns::Column::WorkspaceId, turns::Column::Version])
            .filter(turns::Column::State.eq("waiting"))
            .filter(Expr::cust("EXISTS (SELECT 1 FROM ai_chat_worktrees wt WHERE wt.conversation_id=ai_turns.conversation_id)"))
            .filter(turns::Column::Id.gt(after))
            .order_by_asc(turns::Column::Id)
            .limit(100)
            .into_tuple::<(i64, i64, i64)>()
            .all(&s.db)
            .await?;
        let last = page.len() < 100;
        for (id, workspace, version) in page {
            if !active() {
                return Ok(count);
            }
            after = id;
            let tx = crate::variables::transaction(s, workspace.into()).await?;
            let Some(mut current) = turns::Entity::find_by_id(id)
                .filter(turns::Column::WorkspaceId.eq(workspace))
                .filter(turns::Column::Version.eq(version))
                .filter(turns::Column::State.eq("waiting"))
                .one(&tx)
                .await?
            else {
                continue;
            };
            match Box::pin(admission::dispatch(&tx, &current)).await {
                Err(_) => continue,
                Ok(Some(_)) => Box::pin(worktrees::bump(&tx, current.conversation_id)).await?,
                Ok(None) => continue,
            }
            current.state = "queued".into();
            current.error.clear();
            current.version += 1;
            current.updated_at = db::now();
            current.into_active_model().reset_all().update(&tx).await?;
            if !active() {
                return Ok(count);
            }
            tx.commit().await?;
            count += 1;
        }
        if last {
            break;
        }
    }
    Ok(count)
}

/// Only the CLI receive loop owns this buffer. The database's redaction tails
/// remain independent and can outlive any number of timed flushes.
#[derive(Default)]
struct TextBuffer {
    pending: Option<(Instant, Event)>,
    last_write: Option<Instant>,
    #[cfg(test)]
    clock: Option<Instant>,
}

impl TextBuffer {
    const WINDOW: Duration = Duration::from_millis(100);
    const LIMIT: usize = 64 * 1024;

    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.clock {
            return now;
        }
        Instant::now()
    }

    fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|(deadline, _)| *deadline)
    }

    async fn flush(&mut self, s: &AppState, row: &turns::Model, owner: &str) -> Result<()> {
        // Never replay a failed commit from the loop's common exit.
        if let Some((_, event)) = self.pending.take() {
            append(s, row, owner, event).await?;
            self.last_write = Some(self.now());
        }
        Ok(())
    }

    async fn push(
        &mut self,
        s: &AppState,
        row: &turns::Model,
        owner: &str,
        event: Event,
    ) -> Result<()> {
        let Event::Text {
            item_id,
            parent_item_id,
            text,
            replace: false,
        } = &event
        else {
            self.flush(s, row, owner).await?;
            return append(s, row, owner, event).await;
        };
        let now = self.now();
        if let Some((
            deadline,
            Event::Text {
                item_id: item,
                parent_item_id: parent,
                text: pending,
                ..
            },
        )) = &mut self.pending
            && now < *deadline
            && item == item_id
            && parent == parent_item_id
            && pending.len() + text.len() <= Self::LIMIT
        {
            pending.push_str(text);
            if pending.len() == Self::LIMIT {
                self.flush(s, row, owner).await?;
            }
            return Ok(());
        }
        self.flush(s, row, owner).await?;
        let now = self.now();
        if text.len() >= Self::LIMIT
            || self
                .last_write
                .is_none_or(|last| now >= last + Self::WINDOW)
        {
            append(s, row, owner, event).await?;
            self.last_write = Some(self.now());
        } else {
            self.pending = Some((now + Self::WINDOW, event));
        }
        Ok(())
    }
}

fn account_event(
    policy: &ferry_protocol::resources::ResourcePolicy,
    event: &Event,
    received: &mut usize,
    platform_calls: &mut usize,
) -> Result<bool> {
    let bytes = serde_json::to_vec(event).map_err(|_| invalid())?.len();
    *received = received.checked_add(bytes).ok_or_else(invalid)?;
    if matches!(event, Event::PlatformCall { .. }) {
        *platform_calls = platform_calls.checked_add(1).ok_or_else(invalid)?;
    }
    Ok(
        ferry_protocol::resources::allows(policy.agent_event_bytes, bytes)
            && ferry_protocol::resources::allows(policy.agent_turn_output_bytes, *received)
            && ferry_protocol::resources::allows(policy.agent_tool_calls, *platform_calls),
    )
}

/// Ends the session with its turn, also when the turn returns early.
struct Session(tokio::task::JoinHandle<Result<()>>);
impl Drop for Session {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) async fn execute(s: AppState, id: Id, stop: watch::Receiver<bool>) -> Result<()> {
    let Some((row, c, owner)) = claim(&s, id).await? else {
        return Ok(());
    };
    let api_token = row.api_token_origin != 0;
    crate::members::ownership::with_token_origin(
        api_token,
        Box::pin(execute_claimed(s, row, c, owner, stop)),
    )
    .await
}

async fn execute_claimed(
    s: AppState,
    row: turns::Model,
    c: conversations::Model,
    owner: String,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    let config: Configuration = serde_json::from_str(&c.config).map_err(|_| invalid())?;
    if config.runtime == Runtime::Api {
        return super::api::execute(s, row, c, owner, stop).await;
    }
    let prepare = async {
        let delegation = super::relay::delegation(&s.db, row.id).await?;
        let post_only = delegation
            .as_ref()
            .is_some_and(|grant| grant.mode == "post_only");
        let scope = actor(&s, &row, &c).await?;
        let agent = available(&s.db, &scope, c.agent_id.into()).await?;
        let stored: Configuration = serde_json::from_str(&c.config).map_err(|_| invalid())?;
        let crate::models::CliUpstream { provider, effort } =
            crate::models::cli_provider(&s, scope.workspace_id, c.agent_id, stored.runtime.cli()?)
                .await?;
        let custom_upstream = provider.is_some();
        // A custom upstream replaces the CLI's own login for this execution.
        let login_usable =
            |authentication: &str| custom_upstream || stored.authentication_usable(authentication);
        let placement::Placement {
            config,
            binding,
            host,
            channel,
            fresh,
            files: capability,
        } = placement::place(&s, &scope, &row, &c, &agent, login_usable, effort.is_some()).await?;
        let machine = crate::members::ownership::is_machine(&s.db, host.id).await?;
        // Files the user asks for are written to ./output of the Runner-managed
        // directory (never a chosen one) and attached to the reply. A read-only
        // conversation may then write only inside that directory.
        let confinable = crate::workflows::agent_files::runtime_supported(config.runtime.cli()?);
        let pinned = config.directory_pinned(c.id, c.agent_id);
        let files = capability.write_workdir && confinable && !pinned && !post_only;
        let confined = files && config.permission == Permission::ReadOnly;
        // A new host or binding cannot resume the old native session; the
        // conversation's history in Ferry is sent instead.
        let recycled = !fresh && !post_only && recycle(&s.db, &row).await?;
        let native_session_id = if fresh || post_only || recycled {
            String::new()
        } else {
            row.native_session_id.clone()
        };
        let business_timezone =
            crate::accounts::workspace::business_timezone(&s.db, scope.workspace_id).await?;
        let timezone = crate::models::cli_timezone_at(
            &s,
            scope.workspace_id,
            c.agent_id,
            &host,
            business_timezone.as_ref().map(|zone| zone.name()),
        )
        .await?;
        let policy = crate::accounts::conversation_policy::Configuration::load(&s.db).await?;
        let mut prompt =
            super::introductions::prompt(&s, &row, &c, &scope, &policy, &config).await?;
        let clock = clock_context(business_timezone, db::now())?;
        prompt = format!("{clock}{}{prompt}", host_context(&host));
        // Work tracking needs the turn owner to be able to create work items;
        // an introduction is not work.
        if !post_only
            && row.purpose != "introduction"
            && scope.require("collaboration.create").is_ok()
        {
            let tracking = Box::pin(crate::collaboration::agent::tracking_context(
                &s.db,
                scope.workspace_id,
                c.id.into(),
            ))
            .await?;
            prompt = format!("{tracking}{prompt}");
        }
        let resources = crate::accounts::resource_policy::load(&s.db).await?;
        let prompt_limit = ferry_protocol::resources::byte_limit(resources.agent_prompt_bytes);
        if !ferry_protocol::resources::allows(resources.agent_prompt_bytes, prompt.len()) {
            return Err(invalid());
        }
        let quoted = messages::reply_context(
            &s.db,
            &row,
            prompt_limit.saturating_sub(prompt.len().saturating_add(128)),
        )
        .await?;
        prompt = format!("{quoted}{prompt}");
        let context = groups::context(
            &s.db,
            &row,
            prompt_limit.saturating_sub(prompt.len().saturating_add(128)),
            &native_session_id,
        )
        .await?;
        if !context.is_empty() {
            prompt = format!("{context}{prompt}");
        }
        if recycled {
            prompt = format!(
                "<session_note source=\"platform\">This turn starts a new CLI session: the previous one was large and idle past its cache. Earlier conversation follows as history; re-read files or state you need instead of assuming them.</session_note>\n\n{prompt}"
            );
        }
        if native_session_id.is_empty() && !groups::is_group(&s.db, c.id.into()).await? {
            let history = messages::recovery_context(
                &s.db,
                &row,
                prompt_limit.saturating_sub(prompt.len().saturating_add(256)),
            )
            .await?;
            prompt = format!("{history}{prompt}");
        }
        // Either how to deliver files, or why this conversation cannot, so the
        // Agent explains it instead of pretending.
        let contract = if files {
            crate::workflows::agent_files::conversation_contract(
                config.runtime.cli()?,
                confined,
                &capability.tools,
            )
        } else {
            crate::workflows::agent_files::conversation_unavailable(if post_only {
                "this Worker delegation only permits reporting back to the assigning Agent"
            } else if !confinable {
                "this Agent's CLI cannot be confined to a working directory; only Codex and Claude Code agents can deliver files"
            } else if pinned {
                "this conversation works in a directory chosen for it, where files are not collected; start a conversation without a chosen directory"
            } else {
                "the Runner on this host is too old to deliver files; it must be upgraded"
            })
        };
        prompt = format!("{contract}{prompt}");
        if !ferry_protocol::resources::allows(resources.agent_prompt_bytes, prompt.len()) {
            return Err(invalid());
        }
        let runtime = config.runtime.cli()?;
        let claude = runtime == ferry_protocol::agent::Runtime::Claude;
        let human_candidate = row.owner_id > 0 && row.purpose == "message";
        let mut native_questions = claude
            && config.permission == Permission::OnRequest
            && !post_only
            && human_candidate
            && crate::hosts::runner::supports_native_questions(&s, config.host_id).await;
        let mut human_started = false;
        if claude && human_candidate && (delegation.is_none() || native_questions) {
            let message_id = crate::entities::ai_chat_turns::Entity::find_by_id(row.id)
                .one(&s.db)
                .await?
                .map_or(row.id, |link| link.message_id);
            human_started = crate::entities::ai_chat_messages::Entity::find_by_id(message_id)
                .one(&s.db)
                .await?
                .is_some_and(|message| {
                    message.conversation_id == row.conversation_id
                        && message.role == "user"
                        && message.owner_id > 0
                });
            native_questions &= human_started;
        }
        Ok((
            channel,
            files,
            config.host_id,
            machine,
            Request {
                live_output: !matches!(
                    runtime,
                    ferry_protocol::agent::Runtime::Claude | ferry_protocol::agent::Runtime::Pi
                ) && crate::hosts::runner::supports_agent_live_output(
                    &s,
                    config.host_id,
                )
                .await,
                live_output_secrets: Default::default(),
                codex_goal: runtime == ferry_protocol::agent::Runtime::Codex,
                claude_background: claude.then_some(if human_started && delegation.is_none() {
                    ClaudeBackground::Human
                } else {
                    ClaudeBackground::Unattended
                }),
                resource_policy: Some(resources),
                binding: Some(binding),
                runtime,
                cwd: config.cwd,
                prompt,
                model: (!config.model.is_empty()).then_some(config.model),
                native_session_id: (!native_session_id.is_empty()).then_some(native_session_id),
                permission: if post_only {
                    Permission::ReadOnly
                } else {
                    config.permission
                },
                timeout_seconds: 0,
                platform_tools: true,
                provider,
                timezone,
                execution: None,
                write_workdir: confined,
                effort,
                native_questions,
            },
        ))
    };
    // Admission is bounded; choosing a host may probe several Runners, so the
    // lease is renewed meanwhile and it cannot dispatch after losing it.
    let prepared = tokio::time::timeout(ADMISSION, renewing(&s, &row, &owner, prepare)).await;
    let (channel, files, cli_host, machine, mut request) = match prepared {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => {
            match e.2.as_ref().filter(|m| m.key == placement::WAITING_HOST) {
                Some(message) => wait_for_host(&s, &row, &owner, message).await?,
                None => finish(&s, &row, &owner, None, &e.stored(), false).await?,
            }
            return Ok(());
        }
        Err(_) => {
            finish(
                &s,
                &row,
                &owner,
                None,
                "conversations.preflightFailed",
                false,
            )
            .await?;
            return Ok(());
        }
    };
    Box::pin(worktrees::attach(&s, &row, &mut request)).await?;
    let protected = request.execution.is_some();
    let live_output = request.live_output;
    let mut outputs = super::step_outputs::Live::default();
    let policy = request.resource_policy.clone().unwrap_or_default();
    let tool_slots = policy.agent_tool_concurrency.map(|limit| {
        std::sync::Arc::new(tokio::sync::Semaphore::new(
            ferry_protocol::resources::byte_limit(Some(limit))
                .min(tokio::sync::Semaphore::MAX_PERMITS),
        ))
    });
    let mut pending_inputs = std::collections::VecDeque::<(Input, Option<i64>)>::new();
    let mut unhanded_steers = Vec::new();
    let workdir = request.cwd.clone();
    let revoked = crate::members::ownership::wait_for_revocation(|| async {
        actor(&s, &row, &c).await?;
        crate::members::ownership::require_machine_share(&s.db, cli_host.into(), row.workspace_id)
            .await
    });
    tokio::pin!(revoked);
    let (cancel, cancelled) = watch::channel(false);
    let (events, mut receiver) = mpsc::channel(32);
    let (inputs, commands) = mpsc::channel(16);
    // A task of its own: the loop below also waits for the database, and SQLite has one
    // connection. Polled only by the loop, a session that reads the database could be given that
    // connection and then never run to return it.
    let channel: std::sync::Arc<dyn crate::hosts::channel::HostChannel> = channel.into();
    let mut running = Session(tokio::spawn({
        let channel = channel.clone();
        async move {
            channel
                .agent(request, true, events, commands, cancelled)
                .await
        }
    }));
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut outcome = None;
    let mut failure = String::new();
    let mut answered_waiting = false;
    let mut stopping = false;
    let mut received = 0usize;
    let mut platform_calls = 0usize;
    let mut resource_limited = false;
    let mut tool_tasks: JoinSet<(String, Value)> = JoinSet::new();
    // Do a fresh fenced check immediately before the first dispatch poll.
    let (must_stop, _) = heartbeat(&s, &row, &owner).await?;
    if must_stop || *stop.borrow() {
        finish(&s, &row, &owner, Some(Outcome::Cancelled), "", false).await?;
        return Ok(());
    }
    let mut text = TextBuffer::default();
    let mut draining = false;
    let mut wait_for_runner = false;
    // Keep every early return (including ?) inside the awaited cleanup boundary.
    let result: Result<()> = async {
        loop {
            let deadline = text.deadline();
            let output_deadline = outputs.deadline();
            let event = if draining {
                let Ok(event) = receiver.try_recv() else { break };
                event
            } else {
                tokio::select! {
                    _ = async { tokio::time::sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {
                        if text.flush(&s, &row, &owner).await.is_err() {
                            wait_for_runner = true;
                            break;
                        }
                        continue;
                    }
                    _ = async { tokio::time::sleep_until(output_deadline.unwrap()).await }, if output_deadline.is_some() => {
                        if let Err(error) = outputs.flush(&s, &row, &owner).await {
                            if error.2.as_ref().is_some_and(|message| message.key == "conversations.leaseLost") {
                                wait_for_runner = true;
                                break;
                            }
                            tracing::warn!("Cannot save command output snapshot");
                        }
                        continue;
                    }
                    permit = inputs.reserve(), if !pending_inputs.is_empty() && !stopping => {
                        match permit {
                            Ok(permit) => {
                                let (input, steer) = pending_inputs.pop_front().unwrap();
                                if let Some(id) = steer {
                                    if let Err(e) = text.flush(&s, &row, &owner).await {
                                        if e.2.as_ref().is_some_and(|message| message.key == "conversations.leaseLost") {
                                            unhanded_steers.push(id);
                                            continue;
                                        }
                                        return Err(e);
                                    }
                                    if let Some(tx) = super::steers::handover(&s, row.id, &owner, id).await? {
                                        permit.send(input);
                                        tx.rollback().await?;
                                        super::steers::delivered(&s, id).await?;
                                    } else {
                                        unhanded_steers.push(id);
                                    }
                                } else {
                                    if let Input::Decision { ref request_id, allow } = input {
                                        text.flush(&s, &row, &owner).await?;
                                        if let Some(arguments) = approved_platform_call(&s, &row, &owner, request_id).await? {
                                            tool_tasks.spawn(platform_call_with_slots(
                                                s.clone(), row.clone(), owner.clone(), request_id.clone(),
                                                "ferry_request".into(), arguments, Some(allow), tool_slots.clone(), Some(cli_host),
                                            ));
                                            continue;
                                        }
                                    }
                                    permit.send(input);
                                }
                            }
                            Err(_) => {
                                text.flush(&s, &row, &owner).await?;
                                cancel.send_replace(true);
                                stopping = true;
                            }
                        }
                        continue;
                    }
                    Some(result) = tool_tasks.join_next(), if !tool_tasks.is_empty() => {
                        if let Ok((request_id, result)) = result {
                            if !result.is_null() {
                                pending_inputs.push_back((Input::PlatformResult { request_id, result }, None));
                            }
                        } else {
                            text.flush(&s, &row, &owner).await?;
                            cancel.send_replace(true);
                            stopping = true;
                        }
                        continue;
                    }
                    result = &mut running.0 => {
                        match result {
                            Ok(Err(e)) if !resource_limited => failure = e.stored(),
                            Err(error) => {
                                tracing::error!(%error, "Agent session task stopped");
                                failure = "conversations.interrupted".into();
                            }
                            _ => (),
                        }
                        draining = true;
                        continue;
                    }
                    Some(event) = receiver.recv() => event,
                    _ = &mut revoked, if machine => {
                        cancel.send_replace(true);
                        tool_tasks.abort_all();
                        outcome = Some(Outcome::Cancelled);
                        failure = crate::i18n::store_message(&crate::i18n::Message::new(
                            "execution.machinePermissionRevoked",
                        ));
                        break;
                    }
                    _ = stop.changed(), if !stopping => {
                        text.flush(&s, &row, &owner).await?;
                        cancel.send_replace(true);
                        stopping = true;
                        failure = "conversations.interrupted".into();
                        continue;
                    }
                    _ = tick.tick() => {
                        let Ok((must_stop, decisions)) = heartbeat(&s, &row, &owner).await else {
                            wait_for_runner = true;
                            break;
                        };
                        if must_stop {
                            text.flush(&s, &row, &owner).await?;
                            cancel.send_replace(true);
                            stopping = true;
                        }
                        if !stopping {
                            queue_run_inputs(
                                &mut pending_inputs,
                                super::steers::take(&s, row.id, &owner, machine).await?,
                                decisions,
                            );
                        }
                        continue;
                    }
                }
            };
            if resource_limited {
                continue;
            }
            let event = match event {
                Event::ToolOutputs { items } => {
                    if live_output && let Err(error) = outputs.write(&s, &row, &owner, items).await {
                        if error.2.as_ref().is_some_and(|message| message.key == "conversations.leaseLost") {
                            wait_for_runner = true;
                            break;
                        }
                        tracing::warn!("Cannot save command output snapshot");
                    }
                    continue;
                }
                event => event,
            };
            if live_output { outputs.observe(&event); }
            if !account_event(&policy, &event, &mut received, &mut platform_calls)? {
                text.flush(&s, &row, &owner).await?;
                resource_limited = true;
                cancel.send_replace(true);
                failure = "conversations.outputLimit".into();
                outcome = Some(Outcome::Failed);
                stopping = true;
                continue;
            }
            // Calls already emitted by the CLI still need a receipt before finish.
            if let Event::PlatformCall { request_id, name, arguments } = event {
                text.flush(&s, &row, &owner).await?;
                if !stopping {
                    tool_tasks.spawn(platform_call_with_slots(
                        s.clone(), row.clone(), owner.clone(), request_id, name, arguments,
                        None, tool_slots.clone(), Some(cli_host),
                    ));
                }
                continue;
            }
            if let Event::BackgroundWaiting { waiting, .. } = &event {
                answered_waiting = *waiting;
            }
            if let Event::Finished { outcome: value, cause, resets_at, .. } = &event {
                outcome = Some(*value);
                if *value == Outcome::Completed && answered_waiting && failure == "conversations.interrupted" {
                    failure.clear();
                }
                if *value == Outcome::Failed && failure.is_empty()
                    && let Some(message) = cli_failure(*cause, *resets_at)
                {
                    failure = message;
                }
            }
            // A task can independently commit an approval or receipt.
            let write = if tool_tasks.is_empty() {
                text.push(&s, &row, &owner, event).await
            } else {
                append(&s, &row, &owner, event).await
            };
            if let Err(e) = write {
                if draining {
                    return Err(e);
                }
                wait_for_runner = true;
                break;
            }
        }
        Ok(())
    }.await;
    if wait_for_runner {
        let _ = text.flush(&s, &row, &owner).await;
        cancel.send_replace(true);
        if !machine {
            let _ = tokio::time::timeout(Duration::from_secs(85), &mut running.0).await;
        }
        return Err(error(StatusCode::CONFLICT, "conversations.leaseLost"));
    }
    if machine {
        drop(running);
    }
    let flushed = text.flush(&s, &row, &owner).await;
    result?;
    flushed?;
    // Steers still waiting here never reached the CLI; settle queues them.
    unhanded_steers.extend(pending_inputs.into_iter().filter_map(|(_, steer)| steer));
    super::steers::release(&s, row.id, &owner, &unhanded_steers).await?;
    // Do not cancel a task between receiving a call and storing its approval.
    // The CLI has ended, so results cannot be delivered to it, but the durable
    // receipt must survive for the owner to continue in another turn.
    renewing(&s, &row, &owner, async {
        while tool_tasks.join_next().await.is_some() {}
        Ok(())
    })
    .await?;
    if files && failure.is_empty() && matches!(outcome, Some(Outcome::Completed)) {
        deliver_files(&s, &row, &owner, channel.as_ref(), &workdir).await?;
    }
    if protected && (outcome.is_none() || resource_limited) {
        tracing::warn!(turn = row.id, reason = %failure, "Worktree turn ended without a result; its slot is held until the Runner confirms");
        return finish(&s, &row, &owner, None, &failure, true).await;
    }
    finish(&s, &row, &owner, outcome, &failure, true).await
}

/// Attaches what the Agent left in ./output to its reply and removes it from
/// the host. A limit or type problem becomes a notice; the reply stays.
async fn deliver_files(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    channel: &dyn crate::hosts::channel::HostChannel,
    workdir: &str,
) -> Result<()> {
    use crate::workflows::agent_files;
    let mut mode = agent_files::FileMode::conversation();
    agent_files::apply_policy(
        &mut mode,
        &crate::accounts::resource_policy::load(&s.db).await?,
    );
    let produced = match agent_files::collect_any(channel, workdir, &mode).await {
        Ok(produced) => produced,
        Err(error) => {
            tracing::warn!(turn = row.id, error = %error.1, "agent files rejected");
            let (tx, current, c) = leased(s, row, owner).await?;
            let execution = groups::execution(&tx, &current, c).await?;
            let message = error
                .2
                .clone()
                .unwrap_or_else(|| Message::new("workflow.agentFilesTotal"));
            placement::notice(
                s,
                &tx,
                current.workspace_id,
                current.conversation_id,
                current.owner_id,
                execution.agent_id,
                message,
            )
            .await?;
            tx.commit().await?;
            s.wake_conversation(row.conversation_id, WakeKind::State)
                .await;
            return Ok(());
        }
    };
    if produced.is_empty() {
        return Ok(());
    }
    let prepared = files::prepare_produced(s, row, &produced).await?;
    attach_reply_files(s, row, owner, &prepared).await?;
    agent_files::remove(channel, workdir, &produced).await;
    Ok(())
}

async fn attach_reply_files(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    prepared: &files::PreparedFiles,
) -> Result<()> {
    let (tx, current, c) = leased(s, row, owner).await?;
    let execution = groups::execution(&tx, &current, c).await?;
    let attachments = prepared.attach(s, &tx).await?;
    messages::attach_files(&tx, &current, &execution, s.next_id()?.into(), attachments).await?;
    worktrees::bump(&tx, row.conversation_id).await?;
    tx.commit().await?;
    s.wake_conversation(row.conversation_id, WakeKind::State)
        .await;
    Ok(())
}

/// Cancel a room Agent's turns that have not started (queued or held), for
/// example when it is removed or its sponsor can no longer run it.
pub(super) async fn cancel_queued_for(
    conn: &sea_orm::DatabaseTransaction,
    room_agent: Id,
    key: &'static str,
) -> Result<()> {
    let ids: Vec<i64> = crate::entities::ai_chat_turns::Entity::find()
        .select_only()
        .column(crate::entities::ai_chat_turns::Column::Id)
        .filter(crate::entities::ai_chat_turns::Column::ChatAgentId.eq(room_agent))
        .into_tuple()
        .all(conn)
        .await?;
    if ids.is_empty() {
        return Ok(());
    }
    let pending = turns::Entity::find()
        .select_only()
        .column(turns::Column::Id)
        .filter(turns::Column::Id.is_in(ids.iter().copied()))
        .filter(turns::Column::State.eq(super::retries::WAITING))
        .into_tuple::<i64>()
        .all(conn)
        .await?;
    for id in pending {
        super::retries::clear(conn, id, false).await?;
    }
    turns::Entity::update_many()
        .col_expr(
            turns::Column::State,
            sea_orm::sea_query::Expr::value("cancelled"),
        )
        .col_expr(
            turns::Column::Error,
            sea_orm::sea_query::Expr::value(crate::i18n::store_message(&Message::new(key))),
        )
        .col_expr(turns::Column::Version, {
            use sea_orm::sea_query::ExprTrait;
            sea_orm::sea_query::Expr::col(turns::Column::Version).add(1_i64)
        })
        .col_expr(
            turns::Column::UpdatedAt,
            sea_orm::sea_query::Expr::value(db::now()),
        )
        .filter(turns::Column::Id.is_in(ids))
        .filter(turns::Column::State.is_in(["queued", "held", "waiting", super::retries::WAITING]))
        .exec(conn)
        .await?;
    Ok(())
}

/// Whether a room Agent has a turn running or stopping.
pub(super) async fn agent_busy(conn: &impl ConnectionTrait, room_agent: Id) -> Result<bool> {
    let ids: Vec<i64> = crate::entities::ai_chat_turns::Entity::find()
        .select_only()
        .column(crate::entities::ai_chat_turns::Column::Id)
        .filter(crate::entities::ai_chat_turns::Column::ChatAgentId.eq(room_agent))
        .into_tuple()
        .all(conn)
        .await?;
    Ok(!ids.is_empty()
        && turns::Entity::find()
            .filter(turns::Column::Id.is_in(ids))
            .filter(turns::Column::State.is_in(["running", "stopping"]))
            .count(conn)
            .await?
            > 0)
}

/// Whether a room turn's sponsor can still run this Agent here: an active
/// workspace member with run access who still takes part in the room.
async fn sponsor_available(
    tx: &sea_orm::DatabaseTransaction,
    row: &turns::Model,
    c: &conversations::Model,
    execution: &conversations::Model,
) -> bool {
    let Ok(scope) = Scope::for_actor_in(tx, row.workspace_id.into(), row.owner_id.into()).await
    else {
        return false;
    };
    scope.require("conversations.run").is_ok()
        && scope.require("conversations.read").is_ok()
        && (c.owner_id == row.owner_id
            || groups::member(tx, c, row.owner_id.into())
                .await
                .unwrap_or(false))
        && available(tx, &scope, execution.agent_id.into())
            .await
            .is_ok()
}

/// The room Agent and the other room Agents configured with the same working directory.
async fn sharing_directory(
    conn: &impl ConnectionTrait,
    conversation: i64,
    agent: i64,
) -> Result<Vec<i64>> {
    let rows = crate::entities::ai_chat_agents::Entity::find()
        .filter(crate::entities::ai_chat_agents::Column::ConversationId.eq(conversation))
        .all(conn)
        .await?;
    let directory = |config: &str| {
        serde_json::from_str::<Value>(config)
            .ok()
            .and_then(|value| value["cwd"].as_str().map(str::to_owned))
            .filter(|cwd| !cwd.is_empty())
    };
    let mine = rows
        .iter()
        .find(|row| row.id == agent)
        .and_then(|row| directory(&row.config));
    Ok(rows
        .iter()
        .filter(|row| row.id == agent || (mine.is_some() && directory(&row.config) == mine))
        .map(|row| row.id)
        .collect())
}

fn queue_run_inputs(
    pending: &mut std::collections::VecDeque<(Input, Option<i64>)>,
    steers: Vec<(i64, String)>,
    decisions: Vec<Input>,
) {
    let before_decisions = pending
        .iter()
        .position(|(input, _)| matches!(input, Input::Decision { .. }))
        .unwrap_or(pending.len());
    for (index, (id, text)) in steers.into_iter().enumerate() {
        pending.insert(before_decisions + index, (Input::Steer { text }, Some(id)));
    }
    pending.extend(decisions.into_iter().map(|input| (input, None)));
}

#[cfg(test)]
mod write_tests {
    use super::*;
    use crate::conversations::tests::{seeded, sent};
    use crate::entities::{ai_chat_files as chat_files, ai_chat_messages as chat};
    use futures::FutureExt;

    #[test]
    fn typed_cli_failure_is_localized_before_conversation_storage() {
        let stored = cli_failure(Some(FailureCause::HandshakeTimeout), None).unwrap();
        let message = crate::i18n::decode_stored(&stored).unwrap();
        assert_eq!(message.key, "execution.cliFailed");
        assert_eq!(
            message.children["cause"].key,
            "workflow.agentCause.handshake_timeout"
        );
        assert!(cli_failure(Some(FailureCause::Unknown), None).is_none());
    }

    #[tokio::test]
    async fn usage_reset_uses_existing_failure_storage_and_turn_view() {
        let (_dir, s, id) = seeded().await;
        let turn = sent(&s, id, "usage reset").await;
        let (row, _, owner) = claim(&s, turn).await.unwrap().unwrap();
        let reset = 1_800_000_000;
        let usage_error = cli_failure(Some(FailureCause::UsageLimit), Some(reset)).unwrap();
        finish(&s, &row, &owner, Some(Outcome::Failed), &usage_error, true)
            .await
            .unwrap();
        let mut row = turns::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let view = super::super::view_turn(&row);
        assert_eq!(view["error_reset_at"], reset);
        let current_error = cli_failure(Some(FailureCause::UsageLimit), None).unwrap();
        assert_eq!(
            view["error"],
            crate::i18n::render_stored(crate::i18n::current_locale(), &current_error)
        );
        row.error = current_error;
        assert!(
            super::super::view_turn(&row)
                .get("error_reset_at")
                .is_none()
        );
        row.error = cli_failure(Some(FailureCause::RateLimited), Some(reset)).unwrap();
        assert!(
            super::super::view_turn(&row)
                .get("error_reset_at")
                .is_none()
        );
    }

    fn delta(text: &str, parent: Option<&str>) -> Event {
        Event::Text {
            item_id: "a".into(),
            parent_item_id: parent.map(str::to_owned),
            text: text.into(),
            replace: false,
        }
    }

    async fn history(s: &AppState, row: &turns::Model) -> Vec<Value> {
        events::Entity::find()
            .filter(events::Column::TurnId.eq(row.id))
            .order_by_asc(events::Column::Sequence)
            .all(&s.db)
            .await
            .unwrap()
            .into_iter()
            .map(|e| serde_json::from_str(&e.payload).unwrap())
            .collect()
    }

    fn live_command(state: &str) -> Event {
        Event::Tool {
            item_id: "cmd".into(),
            name: "commandExecution".into(),
            state: state.into(),
            background: None,
            input: None,
            parent_item_id: None,
            output: None,
            duration_ms: None,
        }
    }

    fn live_tail(text: &str) -> Vec<ferry_protocol::agent::ToolOutputTail> {
        vec![ferry_protocol::agent::ToolOutputTail {
            item_id: "cmd".into(),
            text: text.to_owned(),
            truncated: false,
        }]
    }

    async fn live_snapshot(s: &AppState, row: &turns::Model) -> Vec<Value> {
        let scope = Scope::for_actor(s, row.workspace_id.into(), row.owner_id.into())
            .await
            .unwrap();
        let request = json!([[row.id.to_string(), ["cmd"]]]).to_string();
        super::super::step_outputs::Selection::parse(Some(&request))
            .unwrap()
            .snapshot(s, &scope, row.conversation_id.into())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn e3_terminal_event_removes_the_tail_and_fences_late_output() {
        let (_dir, s, id) = seeded().await;
        let (row, _, owner) = claim(&s, sent(&s, id, "e3-output").await)
            .await
            .unwrap()
            .unwrap();
        let mut live = super::super::step_outputs::Live::default();
        live.write(&s, &row, &owner, live_tail("before command\n"))
            .await
            .unwrap();
        assert!(live_snapshot(&s, &row).await.is_empty());

        let start = live_command("running");
        live.observe(&start);
        append(&s, &row, &owner, start).await.unwrap();
        assert!(
            live.write(&s, &row, "old owner", live_tail("expired writer\n"))
                .await
                .is_err()
        );
        let mut live = super::super::step_outputs::Live::default();
        live.observe(&live_command("running"));
        live.write(&s, &row, &owner, live_tail("first\n"))
            .await
            .unwrap();
        live.write(&s, &row, &owner, live_tail("too soon\n"))
            .await
            .unwrap();
        assert_eq!(live_snapshot(&s, &row).await[0]["text"], "first\n");
        assert_eq!(history(&s, &row).await.len(), 1);

        let terminal = live_command("finished");
        live.observe(&terminal);
        assert!(live.deadline().is_none());
        let (tx, mut current, mut room) = leased(&s, &row, &owner).await.unwrap();
        record_event(
            &s,
            &tx,
            &mut current,
            &mut room,
            None,
            terminal.clone(),
            false,
        )
        .await
        .unwrap();
        use crate::entities::ai_step_outputs as stored;
        assert!(
            stored::Entity::find_by_id((row.id, "cmd".to_owned()))
                .one(&tx)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            events::Entity::find()
                .filter(events::Column::TurnId.eq(row.id))
                .all(&tx)
                .await
                .unwrap()
                .len(),
            2
        );
        tx.rollback().await.unwrap();
        assert_eq!(live_snapshot(&s, &row).await[0]["text"], "first\n");
        assert_eq!(history(&s, &row).await.len(), 1);
        append(&s, &row, &owner, terminal).await.unwrap();

        tokio::time::sleep(Duration::from_millis(1010)).await;
        live.write(&s, &row, &owner, live_tail("late\n"))
            .await
            .unwrap();
        assert!(live_snapshot(&s, &row).await.is_empty());
        assert!(
            stored::Entity::find_by_id((row.id, "cmd".to_owned()))
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(history(&s, &row).await.len(), 2);
    }

    #[test]
    fn approval_words_are_handed_over_before_both_waiting_decisions() {
        let decision = |id: &str| {
            (
                Input::Decision {
                    request_id: id.into(),
                    allow: true,
                },
                None,
            )
        };
        let mut pending = std::collections::VecDeque::from([decision("already waiting")]);
        queue_run_inputs(
            &mut pending,
            vec![(71, "words".into())],
            vec![decision("new").0],
        );
        assert!(matches!(
            pending.pop_front(),
            Some((Input::Steer { .. }, Some(71)))
        ));
        assert!(
            matches!(pending.pop_front(), Some((Input::Decision { request_id, .. }, None)) if request_id == "already waiting")
        );
        assert!(
            matches!(pending.pop_front(), Some((Input::Decision { request_id, .. }, None)) if request_id == "new")
        );
    }

    #[tokio::test]
    async fn e3_writes_only_the_latest_throttled_output_at_one_second() {
        let (_dir, s, id) = seeded().await;
        let (row, _, owner) = claim(&s, sent(&s, id, "e3-latest").await)
            .await
            .unwrap()
            .unwrap();
        let mut live = super::super::step_outputs::Live::default();
        live.observe(&live_command("running"));
        live.write(&s, &row, &owner, live_tail("first\n"))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        live.write(&s, &row, &owner, live_tail("older\n"))
            .await
            .unwrap();
        live.write(&s, &row, &owner, live_tail("newest\n"))
            .await
            .unwrap();
        assert_eq!(live_snapshot(&s, &row).await[0]["text"], "first\n");
        tokio::time::sleep_until(live.deadline().unwrap()).await;
        live.flush(&s, &row, &owner).await.unwrap();
        assert_eq!(live_snapshot(&s, &row).await[0]["text"], "newest\n");
    }

    #[tokio::test]
    async fn e3_housekeeping_removes_crash_rows_but_keeps_quiet_active_commands() {
        use crate::entities::ai_step_outputs as stored;
        use sea_orm::sea_query::Expr;
        let (_dir, s, id) = seeded().await;
        let (row, _, owner) = claim(&s, sent(&s, id, "e3-crash").await)
            .await
            .unwrap()
            .unwrap();
        let mut live = super::super::step_outputs::Live::default();
        live.observe(&live_command("running"));
        live.write(&s, &row, &owner, live_tail("quiet\n"))
            .await
            .unwrap();
        stored::Entity::update_many()
            .col_expr(stored::Column::UpdatedAt, Expr::value(1_i64))
            .exec(&s.db)
            .await
            .unwrap();
        housekeeping(&s, 0).await;
        assert_eq!(live_snapshot(&s, &row).await[0]["text"], "quiet\n");

        // Model a scheduler marking the turn interrupted after a process died.
        turns::Entity::update_many()
            .filter(turns::Column::Id.eq(row.id))
            .col_expr(turns::Column::State, Expr::value("interrupted"))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(live_snapshot(&s, &row).await.is_empty());
        housekeeping(&s, 0).await;
        assert!(stored::Entity::find().all(&s.db).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn e3_deleting_a_conversation_removes_output_before_housekeeping() {
        use crate::entities::ai_step_outputs as stored;
        let (_dir, s, id) = seeded().await;
        let c = conversations::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        stored::Entity::insert(
            stored::Model {
                turn_id: -1,
                item_id: "stale".into(),
                workspace_id: c.workspace_id,
                conversation_id: c.id,
                body: "old tail\n".into(),
                truncated: false,
                created_at: 1,
                updated_at: 1,
                created_by: 0,
                updated_by: 0,
            }
            .into_active_model(),
        )
        .exec_without_returning(&s.db)
        .await
        .unwrap();
        let scope = Scope::for_actor(&s, c.workspace_id.into(), c.owner_id.into())
            .await
            .unwrap();
        super::super::remove(State(s.clone()), scope, Path((String::new(), id)))
            .await
            .unwrap();
        assert!(stored::Entity::find().all(&s.db).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn e3_output_wakes_an_authorized_reader_on_another_node() {
        let Ok(url) = std::env::var("NATS_TEST_URL") else {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "SKIP e3 cross-node output: NATS_TEST_URL is unset"
            );
            return;
        };
        let (_dir, mut writer, id) = seeded().await;
        // Test IDs have no heartbeat: take them before the slow connections.
        let turn = sent(&writer, id, "e3-broker").await;
        let (_reader_dir, mut reader) = crate::agents::tests::setup().await;
        let prefix = format!("e3_{}", uuid::Uuid::new_v4().simple());
        let shared = writer.db.clone();
        for node in [&mut writer, &mut reader] {
            let cluster = crate::cluster::Cluster::connect(&url, &prefix, 1, shared.clone())
                .await
                .unwrap();
            let node = std::sync::Arc::get_mut(node).unwrap();
            node.db = shared.clone();
            node.cluster = Some(cluster);
        }
        let (row, _, owner) = claim(&writer, turn).await.unwrap().unwrap();
        let (stop, stopped) = watch::channel(false);
        let broker = reader.cluster.as_ref().unwrap().clone();
        let mut wakes = reader.subscribe_conversation(id.into());
        let task = tokio::spawn(broker.serve_conversations(reader.clone(), stopped));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                writer.wake_conversation(id.into(), WakeKind::State).await;
                if tokio::time::timeout(Duration::from_millis(100), wakes.recv())
                    .await
                    .is_ok()
                {
                    break;
                }
            }
            let mut live = super::super::step_outputs::Live::default();
            live.observe(&live_command("running"));
            live.write(&writer, &row, &owner, live_tail("remote tail\n"))
                .await
                .unwrap();
            while wakes.recv().await != Some(WakeKind::Output) {}
            assert_eq!(
                live_snapshot(&reader, &row).await[0]["text"],
                "remote tail\n"
            );
            stop.send(true).unwrap();
            task.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn claude_background_events_and_follow_up_share_the_turn_history() {
        use ferry_protocol::agent::{Background, BackgroundState};
        let (_dir, s, id) = seeded().await;
        let turn = sent(&s, id, "background task").await;
        let (row, _, owner) = claim(&s, turn).await.unwrap().unwrap();
        let update = |state| Event::Tool {
            item_id: "command".into(),
            name: "Bash".into(),
            state: "finished".into(),
            background: Some(Background { state }),
            input: None,
            parent_item_id: None,
            output: None,
            duration_ms: None,
        };
        let frames = [
            Event::Session {
                live_output: false,
                native_session_id: "fixture".into(),
            },
            update(BackgroundState::Running),
            delta("First answer", None),
            Event::BackgroundWaiting {
                waiting: true,
                count: 1,
            },
            update(BackgroundState::Finished),
            Event::Text {
                item_id: "follow-up".into(),
                text: "Follow-up answer".into(),
                replace: true,
                parent_item_id: None,
            },
            Event::Finished {
                outcome: Outcome::Completed,
                usage: None,
                cause: None,
                resets_at: None,
            },
        ];
        for frame in &frames {
            append(&s, &row, &owner, frame.clone()).await.unwrap();
        }
        finish(&s, &row, &owner, Some(Outcome::Completed), "", true)
            .await
            .unwrap();
        let stored = history(&s, &row).await;
        assert_eq!(
            stored,
            frames.iter().map(|frame| json!(frame)).collect::<Vec<_>>()
        );
        let row = turns::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, "completed");
        assert!(row.error.is_empty());
    }

    #[tokio::test]
    #[ignore = "requires CONVERSATION_WORKTREES=1"]
    async fn p2_worktree_text_tail_releases_at_block_end_before_tool() {
        let (_dir, s, id) = seeded().await;
        let (row, _, owner) = claim(&s, sent(&s, id, "tail").await)
            .await
            .unwrap()
            .unwrap();
        worktrees::tests::registered_tree(&s, id).await;
        let mut wakes = s.subscribe_conversation(id.into());
        let mut buffer = TextBuffer::default();
        buffer
            .push(&s, &row, &owner, delta("before /", None))
            .await
            .unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::Event)));
        assert_eq!(history(&s, &row).await, vec![json!(delta("before ", None))]);
        let page = super::super::history_page(&s.db, id, 0).await.unwrap();
        assert_eq!(page["items"][0]["event"]["text"], "before ");
        let reply = chat::Entity::find()
            .filter(chat::Column::TurnId.eq(row.id))
            .filter(chat::Column::Role.eq("assistant"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.prompt, "before ");

        let complete = Event::Text {
            item_id: "a".into(),
            text: "before /".into(),
            replace: true,
            parent_item_id: None,
        };
        buffer
            .push(&s, &row, &owner, complete.clone())
            .await
            .unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::Event)));
        assert_eq!(
            history(&s, &row).await,
            vec![json!(delta("before ", None)), json!(complete)]
        );
        let page = super::super::history_page(&s.db, id, 0).await.unwrap();
        assert_eq!(page["items"][1]["event"]["text"], "before /");
        assert_eq!(
            turns::Entity::find_by_id(row.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .usage,
            "null"
        );
        let tool = Event::Tool {
            item_id: "tool".into(),
            name: "Read".into(),
            input: None,
            state: "running".into(),
            background: None,
            duration_ms: None,
            output: None,
            parent_item_id: None,
        };
        buffer.push(&s, &row, &owner, tool.clone()).await.unwrap();
        assert_eq!(history(&s, &row).await[2], json!(tool));

        buffer
            .push(&s, &row, &owner, delta("safe /so", Some("child")))
            .await
            .unwrap();
        let secret = Event::Text {
            item_id: "a".into(),
            text: "safe /source".into(),
            replace: true,
            parent_item_id: Some("child".into()),
        };
        buffer.push(&s, &row, &owner, secret).await.unwrap();
        assert!(!history(&s, &row).await.iter().any(|event| {
            event["text"]
                .as_str()
                .is_some_and(|text| text.contains("/so"))
        }));
    }

    #[tokio::test]
    async fn p1_write_buffer_deadline_and_bytes() {
        let (_dir, s, id) = seeded().await;
        let (row, _, owner) = claim(&s, sent(&s, id, "clock").await)
            .await
            .unwrap()
            .unwrap();
        let start = Instant::now();
        let mut b = TextBuffer {
            clock: Some(start),
            ..Default::default()
        };
        b.push(&s, &row, &owner, delta("first", None))
            .await
            .unwrap();
        assert!(b.deadline().is_none());
        b.clock = Some(start + Duration::from_millis(10));
        b.push(&s, &row, &owner, delta("1", None)).await.unwrap();
        b.clock = Some(start + Duration::from_millis(109));
        b.push(&s, &row, &owner, delta("2", None)).await.unwrap();
        assert_eq!(b.deadline(), Some(start + Duration::from_millis(110)));
        assert_eq!(history(&s, &row).await.len(), 1);
        b.clock = b.deadline();
        b.push(&s, &row, &owner, delta("3", None)).await.unwrap();
        assert_eq!(history(&s, &row).await[1]["text"], "12");
        let near = "x".repeat(65535);
        for part in [&near[..], "界", &"x".repeat(65533), "a", &"x".repeat(65537)] {
            b.push(&s, &row, &owner, delta(part, None)).await.unwrap();
        }
        assert!(b.deadline().is_none());
        let events = history(&s, &row).await;
        let sizes: Vec<_> = events
            .iter()
            .map(|e| e["text"].as_str().unwrap().len())
            .collect();
        assert_eq!(sizes, [5, 2, 65536, 65536, 1, 65537]);
        b.clock = Some(start + Duration::from_millis(210));
        b.push(&s, &row, &owner, delta("idle", None)).await.unwrap();
        assert!(b.deadline().is_none());
    }

    async fn replay(buffered: bool, managed: bool) -> (Vec<Value>, String) {
        let (_dir, s, id) = seeded().await;
        let turn = sent(&s, id, "replay").await;
        let (row, c, owner) = claim(&s, turn).await.unwrap().unwrap();
        if managed {
            worktrees::tests::registered_tree(&s, id).await;
        }
        let mut b = TextBuffer {
            clock: Some(Instant::now()),
            ..Default::default()
        };
        let mut pieces = vec![
            delta("开始 ", None),
            delta("/so", None),
            delta("urce!", None),
            delta("child ", Some("p")),
            delta("/sou", Some("p")),
            delta("rce!", Some("p")),
            delta("other", Some("q")),
            delta("main", None),
            Event::Text {
                item_id: "b".into(),
                parent_item_id: None,
                text: "second".into(),
                replace: false,
            },
            Event::Tool {
                item_id: "tool".into(),
                parent_item_id: None,
                name: "read".into(),
                state: "done".into(),
                input: None,
                output: None,
                background: None,
                duration_ms: None,
            },
            delta("old", None),
            Event::Text {
                item_id: "a".into(),
                parent_item_id: None,
                text: "new".into(),
                replace: true,
            },
            delta("tail", None),
            Event::Session {
                live_output: false,
                native_session_id: "session-id".into(),
            },
        ];
        pieces.extend((0..100).map(|_| delta("字", None)));
        pieces.push(Event::Finished {
            outcome: Outcome::Completed,
            usage: None,
            cause: None,
            resets_at: None,
        });
        for event in pieces {
            if buffered {
                b.push(&s, &row, &owner, event).await.unwrap();
            } else {
                append(&s, &row, &owner, event).await.unwrap();
            }
        }
        assert!(b.deadline().is_none());
        let stored = history(&s, &row).await;
        if buffered {
            assert!(stored.len() < 20);
        }
        if managed {
            assert_eq!(
                conversations::Entity::find_by_id(id)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .unwrap()
                    .version,
                c.version
            );
            assert_eq!(
                turns::Entity::find_by_id(turn)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .unwrap()
                    .version,
                row.version
            );
        }
        let mut normalized: Vec<Value> = vec![];
        for event in stored {
            if event["type"] == "text"
                && event["replace"] == false
                && let Some(last) = normalized.last_mut()
                && last["type"] == "text"
                && last["replace"] == false
                && last["item_id"] == event["item_id"]
                && last["parent_item_id"] == event["parent_item_id"]
            {
                last["text"] = json!(format!(
                    "{}{}",
                    last["text"].as_str().unwrap(),
                    event["text"].as_str().unwrap()
                ));
            } else {
                normalized.push(event);
            }
        }
        if managed {
            assert!(!json!(normalized).to_string().contains("/source"));
        }
        let reply = chat::Entity::find()
            .filter(chat::Column::TurnId.eq(row.id))
            .filter(chat::Column::Role.eq("assistant"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        (normalized, reply.prompt)
    }

    #[tokio::test]
    async fn p1_write_buffer_matches_separate_appends() {
        assert_eq!(replay(true, false).await, replay(false, false).await);
    }

    #[tokio::test]
    #[ignore = "requires CONVERSATION_WORKTREES=1"]
    async fn p1_write_buffer_managed_redaction_and_versions() {
        assert!(replay(true, true).await == replay(false, true).await);
    }

    #[tokio::test]
    #[ignore = "requires CONVERSATION_WORKTREES=1"]
    async fn p1_write_commit_sqlite_managed_expiry() {
        let (_dir, s, id) = seeded().await;
        let turn = sent(&s, id, "expiry").await;
        let (row, _, owner) = claim(&s, turn).await.unwrap().unwrap();
        worktrees::tests::registered_tree(&s, id).await;
        let mut wakes = s.subscribe_conversation(id.into());
        // Expire the generation between INSERT and save_turn, inside the same transaction.
        s.db.execute_unprepared("CREATE TRIGGER expire_write AFTER INSERT ON ai_events BEGIN UPDATE ai_turns SET expires_at = 0 WHERE id = NEW.turn_id; END").await.unwrap();
        assert!(
            append(&s, &row, &owner, delta("expired", None))
                .await
                .is_err()
        );
        assert!(history(&s, &row).await.is_empty());
        assert!(wakes.recv().now_or_never().is_none());
        s.db.execute_unprepared("DROP TRIGGER expire_write")
            .await
            .unwrap();
        append(&s, &row, &owner, delta("accepted /so", None))
            .await
            .unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::Event)));
        assert_eq!(history(&s, &row).await[0]["text"], "accepted ");
        assert!(finish(&s, &row, &owner, None, "", true).await.is_err());
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::State)));
        assert_eq!(history(&s, &row).await[1]["text"], "/so");
        assert!(wakes.recv().now_or_never().is_none());
    }

    #[tokio::test]
    async fn p1_write_buffer_revoked_or_dropped_keeps_prefix() {
        for revoked in [true, false] {
            let (_dir, s, id) = seeded().await;
            let (row, _, owner) = claim(&s, sent(&s, id, "prefix").await)
                .await
                .unwrap()
                .unwrap();
            let mut b = TextBuffer {
                clock: Some(Instant::now()),
                ..Default::default()
            };
            for text in ["prefix", "a", "b"] {
                b.push(&s, &row, &owner, delta(text, None)).await.unwrap();
            }
            let mut wakes = s.subscribe_conversation(row.conversation_id);
            if revoked {
                turns::Entity::update_many()
                    .col_expr(
                        turns::Column::ExpiresAt,
                        sea_orm::sea_query::Expr::value(0_i64),
                    )
                    .filter(turns::Column::Id.eq(row.id))
                    .exec(&s.db)
                    .await
                    .unwrap();
                assert!(b.flush(&s, &row, &owner).await.is_err());
                assert!(b.deadline().is_none());
            }
            drop(b);
            assert_eq!(history(&s, &row).await, vec![json!(delta("prefix", None))]);
            assert!(wakes.recv().now_or_never().is_none());
        }
    }

    async fn runner_exit(end: &str) {
        use crate::agents::tests::admin;
        use crate::entities::{hosts, platform_state};
        use crate::hosts::fake::{self, AgentStep};
        let (_dir, s, _) = seeded().await;
        let host = i64::from(rand::random::<u32>()) + 10_000_000;
        hosts::Entity::insert(fake::host_row(1, host, "write", "online").into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        let runner = fake::register(host);
        let data = json!({"name":"Writer","runtime":"claude",
                "model_profile_id":crate::agents::tests::test_cli_model(1,"claude").to_string(),
                "owner_id":"1","system_prompt":"","visibility":"workspace","state":"enabled"});
        let (_, Json(agent)) = crate::agents::create(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(data).unwrap()),
        )
        .await
        .unwrap();
        let (_, Json(room)) = crate::conversations::create(
            State(s.clone()),
            admin(1),
            Json(serde_json::from_value(json!({"agent_id":agent["id"]})).unwrap()),
        )
        .await
        .unwrap();
        let room: Id = serde_json::from_value(room["id"].clone()).unwrap();
        let id = sent(&s, room, end).await;
        let mut script = vec![delta("first", None), delta("a", None), delta("b", None)];
        match end {
            "limit" => {
                let budget: usize = script
                    .iter()
                    .map(|e| serde_json::to_vec(e).unwrap().len())
                    .sum();
                platform_state::Entity::update_many()
                    .col_expr(
                        platform_state::Column::ResourceConfig,
                        sea_orm::sea_query::Expr::value(
                            json!({"agent_turn_output_bytes":budget}).to_string(),
                        ),
                    )
                    .exec(&s.db)
                    .await
                    .unwrap();
                script.push(delta("rejected", None));
            }
            "error" => script.push(Event::DecisionSent {
                request_id: "missing".into(),
                allowed: false,
            }),
            "platform" => script.extend([
                Event::PlatformCall {
                    request_id: "call".into(),
                    name: "ferry_discover".into(),
                    arguments: json!({}),
                },
                delta("c", None),
                delta("d", None),
            ]),
            _ => {}
        }
        let mut steps: Vec<_> = script.into_iter().map(AgentStep::Event).collect();
        if end == "stop" {
            steps.push(AgentStep::Hang);
        }
        runner.agent_scripts.lock().unwrap().push_back(steps);
        let (stop, signal) = watch::channel(false);
        let mut wakes = s.subscribe_conversation(room.into());
        let mut run = Box::pin(execute(s.clone(), id, signal));
        if end == "stop" {
            tokio::select! {
                _ = &mut run => panic!("Runner exited before stop"),
                _ = async { while wakes.recv().await != Some(WakeKind::Event) {} } => {
                    stop.send_replace(true);
                }
            }
        }
        // Only the turn is timed: preparing the database takes longer under load.
        let result = tokio::time::timeout(Duration::from_secs(15), run)
            .await
            .expect("the turn did not settle");
        assert_eq!(result.is_err(), end == "error");
        let row = turns::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let events = history(&s, &row).await;
        let parts: Vec<_> = events.iter().filter_map(|e| e["text"].as_str()).collect();
        if end == "platform" {
            assert!(parts.ends_with(&["c", "d"]));
            assert_eq!(parts.concat(), "firstabcd");
            let receipt = events
                .iter()
                .position(|e| e["type"] == "platform_result")
                .unwrap();
            assert!(
                events[..receipt]
                    .iter()
                    .any(|e| e["text"].as_str().is_some_and(|v| v.ends_with('b')))
            );
        } else {
            assert_eq!(parts.concat(), "firstab");
        }
        if end == "limit" {
            assert!(row.error.contains("conversations.outputLimit"));
        }
    }

    #[tokio::test]
    async fn p1_write_buffer_runner_drain_and_limits() {
        runner_exit("disconnect").await;
        runner_exit("limit").await;
        runner_exit("error").await;
    }

    #[tokio::test]
    async fn p1_write_buffer_runner_stop_and_platform() {
        runner_exit("stop").await;
        runner_exit("platform").await;
    }

    #[tokio::test]
    async fn p1_write_commit_sqlite() {
        let (dir, s, id) = seeded().await;
        let turn = sent(&s, id, "commit").await;
        let mut wakes = s.subscribe_conversation(id.into());
        let (row, _, owner) = claim(&s, turn).await.unwrap().unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::State)));
        s.db.execute_unprepared("CREATE TRIGGER fail_save BEFORE UPDATE ON ai_turns BEGIN SELECT RAISE(ABORT, 'rollback'); END").await.unwrap();
        assert!(
            append(&s, &row, &owner, delta("rollback", None))
                .await
                .is_err()
        );
        assert!(history(&s, &row).await.is_empty());
        assert!(wakes.recv().now_or_never().is_none());
        s.db.execute_unprepared("DROP TRIGGER fail_save")
            .await
            .unwrap();
        let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let write = BEFORE_SAVE.scope(gate.clone(), append(&s, &row, &owner, delta("ok", None)));
        tokio::pin!(write);
        tokio::select! {
            _=&mut write=>panic!("write bypassed save barrier"),
            _=gate.wait()=>{}
        }
        assert!(wakes.recv().now_or_never().is_none());
        let (result, _) = tokio::join!(write, gate.wait());
        result.unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::Event)));
        let version = conversations::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .version;
        let reports = ["report.txt", "duplicate.txt"].map(|name| {
            let content = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            std::fs::write(content.path(), b"report").unwrap();
            crate::workflows::agent_files::Collected {
                path: name.into(),
                name: name.into(),
                mime: "text/plain",
                content: content.into_temp_path(),
                size: 6,
            }
        });
        let files = chat_files::Entity::find().filter(chat_files::Column::ConversationId.eq(id));
        let prepared = files::prepare_produced(&s, &row, &reports).await.unwrap();
        assert!(files.clone().all(&s.db).await.unwrap().is_empty());
        s.db.execute_unprepared("CREATE TRIGGER fail_reply BEFORE UPDATE ON ai_chat_messages WHEN NEW.role = 'assistant' BEGIN SELECT RAISE(ABORT, 'rollback'); END").await.unwrap();
        assert!(
            attach_reply_files(&s, &row, &owner, &prepared)
                .await
                .is_err()
        );
        assert!(files.clone().all(&s.db).await.unwrap().is_empty());
        assert!(wakes.recv().now_or_never().is_none());
        s.db.execute_unprepared("DROP TRIGGER fail_reply")
            .await
            .unwrap();
        attach_reply_files(&s, &row, &owner, &prepared)
            .await
            .unwrap();
        let visible = files.all(&s.db).await.unwrap();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].asset_id, visible[1].asset_id);
        let reply = chat::Entity::find()
            .filter(chat::Column::ConversationId.eq(id))
            .filter(chat::Column::TurnId.eq(row.id))
            .filter(chat::Column::Role.eq("assistant"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let published: Vec<Attachment> = serde_json::from_str(&reply.attachments).unwrap();
        assert_eq!(published.len(), 2);
        assert_ne!(published[0].file_id, published[1].file_id);
        for (attachment, report) in published.iter().zip(&reports) {
            assert_eq!(attachment.name, report.name);
            assert!(
                visible
                    .iter()
                    .any(|file| attachment.file_id == Some(file.id.into()))
            );
        }
        assert_eq!(
            conversations::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .version,
            version + 1
        );
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::State)));
        append(
            &s,
            &row,
            &owner,
            Event::Approval {
                request_id: "question".into(),
                tool: "ferry_ask_user".into(),
                input: json!({}),
                parent_item_id: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::State)));
        finish(&s, &row, &owner, Some(Outcome::Cancelled), "", true)
            .await
            .unwrap();
        assert_eq!(wakes.recv().now_or_never(), Some(Some(WakeKind::State)));
        assert!(wakes.recv().now_or_never().is_none());
    }
}

#[cfg(test)]
mod conversation_action_tests {
    #[test]
    fn only_the_conversation_endpoint_is_intercepted() {
        assert!(super::conversation_action(
            "/conversations/42/reminders",
            "reminders"
        ));
        assert!(super::conversation_action(
            "/conversations/42/action-cards",
            "action-cards"
        ));
        for path in [
            "/alerts/42/reminders",
            "/conversations/42/turns/1/reminders",
            "/conversations//reminders",
            "/conversations/42/reminders/1",
            "/conversations/x/reminders",
        ] {
            assert!(!super::conversation_action(path, "reminders"), "{path}");
        }
    }
}
