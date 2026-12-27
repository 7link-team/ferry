use super::*;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set, sea_query::Expr,
};

#[tokio::test]
async fn legacy_profile_without_email_verification_evidence_is_unverified() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let account = Account {
        user: crate::agents::tests::admin(1).user,
        session_id: Id::from(1),
        token_id: None,
        token_workspace: None,
    };
    let Json(value) = profile(State(s), account).await.unwrap();
    assert_eq!(value["email_verified"], false);
}

#[tokio::test]
async fn email_verification_requires_matching_evidence_and_email_change_clears_it() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let account = || Account {
        user: crate::agents::tests::admin(1).user,
        session_id: Id::from(1),
        token_id: None,
        token_workspace: None,
    };
    users::Entity::update_many()
        .col_expr(
            users::Column::PasswordHash,
            Expr::value(hash("email-password").unwrap()),
        )
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    account_email_verifications::Entity::insert(account_email_verifications::ActiveModel {
        user_id: Set(1),
        email: Set("user1@example.invalid".into()),
        verified_at: Set(123),
        verified_by: Set(1),
    })
    .exec(&s.db)
    .await
    .unwrap();
    let Json(value) = profile(State(s.clone()), account()).await.unwrap();
    assert_eq!(value["email_verified"], true);
    let change = |password: &str| ProfileUpdate {
        avatar: None,
        version: 1,
        name: "Owner".into(),
        email: "new@example.invalid".into(),
        new_password: String::new(),
        current_password: password.into(),
    };
    assert!(
        update_profile(State(s.clone()), account(), Json(change("wrong-password")))
            .await
            .is_err()
    );
    assert!(
        account_email_verifications::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .is_some()
    );
    update_profile(State(s.clone()), account(), Json(change("email-password")))
        .await
        .unwrap();
    assert!(
        account_email_verifications::Entity::find_by_id(1)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    let Json(value) = profile(State(s), account()).await.unwrap();
    assert_eq!(value["email"], "new@example.invalid");
    assert_eq!(value["email_verified"], false);
}

fn refresh_headers(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        format!("{REFRESH_COOKIE}={value}").parse().unwrap(),
    );
    headers
}

#[tokio::test]
async fn logout_revokes_a_rotation_even_when_its_old_cookies_arrive_after_the_rotation() {
    use axum::response::IntoResponse;
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    let (headers, _) = refresh(State(s.clone()), refresh_headers(&issued.refresh_token))
        .await
        .unwrap();
    // The refresh committed, but its response has not yet reached a tab which
    // already submitted logout using the original cookies.
    let mut stale = refresh_headers(&issued.refresh_token);
    stale.insert(
        header::COOKIE,
        format!(
            "{COOKIE}={}; {REFRESH_COOKIE}={}",
            issued.token, issued.refresh_token
        )
        .parse()
        .unwrap(),
    );
    let response = logout(State(s.clone()), stale)
        .await
        .unwrap()
        .into_response();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(
        sessions::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none(),
        "a late refresh response must not restore a logged-out session"
    );
    assert!(
        refresh(
            State(s.clone()),
            refresh_headers(&issued_cookie(&headers, REFRESH_COOKIE))
        )
        .await
        .is_err()
    );
}
fn issued_cookie(headers: &HeaderMap, name: &str) -> String {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split(';').next()?.split_once('='))
        .find(|(key, _)| *key == name)
        .unwrap()
        .1
        .to_owned()
}
async fn access_row(s: &AppState, token: &str) -> sessions::Model {
    sessions::Entity::find()
        .filter(sessions::Column::TokenHash.eq(crate::tokens::fingerprint(token)))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn refresh_rotates_both_tokens_rejects_replay_and_never_extends_the_original_deadline() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    let original = session_refresh_tokens::Entity::find_by_id(row.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    sessions::Entity::update_many()
        .col_expr(sessions::Column::ExpiresAt, Expr::value(db::now() - 1))
        .filter(sessions::Column::Id.eq(row.id))
        .exec(&s.db)
        .await
        .unwrap();
    let (headers, Json(meta)) = refresh(State(s.clone()), refresh_headers(&issued.refresh_token))
        .await
        .unwrap();
    assert_eq!(headers.get_all(header::SET_COOKIE).iter().count(), 2);
    for value in headers.get_all(header::SET_COOKIE) {
        let value = value.to_str().unwrap();
        assert!(value.contains("HttpOnly") && value.contains("SameSite=Lax"));
    }
    let token = issued_cookie(&headers, COOKIE);
    let refresh_token = issued_cookie(&headers, REFRESH_COOKIE);
    assert!(token != issued.token && refresh_token != issued.refresh_token);
    assert_eq!(meta["refresh_expires_at_ms"], original.expires_at);
    assert_eq!(meta["auto_renew"], true);
    let stored = session_refresh_tokens::Entity::find_by_id(row.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.expires_at, original.expires_at);
    assert_eq!(
        stored.token_hash,
        crate::tokens::fingerprint(&refresh_token)
    );
    assert_eq!(access_row(&s, &token).await.id, row.id);
    assert_eq!(
        refresh(State(s.clone()), refresh_headers(&issued.refresh_token))
            .await
            .err()
            .unwrap()
            .0,
        axum::http::StatusCode::UNAUTHORIZED
    );
    let (mut parts, _) = axum::http::Request::builder()
        .header(header::COOKIE, format!("{COOKIE}={}", issued.token))
        .body(())
        .unwrap()
        .into_parts();
    assert!(Account::from_request_parts(&mut parts, &s).await.is_err());
    assert_eq!(
        access_row(&s, &token).await.id,
        row.id,
        "a stale request must not delete the winner"
    );
}

#[tokio::test]
async fn refresh_deadline_clamps_access_and_expiry_revokes_the_entire_pair() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    let deadline = db::now() + 5000;
    session_refresh_tokens::Entity::update_many()
        .col_expr(
            session_refresh_tokens::Column::ExpiresAt,
            Expr::value(deadline),
        )
        .filter(session_refresh_tokens::Column::SessionId.eq(row.id))
        .exec(&s.db)
        .await
        .unwrap();
    let (headers, Json(meta)) = refresh(State(s.clone()), refresh_headers(&issued.refresh_token))
        .await
        .unwrap();
    assert_eq!(meta["access_expires_at_ms"], deadline);
    assert_eq!(meta["refresh_expires_at_ms"], deadline);
    session_refresh_tokens::Entity::update_many()
        .col_expr(
            session_refresh_tokens::Column::ExpiresAt,
            Expr::value(db::now() - 1),
        )
        .filter(session_refresh_tokens::Column::SessionId.eq(row.id))
        .exec(&s.db)
        .await
        .unwrap();
    let response = refresh(
        State(s.clone()),
        refresh_headers(&issued_cookie(&headers, REFRESH_COOKIE)),
    )
    .await;
    assert_eq!(
        response.err().unwrap().0,
        axum::http::StatusCode::UNAUTHORIZED
    );
    assert!(
        sessions::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        session_refresh_tokens::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn configured_lifetimes_apply_to_new_logins_but_disabling_renewal_is_immediate() {
    use crate::entities::platform_state;
    let (_dir, s) = crate::agents::tests::setup().await;
    let original = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &original.token).await;
    let first = session_refresh_tokens::Entity::find_by_id(row.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::SessionConfig,
            Expr::value(json!({"access_minutes":5,"refresh_days":1,"auto_renew":true}).to_string()),
        )
        .filter(platform_state::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let (headers, _) = refresh(State(s.clone()), refresh_headers(&original.refresh_token))
        .await
        .unwrap();
    let existing = session_refresh_tokens::Entity::find_by_id(row.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(existing.access_ttl_ms, first.access_ttl_ms);
    assert_eq!(existing.expires_at, first.expires_at);
    let later = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let later_row = access_row(&s, &later.token).await;
    assert_eq!(
        session_refresh_tokens::Entity::find_by_id(later_row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .access_ttl_ms,
        300_000
    );
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::SessionConfig,
            Expr::value(json!({"auto_renew":false}).to_string()),
        )
        .filter(platform_state::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let denied = refresh(
        State(s.clone()),
        refresh_headers(&issued_cookie(&headers, REFRESH_COOKIE)),
    )
    .await;
    assert_eq!(denied.err().unwrap().0, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(
        access_row(&s, &issued_cookie(&headers, COOKIE)).await.id,
        row.id
    );
    assert_eq!(
        session_refresh_tokens::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .token_hash,
        existing.token_hash
    );
}

#[tokio::test]
async fn concurrent_refresh_has_one_winner_and_the_loser_never_clears_its_cookies() {
    use axum::response::IntoResponse;
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let headers = refresh_headers(&issued.refresh_token);
    let (a, b) = tokio::join!(
        refresh(State(s.clone()), headers.clone()),
        refresh(State(s.clone()), headers)
    );
    let (winner, loser) = match (a, b) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        _ => panic!("exactly one rotation must commit"),
    };
    let loser = loser.into_response();
    assert_eq!(loser.status(), axum::http::StatusCode::UNAUTHORIZED);
    assert_eq!(
        loser.headers().get_all(header::SET_COOKIE).iter().count(),
        0
    );
    let (_, Json(_)) = refresh(
        State(s.clone()),
        refresh_headers(&issued_cookie(&winner.0, REFRESH_COOKIE)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn expired_access_can_log_out_and_logout_revokes_both_credentials_idempotently() {
    use axum::response::IntoResponse;
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    sessions::Entity::update_many()
        .col_expr(sessions::Column::ExpiresAt, Expr::value(db::now() - 1))
        .filter(sessions::Column::Id.eq(row.id))
        .exec(&s.db)
        .await
        .unwrap();
    let response = logout(State(s.clone()), refresh_headers(&issued.refresh_token))
        .await
        .unwrap()
        .into_response();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .count(),
        2
    );
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|v| v.to_str().unwrap().contains("Max-Age=0"))
    );
    assert!(
        sessions::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        session_refresh_tokens::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        logout(State(s.clone()), HeaderMap::new())
            .await
            .unwrap()
            .into_response()
            .status(),
        axum::http::StatusCode::OK
    );
}

#[tokio::test]
async fn disabled_users_cannot_refresh_and_their_pair_is_revoked() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    users::Entity::update_many()
        .col_expr(users::Column::Active, Expr::value(0))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(
        refresh(State(s.clone()), refresh_headers(&issued.refresh_token))
            .await
            .err()
            .unwrap()
            .0,
        axum::http::StatusCode::UNAUTHORIZED
    );
    assert!(
        sessions::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn new_logins_have_short_access_and_an_independent_fixed_refresh_deadline() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let before = db::now();
    let _issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let access = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(1))
        .order_by_desc(sessions::Column::Id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert!((before + 1_800_000..=db::now() + 1_800_000).contains(&access.expires_at));
    let refresh = crate::entities::session_refresh_tokens::Entity::find_by_id(access.id)
        .one(&s.db)
        .await
        .unwrap();
    assert!(
        refresh.is_some(),
        "a new login must have its own revocable refresh token"
    );
    let refresh = refresh.unwrap();
    assert_eq!(refresh.access_ttl_ms, 1_800_000);
    assert!((before + 1_209_600_000..=db::now() + 1_209_600_000).contains(&refresh.expires_at));
    assert_eq!(
        (refresh.created_by, refresh.rotated_by, refresh.expires_by),
        (1, 1, 1)
    );
}

#[tokio::test]
async fn expired_access_does_not_delete_a_session_with_a_live_refresh_grant() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let token = crate::hosts::runner::secret();
    let id = s.next_id().unwrap();
    sessions::Entity::insert(sessions::ActiveModel {
        client_kind: Set(None),
        client_version: Set(None),
        client_build: Set(None),
        client_info: Set(None),
        client_changed_at: Set(0),
        client_changed_by: Set(0),
        id: Set(id.into()),
        token_hash: Set(crate::hosts::runner::fingerprint(&token)),
        user_id: Set(1),
        workspace_id: Set(0),
        created_at: Set(db::now()),
        seen_at: Set(db::now()),
        expires_at: Set(db::now() - 1),
        ip: Set(String::new()),
        user_agent: Set(String::new()),
    })
    .exec(&s.db)
    .await
    .unwrap();
    crate::entities::session_refresh_tokens::Entity::insert(
        crate::entities::session_refresh_tokens::ActiveModel {
            session_id: Set(id.into()),
            token_hash: Set("test-refresh-hash".into()),
            previous_hash: Set(None),
            access_ttl_ms: Set(1_800_000),
            created_at: Set(db::now()),
            created_by: Set(1),
            rotated_at: Set(db::now()),
            rotated_by: Set(1),
            expires_at: Set(db::now() + 100_000),
            expires_by: Set(1),
        },
    )
    .exec(&s.db)
    .await
    .unwrap();
    let (mut parts, _) = axum::http::Request::builder()
        .header(header::COOKIE, format!("{COOKIE}={token}"))
        .body(())
        .unwrap()
        .into_parts();
    assert_eq!(
        Account::from_request_parts(&mut parts, &s)
            .await
            .err()
            .unwrap()
            .0,
        axum::http::StatusCode::UNAUTHORIZED
    );
    assert!(
        sessions::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn platform_exposes_configurable_access_refresh_and_active_renewal_defaults() {
    let (_dir, s) = crate::agents::tests::setup().await;
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let Json(settings) = crate::accounts::platform::get_settings(
        State(s),
        crate::accounts::platform::Admin(Account {
            user: crate::agents::tests::admin(1).user,
            session_id: 0.into(),
            token_id: None,
            token_workspace: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(settings["session_access_minutes"], 30);
    assert_eq!(settings["session_refresh_days"], 14);
    assert_eq!(settings["session_auto_renew"], true);
}

#[tokio::test]
async fn authenticated_requests_do_not_slide_the_existing_session_deadline() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let token = crate::hosts::runner::secret();
    let id = s.next_id().unwrap();
    let deadline = db::now() + 1234567;
    sessions::Entity::insert(sessions::ActiveModel {
        client_kind: Set(None),
        client_version: Set(None),
        client_build: Set(None),
        client_info: Set(None),
        client_changed_at: Set(0),
        client_changed_by: Set(0),
        id: Set(id.into()),
        token_hash: Set(crate::hosts::runner::fingerprint(&token)),
        user_id: Set(1),
        workspace_id: Set(0),
        created_at: Set(db::now()),
        seen_at: Set(db::now()),
        expires_at: Set(deadline),
        ip: Set(String::new()),
        user_agent: Set(String::new()),
    })
    .exec(&s.db)
    .await
    .unwrap();
    let (mut parts, _) = axum::http::Request::builder()
        .header(header::COOKIE, format!("{COOKIE}={token}"))
        .body(())
        .unwrap()
        .into_parts();
    let account = Account::from_request_parts(&mut parts, &s).await.unwrap();
    assert_eq!(account.user.id, Id::from(1));
    let stored = sessions::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.expires_at, deadline,
        "reads and background polling must not renew a session"
    );
}

#[tokio::test]
async fn last_seen_is_written_at_most_once_a_minute() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let token = crate::hosts::runner::secret();
    let id = s.next_id().unwrap();
    let recent = db::now() - 1_000;
    sessions::Entity::insert(sessions::ActiveModel {
        client_kind: Set(None),
        client_version: Set(None),
        client_build: Set(None),
        client_info: Set(None),
        client_changed_at: Set(0),
        client_changed_by: Set(0),
        id: Set(id.into()),
        token_hash: Set(crate::hosts::runner::fingerprint(&token)),
        user_id: Set(1),
        workspace_id: Set(0),
        created_at: Set(recent),
        seen_at: Set(recent),
        expires_at: Set(db::now() + 100_000),
        ip: Set(String::new()),
        user_agent: Set(String::new()),
    })
    .exec(&s.db)
    .await
    .unwrap();
    let seen = || async {
        let (mut parts, _) = axum::http::Request::builder()
            .header(header::COOKIE, format!("{COOKIE}={token}"))
            .body(())
            .unwrap()
            .into_parts();
        Account::from_request_parts(&mut parts, &s).await.unwrap();
        sessions::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .seen_at
    };
    assert_eq!(seen().await, recent, "seen a second ago: no write");
    let stale = db::now() - SEEN_EVERY_MS - 1;
    sessions::Entity::update_many()
        .col_expr(sessions::Column::SeenAt, Expr::value(stale))
        .filter(sessions::Column::Id.eq(i64::from(id)))
        .exec(&s.db)
        .await
        .unwrap();
    assert!(seen().await > stale, "seen over a minute ago: written");
}

async fn cookie_account(s: &AppState, token: &str) -> Result<Account> {
    let (mut parts, _) = axum::http::Request::builder()
        .header(header::COOKIE, format!("{COOKIE}={token}"))
        .body(())
        .unwrap()
        .into_parts();
    Account::from_request_parts(&mut parts, s).await
}

#[tokio::test]
async fn sessions_list_and_revoke() {
    use crate::accounts::sessions as login_sessions;
    use axum::extract::Path;
    let (_dir, s) = crate::agents::tests::setup().await;
    let agent = "Mozilla/5.0 ".repeat(40);
    let a = start_session_with(
        &s,
        &Id::from(1),
        &s.db,
        "203.0.113.5",
        &agent,
        &HeaderMap::new(),
    )
    .await
    .unwrap();
    let b = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let other = start_session(&s, &Id::from(2), &s.db).await.unwrap();
    let a_row = access_row(&s, &a.token).await;
    let b_row = access_row(&s, &b.token).await;
    assert_eq!(a_row.ip, "203.0.113.5");
    assert_eq!(a_row.user_agent.chars().count(), 255);
    let Json(listed) = login_sessions::list(
        State(s.clone()),
        cookie_account(&s, &a.token).await.unwrap(),
    )
    .await
    .unwrap();
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{listed}");
    let current: Vec<_> = items.iter().filter(|i| i["current"] == true).collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["id"], Id::from(a_row.id).to_string());
    assert_eq!(current[0]["ip"], "203.0.113.5");
    // Another user cannot see or revoke A's session.
    let error = login_sessions::revoke(
        State(s.clone()),
        cookie_account(&s, &other.token).await.unwrap(),
        Path(Id::from(a_row.id)),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::NOT_FOUND);
    // The current session is ended by signing out, not from the list.
    let error = login_sessions::revoke(
        State(s.clone()),
        cookie_account(&s, &a.token).await.unwrap(),
        Path(Id::from(a_row.id)),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, axum::http::StatusCode::CONFLICT);
    assert_eq!(error.2.unwrap().key, "auth.session_current");
    let status = login_sessions::revoke(
        State(s.clone()),
        cookie_account(&s, &a.token).await.unwrap(),
        Path(Id::from(b_row.id)),
    )
    .await
    .unwrap();
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    assert!(cookie_account(&s, &b.token).await.is_err());
    assert!(
        refresh(State(s.clone()), refresh_headers(&b.refresh_token))
            .await
            .is_err()
    );
    assert!(
        session_refresh_tokens::Entity::find_by_id(b_row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    let c = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let Json(revoked) = login_sessions::revoke_others(
        State(s.clone()),
        cookie_account(&s, &a.token).await.unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(revoked["revoked"], 1);
    assert!(cookie_account(&s, &c.token).await.is_err());
    assert!(cookie_account(&s, &a.token).await.is_ok());
    assert!(cookie_account(&s, &other.token).await.is_ok());
}

enum Credential<'a> {
    Cookie(&'a str),
    Bearer(&'a str),
}

async fn call(
    s: &AppState,
    method: &str,
    uri: &str,
    credential: Credential<'_>,
    body: Option<Value>,
) -> (axum::http::StatusCode, Value) {
    use axum::routing::{delete, get};
    use tower_service::Service;
    let mut router = axum::Router::new()
        .route(
            "/api/profile/tokens",
            get(crate::accounts::api_tokens::list).post(crate::accounts::api_tokens::create),
        )
        .route(
            "/api/profile/tokens/{id}",
            delete(crate::accounts::api_tokens::revoke),
        )
        .route("/api/me", get(me))
        .route(
            "/api/platform/monitor/sessions",
            get(crate::accounts::sessions::monitor),
        )
        .nest("/api/workspaces", crate::workspace_routes())
        .with_state(s.clone());
    let mut request = axum::http::Request::builder().method(method).uri(uri);
    request = match credential {
        Credential::Cookie(token) => request.header(header::COOKIE, format!("{COOKIE}={token}")),
        Credential::Bearer(token) => {
            request.header(header::AUTHORIZATION, format!("Bearer {token}"))
        }
    };
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body.to_string())),
        None => request.body(axum::body::Body::empty()),
    }
    .unwrap();
    let response = router.call(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn reader_role(s: &AppState, permissions: &str) {
    // The shared fixture has members but no roles; give workspace 1 a reader.
    crate::entities::workspace_roles::Entity::insert(
        crate::entities::workspace_roles::ActiveModel {
            id: Set(1),
            workspace_id: Set(1),
            name: Set("Reader".into()),
            permissions: Set(permissions.into()),
            builtin: Set(0),
            created_at: Set(0),
            updated_at: Set(0),
            version: Set(1),
        },
    )
    .exec(&s.db)
    .await
    .unwrap();
}

mod stream {
    use super::*;
    use crate::{
        accounts::workspace::{Scope, StreamCredential},
        entities::api_tokens,
        platform_tools::DelegatedScope,
    };
    use axum::{Extension, http::StatusCode, routing::get};
    use tower_service::Service;

    async fn extract(
        s: &AppState,
        workspace: i64,
        cookie: Option<&str>,
        bearer: Option<&str>,
        delegated: Option<Scope>,
    ) -> std::result::Result<Option<StreamCredential>, StatusCode> {
        let mut router = axum::Router::new()
            .route(
                "/{workspace}",
                get(
                    |_: Scope, credential: Option<Extension<StreamCredential>>| async move {
                        Extension(credential.map(|value| value.0))
                    },
                ),
            )
            .with_state(s.clone());
        let mut request = axum::http::Request::builder().uri(format!("/{workspace}"));
        if let Some(token) = cookie {
            request = request.header(header::COOKIE, format!("{COOKIE}={token}"));
        }
        if let Some(token) = bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(scope) = delegated {
            request = request.extension(DelegatedScope(scope));
        }
        let mut response = router
            .call(request.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        if !response.status().is_success() {
            return Err(response.status());
        }
        Ok(response
            .extensions_mut()
            .remove::<Option<StreamCredential>>()
            .unwrap())
    }

    #[tokio::test]
    async fn p1_auth_cookie_rotation_expiry_and_logout() {
        let (_dir, s) = crate::agents::tests::setup().await;
        reader_role(&s, r#"["conversations.read"]"#).await;
        let id = Id::from(1);
        let issued = start_session(&s, &id, &s.db).await.unwrap();
        let credential = extract(&s, 1, Some(&issued.token), Some("invalid"), None)
            .await
            .unwrap()
            .unwrap();
        credential.recheck(&s, id, id).await.unwrap();
        sessions::Entity::update_many()
            .col_expr(sessions::Column::ExpiresAt, Expr::value(db::now()))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(credential.recheck(&s, id, id).await.is_err());
        let (headers, _) = refresh(State(s.clone()), refresh_headers(&issued.refresh_token))
            .await
            .unwrap();
        credential.recheck(&s, id, id).await.unwrap();
        let _ = logout(
            State(s.clone()),
            refresh_headers(&issued_cookie(&headers, REFRESH_COOKIE)),
        )
        .await
        .unwrap();
        assert!(credential.recheck(&s, id, id).await.is_err());
    }

    #[tokio::test]
    async fn p1_auth_device_revocation_and_delegation() {
        let (_dir, s) = crate::agents::tests::setup().await;
        reader_role(&s, r#"["conversations.read"]"#).await;
        let id = Id::from(1);
        let issued = start_session(&s, &id, &s.db).await.unwrap();
        let credential = extract(&s, 1, Some(&issued.token), None, None)
            .await
            .unwrap()
            .unwrap();
        let scope = credential.recheck(&s, id, id).await.unwrap();
        assert!(
            extract(&s, 1, Some(&issued.token), None, Some(scope))
                .await
                .unwrap()
                .is_none()
        );
        let other = start_session(&s, &id, &s.db).await.unwrap();
        crate::accounts::sessions::revoke(
            State(s.clone()),
            cookie_account(&s, &other.token).await.unwrap(),
            axum::extract::Path(access_row(&s, &issued.token).await.id.into()),
        )
        .await
        .unwrap();
        assert!(credential.recheck(&s, id, id).await.is_err());
    }

    #[tokio::test]
    async fn p1_auth_current_role_and_disabled_account() {
        let (_dir, s) = crate::agents::tests::setup().await;
        reader_role(&s, r#"["conversations.read"]"#).await;
        let id = Id::from(1);
        let issued = start_session(&s, &id, &s.db).await.unwrap();
        let credential = extract(&s, 1, Some(&issued.token), None, None)
            .await
            .unwrap()
            .unwrap();
        credential
            .recheck(&s, id, id)
            .await
            .unwrap()
            .require("conversations.read")
            .unwrap();
        workspace_roles::Entity::update_many()
            .col_expr(workspace_roles::Column::Permissions, Expr::value("[]"))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(
            credential
                .recheck(&s, id, id)
                .await
                .unwrap()
                .require("conversations.read")
                .is_err()
        );
        users::Entity::update_many()
            .col_expr(users::Column::Active, Expr::value(0))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(credential.recheck(&s, id, id).await.is_err());
    }

    #[tokio::test]
    async fn p1_auth_token_workspace_actor_membership_expiry_and_revocation() {
        let (_dir, s) = crate::agents::tests::setup().await;
        // Neither a wrong actor nor a wrong workspace can fail on membership alone.
        for (member, workspace, user) in [(3, 2, 1), (4, 1, 2)] {
            workspace_members::Entity::insert(workspace_members::ActiveModel {
                id: Set(member),
                workspace_id: Set(workspace),
                user_id: Set(user),
                role_id: Set(workspace),
                state: Set("active".into()),
                created_at: Set(0),
                updated_at: Set(0),
                version: Set(1),
            })
            .exec(&s.db)
            .await
            .unwrap();
        }
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1))
            .exec(&s.db)
            .await
            .unwrap();
        let id = Id::from(1);
        let issued = start_session(&s, &id, &s.db).await.unwrap();
        let (status, created) = call(
            &s,
            "POST",
            "/api/profile/tokens",
            Credential::Cookie(&issued.token),
            Some(json!({"name":"stream","workspace_id":"1"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let bearer = Some(created["token"].as_str().unwrap());
        assert_eq!(
            extract(&s, 2, None, bearer, None).await.err(),
            Some(StatusCode::FORBIDDEN)
        );
        let credential = extract(&s, 1, None, bearer, None).await.unwrap().unwrap();
        let session = extract(&s, 1, Some(&issued.token), bearer, None)
            .await
            .unwrap()
            .unwrap();
        api_tokens::Entity::update_many()
            .col_expr(api_tokens::Column::LastUsedAt, Expr::value(0))
            .exec(&s.db)
            .await
            .unwrap();
        credential.recheck(&s, id, id).await.unwrap();
        assert_eq!(
            api_tokens::Entity::find()
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .last_used_at,
            0
        );
        assert!(session.recheck(&s, id, Id::from(2)).await.is_err());
        assert!(credential.recheck(&s, Id::from(2), id).await.is_err());
        assert!(credential.recheck(&s, id, Id::from(2)).await.is_err());
        workspace_members::Entity::update_many()
            .col_expr(workspace_members::Column::State, Expr::value("disabled"))
            .filter(workspace_members::Column::Id.eq(1))
            .exec(&s.db)
            .await
            .unwrap();
        assert!(credential.recheck(&s, id, id).await.is_err());
        session.recheck(&s, id, id).await.unwrap();
        workspace_members::Entity::update_many()
            .col_expr(workspace_members::Column::State, Expr::value("active"))
            .filter(workspace_members::Column::Id.eq(1))
            .exec(&s.db)
            .await
            .unwrap();
        for (expires, revoked, valid) in [
            (db::now(), 0, false),
            (db::now() + 60_000, 0, true),
            (0, db::now(), false),
        ] {
            api_tokens::Entity::update_many()
                .col_expr(api_tokens::Column::ExpiresAt, Expr::value(expires))
                .col_expr(api_tokens::Column::RevokedAt, Expr::value(revoked))
                .exec(&s.db)
                .await
                .unwrap();
            assert_eq!(credential.recheck(&s, id, id).await.is_ok(), valid);
        }
    }
}

#[tokio::test]
async fn api_token_lifecycle() {
    use axum::http::StatusCode;
    let (_dir, s) = crate::agents::tests::setup().await;
    reader_role(&s, r#"["tags.read"]"#).await;
    let session = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let cookie = || Credential::Cookie(&session.token);
    let create = |body: Value| call(&s, "POST", "/api/profile/tokens", cookie(), Some(body));
    let (status, created) = create(json!({"name":"ci","workspace_id":"1"})).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let token = created["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("fy_pat_"), "{token}");
    assert_eq!(created["prefix"], token[..12]);
    assert_eq!(created["expires_at"], 0);
    let stored = crate::entities::api_tokens::Entity::find()
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.token_hash, crate::tokens::fingerprint(&token));
    assert!(!format!("{stored:?}").contains(&token[12..]));
    let bearer = || Credential::Bearer(&token);
    assert_eq!(
        call(&s, "GET", "/api/workspaces/1/tags", bearer(), None)
            .await
            .0,
        StatusCode::OK
    );
    let used = crate::entities::api_tokens::Entity::find()
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert!(used.last_used_at > 0);
    assert_eq!(
        call(&s, "GET", "/api/workspaces/2/tags", bearer(), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for (method, uri) in [
        ("GET", "/api/profile/tokens"),
        ("GET", "/api/me"),
        ("GET", "/api/platform/monitor/sessions"),
    ] {
        assert_eq!(
            call(&s, method, uri, bearer(), None).await.0,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
    }
    let (status, listed) = call(&s, "GET", "/api/profile/tokens", cookie(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert!(listed["items"][0].get("token").is_none());
    assert_eq!(listed["items"][0]["prefix"], token[..12]);
    let id = created["id"].as_str().unwrap();
    assert_eq!(
        call(
            &s,
            "DELETE",
            &format!("/api/profile/tokens/{id}"),
            cookie(),
            None
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&s, "GET", "/api/workspaces/1/tags", bearer(), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, listed) = call(&s, "GET", "/api/profile/tokens", cookie(), None).await;
    assert!(listed["items"].as_array().unwrap().is_empty());
    // Expired tokens stop working.
    let (status, expiring) =
        create(json!({"name":"short","workspace_id":"1","expires_in_days":1})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(expiring["expires_at"].as_i64().unwrap() > db::now());
    crate::entities::api_tokens::Entity::update_many()
        .col_expr(
            crate::entities::api_tokens::Column::ExpiresAt,
            Expr::value(db::now() - 1),
        )
        .exec(&s.db)
        .await
        .unwrap();
    let short = expiring["token"].as_str().unwrap();
    assert_eq!(
        call(
            &s,
            "GET",
            "/api/workspaces/1/tags",
            Credential::Bearer(short),
            None
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    for body in [
        json!({"name":"zero","workspace_id":"1","expires_in_days":0}),
        json!({"name":"long","workspace_id":"1","expires_in_days":366}),
        json!({"name":"  ","workspace_id":"1"}),
        json!({"name":"x".repeat(81),"workspace_id":"1"}),
    ] {
        assert_eq!(
            create(body.clone()).await.0,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
    // Only workspaces the user is an active member of.
    assert_eq!(
        create(json!({"name":"other","workspace_id":"2"})).await.0,
        StatusCode::NOT_FOUND
    );
    // A token of a user who loses membership stops working.
    let (_, kept) = create(json!({"name":"member","workspace_id":"1"})).await;
    crate::entities::workspace_members::Entity::update_many()
        .col_expr(
            crate::entities::workspace_members::Column::State,
            Expr::value("removed"),
        )
        .filter(crate::entities::workspace_members::Column::UserId.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(
        call(
            &s,
            "GET",
            "/api/workspaces/1/tags",
            Credential::Bearer(kept["token"].as_str().unwrap()),
            None
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

async fn set_password(s: &AppState, user: i64, password: &str) {
    users::Entity::update_many()
        .col_expr(
            users::Column::PasswordHash,
            Expr::value(hash(password).unwrap()),
        )
        .filter(users::Column::Id.eq(user))
        .exec(&s.db)
        .await
        .unwrap();
}

fn error_key(error: ApiError) -> String {
    error.2.map(|message| message.key).unwrap_or_default()
}

#[tokio::test]
async fn password_reset_flow() {
    use crate::accounts::password;
    use crate::entities::{email_codes, password_history, platform_state};
    use axum::extract::{ConnectInfo, Extension};
    let (_dir, s) = crate::agents::tests::setup().await;
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::MailConfig,
            Expr::value(crate::accounts::mail::sealed_for_tests(&s)),
        )
        .exec(&s.db)
        .await
        .unwrap();
    set_password(&s, 1, "old-password-1").await;
    let session = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let request = |email: &str| {
        password::request_code(
            State(s.clone()),
            ConnectInfo("198.51.100.7:4000".parse().unwrap()),
            Extension(TrustedProxies::default()),
            HeaderMap::new(),
            Json(password::ResetRequest {
                email: email.into(),
            }),
        )
    };
    let Json(missing) = request("nobody@example.invalid").await.unwrap();
    let Json(existing) = request("USER1@example.invalid").await.unwrap();
    assert_eq!(missing, existing);
    assert_eq!(existing, json!({"retry_after":60,"expires_in":1800}));
    assert!(
        email_codes::Entity::find_by_id("reset:nobody@example.invalid")
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
    let id = "reset:user1@example.invalid";
    let row = email_codes::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let minutes = (row.expires_at - row.updated_at) / 60_000;
    assert_eq!(minutes, 30);
    let db = s.db.clone();
    let known = |code: &'static str| {
        let db = db.clone();
        async move {
            email_codes::Entity::update_many()
                .col_expr(
                    email_codes::Column::CodeHash,
                    Expr::value(hash(code).unwrap()),
                )
                .col_expr(email_codes::Column::Count, Expr::value(0))
                .filter(email_codes::Column::Id.eq(id))
                .exec(&db)
                .await
                .unwrap();
        }
    };
    known("123456").await;
    let reset = |email: &str, code: &str, new_password: &str| {
        password::reset(
            State(s.clone()),
            Json(password::Reset {
                email: email.into(),
                code: code.into(),
                new_password: new_password.into(),
            }),
        )
    };
    for _ in 0..5 {
        let error = reset("user1@example.invalid", "000000", "brand-new-pass")
            .await
            .unwrap_err();
        assert_eq!(error_key(error), "auth.reset_code_invalid");
    }
    let error = reset("user1@example.invalid", "123456", "brand-new-pass")
        .await
        .unwrap_err();
    assert_eq!(
        error_key(error),
        "auth.reset_code_invalid",
        "5 failures exhaust the code"
    );
    let error = reset("nobody@example.invalid", "123456", "brand-new-pass")
        .await
        .unwrap_err();
    assert_eq!(error_key(error), "auth.reset_code_invalid");
    known("654321").await;
    // A correct code does not allow reusing a recent password, and stays usable.
    let error = reset("user1@example.invalid", "654321", "old-password-1")
        .await
        .unwrap_err();
    // 422, unlike a bad code (400), so the form can show it on the password field.
    assert_eq!(error.0, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error_key(error), "auth.password_reused");
    // A token minted before recovery must not outlive it.
    crate::entities::api_tokens::ActiveModel {
        id: sea_orm::Set(9_001),
        user_id: sea_orm::Set(1),
        workspace_id: sea_orm::Set(1),
        name: sea_orm::Set("pre-reset".into()),
        token_hash: sea_orm::Set("f".repeat(64)),
        prefix: sea_orm::Set("fy_pat_00000".into()),
        expires_at: sea_orm::Set(0),
        last_used_at: sea_orm::Set(0),
        created_at: sea_orm::Set(1),
        created_by: sea_orm::Set(1),
        revoked_at: sea_orm::Set(0),
        revoked_by: sea_orm::Set(0),
    }
    .insert(&s.db)
    .await
    .unwrap();
    let status = reset("user1@example.invalid", "654321", "brand-new-pass")
        .await
        .unwrap();
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    assert!(cookie_account(&s, &session.token).await.is_err());
    let token = crate::entities::api_tokens::Entity::find_by_id(9_001_i64)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(token.revoked_at, 0, "reset must revoke API tokens");
    let user = users::Entity::find_by_id(1)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert!(verify("brand-new-pass", &user.password_hash));
    let history = password_history::Entity::find()
        .filter(password_history::Column::UserId.eq(1))
        .all(&s.db)
        .await
        .unwrap();
    assert_eq!(history.len(), 1);
    assert!(verify("old-password-1", &history[0].password_hash));
    // The code is single use.
    let error = reset("user1@example.invalid", "654321", "another-new-pass")
        .await
        .unwrap_err();
    assert_eq!(error_key(error), "auth.reset_code_invalid");
}

#[tokio::test]
async fn password_reset_hides_accounts_and_limits_guesses_across_codes() {
    use crate::accounts::password;
    use crate::entities::{email_codes, platform_state};
    use axum::extract::{ConnectInfo, Extension};
    use std::time::{Duration, Instant};
    let (_dir, s) = crate::agents::tests::setup().await;
    platform_state::Entity::update_many()
        .col_expr(
            platform_state::Column::MailConfig,
            Expr::value(crate::accounts::mail::sealed_for_tests(&s)),
        )
        .exec(&s.db)
        .await
        .unwrap();
    set_password(&s, 1, "old-password-1").await;
    let id = "reset:user1@example.invalid";
    let request = |email: &'static str, ip: &'static str| {
        let s = s.clone();
        async move {
            let started = Instant::now();
            password::request_code(
                State(s),
                ConnectInfo(ip.parse().unwrap()),
                Extension(TrustedProxies::default()),
                HeaderMap::new(),
                Json(password::ResetRequest {
                    email: email.into(),
                }),
            )
            .await
            .unwrap();
            started.elapsed()
        }
    };
    let reset = |email: &'static str, code: &'static str| {
        let s = s.clone();
        async move {
            let started = Instant::now();
            let outcome = password::reset(
                State(s),
                Json(password::Reset {
                    email: email.into(),
                    code: code.into(),
                    new_password: "brand-new-pass".into(),
                }),
            )
            .await;
            (started.elapsed(), outcome)
        }
    };
    let clear = || async {
        email_codes::Entity::delete_by_id(id)
            .exec(&s.db)
            .await
            .unwrap();
    };
    // Existing and missing accounts do the same hashing work, so response
    // times do not reveal which addresses are registered.
    let (mut known, mut missing, mut cooling) = (Duration::MAX, Duration::MAX, Duration::MAX);
    for _ in 0..3 {
        clear().await;
        known = known.min(request("user1@example.invalid", "198.51.100.1:1").await);
        cooling = cooling.min(request("user1@example.invalid", "198.51.100.2:1").await);
        missing = missing.min(request("nobody@example.invalid", "198.51.100.3:1").await);
    }
    assert!(
        missing * 2 >= known,
        "missing {missing:?} vs known {known:?}"
    );
    assert!(
        cooling * 2 >= known,
        "cooling {cooling:?} vs known {known:?}"
    );
    let (mut with_code, mut without) = (Duration::MAX, Duration::MAX);
    for _ in 0..3 {
        with_code = with_code.min(reset("user1@example.invalid", "000000").await.0);
        without = without.min(reset("nobody@example.invalid", "000000").await.0);
    }
    assert!(
        without * 2 >= with_code,
        "without {without:?} vs with code {with_code:?}"
    );
    // Failed guesses are counted per address across re-issued codes: after
    // ten, even the right code is refused until the window passes.
    for round in 0..3 {
        clear().await;
        request("user1@example.invalid", "198.51.100.4:1").await;
        for _ in 0..if round == 2 { 1 } else { 3 } {
            let _ = reset("user1@example.invalid", "000000").await;
        }
    }
    // 3 (timing) + 3 + 3 + 1 = 10 failures for this address.
    email_codes::Entity::update_many()
        .col_expr(
            email_codes::Column::CodeHash,
            Expr::value(hash("123456").unwrap()),
        )
        .col_expr(email_codes::Column::Count, Expr::value(0))
        .filter(email_codes::Column::Id.eq(id))
        .exec(&s.db)
        .await
        .unwrap();
    let (_, outcome) = reset("user1@example.invalid", "123456").await;
    assert_eq!(
        outcome.unwrap_err().0,
        axum::http::StatusCode::TOO_MANY_REQUESTS
    );
    // Unknown addresses are limited the same way (3 timing failures + 7).
    for _ in 0..7 {
        let (_, outcome) = reset("nobody@example.invalid", "000000").await;
        assert_eq!(outcome.unwrap_err().0, axum::http::StatusCode::BAD_REQUEST);
    }
    let (_, outcome) = reset("nobody@example.invalid", "000000").await;
    assert_eq!(
        outcome.unwrap_err().0,
        axum::http::StatusCode::TOO_MANY_REQUESTS
    );
    let user = users::Entity::find_by_id(1)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert!(verify("old-password-1", &user.password_hash));
}

#[tokio::test]
async fn password_reset_is_offered_only_with_verified_platform_mail() {
    use axum::response::IntoResponse;
    let (_dir, s) = crate::agents::tests::setup().await;
    let read = || async {
        let response = crate::accounts::platform::status(State(s.clone()))
            .await
            .unwrap()
            .into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    assert_eq!(read().await["password_reset"], false);
    crate::entities::platform_state::Entity::update_many()
        .col_expr(
            crate::entities::platform_state::Column::MailConfig,
            Expr::value(crate::accounts::mail::sealed_for_tests(&s)),
        )
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(read().await["password_reset"], true);
}

#[tokio::test]
async fn password_history_on_change() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let passwords: Vec<String> = (1..=6).map(|n| format!("password-{n:02}")).collect();
    set_password(&s, 1, &passwords[0]).await;
    let account = || Account {
        user: crate::agents::tests::admin(1).user,
        session_id: Id::from(1),
        token_id: None,
        token_workspace: None,
    };
    let change = |version: i64, current: &str, new: &str| ProfileUpdate {
        avatar: None,
        version,
        name: "Owner".into(),
        email: "user1@example.invalid".into(),
        new_password: new.into(),
        current_password: current.into(),
    };
    for (index, pair) in passwords.windows(2).enumerate() {
        update_profile(
            State(s.clone()),
            account(),
            Json(change(index as i64 + 1, &pair[0], &pair[1])),
        )
        .await
        .unwrap();
    }
    // Password 6 is current; 2–6 are the five most recent and are refused.
    for reused in &passwords[1..] {
        let error = update_profile(
            State(s.clone()),
            account(),
            Json(change(6, &passwords[5], reused)),
        )
        .await
        .unwrap_err();
        assert_eq!(error_key(error), "auth.password_reused", "{reused}");
    }
    update_profile(
        State(s.clone()),
        account(),
        Json(change(6, &passwords[5], &passwords[0])),
    )
    .await
    .unwrap();
    assert!(
        crate::entities::password_history::Entity::find()
            .filter(crate::entities::password_history::Column::UserId.eq(1))
            .all(&s.db)
            .await
            .unwrap()
            .len()
            <= 4
    );
}

#[tokio::test]
async fn client_reports_follow_rotation_and_do_not_replace_native_with_web() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let report = |kind: &str, version: &str| {
        data_encoding::BASE64URL_NOPAD
            .encode(
                json!({"kind":kind,"version":version})
                    .to_string()
                    .as_bytes(),
            )
            .parse::<HeaderValue>()
            .unwrap()
    };
    let mut headers = HeaderMap::new();
    headers.insert("x-client-info", report("ios", "1.2.3"));
    let issued = start_session_with(&s, &Id::from(1), &s.db, "", "", &headers)
        .await
        .unwrap();
    let first = access_row(&s, &issued.token).await;
    assert_eq!(first.client_changed_by, 1);
    assert_eq!(first.client_changed_at, first.created_at);
    let mut refresh_cookie = refresh_headers(&issued.refresh_token);
    refresh_cookie.insert("x-client-info", report("web", "2.0.0"));
    let (rotated, _) = refresh(State(s.clone()), refresh_cookie).await.unwrap();
    let access = issued_cookie(&rotated, COOKIE);
    let row = access_row(&s, &access).await;
    assert_eq!(row.client_kind.as_deref(), Some("ios"));
    assert_eq!(row.client_changed_at, first.client_changed_at);
    let account = || Account {
        token_id: None,
        user: crate::agents::tests::admin(1).user,
        session_id: row.id.into(),
        token_workspace: None,
    };
    headers.insert("x-client-info", report("ios", "1.2.4"));
    headers.insert(
        header::COOKIE,
        format!("{COOKIE}={access}").parse().unwrap(),
    );
    me(State(s.clone()), account(), headers.clone())
        .await
        .unwrap();
    assert_eq!(
        access_row(&s, &access).await.client_version,
        first.client_version
    );
    sessions::Entity::update_many()
        .col_expr(sessions::Column::ClientChangedAt, Expr::value(1_i64))
        .filter(sessions::Column::Id.eq(row.id))
        .exec(&s.db)
        .await
        .unwrap();
    let mut stale = headers.clone();
    stale.insert(
        header::COOKIE,
        format!("{COOKIE}={}", issued.token).parse().unwrap(),
    );
    me(State(s.clone()), account(), stale).await.unwrap();
    assert_eq!(access_row(&s, &access).await.client_changed_at, 1);
    me(State(s.clone()), account(), headers).await.unwrap();
    let changed = access_row(&s, &access).await;
    assert_eq!(changed.client_version.as_deref(), Some("1.2.4"));
    assert!(changed.client_changed_at > 1);
    let mut renewal = refresh_headers(&issued_cookie(&rotated, REFRESH_COOKIE));
    renewal.insert("x-client-info", report("ios", "1.0.0"));
    let (rotated, _) = refresh(State(s.clone()), renewal).await.unwrap();
    let downgraded = access_row(&s, &issued_cookie(&rotated, COOKIE)).await;
    assert_eq!(downgraded.client_version.as_deref(), Some("1.0.0"));
    assert!(downgraded.client_changed_at > changed.client_changed_at);
    let rows = crate::accounts::sessions::active(&s, 1.into(), row.id.into())
        .await
        .unwrap();
    assert_eq!(
        rows.iter().find(|r| r["current"] == true).unwrap()["client"]["changed_by"],
        "1"
    );
}

#[tokio::test]
async fn monitor_requires_platform_admin_and_filters_live_sessions() {
    use axum::http::StatusCode;
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    let path = "/api/platform/monitor/sessions";
    let cookie = || Credential::Cookie(&issued.token);
    assert_eq!(
        call(&s, "GET", path, cookie(), None).await.0,
        StatusCode::FORBIDDEN
    );
    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .filter(users::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-client-info",
        data_encoding::BASE64URL_NOPAD
            .encode(br#"{"kind":"android","version":"1.2.3-beta"}"#)
            .parse()
            .unwrap(),
    );
    let other = start_session_with(&s, &Id::from(2), &s.db, "", "", &headers)
        .await
        .unwrap();
    let other = access_row(&s, &other.token).await;
    sessions::Entity::update_many()
        .col_expr(sessions::Column::ExpiresAt, Expr::value(1_i64))
        .filter(sessions::Column::Id.eq(other.id))
        .exec(&s.db)
        .await
        .unwrap();
    let filtered = format!("{path}?kind=android&version=1.2.3-beta");
    let (status, result) = call(&s, "GET", &filtered, cookie(), None).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    assert_eq!(result["items"][0]["user_id"], "2");
    assert_eq!(result["items"][0]["client"]["source"], "reported");
    let (_, unknown) = call(
        &s,
        "GET",
        &format!("{path}?kind=unknown&version=unknown"),
        cookie(),
        None,
    )
    .await;
    assert_eq!(unknown["items"][0]["id"], row.id.to_string());
    assert_eq!(unknown["page_size"], 20);
    for invalid in [
        "kind=ios&kind=web",
        "version=1.2",
        "kind=bad",
        "page=0",
        "page_size=101",
    ] {
        assert_eq!(
            call(&s, "GET", &format!("{path}?{invalid}"), cookie(), None)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    session_refresh_tokens::Entity::delete_by_id(other.id)
        .exec(&s.db)
        .await
        .unwrap();
    assert_eq!(
        call(&s, "GET", &filtered, cookie(), None).await.1["total"],
        0
    );
}

#[tokio::test]
async fn setup_registration_and_password_sign_in_store_only_successful_reports() {
    use axum::{Extension, extract::ConnectInfo, response::IntoResponse};
    let (_dir, s) = crate::agents::tests::setup().await;
    let peer = || ConnectInfo("127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap());
    let proxies = || Extension(TrustedProxies::default());
    let headers = |build: &str| {
        let mut headers = HeaderMap::new();
        let report = json!({"kind":"desktop","version":"v1.2.3-alpha","build":build,"arch":"arm64","language":"ja-JP"});
        headers.insert(
            "x-client-info",
            data_encoding::BASE64URL_NOPAD
                .encode(report.to_string().as_bytes())
                .parse()
                .unwrap(),
        );
        headers
    };
    let credentials = json!({"name":"Owner","email":"owner@example.invalid","password":"Account-password-123","token":"setup-secret"});
    std::fs::write(s.data_dir.join("setup-token"), "setup-secret").unwrap();
    let setup = crate::accounts::platform::initialize(
        State(s.clone()),
        peer(),
        proxies(),
        headers("setup"),
        Json(serde_json::from_value(credentials).unwrap()),
    )
    .await
    .unwrap()
    .into_response();
    let member =
        json!({"name":"Member","email":"member@example.invalid","password":"Account-password-123"});
    let registered = register(
        State(s.clone()),
        peer(),
        proxies(),
        headers("register"),
        Json(serde_json::from_value(member.clone()).unwrap()),
    )
    .await
    .unwrap()
    .into_response();
    let signed = login(
        State(s.clone()),
        peer(),
        proxies(),
        None,
        headers("password"),
        Json(serde_json::from_value(member.clone()).unwrap()),
    )
    .await
    .unwrap();
    for (response, build) in [
        (setup, "setup"),
        (registered, "register"),
        (signed, "password"),
    ] {
        let row = access_row(&s, &issued_cookie(response.headers(), COOKIE)).await;
        assert_eq!(row.client_build.as_deref(), Some(build));
        assert_eq!(row.client_version.as_deref(), Some("1.2.3-alpha"));
        assert_eq!(row.client_changed_by, row.user_id);
        assert_eq!(row.client_changed_at, row.created_at);
    }
    let mut wrong = member;
    wrong["password"] = json!("bad-password");
    assert!(
        login(
            State(s.clone()),
            peer(),
            proxies(),
            None,
            headers("failure"),
            Json(serde_json::from_value(wrong).unwrap())
        )
        .await
        .is_err()
    );
    assert_eq!(sessions::Entity::find().all(&s.db).await.unwrap().len(), 3);
}

#[tokio::test]
async fn identical_reports_are_noops_and_competing_changes_share_one_window() {
    let (_dir, s) = crate::agents::tests::setup().await;
    let issued = start_session(&s, &Id::from(1), &s.db).await.unwrap();
    let row = access_row(&s, &issued.token).await;
    assert_eq!((row.client_changed_at, row.client_changed_by), (0, 0));
    let send = |build: &str| {
        let mut h = HeaderMap::new();
        let data = json!({"kind":"web","version":"1.0.0","build":build,"arch":"any"});
        h.insert(
            "x-client-info",
            data_encoding::BASE64URL_NOPAD
                .encode(data.to_string().as_bytes())
                .parse()
                .unwrap(),
        );
        Snapshot::reported(&h).unwrap().restore(
            &s,
            1,
            row.id,
            row.token_hash.clone(),
            SEEN_EVERY_MS,
        )
    };
    send("ABC").await.unwrap();
    sessions::Entity::update_many()
        .col_expr(sessions::Column::ClientChangedAt, Expr::value(1_i64))
        .filter(sessions::Column::Id.eq(row.id))
        .exec(&s.db)
        .await
        .unwrap();
    for _ in 0..100 {
        send("ABC").await.unwrap();
    }
    assert_eq!(access_row(&s, &issued.token).await.client_changed_at, 1);
    let (a, b) = tokio::join!(send("abc"), send("Abc"));
    a.unwrap();
    b.unwrap();
    let changed = access_row(&s, &issued.token).await;
    assert!(matches!(
        changed.client_build.as_deref(),
        Some("abc" | "Abc")
    ));
    assert!(changed.client_changed_at > 1);
    send("new").await.unwrap();
    let last = access_row(&s, &issued.token).await;
    assert_eq!(last.client_build, changed.client_build);
    assert_eq!(last.client_changed_at, changed.client_changed_at);
    session_refresh_tokens::Entity::delete_by_id(row.id)
        .exec(&s.db)
        .await
        .unwrap();
    sessions::Entity::delete_by_id(row.id)
        .exec(&s.db)
        .await
        .unwrap();
    send("revoked").await.unwrap();
    assert!(
        sessions::Entity::find_by_id(row.id)
            .one(&s.db)
            .await
            .unwrap()
            .is_none()
    );
}
