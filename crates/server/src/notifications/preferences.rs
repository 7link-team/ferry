use super::{
    CATEGORIES, category_bit,
    settings::{database, invalid},
};
use crate::{
    accounts::{auth::Account, workspace::Scope, workspace_admin},
    db,
    entities::{notification_preferences as pref, sessions, users, workspace_members as members},
    error::{ApiError, Json, Result},
    snowflake::Id,
    state::AppState,
};
use axum::{
    extract::{FromRequestParts, State},
    http::request::Parts,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QuerySelect, Set,
    TransactionTrait, sea_query::Expr,
};
use serde_json::{Value, json};

#[test]
fn preferences_are_opt_in_and_strict() {
    assert_eq!(mask(&[]).unwrap(), 0);
    assert_eq!(mask(&["alert".into(), "alert".into()]).unwrap(), 64);
    assert_eq!(categories(127), CATEGORIES);
    assert!(mask(&["alert_firing".into()]).is_err());
    assert!(serde_json::from_str::<Input>(r#"{"version":0,"version":0,"categories":[]}"#).is_err());
    assert!(
        serde_json::from_str::<Input>(r#"{"version":0,"categories":[],"app_id":"default"}"#)
            .is_err()
    );
}

pub(super) fn mask(names: &[String]) -> Result<i32> {
    names
        .iter()
        .try_fold(0, |m, c| Ok(m | category_bit(c).ok_or_else(invalid)?))
}
pub(super) fn categories(bits: i32) -> Vec<&'static str> {
    CATEGORIES
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| (bits & (1 << i) != 0).then_some(c))
        .collect()
}

pub(crate) struct Personal {
    pub scope: Scope,
    pub session: i64,
    pub member: i64,
}
impl FromRequestParts<AppState> for Personal {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self> {
        if parts
            .extensions
            .get::<crate::platform_tools::DelegatedScope>()
            .is_some()
            || crate::platform_tools::current_agent().is_some()
        {
            return Err(ApiError::forbidden());
        }
        let account = Account::from_request_parts(parts, s).await?;
        account.require_session()?;
        let scope = Scope::from_request_parts(parts, s).await?;
        if scope.user.id != account.user.id {
            return Err(ApiError::forbidden());
        }
        let path = parts.uri.path();
        if parts.uri.query().is_some_and(|q| !q.is_empty())
            && !(path.ends_with("/notification-inbox")
                || path.ends_with("/notification-push-deliveries")
                || (parts.method == axum::http::Method::DELETE && path.contains("/push-devices/")))
        {
            return Err(invalid());
        }
        let member = member_row(&s.db, &scope).await?;
        Ok(Self {
            scope,
            session: account.session_id.into(),
            member: member.id,
        })
    }
}
async fn member_row(conn: &impl ConnectionTrait, scope: &Scope) -> Result<members::Model> {
    members::Entity::find()
        .filter(members::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(members::Column::UserId.eq(scope.user.id))
        .filter(members::Column::State.eq("active"))
        .one(conn)
        .await?
        .filter(|m| m.state == "active")
        .ok_or_else(ApiError::missing)
}
/// Re-resolve in the caller's snapshot. A delegated scope may already be narrower.
pub(crate) async fn rebuild_scope(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Scope> {
    let mut current = Scope::for_actor_in(conn, scope.workspace_id, scope.user.id).await?;
    current
        .permissions
        .retain(|key| scope.permissions.contains(key));
    Ok(current)
}
impl Personal {
    pub(super) async fn snapshot(&mut self, s: &AppState) -> Result<DatabaseTransaction> {
        let tx = crate::definitions::access::snapshot(&s.db).await?;
        self.scope = rebuild_scope(&tx, &self.scope).await?;
        if member_row(&tx, &self.scope).await?.id != self.member {
            return Err(ApiError::missing());
        }
        sessions::Entity::find_by_id(self.session)
            .filter(sessions::Column::UserId.eq(self.user()))
            .filter(sessions::Column::ExpiresAt.gt(db::now()))
            .one(&tx)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        Ok(tx)
    }
    pub fn workspace(&self) -> i64 {
        self.scope.workspace_id.into()
    }
    pub fn user(&self) -> i64 {
        self.scope.user.id.into()
    }
    pub async fn lock(&mut self, tx: &DatabaseTransaction) -> Result<()> {
        workspace_admin::lock_workspace(tx, self.scope.workspace_id).await?;
        users::Entity::find_by_id(self.user())
            .filter(users::Column::Active.eq(1))
            .lock_exclusive()
            .one(tx)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        sessions::Entity::find_by_id(self.session)
            .filter(sessions::Column::UserId.eq(self.user()))
            .filter(sessions::Column::ExpiresAt.gt(db::now()))
            .lock_exclusive()
            .one(tx)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        members::Entity::find_by_id(self.member)
            .filter(members::Column::WorkspaceId.eq(self.workspace()))
            .filter(members::Column::UserId.eq(self.user()))
            .lock_exclusive()
            .one(tx)
            .await?
            .filter(|m| m.state == "active")
            .ok_or_else(ApiError::missing)?;
        self.scope = Scope::for_actor_in(tx, self.scope.workspace_id, self.scope.user.id).await?;
        Ok(())
    }
    pub async fn activity(
        &self,
        s: &AppState,
        tx: &impl ConnectionTrait,
        action: &str,
        resource: &str,
        id: i64,
        value: Value,
    ) -> Result<()> {
        crate::hosts::activity_in(s, tx, &self.scope, action, resource, &Id::from(id), value).await
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    version: i64,
    categories: Vec<String>,
}
async fn load(conn: &impl ConnectionTrait, p: &Personal) -> Result<(i64, i32)> {
    Ok(pref::Entity::find_by_id((p.workspace(), p.member))
        .filter(pref::Column::UserId.eq(p.user()))
        .one(conn)
        .await?
        .map(|r| (r.version, r.categories))
        .unwrap_or_default())
}
pub(crate) async fn get(State(s): State<AppState>, mut p: Personal) -> Result<Json<Value>> {
    let tx = p.snapshot(&s).await?;
    let (version, bits) = load(&tx, &p).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"version":version,"categories":categories(bits)}),
    ))
}
pub(crate) async fn put(
    State(s): State<AppState>,
    mut p: Personal,
    super::Sensitive(input): super::Sensitive<Input>,
) -> Result<Json<Value>> {
    let bits = mask(&input.categories)?;
    if input.version < 0 {
        return Err(invalid());
    }
    let tx = s.db.begin().await?;
    p.lock(&tx).await?;
    let (old, _) = load(&tx, &p).await?;
    let conflict = || {
        ApiError::localized(
            axum::http::StatusCode::CONFLICT,
            crate::i18n::Message::new("platform.settingsChanged"),
        )
    };
    if old != input.version {
        return Err(conflict());
    }
    let version = old.checked_add(1).ok_or_else(conflict)?;
    if old == 0 {
        pref::Entity::insert(pref::ActiveModel {
            workspace_id: Set(p.workspace()),
            member_id: Set(p.member),
            user_id: Set(p.user()),
            version: Set(version),
            categories: Set(bits),
            updated_at: Set(db::now()),
            updated_by: Set(p.user()),
        })
        .exec(&tx)
        .await
        .map_err(|e| {
            if matches!(
                e.sql_err(),
                Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
            ) {
                conflict()
            } else {
                database(e)
            }
        })?;
    } else {
        let changed = pref::Entity::update_many()
            .col_expr(pref::Column::Version, Expr::value(version))
            .col_expr(pref::Column::Categories, Expr::value(bits))
            .col_expr(pref::Column::UpdatedAt, Expr::value(db::now()))
            .col_expr(pref::Column::UpdatedBy, Expr::value(p.user()))
            .filter(pref::Column::WorkspaceId.eq(p.workspace()))
            .filter(pref::Column::UserId.eq(p.user()))
            .filter(pref::Column::MemberId.eq(p.member))
            .filter(pref::Column::Version.eq(old))
            .exec(&tx)
            .await?;
        if changed.rows_affected != 1 {
            return Err(conflict());
        }
    }
    p.activity(
        &s,
        &tx,
        "update",
        "notification-preferences",
        p.member,
        json!({"fields":["categories"]}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"version":version,"categories":categories(bits)}),
    ))
}
