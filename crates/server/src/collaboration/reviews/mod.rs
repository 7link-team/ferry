//! Reviews of results: comments on a document or a file, sent to an agent and followed through
//! its revisions.
mod anchor;
mod api;
mod comments;
mod decisions;
mod detail;
#[cfg(test)]
mod diff_tests;
pub(crate) mod entities;
#[cfg(test)]
mod file_tests;
mod revisions;
pub(crate) mod rounds;
mod service;
mod snapshot;
#[cfg(test)]
mod tests;

pub(crate) use service::{KNOWLEDGE_DOC, forget, forget_conversation, require_round_visible};

/// For signed-in people only: `ReviewerScope` refuses Agents and access tokens.
pub(super) fn routes() -> axum::Router<crate::state::AppState> {
    use axum::routing::{get, patch, post};
    axum::Router::new()
        .route(
            "/{workspace}/result-reviews",
            get(api::list).post(api::create),
        )
        .route(
            "/{workspace}/result-reviews/{id}",
            get(api::get).patch(api::link).delete(api::remove),
        )
        .route(
            "/{workspace}/result-reviews/{id}/revisions",
            post(api::load_revision),
        )
        .route(
            "/{workspace}/result-reviews/{id}/revisions/{number}",
            get(api::text),
        )
        .route(
            "/{workspace}/result-reviews/{id}/comments",
            post(api::add_comment),
        )
        .route(
            "/{workspace}/result-reviews/{id}/comments/{comment}",
            patch(api::change_comment).delete(api::remove_comment),
        )
        .route(
            "/{workspace}/result-reviews/{id}/rounds/preview",
            post(rounds::preview),
        )
        .route(
            "/{workspace}/result-reviews/{id}/rounds",
            post(rounds::send),
        )
        .route(
            "/{workspace}/result-reviews/{id}/decisions",
            post(api::decide),
        )
}
