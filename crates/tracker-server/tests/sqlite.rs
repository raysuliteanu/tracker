#![allow(clippy::expect_used)]

mod support;

use support::{account_id, envelope, new_account, project};
use tracker_proto::Sequence;
use tracker_server::{SqliteStorage, Storage, StorageError};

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
