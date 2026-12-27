use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FENCE_FILE: &str = "upgrade-fence.json";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Fence {
    pub cluster: String,
    pub operation: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Step {
    Freeze(String),
    Drain(String),
    Backup,
    Stop(String),
    Migrate,
    Start(String),
    Activate(String),
    Check,
    AllowWrites,
    Open(String),
    Release(String),
    Restore,
    Return(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Continued,
    Back,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Progress {
    pub fence: Fence,
    pub primary: String,
    pub protected: bool,
    pub hosts: Vec<String>,
    restarts: Vec<String>,
    pub step: usize,
    pub intent: Option<Step>,
    pub returning: bool,
    pub restore: bool,
    pub migration_intended: bool,
    pub writes_allowed: bool,
    pub outcome: Option<Outcome>,
}

impl Progress {
    pub fn new(fence: Fence, mut hosts: Vec<String>, primary: String, protected: bool) -> Self {
        assert!(hosts.contains(&primary));
        hosts.sort_by_key(|id| (id != &primary, id.clone()));
        let restarts = hosts.iter().rev().cloned().collect();
        Self {
            fence,
            primary,
            protected,
            hosts,
            restarts,
            step: 0,
            intent: None,
            returning: false,
            restore: false,
            migration_intended: false,
            writes_allowed: false,
            outcome: None,
        }
    }

    pub fn after_switch(&mut self, primary: String) {
        assert!(self.hosts.contains(&primary));
        let first = if self.returning {
            if self.restore {
                self.hosts.len() + 1
            } else {
                0
            }
        } else {
            4 * self.hosts.len() + 2
        };
        let issued = usize::from(matches!(
            self.intent,
            Some(Step::Activate(_) | Step::Return(_))
        ));
        let done = self.step.saturating_add(issued).saturating_sub(first);
        if let Some(index) = self.restarts.iter().position(|id| id == &primary)
            && index >= done
        {
            let id = self.restarts.remove(index);
            self.restarts.push(id);
        }
        self.primary = primary;
    }

    pub fn next(&self) -> Option<Step> {
        if self.outcome.is_some() {
            return None;
        }
        let hosts = || self.hosts.iter().cloned();
        let mut steps = Vec::new();
        if self.returning {
            if self.restore {
                steps.extend(hosts().map(Step::Stop));
                steps.push(Step::Restore);
            }
            steps.extend(self.restarts.iter().cloned().map(Step::Return));
        } else {
            steps.extend(hosts().map(Step::Freeze));
            steps.extend(hosts().map(Step::Drain));
            steps.push(Step::Backup);
            steps.extend(hosts().map(Step::Stop));
            steps.push(Step::Migrate);
            steps.extend(hosts().map(Step::Start));
            steps.extend(self.restarts.iter().cloned().map(Step::Activate));
        }
        steps.extend([Step::Check, Step::AllowWrites]);
        steps.extend(hosts().map(Step::Open));
        steps.extend(hosts().map(Step::Release));
        steps.into_iter().nth(self.step)
    }

    pub fn take_over(&mut self, generation: u64) -> anyhow::Result<()> {
        self.fence.generation = self
            .fence
            .generation
            .max(generation)
            .checked_add(1)
            .context("upgrade generation exhausted")?;
        Ok(())
    }

    pub fn begin(&mut self, step: &Step) {
        assert_eq!(self.next().as_ref(), Some(step));
        self.intent = Some(step.clone());
        self.migration_intended |= matches!(step, Step::Migrate);
        self.writes_allowed |= matches!(step, Step::AllowWrites);
    }

    pub fn observed(&mut self, step: &Step) {
        assert_eq!(self.intent.as_ref(), Some(step));
        self.intent = None;
        self.step += 1;
        if self.next().is_none() {
            self.outcome = Some(if self.returning {
                Outcome::Back
            } else {
                Outcome::Continued
            });
        }
    }

    pub fn abort(&mut self, restore: bool) -> anyhow::Result<()> {
        ensure!(
            !self.writes_allowed,
            "{}",
            super::message("upgradeWritesAllowed")
        );
        if !self.returning {
            self.step = 0;
            self.intent = None;
            self.returning = true;
            self.restore = restore && self.migration_intended;
            self.restarts = self
                .hosts
                .iter()
                .rev()
                .filter(|id| *id != &self.primary)
                .cloned()
                .collect();
            self.restarts.push(self.primary.clone());
        }
        Ok(())
    }
}

/// Accepting a new generation and acting on it are serialized on the target.
pub(super) fn accept_fence(dir: &Path, wanted: &Fence, same_operation: bool) -> anyhow::Result<()> {
    if let Some(old) = super::read::<Fence>(&dir.join(FENCE_FILE))? {
        ensure!(
            old.cluster == wanted.cluster
                && wanted.generation >= old.generation
                && (old.operation == wanted.operation
                    || !same_operation && wanted.generation > old.generation),
            "{}",
            super::message("upgradeStale")
        );
    }
    super::save(dir, FENCE_FILE, wanted)
}

pub(super) fn require_fence(dir: &Path, wanted: &Fence) -> anyhow::Result<()> {
    ensure!(
        super::read::<Fence>(&dir.join(FENCE_FILE))?.as_ref() == Some(wanted),
        "{}",
        super::message("upgradeStale")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn progress(hosts: usize) -> Progress {
        scenario(hosts, false)
    }

    fn scenario(hosts: usize, protected: bool) -> Progress {
        Progress::new(
            Fence {
                cluster: "cluster".into(),
                operation: "operation".into(),
                generation: 1,
            },
            (0..hosts).map(|id| id.to_string()).collect(),
            if protected { "1" } else { "0" }.into(),
            protected,
        )
    }

    #[derive(Default)]
    struct FakeHost {
        frozen: BTreeSet<String>,
        drained: BTreeSet<String>,
        stopped: BTreeSet<String>,
        upgraded: BTreeSet<String>,
        nodes: BTreeSet<String>,
        opened: BTreeSet<String>,
        backup: bool,
        schema: bool,
        migrations: u8,
        quorum: bool,
        sealed: bool,
        replica_epoch: u64,
        protected: bool,
    }

    impl FakeHost {
        fn apply(&mut self, progress: &Progress, step: &Step) -> bool {
            if !self.quorum {
                return false;
            }
            assert_eq!(progress.intent.as_ref(), Some(step));
            match step {
                Step::Freeze(host) => {
                    self.frozen.insert(host.clone());
                }
                Step::Drain(host) => {
                    assert_eq!(self.frozen.len(), progress.hosts.len());
                    self.drained.insert(host.clone());
                }
                Step::Backup => {
                    assert_eq!(self.drained.len(), progress.hosts.len());
                    self.sealed = true;
                    self.backup = true;
                }
                Step::Stop(host) => {
                    assert!(self.backup);
                    self.stopped.insert(host.clone());
                }
                Step::Migrate => {
                    assert_eq!(self.stopped.len(), progress.hosts.len());
                    assert!(self.sealed && (!progress.protected || self.protected));
                    if !self.schema {
                        self.migrations += 1;
                        self.schema = true;
                    }
                }
                Step::Start(host) => {
                    assert!(self.schema);
                    assert!(host == &progress.primary || self.upgraded.contains(&progress.primary));
                    self.upgraded.insert(host.clone());
                }
                Step::Activate(host) => {
                    assert_eq!(self.upgraded.len(), progress.hosts.len());
                    assert!(
                        host != &progress.primary || self.nodes.len() + 1 >= progress.hosts.len()
                    );
                    self.nodes.insert(host.clone());
                }
                Step::Restore => {
                    assert!(self.backup && !progress.writes_allowed);
                    assert_eq!(self.stopped.len(), progress.hosts.len());
                    self.schema = false;
                    if progress.protected {
                        self.replica_epoch = 2;
                        self.protected = false;
                    }
                }
                Step::Return(host) => {
                    self.upgraded.remove(host);
                    self.nodes.remove(host);
                }
                Step::Check => {
                    if progress.returning {
                        assert!(self.upgraded.is_empty() && self.nodes.is_empty());
                        if progress.restore && progress.protected {
                            assert_eq!(self.replica_epoch, 2);
                            self.protected = true;
                        }
                    } else {
                        assert_eq!(self.nodes.len(), progress.hosts.len());
                    }
                }
                Step::AllowWrites => {
                    assert!(self.opened.is_empty());
                    assert!(!progress.protected || self.protected);
                }
                Step::Open(host) => {
                    assert!(progress.writes_allowed);
                    self.opened.insert(host.clone());
                }
                Step::Release(host) => {
                    assert_eq!(self.opened.len(), progress.hosts.len());
                    self.frozen.remove(host);
                }
            }
            true
        }
    }

    fn round_trip(value: &Progress) -> Progress {
        serde_json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
    }

    #[test]
    fn one_and_three_hosts_resume_or_return_at_every_interruption() {
        for (hosts, protected) in [(1, false), (2, false), (3, false), (3, true)] {
            for abort in [false, true] {
                let steps = 7 * hosts + 4;
                for interrupted in 0..steps {
                    for boundary in 0..=3 {
                        let mut progress = scenario(hosts, protected);
                        let mut fake = FakeHost {
                            quorum: true,
                            protected,
                            ..Default::default()
                        };
                        while let Some(step) = progress.next() {
                            let here = !progress.returning && progress.step == interrupted;
                            if !here || boundary > 0 {
                                progress.begin(&step);
                            }
                            if !here || boundary > 1 {
                                assert!(fake.apply(&progress, &step));
                            }
                            if !here || boundary > 2 {
                                progress.observed(&step);
                            }
                            if !here {
                                continue;
                            }

                            progress = round_trip(&progress);
                            progress.take_over(0).unwrap();
                            if abort && !progress.writes_allowed && progress.outcome.is_none() {
                                let restore = fake.schema || progress.migration_intended;
                                progress.abort(restore).unwrap();
                                assert!(progress.returning);
                                continue;
                            }
                            if boundary < 3 {
                                progress.begin(&step);
                                assert!(fake.apply(&progress, &step));
                                progress.observed(&step);
                            }
                        }
                        assert_eq!(
                            progress.outcome,
                            Some(if progress.returning {
                                Outcome::Back
                            } else {
                                Outcome::Continued
                            })
                        );
                        assert!(fake.migrations <= 1 && fake.frozen.is_empty());
                        assert_eq!(fake.opened.len(), hosts);
                    }
                }
            }
        }
    }

    #[test]
    fn stale_controller_cannot_act_after_another_generation_takes_over() {
        let disk = tempfile::tempdir().unwrap();
        let mut state = progress(3);
        let old = state.fence.clone();
        accept_fence(disk.path(), &old, false).unwrap();
        require_fence(disk.path(), &old).unwrap();
        state.begin(&state.next().unwrap());
        state.take_over(4).unwrap();
        assert_eq!(state.fence.generation, 5);
        accept_fence(disk.path(), &state.fence, true).unwrap();
        // A crash can leave the host's action journal at the old generation.
        assert!(require_fence(disk.path(), &old).is_err());
        require_fence(disk.path(), &state.fence).unwrap();
        assert!(accept_fence(disk.path(), &old, true).is_err());
        let unrelated = Fence {
            operation: "different".into(),
            ..state.fence.clone()
        };
        assert!(accept_fence(disk.path(), &unrelated, false).is_err());
        let wrong_cluster = Fence {
            cluster: "different".into(),
            ..state.fence.clone()
        };
        assert!(accept_fence(disk.path(), &wrong_cluster, true).is_err());
    }

    #[test]
    fn returning_can_resume_at_every_interruption() {
        for (hosts, protected) in [(1, false), (2, false), (3, true)] {
            for restore in [false, true] {
                for boundary in 0..=3 {
                    let mut state = scenario(hosts, protected);
                    let mut fake = FakeHost {
                        quorum: true,
                        protected,
                        ..Default::default()
                    };
                    while let Some(step) = state.next() {
                        state.begin(&step);
                        assert!(fake.apply(&state, &step));
                        state.observed(&step);
                        if matches!(step, Step::Start(_)) {
                            break;
                        }
                    }
                    state.abort(restore).unwrap();
                    while let Some(step) = state.next() {
                        if boundary > 0 {
                            state.begin(&step);
                        }
                        if boundary > 1 {
                            assert!(fake.apply(&state, &step));
                        }
                        if boundary > 2 {
                            state.observed(&step);
                        }
                        state = round_trip(&state);
                        state.take_over(0).unwrap();
                        if boundary < 3 {
                            state.begin(&step);
                            assert!(fake.apply(&state, &step));
                            state.observed(&step);
                        }
                    }
                    assert_eq!(state.outcome, Some(Outcome::Back));
                    assert_eq!(fake.schema, !restore);
                    assert_eq!(fake.migrations, 1);
                    assert!(fake.frozen.is_empty());
                    assert_eq!(fake.opened.len(), hosts);
                }
            }
        }
    }

    #[test]
    fn switching_primary_preserves_completed_actions_and_restarts_the_new_primary_last() {
        let mut state = scenario(3, true);
        while let Some(step) = state.next() {
            if matches!(step, Step::Activate(_)) {
                break;
            }
            state.begin(&step);
            state.observed(&step);
        }
        let before = state.step;
        state.after_switch("2".into());
        assert_eq!(state.step, before);
        assert_eq!(state.next(), Some(Step::Activate("0".into())));
        let mut restarted = Vec::new();
        while let Some(Step::Activate(id)) = state.next() {
            let step = Step::Activate(id.clone());
            state.begin(&step);
            state.observed(&step);
            restarted.push(id);
        }
        assert_eq!(restarted, ["0", "1", "2"]);
    }

    #[test]
    fn loss_of_majority_preserves_the_intent_and_opening_is_irreversible() {
        let mut state = progress(3);
        let mut fake = FakeHost {
            quorum: true,
            ..Default::default()
        };
        while let Some(step) = state.next() {
            state.begin(&step);
            if step == Step::Migrate {
                fake.quorum = false;
                assert!(!fake.apply(&state, &step));
                state = round_trip(&state);
                assert_eq!(state.intent, Some(Step::Migrate));
                assert!(!fake.schema);
                fake.quorum = true;
            }
            if step == Step::AllowWrites {
                assert!(round_trip(&state).abort(true).is_err());
                assert!(fake.opened.is_empty());
            }
            assert!(fake.apply(&state, &step));
            state.observed(&step);
        }
        assert_eq!(state.outcome, Some(Outcome::Continued));
    }
}
