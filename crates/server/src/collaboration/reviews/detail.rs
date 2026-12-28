use super::{
    anchor::{self, Anchor, Lost, Side},
    entities::{
        result_review_comments as comments, result_review_revisions as revisions,
        result_reviews as reviews,
    },
    revisions as versions, rounds,
    service::{self, Subject},
    snapshot,
};
use crate::{
    accounts::workspace::Scope,
    collaboration::api as work_items,
    entities::work_items as items,
    error::{Result, internal_fault},
    snowflake::Id,
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder};
use serde::Deserialize;
use serde_json::{Value, json};

/// The caller resolves document access in the same read snapshot used here.
pub(super) async fn detail(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    review: &reviews::Model,
    subject: &Subject,
    known_version: Option<i64>,
) -> Result<Value> {
    let revision_rows = revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id))
        .order_by_asc(revisions::Column::Number)
        .all(conn)
        .await?;
    let newest = revision_rows
        .last()
        .ok_or_else(|| internal_fault("result review without a revision"))?;
    let hidden = service::hidden_revisions(conn, review, &revision_rows).await?;
    let hidden_numbers: Vec<_> = revision_rows
        .iter()
        .filter(|row| hidden.contains(&row.id))
        .map(|row| row.number)
        .collect();
    let source_changed = match subject {
        Subject::Document(doc) => {
            Some(newest.content_hash != snapshot::content_hash(&anchor::normalize(&doc.body)))
        }
        Subject::File(file) if review.state == "open" => Some(
            !versions::candidates(conn, scope, review, newest, &file.name, None)
                .await?
                .is_empty(),
        ),
        Subject::File(_) => Some(false),
        Subject::Worktree(_) => None,
    };
    if known_version == Some(review.version) {
        return Ok(json!({
            "version": review.version,
            "unchanged": true,
            "turn_state": rounds::turn_state(conn, review).await?,
            "source_changed": source_changed,
            "hidden_revisions": hidden_numbers,
        }));
    }

    let comment_rows = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .order_by_asc(comments::Column::Number)
        .all(conn)
        .await?;
    let authors = rounds::names(
        conn,
        comment_rows
            .iter()
            .flat_map(|row| [row.created_by, row.body_by]),
    )
    .await?;
    let comments = comment_rows
        .iter()
        .map(|row| {
            let mut view = comment(row)?;
            redact(&mut view, row, &hidden);
            view["created_by_name"] = json!(authors.get(&row.created_by));
            view["body_by_name"] = json!(authors.get(&row.body_by));
            Ok(view)
        })
        .collect::<Result<Vec<_>>>()?;
    let rounds = rounds::views(conn, review, &hidden).await?;
    let work_item = if review.work_item_id == 0 || scope.require("collaboration.read").is_err() {
        None
    } else {
        work_items::live(scope.workspace_id)
            .filter(items::Column::Id.eq(review.work_item_id))
            .one(conn)
            .await?
    };
    let write = service::writable(scope, &review.subject_kind).is_ok();
    // Which conversations may take the comments is decided for each one, when it is chosen.
    let send = write
        && ["conversations.run", "conversations.read"]
            .iter()
            .all(|permission| scope.require(permission).is_ok());
    let complete_item = write
        && scope.require("collaboration.update").is_ok()
        && work_item
            .as_ref()
            .is_some_and(|item| item.status == "review");

    Ok(json!({
        "id": Id::from(review.id),
        "subject_kind": review.subject_kind,
        "subject_id": Id::from(review.subject_id),
        "title": subject.title(),
        "conversation_id": Id::from(review.conversation_id),
        "work_item": work_item.as_ref().map(item_view),
        "state": review.state,
        "accepted_revision_id": Id::from(review.accepted_revision_id),
        "version": review.version,
        "created_at": review.created_at,
        "created_by": Id::from(review.created_by),
        "revisions": revision_rows.iter().map(revision).collect::<Vec<_>>(),
        "comments": comments,
        "turn_state": rounds.last().map_or(json!(""), |round| round["turn_state"].clone()),
        "rounds": rounds,
        "capabilities": {"write": write, "send": send, "complete_item": complete_item},
        "source_changed": source_changed,
        "hidden_revisions": hidden_numbers,
    }))
}

fn redact(view: &mut Value, row: &comments::Model, hidden: &std::collections::HashSet<i64>) {
    if hidden.contains(&row.anchor_revision_id) {
        view["anchor"] = Value::Null;
    }
    if hidden.contains(&row.position_revision_id) {
        view["position"] = Value::Null;
    }
}

pub(super) async fn visible_comment(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    row: &comments::Model,
) -> Result<Value> {
    Ok(visible_comments(conn, review, std::slice::from_ref(row))
        .await?
        .remove(0))
}

/// Several at once: what is withdrawn is read one time for all of them.
pub(super) async fn visible_comments(
    conn: &impl ConnectionTrait,
    review: &reviews::Model,
    rows: &[comments::Model],
) -> Result<Vec<Value>> {
    let mut hidden = std::collections::HashSet::new();
    if review.subject_kind == service::CHAT_FILE && !rows.is_empty() {
        let ids: std::collections::HashSet<i64> = rows
            .iter()
            .flat_map(|row| [row.anchor_revision_id, row.position_revision_id])
            .collect();
        let taken_from = revisions::Entity::find()
            .filter(revisions::Column::ReviewId.eq(review.id))
            .filter(revisions::Column::Id.is_in(ids))
            .all(conn)
            .await?;
        hidden = service::hidden_revisions(conn, review, &taken_from).await?;
    }
    rows.iter()
        .map(|row| {
            let mut view = comment(row)?;
            redact(&mut view, row, &hidden);
            Ok(view)
        })
        .collect()
}

pub(super) fn revision(row: &revisions::Model) -> Value {
    json!({
        "id": Id::from(row.id),
        "number": row.number,
        "source_id": Id::from(row.source_id),
        "content_hash": row.content_hash,
        "truncated": row.truncated != 0,
        "created_at": row.created_at,
        "created_by": Id::from(row.created_by),
    })
}

fn item_view(row: &items::Model) -> Value {
    json!({
        "id": Id::from(row.id),
        "number": row.number,
        "kind": row.kind,
        "title": row.title,
        "status": row.status,
    })
}

pub(super) fn comment(row: &comments::Model) -> Result<Value> {
    let (anchor, position) = if row.anchor_kind == "lines" {
        let anchor = line_anchor(&row.anchor_json)?;
        let position = match row.position_state.as_str() {
            "exact" | "moved" | "changed" | "manual" => line_anchor(&row.position_json)?,
            "lost" => {
                #[derive(Deserialize)]
                struct LostPosition {
                    reason: Lost,
                }
                let lost = serde_json::from_str::<LostPosition>(&row.position_json)
                    .map_err(|_| internal_fault("invalid result review lost position"))?;
                json!({"reason": lost.reason})
            }
            _ => Value::Null,
        };
        (anchor, position)
    } else if row.anchor_kind == "review" {
        (Value::Null, Value::Null)
    } else {
        #[derive(Deserialize)]
        struct QuotedAnchor {
            quote: String,
        }
        let anchor = serde_json::from_str::<QuotedAnchor>(&row.anchor_json)
            .map_err(|_| internal_fault("invalid result review quote"))?;
        (json!({"quote": anchor.quote}), Value::Null)
    };
    Ok(json!({
        "id": Id::from(row.id),
        "number": row.number,
        "version": row.version,
        "state": row.state,
        "body": row.body,
        "body_by": Id::from(row.body_by),
        "anchor_kind": row.anchor_kind,
        "anchor_revision_id": Id::from(row.anchor_revision_id),
        "anchor": anchor,
        "position_revision_id": Id::from(row.position_revision_id),
        "position_state": row.position_state,
        "position": position,
        "created_at": row.created_at,
        "created_by": Id::from(row.created_by),
    }))
}

#[cfg(test)]
fn markdown_anchor(stored: &str) -> Result<Value> {
    public_anchor(stored, false)
}

fn line_anchor(stored: &str) -> Result<Value> {
    public_anchor(stored, true)
}

fn public_anchor(stored: &str, allow_patch: bool) -> Result<Value> {
    let anchor = serde_json::from_str::<Anchor>(stored)
        .map_err(|_| internal_fault("invalid result review line anchor"))?;
    if anchor.v != 1
        || (anchor.path.is_empty() && anchor.side != Side::New)
        || (!anchor.path.is_empty() && (!allow_patch || !anchor::relative_path(&anchor.path)))
        || anchor.start == 0
        || anchor.end < anchor.start
    {
        return Err(internal_fault("invalid result review line range"));
    }
    Ok(json!({
        "v": anchor.v,
        "path": anchor.path,
        "side": anchor.side,
        "start": anchor.start,
        "end": anchor.end,
        "quote": anchor.quote,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_review_markdown_anchor_returns_only_public_fields() {
        let stored = json!({
            "v": 1, "path": "", "side": "new", "start": 2, "end": 3,
            "quote": "two\nthree", "before": ["one"], "after": ["four"], "headings": ["title"]
        });
        assert_eq!(
            markdown_anchor(&stored.to_string()).unwrap(),
            json!({
                "v": 1, "path": "", "side": "new", "start": 2, "end": 3, "quote": "two\nthree"
            })
        );
        for (key, value) in [
            ("v", json!(2)),
            ("path", json!("a.md")),
            ("side", json!("old")),
            ("start", json!(0)),
            ("end", json!(1)),
        ] {
            let mut malformed = stored.clone();
            malformed[key] = value;
            assert!(markdown_anchor(&malformed.to_string()).is_err(), "{key}");
        }
    }
}
