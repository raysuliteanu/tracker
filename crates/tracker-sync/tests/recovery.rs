//! M2-G.3 recovery scenarios. Restoring a relay from an old backup and
//! repairing it is in `repair.rs` (AC-36).

#![allow(clippy::expect_used)]

mod support;

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_crypto::RecoveryPhrase;
use tracker_sync::{Enroll, SyncError, create_account, join_account, sync_once};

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

#[test]
fn a_wiped_device_recovers_everything_from_the_phrase() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (person, tasks) = {
        let home = tempfile::tempdir().expect("home");
        let mut store = store(home.path());
        add_project(&mut store, INBOX, "Inbox");
        for n in 0..5 {
            add_task(&mut store, INBOX, &format!("task {n}"));
        }
        let file = secrets(home.path());
        create_account(&mut store, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
        sync_once(&mut store, &relay, &file, &mut random(), NOW, None).expect("sync");
        let person = store.local_identity().expect("read").expect("identity").0;
        (person, store.load_summary().expect("view").tasks)
        // The device, its store and its keys are gone.
    };

    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    join_account(&mut store, &relay, &mut random(), enroll(&phrase, &file)).expect("re-enroll");
    sync_once(&mut store, &relay, &file, &mut random(), NOW, None).expect("sync");

    assert_eq!(store.load_summary().expect("view").tasks, tasks);
    assert_eq!(
        store.local_identity().expect("read").expect("identity").0,
        person,
        "the same person"
    );
}

#[test]
fn without_the_phrase_and_any_device_the_data_cannot_be_recovered() {
    let relay = InProcess::new();
    {
        let home = tempfile::tempdir().expect("home");
        let mut store = store(home.path());
        add_project(&mut store, INBOX, "Inbox");
        add_task(&mut store, INBOX, "lost with the phrase");
        let file = secrets(home.path());
        create_account(&mut store, &relay, &mut random(), enroll(&phrase(1), &file))
            .expect("create");
        sync_once(&mut store, &relay, &file, &mut random(), NOW, None).expect("sync");
    }

    // Any other phrase names another account, which does not exist.
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    let result = join_account(&mut store, &relay, &mut random(), enroll(&phrase(2), &file));

    assert!(
        matches!(result, Err(SyncError::Rejected { status: 404, .. })),
        "{result:?}"
    );
    assert!(store.load_summary().expect("view").tasks.is_empty());
}
