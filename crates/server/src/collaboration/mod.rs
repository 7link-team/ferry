//! 协作：目标 / 任务 / 缺陷工作项。人看、Agent 做——工作项可以交给 Agent
//! 在群聊会话里执行，Agent 的执行状态回写到工作项上。
pub(crate) mod agent;
pub(crate) mod api;
pub(crate) mod assist;
#[cfg(test)]
mod assist_tests;
pub(crate) mod automation;
#[cfg(test)]
mod automation_tests;
mod extract;
pub(crate) mod files;
pub(crate) mod filter_text;
mod goals;
pub(crate) mod import;
pub(crate) mod knowledge;
pub(crate) mod library;
pub(crate) mod links;
pub(crate) mod model;
pub(crate) mod overview;
pub(crate) mod planning;
pub(crate) mod rank;
pub(crate) mod release;
pub(crate) mod reports;
#[cfg(test)]
mod reports_tests;
#[allow(dead_code)] // The review service that uses it follows; nothing is registered yet.
mod reviews;
pub(crate) mod rule_text;
mod scheme_text;
pub(crate) mod schemes;
pub(crate) mod search;
pub(crate) mod testing;
#[cfg(test)]
mod testing_tests;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod views;
#[cfg(test)]
mod views_tests;
pub(crate) mod worklog;

use crate::state::AppState;
use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(goals::routes())
        .route("/{workspace}/work-items", get(api::list).post(api::create))
        .route(
            "/{workspace}/work-items/{id}",
            get(api::get).patch(api::update).delete(api::remove),
        )
        .route("/{workspace}/work-items/{id}/events", get(api::events))
        .route(
            "/{workspace}/work-items/{id}/transition",
            post(api::transition),
        )
        .route("/{workspace}/work-items/{id}/rank", post(api::rank))
        .route(
            "/{workspace}/work-items/{id}/links",
            get(links::list).post(links::create),
        )
        .route(
            "/{workspace}/work-items/{id}/links/{link}",
            axum::routing::delete(links::remove),
        )
        .route("/{workspace}/work-items-similar", get(links::similar))
        .route(
            "/{workspace}/work-items/{id}/worklogs",
            get(worklog::list).post(worklog::create),
        )
        .route(
            "/{workspace}/work-items/{id}/worklogs/{log}",
            axum::routing::patch(worklog::update).delete(worklog::remove),
        )
        .route(
            "/{workspace}/work-item-views",
            get(views::list).post(views::create),
        )
        .route(
            "/{workspace}/work-item-views/{id}",
            axum::routing::patch(views::update).delete(views::remove),
        )
        .route(
            "/{workspace}/work-item-view-default",
            axum::routing::put(views::set_default),
        )
        .route("/{workspace}/work-items-filter", get(views::interpret))
        .route(
            "/{workspace}/milestones/{id}/release-draft",
            get(release::get_draft),
        )
        .route(
            "/{workspace}/milestones/{id}/release-notes",
            axum::routing::put(release::save),
        )
        .route(
            "/{workspace}/milestones/{id}/release-notes/agent",
            post(release::hand_to_agent),
        )
        .route(
            "/{workspace}/work-item-rules",
            get(automation::list).post(automation::create),
        )
        .route(
            "/{workspace}/work-item-rules/{id}",
            axum::routing::patch(automation::update).delete(automation::remove),
        )
        .route("/{workspace}/work-item-rule-runs", get(automation::runs))
        .route("/{workspace}/work-item-rules-draft", get(automation::draft))
        .route(
            "/{workspace}/work-item-rules/agent",
            post(automation::draft_by_agent),
        )
        .route(
            "/{workspace}/work-items-import",
            post(import::import).layer(DefaultBodyLimit::max(import::MAX_FILE_BYTES * 2)),
        )
        .route(
            "/{workspace}/work-items-import/preview",
            post(import::preview).layer(DefaultBodyLimit::max(import::MAX_FILE_BYTES + 64 * 1024)),
        )
        .route(
            "/{workspace}/test-cases",
            get(testing::list_cases).post(testing::create_case),
        )
        .route(
            "/{workspace}/test-cases/{id}",
            get(testing::get_case)
                .patch(testing::update_case)
                .delete(testing::remove_case),
        )
        .route(
            "/{workspace}/test-plans",
            get(testing::list_plans).post(testing::create_plan),
        )
        .route(
            "/{workspace}/test-plans/{id}",
            get(testing::get_plan)
                .patch(testing::update_plan)
                .delete(testing::remove_plan),
        )
        .route(
            "/{workspace}/test-plans/{id}/cases",
            axum::routing::put(testing::set_cases),
        )
        .route(
            "/{workspace}/test-plans/{id}/results",
            get(testing::list_results).post(testing::record_result),
        )
        .route(
            "/{workspace}/test-plans/{id}/results/{result}",
            axum::routing::patch(testing::link_defect),
        )
        .route(
            "/{workspace}/work-items/{id}/test-case-draft",
            get(testing::draft),
        )
        .route(
            "/{workspace}/work-items/{id}/test-cases/agent",
            post(testing::hand_to_agent),
        )
        .route(
            "/{workspace}/work-items/{id}/breakdown",
            get(assist::breakdown_draft).post(assist::break_down),
        )
        .route(
            "/{workspace}/work-items/{id}/breakdown/agent",
            post(assist::breakdown_by_agent),
        )
        .route("/{workspace}/defect-triage", get(assist::triage))
        .route(
            "/{workspace}/defect-triage/agent",
            post(assist::triage_by_agent),
        )
        .route("/{workspace}/work-items-standup", get(assist::standup))
        .route(
            "/{workspace}/work-items-standup/agent",
            post(assist::standup_by_agent),
        )
        .route("/{workspace}/work-items/{id}/execute", post(agent::execute))
        .route("/{workspace}/work-items/{id}/join", post(agent::join))
        .route("/{workspace}/work-items-overview", get(overview::overview))
        .route(
            "/{workspace}/work-items-assignees",
            get(api::assignee_options),
        )
        .route("/{workspace}/work-item-schemes", get(schemes::list))
        .route(
            "/{workspace}/work-item-schemes/{kind}",
            axum::routing::put(schemes::put),
        )
        .route("/{workspace}/work-item-schemes-draft", post(schemes::draft))
        .route(
            "/{workspace}/milestones",
            get(planning::list_milestones).post(planning::create_milestone),
        )
        .route(
            "/{workspace}/milestones/{id}",
            get(planning::get_milestone)
                .patch(planning::update_milestone)
                .delete(planning::remove_milestone),
        )
        .route(
            "/{workspace}/iterations",
            get(planning::list_iterations).post(planning::create_iteration),
        )
        .route(
            "/{workspace}/iterations/{id}",
            get(planning::get_iteration)
                .patch(planning::update_iteration)
                .delete(planning::remove_iteration),
        )
        .route(
            "/{workspace}/iterations/{id}/carry-over",
            post(planning::carry_over),
        )
        .route(
            "/{workspace}/iterations/{id}/burndown",
            get(planning::burndown),
        )
        .route(
            "/{workspace}/iterations/{id}/report",
            get(reports::iteration_report),
        )
        .route("/{workspace}/work-items-reports", get(reports::report))
        .route("/{workspace}/roadmap", get(planning::roadmap))
        .route(
            "/{workspace}/knowledge-docs",
            get(knowledge::list).post(knowledge::create),
        )
        .route(
            "/{workspace}/knowledge-docs/import",
            post(knowledge::import).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/knowledge-docs/{id}",
            get(knowledge::get)
                .patch(knowledge::update)
                .delete(knowledge::remove),
        )
        .route(
            "/{workspace}/knowledge-docs/{id}/versions",
            get(knowledge::versions),
        )
        .route(
            "/{workspace}/knowledge-docs/{id}/versions/{version}",
            get(knowledge::version),
        )
        .route(
            "/{workspace}/collaboration-files",
            post(knowledge::upload).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/collaboration-files/{file}",
            get(knowledge::download).delete(library::remove),
        )
        .route(
            "/{workspace}/files",
            get(files::list)
                .post(files::create)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/{workspace}/files/{id}",
            get(files::get).patch(files::update).delete(files::remove),
        )
        .route("/{workspace}/files/{id}/items", get(files::items))
        .route("/{workspace}/files/{id}/content", get(files::content))
        .route(
            "/{workspace}/files/{id}/versions",
            get(files::history::list),
        )
        .route(
            "/{workspace}/files/{id}/versions/{version}/content",
            get(files::history::content),
        )
        .route(
            "/{workspace}/files/{id}/versions/{version}/restore",
            post(files::history::restore),
        )
        .route("/{workspace}/files/{id}/-/{*path}", get(files::by_path))
        .route("/{workspace}/file-operations", post(files::operate))
        .route("/{workspace}/knowledge-search", get(search::search))
        .route(
            "/{workspace}/knowledge-settings",
            get(search::get_settings).put(search::put_settings),
        )
}
