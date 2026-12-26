//! Reviewing and trusting a changed SSH host key.
//!
//! The first connection records the fingerprint; a different one is refused.
//! After a reinstall someone has to compare both and accept the new one here.
//! Nothing accepts a change by itself: it looks the same as an interception.

use super::{activity_in, remote::Host, ssh};
use crate::{
    accounts::workspace::Scope,
    entities::hosts,
    error::{ApiError, Json, Path, Result},
    i18n::Message,
    snowflake::Id,
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, TransactionTrait, sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};

async fn ssh_host(conn: &impl ConnectionTrait, scope: &Scope, id: Id) -> Result<hosts::Model> {
    hosts::Entity::find_by_id(i64::from(id))
        .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
        .filter(hosts::Column::Connection.eq("ssh"))
        .one(conn)
        .await?
        .ok_or_else(ApiError::missing)
}

/// `POST .../nodes/{id}/host-key-checks`: the recorded and the presented fingerprint.
pub async fn check(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let id = id.parse::<Id>().map_err(|_| ApiError::missing())?;
    scope.require("hosts.read")?;
    let row = ssh_host(&s.db, &scope, id).await?;
    let host = Host {
        id,
        workspace_id: scope.workspace_id,
        credential_id: Id::from(row.credential_id),
        name: row.name,
        address: row.address,
        port: row.port as u16,
        username: row.username,
        connection: row.connection,
        host_key: row.host_key.clone(),
    };
    let presented = ssh::presented_key(&s, &host, row.jump_host_id).await?;
    Ok(Json(json!({
        "changed": !row.host_key.is_empty() && row.host_key != presented,
        "recorded": row.host_key,
        "presented": presented,
    })))
}

#[derive(Deserialize)]
pub struct Trust {
    /// The recorded fingerprint the reviewer compared against.
    recorded: String,
    fingerprint: String,
}

fn valid(fingerprint: &str) -> bool {
    fingerprint.strip_prefix("SHA256:").is_some_and(|hash| {
        hash.len() == 43
            && hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    })
}

/// `PUT .../nodes/{id}/host-key`: replaces the recorded fingerprint with the reviewed one.
pub async fn trust(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, String)>,
    Json(body): Json<Trust>,
) -> Result<Json<Value>> {
    let id = id.parse::<Id>().map_err(|_| ApiError::missing())?;
    // Vouching for a machine's identity is a person's decision.
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::forbidden());
    }
    scope.require("hosts.update")?;
    // The stored credential is sent to whichever machine is trusted here.
    scope.require("credentials.use")?;
    if !valid(&body.fingerprint) {
        return Err(ApiError::localized(
            StatusCode::BAD_REQUEST,
            Message::new("hosts.hostKeyInvalid"),
        ));
    }
    let tx = s.db.begin().await?;
    let row = ssh_host(&tx, &scope, id).await?;
    // The record version stays: an edit form open elsewhere does not contain this field.
    let affected = hosts::Entity::update_many()
        .col_expr(
            hosts::Column::HostKey,
            Expr::value(body.fingerprint.clone()),
        )
        .filter(hosts::Column::Id.eq(id))
        .filter(hosts::Column::HostKey.eq(&body.recorded))
        .filter(hosts::Column::Address.eq(&row.address))
        .filter(hosts::Column::Port.eq(row.port))
        .exec(&tx)
        .await?
        .rows_affected;
    if affected == 0 {
        return Err(ApiError::localized(
            StatusCode::CONFLICT,
            Message::new("hosts.recordChanged"),
        ));
    }
    activity_in(
        &s,
        &tx,
        &scope,
        "trust-host-key",
        "hosts",
        &id,
        json!({"name": row.name, "before": body.recorded, "after": body.fingerprint}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::{admin, setup};
    use russh::{
        keys::{
            HashAlg, PrivateKey,
            ssh_key::private::{Ed25519Keypair, KeypairData},
        },
        server,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct Logins(Arc<AtomicUsize>);
    impl server::Handler for Logins {
        type Error = russh::Error;
        async fn auth_password(
            &mut self,
            _: &str,
            _: &str,
        ) -> std::result::Result<server::Auth, Self::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(server::Auth::Accept)
        }
    }

    /// A real SSH server on `listener` whose key comes from `seed`.
    fn serve(
        listener: tokio::net::TcpListener,
        seed: u8,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let pair = KeypairData::from(Ed25519Keypair::from_seed(&[seed; 32]));
        let key = PrivateKey::new(pair, "").unwrap();
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let config = Arc::new(server::Config {
            keys: vec![key],
            ..Default::default()
        });
        let logins = Arc::new(AtomicUsize::new(0));
        let handler = Logins(logins.clone());
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (config, handler) = (config.clone(), handler.clone());
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, stream, handler).await {
                        let _ = session.await;
                    }
                });
            }
        });
        (fingerprint, logins, task)
    }

    #[tokio::test]
    async fn a_changed_host_key_is_shown_without_logging_in_and_trusted_only_on_purpose() {
        let (_dir, s) = setup().await;
        let user = admin(1);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (first, logins, server) = serve(listener, 1);
        let (_, Json(secret)) = crate::credentials::create(
            State(s.clone()),
            user.clone(),
            Json(
                serde_json::from_value(
                    json!({"name":"ssh","kind":"password","username":"root","secret":"fixture"}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        let body = |port: u16, version: i64| -> super::super::HostBody {
            serde_json::from_value(json!({"name":"h","connection":"ssh","address":"127.0.0.1",
                "port":port,"username":"root","credential_id":secret["id"],"version":version}))
            .unwrap()
        };
        let (_, Json(created)) = super::super::create_host(
            State(s.clone()),
            user.clone(),
            Json(body(address.port(), 1)),
        )
        .await
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        let path = || Path(("1".to_owned(), id.clone()));
        let row = || async {
            hosts::Entity::find_by_id(id.parse::<i64>().unwrap())
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
        };
        let connect = || async {
            super::super::remote::open(&s, &1.into(), &id.parse().unwrap())
                .await
                .map(|_| ())
        };
        let review = || check(State(s.clone()), user.clone(), path());
        let accept = |scope: &Scope, recorded: &str, fingerprint: &str| {
            trust(
                State(s.clone()),
                scope.clone(),
                path(),
                Json(Trust {
                    recorded: recorded.into(),
                    fingerprint: fingerprint.into(),
                }),
            )
        };

        // An Agent may look, but not decide whom to trust.
        let refused = crate::platform_tools::as_agent(1.into(), accept(&user, "", "x")).await;
        assert_eq!(
            axum::response::IntoResponse::into_response(refused.unwrap_err()).status(),
            StatusCode::FORBIDDEN
        );

        // Looking at a new host records nothing and never sends the password.
        let Json(seen) = review().await.unwrap();
        assert_eq!(
            seen,
            json!({"changed":false,"recorded":"","presented":first})
        );
        assert_eq!(row().await.host_key, "");
        assert_eq!(logins.load(Ordering::SeqCst), 0);
        connect().await.unwrap();
        assert_eq!(row().await.host_key, first);
        assert_eq!(logins.load(Ordering::SeqCst), 1);

        // The machine is reinstalled: same address, another key.
        server.abort();
        let _ = server.await;
        let listener = tokio::net::TcpListener::bind(address).await.unwrap();
        let (second, logins, _server) = serve(listener, 2);
        assert_eq!(connect().await.unwrap_err().0, StatusCode::CONFLICT);
        let Json(seen) = review().await.unwrap();
        assert_eq!(
            seen,
            json!({"changed":true,"recorded":first,"presented":second})
        );
        assert_eq!(row().await.host_key, first, "reviewing changes nothing");
        assert_eq!(logins.load(Ordering::SeqCst), 0, "no credential was sent");

        // Either right missing, a malformed value or an outdated comparison is refused.
        for missing in ["hosts.update", "credentials.use"] {
            let mut limited = user.clone();
            limited.permissions.retain(|p| p != missing);
            let refused = accept(&limited, &first, &second).await.unwrap_err();
            assert_eq!(refused.0, StatusCode::FORBIDDEN);
        }
        for bad in ["", "SHA256:short", &second.replace("SHA256", "MD5")] {
            let refused = accept(&user, &first, bad).await.unwrap_err();
            assert_eq!(refused.0, StatusCode::BAD_REQUEST);
        }
        let outdated = accept(&user, &second, &second).await.unwrap_err();
        assert_eq!(outdated.0, StatusCode::CONFLICT);
        let mut elsewhere = admin(2);
        elsewhere.workspace_id = 2.into();
        let foreign = accept(&elsewhere, &first, &second).await.unwrap_err();
        assert_eq!(foreign.0, StatusCode::NOT_FOUND);
        assert_eq!(row().await.host_key, first);

        accept(&user, &first, &second).await.unwrap();
        connect().await.unwrap();
        assert_eq!(row().await.host_key, second);
        use crate::entities::activity;
        let log = activity::Entity::find()
            .filter(activity::Column::Action.eq("trust-host-key"))
            .all(&s.db)
            .await
            .unwrap();
        assert_eq!(log.len(), 1);
        assert!(log[0].details.contains(&first) && log[0].details.contains(&second));

        // Renaming keeps the fingerprint; another port is another server.
        let save =
            |body| super::super::update_host(State(s.clone()), user.clone(), path(), Json(body));
        save(body(address.port(), row().await.version))
            .await
            .unwrap();
        assert_eq!(row().await.host_key, second);
        save(body(1, row().await.version)).await.unwrap();
        assert_eq!(row().await.host_key, "");
    }
}
