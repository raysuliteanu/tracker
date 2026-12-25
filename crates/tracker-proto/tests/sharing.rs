//! The form of the sharing frames and the share code: what the client and the
//! relay both reject before verifying any signature.

#![allow(clippy::expect_used)]

use tracker_proto::{
    AccountKey, BundleKey, BundleKeys, BundleSignature, Certificate, Device, DeviceId, DeviceKey,
    InvalidBytes, InvalidKeyBundle, InvalidRosterRecord, InvalidShareCode, KemAlg, KemCiphertext,
    KemPublicKey, KeyBundle, ManifestHash, PersonId, RosterEntry, RosterHash, RosterRecord,
    RosterRecordBytes, RosterSignature, Sequence, ShareCode, StreamId, SyncAccountId,
};

fn key(alg: u8, length: usize) -> BundleKey {
    BundleKey {
        alg: KemAlg::new(alg).expect("alg is not zero"),
        kem_public: KemPublicKey::try_from(vec![alg; length]).expect("length is within bounds"),
    }
}

fn x_wing() -> BundleKey {
    key(1, 1216)
}

#[test]
fn a_bundle_holds_one_to_eight_keys() {
    assert_eq!(BundleKeys::new(vec![]), Err(InvalidKeyBundle::KeyCount));
    let nine = (1..=9)
        .map(|alg| if alg == 1 { x_wing() } else { key(alg, 4) })
        .collect();
    assert_eq!(BundleKeys::new(nine), Err(InvalidKeyBundle::KeyCount));
    let eight: Vec<_> = (1..=8)
        .map(|alg| if alg == 1 { x_wing() } else { key(alg, 4) })
        .collect();
    assert_eq!(
        BundleKeys::new(eight.clone()).map(|keys| keys.as_slice().to_vec()),
        Ok(eight)
    );
}

#[test]
fn bundle_keys_are_in_ascending_order_of_alg_each_once() {
    assert_eq!(
        BundleKeys::new(vec![key(2, 4), x_wing()]),
        Err(InvalidKeyBundle::KeyOrder)
    );
    assert_eq!(
        BundleKeys::new(vec![x_wing(), x_wing()]),
        Err(InvalidKeyBundle::KeyOrder)
    );
    assert_eq!(
        BundleKeys::new(vec![key(7, 4), key(7, 5)]),
        Err(InvalidKeyBundle::KeyOrder)
    );
}

#[test]
fn a_key_of_a_known_alg_has_its_length() {
    for length in [1215, 1217, 32] {
        assert_eq!(
            BundleKeys::new(vec![key(1, length)]),
            Err(InvalidKeyBundle::KeyLength),
            "{length}"
        );
    }
}

#[test]
fn a_key_of_an_unknown_alg_is_kept_up_to_4096_bytes() {
    let keys = BundleKeys::new(vec![x_wing(), key(0x42, 4096)]).expect("an unknown alg is kept");
    assert_eq!(keys.as_slice().len(), 2);
    assert_eq!(
        KemPublicKey::try_from(vec![0; 4097]),
        Err(InvalidBytes::Length)
    );
    assert_eq!(KemPublicKey::try_from(vec![]), Err(InvalidBytes::Length));
    assert_eq!(KemAlg::new(0), None);
}

fn encoded(keys: &[(u8, usize)]) -> Vec<u8> {
    let mut bytes = vec![u8::try_from(keys.len()).expect("count fits")];
    for &(alg, length) in keys {
        bytes.push(alg);
        bytes.extend(u16::try_from(length).expect("length fits").to_be_bytes());
        bytes.extend(vec![alg; length]);
    }
    bytes
}

#[test]
fn the_key_list_decodes_only_in_its_exact_form() {
    let keys = BundleKeys::new(vec![x_wing(), key(0x42, 5)]).expect("valid keys");
    let bytes = encoded(&[(1, 1216), (0x42, 5)]);
    assert_eq!(keys.encode(), bytes);
    assert_eq!(BundleKeys::decode(&bytes), Ok(keys));

    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(
        BundleKeys::decode(&trailing),
        Err(InvalidKeyBundle::TrailingBytes)
    );
    for cut in [0, 1, 3, bytes.len() - 1] {
        assert_eq!(
            BundleKeys::decode(&bytes[..cut]),
            Err(InvalidKeyBundle::Truncated),
            "{cut}"
        );
    }

    assert_eq!(
        BundleKeys::decode(&encoded(&[])),
        Err(InvalidKeyBundle::KeyCount)
    );
    assert_eq!(
        BundleKeys::decode(&encoded(&[(0, 4)])),
        Err(InvalidKeyBundle::Alg)
    );
    assert_eq!(
        BundleKeys::decode(&encoded(&[(0x42, 5), (1, 1216)])),
        Err(InvalidKeyBundle::KeyOrder)
    );
    assert_eq!(
        BundleKeys::decode(&encoded(&[(1, 1215)])),
        Err(InvalidKeyBundle::KeyLength)
    );
    assert_eq!(
        BundleKeys::decode(&encoded(&[(0x42, 4097)])),
        Err(InvalidKeyBundle::KeyLength)
    );
    assert_eq!(
        BundleKeys::decode(&encoded(&[(0x42, 0)])),
        Err(InvalidKeyBundle::KeyLength)
    );
}

fn bundle(person: u8, keys: Vec<BundleKey>, device: u8) -> KeyBundle {
    KeyBundle {
        account_id: SyncAccountId::from_bytes([1; 32]),
        account_key: AccountKey::from_bytes([2; 32]),
        person_id: PersonId::from_bytes([person; 16]),
        keys: BundleKeys::new(keys).expect("valid keys"),
        device: Device {
            device_id: DeviceId::from_bytes([device; 16]),
            device_key: DeviceKey::from_bytes([device; 32]),
            certificate: Certificate::from_bytes([device; 64]),
        },
        sig: BundleSignature::from_bytes([device; 64]),
    }
}

#[test]
fn a_bundle_extends_one_whose_keys_it_holds() {
    let first = bundle(3, vec![x_wing()], 4);
    let grown = bundle(3, vec![x_wing(), key(0x42, 5)], 5);

    assert!(first.extends(&first));
    assert!(grown.extends(&first));
    assert!(!first.extends(&grown));
    assert!(!grown.is_same_bundle(&first));
}

#[test]
fn bundles_with_the_same_keys_are_the_same_whoever_published_them() {
    let first = bundle(3, vec![x_wing()], 4);
    let again = bundle(3, vec![x_wing()], 5);

    assert!(first.is_same_bundle(&again));
    assert!(again.is_same_bundle(&first));
}

#[test]
fn a_bundle_does_not_extend_one_with_another_key_person_or_account() {
    let first = bundle(3, vec![x_wing()], 4);

    let other_key = BundleKey {
        alg: KemAlg::X_WING,
        kem_public: KemPublicKey::try_from(vec![9; 1216]).expect("length"),
    };
    let changed = bundle(3, vec![other_key], 4);
    assert!(!changed.extends(&first));
    assert!(!first.extends(&changed));

    let other_person = bundle(6, vec![x_wing()], 4);
    assert!(!other_person.extends(&first));
    assert!(!other_person.is_same_bundle(&first));

    let mut other_account = bundle(3, vec![x_wing()], 4);
    other_account.account_id = SyncAccountId::from_bytes([7; 32]);
    assert!(!other_account.extends(&first));
    assert!(!other_account.is_same_bundle(&first));
}

fn owner_key() -> AccountKey {
    AccountKey::from_bytes([2; 32])
}

fn member_key() -> AccountKey {
    AccountKey::from_bytes([5; 32])
}

fn entry(index: u64, record: Vec<u8>) -> RosterEntry {
    RosterEntry {
        v: 1,
        owner: owner_key().sync_account_id(),
        stream: StreamId::from_bytes([1; 32]),
        index: Sequence::new(index).expect("index"),
        prev: RosterHash::ZERO,
        device: DeviceId::from_bytes([3; 16]),
        record: RosterRecordBytes::try_from(record).expect("record length"),
        sig: RosterSignature::from_bytes([4; 64]),
    }
}

fn owner_record_bytes(epoch: u32) -> Vec<u8> {
    [
        &[1][..],
        owner_key().as_bytes(),
        &[6; 16],
        &epoch.to_be_bytes(),
    ]
    .concat()
}

fn member_record_bytes(account: SyncAccountId, epoch: u32) -> Vec<u8> {
    [
        &[2][..],
        account.as_bytes(),
        member_key().as_bytes(),
        &[7; 16],
        &epoch.to_be_bytes(),
    ]
    .concat()
}

#[test]
fn roster_records_decode_with_their_exact_lengths() {
    assert_eq!(
        entry(1, owner_record_bytes(1)).record(),
        Ok(RosterRecord::Owner {
            account_key: owner_key(),
            person_id: PersonId::from_bytes([6; 16]),
            epoch: 1,
        })
    );
    let member = member_key().sync_account_id();
    assert_eq!(
        entry(2, member_record_bytes(member, 1)).record(),
        Ok(RosterRecord::Member {
            account_id: member,
            account_key: member_key(),
            person_id: PersonId::from_bytes([7; 16]),
            epoch: 1,
        })
    );

    let mut long = owner_record_bytes(1);
    long.push(0);
    let short = &owner_record_bytes(1)[..52];
    assert_eq!(entry(1, long).record(), Err(InvalidRosterRecord::Length));
    assert_eq!(
        entry(1, short.to_vec()).record(),
        Err(InvalidRosterRecord::Length)
    );
    assert_eq!(entry(1, vec![1]).record(), Err(InvalidRosterRecord::Length));

    let mut long = member_record_bytes(member, 1);
    long.push(0);
    assert_eq!(entry(2, long).record(), Err(InvalidRosterRecord::Length));
    assert_eq!(
        entry(2, member_record_bytes(member, 1)[..84].to_vec()).record(),
        Err(InvalidRosterRecord::Length)
    );
}

fn remove_record_bytes(account: SyncAccountId, new_epoch: u32) -> Vec<u8> {
    [&[3][..], account.as_bytes(), &new_epoch.to_be_bytes()].concat()
}

fn cut_record_bytes(epoch: u32, count: u64) -> Vec<u8> {
    [
        &[4][..],
        &epoch.to_be_bytes(),
        &count.to_be_bytes(),
        &[8; 32],
    ]
    .concat()
}

#[test]
fn removal_records_decode_with_their_exact_lengths() {
    let member = member_key().sync_account_id();
    let remove = RosterRecord::Remove {
        account_id: member,
        new_epoch: 2,
    };
    assert_eq!(
        entry(3, remove_record_bytes(member, 2)).record(),
        Ok(remove)
    );
    assert_eq!(remove.encode().as_bytes(), remove_record_bytes(member, 2));
    let cut = RosterRecord::Cut {
        epoch: 1,
        count: 0x0102_0304_0506_0708,
        manifest_hash: ManifestHash::from_bytes([8; 32]),
    };
    assert_eq!(
        entry(4, cut_record_bytes(1, 0x0102_0304_0506_0708)).record(),
        Ok(cut)
    );
    assert_eq!(
        cut.encode().as_bytes(),
        cut_record_bytes(1, 0x0102_0304_0506_0708)
    );
    // A cut of an empty manifest.
    assert!(entry(4, cut_record_bytes(1, 0)).record().is_ok());

    for record in [remove_record_bytes(member, 2), cut_record_bytes(1, 0)] {
        let mut long = record.clone();
        long.push(0);
        assert_eq!(entry(3, long).record(), Err(InvalidRosterRecord::Length));
        let short = record[..record.len() - 1].to_vec();
        assert_eq!(entry(3, short).record(), Err(InvalidRosterRecord::Length));
        assert_eq!(
            entry(3, record[..1].to_vec()).record(),
            Err(InvalidRosterRecord::Length)
        );
    }
}

#[test]
fn removal_records_are_never_at_index_1_and_name_an_epoch() {
    let member = member_key().sync_account_id();
    for record in [remove_record_bytes(member, 2), cut_record_bytes(1, 0)] {
        assert_eq!(
            entry(1, record).record(),
            Err(InvalidRosterRecord::Position)
        );
    }
    assert_eq!(
        entry(3, remove_record_bytes(member, 0)).record(),
        Err(InvalidRosterRecord::Epoch)
    );
    assert_eq!(
        entry(3, cut_record_bytes(0, 0)).record(),
        Err(InvalidRosterRecord::Epoch)
    );
}

#[test]
fn an_unknown_roster_record_type_is_reported_as_such() {
    // 06 is the raise of a key change, which this version does not know.
    for record_type in [0, 6, 0xff] {
        assert_eq!(
            entry(2, vec![record_type, 1, 2, 3]).record(),
            Err(InvalidRosterRecord::UnknownType(record_type))
        );
    }
}

#[test]
fn the_owner_record_is_at_index_1_and_nowhere_else() {
    let member = member_key().sync_account_id();
    assert_eq!(
        entry(2, owner_record_bytes(1)).record(),
        Err(InvalidRosterRecord::Position)
    );
    assert_eq!(
        entry(1, member_record_bytes(member, 1)).record(),
        Err(InvalidRosterRecord::Position)
    );
}

#[test]
fn roster_account_keys_hash_to_their_accounts() {
    let mut owner_entry = entry(1, owner_record_bytes(1));
    owner_entry.owner = SyncAccountId::from_bytes([9; 32]);
    assert_eq!(owner_entry.record(), Err(InvalidRosterRecord::AccountKey));

    let wrong = SyncAccountId::from_bytes([9; 32]);
    assert_eq!(
        entry(2, member_record_bytes(wrong, 1)).record(),
        Err(InvalidRosterRecord::AccountKey)
    );
}

#[test]
fn roster_epochs_start_at_1() {
    let member = member_key().sync_account_id();
    assert_eq!(
        entry(1, owner_record_bytes(0)).record(),
        Err(InvalidRosterRecord::Epoch)
    );
    assert_eq!(
        entry(2, member_record_bytes(member, 0)).record(),
        Err(InvalidRosterRecord::Epoch)
    );
}

#[test]
fn a_roster_record_has_1_to_256_bytes() {
    assert_eq!(
        RosterRecordBytes::try_from(vec![]),
        Err(InvalidBytes::Length)
    );
    assert!(RosterRecordBytes::try_from(vec![2; 256]).is_ok());
    assert_eq!(
        RosterRecordBytes::try_from(vec![2; 257]),
        Err(InvalidBytes::Length)
    );
}

#[test]
fn a_kem_ciphertext_has_1_to_4096_bytes() {
    assert_eq!(KemCiphertext::try_from(vec![]), Err(InvalidBytes::Length));
    assert!(KemCiphertext::try_from(vec![1; 4096]).is_ok());
    assert_eq!(
        KemCiphertext::try_from(vec![1; 4097]),
        Err(InvalidBytes::Length)
    );
}

fn code() -> String {
    ShareCode::from(SyncAccountId::from_bytes([0x5a; 32])).to_string()
}

fn parse(text: &str) -> Result<SyncAccountId, InvalidShareCode> {
    text.parse::<ShareCode>().map(|code| code.account())
}

#[test]
fn a_share_code_is_lowercase_in_groups_of_five() {
    let code = code();
    let groups: Vec<&str> = code
        .strip_prefix("tracker-share-1-")
        .expect("prefix")
        .split('-')
        .collect();
    assert_eq!(groups.len(), 11);
    assert!(groups.iter().all(|group| group.len() == 5));
    assert_eq!(code, code.to_lowercase());
}

#[test]
fn a_share_code_accepts_upper_case_dashes_and_whitespace_after_the_prefix() {
    let account = SyncAccountId::from_bytes([0x5a; 32]);
    let code = code();
    let body = code.strip_prefix("tracker-share-1-").expect("prefix");
    let plain: String = body.chars().filter(|&c| c != '-').collect();

    for text in [
        format!("tracker-share-1-{}", body.to_uppercase()),
        format!("tracker-share-1-{plain}"),
        format!("tracker-share-1-{}", body.replace('-', " ")),
        format!("tracker-share-1-\n{}\t--\r\n", body.replace('-', "-\n -")),
        format!("tracker-share-1--- {plain} "),
    ] {
        assert_eq!(parse(&text), Ok(account), "{text:?}");
    }
}

#[test]
fn a_share_code_rejects_each_kind_of_error() {
    let code = code();
    let body = code.strip_prefix("tracker-share-1-").expect("prefix");

    for text in [
        format!("tracker-share-2-{body}"),
        format!("TRACKER-SHARE-1-{body}"),
        format!(" tracker-share-1-{body}"),
        format!("tracker-share-1{body}"),
        body.to_owned(),
        String::new(),
    ] {
        assert_eq!(parse(&text), Err(InvalidShareCode::Prefix), "{text:?}");
    }

    for bad in ['0', '1', '8', '9', '=', '_', 'é', '\u{a0}'] {
        let text = format!("{code}{bad}");
        assert_eq!(parse(&text), Err(InvalidShareCode::Character), "{text:?}");
    }

    let short = &code[..code.len() - 1];
    assert_eq!(parse(short), Err(InvalidShareCode::Length));
    assert_eq!(parse(&format!("{code}a")), Err(InvalidShareCode::Length));
    assert_eq!(parse("tracker-share-1-"), Err(InvalidShareCode::Length));

    // The last character carries 2 data bits and 3 pad bits.
    let last = code.chars().last().expect("last");
    let alphabet = "abcdefghijklmnopqrstuvwxyz234567";
    let value = alphabet.find(last).expect("alphabet");
    let padded = alphabet.chars().nth(value | 1).expect("in the alphabet");
    let text = format!("{}{padded}", &code[..code.len() - 1]);
    assert_eq!(parse(&text), Err(InvalidShareCode::PadBits), "{text}");

    let mut wrong_check: Vec<char> = code.chars().collect();
    let at = "tracker-share-1-".len();
    wrong_check[at] = if wrong_check[at] == 'a' { 'b' } else { 'a' };
    let text: String = wrong_check.into_iter().collect();
    assert_eq!(parse(&text), Err(InvalidShareCode::Check), "{text}");
}
