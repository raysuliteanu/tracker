#![allow(clippy::expect_used)]

mod support;

use std::sync::atomic::AtomicUsize;

use support::{
    BACKEND, Failing, InProcess, ORIGIN, add_project, origin, phrase, random, secrets, store,
};
use tracker_crypto::{KeyEpoch, RecoveryPhrase};
use tracker_proto::from_json;
use tracker_server::Config;
use tracker_store::Store;
use tracker_sync::{Enroll, SyncEngine, SyncError, Transport, create_account};

const INBOX: [u8; 16] = [1; 16];
const WORK: [u8; 16] = [2; 16];

fn enrolled(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    add_project(&mut store, WORK, "Work");
    let file = secrets(home.path());
    create_account(
        &mut store,
        relay,
        &mut random(),
        Enroll {
            relay: origin(),
            phrase,
            invite_code: None,
            secrets: &file,
            backend: BACKEND,
        },
    )
    .expect("create");
    (home, store)
}

/// Syncs the keyring, then pushes.
fn push(
    home: &std::path::Path,
    store: &mut Store,
    relay: &impl Transport,
) -> Result<tracker_sync::PushReport, SyncError> {
    let mut engine = SyncEngine::open(store, relay, &secrets(home))?;
    engine.sync_keyring(&mut random())?;
    engine.push(&mut random())
}

fn stream_of(
    home: &std::path::Path,
    store: &mut Store,
    relay: &impl Transport,
    project: [u8; 16],
) -> [u8; 32] {
    let engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine
        .project_key(&project, KeyEpoch::FIRST)
        .expect("mapped")
        .0
}

fn account(store: &Store) -> [u8; 32] {
    store
        .enrollment()
        .expect("read")
        .expect("enrolled")
        .account_id
}

#[test]
fn every_outbox_op_is_uploaded_once_and_acknowledged() {
    let relay = InProcess::new();
    let (home, mut store) = enrolled(&relay, &phrase(1));

    let report = push(home.path(), &mut store, &relay).expect("push");

    assert_eq!(report.pushed, 2);
    assert!(store.outbox().expect("outbox").is_empty());
    for project in [INBOX, WORK] {
        let stream = stream_of(home.path(), &mut store, &relay, project);
        assert_eq!(relay.entries(account(&store), stream).len(), 1);
    }
}

#[test]
fn a_push_whose_response_is_lost_is_retried_without_duplicates() {
    let relay = Failing {
        inner: InProcess::new(),
        path: "/v1/streams/",
        after_sending: true,
        failures: AtomicUsize::new(0),
    };
    let (home, mut store) = enrolled(&relay, &phrase(1));
    let lost = {
        let mut engine =
            SyncEngine::open(&mut store, &relay, &secrets(home.path())).expect("engine");
        engine.sync_keyring(&mut random()).expect("keyring");
        // Drop the push's response, not the keyring pull before it.
        relay.failures.store(1, std::sync::atomic::Ordering::SeqCst);
        engine.push(&mut random())
    };
    assert!(matches!(lost, Err(SyncError::Offline(_))), "{lost:?}");
    let sealed: Vec<String> = store
        .outbox()
        .expect("outbox")
        .into_iter()
        .map(|entry| entry.envelope.expect("sealed before sending"))
        .collect();
    assert_eq!(sealed.len(), 2);

    push(home.path(), &mut store, &relay).expect("retry");

    assert!(store.outbox().expect("outbox").is_empty());
    let mut relayed = Vec::new();
    for project in [INBOX, WORK] {
        let stream = stream_of(home.path(), &mut store, &relay, project);
        let entries = relay.inner.entries(account(&store), stream);
        assert_eq!(entries.len(), 1, "no duplicate");
        relayed.push(entries[0].envelope.clone());
    }
    // The retry sent exactly the envelopes sealed before the first attempt.
    let mut sealed: Vec<tracker_proto::Envelope> = sealed
        .iter()
        .map(|json| from_json(json.as_bytes()).expect("envelope"))
        .collect();
    sealed.sort_by_key(|envelope| envelope.stream);
    relayed.sort_by_key(|envelope| envelope.stream);
    assert_eq!(relayed, sealed);
}

#[test]
fn ops_of_an_unmapped_project_wait_for_its_key() {
    let relay = InProcess::new();
    let (home, mut store) = enrolled(&relay, &phrase(1));
    {
        let mut engine =
            SyncEngine::open(&mut store, &relay, &secrets(home.path())).expect("engine");
        engine.sync_keyring(&mut random()).expect("keyring");
    }
    add_project(&mut store, [3; 16], "Later");

    let report = {
        let mut engine =
            SyncEngine::open(&mut store, &relay, &secrets(home.path())).expect("engine");
        engine.push(&mut random()).expect("push")
    };

    assert_eq!(report.pushed, 2);
    assert_eq!(
        store.outbox().expect("outbox").len(),
        1,
        "the new project's op waits"
    );
    push(home.path(), &mut store, &relay).expect("keyring, then push");
    assert!(store.outbox().expect("outbox").is_empty());
}

#[test]
fn an_op_over_the_relays_limit_stays_in_the_outbox() {
    let relay = InProcess::with_config(Config {
        // Keyring records fit; ops, which are larger, do not.
        max_ciphertext_bytes: 130,
        ..Config::new(ORIGIN.parse().expect("origin"))
    });
    let (home, mut store) = enrolled(&relay, &phrase(1));

    let report = push(home.path(), &mut store, &relay).expect("push");

    assert_eq!(report.pushed, 0);
    assert_eq!(report.too_large.len(), 2);
    assert_eq!(store.outbox().expect("outbox").len(), 2);
}
