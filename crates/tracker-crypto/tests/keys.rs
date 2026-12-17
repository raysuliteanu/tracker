#![allow(clippy::expect_used)]

use tracker_crypto::{
    AccountSecrets, DeviceSigningKey, EntropyError, KeyEpoch, ProjectKey, RecoveryPhrase,
    SecureRandom, keyring_stream, sync_account_id, verify_signature,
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

struct Failing;

impl SecureRandom for Failing {
    fn fill(&mut self, _: &mut [u8]) -> Result<(), EntropyError> {
        Err(EntropyError)
    }
}

fn hex<const N: usize>(text: &str) -> [u8; N] {
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect();
    bytes
        .try_into()
        .expect("vector should have the expected length")
}

/// The account of the derivation vector in docs/sync-encryption.md.
fn vector_account() -> AccountSecrets {
    let phrase = RecoveryPhrase::parse(&format!("tracker-v1 {}art", "abandon ".repeat(23)))
        .expect("vector phrase should parse");
    AccountSecrets::from_phrase(&phrase)
}

#[test]
fn the_specification_derivation_vector_passes() {
    let account = vector_account();
    let account_public = hex("6303dfdf8e073f7c5bd72cf5b948944ce4767df6db3f16059ffcaa0252ae79ca");
    let account_id = hex("91340b506d6a03ea23a727799734d5bafeb067af404bef036d5711aa36cee027");
    let keyring = hex("b63eacafd3e8ab16fa4f1ac4e9a761a5114ac72a2974c0989d764665df26da02");

    assert_eq!(account.account_public(), account_public);
    assert_eq!(account.sync_account_id(), account_id);
    assert_eq!(account.keyring_stream(), keyring);
    assert_eq!(sync_account_id(&account_public), account_id);
    assert_eq!(keyring_stream(&account_id), keyring);

    let keys = account.into_stored_keys();
    assert_eq!(
        *keys.keyring_key.expose(),
        hex("e8b4e770544607e756b34510092d89212b9f47d609a5c90beed894a806ab46cd")
    );
    assert_eq!(
        *keys.op_id_key.expose(),
        hex("0b3da5932b0fdd731ffba3258d1307aaae1d995b628b0870b2840bde1ffab166")
    );
    let project = keys.op_id_key.for_stream(&[1; 32]);
    assert_eq!(
        *project.expose(),
        hex("f94c145cd43eb7d2a2a94d7bb74ca9c0315f935904fd52ad2b706882fa44cf68")
    );
    assert_eq!(
        project.wire_op_id(&[2; 16]),
        hex("99a0fb9308cac001f6cde23d9c106cb80b0abf472d17fbdaf0c5d162c2cdddf3")
    );
}

#[test]
fn each_project_stream_has_its_own_op_id_key() {
    let keys = vector_account().into_stored_keys();
    let first = keys.op_id_key.for_stream(&[1; 32]);
    let second = keys.op_id_key.for_stream(&[3; 32]);

    assert_ne!(first.expose(), second.expose());
    assert_ne!(first.wire_op_id(&[2; 16]), second.wire_op_id(&[2; 16]));
}

#[test]
fn the_account_certifies_a_device_key() {
    let account = vector_account();
    let device = DeviceSigningKey::generate(&mut Counting(7)).expect("device key");
    let frame = [b"certificate frame".as_slice(), &device.public()].concat();

    let certificate = account.sign_device_certificate(&frame);

    assert_eq!(
        verify_signature(&account.account_public(), &frame, &certificate),
        Ok(())
    );
    let mut tampered = frame.clone();
    tampered[0] ^= 1;
    assert!(verify_signature(&account.account_public(), &tampered, &certificate).is_err());
    assert!(verify_signature(&device.public(), &frame, &certificate).is_err());
}

#[test]
fn ed25519_matches_rfc_8032() {
    // Test 1 and test 2 of RFC 8032 §7.1.
    for (seed, public, message, signature) in [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            &[][..],
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            &[0x72][..],
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
    ] {
        let device = DeviceSigningKey::from_seed(hex(seed));
        let public = hex(public);
        assert_eq!(device.public(), public);
        assert_eq!(verify_signature(&public, message, &hex(signature)), Ok(()));
    }
}

#[test]
fn verification_is_strict() {
    let public = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    let signature: [u8; 64] = hex(
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
         5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    );

    // The same signature with L added to s, which is not canonical.
    let order: [u8; 32] = hex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010");
    let mut noncanonical = signature;
    let mut carry = 0u16;
    for (byte, add) in noncanonical[32..].iter_mut().zip(order) {
        let sum = u16::from(*byte) + u16::from(add) + carry;
        *byte = sum as u8;
        carry = sum >> 8;
    }
    assert!(verify_signature(&public, &[], &noncanonical).is_err());

    // The identity point is a weak key.
    let mut identity = [0; 32];
    identity[0] = 1;
    assert!(verify_signature(&identity, &[], &signature).is_err());

    assert!(verify_signature(&[0xff; 32], &[], &signature).is_err());
}

#[test]
fn random_keys_come_from_the_supplied_source() {
    let first = ProjectKey::generate(&mut Counting(0)).expect("project key");
    assert_eq!(first.expose()[..4], [0, 1, 2, 3]);
    let other = DeviceSigningKey::generate(&mut Counting(0)).expect("device key");
    assert_eq!(*other.seed(), *first.expose());

    assert!(ProjectKey::generate(&mut Failing).is_err());
    assert!(DeviceSigningKey::generate(&mut Failing).is_err());
}

#[test]
fn project_epochs_start_at_one_and_never_wrap() {
    assert_eq!(KeyEpoch::FIRST.get(), 1);
    assert_eq!(KeyEpoch::FIRST.next().map(KeyEpoch::get), Ok(2));
    assert_eq!(KeyEpoch::new(0), None);
    let last = KeyEpoch::new(u32::MAX).expect("maximum epoch");
    assert!(last.next().is_err());
}

#[test]
fn secrets_are_not_printed() {
    let account = vector_account();
    let printed = format!("{account:?}");
    let keys = account.into_stored_keys();
    let printed = format!(
        "{printed} {keys:?} {:?} {:?} {:?}",
        keys.op_id_key.for_stream(&[1; 32]),
        ProjectKey::from_bytes([9; 32]),
        DeviceSigningKey::from_seed([9; 32]),
    );

    for secret in ["e8b4", "0b3d", "f94c", "0909", "9, 9"] {
        assert!(!printed.contains(secret), "{printed}");
    }
    assert!(printed.contains("redacted"), "{printed}");
}
