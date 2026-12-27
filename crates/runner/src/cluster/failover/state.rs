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
    pub(super) member_id: u64,
    pub(super) replica_id: String,
}

impl CopyId {
    fn valid(&self) -> bool {
        self.member_id != 0 && !self.replica_id.is_empty()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Fork {
    epoch: u64,
    promoted: CopyId,
    at: u64,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Position {
    lsn: u64,
    lineage: Vec<Fork>,
}

impl Position {
    fn valid_in(&self, epoch: u64) -> bool {
        self.lineage
            .iter()
            .all(|fork| fork.epoch > 0 && fork.epoch <= epoch && fork.promoted.valid())
            && self
                .lineage
                .windows(2)
                .all(|pair| pair[0].epoch < pair[1].epoch && pair[0].at <= pair[1].at)
            && self.lineage.last().is_none_or(|fork| fork.at <= self.lsn)
    }

    // A prefix of the source lineage is usable only up to the next fork.
    #[cfg(test)]
    fn can_follow(&self, source: &Self) -> bool {
        source.lineage.starts_with(&self.lineage)
            && self.lsn <= source.lsn
            && source
                .lineage
                .get(self.lineage.len())
                .is_none_or(|fork| self.lsn <= fork.at)
    }

    fn promotion(&self, copy: &CopyId, epoch: u64) -> Vec<Fork> {
        let mut lineage = self.lineage.clone();
        lineage.push(Fork {
            epoch,
            promoted: copy.clone(),
            at: self.lsn,
        });
        lineage
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Progress {
    copy: CopyId,
    position: Position,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Barrier {
    primary: Progress,
    standby: Progress,
    follows_epoch: u64,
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
    progress: Progress,
    refused_through: u64,
    receiving: bool,
    received_lsn: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::cluster) enum Command {
    Mirror {
        primary: CopyId,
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
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Empty,
    Active,
    Disabled,
    Selected(Progress),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
struct Leaving {
    attempt: u64,
    copy: CopyId,
    wait_set_applied: bool,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct Record {
    epoch: u64,
    phase: Phase,
    pub(super) primary: Option<CopyId>,
    primary_lineage: Vec<Fork>,
    listed: BTreeMap<u64, CopyId>,
    leaving: Option<Leaving>,
    last_attempt: u64,
    round: u64,
    reports: BTreeMap<u64, Progress>,
    floor: u64,
}

impl Record {
    pub(super) fn apply(&mut self, command: Command) -> Result<(), Refusal> {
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
            Command::Disable { epoch } => {
                self.check_epoch(epoch)?;
                if !matches!(self.phase, Phase::Active | Phase::Selected(_)) {
                    return Err(Refusal::WrongPhase);
                }
                if self.listed.len() < 2 {
                    return Err(Refusal::NotEnoughCopies);
                }
                self.reset_reports()?;
                self.phase = Phase::Disabled;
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
                if self.listed.contains_key(&copy.member_id) {
                    return Err(Refusal::InvalidCopy);
                }
                self.listed.insert(copy.member_id, copy);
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
                self.leaving(epoch, attempt)?;
                self.leaving = None;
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

    fn synchronous_standbys(&self, primary: &CopyId) -> BTreeSet<CopyId> {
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

    #[cfg(test)]
    fn may_open(&self, epoch: u64, barrier: &Barrier) -> bool {
        self.active_primary(epoch).is_ok_and(|primary| {
            self.synchronous_standbys(primary)
                .contains(&barrier.standby.copy)
                && barrier.covers(primary, epoch, &self.primary_lineage)
        })
    }
}

fn accepts_replication(refused_through: u64, epoch: u64) -> bool {
    epoch > refused_through
}
