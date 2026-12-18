//! A storage test suite that every backend must pass.

#![allow(clippy::expect_used, dead_code)]

pub mod client;

use tracker_proto::{
    AccountKey, Action, Certificate, Challenge, ChallengeRequest, Ciphertext, Device, DeviceId,
    DeviceKey, Envelope, EnvelopeSignature, Sequence, StreamId, StreamKind, SyncAccountId,
    WireOpId,
};
use tracker_server::{
    ChallengeUse, IssuedChallenge, NewAccount, NewSession, Quota, Registered, Storage, StorageError,
};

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

pub const NOW: u64 = 1_000_000;

static NEXT_CHALLENGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Issues a fresh challenge for `account` and returns its use at `NOW`.
pub async fn challenge_for(storage: &impl Storage, action: Action, account: u8) -> ChallengeUse {
    let challenge = Challenge::from_bytes(
        [NEXT_CHALLENGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed); 32],
    );
    storage
        .put_challenge(
            &IssuedChallenge {
                challenge,
                request: ChallengeRequest {
                    action,
                    account_id: account_id(account),
                    device_id: DeviceId::from_bytes([account; 16]),
                    device_key: DeviceKey::from_bytes([account; 32]),
                },
                expires_at: NOW + 60,
            },
            NOW,
        )
        .await
        .expect("challenge should be stored");
    ChallengeUse {
        challenge,
        now: NOW,
    }
}

pub async fn create(
    storage: &impl Storage,
    account: &NewAccount,
) -> Result<Registered, StorageError> {
    let n = account.account_id.as_bytes()[0];
    let authorization = challenge_for(storage, Action::Create, n).await;
    storage.create_account(account, None, &authorization).await
}

pub async fn register(
    storage: &impl Storage,
    account: u8,
    device: &Device,
) -> Result<Registered, StorageError> {
    let authorization = challenge_for(storage, Action::Join, account).await;
    storage
        .register_device(&account_id(account), device, &authorization)
        .await
}

/// Appends with no quota, at `NOW`.
pub async fn append(
    storage: &impl Storage,
    account: &SyncAccountId,
    stream: &StreamId,
    envelopes: &[Envelope],
    if_head: Option<Sequence>,
) -> Result<Vec<tracker_proto::Entry>, StorageError> {
    storage
        .append(account, stream, envelopes, if_head, Quota::UNLIMITED, NOW)
        .await
}

pub async fn quotas_charge_only_new_entries(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let stream = project(1);
    let quota = Quota {
        max_bytes: 100,
        max_ops_per_hour: 10,
    };
    // Each test ciphertext is 40 bytes.
    let two = [envelope(stream, 1), envelope(stream, 2)];
    storage
        .append(&account_id(1), &stream, &two, None, quota, NOW)
        .await
        .expect("80 bytes fit");
    storage
        .append(&account_id(1), &stream, &two, None, quota, NOW)
        .await
        .expect("a retry stores nothing new, so it is not charged");

    assert_eq!(
        storage
            .append(
                &account_id(1),
                &stream,
                &[envelope(stream, 3)],
                None,
                quota,
                NOW
            )
            .await,
        Err(StorageError::QuotaExceeded)
    );
    let page = storage
        .read(&account_id(1), &stream, Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("stream");
    assert_eq!(page.entries.len(), 2);
    // Another account has its own quota.
    create(storage, &new_account(2)).await.expect("create");
    storage
        .append(&account_id(2), &stream, &two, None, quota, NOW)
        .await
        .expect("separate quota");
}

pub async fn the_op_rate_is_limited_per_hour(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let quota = Quota {
        max_bytes: u64::MAX,
        max_ops_per_hour: 2,
    };
    async fn at(
        storage: &impl Storage,
        quota: Quota,
        op: u8,
        now: u64,
    ) -> Result<Vec<tracker_proto::Entry>, StorageError> {
        let stream = project(1);
        storage
            .append(
                &account_id(1),
                &stream,
                &[envelope(stream, op)],
                None,
                quota,
                now,
            )
            .await
    }

    at(storage, quota, 1, NOW).await.expect("first");
    at(storage, quota, 2, NOW + 10).await.expect("second");
    assert_eq!(
        at(storage, quota, 3, NOW + 20).await,
        Err(StorageError::QuotaExceeded)
    );
    at(storage, quota, 3, NOW + 3600).await.expect("a new hour");
}

pub fn seq(n: u64) -> Sequence {
    Sequence::new(n).expect("sequence")
}

fn seqs(entries: &[tracker_proto::Entry]) -> Vec<u64> {
    entries.iter().map(|entry| entry.seq.get()).collect()
}

pub async fn an_account_starts_with_an_empty_keyring(storage: &impl Storage) {
    assert_eq!(
        create(storage, &new_account(1)).await,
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
    create(storage, &new_account(1)).await.expect("create");

    assert_eq!(
        create(storage, &new_account(1)).await,
        Ok(Registered::Existing)
    );
    let mut other_key = new_account(1);
    other_key.account_key = AccountKey::from_bytes([9; 32]);
    assert_eq!(
        create(storage, &other_key).await,
        Err(StorageError::IdentityConflict)
    );
    let mut other_device = new_account(1);
    other_device.first_device = device(1, 9);
    assert_eq!(
        create(storage, &other_device).await,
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
        register(storage, 1, &device(2, 2)).await,
        Err(StorageError::NotFound)
    );
    create(storage, &new_account(1)).await.expect("create");
    create(storage, &new_account(3)).await.expect("create");

    assert_eq!(
        register(storage, 1, &device(2, 2)).await,
        Ok(Registered::Created)
    );
    assert_eq!(
        register(storage, 1, &device(2, 2)).await,
        Ok(Registered::Existing)
    );
    assert_eq!(
        register(storage, 1, &device(2, 7)).await,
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
    create(storage, &new_account(1)).await.expect("create");
    let stream = project(1);
    assert_eq!(
        storage
            .read(&account_id(1), &stream, Sequence::ZERO, 10)
            .await,
        Ok(None)
    );

    let first = append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 1), envelope(stream, 2)],
        None,
    )
    .await
    .expect("append");
    let second = append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 3)],
        None,
    )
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
    create(storage, &new_account(1)).await.expect("create");
    let stream = project(1);
    let original = append(
        storage,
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
    let mixed = append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 3), copy],
        None,
    )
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
    create(storage, &new_account(1)).await.expect("create");
    let stream = project(1);

    assert_eq!(
        append(
            storage,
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
    create(storage, &new_account(1)).await.expect("create");
    let stream = keyring(1);
    let first = append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 1)],
        Some(Sequence::ZERO),
    )
    .await
    .expect("append at the expected head");

    assert_eq!(
        append(
            storage,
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
        append(
            storage,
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
    create(storage, &new_account(1)).await.expect("create");
    create(storage, &new_account(2)).await.expect("create");
    let stream = project(1);
    append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 1)],
        None,
    )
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
    let other = append(
        storage,
        &account_id(2),
        &stream,
        &[envelope(stream, 1)],
        None,
    )
    .await
    .expect("append");
    assert_eq!(seqs(&other), [1]);
    assert_eq!(
        append(
            storage,
            &account_id(9),
            &stream,
            &[envelope(stream, 1)],
            None
        )
        .await,
        Err(StorageError::NotFound)
    );
}

pub async fn a_challenge_authorizes_one_action_once(storage: &impl Storage) {
    let authorization = challenge_for(storage, Action::Create, 1).await;
    assert_eq!(
        storage
            .challenge(&authorization.challenge, NOW)
            .await
            .map(|request| request.map(|r| r.action)),
        Ok(Some(Action::Create))
    );
    assert_eq!(
        storage
            .create_account(&new_account(1), None, &authorization)
            .await,
        Ok(Registered::Created)
    );

    assert_eq!(
        storage.challenge(&authorization.challenge, NOW).await,
        Ok(None)
    );
    assert_eq!(
        storage
            .register_device(&account_id(1), &device(2, 2), &authorization)
            .await,
        Err(StorageError::InvalidChallenge)
    );
    assert_eq!(
        storage
            .device(&account_id(1), &device(2, 2).device_id)
            .await,
        Ok(None)
    );
}

pub async fn an_expired_challenge_is_refused(storage: &impl Storage) {
    let mut authorization = challenge_for(storage, Action::Create, 1).await;
    authorization.now = NOW + 60;

    assert_eq!(
        storage.challenge(&authorization.challenge, NOW + 60).await,
        Ok(None)
    );
    assert_eq!(
        storage
            .create_account(&new_account(1), None, &authorization)
            .await,
        Err(StorageError::InvalidChallenge)
    );
    assert_eq!(storage.account(&account_id(1)).await, Ok(None));
}

pub async fn an_invite_is_redeemed_once(storage: &impl Storage) {
    let invite = [42; 32];
    storage.add_invite(&invite).await.expect("invite");

    let unknown = challenge_for(storage, Action::Create, 1).await;
    assert_eq!(
        storage
            .create_account(&new_account(1), Some(&[7; 32]), &unknown)
            .await,
        Err(StorageError::InvalidInvite)
    );
    let first = challenge_for(storage, Action::Create, 1).await;
    assert_eq!(
        storage
            .create_account(&new_account(1), Some(&invite), &first)
            .await,
        Ok(Registered::Created)
    );
    // Repeating a creation does not need or spend an invite.
    let again = challenge_for(storage, Action::Create, 1).await;
    assert_eq!(
        storage
            .create_account(&new_account(1), Some(&[7; 32]), &again)
            .await,
        Ok(Registered::Existing)
    );
    let other = challenge_for(storage, Action::Create, 2).await;
    assert_eq!(
        storage
            .create_account(&new_account(2), Some(&invite), &other)
            .await,
        Err(StorageError::InvalidInvite)
    );
    assert_eq!(storage.account(&account_id(2)).await, Ok(None));
}

pub async fn a_session_lasts_until_it_expires(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let session = NewSession {
        token_digest: [9; 32],
        account: account_id(1),
        device: device(1, 1).device_id,
        expires_at: NOW + 900,
    };
    let authorization = challenge_for(storage, Action::Session, 1).await;
    storage
        .create_session(&session, &authorization)
        .await
        .expect("session");

    assert_eq!(
        storage.session(&[9; 32], NOW + 899).await,
        Ok(Some((account_id(1), device(1, 1).device_id)))
    );
    assert_eq!(storage.session(&[9; 32], NOW + 900).await, Ok(None));
    assert_eq!(storage.session(&[8; 32], NOW).await, Ok(None));
    assert_eq!(
        storage
            .create_session(
                &NewSession {
                    token_digest: [10; 32],
                    ..session
                },
                &authorization
            )
            .await,
        Err(StorageError::InvalidChallenge)
    );
    let unknown_device = challenge_for(storage, Action::Session, 1).await;
    assert_eq!(
        storage
            .create_session(
                &NewSession {
                    token_digest: [11; 32],
                    device: DeviceId::from_bytes([99; 16]),
                    ..session
                },
                &unknown_device,
            )
            .await,
        Err(StorageError::NotFound)
    );
}

pub async fn devices_are_listed_per_account_in_id_order(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    create(storage, &new_account(2)).await.expect("create");
    for id in [5, 3, 4] {
        register(storage, 1, &device(id, id))
            .await
            .expect("register");
    }
    let ids = |devices: Vec<Device>| -> Vec<u8> {
        devices
            .iter()
            .map(|device| device.device_id.as_bytes()[0])
            .collect()
    };

    let first = storage
        .list_devices(&account_id(1), None, 2)
        .await
        .expect("list");
    assert_eq!(ids(first), [1, 3]);
    let rest = storage
        .list_devices(&account_id(1), Some(&DeviceId::from_bytes([3; 16])), 10)
        .await
        .expect("list");
    assert_eq!(ids(rest), [4, 5]);
    let other = storage
        .list_devices(&account_id(2), None, 10)
        .await
        .expect("list");
    assert_eq!(ids(other), [2]);
}

pub async fn streams_are_listed_per_account_in_id_order(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    create(storage, &new_account(2)).await.expect("create");
    let a = StreamId::from_bytes([1; 32]);
    let z = StreamId::from_bytes([250; 32]);
    for stream in [z, a] {
        append(
            storage,
            &account_id(1),
            &stream,
            &[envelope(stream, 1)],
            None,
        )
        .await
        .expect("append");
    }

    let all = storage
        .list_streams(&account_id(1), None, 10)
        .await
        .expect("list");
    let ids: Vec<StreamId> = all.iter().map(|stream| stream.id).collect();
    assert_eq!(ids, [a, keyring(1), z]);
    assert_eq!(all[0].kind, StreamKind::Project);
    assert_eq!(
        (all[0].head, all[0].head_op),
        (seq(1), Some(envelope(a, 1).op_id))
    );
    assert_eq!(
        (all[1].kind, all[1].head, all[1].head_op),
        (StreamKind::Keyring, Sequence::ZERO, None)
    );
    let rest = storage
        .list_streams(&account_id(1), Some(&a), 1)
        .await
        .expect("list");
    assert_eq!(
        rest.iter().map(|stream| stream.id).collect::<Vec<_>>(),
        [keyring(1)]
    );
    let other = storage
        .list_streams(&account_id(2), None, 10)
        .await
        .expect("list");
    assert_eq!(
        other.iter().map(|stream| stream.id).collect::<Vec<_>>(),
        [keyring(2)]
    );
}

pub async fn the_op_at_a_sequence_can_be_checked(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let stream = project(1);
    append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 1), envelope(stream, 2)],
        None,
    )
    .await
    .expect("append");

    assert_eq!(
        storage.op_at(&account_id(1), &stream, seq(2)).await,
        Ok(Some(envelope(stream, 2).op_id))
    );
    assert_eq!(
        storage.op_at(&account_id(1), &stream, seq(3)).await,
        Ok(None)
    );
    assert_eq!(
        storage.op_at(&account_id(2), &stream, seq(1)).await,
        Ok(None)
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
            a_challenge_authorizes_one_action_once,
            an_expired_challenge_is_refused,
            an_invite_is_redeemed_once,
            a_session_lasts_until_it_expires,
            devices_are_listed_per_account_in_id_order,
            streams_are_listed_per_account_in_id_order,
            the_op_at_a_sequence_can_be_checked,
            quotas_charge_only_new_entries,
            the_op_rate_is_limited_per_hour,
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
