//! The account encryption key and key bundles (docs/sync-encryption.md,
//! "Account encryption key and key bundle", and its "Tests").

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex, atomic::AtomicUsize};

use support::{
    BACKEND, BeforeFirstPush, Counting, Failing, InProcess, add_project, origin, phrase, random,
    secrets, store,
};
use tracker_crypto::{KemAlgorithm, KemSeed, KeyringRecord};
use tracker_proto::{
    Action, AuthProof, BundleSignature, ChallengeRequest, ChallengeResponse, DeviceId, DeviceKey,
    Envelope, EnvelopeHeader, EnvelopeSignature, InvalidKeyBundle, KemAlg, KeyBundle, Proof, Pull,
    Push, PushResult, Sequence, Session, SessionRequest, SessionToken, StreamId, SyncAccountId,
    WireOpId, from_json,
};
use tracker_store::Store;
use tracker_sync::{
    BundleError, Enroll, Method, PublishedBundle, Request, Response, SecretStore, ShareCode,
    SharingError, SyncEngine, SyncError, Transport, TransportError, VerifiedBundle, create_account,
    join_account,
};

const INBOX: [u8; 16] = [1; 16];
/// An `alg` this version does not support.
const UNKNOWN_ALG: u8 = 9;

/// An enrolled device whose keyring holds the account identity.
struct Device {
    home: tempfile::TempDir,
    store: Store,
}

impl Device {
    fn engine<'a, T: Transport + ?Sized>(&'a mut self, relay: &'a T) -> SyncEngine<'a, T> {
        SyncEngine::open(&mut self.store, relay, &secrets(self.home.path())).expect("engine")
    }

    fn publish(
        &mut self,
        relay: &(impl Transport + ?Sized),
    ) -> Result<PublishedBundle, SharingError> {
        self.engine(relay).publish_key_bundle(&mut random())
    }

    fn fetch(
        &mut self,
        relay: &(impl Transport + ?Sized),
        code: &ShareCode,
    ) -> Result<VerifiedBundle, SharingError> {
        self.engine(relay).fetch_key_bundle(code)
    }

    fn account(&self) -> SyncAccountId {
        SyncAccountId::from_bytes(
            self.store
                .enrollment()
                .expect("read")
                .expect("enrolled")
                .account_id,
        )
    }

    fn share_code(&self) -> ShareCode {
        ShareCode::from(self.account())
    }

    fn confirmed_records(&self) -> usize {
        let entries = self.store.keyring_entries().expect("entries");
        assert!(
            entries.iter().all(|entry| entry.seq.is_some()),
            "no proposal waits"
        );
        entries.len()
    }
}

fn enroll<'a>(
    phrase: &'a tracker_crypto::RecoveryPhrase,
    file: &'a tracker_sync::FileSecretStore,
) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

/// The first device of a new account, with its keyring synced.
fn first_device(relay: &impl Transport, seed: u8) -> Device {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    let phrase = phrase(seed);
    let file = secrets(home.path());
    create_account(&mut store, relay, &mut random(), enroll(&phrase, &file)).expect("create");
    let mut device = Device { home, store };
    device
        .engine(relay)
        .sync_keyring(&mut random())
        .expect("sync");
    device
}

/// Another device of the account of `seed`, which has adopted its identity.
fn joined_device(relay: &impl Transport, seed: u8) -> Device {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(seed);
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(&phrase, &file)).expect("join");
    let mut device = Device { home, store };
    device
        .engine(relay)
        .sync_keyring(&mut random())
        .expect("sync");
    device
}

fn sharing_relay() -> InProcess {
    InProcess::new().with_sharing()
}

/// Signs in as a device directly, to send what an honest client would not.
fn sign_in(relay: &(impl Transport + ?Sized), device: &Device) -> SessionToken {
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    let (_, device_id) = device
        .store
        .local_identity()
        .expect("read")
        .expect("identity");
    let keys = secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    let account_id = SyncAccountId::from_bytes(enrollment.account_id);
    let device_id = DeviceId::from_bytes(*device_id.as_bytes());
    let device_key = DeviceKey::from_bytes(enrollment.device_key);
    let challenge: ChallengeResponse = call(
        relay,
        Method::Post,
        "/v1/challenges",
        Some(serde_json::to_vec(&ChallengeRequest {
            action: Action::Session,
            account_id,
            device_id,
            device_key,
        })),
        None,
    )
    .expect("challenge");
    let proof = Proof::from_bytes(
        keys.device.sign(
            &AuthProof {
                action: Action::Session,
                origin: &origin(),
                account: account_id,
                device: device_id,
                device_key,
                challenge: challenge.challenge,
            }
            .frame(),
        ),
    );
    let session: Session = call(
        relay,
        Method::Post,
        "/v1/sessions",
        Some(serde_json::to_vec(&SessionRequest {
            challenge: challenge.challenge,
            proof,
        })),
        None,
    )
    .expect("session");
    session.token
}

fn call<R: serde::de::DeserializeOwned>(
    relay: &(impl Transport + ?Sized),
    method: Method,
    path: &str,
    body: Option<serde_json::Result<Vec<u8>>>,
    token: Option<&SessionToken>,
) -> Result<R, u16> {
    let response = relay
        .send(Request {
            method,
            path: path.to_owned(),
            body: body.map(|body| body.expect("JSON")),
            token,
        })
        .expect("send");
    if response.status == 200 {
        Ok(from_json(&response.body).expect("response"))
    } else {
        Err(response.status)
    }
}

/// Appends a keyring record with this plaintext at the relay's head, as a
/// device of the account could.
fn append_keyring_record(relay: &(impl Transport + ?Sized), device: &Device, plaintext: &[u8]) {
    let token = sign_in(relay, device);
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    let (_, device_id) = device
        .store
        .local_identity()
        .expect("read")
        .expect("identity");
    let keys = secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    let stream = StreamId::from_bytes(enrollment.keyring_stream);
    let pull: Pull = call(
        relay,
        Method::Get,
        &format!("/v1/streams/{stream}?after=0&limit=256"),
        None,
        Some(&token),
    )
    .expect("pull");
    let mut record_id = [0; 32];
    getrandom::fill(&mut record_id).expect("random");
    let header = EnvelopeHeader {
        account: SyncAccountId::from_bytes(enrollment.account_id),
        stream,
        op_id: WireOpId::from_bytes(record_id),
        key_epoch: 0,
        device: DeviceId::from_bytes(*device_id.as_bytes()),
    };
    let sealed = KeyringRecord::decode(plaintext)
        .expect("record")
        .seal(&keys.keyring_key, &header.aad(), &mut random())
        .expect("seal");
    let ciphertext = sealed.try_into().expect("ciphertext");
    let sig = EnvelopeSignature::from_bytes(keys.device.sign(&header.signature_frame(&ciphertext)));
    let push = Push {
        envelopes: vec![Envelope {
            v: tracker_proto::VERSION,
            stream,
            op_id: header.op_id,
            key_epoch: 0,
            device: header.device,
            ciphertext,
            sig,
        }],
        if_head: Sequence::new(pull.head.get()),
    };
    let _: PushResult = call(
        relay,
        Method::Post,
        &format!("/v1/streams/{stream}/ops"),
        Some(serde_json::to_vec(&push)),
        Some(&token),
    )
    .expect("append");
}

/// A type `03` record's plaintext.
fn seed_record(alg: u8, seed: &[u8]) -> Vec<u8> {
    [&[0x03, alg][..], seed].concat()
}

fn x_wing_public_key() -> Vec<u8> {
    KemSeed::generate(KemAlgorithm::XWing, &mut random())
        .expect("seed")
        .public_key()
        .as_bytes()
        .to_vec()
}

/// A bundle like `base` with other keys, in the order given, signed by the
/// device of `signer` as the encryption specification frames it.
fn signed_bundle(signer: &Device, base: &KeyBundle, keys: &[(u8, Vec<u8>)]) -> serde_json::Value {
    let mut frame = b"tracker/v1/key-bundle".to_vec();
    frame.extend(base.account_id.as_bytes());
    frame.extend(base.person_id.as_bytes());
    frame.push(u8::try_from(keys.len()).expect("count"));
    for (alg, public) in keys {
        frame.push(*alg);
        frame.extend(u16::try_from(public.len()).expect("length").to_be_bytes());
        frame.extend(public);
    }
    frame.extend(base.device.device_id.as_bytes());
    let device = secrets(signer.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .device;
    let mut json = serde_json::to_value(base).expect("JSON");
    json["keys"] = keys
        .iter()
        .map(|(alg, public)| {
            serde_json::json!({
                "alg": alg,
                "kem_public": serde_json::to_value(
                    tracker_proto::KemPublicKey::try_from(public.clone()).expect("key")
                ).expect("JSON"),
            })
        })
        .collect();
    json["sig"] =
        serde_json::to_value(BundleSignature::from_bytes(device.sign(&frame))).expect("JSON");
    json
}

/// The fields of a bundle of this device, with a placeholder key and
/// signature, as a base for `signed_bundle`.
fn own_bundle(device: &Device) -> KeyBundle {
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    let (person, device_id) = device
        .store
        .local_identity()
        .expect("read")
        .expect("identity");
    KeyBundle {
        account_id: SyncAccountId::from_bytes(enrollment.account_id),
        account_key: tracker_proto::AccountKey::from_bytes(enrollment.account_key),
        person_id: tracker_proto::PersonId::from_bytes(*person.as_bytes()),
        keys: tracker_proto::BundleKeys::new(vec![tracker_proto::BundleKey {
            alg: KemAlg::X_WING,
            kem_public: tracker_proto::KemPublicKey::try_from(x_wing_public_key()).expect("key"),
        }])
        .expect("keys"),
        device: tracker_proto::Device {
            device_id: DeviceId::from_bytes(*device_id.as_bytes()),
            device_key: DeviceKey::from_bytes(enrollment.device_key),
            certificate: tracker_proto::Certificate::from_bytes(enrollment.certificate),
        },
        sig: BundleSignature::from_bytes([0; 64]),
    }
}

/// Puts a bundle directly, as the device of `signer`.
fn put_bundle(relay: &(impl Transport + ?Sized), signer: &Device, bundle: &serde_json::Value) {
    let token = sign_in(relay, signer);
    let _: KeyBundle = call(
        relay,
        Method::Put,
        "/v1/keys",
        Some(serde_json::to_vec(bundle)),
        Some(&token),
    )
    .expect("put");
}

/// Rewrites the body of each key bundle the relay returns to a fetch.
struct Rewriting<T> {
    inner: T,
    rewrite: Box<dyn Fn(&mut serde_json::Value)>,
}

impl<T: Transport> Transport for Rewriting<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let fetch = request.method == Method::Get
            && request.path.starts_with("/v1/accounts/")
            && request.path.ends_with("/keys");
        let mut response = self.inner.send(request)?;
        if fetch && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            (self.rewrite)(&mut body);
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

fn rewriting(
    relay: &InProcess,
    rewrite: impl Fn(&mut serde_json::Value) + 'static,
) -> Rewriting<InProcess> {
    Rewriting {
        inner: relay.clone(),
        rewrite: Box::new(rewrite),
    }
}

fn serving(relay: &InProcess, bundle: serde_json::Value) -> Rewriting<InProcess> {
    rewriting(relay, move |body| *body = bundle.clone())
}

/// Changes the first character of a base64url field.
fn flip(value: &mut serde_json::Value) {
    let text = value.as_str().expect("text");
    let first = if text.starts_with('A') { 'B' } else { 'A' };
    *value = serde_json::Value::String(format!("{first}{}", &text[1..]));
}

#[test]
fn the_first_sharing_operation_creates_the_key_and_publishes_the_bundle() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    let before = device.confirmed_records();
    let (person, _) = device.engine(&relay).keyring_identity().expect("identity");

    let published = device.publish(&relay).expect("publish");

    assert_eq!(device.confirmed_records(), before + 1, "one type 03 record");
    assert_eq!(published.held, published.sent);
    assert_eq!(published.share_code, device.share_code());
    assert_eq!(published.sent.person_id.as_bytes(), &person);
    let keys = published.sent.keys.as_slice();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].alg, KemAlg::X_WING);
    assert_eq!(keys[0].kem_public.as_bytes().len(), 1216);
    assert!(published.unsupported_seed_algs.is_empty());

    // Publishing again changes nothing.
    let again = device.publish(&relay).expect("again");
    assert_eq!(again.sent, published.sent);
    assert_eq!(device.confirmed_records(), before + 1);
}

#[test]
fn the_seed_is_not_in_any_plaintext_table() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    device.publish(&relay).expect("publish");
    let seed = seed_record_of(&device)[2..].to_vec();
    assert_eq!(seed.len(), 32);

    // The database holds the seed only inside a sealed keyring envelope.
    let path = device.home.path().join("tracker.sqlite3");
    let mut bytes = std::fs::read(&path).expect("database");
    if let Ok(wal) = std::fs::read(path.with_extension("sqlite3-wal")) {
        bytes.extend(wal);
    }
    assert!(
        !bytes.windows(seed.len()).any(|window| window == seed),
        "the seed is stored in clear"
    );
}

#[test]
fn a_second_device_adopts_the_key_and_publishes_the_same_bundle() {
    let relay = sharing_relay();
    let mut first = first_device(&relay, 1);
    let ours = first.publish(&relay).expect("first");
    let mut second = joined_device(&relay, 1);

    let theirs = second.publish(&relay).expect("second");

    assert!(theirs.sent.is_same_bundle(&ours.sent), "the same keys");
    assert_ne!(theirs.sent.device.device_id, ours.sent.device.device_id);
    assert_ne!(theirs.sent.sig, ours.sent.sig);
    assert_eq!(theirs.held, ours.sent, "the relay keeps the first");
    assert_eq!(second.confirmed_records(), first.confirmed_records());
}

#[test]
fn two_devices_racing_to_create_the_key_end_with_one() {
    let relay = Arc::new(sharing_relay());
    let first = Arc::new(Mutex::new(first_device(relay.as_ref(), 1)));
    let mut second = joined_device(relay.as_ref(), 1);
    let won = Arc::new(Mutex::new(None));

    let racing = BeforeFirstPush {
        inner: Arc::clone(&relay),
        hook: Mutex::new(Some(Box::new({
            let (relay, first, won) = (Arc::clone(&relay), Arc::clone(&first), Arc::clone(&won));
            move || {
                let published = first
                    .lock()
                    .expect("device")
                    .publish(relay.as_ref())
                    .expect("the first device wins the race");
                *won.lock().expect("won") = Some(published);
            }
        }))),
    };
    let lost = second
        .publish(&racing)
        .expect("the second device adopts the key");

    let won = won.lock().expect("won").take().expect("the race ran");
    assert!(lost.sent.is_same_bundle(&won.sent));
    let first = first.lock().expect("device");
    assert_eq!(
        second.confirmed_records(),
        first.confirmed_records(),
        "one seed"
    );
}

#[test]
fn an_identical_second_seed_record_is_harmless() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    let published = device.publish(&relay).expect("publish");
    let plaintext = seed_record_of(&device);

    append_keyring_record(&relay, &device, &plaintext);

    let again = device.publish(&relay).expect("again");
    assert_eq!(again.sent, published.sent);
}

/// The plaintext of the device's confirmed type `03` record.
fn seed_record_of(device: &Device) -> Vec<u8> {
    let keys = secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    device
        .store
        .keyring_entries()
        .expect("entries")
        .iter()
        .find_map(|entry| {
            let envelope: Envelope = from_json(entry.envelope.as_bytes()).expect("envelope");
            let header = envelope.header(device.account()).expect("header");
            let record = KeyringRecord::open(
                &keys.keyring_key,
                &header.aad(),
                envelope.ciphertext.as_bytes(),
            )
            .expect("open");
            matches!(record, KeyringRecord::Unknown { record_type: 3, .. })
                .then(|| record.encode().to_vec())
        })
        .expect("a type 03 record")
}

#[test]
fn a_differing_seed_for_the_same_alg_is_a_keyring_error() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    device.publish(&relay).expect("publish");

    append_keyring_record(&relay, &device, &seed_record(1, &[7; 32]));

    let result = device.publish(&relay);
    assert!(
        matches!(result, Err(SharingError::Sync(SyncError::Keyring(_)))),
        "{result:?}"
    );
    let synced = device.engine(&relay).sync_keyring(&mut random());
    assert!(matches!(synced, Err(SyncError::Keyring(_))), "{synced:?}");
}

#[test]
fn a_seed_of_an_unknown_alg_is_kept_skipped_and_reported() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    append_keyring_record(&relay, &device, &seed_record(UNKNOWN_ALG, &[5; 40]));
    device
        .engine(&relay)
        .sync_keyring(&mut random())
        .expect("sync");
    let before = device.confirmed_records();

    let published = device.publish(&relay).expect("publish");

    assert_eq!(published.unsupported_seed_algs, vec![UNKNOWN_ALG]);
    let algs: Vec<KemAlg> = published
        .sent
        .keys
        .as_slice()
        .iter()
        .map(|key| key.alg)
        .collect();
    assert_eq!(
        algs,
        vec![KemAlg::X_WING],
        "only supported keys are published"
    );
    assert_eq!(
        device.confirmed_records(),
        before + 1,
        "kept, and a seed for 01 added"
    );
}

#[test]
fn a_share_code_fetches_verifies_and_stores_the_bundle_and_its_device() {
    let relay = sharing_relay();
    let mut dana = first_device(&relay, 1);
    let published = dana.publish(&relay).expect("publish");
    let mut ray = first_device(&relay, 2);

    let verified = ray.fetch(&relay, &dana.share_code()).expect("fetch");

    assert_eq!(verified.bundle, published.held);
    assert_eq!(verified.encryption_key.alg(), KemAlgorithm::XWing);
    assert_eq!(
        verified.encryption_key.as_bytes(),
        published.sent.keys.as_slice()[0].kem_public.as_bytes()
    );
    assert!(verified.unsupported_algs.is_empty());
    let account = tracker_core::SyncAccountId::from_bytes(*dana.account().as_bytes());
    let stored = ray
        .store
        .key_bundle(account)
        .expect("read")
        .expect("stored");
    assert_eq!(stored.keys.len(), 1);
    let device = tracker_core::DeviceId::from_bytes(*published.sent.device.device_id.as_bytes());
    assert!(
        ray.store
            .device_record(account, device)
            .expect("read")
            .is_some()
    );
    // Fetching again is harmless.
    ray.fetch(&relay, &dana.share_code()).expect("again");
}

#[test]
fn each_broken_link_of_the_chain_is_refused_and_nothing_is_stored() {
    let relay = sharing_relay();
    let mut dana = first_device(&relay, 1);
    dana.publish(&relay).expect("publish");
    let mut other = first_device(&relay, 3);
    let others = serde_json::to_value(other.publish(&relay).expect("publish").held).expect("JSON");
    let mut ray = first_device(&relay, 2);

    type Rewrite = Box<dyn Fn(&mut serde_json::Value)>;
    let cases: Vec<(&str, Rewrite, BundleError)> = vec![
        (
            "another account's bundle",
            Box::new(move |body| *body = others.clone()),
            BundleError::OtherAccount,
        ),
        (
            "another account key",
            Box::new(|body| flip(&mut body["account_key"])),
            BundleError::AccountKey,
        ),
        (
            "a forged certificate",
            Box::new(|body| flip(&mut body["device"]["certificate"])),
            BundleError::Certificate,
        ),
        (
            "another device key",
            Box::new(|body| flip(&mut body["device"]["device_key"])),
            BundleError::Certificate,
        ),
        (
            "a forged signature",
            Box::new(|body| flip(&mut body["sig"])),
            BundleError::Signature,
        ),
        (
            "a substituted key",
            Box::new(|body| flip(&mut body["keys"][0]["kem_public"])),
            BundleError::Signature,
        ),
        (
            "another person ID",
            Box::new(|body| flip(&mut body["person_id"])),
            BundleError::Signature,
        ),
    ];
    for (case, rewrite, expected) in cases {
        let tampered = Rewriting {
            inner: relay.clone(),
            rewrite,
        };
        let result = ray.fetch(&tampered, &dana.share_code());
        assert!(
            matches!(result, Err(SharingError::InvalidBundle(error)) if error == expected),
            "{case}: {result:?}"
        );
    }
    let account = tracker_core::SyncAccountId::from_bytes(*dana.account().as_bytes());
    assert_eq!(ray.store.key_bundle(account).expect("read"), None);
}

#[test]
fn a_key_list_of_the_wrong_form_is_refused_after_the_signature() {
    let relay = sharing_relay();
    let mut dana = first_device(&relay, 1);
    let held = dana.publish(&relay).expect("publish").held;
    let key = held.keys.as_slice()[0].kem_public.as_bytes().to_vec();
    let mut ray = first_device(&relay, 2);

    for (case, keys, expected) in [
        (
            "out of order",
            vec![(UNKNOWN_ALG, vec![1; 50]), (1, key.clone())],
            BundleError::KeyList(InvalidKeyBundle::KeyOrder),
        ),
        (
            "repeated",
            vec![(1, key.clone()), (1, key.clone())],
            BundleError::KeyList(InvalidKeyBundle::KeyOrder),
        ),
        (
            "of the wrong length",
            vec![(1, key[..1000].to_vec())],
            BundleError::KeyList(InvalidKeyBundle::KeyLength),
        ),
        (
            "with alg 0",
            vec![(0, vec![1; 50]), (1, key.clone())],
            BundleError::KeyList(InvalidKeyBundle::Alg),
        ),
        (
            "none supported",
            vec![(UNKNOWN_ALG, vec![1; 50])],
            BundleError::NoSupportedKey,
        ),
    ] {
        let tampered = serving(&relay, signed_bundle(&dana, &held, &keys));
        let result = ray.fetch(&tampered, &dana.share_code());
        assert!(
            matches!(result, Err(SharingError::InvalidBundle(error)) if error == expected),
            "{case}: {result:?}"
        );
    }
}

#[test]
fn a_key_of_an_unknown_alg_beside_01_is_stored_and_never_used() {
    let relay = sharing_relay();
    let mut dana = first_device(&relay, 1);
    let held = dana.publish(&relay).expect("publish").held;
    let key = held.keys.as_slice()[0].kem_public.as_bytes().to_vec();
    let mut ray = first_device(&relay, 2);
    let bundle = signed_bundle(
        &dana,
        &held,
        &[(1, key.clone()), (UNKNOWN_ALG, vec![1; 50])],
    );

    let verified = ray
        .fetch(&serving(&relay, bundle), &dana.share_code())
        .expect("fetch");

    assert_eq!(verified.encryption_key.alg(), KemAlgorithm::XWing);
    assert_eq!(verified.encryption_key.as_bytes(), key.as_slice());
    assert_eq!(
        verified.unsupported_algs,
        vec![KemAlg::new(UNKNOWN_ALG).expect("alg")]
    );
    let account = tracker_core::SyncAccountId::from_bytes(*dana.account().as_bytes());
    let stored = ray
        .store
        .key_bundle(account)
        .expect("read")
        .expect("stored");
    assert_eq!(
        stored.keys.keys().copied().collect::<Vec<_>>(),
        vec![1, UNKNOWN_ALG]
    );
}

#[test]
fn a_bundle_that_drops_or_changes_a_verified_key_is_a_relay_fault() {
    let relay = sharing_relay();
    let mut dana = first_device(&relay, 1);
    let held = dana.publish(&relay).expect("publish").held;
    let key = held.keys.as_slice()[0].kem_public.as_bytes().to_vec();
    let account = tracker_core::SyncAccountId::from_bytes(*dana.account().as_bytes());

    // Changed: another key for alg 01.
    let mut ray = first_device(&relay, 2);
    ray.fetch(&relay, &dana.share_code()).expect("verified");
    let stored = ray.store.key_bundle(account).expect("read");
    let changed = signed_bundle(&dana, &held, &[(1, x_wing_public_key())]);
    let result = ray.fetch(&serving(&relay, changed), &dana.share_code());
    assert!(
        matches!(result, Err(SharingError::BundleNotExtended)),
        "{result:?}"
    );
    assert_eq!(ray.store.key_bundle(account).expect("read"), stored, "kept");

    // Dropped: the relay returns to a shorter bundle.
    let mut sam = first_device(&relay, 3);
    let longer = signed_bundle(&dana, &held, &[(1, key), (UNKNOWN_ALG, vec![1; 50])]);
    sam.fetch(&serving(&relay, longer), &dana.share_code())
        .expect("verified");
    let stored = sam.store.key_bundle(account).expect("read");
    let result = sam.fetch(&relay, &dana.share_code());
    assert!(
        matches!(result, Err(SharingError::BundleNotExtended)),
        "{result:?}"
    );
    assert_eq!(sam.store.key_bundle(account).expect("read"), stored, "kept");
}

#[test]
fn a_bundle_that_extends_the_verified_one_is_accepted_and_stored() {
    let relay = sharing_relay();
    let mut dana = first_device(&relay, 1);
    let held = dana.publish(&relay).expect("publish").held;
    let key = held.keys.as_slice()[0].kem_public.as_bytes().to_vec();
    let account = tracker_core::SyncAccountId::from_bytes(*dana.account().as_bytes());
    let mut ray = first_device(&relay, 2);
    ray.fetch(&relay, &dana.share_code()).expect("verified");

    let longer = signed_bundle(&dana, &held, &[(1, key), (UNKNOWN_ALG, vec![1; 50])]);
    ray.fetch(&serving(&relay, longer), &dana.share_code())
        .expect("extended");

    let stored = ray
        .store
        .key_bundle(account)
        .expect("read")
        .expect("stored");
    assert_eq!(
        stored.keys.keys().copied().collect::<Vec<_>>(),
        vec![1, UNKNOWN_ALG]
    );
}

#[test]
fn a_relay_without_sharing_gets_no_sharing_request() {
    let plain = InProcess::new();
    let mut dana = first_device(&plain, 1);
    let mut ray = first_device(&plain, 2);
    let before = dana.confirmed_records();
    let keys = Counting {
        inner: plain.clone(),
        path: "/v1/keys",
        count: AtomicUsize::new(0),
    };
    let accounts = Counting {
        inner: plain.clone(),
        path: "/v1/accounts/",
        count: AtomicUsize::new(0),
    };
    let keyring = Counting {
        inner: plain.clone(),
        path: "/v1/streams/",
        count: AtomicUsize::new(0),
    };

    let published = dana.publish(&keys);
    let ensured = dana.engine(&keyring).ensure_encryption_key(&mut random());
    let fetched = ray.fetch(&accounts, &dana.share_code());

    for result in [published.map(|_| ()), ensured, fetched.map(|_| ())] {
        assert!(
            matches!(result, Err(SharingError::RelayWithoutSharing)),
            "{result:?}"
        );
    }
    assert_eq!(keys.count.into_inner(), 0);
    assert_eq!(accounts.count.into_inner(), 0);
    assert_eq!(keyring.count.into_inner(), 0, "no seed appended");
    assert_eq!(dana.confirmed_records(), before);
    let message = SharingError::RelayWithoutSharing.to_string();
    assert!(message.contains("upgraded"), "{message}");
}

#[test]
fn an_interrupted_publication_is_resumed() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    let dropped = Failing {
        inner: relay.clone(),
        path: "/v1/keys",
        after_sending: true,
        failures: AtomicUsize::new(1),
    };

    let result = device.publish(&dropped);
    assert!(
        matches!(result, Err(SharingError::Sync(SyncError::Offline(_)))),
        "{result:?}"
    );
    let published = device.publish(&dropped).expect("resumed");

    assert_eq!(published.held, published.sent);
    assert_eq!(device.publish(&relay).expect("again").sent, published.sent);
}

#[test]
fn the_own_share_code_is_refused() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    let counting = Counting {
        inner: relay.clone(),
        path: "/",
        count: AtomicUsize::new(0),
    };

    let result = device.fetch(&counting, &device.share_code());

    assert!(
        matches!(result, Err(SharingError::OwnShareCode)),
        "{result:?}"
    );
    assert_eq!(counting.count.into_inner(), 0, "nothing was sent");
}

#[test]
fn an_unknown_share_code_has_no_bundle() {
    let relay = sharing_relay();
    let mut ray = first_device(&relay, 2);
    let code = ShareCode::from(SyncAccountId::from_bytes([42; 32]));

    let result = ray.fetch(&relay, &code);

    assert!(
        matches!(result, Err(SharingError::NoKeyBundle)),
        "{result:?}"
    );
}

#[test]
fn a_relay_bundle_with_another_key_for_this_account_stops_sharing() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    // A device of the account published another key for alg 01 first.
    let conflicting = signed_bundle(&device, &own_bundle(&device), &[(1, x_wing_public_key())]);
    put_bundle(&relay, &device, &conflicting);

    let result = device.publish(&relay);

    assert!(
        matches!(result, Err(SharingError::KeyConflict)),
        "{result:?}"
    );
}

#[test]
fn a_relay_holding_more_keys_is_accepted() {
    let relay = sharing_relay();
    let mut device = first_device(&relay, 1);
    let sent = device.publish(&relay).expect("publish").sent;
    let key = sent.keys.as_slice()[0].kem_public.as_bytes().to_vec();
    put_bundle(
        &relay,
        &device,
        &signed_bundle(&device, &sent, &[(1, key), (UNKNOWN_ALG, vec![1; 50])]),
    );

    let published = device.publish(&relay).expect("publish");

    assert_eq!(published.held.keys.as_slice().len(), 2);
    assert!(published.held.extends(&published.sent));
}

#[test]
fn kem_algorithms_agree_with_the_wire_algs() {
    for tag in 0..=u8::MAX {
        let crypto = KemAlgorithm::from_tag(tag).ok();
        let wire = KemAlg::new(tag);
        if let Some(alg) = crypto {
            assert_eq!(alg.tag(), tag);
            let wire = wire.expect("a supported alg is a wire alg");
            assert_eq!(
                wire.public_key_length(),
                Some(alg.public_key_len()),
                "{tag}"
            );
            assert_eq!(
                wire.ciphertext_length(),
                Some(alg.ciphertext_len()),
                "{tag}"
            );
        } else {
            assert_eq!(
                wire.and_then(KemAlg::public_key_length),
                None,
                "the wire knows the length of alg {tag}, which crypto does not support"
            );
            assert_eq!(wire.and_then(KemAlg::ciphertext_length), None, "{tag}");
        }
    }
    assert_eq!(
        KemAlgorithm::XWing.tag(),
        KemAlg::X_WING.get(),
        "alg 01 is X-Wing on both sides"
    );
}
