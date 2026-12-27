use super::*;
use crate::entities::{activity, sessions};
use axum::http::StatusCode;
use sea_orm::Set;

const ADMIN_PASSWORD: &str = "Administrator-passphrase-1";
const NEW_PASSWORD: &str = "Replacement-passphrase-2";

/// User 1 is the platform administrator (session 10); user 2 is maintained and
/// has two sessions, a second factor, a verified email and a personal token.
async fn fixture() -> (tempfile::TempDir, AppState) {
    let (dir, s) = crate::agents::tests::setup().await;
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .col_expr(
            users::Column::PasswordHash,
            Expr::value(auth::hash(ADMIN_PASSWORD).unwrap()),
        )
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    for (id, user) in [(10, 1), (11, 1), (20, 2), (21, 2)] {
        sessions::Entity::insert(sessions::ActiveModel {
            client_kind: Set(None),
            client_version: Set(None),
            client_build: Set(None),
            client_info: Set(None),
            client_changed_at: Set(0),
            client_changed_by: Set(0),
            id: Set(id),
            token_hash: Set(format!("session-{id}")),
            user_id: Set(user),
            workspace_id: Set(user),
            created_at: Set(db::now()),
            seen_at: Set(db::now()),
            expires_at: Set(i64::MAX / 2),
            ip: Set("192.0.2.1".into()),
            user_agent: Set("Test browser".into()),
        })
        .exec(&s.db)
        .await
        .unwrap();
    }
    user_otp::Entity::insert(user_otp::ActiveModel {
        user_id: Set(2),
        payload: Set("sealed".into()),
        created_at: Set(0),
        created_by: Set(2),
        updated_at: Set(0),
        updated_by: Set(2),
    })
    .exec(&s.db)
    .await
    .unwrap();
    api_tokens::Entity::insert(api_tokens::ActiveModel {
        id: Set(30),
        user_id: Set(2),
        workspace_id: Set(2),
        name: Set("Deploy script".into()),
        token_hash: Set("private-token-hash".into()),
        prefix: Set("fat_abc".into()),
        expires_at: Set(0),
        last_used_at: Set(0),
        created_at: Set(0),
        created_by: Set(2),
        revoked_at: Set(0),
        revoked_by: Set(0),
    })
    .exec(&s.db)
    .await
    .unwrap();
    (dir, s)
}
fn admin(id: i64) -> Admin {
    Admin(auth::Account {
        user: crate::agents::tests::admin(id).user,
        session_id: 10.into(),
        token_id: None,
        token_workspace: None,
    })
}
async fn save(s: &AppState, id: i64, body: Value) -> Result<Json<Value>> {
    update_user(
        State(s.clone()),
        admin(1),
        Path(id.into()),
        Default::default(),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
}
async fn secure(s: &AppState, by: i64, id: i64, body: Value) -> Result<StatusCode> {
    update_user_security(
        State(s.clone()),
        admin(by),
        Path(id.into()),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
}
async fn stored(s: &AppState, id: i64) -> users::Model {
    users::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}
async fn sessions_of(s: &AppState, id: i64) -> Vec<i64> {
    let mut ids: Vec<i64> = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(id))
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    ids.sort();
    ids
}
async fn shown(s: &AppState, id: i64) -> Value {
    get_user(State(s.clone()), admin(1), Path(id.into()))
        .await
        .unwrap()
        .0
}
async fn security(s: &AppState, id: i64) -> Value {
    user_security(State(s.clone()), admin(1), Path(id.into()))
        .await
        .unwrap()
        .0
}

async fn platform_activity_text(s: &AppState) -> String {
    activity::Entity::find()
        .filter(activity::Column::Resource.eq("platform-users"))
        .all(&s.db)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.details)
        .collect()
}

#[tokio::test]
async fn resetting_a_password_needs_the_administrators_own_and_ends_every_sign_in() {
    let (_dir, s) = fixture().await;
    let before = stored(&s, 2).await;
    for password in ["", "wrong", NEW_PASSWORD] {
        let refused = save(
            &s,
            2,
            json!({"version":1,"active":true,"is_superadmin":false,
                "new_password":NEW_PASSWORD,"admin_password":password}),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(stored(&s, 2).await, before);
    assert_eq!(sessions_of(&s, 2).await, [20, 21]);

    save(
        &s,
        2,
        json!({"version":1,"active":true,"is_superadmin":false,
            "new_password":NEW_PASSWORD,"admin_password":ADMIN_PASSWORD}),
    )
    .await
    .unwrap();
    let after = stored(&s, 2).await;
    assert!(auth::verify(NEW_PASSWORD, &after.password_hash));
    assert_eq!((after.name, after.email), (before.name, before.email));
    assert!(sessions_of(&s, 2).await.is_empty());
    assert_eq!(sessions_of(&s, 1).await, [10, 11]);
    assert_eq!(security(&s, 2).await["tokens"], json!([]));
    // The password now in use cannot be set again.
    assert!(
        save(
            &s,
            2,
            json!({"version":2,"active":true,"is_superadmin":false,
                "new_password":NEW_PASSWORD,"admin_password":ADMIN_PASSWORD}),
        )
        .await
        .is_err()
    );
    let log = platform_activity_text(&s).await;
    assert!(log.contains("password"));
    assert!(!log.contains(NEW_PASSWORD) && !log.contains(ADMIN_PASSWORD));
}

#[tokio::test]
async fn profile_fields_are_kept_or_changed_and_email_needs_a_new_verification() {
    let (_dir, s) = fixture().await;
    account_email_verifications::Entity::insert(account_email_verifications::ActiveModel {
        user_id: Set(2),
        email: Set("user2@example.invalid".into()),
        verified_at: Set(1),
        verified_by: Set(2),
    })
    .exec(&s.db)
    .await
    .unwrap();
    assert_eq!(shown(&s, 2).await["email_verified"], true);

    // The two flags alone still work and touch nothing else.
    save(
        &s,
        2,
        json!({"version":1,"active":true,"is_superadmin":false}),
    )
    .await
    .unwrap();
    assert_eq!(stored(&s, 2).await.name, "Owner 2");
    // A name or avatar does not sign anyone out.
    save(
        &s,
        2,
        json!({"version":2,"active":true,"is_superadmin":false,"name":"  Renamed  "}),
    )
    .await
    .unwrap();
    assert_eq!(stored(&s, 2).await.name, "Renamed");
    assert_eq!(sessions_of(&s, 2).await, [20, 21]);
    assert_eq!(shown(&s, 2).await["email_verified"], true);

    let email = |address: &str, password: &str| {
        json!({"version":3,"active":true,"is_superadmin":false,
            "email":address,"admin_password":password})
    };
    let status = |result: Result<Json<Value>>| result.unwrap_err().0;
    assert_eq!(
        status(save(&s, 2, email("new@example.invalid", "")).await),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(save(&s, 2, email("user1@example.invalid", ADMIN_PASSWORD)).await),
        StatusCode::CONFLICT
    );
    save(&s, 2, email("new@example.invalid", ADMIN_PASSWORD))
        .await
        .unwrap();
    let row = shown(&s, 2).await;
    assert_eq!(row["email"], "new@example.invalid");
    assert_eq!(row["email_verified"], false);
    assert!(sessions_of(&s, 2).await.is_empty());
    // A form opened before someone else saved is refused.
    assert_eq!(
        status(
            save(
                &s,
                2,
                json!({"version":3,"active":true,"is_superadmin":false,"name":"Stale"})
            )
            .await
        ),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn administrators_changing_their_own_password_stay_signed_in_here_only() {
    let (_dir, s) = fixture().await;
    save(
        &s,
        1,
        json!({"version":1,"active":true,"is_superadmin":true,
            "new_password":NEW_PASSWORD,"admin_password":ADMIN_PASSWORD}),
    )
    .await
    .unwrap();
    assert_eq!(sessions_of(&s, 1).await, [10]);
}

#[tokio::test]
async fn sign_in_security_is_shown_without_secrets_and_can_be_withdrawn() {
    let (_dir, s) = fixture().await;
    let view = security(&s, 2).await;
    assert_eq!(view["otp_enabled"], true);
    assert_eq!(view["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(view["tokens"][0]["workspace_name"], "Workspace 2");
    for secret in ["private-token-hash", "session-20", "sealed"] {
        assert!(!view.to_string().contains(secret), "{secret}");
    }

    let wrong = json!({"action":"disable_otp","admin_password":"wrong"});
    assert_eq!(
        secure(&s, 1, 2, wrong).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(security(&s, 2).await["otp_enabled"], true);

    // Another user's device or token is not reachable through this user.
    assert!(
        secure(
            &s,
            1,
            2,
            json!({"action":"revoke_sessions","session_id":"11"})
        )
        .await
        .is_err()
    );
    assert!(
        secure(&s, 1, 1, json!({"action":"revoke_token","token_id":"30"}))
            .await
            .is_err()
    );
    assert_eq!(sessions_of(&s, 1).await, [10, 11]);

    secure(
        &s,
        1,
        2,
        json!({"action":"revoke_sessions","session_id":"20"}),
    )
    .await
    .unwrap();
    assert_eq!(sessions_of(&s, 2).await, [21]);
    secure(&s, 1, 2, json!({"action":"revoke_token","token_id":"30"}))
        .await
        .unwrap();
    secure(
        &s,
        1,
        2,
        json!({"action":"disable_otp","admin_password":ADMIN_PASSWORD}),
    )
    .await
    .unwrap();
    assert_eq!(
        security(&s, 2).await,
        json!({"otp_enabled":false,"sessions":[],"location_sources":[],"tokens":[]})
    );
}

#[tokio::test]
async fn someone_who_is_no_longer_an_administrator_changes_nothing() {
    let (_dir, s) = fixture().await;
    let body = json!({"version":1,"active":true,"is_superadmin":true,"name":"Taken"});
    let refused = update_user(
        State(s.clone()),
        admin(2),
        Path(1.into()),
        Default::default(),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    assert_eq!(
        secure(&s, 2, 1, json!({"action":"revoke_sessions"}))
            .await
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(stored(&s, 1).await.name, "Owner 1");
    assert_eq!(sessions_of(&s, 1).await, [10, 11]);
}

#[tokio::test]
async fn final_local_admin_cannot_be_disabled_or_demoted() {
    let (_dir, s) = fixture().await;
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1_i64))
        .col_expr(users::Column::PasswordHash, Expr::value(""))
        .filter(users::Column::Id.eq(2))
        .exec(&s.db)
        .await
        .unwrap();
    let original = stored(&s, 1).await;
    for (active, is_superadmin) in [(false, true), (true, false)] {
        let error = crate::node::TEST_CLUSTER_MACHINE.scope((), save(
            &s,
            1,
            json!({
                "version": original.version, "active": active, "is_superadmin": is_superadmin,
            }),
        ))
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert_eq!(stored(&s, 1).await, original);
    }
}
