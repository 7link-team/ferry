//! `POST /file-operations`: copy or move nodes into a directory.
//!
//! A name taken at the destination is a conflict, settled by the request's
//! policies (`ask`, or what to do for files, directories and type clashes) or
//! by a decision for that very conflict. The operation runs in one
//! transaction; when a conflict still needs asking it is collected and treated
//! as a skip, and if any were collected the whole run is rolled back and the
//! caller gets them all (409, code 102003) with the workspace revision it
//! must confirm against. Conflict keys hash what the caller saw — both sides'
//! names, revisions and contents — so a decision never applies to something
//! that changed since.
use super::sources::{self, Virtual};
use super::tree::{self, Action, MAX_DEPTH, NODE_BUDGET, hierarchy, invalid};
use super::{FResult, Failure, code};
use crate::{
    accounts::workspace::Scope,
    collaboration::knowledge::store,
    entities::{
        collab_files as files, file_nodes as nodes, file_operations as operations,
        file_versions as versions,
    },
    error::ApiError,
    snowflake::Id,
    state::AppState,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseTransaction, EntityTrait, IntoActiveModel, QueryFilter,
    sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Request {
    action: String,
    destination_id: Id,
    sources: Vec<Id>,
    #[serde(default = "ask")]
    file_policy: String,
    #[serde(default = "ask")]
    directory_policy: String,
    #[serde(default = "ask")]
    type_policy: String,
    #[serde(default)]
    observed_revision: i64,
    #[serde(default)]
    decisions: Vec<Decision>,
}

fn ask() -> String {
    "ask".into()
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    conflict_key: String,
    policy: String,
}

const POLICIES: [&str; 5] = ["overwrite", "merge", "replace", "skip", "rename"];

fn policies(kind: &str) -> &'static [&'static str] {
    match kind {
        "file" => &["overwrite", "skip", "rename"],
        "directory" => &["merge", "replace", "skip", "rename"],
        _ => &["replace", "skip", "rename"],
    }
}

/// Sorted, de-duplicated and checked; the hash identifies the request for
/// idempotent replay.
pub(crate) fn canonical(mut request: Request) -> FResult<(Request, String)> {
    let mut ids: Vec<i64> = request.sources.iter().map(|id| i64::from(*id)).collect();
    ids.sort_unstable();
    ids.dedup();
    request.sources = ids.into_iter().map(Id::from).collect();
    request
        .decisions
        .sort_by(|a, b| a.conflict_key.cmp(&b.conflict_key));
    let valid_decisions = request
        .decisions
        .windows(2)
        .all(|w| w[0].conflict_key != w[1].conflict_key)
        && request.decisions.iter().all(|d| {
            d.conflict_key.len() == 64
                && d.conflict_key
                    .chars()
                    .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
                && POLICIES.contains(&d.policy.as_str())
        });
    if !["copy", "move"].contains(&request.action.as_str())
        || request.sources.is_empty()
        || request.sources.len() > NODE_BUDGET
        || !["ask", "overwrite", "skip", "rename"].contains(&request.file_policy.as_str())
        || !["ask", "merge", "replace", "skip", "rename"]
            .contains(&request.directory_policy.as_str())
        || !["ask", "replace", "skip", "rename"].contains(&request.type_policy.as_str())
        || request.observed_revision < 0
        || request.decisions.len() > NODE_BUDGET
        || (!request.decisions.is_empty() && request.observed_revision == 0)
        || !valid_decisions
    {
        return Err(invalid());
    }
    let data = serde_json::to_vec(&request).map_err(|_| invalid())?;
    Ok((request, hex::encode(Sha256::digest(&data))))
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Outcome {
    created: usize,
    moved: usize,
    overwritten: usize,
    skipped: usize,
    recycled: usize,
    roots: Vec<Id>,
}

#[derive(Clone)]
#[allow(clippy::large_enum_variant)] // short-lived, one per selected source
enum Src {
    Node(nodes::Model),
    Virtual(Virtual),
}

impl Src {
    fn id(&self) -> i64 {
        match self {
            Src::Node(n) => n.id,
            Src::Virtual(v) => v.id,
        }
    }
    fn kind(&self) -> &str {
        match self {
            Src::Node(n) => &n.kind,
            Src::Virtual(_) => "file",
        }
    }
    fn name(&self) -> String {
        match self {
            Src::Node(n) => n.name.clone(),
            Src::Virtual(v) => super::name::sanitized(&v.name),
        }
    }
}

struct Exec<'a> {
    s: &'a AppState,
    tx: &'a DatabaseTransaction,
    scope: &'a Scope,
    ws: i64,
    user: i64,
    request: &'a Request,
    decisions: HashMap<String, String>,
    seen: HashSet<String>,
    conflicts: Vec<Value>,
    created_from: HashMap<i64, i64>,
    selected: Vec<i64>,
    adopted: HashSet<i64>,
    used: usize,
    out: Outcome,
    roots: HashMap<i64, nodes::Model>,
    backend: crate::artifact_store::ArtifactStore,
}

impl Exec<'_> {
    fn moving(&self) -> bool {
        self.request.action == "move"
    }

    fn consume(&mut self, n: usize) -> FResult<()> {
        if n > NODE_BUDGET - self.used {
            return Err(hierarchy());
        }
        self.used += n;
        Ok(())
    }

    async fn root(&mut self, row: &nodes::Model) -> FResult<nodes::Model> {
        let id = if row.parent_id == 0 {
            row.id
        } else {
            row.root_id
        };
        if let Some(root) = self.roots.get(&id) {
            return Ok(root.clone());
        }
        let root = tree::root_of(self.tx, row).await?;
        self.roots.insert(id, root.clone());
        Ok(root)
    }

    async fn allow(&mut self, row: &nodes::Model, action: Action) -> FResult<()> {
        let root = self.root(row).await?;
        if !tree::allowed(self.scope, &root, Action::Read) {
            return Err(ApiError::missing().into());
        }
        if !tree::allowed(self.scope, &root, action) {
            return Err(ApiError::forbidden().into());
        }
        Ok(())
    }

    async fn fresh(&self, id: i64) -> FResult<nodes::Model> {
        tree::node(self.tx, self.ws, id)
            .await?
            .ok_or_else(|| ApiError::missing().into())
    }

    fn identity(&self, id: i64) -> Value {
        match self.created_from.get(&id) {
            Some(source) => json!({"created_from_id": Id::from(*source)}),
            None => json!({"node_id": Id::from(id)}),
        }
    }

    async fn snapshot(&self, src: &Src) -> FResult<Value> {
        let mut view = self.identity(src.id());
        view["kind"] = json!(src.kind());
        view["name"] = json!(src.name());
        match src {
            Src::Node(n) => {
                view["revision"] = json!(n.revision);
                if n.kind == "file" {
                    let version = versions::Entity::find_by_id(n.current_version_id)
                        .one(self.tx)
                        .await?;
                    view["content_version_id"] = json!(Id::from(n.current_version_id));
                    view["size"] = json!(n.size);
                    view["content_created_at"] = json!(version.map_or(0, |v| v.created_at));
                    view["detected_mime"] = json!(n.mime);
                }
            }
            Src::Virtual(v) => {
                view["revision"] = json!(0);
                view["content_version_id"] = json!(Id::from(v.id));
                view["size"] = json!(v.size);
                view["content_created_at"] = json!(v.created_at);
                view["detected_mime"] = json!(v.mime);
            }
        }
        Ok(view)
    }

    /// The decision for a clash, or a skip while the conflict is collected.
    async fn resolve(
        &mut self,
        source: &Src,
        target: &nodes::Model,
        parent: i64,
    ) -> FResult<String> {
        let kind = if source.kind() == target.kind {
            source.kind().to_owned()
        } else {
            "type".to_owned()
        };
        let allowed: Vec<&str> = if source.id() == target.id && !self.moving() {
            vec!["rename"]
        } else {
            policies(&kind).to_vec()
        };
        let mut conflict = json!({
            "kind": kind,
            "source": self.snapshot(source).await?,
            "target": self.snapshot(&Src::Node(target.clone())).await?,
            "parent": self.identity(parent),
            "policies": allowed,
        });
        let key = hex::encode(Sha256::digest(
            serde_json::to_vec(&conflict).map_err(|_| invalid())?,
        ));
        if let Some(policy) = self.decisions.get(&key).cloned() {
            if !allowed.contains(&policy.as_str()) {
                return Err(invalid());
            }
            self.seen.insert(key);
            return Ok(policy);
        }
        conflict["key"] = json!(key);
        self.conflicts.push(conflict);
        Ok("skip".into())
    }

    /// Whether `id` is (under) a selected source not yet placed.
    async fn under_selected(&self, id: i64) -> FResult<bool> {
        let path = tree::path(self.tx, self.ws, id).await?;
        Ok(path
            .iter()
            .any(|n| self.selected.contains(&n.id) && !self.adopted.contains(&n.id)))
    }

    /// Whether a selected source not yet placed is under `id`.
    async fn contains_selected(&self, id: i64) -> FResult<bool> {
        for root in &self.selected {
            if self.adopted.contains(root) {
                continue;
            }
            if tree::path(self.tx, self.ws, *root)
                .await?
                .iter()
                .any(|n| n.id == id)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn adopt(&mut self, source: Src, parent_id: i64) -> FResult<i64> {
        self.consume(1)?;
        let source = match source {
            Src::Node(n) => {
                let n = self.fresh(n.id).await?;
                if n.state != "active" {
                    return Err(ApiError::missing().into());
                }
                self.allow(&n, Action::Read).await?;
                if self.moving() {
                    self.allow(&n, Action::Update).await?;
                }
                Src::Node(n)
            }
            Src::Virtual(v) => {
                if self.moving() {
                    return Err(super::readonly());
                }
                Src::Virtual(v)
            }
        };
        let parent = self.fresh(parent_id).await?;
        self.allow(&parent, Action::Create).await?;
        let name = source.name();
        let key = super::name::portable(&name).ok_or_else(tree::bad_name)?.1;
        let Some(target) = tree::live_named(self.tx, self.ws, parent_id, &key).await? else {
            return Box::pin(self.place(source, &parent, &name)).await;
        };
        let mut policy = if source.kind() != target.kind {
            self.request.type_policy.clone()
        } else if target.kind == "file" {
            self.request.file_policy.clone()
        } else {
            self.request.directory_policy.clone()
        };
        let self_copy = target.id == source.id() && !self.moving();
        if self_copy && policy == "rename" {
            let name = self.unique(&parent, &source).await?;
            return Box::pin(self.place(source, &parent, &name)).await;
        }
        if !(self_copy && policy == "ask") {
            let ancestor = tree::path(self.tx, self.ws, source.id())
                .await
                .map(|p| p.iter().any(|n| n.id == target.id))
                .unwrap_or(false);
            if ancestor || self.under_selected(target.id).await? {
                return Err(hierarchy());
            }
        }
        self.allow(&target, Action::Read).await?;
        if policy == "ask" {
            policy = self.resolve(&source, &target, parent_id).await?;
        }
        match policy.as_str() {
            "skip" => {
                self.out.skipped += 1;
                Ok(0)
            }
            "rename" => {
                let name = self.unique(&parent, &source).await?;
                Box::pin(self.place(source, &parent, &name)).await
            }
            "replace" => {
                self.recycle(&target, true).await?;
                Box::pin(self.place(source, &parent, &name)).await
            }
            "overwrite" => {
                if source.kind() != "file" || target.kind != "file" {
                    return Err(invalid());
                }
                self.consume(1)?;
                self.append(&source, &target).await?;
                self.out.overwritten += 1;
                if let (true, Src::Node(n)) = (self.moving(), &source) {
                    let n = self.fresh(n.id).await?;
                    self.recycle(&n, false).await?;
                }
                Ok(target.id)
            }
            "merge" => {
                let Src::Node(n) = &source else {
                    return Err(invalid());
                };
                if n.kind != "directory" || target.kind != "directory" {
                    return Err(invalid());
                }
                Box::pin(self.walk(n.id, target.id)).await?;
                if self.moving()
                    && tree::children(self.tx, self.ws, n.id, 0, 1)
                        .await?
                        .is_empty()
                {
                    let n = self.fresh(n.id).await?;
                    self.recycle(&n, false).await?;
                }
                Ok(target.id)
            }
            _ => Err(invalid()),
        }
    }

    async fn walk(&mut self, source: i64, target: i64) -> FResult<()> {
        let mut after = 0;
        loop {
            let rows = tree::children(self.tx, self.ws, source, after, 100).await?;
            let Some(last) = rows.last() else {
                return Ok(());
            };
            // Keyset paging stays correct while earlier children leave.
            after = last.id;
            for row in rows {
                Box::pin(self.adopt(Src::Node(row), target)).await?;
            }
        }
    }

    async fn place(&mut self, source: Src, parent: &nodes::Model, name: &str) -> FResult<i64> {
        if let (true, Src::Node(n)) = (self.moving(), &source) {
            return self.relocate(n, parent, name).await;
        }
        let created = tree::create(self.s, self.tx, parent, source.kind(), name, self.user).await?;
        self.out.created += 1;
        self.created_from.insert(created.id, source.id());
        match &source {
            Src::Node(n) if n.kind == "directory" => Box::pin(self.walk(n.id, created.id)).await?,
            _ => self.append(&source, &created).await?,
        }
        Ok(created.id)
    }

    /// Moves a node (and what is under it) to `parent` as `name`.
    async fn relocate(
        &mut self,
        source: &nodes::Model,
        parent: &nodes::Model,
        name: &str,
    ) -> FResult<i64> {
        let rows = tree::subtree(self.tx, self.ws, source, false, NODE_BUDGET).await?;
        let active = rows.iter().filter(|r| r.state == "active").count();
        self.consume(active.saturating_sub(1))?;
        for row in &rows {
            self.allow(row, Action::Update).await?;
        }
        let parent_depth = tree::path(self.tx, self.ws, parent.id).await?.len();
        if parent_depth + height(&rows, source.id) > MAX_DEPTH + 1 {
            return Err(hierarchy());
        }
        let (name, key) = super::name::portable(name).ok_or_else(tree::bad_name)?;
        let root_id = if parent.parent_id == 0 {
            parent.id
        } else {
            parent.root_id
        };
        if root_id != source.root_id {
            self.allow(parent, Action::Create).await?;
            let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
            for chunk in ids.chunks(100) {
                nodes::Entity::update_many()
                    .col_expr(nodes::Column::RootId, Expr::value(root_id))
                    .filter(nodes::Column::Id.is_in(chunk.to_vec()))
                    .exec(self.tx)
                    .await?;
            }
        }
        let current = self.fresh(source.id).await?;
        let mut moved = current.clone().into_active_model();
        if current.kind == "file" {
            moved.ext = sea_orm::Set(super::name::extension(&name));
        }
        moved.name = sea_orm::Set(name);
        moved.name_key = sea_orm::Set(key);
        moved.parent_id = sea_orm::Set(parent.id);
        moved.revision = sea_orm::Set(current.revision + 1);
        moved.updated_by = sea_orm::Set(self.user);
        moved.updated_at = sea_orm::Set(crate::db::now());
        moved.update(self.tx).await?;
        tree::bump(self.tx, self.ws).await?;
        self.out.moved += active;
        self.adopted.insert(source.id);
        Ok(source.id)
    }

    /// Gives `target` the source's content as its next version.
    async fn append(&mut self, source: &Src, target: &nodes::Model) -> FResult<()> {
        let target = self.fresh(target.id).await?;
        self.allow(&target, Action::Update).await?;
        let (asset, size, mime, version) = match source {
            Src::Node(n) => {
                let v = versions::Entity::find_by_id(n.current_version_id)
                    .one(self.tx)
                    .await?
                    .ok_or_else(tree::changed)?;
                let f = files::Entity::find_by_id(v.file_id)
                    .one(self.tx)
                    .await?
                    .ok_or_else(tree::changed)?;
                (f.asset_id, f.size, f.mime, v.id)
            }
            Src::Virtual(v) => (v.asset_id, v.size, v.mime.clone(), 0),
        };
        let file = files::Model {
            id: self.s.next_id()?.into(),
            workspace_id: self.ws,
            owner_id: self.user,
            asset_id: asset,
            size,
            name: target.name.clone(),
            mime,
            created_at: crate::db::now(),
            origin: "library".into(),
        };
        store(self.s, &self.backend)
            .attach(self.tx, self.ws, asset, "collab_file", file.id)
            .await?;
        files::Entity::insert(file.clone().into_active_model())
            .exec(self.tx)
            .await?;
        tree::add_version(self.s, self.tx, &target, &file, version, self.user).await?;
        Ok(())
    }

    /// Moves `row` to the recycle bin; a replaced target counts against the
    /// budget and must not hold a source still to be placed.
    async fn recycle(&mut self, row: &nodes::Model, replacement: bool) -> FResult<()> {
        if replacement && self.contains_selected(row.id).await? {
            return Err(hierarchy());
        }
        let rows = tree::subtree(self.tx, self.ws, row, true, NODE_BUDGET).await?;
        for r in &rows {
            self.allow(r, Action::Delete).await?;
        }
        if replacement {
            self.consume(rows.len())?;
        }
        let (_, count) = tree::trash(
            self.s,
            self.tx,
            std::slice::from_ref(row),
            if replacement { "replace" } else { "move" },
            self.user,
        )
        .await?;
        self.out.recycled += count;
        if !replacement {
            self.adopted.insert(row.id);
        }
        Ok(())
    }

    async fn unique(&self, parent: &nodes::Model, source: &Src) -> FResult<String> {
        let name = source.name();
        for n in 1..=NODE_BUDGET {
            let candidate = super::name::numbered(&name, source.kind() == "file", n);
            let (candidate, key) = super::name::portable(&candidate).ok_or_else(tree::bad_name)?;
            if tree::live_named(self.tx, self.ws, parent.id, &key)
                .await?
                .is_none()
            {
                return Ok(candidate);
            }
        }
        Err(hierarchy())
    }
}

/// Levels from `top` down to its deepest node, counting `top`.
fn height(rows: &[nodes::Model], top: i64) -> usize {
    let parents: HashMap<i64, i64> = rows.iter().map(|r| (r.id, r.parent_id)).collect();
    rows.iter()
        .map(|r| {
            let mut depth = 1;
            let mut at = r.id;
            while at != top {
                at = parents.get(&at).copied().unwrap_or(top);
                depth += 1;
            }
            depth
        })
        .max()
        .unwrap_or(1)
}

/// Runs the operation. `Ok(Err(conflicts))` means nothing was changed and the
/// caller must decide.
pub(crate) async fn run(
    s: &AppState,
    scope: &Scope,
    key: &str,
    request: Request,
) -> FResult<Value> {
    if key.is_empty() || key.len() > 128 || !key.chars().all(|c| c.is_ascii_graphic()) {
        return Err(invalid());
    }
    let (request, hash) = canonical(request)?;
    let ws = i64::from(scope.workspace_id);
    let user = i64::from(scope.user.id);
    let replay = |done: operations::Model| -> FResult<Value> {
        if done.request_hash != hash {
            return Err(invalid());
        }
        serde_json::from_str(&done.result).map_err(|_| invalid())
    };
    let find = || {
        operations::Entity::find()
            .filter(operations::Column::WorkspaceId.eq(ws))
            .filter(operations::Column::UserId.eq(user))
            .filter(operations::Column::IdempotencyKey.eq(key))
    };
    if let Some(done) = find().one(&s.db).await? {
        return replay(done);
    }
    let backend = crate::artifact_store::ArtifactStore::for_state(s).await?;
    // Pipeline artifacts and documents are not assets: they become one before the
    // operation's transaction (an unused one is collected later).
    let mut staged: HashMap<i64, Virtual> = HashMap::new();
    if request.action == "copy" {
        for id in request.sources.iter().map(|id| i64::from(*id)) {
            if tree::node(&s.db, ws, id).await?.is_none()
                && let Some(v) = sources::virtual_file(s, scope, id).await?
                && v.source != sources::Source::Asset
            {
                let content = super::virtual_content(s, scope, &v).await?;
                let asset = store(s, &backend)
                    .stage_file(ws, content.path(), &v.mime, 0, "", user)
                    .await?;
                staged.insert(
                    id,
                    Virtual {
                        asset_id: asset.id,
                        size: asset.size,
                        source: sources::Source::Asset,
                        ..v
                    },
                );
            }
        }
    }
    let tx = crate::variables::transaction(s, scope.workspace_id).await?;
    if let Some(done) = find().one(&tx).await? {
        return replay(done);
    }
    let revision = tree::revision(&tx, ws).await?;
    if request.observed_revision != 0 && request.observed_revision != revision {
        return Err(tree::changed());
    }
    let destination = tree::node(&tx, ws, i64::from(request.destination_id))
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    if destination.kind != "directory" || destination.state != "active" {
        return Err(hierarchy());
    }
    let destination_path = tree::path(&tx, ws, destination.id).await?;
    let selected: Vec<i64> = request.sources.iter().map(|id| i64::from(*id)).collect();
    if destination_path.iter().any(|n| selected.contains(&n.id)) {
        return Err(hierarchy());
    }
    // Sources inside another selected source travel with it.
    let mut sources = Vec::new();
    let mut count = 0;
    for id in &selected {
        if let Some(row) = tree::node(&tx, ws, *id).await? {
            let path = tree::path(&tx, ws, row.id).await?;
            if path.len() < 2 {
                return Err(tree::root_fixed());
            }
            if path[..path.len() - 1]
                .iter()
                .any(|n| selected.contains(&n.id))
            {
                continue;
            }
            let size = tree::subtree(&tx, ws, &row, request.action == "copy", NODE_BUDGET - count)
                .await?
                .len();
            count += size;
            sources.push(Src::Node(row));
        } else {
            let v = match staged.remove(id) {
                Some(v) => v,
                None => sources::virtual_file_in(&tx, scope, *id)
                    .await?
                    .ok_or_else(|| Failure::from(ApiError::missing()))?,
            };
            if v.source != sources::Source::Asset {
                return Err(super::readonly());
            }
            count += 1;
            sources.push(Src::Virtual(v));
        }
        if count > NODE_BUDGET {
            return Err(hierarchy());
        }
    }
    let mut exec = Exec {
        s,
        tx: &tx,
        scope,
        ws,
        user,
        request: &request,
        decisions: request
            .decisions
            .iter()
            .map(|d| (d.conflict_key.clone(), d.policy.clone()))
            .collect(),
        seen: HashSet::new(),
        conflicts: Vec::new(),
        created_from: HashMap::new(),
        selected: sources.iter().map(Src::id).collect(),
        adopted: HashSet::new(),
        used: 0,
        out: Outcome::default(),
        roots: HashMap::new(),
        backend,
    };
    for source in sources {
        let placed = exec.adopt(source, destination.id).await?;
        if placed > 0 {
            exec.out.roots.push(Id::from(placed));
        }
    }
    if !exec.conflicts.is_empty() {
        let body = json!({"space_revision": revision, "conflicts": exec.conflicts});
        drop(exec);
        tx.rollback().await?;
        return Err(code(
            StatusCode::CONFLICT,
            102003,
            "files.conflicts",
            Some(body),
        ));
    }
    if exec.seen.len() != exec.decisions.len() {
        drop(exec);
        tx.rollback().await?;
        return Err(tree::changed());
    }
    let result = serde_json::to_value(&exec.out).map_err(|_| invalid())?;
    drop(exec);
    operations::Entity::insert(
        operations::Model {
            id: s.next_id()?.into(),
            workspace_id: ws,
            user_id: user,
            idempotency_key: key.to_owned(),
            request_hash: hash,
            result: result.to_string(),
            created_at: crate::db::now(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(result)
}
