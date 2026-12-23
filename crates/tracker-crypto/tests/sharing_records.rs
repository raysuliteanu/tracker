//! Keyring record types 03 to 08 (docs/sync-encryption.md, "Keyring record
//! types for sharing"). `KeyringRecord` keeps decoding them as unknown, as a
//! 0.2 reader does; `SharingRecord` reads them.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use tracker_crypto::{
    EntropyError, EpochKeys, KemAlgorithm, KemSeed, KeyEpoch, KeyringError, KeyringKey,
    KeyringRecord, MembershipState, ProjectKey, ProjectOpIdKey, SecureRandom, SharingRecord,
};

struct Counting(u8);

impl SecureRandom for Counting {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        for byte in destination {
            *byte = self.0;
            self.0 = self.0.wrapping_add(1);
        }
        Ok(())
    }
}

fn keys(count: u8) -> EpochKeys {
    EpochKeys::new(
        (1..=count)
            .map(|n| ProjectKey::from_bytes([n; 32]))
            .collect(),
    )
    .expect("at least one key")
}

fn shared_project(epochs: u8) -> SharingRecord {
    SharingRecord::SharedProject {
        project_id: [0x41; 16],
        project_stream: [0x42; 32],
        owner_account: [0x43; 32],
        owner_account_key: [0x44; 32],
        op_id_key: ProjectOpIdKey::from_bytes([0x45; 32]),
        keys: keys(epochs),
    }
}

fn shared_project_body(epochs: &[u32]) -> Vec<u8> {
    let mut body = [
        &[0x41; 16][..],
        &[0x42; 32],
        &[0x43; 32],
        &[0x44; 32],
        &[0x45; 32],
    ]
    .concat();
    body.extend_from_slice(&u16::try_from(epochs.len()).expect("few").to_be_bytes());
    for &epoch in epochs {
        body.extend_from_slice(&epoch.to_be_bytes());
        body.extend_from_slice(&[0x50; 32]);
    }
    body
}

/// Decodes `plaintext` as the keyring does, then as a sharing record.
fn decode(plaintext: &[u8]) -> Result<Option<SharingRecord>, KeyringError> {
    let (&record_type, body) = plaintext.split_first().expect("a type byte");
    SharingRecord::decode(record_type, body)
}

fn round_trip(record: &SharingRecord) -> SharingRecord {
    let encoded = record.encode();
    assert_eq!(encoded[0], record.record_type());
    let decoded = decode(&encoded).expect("decodes").expect("a sharing type");
    assert_eq!(decoded.encode().as_slice(), encoded.as_slice());
    decoded
}

#[test]
fn an_encryption_seed_record_has_the_specified_layout_and_round_trips() {
    let seed = KemSeed::from_bytes(KemAlgorithm::XWing, &[0x31; 32]).expect("32 bytes");
    let record = SharingRecord::EncryptionSeed(seed);
    assert_eq!(
        record.encode().as_slice(),
        [&[0x03, 0x01][..], &[0x31; 32]].concat()
    );

    let SharingRecord::EncryptionSeed(seed) = round_trip(&record) else {
        panic!("expected an encryption seed");
    };
    assert_eq!(seed.alg(), KemAlgorithm::XWing);
    assert_eq!(seed.expose(), &[0x31; 32]);
}

#[test]
fn a_seed_of_an_unknown_alg_is_kept_not_an_error() {
    for (alg, seed) in [(0x02, vec![7; 64]), (0x00, vec![7; 32]), (0xff, vec![])] {
        let plaintext = [&[0x03, alg][..], &seed].concat();
        let record = decode(&plaintext)
            .expect("not an error")
            .expect("a sharing type");
        let SharingRecord::UnsupportedEncryptionSeed {
            alg: kept,
            seed: body,
        } = &record
        else {
            panic!("expected an unsupported seed");
        };
        assert_eq!((*kept, body.as_slice()), (alg, seed.as_slice()));
        assert_eq!(record.encode().as_slice(), plaintext);
    }
}

#[test]
fn a_shared_project_record_has_the_specified_layout_and_round_trips() {
    let record = shared_project(2);
    let mut expected = vec![0x04];
    expected.extend_from_slice(&[0x41; 16]);
    expected.extend_from_slice(&[0x42; 32]);
    expected.extend_from_slice(&[0x43; 32]);
    expected.extend_from_slice(&[0x44; 32]);
    expected.extend_from_slice(&[0x45; 32]);
    expected.extend_from_slice(&[0, 2, 0, 0, 0, 1]);
    expected.extend_from_slice(&[1; 32]);
    expected.extend_from_slice(&[0, 0, 0, 2]);
    expected.extend_from_slice(&[2; 32]);
    assert_eq!(record.encode().as_slice(), expected);

    let SharingRecord::SharedProject {
        project_id,
        project_stream,
        owner_account,
        owner_account_key,
        op_id_key,
        keys,
    } = round_trip(&record)
    else {
        panic!("expected a shared project");
    };
    assert_eq!(
        (project_id, project_stream, owner_account, owner_account_key),
        ([0x41; 16], [0x42; 32], [0x43; 32], [0x44; 32])
    );
    assert_eq!(op_id_key.expose(), &[0x45; 32]);
    assert_eq!(keys.latest().get(), 2);
    assert_eq!(
        keys.get(KeyEpoch::FIRST).map(ProjectKey::expose),
        Some(&[1; 32])
    );
}

#[test]
fn a_later_project_key_record_has_the_specified_layout_and_round_trips() {
    let record = SharingRecord::SharedProjectKey {
        project_id: [0x41; 16],
        epoch: KeyEpoch::new(2).expect("epoch"),
        key: ProjectKey::from_bytes([0x46; 32]),
    };
    assert_eq!(
        record.encode().as_slice(),
        [&[0x05][..], &[0x41; 16], &[0, 0, 0, 2], &[0x46; 32]].concat()
    );

    let SharingRecord::SharedProjectKey {
        project_id,
        epoch,
        key,
    } = round_trip(&record)
    else {
        panic!("expected a later project key");
    };
    assert_eq!((project_id, epoch.get()), ([0x41; 16], 2));
    assert_eq!(key.expose(), &[0x46; 32]);
}

#[test]
fn a_membership_record_has_the_specified_layout_and_round_trips() {
    for (state, byte) in [
        (MembershipState::Left, 0x01),
        (MembershipState::Rejoined, 0x02),
    ] {
        let record = SharingRecord::Membership {
            project_id: [0x41; 16],
            state,
        };
        assert_eq!(
            record.encode().as_slice(),
            [&[0x06][..], &[0x41; 16], &[byte]].concat()
        );
        let SharingRecord::Membership {
            project_id,
            state: decoded,
        } = round_trip(&record)
        else {
            panic!("expected a membership record");
        };
        assert_eq!((project_id, decoded), ([0x41; 16], state));
    }
}

#[test]
fn an_unknown_membership_state_is_kept_not_an_error() {
    for state in [0x00, 0x03, 0xff] {
        let plaintext = [&[0x06][..], &[0x41; 16], &[state]].concat();
        let record = decode(&plaintext)
            .expect("not an error")
            .expect("a sharing type");
        assert!(matches!(
            record,
            SharingRecord::Membership {
                state: MembershipState::Unknown(kept),
                ..
            } if kept == state
        ));
        assert_eq!(record.encode().as_slice(), plaintext);
    }
}

#[test]
fn a_roster_record_has_the_specified_layout_and_round_trips() {
    let record = SharingRecord::Roster {
        project_id: [0x41; 16],
    };
    assert_eq!(
        record.encode().as_slice(),
        [&[0x07][..], &[0x41; 16]].concat()
    );

    let SharingRecord::Roster { project_id } = round_trip(&record) else {
        panic!("expected a roster record");
    };
    assert_eq!(project_id, [0x41; 16]);
}

#[test]
fn a_removal_begun_record_has_the_specified_layout_and_round_trips() {
    let record = SharingRecord::RemovalBegun {
        project_id: [0x41; 16],
        new_epoch: KeyEpoch::new(3).expect("epoch"),
        account_id: [0x47; 32],
    };
    assert_eq!(
        record.encode().as_slice(),
        [&[0x08][..], &[0x41; 16], &[0, 0, 0, 3], &[0x47; 32]].concat()
    );

    let SharingRecord::RemovalBegun {
        project_id,
        new_epoch,
        account_id,
    } = round_trip(&record)
    else {
        panic!("expected a removal begun record");
    };
    assert_eq!(
        (project_id, new_epoch.get(), account_id),
        ([0x41; 16], 3, [0x47; 32])
    );
}

#[test]
fn other_types_are_not_sharing_records() {
    for record_type in [0x00, 0x01, 0x02, 0x09, 0xff] {
        assert_eq!(
            SharingRecord::decode(record_type, &[1, 2, 3]).map(|record| record.is_some()),
            Ok(false),
            "type {record_type}"
        );
    }
}

#[test]
fn a_malformed_body_is_an_error() {
    let seed = [&[0x03, 0x01][..], &[0x31; 32]].concat();
    let shared = [&[0x04][..], &shared_project_body(&[1, 2])].concat();
    let later = [&[0x05][..], &[0x41; 16], &[0, 0, 0, 2], &[0x46; 32]].concat();
    let membership = [&[0x06][..], &[0x41; 16], &[0x01]].concat();
    let roster = [&[0x07][..], &[0x41; 16]].concat();
    let begun = [&[0x08][..], &[0x41; 16], &[0, 0, 0, 2], &[0x47; 32]].concat();
    for valid in [&seed, &shared, &later, &membership, &roster, &begun] {
        assert!(decode(valid).is_ok(), "{valid:?}");
    }

    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("03 without an alg", vec![0x03]),
        ("03 seed too short", seed[..seed.len() - 1].to_vec()),
        ("03 seed too long", [seed.as_slice(), &[0]].concat()),
        ("04 too short", shared[..shared.len() - 1].to_vec()),
        ("04 trailing byte", [shared.as_slice(), &[0]].concat()),
        ("04 no epoch count", shared[..1 + 144].to_vec()),
        (
            "04 zero epochs",
            [&[0x04][..], &shared_project_body(&[])].concat(),
        ),
        (
            "04 starts at 0",
            [&[0x04][..], &shared_project_body(&[0, 1])].concat(),
        ),
        (
            "04 starts at 2",
            [&[0x04][..], &shared_project_body(&[2])].concat(),
        ),
        (
            "04 a gap",
            [&[0x04][..], &shared_project_body(&[1, 3])].concat(),
        ),
        (
            "04 a repeat",
            [&[0x04][..], &shared_project_body(&[1, 1])].concat(),
        ),
        (
            "04 wrong order",
            [&[0x04][..], &shared_project_body(&[2, 1])].concat(),
        ),
        ("05 too short", later[..later.len() - 1].to_vec()),
        ("05 trailing byte", [later.as_slice(), &[0]].concat()),
        (
            "05 epoch 0",
            [&[0x05][..], &[0x41; 16], &[0, 0, 0, 0], &[0x46; 32]].concat(),
        ),
        ("06 without a state", membership[..17].to_vec()),
        ("06 trailing byte", [membership.as_slice(), &[0]].concat()),
        ("07 too short", roster[..roster.len() - 1].to_vec()),
        ("07 trailing byte", [roster.as_slice(), &[0]].concat()),
        ("07 empty", vec![0x07]),
        ("08 too short", begun[..begun.len() - 1].to_vec()),
        ("08 trailing byte", [begun.as_slice(), &[0]].concat()),
        (
            "08 epoch 0",
            [&[0x08][..], &[0x41; 16], &[0, 0, 0, 0], &[0x47; 32]].concat(),
        ),
    ];
    for (case, plaintext) in cases {
        assert_eq!(
            decode(&plaintext).err(),
            Some(KeyringError::Malformed),
            "{case}"
        );
    }
}

#[test]
fn a_sharing_record_is_sealed_and_read_through_the_keyring() {
    // A 0.2 reader meets these types as unknown and keeps them; this version
    // reads the kept record as a sharing record.
    let key = KeyringKey::from_bytes([9; 32]);
    let record = shared_project(1);
    let sealed = record.seal(&key, b"aad", &mut Counting(0)).expect("seal");

    let opened = KeyringRecord::open(&key, b"aad", &sealed).expect("open");
    let KeyringRecord::Unknown { record_type, body } = &opened else {
        panic!("the keyring keeps sharing types as unknown");
    };
    assert_eq!(*record_type, 0x04);
    let decoded = SharingRecord::decode(*record_type, body)
        .expect("decodes")
        .expect("a sharing type");
    assert_eq!(decoded.encode().as_slice(), record.encode().as_slice());
    assert_eq!(opened.encode().as_slice(), record.encode().as_slice());
}

#[test]
fn sharing_records_are_not_printed() {
    let seed = KemSeed::from_bytes(KemAlgorithm::XWing, &[0x31; 32]).expect("32 bytes");
    let records = [
        SharingRecord::EncryptionSeed(seed),
        SharingRecord::UnsupportedEncryptionSeed {
            alg: 2,
            seed: vec![0x32; 8].into(),
        },
        shared_project(2),
        SharingRecord::SharedProjectKey {
            project_id: [0x41; 16],
            epoch: KeyEpoch::new(2).expect("epoch"),
            key: ProjectKey::from_bytes([0x46; 32]),
        },
    ];
    for record in records {
        let printed = format!("{record:?}");
        // 49, 50, 69, 70 and 1 or 2 repeated are the secret bytes.
        for secret in ["49, 49", "50, 50", "69, 69", "70, 70", "1, 1", "2, 2"] {
            assert!(!printed.contains(secret), "{printed}");
        }
    }
    assert_eq!(
        format!(
            "{:?}",
            SharingRecord::UnsupportedEncryptionSeed {
                alg: 2,
                seed: vec![0x32; 8].into(),
            }
        ),
        "UnsupportedEncryptionSeed { alg: 2, seed_length: 8 }"
    );
}
