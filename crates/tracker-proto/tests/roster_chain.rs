//! The roster chain verifier: each rule that needs the earlier entries, with
//! signatures checked by a stand-in for Ed25519.

#![allow(clippy::expect_used)]

use sha2::{Digest, Sha256};
use tracker_proto::{
    AccountKey, DeviceId, DeviceKey, InvalidRosterEntry, InvalidRosterRecord, PersonId,
    RosterAccount, RosterChain, RosterEntry, RosterHash, RosterRecord, RosterRecordBytes,
    RosterSignature, RosterSigners, Sequence, StreamId, SyncAccountId,
};

/// A stand-in signature: `SHA256(key || message)` twice over. Only the
/// verifier's use of the caller's check is under test here.
fn sign(key: &DeviceKey, message: &[u8]) -> RosterSignature {
    let half: [u8; 32] = Sha256::new()
        .chain_update(key.as_bytes())
        .chain_update(message)
        .finalize()
        .into();
    let mut sig = [0; 64];
    sig[..32].copy_from_slice(&half);
    sig[32..].copy_from_slice(&half);
    RosterSignature::from_bytes(sig)
}

/// Devices certified by account keys, as `(account key, device, device key)`.
struct Signers(Vec<(AccountKey, DeviceId, DeviceKey)>);

impl RosterSigners for Signers {
    fn certified_key(
        &self,
        owner: SyncAccountId,
        owner_key: &AccountKey,
        device: DeviceId,
    ) -> Option<DeviceKey> {
        assert_eq!(owner_key.sync_account_id(), owner, "the owner's own key");
        self.0
            .iter()
            .find(|(key, id, _)| key == owner_key && *id == device)
            .map(|(_, _, device_key)| *device_key)
    }

    fn verifies(&self, key: &DeviceKey, message: &[u8], sig: &RosterSignature) -> bool {
        sign(key, message) == *sig
    }
}

fn owner_key() -> AccountKey {
    AccountKey::from_bytes([1; 32])
}

fn owner() -> SyncAccountId {
    owner_key().sync_account_id()
}

fn stream() -> StreamId {
    StreamId::from_bytes([2; 32])
}

const OWNER_DEVICE: DeviceId = DeviceId::from_bytes([3; 16]);
const OWNER_DEVICE_KEY: DeviceKey = DeviceKey::from_bytes([4; 32]);

fn member_key(n: u8) -> AccountKey {
    AccountKey::from_bytes([10 + n; 32])
}

fn signers() -> Signers {
    Signers(vec![
        (owner_key(), OWNER_DEVICE, OWNER_DEVICE_KEY),
        // A member's device, certified by the member's own account key.
        (
            member_key(1),
            DeviceId::from_bytes([5; 16]),
            DeviceKey::from_bytes([6; 32]),
        ),
    ])
}

fn owner_record(person: u8, epoch: u32) -> RosterRecord {
    RosterRecord::Owner {
        account_key: owner_key(),
        person_id: PersonId::from_bytes([person; 16]),
        epoch,
    }
}

fn member_record(n: u8, person: u8, epoch: u32) -> RosterRecord {
    RosterRecord::Member {
        account_id: member_key(n).sync_account_id(),
        account_key: member_key(n),
        person_id: PersonId::from_bytes([person; 16]),
        epoch,
    }
}

/// The entry that follows `chain`, with `record`, signed by the owner's device.
fn next(chain: &RosterChain, record: &RosterRecord) -> RosterEntry {
    entry(
        chain.head().get() + 1,
        chain.head_hash(),
        record.encode(),
        OWNER_DEVICE,
        OWNER_DEVICE_KEY,
    )
}

fn entry(
    index: u64,
    prev: RosterHash,
    record: RosterRecordBytes,
    device: DeviceId,
    key: DeviceKey,
) -> RosterEntry {
    let mut entry = RosterEntry {
        v: 1,
        owner: owner(),
        stream: stream(),
        index: Sequence::new(index).expect("index"),
        prev,
        device,
        record,
        sig: RosterSignature::from_bytes([0; 64]),
    };
    resign(&mut entry, key);
    entry
}

fn resign(entry: &mut RosterEntry, key: DeviceKey) {
    entry.sig = sign(&key, &entry.signature_frame().expect("version 1"));
}

/// A roster of the owner (person 1, epoch 1) and member 1 (person 2, epoch 2).
fn two_entries() -> RosterChain {
    let mut chain = RosterChain::new(owner(), stream());
    let first = next(&chain, &owner_record(1, 1));
    chain.append(&first, &signers()).expect("entry 1");
    let second = next(&chain, &member_record(1, 2, 2));
    chain.append(&second, &signers()).expect("entry 2");
    chain
}

#[test]
fn a_roster_of_the_owner_and_members_verifies() {
    let signers = signers();
    let mut entries = Vec::new();
    let mut chain = RosterChain::new(owner(), stream());
    assert_eq!(
        (
            chain.head(),
            chain.head_hash(),
            chain.epoch(),
            chain.owner_key()
        ),
        (Sequence::ZERO, RosterHash::ZERO, 0, None)
    );
    for record in [
        owner_record(1, 1),
        member_record(1, 2, 1),
        member_record(2, 3, 1),
    ] {
        let entry = next(&chain, &record);
        chain.append(&entry, &signers).expect("valid entry");
        entries.push(entry);
    }

    assert_eq!(chain.head(), Sequence::new(3).expect("3"));
    assert_eq!(
        chain.head_hash(),
        entries[2].chain_hash().expect("version 1")
    );
    assert_eq!(chain.owner_key(), Some(owner_key()));
    assert_eq!(chain.epoch(), 1);
    assert_eq!(
        chain.account(&member_key(2).sync_account_id()),
        Some(&RosterAccount {
            account_id: member_key(2).sync_account_id(),
            account_key: member_key(2),
            person_id: PersonId::from_bytes([3; 16]),
            epoch: 1,
            index: Sequence::new(3).expect("3"),
        })
    );
    let listed: Vec<SyncAccountId> = chain
        .accounts()
        .iter()
        .map(|account| account.account_id)
        .collect();
    assert_eq!(
        listed,
        [
            owner(),
            member_key(1).sync_account_id(),
            member_key(2).sync_account_id()
        ]
    );
    assert_eq!(
        RosterChain::verify(owner(), stream(), &entries, &signers),
        Ok(chain)
    );
}

#[test]
fn verify_next_changes_nothing() {
    let chain = two_entries();
    let entry = next(&chain, &member_record(2, 3, 2));
    let before = chain.clone();
    assert_eq!(
        chain
            .verify_next(&entry, &signers())
            .map(|added| added.index),
        Ok(Sequence::new(3).expect("3"))
    );
    assert_eq!(chain, before);
}

#[test]
fn an_entry_of_another_version_is_refused() {
    let chain = two_entries();
    let mut entry = next(&chain, &member_record(2, 3, 2));
    entry.v = 2;
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::Version(2))
    );
}

#[test]
fn an_entry_of_another_roster_is_refused() {
    let chain = two_entries();
    let mut other_stream = next(&chain, &member_record(2, 3, 2));
    other_stream.stream = StreamId::from_bytes([9; 32]);
    resign(&mut other_stream, OWNER_DEVICE_KEY);
    let mut other_owner = next(&chain, &member_record(2, 3, 2));
    other_owner.owner = member_key(1).sync_account_id();
    resign(&mut other_owner, OWNER_DEVICE_KEY);
    for entry in [other_stream, other_owner] {
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::OtherRoster)
        );
    }
}

#[test]
fn a_wrong_index_is_refused() {
    let chain = two_entries();
    let record = member_record(2, 3, 2).encode();
    for index in [1, 2, 4] {
        let entry = entry(
            index,
            chain.head_hash(),
            record.clone(),
            OWNER_DEVICE,
            OWNER_DEVICE_KEY,
        );
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::Index),
            "index {index}"
        );
    }
}

#[test]
fn a_wrong_prev_is_refused() {
    let chain = two_entries();
    for prev in [RosterHash::ZERO, RosterHash::from_bytes([7; 32])] {
        let entry = entry(
            3,
            prev,
            member_record(2, 3, 2).encode(),
            OWNER_DEVICE,
            OWNER_DEVICE_KEY,
        );
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::Prev)
        );
    }
    let empty = RosterChain::new(owner(), stream());
    let first = entry(
        1,
        RosterHash::from_bytes([7; 32]),
        owner_record(1, 1).encode(),
        OWNER_DEVICE,
        OWNER_DEVICE_KEY,
    );
    assert_eq!(
        empty.verify_next(&first, &signers()),
        Err(InvalidRosterEntry::Prev),
        "entry 1 follows 32 zero bytes"
    );
}

#[test]
fn a_signer_not_certified_by_the_owner_is_refused() {
    let chain = two_entries();
    let record = member_record(2, 3, 2).encode();
    // The member's own device, an unknown device ID, and the owner's device ID
    // with a key that the owner did not certify.
    let members_device = entry(
        3,
        chain.head_hash(),
        record.clone(),
        DeviceId::from_bytes([5; 16]),
        DeviceKey::from_bytes([6; 32]),
    );
    let unknown = entry(
        3,
        chain.head_hash(),
        record.clone(),
        DeviceId::from_bytes([8; 16]),
        OWNER_DEVICE_KEY,
    );
    for entry in [members_device, unknown] {
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::Signer)
        );
    }
    let other_key = entry(
        3,
        chain.head_hash(),
        record,
        OWNER_DEVICE,
        DeviceKey::from_bytes([9; 32]),
    );
    assert_eq!(
        chain.verify_next(&other_key, &signers()),
        Err(InvalidRosterEntry::Signature)
    );
}

#[test]
fn entry_1_is_signed_by_a_device_of_the_key_it_names() {
    let empty = RosterChain::new(owner(), stream());
    let by_member = entry(
        1,
        RosterHash::ZERO,
        owner_record(1, 1).encode(),
        DeviceId::from_bytes([5; 16]),
        DeviceKey::from_bytes([6; 32]),
    );
    assert_eq!(
        empty.verify_next(&by_member, &signers()),
        Err(InvalidRosterEntry::Signer)
    );
}

#[test]
fn a_bad_signature_is_refused() {
    let chain = two_entries();
    let mut entry = next(&chain, &member_record(2, 3, 2));
    entry.sig = RosterSignature::from_bytes([1; 64]);
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::Signature)
    );
    // A signature over other fields.
    let mut altered = next(&chain, &member_record(2, 3, 2));
    altered.record = member_record(2, 3, 3).encode();
    assert_eq!(
        chain.verify_next(&altered, &signers()),
        Err(InvalidRosterEntry::Signature)
    );
}

#[test]
fn the_owner_record_is_at_index_1_only() {
    let chain = two_entries();
    let second_owner = next(&chain, &owner_record(9, 2));
    assert_eq!(
        chain.verify_next(&second_owner, &signers()),
        Err(InvalidRosterEntry::Record(InvalidRosterRecord::Position))
    );
    let empty = RosterChain::new(owner(), stream());
    let member_first = next(&empty, &member_record(1, 2, 1));
    assert_eq!(
        empty.verify_next(&member_first, &signers()),
        Err(InvalidRosterEntry::Record(InvalidRosterRecord::Position))
    );
}

#[test]
fn entry_1_names_the_owners_key() {
    let empty = RosterChain::new(owner(), stream());
    let other_key = RosterRecord::Owner {
        account_key: member_key(1),
        person_id: PersonId::from_bytes([1; 16]),
        epoch: 1,
    };
    let entry = next(&empty, &other_key);
    assert_eq!(
        empty.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::Record(InvalidRosterRecord::AccountKey))
    );
}

#[test]
fn an_account_already_on_the_roster_is_refused() {
    let chain = two_entries();
    let again = next(&chain, &member_record(1, 9, 2));
    let owner_as_member = next(
        &chain,
        &RosterRecord::Member {
            account_id: owner(),
            account_key: owner_key(),
            person_id: PersonId::from_bytes([9; 16]),
            epoch: 2,
        },
    );
    for entry in [again, owner_as_member] {
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::DuplicateAccount)
        );
    }
}

#[test]
fn a_person_id_already_on_the_roster_is_refused() {
    let chain = two_entries();
    // The owner's person ID, and member 1's.
    for person in [1, 2] {
        let entry = next(&chain, &member_record(2, person, 2));
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::DuplicatePerson),
            "person {person}"
        );
    }
}

#[test]
fn the_epoch_never_decreases() {
    let chain = two_entries();
    let lower = next(&chain, &member_record(2, 3, 1));
    assert_eq!(
        chain.verify_next(&lower, &signers()),
        Err(InvalidRosterEntry::EpochDecreased)
    );
    let same = next(&chain, &member_record(2, 3, 2));
    assert!(chain.verify_next(&same, &signers()).is_ok());
    let higher = next(&chain, &member_record(2, 3, 5));
    let mut grown = chain.clone();
    grown.append(&higher, &signers()).expect("a higher epoch");
    assert_eq!(grown.epoch(), 5);
}

#[test]
fn an_unknown_record_type_is_reported_as_such_when_the_owner_signed_it() {
    let chain = two_entries();
    let unknown = entry(
        3,
        chain.head_hash(),
        RosterRecordBytes::try_from(vec![3, 0, 0]).expect("record"),
        OWNER_DEVICE,
        OWNER_DEVICE_KEY,
    );
    let error = chain
        .verify_next(&unknown, &signers())
        .expect_err("unknown type");
    assert_eq!(
        error,
        InvalidRosterEntry::Record(InvalidRosterRecord::UnknownType(3))
    );
    assert!(error.is_unknown_type());
    assert!(!InvalidRosterEntry::Signature.is_unknown_type());

    let mut forged = unknown;
    forged.sig = RosterSignature::from_bytes([1; 64]);
    assert_eq!(
        chain.verify_next(&forged, &signers()),
        Err(InvalidRosterEntry::Signature)
    );
}

#[test]
fn verify_names_the_first_entry_that_does_not_follow() {
    let chain = two_entries();
    let first = next(&RosterChain::new(owner(), stream()), &owner_record(1, 1));
    let mut entries = vec![first];
    let mut partial = RosterChain::new(owner(), stream());
    partial.append(&entries[0], &signers()).expect("entry 1");
    entries.push(next(&partial, &member_record(1, 2, 2)));
    entries.push(next(&chain, &member_record(2, 1, 2)));
    assert_eq!(
        RosterChain::verify(owner(), stream(), &entries, &signers()),
        Err((2, InvalidRosterEntry::DuplicatePerson))
    );
}

#[test]
fn a_stored_roster_resumes_where_it_was() {
    let chain = two_entries();
    let resumed = RosterChain::resume(
        owner(),
        stream(),
        chain.head(),
        chain.head_hash(),
        chain.accounts().to_vec(),
    );
    assert_eq!(resumed.as_ref(), Some(&chain));
    assert_eq!(
        RosterChain::resume(owner(), stream(), Sequence::ZERO, RosterHash::ZERO, vec![]),
        Some(RosterChain::new(owner(), stream()))
    );

    let head = chain.head();
    let accounts = chain.accounts().to_vec();
    let hash = chain.head_hash();
    for (case, head, hash, accounts) in [
        ("an account missing", head, hash, accounts[..1].to_vec()),
        ("no head hash", head, RosterHash::ZERO, accounts.clone()),
        (
            "the owner not first",
            head,
            hash,
            vec![
                RosterAccount {
                    index: Sequence::new(1).expect("1"),
                    ..accounts[1]
                },
                RosterAccount {
                    index: Sequence::new(2).expect("2"),
                    ..accounts[0]
                },
            ],
        ),
        ("out of order", head, hash, vec![accounts[1], accounts[0]]),
    ] {
        assert_eq!(
            RosterChain::resume(owner(), stream(), head, hash, accounts),
            None,
            "{case}"
        );
    }
}
