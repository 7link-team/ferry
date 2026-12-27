use super::anchor;
use crate::{
    accounts::workspace::Scope,
    artifact_store::ArtifactStore,
    collaboration::knowledge,
    content_assets::size_text,
    entities::knowledge_docs,
    error::{ApiError, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::http::StatusCode;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use sha2::{Digest, Sha256};

const MARKDOWN_LIMIT: usize = 1024 * 1024;

pub(super) async fn document(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<knowledge_docs::Model> {
    scope
        .require("collaboration.read")
        .map_err(|_| ApiError::missing())?;
    let (doc, _) = knowledge::readable(conn, scope, id).await?;
    if doc.kind != "doc" {
        return Err(ApiError::missing());
    }
    Ok(doc)
}

pub(super) struct Content {
    pub(super) text: String,
    pub(super) hash: String,
    pub(super) source_key: String,
    pub(super) truncated: i16,
}

pub(super) fn content_hash(normalized: &str) -> String {
    hex::encode(Sha256::digest(normalized.as_bytes()))
}

pub(super) fn markdown(text: &str) -> Result<Content> {
    let text = anchor::normalize(text);
    if text.len() > MARKDOWN_LIMIT {
        return Err(ApiError::localized(
            StatusCode::PAYLOAD_TOO_LARGE,
            Message::new("storage.tooLarge").with("limit", size_text(MARKDOWN_LIMIT as i64)),
        ));
    }
    let hash = content_hash(&text);
    Ok(Content {
        text,
        hash,
        source_key: String::new(),
        truncated: 0,
    })
}

pub(super) fn diff(diff: &ferry_protocol::worktree::ResultDiff) -> Result<Content> {
    let text = serde_json::to_string(diff).map_err(crate::error::internal_fault)?;
    file_size(text.len() as i64)?;
    Ok(Content {
        hash: content_hash(&text),
        text,
        source_key: format!("{}:{}", diff.base_oid, diff.result_oid),
        truncated: i16::from(diff.truncated),
    })
}

pub(super) fn parse_diff(text: &str) -> Result<ferry_protocol::worktree::ResultDiff> {
    serde_json::from_str(text).map_err(crate::error::internal_fault)
}
pub(super) fn file_size(size: i64) -> Result<()> {
    if !(0..=MARKDOWN_LIMIT as i64).contains(&size) {
        return Err(ApiError::localized(
            StatusCode::PAYLOAD_TOO_LARGE,
            Message::new("storage.tooLarge").with("limit", size_text(MARKDOWN_LIMIT as i64)),
        ));
    }
    Ok(())
}

pub(super) async fn file(
    s: &AppState,
    backend: &ArtifactStore,
    file: &crate::entities::ai_chat_files::Model,
) -> Result<Content> {
    file_size(file.size)?;
    let content = knowledge::store(s, backend)
        .read_file(&s.db, file.workspace_id, file.asset_id)
        .await?;
    let bytes = tokio::fs::read(content.path())
        .await
        .map_err(crate::error::internal_fault)?;
    file_size(bytes.len() as i64)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("resultReview.fileUtf8"),
        )
    })?;
    markdown(text)
}

/// The revision's permission and withdrawal are checked on both sides of storage access.
pub(super) async fn read_revision(
    s: &AppState,
    backend: &ArtifactStore,
    scope: &Scope,
    review_id: Id,
    revision: &super::entities::result_review_revisions::Model,
) -> Result<String> {
    async fn check(
        s: &AppState,
        scope: &Scope,
        review_id: Id,
        number: i32,
        asset: i64,
    ) -> Result<()> {
        use super::service;
        let tx = crate::definitions::access::snapshot(&s.db).await?;
        let scope = service::current_scope(&tx, scope).await?;
        let (review, _) = service::subject_review(&tx, &scope, review_id).await?;
        let revision = service::revision(&tx, &review, number).await?;
        if revision.asset_id != asset || service::hidden(&tx, &review, &revision).await? {
            return Err(ApiError::missing());
        }
        tx.commit().await?;
        Ok(())
    }
    check(s, scope, review_id, revision.number, revision.asset_id).await?;
    let text = knowledge::store(s, backend)
        .read(&s.db, scope.workspace_id.into(), revision.asset_id)
        .await?;
    check(s, scope, review_id, revision.number, revision.asset_id).await?;
    Ok(text)
}

/// People who open or refresh the same text at once store the same bytes, and the store lets one
/// of them in at a time. Each attempt starts over, so the later one finds what the first made.
pub(super) async fn when_free<T, F: Future<Output = Result<T>>>(
    mut attempt: impl FnMut() -> F,
) -> Result<T> {
    for _ in 0..20 {
        match attempt().await {
            Err(ApiError(_, _, Some(message))) if message.key == "storage.busy" => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            result => return result,
        }
    }
    attempt().await
}

/// Upload and verify the normalized bytes before opening the review transaction.
pub(super) async fn stage(
    s: &AppState,
    backend: &ArtifactStore,
    scope: &Scope,
    source: &Content,
) -> Result<Id> {
    let mime = if source.source_key.is_empty() {
        "text/markdown"
    } else {
        "application/json"
    };
    let asset = knowledge::store(s, backend)
        .stage_bytes(
            scope.workspace_id.into(),
            source.text.as_bytes(),
            mime,
            0,
            "result_review",
            scope.user.id.into(),
        )
        .await?;
    Ok(asset.id.into())
}

pub(super) async fn attach(
    s: &AppState,
    backend: &ArtifactStore,
    tx: &DatabaseTransaction,
    workspace: Id,
    asset_id: Id,
    revision_id: Id,
) -> Result<()> {
    knowledge::store(s, backend)
        .attach_review_snapshot(tx, workspace, asset_id, revision_id)
        .await
}

/// The caller resolves the revision to its asset under this workspace and document.
#[cfg(test)]
pub(super) async fn read(
    s: &AppState,
    backend: &ArtifactStore,
    scope: &Scope,
    doc_id: Id,
    asset_id: Id,
) -> Result<String> {
    document(&s.db, scope, doc_id).await?;
    let text = knowledge::store(s, backend)
        .read(&s.db, scope.workspace_id.into(), asset_id.into())
        .await?;
    document(&s.db, scope, doc_id).await?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::tests::{admin, setup},
        collaboration::tests::{id_of, viewer},
        error::{Json, Path},
    };
    use axum::extract::State;
    use serde_json::json;

    #[test]
    fn review_snapshot_hashes_normalized_text() {
        let lf = markdown("a\nb\nc").unwrap();
        let mixed = markdown("a\r\nb\rc").unwrap();
        assert_eq!(mixed.text, lf.text);
        assert_eq!(mixed.hash, lf.hash);
    }

    #[test]
    fn review_snapshot_enforces_the_byte_limit_after_normalization() {
        let max = "é".repeat(MARKDOWN_LIMIT / 2);
        assert!(markdown(&max).is_ok());
        assert!(markdown(&(max + "a")).is_err());
        assert!(markdown(&"\r\n".repeat(MARKDOWN_LIMIT)).is_ok());
    }

    #[tokio::test]
    async fn review_snapshot_keeps_its_text_and_rechecks_inherited_access() {
        let (_dir, s) = setup().await;
        let owner = admin(1);
        let mut reader = viewer(1);
        reader.user.id = 2.into();
        let (_, Json(folder)) = knowledge::create(
            State(s.clone()),
            owner.clone(),
            Json(serde_json::from_value(json!({"kind":"folder", "title":"Reports"})).unwrap()),
        )
        .await
        .unwrap();
        let (_, Json(doc)) = knowledge::create(
            State(s.clone()),
            owner.clone(),
            Json(
                serde_json::from_value(json!({
                    "title": "Report", "body": "one\r\ntwo\rthree", "parent_id": folder["id"]
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        let doc_id = id_of(&doc);
        let original = document(&s.db, &reader, doc_id).await.unwrap();
        let source = markdown(&original.body).unwrap();
        let backend = ArtifactStore::for_state(&s).await.unwrap();
        let asset = stage(&s, &backend, &owner, &source).await.unwrap();
        let duplicate = stage(&s, &backend, &owner, &source).await.unwrap();
        assert_eq!(asset, duplicate);

        let revision = s.next_id().unwrap();
        let tx = crate::variables::transaction(&s, owner.workspace_id)
            .await
            .unwrap();
        attach(&s, &backend, &tx, owner.workspace_id, asset, revision)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        knowledge::update(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), doc_id)),
            Json(serde_json::from_value(json!({"body":"current text"})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(
            read(&s, &backend, &reader, doc_id, asset).await.unwrap(),
            "one\ntwo\nthree",
        );

        knowledge::update(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), id_of(&folder))),
            Json(serde_json::from_value(json!({"access":"members"})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(
            read(&s, &backend, &reader, doc_id, asset)
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND,
        );
        assert_eq!(
            read(&s, &backend, &owner, doc_id, asset).await.unwrap(),
            "one\ntwo\nthree",
        );
    }
}
