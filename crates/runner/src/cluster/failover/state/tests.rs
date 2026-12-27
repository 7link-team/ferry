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
