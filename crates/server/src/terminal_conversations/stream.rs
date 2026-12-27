//! Final permission check for a prepared terminal response.
use super::api::Caller;
use crate::{
    accounts::workspace::StreamCredential, cluster::unavailable, error::Result, snowflake::Id,
    state::AppState,
};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

pub(crate) const CHECK_LIFE: Duration = Duration::from_millis(900);

pub(super) async fn finish_read<T>(
    s: &AppState,
    caller: &Caller,
    id: Id,
    started: Instant,
    prepared: T,
) -> Result<T> {
    let deadline = started + CHECK_LIFE;
    if Instant::now() >= deadline {
        return Err(unavailable());
    }
    timeout_at(deadline, async {
        let scope = StreamCredential::Session(caller.login)
            .recheck(s, caller.scope.workspace_id, caller.scope.user.id)
            .await?;
        let current = Caller {
            scope,
            login: caller.login,
        };
        super::require_membership(&s.db, current.scope.workspace_id, current.scope.user.id).await?;
        current.owned(&s.db, id).await?;
        current.read()
    })
    .await
    .map_err(|_| unavailable())??;
    if Instant::now() >= deadline {
        return Err(unavailable());
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::workspace::Scope, entities::sessions};
    use axum::http::StatusCode;
    use sea_orm::EntityTrait;

    #[tokio::test]
    async fn terminal_read_rechecks_login_after_encoding() {
        let (_dir, s, row) = super::super::api::tests::fixture().await;
        let caller = Caller {
            scope: Scope::for_actor(&s, row.workspace_id.into(), row.owner_id.into())
                .await
                .unwrap(),
            login: row.login_id.into(),
        };
        let started = Instant::now();
        let prepared = serde_json::to_vec(&row.title).unwrap();
        sessions::Entity::delete_by_id(row.login_id)
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            finish_read(&s, &caller, row.id.into(), started, prepared)
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
}
