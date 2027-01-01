//! Workspace-scoped conversation worktrees. Git data stays on its Runner.
use super::*;
use crate::{
    entities::{
        ai_chat_agents as members, ai_chat_worktrees as trees,
        conversation_worktree_operations as ops, hosts,
    },
    hosts::runner,
};
use axum::extract::Query;
use ferry_protocol::{
    Session,
    worktree::{self, digest},
};
use sea_orm::DatabaseTransaction;
use std::time::Duration;
pub(super) mod membership;
mod worker;
pub(super) use worker::{attach, poll, recover_turn};
#[cfg(test)]
pub(crate) mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/conversations/worktrees/probe", post(probe))
        .route("/{workspace}/conversations/worktrees", post(create_tree))
        .route("/{workspace}/conversations/{id}/worktrees", get(list_trees))
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/operations/{op}",
            get(operation),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/diff",
            get(diff),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/orphan-evidence",
            get(orphan_evidence),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/retry",
            post(retry),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/commit",
            post(commit),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/index-preview",
            post(index_preview),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/index",
            post(index_update),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/recycle",
            post(recycle),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}/restore",
            post(restore),
        )
        .route(
            "/{workspace}/conversations/{id}/worktrees/{wt}",
            axum::routing::delete(remove_tree),
        )
}
pub(super) fn enabled() -> bool {
    std::env::var("CONVERSATION_WORKTREES").as_deref() == Ok("1")
}
fn unsupported() -> ApiError {
    error(StatusCode::CONFLICT, "conversationExecution.unsupported")
}
fn uuid(v: &str) -> bool {
    uuid::Uuid::parse_str(v).is_ok_and(|id| {
        id.get_version_num() == 4
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == v
    })
}
fn key() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn hex_id(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && hex_id(s)
}
fn valid_ref(s: &str) -> bool {
    s == "HEAD"
        || oid(s)
        || ((s.starts_with("refs/heads/") || s.starts_with("refs/remotes/"))
            && s.len() <= 255
            && !s.contains("..")
            && !s.contains("@{")
            && !s.ends_with('.')
            && !s
                .bytes()
                .any(|b| b <= 32 || b == 127 || b"~^:?*[\\".contains(&b))
            && s.split('/')
                .all(|p| !p.is_empty() && !p.starts_with('.') && !p.ends_with(".lock")))
}
fn message(s: &str) -> Result<&str> {
    let s = s.trim();
    if s.is_empty() || s.contains('\0') || s.chars().count() > 500 {
        return Err(invalid());
    }
    Ok(s)
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(conflict)
}
fn encode(v: &Value) -> Result<String> {
    let text = v.to_string();
    if !v.is_object() || text.len() > 32768 {
        return Err(invalid());
    }
    Ok(text)
}
fn decode(text: &str) -> Result<Value> {
    if text.len() > 32768 {
        return Err(conflict());
    }
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(conflict)
}
pub(super) fn source(t: &trees::Model) -> Result<Value> {
    decode(&t.source_json)
}
pub(super) fn binding(t: &trees::Model) -> Result<Value> {
    let b = t
        .binding_json
        .as_deref()
        .map(decode)
        .transpose()?
        .unwrap_or_default();
    if matches!(
        t.state.as_str(),
        "ready" | "recycling" | "recycled" | "restoring"
    ) {
        let bound: ferry_protocol::agent::Binding =
            serde_json::from_value(b["binding"].clone()).map_err(|_| conflict())?;
        let head = field(&b, "head_oid")?;
        if [
            &bound.canonical_directory,
            &bound.executable,
            &bound.execution_user,
            &bound.execution_identity,
        ]
        .iter()
        .any(|s| s.is_empty() || s.contains('\0'))
            || !oid(head)
            || head.len() != field(&source(t)?, "start_oid")?.len()
        {
            return Err(conflict());
        }
    }
    Ok(b)
}

pub(crate) async fn requires_recycle(db: &impl ConnectionTrait, wt: i64) -> Result<bool> {
    Ok(trees::Entity::find_by_id(wt)
        .filter(trees::Column::State.is_in(["recycling", "recycled", "restoring"]))
        .one(db)
        .await?
        .is_some()
        || ops::Entity::find()
            .filter(ops::Column::WorktreeId.eq(wt))
            .filter(ops::Column::Action.is_in(["recycle", "restore"]))
            .one(db)
            .await?
            .is_some())
}
fn id(text: &str) -> Result<Id> {
    let n = text.parse::<Id>().map_err(|_| invalid())?;
    if n.to_string() != text || i64::from(n) <= 0 {
        return Err(invalid());
    }
    Ok(n)
}
fn head() -> String {
    "HEAD".into()
}
#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
struct Probe {
    host_id: String,
    agent_ids: Vec<String>,
    cwd: String,
    #[serde(default = "head")]
    start_ref: String,
}
#[derive(Deserialize)]
struct ProbeSearch {
    ref_search: Option<String>,
}

pub(super) async fn runtime(
    db: &impl ConnectionTrait,
    scope: &Scope,
    a: &ai_agents::Model,
    host: i64,
) -> Result<ferry_protocol::agent::Runtime> {
    if (a.host_id != 0 && a.host_id != host)
        || crate::models::fixed_host(db, scope.workspace_id, a)
            .await?
            .is_some_and(|f| f.host != host)
    {
        return Err(conflict());
    }
    let profile = crate::entities::ai_model_profiles::Entity::find_by_id(a.model_profile_id)
        .filter(crate::entities::ai_model_profiles::Column::WorkspaceId.eq(scope.workspace_id))
        .one(db)
        .await?
        .ok_or_else(unsupported)?;
    if profile.kind != "cli" || profile.provider_id != 0 {
        return Err(unsupported());
    }
    let resolved = crate::agents::resolve_model(db, a).await?;
    Configuration::from_agent(&resolved)?
        .runtime
        .cli()
        .map_err(|_| unsupported())
}
async fn authorization(db: &impl ConnectionTrait, scope: &Scope) -> Result<Value> {
    use crate::entities::{users, workspace_members as memberships, workspace_roles as roles};
    let actor = users::Entity::find_by_id(scope.user.id)
        .filter(users::Column::Active.eq(1))
        .one(db)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    if actor.is_superadmin == 1 {
        return Ok(json!({"user_version":actor.version,"superadmin":true}));
    }
    let member = memberships::Entity::find()
        .filter(memberships::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(memberships::Column::UserId.eq(scope.user.id))
        .filter(memberships::Column::State.eq("active"))
        .one(db)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    let role = roles::Entity::find_by_id(member.role_id)
        .filter(roles::Column::WorkspaceId.eq(scope.workspace_id))
        .one(db)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    Ok(
        json!({"user_version":actor.version,"member":member.id,"member_version":member.version,"role":role.id,"role_version":role.version}),
    )
}
async fn settings(
    db: &impl ConnectionTrait,
    scope: &Scope,
    p: &Probe,
) -> Result<(hosts::Model, Value)> {
    scope.require("hosts.files")?;
    scope.require("hosts.update")?;
    let host = id(&p.host_id)?;
    if !(1..=8).contains(&p.agent_ids.len())
        || p.cwd.len() > 4096
        || p.cwd.contains('\0')
        || !valid_ref(&p.start_ref)
    {
        return Err(invalid());
    }
    crate::hosts::channel::check_path(&p.cwd)?;
    let h = hosts::Entity::find_by_id(host)
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(
            hosts::Column::Connection.is_in(crate::models::runner_connections().iter().copied()),
        )
        .one(db)
        .await?
        .ok_or_else(ApiError::missing)?;
    if h.runner_key_hash.is_empty() {
        return Err(unsupported());
    }
    guard_terminal_directory(db, host, &p.cwd).await?;
    let mut agents = serde_json::Map::new();
    for text in &p.agent_ids {
        let a = available(db, scope, id(text)?).await?;
        let cli = runtime(db, scope, &a, h.id).await?;
        let resolved = crate::agents::resolve_model(db, &a).await?;
        let model = crate::entities::ai_model_profiles::Entity::find_by_id(a.model_profile_id)
            .filter(crate::entities::ai_model_profiles::Column::WorkspaceId.eq(scope.workspace_id))
            .one(db)
            .await?
            .ok_or_else(conflict)?;
        if agents.insert(text.clone(),json!({"id":text,"revision":a.revision_id,"version":a.version,"runtime":cli,"model":resolved.model,"permission":resolved.permission,"profile":a.model_profile_id,"model_version":model.version,"model_revision":model.revision_id})).is_some(){return Err(invalid());}
    }
    let grant = authorization(db, scope).await?;
    let state = json!({"workspace":scope.workspace_id,"user":scope.user.id,"authorization":grant,"registration":h.runner_key_hash,"request":p,"agents":agents});
    Ok((h, state))
}
struct Preview {
    settings: Value,
    installation: String,
    repo: String,
    relative: String,
    oid: String,
    refs: Vec<worktree::Reference>,
    base_info: Option<worktree::BaseInfo>,
}
impl Preview {
    fn token(&self) -> String {
        digest(&json!([
            self.settings,
            self.installation,
            self.repo,
            self.relative,
            self.oid
        ]))
    }
}
fn reason(code: &str) -> &'static str {
    match code {
        "notRepo" => "notRepo",
        "bare" => "bare",
        "empty" => "empty",
        "missing" => "missing",
        "noGit" => "noGit",
        "unsafe" => "unsafe",
        "occupied" => "occupied",
        "cross_volume" => "cross_volume",
        "diverged" => "diverged",
        "protected" => "protected",
        "busy" => "busy",
        worktree::STALE_PREVIEW => worktree::STALE_PREVIEW,
        "login_required" => "login_required",
        "read_only" => "read_only",
        "host_offline" => "host_offline",
        "runner_upgrade" | "unsupported_runtime" | "unsupported" => "unsupported",
        "identity" | "binding_changed" => "identity",
        "worktree_not_ready" | "prepare" => "prepare",
        _ => "failed",
    }
}
async fn preview_tree(
    s: &AppState,
    scope: &Scope,
    p: &Probe,
) -> Result<std::result::Result<Preview, &'static str>> {
    preview_start(s, scope, p, None).await
}
fn valid_base_info(base: &worktree::BaseInfo) -> bool {
    base.default_ref
        .as_deref()
        .is_none_or(|name| name.starts_with("refs/remotes/") && valid_ref(name))
        && base
            .current_ref
            .as_deref()
            .is_none_or(|name| name.starts_with("refs/heads/") && valid_ref(name))
        && (base.behind_default.is_none() || base.default_ref.is_some())
}
async fn preview_start(
    s: &AppState,
    scope: &Scope,
    p: &Probe,
    ref_search: Option<String>,
) -> Result<std::result::Result<Preview, &'static str>> {
    let (host, state) = settings(&s.db, scope, p).await?;
    let installation = runner::worktree_installation(s, &host).await?;
    let runtimes = p
        .agent_ids
        .iter()
        .map(|a| {
            serde_json::from_value(state["agents"][a]["runtime"].clone()).map_err(|_| invalid())
        })
        .collect::<Result<Vec<_>>>()?;
    let request = worktree::Request::Probe {
        request_id: key(),
        installation_id: installation.clone(),
        workspace_id: scope.workspace_id.to_string(),
        host_id: p.host_id.clone(),
        source_cwd: p.cwd.clone(),
        runtimes,
        start_ref: p.start_ref.clone(),
        ref_search,
    };
    let answer = worker::exchange(s, &host, request, None).await?;
    if answer.status != "ok" {
        return Ok(Err(reason(answer.error_code.as_deref().unwrap_or(""))));
    }
    let repo = answer.repo_identity.ok_or_else(conflict)?;
    let relative = answer.relative_dir.ok_or_else(conflict)?;
    let oid_value = answer.head_oid.ok_or_else(conflict)?;
    let refs = answer.refs.ok_or_else(conflict)?;
    if repo.len() != 64
        || !hex_id(&repo)
        || !oid(&oid_value)
        || refs.len() > worktree::PROBE_REF_LIMIT
        || refs.iter().any(|r| !valid_ref(&r.name) || !oid(&r.oid))
        || answer
            .base_info
            .as_ref()
            .is_some_and(|base| !valid_base_info(base))
    {
        return Err(conflict());
    }
    Ok(Ok(Preview {
        settings: state,
        installation,
        repo,
        relative,
        oid: oid_value,
        refs,
        base_info: answer.base_info,
    }))
}
async fn probe(
    State(s): State<AppState>,
    scope: Scope,
    Query(search): Query<ProbeSearch>,
    Json(p): Json<Probe>,
) -> Result<Json<Value>> {
    scope.require("conversations.create")?;
    scope.require("hosts.files")?;
    scope.require("hosts.update")?;
    scope.require("ai-agents.read")?;
    scope.require("ai-agents.use")?;
    if !enabled() {
        return Ok(Json(json!({"supported":false,"reason":"unsupported"})));
    }
    let search = search.ref_search.unwrap_or_default();
    if !worktree::valid_ref_search(&search) {
        return Err(invalid());
    }
    let result = match preview_start(&s, &scope, &p, Some(search)).await {
        Ok(Ok(v)) => {
            let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
            let fresh = refresh(&tx, &scope).await?;
            fresh.require("conversations.create")?;
            if settings(&tx, &fresh, &p).await?.1 != v.settings {
                return Err(conflict());
            }
            let mut answer = json!({"supported":true,"relative_dir":v.relative,"head_oid":v.oid,"refs":v.refs,"probe_token":v.token()});
            if let Some(base_info) = v.base_info {
                answer["base_info"] = json!(base_info);
            }
            return Ok(Json(answer));
        }
        Ok(Err(reason)) => reason,
        Err(e) if e.0 == StatusCode::SERVICE_UNAVAILABLE => "host_offline",
        Err(e)
            if e.2
                .as_ref()
                .is_some_and(|m| m.key == "conversationExecution.unsupported") =>
        {
            "unsupported"
        }
        Err(e) => return Err(e),
    };
    Ok(Json(json!({"supported":false,"reason":result})))
}
async fn refresh(db: &impl ConnectionTrait, scope: &Scope) -> Result<Scope> {
    Scope::for_actor_in(db, scope.workspace_id, scope.user.id).await
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Start {
    probe_token: String,
    start_ref: String,
    start_oid: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct New {
    request_id: String,
    kind: String,
    title: String,
    host_id: String,
    cwd: String,
    agent_id: Option<String>,
    agent_ids: Option<Vec<String>>,
    member_ids: Option<Vec<String>>,
    approval_mode: Option<String>,
    agent_modes: Option<HashMap<String, String>>,
    worktree: Start,
}
pub(super) struct Batch {
    probe: Probe,
    preview: Preview,
    request: String,
    fingerprint: String,
}
async fn previous(
    db: &impl ConnectionTrait,
    scope: &Scope,
    request: &str,
    fingerprint: &str,
) -> Result<Option<ops::Model>> {
    if !uuid(request) {
        return Err(invalid());
    }
    let row = ops::Entity::find()
        .filter(ops::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(ops::Column::ActorId.eq(scope.user.id))
        .filter(ops::Column::RequestId.eq(request))
        .filter(ops::Column::BatchIndex.eq(0))
        .one(db)
        .await?;
    if row.as_ref().is_some_and(|r| r.fingerprint != fingerprint) {
        return Err(conflict());
    }
    Ok(row)
}
async fn create_tree(
    State(s): State<AppState>,
    scope: Scope,
    Json(b): Json<New>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("conversations.create")?;
    let ids = match b.kind.as_str() {
        "private" if b.agent_ids.is_none() && b.member_ids.is_none() && b.agent_modes.is_none() => {
            vec![b.agent_id.clone().ok_or_else(invalid)?]
        }
        "group" if b.agent_id.is_none() => b.agent_ids.clone().ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let p = Probe {
        host_id: b.host_id.clone(),
        agent_ids: ids,
        cwd: b.cwd.clone(),
        start_ref: b.worktree.start_ref.clone(),
    };
    if let Some(users) = &b.member_ids {
        for user in users {
            id(user)?;
        }
    }
    if let Some(modes) = &b.agent_modes {
        for agent in modes.keys() {
            id(agent)?;
        }
    }
    let mut body:Create=serde_json::from_value(json!({"kind":b.kind,"title":b.title.trim(),"host_id":b.host_id,"cwd":b.cwd,"agent_id":b.agent_id.as_deref().unwrap_or(""),"agent_ids":b.agent_ids.unwrap_or_default(),"member_ids":b.member_ids.unwrap_or_default(),"approval_mode":b.approval_mode,"agent_modes":b.agent_modes.unwrap_or_default()})).map_err(|_|invalid())?;
    for (a, mode) in &body.agent_modes {
        if !body.agent_ids.contains(a) {
            return Err(invalid());
        }
        approval::validate_mode(mode)?;
    }
    if let Some(mode) = &body.approval_mode {
        approval::validate_mode(mode)?;
    }
    let fingerprint = digest(&json!([
        scope.workspace_id,
        scope.user.id,
        "POST",
        "worktrees",
        p,
        body.kind,
        body.title,
        body.member_ids,
        body.approval_mode.as_deref().unwrap_or("request"),
        body.agent_ids
            .iter()
            .map(|agent| body
                .agent_modes
                .get(agent)
                .or(body.approval_mode.as_ref())
                .map_or("request", String::as_str))
            .collect::<Vec<_>>(),
        b.worktree
    ]));
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let fresh = refresh(&tx, &scope).await?;
    fresh.require("conversations.create")?;
    settings(&tx, &fresh, &p).await?;
    if body.approval_mode.is_some() || !body.agent_modes.is_empty() {
        fresh.require("conversations.update")?;
    }
    if let Some(old) = previous(&tx, &fresh, &b.request_id, &fingerprint).await? {
        return Ok((
            StatusCode::OK,
            Json(json!({"id":Id::from(old.conversation_id)})),
        ));
    }
    tx.commit().await?;
    if !enabled() {
        return Err(unsupported());
    }
    let preview = preview_tree(&s, &scope, &p)
        .await?
        .map_err(|_| conflict())?;
    if b.worktree.probe_token != preview.token() || b.worktree.start_oid != preview.oid {
        return Err(conflict());
    }
    body.title = body.title.trim().to_owned();
    create_conversation(
        s,
        scope,
        body,
        None,
        Some(Batch {
            probe: p,
            preview,
            request: b.request_id,
            fingerprint,
        }),
    )
    .await
}
impl Batch {
    pub(super) async fn check(
        &self,
        db: &impl ConnectionTrait,
        scope: &Scope,
        body: &Create,
    ) -> Result<Option<Id>> {
        let scope = refresh(db, scope).await?;
        scope.require("conversations.create")?;
        if body.approval_mode.is_some() || !body.agent_modes.is_empty() {
            scope.require("conversations.update")?;
        }
        if settings(db, &scope, &self.probe).await?.1 != self.preview.settings {
            return Err(conflict());
        }
        Ok(previous(db, &scope, &self.request, &self.fingerprint)
            .await?
            .map(|o| o.conversation_id.into()))
    }
    pub(super) async fn insert(
        &self,
        s: &AppState,
        tx: &DatabaseTransaction,
        scope: &Scope,
        room: Id,
        mut targets: Vec<(i64, i64)>,
    ) -> Result<()> {
        guard_terminal_directory(tx, id(&self.probe.host_id)?, &self.probe.cwd).await?;
        targets.sort();
        for (index, (member, agent)) in targets.into_iter().enumerate() {
            let id = i64::from(s.next_id()?);
            let branch = if member == 0 {
                format!("worktree/c{room}-w{id}")
            } else {
                format!("worktree/c{room}-a{member}-w{id}")
            };
            let src = json!({"cwd":self.probe.cwd,"relative_dir":self.preview.relative,"start_ref":self.probe.start_ref,"start_oid":self.preview.oid,"registration":self.preview.settings["registration"],"runtime":self.preview.settings["agents"][agent.to_string()]["runtime"],"removing":false,"turn_ids":[]});
            let now = db::now();
            let actor = i64::from(scope.user.id);
            let tree = trees::Model {
                id,
                workspace_id: scope.workspace_id.into(),
                conversation_id: room.into(),
                chat_agent_id: member,
                agent_id: agent,
                sponsor_id: actor,
                current_slot: Some(1),
                host_id: self.probe.host_id.parse().map_err(|_| invalid())?,
                installation_id: self.preview.installation.clone(),
                repo_identity: self.preview.repo.clone(),
                branch,
                source_json: encode(&src)?,
                binding_json: None,
                state: "pending".into(),
                version: 1,
                created_at: now,
                created_by: actor,
                updated_at: now,
                updated_by: actor,
            };
            trees::Entity::insert(tree.clone().into_active_model())
                .exec(tx)
                .await?;
            insert_op(
                s,
                tx,
                scope,
                &tree,
                &self.request,
                &self.fingerprint,
                index as i32,
                "create",
                json!({"digest":digest(&src)}),
            )
            .await?;
        }
        Ok(())
    }
}

async fn guard_terminal_directory(db: &impl ConnectionTrait, host: Id, cwd: &str) -> Result<()> {
    use crate::entities::terminal_conversations as t;
    let occupied = t::Entity::find()
        .filter(t::Column::HostId.eq(host))
        .filter(crate::terminal_conversations::store::protected())
        .all(db)
        .await?;
    if occupied.iter().any(|row| overlaps_directory(&row.cwd, cwd)) {
        return Err(conflict());
    }
    Ok(())
}

pub(super) fn overlaps_directory(left: &str, right: &str) -> bool {
    fn key(path: &str) -> String {
        let path = path.replace('\\', "/");
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        let key = path.trim_end_matches('/');
        if key.as_bytes().get(1) == Some(&b':') {
            key.to_lowercase()
        } else {
            key.to_owned()
        }
    }
    if left.is_empty() || right.is_empty() {
        return false;
    }
    let (left, right) = (key(left), key(right));
    left == right
        || left
            .strip_prefix(&right)
            .is_some_and(|tail| tail.starts_with('/'))
        || right
            .strip_prefix(&left)
            .is_some_and(|tail| tail.starts_with('/'))
}

#[cfg(test)]
#[test]
fn terminal_worktree_path_ancestors() {
    assert!(overlaps_directory(r"\\?\C:\Code\Repo", "c:/code/repo/sub"));
    assert!(overlaps_directory("/code/repo/sub", "/code/repo/"));
    assert!(!overlaps_directory("/code/repo", "/code/repo2"));
}

async fn insert_op(
    s: &AppState,
    tx: &DatabaseTransaction,
    scope: &Scope,
    t: &trees::Model,
    request: &str,
    fingerprint: &str,
    index: i32,
    action: &str,
    intent: Value,
) -> Result<ops::Model> {
    let now = db::now();
    let actor = i64::from(scope.user.id);
    if !worker::compatible(t, action) {
        return Err(conflict());
    }
    let op = ops::Model {
        operation_id: s.next_id()?.into(),
        workspace_id: t.workspace_id,
        conversation_id: t.conversation_id,
        actor_id: actor,
        request_id: request.into(),
        fingerprint: fingerprint.into(),
        active_slot: Some(1),
        state: "pending".into(),
        error_code: None,
        version: 1,
        lease_owner: None,
        lease_until: 0,
        worktree_id: t.id,
        batch_index: index,
        action: action.into(),
        intent_json: encode(&intent)?,
        result_json: None,
        created_at: now,
        created_by: actor,
        updated_at: now,
        updated_by: actor,
    };
    ops::Entity::insert(op.clone().into_active_model())
        .exec(tx)
        .await?;
    crate::hosts::activity_in(s,tx,scope,action,"conversations",&t.conversation_id.into(),json!({"worktree_id":Id::from(t.id),"operation_id":Id::from(op.operation_id),"recheck_only":intent["recheck_only"]})).await?;
    Ok(op)
}
async fn tree(db: &impl ConnectionTrait, scope: &Scope, room: Id, wt: Id) -> Result<trees::Model> {
    find(db, scope, room).await?;
    trees::Entity::find_by_id(wt)
        .filter(trees::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(trees::Column::ConversationId.eq(room))
        .one(db)
        .await?
        .ok_or_else(ApiError::missing)
}
fn summary(t: &trees::Model, op: &ops::Model) -> Result<Value> {
    if op.workspace_id != t.workspace_id
        || op.worktree_id != t.id
        || op.conversation_id != t.conversation_id
    {
        return Err(ApiError::missing());
    }
    let mut v = json!({"operation_id":Id::from(op.operation_id),"action":op.action,"state":op.state,"operation_version":op.version,"version":t.version});
    if op.action == "commit" {
        if let Some(kind) = index_kind(&decode(&op.intent_json)?) {
            v["index_kind"] = json!(kind);
        }
    }
    if op.action == "remove" {
        if let Some(flag) = decode(&op.intent_json)?.get("recheck_only") {
            v["recheck_only"] = json!(flag.as_bool().ok_or_else(conflict)?);
        }
    }
    if let Some(code) = &op.error_code {
        v["error_code"] = json!(reason(code));
    }
    if let Some(text) = &op.result_json {
        let result = decode(text)?;
        for key in ["head_oid", "commit_oid", "branch_kept", "index_outcome"] {
            if !result[key].is_null() {
                v[key] = result[key].clone();
            }
        }
    }
    Ok(v)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    page: Option<u64>,
    page_size: Option<u64>,
    refresh_head: Option<String>,
}
async fn list_trees(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room)): Path<(String, Id)>,
    Query(p): Query<Page>,
) -> Result<Json<Value>> {
    let page = p.page.unwrap_or(1);
    let size = p.page_size.unwrap_or(20).min(100);
    if page == 0 || size == 0 {
        return Err(invalid());
    }
    let offset = (page - 1)
        .checked_mul(size)
        .filter(|n| *n <= i64::MAX as u64)
        .ok_or_else(invalid)?;
    let wanted = p.refresh_head.as_deref().map(id).transpose()?;
    let query = trees::Entity::find()
        .filter(trees::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(trees::Column::ConversationId.eq(room));
    let paged = query
        .clone()
        .order_by_desc(trees::Column::Id)
        .offset(offset)
        .limit(size);
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    find(&tx, &scope, room).await?;
    let snapshots = paged.clone().all(&tx).await?;
    let target = if let Some(wt) = wanted {
        let t = snapshots
            .iter()
            .find(|t| t.id == i64::from(wt))
            .ok_or_else(ApiError::missing)?;
        manage(&tx, &scope, t, "head").await?;
        exclusive(&tx, t, "head").await?;
        if !enabled() {
            return Err(unsupported());
        }
        Some((t, admission::host(&tx, t).await?))
    } else {
        None
    };
    tx.commit().await?;
    // No network or Git under the workspace lock. Capability is only a hint,
    // checked again on every command and on the actual channel.
    let mut capable = HashMap::new();
    let mut evidence_capable = HashMap::new();
    if enabled() {
        for t in &snapshots {
            if t.state == "orphaned"
                && let Ok(h) = admission::host(&s.db, t).await
                && runner::worktree_evidence_capability(&s, &h, &t.installation_id)
                    .await
                    .is_ok_and(|supported| supported == Some(true))
            {
                evidence_capable.insert(t.id, t);
            }
            if capable.contains_key(&t.host_id) {
                continue;
            }
            if let Ok(h) = admission::host(&s.db, t).await
                && let Ok(install) = runner::recycle_installation(&s, &h).await
            {
                capable.insert(t.host_id, (h.runner_key_hash, install));
            }
        }
    }
    let refreshed = if let Some((t, h)) = target {
        let req = worker::request(t, "head", None, None)?;
        let answer = worker::exchange(&s, &h, req, None).await?;
        Some((t, h, answer))
    } else {
        None
    };
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    find(&tx, &scope, room).await?;
    let total = query.count(&tx).await?;
    let mut page_rows = paged.all(&tx).await?;
    if let Some((before, host, answer)) = refreshed {
        let now = page_rows
            .iter_mut()
            .find(|t| t.id == before.id)
            .ok_or_else(conflict)?;
        manage(&tx, &scope, now, "head").await?;
        exclusive(&tx, now, "head").await?;
        if *now != *before
            || admission::host(&tx, now).await?.runner_key_hash != host.runner_key_hash
        {
            return Err(conflict());
        }
        apply_head(&tx, now, &answer).await?;
        if now.state == "orphaned" {
            tx.commit().await?;
            return Err(conflict());
        }
    }
    let mut items = vec![];
    for t in page_rows {
        let mut item = json!({"id":Id::from(t.id),"chat_agent_id":Id::from(t.chat_agent_id),"current":t.current_slot==Some(1),"host_id":Id::from(t.host_id),"branch":t.branch,"state":t.state,"version":t.version});
        if source(&t)?["removing"] == true {
            item["removing"] = json!(true);
        }
        if evidence_capable.get(&t.id) == Some(&&t)
            && manage(&tx, &scope, &t, "orphan_evidence").await.is_ok()
            && admission::host(&tx, &t).await.is_ok()
        {
            item["orphan_evidence_supported"] = json!(true);
        }
        if let Some((reg, installation)) = capable.get(&t.host_id)
            && installation == &t.installation_id
            && manage(&tx, &scope, &t, "head").await.is_ok()
            && admission::host(&tx, &t)
                .await
                .is_ok_and(|h| &h.runner_key_hash == reg)
        {
            item["recycle_supported"] = json!(true);
        }
        if let Some(op) = ops::Entity::find()
            .filter(ops::Column::WorktreeId.eq(t.id))
            .order_by_desc(ops::Column::OperationId)
            .one(&tx)
            .await?
        {
            let v = summary(&t, &op)?;
            for k in ["branch_kept", "error_code"] {
                if !v[k].is_null() {
                    item[k] = v[k].clone();
                }
            }
            if t.state == "removed"
                && t.binding_json.is_none()
                && op.action == "remove"
                && op.state == "succeeded"
                && v["branch_kept"] == true
            {
                let verified = field(&v, "head_oid")?;
                if !oid(verified) {
                    return Err(conflict());
                }
                item["head_oid"] = json!(verified);
            }
            item["operation"] = v;
        }
        if let Some(head) = binding(&t)?["head_oid"].as_str() {
            item["head_oid"] = json!(head);
        }
        items.push(item);
    }
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":total,"page":page,"page_size":size}),
    ))
}
async fn operation(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, wt, op)): Path<(String, Id, Id, Id)>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let t = tree(&tx, &scope, room, wt).await?;
    let op = ops::Entity::find_by_id(op)
        .one(&tx)
        .await?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(summary(&t, &op)?))
}
async fn manage(
    db: &impl ConnectionTrait,
    scope: &Scope,
    t: &trees::Model,
    action: &str,
) -> Result<()> {
    let c = find(db, scope, t.conversation_id.into()).await?;
    scope.require("hosts.update")?;
    scope.require("hosts.files")?;
    let actor = i64::from(scope.user.id);
    if t.workspace_id != c.workspace_id
        || (t.chat_agent_id == 0 && (c.owner_id != t.sponsor_id || c.agent_id != t.agent_id))
    {
        return Err(ApiError::missing());
    }
    let management = matches!(
        action,
        "remove" | "restore" | "recycle" | "head" | "orphan_evidence"
    );
    if actor != t.sponsor_id {
        if !management
            || t.current_slot.is_some()
            || t.chat_agent_id == 0
            || actor != c.owner_id
            || !groups::is_group(db, c.id.into()).await?
        {
            return Err(ApiError::forbidden());
        }
        // Only loss of room access permits substitution. Losing Agent or
        // host permissions alone never transfers the sponsor's authority.
        if groups::member(db, &c, t.sponsor_id.into()).await? {
            if crate::platform_tools::current_agent().is_some() {
                return Err(ApiError::forbidden());
            }
            match Scope::for_actor_in(db, scope.workspace_id, t.sponsor_id.into()).await {
                Ok(sponsor) if sponsor.require("conversations.read").is_ok() => {
                    return Err(ApiError::forbidden());
                }
                Ok(_) => (),
                Err(e) if matches!(e.0, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) => (),
                Err(e) => return Err(e),
            }
        }
    }
    match action {
        "remove" | "head" | "recycle" | "restore" => scope.require("conversations.update")?,
        "create" | "commit" => {
            scope.require("conversations.run")?;
            let agent = usable(db, scope, t.agent_id.into()).await?;
            if action == "commit" {
                let (revision, config) = if t.chat_agent_id == 0 {
                    (c.revision_id, c.config)
                } else {
                    let a = members::Entity::find_by_id(t.chat_agent_id)
                        .filter(members::Column::ConversationId.eq(c.id))
                        .filter(members::Column::AddedBy.eq(t.sponsor_id))
                        .filter(members::Column::AgentId.eq(t.agent_id))
                        .one(db)
                        .await?
                        .ok_or_else(ApiError::missing)?;
                    (a.revision_id, a.config)
                };
                use crate::entities::definition_revisions as revisions;
                let original = revisions::Entity::find_by_id(revision)
                    .filter(revisions::Column::WorkspaceId.eq(t.workspace_id))
                    .filter(revisions::Column::SubjectKind.eq("agent"))
                    .filter(revisions::Column::SubjectId.eq(t.agent_id))
                    .one(db)
                    .await?
                    .ok_or_else(ApiError::forbidden)?;
                if agent.permission != "on_request"
                    || serde_json::from_str::<Configuration>(&config)
                        .map_err(|_| invalid())?
                        .permission
                        != ferry_protocol::agent::Permission::OnRequest
                    || serde_json::from_str::<Value>(&original.definition).map_err(|_| invalid())?["permission"]
                        != "on_request"
                {
                    return Err(ApiError::forbidden());
                }
            }
        }
        "diff" | "orphan_evidence" => (),
        _ => return Err(invalid()),
    }
    Ok(())
}
async fn exclusive(db: &impl ConnectionTrait, t: &trees::Model, action: &str) -> Result<()> {
    if source(t)?["removing"] != false || admission::live(db, t).await?.is_some() {
        return Err(conflict());
    }
    match (action, t.state.as_str()) {
        ("create", "failed") if t.current_slot == Some(1) => (),
        ("commit", "ready") if t.current_slot == Some(1) => {
            admission::sponsor(db, t).await?;
        }
        ("diff" | "recycle", "ready")
        | ("restore", "recycled")
        | ("head", "ready" | "recycled")
        | ("remove", "ready" | "failed" | "recycled") => (),
        _ => return Err(conflict()),
    }
    binding(t)?;
    admission::tree_idle(db, t, action == "create").await
}
pub(super) async fn touch(
    db: &impl ConnectionTrait,
    t: &mut trees::Model,
    actor: i64,
) -> Result<()> {
    t.version = t.version.checked_add(1).ok_or_else(conflict)?;
    t.updated_at = db::now();
    t.updated_by = actor;
    t.clone().into_active_model().reset_all().update(db).await?;
    bump(db, t.conversation_id).await
}
pub(super) async fn bump(db: &impl ConnectionTrait, room: i64) -> Result<()> {
    use sea_orm::sea_query::{Expr, ExprTrait};
    if conversations::Entity::update_many()
        .col_expr(
            conversations::Column::Version,
            Expr::col(conversations::Column::Version).add(1_i64),
        )
        .col_expr(conversations::Column::UpdatedAt, Expr::value(db::now()))
        .filter(conversations::Column::Id.eq(room))
        .exec(db)
        .await?
        .rows_affected
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}
type Target = (String, Id, Id);
#[derive(Deserialize)]
struct DiffQuery {
    /// Set to "result" for the merged change from the worktree's starting commit.
    view: Option<String>,
    #[serde(default)]
    status_fallback: bool,
}

/// @catalogue-checks manage
async fn diff(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, wt)): Path<Target>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<Value>> {
    match query.view.as_deref() {
        Some("result") => Ok(Json(json!(result_diff(&s, &scope, room, wt).await?))),
        None => {
            let view = DiffView::Layers {
                status_fallback: query.status_fallback,
            };
            let (tx, now, answer) = diff_exchange(&s, &scope, room, wt, view).await?;
            if answer.worktree_status.is_some() && !query.status_fallback {
                return Err(conflict());
            }
            let host = admission::host(&tx, &now).await?;
            let supports_index = answer.worktree_status.is_none()
                && runner::worktree_index_capability(&s, &host, &now.installation_id).await?
                    == Some(true)
                // Still holding the authorized workspace transaction. SQLite's
                // default pool has no spare connection for a separate lookup.
                && require_index_on(&s, &tx).await.is_ok();
            let Json(mut result) = apply_diff(tx, now, answer).await?;
            if supports_index {
                result["supports_index"] = json!(true);
            }
            Ok(Json(result))
        }
        Some(_) => Err(invalid()),
    }
}

pub(crate) async fn result_diff(
    s: &AppState,
    scope: &Scope,
    room: Id,
    wt: Id,
) -> Result<worktree::ResultDiff> {
    let (tx, now, answer) = diff_exchange(s, scope, room, wt, DiffView::Result).await?;
    apply_result_diff(tx, now, answer).await
}

/// Review access uses the same authority as the live diff, even for retired trees.
pub(crate) async fn review_tree(
    db: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
    conversation: Option<i64>,
) -> Result<trees::Model> {
    let t = trees::Entity::find_by_id(id)
        .filter(trees::Column::WorkspaceId.eq(scope.workspace_id))
        .one(db)
        .await?
        .filter(|t| conversation.is_none_or(|id| id == t.conversation_id))
        .ok_or_else(ApiError::missing)?;
    manage(db, scope, &t, "diff")
        .await
        .map_err(review_access_error)?;
    Ok(t)
}

fn review_access_error(e: ApiError) -> ApiError {
    if matches!(e.0, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
        ApiError::missing()
    } else {
        e
    }
}

pub(crate) fn review_ready(tree: &trees::Model) -> Result<()> {
    if tree.state != "ready" {
        return Err(error(StatusCode::CONFLICT, "resultReview.worktreeNotReady"));
    }
    Ok(())
}

pub(crate) async fn review_result_diff(
    s: &AppState,
    scope: &Scope,
    t: &trees::Model,
) -> Result<(trees::Model, worktree::ResultDiff)> {
    review_ready(t)?;
    let (tx, now, answer) = diff_exchange(
        s,
        scope,
        t.conversation_id.into(),
        t.id.into(),
        DiffView::Review,
    )
    .await
    .map_err(|e| {
        if e.0 == StatusCode::SERVICE_UNAVAILABLE {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "resultReview.worktreeHostOffline",
            )
        } else {
            review_access_error(e)
        }
    })?;
    apply_result_diff_with_tree(tx, now, answer).await
}

#[derive(Clone, Copy)]
enum DiffView {
    Layers { status_fallback: bool },
    Result,
    Review,
}

impl DiffView {
    async fn scope(self, db: &impl ConnectionTrait, prior: &Scope) -> Result<Scope> {
        let mut scope = refresh(db, prior).await?;
        if matches!(self, Self::Review) {
            scope
                .permissions
                .retain(|permission| prior.permissions.contains(permission));
        }
        Ok(scope)
    }

    async fn authorize(
        self,
        db: &impl ConnectionTrait,
        scope: &Scope,
        tree: &trees::Model,
    ) -> Result<()> {
        manage(db, scope, tree, "diff").await?;
        if matches!(self, Self::Review) {
            scope.require("conversations.run")?;
            review_ready(tree)?;
        }
        exclusive(db, tree, "diff").await
    }
}

async fn diff_exchange(
    s: &AppState,
    scope: &Scope,
    room: Id,
    wt: Id,
    view: DiffView,
) -> Result<(DatabaseTransaction, trees::Model, worktree::Response)> {
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let scope = view.scope(&tx, scope).await?;
    let t = tree(&tx, &scope, room, wt).await?;
    view.authorize(&tx, &scope, &t).await?;
    let h = admission::host(&tx, &t).await?;
    tx.commit().await?;
    let result_view = !matches!(view, DiffView::Layers { .. });
    if result_view
        && runner::worktree_result_diff_capability(s, &h, &t.installation_id).await? == Some(false)
    {
        return Err(runner::result_diff_upgrade());
    }
    let mut request = worker::request(&t, "diff", None, None)?;
    if let worktree::Request::Diff {
        result_view: request_result,
        status_fallback,
        ..
    } = &mut request
    {
        *request_result = result_view;
        *status_fallback = matches!(
            view,
            DiffView::Layers {
                status_fallback: true
            }
        );
    }
    let answer = match exchange_diff(s, &h, request).await {
        Err(error) if !matches!(view, DiffView::Review) => return Err(error),
        answer => answer,
    };
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    let scope = view.scope(&tx, &scope).await?;
    let now = tree(&tx, &scope, room, wt).await?;
    view.authorize(&tx, &scope, &now).await?;
    if now != t || admission::host(&tx, &now).await?.runner_key_hash != h.runner_key_hash {
        return Err(conflict());
    }
    Ok((tx, now, answer?))
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_DIFF_RESPONSE: worktree::Response;
}

async fn exchange_diff(
    s: &AppState,
    host: &hosts::Model,
    request: worktree::Request,
) -> Result<worktree::Response> {
    #[cfg(test)]
    if let Ok(answer) = TEST_DIFF_RESPONSE.try_with(Clone::clone) {
        assert!(matches!(
            request,
            worktree::Request::Diff {
                result_view: true,
                ..
            }
        ));
        return Ok(answer);
    }
    worker::exchange(s, host, request, None).await
}

async fn orphan_evidence(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, wt)): Path<Target>,
) -> Result<Json<Value>> {
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let t = tree(&tx, &scope, room, wt).await?;
    manage(&tx, &scope, &t, "orphan_evidence").await?;
    if t.state != "orphaned" || !enabled() {
        return Err(unsupported());
    }
    let h = admission::host(&tx, &t).await?;
    let src = source(&t)?;
    let recorded = binding(&t)?["head_oid"]
        .as_str()
        .filter(|v| oid(v))
        .map(str::to_owned);
    let request = worktree::Request::OrphanEvidence {
        request_id: key(),
        installation_id: t.installation_id.clone(),
        workspace_id: t.workspace_id.to_string(),
        host_id: t.host_id.to_string(),
        conversation_id: t.conversation_id.to_string(),
        chat_agent_id: t.chat_agent_id.to_string(),
        agent_id: t.agent_id.to_string(),
        runtime: serde_json::from_value(src["runtime"].clone()).map_err(|_| conflict())?,
        tree: worktree::Tree {
            worktree_id: t.id.to_string(),
            repo_identity: t.repo_identity.clone(),
            branch: t.branch.clone(),
            relative_dir: field(&src, "relative_dir")?.into(),
        },
        start_oid: field(&src, "start_oid")?.into(),
        recorded_head: recorded,
    };
    tx.commit().await?;

    let unavailable = json!({"branch":"unknown","place":"runner_unreachable"});
    let unknown = json!(worktree::OrphanEvidence {
        branch: worktree::OrphanBranch::Unknown,
        place: worktree::OrphanPlace::Unknown,
    });
    let result = match runner::worktree_evidence_capability(&s, &h, &t.installation_id).await? {
        None => unavailable,
        Some(false) => return Err(unsupported()),
        Some(true) => match tokio::time::timeout(
            Duration::from_secs(25),
            worker::exchange(&s, &h, request, None),
        )
        .await
        {
            Ok(Ok(answer)) => answer.orphan_evidence.map_or(unknown, |v| json!(v)),
            Err(_) => unavailable,
            Ok(Err(e)) if e.0 == StatusCode::SERVICE_UNAVAILABLE => unavailable,
            Ok(Err(_)) => {
                match runner::worktree_evidence_capability(&s, &h, &t.installation_id).await? {
                    None => unavailable,
                    Some(false) => return Err(unsupported()),
                    Some(true) => unknown,
                }
            }
        },
    };

    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let now = tree(&tx, &scope, room, wt).await?;
    manage(&tx, &scope, &now, "orphan_evidence").await?;
    if now != t || admission::host(&tx, &now).await?.runner_key_hash != h.runner_key_hash {
        return Err(conflict());
    }
    tx.commit().await?;
    Ok(Json(result))
}

async fn apply_head(
    tx: &DatabaseTransaction,
    t: &mut trees::Model,
    answer: &worktree::Response,
) -> Result<()> {
    if !matches!(t.state.as_str(), "ready" | "recycled") {
        return Err(conflict());
    }
    if answer.status != "ok" || answer.error_code.is_some() {
        if answer.error_code.as_deref() == Some("binding_changed") {
            t.state = "orphaned".into();
            touch(tx, t, 0).await?;
            return Ok(());
        }
        return Err(match answer.error_code.as_deref() {
            Some("diverged") => error(StatusCode::CONFLICT, "conversationExecution.diverged"),
            Some("busy") => error(StatusCode::CONFLICT, "conversationExecution.busy"),
            Some("unsafe") => error(StatusCode::CONFLICT, "conversationExecution.unsafe"),
            _ => conflict(),
        });
    }
    let mut b = binding(t)?;
    let old = field(&b, "head_oid")?;
    let head = answer
        .head_oid
        .as_deref()
        .filter(|head| oid(head) && head.len() == old.len())
        .ok_or_else(conflict)?;
    if old != head {
        b["head_oid"] = json!(head);
        t.binding_json = Some(encode(&b)?);
        touch(tx, t, 0).await?;
    }
    Ok(())
}
async fn apply_diff(
    tx: DatabaseTransaction,
    mut now: trees::Model,
    answer: worktree::Response,
) -> Result<Json<Value>> {
    apply_head(&tx, &mut now, &answer).await?;
    if now.state == "orphaned" {
        tx.commit().await?;
        return Err(conflict());
    }
    let head = answer.head_oid.ok_or_else(conflict)?;
    if let Some(status) = answer.worktree_status {
        tx.commit().await?;
        return Ok(Json(json!({"head_oid": head, "worktree_status": status})));
    }
    let files = answer.files.ok_or_else(conflict)?;
    if files.iter().any(|file| {
        !matches!(
            file.kind.as_str(),
            "cumulative" | "staged" | "unstaged" | "untracked"
        ) || ((file.binary || file.kind == "untracked") && file.patch.is_some())
    }) {
        return Err(conflict());
    }
    let mut result = json!({"head_oid":head,"index_token":answer.index_token.ok_or_else(conflict)?,"files":files,"truncated":answer.truncated.ok_or_else(conflict)?});
    if let Some(complete) = answer.staged_complete {
        result["staged_complete"] = json!(complete);
    }
    if files.len() > 200 || result.to_string().len() > 1048576 {
        return Err(conflict());
    }
    tx.commit().await?;
    Ok(Json(result))
}

async fn apply_result_diff(
    tx: DatabaseTransaction,
    now: trees::Model,
    answer: worktree::Response,
) -> Result<worktree::ResultDiff> {
    Ok(apply_result_diff_with_tree(tx, now, answer).await?.1)
}

async fn apply_result_diff_with_tree(
    tx: DatabaseTransaction,
    mut now: trees::Model,
    mut answer: worktree::Response,
) -> Result<(trees::Model, worktree::ResultDiff)> {
    if answer.error_code.as_deref() == Some(worktree::STALE_PREVIEW) {
        return Err(error(
            StatusCode::CONFLICT,
            "conversationExecution.staleResultDiff",
        ));
    }
    apply_head(&tx, &mut now, &answer).await?;
    if now.state == "orphaned" {
        tx.commit().await?;
        return Err(conflict());
    }
    let src = source(&now)?;
    let base = field(&src, "start_oid")?;
    let mut result = answer.result_diff.take().ok_or_else(conflict)?;
    if result.base_oid != base
        || !oid(&result.result_oid)
        || result.result_oid.len() != base.len()
        || result.files.len() > 200
        || serde_json::to_vec(&result).map_err(|_| conflict())?.len() > 1048576
    {
        return Err(conflict());
    }
    let secrets = tree_secrets(&now, &src, &binding(&now)?)?;
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    for file in &mut result.files {
        file.path = redact_text(&file.path, &secrets, Boundary::Public).0;
        if let Some(patch) = &mut file.patch {
            *patch = redact_text(patch, &secrets, Boundary::Public).0;
        }
    }
    if serde_json::to_vec(&result).map_err(|_| conflict())?.len() > 1048576 {
        return Err(conflict());
    }
    tx.commit().await?;
    Ok((now, result))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retry {
    request_id: String,
    version: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    request_id: String,
    version: i64,
    head_oid: String,
    index_token: String,
    message: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove {
    request_id: String,
    version: i64,
    confirm: bool,
    #[serde(default)]
    recheck_only: bool,
}
type Accepted = (StatusCode, Json<Value>);
async fn retry(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<Target>,
    Json(b): Json<Retry>,
) -> Result<Accepted> {
    submit(
        s,
        scope,
        path,
        b.request_id,
        b.version,
        "create",
        json!({}),
        None,
    )
    .await
}
async fn commit(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<Target>,
    Json(b): Json<Commit>,
) -> Result<Accepted> {
    if !oid(&b.head_oid) || b.index_token.is_empty() {
        return Err(invalid());
    }
    submit(
        s,
        scope,
        path,
        b.request_id,
        b.version,
        "commit",
        json!({"expected_head":b.head_oid,"index_token":b.index_token}),
        Some(message(&b.message)?.into()),
    )
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexSelection {
    version: i64,
    head_oid: String,
    index_token: String,
    kind: worktree::IndexKind,
    path: String,
}

impl IndexSelection {
    fn intent(self) -> Result<Value> {
        if self.version <= 0
            || !oid(&self.head_oid)
            || self.index_token.is_empty()
            || self.index_token.len() > 128
            || self.path.is_empty()
            || self.path.len() > 4096
            || self.path.contains('\0')
        {
            return Err(invalid());
        }
        Ok(json!({
            "index_v1": self.kind,
            "expected_head": self.head_oid,
            "index_token": self.index_token,
            "path": self.path,
        }))
    }
}

fn index_kind(intent: &Value) -> Option<worktree::IndexKind> {
    serde_json::from_value(intent.get("index_v1")?.clone()).ok()
}

/// Run after disabling new worktree writes and stopping the upgraded service.
pub(crate) async fn verify_index_drained(db: &impl ConnectionTrait) -> anyhow::Result<()> {
    let active = ops::Entity::find()
        .select_only()
        .column(ops::Column::IntentJson)
        .filter(ops::Column::Action.eq("commit"))
        .filter(ops::Column::ActiveSlot.eq(1_i16))
        .into_tuple::<String>()
        .all(db)
        .await?;
    for intent in active {
        let intent: Value = serde_json::from_str(&intent)?;
        anyhow::ensure!(
            intent.get("index_v1").is_none(),
            "an active conversation worktree index operation needs reconciliation before rollback"
        );
    }
    Ok(())
}

async fn require_index(s: &AppState) -> Result<()> {
    require_index_on(s, &s.db).await
}

async fn require_index_on(s: &AppState, db: &impl ConnectionTrait) -> Result<()> {
    if !enabled() || !crate::cluster::servers_advertise_on(s, db, "worktree_index_v1").await? {
        return Err(unsupported());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexUpdate {
    request_id: String,
    version: i64,
    head_oid: String,
    index_token: String,
    kind: worktree::IndexKind,
    path: String,
    path_token: String,
}

async fn index_preview(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, room, wt)): Path<Target>,
    Json(b): Json<IndexSelection>,
) -> Result<Json<Value>> {
    let version = b.version;
    let intent = b.intent()?;
    require_index(&s).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let t = tree(&tx, &scope, room, wt).await?;
    manage(&tx, &scope, &t, "commit").await?;
    exclusive(&tx, &t, "commit").await?;
    if t.version != version || intent["expected_head"] != binding(&t)?["head_oid"] {
        return Err(conflict());
    }
    let h = admission::host(&tx, &t).await?;
    tx.commit().await?;
    let req = worker::request(&t, "index_preview", None, Some(intent))?;
    let answer = worker::exchange(&s, &h, req, None).await?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let now = tree(&tx, &scope, room, wt).await?;
    manage(&tx, &scope, &now, "commit").await?;
    exclusive(&tx, &now, "commit").await?;
    if now != t || admission::host(&tx, &now).await?.runner_key_hash != h.runner_key_hash {
        return Err(conflict());
    }
    tx.commit().await?;
    if answer.status != "ok" {
        return Err(conflict());
    }
    Ok(Json(
        json!({"path_token": answer.path_token.ok_or_else(conflict)?}),
    ))
}

async fn index_update(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<Target>,
    Json(b): Json<IndexUpdate>,
) -> Result<Accepted> {
    if !hex_id(&b.path_token) || b.path_token.len() != 64 {
        return Err(invalid());
    }
    let mut intent = IndexSelection {
        version: b.version,
        head_oid: b.head_oid,
        index_token: b.index_token,
        kind: b.kind,
        path: b.path,
    }
    .intent()?;
    intent["path_token"] = json!(b.path_token);
    submit(
        s,
        scope,
        path,
        b.request_id,
        b.version,
        "commit",
        intent,
        None,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    request_id: String,
    version: i64,
    confirm: bool,
}

async fn recycle(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<Target>,
    Json(b): Json<Confirm>,
) -> Result<Accepted> {
    if !b.confirm {
        return Err(invalid());
    }
    submit(
        s,
        scope,
        path,
        b.request_id,
        b.version,
        "recycle",
        json!({}),
        None,
    )
    .await
}
async fn restore(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<Target>,
    Json(b): Json<Confirm>,
) -> Result<Accepted> {
    if !b.confirm {
        return Err(invalid());
    }
    submit(
        s,
        scope,
        path,
        b.request_id,
        b.version,
        "restore",
        json!({}),
        None,
    )
    .await
}
async fn remove_tree(
    State(s): State<AppState>,
    scope: Scope,
    Path(path): Path<Target>,
    Json(b): Json<Remove>,
) -> Result<Accepted> {
    if !b.confirm {
        return Err(invalid());
    }
    submit(
        s,
        scope,
        path,
        b.request_id,
        b.version,
        "remove",
        json!({"recheck_only":b.recheck_only}),
        None,
    )
    .await
}
fn new_action<'a>(action: &'a str, intent: &Value) -> &'a str {
    if action == "remove" && intent["recheck_only"] == false {
        "recycle"
    } else {
        action
    }
}

fn stage(t: &mut trees::Model, action: &str, intent: &mut Value) -> Result<()> {
    let b = binding(t)?;
    let original = t.state.clone();
    match (action, original.as_str()) {
        ("commit", "ready") if b["head_oid"] == intent["expected_head"] => (),
        ("remove", "ready" | "failed" | "recycled") if intent["recheck_only"] == true => {
            if !b["head_oid"].is_null() {
                if !field(&b, "head_oid").is_ok_and(oid) {
                    return Err(conflict());
                }
                intent["expected_head"] = b["head_oid"].clone();
            }
        }
        ("recycle", "ready") | ("restore", "recycled") => {
            *intent = json!({"expected_head":field(&b,"head_oid")?});
            t.state = if action == "recycle" {
                "recycling"
            } else {
                "restoring"
            }
            .into();
        }
        ("create", "failed") => {
            t.state = "pending".into();
            *intent = json!({"digest":digest(&source(t)?)});
        }
        _ => return Err(conflict()),
    }
    intent["original_state"] = json!(original);
    intent["version"] = json!(t.version);
    Ok(())
}

async fn submit(
    s: AppState,
    scope: Scope,
    (_, room, wt): Target,
    request: String,
    version: i64,
    action: &str,
    mut intent: Value,
    msg: Option<String>,
) -> Result<Accepted> {
    if version <= 0 {
        return Err(invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let mut t = tree(&tx, &scope, room, wt).await?;
    manage(&tx, &scope, &t, action).await?;
    let fingerprint = digest(&json!([
        scope.workspace_id,
        scope.user.id,
        if action == "remove" { "DELETE" } else { "POST" },
        room,
        wt,
        action,
        version,
        intent,
        msg,
        matches!(action, "remove" | "recycle" | "restore")
    ]));
    if let Some(old) = previous(&tx, &scope, &request, &fingerprint).await? {
        return Ok((StatusCode::OK, Json(summary(&t, &old)?)));
    }
    // Preserve the old DELETE digest for both lookup passes. Only a
    // previously unseen request is translated into a non-destructive move.
    let action = new_action(action, &intent);
    if !enabled() {
        return Err(unsupported());
    }
    if t.version != version {
        return Err(conflict());
    }
    exclusive(&tx, &t, action).await?;
    let host = admission::host(&tx, &t).await?;
    let recycle_required =
        matches!(action, "recycle" | "restore") || requires_recycle(&tx, t.id).await?;
    tx.commit().await?;
    let install = if recycle_required {
        runner::recycle_installation(&s, &host).await?
    } else {
        runner::worktree_installation(&s, &host).await?
    };
    if install != t.installation_id {
        return Err(conflict());
    }
    let index = index_kind(&intent).is_some();
    if index {
        require_index(&s).await?;
        if runner::worktree_index_capability(&s, &host, &install).await? != Some(true) {
            return Err(unsupported());
        }
    }
    let preview = if action == "commit" && !index {
        Some(
            diff(
                State(s.clone()),
                scope.clone(),
                Path((scope.workspace_id.to_string(), room, wt)),
                Query(DiffQuery {
                    view: None,
                    status_fallback: false,
                }),
            )
            .await,
        )
    } else {
        None
    };
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope = refresh(&tx, &scope).await?;
    let now = tree(&tx, &scope, room, wt).await?;
    manage(&tx, &scope, &now, action).await?;
    if let Some(old) = previous(&tx, &scope, &request, &fingerprint).await? {
        return Ok((StatusCode::OK, Json(summary(&now, &old)?)));
    }
    if now != t {
        return Err(conflict());
    }
    if let Some(preview) = preview {
        let Json(v) = preview?;
        if !commit_preview_matches(&v, &intent) {
            return Err(conflict());
        }
    }
    exclusive(&tx, &t, action).await?;
    admission::host(&tx, &t).await?;
    stage(&mut t, action, &mut intent)?;
    let mut op = insert_op(
        &s,
        &tx,
        &scope,
        &t,
        &request,
        &fingerprint,
        0,
        action,
        intent,
    )
    .await?;
    touch(&tx, &mut t, scope.user.id.into()).await?;
    if msg.is_some() {
        worker::claim(&tx, &mut op).await?;
    }
    tx.commit().await?;
    let result = summary(&t, &op)?;
    if let Some(msg) = msg {
        tokio::spawn(async move {
            if worker::process(&s, t, op, Some(msg)).await.is_err() {
                tracing::warn!("Worktree commit awaits verification");
            }
        });
    }
    Ok((StatusCode::ACCEPTED, Json(result)))
}

fn commit_preview_matches(v: &Value, intent: &Value) -> bool {
    let complete = match v.get("staged_complete") {
        Some(value) => value == true,
        None => v["truncated"] == false,
    };
    complete
        && v["head_oid"] == intent["expected_head"]
        && v["index_token"] == intent["index_token"]
        && v["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|f| f["kind"] == "staged"))
}
fn evidence(v: &Value) -> Option<Value> {
    let phase = v["phase"].as_str()?;
    let moving = matches!(v["original"].as_str(), Some("recycle" | "restore"));
    if moving {
        // Movement has an explicit final receipt. Before the first mutation
        // only a sealed refusal can be terminal.
        if phase != "finish"
            && !(phase == "reserved"
                && (v["outcome"] == "not_started" || v["result"]["error_code"].is_string()))
        {
            return None;
        }
    } else if matches!(phase, "lock" | "rename" | "relink" | "unlock" | "finish") {
        return None;
    }
    match v["outcome"].as_str()? {
        "not_started" if phase == "reserved" && v["result"].is_null() => {
            Some(json!({"error_code":"failed"}))
        }
        "ended"
            if matches!(
                phase,
                "reserved"
                    | "reserve"
                    | "branch"
                    | "register"
                    | "checkout"
                    | "object"
                    | "ref"
                    | "remove"
                    | "lock"
                    | "rename"
                    | "relink"
                    | "unlock"
                    | "finish"
                    | "finished"
            ) =>
        {
            let result = &v["result"];
            let fields = result.as_object()?;
            if fields.is_empty()
                || (fields.contains_key("error_code")
                    && (fields.len() != 1
                        || !result["error_code"].is_string()
                        || result["error_code"] == "unknown"))
            {
                return None;
            }
            Some(result.clone())
        }
        _ => None,
    }
}

pub(super) fn redact(v: &mut Value) {
    if let Some(object) = v.as_object_mut() {
        for name in [
            "installation_id",
            "native_session_id",
            "candidate_session",
            "runner_key_hash",
        ] {
            object.remove(name);
        }
    }
    v["binding"] = Value::Null;
    if let Some(config) = v["config"].as_object_mut() {
        config.remove("cwd");
        config.remove("runner_key_hash");
    }
}

fn scrub(v: &mut Value, secrets: &[&str]) {
    match v {
        Value::Object(fields) => {
            fields.retain(|k, _| {
                !matches!(
                    k.as_str(),
                    "binding"
                        | "cwd"
                        | "canonical_directory"
                        | "runner_key_hash"
                        | "registration"
                        | "installation_id"
                        | "native_session_id"
                        | "candidate_session"
                        | "patch"
                        | "password"
                        | "access_token"
                        | "credential"
                        | "private_key"
                )
            });
            let truncated = fields.get("truncated") == Some(&Value::Bool(true));
            for (key, child) in fields {
                if truncated
                    && matches!(key.as_str(), "text" | "diff")
                    && let Value::String(text) = child
                    && let Some((head, marker, tail)) = clipped_parts(text)
                {
                    let mut clean = redact_text(head, secrets, Boundary::Head).0;
                    clean.push_str(marker);
                    clean.push_str(&redact_text(tail, secrets, Boundary::Tail).0);
                    *text = clean;
                    continue;
                }
                scrub(child, secrets);
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub(item, secrets);
            }
        }
        Value::String(text) => {
            *text = redact_text(text, secrets, Boundary::End).0;
        }
        _ => (),
    }
}
/// The real directories of a tree and what identifies its host, as they may appear in text.
/// A tree that is not bound yet has only the directory it was created from.
fn tree_secrets(t: &trees::Model, src: &Value, b: &Value) -> Result<Vec<String>> {
    let origin = field(src, "cwd")?;
    // Tools on Windows also print these with forward slashes.
    let mut secrets = vec![
        field(src, "registration")?.to_owned(),
        t.installation_id.clone(),
        origin.to_owned(),
        origin.replace('\\', "/"),
    ];
    let Some(cwd) = b["binding"]["canonical_directory"].as_str() else {
        return Ok(secrets);
    };
    let relative = field(src, "relative_dir")?;
    let root = cwd
        .strip_suffix(relative)
        .unwrap_or(cwd)
        .trim_end_matches(['/', '\\']);
    let normalized = root.replace('\\', "/");
    // Match the reserved names only for redaction. These strings are never
    // used as an execution location or sent to the Runner.
    let suffix = format!("/worktrees/{}/{}", t.workspace_id, t.id);
    if let Some(prefix) = normalized.strip_suffix(&suffix) {
        let recycled = format!("{prefix}/worktree-recycle/{}/{}", t.workspace_id, t.id);
        if !relative.is_empty() {
            secrets.push(format!("{recycled}/{relative}"));
        }
        secrets.push(recycled);
    }
    secrets.extend([
        cwd.to_owned(),
        cwd.replace('\\', "/"),
        root.to_owned(),
        normalized,
    ]);
    Ok(secrets)
}
fn with_secrets<T>(
    t: &trees::Model,
    row: &turns::Model,
    f: impl FnOnce(&[&str]) -> T,
) -> Result<T> {
    let b = binding(t)?;
    field(&b["binding"], "canonical_directory")?;
    let secrets = tree_secrets(t, &source(t)?, &b)?;
    let mut secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    secrets.extend([row.native_session_id.as_str(), &row.candidate_session]);
    Ok(f(&secrets))
}
/// The same replacements as in events, for one complete text. Lines stay where they are.
pub(crate) fn public_text(
    t: &trees::Model,
    row: Option<&turns::Model>,
    text: &str,
) -> Result<String> {
    let secrets = tree_secrets(t, &source(t)?, &binding(t)?)?;
    let mut secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    if let Some(row) = row {
        secrets.extend([row.native_session_id.as_str(), &row.candidate_session]);
    }
    Ok(redact_text(text, &secrets, Boundary::Public).0)
}
pub(super) fn public_event(v: &mut Value, t: &trees::Model, row: &turns::Model) -> Result<()> {
    with_secrets(t, row, |secrets| scrub(v, secrets))
}

// Runner clip_output keeps 8 KiB per side, rounding inward by up to three
// UTF-8 bytes. ACP shares one truncated flag across text and diff, so check
// the original offsets before replacing anything, even a complete secret.
fn clipped_parts(text: &str) -> Option<(&str, &str, &str)> {
    const HALF: usize = 8 * 1024;
    let sizes = HALF - 3..=HALF;
    sizes.clone().find_map(|at| {
        let rest = text.get(at..)?.strip_prefix("\n…[省略 ")?;
        let (count, tail) = rest.split_once(" 字节]…\n")?;
        if !sizes.contains(&tail.len())
            || count.starts_with(['0', '+'])
            || count.parse::<usize>().ok()? <= 2 * HALF - at - tail.len()
        {
            return None;
        }
        Some((&text[..at], &text[at..text.len() - tail.len()], tail))
    })
}

use ferry_protocol::agent::output_filter::{Boundary, filter_text, redact_text};

#[derive(Serialize, Deserialize)]
struct Tail {
    item: String,
    parent: Option<String>,
    text: String,
}

// CLI usage is null until Finished. Keep the private stream checkpoint
// sealed in that same turn row so event, reply and cursor commit under
// one lease fence. Never include it in the public usage projection.
fn aad(row: &turns::Model) -> String {
    format!(
        "worktree-text:{}:{}:{}",
        row.workspace_id, row.conversation_id, row.id
    )
}
fn tails(s: &AppState, row: &turns::Model) -> Result<Vec<Tail>> {
    let usage: Value = serde_json::from_str(&row.usage).map_err(|_| conflict())?;
    let Some(sealed) = usage.get("_sealed_text") else {
        return Ok(Vec::new());
    };
    let plain = s
        .vault
        .open_secret(sealed.as_str().ok_or_else(conflict)?, &aad(row))?;
    serde_json::from_str(&plain).map_err(|_| conflict())
}

pub(super) fn fragment(
    s: &AppState,
    t: &trees::Model,
    row: &mut turns::Model,
    item: &str,
    parent: Option<&str>,
    text: &str,
    replace: bool,
) -> Result<String> {
    let mut pending = tails(s, row)?;
    if pending.is_empty() && row.usage != "null" {
        return Err(conflict());
    }
    let mut buffer = String::new();
    if let Some(i) = pending
        .iter()
        .position(|p| p.item == item && p.parent.as_deref() == parent)
    {
        let prior = pending.remove(i);
        if !replace {
            buffer = prior.text;
        }
    }
    buffer.push_str(text);
    let visible = with_secrets(t, row, |secrets| filter_text(&mut buffer, secrets, replace))?;
    if !buffer.is_empty() {
        pending.push(Tail {
            item: item.into(),
            parent: parent.map(str::to_owned),
            text: buffer,
        });
    }
    row.usage = if pending.is_empty() {
        "null".into()
    } else {
        let plain = serde_json::to_string(&pending).map_err(|_| conflict())?;
        json!({"_sealed_text":s.vault.seal(&plain,&aad(row))?}).to_string()
    };
    Ok(visible)
}

pub(super) fn flush(
    s: &AppState,
    t: &trees::Model,
    row: &mut turns::Model,
) -> Result<Vec<ferry_protocol::agent::Event>> {
    let pending = tails(s, row)?;
    if pending.is_empty() {
        return Ok(vec![]);
    }
    row.usage = "null".into();
    with_secrets(t, row, |secrets| {
        pending
            .into_iter()
            .map(|mut p| ferry_protocol::agent::Event::Text {
                item_id: p.item,
                parent_item_id: p.parent,
                text: filter_text(&mut p.text, secrets, true),
                replace: false,
            })
            .collect()
    })
}
