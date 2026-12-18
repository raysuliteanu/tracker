//! Negative tests for sealed and signed envelopes (architecture §14): a record
//! moved to another place, epoch, key or account must not open or verify.
//! The frames come from `tracker-proto`, as in the client.

#![allow(clippy::expect_used)]

use tracker_crypto::{DeviceSigningKey, EntropyError, ProjectKey, SecureRandom, verify_signature};
use tracker_proto::{Ciphertext, DeviceId, EnvelopeHeader, StreamId, SyncAccountId, WireOpId};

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

fn header() -> EnvelopeHeader {
    EnvelopeHeader {
        account: SyncAccountId::from_bytes([1; 32]),
        stream: StreamId::from_bytes([2; 32]),
        op_id: WireOpId::from_bytes([3; 32]),
        key_epoch: 1,
        device: DeviceId::from_bytes([4; 16]),
    }
}

/// Headers that differ from `header()` in exactly one bound field.
fn moved() -> Vec<(&'static str, EnvelopeHeader)> {
    vec![
        (
            "another account",
            EnvelopeHeader {
                account: SyncAccountId::from_bytes([9; 32]),
                ..header()
            },
        ),
        (
            "another stream",
            EnvelopeHeader {
                stream: StreamId::from_bytes([9; 32]),
                ..header()
            },
        ),
        (
            "another op",
            EnvelopeHeader {
                op_id: WireOpId::from_bytes([9; 32]),
                ..header()
            },
        ),
        (
            "another epoch",
            EnvelopeHeader {
                key_epoch: 2,
                ..header()
            },
        ),
        (
            "another device",
            EnvelopeHeader {
                device: DeviceId::from_bytes([9; 16]),
                ..header()
            },
        ),
    ]
}

#[test]
fn a_sealed_op_opens_only_in_its_own_place() {
    let key = ProjectKey::from_bytes([5; 32]);
    let sealed = key
        .seal(&header().aad(), b"op", &mut Counting(0))
        .expect("seal");
    assert!(key.open(&header().aad(), &sealed).is_ok());

    for (case, other) in moved() {
        assert!(key.open(&other.aad(), &sealed).is_err(), "{case}");
    }
}

#[test]
fn an_op_sealed_at_one_epoch_does_not_open_with_the_next_epochs_key() {
    let first = ProjectKey::from_bytes([5; 32]);
    let second = ProjectKey::from_bytes([6; 32]);
    let sealed = first
        .seal(&header().aad(), b"op", &mut Counting(0))
        .expect("seal");
    let next_epoch = EnvelopeHeader {
        key_epoch: 2,
        ..header()
    };

    assert!(second.open(&header().aad(), &sealed).is_err());
    assert!(second.open(&next_epoch.aad(), &sealed).is_err());
}

#[test]
fn an_envelope_signature_verifies_only_in_its_own_place() {
    let device = DeviceSigningKey::from_seed([7; 32]);
    let ciphertext = Ciphertext::try_from(vec![8; 40]).expect("ciphertext");
    let signature = device.sign(&header().signature_frame(&ciphertext));
    assert_eq!(
        verify_signature(
            &device.public(),
            &header().signature_frame(&ciphertext),
            &signature
        ),
        Ok(())
    );

    for (case, other) in moved() {
        let frame = other.signature_frame(&ciphertext);
        assert!(
            verify_signature(&device.public(), &frame, &signature).is_err(),
            "{case}"
        );
    }
    let mut other_bytes = ciphertext.as_bytes().to_vec();
    other_bytes[0] ^= 1;
    let other_ciphertext = Ciphertext::try_from(other_bytes).expect("ciphertext");
    let frame = header().signature_frame(&other_ciphertext);
    assert!(verify_signature(&device.public(), &frame, &signature).is_err());
}

#[test]
fn a_signature_is_not_valid_as_an_aad_or_another_frame() {
    let device = DeviceSigningKey::from_seed([7; 32]);
    let ciphertext = Ciphertext::try_from(vec![8; 40]).expect("ciphertext");
    let signature = device.sign(&header().signature_frame(&ciphertext));

    // The AAD frame holds the same header under another label.
    let mut aad_with_ciphertext = header().aad();
    aad_with_ciphertext.extend_from_slice(ciphertext.as_bytes());
    assert!(verify_signature(&device.public(), &aad_with_ciphertext, &signature).is_err());
}
