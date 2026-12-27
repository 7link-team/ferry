//! Pure Git polling reads advertised refs on a selected Runner, never a checkout.
use super::{Config, connections, polling};
use crate::{
    accounts::workspace::Scope,
    entities::hosts,
    error::{ApiError, Result},
    hosts::channel::HostChannel,
    pipelines::runs::{credential_environment, quote},
    snowflake::Id,
    state::AppState,
};
use ferry_protocol::resources::ResourcePolicy;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::{mpsc, watch};

const SETUP: Duration = Duration::from_secs(15);

struct CancelOnDrop(watch::Sender<bool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

fn failed() -> ApiError {
    // Neither command errors nor Git stderr may expose credential-bearing URLs.
    ApiError::localized(
        axum::http::StatusCode::BAD_REQUEST,
        crate::i18n::Message::new("repository.monitor.gitCheckFailed"),
    )
}

pub(super) async fn snapshot(
    s: &AppState,
    connection: &connections::Model,
    config: &Config,
) -> Result<polling::Snapshot> {
    if connection.provider != "git" || connection.state != "connected" {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("repository.monitor.gitConnectionRequired"),
        ));
    }
    if config.all_repositories || config.repositories.is_empty() {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("repository.monitor.gitRepositoriesRequired"),
        ));
    }
    let scope =
        Scope::for_actor(s, connection.workspace_id.into(), connection.user_id.into()).await?;
    scope.require("repositories.read")?;
    scope.require("credentials.read")?;
    scope.require("hosts.terminal")?;
    let runner: Id = config.runner_id.parse().map_err(|_| {
        ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("repository.monitor.gitRunnerRequired"),
        )
    })?;
    let host = hosts::Entity::find_by_id(i64::from(runner))
        .filter(hosts::Column::WorkspaceId.eq(connection.workspace_id))
        .one(&s.db)
        .await?
        .ok_or_else(ApiError::missing)?;
    if host.connection != "runner" {
        return Err(ApiError::localized(
            axum::http::StatusCode::BAD_REQUEST,
            crate::i18n::Message::new("repository.monitor.gitRunnerOnly"),
        ));
    }
    for address in &config.repositories {
        let (provider, credential) = crate::repositories::auth::resolve_connection(
            s,
            &s.db,
            &scope,
            connection.id.into(),
            address,
        )
        .await?;
        if provider != "git" || i64::from(credential) != connection.credential_id {
            return Err(failed());
        }
    }
    let credential = if connection.credential_id == 0 {
        None
    } else {
        crate::repositories::auth::ensure_fresh(
            s,
            connection.workspace_id.into(),
            connection.credential_id.into(),
        )
        .await?;
        Some(
            crate::credentials::unseal(
                s,
                &connection.workspace_id.into(),
                &connection.credential_id.into(),
            )
            .await?,
        )
    };
    let ch = crate::hosts::remote::open(s, &connection.workspace_id.into(), &runner)
        .await
        .map_err(|_| failed())?;
    let windows = host.os == "windows";
    let machine = crate::members::ownership::is_machine(&s.db, host.id).await?;
    let policy = crate::accounts::resource_policy::load(&s.db).await?;
    let addresses = config.repositories.clone();
    let (cancel, mut stopped) = watch::channel(false);
    let _cancel_on_drop = CancelOnDrop(cancel);
    // A dropped polling/lease future must not drop the credential cleanup future.
    // The owned task finishes its bounded Git command and cleans up independently.
    let poll = tokio::spawn(async move {
        let (ch, private): (Box<dyn HostChannel>, String) = if windows {
            let shell = crate::hosts::windows_shell::GitShell::open(ch)
                .await
                .map_err(|_| failed())?;
            let private = shell
                .private_dir("git-monitor")
                .await
                .map_err(|_| failed())?;
            (Box::new(shell), private)
        } else {
            let private = format!("/tmp/git-monitor-{}", uuid::Uuid::new_v4());
            let made = ch
                .exec(&format!("umask 077; mkdir {}", quote(&private)), SETUP)
                .await
                .map_err(|_| failed())?;
            if made.code != 0 {
                return Err(failed());
            }
            (ch, private)
        };
        let result = tokio::select! {
            result = read_refs(ch.as_ref(), &private, credential.as_ref(), &addresses, stopped.clone(), &policy) => result,
            _ = stopped.wait_for(|cancelled| *cancelled), if machine => Err(failed()),
        };
        let cleaned = ch
            .exec(&format!("rm -rf -- {}", quote(&private)), SETUP)
            .await
            .map_err(|_| failed())?;
        if cleaned.code != 0 {
            return Err(failed());
        }
        result
    });
    tokio::select! {
        result = poll => result.map_err(|_| failed())?,
        _ = crate::members::ownership::wait_for_revocation(|| async {
            let scope = Scope::for_actor(s, connection.workspace_id.into(), connection.user_id.into()).await?;
            scope.require("repositories.read")?;
            scope.require("credentials.read")?;
            scope.require("hosts.terminal")?;
            crate::members::ownership::require_machine_share(&s.db, host.id, connection.workspace_id).await
        }), if machine => Err(ApiError::localized(
            axum::http::StatusCode::FORBIDDEN,
            crate::i18n::Message::new("execution.machinePermissionRevoked"),
        )),
    }
}

async fn read_refs(
    ch: &dyn HostChannel,
    private: &str,
    credential: Option<&(String, String, String)>,
    addresses: &[String],
    stopped: watch::Receiver<bool>,
    policy: &ResourcePolicy,
) -> Result<polling::Snapshot> {
    let mut snapshot = BTreeMap::new();
    for address in addresses {
        if *stopped.borrow() {
            return Err(failed());
        }
        let environment = environment(ch, private, credential).await?;
        if *stopped.borrow() {
            return Err(failed());
        }
        let output = capture(
            ch,
            &script(private, &environment, address),
            stopped.clone(),
            policy,
        )
        .await?;
        snapshot.insert(address.clone(), parse(&output)?);
    }
    Ok(snapshot)
}

async fn environment(
    ch: &dyn HostChannel,
    private: &str,
    credential: Option<&(String, String, String)>,
) -> Result<String> {
    let mut environment = credential_environment(ch, private, credential)
        .await
        .map_err(|_| failed())?;
    if !credential.is_some_and(|(kind, _, _)| kind != "ssh-key") {
        // The shared helper only resets credential helpers for password auth.
        environment.push_str(
            "unset GIT_ASKPASS SSH_ASKPASS\nexport GIT_CONFIG_COUNT=2\nexport GIT_CONFIG_KEY_0=credential.helper\nexport GIT_CONFIG_VALUE_0=''\nexport GIT_CONFIG_KEY_1=core.askPass\nexport GIT_CONFIG_VALUE_1=''\n",
        );
    }
    Ok(environment)
}

fn script(private: &str, environment: &str, address: &str) -> String {
    // Git runs without a local repository, inherited config, or arbitrary remote
    // helpers. The URL has already passed the connection's protocol validation.
    format!(
        "umask 077\ntrap {} EXIT\ntrap 'exit 1' HUP INT TERM\nunset GIT_CONFIG_PARAMETERS GIT_CONFIG_COUNT GIT_DIR GIT_WORK_TREE\nexport GIT_CONFIG_NOSYSTEM=1\nexport GIT_CONFIG_GLOBAL=/dev/null\nexport GIT_ALLOW_PROTOCOL=http:https:ssh:git\n{environment}cd {} || exit 1\ngit ls-remote --heads --tags --refs -- {}\n",
        quote(&format!(
            "rm -f -- {} {} {} {}",
            quote(&format!("{private}/key")),
            quote(&format!("{private}/username")),
            quote(&format!("{private}/password")),
            quote(&format!("{private}/credential-helper")),
        )),
        quote(private),
        quote(address),
    )
}

async fn capture(
    ch: &dyn HostChannel,
    script: &str,
    mut owner: watch::Receiver<bool>,
    policy: &ResourcePolicy,
) -> Result<Vec<u8>> {
    let (output, mut receiver) = mpsc::channel(16);
    let (cancel, stop) = watch::channel(*owner.borrow());
    let timeout = policy
        .task_timeout_seconds
        .map(Duration::from_secs)
        .unwrap_or(Duration::ZERO);
    let exec = ch.exec_stream(script, timeout, output, stop);
    let collect = async {
        let mut bytes = Vec::new();
        let mut received = 0usize;
        let mut oversized = false;
        let mut cancelled = *owner.borrow();
        loop {
            let next = tokio::select! {
                next = receiver.recv() => next,
                _ = owner.changed(), if !cancelled => {
                    cancelled = true;
                    let _ = cancel.send(true);
                    continue;
                }
            };
            let Some((stream, chunk)) = next else { break };
            if !oversized {
                received = received.checked_add(chunk.len()).ok_or_else(failed)?;
                if !ferry_protocol::resources::allows(policy.command_output_bytes, received) {
                    oversized = true;
                    let _ = cancel.send(true);
                    bytes.clear();
                } else if stream == "stdout" {
                    bytes.extend_from_slice(&chunk);
                }
            }
        }
        if oversized || cancelled {
            Err(failed())
        } else {
            Ok(bytes)
        }
    };
    let (status, bytes) = tokio::join!(exec, collect);
    if status.map_err(|_| failed())? != 0 {
        return Err(failed());
    }
    bytes
}

fn parse(bytes: &[u8]) -> Result<polling::Repository> {
    let text = std::str::from_utf8(bytes).map_err(|_| failed())?;
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(failed());
    }
    let mut result = polling::Repository::default();
    for line in text.lines() {
        let (sha, reference) = line.split_once('\t').ok_or_else(failed)?;
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(failed());
        }
        let (map, name) = if let Some(name) = reference.strip_prefix("refs/heads/") {
            (&mut result.branches, name)
        } else if let Some(name) = reference.strip_prefix("refs/tags/") {
            (&mut result.tags, name)
        } else {
            return Err(failed());
        };
        if !valid_ref(name) || map.insert(name.into(), sha.to_ascii_lowercase()).is_some() {
            return Err(failed());
        }
    }
    Ok(result)
}

fn valid_ref(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .bytes()
            .any(|b| b <= b' ' || b == 127 || b"~^:?*[\\".contains(&b))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OutputFixture(Vec<(&'static str, Vec<u8>)>);
    #[async_trait::async_trait]
    impl HostChannel for OutputFixture {
        async fn exec_stream(
            &self,
            _: &str,
            _: Duration,
            output: mpsc::Sender<(String, Vec<u8>)>,
            _: watch::Receiver<bool>,
        ) -> Result<i32> {
            for (stream, bytes) in &self.0 {
                output
                    .send(((*stream).into(), bytes.clone()))
                    .await
                    .unwrap();
            }
            Ok(0)
        }
        async fn monitor(&self) -> Result<ferry_protocol::HostMonitor> {
            panic!("unexpected monitor")
        }
        async fn exec(&self, _: &str, _: Duration) -> Result<crate::hosts::channel::Output> {
            panic!("unexpected exec")
        }
        async fn open_pty(
            &self,
            _: crate::hosts::channel::PtySize,
        ) -> Result<Box<dyn crate::hosts::channel::Pty>> {
            panic!("unexpected pty")
        }
        async fn list_dir(&self, _: &str) -> Result<Vec<crate::hosts::channel::DirEntry>> {
            panic!("unexpected directory")
        }
        async fn create_file(&self, _: &str) -> Result<()> {
            panic!("unexpected create")
        }
        async fn create_dir(&self, _: &str) -> Result<()> {
            panic!("unexpected create directory")
        }
        async fn read_file(
            &self,
            _: &str,
        ) -> Result<(
            crate::hosts::channel::FileMeta,
            crate::hosts::channel::ByteStream,
        )> {
            panic!("unexpected read")
        }
        async fn write_file(
            &self,
            _: &str,
            _: u32,
            _: crate::hosts::channel::ByteStream,
        ) -> Result<()> {
            panic!("unexpected write")
        }
        async fn delete_file(&self, _: &str) -> Result<()> {
            panic!("unexpected delete")
        }
    }
    #[tokio::test]
    async fn resource_policy_git_monitor_preserves_large_output_and_enforces_combined_stream_ceiling()
     {
        let (_owner, stop) = watch::channel(false);
        let fixture = OutputFixture(vec![("stdout", vec![b'a'; 17 * 1024 * 1024])]);
        let bytes = capture(
            &fixture,
            "fixture",
            stop.clone(),
            &ferry_protocol::resources::ResourcePolicy::default(),
        )
        .await
        .unwrap();
        assert_eq!(bytes.len(), 17 * 1024 * 1024);
        let policy = ferry_protocol::resources::ResourcePolicy {
            command_output_bytes: Some(4),
            ..Default::default()
        };
        let equal = OutputFixture(vec![("stdout", b"1234".to_vec())]);
        assert_eq!(
            capture(&equal, "fixture", stop.clone(), &policy)
                .await
                .unwrap(),
            b"1234"
        );
        let combined = OutputFixture(vec![
            ("stdout", b"1234".to_vec()),
            ("stderr", b"5".to_vec()),
        ]);
        assert!(capture(&combined, "fixture", stop, &policy).await.is_err());
    }
    #[test]
    fn dropping_the_snapshot_owner_signals_cleanup_task() {
        let (cancel, stopped) = watch::channel(false);
        let guard = CancelOnDrop(cancel);
        assert!(!*stopped.borrow());
        drop(guard);
        assert!(*stopped.borrow());
    }

    #[test]
    fn reads_heads_and_unpeeled_tags_with_both_object_formats() {
        let sha1 = "a".repeat(40);
        let sha256 = "B".repeat(64);
        let refs =
            parse(format!("{sha1}\trefs/heads/feature/a\n{sha256}\trefs/tags/v1\n").as_bytes())
                .unwrap();
        assert_eq!(refs.branches["feature/a"], sha1);
        assert_eq!(refs.tags["v1"], sha256.to_ascii_lowercase());
        assert!(parse(b"").unwrap().branches.is_empty());
    }

    #[test]
    fn rejects_incomplete_malformed_and_duplicate_refs() {
        let sha = "a".repeat(40);
        for text in [
            format!("{sha}\trefs/heads/main"),
            format!("{sha}\trefs/heads/main\n{sha}\trefs/heads/main\n"),
            format!("{sha}\tHEAD\n"),
            format!("{sha}\trefs/tags/v1^{{}}\n"),
            format!("{sha}\trefs/heads/a..b\n"),
            format!("{sha}\trefs/heads/a.lock\n"),
            format!("{sha}\trefs/heads/a\tb\n"),
            "z".repeat(40) + "\trefs/heads/main\n",
            "a".repeat(39) + "\trefs/heads/main\n",
            "\n".into(),
        ] {
            assert!(parse(text.as_bytes()).is_err(), "{text:?}");
        }
        assert!(parse(&[255, b'\n']).is_err());
    }

    #[test]
    fn script_quotes_urls_and_installs_cleanup_before_git() {
        let text = script(
            "/tmp/private dir",
            "export GIT_TERMINAL_PROMPT=0\n",
            "https://host/a'$(echo bad).git",
        );
        assert!(text.contains(
            "git ls-remote --heads --tags --refs -- 'https://host/a'\\''$(echo bad).git'"
        ));
        assert!(text.find("trap ").unwrap() < text.find("git ls-remote").unwrap());
        assert!(text.contains("GIT_CONFIG_GLOBAL=/dev/null"));
        assert!(text.contains("GIT_ALLOW_PROTOCOL=http:https:ssh:git"));
        assert!(!text.contains("git clone"));
        assert!(!text.contains("git fetch"));
    }
}
