//! The signing device and digest of each envelope a device commits or pushes,
//! and the one-time read of the streams that an earlier version pulled.

#![allow(clippy::expect_used)]

use tracker_core::DeviceId;
use tracker_store::{DigestRead, EnvelopeSigner, Store, StreamCursor, StreamKind};

const LAPTOP: DeviceId = DeviceId::from_bytes([1; 16]);
const PHONE: DeviceId = DeviceId::from_bytes([2; 16]);
const KEYRING: [u8; 32] = [50; 32];
const WORK: [u8; 32] = [60; 32];
const HOME: [u8; 32] = [61; 32];

fn path(home: &tempfile::TempDir) -> std::path::PathBuf {
    home.path().join("tracker.sqlite3")
}

fn signer(device: DeviceId, digest: u8) -> EnvelopeSigner {
    EnvelopeSigner {
        device,
        digest: [digest; 32],
    }
}

fn cursor(stream: [u8; 32], kind: StreamKind, seq: u64) -> StreamCursor {
    StreamCursor {
        stream,
        kind,
        seq,
        op: (seq > 0).then_some([seq as u8; 32]),
    }
}

#[test]
fn digests_read_back_in_ascending_order_with_no_repeats() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(path(&home)).expect("store");
    store
        .record_envelope_signers(&WORK, &[signer(LAPTOP, 9), signer(PHONE, 4)])
        .expect("record");
    // The same envelope, seen again as when a pushed one is pulled.
    store
        .record_envelope_signers(&WORK, &[signer(LAPTOP, 3), signer(LAPTOP, 9)])
        .expect("record again");
    store
        .record_envelope_signers(&HOME, &[signer(LAPTOP, 5), signer(LAPTOP, 1)])
        .expect("record");

    assert_eq!(
        store.signed_digests(&WORK, LAPTOP).expect("read"),
        vec![[3; 32], [9; 32]]
    );
    assert_eq!(
        store.signed_digests(&WORK, PHONE).expect("read"),
        vec![[4; 32]]
    );
    assert_eq!(
        store
            .signed_digests_in(&[WORK, HOME, WORK], LAPTOP)
            .expect("read"),
        vec![[1; 32], [3; 32], [5; 32], [9; 32]]
    );
    assert!(
        store
            .signed_digests_in(&[KEYRING], LAPTOP)
            .expect("read")
            .is_empty()
    );
}

#[test]
fn a_new_store_has_nothing_to_read_again() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(path(&home)).expect("store");
    store
        .set_stream_cursor(&cursor(WORK, StreamKind::Project, 4))
        .expect("cursor");

    assert!(store.digest_reads().expect("reads").is_empty());
    assert!(store.envelope_signers_complete(&[WORK]).expect("complete"));
}

/// A store as version 24 left it, with a keyring and a project pulled, and a
/// project stream that it knows of but never pulled.
fn upgraded() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(path(&home)).expect("store");
    store
        .set_stream_cursor(&cursor(KEYRING, StreamKind::Keyring, 3))
        .expect("cursor");
    store
        .set_stream_cursor(&cursor(WORK, StreamKind::Project, 700))
        .expect("cursor");
    store
        .set_stream_cursor(&cursor(HOME, StreamKind::Project, 0))
        .expect("cursor");
    store
        .connection()
        .execute_batch(
            "DROP TABLE sync_envelope_digests;
             DROP TABLE sync_envelope_digest_reads;
             DROP TABLE sync_own_envelopes;
             ALTER TABLE tasks DROP COLUMN creator;
             PRAGMA user_version = 24;",
        )
        .expect("store should look like version 24");
    drop(store);
    let store = Store::open(path(&home)).expect("upgrade");
    (home, store)
}

#[test]
fn an_upgraded_store_reads_each_pulled_stream_once_up_to_its_cursor() {
    let (_home, store) = upgraded();

    assert_eq!(
        store.digest_reads().expect("reads"),
        vec![
            DigestRead {
                stream: KEYRING,
                until: 3,
                seq: 0,
                op: None
            },
            DigestRead {
                stream: WORK,
                until: 700,
                seq: 0,
                op: None
            },
        ]
    );
    assert!(!store.envelope_signers_complete(&[KEYRING]).expect("read"));
    assert!(
        !store
            .envelope_signers_complete(&[HOME, WORK])
            .expect("read")
    );
    assert!(store.envelope_signers_complete(&[HOME]).expect("read"));
}

#[test]
fn a_read_resumes_where_it_stopped_and_is_forgotten_when_done() {
    let (home, store) = upgraded();
    store
        .record_digest_read_page(&WORK, &[signer(LAPTOP, 7)], &[], 256, &[1; 32])
        .expect("page");
    drop(store);

    // Interrupted here: reopening finds the read where it stopped.
    let store = Store::open(path(&home)).expect("reopen");
    let work = store
        .digest_reads()
        .expect("reads")
        .into_iter()
        .find(|read| read.stream == WORK)
        .expect("still reading");
    assert_eq!((work.seq, work.op), (256, Some([1; 32])));
    assert!(!store.envelope_signers_complete(&[WORK]).expect("read"));

    // A page read again before the one recorded does not move it back.
    store
        .record_digest_read_page(&WORK, &[signer(LAPTOP, 7)], &[], 128, &[2; 32])
        .expect("page");
    store
        .record_digest_read_page(&WORK, &[signer(PHONE, 8)], &[], 512, &[3; 32])
        .expect("page");
    let work = store
        .digest_reads()
        .expect("reads")
        .into_iter()
        .find(|read| read.stream == WORK)
        .expect("still reading");
    assert_eq!((work.seq, work.op), (512, Some([3; 32])));

    store
        .record_digest_read_page(&WORK, &[signer(LAPTOP, 2)], &[], 700, &[4; 32])
        .expect("last page");
    assert!(store.envelope_signers_complete(&[WORK]).expect("read"));
    assert_eq!(store.digest_reads().expect("reads").len(), 1, "the keyring");
    assert_eq!(
        store.signed_digests(&WORK, LAPTOP).expect("read"),
        vec![[2; 32], [7; 32]]
    );
    assert_eq!(
        store.signed_digests(&WORK, PHONE).expect("read"),
        vec![[8; 32]]
    );
}
