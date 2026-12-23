//! What the store keeps for sync: the enrollment and each stream's cursor.

#![allow(clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;

use tracker_store::{
    Enrollment, EnrollmentState, Error, KeyringEntry, Store, StreamCursor, StreamKind,
};

fn enrollment(account: u8) -> Enrollment {
    Enrollment {
        relay: "https://relay.example".to_owned(),
        account_id: [account; 32],
        account_key: [2; 32],
        keyring_stream: [3; 32],
        device_key: [4; 32],
        certificate: [5; 64],
        secret_backend: "file".to_owned(),
        state: EnrollmentState::Registering,
    }
}

fn store() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    (home, store)
}

#[test]
fn the_database_is_readable_only_by_its_owner() {
    let (home, _store) = store();

    let mode = std::fs::metadata(home.path().join("tracker.sqlite3"))
        .expect("database")
        .permissions()
        .mode();

    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn an_enrollment_is_recorded_before_registration_and_then_confirmed() {
    let (_home, store) = store();
    assert_eq!(store.enrollment().expect("read"), None);

    store.begin_enrollment(&enrollment(1)).expect("intent");
    assert_eq!(store.enrollment().expect("read"), Some(enrollment(1)));
    store
        .set_enrollment_state(EnrollmentState::Enrolled)
        .expect("confirm");

    let stored = store.enrollment().expect("read").expect("enrollment");
    assert_eq!(stored.state, EnrollmentState::Enrolled);
}

#[test]
fn an_interrupted_enrollment_resumes_but_another_is_refused() {
    let (_home, store) = store();
    store.begin_enrollment(&enrollment(1)).expect("intent");

    store
        .begin_enrollment(&enrollment(1))
        .expect("the same intent resumes");
    assert!(matches!(
        store.begin_enrollment(&enrollment(9)),
        Err(Error::EnrollmentConflict)
    ));
    assert_eq!(store.enrollment().expect("read"), Some(enrollment(1)));
}

#[test]
fn stream_cursors_start_at_zero_and_persist() {
    let (home, store) = store();
    let stream = [7; 32];
    assert_eq!(store.stream_cursor(&stream).expect("read"), None);

    let cursor = StreamCursor {
        stream,
        kind: StreamKind::Project,
        seq: 12,
        op: Some([8; 32]),
    };
    store.set_stream_cursor(&cursor).expect("write");
    drop(store);
    let reopened = Store::open(home.path().join("tracker.sqlite3")).expect("reopen");

    assert_eq!(
        reopened.stream_cursor(&stream).expect("read"),
        Some(cursor.clone())
    );
    assert_eq!(reopened.stream_cursors().expect("read"), vec![cursor]);
}

#[test]
fn a_keyring_proposal_is_kept_until_a_pull_confirms_it() {
    let (_home, store) = store();
    store
        .propose_keyring_entry(&[1; 32], "proposal")
        .expect("propose");
    store
        .propose_keyring_entry(&[2; 32], "dropped")
        .expect("propose");
    store.drop_keyring_proposal(&[2; 32]).expect("drop");

    let cursor = StreamCursor {
        stream: [3; 32],
        kind: StreamKind::Keyring,
        seq: 2,
        op: Some([1; 32]),
    };
    let confirmed = [
        KeyringEntry {
            record_id: [9; 32],
            seq: Some(1),
            envelope: "other device".to_owned(),
        },
        KeyringEntry {
            record_id: [1; 32],
            seq: Some(2),
            envelope: "as relayed".to_owned(),
        },
    ];
    store
        .commit_keyring_page(&confirmed, &cursor)
        .expect("commit");

    assert_eq!(store.keyring_entries().expect("read"), confirmed.to_vec());
    assert_eq!(store.stream_cursor(&[3; 32]).expect("read"), Some(cursor));
    store
        .drop_keyring_proposal(&[1; 32])
        .expect("drop is only for proposals");
    assert_eq!(store.keyring_entries().expect("read").len(), 2);
}

#[test]
fn the_outbox_keeps_sealed_envelopes_until_acknowledged() {
    use tracker_core::{
        AccountId, ActorId, DeviceId, Hlc, OpId, OpMeta, ProjectId, View, add_project,
    };

    let (_home, mut store) = store();
    let device = DeviceId::from_bytes([1; 16]);
    let ops: Vec<_> = (1..=3u8)
        .map(|n| {
            add_project(
                &View::default(),
                ProjectId::from_bytes([n; 16]),
                format!("p{n}"),
                AccountId::from_bytes([2; 16]),
                OpMeta {
                    id: OpId::from_bytes([n; 16]),
                    device,
                    actor: ActorId::from_bytes([2; 16]),
                    hlc: Hlc::new(u64::from(n), 0, device),
                },
            )
            .expect("op")
        })
        .collect();
    for op in &ops {
        store.commit_local(op, 1).expect("commit");
    }

    store
        .set_outbox_envelope(ops[0].id, "sealed")
        .expect("seal");
    store.acknowledge(&[ops[1].id]).expect("ack");
    store.mark_outbox_conflict(ops[2].id).expect("conflict");

    let outbox = store.outbox().expect("outbox");
    assert_eq!(outbox.len(), 1);
    assert_eq!(
        (outbox[0].op.id, outbox[0].envelope.as_deref()),
        (ops[0].id, Some("sealed"))
    );
}

#[test]
fn peeking_at_sync_status_never_migrates_or_creates_a_store() {
    let home = tempfile::tempdir().expect("home");
    let missing = home.path().join("missing.sqlite3");
    assert!(Store::peek(&missing).expect("peek").is_none());
    assert!(!missing.exists(), "nothing is created");

    // A store from an older version keeps its schema.
    let old = home.path().join("old.sqlite3");
    let connection = rusqlite::Connection::open(&old).expect("open");
    connection
        .pragma_update(None, "user_version", 12)
        .expect("version");
    drop(connection);
    assert!(Store::peek(&old).expect("peek").is_none());
    let connection = rusqlite::Connection::open(&old).expect("open");
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("version");
    assert_eq!(version, 12, "peeking did not migrate");

    // A current store can be read.
    let (_home, store) = store();
    assert!(Store::peek(store.path()).expect("peek").is_some());
}

#[test]
fn a_wait_is_a_success_with_what_it_waits_for_not_an_error() {
    let (_home, store) = store();

    store
        .record_sync_wait(7, "YT waits for the new key")
        .expect("wait");

    let status = store.sync_status().expect("status");
    assert_eq!(status.last_success, Some(7));
    assert_eq!(status.last_error, None);
    assert_eq!(status.waiting.as_deref(), Some("YT waits for the new key"));
    store
        .record_sync_failure("relay error: 503")
        .expect("failure");
    let status = store.sync_status().expect("status");
    assert_eq!(status.last_error.as_deref(), Some("relay error: 503"));
    assert_eq!(status.waiting, None);
    store.record_sync_success(8).expect("success");
    assert_eq!(store.sync_status().expect("status").waiting, None);
}
