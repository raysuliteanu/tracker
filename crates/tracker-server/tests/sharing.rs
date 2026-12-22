//! The sharing routes for key bundles and devices of other accounts over HTTP
//! (docs/sync-wire-protocol.md, "Sharing"), called by the account itself, by
//! another account and without a bearer.

#![allow(clippy::expect_used)]

mod support;

use std::{
    future::Future,
    sync::{Arc, Mutex},
};

use axum::{Router, http::StatusCode};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use support::client::{Client, ORIGIN, app, app_with, call, call_text, code};
use tracker_proto::{
    AccountKey, Challenge, ChallengeRequest, Device, DeviceId, Entry, Envelope, KemPublicKey,
    KeyBundle, PersonId, Sequence, StreamId, SyncAccountId, WireOpId,
};
use tracker_server::{
    ChallengeUse, Config, IssuedChallenge, NewAccount, NewSession, Quota, Registered,
    SharingLimits, SqliteStorage, Storage, StorageError, StoredAccount, StreamPage, router,
};

const X_WING: usize = 1216;

/// Creates the client's account, or joins it, and returns a session token.
async fn enroll(app: &Router, client: &Client) -> String {
    if client.create(app, None).await.0 != StatusCode::OK {
        let (status, body) = client.join(app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    client.session(app).await
}

async fn put(app: &Router, token: &str, bundle: &KeyBundle) -> (StatusCode, Value) {
    call(app, "PUT", "/v1/keys", Some(json!(bundle)), Some(token)).await
}

async fn fetch(app: &Router, token: &str, account: SyncAccountId) -> (StatusCode, Value) {
    let uri = format!("/v1/accounts/{account}/keys");
    call(app, "GET", &uri, None, Some(token)).await
}

fn device_uri(account: SyncAccountId, device: [u8; 16]) -> String {
    format!(
        "/v1/accounts/{account}/devices/{}",
        DeviceId::from_bytes(device)
    )
}

async fn register(
    app: &Router,
    token: &str,
    account: SyncAccountId,
    device: &Device,
) -> (StatusCode, Value) {
    let uri = format!("/v1/accounts/{account}/devices");
    call(
        app,
        "POST",
        &uri,
        Some(json!({ "device": device })),
        Some(token),
    )
    .await
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const CONFLICT: (StatusCode, &str) = (StatusCode::CONFLICT, "identity_conflict");

#[tokio::test]
async fn every_route_needs_a_bearer() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    enroll(&app, &alice).await;
    let account = alice.account_id();
    let bundle = alice.bundle(1, &[(1, 1, X_WING)]);
    let record = json!({ "device": Client::new(1, 13).device_record() });

    for (method, uri, body) in [
        ("PUT", "/v1/keys".to_owned(), Some(json!(bundle))),
        ("GET", format!("/v1/accounts/{account}/keys"), None),
        ("GET", device_uri(account, [11; 16]), None),
        (
            "POST",
            format!("/v1/accounts/{account}/devices"),
            Some(record),
        ),
    ] {
        for token in [None, Some("not-a-token")] {
            let response = call(&app, method, &uri, body.clone(), token).await;
            assert_eq!(
                refused(&response),
                (StatusCode::UNAUTHORIZED, "invalid_token"),
                "{method} {uri}"
            );
        }
    }
}

#[tokio::test]
async fn a_key_bundle_is_published_by_its_account_and_fetched_by_any_bearer() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let alices = enroll(&app, &alice).await;
    let bobs = enroll(&app, &bob).await;
    let bundle = alice.bundle(1, &[(1, 1, X_WING)]);

    assert_eq!(
        refused(&fetch(&app, &alices, alice.account_id()).await),
        NOT_FOUND
    );
    assert_eq!(
        put(&app, &alices, &bundle).await,
        (StatusCode::OK, json!(bundle))
    );

    assert_eq!(
        fetch(&app, &alices, alice.account_id()).await,
        (StatusCode::OK, json!(bundle))
    );
    assert_eq!(
        fetch(&app, &bobs, alice.account_id()).await,
        (StatusCode::OK, json!(bundle)),
        "another account's bearer"
    );
    assert_eq!(
        refused(&fetch(&app, &alices, bob.account_id()).await),
        NOT_FOUND
    );
    assert_eq!(
        refused(&fetch(&app, &alices, SyncAccountId::from_bytes([9; 32])).await),
        NOT_FOUND
    );
    let response = call(&app, "GET", "/v1/accounts/nope/keys", None, Some(&alices)).await;
    assert_eq!(refused(&response), INVALID);
    // Bob cannot publish Alice's bundle.
    assert_eq!(refused(&put(&app, &bobs, &bundle).await), INVALID);
}

#[tokio::test]
async fn a_key_bundle_put_again_extended_shortened_and_in_conflict() {
    let (app, _) = app(false).await;
    let first_device = Client::new(1, 11);
    let second_device = Client::new(1, 12);
    let first = enroll(&app, &first_device).await;
    let second = enroll(&app, &second_device).await;
    let bundle = first_device.bundle(1, &[(1, 1, X_WING)]);
    assert_eq!(put(&app, &first, &bundle).await.0, StatusCode::OK);

    // The same keys from another device of the account: the stored bundle.
    let same = second_device.bundle(1, &[(1, 1, X_WING)]);
    assert_eq!(
        put(&app, &second, &same).await,
        (StatusCode::OK, json!(bundle))
    );
    let extended = second_device.bundle(1, &[(1, 1, X_WING), (7, 7, 100)]);
    assert_eq!(
        put(&app, &second, &extended).await,
        (StatusCode::OK, json!(extended))
    );
    assert_eq!(
        put(&app, &first, &bundle).await,
        (StatusCode::OK, json!(extended)),
        "a shorter bundle returns the stored one"
    );
    let other_key = first_device.bundle(1, &[(1, 2, X_WING), (7, 7, 100)]);
    assert_eq!(refused(&put(&app, &first, &other_key).await), CONFLICT);
    let other_person = first_device.bundle(2, &[(1, 1, X_WING), (7, 7, 100)]);
    assert_eq!(refused(&put(&app, &first, &other_person).await), CONFLICT);

    assert_eq!(
        fetch(&app, &first, first_device.account_id()).await,
        (StatusCode::OK, json!(extended))
    );
}

#[tokio::test]
async fn a_key_of_an_unknown_alg_is_stored_but_one_known_key_is_needed() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    let token = enroll(&app, &alice).await;

    let only_unknown = alice.bundle(1, &[(200, 2, 4096)]);
    assert_eq!(refused(&put(&app, &token, &only_unknown).await), INVALID);
    // A known alg's key of another length cannot even be built.
    let mut wrong_length = json!(alice.bundle(1, &[(1, 1, X_WING)]));
    wrong_length["keys"][0]["kem_public"] =
        json!(KemPublicKey::try_from(vec![1; X_WING - 1]).expect("key"));
    let response = call(&app, "PUT", "/v1/keys", Some(wrong_length), Some(&token)).await;
    assert_eq!(refused(&response), INVALID);

    // The largest bundle there is: eight keys, seven of the most bytes.
    let mut keys = vec![(1, 1, X_WING)];
    keys.extend((249..=255).map(|alg| (alg, alg, 4096)));
    let largest = alice.bundle(1, &keys);
    assert_eq!(
        put(&app, &token, &largest).await,
        (StatusCode::OK, json!(largest))
    );
    assert_eq!(
        fetch(&app, &token, alice.account_id()).await,
        (StatusCode::OK, json!(largest))
    );
}

#[tokio::test]
async fn each_broken_link_of_the_chain_is_refused() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    let alices_other_device = Client::new(1, 12);
    let bob = Client::new(2, 21);
    let token = enroll(&app, &alice).await;
    enroll(&app, &alices_other_device).await;
    enroll(&app, &bob).await;
    let good = alice.bundle(1, &[(1, 1, X_WING)]);
    let mut cases: Vec<(&str, KeyBundle)> = Vec::new();

    let mut another_account = bob.bundle(1, &[(1, 1, X_WING)]);
    another_account.device = alice.device_record();
    alice.sign(&mut another_account);
    cases.push(("another account", another_account));
    let mut wrong_key = good.clone();
    wrong_key.account_key = AccountKey::from_bytes(bob.account_key());
    alice.sign(&mut wrong_key);
    cases.push(("an account key that does not match the ID", wrong_key));
    let mut stranger = SigningKey::from_bytes(&[3; 32]);
    let mut certified_by_stranger = Client::new(1, 11);
    std::mem::swap(&mut certified_by_stranger.account, &mut stranger);
    let mut foreign_certificate = good.clone();
    foreign_certificate.device = certified_by_stranger.device_record();
    alice.sign(&mut foreign_certificate);
    cases.push(("a certificate by another account key", foreign_certificate));
    cases.push((
        "another enrolled device of the account than the bearer's",
        alices_other_device.bundle(1, &[(1, 1, X_WING)]),
    ));
    let mut unenrolled_key = Client::new(1, 11);
    unenrolled_key.device = SigningKey::from_bytes(&[99; 32]);
    cases.push((
        "the bearer's device ID with another key",
        unenrolled_key.bundle(1, &[(1, 1, X_WING)]),
    ));
    let mut bad_signature = good.clone();
    bad_signature.person_id = PersonId::from_bytes([5; 16]);
    cases.push(("a signature over other fields", bad_signature));
    let mut signed_by_other_device = good.clone();
    alices_other_device.sign(&mut signed_by_other_device);
    cases.push((
        "a signature by another device of the account",
        signed_by_other_device,
    ));
    let mut bobs_device = good.clone();
    bobs_device.device = bob.device_record();
    bob.sign(&mut bobs_device);
    cases.push((
        "a bundle signed by a device of another account",
        bobs_device,
    ));

    for (case, bundle) in cases {
        assert_eq!(
            refused(&put(&app, &token, &bundle).await),
            INVALID,
            "{case}"
        );
    }
    assert_eq!(
        refused(&fetch(&app, &token, alice.account_id()).await),
        NOT_FOUND,
        "nothing was stored"
    );

    let mut unknown_field = json!(good);
    unknown_field["extra"] = json!(1);
    let response = call(&app, "PUT", "/v1/keys", Some(unknown_field), Some(&token)).await;
    assert_eq!(refused(&response), INVALID);
    let mut unknown_key_field = json!(good);
    unknown_key_field["keys"][0]["extra"] = json!(1);
    let response = call(
        &app,
        "PUT",
        "/v1/keys",
        Some(unknown_key_field),
        Some(&token),
    )
    .await;
    assert_eq!(refused(&response), INVALID);
}

#[tokio::test]
async fn oversized_bodies_are_refused_before_parsing() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    let token = enroll(&app, &alice).await;
    let padding = " ".repeat(48 * 1024);
    let bundle = format!("{}{padding}", json!(alice.bundle(1, &[(1, 1, X_WING)])));
    let response = call_text(&app, "PUT", "/v1/keys", Some(bundle), Some(&token)).await;
    assert_eq!(
        refused(&response),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
    );

    let record = format!(
        "{}{}",
        json!({ "device": alice.device_record() }),
        " ".repeat(1024)
    );
    let uri = format!("/v1/accounts/{}/devices", alice.account_id());
    let response = call_text(&app, "POST", &uri, Some(record), Some(&token)).await;
    assert_eq!(
        refused(&response),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
    );
}

#[tokio::test]
async fn two_devices_putting_at_once_store_one_bundle() {
    let (app, _) = app(false).await;
    let first_device = Client::new(1, 11);
    let second_device = Client::new(1, 12);
    let first = enroll(&app, &first_device).await;
    let second = enroll(&app, &second_device).await;
    let ours = first_device.bundle(1, &[(1, 1, X_WING)]);
    let theirs = second_device.bundle(1, &[(1, 2, X_WING)]);

    let (a, b) = tokio::join!(put(&app, &first, &ours), put(&app, &second, &theirs));

    let winner = match (refused(&a), refused(&b)) {
        ((StatusCode::OK, _), CONFLICT) => a.1,
        (CONFLICT, (StatusCode::OK, _)) => b.1,
        other => panic!("one put should win and one conflict: {other:?}"),
    };
    assert_eq!(
        fetch(&app, &first, first_device.account_id()).await,
        (StatusCode::OK, winner)
    );
}

#[tokio::test]
async fn a_key_bundle_counts_against_the_accounts_stored_bytes() {
    // A one-key bundle counts 1409 bytes; each test op 40.
    let (app, _) = app_with(Config {
        quota: Quota {
            max_bytes: 1409 + 40,
            max_ops_per_hour: 100,
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let alice = Client::new(1, 11);
    let token = enroll(&app, &alice).await;
    let bundle = alice.bundle(1, &[(1, 1, X_WING)]);
    assert_eq!(put(&app, &token, &bundle).await.0, StatusCode::OK);
    let stream = StreamId::from_bytes([200; 32]);
    let uri = format!("/v1/streams/{stream}/ops");
    let push = |op| json!({ "envelopes": [alice.envelope(stream, op, 1)] });

    assert_eq!(
        call(&app, "POST", &uri, Some(push(1)), Some(&token))
            .await
            .0,
        StatusCode::OK
    );
    let response = call(&app, "POST", &uri, Some(push(2)), Some(&token)).await;
    assert_eq!(
        refused(&response),
        (StatusCode::FORBIDDEN, "quota_exceeded")
    );
    let extended = alice.bundle(1, &[(1, 1, X_WING), (7, 7, 100)]);
    assert_eq!(
        refused(&put(&app, &token, &extended).await),
        (StatusCode::FORBIDDEN, "quota_exceeded")
    );
    assert_eq!(
        put(&app, &token, &bundle).await,
        (StatusCode::OK, json!(bundle)),
        "a put that stores nothing is not charged"
    );
}

#[tokio::test]
async fn key_bundle_fetches_are_limited_per_account() {
    let (app, _) = app_with(Config {
        sharing_limits: SharingLimits {
            key_bundle_fetches_per_hour: 2,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let alices = enroll(&app, &alice).await;
    let bobs = enroll(&app, &bob).await;
    let target = SyncAccountId::from_bytes([9; 32]);

    for _ in 0..2 {
        assert_eq!(refused(&fetch(&app, &alices, target).await), NOT_FOUND);
    }
    assert_eq!(
        refused(&fetch(&app, &alices, target).await),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    assert_eq!(
        refused(&fetch(&app, &bobs, target).await),
        NOT_FOUND,
        "another account has its own rate"
    );
}

#[tokio::test]
async fn devices_of_an_account_are_read_by_it_and_not_by_others() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let alices = enroll(&app, &alice).await;
    enroll(&app, &Client::new(1, 12)).await;
    let bobs = enroll(&app, &bob).await;

    let (status, device) = call(
        &app,
        "GET",
        &device_uri(alice.account_id(), [12; 16]),
        None,
        Some(&alices),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{device}");
    assert_eq!(device, json!(Client::new(1, 12).device_record()));
    let missing = call(
        &app,
        "GET",
        &device_uri(alice.account_id(), [99; 16]),
        None,
        Some(&alices),
    )
    .await;
    assert_eq!(refused(&missing), NOT_FOUND);

    // To Bob, Alice's device looks exactly like one that does not exist.
    let hidden = call(
        &app,
        "GET",
        &device_uri(alice.account_id(), [12; 16]),
        None,
        Some(&bobs),
    )
    .await;
    let unknown_account = call(
        &app,
        "GET",
        &device_uri(SyncAccountId::from_bytes([9; 32]), [12; 16]),
        None,
        Some(&bobs),
    )
    .await;
    assert_eq!(hidden, missing);
    assert_eq!(unknown_account, missing);
    let malformed = call(
        &app,
        "GET",
        "/v1/accounts/nope/devices/nope",
        None,
        Some(&bobs),
    )
    .await;
    assert_eq!(refused(&malformed), INVALID);
}

#[tokio::test]
async fn a_device_is_registered_from_its_record() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let alices = enroll(&app, &alice).await;
    let bobs = enroll(&app, &bob).await;
    let account = alice.account_id();
    let new_device = Client::new(1, 13).device_record();

    assert_eq!(
        register(&app, &alices, account, &new_device).await,
        (StatusCode::OK, json!(new_device))
    );
    assert_eq!(
        register(&app, &alices, account, &new_device).await,
        (StatusCode::OK, json!(new_device)),
        "again"
    );
    let (status, device) = call(
        &app,
        "GET",
        &device_uri(account, [13; 16]),
        None,
        Some(&alices),
    )
    .await;
    assert_eq!((status, device), (StatusCode::OK, json!(new_device)));

    let mut rebound = Client::new(1, 13);
    rebound.device = SigningKey::from_bytes(&[98; 32]);
    assert_eq!(
        refused(&register(&app, &alices, account, &rebound.device_record()).await),
        CONFLICT,
        "the device ID with another key"
    );
    let mut bobs_key = Client::new(1, 14);
    bobs_key.device = SigningKey::from_bytes(&[21; 32]);
    assert_eq!(
        refused(&register(&app, &alices, account, &bobs_key.device_record()).await),
        CONFLICT,
        "a key enrolled under a second account"
    );
    let mut invalid = Client::new(1, 15).device_record();
    invalid.certificate = Client::new(2, 15).device_record().certificate;
    assert_eq!(
        refused(&register(&app, &alices, account, &invalid).await),
        INVALID,
        "a certificate by another account"
    );
    let unknown_field = json!({ "device": new_device, "extra": 1 });
    let uri = format!("/v1/accounts/{account}/devices");
    let response = call(&app, "POST", &uri, Some(unknown_field), Some(&alices)).await;
    assert_eq!(refused(&response), INVALID);

    // Bob is not a co-member, so to him Alice's account does not exist.
    let hidden = register(&app, &bobs, account, &Client::new(1, 16).device_record()).await;
    let unknown = register(&app, &bobs, SyncAccountId::from_bytes([9; 32]), &new_device).await;
    assert_eq!(refused(&hidden), NOT_FOUND);
    assert_eq!(hidden, unknown);
    let (status, _) = call(
        &app,
        "GET",
        &device_uri(account, [16; 16]),
        None,
        Some(&alices),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing was registered");
}

#[tokio::test]
async fn device_registrations_are_limited_in_rate_and_number() {
    let (app, _) = app_with(Config {
        sharing_limits: SharingLimits {
            device_registrations_per_hour: 3,
            max_devices: 3,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let alice = Client::new(1, 11);
    let token = enroll(&app, &alice).await;
    let account = alice.account_id();

    for device in [13, 14] {
        let record = Client::new(1, device).device_record();
        assert_eq!(
            register(&app, &token, account, &record).await.0,
            StatusCode::OK
        );
    }
    let full = register(&app, &token, account, &Client::new(1, 15).device_record()).await;
    assert_eq!(refused(&full), (StatusCode::FORBIDDEN, "quota_exceeded"));
    let flood = register(&app, &token, account, &Client::new(1, 13).device_record()).await;
    assert_eq!(
        refused(&flood),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
}

/// SQLite storage in which chosen accounts are co-members, standing in for the
/// rosters that TRK-208 adds.
#[derive(Clone)]
struct CoMembers {
    inner: SqliteStorage,
    pairs: Arc<Mutex<Vec<(SyncAccountId, SyncAccountId)>>>,
}

impl CoMembers {
    async fn app() -> (Router, Self) {
        let storage = Self {
            inner: SqliteStorage::open(":memory:").await.expect("storage"),
            pairs: Arc::default(),
        };
        let config = Config::new(ORIGIN.parse().expect("origin"));
        (router(storage.clone(), config), storage)
    }

    fn share(&self, owner: SyncAccountId, member: SyncAccountId) {
        self.pairs.lock().expect("pairs").push((owner, member));
    }
}

impl Storage for CoMembers {
    fn put_challenge(
        &self,
        challenge: &IssuedChallenge,
        now: u64,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        self.inner.put_challenge(challenge, now)
    }

    fn challenge(
        &self,
        challenge: &Challenge,
        now: u64,
    ) -> impl Future<Output = Result<Option<ChallengeRequest>, StorageError>> + Send {
        self.inner.challenge(challenge, now)
    }

    fn create_account(
        &self,
        account: &NewAccount,
        invite: Option<&[u8; 32]>,
        authorization: &ChallengeUse,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send {
        self.inner.create_account(account, invite, authorization)
    }

    fn add_invite(
        &self,
        digest: &[u8; 32],
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        self.inner.add_invite(digest)
    }

    fn account(
        &self,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<Option<StoredAccount>, StorageError>> + Send {
        self.inner.account(account)
    }

    fn register_device(
        &self,
        account: &SyncAccountId,
        device: &Device,
        authorization: &ChallengeUse,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send {
        self.inner.register_device(account, device, authorization)
    }

    fn list_devices(
        &self,
        account: &SyncAccountId,
        after: Option<&DeviceId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Device>, StorageError>> + Send {
        self.inner.list_devices(account, after, limit)
    }

    fn create_session(
        &self,
        session: &NewSession,
        authorization: &ChallengeUse,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        self.inner.create_session(session, authorization)
    }

    fn session(
        &self,
        token_digest: &[u8; 32],
        now: u64,
    ) -> impl Future<Output = Result<Option<(SyncAccountId, DeviceId)>, StorageError>> + Send {
        self.inner.session(token_digest, now)
    }

    fn device(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Option<Device>, StorageError>> + Send {
        self.inner.device(account, device)
    }

    fn append(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
        quota: Quota,
        now: u64,
    ) -> impl Future<Output = Result<Vec<Entry>, StorageError>> + Send {
        self.inner
            .append(account, stream, envelopes, if_head, quota, now)
    }

    fn list_streams(
        &self,
        account: &SyncAccountId,
        after: Option<&StreamId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<tracker_proto::Stream>, StorageError>> + Send {
        self.inner.list_streams(account, after, limit)
    }

    fn op_at(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        seq: Sequence,
    ) -> impl Future<Output = Result<Option<WireOpId>, StorageError>> + Send {
        self.inner.op_at(account, stream, seq)
    }

    fn read(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> impl Future<Output = Result<Option<StreamPage>, StorageError>> + Send {
        self.inner.read(account, stream, after, limit)
    }

    fn put_key_bundle(
        &self,
        bundle: &KeyBundle,
        quota: Quota,
    ) -> impl Future<Output = Result<KeyBundle, StorageError>> + Send {
        self.inner.put_key_bundle(bundle, quota)
    }

    fn key_bundle(
        &self,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<Option<KeyBundle>, StorageError>> + Send {
        self.inner.key_bundle(account)
    }

    fn register_device_record(
        &self,
        account: &SyncAccountId,
        device: &Device,
        max_devices: u32,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send {
        self.inner
            .register_device_record(account, device, max_devices)
    }

    async fn are_co_members(
        &self,
        account: &SyncAccountId,
        other: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        Ok(self
            .pairs
            .lock()
            .expect("pairs")
            .iter()
            .any(|&(a, b)| (a == *account && b == *other) || (a == *other && b == *account)))
    }
}

#[tokio::test]
async fn a_co_member_reads_and_registers_devices_and_a_stranger_cannot() {
    let (app, storage) = CoMembers::app().await;
    let owner = Client::new(1, 11);
    let member = Client::new(2, 21);
    let stranger = Client::new(3, 31);
    let owners = enroll(&app, &owner).await;
    let members = enroll(&app, &member).await;
    let strangers = enroll(&app, &stranger).await;
    storage.share(owner.account_id(), member.account_id());
    let forgotten = Client::new(1, 13).device_record();

    // The member returns the owner's device that the relay forgot, and the
    // owner returns the member's.
    assert_eq!(
        register(&app, &members, owner.account_id(), &forgotten).await,
        (StatusCode::OK, json!(forgotten))
    );
    let (status, device) = call(
        &app,
        "GET",
        &device_uri(owner.account_id(), [13; 16]),
        None,
        Some(&members),
    )
    .await;
    assert_eq!((status, device), (StatusCode::OK, json!(forgotten)));
    let members_device = Client::new(2, 22).device_record();
    assert_eq!(
        register(&app, &owners, member.account_id(), &members_device).await,
        (StatusCode::OK, json!(members_device))
    );

    let hidden = call(
        &app,
        "GET",
        &device_uri(owner.account_id(), [13; 16]),
        None,
        Some(&strangers),
    )
    .await;
    assert_eq!(refused(&hidden), NOT_FOUND);
    let refused_registration = register(
        &app,
        &strangers,
        owner.account_id(),
        &Client::new(1, 14).device_record(),
    )
    .await;
    assert_eq!(refused(&refused_registration), NOT_FOUND);
    // A co-member's bundle-signing device is no more the bearer's than any other.
    let mut bundle = owner.bundle(1, &[(1, 1, X_WING)]);
    bundle.device = member.device_record();
    member.sign(&mut bundle);
    assert_eq!(refused(&put(&app, &members, &bundle).await), INVALID);
}
