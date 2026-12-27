//! Private intent for the single-machine credential cutover.

use super::{
    Cluster, backup,
    certificates::{self, Certificates, secret},
    container, database,
    host::{Docker, Host, private_exec},
    journal,
    node::{Node, Running, SERVER},
    recovery::message,
};
use crate::enrollment::Enrolment;
use anyhow::{Context, ensure};
use ferry_protocol::cluster::{Phase, members::MemberRole};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, Write},
    path::Path,
};

const FILE: &str = "rotation.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Prepared,
    Identity,
    Database,
    Local,
}

#[derive(Serialize, Deserialize)]
struct Rotation {
    step: Step,
    id: String,
    cluster: String,
    member: String,
    previous_ca: String,
    previous_certificate: String,
    old_master: String,
    master: String,
    previous: Vec<String>,
    certificates: Certificates,
    old_database: String,
    database: String,
    old_superuser: String,
    superuser: String,
    host_token: String,
    old_runner: Option<Enrolment>,
    runner_key: String,
    runner_host: u64,
}

impl Rotation {
    fn new(node: &Node, old_runner: Option<Enrolment>) -> anyhow::Result<Self> {
        let mut certificates = certificates::create(&node.cluster_id, node.arguments.names())?;
        let key = certificates
            .ca_key
            .clone()
            .context(message("runner.rotationIdentity"))?;
        certificates.renew_with(
            &node.cluster_id,
            &key,
            Some(&node.id),
            node.arguments.names(),
        )?;
        let mut previous = node.previous_master_keys.clone();
        previous.retain(|key| key != &node.master_key);
        previous.insert(0, node.master_key.clone());
        Ok(Self {
            step: Step::Prepared,
            id: secret()?,
            cluster: node.cluster_id.clone(),
            member: node.id.clone(),
            previous_ca: node.certificates.ca.clone(),
            previous_certificate: node.certificates.node.clone(),
            old_master: node.master_key.clone(),
            master: secret()?,
            previous,
            certificates,
            old_database: node.database_password.clone(),
            database: secret()?,
            old_superuser: node.superuser_password.clone(),
            superuser: secret()?,
            host_token: secret()?,
            old_runner,
            runner_key: secret()?,
            runner_host: 0,
        })
    }

    fn load(dir: &Path) -> anyhow::Result<Option<Self>> {
        match fs::read(dir.join(FILE)) {
            Ok(bytes) => Ok(Some(journal::decode(&bytes)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn advance(&mut self, dir: &Path, step: Step) -> anyhow::Result<()> {
        self.step = step;
        journal::write_versioned(dir, FILE, self)
    }

    fn request(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&serde_json::json!({
            "rotation_id": self.id,
            "cluster_id": self.cluster,
            "member_id": self.member,
            "previous_ca": self.previous_ca,
            "ca_certificate": self.certificates.ca,
            "ca_key": self.certificates.ca_key,
            "public_key": self.certificates.public_key()?,
            "certificate": self.certificates.node,
            "certificate_serial": self.certificates.serial,
            "certificate_until": self.certificates.valid_until,
            "host_token": self.host_token,
            "runner_key": self.runner_key,
            "old_runner_key": self.old_runner.as_ref().map(|runner| &runner.key),
        }))?)
    }

    fn install(&self, running: &Running, state_dir: &Path) -> anyhow::Result<()> {
        if self.runner_host != 0 {
            let enrolment = Enrolment {
                host_id: self.runner_host.to_string(),
                key: self.runner_key.clone(),
            };
            journal::write(state_dir, "runner.json", &serde_json::to_vec(&enrolment)?)?;
        }
        running.store.update(|node| {
            node.master_key.clone_from(&self.master);
            node.previous_master_keys.clone_from(&self.previous);
            node.certificates.clone_from(&self.certificates);
            node.database_password.clone_from(&self.database);
            node.superuser_password.clone_from(&self.superuser);
            node.host_token.clone_from(&self.host_token);
        })
    }

    fn password_sql(&self) -> anyhow::Result<String> {
        for password in [&self.database, &self.superuser] {
            ensure!(
                password.len() == 64 && password.bytes().all(|c| c.is_ascii_hexdigit()),
                "{}",
                message("runner.rotationDatabase")
            );
        }
        Ok(format!(
            "BEGIN;
             SET LOCAL log_statement = 'none';
             SET LOCAL log_min_duration_statement = -1;
             SET LOCAL log_min_duration_sample = -1;
             SET LOCAL log_transaction_sample_rate = 0;
             SET LOCAL log_min_error_statement = 'panic';
             SET LOCAL password_encryption = 'scram-sha-256';
             ALTER ROLE ferry PASSWORD '{}';
             ALTER ROLE postgres PASSWORD '{}';
             COMMIT;
             SELECT coalesce(bool_and(pg_terminate_backend(pid, 5000)), true)
               AS disconnected FROM pg_stat_activity
              WHERE usename IN ('ferry', 'postgres') AND pid <> pg_backend_pid();",
            self.database, self.superuser,
        ))
    }
}

pub(super) fn pending(dir: &Path) -> bool {
    dir.join(FILE).exists()
}

pub(super) fn confirm_from_terminal() -> anyhow::Result<String> {
    let mut terminal = fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/tty")?;
    write!(terminal, "{} ", message("runner.rotationConfirm"))?;
    let mut name = String::new();
    std::io::BufReader::new(terminal).read_line(&mut name)?;
    Ok(name.trim_end_matches(['\r', '\n']).to_owned())
}

async fn single_member(docker: &Docker, member: &str) -> anyhow::Result<()> {
    let active = docker.primary_sql(
        "\\connect ferry\nSELECT id FROM public.cluster_nodes WHERE state = 'active' ORDER BY id;",
    ).await?;
    ensure!(
        active.trim() == member,
        "{}",
        message("runner.rotationMulti")
    );
    Ok(())
}

async fn verify_passwords(docker: &Docker, rotation: &Rotation) -> anyhow::Result<()> {
    let name = container::name(database::ROLE);
    let host = docker.address(&name).await?;
    let shell = r#"set -eu
read -r host
check() {
    role="$1"
    read -r password
    PGPASSWORD="$password" psql -XAtq -w -h "$host" -U "$role" -d ferry -c 'SELECT 1' >/dev/null
    read -r password
    if error=$(LC_ALL=C PGPASSWORD="$password" psql -XAtq -w -h "$host" -U "$role" -d ferry -c 'SELECT 1' 2>&1); then
        exit 1
    fi
    case "$error" in
        *'password authentication failed'*) ;;
        *) exit 1 ;;
    esac
}
check ferry
check postgres
"#;
    let passwords = format!(
        "{host}\n{}\n{}\n{}\n{}\n",
        rotation.database, rotation.old_database, rotation.superuser, rotation.old_superuser,
    );
    private_exec(&name, shell, &passwords)
        .await
        .context(message("runner.rotationDatabase"))?;
    Ok(())
}

pub(super) async fn rotate(
    running: &Running,
    cluster: &Cluster,
    confirm_name: &str,
) -> anyhow::Result<()> {
    let _maintenance = running.maintenance.lock().await;
    cluster.settled().await;
    let dir = running.store.directory();
    let state_dir = dir.parent().context(message("runner.rotationIdentity"))?;
    let node = running.store.get();
    ensure!(
        matches!(confirm_name, name if name == node.cluster_id || name == node.host_name),
        "{}",
        message("runner.rotationConfirm")
    );
    ensure!(
        node.role == MemberRole::Database,
        "{}",
        message("runner.rotationMulti")
    );
    ensure!(
        !node.id.is_empty() && !node.removed,
        "{}",
        message("runner.rotationIdentity")
    );
    let docker = Docker::new(dir, &dir.join("sockets"))?;
    let image = running.store.image()?;
    let mut rotation = if let Some(saved) = Rotation::load(dir)? {
        ensure!(
            saved.cluster == node.cluster_id && saved.member == node.id,
            "{}",
            message("runner.rotationIdentity")
        );
        saved
    } else {
        ensure!(
            !backup::isolating(dir)? && !backup::pending_restore(dir)?,
            "{}",
            message("runner.rotationRestore")
        );
        // Held until the intent is on disk, which then keeps an upgrade out.
        let _guard = super::upgrade::ordinary_action(dir).await?;
        single_member(&docker, &node.id).await?;
        let mut rotation = Rotation::new(&node, Enrolment::load(state_dir))?;
        rotation.advance(dir, Step::Prepared)?;
        rotation
    };
    let server = container::name(SERVER);
    if rotation.step != Step::Local {
        running
            .store
            .update_share(None, tokio::time::Instant::now());
        if let Some(found) = docker.container(&server).await? {
            ensure!(
                found.cluster_id.as_deref() == Some(node.cluster_id.as_str()),
                "{}",
                message("runner.rotationIdentity")
            );
            if found.running {
                docker.stop(&server).await?;
            }
        }
    }
    if rotation.step == Step::Prepared {
        // Stop the admission server before the authoritative transaction checks membership.
        let body = rotation.request()?;
        let output = backup::one_shot_admin(
            dir,
            &image.pinned,
            (&rotation.master, &rotation.previous),
            &rotation.old_database,
            &["rotate-cluster-secrets", "--input", "/dev/stdin"],
            &body,
            true,
        )
        .await?;
        rotation.runner_host = output.trim().parse()?;
        rotation.advance(dir, Step::Identity)?;
    }
    if rotation.step == Step::Identity {
        let disconnected = docker.primary_sql(&rotation.password_sql()?).await?;
        ensure!(
            disconnected.trim() == "t",
            "{}",
            message("runner.rotationDatabase")
        );
        verify_passwords(&docker, &rotation).await?;
        rotation.advance(dir, Step::Database)?;
    }
    if rotation.step == Step::Database {
        rotation.install(running, state_dir)?;
        rotation.advance(dir, Step::Local)?;
    }
    let status = cluster.shared.status();
    let plan =
        running
            .store
            .get()
            .plan(docker.gateway().await?, &image, status.generation + 1, true);
    // The previous plan's database credentials have already been revoked.
    let status = cluster.submit_plan(plan, false).await;
    if let Some(refusal) = status.refused {
        anyhow::bail!("{}", refusal.reason);
    }
    cluster.settled().await;
    ensure!(
        cluster.shared.status().phase == Some(Phase::Committed),
        "{}",
        message("runner.rotationServer")
    );
    let current = running.store.get();
    current
        .certificates
        .verify_rotation(&rotation.previous_certificate)?;
    running
        .upstream
        .verify_rotated_master(&current, &rotation.old_master)
        .await?;
    fs::remove_file(dir.join(FILE))?;
    fs::File::open(dir)?.sync_all()?;
    running.redeploy();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_check_uses_the_new_ca_and_rejects_the_previous_node() {
        let old = certificates::create("test-cluster", vec![]).unwrap();
        let new = certificates::create("test-cluster", vec![]).unwrap();
        new.verify_rotation(&old.node).unwrap();
        assert!(old.verify_rotation(&old.node).is_err());
    }
}
