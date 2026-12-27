//! A CLI's own session on a fixed host, continued as a Ferry conversation.
//! Listing and importing only read the host: its files are never changed.
use super::*;
use crate::entities::{ai_chat_messages as chat, hosts};
use ferry_protocol::agent::{Binding, NativeTranscript, Runtime as Cli};
use sea_orm::DatabaseTransaction;

/// Sessions offered at once, newest first.
const LISTED: u32 = 50;

/// The fixed host and CLI an Agent's sessions are imported from.
struct Source {
    cli: Cli,
    installation: Option<(String, bool)>,
    host: hosts::Model,
}

/// Only a fixed-host Claude or Codex model on its own login keeps its
/// sessions where they were made, so only those can be continued.
async fn source(s: &AppState, scope: &Scope, agent: &ai_agents::Model) -> Result<Source> {
    scope.require("hosts.update")?;
    let needs_fixed = || error(StatusCode::CONFLICT, "conversations.importNeedsFixedHost");
    let resolved = crate::agents::resolve_model(&s.db, agent).await?;
    let config = Configuration::from_agent(&resolved)?;
    let cli = match config.runtime {
        Runtime::Cli(cli @ (Cli::Claude | Cli::Codex)) => cli,
        _ => return Err(needs_fixed()),
    };
    let fixed = crate::models::fixed_host(&s.db, scope.workspace_id, agent)
        .await?
        .ok_or_else(needs_fixed)?;
    if fixed.custom_api {
        return Err(error(
            StatusCode::CONFLICT,
            "conversations.importNeedsOwnLogin",
        ));
    }
    let host = hosts::Entity::find_by_id(fixed.host)
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    let installation = Box::pin(admission::native_host(s, &host)).await?;
    Ok(Source {
        cli,
        host,
        installation,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    agent_id: Id,
}

/// The Agent's fixed host's CLI sessions, newest first; those this user
/// already continues here name their conversation.
pub(super) async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>> {
    scope.require("conversations.create")?;
    let agent = available(&s.db, &scope, query.agent_id).await?;
    let source = source(&s, &scope, &agent).await?;
    let channel =
        crate::hosts::runner::native_channel(&s, &source.host, source.installation.as_ref())
            .await?;
    let records = channel.native_sessions(source.cli, LISTED).await?;
    if Box::pin(admission::native_host(&s, &source.host)).await? != source.installation {
        return Err(conflict());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    admission::native_origin(
        &tx,
        &source.host,
        source
            .installation
            .as_ref()
            .map(|(id, recycle)| (id.as_str(), *recycle)),
    )
    .await?;
    let fresh = Scope::for_actor_in(&tx, scope.workspace_id, scope.user.id).await?;
    fresh.require("conversations.create")?;
    fresh.require("hosts.update")?;
    if available(&tx, &fresh, query.agent_id).await?.revision_id != agent.revision_id {
        return Err(conflict());
    }
    let current = hosts::Entity::find_by_id(source.host.id)
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&tx)
        .await?
        .ok_or_else(conflict)?;
    if current.runner_key_hash != source.host.runner_key_hash
        || crate::models::fixed_host(&tx, scope.workspace_id, &agent)
            .await?
            .is_none_or(|fixed| fixed.custom_api || fixed.host != current.id)
    {
        return Err(conflict());
    }
    let claimed =
        admission::claimed_terminal_ids(&tx, records.iter().map(|r| r.id.as_str())).await?;
    let mut sessions = vec![];
    for record in records {
        if uuid::Uuid::parse_str(&record.id).is_ok_and(|id| claimed.contains(&id)) {
            continue;
        }
        if !Box::pin(admission::protected_worktree_native(
            &tx,
            &source.host,
            &record.id,
            &record.cwd,
        ))
        .await?
        {
            sessions.push(record);
        }
    }
    let ids: Vec<String> = sessions.iter().map(|session| session.id.clone()).collect();
    let continued: HashMap<String, i64> = conversations::Entity::find()
        .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(conversations::Column::OwnerId.eq(scope.user.id))
        .filter(conversations::Column::NativeSessionId.is_in(ids))
        .all(&tx)
        .await?
        .into_iter()
        .map(|c| (c.native_session_id, c.id))
        .collect();
    let items: Vec<Value> = sessions
        .iter()
        .map(|session| {
            json!({
                "id": session.id,
                "title": session.title,
                "cwd": session.cwd,
                "updated_at": session.updated_at,
                "conversation_id": continued.get(&session.id).map(|id| Id::from(*id)),
            })
        })
        .collect();
    Ok(Json(json!({
        "items": items,
        "total": items.len(),
        "page": 1,
        "page_size": LISTED,
        "host": {"id": Id::from(source.host.id), "name": source.host.name},
    })))
}

/// What creating an imported conversation needs, read before its transaction.
pub(super) struct Imported {
    pub transcript: NativeTranscript,
    pub binding: Binding,
    pub host: hosts::Model,
    installation: Option<(String, bool)>,
}

/// Reads the session and binds its directory on the fixed host, so the first
/// message resumes it there instead of starting a new one.
pub(super) async fn prepare(
    s: &AppState,
    scope: &Scope,
    agent: &ai_agents::Model,
    config: &mut Configuration,
    session_id: &str,
) -> Result<Imported> {
    let source = source(s, scope, agent).await?;
    let channel =
        crate::hosts::runner::native_channel(s, &source.host, source.installation.as_ref()).await?;
    if Box::pin(admission::protected_native(
        &s.db,
        &source.host,
        session_id,
        "",
    ))
    .await?
    {
        return Err(ApiError::missing());
    }
    let transcript = channel.native_transcript(source.cli, session_id).await?;
    if Box::pin(admission::native_host(s, &source.host)).await? != source.installation {
        return Err(conflict());
    }
    if transcript.session.id != session_id {
        return Err(invalid());
    }
    let cwd = transcript.session.cwd.clone();
    if Box::pin(admission::protected_native(
        &s.db,
        &source.host,
        session_id,
        &cwd,
    ))
    .await?
    {
        return Err(ApiError::missing());
    }
    crate::hosts::channel::check_path(&cwd)?;
    let probe = channel.agent_probe(source.cli, &cwd, None).await?;
    let cli = crate::agent_hosts::cli_name(source.cli);
    let binding =
        crate::agent_hosts::check(probe, &cli, |login| config.authentication_usable(login))
            .map_err(|reason| {
                ApiError::localized(
                    StatusCode::CONFLICT,
                    Message::new("models.hostReason")
                        .with("host", source.host.name.clone())
                        .with_message("reason", reason),
                )
            })?;
    config.host_id = source.host.id.into();
    config.requested_host = Id::from(0);
    config.cwd = binding.canonical_directory.clone();
    config.runner_key_hash = source.host.runner_key_hash.clone();
    config.pinned_directory = Some(true);
    Ok(Imported {
        transcript,
        binding,
        host: source.host,
        installation: source.installation,
    })
}

/// The session's messages as read-only history, then a line saying where the
/// conversation continues. They belong to no turn, so they are never replayed.
pub(super) async fn history(
    s: &AppState,
    tx: &DatabaseTransaction,
    scope: &Scope,
    c: &conversations::Model,
    imported: &Imported,
    agent_name: &str,
) -> Result<()> {
    let fresh = Scope::for_actor_in(tx, scope.workspace_id, scope.user.id).await?;
    fresh.require("conversations.create")?;
    fresh.require("hosts.update")?;
    let agent = available(tx, &fresh, c.agent_id.into()).await?;
    let fixed = crate::models::fixed_host(tx, scope.workspace_id, &agent)
        .await?
        .ok_or_else(conflict)?;
    let host = hosts::Entity::find_by_id(fixed.host)
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .one(tx)
        .await?
        .ok_or_else(conflict)?;
    admission::native_origin(
        tx,
        &host,
        imported
            .installation
            .as_ref()
            .map(|(id, recycle)| (id.as_str(), *recycle)),
    )
    .await?;
    let session = &imported.transcript.session;
    if fixed.custom_api
        || host.id != imported.host.id
        || host.runner_key_hash != imported.host.runner_key_hash
        || session.id != c.native_session_id
        || Box::pin(admission::protected_native(
            tx,
            &host,
            &session.id,
            &session.cwd,
        ))
        .await?
        || Box::pin(admission::protected_native(
            tx,
            &host,
            &session.id,
            &imported.binding.canonical_directory,
        ))
        .await?
    {
        return Err(conflict());
    }
    let user_name = crate::entities::users::Entity::find_by_id(i64::from(scope.user.id))
        .one(tx)
        .await?
        .map(|u| u.name)
        .unwrap_or_default();
    let now = db::now();
    for message in &imported.transcript.messages {
        let id = s.next_id()?;
        let assistant = message.role == "assistant";
        chat::Entity::insert(
            chat::Model {
                id: id.into(),
                workspace_id: c.workspace_id,
                conversation_id: c.id,
                owner_id: c.owner_id,
                created_at: if message.at > 0 {
                    message.at.min(now)
                } else {
                    now
                },
                client_id: format!("import-{id}"),
                prompt: message.text.clone(),
                attachments: "[]".into(),
                targets: "[]".into(),
                role: if assistant { "assistant" } else { "user" }.into(),
                agent_id: if assistant { c.agent_id } else { 0 },
                turn_id: None,
                reply_to: None,
                sender_name: if assistant { agent_name } else { &user_name }.to_owned(),
                text_items: assistant
                    .then(|| json!([{"id": "imported", "text": message.text}]).to_string()),
                version: 1,
                edited_at: None,
                retracted_at: None,
                mentions: "[]".into(),
            }
            .into_active_model(),
        )
        .exec(tx)
        .await?;
    }
    let key = if imported.transcript.truncated {
        "conversations.importedTruncated"
    } else {
        "conversations.imported"
    };
    placement::notice(
        s,
        tx,
        c.workspace_id,
        c.id,
        c.owner_id,
        c.agent_id,
        Message::new(key)
            .with("host", imported.host.name.clone())
            .with("count", imported.transcript.messages.len().to_string()),
    )
    .await?;
    Ok(())
}
