//! A storage test suite that every backend must pass.

#![allow(clippy::expect_used, dead_code)]

use tracker_proto::{
    AccountKey, Certificate, Ciphertext, Device, DeviceId, DeviceKey, Envelope, EnvelopeSignature,
    Sequence, StreamId, StreamKind, SyncAccountId, WireOpId,
};
use tracker_server::{NewAccount, Registered, Storage, StorageError};

pub fn account_id(n: u8) -> SyncAccountId {
    SyncAccountId::from_bytes([n; 32])
}

pub fn keyring(n: u8) -> StreamId {
    StreamId::from_bytes([n + 100; 32])
}

pub fn project(n: u8) -> StreamId {
    StreamId::from_bytes([n + 200; 32])
}

pub fn device(n: u8, key: u8) -> Device {
    Device {
        device_id: DeviceId::from_bytes([n; 16]),
        device_key: DeviceKey::from_bytes([key; 32]),
        certificate: Certificate::from_bytes([key; 64]),
    }
}

pub fn new_account(n: u8) -> NewAccount {
    NewAccount {
        account_id: account_id(n),
        account_key: AccountKey::from_bytes([n; 32]),
        keyring_stream: keyring(n),
        first_device: device(n, n),
    }
}

pub fn envelope(stream: StreamId, op: u8) -> Envelope {
    Envelope {
        v: 1,
        stream,
        op_id: WireOpId::from_bytes([op; 32]),
        key_epoch: 1,
        device: DeviceId::from_bytes([1; 16]),
        ciphertext: Ciphertext::try_from(vec![op; 40]).expect("ciphertext"),
        sig: EnvelopeSignature::from_bytes([op; 64]),
    }
}

pub fn seq(n: u64) -> Sequence {
    Sequence::new(n).expect("sequence")
}

fn seqs(entries: &[tracker_proto::Entry]) -> Vec<u64> {
    entries.iter().map(|entry| entry.seq.get()).collect()
}

pub async fn an_account_starts_with_an_empty_keyring(storage: &impl Storage) {
    assert_eq!(
        storage.create_account(&new_account(1)).await,
        Ok(Registered::Created)
    );

    let account = storage
        .account(&account_id(1))
        .await
        .expect("read")
        .expect("account should exist");
    assert_eq!(account.account_key, new_account(1).account_key);
    assert_eq!(account.keyring_stream, keyring(1));
    assert_eq!(
        storage
            .device(&account_id(1), &device(1, 1).device_id)
            .await,
        Ok(Some(device(1, 1)))
    );
    let page = storage
        .read(&account_id(1), &keyring(1), Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("keyring should exist");
    assert_eq!(page.kind, StreamKind::Keyring);
    assert_eq!(
        (page.head, page.head_op, page.entries.len()),
        (Sequence::ZERO, None, 0)
    );
    assert_eq!(storage.account(&account_id(2)).await, Ok(None));
}

pub async fn creating_an_account_again_is_idempotent_but_never_overwrites(storage: &impl Storage) {
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");

    assert_eq!(
        storage.create_account(&new_account(1)).await,
        Ok(Registered::Existing)
    );
    let mut other_key = new_account(1);
    other_key.account_key = AccountKey::from_bytes([9; 32]);
    assert_eq!(
        storage.create_account(&other_key).await,
        Err(StorageError::IdentityConflict)
    );
    let mut other_device = new_account(1);
    other_device.first_device = device(1, 9);
    assert_eq!(
        storage.create_account(&other_device).await,
        Err(StorageError::IdentityConflict)
    );
    assert_eq!(
        storage
            .account(&account_id(1))
            .await
            .expect("read")
            .map(|account| account.account_key),
        Some(new_account(1).account_key)
    );
}

pub async fn devices_register_once_per_account(storage: &impl Storage) {
    assert_eq!(
        storage.register_device(&account_id(1), &device(2, 2)).await,
        Err(StorageError::NotFound)
    );
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");
    storage
        .create_account(&new_account(3))
        .await
        .expect("create");

    assert_eq!(
        storage.register_device(&account_id(1), &device(2, 2)).await,
        Ok(Registered::Created)
    );
    assert_eq!(
        storage.register_device(&account_id(1), &device(2, 2)).await,
        Ok(Registered::Existing)
    );
    assert_eq!(
        storage.register_device(&account_id(1), &device(2, 7)).await,
        Err(StorageError::IdentityConflict)
    );
    assert_eq!(
        storage
            .device(&account_id(1), &device(2, 2).device_id)
            .await,
        Ok(Some(device(2, 2)))
    );
    assert_eq!(
        storage
            .device(&account_id(3), &device(2, 2).device_id)
            .await,
        Ok(None)
    );
}

pub async fn appends_get_consecutive_sequences(storage: &impl Storage) {
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");
    let stream = project(1);
    assert_eq!(
        storage
            .read(&account_id(1), &stream, Sequence::ZERO, 10)
            .await,
        Ok(None)
    );

    let first = storage
        .append(
            &account_id(1),
            &stream,
            &[envelope(stream, 1), envelope(stream, 2)],
            None,
        )
        .await
        .expect("append");
    let second = storage
        .append(&account_id(1), &stream, &[envelope(stream, 3)], None)
        .await
        .expect("append");

    assert_eq!(seqs(&first), [1, 2]);
    assert_eq!(seqs(&second), [3]);
    assert_eq!(second[0].envelope, envelope(stream, 3));
    let page = storage
        .read(&account_id(1), &stream, Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("stream");
    assert_eq!(page.kind, StreamKind::Project);
    assert_eq!(page.head, seq(3));
    assert_eq!(page.head_op, Some(envelope(stream, 3).op_id));
    assert_eq!(seqs(&page.entries), [1, 2, 3]);
    let tail = storage
        .read(&account_id(1), &stream, seq(1), 1)
        .await
        .expect("read")
        .expect("stream");
    assert_eq!((tail.head, seqs(&tail.entries)), (seq(3), vec![2]));
}

pub async fn a_known_op_id_returns_its_original_entry(storage: &impl Storage) {
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");
    let stream = project(1);
    let original = storage
        .append(
            &account_id(1),
            &stream,
            &[envelope(stream, 1), envelope(stream, 2)],
            None,
        )
        .await
        .expect("append");

    // Another encryption of op 2, mixed with a new op 3.
    let mut copy = envelope(stream, 2);
    copy.sig = EnvelopeSignature::from_bytes([77; 64]);
    let mixed = storage
        .append(&account_id(1), &stream, &[envelope(stream, 3), copy], None)
        .await
        .expect("append");

    assert_eq!(seqs(&mixed), [3, 2]);
    assert_eq!(mixed[1], original[1]);
    let page = storage
        .read(&account_id(1), &stream, Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("stream");
    assert_eq!(page.head, seq(3));
}

pub async fn a_batch_with_a_repeated_op_id_stores_nothing(storage: &impl Storage) {
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");
    let stream = project(1);

    assert_eq!(
        storage
            .append(
                &account_id(1),
                &stream,
                &[
                    envelope(stream, 1),
                    envelope(stream, 2),
                    envelope(stream, 1)
                ],
                None,
            )
            .await,
        Err(StorageError::DuplicateOpId { index: 2 })
    );
    assert_eq!(
        storage
            .read(&account_id(1), &stream, Sequence::ZERO, 10)
            .await,
        Ok(None)
    );
}

pub async fn a_keyring_append_checks_the_head(storage: &impl Storage) {
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");
    let stream = keyring(1);
    let first = storage
        .append(
            &account_id(1),
            &stream,
            &[envelope(stream, 1)],
            Some(Sequence::ZERO),
        )
        .await
        .expect("append at the expected head");

    assert_eq!(
        storage
            .append(
                &account_id(1),
                &stream,
                &[envelope(stream, 2)],
                Some(Sequence::ZERO)
            )
            .await,
        Err(StorageError::HeadChanged)
    );
    // A retry of a stored record succeeds whatever head it names.
    assert_eq!(
        storage
            .append(
                &account_id(1),
                &stream,
                &[envelope(stream, 1)],
                Some(Sequence::ZERO)
            )
            .await,
        Ok(first)
    );
    let page = storage
        .read(&account_id(1), &stream, Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("keyring");
    assert_eq!(seqs(&page.entries), [1]);
}

pub async fn streams_are_scoped_to_their_account(storage: &impl Storage) {
    storage
        .create_account(&new_account(1))
        .await
        .expect("create");
    storage
        .create_account(&new_account(2))
        .await
        .expect("create");
    let stream = project(1);
    storage
        .append(&account_id(1), &stream, &[envelope(stream, 1)], None)
        .await
        .expect("append");

    assert_eq!(
        storage
            .read(&account_id(2), &stream, Sequence::ZERO, 10)
            .await,
        Ok(None)
    );
    assert_eq!(
        storage
            .read(&account_id(2), &keyring(1), Sequence::ZERO, 10)
            .await,
        Ok(None)
    );
    // The same stream ID in another account is a separate stream.
    let other = storage
        .append(&account_id(2), &stream, &[envelope(stream, 1)], None)
        .await
        .expect("append");
    assert_eq!(seqs(&other), [1]);
    assert_eq!(
        storage
            .append(&account_id(9), &stream, &[envelope(stream, 1)], None)
            .await,
        Err(StorageError::NotFound)
    );
}

/// Runs every case, each against a fresh, empty store.
#[macro_export]
macro_rules! storage_suite {
    ($fresh:expr) => {
        storage_suite!($fresh;
            an_account_starts_with_an_empty_keyring,
            creating_an_account_again_is_idempotent_but_never_overwrites,
            devices_register_once_per_account,
            appends_get_consecutive_sequences,
            a_known_op_id_returns_its_original_entry,
            a_batch_with_a_repeated_op_id_stores_nothing,
            a_keyring_append_checks_the_head,
            streams_are_scoped_to_their_account,
        );
    };
    ($fresh:expr; $($case:ident,)*) => {$(
        #[tokio::test]
        async fn $case() {
            if let Some(storage) = $fresh.await {
                support::$case(&storage).await;
            }
        }
    )*};
}
