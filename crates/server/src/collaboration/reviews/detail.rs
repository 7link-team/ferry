use super::{
    anchor::{self, Anchor, Lost, Side},
    entities::{
        result_review_comments as comments, result_review_revisions as revisions,
        result_reviews as reviews,
    },
    rounds, snapshot,
};
use crate::{
    accounts::workspace::Scope,
    collaboration::api as work_items,
    entities::{knowledge_docs, work_items as items},
    error::{ApiError, Result, internal_fault},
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
    doc: &knowledge_docs::Model,
    known_version: Option<i64>,
) -> Result<Value> {
    if review.workspace_id != i64::from(scope.workspace_id)
        || doc.workspace_id != review.workspace_id
        || review.subject_kind != "knowledge_doc"
        || review.subject_id != doc.id
        || doc.deleted_at != 0
    {
        return Err(ApiError::missing());
    }
    scope
        .require("collaboration.read")
        .map_err(|_| ApiError::missing())?;

    let revision_rows = revisions::Entity::find()
        .filter(revisions::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(revisions::Column::ReviewId.eq(review.id));
    let current_hash = snapshot::content_hash(&anchor::normalize(&doc.body));
    if known_version == Some(review.version) {
        let latest = revision_rows
            .order_by_desc(revisions::Column::Number)
            .one(conn)
            .await?;
        let source_changed = source_changed(latest.as_ref(), &current_hash)?;
        return Ok(json!({
            "version": review.version,
            "unchanged": true,
            "turn_state": rounds::turn_state(conn, review).await?,
            "source_changed": source_changed,
            "hidden_revisions": [],
        }));
    }

    let revision_rows = revision_rows
        .order_by_asc(revisions::Column::Number)
        .all(conn)
        .await?;
    let source_changed = source_changed(revision_rows.last(), &current_hash)?;
    let comment_rows = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id))
        .order_by_asc(comments::Column::Number)
        .all(conn)
        .await?;
    let authors = rounds::names(conn, comment_rows.iter().map(|row| row.created_by)).await?;
    let comments = comment_rows
        .iter()
        .map(|row| {
            let mut view = comment(row)?;
            view["created_by_name"] = json!(authors.get(&row.created_by));
            Ok(view)
        })
        .collect::<Result<Vec<_>>>()?;
    let rounds = rounds::views(conn, review).await?;
    let work_item = if review.work_item_id == 0 {
        None
    } else {
        work_items::live(scope.workspace_id)
            .filter(items::Column::Id.eq(review.work_item_id))
            .one(conn)
            .await?
    };
    let write = scope.require("collaboration.update").is_ok();
    // Which conversations may take the comments is decided for each one, when it is chosen.
    let send = write
        && ["conversations.run", "conversations.read"]
            .iter()
            .all(|permission| scope.require(permission).is_ok());
    let complete_item = write
        && work_item
            .as_ref()
            .is_some_and(|item| item.status == "review");

    Ok(json!({
        "id": Id::from(review.id),
        "subject_kind": review.subject_kind,
        "subject_id": Id::from(review.subject_id),
        "title": doc.title,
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
        "hidden_revisions": [],
    }))
}

fn source_changed(latest: Option<&revisions::Model>, current_hash: &str) -> Result<bool> {
    let latest = latest.ok_or_else(|| internal_fault("result review without a revision"))?;
    Ok(latest.content_hash != current_hash)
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
        let anchor = markdown_anchor(&row.anchor_json)?;
        let position = match row.position_state.as_str() {
            "exact" | "moved" | "changed" | "manual" => markdown_anchor(&row.position_json)?,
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

fn markdown_anchor(stored: &str) -> Result<Value> {
    let anchor = serde_json::from_str::<Anchor>(stored)
        .map_err(|_| internal_fault("invalid result review line anchor"))?;
    if anchor.v != 1
        || !anchor.path.is_empty()
        || anchor.side != Side::New
        || anchor.start == 0
        || anchor.end < anchor.start
    {
        return Err(internal_fault("invalid result review Markdown range"));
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
