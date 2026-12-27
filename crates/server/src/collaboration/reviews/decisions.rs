//! Accepting a result, and opening its review again.
use super::{
    comments::conflict,
    entities::{result_review_comments as comments, result_review_rounds as round_rows},
    rounds, service, snapshot,
};
use crate::{
    accounts::workspace::Scope,
    collaboration::{api as items, automation, schemes},
    db,
    error::{ApiError, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
    variables,
};
use axum::http::StatusCode;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Decision {
    Accept {
        version: i64,
        revision_id: Id,
        #[serde(default)]
        complete_item: bool,
    },
    Reopen {
        version: i64,
    },
}

fn refused(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new(key))
}

pub(super) async fn decide(
    s: &AppState,
    scope: &Scope,
    id: Id,
    decision: Decision,
) -> Result<Value> {
    match decision {
        Decision::Accept {
            version,
            revision_id,
            complete_item,
        } => accept(s, scope, id, version, revision_id, complete_item).await,
        Decision::Reopen { version } => reopen(s, scope, id, version).await,
    }
}

async fn accept(
    s: &AppState,
    scope: &Scope,
    id: Id,
    version: i64,
    revision_id: Id,
    complete_item: bool,
) -> Result<Value> {
    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, scope).await?;
    let (review, subject) = service::subject_review(&tx, &scope, id).await?;
    service::writable(&scope, &review.subject_kind)?;
    if review.state != "open" || review.version != version {
        return Err(conflict());
    }
    let newest = service::newest_revision(&tx, &review).await?;
    if newest.id != i64::from(revision_id) {
        return Err(conflict());
    }
    // The person accepts the text they read, not one saved in the meantime.
    service::require_visible(&tx, &review, &newest).await?;
    if let service::Subject::Document(doc) = subject
        && snapshot::markdown(&doc.body)?.hash != newest.content_hash
    {
        return Err(refused("resultReview.sourceChanged"));
    }
    if rounds::active(&rounds::turn_state(&tx, &review).await?) {
        return Err(refused("resultReview.roundActive"));
    }
    let all = comments::Entity::find()
        .filter(comments::Column::WorkspaceId.eq(review.workspace_id))
        .filter(comments::Column::ReviewId.eq(review.id));
    let count = all.clone().count(&tx).await?;
    if all
        .filter(comments::Column::State.ne("resolved"))
        .count(&tx)
        .await?
        > 0
    {
        return Err(refused("resultReview.unresolved"));
    }
    let rounds = round_rows::Entity::find()
        .filter(round_rows::Column::WorkspaceId.eq(review.workspace_id))
        .filter(round_rows::Column::ReviewId.eq(review.id))
        .count(&tx)
        .await?;

    let actor = i64::from(scope.user.id);
    let item = service::linked_item(&tx, &review).await?;
    if let Some(item) = &item {
        items::record(
            s,
            &tx,
            item,
            "review_accepted",
            json!({
                "review_id": id, "revision": newest.number, "rounds": rounds, "comments": count,
            }),
            actor,
        )
        .await?;
    }
    let mut moved = None;
    if complete_item {
        scope
            .require("collaboration.update")
            .map_err(|_| ApiError::missing())?;
        let item = item
            .filter(|item| item.status == "review")
            .ok_or_else(|| refused("resultReview.itemNotInReview"))?;
        let (to, stage) = schemes::resolve(&tx, &item, "done").await?;
        let next = items::apply_move(s, &tx, &item, to, stage, actor).await?;
        moved = Some((item, next));
    }

    let now = db::now();
    let mut changed = review.into_active_model();
    changed.state = Set("accepted".into());
    changed.live_slot = Set(None);
    changed.accepted_revision_id = Set(newest.id);
    changed.accepted_at = Set(now);
    changed.accepted_by = Set(actor);
    changed.version = Set(version + 1);
    changed.updated_at = Set(now);
    changed.updated_by = Set(actor);
    changed.update(&tx).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "accept",
        "result-reviews",
        &id,
        json!({"revision": newest.number, "rounds": rounds, "comments": count}),
    )
    .await?;
    tx.commit().await?;
    if let Some((before, after)) = moved {
        automation::settle(s, Some(&before), &after, Value::Null).await;
    }
    Ok(json!({"id": id, "state": "accepted", "version": version + 1}))
}

async fn reopen(s: &AppState, scope: &Scope, id: Id, version: i64) -> Result<Value> {
    let tx = variables::transaction(s, scope.workspace_id).await?;
    let scope = service::current_scope(&tx, scope).await?;
    let (review, _) = service::subject_review(&tx, &scope, id).await?;
    service::writable(&scope, &review.subject_kind)?;
    if review.state != "accepted" || review.version != version {
        return Err(conflict());
    }
    if let Some(other) = service::open_review(
        &tx,
        scope.workspace_id,
        &review.subject_kind,
        review.subject_id.into(),
    )
    .await?
    {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("resultReview.otherOpen").with("id", Id::from(other.id).to_string()),
        ));
    }
    let actor = i64::from(scope.user.id);
    // The work item keeps its status: only a person moves finished work back.
    if let Some(item) = service::linked_item(&tx, &review).await? {
        items::record(
            s,
            &tx,
            &item,
            "review_reopened",
            json!({"review_id": id}),
            actor,
        )
        .await?;
    }
    let now = db::now();
    let mut changed = review.into_active_model();
    changed.state = Set("open".into());
    changed.live_slot = Set(Some(1));
    changed.accepted_revision_id = Set(0);
    changed.accepted_at = Set(0);
    changed.accepted_by = Set(0);
    changed.version = Set(version + 1);
    changed.updated_at = Set(now);
    changed.updated_by = Set(actor);
    changed.update(&tx).await?;
    crate::hosts::activity_in(
        s,
        &tx,
        &scope,
        "reopen",
        "result-reviews",
        &id,
        json!({"version": version + 1}),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"id": id, "state": "open", "version": version + 1}))
}
