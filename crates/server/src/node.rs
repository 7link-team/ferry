//! What the node program of a Ferry cluster gives the server it starts: the
//! one-time setup token it has shown to the operator.
use crate::{db, entities::hosts, error::Result, hosts::runner, snowflake::Id, state::AppState};
use anyhow::Context;
use sea_orm::{ConnectionTrait, EntityTrait, Set};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

static SETUP_TOKEN: OnceLock<PathBuf> = OnceLock::new();
static HOST_NAME: OnceLock<String> = OnceLock::new();
static CLUSTER_MACHINE: OnceLock<()> = OnceLock::new();
static OPERATOR_TOKEN: OnceLock<String> = OnceLock::new();

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_CLUSTER_MACHINE: ();
}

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
    operator_token: Option<&Path>,
    cluster_member: bool,
    master_key: Option<&str>,
) -> anyhow::Result<()> {
    if let Some(path) = setup_token {
        secret(&path)?;
        let _ = SETUP_TOKEN.set(path);
    }
    if let Some(path) = host_token {
        secret(path)?;
        let _ = HOST_NAME.set(host_name.unwrap_or_default());
    }
    if host_token.is_some() || cluster_member {
        // Every cluster server answers membership requests. The database can be anywhere.
        let _ = CLUSTER_MACHINE.set(());
        crate::members::configure(master_key.context("cluster mode requires a shared Vault key")?);
    }
    if let Some(path) = operator_token {
        let _ = OPERATOR_TOKEN.set(secret(path)?);
    }
    Ok(())
}

pub fn setup_token() -> Option<&'static Path> {
    SETUP_TOKEN.get().map(PathBuf::as_path)
}

pub(crate) fn is_cluster_machine() -> bool {
    #[cfg(test)]
    if TEST_CLUSTER_MACHINE.try_with(|_| ()).is_ok() {
        return true;
    }
    CLUSTER_MACHINE.get().is_some()
}

pub fn host_name() -> Option<&'static str> {
    HOST_NAME.get().map(String::as_str)
}

pub(crate) fn operator_token() -> Option<&'static str> {
    OPERATOR_TOKEN.get().map(String::as_str)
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
}
