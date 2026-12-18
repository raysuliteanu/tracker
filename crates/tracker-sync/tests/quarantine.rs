//! Remote ops more than 24 hours ahead are held until local time catches up
//! or the user accepts them (docs/sync-wire-protocol.md, §6.1).

#![allow(clippy::expect_used)]

mod support;

use support::{
    BACKEND, InProcess, add_project, add_task, origin, patch_task, phrase, random, secrets, store,
};
use tracker_core::TaskPatch;
use tracker_crypto::RecoveryPhrase;
use tracker_store::Store;
use tracker_sync::{Enroll, PullReport, SyncEngine, Transport, create_account, join_account};

const INBOX: [u8; 16] = [1; 16];
const DAY: u64 = 24 * 60 * 60 * 1000;
/// The second device's clock; the first device's edit is a year ahead of it.
const NOW: u64 = 1_800_000_000_000;
const FUTURE: u64 = NOW + 365 * DAY;

fn enroll<'a>(phrase: &'a RecoveryPhrase, file: &'a tracker_sync::FileSecretStore) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

fn sync(home: &std::path::Path, store: &mut Store, relay: &impl Transport, now: u64) -> PullReport {
    let mut engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine.sync_keyring(&mut random()).expect("keyring");
    engine.push(&mut random()).expect("push");
    let report = engine.pull(now).expect("pull");
    assert!(
        report.faults.is_empty() && report.rejected == 0,
        "{report:?}"
    );
    report
}

fn title(store: &Store) -> String {
    store
        .load_summary()
        .expect("view")
        .tasks
        .into_values()
        .next()
        .expect("task")
        .title
}

/// A second device that has pulled a task, then a retitle from the first
/// device whose clock is a year ahead.
fn scenario() -> (InProcess, (tempfile::TempDir, Store), PullReport) {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let first_home = tempfile::tempdir().expect("home");
    let mut first = store(first_home.path());
    add_project(&mut first, INBOX, "Inbox");
    add_task(&mut first, INBOX, "original");
    let file = secrets(first_home.path());
    create_account(&mut first, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
    sync(first_home.path(), &mut first, &relay, NOW);

    let second_home = tempfile::tempdir().expect("home");
    let mut second = store(second_home.path());
    let second_file = secrets(second_home.path());
    join_account(
        &mut second,
        &relay,
        &mut random(),
        enroll(&phrase, &second_file),
    )
    .expect("join");
    sync(second_home.path(), &mut second, &relay, NOW);

    patch_task(
        &mut first,
        FUTURE,
        TaskPatch {
            title: Some("from the future".to_owned()),
            ..TaskPatch::default()
        },
    );
    sync(first_home.path(), &mut first, &relay, FUTURE);
    let report = sync(second_home.path(), &mut second, &relay, NOW);
    (relay, (second_home, second), report)
}

#[test]
fn an_op_far_ahead_is_held_without_moving_the_clock() {
    let (relay, (home, mut second), report) = scenario();

    assert_eq!((report.applied, report.quarantined), (0, 1), "{report:?}");
    assert_eq!(title(&second), "original");
    assert_eq!(second.quarantined().expect("quarantine").len(), 1);
    let clock = second
        .begin_write()
        .expect("write")
        .last_hlc()
        .expect("clock")
        .expect("ops");
    assert!(
        clock.wall_ms() < NOW,
        "the held op does not advance the clock"
    );
    // Pulling again does not hold it twice: the cursor moved past it.
    let again = sync(home.path(), &mut second, &relay, NOW);
    assert_eq!(again.quarantined, 0);
    assert_eq!(second.quarantined().expect("quarantine").len(), 1);
}

#[test]
fn a_held_op_is_applied_once_local_time_catches_up() {
    let (relay, (home, mut second), _) = scenario();

    let report = sync(home.path(), &mut second, &relay, FUTURE - DAY / 2);

    assert_eq!(report.released, 1);
    assert_eq!(title(&second), "from the future");
    assert!(second.quarantined().expect("quarantine").is_empty());
    let clock = second
        .begin_write()
        .expect("write")
        .last_hlc()
        .expect("clock")
        .expect("ops");
    assert_eq!(
        clock.wall_ms(),
        FUTURE,
        "a release advances the clock as any op does"
    );
}

#[test]
fn an_accepted_op_applies_but_does_not_move_the_clock() {
    let (_relay, (_home, mut second), _) = scenario();

    assert_eq!(second.accept_quarantined().expect("accept"), 1);

    assert_eq!(title(&second), "from the future");
    assert!(second.quarantined().expect("quarantine").is_empty());
    let clock = second
        .begin_write()
        .expect("write")
        .last_hlc()
        .expect("clock")
        .expect("ops");
    assert!(
        clock.wall_ms() < NOW,
        "an accepted future op is ignored by the clock"
    );
}
