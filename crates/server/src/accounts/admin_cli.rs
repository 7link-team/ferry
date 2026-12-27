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
    reset(s, email, new, None).await
}

pub(crate) fn require_local_root() -> Result<()> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    if !status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|ids| ids.split_whitespace().nth(1))
        .is_some_and(|uid| uid == "0")
    {
        return Err(crate::error::ApiError::forbidden());
    }
    Ok(())
}

pub(crate) async fn recover_administrator(
    s: &AppState,
    email: &str,
    new: &str,
    machine_name: &str,
) -> Result<Outcome> {
    require_local_root()?;
    reset(s, email, new, Some(machine_name)).await
}

async fn reset(
    s: &AppState,
    email: &str,
    new: &str,
    recovery_machine: Option<&str>,
) -> Result<Outcome> {
    let recover = recovery_machine.is_some();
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
    if recover && (user.is_superadmin == 0 || user.active == 0) {
        return Ok(Outcome::NoSuchUser);
    }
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
    if recover {
        crate::entities::user_otp::Entity::delete_by_id(user.id)
            .exec(&tx)
            .await?;
    }
    let revoked = sessions::revoke_all(&tx, id, None).await?;
    let tokens_revoked = super::api_tokens::revoke_all(&tx, id, Id::from(0)).await?;
    let mut details = serde_json::json!({"via": "cli", "sessions_revoked": revoked, "tokens_revoked": tokens_revoked});
    let (name, action) = if let Some(machine_name) = recovery_machine {
        details["second_factor_reset"] = serde_json::json!(true);
        (
            format!("{machine_name} (local root)"),
            "admin.recover_administrator",
        )
    } else {
        (String::new(), "admin.reset_password")
    };
    crate::hosts::activity_record(
        s,
        &tx,
        Id::from(0),
        (Id::from(0), &name),
        action,
        "users",
        id,
        details,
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
    async fn recovery_resets_password_second_factor_and_sessions() {
        use crate::entities::user_otp;
        use sea_orm::{Set, sea_query::Expr};
        let (_dir, s) = crate::agents::tests::setup().await;
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1_i64))
            .filter(users::Column::Id.eq(1))
            .exec(&s.db)
            .await
            .unwrap();
        user_otp::Entity::insert(user_otp::ActiveModel {
            user_id: Set(1),
            payload: Set("existing-factor".into()),
            created_at: Set(0),
            created_by: Set(1),
            updated_at: Set(0),
            updated_by: Set(1),
        })
        .exec(&s.db)
        .await
        .unwrap();
        for _ in 0..2 {
            auth::start_session(&s, &Id::from(1), &s.db).await.unwrap();
        }
        let new = "local-recovery-password-2";
        assert_eq!(
            reset(&s, "user1@example.invalid", new, Some("database-host"))
                .await
                .unwrap(),
            Outcome::Reset
        );
        let user = users::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert!(auth::verify(new, &user.password_hash));
        assert!(
            user_otp::Entity::find_by_id(1)
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            sessions::Entity::find()
                .filter(sessions::Column::UserId.eq(1))
                .one(&s.db)
                .await
                .unwrap()
                .is_none()
        );
        let audit = activity::Entity::find()
            .filter(activity::Column::Action.eq("admin.recover_administrator"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(audit.resource_id, 1);
        assert_eq!(audit.actor_name, "database-host (local root)");
    }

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
