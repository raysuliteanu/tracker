//! The device list verifier: each record with each condition broken, and the
//! frame's account, index, `prev` and signer, with signatures checked by a
//! stand-in for Ed25519.

#![allow(clippy::expect_used)]

use sha2::{Digest, Sha256};
use tracker_proto::{
    AccountKey, DeviceId, DeviceKey, DeviceListChain, DeviceListChange, DeviceListEntry,
    DeviceListHash, DeviceListKey, DeviceListRecord, DeviceListRecordBytes, DeviceListSignature,
    DeviceListSigner, DeviceListSigners, DeviceState, EnvelopeDigest, InvalidDeviceListEntry,
    InvalidDeviceListRecord, InvalidManifest, KeyCheck, Sequence, SyncAccountId,
    device_manifest_hash,
};

/// A stand-in signature: `SHA256(key || message)` twice over.
fn sign(key: &[u8; 32], message: &[u8]) -> DeviceListSignature {
    let half: [u8; 32] = Sha256::new()
        .chain_update(key)
        .chain_update(message)
        .finalize()
        .into();
    let mut sig = [0; 64];
    sig[..32].copy_from_slice(&half);
    sig[32..].copy_from_slice(&half);
    DeviceListSignature::from_bytes(sig)
}

struct Signers;

impl DeviceListSigners for Signers {
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool {
        sign(key.as_bytes(), message) == *sig
    }
}

const ACCOUNT_KEY: AccountKey = AccountKey::from_bytes([1; 32]);

fn account() -> SyncAccountId {
    ACCOUNT_KEY.sync_account_id()
}

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 16])
}

fn device_key(n: u8) -> DeviceKey {
    DeviceKey::from_bytes([100 + n; 32])
}

fn add(n: u8) -> DeviceListRecord {
    DeviceListRecord::Add {
        device_id: device(n),
        device_key: device_key(n),
        time: 1_000 + u64::from(n),
    }
}

fn remove(n: u8, digests: &[EnvelopeDigest]) -> DeviceListRecord {
    DeviceListRecord::Remove {
        device_id: device(n),
        time: 2_000,
        count: digests.len() as u64,
        manifest_hash: device_manifest_hash(account(), device(n), digests),
    }
}

fn retire(n: u8) -> DeviceListRecord {
    DeviceListRecord::Retire {
        device_id: device(n),
        time: 3_000,
    }
}

fn generation(generation: u32) -> DeviceListRecord {
    DeviceListRecord::Generation {
        generation,
        key_check: KeyCheck::from_bytes([9; 32]),
        time: 4_000,
    }
}

/// The key that the record's type names, as the list's devices have it.
fn signer_key(record: &DeviceListRecord) -> [u8; 32] {
    match record.signer() {
        DeviceListSigner::Account => *ACCOUNT_KEY.as_bytes(),
        DeviceListSigner::Device(id) => *device_key(id.as_bytes()[0]).as_bytes(),
    }
}

fn entry(
    index: u64,
    prev: DeviceListHash,
    record: DeviceListRecordBytes,
    key: &[u8; 32],
) -> DeviceListEntry {
    let mut entry = DeviceListEntry {
        v: 1,
        account: account(),
        index: Sequence::new(index).expect("index"),
        prev,
        record,
        sig: DeviceListSignature::from_bytes([0; 64]),
    };
    resign(&mut entry, key);
    entry
}

fn resign(entry: &mut DeviceListEntry, key: &[u8; 32]) {
    entry.sig = sign(key, &entry.signature_frame().expect("version 1"));
}

/// The entry that follows `chain`, signed by the key its record's type names.
fn next(chain: &DeviceListChain, record: &DeviceListRecord) -> DeviceListEntry {
    entry(
        chain.head().get() + 1,
        chain.head_hash(),
        record.encode(),
        &signer_key(record),
    )
}

fn appended(mut chain: DeviceListChain, record: &DeviceListRecord) -> DeviceListChain {
    let entry = next(&chain, record);
    chain.append(&entry, &Signers).expect("valid entry");
    chain
}

fn refused(chain: &DeviceListChain, record: &DeviceListRecord) -> InvalidDeviceListEntry {
    chain
        .verify_next(&next(chain, record), &Signers)
        .expect_err("the entry is refused")
}

/// Devices 1 and 2 added.
fn two_devices() -> DeviceListChain {
    appended(
        appended(DeviceListChain::new(ACCOUNT_KEY), &add(1)),
        &add(2),
    )
}

#[test]
fn a_list_of_adds_retirements_removals_and_generations_verifies() {
    let chain = appended(DeviceListChain::new(ACCOUNT_KEY), &add(1));
    assert_eq!(chain.account(), account());
    assert_eq!(chain.head().get(), 1);
    assert_eq!(chain.state(device(1)), Some(DeviceState::Live));
    assert_eq!(chain.state(device(2)), None);

    let chain = appended(appended(appended(chain, &add(2)), &add(3)), &retire(2));
    assert_eq!(chain.state(device(2)), Some(DeviceState::Retired));
    let chain = appended(chain, &remove(3, &[]));
    assert_eq!(chain.state(device(3)), Some(DeviceState::Removed));
    // A removal after a retirement makes the device removed.
    let chain = appended(chain, &remove(2, &[]));
    assert_eq!(chain.state(device(2)), Some(DeviceState::Removed));
    let listed = chain.device(device(2)).expect("device 2");
    assert_eq!(listed.device_key, device_key(2));
    assert_eq!(listed.added.get(), 2);
    assert_eq!(listed.retired.map(Sequence::get), Some(4));
    assert_eq!(listed.removed.map(|removal| removal.index.get()), Some(6));
    assert_eq!(chain.generation(), 0);
    let chain = appended(appended(chain, &generation(1)), &generation(2));
    assert_eq!(chain.generation(), 2);
    assert_eq!(chain.head().get(), 8);
    assert_eq!(chain.devices().len(), 3);
    assert_eq!(chain.state(device(1)), Some(DeviceState::Live));
}

#[test]
fn each_record_names_its_signer() {
    assert_eq!(add(1).signer(), DeviceListSigner::Account);
    assert_eq!(remove(1, &[]).signer(), DeviceListSigner::Account);
    assert_eq!(generation(1).signer(), DeviceListSigner::Account);
    assert_eq!(retire(4).signer(), DeviceListSigner::Device(device(4)));
}

#[test]
fn records_round_trip_through_an_entry() {
    let chain = two_devices();
    for record in [add(3), remove(1, &[]), retire(2), generation(1)] {
        assert_eq!(next(&chain, &record).record(), Ok(record));
    }
}

#[test]
fn verify_next_changes_nothing() {
    let chain = two_devices();
    let entry = next(&chain, &retire(1));
    assert_eq!(
        chain.verify_next(&entry, &Signers),
        Ok(DeviceListChange {
            index: entry.index,
            record: retire(1),
        })
    );
    assert_eq!(chain, two_devices());
}

#[test]
fn an_entry_of_another_version_is_refused() {
    let chain = two_devices();
    let mut entry = next(&chain, &add(3));
    entry.v = 2;
    assert_eq!(
        chain.verify_next(&entry, &Signers),
        Err(InvalidDeviceListEntry::Version(2))
    );
}

#[test]
fn an_entry_of_another_account_is_refused() {
    let chain = two_devices();
    let mut entry = next(&chain, &add(3));
    entry.account = AccountKey::from_bytes([2; 32]).sync_account_id();
    resign(&mut entry, ACCOUNT_KEY.as_bytes());
    assert_eq!(
        chain.verify_next(&entry, &Signers),
        Err(InvalidDeviceListEntry::OtherAccount)
    );
    // Nor does a list verify under another account's key.
    let first = next(&DeviceListChain::new(ACCOUNT_KEY), &add(1));
    let other = DeviceListChain::new(AccountKey::from_bytes([2; 32]));
    assert_eq!(
        other.verify_next(&first, &Signers),
        Err(InvalidDeviceListEntry::OtherAccount)
    );
}

#[test]
fn a_wrong_index_is_refused() {
    let chain = two_devices();
    for index in [1, 2, 4] {
        let wrong = entry(
            index,
            chain.head_hash(),
            add(3).encode(),
            ACCOUNT_KEY.as_bytes(),
        );
        assert_eq!(
            chain.verify_next(&wrong, &Signers),
            Err(InvalidDeviceListEntry::Index),
            "{index}"
        );
    }
}

#[test]
fn a_wrong_prev_is_refused() {
    let chain = two_devices();
    for prev in [DeviceListHash::ZERO, DeviceListHash::from_bytes([5; 32])] {
        let wrong = entry(3, prev, add(3).encode(), ACCOUNT_KEY.as_bytes());
        assert_eq!(
            chain.verify_next(&wrong, &Signers),
            Err(InvalidDeviceListEntry::Prev)
        );
    }
    let first = entry(
        1,
        DeviceListHash::from_bytes([5; 32]),
        add(1).encode(),
        ACCOUNT_KEY.as_bytes(),
    );
    assert_eq!(
        DeviceListChain::new(ACCOUNT_KEY).verify_next(&first, &Signers),
        Err(InvalidDeviceListEntry::Prev)
    );
}

#[test]
fn each_record_is_signed_by_the_key_its_type_names() {
    let chain = two_devices();
    // Account records signed by a device's key.
    for record in [add(3), remove(1, &[]), generation(1)] {
        let wrong = entry(
            3,
            chain.head_hash(),
            record.encode(),
            device_key(1).as_bytes(),
        );
        assert_eq!(
            chain.verify_next(&wrong, &Signers),
            Err(InvalidDeviceListEntry::Signature),
            "{record:?}"
        );
    }
    // A retirement signed by the account key, or by another device: a device
    // retires only itself.
    for key in [*ACCOUNT_KEY.as_bytes(), *device_key(2).as_bytes()] {
        let wrong = entry(3, chain.head_hash(), retire(1).encode(), &key);
        assert_eq!(
            chain.verify_next(&wrong, &Signers),
            Err(InvalidDeviceListEntry::Signature)
        );
    }
    let mut forged = next(&chain, &add(3));
    forged.sig = DeviceListSignature::from_bytes([1; 64]);
    assert_eq!(
        chain.verify_next(&forged, &Signers),
        Err(InvalidDeviceListEntry::Signature)
    );
}

#[test]
fn entry_1_adds_a_device() {
    let empty = DeviceListChain::new(ACCOUNT_KEY);
    for record in [remove(1, &[]), generation(1)] {
        assert_eq!(
            refused(&empty, &record),
            InvalidDeviceListEntry::Record(InvalidDeviceListRecord::Position),
            "{record:?}"
        );
    }
    let retirement = entry(
        1,
        DeviceListHash::ZERO,
        retire(1).encode(),
        device_key(1).as_bytes(),
    );
    assert_eq!(retirement.record(), Err(InvalidDeviceListRecord::Position));
    assert_eq!(
        empty.verify_next(&retirement, &Signers),
        Err(InvalidDeviceListEntry::Record(
            InvalidDeviceListRecord::Position
        ))
    );
}

#[test]
fn an_add_names_a_new_device_id_and_key() {
    let chain = two_devices();
    let same_id = DeviceListRecord::Add {
        device_id: device(1),
        device_key: device_key(3),
        time: 0,
    };
    assert_eq!(
        refused(&chain, &same_id),
        InvalidDeviceListEntry::DeviceListed
    );
    let same_key = DeviceListRecord::Add {
        device_id: device(3),
        device_key: device_key(2),
        time: 0,
    };
    assert_eq!(
        refused(&chain, &same_key),
        InvalidDeviceListEntry::KeyListed
    );
    // Not even once the device is removed.
    let removed = appended(chain, &remove(1, &[]));
    assert_eq!(
        refused(&removed, &add(1)),
        InvalidDeviceListEntry::DeviceListed
    );
}

#[test]
fn a_removal_names_a_listed_device_once() {
    let chain = two_devices();
    assert_eq!(
        refused(&chain, &remove(3, &[])),
        InvalidDeviceListEntry::NotListed
    );
    let removed = appended(chain.clone(), &remove(1, &[]));
    assert_eq!(
        refused(&removed, &remove(1, &[])),
        InvalidDeviceListEntry::AlreadyRemoved
    );
    let retired = appended(chain, &retire(1));
    assert!(
        retired
            .verify_next(&next(&retired, &remove(1, &[])), &Signers)
            .is_ok()
    );
}

#[test]
fn a_retirement_names_a_live_device() {
    let chain = two_devices();
    // Device 3 is not on the list, so no key can sign its retirement.
    assert_eq!(
        refused(&chain, &retire(3)),
        InvalidDeviceListEntry::NotListed
    );
    let retired = appended(chain.clone(), &retire(1));
    assert_eq!(
        refused(&retired, &retire(1)),
        InvalidDeviceListEntry::AlreadyRetired
    );
    let removed = appended(chain, &remove(1, &[]));
    assert_eq!(
        refused(&removed, &retire(1)),
        InvalidDeviceListEntry::AlreadyRemoved
    );
}

#[test]
fn generations_go_up_by_one_from_1() {
    let chain = two_devices();
    for wrong in [0, 2, u32::MAX] {
        assert_eq!(
            refused(&chain, &generation(wrong)),
            InvalidDeviceListEntry::Generation,
            "{wrong}"
        );
    }
    let first = appended(chain, &generation(1));
    assert_eq!(
        refused(&first, &generation(1)),
        InvalidDeviceListEntry::Generation
    );
    assert!(
        first
            .verify_next(&next(&first, &generation(2)), &Signers)
            .is_ok()
    );
}

#[test]
fn an_unknown_record_type_is_reported_as_such() {
    let chain = two_devices();
    for record_type in [0, 5, 6, 255] {
        let unknown = entry(
            3,
            chain.head_hash(),
            DeviceListRecordBytes::try_from(vec![record_type, 0, 0]).expect("record"),
            ACCOUNT_KEY.as_bytes(),
        );
        let error = chain
            .verify_next(&unknown, &Signers)
            .expect_err("unknown type");
        assert_eq!(
            error,
            InvalidDeviceListEntry::Record(InvalidDeviceListRecord::UnknownType(record_type))
        );
        assert!(error.is_unknown_type());
    }
    for known_error in [
        InvalidDeviceListEntry::Record(InvalidDeviceListRecord::Length),
        InvalidDeviceListEntry::Signature,
    ] {
        assert!(!known_error.is_unknown_type());
    }
}

#[test]
fn each_record_has_its_length() {
    let chain = two_devices();
    for (record, length) in [
        (add(3), 57),
        (remove(1, &[]), 65),
        (retire(1), 25),
        (generation(1), 45),
    ] {
        let bytes = record.encode().into_bytes();
        assert_eq!(bytes.len(), length, "{record:?}");
        let mut short = bytes.clone();
        short.pop();
        let mut long = bytes.clone();
        long.push(0);
        for wrong in [short, long, bytes[..1].to_vec()] {
            let entry = entry(
                3,
                chain.head_hash(),
                DeviceListRecordBytes::try_from(wrong).expect("record"),
                &signer_key(&record),
            );
            assert_eq!(
                chain.verify_next(&entry, &Signers),
                Err(InvalidDeviceListEntry::Record(
                    InvalidDeviceListRecord::Length
                )),
                "{record:?}"
            );
        }
    }
}

#[test]
fn verify_names_the_first_entry_that_does_not_follow() {
    let chain = two_devices();
    let third = next(&chain, &retire(1));
    let first = next(&DeviceListChain::new(ACCOUNT_KEY), &add(1));
    let second = next(
        &appended(DeviceListChain::new(ACCOUNT_KEY), &add(1)),
        &add(2),
    );
    assert_eq!(
        DeviceListChain::verify(
            ACCOUNT_KEY,
            &[first.clone(), second.clone(), third.clone()],
            &Signers
        )
        .map(|chain| chain.head().get()),
        Ok(3)
    );
    assert_eq!(
        DeviceListChain::verify(ACCOUNT_KEY, &[first, third], &Signers),
        Err((1, InvalidDeviceListEntry::Index))
    );
}

/// The changes of `chain`'s entries, rebuilt from its devices, as a store
/// keeps them.
fn changes_of(entries: &[DeviceListEntry]) -> Vec<DeviceListChange> {
    entries
        .iter()
        .map(|entry| DeviceListChange {
            index: entry.index,
            record: entry.record().expect("record"),
        })
        .collect()
}

#[test]
fn a_stored_list_resumes_where_it_was() {
    let mut chain = DeviceListChain::new(ACCOUNT_KEY);
    let mut entries = Vec::new();
    for record in [add(1), add(2), retire(2), remove(2, &[]), generation(1)] {
        let entry = next(&chain, &record);
        chain.append(&entry, &Signers).expect("valid entry");
        entries.push(entry);
    }
    let changes = changes_of(&entries);
    assert_eq!(
        DeviceListChain::resume(
            ACCOUNT_KEY,
            chain.head(),
            chain.head_hash(),
            changes.clone()
        )
        .as_ref(),
        Some(&chain)
    );
    assert_eq!(
        DeviceListChain::resume(
            ACCOUNT_KEY,
            Sequence::ZERO,
            DeviceListHash::ZERO,
            Vec::new()
        ),
        Some(DeviceListChain::new(ACCOUNT_KEY))
    );

    let mut missing = changes.clone();
    missing.remove(2);
    assert_eq!(
        DeviceListChain::resume(ACCOUNT_KEY, chain.head(), chain.head_hash(), missing),
        None
    );
    let mut swapped = changes.clone();
    swapped.swap(2, 3);
    assert_eq!(
        DeviceListChain::resume(ACCOUNT_KEY, chain.head(), chain.head_hash(), swapped),
        None
    );
    // A list whose changes break a condition: the removal before its add.
    let mut broken = changes;
    broken.swap(1, 3);
    for (at, change) in broken.iter_mut().enumerate() {
        change.index = Sequence::new(at as u64 + 1).expect("index");
    }
    assert_eq!(
        DeviceListChain::resume(ACCOUNT_KEY, chain.head(), chain.head_hash(), broken),
        None
    );
    assert_eq!(
        DeviceListChain::resume(
            ACCOUNT_KEY,
            chain.head(),
            DeviceListHash::ZERO,
            changes_of(&entries)
        ),
        None
    );
}

#[test]
fn a_device_manifest_is_verified_against_its_removal() {
    let low = EnvelopeDigest::from_bytes([1; 32]);
    let high = EnvelopeDigest::from_bytes([2; 32]);
    let chain = appended(two_devices(), &remove(1, &[low, high]));

    assert_eq!(chain.verify_manifest(device(1), &[low, high]), Ok(()));
    for not_removed in [device(2), device(3)] {
        assert_eq!(
            chain.verify_manifest(not_removed, &[low, high]),
            Err(InvalidManifest::NoRemoval)
        );
    }
    assert_eq!(
        chain.verify_manifest(device(1), &[low]),
        Err(InvalidManifest::Count)
    );
    assert_eq!(
        chain.verify_manifest(device(1), &[high, low]),
        Err(InvalidManifest::Order)
    );
    assert_eq!(
        chain.verify_manifest(device(1), &[low, low]),
        Err(InvalidManifest::Repeat)
    );
    let other = EnvelopeDigest::from_bytes([3; 32]);
    assert_eq!(
        chain.verify_manifest(device(1), &[low, other]),
        Err(InvalidManifest::Hash)
    );
    let empty = appended(two_devices(), &remove(2, &[]));
    assert_eq!(empty.verify_manifest(device(2), &[]), Ok(()));
}
