//! A storage test suite that every backend must pass.

#![allow(clippy::expect_used, dead_code)]

pub mod client;

use tracker_proto::{
    AccountKey, Action, BundleKey, BundleKeys, BundleSignature, Certificate, Challenge,
    ChallengeRequest, Ciphertext, CutManifest, Device, DeviceCutManifest, DeviceId, DeviceKey,
    DeviceListEntry, DeviceListHash, DeviceListRecord, DeviceListSignature, DeviceManifest,
    DeviceState, Envelope, EnvelopeDigest, EnvelopeSignature, Invitation, InvitationId,
    InvitationSignature, KemAlg, KemCiphertext, KemKeyHash, KemPublicKey, KeyBundle, KeyUpdate,
    KeyUpdateId, KeyUpdateSignature, MembershipRange, PersonId, RosterAccount, RosterCut,
    RosterEntry, RosterHash, RosterRecord, RosterRemoval, RosterSignature, Sequence, StreamId,
    StreamKind, SyncAccountId, WireOpId, manifest_hash,
};
use tracker_server::{
    ChallengeUse, Charge, IssuedChallenge, KeyUpdateQuota, ListStanding, MailboxQuota, NewAccount,
    NewSession, Quota, Registered, RemovalCheck, RosterPage, RosterQuota, Storage, StorageError,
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

/// A key bundle of `new_account(n)`, published by its first device, with one
/// key for each `(alg, byte)`: 1216 bytes for `alg` 1, else 100. Storage
/// checks no signature.
pub fn bundle(n: u8, keys: &[(u8, u8)]) -> KeyBundle {
    let keys = keys
        .iter()
        .map(|&(alg, byte)| BundleKey {
            alg: KemAlg::new(alg).expect("alg"),
            kem_public: KemPublicKey::try_from(vec![byte; if alg == 1 { 1216 } else { 100 }])
                .expect("key"),
        })
        .collect();
    KeyBundle {
        account_id: account_id(n),
        account_key: new_account(n).account_key,
        person_id: PersonId::from_bytes([n; 16]),
        keys: BundleKeys::new(keys).expect("keys"),
        device: device(n, n),
        sig: BundleSignature::from_bytes([n; 64]),
    }
}

/// The bytes that `bundle(n, &[(1, _)])` counts against its account.
pub const ONE_KEY_BUNDLE_BYTES: u64 = 1 + 1216 + 16 + 16 + 32 + 64 + 64;

pub async fn a_key_bundle_only_grows(storage: &impl Storage) {
    assert_eq!(
        storage
            .put_key_bundle(&bundle(1, &[(1, 1)]), Quota::UNLIMITED)
            .await,
        Err(StorageError::NotFound),
        "the account must exist"
    );
    create(storage, &new_account(1)).await.expect("create");
    assert_eq!(storage.key_bundle(&account_id(1)).await, Ok(None));
    let first = bundle(1, &[(1, 1)]);
    let put =
        |bundle: KeyBundle| async move { storage.put_key_bundle(&bundle, Quota::UNLIMITED).await };

    assert_eq!(put(first.clone()).await, Ok(first.clone()));
    assert_eq!(
        storage.key_bundle(&account_id(1)).await,
        Ok(Some(first.clone()))
    );
    // The same keys from another device: the stored bundle is kept.
    let mut same = first.clone();
    same.device = device(9, 9);
    same.sig = BundleSignature::from_bytes([9; 64]);
    assert_eq!(put(same).await, Ok(first.clone()));
    let extended = bundle(1, &[(1, 1), (7, 7)]);
    assert_eq!(put(extended.clone()).await, Ok(extended.clone()));
    assert_eq!(put(first.clone()).await, Ok(extended.clone()), "shorter");
    assert_eq!(
        put(bundle(1, &[(1, 2), (7, 7)])).await,
        Err(StorageError::IdentityConflict),
        "another key for an alg"
    );
    assert_eq!(
        put(bundle(1, &[(1, 1), (7, 8), (9, 9)])).await,
        Err(StorageError::IdentityConflict),
        "another key for an alg, with a new one"
    );
    let mut other_person = extended.clone();
    other_person.person_id = PersonId::from_bytes([99; 16]);
    assert_eq!(put(other_person).await, Err(StorageError::IdentityConflict));
    assert_eq!(storage.key_bundle(&account_id(1)).await, Ok(Some(extended)));
    assert_eq!(storage.key_bundle(&account_id(2)).await, Ok(None));
}

pub async fn a_key_bundle_counts_against_stored_bytes(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let quota = Quota {
        max_bytes: ONE_KEY_BUNDLE_BYTES + 40,
        max_ops_per_hour: 100,
    };
    let first = bundle(1, &[(1, 1)]);
    assert_eq!(
        storage.put_key_bundle(&first, quota).await,
        Ok(first.clone())
    );
    // A put that changes nothing is not charged, even at the quota.
    let stream = project(1);
    storage
        .append(
            &account_id(1),
            &stream,
            &[envelope(stream, 1)],
            None,
            quota,
            NOW,
        )
        .await
        .expect("40 bytes fit beside the bundle");
    assert_eq!(
        storage.put_key_bundle(&first, quota).await,
        Ok(first.clone())
    );
    assert_eq!(
        storage
            .append(
                &account_id(1),
                &stream,
                &[envelope(stream, 2)],
                None,
                quota,
                NOW
            )
            .await,
        Err(StorageError::QuotaExceeded)
    );
    assert_eq!(
        storage
            .put_key_bundle(&bundle(1, &[(1, 1), (7, 7)]), quota)
            .await,
        Err(StorageError::QuotaExceeded),
        "growth is charged"
    );
    assert_eq!(storage.key_bundle(&account_id(1)).await, Ok(Some(first)));
}

pub async fn concurrent_key_bundle_puts_keep_one(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let ours = bundle(1, &[(1, 1)]);
    let mut theirs = bundle(1, &[(1, 2)]);
    theirs.device = device(2, 2);

    let (a, b) = tokio::join!(
        storage.put_key_bundle(&ours, Quota::UNLIMITED),
        storage.put_key_bundle(&theirs, Quota::UNLIMITED)
    );

    let winner = match (a, b) {
        (Ok(won), Err(StorageError::IdentityConflict))
        | (Err(StorageError::IdentityConflict), Ok(won)) => won,
        other => panic!("one put should win and one conflict: {other:?}"),
    };
    assert_eq!(storage.key_bundle(&account_id(1)).await, Ok(Some(winner)));

    // A bundle and its extension, at once, end with the extension.
    create(storage, &new_account(2)).await.expect("create");
    let base = bundle(2, &[(1, 1)]);
    let extended = bundle(2, &[(1, 1), (7, 7)]);
    let (a, b) = tokio::join!(
        storage.put_key_bundle(&base, Quota::UNLIMITED),
        storage.put_key_bundle(&extended, Quota::UNLIMITED)
    );
    assert_eq!(b, Ok(extended.clone()));
    assert!(a == Ok(base) || a == Ok(extended.clone()), "{a:?}");
    assert_eq!(storage.key_bundle(&account_id(2)).await, Ok(Some(extended)));
}

pub async fn a_device_record_registers_without_a_challenge(storage: &impl Storage) {
    assert_eq!(
        storage
            .register_device_record(&account_id(1), &device(5, 5), 10)
            .await,
        Err(StorageError::NotFound)
    );
    create(storage, &new_account(1)).await.expect("create");
    create(storage, &new_account(2)).await.expect("create");
    let register = |account: u8, device: Device, max: u32| async move {
        storage
            .register_device_record(&account_id(account), &device, max)
            .await
    };

    assert_eq!(register(1, device(5, 5), 10).await, Ok(Registered::Created));
    assert_eq!(
        register(1, device(5, 5), 10).await,
        Ok(Registered::Existing)
    );
    assert_eq!(
        register(1, device(5, 6), 10).await,
        Err(StorageError::IdentityConflict),
        "another key for the device ID"
    );
    assert_eq!(
        register(1, device(6, 2), 10).await,
        Err(StorageError::IdentityConflict),
        "account 2's key"
    );
    assert_eq!(
        register(2, device(5, 5), 10).await,
        Err(StorageError::IdentityConflict),
        "now account 1's key, under the same device ID"
    );
    assert_eq!(
        storage
            .device(&account_id(1), &device(5, 5).device_id)
            .await,
        Ok(Some(device(5, 5)))
    );
    assert_eq!(
        storage
            .device(&account_id(1), &device(6, 2).device_id)
            .await,
        Ok(None)
    );
    // Account 1 has devices 1 and 5.
    assert_eq!(register(1, device(7, 7), 3).await, Ok(Registered::Created));
    assert_eq!(
        register(1, device(8, 8), 3).await,
        Err(StorageError::QuotaExceeded)
    );
    assert_eq!(
        register(1, device(7, 7), 3).await,
        Ok(Registered::Existing),
        "a known device needs no room"
    );
    assert_eq!(
        storage
            .device(&account_id(1), &device(8, 8).device_id)
            .await,
        Ok(None)
    );
}

/// An account whose ID is its key's hash, as a roster's accounts must be.
pub fn sharing_account(n: u8) -> NewAccount {
    let account_key = AccountKey::from_bytes([n; 32]);
    NewAccount {
        account_id: account_key.sync_account_id(),
        account_key,
        keyring_stream: keyring(n),
        first_device: device(n, n),
    }
}

pub fn sharing_id(n: u8) -> SyncAccountId {
    sharing_account(n).account_id
}

/// The entry at `index` of `owner`'s roster for `stream`, adding `added` (the
/// owner at index 1) as person `added` from `epoch`, with the account it adds.
/// Storage checks no signature or hash, so `prev` and `sig` only differ.
pub fn roster_entry(
    owner: u8,
    stream: StreamId,
    index: u64,
    added: u8,
    epoch: u32,
) -> (RosterEntry, RosterAccount) {
    let account = sharing_account(added);
    let person_id = PersonId::from_bytes([added; 16]);
    let record = if index == 1 {
        RosterRecord::Owner {
            account_key: account.account_key,
            person_id,
            epoch,
        }
    } else {
        RosterRecord::Member {
            account_id: account.account_id,
            account_key: account.account_key,
            person_id,
            epoch,
        }
    };
    let entry = roster_record_entry(owner, stream, index, &record);
    let index = seq(index);
    let added = RosterAccount {
        account_id: account.account_id,
        account_key: account.account_key,
        person_id,
        epoch,
        index,
    };
    (entry, added)
}

/// The entry at `index` of `owner`'s roster for `stream` that holds `record`.
/// Storage checks no signature or hash, so `prev` and `sig` only differ.
pub fn roster_record_entry(
    owner: u8,
    stream: StreamId,
    index: u64,
    record: &RosterRecord,
) -> RosterEntry {
    RosterEntry {
        v: 1,
        owner: sharing_id(owner),
        stream,
        index: seq(index),
        prev: RosterHash::from_bytes([index as u8 - 1; 32]),
        device: device(owner, owner).device_id,
        record: record.encode(),
        sig: RosterSignature::from_bytes([index as u8; 64]),
    }
}

/// The record that removes account `removed` from a roster.
pub fn removal(removed: u8, new_epoch: u32) -> RosterRecord {
    RosterRecord::Remove {
        account_id: sharing_id(removed),
        new_epoch,
    }
}

/// The manifest of `owner`'s project `stream` at `epoch` that lists
/// `envelopes`, of that stream.
pub fn manifest(owner: u8, stream: StreamId, epoch: u32, envelopes: &[&Envelope]) -> CutManifest {
    let mut digests: Vec<EnvelopeDigest> = envelopes
        .iter()
        .map(|envelope| envelope.digest(sharing_id(owner)).expect("version 1"))
        .collect();
    digests.sort();
    CutManifest {
        v: 1,
        owner: sharing_id(owner),
        stream,
        epoch,
        digests,
    }
}

/// The cut that names `manifest`.
pub fn cut(manifest: &CutManifest) -> RosterRecord {
    RosterRecord::Cut {
        epoch: manifest.epoch,
        count: manifest.digests.len() as u64,
        manifest_hash: manifest.hash().expect("version 1"),
    }
}

/// Puts `manifest` with no quota.
pub async fn put_manifest(
    storage: &impl Storage,
    manifest: &CutManifest,
) -> Result<(), StorageError> {
    storage
        .put_cut_manifest(
            manifest,
            manifest.hash().expect("version 1"),
            Quota::UNLIMITED,
        )
        .await
}

pub const NO_ROSTER_LIMITS: RosterQuota = RosterQuota {
    quota: Quota::UNLIMITED,
    max_rosters: u32::MAX,
};

/// Appends `owner`'s roster entries for `stream`, from index 1, adding each
/// account in turn.
pub async fn roster(storage: &impl Storage, owner: u8, stream: StreamId, members: &[u8]) {
    let accounts = std::iter::once(owner).chain(members.iter().copied());
    for (at, added) in accounts.enumerate() {
        let (entry, _) = roster_entry(owner, stream, at as u64 + 1, added, 1);
        storage
            .append_roster(&entry, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await
            .expect("roster append");
    }
}

pub async fn a_roster_is_appended_in_order_and_read_back(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let stream = project(1);
    assert_eq!(storage.roster(&sharing_id(1), &stream).await, Ok(None));
    assert_eq!(
        storage
            .roster_page(&sharing_id(1), &stream, Sequence::ZERO, 10)
            .await,
        Ok(None)
    );
    let (first, owner) = roster_entry(1, stream, 1, 1, 1);
    let (second, member) = roster_entry(1, stream, 2, 2, 3);

    assert_eq!(
        storage
            .append_roster(&first, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Ok(first.clone())
    );
    assert_eq!(
        storage
            .append_roster(&second, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Ok(second.clone())
    );

    let chain = storage
        .roster(&sharing_id(1), &stream)
        .await
        .expect("read")
        .expect("roster");
    assert_eq!(chain.head(), seq(2));
    assert_eq!(chain.head_hash(), second.chain_hash().expect("version 1"));
    assert_eq!(chain.accounts(), [owner, member]);
    assert_eq!(chain.epoch(), 3);
    assert_eq!(
        storage
            .roster_page(&sharing_id(1), &stream, Sequence::ZERO, 10)
            .await,
        Ok(Some(RosterPage {
            head: seq(2),
            entries: vec![first.clone(), second.clone()]
        }))
    );
    assert_eq!(
        storage
            .roster_page(&sharing_id(1), &stream, seq(1), 10)
            .await,
        Ok(Some(RosterPage {
            head: seq(2),
            entries: vec![second.clone()]
        }))
    );
    assert_eq!(
        storage
            .roster_page(&sharing_id(1), &stream, Sequence::ZERO, 1)
            .await
            .map(|page| page.map(|page| page.entries)),
        Ok(Some(vec![first.clone()]))
    );
    assert_eq!(
        storage.roster_entry(&sharing_id(1), &stream, seq(2)).await,
        Ok(Some(second))
    );
    assert_eq!(
        storage.roster_entry(&sharing_id(1), &stream, seq(3)).await,
        Ok(None)
    );
    for (account, listed) in [(1, true), (2, true), (3, false)] {
        assert_eq!(
            storage
                .roster_lists(&sharing_id(1), &stream, &sharing_id(account))
                .await,
            Ok(listed),
            "account {account}"
        );
    }
    // Rosters are scoped to their owner and stream.
    assert_eq!(storage.roster(&sharing_id(1), &project(2)).await, Ok(None));
    assert_eq!(
        storage
            .roster_lists(&sharing_id(2), &stream, &sharing_id(2))
            .await,
        Ok(false)
    );
}

pub async fn a_roster_append_checks_the_head(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let stream = project(1);
    let (second, _) = roster_entry(1, stream, 2, 2, 1);
    assert_eq!(
        storage
            .append_roster(&second, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Err(StorageError::HeadChanged),
        "entry 2 before entry 1"
    );
    let (first, _) = roster_entry(1, stream, 1, 1, 1);
    storage
        .append_roster(&first, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
        .await
        .expect("entry 1");

    assert_eq!(
        storage
            .append_roster(&first, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Ok(first.clone()),
        "the same entry again"
    );
    let (other_first, _) = roster_entry(1, stream, 1, 1, 2);
    assert_eq!(
        storage
            .append_roster(&other_first, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Err(StorageError::HeadChanged),
        "another entry 1"
    );
    let (third, _) = roster_entry(1, stream, 3, 3, 1);
    assert_eq!(
        storage
            .append_roster(&third, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Err(StorageError::HeadChanged),
        "a gap"
    );
    let page = storage
        .roster_page(&sharing_id(1), &stream, Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("roster");
    assert_eq!((page.head, page.entries), (seq(1), vec![first]));
    let (orphan, _) = roster_entry(9, stream, 1, 9, 1);
    assert_eq!(
        storage
            .append_roster(&orphan, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await,
        Err(StorageError::NotFound),
        "the owner must exist"
    );
}

pub async fn concurrent_roster_appends_keep_one(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let stream = project(1);
    let (ours, _) = roster_entry(1, stream, 1, 1, 1);
    let (theirs, _) = roster_entry(1, stream, 1, 1, 2);

    let (a, b) = tokio::join!(
        storage.append_roster(&ours, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS),
        storage.append_roster(&theirs, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
    );

    let winner = match (a, b) {
        (Ok(won), Err(StorageError::HeadChanged)) | (Err(StorageError::HeadChanged), Ok(won)) => {
            won
        }
        other => panic!("one append should win and one lose: {other:?}"),
    };
    assert_eq!(
        storage
            .roster_page(&sharing_id(1), &stream, Sequence::ZERO, 10)
            .await
            .map(|page| page.map(|page| page.entries)),
        Ok(Some(vec![winner]))
    );
}

pub async fn accounts_on_one_roster_are_co_members(storage: &impl Storage) {
    for n in 1..=5 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    let co_members = |a: u8, b: u8| async move {
        storage
            .are_co_members(&sharing_id(a), &sharing_id(b))
            .await
            .expect("query")
    };
    assert!(!co_members(1, 2).await, "no rosters");

    // Account 1 shares one project with 2 and 3, and another with 4.
    roster(storage, 1, project(1), &[2, 3]).await;
    roster(storage, 1, project(2), &[4]).await;

    for (a, b) in [(1, 2), (1, 3), (2, 3), (1, 4)] {
        assert!(co_members(a, b).await, "{a} and {b}");
        assert!(co_members(b, a).await, "{b} and {a}");
    }
    for (a, b) in [(2, 4), (3, 4), (1, 5), (5, 2)] {
        assert!(!co_members(a, b).await, "{a} and {b}");
        assert!(!co_members(b, a).await, "{b} and {a}");
    }
    // A roster of the owner alone makes no one a co-member.
    roster(storage, 5, project(1), &[]).await;
    assert!(!co_members(5, 1).await);
}

pub async fn roster_entries_count_against_the_owner_and_rosters_are_capped(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    create(storage, &sharing_account(2)).await.expect("create");
    // Entry 1 counts 173 bytes, a member's entry 205, and each test op 40.
    let limits = RosterQuota {
        quota: Quota {
            max_bytes: 173 + 205 + 40,
            max_ops_per_hour: 100,
        },
        max_rosters: 1,
    };
    let (first, _) = roster_entry(1, project(1), 1, 1, 1);
    let (second, _) = roster_entry(1, project(1), 2, 2, 1);
    let (third, _) = roster_entry(1, project(1), 3, 3, 1);
    storage
        .append_roster(&first, RemovalCheck::EveryEnvelope, limits)
        .await
        .expect("entry 1");
    let (elsewhere, _) = roster_entry(1, project(2), 1, 1, 1);
    assert_eq!(
        storage
            .append_roster(&elsewhere, RemovalCheck::EveryEnvelope, limits)
            .await,
        Err(StorageError::QuotaExceeded),
        "a second roster"
    );
    storage
        .append_roster(&second, RemovalCheck::EveryEnvelope, limits)
        .await
        .expect("an existing roster grows past the cap on rosters");
    storage
        .append(
            &sharing_id(1),
            &project(1),
            &[envelope(project(1), 1)],
            None,
            limits.quota,
            NOW,
        )
        .await
        .expect("40 bytes fit beside the roster");
    assert_eq!(
        storage
            .append_roster(&third, RemovalCheck::EveryEnvelope, limits)
            .await,
        Err(StorageError::QuotaExceeded),
        "the owner's bytes are used"
    );
    assert_eq!(
        storage
            .roster(&sharing_id(1), &project(1))
            .await
            .map(|chain| chain.map(|c| c.head())),
        Ok(Some(seq(2)))
    );
    assert_eq!(storage.roster(&sharing_id(1), &project(2)).await, Ok(None));
    // The member's account was not charged.
    storage
        .append(
            &sharing_id(2),
            &project(2),
            &[envelope(project(2), 1)],
            None,
            Quota {
                max_bytes: 40,
                max_ops_per_hour: 1,
            },
            NOW,
        )
        .await
        .expect("the member's own bytes are untouched");
}

/// An invitation from account `from` to account `to` for `stream`, with ID
/// `id` and a ciphertext of `length` bytes. Storage checks no signature.
pub fn invitation(from: u8, to: u8, stream: StreamId, id: u8, length: usize) -> Invitation {
    Invitation {
        v: 1,
        id: InvitationId::from_bytes([id; 32]),
        from: account_id(from),
        to: account_id(to),
        stream,
        alg: KemAlg::X_WING,
        device: DeviceId::from_bytes([from; 16]),
        kem_ct: KemCiphertext::try_from(vec![id; 1120]).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(vec![id; length]).expect("ciphertext"),
        sig: InvitationSignature::from_bytes([id; 64]),
    }
}

/// What an invitation with a ciphertext of `length` bytes counts against its
/// sender: ID, alg, device, key encapsulation, ciphertext and signature.
pub fn invitation_bytes(length: u64) -> u64 {
    32 + 1 + 16 + 1120 + length + 64
}

pub const NO_MAILBOX_LIMITS: MailboxQuota = MailboxQuota {
    quota: Quota::UNLIMITED,
    max_invitations: u32::MAX,
};

async fn mailbox_ids(storage: &impl Storage, account: u8) -> Vec<u8> {
    storage
        .mailbox(&account_id(account), None, 100)
        .await
        .expect("mailbox")
        .iter()
        .map(|invitation| invitation.id.as_bytes()[0])
        .collect()
}

pub async fn a_mailbox_keeps_one_invitation_per_sender_stream_and_recipient(
    storage: &impl Storage,
) {
    for n in 1..=3 {
        create(storage, &new_account(n)).await.expect("create");
    }
    let post = |invitation: Invitation| async move {
        storage
            .post_invitation(&invitation, NO_MAILBOX_LIMITS)
            .await
    };
    let first = invitation(1, 2, project(1), 10, 40);

    assert_eq!(post(first.clone()).await, Ok(first.clone()));
    assert_eq!(post(first.clone()).await, Ok(first.clone()), "posted again");
    assert_eq!(
        post(invitation(1, 2, project(1), 10, 50)).await,
        Ok(first.clone()),
        "the same identity returns the stored invitation"
    );
    let replacement = invitation(1, 2, project(1), 20, 40);
    assert_eq!(post(replacement.clone()).await, Ok(replacement));
    assert_eq!(mailbox_ids(storage, 2).await, [20], "replaced");
    assert_eq!(
        post(first.clone()).await,
        Ok(first.clone()),
        "a replaced invitation posted again is stored again"
    );
    assert_eq!(mailbox_ids(storage, 2).await, [10]);

    assert_eq!(
        post(invitation(3, 2, project(3), 10, 40)).await,
        Err(StorageError::IdentityConflict),
        "another sender's ID"
    );
    assert_eq!(
        post(invitation(1, 2, project(2), 10, 40)).await,
        Err(StorageError::IdentityConflict),
        "the ID of the sender's invitation for another stream"
    );
    let theirs = invitation(3, 2, project(3), 5, 40);
    assert_eq!(post(theirs.clone()).await, Ok(theirs.clone()));
    let other_project = invitation(1, 2, project(2), 30, 40);
    assert_eq!(post(other_project.clone()).await, Ok(other_project.clone()));
    assert_eq!(mailbox_ids(storage, 2).await, [5, 10, 30], "in ID order");
    assert_eq!(
        storage.mailbox(&account_id(2), Some(&first.id), 10).await,
        Ok(vec![other_project.clone()])
    );
    assert_eq!(
        storage.mailbox(&account_id(2), None, 2).await,
        Ok(vec![theirs.clone(), first.clone()])
    );
    assert_eq!(mailbox_ids(storage, 1).await, Vec::<u8>::new());
    assert_eq!(mailbox_ids(storage, 3).await, Vec::<u8>::new());

    // Only the recipient deletes, and an unknown ID succeeds.
    assert_eq!(
        storage.delete_invitation(&account_id(3), &first.id).await,
        Ok(())
    );
    assert_eq!(mailbox_ids(storage, 2).await, [5, 10, 30]);
    assert_eq!(
        storage.delete_invitation(&account_id(2), &first.id).await,
        Ok(())
    );
    assert_eq!(
        storage.delete_invitation(&account_id(2), &first.id).await,
        Ok(())
    );
    assert_eq!(mailbox_ids(storage, 2).await, [5, 30]);
    assert_eq!(
        post(first.clone()).await,
        Ok(first),
        "a deleted invitation posted again is stored again"
    );
    assert_eq!(mailbox_ids(storage, 2).await, [5, 10, 30]);

    assert_eq!(
        post(invitation(1, 9, project(1), 40, 40)).await,
        Err(StorageError::NotFound),
        "the recipient must exist"
    );
    assert_eq!(
        post(invitation(9, 2, project(1), 41, 40)).await,
        Err(StorageError::NotFound),
        "the sender must exist"
    );
}

pub async fn invitations_count_against_the_sender_and_are_capped(storage: &impl Storage) {
    for n in 1..=4 {
        create(storage, &new_account(n)).await.expect("create");
    }
    let limits = MailboxQuota {
        quota: Quota {
            max_bytes: invitation_bytes(100),
            max_ops_per_hour: 100,
        },
        max_invitations: 2,
    };
    let post =
        |invitation: Invitation| async move { storage.post_invitation(&invitation, limits).await };

    post(invitation(1, 2, project(1), 1, 60))
        .await
        .expect("fits");
    assert_eq!(
        post(invitation(1, 3, project(1), 2, 41)).await,
        Err(StorageError::QuotaExceeded),
        "the sender's bytes are used"
    );
    post(invitation(1, 2, project(1), 3, 100))
        .await
        .expect("a replacement is charged the difference");
    post(invitation(1, 2, project(1), 4, 40))
        .await
        .expect("a smaller replacement releases bytes");
    assert_eq!(
        post(invitation(1, 3, project(1), 5, 61)).await,
        Err(StorageError::QuotaExceeded)
    );
    storage
        .delete_invitation(&account_id(2), &InvitationId::from_bytes([4; 32]))
        .await
        .expect("delete");
    post(invitation(1, 3, project(1), 5, 100))
        .await
        .expect("a deleted invitation releases its bytes");
    // The recipient's account was not charged.
    storage
        .post_invitation(&invitation(3, 1, project(3), 6, 100), limits)
        .await
        .expect("the recipient's own bytes are untouched");

    let roomy = MailboxQuota {
        max_invitations: 2,
        ..NO_MAILBOX_LIMITS
    };
    let post =
        |invitation: Invitation| async move { storage.post_invitation(&invitation, roomy).await };
    post(invitation(1, 2, project(1), 7, 40))
        .await
        .expect("second");
    assert_eq!(
        post(invitation(1, 4, project(1), 8, 40)).await,
        Err(StorageError::QuotaExceeded),
        "two at most"
    );
    post(invitation(1, 2, project(1), 9, 40))
        .await
        .expect("a replacement needs no room");
    assert_eq!(mailbox_ids(storage, 4).await, Vec::<u8>::new());
}

pub async fn concurrent_posts_of_one_id_keep_one(storage: &impl Storage) {
    for n in 1..=3 {
        create(storage, &new_account(n)).await.expect("create");
    }
    let ours = invitation(1, 2, project(1), 7, 40);
    let theirs = invitation(3, 2, project(3), 7, 40);

    let (a, b) = tokio::join!(
        storage.post_invitation(&ours, NO_MAILBOX_LIMITS),
        storage.post_invitation(&theirs, NO_MAILBOX_LIMITS)
    );

    let winner = match (a, b) {
        (Ok(won), Err(StorageError::IdentityConflict))
        | (Err(StorageError::IdentityConflict), Ok(won)) => won,
        other => panic!("one post should win and one conflict: {other:?}"),
    };
    assert_eq!(
        storage.mailbox(&account_id(2), None, 10).await,
        Ok(vec![winner])
    );
}

pub async fn a_shared_append_charges_bytes_to_the_owner_and_ops_to_the_pusher(
    storage: &impl Storage,
) {
    for n in 1..=3 {
        create(storage, &new_account(n)).await.expect("create");
    }
    let stream = project(1);
    let quota = Quota {
        max_bytes: 120,
        max_ops_per_hour: 2,
    };
    let by = |pusher: u8| Charge {
        pusher: account_id(pusher),
        quota,
        max_stream_bytes: None,
        roster_head: None,
        device_list_head: None,
    };
    let append = |op: u8, pusher: u8| async move {
        storage
            .append_charged(
                &account_id(1),
                &stream,
                &[envelope(stream, op)],
                None,
                by(pusher),
                NOW,
            )
            .await
    };

    append(1, 2).await.expect("account 2's first op");
    append(2, 2).await.expect("account 2's second op");
    assert_eq!(
        append(3, 2).await,
        Err(StorageError::QuotaExceeded),
        "account 2's ops are used, though account 1's bytes are not"
    );
    assert_eq!(
        append(1, 2).await.map(|entries| entries.len()),
        Ok(1),
        "a retry is not charged"
    );
    append(3, 3).await.expect("account 3's ops");
    assert_eq!(
        append(4, 3).await,
        Err(StorageError::QuotaExceeded),
        "account 1's bytes are used, though account 3's ops are not"
    );
    // Account 2's bytes and account 1's ops are untouched.
    storage
        .append_charged(
            &account_id(2),
            &project(2),
            &[envelope(project(2), 1)],
            None,
            by(3),
            NOW,
        )
        .await
        .expect("account 2 stores bytes for account 3's op");
    storage
        .append_charged(
            &account_id(3),
            &project(3),
            &[envelope(project(3), 1), envelope(project(3), 2)],
            None,
            by(1),
            NOW,
        )
        .await
        .expect("account 1 pushes two ops");
    assert_eq!(
        storage
            .read(&account_id(1), &stream, Sequence::ZERO, 10)
            .await
            .map(|page| page.map(|page| seqs(&page.entries))),
        Ok(Some(vec![1, 2, 3]))
    );
}

pub async fn a_shared_streams_bytes_are_limited(storage: &impl Storage) {
    create(storage, &new_account(1)).await.expect("create");
    let limited = |max: u64| Charge {
        pusher: account_id(1),
        quota: Quota::UNLIMITED,
        max_stream_bytes: Some(max),
        roster_head: None,
        device_list_head: None,
    };
    let stream = project(1);
    // Bytes stored before the limit applied count against it.
    append(
        storage,
        &account_id(1),
        &stream,
        &[envelope(stream, 1)],
        None,
    )
    .await
    .expect("unlimited");
    let append_limited = |op: u8, max: u64| async move {
        storage
            .append_charged(
                &account_id(1),
                &stream,
                &[envelope(stream, op)],
                None,
                limited(max),
                NOW,
            )
            .await
    };

    append_limited(2, 80).await.expect("80 bytes fit");
    assert_eq!(
        append_limited(3, 80).await,
        Err(StorageError::QuotaExceeded)
    );
    assert_eq!(
        append_limited(2, 80).await.map(|entries| entries.len()),
        Ok(1),
        "a retry is not charged"
    );
    append_limited(3, 120).await.expect("a higher limit");
    // Another stream has its own bytes.
    storage
        .append_charged(
            &account_id(1),
            &project(2),
            &[envelope(project(2), 1)],
            None,
            limited(40),
            NOW,
        )
        .await
        .expect("another stream");
}

pub async fn roster_devices_are_found_among_the_rosters_accounts(storage: &impl Storage) {
    for n in 1..=4 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    roster(storage, 1, project(1), &[2, 3]).await;
    let shared = device(9, 9);
    for (account, key) in [(2, 90), (4, 91)] {
        let device = Device {
            device_key: DeviceKey::from_bytes([key; 32]),
            ..shared.clone()
        };
        storage
            .register_device_record(&sharing_id(account), &device, 10)
            .await
            .expect("register");
    }
    let found = |stream: StreamId, device: u8| async move {
        storage
            .roster_devices(&sharing_id(1), &stream, &DeviceId::from_bytes([device; 16]))
            .await
            .expect("query")
            .into_iter()
            .map(|(account, key)| (account, key.as_bytes()[0]))
            .collect::<Vec<_>>()
    };

    assert_eq!(
        found(project(1), 9).await,
        [(sharing_id(2), 90)],
        "account 4 is not on the roster"
    );
    assert_eq!(
        found(project(1), 1).await,
        [(sharing_id(1), 1)],
        "the owner's"
    );
    assert_eq!(found(project(1), 3).await, [(sharing_id(3), 3)]);
    assert_eq!(found(project(1), 4).await, []);
    assert_eq!(found(project(2), 1).await, [], "no roster");

    // Once account 3 has a device list, its devices are those the list has
    // added, whatever their state, with or without a certificate; its
    // certified device 3 is not on the list.
    let first = device_list_entry(3, None, &add_device(7, 70));
    let retirement = DeviceListRecord::Retire {
        device_id: DeviceId::from_bytes([7; 16]),
        time: 2,
    };
    let second = device_list_entry(3, Some(&first), &retirement);
    for entry in [&first, &second] {
        storage
            .append_device_list(entry, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
            .await
            .expect("list");
    }
    assert_eq!(found(project(1), 3).await, [], "not on the list");
    assert_eq!(
        found(project(1), 7).await,
        [(sharing_id(3), 70)],
        "retired, and enrolled by the list alone"
    );
}

/// An envelope of `stream` signed by device `device`, otherwise as
/// [`envelope`].
pub fn envelope_by(stream: StreamId, op: u8, device: u8) -> Envelope {
    Envelope {
        device: DeviceId::from_bytes([device; 16]),
        ..envelope(stream, op)
    }
}

/// An envelope of `owner`'s `stream` signed for real by `key` as device
/// `device`.
pub fn signed_envelope(
    owner: SyncAccountId,
    stream: StreamId,
    op: u8,
    device: u8,
    key: &ed25519_dalek::SigningKey,
) -> Envelope {
    use ed25519_dalek::Signer as _;
    let unsigned = envelope_by(stream, op, device);
    let header = unsigned.header(owner).expect("version 1");
    let sig = key.sign(&header.signature_frame(&unsigned.ciphertext));
    Envelope {
        sig: EnvelopeSignature::from_bytes(sig.to_bytes()),
        ..unsigned
    }
}

/// The device manifest of `account`'s device `device` that lists
/// `envelopes`, of streams that `account` owns.
pub fn device_manifest(account: u8, device: u8, envelopes: &[&Envelope]) -> DeviceManifest {
    let mut digests: Vec<EnvelopeDigest> = envelopes
        .iter()
        .map(|envelope| envelope.digest(sharing_id(account)).expect("version 1"))
        .collect();
    digests.sort();
    DeviceManifest {
        v: 1,
        account: sharing_id(account),
        device: DeviceId::from_bytes([device; 16]),
        digests,
    }
}

/// The removal record that names `manifest`.
pub fn device_removal(manifest: &DeviceManifest) -> DeviceListRecord {
    DeviceListRecord::Remove {
        device_id: manifest.device,
        time: 3,
        count: manifest.digests.len() as u64,
        manifest_hash: manifest.hash().expect("version 1"),
    }
}

pub async fn put_device_manifest(
    storage: &impl Storage,
    manifest: &DeviceManifest,
    quota: Quota,
) -> Result<(), StorageError> {
    storage
        .put_device_manifest(manifest, manifest.hash().expect("version 1"), quota)
        .await
}

/// The device cut manifest, in `owner`'s project `stream`, of `account`'s
/// device `device`, listing `envelopes` of that stream.
pub fn device_cut_manifest(
    owner: u8,
    stream: StreamId,
    account: u8,
    device: u8,
    envelopes: &[&Envelope],
) -> DeviceCutManifest {
    let mut digests: Vec<EnvelopeDigest> = envelopes
        .iter()
        .map(|envelope| envelope.digest(sharing_id(owner)).expect("version 1"))
        .collect();
    digests.sort();
    DeviceCutManifest {
        v: 1,
        owner: sharing_id(owner),
        stream,
        account: sharing_id(account),
        device: DeviceId::from_bytes([device; 16]),
        digests,
    }
}

/// The roster's device cut record that names `manifest`.
pub fn device_cut(manifest: &DeviceCutManifest) -> RosterRecord {
    RosterRecord::DeviceCut {
        account_id: manifest.account,
        device_id: manifest.device,
        count: manifest.digests.len() as u64,
        manifest_hash: manifest.hash().expect("version 1"),
    }
}

pub async fn put_device_cut_manifest(
    storage: &impl Storage,
    manifest: &DeviceCutManifest,
    quota: Quota,
) -> Result<(), StorageError> {
    storage
        .put_device_cut_manifest(manifest, manifest.hash().expect("version 1"), quota)
        .await
}

/// Account 1 with a list of devices 1 and 2, and envelopes that device 2
/// signed in two of its streams, one shared; envelopes of device 1 there,
/// and of device 2 in account 3's stream, which no removal of account 1's
/// device concerns. Returns device 2's envelopes.
async fn a_device_with_envelopes(storage: &impl Storage) -> [Envelope; 2] {
    for n in [1, 3] {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    let first = device_list_entry(1, None, &add_device(1, 1));
    let second = device_list_entry(1, Some(&first), &add_device(2, 20));
    for entry in [&first, &second] {
        storage
            .append_device_list(entry, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
            .await
            .expect("list");
    }
    roster(storage, 1, project(2), &[]).await;
    let private = envelope_by(project(1), 1, 2);
    let shared = envelope_by(project(2), 2, 2);
    for (account, stream, envelopes) in [
        (
            1,
            project(1),
            vec![private.clone(), envelope_by(project(1), 3, 1)],
        ),
        (
            1,
            project(2),
            vec![shared.clone(), envelope_by(project(2), 4, 1)],
        ),
        (3, project(3), vec![envelope_by(project(3), 5, 2)]),
    ] {
        append(storage, &sharing_id(account), &stream, &envelopes, None)
            .await
            .expect("append");
    }
    [private, shared]
}

pub async fn a_removal_needs_a_device_manifest_that_lists_the_devices_envelopes(
    storage: &impl Storage,
) {
    let [private, shared] = a_device_with_envelopes(storage).await;
    let account = sharing_id(1);
    let head = storage
        .device_list(&account)
        .await
        .expect("read")
        .expect("list");
    let previous = storage
        .device_list_entry(&account, head.head())
        .await
        .expect("read")
        .expect("entry");
    session_of(storage, account, 2, 42).await;
    let remove = |manifest: &DeviceManifest| {
        device_list_entry(1, Some(&previous), &device_removal(manifest))
    };
    let both = device_manifest(1, 2, &[&private, &shared]);
    for check in [RemovalCheck::EveryEnvelope, RemovalCheck::Returned] {
        assert_eq!(
            storage
                .append_device_list(&remove(&both), check, Quota::UNLIMITED)
                .await,
            Err(StorageError::HeadChanged),
            "no device manifest is stored, {check:?}"
        );
    }
    let partial = device_manifest(1, 2, &[&private]);
    put_device_manifest(storage, &partial, Quota::UNLIMITED)
        .await
        .expect("put");
    assert_eq!(
        storage
            .append_device_list(
                &remove(&partial),
                RemovalCheck::EveryEnvelope,
                Quota::UNLIMITED
            )
            .await,
        Err(StorageError::HeadChanged),
        "a shared stream of the account holds an envelope that the manifest lacks"
    );
    put_device_manifest(storage, &both, Quota::UNLIMITED)
        .await
        .expect("replace");
    let mut wrong_count = remove(&both);
    let mut wrong_hash = remove(&both);
    if let DeviceListRecord::Remove {
        device_id,
        manifest_hash,
        ..
    } = device_removal(&both)
    {
        wrong_count.record = DeviceListRecord::Remove {
            device_id,
            time: 3,
            count: 3,
            manifest_hash,
        }
        .encode();
        wrong_hash.record = DeviceListRecord::Remove {
            device_id,
            time: 3,
            count: 2,
            manifest_hash: partial.hash().expect("version 1"),
        }
        .encode();
    }
    for (case, entry) in [("count", wrong_count), ("hash", wrong_hash)] {
        for check in [RemovalCheck::EveryEnvelope, RemovalCheck::Returned] {
            assert_eq!(
                storage
                    .append_device_list(&entry, check, Quota::UNLIMITED)
                    .await,
                Err(StorageError::HeadChanged),
                "a stored manifest whose {case} differs, {check:?}"
            );
        }
    }
    assert_eq!(
        storage.session(&[42; 32], NOW).await,
        Ok(Some((account, DeviceId::from_bytes([2; 16])))),
        "nothing changed"
    );

    let removal = remove(&both);
    assert_eq!(
        storage
            .append_device_list(&removal, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
            .await,
        Ok(removal.clone()),
        "the manifest lists every envelope of the device in the account's streams"
    );
    assert_eq!(
        storage.session(&[42; 32], NOW).await,
        Ok(None),
        "the removal ends the device's sessions"
    );
    assert_eq!(
        storage
            .device_standing(&account, &DeviceId::from_bytes([2; 16]))
            .await,
        Ok(ListStanding::Listed(DeviceState::Removed))
    );
}

pub async fn a_device_manifest_is_replaced_until_its_removal_and_then_immutable(
    storage: &impl Storage,
) {
    let [private, shared] = a_device_with_envelopes(storage).await;
    let account = sharing_id(1);
    // Two list entries that add a device count 161 bytes each, the roster's
    // owner record 173, and the envelopes 160; a manifest of two digests
    // counts 96.
    let stored: u64 = 2 * 161 + 173 + 160;
    let put = |manifest: DeviceManifest, max_bytes: u64| async move {
        let quota = Quota {
            max_bytes,
            max_ops_per_hour: 100,
        };
        put_device_manifest(storage, &manifest, quota).await
    };
    let both = device_manifest(1, 2, &[&private, &shared]);
    let one = device_manifest(1, 2, &[&private]);
    assert_eq!(
        put(both.clone(), stored + 95).await,
        Err(StorageError::QuotaExceeded),
        "a device manifest counts against the account's bytes"
    );
    put(both.clone(), stored + 96).await.expect("fits");
    put(one.clone(), stored + 96)
        .await
        .expect("a later put replaces it");
    put(both.clone(), stored + 96)
        .await
        .expect("the replaced one's bytes were released");
    assert_eq!(
        put_device_manifest(storage, &device_manifest(4, 2, &[]), Quota::UNLIMITED).await,
        Err(StorageError::NotFound),
        "no account"
    );

    let previous = storage
        .device_list_entry(&account, seq(2))
        .await
        .expect("read")
        .expect("entry");
    storage
        .append_device_list(
            &device_list_entry(1, Some(&previous), &device_removal(&both)),
            RemovalCheck::EveryEnvelope,
            Quota::UNLIMITED,
        )
        .await
        .expect("removal");
    assert_eq!(
        put(one, u64::MAX).await,
        Err(StorageError::IdentityConflict),
        "immutable once the device is removed"
    );
    put(both.clone(), stored + 96)
        .await
        .expect("the same again changes nothing and costs nothing");
    let device = DeviceId::from_bytes([2; 16]);
    assert_eq!(
        storage.device_manifest_digests(&account, &device).await,
        Ok(Some(both.digests.clone()))
    );
    assert_eq!(
        storage.device_manifest_page(&account, &device, 1, 5).await,
        Ok(Some((2, both.digests[1..].to_vec())))
    );
    assert_eq!(
        storage.device_manifest_page(&account, &device, 3, 5).await,
        Ok(Some((2, Vec::new())))
    );
    let other = DeviceId::from_bytes([1; 16]);
    assert_eq!(
        storage.device_manifest_digests(&account, &other).await,
        Ok(None)
    );
    assert_eq!(
        storage.device_manifest_page(&account, &other, 0, 5).await,
        Ok(None)
    );
}

/// Account 1's roster for project 1, listing account 2, whose list holds
/// device 5 with a real key; in the stream, an envelope that device 5
/// signed, one that names device 5 and is signed by another key, and one of
/// device 1. Returns the first two and device 5's key.
async fn a_member_device_with_envelopes(
    storage: &impl Storage,
) -> (Envelope, Envelope, ed25519_dalek::SigningKey) {
    for n in 1..=2 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    roster(storage, 1, project(1), &[2]).await;
    let key = ed25519_dalek::SigningKey::from_bytes(&[55; 32]);
    let first = device_list_entry(2, None, &add_device(2, 2));
    let second = device_list_entry(
        2,
        Some(&first),
        &DeviceListRecord::Add {
            device_id: DeviceId::from_bytes([5; 16]),
            device_key: DeviceKey::from_bytes(key.verifying_key().to_bytes()),
            time: 1,
        },
    );
    for entry in [&first, &second] {
        storage
            .append_device_list(entry, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
            .await
            .expect("list");
    }
    let signed = signed_envelope(sharing_id(1), project(1), 1, 5, &key);
    let forged = envelope_by(project(1), 2, 5);
    append(
        storage,
        &sharing_id(1),
        &project(1),
        &[
            signed.clone(),
            forged.clone(),
            envelope_by(project(1), 3, 1),
        ],
        None,
    )
    .await
    .expect("append");
    (signed, forged, key)
}

pub async fn a_device_cut_needs_a_manifest_that_lists_the_devices_signed_envelopes(
    storage: &impl Storage,
) {
    let (signed, _forged, _) = a_member_device_with_envelopes(storage).await;
    let append_cut = |manifest: DeviceCutManifest, check: RemovalCheck| async move {
        storage
            .append_roster(
                &roster_record_entry(1, project(1), 3, &device_cut(&manifest)),
                check,
                NO_ROSTER_LIMITS,
            )
            .await
    };
    let listed = device_cut_manifest(1, project(1), 2, 5, &[&signed]);
    for check in [RemovalCheck::EveryEnvelope, RemovalCheck::Returned] {
        assert_eq!(
            append_cut(listed.clone(), check).await,
            Err(StorageError::HeadChanged),
            "no device cut manifest is stored, {check:?}"
        );
    }
    let empty = device_cut_manifest(1, project(1), 2, 5, &[]);
    put_device_cut_manifest(storage, &empty, Quota::UNLIMITED)
        .await
        .expect("put");
    assert_eq!(
        append_cut(empty, RemovalCheck::EveryEnvelope).await,
        Err(StorageError::HeadChanged),
        "the stream holds an envelope that the device signed and the manifest lacks"
    );
    for check in [RemovalCheck::EveryEnvelope, RemovalCheck::Returned] {
        assert_eq!(
            append_cut(listed.clone(), check).await,
            Err(StorageError::HeadChanged),
            "the stored manifest is not the cut's, {check:?}"
        );
    }
    put_device_cut_manifest(storage, &listed, Quota::UNLIMITED)
        .await
        .expect("replace");
    append_cut(listed.clone(), RemovalCheck::EveryEnvelope)
        .await
        .expect("an envelope that names the device and is not its signature need not be listed");
    let roster = storage
        .roster(&sharing_id(1), &project(1))
        .await
        .expect("read")
        .expect("roster");
    assert_eq!(
        roster
            .device_cut(&sharing_id(2), DeviceId::from_bytes([5; 16]))
            .map(|cut| (cut.count, cut.index)),
        Some((1, seq(3)))
    );
    assert_eq!((roster.head(), roster.epoch()), (seq(3), 1));
}

pub async fn a_returned_device_cut_needs_only_its_manifest(storage: &impl Storage) {
    let (signed, _forged, _) = a_member_device_with_envelopes(storage).await;
    let empty = device_cut_manifest(1, project(1), 2, 5, &[]);
    put_device_cut_manifest(storage, &empty, Quota::UNLIMITED)
        .await
        .expect("put");
    let entry = roster_record_entry(1, project(1), 3, &device_cut(&empty));
    assert_eq!(
        storage
            .append_roster(&entry, RemovalCheck::Returned, NO_ROSTER_LIMITS)
            .await,
        Ok(entry),
        "the stream holds an envelope that the device signed and the manifest lacks"
    );
    let roster = storage
        .roster(&sharing_id(1), &project(1))
        .await
        .expect("read")
        .expect("roster");
    assert_eq!(
        roster
            .device_cut(&sharing_id(2), DeviceId::from_bytes([5; 16]))
            .map(|cut| (cut.count, cut.index)),
        Some((0, seq(3)))
    );
    let page = storage
        .read(&sharing_id(1), &project(1), Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("stream");
    assert!(
        page.entries.iter().any(|entry| entry.envelope == signed),
        "the relay keeps the envelope"
    );
}

pub async fn a_device_cut_manifest_is_replaced_until_its_cut_and_then_immutable(
    storage: &impl Storage,
) {
    let (signed, forged, _) = a_member_device_with_envelopes(storage).await;
    // The roster's two entries count 173 and 205 bytes and the envelopes
    // 120; a manifest of two digests counts 96.
    let stored: u64 = 173 + 205 + 120;
    let put = |manifest: DeviceCutManifest, max_bytes: u64| async move {
        let quota = Quota {
            max_bytes,
            max_ops_per_hour: 100,
        };
        put_device_cut_manifest(storage, &manifest, quota).await
    };
    let both = device_cut_manifest(1, project(1), 2, 5, &[&signed, &forged]);
    let one = device_cut_manifest(1, project(1), 2, 5, &[&signed]);
    assert_eq!(
        put(both.clone(), stored + 95).await,
        Err(StorageError::QuotaExceeded),
        "a device cut manifest counts against the owner's bytes"
    );
    put(both.clone(), stored + 96).await.expect("fits");
    put(one.clone(), stored + 96)
        .await
        .expect("a later put replaces it");
    put(both.clone(), stored + 96)
        .await
        .expect("the replaced one's bytes were released");
    assert_eq!(
        put_device_cut_manifest(
            storage,
            &device_cut_manifest(1, project(2), 2, 5, &[]),
            Quota::UNLIMITED
        )
        .await,
        Err(StorageError::NotFound),
        "no roster"
    );

    storage
        .append_roster(
            &roster_record_entry(1, project(1), 3, &device_cut(&both)),
            RemovalCheck::EveryEnvelope,
            NO_ROSTER_LIMITS,
        )
        .await
        .expect("cut");
    assert_eq!(
        put(one, u64::MAX).await,
        Err(StorageError::IdentityConflict),
        "immutable once cut"
    );
    put(both.clone(), stored + 96)
        .await
        .expect("the same again changes nothing");
    let (owner, member, device) = (sharing_id(1), sharing_id(2), DeviceId::from_bytes([5; 16]));
    assert_eq!(
        storage
            .device_cut_digests(&owner, &project(1), &member, &device)
            .await,
        Ok(Some(both.digests.clone()))
    );
    assert_eq!(
        storage
            .device_cut_page(&owner, &project(1), &member, &device, 0, 1)
            .await,
        Ok(Some((2, both.digests[..1].to_vec())))
    );
    assert_eq!(
        storage
            .device_cut_page(&owner, &project(1), &member, &device, 2, 1)
            .await,
        Ok(Some((2, Vec::new())))
    );
    let other = DeviceId::from_bytes([2; 16]);
    assert_eq!(
        storage
            .device_cut_digests(&owner, &project(1), &member, &other)
            .await,
        Ok(None)
    );
    assert_eq!(
        storage
            .device_cut_page(&owner, &project(1), &member, &other, 0, 1)
            .await,
        Ok(None)
    );
}

pub async fn a_push_checked_against_an_old_device_list_stores_nothing(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let at = |head: u64| Charge {
        pusher: sharing_id(1),
        quota: Quota::UNLIMITED,
        max_stream_bytes: None,
        roster_head: None,
        device_list_head: Some(seq(head)),
    };
    let push = |op: u8, head: u64| async move {
        storage
            .append_charged(
                &sharing_id(1),
                &project(1),
                &[envelope(project(1), op)],
                None,
                at(head),
                NOW,
            )
            .await
    };
    push(1, 0).await.expect("no list, so head 0");
    storage
        .append_device_list(
            &device_list_entry(1, None, &add_device(1, 1)),
            RemovalCheck::EveryEnvelope,
            Quota::UNLIMITED,
        )
        .await
        .expect("list");
    assert_eq!(push(2, 0).await, Err(StorageError::DeviceListChanged));
    assert_eq!(
        storage
            .read(&sharing_id(1), &project(1), Sequence::ZERO, 10)
            .await
            .map(|page| page.map_or(0, |page| page.entries.len())),
        Ok(1),
        "nothing was stored"
    );
    push(2, 1).await.expect("the current head");
    assert_eq!(
        push(1, 0).await.map(|entries| entries.len()),
        Ok(1),
        "a retry stores nothing new, so it needs no check"
    );
}

pub async fn a_removal_closes_a_membership_until_the_account_is_added_again(
    storage: &impl Storage,
) {
    for n in 1..=4 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    let stream = project(1);
    roster(storage, 1, stream, &[2, 3]).await;
    let append = |index: u64, record: RosterRecord| async move {
        let entry = roster_record_entry(1, stream, index, &record);
        storage
            .append_roster(&entry, RemovalCheck::EveryEnvelope, NO_ROSTER_LIMITS)
            .await
    };
    let chain = || async {
        storage
            .roster(&sharing_id(1), &stream)
            .await
            .expect("read")
            .expect("roster")
    };
    let current = |account: u8| async move {
        storage
            .is_current_member(&sharing_id(1), &stream, &sharing_id(account))
            .await
            .expect("query")
    };
    let listed = |account: u8| async move {
        storage
            .roster_lists(&sharing_id(1), &stream, &sharing_id(account))
            .await
            .expect("query")
    };
    let co_members = |a: u8, b: u8| async move {
        storage
            .are_co_members(&sharing_id(a), &sharing_id(b))
            .await
            .expect("query")
    };

    let removed = append(4, removal(2, 2)).await.expect("removal");
    let roster = chain().await;
    assert_eq!(roster.head(), seq(4));
    assert_eq!(roster.head_hash(), removed.chain_hash().expect("version 1"));
    assert_eq!(roster.epoch(), 2);
    assert_eq!(
        roster.removals(),
        [RosterRemoval {
            account_id: sharing_id(2),
            new_epoch: 2,
            index: seq(4),
        }]
    );
    assert!(!roster.is_current_member(&sharing_id(2)));
    assert_eq!(roster.uncut_epoch(), Some(1));
    for (account, is_current, is_listed) in [
        (1, true, true),
        (2, false, true),
        (3, true, true),
        (4, false, false),
    ] {
        assert_eq!(current(account).await, is_current, "account {account}");
        assert_eq!(listed(account).await, is_listed, "account {account}");
    }
    // A current member reaches the devices of every account the roster has
    // listed; a removed one reaches no one's.
    for (a, b, expected) in [
        (3, 2, true),
        (1, 2, true),
        (2, 3, false),
        (2, 1, false),
        (1, 3, true),
    ] {
        assert_eq!(co_members(a, b).await, expected, "{a} and {b}");
    }
    // An account the owner's roster has ever listed may still look up the
    // owner's devices, and no other account's; one never listed may not.
    for (owner, account, expected) in [
        (1, 2, true),
        (1, 3, true),
        (3, 2, false),
        (2, 3, false),
        (1, 4, false),
    ] {
        assert_eq!(
            storage
                .owner_has_listed(&sharing_id(owner), &sharing_id(account))
                .await,
            Ok(expected),
            "{owner} has listed {account}"
        );
    }
    assert_eq!(
        storage
            .roster_devices(&sharing_id(1), &stream, &device(2, 2).device_id)
            .await
            .map(|devices| devices.len()),
        Ok(1),
        "a removed account's device still verifies what it signed"
    );

    let empty = manifest(1, stream, 1, &[]);
    put_manifest(storage, &empty).await.expect("manifest");
    append(5, cut(&empty)).await.expect("cut");
    let roster = chain().await;
    assert_eq!(roster.uncut_epoch(), None);
    assert_eq!(
        roster.cuts(),
        [RosterCut {
            epoch: 1,
            count: 0,
            manifest_hash: manifest_hash(sharing_id(1), stream, 1, &[]),
            index: seq(5),
        }]
    );

    // The same account key and person ID as before.
    let (_, again) = roster_entry(1, stream, 6, 2, 2);
    append(
        6,
        RosterRecord::Member {
            account_id: again.account_id,
            account_key: again.account_key,
            person_id: again.person_id,
            epoch: 2,
        },
    )
    .await
    .expect("added again");
    let roster = chain().await;
    assert_eq!(roster.accounts().len(), 4, "listed once for each entry");
    assert_eq!(
        roster.membership(&sharing_id(2)),
        [
            MembershipRange {
                first: 1,
                last: Some(1)
            },
            MembershipRange {
                first: 2,
                last: None
            },
        ]
    );
    assert!(current(2).await);
    assert!(co_members(2, 3).await);
}

pub async fn a_removal_deletes_the_invitations_waiting_for_the_removed_account(
    storage: &impl Storage,
) {
    for n in 1..=3 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    roster(storage, 1, project(1), &[2, 3]).await;
    let sent = |to: u8, stream: StreamId, id: u8| Invitation {
        from: sharing_id(1),
        to: sharing_id(to),
        ..invitation(1, to, stream, id, 40)
    };
    for invitation in [
        sent(2, project(1), 1),
        sent(3, project(1), 2),
        sent(2, project(2), 3),
    ] {
        storage
            .post_invitation(&invitation, NO_MAILBOX_LIMITS)
            .await
            .expect("post");
    }
    let held = |account: u8| async move {
        storage
            .mailbox(&sharing_id(account), None, 100)
            .await
            .expect("mailbox")
            .iter()
            .map(|invitation| invitation.id.as_bytes()[0])
            .collect::<Vec<_>>()
    };

    let update = |to: u8, stream: StreamId, epoch: u32, id: u8| KeyUpdate {
        from: sharing_id(1),
        to: sharing_id(to),
        ..key_update(1, to, stream, epoch, id, 93)
    };
    for update in [
        update(2, project(1), 2, 1),
        update(2, project(1), 3, 2),
        update(3, project(1), 2, 3),
        update(2, project(2), 2, 4),
    ] {
        storage
            .post_key_update(&update, NO_KEY_UPDATE_LIMITS)
            .await
            .expect("post");
    }
    let updates = |account: u8| async move {
        storage
            .key_updates(&sharing_id(account), None, 100)
            .await
            .expect("key updates")
            .iter()
            .map(|update| update.id.as_bytes()[0])
            .collect::<Vec<_>>()
    };

    storage
        .append_roster(
            &roster_record_entry(1, project(1), 4, &removal(2, 2)),
            RemovalCheck::EveryEnvelope,
            NO_ROSTER_LIMITS,
        )
        .await
        .expect("removal");

    assert_eq!(
        held(2).await,
        [3],
        "only the removed account's, for the project"
    );
    assert_eq!(held(3).await, [2]);
    assert_eq!(updates(2).await, [4], "and its key updates");
    assert_eq!(updates(3).await, [3]);
    // A post that the API checked before the removal was stored.
    assert_eq!(
        storage
            .post_invitation(&sent(2, project(1), 5), NO_MAILBOX_LIMITS)
            .await,
        Err(StorageError::NotFound)
    );
    assert_eq!(
        storage
            .post_key_update(&update(2, project(1), 2, 6), NO_KEY_UPDATE_LIMITS)
            .await,
        Err(StorageError::NotFound)
    );
    // Entries 1 to 3 count 173 + 2 * 205 bytes, the removal 157, each
    // invitation left 1273 and each key update 1362: the deleted ones' bytes
    // were released.
    let stored = 173 + 2 * 205 + 157 + 2 * invitation_bytes(40) + 2 * key_update_bytes(93);
    let limits = MailboxQuota {
        quota: Quota {
            max_bytes: stored + invitation_bytes(40),
            max_ops_per_hour: 100,
        },
        max_invitations: 100,
    };
    storage
        .post_invitation(&sent(3, project(3), 4), limits)
        .await
        .expect("the released bytes are free");
}

/// A key update from account `from` to account `to` for `stream` at `epoch`,
/// with ID `id` and a ciphertext of `length` bytes. Storage checks no
/// signature.
pub fn key_update(
    from: u8,
    to: u8,
    stream: StreamId,
    epoch: u32,
    id: u8,
    length: usize,
) -> KeyUpdate {
    KeyUpdate {
        v: 1,
        id: KeyUpdateId::from_bytes([id; 32]),
        from: account_id(from),
        to: account_id(to),
        stream,
        epoch,
        alg: KemAlg::X_WING,
        kem_key: KemKeyHash::from_bytes([id; 32]),
        device: DeviceId::from_bytes([from; 16]),
        kem_ct: KemCiphertext::try_from(vec![id; 1120]).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(vec![id; length]).expect("ciphertext"),
        sig: KeyUpdateSignature::from_bytes([id; 64]),
    }
}

/// What a key update with a ciphertext of `length` bytes counts against its
/// sender: ID, epoch, alg, key hash, device, key encapsulation, ciphertext
/// and signature.
pub fn key_update_bytes(length: u64) -> u64 {
    32 + 4 + 1 + 32 + 16 + 1120 + length + 64
}

pub const NO_KEY_UPDATE_LIMITS: KeyUpdateQuota = KeyUpdateQuota {
    quota: Quota::UNLIMITED,
    max_key_updates: u32::MAX,
};

async fn key_update_ids(storage: &impl Storage, account: u8) -> Vec<u8> {
    storage
        .key_updates(&account_id(account), None, 100)
        .await
        .expect("key updates")
        .iter()
        .map(|update| update.id.as_bytes()[0])
        .collect()
}

pub async fn key_updates_keep_one_per_sender_stream_recipient_and_epoch(storage: &impl Storage) {
    for n in 1..=3 {
        create(storage, &new_account(n)).await.expect("create");
    }
    let post = |update: KeyUpdate| async move {
        storage.post_key_update(&update, NO_KEY_UPDATE_LIMITS).await
    };
    let first = key_update(1, 2, project(1), 2, 10, 93);

    assert_eq!(post(first.clone()).await, Ok(first.clone()));
    assert_eq!(post(first.clone()).await, Ok(first.clone()), "posted again");
    assert_eq!(
        post(key_update(1, 2, project(1), 2, 10, 100)).await,
        Ok(first.clone()),
        "the same identity returns the stored key update"
    );
    let replacement = key_update(1, 2, project(1), 2, 20, 93);
    assert_eq!(post(replacement.clone()).await, Ok(replacement));
    assert_eq!(key_update_ids(storage, 2).await, [20], "replaced");
    let next_epoch = key_update(1, 2, project(1), 3, 30, 93);
    assert_eq!(post(next_epoch.clone()).await, Ok(next_epoch.clone()));
    assert_eq!(
        post(key_update(3, 2, project(3), 2, 30, 93)).await,
        Err(StorageError::IdentityConflict),
        "another sender's ID"
    );
    let theirs = key_update(3, 2, project(3), 2, 5, 93);
    assert_eq!(post(theirs.clone()).await, Ok(theirs.clone()));
    assert_eq!(key_update_ids(storage, 2).await, [5, 20, 30], "in ID order");
    assert_eq!(
        storage
            .key_updates(&account_id(2), Some(&KeyUpdateId::from_bytes([5; 32])), 1)
            .await
            .map(|updates| updates.len()),
        Ok(1)
    );
    assert_eq!(key_update_ids(storage, 1).await, Vec::<u8>::new());
    assert_eq!(
        mailbox_ids(storage, 2).await,
        Vec::<u8>::new(),
        "never in the mailbox"
    );

    // Only the recipient deletes, and an unknown ID succeeds.
    let id = KeyUpdateId::from_bytes([20; 32]);
    assert_eq!(storage.delete_key_update(&account_id(3), &id).await, Ok(()));
    assert_eq!(key_update_ids(storage, 2).await, [5, 20, 30]);
    for _ in 0..2 {
        assert_eq!(storage.delete_key_update(&account_id(2), &id).await, Ok(()));
    }
    assert_eq!(key_update_ids(storage, 2).await, [5, 30]);

    assert_eq!(
        post(key_update(1, 9, project(1), 2, 40, 93)).await,
        Err(StorageError::NotFound),
        "the recipient must exist"
    );
    assert_eq!(
        post(key_update(9, 2, project(1), 2, 41, 93)).await,
        Err(StorageError::NotFound),
        "the sender must exist"
    );
}

pub async fn key_updates_count_against_the_sender_and_are_capped(storage: &impl Storage) {
    for n in 1..=4 {
        create(storage, &new_account(n)).await.expect("create");
    }
    let limits = KeyUpdateQuota {
        quota: Quota {
            max_bytes: key_update_bytes(100),
            max_ops_per_hour: 100,
        },
        max_key_updates: 2,
    };
    let post = |update: KeyUpdate| async move { storage.post_key_update(&update, limits).await };

    post(key_update(1, 2, project(1), 2, 1, 60))
        .await
        .expect("fits");
    assert_eq!(
        post(key_update(1, 3, project(1), 2, 2, 41)).await,
        Err(StorageError::QuotaExceeded),
        "the sender's bytes are used"
    );
    post(key_update(1, 2, project(1), 2, 3, 100))
        .await
        .expect("a replacement is charged the difference");
    post(key_update(1, 2, project(1), 2, 4, 40))
        .await
        .expect("a smaller replacement releases bytes");
    storage
        .delete_key_update(&account_id(2), &KeyUpdateId::from_bytes([4; 32]))
        .await
        .expect("delete");
    post(key_update(1, 3, project(1), 2, 5, 100))
        .await
        .expect("a deleted key update releases its bytes");

    let roomy = KeyUpdateQuota {
        max_key_updates: 2,
        ..NO_KEY_UPDATE_LIMITS
    };
    let post = |update: KeyUpdate| async move { storage.post_key_update(&update, roomy).await };
    post(key_update(1, 2, project(1), 2, 7, 40))
        .await
        .expect("second");
    assert_eq!(
        post(key_update(1, 4, project(1), 2, 8, 40)).await,
        Err(StorageError::QuotaExceeded),
        "two at most"
    );
    post(key_update(1, 2, project(1), 2, 9, 40))
        .await
        .expect("a replacement needs no room");
}

/// The owner's project 1 shared with accounts 2 and 3 at epoch 1, holding
/// two envelopes of epoch 1, and account 2 removed: epoch 1 waits for its
/// cut. Returns the two envelopes.
async fn a_closed_epoch(storage: &impl Storage) -> [Envelope; 2] {
    for n in 1..=3 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    roster(storage, 1, project(1), &[2, 3]).await;
    let held = [envelope(project(1), 1), envelope(project(1), 2)];
    append(storage, &sharing_id(1), &project(1), &held, None)
        .await
        .expect("append");
    storage
        .append_roster(
            &roster_record_entry(1, project(1), 4, &removal(2, 2)),
            RemovalCheck::EveryEnvelope,
            NO_ROSTER_LIMITS,
        )
        .await
        .expect("removal");
    held
}

pub async fn a_cut_needs_a_manifest_that_lists_its_epoch(storage: &impl Storage) {
    let [first, second] = a_closed_epoch(storage).await;
    let append_cut = |manifest: CutManifest, check: RemovalCheck| async move {
        storage
            .append_roster(
                &roster_record_entry(1, project(1), 5, &cut(&manifest)),
                check,
                NO_ROSTER_LIMITS,
            )
            .await
    };
    let both = manifest(1, project(1), 1, &[&first, &second]);
    for check in [RemovalCheck::EveryEnvelope, RemovalCheck::Returned] {
        assert_eq!(
            append_cut(both.clone(), check).await,
            Err(StorageError::HeadChanged),
            "no manifest is stored, {check:?}"
        );
    }
    let partial = manifest(1, project(1), 1, &[&first]);
    put_manifest(storage, &partial).await.expect("put");
    assert_eq!(
        append_cut(partial, RemovalCheck::EveryEnvelope).await,
        Err(StorageError::HeadChanged),
        "the stream holds an envelope that the manifest lacks"
    );
    for check in [RemovalCheck::EveryEnvelope, RemovalCheck::Returned] {
        assert_eq!(
            append_cut(both.clone(), check).await,
            Err(StorageError::HeadChanged),
            "the stored manifest is not the cut's, {check:?}"
        );
    }
    let lost = envelope(project(1), 3);
    let more = manifest(1, project(1), 1, &[&first, &second, &lost]);
    put_manifest(storage, &more).await.expect("replace");
    append_cut(more, RemovalCheck::EveryEnvelope)
        .await
        .expect("a manifest may list more");
}

pub async fn a_returned_cut_needs_only_its_manifest(storage: &impl Storage) {
    let [first, second] = a_closed_epoch(storage).await;
    let partial = manifest(1, project(1), 1, &[&first]);
    put_manifest(storage, &partial).await.expect("put");
    let entry = roster_record_entry(1, project(1), 5, &cut(&partial));
    assert_eq!(
        storage
            .append_roster(&entry, RemovalCheck::Returned, NO_ROSTER_LIMITS)
            .await,
        Ok(entry),
        "the stream holds an envelope that the manifest lacks"
    );
    let page = storage
        .read(&sharing_id(1), &project(1), Sequence::ZERO, 10)
        .await
        .expect("read")
        .expect("stream");
    assert!(
        page.entries.iter().any(|entry| entry.envelope == second),
        "the relay keeps the envelope"
    );
}

pub async fn a_manifest_is_replaced_until_its_cut_and_then_immutable(storage: &impl Storage) {
    let [first, second] = a_closed_epoch(storage).await;
    // Entries 1 to 3 count 173 + 2 * 205 bytes, the removal 157 and the
    // envelopes 80; a manifest of two digests counts 96.
    let stored: u64 = 173 + 2 * 205 + 157 + 80;
    let put = |manifest: CutManifest, max_bytes: u64| async move {
        let quota = Quota {
            max_bytes,
            max_ops_per_hour: 100,
        };
        let hash = manifest.hash().expect("version 1");
        storage.put_cut_manifest(&manifest, hash, quota).await
    };
    let both = manifest(1, project(1), 1, &[&first, &second]);
    let one = manifest(1, project(1), 1, &[&first]);
    assert_eq!(
        put(both.clone(), stored + 95).await,
        Err(StorageError::QuotaExceeded),
        "a manifest counts against the owner's bytes"
    );
    put(both.clone(), stored + 96).await.expect("fits");
    put(one.clone(), stored + 96)
        .await
        .expect("a later put replaces it");
    put(both.clone(), stored + 96)
        .await
        .expect("the replaced one's bytes were released");
    assert_eq!(
        storage
            .put_cut_manifest(
                &manifest(4, project(1), 1, &[]),
                manifest_hash(sharing_id(4), project(1), 1, &[]),
                Quota::UNLIMITED
            )
            .await,
        Err(StorageError::NotFound),
        "no roster"
    );

    storage
        .append_roster(
            &roster_record_entry(1, project(1), 5, &cut(&both)),
            RemovalCheck::EveryEnvelope,
            NO_ROSTER_LIMITS,
        )
        .await
        .expect("cut");
    assert_eq!(
        put(one, u64::MAX).await,
        Err(StorageError::IdentityConflict),
        "immutable once cut"
    );
    put(both.clone(), stored + 96)
        .await
        .expect("the same again changes nothing");
    assert_eq!(
        storage.cut_digests(&sharing_id(1), &project(1), 1).await,
        Ok(Some(both.digests.clone()))
    );
    assert_eq!(
        storage.cut_digests(&sharing_id(1), &project(1), 2).await,
        Ok(None)
    );
}

pub async fn a_manifest_is_read_in_pages(storage: &impl Storage) {
    let [first, second] = a_closed_epoch(storage).await;
    let lost = envelope(project(1), 3);
    let all = manifest(1, project(1), 1, &[&first, &second, &lost]);
    put_manifest(storage, &all).await.expect("put");
    let page = |after: u64, limit: u32| async move {
        storage
            .cut_page(&sharing_id(1), &project(1), 1, after, limit)
            .await
            .expect("read")
    };
    assert_eq!(page(0, 2).await, Some((3, all.digests[..2].to_vec())));
    assert_eq!(page(2, 2).await, Some((3, all.digests[2..].to_vec())));
    assert_eq!(page(3, 2).await, Some((3, Vec::new())));
    assert_eq!(page(9, 2).await, Some((3, Vec::new())));
    assert_eq!(
        storage.cut_page(&sharing_id(1), &project(1), 2, 0, 2).await,
        Ok(None)
    );
}

pub async fn a_push_checked_against_an_old_roster_stores_nothing(storage: &impl Storage) {
    for n in 1..=2 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    roster(storage, 1, project(1), &[2]).await;
    let at = |head: u64| Charge {
        pusher: sharing_id(2),
        quota: Quota::UNLIMITED,
        max_stream_bytes: None,
        roster_head: Some(seq(head)),
        device_list_head: None,
    };
    let push = |op: u8, head: u64| async move {
        storage
            .append_charged(
                &sharing_id(1),
                &project(1),
                &[envelope(project(1), op)],
                None,
                at(head),
                NOW,
            )
            .await
    };
    assert_eq!(push(1, 1).await, Err(StorageError::HeadChanged));
    assert_eq!(
        storage
            .read(&sharing_id(1), &project(1), Sequence::ZERO, 10)
            .await
            .map(|page| page.map_or(0, |page| page.entries.len())),
        Ok(0),
        "nothing was stored"
    );
    push(1, 2).await.expect("the current head");
    assert_eq!(
        push(1, 1).await.map(|entries| entries.len()),
        Ok(1),
        "a retry stores nothing new, so it needs no check"
    );
    assert_eq!(
        storage
            .append_charged(
                &sharing_id(1),
                &project(2),
                &[envelope(project(2), 1)],
                None,
                at(1),
                NOW,
            )
            .await,
        Err(StorageError::HeadChanged),
        "a stream with no roster"
    );
}

/// The state that [`a_migrated_roster_keeps_its_members`] checks after the
/// schema is taken back to before removal and upgraded again.
pub async fn a_roster_from_before_removal(storage: &impl Storage) {
    for n in 1..=3 {
        create(storage, &sharing_account(n)).await.expect("create");
    }
    roster(storage, 1, project(1), &[2, 3]).await;
}

pub async fn a_migrated_roster_keeps_its_members(storage: &impl Storage) {
    for account in 1..=3 {
        assert_eq!(
            storage
                .is_current_member(&sharing_id(1), &project(1), &sharing_id(account))
                .await,
            Ok(true),
            "account {account}"
        );
    }
    storage
        .append_roster(
            &roster_record_entry(1, project(1), 4, &removal(2, 2)),
            RemovalCheck::EveryEnvelope,
            NO_ROSTER_LIMITS,
        )
        .await
        .expect("removal");
    assert_eq!(
        storage
            .is_current_member(&sharing_id(1), &project(1), &sharing_id(2))
            .await,
        Ok(false)
    );
    let roster = storage
        .roster(&sharing_id(1), &project(1))
        .await
        .expect("read")
        .expect("roster");
    assert_eq!((roster.head(), roster.epoch()), (seq(4), 2));
    // The tables of manifests and key updates exist.
    let empty = manifest(1, project(1), 1, &[]);
    put_manifest(storage, &empty).await.expect("manifest");
    storage
        .append_roster(
            &roster_record_entry(1, project(1), 5, &cut(&empty)),
            RemovalCheck::EveryEnvelope,
            NO_ROSTER_LIMITS,
        )
        .await
        .expect("cut");
    let update = KeyUpdate {
        from: sharing_id(1),
        to: sharing_id(3),
        ..key_update(1, 3, project(1), 3, 1, 93)
    };
    storage
        .post_key_update(&update, NO_KEY_UPDATE_LIMITS)
        .await
        .expect("key update");
}

/// A charge to `pusher` with no account limits, for a stream that may hold at
/// most `max` bytes.
pub fn limited_to(pusher: u8, max: u64) -> Charge {
    Charge {
        pusher: account_id(pusher),
        quota: Quota::UNLIMITED,
        max_stream_bytes: Some(max),
        roster_head: None,
        device_list_head: None,
    }
}

/// Accounts 1 and 2 push to each other's shared streams at once, through two
/// instances, each charging its pusher: every append commits, with no
/// deadlock, and every charge is counted.
pub async fn cross_pushes<S: Storage + Clone + 'static>(first: S, second: S) {
    for n in 1..=2 {
        create(&first, &new_account(n)).await.expect("create");
    }
    let quota = Quota {
        max_bytes: u64::MAX,
        max_ops_per_hour: 120,
    };
    let push = |storage: S, owner: u8, pusher: u8| async move {
        let stream = project(owner);
        for op in 0..60 {
            let batch = [envelope(stream, pusher * 70 + op)];
            let charge = Charge {
                pusher: account_id(pusher),
                quota,
                max_stream_bytes: Some(u64::MAX),
                roster_head: None,
                device_list_head: None,
            };
            storage
                .append_charged(&account_id(owner), &stream, &batch, None, charge, NOW)
                .await
                .expect("concurrent append");
        }
    };
    let (a, b, c, d) = tokio::join!(
        tokio::spawn(push(first.clone(), 1, 2)),
        tokio::spawn(push(second.clone(), 2, 1)),
        tokio::spawn(push(first.clone(), 2, 2)),
        tokio::spawn(push(second.clone(), 1, 1)),
    );
    for task in [a, b, c, d] {
        task.expect("task");
    }
    for owner in 1..=2 {
        let page = first
            .read(&account_id(owner), &project(owner), Sequence::ZERO, 1000)
            .await
            .expect("read")
            .expect("stream");
        assert_eq!(page.entries.len(), 120);
    }
    // Each account pushed 120 ops this hour, its limit.
    for pusher in 1..=2 {
        let charge = Charge {
            pusher: account_id(pusher),
            quota,
            max_stream_bytes: None,
            roster_head: None,
            device_list_head: None,
        };
        let stream = project(3);
        assert_eq!(
            first
                .append_charged(
                    &account_id(1),
                    &stream,
                    &[envelope(stream, 1)],
                    None,
                    charge,
                    NOW
                )
                .await,
            Err(StorageError::QuotaExceeded),
            "account {pusher}"
        );
    }
}

/// Accounts 1 and 2 post invitations to each other, and delete them, at once
/// through two instances: every post and deletion commits, with no deadlock.
pub async fn cross_invitations<S: Storage + Clone + 'static>(first: S, second: S) {
    for n in 1..=2 {
        create(&first, &new_account(n)).await.expect("create");
    }
    let post = |storage: S, from: u8, to: u8| async move {
        for id in 0..40 {
            let sent = invitation(from, to, project(id), from * 50 + id, 40);
            storage
                .post_invitation(&sent, NO_MAILBOX_LIMITS)
                .await
                .expect("concurrent post");
            if id % 2 == 0 {
                storage
                    .delete_invitation(&account_id(to), &sent.id)
                    .await
                    .expect("concurrent delete");
            }
        }
    };
    let (a, b) = tokio::join!(
        tokio::spawn(post(first.clone(), 1, 2)),
        tokio::spawn(post(second.clone(), 2, 1)),
    );
    a.expect("task");
    b.expect("task");
    for account in 1..=2 {
        let mailbox = first
            .mailbox(&account_id(account), None, 100)
            .await
            .expect("mailbox");
        assert_eq!(mailbox.len(), 20);
    }
}

/// The type `01` record that adds device `n` with key `key`.
pub fn add_device(n: u8, key: u8) -> DeviceListRecord {
    DeviceListRecord::Add {
        device_id: DeviceId::from_bytes([n; 16]),
        device_key: DeviceKey::from_bytes([key; 32]),
        time: 1,
    }
}

/// The entry of `account`'s device list that follows `previous` and holds
/// `record`. Storage checks no signature, so `sig` is filler.
pub fn device_list_entry(
    account: u8,
    previous: Option<&DeviceListEntry>,
    record: &DeviceListRecord,
) -> DeviceListEntry {
    DeviceListEntry {
        v: 1,
        account: sharing_id(account),
        index: seq(previous.map_or(0, |entry| entry.index.get()) + 1),
        prev: previous.map_or(DeviceListHash::ZERO, |entry| {
            entry.chain_hash().expect("version 1")
        }),
        record: record.encode(),
        sig: DeviceListSignature::from_bytes([7; 64]),
    }
}

/// A session of `account`'s device `device`, with token digest `[token; 32]`.
pub async fn session_of(storage: &impl Storage, account: SyncAccountId, device: u8, token: u8) {
    let authorization = challenge_for(storage, Action::Session, device).await;
    storage
        .create_session(
            &NewSession {
                token_digest: [token; 32],
                account,
                device: DeviceId::from_bytes([device; 16]),
                expires_at: NOW + 900,
            },
            &authorization,
        )
        .await
        .expect("session");
}

pub async fn a_device_list_is_appended_in_order_and_read_back(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    create(storage, &sharing_account(2)).await.expect("create");
    let account = sharing_id(1);
    let unlisted = device(3, 3);
    storage
        .register_device_record(&account, &unlisted, 100)
        .await
        .expect("register");
    assert_eq!(storage.device_list(&account).await, Ok(None));
    assert_eq!(
        storage.device_list_page(&account, Sequence::ZERO, 10).await,
        Ok(None)
    );
    assert_eq!(
        storage.device_standing(&account, &unlisted.device_id).await,
        Ok(ListStanding::NoList)
    );

    let first = device_list_entry(1, None, &add_device(1, 1));
    // Device 9 is not enrolled: the entry enrolls it, with no certificate.
    let second = device_list_entry(1, Some(&first), &add_device(9, 9));
    for entry in [&first, &second] {
        assert_eq!(
            storage
                .append_device_list(entry, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
                .await
                .as_ref(),
            Ok(entry)
        );
    }
    assert_eq!(
        storage
            .append_device_list(&first, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
            .await,
        Ok(first.clone()),
        "a replayed entry changes nothing"
    );
    let other = device_list_entry(1, None, &add_device(3, 3));
    for refused in [
        &other,
        &device_list_entry(1, Some(&second), &add_device(4, 4)),
    ] {
        let mut refused = refused.clone();
        if refused.index.get() == 3 {
            refused.index = seq(4);
        }
        assert_eq!(
            storage
                .append_device_list(&refused, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
                .await,
            Err(StorageError::HeadChanged),
            "another entry at a stored index, or one past the next"
        );
    }

    let page = storage
        .device_list_page(&account, Sequence::ZERO, 10)
        .await
        .expect("page")
        .expect("list");
    assert_eq!(
        (page.head, page.entries),
        (seq(2), vec![first.clone(), second.clone()])
    );
    assert_eq!(
        storage
            .device_list_page(&account, seq(1), 1)
            .await
            .map(|page| page.map(|page| page.entries)),
        Ok(Some(vec![second.clone()]))
    );
    assert_eq!(
        storage.device_list_entry(&account, seq(2)).await,
        Ok(Some(second.clone()))
    );
    assert_eq!(storage.device_list_entry(&account, seq(3)).await, Ok(None));
    let list = storage
        .device_list(&account)
        .await
        .expect("list")
        .expect("a list");
    assert_eq!(list.head(), seq(2));
    assert_eq!(list.head_hash(), second.chain_hash().expect("version 1"));
    assert_eq!(list.devices().len(), 2);

    let listed = DeviceId::from_bytes([9; 16]);
    for (account, device, standing) in [
        (
            account,
            device(1, 1).device_id,
            ListStanding::Listed(DeviceState::Live),
        ),
        (account, listed, ListStanding::Listed(DeviceState::Live)),
        (account, unlisted.device_id, ListStanding::NotListed),
        (sharing_id(2), device(2, 2).device_id, ListStanding::NoList),
    ] {
        assert_eq!(
            storage.device_standing(&account, &device).await,
            Ok(standing)
        );
    }

    // Enrolled by the list: it has a key and no certificate, so it is not
    // among the devices with certificates until it registers with one.
    assert_eq!(
        storage.device_key(&account, &listed).await,
        Ok(Some(DeviceKey::from_bytes([9; 32])))
    );
    assert_eq!(storage.device(&account, &listed).await, Ok(None));
    assert_eq!(
        storage
            .list_devices(&account, None, 10)
            .await
            .map(|devices| devices.len()),
        Ok(2)
    );
    let certified = device(9, 9);
    assert_eq!(
        storage
            .register_device_record(&account, &certified, 100)
            .await,
        Ok(Registered::Existing)
    );
    assert_eq!(storage.device(&account, &listed).await, Ok(Some(certified)));
    assert_eq!(
        storage
            .register_device_record(&account, &device(9, 10), 100)
            .await,
        Err(StorageError::IdentityConflict),
        "and never with another key"
    );
}

pub async fn a_device_list_entry_never_rebinds_a_device_or_key(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    create(storage, &sharing_account(2)).await.expect("create");
    let first = device_list_entry(1, None, &add_device(1, 1));
    storage
        .append_device_list(&first, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
        .await
        .expect("first");
    for record in [
        // Device 1 is enrolled with key 1.
        add_device(1, 5),
        // Key 2 is the key of account 2's device.
        add_device(5, 2),
    ] {
        let entry = device_list_entry(1, Some(&first), &record);
        assert_eq!(
            storage
                .append_device_list(&entry, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
                .await,
            Err(StorageError::IdentityConflict)
        );
    }
    assert_eq!(
        storage
            .device_list_page(&sharing_id(1), Sequence::ZERO, 10)
            .await
            .map(|page| page.map(|page| page.head)),
        Ok(Some(seq(1))),
        "nothing is stored"
    );
    assert_eq!(
        storage
            .device_key(&sharing_id(1), &DeviceId::from_bytes([5; 16]))
            .await,
        Ok(None)
    );
}

pub async fn a_retirement_ends_sessions_and_a_removal_needs_its_manifest(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let account = sharing_id(1);
    let first = device_list_entry(1, None, &add_device(1, 1));
    storage
        .append_device_list(&first, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
        .await
        .expect("first");
    session_of(storage, account, 1, 40).await;
    assert_eq!(
        storage.session(&[40; 32], NOW).await,
        Ok(Some((account, device(1, 1).device_id)))
    );

    let removal = DeviceListRecord::Remove {
        device_id: device(1, 1).device_id,
        time: 2,
        count: 0,
        manifest_hash: tracker_proto::ManifestHash::from_bytes([0; 32]),
    };
    assert_eq!(
        storage
            .append_device_list(
                &device_list_entry(1, Some(&first), &removal),
                RemovalCheck::EveryEnvelope,
                Quota::UNLIMITED
            )
            .await,
        Err(StorageError::HeadChanged),
        "no device manifest is stored"
    );
    assert_eq!(
        storage.session(&[40; 32], NOW).await,
        Ok(Some((account, device(1, 1).device_id))),
        "and nothing changed"
    );

    let retirement = DeviceListRecord::Retire {
        device_id: device(1, 1).device_id,
        time: 2,
    };
    storage
        .append_device_list(
            &device_list_entry(1, Some(&first), &retirement),
            RemovalCheck::EveryEnvelope,
            Quota::UNLIMITED,
        )
        .await
        .expect("retire");
    assert_eq!(storage.session(&[40; 32], NOW).await, Ok(None));
    assert_eq!(
        storage
            .device_standing(&account, &device(1, 1).device_id)
            .await,
        Ok(ListStanding::Listed(DeviceState::Retired))
    );
    // A session is still issued to the retired device.
    session_of(storage, account, 1, 41).await;
    assert_eq!(
        storage.session(&[41; 32], NOW).await,
        Ok(Some((account, device(1, 1).device_id)))
    );
}

pub async fn device_list_entries_count_against_stored_bytes(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let first = device_list_entry(1, None, &add_device(1, 1));
    // Index, prev, a record of 57 bytes and the signature.
    let entry_bytes = 8 + 32 + 57 + 64;
    let quota = Quota {
        max_bytes: entry_bytes,
        max_ops_per_hour: u64::MAX,
    };
    storage
        .append_device_list(&first, RemovalCheck::EveryEnvelope, quota)
        .await
        .expect("the first fits");
    assert_eq!(
        storage
            .append_device_list(
                &device_list_entry(1, Some(&first), &add_device(2, 7)),
                RemovalCheck::EveryEnvelope,
                quota
            )
            .await,
        Err(StorageError::QuotaExceeded)
    );
    assert_eq!(
        storage
            .append_device_list(&first, RemovalCheck::EveryEnvelope, quota)
            .await,
        Ok(first),
        "a replay costs nothing"
    );
}

pub async fn concurrent_device_list_appends_keep_one(storage: &impl Storage) {
    create(storage, &sharing_account(1)).await.expect("create");
    let ours = device_list_entry(1, None, &add_device(1, 1));
    let theirs = device_list_entry(1, None, &add_device(8, 8));

    let (a, b) = tokio::join!(
        storage.append_device_list(&ours, RemovalCheck::EveryEnvelope, Quota::UNLIMITED),
        storage.append_device_list(&theirs, RemovalCheck::EveryEnvelope, Quota::UNLIMITED)
    );

    let winner = match (a, b) {
        (Ok(won), Err(StorageError::HeadChanged)) | (Err(StorageError::HeadChanged), Ok(won)) => {
            won
        }
        other => panic!("one append should win and one lose: {other:?}"),
    };
    assert_eq!(
        storage
            .device_list_page(&sharing_id(1), Sequence::ZERO, 10)
            .await
            .map(|page| page.map(|page| page.entries)),
        Ok(Some(vec![winner]))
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
            a_key_bundle_only_grows,
            a_key_bundle_counts_against_stored_bytes,
            concurrent_key_bundle_puts_keep_one,
            a_device_record_registers_without_a_challenge,
            a_roster_is_appended_in_order_and_read_back,
            a_roster_append_checks_the_head,
            concurrent_roster_appends_keep_one,
            accounts_on_one_roster_are_co_members,
            roster_entries_count_against_the_owner_and_rosters_are_capped,
            a_mailbox_keeps_one_invitation_per_sender_stream_and_recipient,
            invitations_count_against_the_sender_and_are_capped,
            concurrent_posts_of_one_id_keep_one,
            a_shared_append_charges_bytes_to_the_owner_and_ops_to_the_pusher,
            a_shared_streams_bytes_are_limited,
            roster_devices_are_found_among_the_rosters_accounts,
            a_removal_closes_a_membership_until_the_account_is_added_again,
            a_removal_deletes_the_invitations_waiting_for_the_removed_account,
            key_updates_keep_one_per_sender_stream_recipient_and_epoch,
            key_updates_count_against_the_sender_and_are_capped,
            a_cut_needs_a_manifest_that_lists_its_epoch,
            a_returned_cut_needs_only_its_manifest,
            a_manifest_is_replaced_until_its_cut_and_then_immutable,
            a_manifest_is_read_in_pages,
            a_push_checked_against_an_old_roster_stores_nothing,
            a_device_list_is_appended_in_order_and_read_back,
            a_device_list_entry_never_rebinds_a_device_or_key,
            a_retirement_ends_sessions_and_a_removal_needs_its_manifest,
            device_list_entries_count_against_stored_bytes,
            concurrent_device_list_appends_keep_one,
            a_removal_needs_a_device_manifest_that_lists_the_devices_envelopes,
            a_device_manifest_is_replaced_until_its_removal_and_then_immutable,
            a_device_cut_needs_a_manifest_that_lists_the_devices_signed_envelopes,
            a_returned_device_cut_needs_only_its_manifest,
            a_device_cut_manifest_is_replaced_until_its_cut_and_then_immutable,
            a_push_checked_against_an_old_device_list_stores_nothing,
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
