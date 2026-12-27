//! Workspace Agent configuration. Execution and conversation ownership live in P2.
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{ai_agents as agents, hosts, users, workspace_members},
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    resources::resource::{self, ListQuery, Spec},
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
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, EntityTrait, IntoActiveModel,
    PaginatorTrait, QueryFilter,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/{workspace}/ai-agents", get(list).post(create))
        .route(
            "/{workspace}/ai-agents/{id}",
            get(detail).patch(update).delete(remove),
        )
        .route("/{workspace}/ai-agents/{id}/probes", post(probe))
        .route(
            "/{workspace}/ai-agents/{id}/host-pin",
            axum::routing::delete(unpin),
        )
        .route("/{workspace}/ai-agents/{id}/revisions", get(revisions))
}
const SPEC: Spec = Spec {
    search: &["name", "role", "description"],
    filters: &["runtime", "state", "visibility", "host_id", "owner_id"],
    sortable: &["name", "created_at", "updated_at"],
    default_sort: "-updated_at",
};
/// One specific, actionable validation message.
fn bad(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::BAD_REQUEST, Message::new(key))
}
fn changed() -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new("agents.changed"))
}
fn manages(scope: &Scope) -> bool {
    scope.permissions.contains("ai-agents.update")
}
fn visible(scope: &Scope) -> Condition {
    if manages(scope) {
        Condition::all()
    } else {
        Condition::any()
            .add(agents::Column::Visibility.eq("workspace"))
            .add(agents::Column::OwnerId.eq(scope.user.id))
    }
}
async fn find(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<agents::Model> {
    scope.require("ai-agents.read")?;
    agents::Entity::find_by_id(id)
        .filter(agents::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(visible(scope))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Body {
    #[serde(flatten, default, skip_serializing)]
    metadata: HashMap<String, Value>,
    name: String,
    #[serde(default)]
    avatar: Option<crate::avatar::Avatar>,
    #[serde(default)]
    role: String,
    #[serde(default)]
    platform_role_id: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    model_profile_id: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    /// Omitted (as by the Agent form) keeps the stored pin; see `validate`.
    host_id: Option<Id>,
    owner_id: Id,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    system_prompt: String,
    /// Empty (omitted) keeps the stored permission; a new Agent is read-only.
    #[serde(default)]
    permission: String,
    visibility: String,
    state: String,
    #[serde(default)]
    version: i64,
}
fn default_permission() -> String {
    "read_only".into()
}
impl Body {
    /// The pinned host, 0 when none.
    fn host(&self) -> Id {
        self.host_id.unwrap_or_default()
    }
    fn definition(&self) -> Result<String> {
        let mut value = serde_json::to_value(self).map_err(crate::error::internal_fault)?;
        value.as_object_mut().unwrap().remove("version");
        Ok(value.to_string())
    }
    async fn validate(
        &mut self,
        conn: &impl ConnectionTrait,
        scope: &Scope,
        old: Option<&agents::Model>,
    ) -> Result<()> {
        if self.metadata.keys().any(|k| {
            ![
                "id",
                "host_name",
                "owner_name",
                "model_profile_name",
                "platform_role_name",
                "effective_model",
                "revision_id",
                "created_at",
                "updated_at",
            ]
            .contains(&k.as_str())
        }) {
            return Err(bad("agents.unknownField"));
        }
        self.name = self.name.trim().into();
        if self.avatar.is_none() {
            self.avatar = old
                .and_then(|row| row.avatar.as_ref())
                .and_then(|value| serde_json::from_str(value).ok());
        }
        if let Some(avatar) = &self.avatar {
            avatar.validate()?;
        }
        if self.platform_role_id.is_empty() {
            if let Some(old) = old {
                self.platform_role_id =
                    crate::platform_tools::role_id(conn, old).await?.to_string();
            }
        }
        let role_id = Id::reference(&self.platform_role_id)?;
        self.platform_role_id = role_id.to_string();
        let old_role = if let Some(old) = old {
            crate::platform_tools::role_id(conn, old).await?
        } else {
            Id::default()
        };
        if role_id != old_role {
            scope.require("roles.update")?;
        }
        if i64::from(role_id) != 0 {
            crate::entities::workspace_roles::Entity::find_by_id(role_id)
                .filter(
                    crate::entities::workspace_roles::Column::WorkspaceId.eq(scope.workspace_id),
                )
                .one(conn)
                .await?
                .ok_or_else(|| bad("agents.roleNotFound"))?;
        }
        // The Agent form never sends the legacy pin: an omitted host keeps the
        // stored host and directory. Only `unpin` removes a pin.
        if self.host_id.is_none() {
            if let Some(old) = old {
                self.host_id = Some(old.host_id.into());
                self.cwd = old.cwd.clone();
            }
        }
        if self.permission.is_empty() {
            self.permission = old.map_or_else(default_permission, |o| o.permission.clone());
        }
        let profile_id = Id::reference(&self.model_profile_id)?;
        self.model_profile_id = profile_id.to_string();
        if i64::from(profile_id) == 0 {
            return Err(model_required());
        }
        {
            scope.require("ai-models.read")?;
            let profile = model_profile(conn, scope.workspace_id, profile_id).await?;
            if profile.state != "enabled" {
                return Err(bad("agents.modelDisabled"));
            }
            let catalog: Vec<String> =
                serde_json::from_str(&profile.models).map_err(crate::error::internal_fault)?;
            if !self.model.is_empty()
                && !catalog.contains(&self.model)
                && self.model != profile.default_model
            {
                return Err(ApiError::localized(
                    StatusCode::BAD_REQUEST,
                    Message::new("agents.modelNotListed")
                        .with("model", self.model.chars().take(64).collect::<String>()),
                ));
            }
            self.runtime = if profile.kind == "api" {
                "api".into()
            } else {
                profile.runtime
            };
            // A CLI model may still be pinned to one Runner host and directory;
            // otherwise each conversation chooses its host. Tool permission
            // applies to every CLI Agent; an API model has no CLI tools.
            if profile.kind == "api" || i64::from(self.host()) == 0 {
                self.host_id = Some(0.into());
                self.cwd.clear();
            }
            if profile.kind == "api" {
                self.permission = default_permission();
            }
        }
        if self.name.is_empty() {
            return Err(bad("agents.nameRequired"));
        }
        if self.name.chars().count() > 128 {
            return Err(bad("agents.nameTooLong"));
        }
        if self.role.chars().count() > 256 {
            return Err(bad("agents.roleTooLong"));
        }
        if self.description.len() > 4096 {
            return Err(bad("agents.descriptionTooLong"));
        }
        if self.cwd.len() > 4096 {
            return Err(bad("agents.directoryInvalid"));
        }
        if self.model.len() > 256
            || self.model.starts_with('-')
            || self.model.chars().any(char::is_control)
        {
            return Err(bad("agents.modelIdInvalid"));
        }
        if (self.runtime != "api" && ferry_protocol::agent::Runtime::parse(&self.runtime).is_none())
            || (self.runtime == "api" && i64::from(profile_id) == 0)
        {
            return Err(model_required());
        }
        if !["read_only", "on_request"].contains(&self.permission.as_str()) {
            return Err(bad("agents.permissionInvalid"));
        }
        if !["owner", "workspace"].contains(&self.visibility.as_str()) {
            return Err(bad("agents.visibilityInvalid"));
        }
        if !["enabled", "disabled", "archived"].contains(&self.state.as_str()) {
            return Err(bad("agents.stateInvalid"));
        }
        if [
            &self.name,
            &self.role,
            &self.description,
            &self.cwd,
            &self.system_prompt,
        ]
        .iter()
        .any(|s| s.contains('\0'))
        {
            return Err(bad("agents.textInvalid"));
        }
        if !self.cwd.is_empty() {
            crate::hosts::channel::check_path(&self.cwd)?;
        }
        // Delegating an executable identity requires host administration, even
        // though later Agent use never grants an interactive terminal.
        let execution_changed = old.is_none_or(|o| {
            o.host_id != i64::from(self.host())
                || o.cwd != self.cwd
                || o.runtime != self.runtime
                || o.permission != self.permission
                || o.system_prompt != self.system_prompt
                || o.visibility != self.visibility
                || o.owner_id != i64::from(self.owner_id)
        });
        let pinned = i64::from(self.host()) != 0;
        // Native tools (shell, edits) on whichever host runs the conversation
        // are host administration too, pinned or not.
        if execution_changed && (pinned || self.permission == "on_request") {
            scope.require("hosts.update")?;
        }
        if pinned {
            hosts::Entity::find_by_id(self.host())
                .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
                .filter(hosts::Column::Connection.eq("runner"))
                .one(conn)
                .await?
                .ok_or_else(|| bad("agents.hostNotFound"))?;
        }
        workspace_members::Entity::find()
            .filter(workspace_members::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(workspace_members::Column::UserId.eq(self.owner_id))
            .filter(workspace_members::Column::State.eq("active"))
            .one(conn)
            .await?
            .ok_or_else(|| bad("agents.ownerNotMember"))?;
        users::Entity::find_by_id(self.owner_id)
            .filter(users::Column::Active.eq(1))
            .one(conn)
            .await?
            .ok_or_else(|| bad("agents.ownerInactive"))?;
        Ok(())
    }
    fn model(&self, id: Id, workspace: Id, now: i64) -> agents::Model {
        agents::Model {
            id: id.into(),
            model_profile_id: Id::reference(&self.model_profile_id)
                .unwrap_or_default()
                .into(),
            workspace_id: workspace.into(),
            name: self.name.clone(),
            avatar: self
                .avatar
                .as_ref()
                .map(|value| serde_json::to_string(value).expect("serializable avatar")),
            role: self.role.clone(),
            description: self.description.clone(),
            runtime: self.runtime.clone(),
            model: self.model.clone(),
            host_id: self.host().into(),
            owner_id: self.owner_id.into(),
            cwd: self.cwd.clone(),
            system_prompt: self.system_prompt.clone(),
            permission: self.permission.clone(),
            state: self.state.clone(),
            visibility: self.visibility.clone(),
            revision_id: 0,
            version: 1,
            created_at: now,
            updated_at: now,
        }
    }
}
fn json(row: agents::Model) -> Value {
    json!({"avatar":row.avatar.as_ref().and_then(|v|serde_json::from_str::<Value>(v).ok()),"id":Id::from(row.id),"model_profile_id":Id::from(row.model_profile_id),"name":row.name,"role":row.role,"description":row.description,"runtime":row.runtime,"model":row.model,"host_id":Id::from(row.host_id),"owner_id":Id::from(row.owner_id),"cwd":row.cwd,"system_prompt":row.system_prompt,"permission":row.permission,"visibility":row.visibility,"state":row.state,"revision_id":Id::from(row.revision_id),"version":row.version,"created_at":row.created_at,"updated_at":row.updated_at})
}
async fn views(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    rows: Vec<agents::Model>,
) -> Result<Vec<Value>> {
    use crate::resources::names::{self, Kind, of};
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let role_id = crate::platform_tools::role_id(conn, &row).await?;
        let mut value = json(row);
        value["platform_role_id"] = json!(role_id);
        if i64::from(role_id) != 0 {
            if let Some(role) = crate::entities::workspace_roles::Entity::find_by_id(role_id)
                .filter(
                    crate::entities::workspace_roles::Column::WorkspaceId.eq(scope.workspace_id),
                )
                .one(conn)
                .await?
            {
                value["platform_role_name"] = json!(role.name);
            }
        }
        values.push(value);
    }
    names::attach(
        conn,
        scope.workspace_id,
        &mut values,
        &[
            of("host_id", "host_name", Kind::Host),
            of("owner_id", "owner_name", Kind::User),
        ],
    )
    .await?;
    for value in &mut values {
        if let Some(id) = value["model_profile_id"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|id| *id != 0)
        {
            if let Some(profile) = crate::entities::ai_model_profiles::Entity::find_by_id(id)
                .filter(
                    crate::entities::ai_model_profiles::Column::WorkspaceId.eq(scope.workspace_id),
                )
                .one(conn)
                .await?
            {
                value["model_profile_name"] = json!(profile.name);
                value["effective_model"] = json!(if value["model"]
                    .as_str()
                    .is_some_and(|model| !model.is_empty())
                {
                    value["model"].as_str().unwrap().to_owned()
                } else {
                    profile.default_model
                });
            }
        }
    }
    Ok(values)
}

pub(crate) async fn model_profile(
    conn: &impl ConnectionTrait,
    workspace: Id,
    id: Id,
) -> Result<crate::entities::ai_model_profiles::Model> {
    use crate::entities::ai_model_profiles as profiles;
    profiles::Entity::find_by_id(id)
        .filter(profiles::Column::WorkspaceId.eq(workspace))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// An Agent runs only through a model configured on the models page: never a
/// host's own CLI configuration that nobody configured in this workspace.
pub(crate) fn model_required() -> ApiError {
    ApiError::localized(
        axum::http::StatusCode::BAD_REQUEST,
        crate::i18n::Message::new("agents.modelRequired"),
    )
}

pub(crate) async fn resolve_model(
    conn: &impl ConnectionTrait,
    agent: &agents::Model,
) -> Result<agents::Model> {
    let mut resolved = agent.clone();
    if agent.model_profile_id == 0 {
        return Err(model_required());
    }
    {
        let profile = model_profile(
            conn,
            agent.workspace_id.into(),
            agent.model_profile_id.into(),
        )
        .await?;
        if profile.state != "enabled" {
            return Err(bad("agents.modelDisabled"));
        }
        let catalog: Vec<String> =
            serde_json::from_str(&profile.models).map_err(crate::error::internal_fault)?;
        if !resolved.model.is_empty()
            && !catalog.contains(&resolved.model)
            && resolved.model != profile.default_model
        {
            return Err(ApiError::localized(
                StatusCode::BAD_REQUEST,
                Message::new("agents.modelNotListed")
                    .with("model", resolved.model.chars().take(64).collect::<String>()),
            ));
        }
        let api = profile.kind == "api";
        resolved.runtime = if api { "api".into() } else { profile.runtime };
        if resolved.model.is_empty() {
            resolved.model = profile.default_model;
        }
        // A CLI Agent pinned to a host keeps its host and directory; every CLI
        // Agent keeps its tool permission.
        if api || resolved.host_id == 0 {
            resolved.host_id = 0;
            resolved.cwd.clear();
        }
        if api {
            resolved.permission = default_permission();
        }
    }
    Ok(resolved)
}
pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    scope.require("ai-agents.read")?;
    let for_use = raw.remove("for_use").is_some_and(|value| value == "true");
    let visibility = if for_use {
        scope.require("ai-agents.use")?;
        Condition::all()
            .add(agents::Column::State.eq("enabled"))
            .add(
                Condition::any()
                    .add(agents::Column::Visibility.eq("workspace"))
                    .add(agents::Column::OwnerId.eq(scope.user.id)),
            )
    } else {
        visible(&scope)
    };
    let query = ListQuery::parse(&SPEC, &raw)?;
    let (rows, total) = resource::list::<agents::Entity, agents::Model>(
        &s.db,
        &SPEC,
        agents::Entity::find().filter(visibility),
        &scope.workspace_id,
        &query,
    )
    .await?;
    Ok(Json(
        json!({"items":views(&s.db,&scope,rows).await?,"total":total,"page":query.page,"page_size":query.page_size}),
    ))
}
pub async fn detail(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    Ok(Json(
        views(&s.db, &scope, vec![find(&s.db, &scope, id).await?])
            .await?
            .remove(0),
    ))
}
pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Json(mut body): Json<Body>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("ai-agents.create")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    body.validate(&tx, &scope, None).await?;
    let id = s.next_id()?;
    let mut row = body.model(id, scope.workspace_id, db::now());
    let revision = crate::definitions::record(
        &s,
        &tx,
        scope.workspace_id,
        "agent",
        id,
        &body.definition()?,
        scope.user.id,
        None,
    )
    .await?;
    row.revision_id = revision.id;
    agents::Entity::insert(row.into_active_model())
        .exec(&tx)
        .await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "create",
        "ai-agents",
        &id,
        json!({"name":body.name,"revision_id":Id::from(revision.id)}),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id}))))
}
pub async fn update(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(mut body): Json<Body>,
) -> Result<Json<Value>> {
    scope.require("ai-agents.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let old = find(&tx, &scope, id).await?;
    crate::terminal_conversations::store::guard_agent(&tx, scope.workspace_id, id).await?;
    if old.version != body.version {
        return Err(changed());
    }
    body.validate(&tx, &scope, Some(&old)).await?;
    let mut row = body.model(id, scope.workspace_id, db::now());
    row.created_at = old.created_at;
    row.version = old.version.checked_add(1).ok_or_else(changed)?;
    // Version is concurrency metadata, not part of the executable definition.
    let revision = crate::definitions::record(
        &s,
        &tx,
        scope.workspace_id,
        "agent",
        id,
        &body.definition()?,
        scope.user.id,
        None,
    )
    .await?;
    row.revision_id = revision.id;
    let mut active = row.into_active_model().reset_all();
    active.id = sea_orm::ActiveValue::Unchanged(id.into());
    agents::Entity::update(active).exec(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "update",
        "ai-agents",
        &id,
        json!({"name":body.name,"revision_id":Id::from(revision.id),"state":body.state}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
/// Deletes an Agent nothing depends on. Conversations keep naming the Agent
/// that spoke in them, so one that has been used is archived instead.
pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<StatusCode> {
    use crate::entities::{ai_chat_agents, ai_conversations, work_items};
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let scope =
        crate::accounts::workspace_admin::authorize(&tx, &scope, "ai-agents.delete").await?;
    let row = find(&tx, &scope, id).await?;
    crate::terminal_conversations::store::guard_agent(&tx, scope.workspace_id, id).await?;
    Box::pin(crate::conversations::admission::agent_free(
        &tx,
        scope.workspace_id,
        id,
    ))
    .await?;
    let conversations = ai_conversations::Entity::find()
        .filter(ai_conversations::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(ai_conversations::Column::AgentId.eq(row.id))
        .count(&tx)
        .await?
        + ai_chat_agents::Entity::find()
            .filter(ai_chat_agents::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(ai_chat_agents::Column::AgentId.eq(row.id))
            .count(&tx)
            .await?;
    let items = work_items::Entity::find()
        .filter(work_items::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(work_items::Column::DeletedAt.eq(0))
        .filter(
            Condition::any()
                .add(
                    Condition::all()
                        .add(work_items::Column::AssigneeKind.eq("agent"))
                        .add(work_items::Column::AssigneeId.eq(row.id)),
                )
                .add(work_items::Column::AttentionAgentId.eq(row.id)),
        )
        .count(&tx)
        .await?;
    if conversations + items > 0 || crate::workflows::mentions(&tx, scope.workspace_id, id).await? {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("agents.inUse"),
        ));
    }
    agents::Entity::delete_by_id(row.id).exec(&tx).await?;
    crate::hosts::activity_in(
        &s,
        &tx,
        &scope,
        "delete",
        "ai-agents",
        &id,
        json!({"name":row.name}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
pub struct Unpin {
    version: i64,
}
/// Removes a host and directory pinned on an Agent before hosts were chosen
/// per model: it then runs on the model's hosts. Other settings are kept; the
/// directory permission goes with the pin, as for any unpinned Agent. Pins are
/// no longer created, only shown and removed.
async fn unpin(
    State(s): State<AppState>,
    scope: Scope,
    Path((workspace, id)): Path<(String, Id)>,
    Query(query): Query<Unpin>,
) -> Result<Json<Value>> {
    scope.require("ai-agents.update")?;
    // Changing where an Agent executes is host administration, as pinning was.
    scope.require("hosts.update")?;
    let old = find(&s.db, &scope, id).await?;
    if old.version != query.version {
        return Err(changed());
    }
    if old.host_id == 0 && old.cwd.is_empty() {
        return Ok(Json(json!({"ok":true})));
    }
    let role = crate::platform_tools::role_id(&s.db, &old).await?;
    let mut value = json(old);
    value["platform_role_id"] = json!(role);
    value["host_id"] = json!(Id::from(0));
    value["cwd"] = json!("");
    // The permission belonged to the pinned directory: start read-only again.
    value["permission"] = json!(default_permission());
    let body: Body = serde_json::from_value(value).map_err(crate::error::internal_fault)?;
    update(State(s), scope, Path((workspace, id)), Json(body)).await
}
async fn revisions(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    find(&s.db, &scope, id).await?;
    crate::definitions::list(&s.db, scope.workspace_id, "agent", id, raw).await
}
async fn probe(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("ai-agents.probe")?;
    let row = find(&s.db, &scope, id).await?;
    let mut execution = resolve_model(&s.db, &row).await?;
    if execution.runtime == "api" {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("conversations.apiPending"),
        ));
    }
    if execution.host_id == 0 {
        use sea_orm::QueryOrder;
        execution.host_id = hosts::Entity::find()
            .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(hosts::Column::Connection.eq("runner"))
            .filter(hosts::Column::State.eq("online"))
            .order_by_asc(hosts::Column::Id)
            .one(&s.db)
            .await?
            .ok_or_else(|| {
                ApiError::localized(StatusCode::CONFLICT, Message::new("conversations.noRunner"))
            })?
            .id;
    }
    let runtime =
        ferry_protocol::agent::Runtime::parse(&execution.runtime).ok_or_else(model_required)?;
    let channel =
        crate::hosts::remote::open(&s, &scope.workspace_id, &execution.host_id.into()).await?;
    let status = channel.agent_probe(runtime, &execution.cwd, None).await?;
    crate::hosts::activity(
        &s,
        &scope,
        "probe",
        "ai-agents",
        &id,
        json!({"revision_id":Id::from(row.revision_id)}),
    )
    .await?;
    Ok(Json(
        json!({"revision_id":Id::from(row.revision_id),"checked_at":db::now(),"status":status}),
    ))
}

#[cfg(test)]
pub(crate) mod tests;
