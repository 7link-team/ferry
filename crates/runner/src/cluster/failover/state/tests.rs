use super::*;

pub(super) fn copy(host: u64, id: &str) -> CopyId {
    CopyId {
        member_id: host,
        replica_id: id.into(),
    }
}

pub(super) fn fixture() -> [CopyId; 3] {
    [copy(1, "a"), copy(2, "b"), copy(3, "c")]
}

pub(super) fn protected(list: &[CopyId]) -> Record {
    Record {
        epoch: 1,
        phase: Phase::Active,
        primary: Some(list[0].clone()),
        listed: list
            .iter()
            .map(|copy| (copy.member_id, copy.clone()))
            .collect(),
        ..Default::default()
    }
}

fn progress(copy: &CopyId, lsn: u64, lineage: &[Fork]) -> Progress {
    Progress {
        copy: copy.clone(),
        position: Position {
            lsn,
            lineage: lineage.to_vec(),
        },
    }
}

fn report(record: &mut Record, copy: &CopyId, lsn: u64) -> Result<(), Refusal> {
    record.apply(Command::Report {
        epoch: record.epoch,
        round: record.round,
        report: Report {
            progress: progress(copy, lsn, &[]),
            refused_through: record.epoch,
            receiving: false,
            received_lsn: lsn,
        },
    })
}

fn barrier(primary: &CopyId, standby: &CopyId, epoch: u64, lineage: &[Fork]) -> Barrier {
    Barrier {
        primary: progress(primary, 10, lineage),
        standby: progress(standby, 10, lineage),
        follows_epoch: epoch,
    }
}

fn maintenance_fixture() -> (Record, CopyId, MaintenanceFence) {
    let [a, primary, c] = fixture();
    let mut record = protected(&[primary.clone(), a, c]);
    record.protected = true;
    let fence = MaintenanceFence {
        operation: "upgrade".into(),
        generation: 1,
    };
    record
        .apply(Command::BeginMaintenance {
            epoch: 1,
            primary: primary.clone(),
            fence: fence.clone(),
            checkpoint: "initial".into(),
        })
        .unwrap();
    (record, primary, fence)
}

#[test]
fn maintenance_serializes_switches_and_replacement_and_fences_the_controller() {
    let (mut record, primary, fence) = maintenance_fixture();
    let replacement = copy(4, "replacement");
    assert_eq!(
        record.apply(Command::Switch {
            epoch: 1,
            target: Some(1)
        }),
        Err(Refusal::MaintenanceHeld)
    );
    assert_eq!(
        record.apply(Command::StageReplacement {
            epoch: 1,
            barrier: barrier(&primary, &replacement, 1, &[]),
        }),
        Err(Refusal::MaintenanceHeld)
    );
    assert_eq!(
        record.apply(Command::Disable { epoch: 1 }),
        Err(Refusal::MaintenanceHeld)
    );
    let next = MaintenanceFence {
        generation: 2,
        ..fence.clone()
    };
    record
        .apply(Command::BeginMaintenance {
            epoch: 1,
            primary: primary.clone(),
            fence: next.clone(),
            checkpoint: "takeover".into(),
        })
        .unwrap();
    assert_eq!(
        record.apply(Command::CheckpointMaintenance {
            epoch: 1,
            fence: fence.clone(),
            checkpoint: "stale".into(),
        }),
        Err(Refusal::WrongMaintenanceFence)
    );
    assert_eq!(
        record.maintenance.as_ref().unwrap().checkpoint.as_deref(),
        Some("takeover")
    );
    record
        .apply(Command::EmergencySwitch {
            epoch: 1,
            fence: next.clone(),
            target: Some(1),
        })
        .unwrap();
    assert_eq!(record.phase, Phase::Disabled);
    assert_eq!(record.maintenance.as_ref().unwrap().fence, next);
    assert_eq!(
        record.apply(Command::BeginMaintenance {
            epoch: 1,
            primary,
            fence,
            checkpoint: "stale start".into(),
        }),
        Err(Refusal::WrongPhase)
    );
    let [new_primary, _, standby] = fixture();
    report(&mut record, &new_primary, 10).unwrap();
    report(&mut record, &standby, 10).unwrap();
    record
        .apply(Command::Select {
            epoch: 1,
            round: record.round,
            candidate: progress(&new_primary, 10, &[]),
        })
        .unwrap();
    record
        .apply(Command::Activate {
            epoch: 2,
            barrier: barrier(&new_primary, &standby, 2, &record.replication_lineage()),
        })
        .unwrap();
    assert_eq!(
        record.apply(Command::CheckpointMaintenance {
            epoch: 2,
            fence: next.clone(),
            checkpoint: "old primary".into(),
        }),
        Err(Refusal::WrongPhase)
    );
    let adopted = MaintenanceFence {
        generation: 3,
        ..next
    };
    record
        .apply(Command::BeginMaintenance {
            epoch: 2,
            primary: new_primary.clone(),
            fence: adopted.clone(),
            checkpoint: "new primary".into(),
        })
        .unwrap();
    let held = record.maintenance.as_ref().unwrap();
    assert_eq!(held.fence, adopted);
    assert_eq!(held.primary, new_primary);
    assert!(!held.writes_allowed);
}

#[test]
fn restore_requires_the_current_fence_and_creates_one_new_history() {
    let (mut record, primary, fence) = maintenance_fixture();
    let restored = copy(2, "restored");
    let restore = |fence, restored| Command::Restore {
        epoch: 1,
        fence,
        restored,
    };
    assert_eq!(
        record.apply(restore(
            MaintenanceFence {
                generation: 2,
                ..fence.clone()
            },
            restored.clone(),
        )),
        Err(Refusal::WrongMaintenanceFence)
    );
    assert_eq!(
        record.apply(restore(fence.clone(), primary)),
        Err(Refusal::InvalidCopy)
    );
    record
        .apply(restore(fence.clone(), restored.clone()))
        .unwrap();
    assert_eq!(record.epoch, 2);
    assert_eq!(record.active_copy(), Some(&restored));
    assert_eq!(record.listed, BTreeMap::from([(2, restored.clone())]));
    assert!(!record.protected);
    assert!(record.requires_lease());
    assert!(!Position::default().can_follow(&Position {
        lsn: 10,
        lineage: record.replication_lineage(),
    }));
    let snapshot = record.clone();
    record
        .apply(restore(fence.clone(), restored.clone()))
        .unwrap();
    assert_eq!(record, snapshot);
    assert_eq!(
        record.apply(Command::AllowMaintenanceWrites {
            epoch: 2,
            fence: fence.clone()
        }),
        Err(Refusal::WrongPhase)
    );
    let [a, c] = [copy(1, "new-a"), copy(3, "new-c")];
    let lineage = record.replication_lineage();
    assert_eq!(
        record.apply(Command::Protect {
            epoch: 2,
            barriers: [
                barrier(&restored, &copy(1, "a"), 2, &lineage),
                barrier(&restored, &c, 2, &lineage),
            ],
        }),
        Err(Refusal::Uncovered)
    );
    assert_eq!(
        record.apply(Command::Protect {
            epoch: 2,
            barriers: [
                barrier(&restored, &a, 2, &[]),
                barrier(&restored, &c, 2, &[]),
            ],
        }),
        Err(Refusal::Uncovered)
    );
    record
        .apply(Command::Protect {
            epoch: 2,
            barriers: [
                barrier(&restored, &a, 2, &lineage),
                barrier(&restored, &c, 2, &lineage),
            ],
        })
        .unwrap();
    record
        .apply(Command::AllowMaintenanceWrites {
            epoch: 2,
            fence: fence.clone(),
        })
        .unwrap();
    assert_eq!(
        record.apply(restore(fence, restored)),
        Err(Refusal::MaintenanceWritesAllowed)
    );
}

#[test]
fn acknowledging_writes_disallows_the_first_restore() {
    let (mut record, primary, fence) = maintenance_fixture();
    let end = Command::EndMaintenance {
        epoch: 1,
        fence: fence.clone(),
    };
    assert_eq!(record.apply(end.clone()), Err(Refusal::WrongPhase));
    record
        .apply(Command::AllowMaintenanceWrites {
            epoch: 1,
            fence: fence.clone(),
        })
        .unwrap();
    assert_eq!(
        record.apply(Command::Restore {
            epoch: 1,
            fence: fence.clone(),
            restored: copy(primary.member_id, "new"),
        }),
        Err(Refusal::MaintenanceWritesAllowed)
    );
    record.apply(end).unwrap();
    assert_eq!(
        record.apply(Command::BeginMaintenance {
            epoch: 1,
            primary,
            fence,
            checkpoint: "delayed retry".into(),
        }),
        Err(Refusal::WrongMaintenanceFence)
    );
}

#[test]
fn retiring_a_copy_requires_a_covered_replacement_and_cannot_relist_the_departing_copy() {
    let [primary, departing, standby] = fixture();
    let replacement = copy(4, "d");
    let mut record = protected(&[primary.clone(), departing.clone(), standby.clone()]);
    record.protected = true;
    let retire = Command::Retire {
        epoch: 1,
        member_id: 2,
        replacement: Some(4),
    };
    assert_eq!(record.apply(retire.clone()), Err(Refusal::Uncovered));
    let mut uncovered = barrier(&primary, &replacement, 1, &[]);
    uncovered.standby.position.lsn -= 1;
    assert_eq!(
        record.apply(Command::StageReplacement {
            epoch: 1,
            barrier: uncovered
        }),
        Err(Refusal::Uncovered)
    );
    assert_eq!(
        record.apply(Command::StageReplacement {
            epoch: 1,
            barrier: barrier(&primary, &replacement, 1, &[])
        }),
        Ok(())
    );
    assert_eq!(record.apply(retire), Ok(()));
    assert_eq!(
        record.apply(Command::FinishRetirement {
            epoch: 1,
            member_id: 2
        }),
        Err(Refusal::InvalidCopy)
    );
    let begin = Command::BeginLeaving {
        epoch: 1,
        copy: departing.clone(),
    };
    record.apply(begin.clone()).unwrap();
    let first = record.leaving.as_ref().unwrap().attempt;
    record
        .apply(Command::CancelLeaving {
            epoch: 1,
            attempt: first,
        })
        .unwrap();
    assert!(record.retiring.is_none());
    record
        .apply(Command::Retire {
            epoch: 1,
            member_id: 2,
            replacement: Some(4),
        })
        .unwrap();
    record.apply(begin).unwrap();
    let second = record.leaving.as_ref().unwrap().attempt;
    let waiting_for = BTreeSet::from([standby.clone()]);
    assert_eq!(
        record.apply(Command::ConfirmWaitSet {
            epoch: 1,
            attempt: first,
            waiting_for: waiting_for.clone()
        }),
        Err(Refusal::WrongAttempt)
    );
    record
        .apply(Command::ConfirmWaitSet {
            epoch: 1,
            attempt: second,
            waiting_for: waiting_for.clone(),
        })
        .unwrap();
    record
        .apply(Command::FinishLeaving {
            epoch: 1,
            attempt: second,
            waiting_for,
            barrier: barrier(&primary, &standby, 1, &[]),
        })
        .unwrap();
    assert_eq!(
        record.apply(Command::List {
            epoch: 1,
            barrier: barrier(&primary, &departing, 1, &[])
        }),
        Err(Refusal::InvalidCopy)
    );
    record
        .apply(Command::List {
            epoch: 1,
            barrier: barrier(&primary, &replacement, 1, &[]),
        })
        .unwrap();
    assert_eq!(record.listed.len(), 3);
}

#[test]
fn shadow_cannot_replace_the_primary_or_count_a_standby() {
    let [a, b, _] = fixture();
    let mut record = Record::default();
    let mirror = Command::Mirror { primary: a.clone() };
    assert_eq!(record.apply(mirror.clone()), Ok(()));
    assert_eq!(record.apply(mirror), Ok(()));
    assert_eq!(
        record.apply(Command::Mirror { primary: b }),
        Err(Refusal::WrongPhase)
    );
    assert_eq!(
        record.apply(Command::Disable { epoch: 1 }),
        Err(Refusal::NotEnoughCopies)
    );
    assert_eq!(record.listed, BTreeMap::from([(1, a)]));
}

#[test]
fn selection_requires_listed_fenced_copies_quorum_and_floor() {
    let [a, b, c] = fixture();
    let mut record = protected(&[a.clone(), b.clone(), c.clone()]);
    record.apply(Command::Disable { epoch: 1 }).unwrap();
    assert_eq!(
        report(&mut record, &copy(2, "new"), 10),
        Err(Refusal::UnlistedCopy)
    );
    for (refused_through, receiving, received_lsn) in
        [(0, false, 10), (1, true, 10), (1, false, 11)]
    {
        let invalid = Command::Report {
            epoch: 1,
            round: 1,
            report: Report {
                progress: progress(&b, 10, &[]),
                refused_through,
                receiving,
                received_lsn,
            },
        };
        assert_eq!(record.apply(invalid), Err(Refusal::InvalidReport));
    }
    report(&mut record, &b, 5).unwrap();
    let select = |copy, lsn, round| Command::Select {
        epoch: 1,
        round,
        candidate: progress(copy, lsn, &[]),
    };
    assert_eq!(record.apply(select(&b, 5, 1)), Err(Refusal::TooFewReports));
    report(&mut record, &c, 10).unwrap();
    let rebuilt = copy(3, "rebuilt");
    assert_eq!(
        record.apply(select(&rebuilt, 10, 1)),
        Err(Refusal::UnlistedCopy)
    );
    assert_eq!(record.apply(select(&b, 5, 1)), Err(Refusal::BelowFloor));
    let stale = Command::Report {
        epoch: 1,
        round: 1,
        report: Report {
            progress: progress(&c, 10, &[]),
            refused_through: 1,
            receiving: false,
            received_lsn: 10,
        },
    };
    record
        .apply(Command::NewRound { epoch: 1, round: 1 })
        .unwrap();
    assert_eq!(record.apply(stale), Err(Refusal::WrongRound));
    report(&mut record, &b, 5).unwrap();
    assert_eq!(record.apply(select(&b, 5, 2)), Err(Refusal::TooFewReports));
    report(&mut record, &a, 4).unwrap();
    record.apply(select(&b, 5, 2)).unwrap();
    assert_eq!(record.epoch, 2);
    assert_eq!(record.listed.len(), 3);
    record.apply(Command::Disable { epoch: 2 }).unwrap();
    assert!(
        record.contains(&a),
        "a failed promotion retains the old primary's listing"
    );
    assert_eq!(record.apply(select(&b, 5, 2)), Err(Refusal::WrongEpoch));
}

#[test]
fn listing_activation_and_open_require_coverage_on_the_expected_lineage() {
    let [a, b, c] = fixture();
    let mut record = protected(&[a.clone(), b.clone()]);
    let mut incomplete = barrier(&a, &c, 1, &[]);
    incomplete.standby.position.lsn -= 1;
    assert_eq!(
        record.apply(Command::List {
            epoch: 1,
            barrier: incomplete
        }),
        Err(Refusal::Uncovered)
    );
    assert!(!record.may_open(1, &barrier(&a, &c, 1, &[])));
    let mut unequal = barrier(&a, &b, 1, &[]);
    unequal.standby.position.lsn -= 1;
    assert!(!record.may_open(1, &unequal));
    assert!(record.may_open(1, &barrier(&a, &b, 1, &[])));
    record.apply(Command::Disable { epoch: 1 }).unwrap();
    report(&mut record, &b, 5).unwrap();
    let candidate = progress(&b, 5, &[]);
    record
        .apply(Command::Select {
            epoch: 1,
            round: 1,
            candidate: candidate.clone(),
        })
        .unwrap();
    let lineage = candidate.position.promotion(&b, 2);
    let mut wrong = barrier(&b, &c, 2, &lineage);
    wrong.standby.position.lineage.clear();
    assert_eq!(
        record.apply(Command::Activate {
            epoch: 2,
            barrier: wrong
        }),
        Err(Refusal::Uncovered)
    );
    assert!(!record.may_open(2, &barrier(&b, &c, 2, &lineage)));
    record
        .apply(Command::Activate {
            epoch: 2,
            barrier: barrier(&b, &c, 2, &lineage),
        })
        .unwrap();
    assert!(record.may_open(2, &barrier(&b, &c, 2, &lineage)));
    assert!(
        !Position {
            lsn: 6,
            lineage: vec![]
        }
        .can_follow(&Position { lsn: 10, lineage })
    );
}

#[test]
fn leaving_changes_wait_set_first_and_invalidates_delayed_proof_on_cancel() {
    let [a, b, c] = fixture();
    let mut record = protected(&[a.clone(), b.clone(), c.clone()]);
    let begin = Command::BeginLeaving {
        epoch: 1,
        copy: b.clone(),
    };
    let finish = |attempt, waiting_for, proof| Command::FinishLeaving {
        epoch: 1,
        attempt,
        waiting_for,
        barrier: proof,
    };
    let proof = barrier(&a, &c, 1, &[]);
    let waiting_for = BTreeSet::from([c.clone()]);
    assert_eq!(
        record.apply(finish(1, waiting_for.clone(), proof.clone())),
        Err(Refusal::WrongAttempt)
    );
    record.apply(begin.clone()).unwrap();
    assert!(record.contains(&b));
    assert_eq!(record.synchronous_standbys(&a), waiting_for);
    assert_eq!(
        record.apply(finish(
            1,
            BTreeSet::from([b.clone(), c.clone()]),
            proof.clone()
        )),
        Err(Refusal::WrongStandbySet)
    );
    assert_eq!(
        record.apply(finish(1, waiting_for.clone(), proof.clone())),
        Err(Refusal::WaitSetNotApplied)
    );
    let confirm = |attempt| Command::ConfirmWaitSet {
        epoch: 1,
        attempt,
        waiting_for: waiting_for.clone(),
    };
    record.apply(confirm(1)).unwrap();
    let mut incomplete = proof.clone();
    incomplete.standby.position.lsn -= 1;
    assert_eq!(
        record.apply(finish(1, waiting_for.clone(), incomplete)),
        Err(Refusal::Uncovered)
    );
    record
        .apply(Command::CancelLeaving {
            epoch: 1,
            attempt: 1,
        })
        .unwrap();
    assert!(record.synchronous_standbys(&a).contains(&b));
    record.apply(begin).unwrap();
    assert_eq!(
        record.apply(finish(1, waiting_for.clone(), proof.clone())),
        Err(Refusal::WrongAttempt)
    );
    assert_eq!(
        record.apply(finish(2, waiting_for.clone(), proof.clone())),
        Err(Refusal::WaitSetNotApplied)
    );
    record.apply(confirm(2)).unwrap();
    record.apply(finish(2, waiting_for, proof)).unwrap();
    assert!(!record.contains(&b));
}

#[test]
fn a_requested_copy_below_the_floor_cannot_be_promoted() {
    let [primary, lagging, ahead] = fixture();
    let mut record = protected(&[primary, lagging.clone(), ahead.clone()]);
    record.protected = true;
    record
        .apply(Command::Switch {
            epoch: 1,
            target: Some(lagging.member_id),
        })
        .unwrap();
    report(&mut record, &lagging, 9).unwrap();
    report(&mut record, &ahead, 10).unwrap();
    let select = |round, copy, lsn| Command::Select {
        epoch: 1,
        round,
        candidate: progress(copy, lsn, &[]),
    };
    assert_eq!(
        record.apply(select(1, &lagging, 9)),
        Err(Refusal::BelowFloor)
    );
    assert_eq!(
        record.apply(select(1, &ahead, 10)),
        Err(Refusal::InvalidCopy)
    );
    record
        .apply(Command::Switch {
            epoch: 1,
            target: Some(ahead.member_id),
        })
        .unwrap();
    assert_eq!(
        record.apply(select(1, &ahead, 10)),
        Err(Refusal::WrongRound)
    );
    assert_eq!(
        record.apply(select(2, &ahead, 10)),
        Err(Refusal::TooFewReports)
    );
    report(&mut record, &lagging, 9).unwrap();
    report(&mut record, &ahead, 10).unwrap();
    record.apply(select(2, &ahead, 10)).unwrap();
    assert_eq!(record.replication_source(), Some(&ahead));
}
