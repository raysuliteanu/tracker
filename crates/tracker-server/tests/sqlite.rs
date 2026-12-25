#![allow(clippy::expect_used)]

mod support;

use support::{account_id, bundle, device, envelope, new_account, project};
use tracker_proto::Sequence;
use tracker_server::{Quota, SqliteStorage, Storage, StorageError};

async fn fresh() -> Option<SqliteStorage> {
    Some(
        SqliteStorage::open(":memory:")
            .await
            .expect("storage should open"),
    )
}

storage_suite!(fresh());

#[tokio::test(flavor = "multi_thread")]
async fn two_instances_share_one_sequence() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let first = SqliteStorage::open(&path).await.expect("first instance");
    let second = SqliteStorage::open(&path).await.expect("second instance");
    support::create(&first, &new_account(1))
        .await
        .expect("create");
    let stream = project(1);

    let append = |storage: SqliteStorage, start: u8| async move {
        for op in (start..start + 60).step_by(3) {
            let batch = [
                envelope(stream, op),
                envelope(stream, op + 1),
                envelope(stream, op + 2),
            ];
            support::append(&storage, &account_id(1), &stream, &batch, None)
                .await
                .expect("concurrent append");
        }
    };
    let (a, b) = tokio::join!(
        tokio::spawn(append(first.clone(), 0)),
        tokio::spawn(append(second.clone(), 60))
    );
    a.expect("task");
    b.expect("task");

    let page = second
        .read(&account_id(1), &stream, Sequence::ZERO, 1000)
        .await
        .expect("read")
        .expect("stream");
    let seqs: Vec<u64> = page.entries.iter().map(|entry| entry.seq.get()).collect();
    assert_eq!(seqs, (1..=120).collect::<Vec<_>>());
}

#[tokio::test]
async fn an_exhausted_stream_stores_nothing() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let storage = SqliteStorage::open(&path).await.expect("open");
    support::create(&storage, &new_account(1))
        .await
        .expect("create");
    let stream = project(1);
    support::append(
        &storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 1)],
        None,
    )
    .await
    .expect("append");
    rusqlite::Connection::open(&path)
        .expect("connect")
        .execute_batch(
            "UPDATE entries SET seq = 9223372036854775806;
             UPDATE streams SET head = 9223372036854775806 WHERE kind = 'project';",
        )
        .expect("move the head near the end");

    assert_eq!(
        support::append(
            &storage,
            &account_id(1),
            &stream,
            &[envelope(stream, 2), envelope(stream, 3)],
            None
        )
        .await,
        Err(StorageError::SequenceExhausted)
    );
    let page = storage
        .read(&account_id(1), &stream, Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("stream");
    assert_eq!(page.entries.len(), 1);
}

#[tokio::test]
async fn reopening_keeps_the_data() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let storage = SqliteStorage::open(&path).await.expect("open");
    support::create(&storage, &new_account(1))
        .await
        .expect("create");
    drop(storage);

    let reopened = SqliteStorage::open(&path).await.expect("reopen");

    assert!(
        reopened
            .account(&account_id(1))
            .await
            .expect("read")
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_instances_keep_one_key_bundle() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let first = SqliteStorage::open(&path).await.expect("first instance");
    let second = SqliteStorage::open(&path).await.expect("second instance");
    support::create(&first, &new_account(1))
        .await
        .expect("create");
    let ours = bundle(1, &[(1, 1)]);
    let mut theirs = bundle(1, &[(1, 2)]);
    theirs.device = device(2, 2);

    let put = |storage: SqliteStorage, bundle: tracker_proto::KeyBundle| async move {
        storage.put_key_bundle(&bundle, Quota::UNLIMITED).await
    };
    let (a, b) = tokio::join!(
        tokio::spawn(put(first.clone(), ours)),
        tokio::spawn(put(second.clone(), theirs))
    );

    let winner = match (a.expect("task"), b.expect("task")) {
        (Ok(won), Err(StorageError::IdentityConflict))
        | (Err(StorageError::IdentityConflict), Ok(won)) => won,
        other => panic!("one put should win and one conflict: {other:?}"),
    };
    assert_eq!(first.key_bundle(&account_id(1)).await, Ok(Some(winner)));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_instances_append_one_roster_entry_at_each_index() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let first = SqliteStorage::open(&path).await.expect("first instance");
    let second = SqliteStorage::open(&path).await.expect("second instance");
    support::create(&first, &support::sharing_account(1))
        .await
        .expect("create");
    let stream = project(1);

    for index in 1..=10 {
        let (ours, _) = support::roster_entry(1, stream, index, index as u8, 1);
        let (theirs, _) = support::roster_entry(1, stream, index, index as u8, 2);
        let append = |storage: SqliteStorage, entry| async move {
            storage
                .append_roster(
                    &entry,
                    tracker_server::RemovalCheck::EveryEnvelope,
                    support::NO_ROSTER_LIMITS,
                )
                .await
        };
        let (a, b) = tokio::join!(
            tokio::spawn(append(first.clone(), ours)),
            tokio::spawn(append(second.clone(), theirs))
        );
        match (a.expect("task"), b.expect("task")) {
            (Ok(_), Err(StorageError::HeadChanged)) | (Err(StorageError::HeadChanged), Ok(_)) => {}
            other => panic!("one append should win and one lose: {other:?}"),
        }
    }
    let page = second
        .roster_page(&support::sharing_id(1), &stream, Sequence::ZERO, 100)
        .await
        .expect("read")
        .expect("roster");
    assert_eq!(page.head.get(), 10);
    assert_eq!(page.entries.len(), 10);
}

#[tokio::test]
async fn a_migrated_stream_counts_the_bytes_it_held() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let storage = SqliteStorage::open(&path).await.expect("open");
    support::create(&storage, &new_account(1))
        .await
        .expect("create");
    let stream = project(1);
    let held = [envelope(stream, 1), envelope(stream, 2)];
    support::append(&storage, &account_id(1), &stream, &held, None)
        .await
        .expect("append");
    drop(storage);
    // Back to the schema before streams counted their bytes.
    rusqlite::Connection::open(&path)
        .expect("connect")
        .execute_batch(
            "DROP TABLE device_manifests;
             DROP TABLE device_cut_manifests;
             DROP INDEX entries_device;
             DROP TABLE device_list_devices;
             DROP TABLE device_list_entries;
             DROP TABLE device_lists;
             DROP TABLE cut_manifests;
             DROP TABLE key_updates;
             ALTER TABLE streams DROP COLUMN stored_bytes;
             ALTER TABLE roster_members DROP COLUMN removed_idx;
             PRAGMA user_version = 6;",
        )
        .expect("downgrade");

    let storage = SqliteStorage::open(&path).await.expect("migrate");
    let limited = |max| support::limited_to(1, max);
    let third = [envelope(stream, 3)];
    assert_eq!(
        storage
            .append_charged(
                &account_id(1),
                &stream,
                &third,
                None,
                limited(119),
                support::NOW
            )
            .await,
        Err(StorageError::QuotaExceeded),
        "the 80 bytes held count"
    );
    storage
        .append_charged(
            &account_id(1),
            &stream,
            &third,
            None,
            limited(120),
            support::NOW,
        )
        .await
        .expect("120 bytes fit");
}

#[tokio::test]
async fn a_migrated_roster_keeps_its_members() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let storage = SqliteStorage::open(&path).await.expect("open");
    support::a_roster_from_before_removal(&storage).await;
    drop(storage);
    // Back to the schema before the relay stored removals, manifests and
    // key updates.
    rusqlite::Connection::open(&path)
        .expect("connect")
        .execute_batch(
            "DROP TABLE device_manifests;
             DROP TABLE device_cut_manifests;
             DROP INDEX entries_device;
             DROP TABLE device_list_devices;
             DROP TABLE device_list_entries;
             DROP TABLE device_lists;
             DROP TABLE cut_manifests;
             DROP TABLE key_updates;
             ALTER TABLE roster_members DROP COLUMN removed_idx;
             PRAGMA user_version = 7;",
        )
        .expect("downgrade");

    let storage = SqliteStorage::open(&path).await.expect("migrate");
    support::a_migrated_roster_keeps_its_members(&storage).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_instances_push_to_each_others_shared_streams() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let first = SqliteStorage::open(&path).await.expect("first instance");
    let second = SqliteStorage::open(&path).await.expect("second instance");
    support::cross_pushes(first, second).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_instances_post_invitations_to_each_other() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let first = SqliteStorage::open(&path).await.expect("first instance");
    let second = SqliteStorage::open(&path).await.expect("second instance");
    support::cross_invitations(first, second).await;
}
