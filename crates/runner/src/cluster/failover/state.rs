//! Replicated database failover decisions. Host observations are input to the
//! reducer. Applying a decision performs no I/O and grants no runtime authority.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod model;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub(in crate::cluster) struct CopyId {
    pub(in crate::cluster) member_id: u64,
    pub(in crate::cluster) replica_id: String,
}

impl CopyId {
    fn valid(&self) -> bool {
        self.member_id != 0 && !self.replica_id.is_empty()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Fork {
    pub(super) epoch: u64,
    pub(super) promoted: CopyId,
    pub(super) at: u64,
    #[serde(default)]
    pub(super) restored: bool,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Position {
    pub(super) lsn: u64,
    pub(super) lineage: Vec<Fork>,
}

impl Position {
    fn valid_in(&self, epoch: u64) -> bool {
        self.lineage.iter().enumerate().all(|(index, fork)| {
            fork.epoch > 0
                && fork.epoch <= epoch
                && fork.promoted.valid()
                && (!fork.restored || (index == 0 && fork.at == 0))
        }) && self
            .lineage
            .windows(2)
            .all(|pair| pair[0].epoch < pair[1].epoch && pair[0].at <= pair[1].at)
            && self.lineage.last().is_none_or(|fork| fork.at <= self.lsn)
    }

    // A prefix of the source lineage is usable only up to the next fork.
    pub(super) fn can_follow(&self, source: &Self) -> bool {
        source.lineage.starts_with(&self.lineage)
            && self.lsn <= source.lsn
            && source
                .lineage
                .get(self.lineage.len())
                .is_none_or(|fork| !fork.restored && self.lsn <= fork.at)
    }

    pub(super) fn promotion(&self, copy: &CopyId, epoch: u64) -> Vec<Fork> {
        let mut lineage = self.lineage.clone();
        lineage.push(Fork {
            epoch,
            promoted: copy.clone(),
            at: self.lsn,
            restored: false,
        });
        lineage
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Progress {
    pub(super) copy: CopyId,
    pub(super) position: Position,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Barrier {
    pub(super) primary: Progress,
    pub(super) standby: Progress,
    pub(super) follows_epoch: u64,
}

impl Barrier {
    fn covers(&self, primary: &CopyId, epoch: u64, lineage: &[Fork]) -> bool {
        self.primary.copy == *primary
            && self.standby.copy.valid()
            && self.standby.copy.member_id != primary.member_id
            && self.standby.copy.replica_id != primary.replica_id
            && self.follows_epoch == epoch
            && self.primary.position.lineage == lineage
            && self.primary.position == self.standby.position
            && self
                .primary
                .position
                .lineage
                .last()
                .is_none_or(|fork| self.primary.position.lsn >= fork.at)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Report {
    pub(super) progress: Progress,
    pub(super) refused_through: u64,
    pub(super) receiving: bool,
    pub(super) received_lsn: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::cluster) enum Command {
    Mirror {
        primary: CopyId,
    },
    BeginMaintenance {
        epoch: u64,
        primary: CopyId,
        fence: MaintenanceFence,
        checkpoint: String,
    },
    CheckpointMaintenance {
        epoch: u64,
        fence: MaintenanceFence,
        checkpoint: String,
    },
    AllowMaintenanceWrites {
        epoch: u64,
        fence: MaintenanceFence,
    },
    EndMaintenance {
        epoch: u64,
        fence: MaintenanceFence,
    },
    Restore {
        epoch: u64,
        fence: MaintenanceFence,
        restored: CopyId,
    },
    EmergencySwitch {
        epoch: u64,
        fence: MaintenanceFence,
        target: Option<u64>,
    },
    Protect {
        epoch: u64,
        barriers: [Barrier; 2],
    },
    Switch {
        epoch: u64,
        target: Option<u64>,
    },
    Disable {
        epoch: u64,
    },
    NewRound {
        epoch: u64,
        round: u64,
    },
    Report {
        epoch: u64,
        round: u64,
        report: Report,
    },
    Select {
        epoch: u64,
        round: u64,
        candidate: Progress,
    },
    Activate {
        epoch: u64,
        barrier: Barrier,
    },
    List {
        epoch: u64,
        barrier: Barrier,
    },
    StageReplacement {
        epoch: u64,
        barrier: Barrier,
    },
    Retire {
        epoch: u64,
        member_id: u64,
        replacement: Option<u64>,
    },
    FinishRetirement {
        epoch: u64,
        member_id: u64,
    },
    BeginLeaving {
        epoch: u64,
        copy: CopyId,
    },
    CancelLeaving {
        epoch: u64,
        attempt: u64,
    },
    ConfirmWaitSet {
        epoch: u64,
        attempt: u64,
        waiting_for: BTreeSet<CopyId>,
    },
    FinishLeaving {
        epoch: u64,
        attempt: u64,
        waiting_for: BTreeSet<CopyId>,
        barrier: Barrier,
    },
}

impl std::fmt::Display for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::cluster) enum Refusal {
    WrongPhase,
    WrongEpoch,
    WrongRound,
    WrongAttempt,
    InvalidCopy,
    UnlistedCopy,
    InvalidReport,
    ConflictingReport,
    TooFewReports,
    BelowFloor,
    WrongLineage,
    Uncovered,
    WrongStandbySet,
    WaitSetNotApplied,
    NotEnoughCopies,
    ListFull,
    CounterExhausted,
    MaintenanceHeld,
    WrongMaintenanceFence,
    MaintenanceWritesAllowed,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    #[default]
    Empty,
    Active,
    Disabled,
    Selected(Progress),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(super) struct Leaving {
    pub(super) attempt: u64,
    pub(super) copy: CopyId,
    pub(super) wait_set_applied: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Retirement {
    pub(in crate::cluster) member_id: u64,
    pub(in crate::cluster) replacement: Option<u64>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct MaintenanceFence {
    pub(in crate::cluster) operation: String,
    pub(in crate::cluster) generation: u64,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Maintenance {
    pub(in crate::cluster) fence: MaintenanceFence,
    pub(in crate::cluster) primary: CopyId,
    pub(in crate::cluster) checkpoint: Option<String>,
    pub(in crate::cluster) writes_allowed: bool,
    pub(in crate::cluster) restored: Option<CopyId>,
    previous_replicas: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Record {
    pub(in crate::cluster) epoch: u64,
    pub(super) phase: Phase,
    pub(in crate::cluster) primary: Option<CopyId>,
    pub(super) primary_lineage: Vec<Fork>,
    pub(in crate::cluster) listed: BTreeMap<u64, CopyId>,
    pub(super) leaving: Option<Leaving>,
    last_attempt: u64,
    pub(super) round: u64,
    pub(super) reports: BTreeMap<u64, Progress>,
    pub(super) floor: u64,
    #[serde(default)]
    pub(in crate::cluster) protected: bool,
    #[serde(default)]
    pub(super) target: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replacement: Option<CopyId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cluster) retiring: Option<Retirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cluster) maintenance: Option<Maintenance>,
    #[serde(default)]
    pub(in crate::cluster) last_maintenance_generation: u64,
}

impl Record {
    #[cfg(target_os = "linux")]
    pub(in crate::cluster) fn can_reuse_copy(&self, member: u64, replica: &str) -> bool {
        let Phase::Selected(candidate) = &self.phase else {
            return false;
        };
        self.reports.get(&member).is_some_and(|report| {
            report.copy.replica_id == replica && report.position.can_follow(&candidate.position)
        })
    }

    pub(in crate::cluster) fn replication_lineage(&self) -> Vec<Fork> {
        match &self.phase {
            Phase::Selected(candidate) => candidate.position.promotion(&candidate.copy, self.epoch),
            _ => self.primary_lineage.clone(),
        }
    }

    pub(in crate::cluster) fn requires_lease(&self) -> bool {
        self.protected
            || self
                .maintenance
                .as_ref()
                .is_some_and(|held| held.restored.is_some())
    }

    pub(super) fn apply(&mut self, command: Command) -> Result<(), Refusal> {
        if self.maintenance.is_some()
            && matches!(
                &command,
                Command::Switch { .. }
                    | Command::StageReplacement { .. }
                    | Command::Retire { .. }
                    | Command::FinishRetirement { .. }
                    | Command::BeginLeaving { .. }
                    | Command::CancelLeaving { .. }
                    | Command::ConfirmWaitSet { .. }
                    | Command::FinishLeaving { .. }
                    | Command::List { .. }
            )
        {
            return Err(Refusal::MaintenanceHeld);
        }
        match command {
            Command::Mirror { primary } => {
                if !primary.valid() {
                    return Err(Refusal::InvalidCopy);
                }
                if self.phase == Phase::Active
                    && self.epoch == 1
                    && self.listed.len() == 1
                    && self.primary.as_ref() == Some(&primary)
                {
                    return Ok(());
                }
                if self.phase != Phase::Empty {
                    return Err(Refusal::WrongPhase);
                }
                self.epoch = 1;
                self.phase = Phase::Active;
                self.primary = Some(primary.clone());
                self.listed = BTreeMap::from([(primary.member_id, primary)]);
            }
            Command::BeginMaintenance {
                epoch,
                primary,
                fence,
                checkpoint,
            } => {
                self.check_epoch(epoch)?;
                if self.active_copy() != Some(&primary)
                    || self.leaving.is_some()
                    || self.retiring.is_some()
                    || self.replacement.is_some()
                {
                    return Err(Refusal::WrongPhase);
                }
                if fence.operation.is_empty() || fence.generation == 0 {
                    return Err(Refusal::WrongMaintenanceFence);
                }
                if let Some(held) = &mut self.maintenance {
                    if held.fence == fence && held.primary == primary {
                        return Ok(());
                    }
                    if held.fence.operation != fence.operation
                        || held.fence.generation >= fence.generation
                    {
                        return Err(Refusal::WrongMaintenanceFence);
                    }
                    self.last_maintenance_generation = fence.generation;
                    held.fence = fence;
                    held.primary = primary;
                    held.checkpoint = Some(checkpoint);
                } else {
                    if !self.protected {
                        return Err(Refusal::WrongPhase);
                    }
                    if self.last_maintenance_generation >= fence.generation {
                        return Err(Refusal::WrongMaintenanceFence);
                    }
                    self.last_maintenance_generation = fence.generation;
                    self.maintenance = Some(Maintenance {
                        fence,
                        primary,
                        checkpoint: Some(checkpoint),
                        writes_allowed: false,
                        restored: None,
                        previous_replicas: BTreeSet::new(),
                    });
                }
            }
            Command::CheckpointMaintenance {
                epoch,
                fence,
                checkpoint,
            } => {
                self.check_epoch(epoch)?;
                self.held(&fence)?;
                self.maintenance.as_mut().unwrap().checkpoint = Some(checkpoint);
            }
            Command::AllowMaintenanceWrites { epoch, fence } => {
                self.check_epoch(epoch)?;
                self.held(&fence)?;
                if !self.protected {
                    return Err(Refusal::WrongPhase);
                }
                self.maintenance.as_mut().unwrap().writes_allowed = true;
            }
            Command::EndMaintenance { epoch, fence } => {
                self.check_epoch(epoch)?;
                if !self.held(&fence)?.writes_allowed || !self.protected {
                    return Err(Refusal::WrongPhase);
                }
                self.maintenance = None;
            }
            Command::Restore {
                epoch,
                fence,
                restored,
            } => {
                let held = self.held(&fence)?;
                if held.writes_allowed {
                    return Err(Refusal::MaintenanceWritesAllowed);
                }
                if held.restored.as_ref() == Some(&restored)
                    && (epoch == self.epoch || epoch.checked_add(1) == Some(self.epoch))
                {
                    return Ok(());
                }
                self.check_epoch(epoch)?;
                if !self.protected || held.restored.is_some() {
                    return Err(Refusal::WrongPhase);
                }
                if !restored.valid()
                    || restored.member_id != held.primary.member_id
                    || self
                        .listed
                        .values()
                        .any(|copy| copy.replica_id == restored.replica_id)
                    || self
                        .primary_lineage
                        .iter()
                        .any(|fork| fork.promoted.replica_id == restored.replica_id)
                {
                    return Err(Refusal::InvalidCopy);
                }
                let epoch = epoch.checked_add(1).ok_or(Refusal::CounterExhausted)?;
                self.epoch = epoch;
                self.primary_lineage = vec![Fork {
                    epoch,
                    promoted: restored.clone(),
                    at: 0,
                    restored: true,
                }];
                let previous_replicas = self
                    .listed
                    .values()
                    .map(|copy| copy.replica_id.clone())
                    .collect();
                self.listed = BTreeMap::from([(restored.member_id, restored.clone())]);
                self.primary = Some(restored.clone());
                self.protected = false;
                let held = self.maintenance.as_mut().unwrap();
                held.primary = restored.clone();
                held.restored = Some(restored);
                held.previous_replicas = previous_replicas;
            }
            Command::EmergencySwitch {
                epoch,
                fence,
                target,
            } => {
                self.check_epoch(epoch)?;
                if self.maintenance.as_ref().map(|held| &held.fence) != Some(&fence) {
                    return Err(Refusal::WrongMaintenanceFence);
                }
                self.switch(epoch, target)?;
            }
            Command::Protect { epoch, barriers } => {
                self.check_epoch(epoch)?;
                if self.phase != Phase::Active || self.protected || self.listed.len() != 1 {
                    return Err(Refusal::WrongPhase);
                }
                let primary = self.primary.as_ref().ok_or(Refusal::WrongPhase)?;
                let [first, second] = barriers;
                if !first.covers(primary, epoch, &self.primary_lineage)
                    || !second.covers(primary, epoch, &self.primary_lineage)
                    || first.primary != second.primary
                    || first.standby.copy.member_id == second.standby.copy.member_id
                    || first.standby.copy.replica_id == second.standby.copy.replica_id
                    || self.maintenance.as_ref().is_some_and(|held| {
                        [&first, &second].iter().any(|barrier| {
                            held.previous_replicas
                                .contains(&barrier.standby.copy.replica_id)
                        })
                    })
                {
                    return Err(Refusal::Uncovered);
                }
                for barrier in [first, second] {
                    let copy = barrier.standby.copy;
                    self.listed.insert(copy.member_id, copy);
                }
                self.protected = true;
            }
            Command::Switch { epoch, target } => {
                self.switch(epoch, target)?;
            }
            Command::Disable { epoch } => {
                self.check_epoch(epoch)?;
                if self.maintenance.is_some() && self.phase == Phase::Active {
                    return Err(Refusal::MaintenanceHeld);
                }
                if !matches!(self.phase, Phase::Active | Phase::Selected(_)) {
                    return Err(Refusal::WrongPhase);
                }
                if self.listed.len() < 2 {
                    return Err(Refusal::NotEnoughCopies);
                }
                self.reset_reports()?;
                self.phase = Phase::Disabled;
                self.replacement = None;
            }
            Command::NewRound { epoch, round } => {
                self.check_round(epoch, round)?;
                self.reset_reports()?;
            }
            Command::Report {
                epoch,
                round,
                report,
            } => {
                self.check_round(epoch, round)?;
                let copy = &report.progress.copy;
                if !self.contains(copy) {
                    return Err(Refusal::UnlistedCopy);
                }
                if accepts_replication(report.refused_through, epoch)
                    || report.receiving
                    || report.received_lsn != report.progress.position.lsn
                    || !report.progress.position.valid_in(epoch)
                {
                    return Err(Refusal::InvalidReport);
                }
                if let Some(prior) = self.reports.get(&copy.member_id) {
                    return if prior == &report.progress {
                        Ok(())
                    } else {
                        Err(Refusal::ConflictingReport)
                    };
                }
                self.floor = self.floor.max(report.progress.position.lsn);
                self.reports.insert(copy.member_id, report.progress);
            }
            Command::Select {
                epoch,
                round,
                candidate,
            } => {
                self.check_round(epoch, round)?;
                if !self.contains(&candidate.copy) {
                    return Err(Refusal::UnlistedCopy);
                }
                if self
                    .target
                    .is_some_and(|target| target != candidate.copy.member_id)
                {
                    return Err(Refusal::InvalidCopy);
                }
                if self.reports.len() < self.listed.len().saturating_sub(1).max(1) {
                    return Err(Refusal::TooFewReports);
                }
                let report = self
                    .reports
                    .get(&candidate.copy.member_id)
                    .ok_or(Refusal::InvalidReport)?;
                if candidate.position.lineage != report.position.lineage {
                    return Err(Refusal::WrongLineage);
                }
                if candidate.position.lsn < self.floor {
                    return Err(Refusal::BelowFloor);
                }
                if self.protected
                    && !self
                        .reports
                        .values()
                        .all(|report| report.position.can_follow(&candidate.position))
                {
                    return Err(Refusal::WrongLineage);
                }
                if candidate != *report {
                    return Err(Refusal::InvalidReport);
                }
                // The old list remains authoritative if this promotion fails.
                self.epoch = self.epoch.checked_add(1).ok_or(Refusal::CounterExhausted)?;
                self.phase = Phase::Selected(candidate);
            }
            Command::Activate { epoch, barrier } => {
                self.check_epoch(epoch)?;
                let Phase::Selected(candidate) = &self.phase else {
                    return Err(Refusal::WrongPhase);
                };
                let lineage = candidate.position.promotion(&candidate.copy, epoch);
                if !barrier.covers(&candidate.copy, epoch, &lineage) {
                    return Err(Refusal::Uncovered);
                }
                // A retained listing cannot be reassigned to another member.
                self.check_copy_owner(&barrier.standby.copy)?;
                let primary = barrier.primary.copy;
                let standby = barrier.standby.copy;
                self.listed = BTreeMap::from([
                    (primary.member_id, primary.clone()),
                    (standby.member_id, standby),
                ]);
                self.primary = Some(primary);
                self.primary_lineage = lineage;
                self.phase = Phase::Active;
                self.target = None;
                self.leaving = None;
                self.reports.clear();
                self.floor = 0;
            }
            Command::List { epoch, barrier } => {
                let primary = self.active_primary(epoch)?;
                if self.listed.len() >= 3 {
                    return Err(Refusal::ListFull);
                }
                if !barrier.covers(primary, epoch, &self.primary_lineage) {
                    return Err(Refusal::Uncovered);
                }
                let copy = barrier.standby.copy;
                self.check_copy_owner(&copy)?;
                if self.listed.contains_key(&copy.member_id)
                    || self
                        .retiring
                        .as_ref()
                        .is_some_and(|retiring| retiring.member_id == copy.member_id)
                {
                    return Err(Refusal::InvalidCopy);
                }
                self.listed.insert(copy.member_id, copy);
            }
            Command::StageReplacement { epoch, barrier } => {
                let primary = self.active_primary(epoch)?;
                if !self.protected || !barrier.covers(primary, epoch, &self.primary_lineage) {
                    return Err(Refusal::Uncovered);
                }
                let copy = barrier.standby.copy;
                self.check_copy_owner(&copy)?;
                if self
                    .retiring
                    .as_ref()
                    .is_some_and(|retiring| retiring.replacement != Some(copy.member_id))
                {
                    return Err(Refusal::InvalidCopy);
                }
                self.replacement = Some(copy);
            }
            Command::Retire {
                epoch,
                member_id,
                replacement,
            } => {
                let primary = self.active_primary(epoch)?;
                if !self.protected || member_id == 0 || member_id == primary.member_id {
                    return Err(Refusal::InvalidCopy);
                }
                let requested = Retirement {
                    member_id,
                    replacement,
                };
                if let Some(retiring) = &self.retiring {
                    return if *retiring == requested {
                        Ok(())
                    } else {
                        Err(Refusal::WrongPhase)
                    };
                }
                if replacement == Some(member_id)
                    || replacement.is_some_and(|id| {
                        self.replacement
                            .as_ref()
                            .is_none_or(|copy| copy.member_id != id)
                    })
                {
                    return Err(Refusal::Uncovered);
                }
                self.retiring = Some(requested);
            }
            Command::FinishRetirement { epoch, member_id } => {
                self.active_primary(epoch)?;
                if self
                    .retiring
                    .as_ref()
                    .is_none_or(|retiring| retiring.member_id != member_id)
                    || self.listed.contains_key(&member_id)
                {
                    return Err(Refusal::InvalidCopy);
                }
                self.retiring = None;
                self.replacement = None;
            }
            Command::BeginLeaving { epoch, copy } => {
                let primary = self.active_primary(epoch)?;
                if !self.contains(&copy) || copy == *primary {
                    return Err(Refusal::UnlistedCopy);
                }
                if self.listed.len() < 3 {
                    return Err(Refusal::NotEnoughCopies);
                }
                if self.leaving.is_some() {
                    return Err(Refusal::WrongPhase);
                }
                let attempt = self
                    .last_attempt
                    .checked_add(1)
                    .ok_or(Refusal::CounterExhausted)?;
                self.last_attempt = attempt;
                self.leaving = Some(Leaving {
                    attempt,
                    copy,
                    wait_set_applied: false,
                });
            }
            Command::CancelLeaving { epoch, attempt } => {
                let member_id = self.leaving(epoch, attempt)?.copy.member_id;
                self.leaving = None;
                if self
                    .retiring
                    .as_ref()
                    .is_some_and(|retiring| retiring.member_id == member_id)
                {
                    self.retiring = None;
                }
            }
            Command::ConfirmWaitSet {
                epoch,
                attempt,
                waiting_for,
            } => {
                let primary = self.active_primary(epoch)?;
                self.leaving(epoch, attempt)?;
                if waiting_for != self.synchronous_standbys(primary) {
                    return Err(Refusal::WrongStandbySet);
                }
                self.leaving
                    .as_mut()
                    .ok_or(Refusal::WrongAttempt)?
                    .wait_set_applied = true;
            }
            Command::FinishLeaving {
                epoch,
                attempt,
                waiting_for,
                barrier,
            } => {
                let primary = self.active_primary(epoch)?;
                let leaving = self.leaving(epoch, attempt)?;
                let expected = self.synchronous_standbys(primary);
                if waiting_for != expected {
                    return Err(Refusal::WrongStandbySet);
                }
                if !leaving.wait_set_applied {
                    return Err(Refusal::WaitSetNotApplied);
                }
                if !expected.contains(&barrier.standby.copy)
                    || !barrier.covers(primary, epoch, &self.primary_lineage)
                {
                    return Err(Refusal::Uncovered);
                }
                let member = leaving.copy.member_id;
                self.listed.remove(&member);
                self.leaving = None;
            }
        }
        Ok(())
    }

    fn held(&self, fence: &MaintenanceFence) -> Result<&Maintenance, Refusal> {
        let held = self
            .maintenance
            .as_ref()
            .filter(|held| &held.fence == fence)
            .ok_or(Refusal::WrongMaintenanceFence)?;
        if self.active_copy() != Some(&held.primary) {
            return Err(Refusal::WrongPhase);
        }
        Ok(held)
    }

    fn switch(&mut self, epoch: u64, target: Option<u64>) -> Result<(), Refusal> {
        self.check_epoch(epoch)?;
        if self.protected && self.phase == Phase::Disabled {
            if target.is_some_and(|id| !self.listed.contains_key(&id)) {
                return Err(Refusal::InvalidCopy);
            }
            if self.target != target {
                self.reset_reports()?;
                self.target = target;
            }
            return Ok(());
        }
        let primary = self.active_primary(epoch)?;
        if !self.protected
            || target == Some(primary.member_id)
            || target.is_some_and(|id| !self.listed.contains_key(&id))
        {
            return Err(Refusal::InvalidCopy);
        }
        self.reset_reports()?;
        self.phase = Phase::Disabled;
        self.replacement = None;
        self.target = target;
        Ok(())
    }

    fn contains(&self, copy: &CopyId) -> bool {
        self.listed.get(&copy.member_id) == Some(copy)
    }

    fn check_copy_owner(&self, copy: &CopyId) -> Result<(), Refusal> {
        if self
            .listed
            .values()
            .any(|listed| listed.replica_id == copy.replica_id && listed != copy)
        {
            return Err(Refusal::InvalidCopy);
        }
        Ok(())
    }

    fn check_epoch(&self, epoch: u64) -> Result<(), Refusal> {
        if epoch == self.epoch {
            Ok(())
        } else {
            Err(Refusal::WrongEpoch)
        }
    }

    fn check_round(&self, epoch: u64, round: u64) -> Result<(), Refusal> {
        self.check_epoch(epoch)?;
        if self.phase != Phase::Disabled {
            return Err(Refusal::WrongPhase);
        }
        if round != self.round {
            return Err(Refusal::WrongRound);
        }
        Ok(())
    }

    fn reset_reports(&mut self) -> Result<(), Refusal> {
        self.round = self.round.checked_add(1).ok_or(Refusal::CounterExhausted)?;
        self.reports.clear();
        self.floor = 0;
        Ok(())
    }

    fn active_primary(&self, epoch: u64) -> Result<&CopyId, Refusal> {
        self.check_epoch(epoch)?;
        if self.phase != Phase::Active || self.listed.len() < 2 {
            return Err(Refusal::WrongPhase);
        }
        self.primary.as_ref().ok_or(Refusal::WrongPhase)
    }

    fn leaving(&self, epoch: u64, attempt: u64) -> Result<&Leaving, Refusal> {
        self.active_primary(epoch)?;
        self.leaving
            .as_ref()
            .filter(|leaving| leaving.attempt == attempt)
            .ok_or(Refusal::WrongAttempt)
    }

    pub(super) fn synchronous_standbys(&self, primary: &CopyId) -> BTreeSet<CopyId> {
        self.listed
            .values()
            .filter(|copy| {
                *copy != primary
                    && !self
                        .leaving
                        .as_ref()
                        .is_some_and(|leaving| leaving.copy == **copy)
            })
            .cloned()
            .collect()
    }

    pub(super) fn may_open(&self, epoch: u64, barrier: &Barrier) -> bool {
        self.active_primary(epoch).is_ok_and(|primary| {
            self.synchronous_standbys(primary)
                .contains(&barrier.standby.copy)
                && barrier.covers(primary, epoch, &self.primary_lineage)
        })
    }

    pub(in crate::cluster) fn active_copy(&self) -> Option<&CopyId> {
        (self.phase == Phase::Active)
            .then_some(self.primary.as_ref())
            .flatten()
    }

    pub(in crate::cluster) fn replication_source(&self) -> Option<&CopyId> {
        match &self.phase {
            Phase::Selected(candidate) => Some(&candidate.copy),
            _ => self.active_copy(),
        }
    }
}

fn accepts_replication(refused_through: u64, epoch: u64) -> bool {
    epoch > refused_through
}
