//! Records that are authentic but cannot be applied are stored and reported,
//! and the stream goes on (docs/sync-encryption.md, "Records that cannot be
//! applied").

#![allow(clippy::expect_used)]

mod support;

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId, TaskSet, encode_body};
use tracker_crypto::RecoveryPhrase;
use tracker_store::Store;
use tracker_sync::{Enroll, PullReport, SyncEngine, Transport, create_account, join_account};

const INBOX: [u8; 16] = [1; 16];
const NOW: u64 = 1_800_000_000_000;

fn enroll<'a>(phrase: &'a RecoveryPhrase, file: &'a tracker_sync::FileSecretStore) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

fn sync(home: &std::path::Path, store: &mut Store, relay: &impl Transport) -> PullReport {
    let mut engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine.sync_keyring(&mut random()).expect("keyring");
    engine.push(&mut random()).expect("push");
    engine.pull(NOW).expect("pull")
}

fn joined(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("join");
    (home, store)
}

/// An op of a supported kind whose body does not decode. The local fold skips
/// it, so it can reach a log and the relay.
fn invalid_body_op(store: &Store, id: u8) -> Op {
    let (_, device) = store.local_identity().expect("read").expect("identity");
    Op {
        id: OpId::from_bytes([id; 16]),
        device,
        actor: ActorId::from_bytes([3; 16]),
        hlc: Hlc::new(1_700_000_000_500, 0, device),
        project: ProjectId::from_bytes(INBOX),
        kind: OpKind::TaskSet,
        kind_ver: 1,
        body: vec![0xff, 0x00],
    }
}

#[test]
fn an_invalid_record_is_rejected_and_the_stream_goes_on() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let home = tempfile::tempdir().expect("home");
    let mut first = store(home.path());
    add_project(&mut first, INBOX, "Inbox");
    add_task(&mut first, INBOX, "before");
    let bad = invalid_body_op(&first, 0xbb);
    first.commit_local(&bad, 1).expect("the local log keeps it");
    add_task(&mut first, INBOX, "after");
    let file = secrets(home.path());
    create_account(&mut first, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
    sync(home.path(), &mut first, &relay);

    // A device that joins later, as in a recovery, gets past it too.
    for _ in 0..2 {
        let (second_home, mut second) = joined(&relay, &phrase);
        let report = sync(second_home.path(), &mut second, &relay);

        assert_eq!((report.applied, report.rejected), (3, 1), "{report:?}");
        let titles: Vec<_> = second
            .load_summary()
            .expect("view")
            .tasks
            .into_values()
            .map(|task| task.title)
            .collect();
        assert_eq!(titles.len(), 2, "{titles:?}");
        let rejected = second.rejected_records().expect("rejected");
        assert_eq!(rejected.len(), 1);
        assert!(
            rejected[0].reason.contains("body"),
            "{}",
            rejected[0].reason
        );
        // Pulling again does not reject it again: the cursor moved past it.
        assert_eq!(sync(second_home.path(), &mut second, &relay).rejected, 0);
    }
}

#[test]
fn a_different_op_with_a_local_ops_id_is_a_conflict() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let home = tempfile::tempdir().expect("home");
    let mut first = store(home.path());
    add_project(&mut first, INBOX, "Inbox");
    add_task(&mut first, INBOX, "task");
    let file = secrets(home.path());
    create_account(&mut first, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
    sync(home.path(), &mut first, &relay);

    let (second_home, mut second) = joined(&relay, &phrase);
    sync(second_home.path(), &mut second, &relay);
    let task = *second
        .load_summary()
        .expect("view")
        .tasks
        .keys()
        .next()
        .expect("task");
    // Both devices hold an op with one ID, but different contents.
    let rename = |title: &str, device: DeviceId| {
        let mut body = TaskSet::new(task);
        body.title = Some(title.to_owned());
        Op {
            id: OpId::from_bytes([0xcc; 16]),
            device,
            actor: ActorId::from_bytes([3; 16]),
            hlc: Hlc::new(1_700_000_001_000, 0, device),
            project: ProjectId::from_bytes(INBOX),
            kind: OpKind::TaskSet,
            kind_ver: 1,
            body: encode_body(&body).expect("body"),
        }
    };
    let (_, first_device) = first.local_identity().expect("read").expect("identity");
    let (_, second_device) = second.local_identity().expect("read").expect("identity");
    first
        .commit_local(&rename("first", first_device), 2)
        .expect("commit");
    sync(home.path(), &mut first, &relay);
    second
        .commit_local(&rename("second", second_device), 2)
        .expect("commit");

    let report = sync(second_home.path(), &mut second, &relay);

    assert_eq!(report.conflicts, vec![OpId::from_bytes([0xcc; 16])]);
    assert_eq!(second.rejected_records().expect("rejected").len(), 1);
    assert!(
        second.outbox().expect("outbox").is_empty(),
        "the local op is no longer retried"
    );
    let title = &second.load_summary().expect("view").tasks[&task].title;
    assert_eq!(title, "second", "the local op stays");
}
