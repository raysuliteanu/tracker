//! Known-answer tests for the signed and authenticated byte frames. The vectors
//! were generated from docs/sync-encryption.md and docs/sync-wire-protocol.md,
//! not by this crate.

#![allow(clippy::expect_used)]

use serde_json::Value;
use tracker_proto::{
    AccountKey, Action, AuthProof, BundleKey, BundleKeys, BundleSignature, Certificate, Challenge,
    Ciphertext, CutManifest, Device, DeviceId, DeviceKey, Envelope, EnvelopeDigest, EnvelopeHeader,
    EnvelopeSignature, Invitation, InvitationHeader, InvitationId, InvitationSignature, KemAlg,
    KemCiphertext, KemPublicKey, KeyBundle, KeyUpdate, KeyUpdateHeader, KeyUpdateId,
    KeyUpdateSignature, ManifestHash, Origin, PersonId, RosterEntry, RosterHash, RosterRecord,
    RosterSignature, Sequence, ShareCode, StreamId, SyncAccountId, UnsupportedVersion, WireOpId,
    device_certificate_frame, manifest_hash,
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
                ("roster_entry_remove", "remove_entry_sig"),
                ("roster_entry_cut", "cut_entry_sig"),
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

fn envelope_signature() -> EnvelopeSignature {
    EnvelopeSignature::from_bytes(input("envelope_sig"))
}

#[test]
fn the_envelope_digest_matches_the_vector() {
    let digest = header().digest(&ciphertext(), &envelope_signature());
    assert_eq!(digest.as_bytes().as_slice(), frame("envelope_digest"));
    let account = SyncAccountId::from_bytes(input("sync_account_id"));
    assert_eq!(envelope(1).digest(account), Ok(digest));
    assert_eq!(envelope(2).digest(account), Err(UnsupportedVersion(2)));
}

fn manifest_digests() -> Vec<EnvelopeDigest> {
    frame("cut_manifest")
        .chunks(32)
        .map(|chunk| EnvelopeDigest::from_bytes(chunk.try_into().expect("32 bytes")))
        .collect()
}

#[test]
fn the_cut_manifest_hash_matches_the_vectors() {
    let digests = manifest_digests();
    let envelope_digest = header().digest(&ciphertext(), &envelope_signature());
    assert!(digests.contains(&envelope_digest));
    assert_eq!(digests.len() as u64, input_number("cut_count"));
    let owner = SyncAccountId::from_bytes(input("sync_account_id"));
    let stream = StreamId::from_bytes(input("stream"));
    assert_eq!(
        manifest_hash(owner, stream, epoch(), &digests)
            .as_bytes()
            .as_slice(),
        frame("cut_manifest_hash")
    );
    assert_eq!(
        manifest_hash(owner, stream, epoch(), &[])
            .as_bytes()
            .as_slice(),
        frame("empty_cut_manifest_hash")
    );
    let manifest = |v| CutManifest {
        v,
        owner,
        stream,
        epoch: epoch(),
        digests: digests.clone(),
    };
    assert_eq!(
        manifest(1).hash().map(|hash| hash.as_bytes().to_vec()),
        Ok(frame("cut_manifest_hash"))
    );
    assert_eq!(manifest(2).hash(), Err(UnsupportedVersion(2)));
}

fn new_epoch() -> u32 {
    u32::try_from(input_number("new_epoch")).expect("new_epoch is a u32")
}

fn remove_record() -> RosterRecord {
    RosterRecord::Remove {
        account_id: SyncAccountId::from_bytes(input("member_account")),
        new_epoch: new_epoch(),
    }
}

fn cut_record() -> RosterRecord {
    RosterRecord::Cut {
        epoch: epoch(),
        count: input_number("cut_count"),
        manifest_hash: ManifestHash::from_bytes(
            frame("cut_manifest_hash")
                .try_into()
                .expect("a hash is 32 bytes"),
        ),
    }
}

#[test]
fn the_removal_records_match_the_vectors() {
    assert_eq!(
        remove_record().encode().as_bytes(),
        frame("roster_remove_record")
    );
    assert_eq!(cut_record().encode().as_bytes(), frame("roster_cut_record"));
}

/// The vector roster: owner, member, the member's removal, and its cut.
fn removal_entries() -> Vec<RosterEntry> {
    let owner = roster_entry(1, RosterHash::ZERO, &owner_record(), "owner_entry_sig");
    let member = roster_entry(
        2,
        owner.chain_hash().expect("version 1"),
        &member_record(),
        "member_entry_sig",
    );
    let remove = roster_entry(
        3,
        member.chain_hash().expect("version 1"),
        &remove_record(),
        "remove_entry_sig",
    );
    let cut = roster_entry(
        4,
        remove.chain_hash().expect("version 1"),
        &cut_record(),
        "cut_entry_sig",
    );
    vec![owner, member, remove, cut]
}

#[test]
fn the_removal_entry_frames_and_chain_match_the_vectors() {
    let entries = removal_entries();
    for (entry, name) in [(&entries[2], "remove"), (&entries[3], "cut")] {
        assert_eq!(
            entry.signature_frame(),
            Ok(frame(&format!("roster_entry_{name}"))),
            "{name}"
        );
        assert_eq!(
            entry.chain_hash().map(|hash| hash.as_bytes().to_vec()),
            Ok(frame(&format!("roster_entry_{name}_hash"))),
            "{name}"
        );
    }
    assert_eq!(entries[2].record(), Ok(remove_record()));
    assert_eq!(entries[3].record(), Ok(cut_record()));
}

#[test]
fn the_vector_removal_verifies_as_a_chain_with_its_manifest() {
    let chain = tracker_proto::RosterChain::verify(
        SyncAccountId::from_bytes(input("sync_account_id")),
        StreamId::from_bytes(input("stream")),
        &removal_entries(),
        &VectorSigners,
    )
    .expect("the vector roster verifies");
    assert_eq!(
        chain.head_hash().as_bytes().as_slice(),
        frame("roster_entry_cut_hash")
    );
    assert_eq!(chain.epoch(), new_epoch());
    assert_eq!(chain.uncut_epoch(), None);
    assert_eq!(chain.verify_manifest(epoch(), &manifest_digests()), Ok(()));
}

fn key_update_header() -> KeyUpdateHeader {
    KeyUpdateHeader {
        sender: SyncAccountId::from_bytes(input("sync_account_id")),
        recipient: SyncAccountId::from_bytes(input("member_account")),
        stream: StreamId::from_bytes(input("stream")),
        id: KeyUpdateId::from_bytes(input("update_id")),
        alg: KemAlg::X_WING,
        kem_key: KemPublicKey::try_from(input_bytes("kem_public"))
            .expect("kem_public")
            .hash(),
        device: DeviceId::from_bytes(input("device_id")),
        epoch: new_epoch(),
    }
}

#[test]
fn the_kem_key_hash_matches_the_vector() {
    assert_eq!(
        key_update_header().kem_key.as_bytes().as_slice(),
        frame("kem_key")
    );
}

#[test]
fn the_key_update_frames_match_the_vectors() {
    let header = key_update_header();

    assert_eq!(header.key_info(), frame("key_update_key_info"));
    assert_eq!(header.aad(&kem_ct()), frame("key_update_aad"));
    assert_eq!(
        header.signature_frame(&kem_ct(), &ciphertext()),
        frame("key_update_signature")
    );
}

#[test]
fn a_received_key_update_gives_the_header_that_was_signed() {
    let header = key_update_header();
    let update = |v| KeyUpdate {
        v,
        id: header.id,
        from: header.sender,
        to: header.recipient,
        stream: header.stream,
        epoch: header.epoch,
        alg: header.alg,
        kem_key: header.kem_key,
        device: header.device,
        kem_ct: kem_ct(),
        ciphertext: ciphertext(),
        sig: KeyUpdateSignature::from_bytes([9; 64]),
    };
    assert_eq!(update(1).header(), Ok(header));
    for v in [0, 2] {
        assert_eq!(update(v).header(), Err(UnsupportedVersion(v)));
    }
}
