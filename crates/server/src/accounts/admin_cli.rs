//! `ferry-server admin …`: operator commands run on the server host against
//! the same database. There is deliberately no HTTP equivalent.
use super::{auth, password, platform, sessions};
use crate::{db, entities::users, error::Result, snowflake::Id, state::AppState};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};

/// How `admin reset-password` ended; the process exit code follows from it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Reset,
    NoSuchUser,
}

/// Sets a new password for `email`, signs out every session and records the
/// change as a system action.
pub(crate) async fn reset_password(s: &AppState, email: &str, new: &str) -> Result<Outcome> {
    let email = auth::email(email)?;
    auth::password(new)?;
    let tx = crate::notifications::devices::begin_change(&s.db).await?;
    platform::lock(&tx).await?;
    let Some(user) = users::Entity::find()
        .filter(users::Column::Email.eq(email))
        .one(&tx)
        .await?
    else {
        return Ok(Outcome::NoSuchUser);
    };
    let id = Id::from(user.id);
    password::ensure_not_reused(&tx, id, new).await?;
    users::Entity::update_many()
        .col_expr(users::Column::PasswordHash, Expr::value(auth::hash(new)?))
        .col_expr(users::Column::Version, Expr::value(user.version + 1))
        .col_expr(users::Column::UpdatedAt, Expr::value(db::now()))
        .filter(users::Column::Id.eq(user.id))
        .exec(&tx)
        .await?;
    password::remember(s, &tx, id, &user.password_hash, Id::from(0)).await?;
    let revoked = sessions::revoke_all(&tx, id, None).await?;
    let tokens_revoked = super::api_tokens::revoke_all(&tx, id, Id::from(0)).await?;
    crate::hosts::activity_record(
        s,
        &tx,
        Id::from(0),
        (Id::from(0), ""),
        "admin.reset_password",
        "users",
        id,
        serde_json::json!({"via": "cli", "sessions_revoked": revoked, "tokens_revoked": tokens_revoked}),
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Reset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{activity, sessions, users};
    use crate::snowflake::Id;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    #[tokio::test]
    async fn admin_reset_password() {
        let (_dir, s) = crate::agents::tests::setup().await;
        crate::accounts::auth::start_session(&s, &Id::from(1), &s.db)
            .await
            .unwrap();
        assert_eq!(
            reset_password(&s, "nobody@example.invalid", "operator-chosen-1")
                .await
                .unwrap(),
            Outcome::NoSuchUser
        );
        // Strength rules still apply.
        assert!(
            reset_password(&s, "user1@example.invalid", "short")
                .await
                .is_err()
        );
        assert_eq!(
            reset_password(&s, " USER1@example.invalid ", "operator-chosen-1")
                .await
                .unwrap(),
            Outcome::Reset
        );
        let user = users::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert!(crate::accounts::auth::verify(
            "operator-chosen-1",
            &user.password_hash
        ));
        assert!(
            sessions::Entity::find()
                .filter(sessions::Column::UserId.eq(1))
                .all(&s.db)
                .await
                .unwrap()
                .is_empty()
        );
        let audit = activity::Entity::find()
            .filter(activity::Column::Action.eq("admin.reset_password"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((audit.actor_id, audit.resource_id), (0, 1));
        // The same password again is refused by password history.
        assert!(
            reset_password(&s, "user1@example.invalid", "operator-chosen-1")
                .await
                .is_err()
        );
    }
}
