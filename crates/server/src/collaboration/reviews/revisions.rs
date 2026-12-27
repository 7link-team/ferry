use super::{
    anchor::{self, Anchor, Comparison, Lost, Position, Side, State, Text},
    detail,
    entities::{result_review_comments as comments, result_review_revisions as revisions},
    rounds,
    service::{self, Subject},
    snapshot,
};
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    conversations::{files, worktrees},
    db,
    definitions::access,
    entities::{ai_chat_files as chat_files, ai_chat_messages as messages},
    error::{ApiError, Result, internal_fault},
    i18n::Message,
    snowflake::Id,
    state::AppState,
    variables,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REVISIONS: i32 = 100;

pub(super) fn conflict() -> ApiError {
    ApiError::localized(
        StatusCode::CONFLICT,
        Message::new("execution.versionConflict"),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoadRevision {
    pub(super) version: i64,
    pub(super) source_id: Option<Id>,
}

pub(super) async fn candidates(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    review: &super::entities::result_reviews::Model,
    previous: &revisions::Model,
    name: &str,
    explicit: Option<Id>,
) -> Result<Vec<chat_files::Model>> {
    let room = Id::from(review.conversation_id);
    let old = files::resolve(conn, scope.workspace_id, room, previous.source_id.into()).await?;
    let newer = |file: &chat_files::Model| {
        file.conversation_id == review.conversation_id
            && file.name == name
            && (file.created_at, file.id) > (old.created_at, old.id)
    };
    if let Some(id) = explicit {
        // Check the conversation before considering the file's content or metadata.
        files::resolve(conn, scope.workspace_id, room, id).await?;
        let file = service::eligible_file(conn, scope, id).await?;
        if !newer(&file) {
            return Err(conflict());
        }
        return Ok(vec![file]);
    }
    let Some(round) = rounds::newest(conn, review).await? else {
        return Ok(Vec::new());
    };
    let turns = rounds::reply_turns(conn, &round).await?;
    let replies = messages::Entity::find()
        .filter(messages::Column::WorkspaceId.eq(review.workspace_id))
        .filter(messages::Column::ConversationId.eq(room))
        .filter(messages::Column::Role.eq("assistant"))
        .filter(messages::Column::TurnId.is_in(turns))
        .filter(messages::Column::RetractedAt.is_null())
        .all(conn)
        .await?;
    let mut ids = std::collections::BTreeSet::new();
    for message in replies {
        let attachments: Vec<crate::conversations::Attachment> =
            serde_json::from_str(&message.attachments)
                .map_err(|_| internal_fault("invalid conversation message attachments"))?;
        ids.extend(
            attachments
                .into_iter()
                .filter_map(|attachment| attachment.file_id),
        );
    }
    Ok(chat_files::Entity::find()
        .filter(chat_files::Column::WorkspaceId.eq(review.workspace_id))
        .filter(chat_files::Column::ConversationId.eq(room))
        .filter(chat_files::Column::Id.is_in(ids))
        .all(conn)
        .await?
        .into_iter()
        .filter(newer)
        .collect())
}

pub(super) async fn load(
    s: &AppState,
    scope: &Scope,
    id: Id,
    input: &LoadRevision,
) -> Result<(StatusCode, Value)> {
    let read = access::snapshot(&s.db).await?;
    let scope = service::current_scope(&read, scope).await?;
    let (review, subject) = service::subject_review(&read, &scope, id).await?;
    service::writable(&scope, &review.subject_kind)?;
    if review.state != "open" || review.version != input.version {
        return Err(conflict());
    }
    let previous = service::newest_revision(&read, &review).await?;
    let was_hidden = service::hidden(&read, &review, &previous).await?;
    let source = match &subject {
        Subject::Document(_) | Subject::Worktree(_) if input.source_id.is_some() => {
            return Err(super::super::api::invalid());
        }
        Subject::Document(_) | Subject::Worktree(_) => None,
        Subject::File(file) => {
            let mut choices = candidates(
                &read,
                &scope,
                &review,
                &previous,
                &file.name,
                input.source_id,
            )
            .await?;
            if choices.len() != 1 {
                let response = if choices.is_empty() {
                    json!({"unchanged": true})
                } else {
                    choices.sort_by_key(|file| (file.created_at, file.id));
                    json!({"candidates": choices.iter().map(|file| json!({
                        "id": Id::from(file.id), "name": file.name, "created_at": file.created_at,
                    })).collect::<Vec<_>>()})
                };
                read.commit().await?;
                return Ok((StatusCode::OK, response));
            }
            choices.pop()
        }
    };
    let rows = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .all(&read)
        .await?;
    read.commit().await?;

    let backend = ArtifactStore::for_state(s).await?;
    let mut checked_tree = None;
    let current = match &subject {
        Subject::Document(doc) => snapshot::markdown(&doc.body)?,
        Subject::File(_) => {
            snapshot::file(s, &backend, source.as_ref().ok_or_else(conflict)?).await?
        }
        Subject::Worktree(tree) => {
            let (tree, diff) = worktrees::review_result_diff(s, &scope, tree).await?;
            checked_tree = Some(tree);
            snapshot::diff(&diff)?
        }
    };
    let unchanged = if checked_tree.is_some() {
        previous
            .source_key
            .split_once(':')
            .zip(current.source_key.split_once(':'))
            .is_some_and(|((_, old), (_, new))| old == new)
    } else {
        previous.content_hash == current.hash
    };
    if unchanged && checked_tree.is_none() {
        return Ok((StatusCode::OK, json!({"unchanged": true})));
    }
    if !unchanged && previous.number >= MAX_REVISIONS {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("resultReview.revisionLimit"),
        ));
    }
    let positions = if unchanged || rows.is_empty() {
        Vec::new()
    } else if was_hidden {
        rows.into_iter()
            .map(|row| (row, "lost", json!({"reason": Lost::Removed}).to_string()))
            .collect()
    } else {
        let old = snapshot::read_revision(s, &backend, &scope, id, &previous).await?;
        let new = current.text.clone();
        let is_diff = checked_tree.is_some();
        let previous_id = previous.id;
        tokio::task::spawn_blocking(move || {
            if is_diff {
                relocate_diff(&old, &new, rows, previous_id)
            } else {
                relocate(&old, &new, rows, previous_id)
            }
        })
        .await
        .map_err(|_| internal_fault("result review relocation task failed"))??
    };
    let asset = if unchanged {
        None
    } else {
        Some(snapshot::stage(s, &backend, &scope, &current).await?)
    };

    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, &scope).await?;
    let (review, subject) = service::subject_review(&tx, &scope, id).await?;
    service::writable(&scope, &review.subject_kind)?;
    if review.state != "open"
        || review.version != input.version
        || service::hidden(&tx, &review, &previous).await? != was_hidden
    {
        return Err(conflict());
    }
    match (&subject, &source) {
        (Subject::Document(doc), None) if snapshot::markdown(&doc.body)?.hash == current.hash => {}
        (Subject::File(file), Some(source)) => {
            let selected =
                candidates(&tx, &scope, &review, &previous, &file.name, input.source_id).await?;
            if !matches!(selected.as_slice(), [file] if file.id == source.id && file.asset_id == source.asset_id)
            {
                return Err(conflict());
            }
        }
        (Subject::Worktree(tree), None) => {
            worktrees::review_ready(tree)?;
            if checked_tree.as_ref() != Some(tree) {
                return Err(conflict());
            }
        }
        _ => return Err(conflict()),
    }
    let Some(asset) = asset else {
        tx.commit().await?;
        return Ok((StatusCode::OK, json!({"unchanged": true})));
    };
    let now = db::now();
    let actor = i64::from(scope.user.id);
    let revision_id = s.next_id()?;
    let revision = revisions::Model {
        id: revision_id.into(),
        workspace_id: review.workspace_id,
        review_id: review.id,
        number: previous.number + 1,
        source_id: source.as_ref().map_or(0, |file| file.id),
        source_key: current.source_key,
        content_hash: current.hash,
        asset_id: asset.into(),
        truncated: current.truncated,
        created_at: now,
        created_by: actor,
    };
    revisions::Entity::insert(revision.clone().into_active_model())
        .exec(&tx)
        .await?;
    snapshot::attach(s, &backend, &tx, scope.workspace_id, asset, revision_id).await?;
    let mut relocated = Vec::with_capacity(positions.len());
    for (row, state, payload) in positions {
        let version = row.version + 1;
        let mut update = row.into_active_model();
        update.position_revision_id = Set(revision.id);
        update.position_state = Set(state.into());
        update.position_json = Set(payload);
        update.version = Set(version);
        update.updated_at = Set(now);
        update.updated_by = Set(actor);
        let row = update.update(&tx).await?;
        relocated.push(row);
    }
    let relocated = detail::visible_comments(&tx, &review, &relocated).await?;
    let mut update = review.into_active_model();
    update.version = Set(input.version + 1);
    update.updated_at = Set(now);
    update.updated_by = Set(actor);
    update.update(&tx).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "update",
        "result-reviews",
        &id,
        json!({"revision": revision.number}),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        json!({"revision": detail::revision(&revision), "comments": relocated}),
    ))
}

fn relocate(
    old: &str,
    new: &str,
    rows: Vec<comments::Model>,
    previous_id: i64,
) -> Result<Vec<(comments::Model, &'static str, String)>> {
    let old = Text::markdown(old);
    let new = Text::markdown(new);
    let comparison = Comparison::new(&old, &new, false);
    relocate_rows(rows, previous_id, |_, from| {
        Ok((comparison.place(from), Some(&new)))
    })
}

fn relocate_diff(
    old: &str,
    new: &str,
    rows: Vec<comments::Model>,
    previous_id: i64,
) -> Result<Vec<(comments::Model, &'static str, String)>> {
    use std::collections::HashMap;
    let old = snapshot::parse_diff(old)?;
    let new = snapshot::parse_diff(new)?;
    let mut texts = HashMap::new();
    for file in &old.files {
        for side in [Side::Old, Side::New] {
            let pair = anchor::file_patch(&old, &file.path, side).and_then(|before| {
                anchor::file_patch(&new, &file.path, side)
                    .map(|after| (Text::patch(before, side), Text::patch(after, side)))
            });
            texts.insert((file.path.as_str(), side), pair);
        }
    }
    let comparisons: HashMap<_, _> = texts
        .iter()
        .map(|(key, pair)| {
            (
                *key,
                pair.as_ref().map(|(before, after)| {
                    (
                        Comparison::new(before, after, old.base_oid == new.base_oid),
                        after,
                    )
                }),
            )
        })
        .collect();
    relocate_rows(rows, previous_id, |at, from| {
        match comparisons.get(&(at.path.as_str(), at.side)) {
            Some(Ok((comparison, after))) => Ok((comparison.place(from), Some(*after))),
            Some(Err(reason)) => Ok((Position::Lost(**reason), None)),
            None => Err(internal_fault("invalid result review patch path")),
        }
    })
}

fn relocate_rows<'a>(
    rows: Vec<comments::Model>,
    previous_id: i64,
    place: impl Fn(&Anchor, Position) -> Result<(Position, Option<&'a Text<'a>>)>,
) -> Result<Vec<(comments::Model, &'static str, String)>> {
    rows.into_iter()
        .map(|row| {
            if row.anchor_kind != "lines" || row.position_revision_id != previous_id {
                return Err(internal_fault("invalid result review position revision"));
            }
            let (position, text, path) = match row.position_state.as_str() {
                "lost" => {
                    #[derive(Deserialize)]
                    struct LostPosition {
                        reason: Lost,
                    }
                    let stored: LostPosition = serde_json::from_str(&row.position_json)
                        .map_err(|_| internal_fault("invalid result review lost position"))?;
                    (Position::Lost(stored.reason), None, String::new())
                }
                state => {
                    let state = match state {
                        "exact" => State::Exact,
                        "moved" => State::Moved,
                        "changed" => State::Changed,
                        "manual" => State::Manual,
                        _ => return Err(internal_fault("invalid result review position state")),
                    };
                    let anchor: Anchor = serde_json::from_str(&row.position_json)
                        .map_err(|_| internal_fault("invalid result review line anchor"))?;
                    let (position, text) =
                        place(&anchor, Position::At(state, anchor.start, anchor.end))?;
                    (position, text, anchor.path)
                }
            };
            let (state, payload) = match position {
                Position::Lost(reason) => ("lost", json!({"reason": reason})),
                Position::At(state, start, end) => {
                    let anchor = text
                        .ok_or_else(|| internal_fault("missing result review text"))?
                        .cut(&path, start, end)
                        .map_err(|_| internal_fault("invalid result review relocated range"))?;
                    let state = match state {
                        State::Exact => "exact",
                        State::Moved => "moved",
                        State::Changed => "changed",
                        State::Manual => "manual",
                    };
                    (state, json!(anchor))
                }
            };
            Ok((row, state, payload.to_string()))
        })
        .collect()
}
