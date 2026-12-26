//! Knowledge search: keyword search always, and semantic search when the
//! workspace has picked an embedding model (an OpenAI-protocol connection's
//! `/embeddings`). Published documents and text files in the library are
//! split into chunks and embedded in the background; a query is matched by
//! cosine similarity in the server, so it works on every database.
use super::api::invalid;
use super::knowledge::{Access, store};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    db,
    entities::{
        ai_providers as providers, collab_files as files, knowledge_chunks as chunks,
        knowledge_docs as docs, knowledge_index as index, knowledge_settings as settings,
    },
    error::{ApiError, Json, Query, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use base64::Engine;
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::HashMap;

/// Characters per chunk and the overlap between neighbours.
const CHUNK: usize = 800;
const OVERLAP: usize = 120;
/// Inputs per embedding request.
const BATCH: usize = 16;
/// Sources indexed per workspace per pass.
const PER_PASS: usize = 8;
/// Text files larger than this are not read.
const MAX_FILE: i64 = 1024 * 1024;
/// Office documents and PDFs larger than this are not read.
const MAX_DOCUMENT: i64 = 30 * 1024 * 1024;
/// A failed source is tried again after an hour.
const RETRY_MS: i64 = 60 * 60 * 1000;
/// Chunks scanned per page when ranking.
const SCAN_PAGE: u64 = 2000;

fn search_failed(detail: impl Into<String>) -> ApiError {
    ApiError::localized(
        StatusCode::BAD_GATEWAY,
        Message::new("collaboration.embedding_failed").with("detail", detail.into()),
    )
}

// ---------------------------------------------------------------- text

/// Splits text into overlapping pieces of about `CHUNK` characters,
/// preferring paragraph breaks.
pub(crate) fn split(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, out: &mut Vec<String>| {
        let piece = current.trim();
        if !piece.is_empty() {
            out.push(piece.to_owned());
        }
        current.clear();
    };
    for paragraph in text.split("\n\n") {
        let chars: Vec<char> = paragraph.chars().collect();
        if chars.len() > CHUNK {
            flush(&mut current, &mut out);
            let mut start = 0;
            while start < chars.len() {
                let end = (start + CHUNK).min(chars.len());
                out.push(
                    chars[start..end]
                        .iter()
                        .collect::<String>()
                        .trim()
                        .to_owned(),
                );
                if end == chars.len() {
                    break;
                }
                start = end - OVERLAP;
            }
            continue;
        }
        if current.chars().count() + chars.len() + 2 > CHUNK {
            flush(&mut current, &mut out);
        }
        if !current.is_empty() {
            current.push_str("\n\n");
        }
        current.push_str(paragraph);
    }
    flush(&mut current, &mut out);
    out.retain(|c| !c.is_empty());
    out
}

fn hash(text: &str) -> String {
    hex::encode(sha2::Sha256::digest(text.as_bytes()))
}

fn encode(vector: &[f32]) -> String {
    let bytes: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn decode(text: &str) -> Vec<f32> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap_or_default()
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

pub(crate) fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

// ---------------------------------------------------------------- embedding

/// The workspace's embedding model, when semantic search is on.
async fn configured(
    conn: &impl ConnectionTrait,
    workspace: i64,
) -> Result<Option<settings::Model>> {
    Ok(settings::Entity::find_by_id(workspace)
        .one(conn)
        .await?
        .filter(|c| c.provider_id != 0 && !c.model.is_empty()))
}

/// Embeds `inputs` with the workspace's model, in order.
pub(crate) async fn embed(
    s: &AppState,
    workspace: i64,
    config: &settings::Model,
    inputs: &[String],
) -> Result<Vec<Vec<f32>>> {
    let provider = providers::Entity::find_by_id(config.provider_id)
        .filter(providers::Column::WorkspaceId.eq(workspace))
        .one(&s.db)
        .await?
        .ok_or_else(|| search_failed("connection missing"))?;
    if provider.protocol != "openai" {
        return Err(search_failed("connection is not OpenAI protocol"));
    }
    let (_, _, key) =
        crate::credentials::unseal_ai(s, &Id::from(workspace), &Id::from(provider.credential_id))
            .await?;
    let policy = crate::accounts::resource_policy::load(&s.db).await?;
    let client = crate::accounts::resource_policy::http(&policy)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|_| search_failed("client"))?;
    let url = format!("{}/embeddings", provider.base_url.trim_end_matches('/'));
    let response = client
        .post(url)
        .bearer_auth(key)
        .json(&json!({"model": config.model, "input": inputs}))
        .send()
        .await
        .map_err(|e| search_failed(format!("unreachable: {}", e.without_url())))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| search_failed("unreadable reply"))?;
    if !status.is_success() {
        let text: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
        return Err(search_failed(format!("HTTP {}: {text}", status.as_u16())));
    }
    let data: Value =
        serde_json::from_slice(&bytes).map_err(|_| search_failed("reply is not JSON"))?;
    let mut rows: Vec<(u64, Vec<f32>)> = data["data"]
        .as_array()
        .ok_or_else(|| search_failed("reply has no data"))?
        .iter()
        .map(|row| {
            let vector = row["embedding"]
                .as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(|x| x.as_f64())
                        .map(|x| x as f32)
                        .collect()
                })
                .unwrap_or_default();
            (row["index"].as_u64().unwrap_or(0), vector)
        })
        .collect();
    rows.sort_by_key(|r| r.0);
    if rows.len() != inputs.len() || rows.iter().any(|r| r.1.is_empty()) {
        return Err(search_failed("reply does not match the inputs"));
    }
    Ok(rows.into_iter().map(|r| r.1).collect())
}

// ---------------------------------------------------------------- indexing

/// Drops what is indexed for a source (deleted, unpublished).
pub(crate) async fn forget(
    conn: &impl ConnectionTrait,
    workspace: i64,
    kind: &str,
    id: i64,
) -> Result<()> {
    chunks::Entity::delete_many()
        .filter(chunks::Column::WorkspaceId.eq(workspace))
        .filter(chunks::Column::SourceKind.eq(kind))
        .filter(chunks::Column::SourceId.eq(id))
        .exec(conn)
        .await?;
    index::Entity::delete_many()
        .filter(index::Column::WorkspaceId.eq(workspace))
        .filter(index::Column::SourceKind.eq(kind))
        .filter(index::Column::SourceId.eq(id))
        .exec(conn)
        .await?;
    Ok(())
}

struct Source {
    kind: &'static str,
    id: i64,
    hash: String,
    /// None: not readable as text (recorded, never embedded).
    text: Option<String>,
}

async fn record(
    s: &AppState,
    workspace: i64,
    source: &Source,
    model: &str,
    state: &str,
    error: &str,
    pieces: &[(String, Vec<f32>)],
) -> Result<()> {
    let tx = crate::variables::transaction(s, workspace.into()).await?;
    forget(&tx, workspace, source.kind, source.id).await?;
    for (seq, (text, vector)) in pieces.iter().enumerate() {
        chunks::Entity::insert(
            chunks::Model {
                id: s.next_id()?.into(),
                workspace_id: workspace,
                source_kind: source.kind.into(),
                source_id: source.id,
                seq: seq as i64,
                text: text.clone(),
                embedding: encode(vector),
                model: model.into(),
            }
            .into_active_model(),
        )
        .exec(&tx)
        .await?;
    }
    index::Entity::insert(
        index::Model {
            id: s.next_id()?.into(),
            workspace_id: workspace,
            source_kind: source.kind.into(),
            source_id: source.id,
            hash: source.hash.clone(),
            model: model.into(),
            state: state.into(),
            error: error.chars().take(500).collect(),
            chunks: pieces.len() as i64,
            updated_at: db::now(),
        }
        .into_active_model(),
    )
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Sources whose text, or the model, changed since they were indexed.
async fn stale(s: &AppState, config: &settings::Model) -> Result<Vec<Source>> {
    let ws = config.workspace_id;
    let known: HashMap<(String, i64), index::Model> = index::Entity::find()
        .filter(index::Column::WorkspaceId.eq(ws))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|i| ((i.source_kind.clone(), i.source_id), i))
        .collect();
    let now = db::now();
    let due = |kind: &str, id: i64, hash: &str| match known.get(&(kind.to_owned(), id)) {
        None => true,
        Some(i) => {
            i.hash != hash
                || i.model != config.model
                || (i.state == "failed" && now - i.updated_at > RETRY_MS)
        }
    };
    let mut out = Vec::new();
    for d in docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(ws))
        .filter(docs::Column::DeletedAt.eq(0))
        .filter(docs::Column::Kind.eq("doc"))
        .filter(docs::Column::Status.eq(""))
        .all(&s.db)
        .await?
    {
        let text = format!("{}\n\n{}", d.title, d.body);
        let h = hash(&text);
        if due("doc", d.id, &h) {
            out.push(Source {
                kind: "doc",
                id: d.id,
                hash: h,
                text: Some(text),
            });
            if out.len() >= PER_PASS {
                return Ok(out);
            }
        }
    }
    let backend = ArtifactStore::for_state(s).await?;
    let stale = super::files::stale_library_files(&s.db, ws).await?;
    for f in files::Entity::find()
        .filter(files::Column::WorkspaceId.eq(ws))
        .order_by_desc(files::Column::CreatedAt)
        .all(&s.db)
        .await?
    {
        // Old versions and files in the recycle bin are not searched.
        if stale.contains(&f.id) {
            continue;
        }
        // A file's bytes never change: its asset identifies its text.
        let h = format!("asset:{}", f.asset_id);
        if !due("file", f.id, &h) {
            continue;
        }
        let format = super::extract::format(&f.name, &f.mime);
        let limit = if format == Some(super::extract::Format::Text) {
            MAX_FILE
        } else {
            MAX_DOCUMENT
        };
        let text = match format {
            Some(format) if f.size <= limit => {
                match store(s, &backend).read_file(&s.db, ws, f.asset_id).await {
                    Ok(file) => {
                        // Parsing documents is CPU work; keep it off the runtime.
                        tokio::task::spawn_blocking(move || {
                            std::fs::read(file.path())
                                .ok()
                                .and_then(|bytes| super::extract::text(format, &bytes))
                        })
                        .await
                        .ok()
                        .flatten()
                        .map(|text| format!("{}\n\n{text}", f.name))
                    }
                    Err(_) => None,
                }
            }
            _ => None,
        };
        out.push(Source {
            kind: "file",
            id: f.id,
            hash: h,
            text,
        });
        if out.len() >= PER_PASS {
            break;
        }
    }
    Ok(out)
}

/// One indexing pass over every workspace with semantic search on.
pub(crate) async fn index_pass(s: &AppState) -> Result<()> {
    for config in settings::Entity::find()
        .filter(settings::Column::ProviderId.ne(0))
        .filter(settings::Column::Model.ne(""))
        .all(&s.db)
        .await?
    {
        let ws = config.workspace_id;
        for source in stale(s, &config).await? {
            if !s.scheduler.claiming() {
                return Ok(());
            }
            let Some(text) = &source.text else {
                record(s, ws, &source, &config.model, "unsupported", "", &[]).await?;
                continue;
            };
            let pieces = split(text);
            let mut embedded = Vec::with_capacity(pieces.len());
            let mut failure = None;
            for batch in pieces.chunks(BATCH) {
                match embed(s, ws, &config, batch).await {
                    Ok(vectors) => embedded.extend(batch.iter().cloned().zip(vectors)),
                    Err(error) => {
                        failure = Some(error.1);
                        break;
                    }
                }
            }
            match failure {
                Some(error) => {
                    tracing::warn!(workspace = ws, source = source.id, %error, "Knowledge indexing failed");
                    record(s, ws, &source, &config.model, "failed", &error, &[]).await?;
                    // The connection is likely down; try again next pass.
                    break;
                }
                None => record(s, ws, &source, &config.model, "ready", "", &embedded).await?,
            }
        }
    }
    Ok(())
}

/// Indexes in the background until the server drains.
pub(crate) async fn indexer(s: AppState, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = tick.tick() => {
                if let Err(error) = index_pass(&s).await {
                    tracing::warn!(error = %error.1, "Knowledge indexing pass failed");
                }
            }
        }
    }
}

// ---------------------------------------------------------------- settings

pub async fn get_settings(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let ws = i64::from(scope.workspace_id);
    let config = settings::Entity::find_by_id(ws).one(&s.db).await?;
    let connections: Vec<Value> = providers::Entity::find()
        .filter(providers::Column::WorkspaceId.eq(ws))
        .filter(providers::Column::Protocol.eq("openai"))
        .order_by_asc(providers::Column::Name)
        .all(&s.db)
        .await?
        .iter()
        .map(|p| json!({"id": Id::from(p.id), "name": p.name}))
        .collect();
    let mut counts: HashMap<String, i64> = HashMap::new();
    for (state, n) in index::Entity::find()
        .select_only()
        .column(index::Column::State)
        .column_as(index::Column::Id.count(), "n")
        .filter(index::Column::WorkspaceId.eq(ws))
        .group_by(index::Column::State)
        .into_tuple::<(String, i64)>()
        .all(&s.db)
        .await?
    {
        counts.insert(state, n);
    }
    let chunk_count = chunks::Entity::find()
        .filter(chunks::Column::WorkspaceId.eq(ws))
        .count(&s.db)
        .await?;
    let last_error = index::Entity::find()
        .filter(index::Column::WorkspaceId.eq(ws))
        .filter(index::Column::State.eq("failed"))
        .order_by_desc(index::Column::UpdatedAt)
        .one(&s.db)
        .await?
        .map(|i| i.error);
    Ok(Json(json!({
        "enabled": config.as_ref().is_some_and(|c| c.provider_id != 0 && !c.model.is_empty()),
        "provider_id": Id::from(config.as_ref().map_or(0, |c| c.provider_id)),
        "model": config.as_ref().map_or("", |c| c.model.as_str()),
        "connections": connections,
        "can_manage": scope.require("workspace.manage").is_ok(),
        "stats": {
            "ready": counts.get("ready").copied().unwrap_or(0),
            "failed": counts.get("failed").copied().unwrap_or(0),
            "unsupported": counts.get("unsupported").copied().unwrap_or(0),
            "chunks": chunk_count,
            "last_error": last_error,
        },
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsBody {
    /// "0" turns semantic search off.
    provider_id: Id,
    #[serde(default)]
    model: String,
}

/// Picks the embedding model; it is tried once before it is saved.
pub async fn put_settings(
    State(s): State<AppState>,
    scope: Scope,
    Json(body): Json<SettingsBody>,
) -> Result<Json<Value>> {
    scope.require("workspace.manage")?;
    let ws = i64::from(scope.workspace_id);
    let model = body.model.trim().to_owned();
    let provider = i64::from(body.provider_id);
    if provider != 0 && (model.is_empty() || model.chars().count() > 200) {
        return Err(invalid());
    }
    let config = settings::Model {
        workspace_id: ws,
        provider_id: provider,
        model: if provider == 0 { String::new() } else { model },
        updated_at: db::now(),
        updated_by: scope.user.id.into(),
    };
    if provider != 0 {
        embed(&s, ws, &config, &["ping".to_owned()]).await?;
    }
    settings::Entity::delete_by_id(ws).exec(&s.db).await?;
    settings::Entity::insert(config.into_active_model())
        .exec(&s.db)
        .await?;
    get_settings(State(s), scope).await
}

// ---------------------------------------------------------------- search

#[derive(Deserialize)]
pub struct SearchParams {
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Default)]
struct Hit {
    title: String,
    snippet: String,
    semantic: f32,
    keyword: f32,
}

/// Documents and files matching `q`: by meaning when semantic search is on,
/// and by the words in titles, bodies and file names. Restricted documents
/// only reach those who may read them; drafts are never returned.
pub async fn search(
    State(s): State<AppState>,
    scope: Scope,
    Query(params): Query<SearchParams>,
) -> Result<Json<Value>> {
    scope.require("collaboration.read")?;
    let q = params.q.trim();
    if q.is_empty() || q.chars().count() > 500 {
        return Err(invalid());
    }
    let limit = params.limit.unwrap_or(10).clamp(1, 50);
    let ws = i64::from(scope.workspace_id);
    let access = Access::load(&s.db, &scope).await?;
    let mut hits: HashMap<(&'static str, i64), Hit> = HashMap::new();

    // Words: every word in the title or body (documents), or in the name (files).
    let words: Vec<String> = q
        .split_whitespace()
        .take(8)
        .map(str::to_lowercase)
        .collect();
    let mut found = docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(ws))
        .filter(docs::Column::DeletedAt.eq(0))
        .filter(docs::Column::Kind.eq("doc"))
        .filter(docs::Column::Status.eq(""));
    for word in &words {
        let pattern = format!("%{word}%");
        found = found.filter(
            sea_orm::Condition::any()
                .add(docs::Column::Title.like(pattern.clone()))
                .add(docs::Column::Body.like(pattern)),
        );
    }
    for d in found
        .order_by_desc(docs::Column::UpdatedAt)
        .limit(100)
        .all(&s.db)
        .await?
    {
        let title = d.title.to_lowercase();
        let in_title = words.iter().filter(|w| title.contains(w.as_str())).count();
        hits.insert(
            ("doc", d.id),
            Hit {
                snippet: super::knowledge::snippet(&d.body, &words[0]),
                title: d.title,
                keyword: 0.3 + 0.1 * in_title as f32,
                ..Default::default()
            },
        );
    }
    // Library files by their name in the tree; attachments by upload name.
    for (id, name) in super::files::named(&s.db, &scope, &words).await? {
        hits.insert(
            ("file", id),
            Hit {
                title: name,
                keyword: 0.3,
                ..Default::default()
            },
        );
    }
    let mut named = files::Entity::find()
        .filter(files::Column::WorkspaceId.eq(ws))
        .filter(files::Column::Origin.ne("library"));
    for word in &words {
        named = named.filter(files::Column::Name.like(format!("%{word}%")));
    }
    for f in named.limit(50).all(&s.db).await? {
        hits.insert(
            ("file", f.id),
            Hit {
                title: f.name,
                keyword: 0.3,
                ..Default::default()
            },
        );
    }

    // Meaning: the closest chunks, best chunk per source.
    let config = configured(&s.db, ws).await?;
    let mut mode = "keyword";
    if let Some(config) = &config {
        let query = embed(&s, ws, config, &[q.to_owned()]).await?.remove(0);
        mode = "hybrid";
        let mut best: HashMap<(&'static str, i64), (f32, String)> = HashMap::new();
        let mut page = 0;
        loop {
            let rows = chunks::Entity::find()
                .filter(chunks::Column::WorkspaceId.eq(ws))
                .filter(chunks::Column::Model.eq(config.model.as_str()))
                .order_by_asc(chunks::Column::Id)
                .offset(page * SCAN_PAGE)
                .limit(SCAN_PAGE)
                .all(&s.db)
                .await?;
            let last = rows.len() < SCAN_PAGE as usize;
            for c in rows {
                let score = cosine(&query, &decode(&c.embedding));
                let kind = if c.source_kind == "doc" {
                    "doc"
                } else {
                    "file"
                };
                let entry = best
                    .entry((kind, c.source_id))
                    .or_insert((f32::MIN, String::new()));
                if score > entry.0 {
                    *entry = (score, c.text);
                }
            }
            if last {
                break;
            }
            page += 1;
        }
        let mut ranked: Vec<_> = best.into_iter().collect();
        ranked.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        ranked.truncate(limit * 3);
        for ((kind, id), (score, text)) in ranked {
            let hit = hits.entry((kind, id)).or_default();
            hit.semantic = score.max(0.0);
            if hit.snippet.is_empty() {
                hit.snippet = text.chars().take(200).collect();
            }
        }
    }

    // Titles for semantic-only hits; drop what the caller may not read.
    let doc_ids: Vec<i64> = hits.keys().filter(|k| k.0 == "doc").map(|k| k.1).collect();
    let live_docs: HashMap<i64, String> = docs::Entity::find()
        .filter(docs::Column::WorkspaceId.eq(ws))
        .filter(docs::Column::DeletedAt.eq(0))
        .filter(docs::Column::Status.eq(""))
        .filter(docs::Column::Id.is_in(doc_ids))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|d| (d.id, d.title))
        .collect();
    let file_ids: Vec<i64> = hits.keys().filter(|k| k.0 == "file").map(|k| k.1).collect();
    let mut live_files: HashMap<i64, String> = files::Entity::find()
        .filter(files::Column::WorkspaceId.eq(ws))
        .filter(files::Column::Origin.ne("library"))
        .filter(files::Column::Id.is_in(file_ids.clone()))
        .all(&s.db)
        .await?
        .into_iter()
        .map(|f| (f.id, f.name))
        .collect();
    // Library files only while current in a folder the caller reads.
    live_files.extend(super::files::live_names(&s.db, &scope, &file_ids).await?);
    let mut out: Vec<Value> = hits
        .into_iter()
        .filter_map(|((kind, id), hit)| {
            let title = match kind {
                "doc" if access.reads(id) => live_docs.get(&id)?,
                "file" => live_files.get(&id)?,
                _ => return None,
            };
            let score = hit.semantic + hit.keyword;
            let matched: Vec<&str> = [
                (hit.semantic > 0.0).then_some("meaning"),
                (hit.keyword > 0.0).then_some("words"),
            ]
            .into_iter()
            .flatten()
            .collect();
            Some(json!({
                "kind": kind,
                "id": Id::from(id),
                "title": if hit.title.is_empty() { title.clone() } else { hit.title },
                "snippet": hit.snippet,
                "score": (score * 1000.0).round() / 1000.0,
                "matched": matched,
                "url": (kind == "file").then(|| format!("/api/workspaces/{ws}/collaboration-files/{id}")),
            }))
        })
        .collect();
    out.sort_by(|a, b| {
        b["score"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["score"].as_f64().unwrap_or(0.0))
    });
    out.truncate(limit);
    Ok(Json(json!({"mode": mode, "items": out})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_paragraphs_and_overlaps_long_ones() {
        let short = "a\n\nb";
        assert_eq!(split(short), ["a\n\nb"]);
        let long = "x".repeat(2000);
        let parts = split(&long);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.chars().count() <= CHUNK));
        let paragraphs = vec!["y".repeat(500); 3].join("\n\n");
        assert_eq!(split(&paragraphs).len(), 3);
    }

    #[test]
    fn vectors_round_trip_and_compare() {
        let v = vec![0.5f32, -1.0, 2.0];
        assert_eq!(decode(&encode(&v)), v);
        assert!((cosine(&v, &v) - 1.0).abs() < 1e-6);
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
    }

    #[test]
    fn reads_text_files_only() {
        let readable = |name, mime| super::super::extract::format(name, mime).is_some();
        assert!(readable("notes.md", "application/octet-stream"));
        assert!(readable("a.bin", "text/plain"));
        assert!(!readable("photo.png", "image/png"));
        assert!(readable("report.pdf", "application/pdf"));
        assert!(!readable("old.doc", "application/msword"));
    }
}
