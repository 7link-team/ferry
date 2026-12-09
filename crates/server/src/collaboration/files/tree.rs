//! The file tree itself: roots, permissions, paths, listing and the single
//! node changes (create, version, rename, trash, restore). Every change runs
//! under the workspace lock and raises the workspace's file revision.
use super::name;
use super::{FResult, Failure, code};
use crate::{
    accounts::workspace::Scope,
    entities::{
        collab_files as files, file_nodes as nodes, file_spaces as spaces,
        file_trash_batches as batches, file_versions as versions,
    },
    error::ApiError,
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait,
    IntoActiveModel, QueryFilter, QueryOrder, QuerySelect,
    sea_query::{Expr, ExprTrait},
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Deepest path from a root, and the most nodes one change may touch.
pub(crate) const MAX_DEPTH: usize = 64;
pub(crate) const NODE_BUDGET: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    Read,
    Create,
    Update,
    Delete,
}

/// Whether the caller may do `action` under `root`. Personal roots belong to
/// their owner alone; the workspace root follows the collaboration roles.
pub(crate) fn allowed(scope: &Scope, root: &nodes::Model, action: Action) -> bool {
    if scope.require("collaboration.read").is_err() {
        return false;
    }
    match root.scope.as_str() {
        "personal" => root.owner_id == i64::from(scope.user.id),
        "workspace" => match action {
            Action::Read => true,
            Action::Create => scope.require("collaboration.create").is_ok(),
            Action::Update => scope.require("collaboration.update").is_ok(),
            Action::Delete => scope.require("collaboration.delete").is_ok(),
        },
        _ => false,
    }
}

pub(crate) fn invalid() -> Failure {
    ApiError::localized(StatusCode::BAD_REQUEST, Message::new("files.invalid")).into()
}
pub(crate) fn bad_name() -> Failure {
    ApiError::localized(StatusCode::UNPROCESSABLE_ENTITY, Message::new("files.name")).into()
}
pub(crate) fn exists() -> Failure {
    ApiError::localized(StatusCode::CONFLICT, Message::new("files.exists")).into()
}
pub(crate) fn changed() -> Failure {
    code(StatusCode::CONFLICT, 102002, "files.changed", None)
}
pub(crate) fn hierarchy() -> Failure {
    ApiError::localized(
        StatusCode::UNPROCESSABLE_ENTITY,
        Message::new("files.hierarchy"),
    )
    .into()
}
pub(crate) fn root_fixed() -> Failure {
    ApiError::localized(StatusCode::UNPROCESSABLE_ENTITY, Message::new("files.root")).into()
}

/// The workspace's file revision (1 before the first change).
pub(crate) async fn revision(conn: &impl ConnectionTrait, ws: i64) -> FResult<i64> {
    Ok(spaces::Entity::find_by_id(ws)
        .one(conn)
        .await?
        .map_or(1, |s| s.revision))
}

/// Raises the workspace's file revision; returns the new one.
pub(crate) async fn bump(tx: &DatabaseTransaction, ws: i64) -> FResult<i64> {
    let current = spaces::Entity::find_by_id(ws).one(tx).await?;
    let next = current.as_ref().map_or(1, |s| s.revision) + 1;
    match current {
        Some(_) => {
            spaces::Entity::update_many()
                .col_expr(spaces::Column::Revision, Expr::value(next))
                .filter(spaces::Column::WorkspaceId.eq(ws))
                .exec(tx)
                .await?;
        }
        None => {
            spaces::Entity::insert(
                spaces::Model {
                    workspace_id: ws,
                    revision: next,
                }
                .into_active_model(),
            )
            .exec(tx)
            .await?;
        }
    }
    Ok(next)
}

pub(crate) async fn node(
    conn: &impl ConnectionTrait,
    ws: i64,
    id: i64,
) -> FResult<Option<nodes::Model>> {
    Ok(nodes::Entity::find_by_id(id)
        .filter(nodes::Column::WorkspaceId.eq(ws))
        .one(conn)
        .await?)
}

/// From the root down to `id`, whatever their state.
pub(crate) async fn path(
    conn: &impl ConnectionTrait,
    ws: i64,
    id: i64,
) -> FResult<Vec<nodes::Model>> {
    let mut out = Vec::new();
    let mut next = id;
    while next != 0 {
        if out.len() > MAX_DEPTH + 1 {
            return Err(hierarchy());
        }
        let row = node(conn, ws, next)
            .await?
            .ok_or_else(|| Failure::from(ApiError::missing()))?;
        next = row.parent_id;
        out.push(row);
    }
    out.reverse();
    Ok(out)
}

/// The root a node is under (itself for a root).
pub(crate) async fn root_of(
    conn: &impl ConnectionTrait,
    row: &nodes::Model,
) -> FResult<nodes::Model> {
    if row.parent_id == 0 {
        return Ok(row.clone());
    }
    node(conn, row.workspace_id, row.root_id)
        .await?
        .ok_or_else(|| ApiError::missing().into())
}

/// A node the caller may act on; hidden ones read as missing.
pub(crate) async fn authorized(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: i64,
    action: Action,
) -> FResult<(nodes::Model, nodes::Model)> {
    let ws = i64::from(scope.workspace_id);
    let row = node(conn, ws, id)
        .await?
        .ok_or_else(|| Failure::from(ApiError::missing()))?;
    let root = root_of(conn, &row).await?;
    if !allowed(scope, &root, Action::Read) {
        return Err(ApiError::missing().into());
    }
    if !allowed(scope, &root, action) {
        return Err(ApiError::forbidden().into());
    }
    Ok((row, root))
}

/// The live sibling named `key` under `parent`.
pub(crate) async fn live_named(
    conn: &impl ConnectionTrait,
    ws: i64,
    parent: i64,
    key: &str,
) -> FResult<Option<nodes::Model>> {
    Ok(nodes::Entity::find()
        .filter(nodes::Column::WorkspaceId.eq(ws))
        .filter(nodes::Column::ParentId.eq(parent))
        .filter(nodes::Column::NameKey.eq(key))
        .filter(nodes::Column::LiveSlot.eq(1))
        .one(conn)
        .await?)
}

/// Active children by id, after `after`.
pub(crate) async fn children(
    conn: &impl ConnectionTrait,
    ws: i64,
    parent: i64,
    after: i64,
    limit: u64,
) -> FResult<Vec<nodes::Model>> {
    Ok(nodes::Entity::find()
        .filter(nodes::Column::WorkspaceId.eq(ws))
        .filter(nodes::Column::ParentId.eq(parent))
        .filter(nodes::Column::State.eq("active"))
        .filter(nodes::Column::Id.gt(after))
        .order_by_asc(nodes::Column::Id)
        .limit(limit)
        .all(conn)
        .await?)
}

/// A node and everything under it (active ones only when asked), at most
/// `budget` rows.
pub(crate) async fn subtree(
    conn: &impl ConnectionTrait,
    ws: i64,
    root: &nodes::Model,
    active_only: bool,
    budget: usize,
) -> FResult<Vec<nodes::Model>> {
    let mut out = vec![root.clone()];
    let mut at = 0;
    while at < out.len() {
        if out[at].kind == "directory" {
            let mut found = nodes::Entity::find()
                .filter(nodes::Column::WorkspaceId.eq(ws))
                .filter(nodes::Column::ParentId.eq(out[at].id));
            if active_only {
                found = found.filter(nodes::Column::State.eq("active"));
            }
            let rows = found
                .order_by_asc(nodes::Column::Id)
                .limit((budget + 1 - out.len().min(budget)) as u64 + 1)
                .all(conn)
                .await?;
            out.extend(rows);
            if out.len() > budget {
                return Err(hierarchy());
            }
        }
        at += 1;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn new_node(
    id: i64,
    ws: i64,
    parent: &nodes::Model,
    kind: &str,
    name: String,
    key: String,
    user: i64,
    now: i64,
) -> nodes::Model {
    let ext = if kind == "file" {
        name::extension(&name)
    } else {
        String::new()
    };
    nodes::Model {
        id,
        workspace_id: ws,
        parent_id: parent.id,
        root_id: if parent.parent_id == 0 {
            parent.id
        } else {
            parent.root_id
        },
        scope: String::new(),
        owner_id: 0,
        kind: kind.into(),
        name,
        name_key: key,
        ext,
        current_version_id: 0,
        size: 0,
        mime: String::new(),
        revision: 1,
        state: "active".into(),
        live_slot: Some(1),
        trash_batch_id: 0,
        trash_root: 0,
        created_by: user,
        created_at: now,
        updated_by: user,
        updated_at: now,
    }
}

/// A new directory or (empty) file under an active directory.
pub(crate) async fn create(
    s: &AppState,
    tx: &DatabaseTransaction,
    parent: &nodes::Model,
    kind: &str,
    input: &str,
    user: i64,
) -> FResult<nodes::Model> {
    let (name, key) = name::portable(input).ok_or_else(bad_name)?;
    if parent.kind != "directory" || parent.state != "active" {
        return Err(ApiError::missing().into());
    }
    let depth = path(tx, parent.workspace_id, parent.id).await?.len();
    if depth > MAX_DEPTH {
        return Err(hierarchy());
    }
    if live_named(tx, parent.workspace_id, parent.id, &key)
        .await?
        .is_some()
    {
        return Err(exists());
    }
    let row = new_node(
        s.next_id()?.into(),
        parent.workspace_id,
        parent,
        kind,
        name,
        key,
        user,
        crate::db::now(),
    );
    nodes::Entity::insert(row.clone().into_active_model())
        .exec(tx)
        .await?;
    bump(tx, parent.workspace_id).await?;
    Ok(row)
}

/// Makes `file` (a `collab_files` row) the node's next version.
pub(crate) async fn add_version(
    s: &AppState,
    tx: &DatabaseTransaction,
    target: &nodes::Model,
    file: &files::Model,
    source_version: i64,
    user: i64,
) -> FResult<nodes::Model> {
    let number = match target.current_version_id {
        0 => 1,
        current => {
            versions::Entity::find_by_id(current)
                .one(tx)
                .await?
                .map_or(0, |v| v.number)
                + 1
        }
    };
    let now = crate::db::now();
    let version = versions::Model {
        id: s.next_id()?.into(),
        workspace_id: target.workspace_id,
        node_id: target.id,
        number,
        file_id: file.id,
        source_version_id: source_version,
        created_by: user,
        created_at: now,
    };
    versions::Entity::insert(version.clone().into_active_model())
        .exec(tx)
        .await?;
    let mut active = target.clone().into_active_model();
    active.current_version_id = sea_orm::Set(version.id);
    active.size = sea_orm::Set(file.size);
    active.mime = sea_orm::Set(file.mime.clone());
    // A new file's first content is part of creating it.
    if target.current_version_id != 0 {
        active.revision = sea_orm::Set(target.revision + 1);
    }
    active.updated_by = sea_orm::Set(user);
    active.updated_at = sea_orm::Set(now);
    let updated = active.update(tx).await?;
    bump(tx, target.workspace_id).await?;
    Ok(updated)
}

/// Renames an active, non-root node at the revision the caller saw.
pub(crate) async fn rename(
    tx: &DatabaseTransaction,
    row: &nodes::Model,
    revision: i64,
    input: &str,
    user: i64,
) -> FResult<nodes::Model> {
    let (name, key) = name::portable(input).ok_or_else(bad_name)?;
    if row.parent_id == 0 {
        return Err(root_fixed());
    }
    if row.state != "active" || row.revision != revision {
        return Err(changed());
    }
    if let Some(other) = live_named(tx, row.workspace_id, row.parent_id, &key).await?
        && other.id != row.id
    {
        return Err(changed());
    }
    let mut active = row.clone().into_active_model();
    if row.kind == "file" {
        active.ext = sea_orm::Set(name::extension(&name));
    }
    active.name = sea_orm::Set(name);
    active.name_key = sea_orm::Set(key);
    active.revision = sea_orm::Set(row.revision + 1);
    active.updated_by = sea_orm::Set(user);
    active.updated_at = sea_orm::Set(crate::db::now());
    let updated = active.update(tx).await?;
    bump(tx, row.workspace_id).await?;
    Ok(updated)
}

/// Moves `roots` (and every active node under them) to the recycle bin as one
/// batch. Nodes already in the bin keep their own batch.
pub(crate) async fn trash(
    s: &AppState,
    tx: &DatabaseTransaction,
    roots: &[nodes::Model],
    reason: &str,
    user: i64,
) -> FResult<(i64, usize)> {
    let Some(first) = roots.first() else {
        return Err(invalid());
    };
    let ws = first.workspace_id;
    let mut affected = Vec::new();
    for root in roots {
        if root.parent_id == 0 {
            return Err(root_fixed());
        }
        if root.state != "active" {
            return Err(changed());
        }
        let rows = subtree(
            tx,
            ws,
            root,
            true,
            NODE_BUDGET - affected.len().min(NODE_BUDGET),
        )
        .await?;
        affected.extend(rows.into_iter().map(|r| r.id));
    }
    let batch = s.next_id()?.into();
    let now = crate::db::now();
    batches::Entity::insert(
        batches::Model {
            id: batch,
            workspace_id: ws,
            root_id: first.root_id,
            reason: reason.into(),
            state: "trashed".into(),
            node_count: affected.len() as i64,
            root_count: roots.len() as i64,
            deleted_by: user,
            deleted_at: now,
            restored_at: 0,
        }
        .into_active_model(),
    )
    .exec(tx)
    .await?;
    for chunk in affected.chunks(100) {
        nodes::Entity::update_many()
            .col_expr(nodes::Column::State, Expr::value("trashed"))
            .col_expr(nodes::Column::LiveSlot, Expr::value(Option::<i64>::None))
            .col_expr(nodes::Column::TrashBatchId, Expr::value(batch))
            .col_expr(
                nodes::Column::Revision,
                Expr::col(nodes::Column::Revision).add(1),
            )
            .col_expr(nodes::Column::UpdatedAt, Expr::value(now))
            .col_expr(nodes::Column::UpdatedBy, Expr::value(user))
            .filter(nodes::Column::Id.is_in(chunk.to_vec()))
            .filter(nodes::Column::State.eq("active"))
            .exec(tx)
            .await?;
    }
    nodes::Entity::update_many()
        .col_expr(nodes::Column::TrashRoot, Expr::value(1))
        .filter(nodes::Column::Id.is_in(roots.iter().map(|r| r.id).collect::<Vec<_>>()))
        .exec(tx)
        .await?;
    bump(tx, ws).await?;
    Ok((batch, affected.len()))
}

/// Restores the whole batch `row` was trashed with to where it was, `row`
/// under `rename` when given. A taken name at `row` asks for another name
/// (102001); anything else that moved on is a changed tree (102002).
pub(crate) async fn restore(
    tx: &DatabaseTransaction,
    row: &nodes::Model,
    revision: i64,
    rename: Option<&str>,
    user: i64,
) -> FResult<nodes::Model> {
    if row.state != "trashed" || row.trash_root == 0 || row.revision != revision {
        return Err(changed());
    }
    let renamed = match rename {
        Some(input) => Some(name::portable(input).ok_or_else(bad_name)?),
        None => None,
    };
    let ws = row.workspace_id;
    let batch = batches::Entity::find_by_id(row.trash_batch_id)
        .filter(batches::Column::WorkspaceId.eq(ws))
        .filter(batches::Column::State.eq("trashed"))
        .one(tx)
        .await?
        .ok_or_else(changed)?;
    let placements = nodes::Entity::find()
        .filter(nodes::Column::WorkspaceId.eq(ws))
        .filter(nodes::Column::TrashBatchId.eq(batch.id))
        .filter(nodes::Column::TrashRoot.eq(1))
        .filter(nodes::Column::State.eq("trashed"))
        .all(tx)
        .await?;
    if placements.len() as i64 != batch.root_count {
        return Err(changed());
    }
    for placement in &placements {
        let parent = node(tx, ws, placement.parent_id)
            .await?
            .ok_or_else(changed)?;
        if parent.kind != "directory" || parent.state != "active" {
            return Err(changed());
        }
        let key = match (&renamed, placement.id == row.id) {
            (Some((_, key)), true) => key.as_str(),
            _ => placement.name_key.as_str(),
        };
        if live_named(tx, ws, placement.parent_id, key)
            .await?
            .is_some()
        {
            return Err(if placement.id == row.id {
                code(StatusCode::CONFLICT, 102001, "files.restoreName", None)
            } else {
                changed()
            });
        }
    }
    if let Some((name, key)) = renamed {
        let mut active = row.clone().into_active_model();
        if row.kind == "file" {
            active.ext = sea_orm::Set(name::extension(&name));
        }
        active.name = sea_orm::Set(name);
        active.name_key = sea_orm::Set(key);
        active.update(tx).await?;
    }
    let now = crate::db::now();
    let restored = nodes::Entity::update_many()
        .col_expr(nodes::Column::State, Expr::value("active"))
        .col_expr(nodes::Column::LiveSlot, Expr::value(1))
        .col_expr(nodes::Column::TrashBatchId, Expr::value(0))
        .col_expr(nodes::Column::TrashRoot, Expr::value(0))
        .col_expr(
            nodes::Column::Revision,
            Expr::col(nodes::Column::Revision).add(1),
        )
        .col_expr(nodes::Column::UpdatedAt, Expr::value(now))
        .col_expr(nodes::Column::UpdatedBy, Expr::value(user))
        .filter(nodes::Column::WorkspaceId.eq(ws))
        .filter(nodes::Column::TrashBatchId.eq(batch.id))
        .filter(nodes::Column::State.eq("trashed"))
        .exec(tx)
        .await?;
    if restored.rows_affected as i64 != batch.node_count {
        return Err(changed());
    }
    batches::Entity::update_many()
        .col_expr(batches::Column::State, Expr::value("restored"))
        .col_expr(batches::Column::RestoredAt, Expr::value(now))
        .filter(batches::Column::Id.eq(batch.id))
        .exec(tx)
        .await?;
    bump(tx, ws).await?;
    node(tx, ws, row.id).await?.ok_or_else(changed)
}

/// The roots the caller sees, created on first use: the workspace's files and
/// the caller's own. Library uploads made before the tree existed join the
/// workspace root.
pub(crate) async fn roots(s: &AppState, scope: &Scope) -> FResult<Vec<nodes::Model>> {
    let ws = i64::from(scope.workspace_id);
    let user = i64::from(scope.user.id);
    let find = |kind: &'static str, owner: i64| {
        nodes::Entity::find()
            .filter(nodes::Column::WorkspaceId.eq(ws))
            .filter(nodes::Column::ParentId.eq(0))
            .filter(nodes::Column::Scope.eq(kind))
            .filter(nodes::Column::OwnerId.eq(owner))
    };
    let mut workspace = find("workspace", 0).one(&s.db).await?;
    let mut personal = find("personal", user).one(&s.db).await?;
    let orphans = orphan_library_files(&s.db, ws).await?;
    if workspace.is_none() || personal.is_none() || !orphans.is_empty() {
        let tx = crate::variables::transaction(s, scope.workspace_id).await?;
        for (kind, owner, slot) in [
            ("workspace", 0, &mut workspace),
            ("personal", user, &mut personal),
        ] {
            if let Some(found) = find(kind, owner).one(&tx).await? {
                *slot = Some(found);
                continue;
            }
            let now = crate::db::now();
            let id: i64 = s.next_id()?.into();
            let row = nodes::Model {
                id,
                workspace_id: ws,
                parent_id: 0,
                root_id: id,
                scope: kind.into(),
                owner_id: owner,
                kind: "directory".into(),
                name: String::new(),
                name_key: String::new(),
                ext: String::new(),
                current_version_id: 0,
                size: 0,
                mime: String::new(),
                revision: 1,
                state: "active".into(),
                live_slot: None,
                trash_batch_id: 0,
                trash_root: 0,
                created_by: user,
                created_at: now,
                updated_by: user,
                updated_at: now,
            };
            nodes::Entity::insert(row.clone().into_active_model())
                .exec(&tx)
                .await?;
            *slot = Some(row);
        }
        let root = workspace.clone().ok_or_else(invalid)?;
        for f in orphan_library_files(&tx, ws).await? {
            let mut n = 0;
            let (name, key) = loop {
                let candidate = if n == 0 {
                    name::sanitized(&f.name)
                } else {
                    name::numbered(&name::sanitized(&f.name), true, n)
                };
                let Some((name, key)) = name::portable(&candidate) else {
                    break (
                        format!("file-{}", f.id),
                        name::key(&format!("file-{}", f.id)),
                    );
                };
                if live_named(&tx, ws, root.id, &key).await?.is_none() {
                    break (name, key);
                }
                n += 1;
            };
            let mut row = new_node(
                s.next_id()?.into(),
                ws,
                &root,
                "file",
                name,
                key,
                f.owner_id,
                f.created_at,
            );
            row.updated_at = f.created_at;
            nodes::Entity::insert(row.clone().into_active_model())
                .exec(&tx)
                .await?;
            add_version(s, &tx, &row, &f, 0, f.owner_id).await?;
        }
        tx.commit().await?;
    }
    let mut out = Vec::new();
    if let Some(root) = workspace.filter(|r| allowed(scope, r, Action::Read)) {
        out.push(root);
    }
    if let Some(root) = personal.filter(|r| allowed(scope, r, Action::Read)) {
        out.push(root);
    }
    Ok(out)
}

/// Library uploads that are no node's version yet.
async fn orphan_library_files(conn: &impl ConnectionTrait, ws: i64) -> FResult<Vec<files::Model>> {
    let library = files::Entity::find()
        .filter(files::Column::WorkspaceId.eq(ws))
        .filter(files::Column::Origin.eq("library"))
        .order_by_asc(files::Column::CreatedAt)
        .all(conn)
        .await?;
    if library.is_empty() {
        return Ok(library);
    }
    let used: std::collections::HashSet<i64> = versions::Entity::find()
        .filter(versions::Column::WorkspaceId.eq(ws))
        .select_only()
        .column(versions::Column::FileId)
        .into_tuple::<i64>()
        .all(conn)
        .await?
        .into_iter()
        .collect();
    Ok(library
        .into_iter()
        .filter(|f| !used.contains(&f.id))
        .collect())
}

/// Version numbers and content file ids of the nodes' current contents.
async fn current_versions(
    conn: &impl ConnectionTrait,
    rows: &[nodes::Model],
) -> FResult<HashMap<i64, (i64, i64)>> {
    let ids: Vec<i64> = rows
        .iter()
        .filter(|r| r.current_version_id != 0)
        .map(|r| r.current_version_id)
        .collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(versions::Entity::find()
        .filter(versions::Column::Id.is_in(ids))
        .all(conn)
        .await?
        .into_iter()
        .map(|v| (v.id, (v.number, v.file_id)))
        .collect())
}

/// Where semantic search is with each content file.
async fn index_states(
    conn: &impl ConnectionTrait,
    ws: i64,
    files: Vec<i64>,
) -> FResult<HashMap<i64, String>> {
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    use crate::entities::knowledge_index as index;
    Ok(index::Entity::find()
        .filter(index::Column::WorkspaceId.eq(ws))
        .filter(index::Column::SourceKind.eq("file"))
        .filter(index::Column::SourceId.is_in(files))
        .all(conn)
        .await?
        .into_iter()
        .map(|i| (i.source_id, i.state))
        .collect())
}

/// A root shows its scope (`workspace`, `personal`), which clients name.
pub(crate) fn display_name(row: &nodes::Model) -> String {
    if row.parent_id == 0 {
        row.scope.clone()
    } else {
        row.name.clone()
    }
}

pub(crate) fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// How the browser shows nodes.
pub(crate) async fn views(
    conn: &impl ConnectionTrait,
    rows: &[nodes::Model],
) -> FResult<Vec<Value>> {
    let numbers = current_versions(conn, rows).await?;
    let indexed = index_states(
        conn,
        rows.first().map_or(0, |r| r.workspace_id),
        numbers.values().map(|(_, file)| *file).collect(),
    )
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let mut view = json!({
                "id": Id::from(r.id),
                "name": display_name(r),
                "kind": r.kind,
                "updated_at": iso(r.updated_at),
                "revision": r.revision,
            });
            if r.kind == "file" {
                view["size"] = json!(r.size);
                if !r.mime.is_empty() {
                    view["detected_type"] = json!(r.mime);
                }
                if !r.ext.is_empty() {
                    view["extension"] = json!(r.ext);
                }
                if let Some((number, file)) = numbers.get(&r.current_version_id) {
                    view["version"] = json!(number);
                    if let Some(state) = indexed.get(file) {
                        view["index_state"] = json!(state);
                    }
                }
            }
            if r.parent_id == 0 {
                view["scope"] = json!(r.scope);
                if r.owner_id != 0 {
                    view["principal_id"] = json!(Id::from(r.owner_id));
                }
            }
            view
        })
        .collect())
}
