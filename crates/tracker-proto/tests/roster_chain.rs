//! The roster chain verifier: each rule that needs the earlier entries, with
//! signatures checked by a stand-in for Ed25519.

#![allow(clippy::expect_used)]

use sha2::{Digest, Sha256};
use tracker_proto::{
    AccountKey, DeviceId, DeviceKey, EnvelopeDigest, InvalidManifest, InvalidRosterEntry,
    InvalidRosterRecord, MembershipRange, PersonId, RosterAccount, RosterChain, RosterChange,
    RosterEntry, RosterHash, RosterRecord, RosterRecordBytes, RosterRemoval, RosterSignature,
    RosterSigners, Sequence, StreamId, SyncAccountId, device_cut_manifest_hash, manifest_hash,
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

/// A roster of the owner (person 1) and member 1 (person 2), both at epoch 2:
/// the project was shared after its first key epoch.
fn two_entries() -> RosterChain {
    let mut chain = RosterChain::new(owner(), stream());
    let first = next(&chain, &owner_record(1, 2));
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
            .map(|added| added.index()),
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
fn a_member_is_added_at_the_roster_epoch() {
    let chain = two_entries();
    for epoch in [1, 3, 5] {
        let entry = next(&chain, &member_record(2, 3, epoch));
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::WrongEpoch),
            "epoch {epoch}"
        );
    }
    let same = next(&chain, &member_record(2, 3, 2));
    assert!(chain.verify_next(&same, &signers()).is_ok());
}

#[test]
fn an_unknown_record_type_is_reported_as_such_when_the_owner_signed_it() {
    let chain = two_entries();
    // Type 06 raises the epoch for a key change, which this version does not
    // implement: a reader stops at it and reports that an upgrade is needed.
    let unknown = entry(
        3,
        chain.head_hash(),
        RosterRecordBytes::try_from(vec![6, 0, 0]).expect("record"),
        OWNER_DEVICE,
        OWNER_DEVICE_KEY,
    );
    let error = chain
        .verify_next(&unknown, &signers())
        .expect_err("unknown type");
    assert_eq!(
        error,
        InvalidRosterEntry::Record(InvalidRosterRecord::UnknownType(6))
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
    let first = next(&RosterChain::new(owner(), stream()), &owner_record(1, 2));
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

fn remove_record(n: u8, new_epoch: u32) -> RosterRecord {
    RosterRecord::Remove {
        account_id: member_key(n).sync_account_id(),
        new_epoch,
    }
}

fn cut_record(epoch: u32, digests: &[EnvelopeDigest]) -> RosterRecord {
    RosterRecord::Cut {
        epoch,
        count: digests.len() as u64,
        manifest_hash: manifest_hash(owner(), stream(), epoch, digests),
    }
}

fn appended(mut chain: RosterChain, record: &RosterRecord) -> RosterChain {
    let entry = next(&chain, record);
    chain.append(&entry, &signers()).expect("valid entry");
    chain
}

/// `two_entries` with member 1 removed (epoch 2 closed, roster epoch 3), and
/// no cut yet.
fn removed() -> RosterChain {
    appended(two_entries(), &remove_record(1, 3))
}

/// `removed` with the cut of epoch 2, of an empty manifest.
fn removed_and_cut() -> RosterChain {
    appended(removed(), &cut_record(2, &[]))
}

fn range(first: u32, last: Option<u32>) -> MembershipRange {
    MembershipRange { first, last }
}

#[test]
fn a_removal_closes_the_members_range_and_raises_the_roster_epoch() {
    let chain = removed();
    let member = member_key(1).sync_account_id();
    assert_eq!(chain.epoch(), 3);
    assert_eq!(chain.uncut_epoch(), Some(2));
    assert_eq!(chain.membership(&member), [range(2, Some(2))]);
    assert!(!chain.is_current_member(&member));
    assert_eq!(chain.membership(&owner()), [range(1, None)]);
    assert!(chain.is_current_member(&owner()));
    assert_eq!(
        chain.removals(),
        [RosterRemoval {
            account_id: member,
            new_epoch: 3,
            index: Sequence::new(3).expect("3"),
        }]
    );
    // The account stays listed.
    assert!(chain.account(&member).is_some());

    let cut = removed_and_cut();
    assert_eq!(cut.uncut_epoch(), None);
    assert_eq!(cut.epoch(), 3);
    assert_eq!(
        cut.cut(2).map(|cut| (cut.count, cut.index)),
        Some((0, Sequence::new(4).expect("4")))
    );
    assert_eq!(cut.cuts().len(), 1);
}

#[test]
fn memberships_of_unlisted_accounts_are_empty() {
    let chain = two_entries();
    assert_eq!(chain.membership(&member_key(5).sync_account_id()), []);
    assert!(!chain.is_current_member(&member_key(5).sync_account_id()));
    let empty = RosterChain::new(owner(), stream());
    assert_eq!(empty.membership(&owner()), []);
    assert!(!empty.is_current_member(&owner()));
}

#[test]
fn a_removed_account_added_again_has_two_ranges() {
    let again = appended(removed_and_cut(), &member_record(1, 2, 3));
    let member = member_key(1).sync_account_id();
    assert_eq!(
        again.membership(&member),
        [range(2, Some(2)), range(3, None)]
    );
    assert!(again.is_current_member(&member));
    assert!(range(3, None).contains(9));
    assert!(!range(2, Some(2)).contains(3));
    assert!(!range(2, Some(2)).contains(1));

    let removed_twice = appended(appended(again, &remove_record(1, 4)), &cut_record(3, &[]));
    assert_eq!(
        removed_twice.membership(&member),
        [range(2, Some(2)), range(3, Some(3))]
    );
    assert_eq!(removed_twice.epoch(), 4);
}

#[test]
fn the_owner_is_never_removed() {
    let chain = two_entries();
    let entry = next(
        &chain,
        &RosterRecord::Remove {
            account_id: owner(),
            new_epoch: 3,
        },
    );
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::RemovesOwner)
    );
}

#[test]
fn only_a_current_member_is_removed() {
    let never_listed = next(&two_entries(), &remove_record(2, 3));
    assert_eq!(
        two_entries().verify_next(&never_listed, &signers()),
        Err(InvalidRosterEntry::NotCurrentMember)
    );
    let chain = removed_and_cut();
    let again = next(&chain, &remove_record(1, 4));
    assert_eq!(
        chain.verify_next(&again, &signers()),
        Err(InvalidRosterEntry::NotCurrentMember)
    );
}

#[test]
fn a_removal_raises_the_roster_epoch_by_one() {
    let chain = two_entries();
    for new_epoch in [1, 2, 4] {
        let entry = next(&chain, &remove_record(1, new_epoch));
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::WrongNewEpoch),
            "new epoch {new_epoch}"
        );
    }
}

#[test]
fn while_a_cut_is_missing_only_it_follows() {
    let chain = appended(
        appended(two_entries(), &member_record(2, 3, 2)),
        &remove_record(1, 3),
    );
    for record in [
        member_record(3, 4, 3),
        remove_record(2, 4),
        cut_record(1, &[]),
        cut_record(3, &[]),
    ] {
        let entry = next(&chain, &record);
        assert_eq!(
            chain.verify_next(&entry, &signers()),
            Err(InvalidRosterEntry::CutMissing),
            "{record:?}"
        );
    }
    let cut = next(&chain, &cut_record(2, &[]));
    assert!(chain.verify_next(&cut, &signers()).is_ok());
}

#[test]
fn a_cut_follows_a_removal_once() {
    let never_closed = next(&two_entries(), &cut_record(1, &[]));
    assert_eq!(
        two_entries().verify_next(&never_closed, &signers()),
        Err(InvalidRosterEntry::NotClosed)
    );
    let chain = removed_and_cut();
    let twice = next(&chain, &cut_record(2, &[]));
    assert_eq!(
        chain.verify_next(&twice, &signers()),
        Err(InvalidRosterEntry::CutRepeated)
    );
    let wrong = next(&chain, &cut_record(3, &[]));
    assert_eq!(
        chain.verify_next(&wrong, &signers()),
        Err(InvalidRosterEntry::NotClosed)
    );
}

#[test]
fn a_member_is_added_at_the_roster_epoch_after_a_removal() {
    let chain = removed_and_cut();
    let old = next(&chain, &member_record(2, 3, 2));
    assert_eq!(
        chain.verify_next(&old, &signers()),
        Err(InvalidRosterEntry::WrongEpoch)
    );
    let current = next(&chain, &member_record(2, 3, 3));
    assert!(chain.verify_next(&current, &signers()).is_ok());
}

#[test]
fn a_removed_account_comes_back_only_as_the_same_person() {
    let chain = removed_and_cut();
    let other_person = next(&chain, &member_record(1, 9, 3));
    assert_eq!(
        chain.verify_next(&other_person, &signers()),
        Err(InvalidRosterEntry::IdentityChanged)
    );
    // The removed person's ID under another account.
    let taken = next(&chain, &member_record(2, 2, 3));
    assert_eq!(
        chain.verify_next(&taken, &signers()),
        Err(InvalidRosterEntry::DuplicatePerson)
    );
    // A current member is not added twice.
    let again = appended(chain, &member_record(1, 2, 3));
    let twice = next(&again, &member_record(1, 2, 3));
    assert_eq!(
        again.verify_next(&twice, &signers()),
        Err(InvalidRosterEntry::DuplicateAccount)
    );
}

#[test]
fn a_removal_entry_is_checked_for_its_signature_first() {
    let chain = two_entries();
    let mut entry = next(&chain, &remove_record(1, 3));
    entry.sig = RosterSignature::from_bytes([1; 64]);
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::Signature)
    );
}

#[test]
fn a_manifest_is_verified_against_its_cut() {
    let low = EnvelopeDigest::from_bytes([1; 32]);
    let high = EnvelopeDigest::from_bytes([2; 32]);
    let chain = appended(removed(), &cut_record(2, &[low, high]));

    assert_eq!(chain.verify_manifest(2, &[low, high]), Ok(()));
    assert_eq!(
        chain.verify_manifest(3, &[low, high]),
        Err(InvalidManifest::NoCut)
    );
    assert_eq!(
        chain.verify_manifest(2, &[low]),
        Err(InvalidManifest::Count)
    );
    assert_eq!(
        chain.verify_manifest(2, &[high, low]),
        Err(InvalidManifest::Order)
    );
    assert_eq!(
        chain.verify_manifest(2, &[low, low]),
        Err(InvalidManifest::Repeat)
    );
    let other = EnvelopeDigest::from_bytes([3; 32]);
    assert_eq!(
        chain.verify_manifest(2, &[low, other]),
        Err(InvalidManifest::Hash)
    );
    assert_eq!(removed_and_cut().verify_manifest(2, &[]), Ok(()));
}

#[test]
fn a_roster_with_removals_resumes_where_it_was() {
    let chain = appended(removed_and_cut(), &member_record(1, 2, 3));
    let mut changes: Vec<RosterChange> = chain
        .accounts()
        .iter()
        .copied()
        .map(RosterChange::Added)
        .chain(chain.removals().iter().copied().map(RosterChange::Removed))
        .chain(chain.cuts().iter().copied().map(RosterChange::Cut))
        .collect();
    changes.sort_by_key(RosterChange::index);
    let resumed = RosterChain::resume_changes(
        owner(),
        stream(),
        chain.head(),
        chain.head_hash(),
        changes.clone(),
    );
    assert_eq!(resumed.as_ref(), Some(&chain));

    let mut missing = changes.clone();
    missing.remove(2);
    assert_eq!(
        RosterChain::resume_changes(owner(), stream(), chain.head(), chain.head_hash(), missing),
        None
    );
    let mut swapped = changes;
    swapped.swap(2, 3);
    assert_eq!(
        RosterChain::resume_changes(owner(), stream(), chain.head(), chain.head_hash(), swapped),
        None
    );
}

fn device_cut_record(
    account: SyncAccountId,
    device: DeviceId,
    digests: &[EnvelopeDigest],
) -> RosterRecord {
    RosterRecord::DeviceCut {
        account_id: account,
        device_id: device,
        count: digests.len() as u64,
        manifest_hash: device_cut_manifest_hash(owner(), stream(), account, device, digests),
    }
}

const REMOVED_DEVICE: DeviceId = DeviceId::from_bytes([7; 16]);

#[test]
fn a_device_cut_names_the_owner_or_a_listed_account_and_keeps_the_epoch() {
    let chain = two_entries();
    for account in [owner(), member_key(1).sync_account_id()] {
        let record = device_cut_record(account, REMOVED_DEVICE, &[]);
        let after = appended(chain.clone(), &record);
        assert_eq!(after.epoch(), chain.epoch());
        let cut = after
            .device_cut(&account, REMOVED_DEVICE)
            .expect("the device cut");
        assert_eq!(
            (cut.account_id, cut.device_id, cut.count, cut.index.get()),
            (account, REMOVED_DEVICE, 0, 3)
        );
        assert_eq!(after.device_cuts(), &[*cut]);
        assert_eq!(after.device_cut(&account, OWNER_DEVICE), None);
    }
    // A removed member is still listed: its device signed in earlier epochs.
    let removed = appended(
        removed_and_cut(),
        &device_cut_record(member_key(1).sync_account_id(), REMOVED_DEVICE, &[]),
    );
    assert_eq!(removed.device_cuts().len(), 1);
}

#[test]
fn a_device_cut_for_an_account_never_listed_is_refused() {
    let chain = two_entries();
    let entry = next(
        &chain,
        &device_cut_record(member_key(2).sync_account_id(), REMOVED_DEVICE, &[]),
    );
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::DeviceCutAccount)
    );
}

#[test]
fn a_device_cut_is_made_once_for_each_account_and_device() {
    let member = member_key(1).sync_account_id();
    let chain = appended(
        two_entries(),
        &device_cut_record(member, REMOVED_DEVICE, &[]),
    );
    let twice = next(
        &chain,
        &device_cut_record(
            member,
            REMOVED_DEVICE,
            &[EnvelopeDigest::from_bytes([1; 32])],
        ),
    );
    assert_eq!(
        chain.verify_next(&twice, &signers()),
        Err(InvalidRosterEntry::DeviceCutRepeated)
    );
    // The same device ID under another account, and another device of the
    // same account, are other cuts.
    for (account, device) in [
        (owner(), REMOVED_DEVICE),
        (member, DeviceId::from_bytes([8; 16])),
    ] {
        let entry = next(&chain, &device_cut_record(account, device, &[]));
        assert!(chain.verify_next(&entry, &signers()).is_ok());
    }
}

#[test]
fn a_device_cut_is_refused_while_a_closed_epoch_has_no_cut() {
    let chain = removed();
    let entry = next(&chain, &device_cut_record(owner(), REMOVED_DEVICE, &[]));
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::CutMissing)
    );
}

#[test]
fn a_device_cut_is_checked_for_its_signature_first() {
    let chain = two_entries();
    let mut entry = next(
        &chain,
        &device_cut_record(member_key(2).sync_account_id(), REMOVED_DEVICE, &[]),
    );
    entry.sig = RosterSignature::from_bytes([1; 64]);
    assert_eq!(
        chain.verify_next(&entry, &signers()),
        Err(InvalidRosterEntry::Signature)
    );
}

#[test]
fn a_device_cut_record_has_its_length() {
    let chain = two_entries();
    let record = device_cut_record(owner(), REMOVED_DEVICE, &[]).encode();
    assert_eq!(record.as_bytes().len(), 89);
    let mut short = record.as_bytes().to_vec();
    short.pop();
    let mut long = record.as_bytes().to_vec();
    long.push(0);
    for bytes in [short, long, vec![5]] {
        let entry = entry(
            3,
            chain.head_hash(),
            RosterRecordBytes::try_from(bytes).expect("record"),
            OWNER_DEVICE,
            OWNER_DEVICE_KEY,
        );
        assert_eq!(
            entry.record(),
            Err(InvalidRosterRecord::Length),
            "{:?}",
            entry.record
        );
    }
}

#[test]
fn a_device_cut_manifest_is_verified_against_its_cut() {
    let low = EnvelopeDigest::from_bytes([1; 32]);
    let high = EnvelopeDigest::from_bytes([2; 32]);
    let member = member_key(1).sync_account_id();
    let chain = appended(
        two_entries(),
        &device_cut_record(member, REMOVED_DEVICE, &[low, high]),
    );
    let verify = |account: &SyncAccountId, device, digests: &[EnvelopeDigest]| {
        chain.verify_device_cut_manifest(account, device, digests)
    };
    assert_eq!(verify(&member, REMOVED_DEVICE, &[low, high]), Ok(()));
    assert_eq!(
        verify(&owner(), REMOVED_DEVICE, &[low, high]),
        Err(InvalidManifest::NoDeviceCut)
    );
    assert_eq!(
        verify(&member, OWNER_DEVICE, &[low, high]),
        Err(InvalidManifest::NoDeviceCut)
    );
    assert_eq!(
        verify(&member, REMOVED_DEVICE, &[low]),
        Err(InvalidManifest::Count)
    );
    assert_eq!(
        verify(&member, REMOVED_DEVICE, &[high, low]),
        Err(InvalidManifest::Order)
    );
    assert_eq!(
        verify(&member, REMOVED_DEVICE, &[low, low]),
        Err(InvalidManifest::Repeat)
    );
    let other = EnvelopeDigest::from_bytes([3; 32]);
    assert_eq!(
        verify(&member, REMOVED_DEVICE, &[low, other]),
        Err(InvalidManifest::Hash)
    );
    // The hash binds the project, the account and the device.
    let elsewhere = manifest_hash(owner(), stream(), 2, &[low, high]);
    assert_ne!(
        Some(elsewhere),
        chain
            .device_cut(&member, REMOVED_DEVICE)
            .map(|cut| cut.manifest_hash)
    );
}

#[test]
fn a_roster_with_device_cuts_resumes_where_it_was() {
    let chain = appended(
        appended(
            removed_and_cut(),
            &device_cut_record(owner(), REMOVED_DEVICE, &[]),
        ),
        &member_record(1, 2, 3),
    );
    let mut changes: Vec<RosterChange> = chain
        .accounts()
        .iter()
        .copied()
        .map(RosterChange::Added)
        .chain(chain.removals().iter().copied().map(RosterChange::Removed))
        .chain(chain.cuts().iter().copied().map(RosterChange::Cut))
        .chain(
            chain
                .device_cuts()
                .iter()
                .copied()
                .map(RosterChange::DeviceCut),
        )
        .collect();
    changes.sort_by_key(RosterChange::index);
    assert_eq!(
        RosterChain::resume_changes(owner(), stream(), chain.head(), chain.head_hash(), changes)
            .as_ref(),
        Some(&chain)
    );
}
