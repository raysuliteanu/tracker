//! AC-27 on the relay side, with sharing: after a scenario with three
//! accounts, key bundles, a roster, an invitation in the mailbox, pushes by
//! the owner and the member, a device registration, and the removal of a
//! second member with its key update, cut and manifest, and the removal of
//! the owner's named second device with its device manifest and device cut,
//! every table holds no seeded plaintext, no device name and no secret
//! identifier, and its columns are those the relay is meant to see
//! (docs/sync-wire-protocol.md, "Sharing", "Removing a member" and "Removing
//! a device"; docs/sync-encryption.md, "What the relay sees").
//!
//! The ciphertext is sealed by the test with the real keys and formats, and
//! the seeded strings sit inside it. On Postgres, set
//! `TRACKER_TEST_POSTGRES_URL` or run `just test-postgres`.

#![allow(clippy::expect_used)]

mod support;

use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU32, Ordering},
};

use axum::{Router, http::StatusCode};
use ed25519_dalek::Signer as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use support::client::{
    Client, ORIGIN, call, cut_of, post_invitation, post_key_update, post_roster, put_manifest,
};
use tracker_crypto::{
    DeviceNameRecord, EntropyError, EpochKeys, InvitationContent, InvitationHeader, KemAlgorithm,
    KemSeed, KeyEpoch, KeyUpdateContent, KeyUpdateHeader, KeyringKey, KeyringRecord, ProjectKey,
    ProjectOpIdKey, SecureRandom,
};
use tracker_proto::{
    BundleKey, BundleKeys, Ciphertext, DeviceCutManifest, DeviceId, DeviceListEntry,
    DeviceListHash, DeviceListRecord, DeviceListSignature, DeviceManifest, Envelope,
    EnvelopeHeader, EnvelopeSignature, Invitation, InvitationId, InvitationSignature, KemAlg,
    KemCiphertext, KemKeyHash, KeyUpdate, KeyUpdateId, KeyUpdateSignature, RosterEntry, RosterHash,
    RosterRecord, StreamId, SyncAccountId, WireOpId,
};
use tracker_server::{Config, PostgresStorage, SqliteStorage, Storage, router};

/// The plaintext the people type, which the relay must never hold.
const SEEDS: [&str; 7] = [
    "Zanzibar project",
    "Quixotic task title",
    "Xylophone notes",
    "flamingo-label",
    "Ophelia Owner",
    "Mortimer Member",
    // A device name, which only the keyring holds.
    "Gertrude's phone",
];

/// The entry of `account`'s device list after `entries` that holds
/// `record`, signed by the account key.
fn list_entry(
    account: &Client,
    entries: &[DeviceListEntry],
    record: &DeviceListRecord,
) -> DeviceListEntry {
    let mut entry = DeviceListEntry {
        v: 1,
        account: account.account_id(),
        index: tracker_proto::Sequence::new(entries.len() as u64 + 1).expect("index"),
        prev: entries.last().map_or(DeviceListHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        }),
        record: record.encode(),
        sig: DeviceListSignature::from_bytes([0; 64]),
    };
    let frame = entry.signature_frame().expect("version 1");
    entry.sig = DeviceListSignature::from_bytes(account.account.sign(&frame).to_bytes());
    entry
}

/// A deterministic source, for tests only: SHA-256 of a counter.
struct TestRandom(u64);

impl SecureRandom for TestRandom {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        for chunk in destination.chunks_mut(32) {
            self.0 += 1;
            chunk.copy_from_slice(&Sha256::digest(self.0.to_be_bytes())[..chunk.len()]);
        }
        Ok(())
    }
}

/// What the scenario's people hold and the relay must not: raw bytes, and
/// text such as session tokens.
struct Secrets {
    bytes: Vec<(&'static str, Vec<u8>)>,
    text: Vec<(&'static str, String)>,
}

fn op_id(key: &ProjectOpIdKey, local: [u8; 16]) -> WireOpId {
    WireOpId::from_bytes(key.wire_op_id(&local))
}

/// `client`'s envelope of `owner`'s `stream`, carrying `ciphertext`.
fn sealed(
    client: &Client,
    owner: SyncAccountId,
    stream: StreamId,
    op_id: WireOpId,
    key_epoch: u32,
    ciphertext: Vec<u8>,
) -> Envelope {
    let header = EnvelopeHeader {
        account: owner,
        stream,
        op_id,
        key_epoch,
        device: DeviceId::from_bytes(client.device_id),
    };
    let ciphertext = Ciphertext::try_from(ciphertext).expect("ciphertext");
    let sig = client.device.sign(&header.signature_frame(&ciphertext));
    Envelope {
        v: 1,
        stream,
        op_id,
        key_epoch,
        device: header.device,
        ciphertext,
        sig: EnvelopeSignature::from_bytes(sig.to_bytes()),
    }
}

/// An op's plaintext as a client might encode it: JSON with the local IDs.
fn op(kind: &str, local: [u8; 16], fields: Value) -> Vec<u8> {
    json!({ "op": kind, "id": hex(&local), "fields": fields })
        .to_string()
        .into_bytes()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn ok(response: (StatusCode, Value)) -> Value {
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    response.1
}

async fn push(app: &Router, token: &str, uri: &str, envelopes: &[Envelope], if_head: Option<&str>) {
    let mut body = json!({ "envelopes": envelopes });
    if let Some(head) = if_head {
        body["if_head"] = json!(head);
    }
    ok(call(app, "POST", uri, Some(body), Some(token)).await).await;
}

async fn enroll(app: &Router, client: &Client) -> String {
    ok(client.create(app, None).await).await;
    client.session(app).await
}

/// Runs the whole scenario against `storage` and returns what must not reach it.
async fn scenario<S: Storage + Clone + 'static>(storage: S) -> Secrets {
    let app = router(storage, Config::new(ORIGIN.parse().expect("origin")));
    let random = &mut TestRandom(0);
    let owner = Client::new(1, 11);
    let member = Client::new(2, 21);
    let removed = Client::new(3, 31);
    let owners = enroll(&app, &owner).await;
    let members = enroll(&app, &member).await;
    let removeds = enroll(&app, &removed).await;
    let owner_id = owner.account_id();

    // Key bundles with real X-Wing keys.
    let mut kem_seeds = Vec::new();
    for (client, token, person) in [
        (&owner, &owners, 7),
        (&member, &members, 8),
        (&removed, &removeds, 9),
    ] {
        let seed = KemSeed::generate(KemAlgorithm::XWing, random).expect("seed");
        let mut bundle = client.bundle(person, &[(1, 0, 1216)]);
        bundle.keys = BundleKeys::new(vec![BundleKey {
            alg: KemAlg::X_WING,
            kem_public: tracker_proto::KemPublicKey::try_from(
                seed.public_key().as_bytes().to_vec(),
            )
            .expect("key"),
        }])
        .expect("keys");
        client.sign(&mut bundle);
        ok(call(&app, "PUT", "/v1/keys", Some(json!(bundle)), Some(token)).await).await;
        kem_seeds.push(seed);
    }
    let member_bundle = ok(call(
        &app,
        "GET",
        &format!("/v1/accounts/{}/keys", member.account_id()),
        None,
        Some(&owners),
    )
    .await)
    .await;

    // The project, its keys in the owner's keyring, and its roster.
    let project_id: [u8; 16] = tracker_crypto::random_bytes(random).expect("random");
    let stream = StreamId::from_bytes(tracker_crypto::random_bytes(random).expect("random"));
    let keyring_key = KeyringKey::from_bytes(tracker_crypto::random_bytes(random).expect("key"));
    let op_id_key = ProjectOpIdKey::from_bytes(tracker_crypto::random_bytes(random).expect("key"));
    // Epochs 1 and 2, and 3 for after the removal.
    let content_keys: Vec<[u8; 32]> = (0..3)
        .map(|_| tracker_crypto::random_bytes(random).expect("key"))
        .collect();
    let keyring = StreamId::from_bytes(tracker_crypto::keyring_stream(owner_id.as_bytes()));
    for (index, key) in content_keys.iter().enumerate() {
        let local: [u8; 16] = tracker_crypto::random_bytes(random).expect("random");
        let record = KeyringRecord::ProjectKey {
            project_id,
            stream: *stream.as_bytes(),
            epoch: KeyEpoch::new(index as u32 + 1).expect("epoch"),
            key: ProjectKey::from_bytes(*key),
        };
        let wire = WireOpId::from_bytes(Sha256::digest(local).into());
        let ciphertext = record.seal(&keyring_key, b"keyring", random).expect("seal");
        let envelope = sealed(&owner, owner_id, keyring, wire, 0, ciphertext);
        let head = index.to_string();
        push(
            &app,
            &owners,
            &format!("/v1/streams/{keyring}/ops"),
            &[envelope],
            Some(&head),
        )
        .await;
    }
    let mut entries: Vec<RosterEntry> = Vec::new();
    let mut append = async |record: &RosterRecord| {
        let prev = entries.last().map_or(RosterHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        });
        let entry = owner.roster_entry(stream, entries.len() as u64 + 1, prev, record);
        ok(post_roster(&app, &owners, &entry, entries.len() as u64).await).await;
        entries.push(entry);
    };
    for record in [
        owner.owner_record(7, 2),
        member.member_record(8, 2),
        removed.member_record(9, 2),
    ] {
        append(&record).await;
    }

    // The invitation, sealed to the member's bundle key, waiting in its mailbox.
    let invite_id: [u8; 32] = tracker_crypto::random_bytes(random).expect("random");
    let header = InvitationHeader {
        sender_account: *owner_id.as_bytes(),
        recipient_account: *member.account_id().as_bytes(),
        project_stream: *stream.as_bytes(),
        invite_id,
        alg: KemAlgorithm::XWing.tag(),
        device: owner.device_id,
    };
    let recipient_key = kem_seeds[1].public_key();
    assert_eq!(
        member_bundle["keys"][0]["kem_public"],
        json!(
            tracker_proto::KemPublicKey::try_from(recipient_key.as_bytes().to_vec()).expect("key")
        ),
        "the bundle the owner fetched holds the member's key"
    );
    let content = InvitationContent {
        project_id,
        op_id_key: ProjectOpIdKey::from_bytes(*op_id_key.expose()),
        keys: EpochKeys::new(
            content_keys
                .iter()
                .map(|key| ProjectKey::from_bytes(*key))
                .collect(),
        )
        .expect("keys"),
        project_name: SEEDS[0].to_owned(),
        owner_name: SEEDS[4].to_owned(),
    };
    let sealed_invitation = content.seal(&header, &recipient_key, random).expect("seal");
    let mut invitation = Invitation {
        v: 1,
        id: InvitationId::from_bytes(invite_id),
        from: owner_id,
        to: member.account_id(),
        stream,
        alg: KemAlg::X_WING,
        device: DeviceId::from_bytes(owner.device_id),
        kem_ct: KemCiphertext::try_from(sealed_invitation.kem_ct().to_vec()).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(sealed_invitation.ciphertext().to_vec())
            .expect("ciphertext"),
        sig: InvitationSignature::from_bytes([0; 64]),
    };
    owner.sign_invitation(&mut invitation);
    ok(post_invitation(&app, &owners, &invitation).await).await;
    ok(call(&app, "GET", "/v1/mailbox", None, Some(&members)).await).await;

    // Ops by the owner at each epoch and by the member, through both routes.
    let task_id: [u8; 16] = tracker_crypto::random_bytes(random).expect("random");
    let locals: Vec<[u8; 16]> = (0..4)
        .map(|_| tracker_crypto::random_bytes(random).expect("random"))
        .collect();
    let seal = |epoch: usize, plaintext: Vec<u8>, random: &mut TestRandom| {
        ProjectKey::from_bytes(content_keys[epoch - 1])
            .seal(b"op", &plaintext, random)
            .expect("seal")
    };
    let owner_ops = [
        sealed(
            &owner,
            owner_id,
            stream,
            op_id(&op_id_key, locals[0]),
            1,
            seal(
                1,
                op("project.create", project_id, json!({ "name": SEEDS[0] })),
                random,
            ),
        ),
        sealed(
            &owner,
            owner_id,
            stream,
            op_id(&op_id_key, locals[1]),
            2,
            seal(
                2,
                op(
                    "task.create",
                    task_id,
                    json!({ "title": SEEDS[1], "project": hex(&project_id) }),
                ),
                random,
            ),
        ),
    ];
    push(
        &app,
        &owners,
        &format!("/v1/streams/{stream}/ops"),
        &owner_ops,
        None,
    )
    .await;
    let member_ops = [
        sealed(
            &member,
            owner_id,
            stream,
            op_id(&op_id_key, locals[2]),
            2,
            seal(
                2,
                op(
                    "task.edit",
                    task_id,
                    json!({ "notes": SEEDS[2], "labels": [SEEDS[3]] }),
                ),
                random,
            ),
        ),
        sealed(
            &member,
            owner_id,
            stream,
            op_id(&op_id_key, locals[3]),
            2,
            seal(
                2,
                op("person.set", [8; 16], json!({ "display_name": SEEDS[5] })),
                random,
            ),
        ),
    ];
    let shared = format!("/v1/accounts/{owner_id}/streams/{stream}");
    push(&app, &members, &format!("{shared}/ops"), &member_ops, None).await;
    ok(call(
        &app,
        "GET",
        &format!("{shared}?after=0"),
        None,
        Some(&members),
    )
    .await)
    .await;

    // The owner registers a device of the member's that the relay lacks.
    let second_device = Client::new(2, 22);
    ok(call(
        &app,
        "POST",
        &format!("/v1/accounts/{}/devices", member.account_id()),
        Some(json!({ "device": second_device.device_record() })),
        Some(&owners),
    )
    .await)
    .await;

    // The removal: the epoch-3 key sealed to the member that stays, the
    // removal record, and the cut of epoch 2 with its manifest.
    let update_id: [u8; 32] = tracker_crypto::random_bytes(random).expect("random");
    let update_header = KeyUpdateHeader {
        sender_account: *owner_id.as_bytes(),
        recipient_account: *member.account_id().as_bytes(),
        project_stream: *stream.as_bytes(),
        update_id,
        alg: KemAlgorithm::XWing.tag(),
        kem_key: recipient_key.hash(),
        device: owner.device_id,
        epoch: KeyEpoch::new(3).expect("epoch"),
    };
    let sealed_update = KeyUpdateContent {
        project_id,
        epoch: KeyEpoch::new(3).expect("epoch"),
        content_key: ProjectKey::from_bytes(content_keys[2]),
    }
    .seal(&update_header, &recipient_key, random)
    .expect("seal");
    let mut update = KeyUpdate {
        v: 1,
        id: KeyUpdateId::from_bytes(update_id),
        from: owner_id,
        to: member.account_id(),
        stream,
        epoch: 3,
        alg: KemAlg::X_WING,
        kem_key: KemKeyHash::from_bytes(recipient_key.hash()),
        device: DeviceId::from_bytes(owner.device_id),
        kem_ct: KemCiphertext::try_from(sealed_update.kem_ct().to_vec()).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(sealed_update.ciphertext().to_vec()).expect("ciphertext"),
        sig: KeyUpdateSignature::from_bytes([0; 64]),
    };
    owner.sign_key_update(&mut update);
    ok(post_key_update(&app, &owners, &update).await).await;
    ok(call(&app, "GET", "/v1/key-updates", None, Some(&members)).await).await;
    append(&RosterRecord::Remove {
        account_id: removed.account_id(),
        new_epoch: 3,
    })
    .await;
    let manifest = owner.manifest(stream, 2, &[&owner_ops[1], &member_ops[0], &member_ops[1]]);
    ok(put_manifest(&app, &owners, &manifest).await).await;
    append(&cut_of(&manifest)).await;
    ok(call(
        &app,
        "GET",
        &format!("{shared}/cuts/2?after=0"),
        None,
        Some(&members),
    )
    .await)
    .await;

    // A second device of the owner's, named in the keyring, writes in the
    // project, and is removed: the owner's device list, the device manifest,
    // the removal, and the device cut in the roster with its manifest.
    let phone = Client::new(1, 12);
    ok(phone.join(&app).await).await;
    let phones = phone.session(&app).await;
    let mut list: Vec<DeviceListEntry> = Vec::new();
    for record in [
        DeviceListRecord::Add {
            device_id: DeviceId::from_bytes(owner.device_id),
            device_key: owner.device_key(),
            time: 1,
        },
        DeviceListRecord::Add {
            device_id: DeviceId::from_bytes(phone.device_id),
            device_key: phone.device_key(),
            time: 2,
        },
    ] {
        let entry = list_entry(&owner, &list, &record);
        let body = json!({ "entry": entry, "if_head": list.len().to_string() });
        ok(call(&app, "POST", "/v1/device-list", Some(body), Some(&owners)).await).await;
        list.push(entry);
    }
    let name = DeviceNameRecord::new(phone.device_id, SEEDS[6].to_owned()).expect("name");
    let named = sealed(
        &phone,
        owner_id,
        keyring,
        WireOpId::from_bytes(tracker_crypto::random_bytes(random).expect("random")),
        0,
        keyring_key
            .seal(b"keyring", &name.encode(), random)
            .expect("seal"),
    );
    push(
        &app,
        &phones,
        &format!("/v1/streams/{keyring}/ops"),
        std::slice::from_ref(&named),
        Some("3"),
    )
    .await;
    let phone_local: [u8; 16] = tracker_crypto::random_bytes(random).expect("random");
    let phone_op = sealed(
        &phone,
        owner_id,
        stream,
        op_id(&op_id_key, phone_local),
        3,
        seal(
            3,
            op("task.edit", task_id, json!({ "notes": SEEDS[2] })),
            random,
        ),
    );
    push(
        &app,
        &phones,
        &format!("/v1/streams/{stream}/ops"),
        std::slice::from_ref(&phone_op),
        None,
    )
    .await;
    let mut phone_digests = vec![
        named.digest(owner_id).expect("version 1"),
        phone_op.digest(owner_id).expect("version 1"),
    ];
    phone_digests.sort();
    let device_manifest = DeviceManifest {
        v: 1,
        account: owner_id,
        device: DeviceId::from_bytes(phone.device_id),
        digests: phone_digests,
    };
    let manifest_uri = format!(
        "/v1/device-list/manifests/{}",
        DeviceId::from_bytes(phone.device_id)
    );
    ok(call(
        &app,
        "PUT",
        &manifest_uri,
        Some(json!(device_manifest)),
        Some(&owners),
    )
    .await)
    .await;
    let removal = list_entry(
        &owner,
        &list,
        &DeviceListRecord::Remove {
            device_id: device_manifest.device,
            time: 3,
            count: 2,
            manifest_hash: device_manifest.hash().expect("version 1"),
        },
    );
    let body = json!({ "entry": removal, "if_head": "2" });
    ok(call(&app, "POST", "/v1/device-list", Some(body), Some(&owners)).await).await;
    let device_cut_manifest = DeviceCutManifest {
        v: 1,
        owner: owner_id,
        stream,
        account: owner_id,
        device: device_manifest.device,
        digests: vec![phone_op.digest(owner_id).expect("version 1")],
    };
    let device_cut_uri = format!("{shared}/device-cuts/{owner_id}/{}", device_manifest.device);
    ok(call(
        &app,
        "PUT",
        &device_cut_uri,
        Some(json!(device_cut_manifest)),
        Some(&owners),
    )
    .await)
    .await;
    append(&RosterRecord::DeviceCut {
        account_id: owner_id,
        device_id: device_manifest.device,
        count: 1,
        manifest_hash: device_cut_manifest.hash().expect("version 1"),
    })
    .await;
    ok(call(
        &app,
        "GET",
        &format!("{device_cut_uri}?after=0"),
        None,
        Some(&members),
    )
    .await)
    .await;

    let mut bytes: Vec<(&'static str, Vec<u8>)> = vec![
        ("project ID", project_id.to_vec()),
        ("task ID", task_id.to_vec()),
        ("project op-ID key", op_id_key.expose().to_vec()),
        ("keyring key", keyring_key.expose().to_vec()),
        ("owner's account seed", owner.account.to_bytes().to_vec()),
        ("member's account seed", member.account.to_bytes().to_vec()),
        ("owner's device seed", owner.device.to_bytes().to_vec()),
        ("member's device seed", member.device.to_bytes().to_vec()),
        (
            "member's second device seed",
            second_device.device.to_bytes().to_vec(),
        ),
        (
            "removed member's account seed",
            removed.account.to_bytes().to_vec(),
        ),
        (
            "removed member's device seed",
            removed.device.to_bytes().to_vec(),
        ),
        (
            "owner's removed device seed",
            phone.device.to_bytes().to_vec(),
        ),
        ("removed device's local op ID", phone_local.to_vec()),
    ];
    for key in &content_keys {
        bytes.push(("content key", key.to_vec()));
    }
    for local in &locals {
        bytes.push(("local op ID", local.to_vec()));
    }
    for seed in &kem_seeds {
        bytes.push(("KEM seed", seed.expose().to_vec()));
    }
    Secrets {
        bytes,
        text: vec![
            ("owner's session token", owners),
            ("member's session token", members),
            ("removed member's session token", removeds),
            ("removed device's session token", phones),
        ],
    }
}

/// The columns of each table: identifiers and opaque bytes that the relay is
/// meant to see. That is the sync account and its devices, stream grouping,
/// opaque op IDs, epochs, sizes, sequence numbers and times
/// (docs/sync-encryption.md, "Threat model"); and, for a shared project, the
/// members' account IDs, account keys and person IDs, when each was added,
/// and each account's public encryption key ("Sharing"). A column added
/// later fails here until it is checked against those lists.
const SCHEMA: &[(&str, &[&str])] = &[
    // The sync account, its public key and its keyring stream, which is
    // derived from the account ID; usage counters.
    (
        "accounts",
        &[
            "account_id",
            "account_key",
            "created_at",
            "keyring_stream",
            "stored_bytes",
            "window_ops",
            "window_start",
        ],
    ),
    // Short-lived sign-in challenges, for an account and device.
    (
        "challenges",
        &[
            "account_id",
            "action",
            "challenge",
            "device_id",
            "device_key",
            "expires_at",
        ],
    ),
    // Device manifests and device cut manifests: digests of envelopes the
    // relay holds, and their hash.
    (
        "device_cut_manifests",
        &[
            "account_id",
            "created_at",
            "device_id",
            "digests",
            "manifest_hash",
            "owner_id",
            "stream_id",
        ],
    ),
    (
        "device_manifests",
        &[
            "account_id",
            "created_at",
            "device_id",
            "digests",
            "manifest_hash",
        ],
    ),
    // Device lists: signed records of device IDs and keys, and the state
    // derived for each device.
    ("device_list_devices", &["account_id", "device_id", "state"]),
    (
        "device_list_entries",
        &[
            "account_id",
            "created_at",
            "idx",
            "prev",
            "record",
            "sig",
            "v",
        ],
    ),
    (
        "device_lists",
        &["account_id", "created_at", "head", "head_hash"],
    ),
    // The account's devices and their certificates; a device that a device
    // list enrolled has none.
    (
        "devices",
        &[
            "account_id",
            "certificate",
            "created_at",
            "device_id",
            "device_key",
        ],
    ),
    // Envelopes: opaque op IDs, epochs, signers and ciphertext.
    (
        "entries",
        &[
            "account_id",
            "ciphertext",
            "created_at",
            "device",
            "key_epoch",
            "op_id",
            "seq",
            "sig",
            "stream_id",
            "v",
        ],
    ),
    // Sealed invitations: who invites whom to which stream.
    (
        "invitations",
        &[
            "alg",
            "ciphertext",
            "created_at",
            "device",
            "invitation_id",
            "kem_ct",
            "recipient_id",
            "sender_id",
            "sig",
            "stream_id",
            "v",
        ],
    ),
    // Digests of invite codes, which belong to the operator.
    ("invites", &["digest"]),
    // Public encryption keys, with the person ID and the publishing device.
    (
        "key_bundles",
        &[
            "account_id",
            "bundle_keys",
            "certificate",
            "device_id",
            "device_key",
            "person_id",
            "sig",
            "updated_at",
        ],
    ),
    // Roster entries, signed records of public keys and person IDs.
    (
        "roster_entries",
        &[
            "created_at",
            "device",
            "idx",
            "owner_id",
            "prev",
            "record",
            "sig",
            "stream_id",
            "v",
        ],
    ),
    // Members derived from the entries.
    (
        "roster_members",
        &[
            "account_id",
            "account_key",
            "epoch",
            "idx",
            "owner_id",
            "person_id",
            "removed_idx",
            "stream_id",
        ],
    ),
    (
        "rosters",
        &[
            "created_at",
            "epoch",
            "head",
            "head_hash",
            "owner_id",
            "stream_id",
        ],
    ),
    // Manifests of closed epochs: digests of envelopes the relay holds, and
    // their hash.
    (
        "cut_manifests",
        &[
            "created_at",
            "digests",
            "epoch",
            "manifest_hash",
            "owner_id",
            "stream_id",
        ],
    ),
    // Sealed key updates: who gives whom which epoch's key for which stream.
    (
        "key_updates",
        &[
            "alg",
            "ciphertext",
            "created_at",
            "device",
            "epoch",
            "kem_ct",
            "kem_key",
            "recipient_id",
            "sender_id",
            "sig",
            "stream_id",
            "update_id",
            "v",
        ],
    ),
    // Session token digests, never the tokens.
    (
        "sessions",
        &["account_id", "device_id", "expires_at", "token_digest"],
    ),
    (
        "streams",
        &[
            "account_id",
            "head",
            "head_op",
            "kind",
            "stored_bytes",
            "stream_id",
        ],
    ),
];

fn assert_blind(
    dump: &[u8],
    schema: &BTreeMap<String, Vec<String>>,
    backend_tables: &[(&str, &[&str])],
    secrets: &Secrets,
) {
    assert!(dump.len() > 4096, "the relay wrote its data");
    let expected: BTreeMap<String, Vec<String>> = SCHEMA
        .iter()
        .chain(backend_tables)
        .map(|(table, columns)| {
            let mut columns: Vec<String> =
                columns.iter().map(|&column| column.to_owned()).collect();
            columns.sort();
            ((*table).to_owned(), columns)
        })
        .collect();
    assert_eq!(schema, &expected, "the relay's tables and columns");
    let contains = |needle: &[u8]| dump.windows(needle.len()).any(|window| window == needle);
    for seed in SEEDS {
        assert!(!contains(seed.as_bytes()), "plaintext {seed:?}");
        assert!(
            !contains(hex(seed.as_bytes()).as_bytes()),
            "plaintext {seed:?}, in hexadecimal"
        );
    }
    for (name, secret) in &secrets.bytes {
        assert!(!contains(secret), "the {name}");
        assert!(
            !contains(hex(secret).as_bytes()),
            "the {name}, in hexadecimal"
        );
    }
    for (name, secret) in &secrets.text {
        assert!(!contains(secret.as_bytes()), "the {name}");
    }
}

#[tokio::test]
async fn the_sqlite_relay_holds_no_plaintext_or_secret_identifier() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("relay.sqlite3");
    let storage = SqliteStorage::open(&path).await.expect("open");
    let secrets = scenario(storage).await;

    let connection = rusqlite::Connection::open(&path).expect("open");
    let mut schema = BTreeMap::new();
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .expect("tables")
        .query_map([], |row| row.get(0))
        .expect("tables")
        .collect::<Result<_, _>>()
        .expect("tables");
    for table in tables {
        let mut columns: Vec<String> = connection
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .expect("columns")
            .query_map([], |row| row.get(0))
            .expect("columns")
            .collect::<Result<_, _>>()
            .expect("columns");
        columns.sort();
        schema.insert(table, columns);
    }
    drop(connection);
    // The raw files, so that freed pages and the journal are read too.
    let mut dump = Vec::new();
    for entry in std::fs::read_dir(directory.path()).expect("relay files") {
        dump.extend(std::fs::read(entry.expect("file").path()).expect("read"));
    }
    assert_blind(&dump, &schema, &[], &secrets);
}

static NEXT_DATABASE: AtomicU32 = AtomicU32::new(0);

/// An empty database for one test, or `None` when no Postgres is configured
/// outside CI.
async fn fresh_database() -> Option<tokio_postgres::Config> {
    let admin: tokio_postgres::Config = match std::env::var("TRACKER_TEST_POSTGRES_URL") {
        Ok(url) => url
            .parse()
            .expect("TRACKER_TEST_POSTGRES_URL should be valid"),
        Err(_) if std::env::var_os("CI").is_some() => {
            panic!("TRACKER_TEST_POSTGRES_URL must be set in CI")
        }
        Err(_) => return None,
    };
    let name = format!(
        "tracker_blind_{}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let (client, connection) = admin
        .connect(tokio_postgres::NoTls)
        .await
        .expect("test Postgres should accept connections");
    tokio::spawn(connection);
    for statement in [
        format!("DROP DATABASE IF EXISTS {name}"),
        format!("CREATE DATABASE {name}"),
    ] {
        client.batch_execute(&statement).await.expect("database");
    }
    let mut config = admin;
    config.dbname(&name);
    Some(config)
}

#[tokio::test]
async fn the_postgres_relay_holds_no_plaintext_or_secret_identifier() {
    let Some(config) = fresh_database().await else {
        return;
    };
    let storage = PostgresStorage::connect(config.clone())
        .await
        .expect("connect");
    let secrets = scenario(storage).await;

    let (client, connection) = config
        .connect(tokio_postgres::NoTls)
        .await
        .expect("connect");
    tokio::spawn(connection);
    let mut schema: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in client
        .query(
            "SELECT table_name::text, column_name::text FROM information_schema.columns
             WHERE table_schema = current_schema()",
            &[],
        )
        .await
        .expect("columns")
    {
        schema.entry(row.get(0)).or_default().push(row.get(1));
    }
    let mut dump = Vec::new();
    for (table, columns) in &mut schema {
        columns.sort();
        // Each row as text: bytea columns appear in hexadecimal.
        for row in client
            .query(&format!("SELECT t::text FROM {table} t"), &[])
            .await
            .expect("rows")
        {
            let text: String = row.get(0);
            dump.extend(text.into_bytes());
            dump.push(b'\n');
        }
    }
    // The migrations applied, which SQLite keeps in its header.
    assert_blind(
        &dump,
        &schema,
        &[("schema_migrations", &["version"])],
        &secrets,
    );
}
