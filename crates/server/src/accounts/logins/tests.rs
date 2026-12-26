use super::*;
use crate::accounts::auth;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    routing::{get, post},
};
use tower_service::Service;

async fn setup() -> (tempfile::TempDir, AppState, Router) {
    let (dir, s) = crate::agents::tests::setup().await;
    let now = db::now();
    for (id, email, active) in [(41, "one@example.test", 1), (42, "two@example.test", 0)] {
        users::Entity::insert(users::ActiveModel {
            id: Set(id),
            email: Set(email.into()),
            name: Set(format!("Person {id}")),
            password_hash: Set(auth::hash("right password").unwrap()),
            last_login_at: Set(None),
            last_login_ip: Set(None),
            active: Set(active),
            is_superadmin: Set(0),
            version: Set(1),
            created_at: Set(now),
            updated_at: Set(now),
        })
        .exec(&s.db)
        .await
        .unwrap();
    }
    let app = Router::new()
        .route("/sessions", post(auth::login))
        .route("/logins", get(list))
        .route("/platform", get(list_platform))
        .layer(axum::Extension(auth::TrustedProxies(vec![])))
        .with_state(s.clone());
    (dir, s, app)
}

async fn login(app: &mut Router, email: &str, password: &str) -> (StatusCode, String) {
    let mut request = Request::post("/sessions")
        .header("content-type", "application/json")
        .header("user-agent", "Firefox/1")
        .body(Body::from(
            json!({"email":email,"password":password}).to_string(),
        ))
        .unwrap();
    let peer: std::net::SocketAddr = "192.0.2.7:1000".parse().unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    let response = app.call(request).await.unwrap();
    let cookie = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().split(';').next().unwrap())
        .collect::<Vec<_>>()
        .join("; ");
    (response.status(), cookie)
}

async fn read(app: &mut Router, path: &str, cookie: &str) -> (StatusCode, Value) {
    let request = Request::get(path)
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.call(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

#[tokio::test]
async fn successes_and_failures_are_kept_per_account() {
    let (_dir, s, mut app) = setup().await;
    assert_eq!(
        login(&mut app, "one@example.test", "wrong password")
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        login(&mut app, "two@example.test", "right password")
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    login(&mut app, "nobody@example.test", "wrong password").await;
    assert_eq!(records::Entity::find().count(&s.db).await.unwrap(), 2);
    let (status, cookie) = login(&mut app, "one@example.test", "right password").await;
    assert_eq!(status, StatusCode::OK);

    let (_, own) = read(&mut app, "/logins", &cookie).await;
    let summary: Vec<_> = own["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            assert_eq!(item["ip"], "192.0.2.7");
            assert_eq!(item["user_agent"], "Firefox/1");
            assert_eq!(item["location"], Value::Null);
            (
                item["result"].as_str().unwrap(),
                item["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(summary, [("success", ""), ("failed", "password")]);
    let (_, failed) = read(&mut app, "/logins?result=failed", &cookie).await;
    assert_eq!(failed["total"], 1);
    let (status, _) = read(&mut app, "/logins?user_id=42", &cookie).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        read(&mut app, "/platform", &cookie).await.0,
        StatusCode::FORBIDDEN
    );

    users::Entity::update_many()
        .col_expr(users::Column::IsSuperadmin, Expr::value(1))
        .filter(users::Column::Id.eq(41))
        .exec(&s.db)
        .await
        .unwrap();
    for (query, total) in [
        ("", 3),
        ("?user_id=42", 1),
        ("?q=TWO@", 1),
        ("?q=person%2041", 2),
        ("?q=192.0.2.7", 3),
        ("?q=198.51", 0),
        ("?result=failed", 2),
    ] {
        let (_, all) = read(&mut app, &format!("/platform{query}"), &cookie).await;
        assert_eq!(all["total"], total, "{query}: {all}");
    }
    let (_, disabled) = read(&mut app, "/platform?user_id=42", &cookie).await;
    assert_eq!(disabled["items"][0]["reason"], "disabled");
    assert_eq!(disabled["items"][0]["user_name"], "Person 42");
}

#[tokio::test]
async fn failures_are_bounded_and_old_history_is_removed() {
    let (_dir, s, _) = setup().await;
    let attempt = || auth::attempt(41, "password", "192.0.2.7", "x");
    for _ in 0..FAILURES_PER_HOUR + 5 {
        failed(&s, attempt(), "password").await;
    }
    let count = || records::Entity::find().count(&s.db);
    assert_eq!(count().await.unwrap(), FAILURES_PER_HOUR);
    succeeded(&s, attempt()).await;
    let day = 86_400_000;
    records::Entity::update_many()
        .col_expr(
            records::Column::CreatedAt,
            Expr::value(db::now() - 91 * day),
        )
        .filter(records::Column::Result.eq("failed"))
        .exec(&s.db)
        .await
        .unwrap();
    prune(&s).await.unwrap();
    assert_eq!(count().await.unwrap(), 1);
}

#[tokio::test]
async fn the_recorded_place_is_shown_as_it_was() {
    let (_dir, s, _) = setup().await;
    succeeded(&s, auth::attempt(41, "otp", "8.8.8.8", "x")).await;
    let row = records::Entity::find().one(&s.db).await.unwrap().unwrap();
    assert_eq!(view(&s, row.clone())["location"], Value::Null);
    let row = records::Model {
        country: "MY".into(),
        region: "Penang".into(),
        ..row
    };
    assert_eq!(
        view(&s, row)["location"],
        json!({"country":"MY","region":"Penang","city":""})
    );
}

#[tokio::test]
async fn unavailable_history_changes_neither_sign_in_nor_counting() {
    use sea_orm::ConnectionTrait;
    let (_dir, s, mut app) = setup().await;
    s.db.execute_unprepared("DROP TABLE login_records")
        .await
        .unwrap();
    let wrong = login(&mut app, "one@example.test", "wrong password").await;
    assert_eq!(wrong.0, StatusCode::UNAUTHORIZED);
    let counted = crate::entities::login_guards::Entity::find()
        .count(&s.db)
        .await
        .unwrap();
    assert!(counted > 0);
    let right = login(&mut app, "one@example.test", "right password").await;
    assert_eq!(right.0, StatusCode::OK);
}
