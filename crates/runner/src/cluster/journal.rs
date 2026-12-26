//! What survives a power loss: the plans, how far the current one got, and
//! which volumes hold data. Every write is durable before the next step runs.

use anyhow::Context;
use ferry_protocol::cluster::{Phase, Plan, Role, RoleStatus, Status};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

pub(super) const FILE: &str = "journal.json";

/// A plan and the generation each of its containers was created for. Kept
/// instead of comparing rendered options, which may change with the runner.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Stage {
    pub(super) plan: Plan,
    pub(super) generations: BTreeMap<String, u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Volume {
    /// About to be created: it may exist or not, and nothing has used it.
    Creating,
    /// Holds data. If it is gone it must never be replaced by an empty one.
    Established,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Journal {
    pub(super) current: Stage,
    /// The last completed plan: what a failure returns to.
    pub(super) committed: Option<Stage>,
    pub(super) phase: Phase,
    pub(super) error: Option<String>,
    pub(super) volumes: BTreeMap<String, Volume>,
    /// Every role this host has had: a failed plan may have left a container
    /// that no current plan mentions.
    pub(super) names: BTreeSet<String>,
}

/// Replaces a private file as a whole; on return it survives a power loss.
pub(super) fn write(dir: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
    // tempfile creates with 0600 on Unix.
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    crate::update::durable_rename(&pending.into_temp_path(), &dir.join(name), true)?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

impl Stage {
    /// Roles whose container is the same as in `before` keep it.
    pub(super) fn after(plan: Plan, before: Option<&Self>) -> Self {
        let kept = |role: &Role| {
            let before = before?;
            let old = before.plan.roles.iter().find(|old| old.name == role.name)?;
            // How readiness is judged is not part of the container.
            let same = Role {
                ready: role.ready.clone(),
                ..old.clone()
            } == *role;
            before.generations.get(&role.name).copied().filter(|_| same)
        };
        let each = plan.roles.iter();
        let generations = each
            .map(|role| (role.name.clone(), kept(role).unwrap_or(plan.generation)))
            .collect();
        Self { plan, generations }
    }

    pub(super) fn generation(&self, role: &str) -> Option<u64> {
        self.generations.get(role).copied()
    }
}

impl Journal {
    pub(super) fn load(dir: &Path) -> anyhow::Result<Option<Self>> {
        match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).context("集群日志无法读取")?,
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("集群日志无法读取"),
        }
    }

    pub(super) fn store(&self, dir: &Path) -> anyhow::Result<()> {
        write(dir, FILE, &serde_json::to_vec(self)?)
    }

    /// The plan whose containers the host has, or is on its way to.
    pub(super) fn effective(&self) -> &Stage {
        match self.phase {
            Phase::Applying => &self.current,
            _ => self.committed.as_ref().unwrap_or(&self.current),
        }
    }

    /// `ready` holds the latest check of each role, if there was one.
    pub(super) fn status(&self, ready: &BTreeMap<String, Result<(), String>>) -> Status {
        Status {
            cluster_id: Some(self.current.plan.cluster_id.clone()),
            generation: self.current.plan.generation,
            phase: Some(self.phase),
            committed_generation: self.committed.as_ref().map(|stage| stage.plan.generation),
            error: self.error.clone(),
            roles: self
                .effective()
                .plan
                .roles
                .iter()
                .map(|role| RoleStatus {
                    name: role.name.clone(),
                    generation: self.effective().generation(&role.name).unwrap_or_default(),
                    ready: matches!(ready.get(&role.name), Some(Ok(()))),
                    error: ready
                        .get(&role.name)
                        .and_then(|result| result.clone().err()),
                })
                .collect(),
            refused: None,
        }
    }
}
