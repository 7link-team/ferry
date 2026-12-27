use super::api::Caller;
use crate::{
    entities::{ai_conversations as chat, terminal_conversations as terminal},
    error::Result,
    resources::resource::{ListQuery, Spec, filters},
    snowflake::Id,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, FromQueryResult, Order, QueryFilter, QuerySelect,
    QueryTrait, Select,
    sea_query::{Alias, Expr, Query, UnionType},
};
use serde_json::{Value, json};

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct EnableTest;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct PauseResponse {
    pub(crate) encoded: std::sync::Arc<tokio::sync::Notify>,
    pub(crate) resume: std::sync::Arc<tokio::sync::Notify>,
}

#[derive(FromQueryResult)]
pub(crate) struct Entry {
    pub id: i64,
    pub kind: String,
    title: String,
    state: String,
    agent_id: i64,
    host_id: i64,
    created_at: i64,
    updated_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Extension, Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use sea_orm::IntoActiveModel;
    use tower_service::Service;

    async fn list(app: &mut Router, user: i64, path: &str) -> Value {
        let response = app
            .call(
                Request::builder()
                    .uri(path)
                    .header(
                        "cookie",
                        format!("{}=terminal-test-{user}", crate::accounts::auth::COOKIE),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&to_bytes(response.into_body(), 1 << 16).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn terminal_list_counts_and_pages_only_authorized_rows_across_both_kinds() {
        let (_dir, s, row) = super::super::api::tests::fixture().await;
        for (id, workspace, owner, title, phase) in [
            (901, 1, 2, "Terminal foreign user", "ended"),
            (902, 2, 1, "Terminal foreign workspace", "ended"),
            (903, 1, 1, "Terminal deleted", "deleted"),
        ] {
            let ended = phase == "ended";
            terminal::Entity::insert(
                terminal::Model {
                    id,
                    workspace_id: workspace,
                    owner_id: owner,
                    login_id: if ended { owner } else { 0 },
                    host_id: if ended { 1 } else { 0 },
                    agent_id: if ended { 1 } else { 0 },
                    revision_id: if ended { 1 } else { 0 },
                    title: title.into(),
                    phase: phase.into(),
                    native_id: ended.then(|| uuid::Uuid::new_v4().to_string()),
                    request_id: uuid::Uuid::new_v4().to_string(),
                    exit_proof: ended.then(|| "never_started".into()),
                    ended_at: ended.then_some(1),
                    record_state: "complete".into(),
                    ..row.clone()
                }
                .into_active_model(),
            )
            .exec(&s.db)
            .await
            .unwrap();
        }
        for (id, workspace, owner, agent) in [
            (899, 1, 1, 1),
            (898, 1, 1, 2),
            (897, 2, 2, 1),
            (896, 1, 1, 1),
        ] {
            chat::Entity::insert(
                chat::Model {
                    id,
                    workspace_id: workspace,
                    owner_id: owner,
                    agent_id: agent,
                    revision_id: 1,
                    next_sequence: 0,
                    version: 1,
                    created_at: 0,
                    updated_at: 0,
                    title: if id == 896 {
                        "Other discussion"
                    } else {
                        "Terminal discussion"
                    }
                    .into(),
                    state: "active".into(),
                    config: "{}".into(),
                    binding: "{}".into(),
                    native_session_id: String::new(),
                }
                .into_active_model(),
            )
            .exec(&s.db)
            .await
            .unwrap();
        }
        let mut ordinary = crate::conversations::routes().with_state(s.clone());
        let mut enabled = crate::conversations::routes()
            .layer(Extension(EnableTest))
            .with_state(s.clone());
        let query = "/1/conversations?terminal_v=1&sort=-updated_at&state=active&agent_id=1&q=terminal&page_size=1";
        let first = list(&mut enabled, 1, query).await;
        assert_eq!(first["items"][0]["kind"], "terminal");
        assert_eq!(first["items"][0]["id"], "900");
        assert_eq!(first["total"], 2);
        let second = list(&mut enabled, 1, &format!("{query}&page=2")).await;
        assert_eq!(second["items"][0]["id"], "899");
        assert_eq!(second["total"], 2);
        let archived = list(
            &mut enabled,
            2,
            "/1/conversations?terminal_v=1&state=archived",
        )
        .await;
        assert_eq!(archived["total"], 1);
        assert_eq!(archived["items"][0]["id"], "901");
        let own_archive = list(
            &mut enabled,
            1,
            "/1/conversations?terminal_v=1&state=archived",
        )
        .await;
        assert_eq!(own_archive["total"], 0);
        let workspace = list(&mut enabled, 1, "/2/conversations?terminal_v=1").await;
        assert_eq!(workspace["total"], 1);
        assert_eq!(workspace["items"][0]["id"], "902");
        let legacy = list(&mut enabled, 1, "/1/conversations").await;
        assert_eq!(legacy, list(&mut ordinary, 1, "/1/conversations").await);
        assert_eq!(
            legacy,
            list(&mut ordinary, 1, "/1/conversations?terminal_v=1").await
        );

        use crate::entities::ai_chat_members as members;
        let mut shared = chat::Entity::find_by_id(899)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        shared.id = 904;
        shared.owner_id = 2;
        shared.title = "Terminal shared".into();
        chat::Entity::insert(shared.into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        members::Entity::insert(
            members::Model {
                id: 904,
                workspace_id: 1,
                conversation_id: 904,
                user_id: 1,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let pause = PauseResponse::default();
        let mut paused = crate::conversations::routes()
            .layer(Extension(EnableTest))
            .layer(Extension(pause.clone()))
            .with_state(s.clone());
        let pending = tokio::spawn(async move { list(&mut paused, 1, query).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), pause.encoded.notified())
            .await
            .unwrap();
        members::Entity::delete_by_id(904)
            .exec(&s.db)
            .await
            .unwrap();
        pause.resume.notify_one();
        let page = pending.await.unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["items"][0]["id"], "900");
    }
}

impl Entry {
    pub(crate) fn terminal_summary(&self) -> Value {
        json!({
            "id": Id::from(self.id), "kind": self.kind, "title": self.title,
            "state": self.state, "agent_id": Id::from(self.agent_id),
            "host_id": Id::from(self.host_id), "created_at": self.created_at,
            "updated_at": self.updated_at, "unread": 0, "mentions": 0, "pending": 0,
            "last_message": null, "agent_name": null,
        })
    }
}

#[derive(FromQueryResult)]
struct Total {
    total: i64,
}

pub(crate) async fn page(
    db: &impl ConnectionTrait,
    caller: &Caller,
    ordinary: Select<chat::Entity>,
    spec: &Spec,
    query: &ListQuery,
) -> Result<(Vec<Entry>, u64)> {
    caller.read()?;
    let mut union = ordinary
        .select_only()
        .columns([
            chat::Column::Id,
            chat::Column::Title,
            chat::Column::State,
            chat::Column::AgentId,
        ])
        .expr_as(Expr::val(0_i64), "host_id")
        .columns([chat::Column::CreatedAt, chat::Column::UpdatedAt])
        .expr_as(Expr::val("chat"), "kind")
        .into_query();
    let terminal = terminal::Entity::find()
        .filter(terminal::Column::WorkspaceId.eq(caller.scope.workspace_id))
        .filter(terminal::Column::OwnerId.eq(caller.scope.user.id))
        .filter(terminal::Column::Phase.ne("deleted"))
        .select_only()
        .columns([terminal::Column::Id, terminal::Column::Title])
        .expr_as(
            Expr::case(terminal::Column::Phase.eq("ended"), "archived").finally("active"),
            "state",
        )
        .columns([
            terminal::Column::AgentId,
            terminal::Column::HostId,
            terminal::Column::CreatedAt,
            terminal::Column::UpdatedAt,
        ])
        .expr_as(Expr::val("terminal"), "kind")
        .into_query();
    union.union(UnionType::All, terminal);

    // Alias the projection as the chat entity so the shared list predicates
    // refer to its projected columns, including the mapped terminal state.
    let selection = Query::select()
        .from_subquery(union, chat::Entity)
        .cond_where(filters::<chat::Entity>(spec, query)?)
        .to_owned();
    let count = selection
        .clone()
        .expr_as(Expr::cust("COUNT(*)"), "total")
        .to_owned();
    let db_backend = db.get_database_backend();
    let total = Total::find_by_statement(db_backend.build(&count))
        .one(db)
        .await?
        .map_or(0, |row| row.total as u64);
    let order = if query.descending {
        Order::Desc
    } else {
        Order::Asc
    };
    let rows = selection
        .clone()
        .expr(Expr::cust("*"))
        .order_by(Alias::new(&query.sort), order.clone())
        .order_by(Alias::new("id"), order)
        .limit(query.page_size)
        .offset((query.page - 1) * query.page_size)
        .to_owned();
    let entries = Entry::find_by_statement(db_backend.build(&rows))
        .all(db)
        .await?;
    Ok((entries, total))
}
