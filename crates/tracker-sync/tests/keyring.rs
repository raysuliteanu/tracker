#![allow(clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};

use support::{
    BACKEND, BeforeFirstPush, InProcess, Tampering, add_project, origin, phrase, random, secrets,
    store,
};
use tracker_core::{ProjectId, default_project};
use tracker_crypto::{KeyEpoch, RecoveryPhrase};
use tracker_store::Store;
use tracker_sync::{Enroll, SyncEngine, SyncError, Transport, create_account, join_account};

const INBOX: [u8; 16] = [1; 16];
const WORK: [u8; 16] = [2; 16];

fn enroll<'a>(
    phrase: &'a RecoveryPhrase,
    home: &'a std::path::Path,
    secrets: &'a tracker_sync::FileSecretStore,
) -> Enroll<'a> {
    let _ = home;
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets,
        backend: BACKEND,
    }
}

/// A first device with an Inbox and a work project, enrolled in a new account.
fn first_device(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    add_project(&mut store, WORK, "Work");
    let file = secrets(home.path());
    create_account(
        &mut store,
        relay,
        &mut random(),
        enroll(phrase, home.path(), &file),
    )
    .expect("create");
    (home, store)
}

fn joined_device(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    join_account(
        &mut store,
        relay,
        &mut random(),
        enroll(phrase, home.path(), &file),
    )
    .expect("join");
    (home, store)
}

fn sync_keyring(
    home: &std::path::Path,
    store: &mut Store,
    relay: &impl Transport,
) -> Result<(), SyncError> {
    let mut engine = SyncEngine::open(store, relay, &secrets(home))?;
    engine.sync_keyring(&mut random()).map(|_| ())
}

#[test]
fn the_first_sync_uploads_the_identity_and_project_keys_for_another_device() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (first_home, mut first) = first_device(&relay, &phrase);
    let (account, _) = first.local_identity().expect("read").expect("identity");
    sync_keyring(first_home.path(), &mut first, &relay).expect("first sync");

    let (second_home, mut second) = joined_device(&relay, &phrase);
    sync_keyring(second_home.path(), &mut second, &relay).expect("second sync");

    let first_engine =
        SyncEngine::open(&mut first, &relay, &secrets(first_home.path())).expect("engine");
    let second_engine =
        SyncEngine::open(&mut second, &relay, &secrets(second_home.path())).expect("engine");
    assert_eq!(
        second_engine.keyring_identity(),
        Some((*account.as_bytes(), INBOX))
    );
    for project in [INBOX, WORK] {
        let ours = first_engine
            .project_key(&project, KeyEpoch::FIRST)
            .expect("mapped");
        let theirs = second_engine
            .project_key(&project, KeyEpoch::FIRST)
            .expect("mapped");
        assert_eq!(ours.0, theirs.0, "same stream");
        assert_eq!(ours.1.expose(), theirs.1.expose(), "same key");
    }
}

#[test]
fn proposals_are_confirmed_and_a_second_sync_uploads_nothing() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut store) = first_device(&relay, &phrase);
    sync_keyring(home.path(), &mut store, &relay).expect("sync");

    let entries = store.keyring_entries().expect("entries");
    assert_eq!(entries.len(), 3, "an identity and two project keys");
    assert!(
        entries.iter().all(|entry| entry.seq.is_some()),
        "all confirmed"
    );
    sync_keyring(home.path(), &mut store, &relay).expect("again");
    assert_eq!(store.keyring_entries().expect("entries"), entries);
}

#[test]
fn two_devices_proposing_one_project_end_with_one_key() {
    let relay = Arc::new(InProcess::new());
    let phrase = phrase(1);
    let (first_home, first) = first_device(relay.as_ref(), &phrase);
    let (second_home, mut second) = joined_device(relay.as_ref(), &phrase);
    // The second device also has the work project, as after a move.
    add_project(&mut second, WORK, "Work");
    let first = Arc::new(Mutex::new(first));

    let racing = BeforeFirstPush {
        inner: Arc::clone(&relay),
        hook: Mutex::new(Some(Box::new({
            let (relay, first, home) = (
                Arc::clone(&relay),
                Arc::clone(&first),
                first_home.path().to_owned(),
            );
            move || {
                let mut store = first.lock().expect("store");
                sync_keyring(&home, &mut store, relay.as_ref())
                    .expect("first device wins the race");
            }
        }))),
    };
    sync_keyring(second_home.path(), &mut second, &racing).expect("second device recovers");

    let mut first = first.lock().expect("store");
    let first_engine =
        SyncEngine::open(&mut first, relay.as_ref(), &secrets(first_home.path())).expect("engine");
    let second_engine = SyncEngine::open(&mut second, relay.as_ref(), &secrets(second_home.path()))
        .expect("engine");
    let ours = first_engine
        .project_key(&WORK, KeyEpoch::FIRST)
        .expect("mapped");
    let theirs = second_engine
        .project_key(&WORK, KeyEpoch::FIRST)
        .expect("mapped");
    assert_eq!((ours.0, ours.1.expose()), (theirs.0, theirs.1.expose()));
    assert_eq!(
        second_engine.latest_epoch(&WORK),
        Some(KeyEpoch::FIRST),
        "one record for the project"
    );
}

#[test]
fn a_record_changed_in_transit_stops_sync_without_moving_the_cursor() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (first_home, mut first) = first_device(&relay, &phrase);
    sync_keyring(first_home.path(), &mut first, &relay).expect("first sync");
    let (second_home, mut second) = joined_device(&relay, &phrase);

    let tampered = Tampering {
        inner: relay.clone(),
    };
    let result = sync_keyring(second_home.path(), &mut second, &tampered);

    assert!(
        matches!(result, Err(SyncError::RelayFault(_))),
        "{result:?}"
    );
    assert_eq!(second.stream_cursors().expect("cursors"), vec![]);
}

#[test]
fn a_joining_device_without_an_inbox_proposes_no_identity() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first_device(&relay, &phrase);
    let (home, mut store) = joined_device(&relay, &phrase);

    sync_keyring(home.path(), &mut store, &relay).expect("sync");

    assert!(store.keyring_entries().expect("entries").is_empty());
    let view = store.load_summary().expect("view");
    assert_eq!(
        default_project(&view),
        None::<ProjectId>,
        "no Inbox before adoption"
    );
}
