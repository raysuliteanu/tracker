#![allow(clippy::expect_used)]

use tracker_crypto::{
    EntropyError, KeyEpoch, KeyringError, KeyringKey, KeyringRecord, ProjectKey, SecureRandom,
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

const AAD: &[u8] = b"keyring envelope aad";

fn project_record() -> KeyringRecord {
    KeyringRecord::ProjectKey {
        project_id: [1; 16],
        stream: [2; 32],
        epoch: KeyEpoch::new(3).expect("epoch"),
        key: ProjectKey::from_bytes([4; 32]),
    }
}

fn seal(record: &KeyringRecord) -> Vec<u8> {
    record
        .seal(&KeyringKey::from_bytes([9; 32]), AAD, &mut Counting(0))
        .expect("seal")
}

fn open(sealed: &[u8]) -> Result<KeyringRecord, KeyringError> {
    KeyringRecord::open(&KeyringKey::from_bytes([9; 32]), AAD, sealed)
}

#[test]
fn a_project_key_record_has_the_specified_layout_and_round_trips() {
    let plaintext = project_record().encode();
    let expected = [
        &[0x01][..],
        &[1; 16],
        &[2; 32],
        &3u32.to_be_bytes(),
        &[4; 32],
    ]
    .concat();
    assert_eq!(plaintext.as_slice(), expected);

    let KeyringRecord::ProjectKey {
        project_id,
        stream,
        epoch,
        key,
    } = open(&seal(&project_record())).expect("open")
    else {
        panic!("expected a project key record");
    };
    assert_eq!((project_id, stream, epoch.get()), ([1; 16], [2; 32], 3));
    assert_eq!(key.expose(), &[4; 32]);
}

#[test]
fn an_identity_record_has_the_specified_layout_and_round_trips() {
    let record = KeyringRecord::AccountIdentity {
        person_id: [5; 16],
        inbox_project_id: [6; 16],
    };
    assert_eq!(
        record.encode().as_slice(),
        [&[0x02][..], &[5; 16], &[6; 16]].concat()
    );

    let KeyringRecord::AccountIdentity {
        person_id,
        inbox_project_id,
    } = open(&seal(&record)).expect("open")
    else {
        panic!("expected an identity record");
    };
    assert_eq!((person_id, inbox_project_id), ([5; 16], [6; 16]));
}

#[test]
fn an_unknown_type_is_kept_unchanged() {
    let record = KeyringRecord::Unknown {
        record_type: 0x07,
        body: vec![1, 2, 3].into(),
    };

    let opened = open(&seal(&record)).expect("an authentic unknown record opens");

    assert_eq!(opened.encode().as_slice(), [7, 1, 2, 3]);
    assert!(matches!(
        opened,
        KeyringRecord::Unknown { record_type: 7, .. }
    ));
}

#[test]
fn a_wrong_key_or_associated_data_fails_cleanly() {
    let sealed = seal(&project_record());

    assert_eq!(
        KeyringRecord::open(&KeyringKey::from_bytes([8; 32]), AAD, &sealed).err(),
        Some(KeyringError::Open)
    );
    assert_eq!(
        KeyringRecord::open(&KeyringKey::from_bytes([9; 32]), b"other", &sealed).err(),
        Some(KeyringError::Open)
    );
}

#[test]
fn a_known_type_with_the_wrong_length_is_an_error() {
    let full = project_record().encode();
    let identity = KeyringRecord::AccountIdentity {
        person_id: [5; 16],
        inbox_project_id: [6; 16],
    }
    .encode();
    for plaintext in [
        &full[..full.len() - 1],
        &[full.as_slice(), &[0]].concat(),
        &identity[..identity.len() - 1],
        &[identity.as_slice(), &[0]].concat(),
        &[0x01][..],
        &[][..],
    ] {
        assert_eq!(
            KeyringRecord::decode(plaintext).err(),
            Some(KeyringError::Malformed),
            "{plaintext:?}"
        );
    }
}

#[test]
fn a_project_key_record_needs_a_positive_epoch() {
    let mut plaintext = project_record().encode().to_vec();
    plaintext[49..53].copy_from_slice(&0u32.to_be_bytes());

    assert_eq!(
        KeyringRecord::decode(&plaintext).err(),
        Some(KeyringError::Malformed)
    );
}

#[test]
fn records_are_not_printed() {
    let unknown = KeyringRecord::Unknown {
        record_type: 7,
        body: vec![0xab; 4].into(),
    };
    let printed = format!("{:?} {unknown:?}", project_record());

    assert!(
        !printed.contains("4, 4") && !printed.contains("171"),
        "{printed}"
    );
}
