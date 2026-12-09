//! Links between work items: one blocks another, they relate, or one
//! duplicates another; and likely duplicates of a title, found by how many
//! character pairs the titles share, so it works without a model.
use std::collections::{HashMap, HashSet};

use axum::{extract::State, http::StatusCode};
use sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, Set};
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{find, live, record};
use super::model::Status;
use crate::{
    accounts::workspace::Scope,
    db,
    entities::{work_item_links as links, work_items as items},
    error::{ApiError, Json, Path, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};

pub(crate) const KINDS: [&str; 3] = ["blocks", "relates", "duplicates"];

fn link_invalid() -> ApiError {
    ApiError::localized(
        StatusCode::BAD_REQUEST,
        Message::new("collaboration.link_invalid"),
    )
}

fn brief(row: &items::Model) -> Value {
    json!({
        "id": Id::from(row.id), "number": row.number, "kind": row.kind,
        "title": row.title, "status": row.status, "iteration_id": Id::from(row.iteration_id),
    })
}

/// Links of the workspace touching any of `ids`, whose other end is live.
pub(crate) async fn touching(
    conn: &impl ConnectionTrait,
    workspace: Id,
    ids: &[i64],
) -> Result<Vec<links::Model>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(links::Entity::find()
        .filter(links::Column::WorkspaceId.eq(workspace))
        .filter(
            Condition::any()
                .add(links::Column::SourceId.is_in(ids.to_vec()))
                .add(links::Column::TargetId.is_in(ids.to_vec())),
        )
        .all(conn)
        .await?)
}

/// The item's links, each from this item's side: `outgoing` when this item is
/// the source (it blocks / duplicates the other), `incoming` otherwise.
pub async fn list(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let row = find(&s.db, scope.workspace_id, id).await?;
    let rows = touching(&s.db, scope.workspace_id, &[row.id]).await?;
    let others: Vec<i64> = rows
        .iter()
        .map(|l| {
            if l.source_id == row.id {
                l.target_id
            } else {
                l.source_id
            }
        })
        .collect();
    let items: HashMap<i64, items::Model> = live(scope.workspace_id)
        .filter(items::Column::Id.is_in(others))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|i| (i.id, i))
        .collect();
    let out: Vec<Value> = rows
        .iter()
        .filter_map(|l| {
            let outgoing = l.source_id == row.id;
            let other = items.get(if outgoing { &l.target_id } else { &l.source_id })?;
            Some(json!({
                "id": Id::from(l.id), "kind": l.kind,
                "direction": if outgoing { "outgoing" } else { "incoming" },
                "item": brief(other),
            }))
        })
        .collect();
    Ok(Json(json!({"items": out})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkBody {
    kind: String,
    /// The other item. For `blocks` and `duplicates`, this item is the source
    /// unless `incoming` is set (the other item blocks / duplicates this one).
    target_id: Id,
    #[serde(default)]
    incoming: bool,
}

/// Whether `from` already (transitively) blocks `to`.
async fn blocks_path(
    conn: &impl ConnectionTrait,
    workspace: Id,
    from: i64,
    to: i64,
) -> Result<bool> {
    let all = links::Entity::find()
        .filter(links::Column::WorkspaceId.eq(workspace))
        .filter(links::Column::Kind.eq("blocks"))
        .all(conn)
        .await?;
    let mut next: HashMap<i64, Vec<i64>> = HashMap::new();
    for l in &all {
        next.entry(l.source_id).or_default().push(l.target_id);
    }
    let (mut seen, mut stack) = (HashSet::new(), vec![from]);
    while let Some(at) = stack.pop() {
        if at == to {
            return Ok(true);
        }
        if seen.insert(at) {
            stack.extend(next.get(&at).into_iter().flatten().copied());
        }
    }
    Ok(false)
}

pub async fn create(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(body): Json<LinkBody>,
) -> Result<(StatusCode, Json<Value>)> {
    scope.require("collaboration.update")?;
    if !KINDS.contains(&body.kind.as_str()) {
        return Err(link_invalid());
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    let other = find(&tx, scope.workspace_id, body.target_id)
        .await
        .map_err(|_| link_invalid())?;
    if other.id == row.id {
        return Err(link_invalid());
    }
    let (source, target) = if body.incoming && body.kind != "relates" {
        (&other, &row)
    } else {
        (&row, &other)
    };
    // One link per pair and kind; `relates` has no direction.
    let existing = touching(&tx, scope.workspace_id, &[row.id]).await?;
    if existing.iter().any(|l| {
        l.kind == body.kind
            && ((l.source_id == source.id && l.target_id == target.id)
                || (body.kind == "relates" && l.source_id == target.id && l.target_id == source.id))
    }) {
        return Err(link_invalid());
    }
    if body.kind == "blocks" && blocks_path(&tx, scope.workspace_id, target.id, source.id).await? {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("collaboration.link_cycle"),
        ));
    }
    let by = i64::from(scope.user.id);
    let link = links::Model {
        id: i64::from(s.next_id()?),
        workspace_id: i64::from(scope.workspace_id),
        source_id: source.id,
        target_id: target.id,
        kind: body.kind.clone(),
        created_at: db::now(),
        created_by: by,
    };
    links::Entity::insert(links::ActiveModel {
        id: Set(link.id),
        workspace_id: Set(link.workspace_id),
        source_id: Set(link.source_id),
        target_id: Set(link.target_id),
        kind: Set(link.kind.clone()),
        created_at: Set(link.created_at),
        created_by: Set(by),
    })
    .exec(&tx)
    .await?;
    for (me, them, direction) in [(source, target, "outgoing"), (target, source, "incoming")] {
        record(&s, &tx, me, "linked", json!({"kind": link.kind, "direction": direction, "number": them.number, "title": them.title}), by).await?;
    }
    tx.commit().await?;
    let outgoing = link.source_id == row.id;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": Id::from(link.id), "kind": link.kind,
            "direction": if outgoing { "outgoing" } else { "incoming" },
            "item": brief(&other),
        })),
    ))
}

pub async fn remove(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id, link)): Path<(String, Id, Id)>,
) -> Result<StatusCode> {
    scope.require("collaboration.update")?;
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let row = find(&tx, scope.workspace_id, id).await?;
    let found = links::Entity::find_by_id(i64::from(link))
        .filter(links::Column::WorkspaceId.eq(scope.workspace_id))
        .one(&tx)
        .await?
        .filter(|l| l.source_id == row.id || l.target_id == row.id)
        .ok_or_else(ApiError::missing)?;
    links::Entity::delete_by_id(found.id).exec(&tx).await?;
    let by = i64::from(scope.user.id);
    let other_id = if found.source_id == row.id {
        found.target_id
    } else {
        found.source_id
    };
    if let Ok(other) = find(&tx, scope.workspace_id, Id::from(other_id)).await {
        record(
            &s,
            &tx,
            &row,
            "unlinked",
            json!({"kind": found.kind, "number": other.number, "title": other.title}),
            by,
        )
        .await?;
        record(
            &s,
            &tx,
            &other,
            "unlinked",
            json!({"kind": found.kind, "number": row.number, "title": row.title}),
            by,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- duplicates

/// Lower-cased character pairs of a title (single characters for one-letter
/// words), ignoring spaces and punctuation, so Chinese and English both work.
fn pairs(text: &str) -> HashSet<(char, char)> {
    let chars: Vec<char> = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let mut out: HashSet<(char, char)> = chars.windows(2).map(|w| (w[0], w[1])).collect();
    if chars.len() == 1 {
        out.insert((chars[0], ' '));
    }
    out
}

/// Dice similarity of two titles' character pairs, 0..=1.
pub(crate) fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (pairs(a), pairs(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()) as f64
}

/// How alike titles must be to suggest a duplicate.
const SIMILAR: f64 = 0.5;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimilarQuery {
    #[serde(default)]
    q: String,
    /// The item itself while editing, left out of the results.
    #[serde(default)]
    exclude: Option<Id>,
}

/// Open items whose titles look like `q`, best first: likely duplicates to
/// check before creating another.
pub async fn similar(
    State(s): State<AppState>,
    scope: Scope,
    Query(query): Query<SimilarQuery>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let q = query.q.trim();
    if q.chars().count() < 2 {
        return Ok(Json(json!({"items": []})));
    }
    let exclude = query.exclude.map(i64::from).unwrap_or(0);
    let mut hits: Vec<(f64, items::Model)> = live(scope.workspace_id)
        .all(&s.db)
        .await?
        .into_iter()
        .filter(|i| i.id != exclude && !Status::parse(&i.status).finished())
        .map(|i| (similarity(q, &i.title), i))
        .filter(|(score, _)| *score >= SIMILAR)
        .collect();
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(Json(json!({"items": hits.iter().take(5).map(|(score, i)| {
        let mut v = brief(i);
        v["score"] = json!((score * 100.0).round() as i64);
        v
    }).collect::<Vec<_>>()})))
}

// ---------------------------------------------------------------- roadmap

/// Iteration-to-iteration dependencies for the roadmap: an open item in
/// `from` blocks an open item in `to`. `conflict` when `to` starts on or
/// before `from` ends, so the blocked work is planned before its blocker.
pub(crate) async fn iteration_dependencies(
    conn: &impl ConnectionTrait,
    workspace: Id,
    iterations: &HashMap<i64, (String, String)>,
) -> Result<Vec<Value>> {
    let blocks = links::Entity::find()
        .filter(links::Column::WorkspaceId.eq(workspace))
        .filter(links::Column::Kind.eq("blocks"))
        .all(conn)
        .await?;
    if blocks.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = blocks
        .iter()
        .flat_map(|l| [l.source_id, l.target_id])
        .collect();
    let rows: HashMap<i64, items::Model> = live(workspace)
        .filter(items::Column::Id.is_in(ids))
        .all(conn)
        .await?
        .into_iter()
        .map(|i| (i.id, i))
        .collect();
    let mut pairs: HashMap<(i64, i64), (u64, bool)> = HashMap::new();
    for l in &blocks {
        let (Some(a), Some(b)) = (rows.get(&l.source_id), rows.get(&l.target_id)) else {
            continue;
        };
        if a.iteration_id == 0 || b.iteration_id == 0 || a.iteration_id == b.iteration_id {
            continue;
        }
        if Status::parse(&b.status).finished() {
            continue;
        }
        let (Some(from), Some(to)) = (
            iterations.get(&a.iteration_id),
            iterations.get(&b.iteration_id),
        ) else {
            continue;
        };
        let open = !Status::parse(&a.status).finished();
        let entry = pairs.entry((a.iteration_id, b.iteration_id)).or_default();
        entry.0 += 1;
        entry.1 |= open && to.0 <= from.1;
    }
    let mut out: Vec<Value> = pairs
        .into_iter()
        .map(|((from, to), (count, conflict))| json!({"from": Id::from(from), "to": Id::from(to), "count": count, "conflict": conflict}))
        .collect();
    out.sort_by_key(|v| v["from"].to_string() + &v["to"].to_string());
    Ok(out)
}
