//! What the node program of a Ferry cluster gives the server it starts: the
//! one-time setup token it has shown to the operator, and the token this very
//! host will enrol with once there is a workspace for it.
use crate::{
    db,
    entities::{hosts, workspaces},
    error::Result,
    hosts::runner,
    snowflake::Id,
    state::AppState,
};
use anyhow::Context;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, Set};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub struct Host {
    token: String,
    name: String,
}

static SETUP_TOKEN: OnceLock<PathBuf> = OnceLock::new();
static HOST: OnceLock<Host> = OnceLock::new();

fn secret(path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the token file {}", path.display()))?;
    let token = text.trim();
    anyhow::ensure!(
        token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
        "the token file {} does not hold a token",
        path.display()
    );
    Ok(token.to_owned())
}

/// Checked before anything is served: a server that silently made up its own
/// setup token would leave the operator with a link that does not work.
pub fn configure(
    setup_token: Option<PathBuf>,
    host_token: Option<&Path>,
    host_name: Option<String>,
) -> anyhow::Result<()> {
    if let Some(path) = setup_token {
        secret(&path)?;
        let _ = SETUP_TOKEN.set(path);
    }
    if let Some(path) = host_token {
        let _ = HOST.set(Host {
            token: secret(path)?,
            name: host_name.unwrap_or_default(),
        });
        crate::members::configure();
    }
    Ok(())
}

pub fn setup_token() -> Option<&'static Path> {
    SETUP_TOKEN.get().map(PathBuf::as_path)
}

pub fn host() -> Option<&'static Host> {
    HOST.get()
}

/// Gives the first workspace the hosts of this cluster, in the transaction
/// that creates the workspace.
pub async fn adopt(
    s: &AppState,
    conn: &impl ConnectionTrait,
    workspace: Id,
    host: Option<&Host>,
) -> Result<()> {
    if workspaces::Entity::find().count(conn).await? != 1 {
        return Ok(());
    }
    if let Some(host) = host {
        add_host(s, conn, workspace, &host.token, &host.name).await?;
    }
    crate::members::adopt(s, conn, workspace).await
}

/// The host that has this token, added to the workspace if there is none. Its
/// runner enrols by itself: the token is the host's connection token, which
/// it may present again if an answer gets lost.
pub async fn add_host(
    s: &AppState,
    conn: &impl ConnectionTrait,
    workspace: Id,
    token: &str,
    name: &str,
) -> Result<i64> {
    if let Some(id) = host_with(conn, token).await? {
        return Ok(id);
    }
    let (id, now) = (s.next_id()?, db::now());
    hosts::Entity::insert(hosts::ActiveModel {
        id: Set(id.into()),
        workspace_id: Set(workspace.into()),
        name: Set(runner::reported_name(name)),
        address: Set(String::new()),
        port: Set(0),
        username: Set(String::new()),
        connection: Set("runner".into()),
        state: Set("offline".into()),
        group_id: Set(0),
        description: Set(String::new()),
        host_key: Set(String::new()),
        runner_key_hash: Set(String::new()),
        enroll_token: Set(s.vault.seal(token, &runner::command_aad(workspace, id))?),
        enroll_token_hash: Set(runner::fingerprint(token)),
        os: Set(String::new()),
        arch: Set(String::new()),
        agent_version: Set(String::new()),
        metrics: Set(String::new()),
        seen_at: Set(0),
        created_at: Set(now),
        updated_at: Set(now),
        version: Set(1),
        ..Default::default()
    })
    .exec(conn)
    .await?;
    Ok(id.into())
}

pub async fn host_with(conn: &impl ConnectionTrait, token: &str) -> Result<Option<i64>> {
    let found = hosts::Entity::find()
        .filter(hosts::Column::EnrollTokenHash.eq(runner::fingerprint(token)))
        .one(conn)
        .await?;
    Ok(found.map(|host| host.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_readable_file_with_a_token_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        assert!(secret(&path).is_err(), "missing");
        for bad in ["", "\n", "short", &"g".repeat(64)] {
            std::fs::write(&path, bad).unwrap();
            assert!(secret(&path).is_err(), "{bad:?}");
        }
        std::fs::write(&path, format!("{}\n", "a".repeat(64))).unwrap();
        assert_eq!(secret(&path).unwrap(), "a".repeat(64));
    }

    #[tokio::test]
    async fn the_first_workspace_gets_this_host_and_its_token_enrols_repeatedly() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let host = Host {
            token: "ab".repeat(32),
            name: "node-1".into(),
        };
        workspaces::Entity::delete_many().exec(&s.db).await.unwrap();
        for id in [71, 72] {
            workspaces::Entity::insert(workspaces::ActiveModel {
                id: Set(id),
                slug: Set(format!("w-{id}")),
                name: Set("W".into()),
                join_code: Set(id.to_string()),
                avatar: Set(None),
                timezone: Set(None),
                owner_id: Set(1),
                pipeline_run_number: Set(0),
                workflow_execution_number: Set(0),
                created_at: Set(0),
                updated_at: Set(0),
            })
            .exec(&s.db)
            .await
            .unwrap();
            adopt(&s, &s.db, Id::from(id), Some(&host)).await.unwrap();
        }
        let hash = runner::fingerprint(&host.token);
        let found = hosts::Entity::find()
            .filter(hosts::Column::EnrollTokenHash.eq(hash))
            .all(&s.db)
            .await
            .unwrap();
        assert_eq!(found.len(), 1, "only the first workspace");
        assert_eq!(
            (found[0].workspace_id, found[0].name.as_str()),
            (71, "node-1")
        );
        for _ in 0..2 {
            runner::bootstrap_token(&s.db, &host.token).await.unwrap();
        }
    }
}
