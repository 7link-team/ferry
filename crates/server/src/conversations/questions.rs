//! Durable user questions. Answering is a human action, never an Agent grant.
use super::*;
use ferry_protocol::agent::{NativeQuestions, QuestionAnswer};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionItem {
    id: String,
    label: String,
    #[serde(default)]
    description: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    title: String,
    question: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    options: Vec<OptionItem>,
    #[serde(default)]
    recommended_option_id: Option<String>,
}
impl Question {
    fn validate(&self) -> Result<()> {
        let bounded = |value: &str, max: usize| {
            !value.trim().is_empty() && !value.contains('\0') && value.chars().count() <= max
        };
        if !bounded(&self.title, 120)
            || !bounded(&self.question, 2048)
            || self.reason.len() > 4096
            || self.options.len() > 6
            || serde_json::to_vec(self).map_err(|_| invalid())?.len() > 24 * 1024
        {
            return Err(bad("conversations.questionInvalid"));
        }
        let mut ids = std::collections::HashSet::new();
        for option in &self.options {
            if !bounded(&option.id, 64)
                || !bounded(&option.label, 160)
                || option.description.len() > 2048
                || !ids.insert(&option.id)
            {
                return Err(bad("conversations.questionInvalid"));
            }
        }
        if self
            .recommended_option_id
            .as_ref()
            .is_some_and(|id| !ids.contains(id))
        {
            return Err(bad("conversations.questionInvalid"));
        }
        Ok(())
    }
}

#[test]
fn question_filter_ignores_ended_but_not_pause() {
    let mut item = json!({"tool":"ferry_ask_user","ended_undecided":true,"input":{"title":"a","question":"b"}});
    assert!(answerable(&item));
    for state in ["paused", "answered", "abandoned"] {
        item["resolved"] = json!(state);
        assert!(!answerable(&item));
    }
}
pub(super) fn answerable(item: &Value) -> bool {
    item["tool"] == "ferry_ask_user"
        && item["resolved"].is_null()
        && item["response"].is_null()
        && (native(item)
            || serde_json::from_value::<Question>(item["input"].clone())
                .is_ok_and(|q| q.validate().is_ok()))
}

pub(super) fn native(item: &Value) -> bool {
    item["tool"] == "ferry_ask_user" && item["input"]["questions"].is_array()
}

pub(super) fn lease_matches(item: &Value, lease: &str) -> bool {
    !lease.is_empty() && item["question_lease"] == crate::hosts::runner::fingerprint(lease)
}

pub(super) fn pending(turn: &turns::Model) -> bool {
    has_pending(turn, false)
}

pub(super) fn blocks_platform_calls(turn: &turns::Model) -> bool {
    has_pending(turn, true)
}

fn has_pending(turn: &turns::Model, allow_claimed: bool) -> bool {
    serde_json::from_str::<Value>(&turn.decisions)
        .ok()
        .as_ref()
        .and_then(Value::as_object)
        .is_some_and(|items| {
            items.values().any(|item| {
                item["tool"] == "ferry_ask_user"
                    && !item["resolved"].is_string()
                    && !(allow_claimed && native(item) && item["dispatching"] == true)
            })
        })
}

pub(super) fn awaiting_worker_answer(turn: &turns::Model) -> bool {
    pending(turn)
        || serde_json::from_str::<HashMap<String, Value>>(&turn.decisions).is_ok_and(|items| {
            items
                .values()
                .any(|item| item["tool"] == "ferry_ask_user" && item["resolved"] == "paused")
        })
}

pub(super) async fn record(
    s: &AppState,
    row: &turns::Model,
    owner: &str,
    request: &str,
    arguments: Value,
) -> Result<Value> {
    let question: Question =
        serde_json::from_value(arguments).map_err(|_| bad("conversations.questionInvalid"))?;
    question.validate()?;
    run::append(
        s,
        row,
        owner,
        ferry_protocol::agent::Event::Approval {
            parent_item_id: None,
            request_id: request.into(),
            tool: "ferry_ask_user".into(),
            input: serde_json::to_value(question).map_err(|_| invalid())?,
        },
    )
    .await?;
    Ok(
        json!({"status":200,"ok":true,"data":{"state":"awaiting_user","request_id":request,
        "instruction":"The question is saved in this conversation. End this turn and wait for the user's reply. Do not perform further operations or ask again. The user can choose a suggestion, enter arbitrary text, pause, or abandon. An answer continues in this same conversation; it does not approve a platform write."}}),
    )
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    request_id: String,
    action: String,
    #[serde(default)]
    answer: String,
    #[serde(default)]
    option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answers: Option<Vec<QuestionAnswer>>,
}

/// The client ID of the message an answer sends. It depends on nothing else, so the message can be
/// found again when the server stopped before it recorded the receipt.
pub(super) fn follow_up_id(person: Id, turn: Id, request: &str, response: &Value) -> String {
    format!(
        "question-{}",
        crate::hosts::runner::fingerprint(&format!("{person}:{turn}:{request}:{response}"))
    )
}

/// Human-only response to a saved Agent question: continue with arbitrary text
/// and/or a suggested option, pause, or abandon. Agents cannot answer themselves.
pub(super) async fn answer(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, turn)): Path<(String, Id, Id)>,
    Json(body): Json<Answer>,
) -> Result<Json<Value>> {
    scope.require("conversations.run")?;
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    if !["continue", "pause", "abandon"].contains(&body.action.as_str())
        || body.answer.len() > 4096
        || body.answer.contains('\0')
    {
        return Err(bad("conversations.questionInvalid"));
    }
    let resources = if body.action == "continue" && body.answers.is_none() {
        Some(crate::accounts::resource_policy::load(&s.db).await?)
    } else {
        None
    };
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let c = find(&tx, &scope, id).await?;
    let mut row = find_turn(&tx, &c, turn).await?;
    if row.owner_id != i64::from(scope.user.id) {
        return Err(ApiError::missing());
    }
    let managed = Box::pin(admission::managed(&tx, c.id)).await?;
    if managed {
        Box::pin(admission::sender(&tx, c.workspace_id, c.id, row.owner_id)).await?;
    }
    let mut decisions: Value = serde_json::from_str(&row.decisions).map_err(|_| invalid())?;
    let item = decisions
        .get_mut(&body.request_id)
        .filter(|item| item["tool"] == "ferry_ask_user")
        .ok_or_else(ApiError::missing)?;
    if native(item) {
        if row.state != "running"
            || !lease_matches(item, &row.lease_owner)
            || row.expires_at <= db::now()
            || item["resolved"] == "abandoned"
        {
            return Err(error(StatusCode::CONFLICT, "conversations.leaseLost"));
        }
        let response = serde_json::to_value(&body).map_err(|_| invalid())?;
        if item["response"] == response {
            let state = item["resolved"].as_str().unwrap_or("dispatching");
            return Ok(Json(json!({"ok":true,"state":state})));
        }
        if !item["response"].is_null() || !item["resolved"].is_null() {
            return Err(error(
                StatusCode::CONFLICT,
                "conversations.questionAnswered",
            ));
        }
        let question: NativeQuestions =
            serde_json::from_value(item["input"].clone()).map_err(|_| invalid())?;
        let continuing = body.action == "continue";
        if !body.answer.is_empty()
            || body.option_id.is_some()
            || (continuing
                && !body
                    .answers
                    .as_ref()
                    .is_some_and(|answers| question.valid_answers(answers)))
            || (!continuing && body.answers.is_some())
        {
            return Err(bad("conversations.questionInvalid"));
        }
        if continuing {
            Box::pin(admission::dispatch(&tx, &row)).await?;
            let execution = groups::execution(&tx, &row, c.clone()).await?;
            usable(&tx, &scope, execution.agent_id.into()).await?;
            super::queue::lift_stopped(&tx, c.id).await?;
        } else {
            if body.action == "abandon" {
                super::queue::pause(&tx, c.id, false).await?;
            }
            item["resolved"] = json!(if body.action == "pause" {
                "paused"
            } else {
                "abandoned"
            });
            row.state = "stopping".into();
        }
        item["response"] = response;
        item["decided_by"] = json!(scope.user.id);
        let state = item["resolved"]
            .as_str()
            .unwrap_or("dispatching")
            .to_owned();
        row.decisions = decisions.to_string();
        let generation = row.version;
        let lease = row.lease_owner.clone();
        if !managed {
            row.version += 1;
        }
        row.updated_at = db::now();
        run::save_turn(&tx, row, managed, &lease, generation).await?;
        crate::hosts::activity_in(&s, &tx, &scope, "decision", "conversations", &id,
            json!({"kind":"question","turn_id":turn,"request_id":body.request_id,"action":body.action})).await?;
        tx.commit().await?;
        s.wake_conversation(id.into(), WakeKind::State).await;
        return Ok(Json(json!({"ok":true,"state":state})));
    }
    if body.answers.is_some() {
        return Err(bad("conversations.questionInvalid"));
    }
    // A question can be abandoned even when its interrupted member can no longer execute.
    let execution = if managed && body.action != "continue" {
        c.clone()
    } else {
        groups::execution(&tx, &row, c.clone()).await?
    };
    // The room Agent that asked: several members may each have added the same Agent.
    let asker = crate::entities::ai_chat_turns::Entity::find_by_id(row.id)
        .one(&tx)
        .await?
        .map(|link| Id::from(link.chat_agent_id));
    let question: Question =
        serde_json::from_value(item["input"].clone()).map_err(|_| invalid())?;
    let option = body
        .option_id
        .as_ref()
        .map(|id| {
            question
                .options
                .iter()
                .find(|option| &option.id == id)
                .ok_or_else(|| bad("conversations.questionInvalid"))
        })
        .transpose()?;
    if body.action == "continue" && body.answer.trim().is_empty() && option.is_none() {
        return Err(bad("conversations.questionInvalid"));
    }
    let response = serde_json::to_value(&body).map_err(|_| invalid())?;
    if let Some(previous) = item.get("response").filter(|value| !value.is_null()) {
        if previous == &response {
            if let Some(receipt) = item.get("receipt") {
                return Ok(Json(receipt.clone()));
            }
            if body.action != "continue" {
                return Ok(Json(json!({"ok":true,"state":item["resolved"]})));
            }
        } else if item["resolved"] != "paused" {
            return Err(error(
                StatusCode::CONFLICT,
                "conversations.questionAnswered",
            ));
        }
    }
    if body.action == "continue" && active(&row.state) {
        return Err(error(StatusCode::CONFLICT, "conversations.questionPending"));
    }
    let origin = if body.action == "continue" {
        let tree = Box::pin(admission::dispatch(&tx, &row)).await?;
        usable(&tx, &scope, execution.agent_id.into()).await?;
        tree.map(|t| (row.id, t.id))
    } else {
        None
    };
    let selected = option
        .map(|option| option.label.clone())
        .unwrap_or_default();
    let text = match (selected.is_empty(), body.answer.trim().is_empty()) {
        (false, false) => format!("{selected}\n{}", body.answer.trim()),
        (false, true) => selected,
        _ => body.answer.trim().to_owned(),
    };
    let prompt = format!("{}\n\n{text}", question.question);
    let client_id = follow_up_id(scope.user.id, turn, &body.request_id, &response);
    item["response"] = response;
    item["decided_by"] = json!(scope.user.id);
    let mut receipt = None;
    if body.action == "continue"
        && let Some(grant) = super::relay::delegation(&tx, row.id).await?
    {
        let delegated =
            super::relay::continue_worker_question(&s, &tx, &c, &row, grant, &prompt).await?;
        item["receipt"] = delegated.clone();
        receipt = Some(delegated);
    }
    if body.action != "continue" {
        item["resolved"] = json!(if body.action == "pause" {
            "paused"
        } else {
            "abandoned"
        });
        if active(&row.state) {
            row.state = if row.state == "queued" {
                "cancelled"
            } else {
                "stopping"
            }
            .into();
        }
        if body.action == "abandon" {
            super::queue::pause(&tx, c.id, false).await?;
        }
    } else {
        // The decision and its continuation share the workspace lock. Send
        // admission can see the answered decision, and a refusal rolls it back.
        item["resolved"] = json!("answered");
        item.as_object_mut()
            .ok_or_else(invalid)?
            .remove("continuing");
        super::queue::lift_stopped(&tx, c.id).await?;
    }
    if managed {
        if row.state == "stopping" {
            Box::pin(run::flush_revoked(&s, &tx, &mut row)).await?;
            row.expires_at = 0;
        }
        Box::pin(worktrees::bump(&tx, c.id)).await?;
    }
    row.decisions = decisions.to_string();
    row.version += 1;
    row.updated_at = db::now();
    row.clone()
        .into_active_model()
        .reset_all()
        .update(&tx)
        .await?;
    crate::hosts::activity_in(&s,&tx,&scope,"decision","conversations",&id,
        if managed {json!({"turn_id":turn,"action":body.action})} else {json!({"kind":"question","turn_id":turn,"request_id":body.request_id,"action":body.action,"answer":body.answer,"option_id":body.option_id})}).await?;
    if body.action == "continue" && receipt.is_none() {
        let resources = resources.as_ref().ok_or_else(invalid)?;
        check_message(&prompt, &client_id, &[])?;
        check_message_resources(&prompt, &[], resources)?;
        let sent = if groups::is_group(&tx, id).await? {
            let mut message = json!({"prompt":prompt,"client_id":client_id});
            match asker {
                Some(asker) => message["agents"] = json!([asker]),
                // A turn from before conversion has no room Agent link.
                None => message["targets"] = json!([Id::from(execution.agent_id)]),
            }
            let message = serde_json::from_value(message).map_err(|_| invalid())?;
            Box::pin(groups::send_in(&s, &tx, &scope, id, message, origin)).await?
        } else {
            Box::pin(send_in(
                &s,
                &tx,
                &scope,
                id,
                Send {
                    draft_version: None,
                    prompt,
                    client_id,
                    attachments: vec![],
                    reply_to: None,
                },
                resources,
            ))
            .await?
        };
        let response = json!({"id":sent.message});
        decisions[&body.request_id]["receipt"] = response.clone();
        let mut update = row.into_active_model();
        update.decisions = sea_orm::Set(decisions.to_string());
        update.update(&tx).await?;
        receipt = Some(response);
    }
    tx.commit().await?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    Ok(Json(receipt.unwrap_or_else(
        || json!({"ok":true,"state":if body.action=="pause" {"paused"} else {"abandoned"}}),
    )))
}
