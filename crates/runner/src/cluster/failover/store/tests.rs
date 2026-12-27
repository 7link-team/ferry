use super::*;
use crate::cluster::failover::state::{Command, CopyId};
use openraft::{
    ErrorSubject, ErrorVerb, StorageError,
    testing::log::{StoreBuilder, Suite},
};

struct Builder;

impl StoreBuilder<Config, Store, Store, tempfile::TempDir> for Builder {
    async fn build(&self) -> Result<(tempfile::TempDir, Store, Store), StorageError<Config>> {
        let error = |error| {
            StorageError::<Config>::from_io_error(ErrorSubject::Store, ErrorVerb::Write, error)
        };
        let dir = tempfile::tempdir().map_err(error)?;
        let store =
            Store::open(dir.path(), "test", 1, false).map_err(|e| error(io::Error::other(e)))?;
        Ok((dir, store.clone(), store))
    }
}

#[tokio::test]
async fn complete_record_survives_interruption_before_the_durable_position_is_published() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path(), "test", 1, false).unwrap();
    let vote = VoteOf::<Config>::new(1, 1);
    let mut bytes = Vec::new();
    frame(
        &Event {
            number: 1,
            record: WriteRecord::Vote(vote.clone()),
        },
        &mut bytes,
    )
    .unwrap();
    let mut log = OpenOptions::new()
        .append(true)
        .open(dir.path().join(FILE))
        .unwrap();
    log.write_all(&bytes).unwrap();
    log.sync_all().unwrap();
    drop(log);
    let mut recovered = Store::open(dir.path(), "test", 1, true).unwrap();
    assert_eq!(recovered.read_vote().await.unwrap(), Some(vote));
    let anchor = fs::read(dir.path().join(ANCHOR)).unwrap();
    assert_eq!(
        take::<Anchor>(&mut anchor.as_slice())
            .unwrap()
            .unwrap()
            .number,
        1
    );
}

#[tokio::test]
async fn openraft_storage_suite() {
    Suite::test_all(Builder).await.unwrap();
}

fn id(index: u64) -> LogIdOf<Config> {
    LogIdOf::<Config>::new(
        openraft::impls::leader_id_adv::LeaderId {
            term: 1,
            node_id: 1,
        },
        index,
    )
}

#[test]
fn each_interrupted_record_recovers_to_the_previous_durable_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let store = Store::open(dir.path(), "test", 1, false).unwrap();
    let mut applied = Applied {
        last: Some(id(0)),
        ..Default::default()
    };
    applied
        .record
        .apply(Command::Mirror {
            primary: CopyId {
                member_id: 1,
                replica_id: "copy".into(),
            },
        })
        .unwrap();
    let meta = Meta {
        last_log_id: applied.last.clone(),
        last_membership: applied.membership.clone(),
    };
    for event in [
        WriteRecord::Vote(VoteOf::<Config>::new(1, 1)),
        WriteRecord::Append(vec![EntryOf::<Config> {
            log_id: id(0),
            payload: EntryPayload::Blank,
        }]),
        WriteRecord::Commit(Some(id(0))),
        WriteRecord::Apply(applied.clone()),
        WriteRecord::Snapshot(meta.clone(), applied.clone(), false),
        WriteRecord::Snapshot(meta, applied, true),
        WriteRecord::Truncate(Some(id(0))),
    ] {
        let prefix = fs::read(&path).unwrap();
        let mut encoded = Vec::new();
        let event = Event {
            number: store.lock().unwrap().number + 1,
            record: event,
        };
        frame(&event, &mut encoded).unwrap();
        for cut in [1, HEADER - 1, HEADER, encoded.len() / 2, encoded.len() - 1] {
            fs::write(&path, [&prefix[..], &encoded[..cut]].concat()).unwrap();
            Store::open(dir.path(), "test", 1, true).unwrap();
            assert_eq!(fs::read(&path).unwrap(), prefix);
        }
        store.lock().unwrap().append(event.record).unwrap();
        let recovered = Store::open(dir.path(), "test", 1, true).unwrap();
        assert_eq!(
            serde_json::to_vec(&recovered.lock().unwrap().data).unwrap(),
            serde_json::to_vec(&store.lock().unwrap().data).unwrap(),
        );
    }
}

#[tokio::test]
async fn checkpoint_replacement_preserves_either_generation_and_detects_damage() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path(), "test", 1, false).unwrap();
    store
        .append(
            [EntryOf::<Config> {
                log_id: id(0),
                payload: EntryPayload::Blank,
            }],
            IOFlushed::noop(),
        )
        .await
        .unwrap();
    store.save_vote(&VoteOf::<Config>::new(1, 1)).await.unwrap();
    let path = dir.path().join(FILE);
    let previous = fs::read(&path).unwrap();
    let mut records = previous.as_slice();
    take::<Identity>(&mut records).unwrap().unwrap();
    take::<Checkpoint>(&mut records).unwrap().unwrap();
    let base = previous.len() - records.len();
    take::<Event>(&mut records).unwrap().unwrap();
    let second = previous.len() - records.len();
    fs::write(&path, [&previous[..base], &previous[second..]].concat()).unwrap();
    assert!(Store::open(dir.path(), "test", 1, true).is_err());
    fs::write(&path, &previous[..second]).unwrap();
    assert!(Store::open(dir.path(), "test", 1, true).is_err());
    fs::write(&path, &previous).unwrap();
    // A partially written staging file is invisible until the atomic replacement.
    let staging = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    fs::write(staging.path(), &previous[..HEADER]).unwrap();
    let mut reopened = Store::open(dir.path(), "test", 1, true).unwrap();
    assert_eq!(
        reopened.get_log_state().await.unwrap().last_purged_log_id,
        None
    );
    store.purge(id(0)).await.unwrap();
    let mut reopened = Store::open(dir.path(), "test", 1, true).unwrap();
    assert_eq!(
        reopened.get_log_state().await.unwrap().last_purged_log_id,
        Some(id(0))
    );
    assert_eq!(
        reopened.read_vote().await.unwrap(),
        Some(VoteOf::<Config>::new(1, 1))
    );
    assert!(Store::open(dir.path(), "other", 1, true).is_err());
    assert!(Store::open(dir.path(), "test", 2, true).is_err());

    let intact = fs::read(&path).unwrap();
    for offset in [0, HEADER + 1, intact.len() - 1] {
        let mut broken = intact.clone();
        broken[offset] ^= 1;
        fs::write(&path, &broken).unwrap();
        assert!(Store::open(dir.path(), "test", 1, true).is_err());
        assert_eq!(fs::read(&path).unwrap(), broken);
    }
    fs::remove_file(&path).unwrap();
    let error = Store::open(dir.path(), "test", 1, true).err().unwrap();
    assert!(error.to_string().contains("丢失"));
    assert!(!path.exists());
}
