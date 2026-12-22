//! `tracker sync repair` (docs/sync-wire-protocol.md, "Relay restore and
//! repair"; AC-36).

#![allow(clippy::expect_used)]

mod support;

use std::{path::Path, sync::atomic::AtomicUsize};

use support::{
    BACKEND, Failing, InProcess, add_project, add_task, origin, phrase, random, secrets, store,
};
use tracker_crypto::RecoveryPhrase;
use tracker_server::Config;
use tracker_store::Store;
use tracker_sync::{
    Enroll, Origin, SyncEngine, SyncError, Transport, create_account, join_account, sync_once,
};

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

struct Device {
    home: tempfile::TempDir,
    store: Store,
}

impl Device {
    fn first(relay: &impl Transport, phrase: &RecoveryPhrase) -> Self {
        let home = tempfile::tempdir().expect("home");
        let mut store = store(home.path());
        add_project(&mut store, INBOX, "Inbox");
        add_task(&mut store, INBOX, "before the backup");
        let file = secrets(home.path());
        create_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("create");
        let mut device = Self { home, store };
        device.sync(relay).expect("first sync");
        device
    }

    fn join(relay: &impl Transport, phrase: &RecoveryPhrase) -> Self {
        let home = tempfile::tempdir().expect("home");
        let mut store = store(home.path());
        let file = secrets(home.path());
        join_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("join");
        let mut device = Self { home, store };
        device.sync(relay).expect("first sync");
        device
    }

    fn sync(&mut self, relay: &impl Transport) -> Result<tracker_sync::SyncOutcome, SyncError> {
        sync_once(
            &mut self.store,
            relay,
            &secrets(self.home.path()),
            &mut random(),
            NOW,
            None,
        )
    }

    fn repair(&mut self, relay: &impl Transport, origin: Option<Origin>) -> Result<(), SyncError> {
        let file = secrets(self.home.path());
        let mut engine = match origin {
            Some(origin) => SyncEngine::open_at(&mut self.store, relay, &file, origin)?,
            None => SyncEngine::open(&mut self.store, relay, &file)?,
        };
        engine.repair(None, &mut random(), NOW)
    }

    fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self
            .store
            .load_summary()
            .expect("view")
            .tasks
            .into_values()
            .map(|task| task.title)
            .collect();
        titles.sort();
        titles
    }
}

/// Closes the relay so its SQLite file is complete, then copies it.
fn copy_database(from: &Path, to: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut source = from.as_os_str().to_owned();
        source.push(suffix);
        let mut target = to.as_os_str().to_owned();
        target.push(suffix);
        let _ = std::fs::remove_file(&target);
        if Path::new(&source).exists() {
            std::fs::copy(&source, &target).expect("copy");
        }
    }
}

#[test]
fn after_a_restore_from_backup_sync_reports_it_and_repair_returns_every_op() {
    let dir = tempfile::tempdir().expect("relay dir");
    let (database, backup) = (
        dir.path().join("relay.sqlite3"),
        dir.path().join("backup.sqlite3"),
    );
    let phrase = phrase(1);
    let (mut first, mut second) = {
        let relay = InProcess::at(&database);
        let first = Device::first(&relay, &phrase);
        let second = Device::join(&relay, &phrase);
        (first, second)
    };
    copy_database(&database, &backup);
    {
        let relay = InProcess::at(&database);
        add_task(&mut first.store, INBOX, "after the backup");
        first.sync(&relay).expect("sync");
        second.sync(&relay).expect("sync");
    }
    copy_database(&backup, &database);
    let relay = InProcess::at(&database);

    let outcome = first.sync(&relay).expect("sync reports per stream");
    assert!(
        outcome
            .pull
            .faults
            .iter()
            .any(|(_, error)| matches!(error, SyncError::RelayBehind)),
        "{:?}",
        outcome.pull.faults
    );
    assert!(
        first
            .store
            .sync_status()
            .expect("status")
            .last_error
            .is_some_and(|error| error.contains("repair"))
    );

    first.repair(&relay, None).expect("repair");
    first
        .repair(&relay, None)
        .expect("repair again is harmless");
    first.sync(&relay).expect("sync after repair");
    second
        .repair(&relay, None)
        .expect("the other device repairs too");

    let fresh = Device::join(&relay, &phrase);
    let expected = vec![
        "after the backup".to_owned(),
        "before the backup".to_owned(),
    ];
    assert_eq!(fresh.titles(), expected, "the relay has every op again");
    assert_eq!(first.store.sync_status().expect("status").last_error, None);
}

/// The relay answers an unknown device as it answers a bad proof, so the
/// enrolled device infers the loss and names the repair (TRK-234).
#[test]
fn a_device_the_restored_relay_lost_is_told_to_run_repair() {
    let dir = tempfile::tempdir().expect("relay dir");
    let (database, backup) = (
        dir.path().join("relay.sqlite3"),
        dir.path().join("backup.sqlite3"),
    );
    let phrase = phrase(1);
    let _first = {
        let relay = InProcess::at(&database);
        Device::first(&relay, &phrase)
    };
    copy_database(&database, &backup);
    let mut second = {
        let relay = InProcess::at(&database);
        Device::join(&relay, &phrase)
    };
    copy_database(&backup, &database);
    let relay = InProcess::at(&database);

    let error = second.sync(&relay).expect_err("the relay lost this device");
    assert!(
        matches!(error, SyncError::SignInRefused { .. }),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("run tracker sync repair"), "{message}");
    assert!(message.contains("(relay request "), "{message}");
    let recorded = second.store.sync_status().expect("status").last_error;
    assert_eq!(recorded.as_deref(), Some(message.as_str()));

    second.repair(&relay, None).expect("repair");
    second.sync(&relay).expect("sync after repair");
}

#[test]
fn a_device_whose_account_the_relay_lost_is_told_to_run_repair() {
    let phrase = phrase(1);
    let mut first = {
        let relay = InProcess::new();
        Device::first(&relay, &phrase)
    };
    let relay = InProcess::new();

    let message = first
        .sync(&relay)
        .expect_err("the relay lost the account")
        .to_string();
    assert!(message.contains("run tracker sync repair"), "{message}");
    assert!(
        message.contains(support::ORIGIN),
        "names the origin this device signs for: {message}"
    );
}

/// Without an enrollment the client cannot tell a lost device from a bad
/// proof, so enrolling against a relay for another origin is not called a
/// loss.
#[test]
fn a_bad_proof_while_enrolling_is_not_called_data_loss() {
    let relay = InProcess::with_config(Config::new(
        "https://other.example".parse().expect("origin"),
    ));
    let phrase = phrase(1);
    for join in [false, true] {
        let home = tempfile::tempdir().expect("home");
        let mut store = store(home.path());
        let file = secrets(home.path());
        let result = if join {
            join_account(&mut store, &relay, &mut random(), enroll(&phrase, &file))
        } else {
            create_account(&mut store, &relay, &mut random(), enroll(&phrase, &file))
        };
        let error = result.expect_err("the proof names another origin");
        assert!(
            matches!(
                error,
                SyncError::Rejected {
                    code: tracker_proto::ErrorCode::InvalidProof,
                    ..
                }
            ),
            "join {join}: {error:?}"
        );
        assert!(
            !error.to_string().contains("repair"),
            "join {join}: {error}"
        );
    }
}

#[test]
fn repair_recreates_an_account_the_relay_lost_without_the_phrase() {
    let phrase = phrase(1);
    let mut first = {
        let relay = InProcess::new();
        Device::first(&relay, &phrase)
    };
    // A relay at the same origin that has lost everything.
    let relay = InProcess::new();

    first.repair(&relay, None).expect("repair");

    let fresh = Device::join(&relay, &phrase);
    assert_eq!(fresh.titles(), vec!["before the backup".to_owned()]);
}

#[test]
fn repair_with_another_relay_moves_the_store_there() {
    let phrase = phrase(1);
    let old = InProcess::new();
    let mut first = Device::first(&old, &phrase);
    let mut second = Device::join(&old, &phrase);
    let other: Origin = "https://other.example".parse().expect("origin");
    let new = InProcess::with_config(Config::new(other.clone()));

    first
        .repair(&new, Some(other.clone()))
        .expect("move the first device");
    second
        .repair(&new, Some(other.clone()))
        .expect("move the second device");
    assert_eq!(
        first
            .store
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .relay,
        other.as_str()
    );

    add_task(&mut first.store, INBOX, "on the new relay");
    first.sync(&new).expect("sync");
    second.sync(&new).expect("sync");
    assert!(second.titles().contains(&"on the new relay".to_owned()));
}

#[test]
fn an_interrupted_repair_can_be_run_again() {
    let phrase = phrase(1);
    let mut first = {
        let relay = InProcess::new();
        Device::first(&relay, &phrase)
    };
    let relay = InProcess::new();
    let flaky = Failing {
        inner: relay.clone(),
        path: "/v1/streams/",
        after_sending: true,
        failures: AtomicUsize::new(2),
    };

    assert!(first.repair(&flaky, None).is_err(), "interrupted");
    first.repair(&relay, None).expect("run again");

    let fresh = Device::join(&relay, &phrase);
    assert_eq!(fresh.titles(), vec!["before the backup".to_owned()]);
}
