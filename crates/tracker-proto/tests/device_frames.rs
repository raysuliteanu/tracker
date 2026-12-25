//! Known-answer tests for the frames of device removal. The vectors were
//! generated from docs/sync-encryption.md by
//! `vectors/check-device-removal-vectors.py`, not by this crate.

#![allow(clippy::expect_used)]

use serde_json::Value;
use tracker_proto::{
    AccountKey, DeviceCutManifest, DeviceId, DeviceKey, DeviceListChain, DeviceListEntry,
    DeviceListHash, DeviceListKey, DeviceListRecord, DeviceListSignature, DeviceListSigners,
    DeviceManifest, DeviceState, EnvelopeDigest, KeyCheck, ManifestHash, PersonId, RosterChain,
    RosterEntry, RosterHash, RosterRecord, RosterSignature, Sequence, StreamId, SyncAccountId,
    UnsupportedVersion, device_cut_manifest_hash, device_manifest_hash,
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

fn input_number(name: &str) -> u64 {
    vectors()["inputs"][name].as_u64().expect("input number")
}

fn frame(name: &str) -> Vec<u8> {
    unhex(vectors()["frames"][name].as_str().expect("frame"))
}

fn account() -> SyncAccountId {
    SyncAccountId::from_bytes(input("sync_account_id"))
}

fn account_key() -> AccountKey {
    AccountKey::from_bytes(input("account_key"))
}

fn stream() -> StreamId {
    StreamId::from_bytes(input("stream"))
}

fn device() -> DeviceId {
    DeviceId::from_bytes(input("device_id"))
}

fn first_device() -> DeviceId {
    DeviceId::from_bytes(input("other_device_id"))
}

fn digests() -> Vec<EnvelopeDigest> {
    frame("device_manifest")
        .chunks(32)
        .map(|chunk| EnvelopeDigest::from_bytes(chunk.try_into().expect("32 bytes")))
        .collect()
}

fn hash(name: &str) -> ManifestHash {
    ManifestHash::from_bytes(frame(name).try_into().expect("a hash is 32 bytes"))
}

#[test]
fn the_device_manifest_hashes_match_the_vectors() {
    let digests = digests();
    assert_eq!(digests.len() as u64, input_number("device_manifest_count"));
    assert_eq!(
        device_manifest_hash(account(), device(), &digests),
        hash("device_manifest_hash")
    );
    assert_eq!(
        device_manifest_hash(account(), device(), &[]),
        hash("empty_device_manifest_hash")
    );
    assert_eq!(
        device_cut_manifest_hash(account(), stream(), account(), device(), &digests),
        hash("device_cut_manifest_hash")
    );
    assert_eq!(
        device_cut_manifest_hash(account(), stream(), account(), device(), &[]),
        hash("empty_device_cut_manifest_hash")
    );

    let manifest = |v| DeviceManifest {
        v,
        account: account(),
        device: device(),
        digests: digests.clone(),
    };
    assert_eq!(manifest(1).hash(), Ok(hash("device_manifest_hash")));
    assert_eq!(manifest(2).hash(), Err(UnsupportedVersion(2)));
    let cut_manifest = |v| DeviceCutManifest {
        v,
        owner: account(),
        stream: stream(),
        account: account(),
        device: device(),
        digests: digests.clone(),
    };
    assert_eq!(cut_manifest(1).hash(), Ok(hash("device_cut_manifest_hash")));
    assert_eq!(cut_manifest(2).hash(), Err(UnsupportedVersion(2)));
}

fn time() -> u64 {
    input_number("device_list_time")
}

/// The vector list's records with their names and signatures, in order.
fn list_records() -> Vec<(&'static str, DeviceListRecord, &'static str)> {
    vec![
        (
            "add_first",
            DeviceListRecord::Add {
                device_id: first_device(),
                device_key: DeviceKey::from_bytes(input("other_device_key")),
                time: time(),
            },
            "device_list_add_first_sig",
        ),
        (
            "add",
            DeviceListRecord::Add {
                device_id: device(),
                device_key: DeviceKey::from_bytes(input("device_key")),
                time: time() + 1,
            },
            "device_list_add_sig",
        ),
        (
            "retire",
            DeviceListRecord::Retire {
                device_id: device(),
                time: time() + 2,
            },
            "device_list_retire_sig",
        ),
        (
            "remove",
            DeviceListRecord::Remove {
                device_id: device(),
                time: time() + 3,
                count: input_number("device_manifest_count"),
                manifest_hash: hash("device_manifest_hash"),
            },
            "device_list_remove_sig",
        ),
        (
            "generation",
            DeviceListRecord::Generation {
                generation: u32::try_from(input_number("generation")).expect("a u32"),
                key_check: KeyCheck::from_bytes(input("key_check")),
                time: time() + 4,
            },
            "device_list_generation_sig",
        ),
    ]
}

fn list_entries() -> Vec<DeviceListEntry> {
    let mut prev = DeviceListHash::ZERO;
    let mut entries = Vec::new();
    for (at, (_, record, sig)) in list_records().into_iter().enumerate() {
        let entry = DeviceListEntry {
            v: 1,
            account: account(),
            index: Sequence::new(at as u64 + 1).expect("index"),
            prev,
            record: record.encode(),
            sig: DeviceListSignature::from_bytes(input(sig)),
        };
        prev = entry.chain_hash().expect("version 1");
        entries.push(entry);
    }
    entries
}

#[test]
fn the_device_list_records_and_entries_match_the_vectors() {
    for ((name, record, _), entry) in list_records().into_iter().zip(list_entries()) {
        let record_name = match name {
            "add_first" => "device_list_add_first_record".to_owned(),
            other => format!("device_list_{other}_record"),
        };
        assert_eq!(record.encode().as_bytes(), frame(&record_name), "{name}");
        assert_eq!(
            entry.signature_frame(),
            Ok(frame(&format!("device_list_entry_{name}"))),
            "{name}"
        );
        assert_eq!(
            entry.chain_hash().map(|hash| hash.as_bytes().to_vec()),
            Ok(frame(&format!("device_list_entry_{name}_hash"))),
            "{name}"
        );
        assert_eq!(entry.record(), Ok(record), "{name}");
    }
}

#[test]
fn a_device_list_entry_of_another_version_has_no_frame() {
    for v in [0, 2] {
        let mut entry = list_entries().remove(0);
        entry.v = v;
        assert_eq!(entry.signature_frame(), Err(UnsupportedVersion(v)));
        assert_eq!(entry.chain_hash(), Err(UnsupportedVersion(v)));
    }
}

/// Accepts the vector signatures, which are fixed bytes, as the signatures of
/// exactly the vector frames by the keys their types name.
struct VectorListSigners;

impl DeviceListSigners for VectorListSigners {
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool {
        let account = DeviceListKey::Account(account_key());
        let device = DeviceListKey::Device(DeviceKey::from_bytes(input("device_key")));
        [
            ("add_first", &account, "device_list_add_first_sig"),
            ("add", &account, "device_list_add_sig"),
            ("retire", &device, "device_list_retire_sig"),
            ("remove", &account, "device_list_remove_sig"),
            ("generation", &account, "device_list_generation_sig"),
        ]
        .iter()
        .any(|(name, signer, signature)| {
            key == *signer
                && message == frame(&format!("device_list_entry_{name}"))
                && *sig == DeviceListSignature::from_bytes(input(signature))
        })
    }
}

#[test]
fn the_vector_list_verifies_as_a_chain_with_its_manifest() {
    let chain = DeviceListChain::verify(account_key(), &list_entries(), &VectorListSigners)
        .expect("the vector list verifies");
    assert_eq!(
        chain.head_hash().as_bytes().as_slice(),
        frame("device_list_entry_generation_hash")
    );
    assert_eq!(chain.state(first_device()), Some(DeviceState::Live));
    assert_eq!(chain.state(device()), Some(DeviceState::Removed));
    assert_eq!(chain.generation(), 1);
    assert_eq!(chain.verify_manifest(device(), &digests()), Ok(()));
}

fn roster_entry(index: u64, prev: RosterHash, record: &RosterRecord, sig: &str) -> RosterEntry {
    RosterEntry {
        v: 1,
        owner: account(),
        stream: stream(),
        index: Sequence::new(index).expect("index"),
        prev,
        device: device(),
        record: record.encode(),
        sig: RosterSignature::from_bytes(input(sig)),
    }
}

fn device_cut_record() -> RosterRecord {
    RosterRecord::DeviceCut {
        account_id: account(),
        device_id: device(),
        count: input_number("device_manifest_count"),
        manifest_hash: hash("device_cut_manifest_hash"),
    }
}

/// The vector roster of check-removal-vectors.py (owner, member, removal,
/// cut), then the device cut.
fn roster_entries() -> Vec<RosterEntry> {
    let epoch = u32::try_from(input_number("roster_epoch")).expect("a u32");
    let new_epoch = u32::try_from(input_number("new_epoch")).expect("a u32");
    let member = SyncAccountId::from_bytes(input("member_account"));
    let records = [
        (
            RosterRecord::Owner {
                account_key: account_key(),
                person_id: PersonId::from_bytes(input("person_id")),
                epoch,
            },
            "owner_entry_sig",
        ),
        (
            RosterRecord::Member {
                account_id: member,
                account_key: AccountKey::from_bytes(input("member_account_key")),
                person_id: PersonId::from_bytes(input("member_person_id")),
                epoch,
            },
            "member_entry_sig",
        ),
        (
            RosterRecord::Remove {
                account_id: member,
                new_epoch,
            },
            "remove_entry_sig",
        ),
        (
            RosterRecord::Cut {
                epoch,
                count: input_number("cut_count"),
                manifest_hash: hash("cut_manifest_hash"),
            },
            "cut_entry_sig",
        ),
        (device_cut_record(), "device_cut_entry_sig"),
    ];
    let mut prev = RosterHash::ZERO;
    let mut entries = Vec::new();
    for (at, (record, sig)) in records.iter().enumerate() {
        let entry = roster_entry(at as u64 + 1, prev, record, sig);
        prev = entry.chain_hash().expect("version 1");
        entries.push(entry);
    }
    entries
}

#[test]
fn the_device_cut_record_and_entry_match_the_vectors() {
    assert_eq!(
        device_cut_record().encode().as_bytes(),
        frame("roster_device_cut_record")
    );
    let entries = roster_entries();
    let entry = &entries[4];
    assert_eq!(
        entry.signature_frame(),
        Ok(frame("roster_entry_device_cut"))
    );
    assert_eq!(
        entry.chain_hash().map(|hash| hash.as_bytes().to_vec()),
        Ok(frame("roster_entry_device_cut_hash"))
    );
    assert_eq!(entry.record(), Ok(device_cut_record()));
}

struct VectorRosterSigners;

impl tracker_proto::RosterSigners for VectorRosterSigners {
    fn certified_key(
        &self,
        owner: SyncAccountId,
        owner_key: &AccountKey,
        device: DeviceId,
    ) -> Option<DeviceKey> {
        (owner_key.sync_account_id() == owner && device == self::device())
            .then(|| DeviceKey::from_bytes(input("device_key")))
    }

    fn verifies(&self, key: &DeviceKey, message: &[u8], sig: &RosterSignature) -> bool {
        *key == DeviceKey::from_bytes(input("device_key"))
            && [
                ("roster_entry_owner", "owner_entry_sig"),
                ("roster_entry_member", "member_entry_sig"),
                ("roster_entry_remove", "remove_entry_sig"),
                ("roster_entry_cut", "cut_entry_sig"),
                ("roster_entry_device_cut", "device_cut_entry_sig"),
            ]
            .iter()
            .any(|(entry, signature)| {
                message == frame(entry) && *sig == RosterSignature::from_bytes(input(signature))
            })
    }
}

#[test]
fn the_vector_device_cut_verifies_as_a_chain_with_its_manifest() {
    let chain = RosterChain::verify(account(), stream(), &roster_entries(), &VectorRosterSigners)
        .expect("the vector roster verifies");
    assert_eq!(
        chain.head_hash().as_bytes().as_slice(),
        frame("roster_entry_device_cut_hash")
    );
    assert_eq!(
        chain.verify_device_cut_manifest(&account(), device(), &digests()),
        Ok(())
    );
}
