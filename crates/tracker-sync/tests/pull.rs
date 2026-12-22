#![allow(clippy::expect_used)]

mod support;

use std::sync::atomic::AtomicUsize;

use support::{
    BACKEND, Failing, InProcess, Tampering, add_project, add_task, origin, phrase, random, secrets,
    store,
};
use tracker_core::fold;
use tracker_crypto::RecoveryPhrase;
use tracker_store::Store;
use tracker_sync::{Enroll, SyncEngine, SyncError, Transport, create_account, join_account};

const INBOX: [u8; 16] = [1; 16];
const WORK: [u8; 16] = [2; 16];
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

/// A first device with two projects and some tasks, fully pushed.
fn first_device(
    relay: &impl Transport,
    phrase: &RecoveryPhrase,
    tasks: usize,
) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    add_project(&mut store, WORK, "Work");
    for n in 0..tasks {
        add_task(
            &mut store,
            if n % 2 == 0 { INBOX } else { WORK },
            &format!("task {n}"),
        );
    }
    let file = secrets(home.path());
    create_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("create");
    sync(home.path(), &mut store, relay).expect("first sync");
    assert!(store.outbox().expect("outbox").is_empty());
    (home, store)
}

fn joined_device(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("join");
    (home, store)
}

fn sync(
    home: &std::path::Path,
    store: &mut Store,
    relay: &impl Transport,
) -> Result<usize, SyncError> {
    let mut engine = SyncEngine::open(store, relay, &secrets(home))?;
    engine.sync_keyring(&mut random())?;
    engine.push(&mut random())?;
    let report = engine.pull(NOW)?;
    assert!(report.faults.is_empty(), "{:?}", report.faults);
    Ok(report.applied)
}

#[test]
fn a_new_device_receives_and_decrypts_all_history() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, first) = first_device(&relay, &phrase, 6);
    let (home, mut second) = joined_device(&relay, &phrase);

    let pulled = sync(home.path(), &mut second, &relay).expect("pull");

    assert_eq!(pulled, 8, "two projects and six tasks");
    let ours = first.load_summary().expect("view");
    let theirs = second.load_summary().expect("view");
    assert_eq!(theirs.projects, ours.projects);
    assert_eq!(theirs.tasks, ours.tasks);
    // The incremental view equals a rebuild from the log.
    assert_eq!(
        second.load_view().expect("view"),
        fold(&second.all_ops().expect("ops")).expect("fold")
    );
}

#[test]
fn every_op_pulled_from_a_personal_stream_has_the_account_and_device_as_signer() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, first) = first_device(&relay, &phrase, 2);
    let enrollment = first.enrollment().expect("read").expect("enrolled");
    let (_, first_device) = first.local_identity().expect("read").expect("identity");
    let (home, mut second) = joined_device(&relay, &phrase);

    sync(home.path(), &mut second, &relay).expect("pull");

    let ops = second.all_ops().expect("ops");
    assert_eq!(ops.len(), 4);
    for op in ops {
        assert_eq!(
            second.op_signer(op.id).expect("signer"),
            Some(tracker_store::Signer {
                account: tracker_core::SyncAccountId::from_bytes(enrollment.account_id),
                device: first_device,
            })
        );
        assert_eq!(second.kept_envelope(op.id).expect("kept"), None);
    }
}

#[test]
fn a_device_pulling_its_own_ops_changes_nothing() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = first_device(&relay, &phrase, 2);
    let before = first.load_view().expect("view");
    let ops = first.all_ops().expect("ops").len();

    let pulled = sync(home.path(), &mut first, &relay).expect("again");

    assert_eq!(pulled, 0);
    assert_eq!(first.all_ops().expect("ops").len(), ops);
    assert_eq!(first.load_view().expect("view"), before);
}

#[test]
fn a_lost_pull_response_loses_nothing_and_duplicates_nothing() {
    let phrase = phrase(1);
    let relay = Failing {
        inner: InProcess::new(),
        path: "/v1/streams/",
        after_sending: true,
        failures: AtomicUsize::new(0),
    };
    let (_first_home, _first) = first_device(&relay, &phrase, 4);
    let (home, mut second) = joined_device(&relay, &phrase);
    {
        let mut engine =
            SyncEngine::open(&mut second, &relay, &secrets(home.path())).expect("engine");
        engine.sync_keyring(&mut random()).expect("keyring");
        relay.failures.store(1, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(engine.pull(NOW), Err(SyncError::Offline(_))));
    }

    sync(home.path(), &mut second, &relay).expect("retry");

    assert_eq!(second.all_ops().expect("ops").len(), 6);
    assert_eq!(second.load_summary().expect("view").tasks.len(), 4);
}

#[test]
fn a_failed_commit_stores_none_of_the_page() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first_device(&relay, &phrase, 4);
    let (home, mut second) = joined_device(&relay, &phrase);
    second
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_cursor BEFORE INSERT ON sync_streams WHEN NEW.kind = 'project'
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .expect("trigger");

    assert!(sync(home.path(), &mut second, &relay).is_err());
    assert_eq!(
        second.all_ops().expect("ops").len(),
        0,
        "no op without its cursor"
    );

    second
        .connection()
        .execute_batch("DROP TRIGGER fail_cursor")
        .expect("drop");
    sync(home.path(), &mut second, &relay).expect("retry");
    assert_eq!(second.all_ops().expect("ops").len(), 6);
}

#[test]
fn a_long_history_arrives_in_pages() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, first) = first_device(&relay, &phrase, 600);
    let (home, mut second) = joined_device(&relay, &phrase);

    let pulled = sync(home.path(), &mut second, &relay).expect("pull");

    assert_eq!(pulled, 602);
    assert_eq!(
        second.load_summary().expect("view").tasks,
        first.load_summary().expect("view").tasks
    );
}

#[test]
fn a_record_changed_in_transit_stops_its_stream() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first_device(&relay, &phrase, 2);
    let (home, mut second) = joined_device(&relay, &phrase);
    {
        let mut engine =
            SyncEngine::open(&mut second, &relay, &secrets(home.path())).expect("engine");
        engine.sync_keyring(&mut random()).expect("keyring");
    }

    let tampered = Tampering {
        inner: relay.clone(),
    };
    let result = {
        let mut engine =
            SyncEngine::open(&mut second, &tampered, &secrets(home.path())).expect("engine");
        engine.pull(NOW)
    };

    let report = result.expect("a fault stops only its stream");
    assert_eq!(report.faults.len(), 2, "both project streams stop");
    assert!(
        report
            .faults
            .iter()
            .all(|(_, error)| matches!(error, SyncError::RelayFault(_)))
    );
    assert_eq!(second.all_ops().expect("ops").len(), 0);
}

/// AC-26: history from before sync, including an imported log, reaches a
/// second device.
#[test]
fn history_from_before_sync_reaches_a_second_device() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    // A store with M0 data that came from a log import, so it has no outbox rows.
    let source_home = tempfile::tempdir().expect("home");
    let mut source = store(source_home.path());
    add_project(&mut source, INBOX, "Inbox");
    add_task(&mut source, INBOX, "from before sync");
    let home = tempfile::tempdir().expect("home");
    let mut first = store(home.path());
    first
        .import_log(&source.all_stored_ops().expect("ops"))
        .expect("import");
    assert!(first.outbox().expect("outbox").is_empty());
    let file = secrets(home.path());
    create_account(&mut first, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
    sync(home.path(), &mut first, &relay).expect("first sync");

    // An import after enrolling is uploaded too.
    add_task(&mut source, INBOX, "imported later");
    let known = first.all_ops().expect("ops");
    let new: Vec<_> = source
        .all_stored_ops()
        .expect("ops")
        .into_iter()
        .filter(|stored| !known.contains(&stored.op))
        .collect();
    first.import_log(&new).expect("import again");
    sync(home.path(), &mut first, &relay).expect("sync the import");

    let (second_home, mut second) = joined_device(&relay, &phrase);
    sync(second_home.path(), &mut second, &relay).expect("pull");
    assert_eq!(
        second.load_summary().expect("view").tasks,
        first.load_summary().expect("view").tasks
    );
    assert_eq!(second.load_summary().expect("view").tasks.len(), 2);
}
