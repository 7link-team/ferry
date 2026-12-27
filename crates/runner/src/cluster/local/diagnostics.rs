use super::{Action, Answer, Journal, Store, ask, directory, installation};
use crate::cluster::{
    container::LABEL_CLUSTER,
    host::docker,
    i18n::text,
    node::{Health, Node},
};
use anyhow::{Context, ensure};
use ferry_protocol::cluster::Status;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) async fn diagnose(dir: &Path, output: &Path) -> anyhow::Result<()> {
    require_root()?;
    let live = tokio::time::timeout(TIMEOUT, ask(dir, &Action::Status))
        .await
        .ok()
        .and_then(Result::ok);
    let persisted = match &live {
        Some(_) => Status::default(),
        None => Journal::load(dir)?
            .map(|journal| journal.status(&Default::default()))
            .unwrap_or_default(),
    };
    let saved = if live.as_ref().is_none_or(|answer| answer.node.is_none()) {
        Store::load(dir)?.map(|store| store.get())
    } else {
        None
    };
    let snapshot = snapshot(live.as_ref(), &persisted, saved.as_ref());
    let parent = output.parent().filter(|path| !path.as_os_str().is_empty());
    let mut temp = tempfile::NamedTempFile::new_in(parent.unwrap_or(Path::new(".")))?;
    archive(temp.as_file_mut(), &snapshot)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(output)?;
    println!("{}", output.display());
    Ok(())
}

fn snapshot(live: Option<&Answer>, persisted: &Status, saved: Option<&Node>) -> Value {
    let status = live.map_or(persisted, |answer| &answer.status);
    let roles: Vec<_> = status
        .roles
        .iter()
        .map(|role| {
            json!({
                "name": match role.name.as_str() {
                    "ferry" => "ferry",
                    "database" => "database",
                    _ => "other",
                },
                "generation": role.generation,
                "ready": role.ready,
                "has_error": role.error.is_some(),
            })
        })
        .collect();
    let state = |health: &Health| match health {
        Health::Ready => "ready",
        Health::Waiting(_) => "waiting",
        Health::Refused(_) => "refused",
    };
    let node = live
        .and_then(|answer| answer.node.as_ref())
        .map(|node| {
            let members: Vec<_> = node
                .members
                .iter()
                .map(|member| {
                    json!({
                        "id": member.id.parse::<u64>().ok(),
                        "role": member.role,
                        "online": member.online,
                        "health": member.health,
                    })
                })
                .collect();
            json!({
                "id": node.id.parse::<u64>().ok(),
                "member_certificate_expires": node.valid_until,
                "members": members,
                "database": state(&node.database),
                "entry": state(&node.entry),
                "server": state(&node.server),
                "membership": state(&node.membership),
                "channel": state(&node.channel),
                "activation": state(&node.activation),
            })
        })
        .or_else(|| {
            saved.map(|node| {
                json!({
                    "id": node.id.parse::<u64>().ok(),
                    "member_certificate_expires": node.certificates.valid_until,
                    "removed": node.removed,
                    "known_members": node.members.active.len(),
                })
            })
        });
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "live": live.is_some(),
        "generation": status.generation,
        "committed_generation": status.committed_generation,
        "phase": status.phase,
        "has_error": status.error.is_some(),
        "roles": roles,
        "node": node,
    })
}

fn archive(destination: impl std::io::Write, snapshot: &Value) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    let mut tar = tar::Builder::new(destination);
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(bytes.len() as u64);
    header.set_cksum();
    tar.append_data(&mut header, "cluster-status.json", bytes.as_slice())?;
    tar.finish()?;
    Ok(())
}

pub(super) async fn logs(root: &Path, lines: u32) -> anyhow::Result<()> {
    require_root()?;
    let lines = lines.to_string();
    let node = Store::load(&directory(root))?
        .context(text("clusterDiagnosticsNodeMissing"))?
        .get();
    let mut result = show_logs(installation::log_command(root, &lines)?).await;
    let label = format!("label={LABEL_CLUSTER}={}", node.cluster_id);
    let containers = docker(&["ps", "-aq", "--no-trunc", "--filter", &label], TIMEOUT).await?;
    for id in containers
        .lines()
        .filter(|id| id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        let mut command = tokio::process::Command::new("docker");
        command.args(["logs", "--tail", &lines, id]);
        let logged = show_logs(command).await;
        result = result.and(logged);
    }
    result
}

async fn show_logs(mut command: tokio::process::Command) -> anyhow::Result<()> {
    let status = tokio::time::timeout(
        TIMEOUT,
        command.stdin(Stdio::null()).kill_on_drop(true).status(),
    )
    .await??;
    ensure!(status.success(), "{}", text("clusterDiagnosticsLogsFailed"));
    Ok(())
}

fn require_root() -> anyhow::Result<()> {
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "{}",
        text("clusterDiagnosticsRoot")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferry_protocol::cluster::RoleStatus;
    use std::io::Read;

    #[test]
    fn archive_contains_readiness_and_omits_free_form_errors() {
        let status = Status {
            generation: 7,
            error: Some("secret from executor".into()),
            roles: vec![RoleStatus {
                name: "secret-role".into(),
                generation: 6,
                ready: false,
                error: Some("secret from container".into()),
            }],
            ..Status::default()
        };
        let mut bytes = Vec::new();
        let authority =
            ferry_protocol::cluster::certificates::create_authority("private-cluster").unwrap();
        let mut saved = crate::cluster::node_tests::node(
            &authority,
            "42",
            ferry_protocol::cluster::members::MemberRole::Database,
            "127.0.0.1:7443".parse().unwrap(),
        );
        saved.master_key = "secret master key".into();
        archive(&mut bytes, &snapshot(None, &status, Some(&saved))).unwrap();
        let mut tar = tar::Archive::new(bytes.as_slice());
        let mut entries = tar.entries().unwrap();
        let mut entry = entries.next().unwrap().unwrap();
        assert_eq!(
            entry.path().unwrap().as_ref(),
            Path::new("cluster-status.json")
        );
        let mut document = String::new();
        entry.read_to_string(&mut document).unwrap();
        assert!(!document.contains("secret"));
        let data: Value = serde_json::from_str(&document).unwrap();
        assert_eq!(data["generation"], 7);
        assert_eq!(data["roles"][0]["ready"], false);
        assert_eq!(data["roles"][0]["name"], "other");
        assert_eq!(data["roles"][0]["has_error"], true);
        assert_eq!(data["node"]["id"], 42);
        assert!(entries.next().is_none());
    }
}
