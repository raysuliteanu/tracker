#![allow(clippy::expect_used)]

use tracker_crypto::{EntropyError, KeyringKey, ProjectKey, SecureRandom};

/// Returns `bytes` once, then fails.
struct Once(Vec<u8>);

impl SecureRandom for Once {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        if self.0.len() < destination.len() {
            return Err(EntropyError);
        }
        let rest = self.0.split_off(destination.len());
        destination.copy_from_slice(&self.0);
        self.0 = rest;
        Ok(())
    }
}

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

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

const AAD: &[u8] = b"tracker/v1/envelope-aad header";

#[test]
fn sealing_matches_the_xchacha_vector() {
    // draft-irtf-cfrg-xchacha-03, appendix A.3.1.
    let key: [u8; 32] = hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
        .try_into()
        .expect("key");
    let nonce = hex("404142434445464748494a4b4c4d4e4f5051525354555657");
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let expected = hex(concat!(
        "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb",
        "731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452",
        "2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9",
        "21f9664c97637da9768812f615c68b13b52e",
        "c0875924c1c7987947deafd8780acf49",
    ));

    let key = ProjectKey::from_bytes(key);
    let sealed = key
        .seal(&aad, plaintext, &mut Once(nonce.clone()))
        .expect("seal");

    assert_eq!(sealed[..24], nonce[..]);
    assert_eq!(sealed[24..], expected[..]);
    let opened = key.open(&aad, &sealed).expect("open");
    assert_eq!(opened.as_slice(), plaintext);
}

#[test]
fn sealed_bytes_open_with_the_same_key_and_associated_data() {
    let key = ProjectKey::from_bytes([7; 32]);
    let sealed = key.seal(AAD, b"op bytes", &mut Counting(0)).expect("seal");

    assert_eq!(sealed.len(), 24 + b"op bytes".len() + 16);
    assert_eq!(
        key.open(AAD, &sealed).expect("open").as_slice(),
        b"op bytes"
    );
}

#[test]
fn every_seal_takes_a_fresh_nonce() {
    let key = ProjectKey::from_bytes([7; 32]);
    let mut random = Counting(0);

    let first = key.seal(AAD, b"same", &mut random).expect("seal");
    let second = key.seal(AAD, b"same", &mut random).expect("seal");

    assert_ne!(first[..24], second[..24]);
    assert_ne!(first, second);
}

#[test]
fn sealing_fails_when_the_random_source_fails() {
    let key = ProjectKey::from_bytes([7; 32]);

    assert_eq!(
        key.seal(AAD, b"op", &mut Once(Vec::new())),
        Err(EntropyError)
    );
}

#[test]
fn any_changed_byte_fails_to_open() {
    let key = ProjectKey::from_bytes([7; 32]);
    let sealed = key.seal(AAD, b"op bytes", &mut Counting(0)).expect("seal");

    for at in 0..sealed.len() {
        let mut tampered = sealed.clone();
        tampered[at] ^= 0x01;
        assert!(key.open(AAD, &tampered).is_err(), "byte {at}");
    }
}

#[test]
fn wrong_associated_data_fails_to_open() {
    let key = ProjectKey::from_bytes([7; 32]);
    let sealed = key.seal(AAD, b"op bytes", &mut Counting(0)).expect("seal");

    let mut other_epoch = AAD.to_vec();
    *other_epoch.last_mut().expect("aad") ^= 1;
    assert!(key.open(&other_epoch, &sealed).is_err());
    assert!(key.open(b"", &sealed).is_err());
}

#[test]
fn another_key_fails_to_open() {
    let sealed = ProjectKey::from_bytes([7; 32])
        .seal(AAD, b"op bytes", &mut Counting(0))
        .expect("seal");

    assert!(ProjectKey::from_bytes([8; 32]).open(AAD, &sealed).is_err());
    assert!(KeyringKey::from_bytes([7; 32]).open(AAD, &sealed).is_ok());
}

#[test]
fn truncated_input_fails_to_open() {
    let key = KeyringKey::from_bytes([7; 32]);
    let sealed = key.seal(AAD, b"", &mut Counting(0)).expect("seal");
    assert_eq!(sealed.len(), 40);

    for length in 0..sealed.len() {
        assert!(key.open(AAD, &sealed[..length]).is_err(), "length {length}");
    }
    assert!(key.open(AAD, &sealed).is_ok());
}
