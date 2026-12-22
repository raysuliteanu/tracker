//! Known-answer tests for the signed and authenticated byte frames. The vectors
//! were generated from docs/sync-encryption.md and docs/sync-wire-protocol.md,
//! not by this crate.

#![allow(clippy::expect_used)]

use serde_json::Value;
use tracker_proto::{
    AccountKey, Action, AuthProof, BundleKey, BundleKeys, BundleSignature, Certificate, Challenge,
    Ciphertext, Device, DeviceId, DeviceKey, Envelope, EnvelopeHeader, EnvelopeSignature,
    Invitation, InvitationHeader, InvitationId, InvitationSignature, KemAlg, KemCiphertext,
    KemPublicKey, KeyBundle, Origin, PersonId, RosterEntry, RosterHash, RosterRecord,
    RosterSignature, Sequence, ShareCode, StreamId, SyncAccountId, UnsupportedVersion, WireOpId,
    device_certificate_frame,
};

fn vectors() -> Value {
    serde_json::from_str(include_str!("../vectors/frames.json")).expect("vectors should be JSON")
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("vector should be hex"))
        .collect()
}

fn input<const N: usize>(name: &str) -> [u8; N] {
    unhex(vectors()["inputs"][name].as_str().expect("input"))
        .try_into()
        .expect("input should have the specified length")
}

fn input_bytes(name: &str) -> Vec<u8> {
    unhex(vectors()["inputs"][name].as_str().expect("input"))
}

fn input_number(name: &str) -> u64 {
    vectors()["inputs"][name].as_u64().expect("input number")
}

fn frame(name: &str) -> Vec<u8> {
    unhex(vectors()["frames"][name].as_str().expect("frame"))
}

fn header() -> EnvelopeHeader {
    EnvelopeHeader {
        account: SyncAccountId::from_bytes(input("sync_account_id")),
        stream: StreamId::from_bytes(input("stream")),
        op_id: WireOpId::from_bytes(input("op_id")),
        key_epoch: 0x0102_0304,
        device: DeviceId::from_bytes(input("device_id")),
    }
}

fn ciphertext() -> Ciphertext {
    Ciphertext::try_from(input::<40>("ciphertext").to_vec()).expect("ciphertext should be valid")
}

fn envelope(v: u32) -> Envelope {
    let header = header();
    Envelope {
        v,
        stream: header.stream,
        op_id: header.op_id,
        key_epoch: header.key_epoch,
        device: header.device,
        ciphertext: ciphertext(),
        sig: EnvelopeSignature::from_bytes([6; 64]),
    }
}

#[test]
fn envelope_frames_match_the_vectors() {
    assert_eq!(header().aad(), frame("envelope_aad"));
    assert_eq!(
        header().signature_frame(&ciphertext()),
        frame("envelope_signature")
    );
}

#[test]
fn a_received_envelope_gives_the_header_that_was_signed() {
    let account = SyncAccountId::from_bytes(input("sync_account_id"));

    assert_eq!(envelope(1).header(account), Ok(header()));
}

#[test]
fn an_envelope_of_another_version_has_no_header() {
    let account = SyncAccountId::from_bytes(input("sync_account_id"));

    for v in [0, 2] {
        assert_eq!(envelope(v).header(account), Err(UnsupportedVersion(v)));
    }
}

#[test]
fn the_device_certificate_frame_matches_the_vector() {
    let frame_bytes = device_certificate_frame(
        SyncAccountId::from_bytes(input("sync_account_id")),
        DeviceId::from_bytes(input("device_id")),
        DeviceKey::from_bytes(input("device_key")),
    );

    assert_eq!(frame_bytes, frame("device_certificate"));
}

#[test]
fn the_auth_proof_frame_matches_the_vector_for_each_action() {
    let vectors = vectors();
    let origin: Origin = vectors["inputs"]["origin"]
        .as_str()
        .expect("origin")
        .parse()
        .expect("origin should be canonical");

    for (action, name) in [
        (Action::Create, "auth_proof_create"),
        (Action::Join, "auth_proof_join"),
        (Action::Session, "auth_proof_session"),
    ] {
        let proof = AuthProof {
            action,
            origin: &origin,
            account: SyncAccountId::from_bytes(input("sync_account_id")),
            device: DeviceId::from_bytes(input("device_id")),
            device_key: DeviceKey::from_bytes(input("device_key")),
            challenge: Challenge::from_bytes(input("challenge")),
        };
        assert_eq!(proof.frame(), frame(name), "{name}");
    }
}

#[test]
fn canonical_origins_are_accepted() {
    for text in [
        "https://relay.example",
        "https://relay.example:8443",
        "https://xn--bcher-kva.example",
        "https://192.0.2.1",
        "https://[2001:db8::1]:8443",
        "https://[::1]",
        "https://relay",
        "https://a-b.example:1",
        "https://relay.example:65535",
        "https://10.0.0.255:8443",
    ] {
        let origin: Origin = text.parse().unwrap_or_else(|_| panic!("{text}"));
        assert_eq!(origin.as_str(), text);
    }
}

#[test]
fn other_origins_are_rejected() {
    let long_host = format!("https://{}example", "a.".repeat(260));
    for text in [
        "",
        "relay.example",
        "http://relay.example",
        "HTTPS://relay.example",
        "https://Relay.example",
        "https://bücher.example",
        "https://relay.example:443",
        "https://relay.example/",
        "https://relay.example/path",
        "https://relay.example?q",
        "https://relay.example#f",
        "https://user@relay.example",
        "https://[2001:DB8::1]",
        " https://relay.example",
        "https://",
        "https://:8443",
        "https://relay.example:",
        "https://relay.example:0",
        "https://relay.example:08443",
        "https://relay.example:65536",
        "https://relay..example",
        "https://.relay.example",
        "https://relay.example.",
        "https://-relay.example",
        "https://relay-.example",
        "https://relay_1.example",
        "https://relay%41.example",
        "https://1",
        "https://1.2.3",
        "https://010.0.0.1",
        "https://256.0.0.1",
        "https://0x7f.0.0.1",
        "https://relay.123",
        "https://relay.0x1",
        "https://relay.1a",
        "https://[2001:db8:0:0:0:0:0:1]",
        "https://[::ffff:1.2.3.4]",
        "https://[::1",
        "https://[relay]",
        "https://relay.example\\x",
        &format!("https://{}.example", "a".repeat(64)),
        &long_host,
    ] {
        assert!(text.parse::<Origin>().is_err(), "{text:?}");
    }
}

fn bundle_keys() -> BundleKeys {
    let other = u8::try_from(input_number("other_alg")).expect("other_alg is a byte");
    BundleKeys::new(vec![
        BundleKey {
            alg: KemAlg::X_WING,
            kem_public: KemPublicKey::try_from(input_bytes("kem_public")).expect("kem_public"),
        },
        BundleKey {
            alg: KemAlg::new(other).expect("other_alg is not zero"),
            kem_public: KemPublicKey::try_from(input_bytes("other_kem_public"))
                .expect("other_kem_public"),
        },
    ])
    .expect("the keys are in order")
}

#[test]
fn the_key_bundle_frame_matches_the_vector() {
    let bundle = KeyBundle {
        account_id: SyncAccountId::from_bytes(input("sync_account_id")),
        account_key: AccountKey::from_bytes(input("account_key")),
        person_id: PersonId::from_bytes(input("person_id")),
        keys: bundle_keys(),
        device: Device {
            device_id: DeviceId::from_bytes(input("device_id")),
            device_key: DeviceKey::from_bytes(input("device_key")),
            certificate: Certificate::from_bytes([9; 64]),
        },
        sig: BundleSignature::from_bytes([9; 64]),
    };

    assert_eq!(bundle.signature_frame(), frame("key_bundle"));
}

#[test]
fn the_account_key_hashes_to_the_sync_account_id() {
    assert_eq!(
        AccountKey::from_bytes(input("account_key")).sync_account_id(),
        SyncAccountId::from_bytes(input("sync_account_id"))
    );
}

fn epoch() -> u32 {
    u32::try_from(input_number("roster_epoch")).expect("roster_epoch is a u32")
}

fn owner_record() -> RosterRecord {
    RosterRecord::Owner {
        account_key: AccountKey::from_bytes(input("account_key")),
        person_id: PersonId::from_bytes(input("person_id")),
        epoch: epoch(),
    }
}

fn member_record() -> RosterRecord {
    RosterRecord::Member {
        account_id: SyncAccountId::from_bytes(input("member_account")),
        account_key: AccountKey::from_bytes(input("member_account_key")),
        person_id: PersonId::from_bytes(input("member_person_id")),
        epoch: epoch(),
    }
}

fn roster_entry(index: u64, prev: RosterHash, record: &RosterRecord, sig: &str) -> RosterEntry {
    RosterEntry {
        v: 1,
        owner: SyncAccountId::from_bytes(input("sync_account_id")),
        stream: StreamId::from_bytes(input("stream")),
        index: Sequence::new(index).expect("index"),
        prev,
        device: DeviceId::from_bytes(input("device_id")),
        record: record.encode(),
        sig: RosterSignature::from_bytes(input(sig)),
    }
}

#[test]
fn the_roster_records_match_the_vectors() {
    assert_eq!(
        owner_record().encode().as_bytes(),
        frame("roster_owner_record")
    );
    assert_eq!(
        member_record().encode().as_bytes(),
        frame("roster_member_record")
    );
}

#[test]
fn the_roster_entry_frames_and_chain_match_the_vectors() {
    let owner = roster_entry(1, RosterHash::ZERO, &owner_record(), "owner_entry_sig");
    assert_eq!(owner.signature_frame(), Ok(frame("roster_entry_owner")));
    let owner_hash = owner.chain_hash().expect("version 1");
    assert_eq!(
        owner_hash.as_bytes().as_slice(),
        frame("roster_entry_owner_hash")
    );
    assert_eq!(owner.record(), Ok(owner_record()));

    let member = roster_entry(2, owner_hash, &member_record(), "member_entry_sig");
    assert_eq!(member.signature_frame(), Ok(frame("roster_entry_member")));
    assert_eq!(
        member.chain_hash().map(|hash| hash.as_bytes().to_vec()),
        Ok(frame("roster_entry_member_hash"))
    );
    assert_eq!(member.record(), Ok(member_record()));
}

/// Accepts the vector signatures of the owner's device, which are fixed bytes,
/// as the signatures of exactly the vector frames.
struct VectorSigners;

impl tracker_proto::RosterSigners for VectorSigners {
    fn certified_key(
        &self,
        owner: SyncAccountId,
        owner_key: &AccountKey,
        device: DeviceId,
    ) -> Option<DeviceKey> {
        (owner_key.sync_account_id() == owner && device == DeviceId::from_bytes(input("device_id")))
            .then(|| DeviceKey::from_bytes(input("device_key")))
    }

    fn verifies(&self, key: &DeviceKey, message: &[u8], sig: &RosterSignature) -> bool {
        *key == DeviceKey::from_bytes(input("device_key"))
            && [
                ("roster_entry_owner", "owner_entry_sig"),
                ("roster_entry_member", "member_entry_sig"),
            ]
            .iter()
            .any(|(entry, signature)| {
                message == frame(entry) && *sig == RosterSignature::from_bytes(input(signature))
            })
    }
}

#[test]
fn the_vector_entries_verify_as_a_chain() {
    let owner = roster_entry(1, RosterHash::ZERO, &owner_record(), "owner_entry_sig");
    let owner_hash = owner.chain_hash().expect("version 1");
    let member = roster_entry(2, owner_hash, &member_record(), "member_entry_sig");
    let chain = tracker_proto::RosterChain::verify(
        SyncAccountId::from_bytes(input("sync_account_id")),
        StreamId::from_bytes(input("stream")),
        &[owner, member],
        &VectorSigners,
    )
    .expect("the vector roster verifies");
    assert_eq!(
        chain.head_hash().as_bytes().as_slice(),
        frame("roster_entry_member_hash")
    );
    assert_eq!(chain.epoch(), epoch());
    assert_eq!(chain.accounts().len(), 2);
}

#[test]
fn a_roster_entry_of_another_version_has_no_frame() {
    for v in [0, 2] {
        let mut entry = roster_entry(1, RosterHash::ZERO, &owner_record(), "owner_entry_sig");
        entry.v = v;
        assert_eq!(entry.signature_frame(), Err(UnsupportedVersion(v)));
        assert_eq!(entry.chain_hash(), Err(UnsupportedVersion(v)));
    }
}

fn invitation_header() -> InvitationHeader {
    InvitationHeader {
        sender: SyncAccountId::from_bytes(input("sync_account_id")),
        recipient: SyncAccountId::from_bytes(input("member_account")),
        stream: StreamId::from_bytes(input("stream")),
        id: InvitationId::from_bytes(input("invite_id")),
        alg: KemAlg::X_WING,
        device: DeviceId::from_bytes(input("device_id")),
    }
}

fn kem_ct() -> KemCiphertext {
    KemCiphertext::try_from(input_bytes("kem_ct")).expect("kem_ct")
}

#[test]
fn the_invitation_frames_match_the_vectors() {
    let header = invitation_header();

    assert_eq!(header.key_info(), frame("invitation_key_info"));
    assert_eq!(header.aad(&kem_ct()), frame("invitation_aad"));
    assert_eq!(
        header.signature_frame(&kem_ct(), &ciphertext()),
        frame("invitation_signature")
    );
}

fn invitation(v: u32) -> Invitation {
    let header = invitation_header();
    Invitation {
        v,
        id: header.id,
        from: header.sender,
        to: header.recipient,
        stream: header.stream,
        alg: header.alg,
        device: header.device,
        kem_ct: kem_ct(),
        ciphertext: ciphertext(),
        sig: InvitationSignature::from_bytes([9; 64]),
    }
}

#[test]
fn a_received_invitation_gives_the_header_that_was_signed() {
    assert_eq!(invitation(1).header(), Ok(invitation_header()));
    for v in [0, 2] {
        assert_eq!(invitation(v).header(), Err(UnsupportedVersion(v)));
    }
}

#[test]
fn share_codes_match_the_vectors() {
    let vectors = vectors();
    let codes = vectors["share_codes"].as_object().expect("share codes");
    assert!(!codes.is_empty());
    for (account, code) in codes {
        let account = SyncAccountId::from_bytes(
            unhex(account)
                .try_into()
                .expect("an account ID is 32 bytes"),
        );
        let code = code.as_str().expect("code");
        assert_eq!(ShareCode::from(account).to_string(), code);
        assert_eq!(
            code.parse::<ShareCode>().map(|code| code.account()),
            Ok(account)
        );
    }
}
