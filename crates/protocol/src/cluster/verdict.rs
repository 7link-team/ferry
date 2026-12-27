use super::{
    members::BackupStatus,
    replica::{Progress, Status},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Green,
    Amber,
    Red,
    Grey,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Members,
    Database,
    Files,
    Links,
    Entry,
    Switch,
    AutomaticSwitch,
    Backup,
    BackupPlace,
    TestRestore,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Switching {
    #[default]
    Unavailable,
    Manual,
    VerifiedAutomatic,
}

pub const AUTOMATIC_SWITCH: bool = false;

impl Switching {
    pub fn from_protection(protected: bool, reachable: bool, current_copy: Option<bool>) -> Self {
        if !protected || !reachable || current_copy != Some(true) {
            Self::Unavailable
        } else if AUTOMATIC_SWITCH {
            Self::VerifiedAutomatic
        } else {
            Self::Manual
        }
    }
}

/// Safe to include in member reports and the platform overview.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct UpgradeSummary {
    pub version: String,
    pub phase: String,
    pub outcome: Option<String>,
    pub lossless_return: bool,
    pub writes_allowed: bool,
    pub failed: bool,
    pub generation: u64,
    pub next_command: Option<String>,
}

pub const CERTIFICATE_WARNING_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

#[derive(Deserialize)]
pub struct ElectionReading {
    reachable: bool,
    record: ElectionRecord,
}

#[derive(Deserialize)]
struct ElectionRecord {
    epoch: u64,
    phase: serde_json::Value,
    protected: bool,
    primary: Option<ElectionPrimary>,
    maintenance: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ElectionPrimary {
    member_id: u64,
}

impl ElectionReading {
    pub fn confirms(&self, epoch: u64, primary: &str) -> bool {
        self.reachable
            && self.record.epoch == epoch
            && self.record.protected
            && self.record.phase == "active"
            && self.record.maintenance.is_none()
            && self
                .record
                .primary
                .as_ref()
                .is_some_and(|copy| Some(copy.member_id) == primary.parse().ok())
    }
}

#[derive(Default)]
pub struct Facts {
    pub all_members_online: Option<bool>,
    pub database_copies_current: Option<bool>,
    pub files_without_copies: Option<u64>,
    pub links_ready: Option<bool>,
    pub entry_redundant: Option<bool>,
    pub switching: Switching,
    pub suspended: bool,
    pub backup_current: bool,
    pub backup_off_machine: bool,
    pub test_restore_current: bool,
}

#[derive(Debug, Serialize)]
pub struct Verdict {
    pub level: Level,
    pub conditions: Vec<Condition>,
}

pub fn current_copy(status: &Status) -> bool {
    matches!(status.progress, Progress::Streaming)
        && status.lag_bytes.is_some_and(|lag| lag <= 1024 * 1024)
        && status
            .lag_seconds
            .is_some_and(|lag| (0.0..=5.0).contains(&lag))
}

/// Only a report from the database can establish how far the copies have replayed.
pub fn current_database_copy<'a>(
    copies: impl Iterator<Item = &'a Status>,
    online: impl Fn(&str) -> bool,
) -> Option<bool> {
    let mut unknown = false;
    for copy in copies {
        if !online(&copy.member) {
            unknown = true;
        } else if current_copy(copy) {
            return Some(true);
        } else if matches!(copy.progress, Progress::Streaming)
            && (copy.lag_bytes.is_none() || copy.lag_seconds.is_none())
        {
            unknown = true;
        }
    }
    (!unknown).then_some(false)
}

impl Facts {
    pub fn record_backup(&mut self, backup: &BackupStatus, now: u64) {
        self.backup_current = backup
            .last_backup
            .and_then(|last| now.checked_sub(last))
            .is_some_and(|age| age < 86_400);
        self.backup_off_machine = backup.last_backup.is_some() && backup.outside_machine;
        self.test_restore_current = backup.last_test_restore.is_some_and(|last| last <= now)
            && !backup.test_restore_overdue;
    }
}

pub fn evaluate(facts: &Facts) -> Verdict {
    use Condition::*;
    let protection = [
        (Members, facts.all_members_online),
        (Database, facts.database_copies_current),
        (Files, facts.files_without_copies.map(|count| count == 0)),
        (Links, facts.links_ready),
        (Entry, facts.entry_redundant),
    ];
    let level = if facts.suspended {
        Level::Grey
    } else if facts.database_copies_current == Some(false)
        || facts.files_without_copies.is_some_and(|count| count > 0)
    {
        Level::Red
    } else if protection.iter().any(|(_, result)| result.is_none()) {
        Level::Grey
    } else if AUTOMATIC_SWITCH
        && facts.switching == Switching::VerifiedAutomatic
        && protection.iter().all(|(_, result)| *result == Some(true))
    {
        Level::Green
    } else {
        Level::Amber
    };
    let mut conditions: Vec<_> = protection
        .into_iter()
        .filter_map(|(condition, met)| (met != Some(true)).then_some(condition))
        .collect();
    conditions.extend(
        [
            (
                Switch,
                !facts.suspended && facts.switching != Switching::Unavailable,
            ),
            (
                AutomaticSwitch,
                !facts.suspended
                    && AUTOMATIC_SWITCH
                    && facts.switching == Switching::VerifiedAutomatic,
            ),
            (Backup, facts.backup_current),
            (BackupPlace, facts.backup_off_machine),
            (TestRestore, facts.test_restore_current),
        ]
        .into_iter()
        .filter_map(|(condition, met)| (!met).then_some(condition)),
    );
    Verdict { level, conditions }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_combination_of_live_unknown_and_unmet_conditions() {
        let readings = [None, Some(false), Some(true)];
        for members in readings {
            for db in readings {
                for files in [None, Some(0), Some(1), Some(u64::MAX)] {
                    for links in readings {
                        for entry in readings {
                            for switching in [
                                Switching::Unavailable,
                                Switching::Manual,
                                Switching::VerifiedAutomatic,
                            ] {
                                for flags in 0..16 {
                                    let suspended = flags & 8 != 0;
                                    let verdict = evaluate(&Facts {
                                        all_members_online: members,
                                        database_copies_current: db,
                                        files_without_copies: files,
                                        links_ready: links,
                                        entry_redundant: entry,
                                        switching,
                                        suspended,
                                        backup_current: flags & 1 != 0,
                                        backup_off_machine: flags & 2 != 0,
                                        test_restore_current: flags & 4 != 0,
                                    });
                                    let known = [members, db, files.map(|n| n == 0), links, entry];
                                    let expected = match (db, files, known, switching) {
                                        _ if suspended => Level::Grey,
                                        (Some(false), _, _, _) | (_, Some(1..), _, _) => Level::Red,
                                        (_, _, items, _) if items.contains(&None) => Level::Grey,
                                        (
                                            _,
                                            _,
                                            [
                                                Some(true),
                                                Some(true),
                                                Some(true),
                                                Some(true),
                                                Some(true),
                                            ],
                                            Switching::VerifiedAutomatic,
                                        ) if AUTOMATIC_SWITCH => Level::Green,
                                        _ => Level::Amber,
                                    };
                                    assert_eq!(verdict.level, expected);
                                    let conditions = [
                                        Condition::Members,
                                        Condition::Database,
                                        Condition::Files,
                                        Condition::Links,
                                        Condition::Entry,
                                        Condition::Switch,
                                        Condition::AutomaticSwitch,
                                        Condition::Backup,
                                        Condition::BackupPlace,
                                        Condition::TestRestore,
                                    ];
                                    let met =
                                        known.into_iter().map(|fact| fact == Some(true)).chain([
                                            !suspended && switching != Switching::Unavailable,
                                            !suspended
                                                && AUTOMATIC_SWITCH
                                                && switching == Switching::VerifiedAutomatic,
                                            flags & 1 != 0,
                                            flags & 2 != 0,
                                            flags & 4 != 0,
                                        ]);
                                    assert_eq!(
                                        verdict.conditions,
                                        conditions
                                            .into_iter()
                                            .zip(met)
                                            .filter_map(
                                                |(condition, met)| (!met).then_some(condition)
                                            )
                                            .collect::<Vec<_>>()
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn switching_needs_protection_reachable_primary_and_measured_current_copy() {
        for protected in [false, true] {
            for reachable in [false, true] {
                for copy in [None, Some(false), Some(true)] {
                    let expected = if protected && reachable && copy == Some(true) {
                        if AUTOMATIC_SWITCH {
                            Switching::VerifiedAutomatic
                        } else {
                            Switching::Manual
                        }
                    } else {
                        Switching::Unavailable
                    };
                    assert_eq!(
                        Switching::from_protection(protected, reachable, copy),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn election_confirmation_is_bound_to_active_primary_epoch_and_maintenance() {
        for epoch in [4, 5] {
            for primary in [8, 9] {
                for phase in ["active", "disabled", "empty"] {
                    for flags in 0..8 {
                        let reachable = flags & 1 != 0;
                        let protected = flags & 2 != 0;
                        let maintenance = flags & 4 != 0;
                        let reading: ElectionReading = serde_json::from_value(serde_json::json!({
                            "reachable": reachable,
                            "record": {
                                "epoch": epoch,
                                "phase": phase,
                                "protected": protected,
                                "primary": {"member_id": primary},
                                "maintenance": maintenance.then(|| serde_json::json!({})),
                            },
                        }))
                        .unwrap();
                        assert_eq!(
                            reading.confirms(5, "9"),
                            reachable
                                && protected
                                && !maintenance
                                && epoch == 5
                                && primary == 9
                                && phase == "active"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn replica_needs_streaming_and_both_measured_lags() {
        let mut status = Status {
            member: "2".into(),
            host: "copy".into(),
            progress: Progress::Streaming,
            lag_bytes: Some(1024 * 1024),
            lag_seconds: Some(5.0),
        };
        assert!(current_copy(&status));
        for seconds in [None, Some(-1.0), Some(5.001), Some(f64::NAN)] {
            status.lag_seconds = seconds;
            assert!(!current_copy(&status));
        }
        status.lag_seconds = Some(0.0);
        for bytes in [None, Some(1024 * 1024 + 1)] {
            status.lag_bytes = bytes;
            assert!(!current_copy(&status));
        }
    }

    #[test]
    fn an_unmeasured_or_offline_copy_does_not_prove_data_loss() {
        let mut copy = Status {
            member: "2".into(),
            host: "copy".into(),
            progress: Progress::Streaming,
            lag_bytes: Some(0),
            lag_seconds: None,
        };
        assert_eq!(current_database_copy([&copy].into_iter(), |_| true), None);
        copy.lag_seconds = Some(0.0);
        assert_eq!(current_database_copy([&copy].into_iter(), |_| false), None);
        assert_eq!(
            current_database_copy([&copy].into_iter(), |_| true),
            Some(true)
        );
        copy.lag_seconds = Some(10.0);
        assert_eq!(
            current_database_copy([&copy].into_iter(), |_| true),
            Some(false)
        );
        assert_eq!(
            current_database_copy(std::iter::empty(), |_| true),
            Some(false)
        );
    }
}
