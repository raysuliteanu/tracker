#![allow(clippy::expect_used)]

use tracker_crypto::{
    AccountSecrets, DeviceSigningKey, EntropyError, RecoveryPhrase, SecureRandom, verify_signature,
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

fn hex<const N: usize>(text: &str) -> [u8; N] {
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect();
    bytes.try_into().expect("length")
}

const FRAME: &[u8] = b"tracker/v1/envelope-sig header and ciphertext";

#[test]
fn device_signatures_match_rfc_8032() {
    // RFC 8032 §7.1, test 2.
    let device = DeviceSigningKey::from_seed(hex(
        "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
    ));

    assert_eq!(
        device.sign(&[0x72]),
        hex::<64>(concat!(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da",
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ))
    );
}

#[test]
fn another_device_verifies_an_envelope_signed_by_a_certified_device() {
    let phrase = RecoveryPhrase::generate(&mut Counting(1)).expect("phrase");
    let account = AccountSecrets::from_phrase(&phrase);
    let signer = DeviceSigningKey::generate(&mut Counting(50)).expect("signer");
    let certificate_frame = [b"certificate for ".as_slice(), &signer.public()].concat();
    let certificate = account.sign_device_certificate(&certificate_frame);
    let signature = signer.sign(FRAME);

    // The verifier has only public values: the pinned account key, and the
    // signer's key and certificate as the relay returned them.
    let account_public = account.account_public();
    let signer_public = signer.public();
    drop((account, signer));

    assert_eq!(
        verify_signature(&account_public, &certificate_frame, &certificate),
        Ok(())
    );
    assert_eq!(verify_signature(&signer_public, FRAME, &signature), Ok(()));
}

#[test]
fn a_changed_frame_or_signature_fails() {
    let device = DeviceSigningKey::generate(&mut Counting(50)).expect("device");
    let signature = device.sign(FRAME);

    for at in 0..FRAME.len() {
        let mut frame = FRAME.to_vec();
        frame[at] ^= 0x01;
        assert!(
            verify_signature(&device.public(), &frame, &signature).is_err(),
            "frame byte {at}"
        );
    }
    for at in 0..signature.len() {
        let mut changed = signature;
        changed[at] ^= 0x01;
        assert!(
            verify_signature(&device.public(), FRAME, &changed).is_err(),
            "signature byte {at}"
        );
    }
    assert!(verify_signature(&device.public(), &FRAME[..FRAME.len() - 1], &signature).is_err());
}

#[test]
fn another_devices_key_fails() {
    let device = DeviceSigningKey::generate(&mut Counting(50)).expect("device");
    let other = DeviceSigningKey::generate(&mut Counting(90)).expect("other device");

    assert!(verify_signature(&other.public(), FRAME, &device.sign(FRAME)).is_err());
}
