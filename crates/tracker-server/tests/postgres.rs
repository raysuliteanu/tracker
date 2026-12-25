//! Storage tests against a real Postgres. Set `TRACKER_TEST_POSTGRES_URL` to a
//! database where the tests may create and drop databases, or run
//! `just test-postgres`. Without it the tests are skipped, except in CI.

#![allow(clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use support::{account_id, envelope, new_account, project};
use tracker_proto::Sequence;
use tracker_server::{PostgresStorage, Storage, StorageError};

static NEXT_DATABASE: AtomicU32 = AtomicU32::new(0);

fn admin_config() -> Option<tokio_postgres::Config> {
    match std::env::var("TRACKER_TEST_POSTGRES_URL") {
        Ok(url) => Some(
            url.parse()
                .expect("TRACKER_TEST_POSTGRES_URL should be valid"),
        ),
        Err(_) if std::env::var_os("CI").is_some() => {
            panic!("TRACKER_TEST_POSTGRES_URL must be set in CI")
        }
        Err(_) => None,
    }
}

/// Creates an empty database for one test and returns its configuration.
async fn fresh_database() -> Option<tokio_postgres::Config> {
    let admin = admin_config()?;
    let name = format!(
        "tracker_test_{}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let (client, connection) = admin
        .connect(tokio_postgres::NoTls)
        .await
        .expect("test Postgres should accept connections");
    tokio::spawn(connection);
    // One statement per call: CREATE DATABASE cannot run in a transaction.
    for statement in [
        format!("DROP DATABASE IF EXISTS {name}"),
        format!("CREATE DATABASE {name}"),
    ] {
        client
            .batch_execute(&statement)
            .await
            .expect("test database should be created");
    }
    let mut config = admin;
    config.dbname(&name);
    Some(config)
}

async fn fresh() -> Option<PostgresStorage> {
    let config = fresh_database().await?;
    Some(
        PostgresStorage::connect(config)
            .await
            .expect("storage should connect"),
    )
}

storage_suite!(fresh());

#[tokio::test]
async fn two_instances_share_one_sequence() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let (first, second) = tokio::join!(
        PostgresStorage::connect(config.clone()),
        PostgresStorage::connect(config)
    );
    let (first, second) = (
        first.expect("first instance"),
        second.expect("second instance"),
    );
    support::create(&first, &new_account(1))
        .await
        .expect("create");
    let stream = project(1);

    let append = |storage: PostgresStorage, start: u8| async move {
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
    let shared = |storage: PostgresStorage| async move {
        support::append(
            &storage,
            &account_id(1),
            &stream,
            &[envelope(stream, 250)],
            None,
        )
        .await
        .expect("shared op")
    };
    let (_, _, a, b) = tokio::join!(
        tokio::spawn(append(first.clone(), 0)),
        tokio::spawn(append(second.clone(), 60)),
        tokio::spawn(shared(first.clone())),
        tokio::spawn(shared(second.clone())),
    );
    assert_eq!(a.expect("task"), b.expect("task"));

    let page = first
        .read(&account_id(1), &stream, Sequence::ZERO, 1000)
        .await
        .expect("read")
        .expect("stream");
    let seqs: Vec<u64> = page.entries.iter().map(|entry| entry.seq.get()).collect();
    assert_eq!(seqs, (1..=121).collect::<Vec<_>>());
    assert_eq!(page.head.get(), 121);
}

#[tokio::test]
async fn an_exhausted_stream_stores_nothing() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let storage = PostgresStorage::connect(config.clone())
        .await
        .expect("connect");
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
    let (client, connection) = config
        .connect(tokio_postgres::NoTls)
        .await
        .expect("connect");
    tokio::spawn(connection);
    client
        .batch_execute(
            "UPDATE entries SET seq = 9223372036854775806;
             UPDATE streams SET head = 9223372036854775806 WHERE kind = 'project';",
        )
        .await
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
async fn migrations_run_once_when_instances_start_together() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let starts = (0..4).map(|_| PostgresStorage::connect(config.clone()));
    for started in join_all(starts).await {
        started.expect("each instance should start");
    }
}

async fn join_all<F>(futures: impl Iterator<Item = F>) -> Vec<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handles: Vec<_> = futures.map(tokio::spawn).collect();
    let mut outputs = Vec::new();
    for handle in handles {
        outputs.push(handle.await.expect("task"));
    }
    outputs
}

#[tokio::test]
async fn two_instances_append_one_roster_entry_at_each_index() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let (first, second) = tokio::join!(
        PostgresStorage::connect(config.clone()),
        PostgresStorage::connect(config)
    );
    let (first, second) = (
        first.expect("first instance"),
        second.expect("second instance"),
    );
    support::create(&first, &support::sharing_account(1))
        .await
        .expect("create");
    let stream = project(1);

    for index in 1..=10 {
        let (ours, _) = support::roster_entry(1, stream, index, index as u8, 1);
        let (theirs, _) = support::roster_entry(1, stream, index, index as u8, 2);
        let append = |storage: PostgresStorage, entry| async move {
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
    let Some(config) = fresh_database().await else {
        return;
    };
    let storage = PostgresStorage::connect(config.clone())
        .await
        .expect("connect");
    support::create(&storage, &new_account(1))
        .await
        .expect("create");
    let stream = project(1);
    let held = [envelope(stream, 1), envelope(stream, 2)];
    support::append(&storage, &account_id(1), &stream, &held, None)
        .await
        .expect("append");
    let (client, connection) = config
        .connect(tokio_postgres::NoTls)
        .await
        .expect("connect");
    tokio::spawn(connection);
    // Back to the schema before streams counted their bytes.
    client
        .batch_execute(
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
             DELETE FROM schema_migrations WHERE version >= 7;",
        )
        .await
        .expect("downgrade");

    let storage = PostgresStorage::connect(config).await.expect("migrate");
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
    let Some(config) = fresh_database().await else {
        return;
    };
    let storage = PostgresStorage::connect(config.clone())
        .await
        .expect("connect");
    support::a_roster_from_before_removal(&storage).await;
    let (client, connection) = config
        .connect(tokio_postgres::NoTls)
        .await
        .expect("connect");
    tokio::spawn(connection);
    // Back to the schema before the relay stored removals, manifests and
    // key updates.
    client
        .batch_execute(
            "DROP TABLE device_manifests;
             DROP TABLE device_cut_manifests;
             DROP INDEX entries_device;
             DROP TABLE device_list_devices;
             DROP TABLE device_list_entries;
             DROP TABLE device_lists;
             DROP TABLE cut_manifests;
             DROP TABLE key_updates;
             ALTER TABLE roster_members DROP COLUMN removed_idx;
             DELETE FROM schema_migrations WHERE version >= 8;",
        )
        .await
        .expect("downgrade");

    let storage = PostgresStorage::connect(config).await.expect("migrate");
    support::a_migrated_roster_keeps_its_members(&storage).await;
}

#[tokio::test]
async fn two_instances_push_to_each_others_shared_streams() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let (first, second) = tokio::join!(
        PostgresStorage::connect(config.clone()),
        PostgresStorage::connect(config)
    );
    support::cross_pushes(
        first.expect("first instance"),
        second.expect("second instance"),
    )
    .await;
}

#[tokio::test]
async fn two_instances_post_invitations_to_each_other() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let (first, second) = tokio::join!(
        PostgresStorage::connect(config.clone()),
        PostgresStorage::connect(config)
    );
    support::cross_invitations(
        first.expect("first instance"),
        second.expect("second instance"),
    )
    .await;
}
