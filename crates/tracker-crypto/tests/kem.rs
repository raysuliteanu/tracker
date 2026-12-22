//! The key encapsulation for sharing (docs/sync-encryption.md, "Key
//! encapsulation"): X-Wing's known-answer vectors and the checks before
//! encapsulating. `tests/vectors/xwing-draft-06.json` names its source.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use serde_json::Value;
use tracker_crypto::{EntropyError, KemAlgorithm, KemError, KemPublicKey, KemSeed, SecureRandom};

/// Serves fixed bytes, then fails.
struct Fixed(Vec<u8>);

impl SecureRandom for Fixed {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        if destination.len() > self.0.len() {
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

struct Failing;

impl SecureRandom for Failing {
    fn fill(&mut self, _: &mut [u8]) -> Result<(), EntropyError> {
        Err(EntropyError)
    }
}

fn unhex(value: &Value) -> Vec<u8> {
    let text = value.as_str().expect("a hex field");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

const X_WING: KemAlgorithm = KemAlgorithm::XWing;

fn key_pair() -> (KemSeed, KemPublicKey) {
    let seed = KemSeed::generate(X_WING, &mut Counting(7)).expect("the source works");
    let public = seed.public_key();
    (seed, public)
}

#[test]
fn x_wing_matches_the_draft_06_vectors() {
    let vectors: Value = serde_json::from_str(include_str!("vectors/xwing-draft-06.json"))
        .expect("the vectors should be JSON");
    let vectors = vectors["vectors"].as_array().expect("a list of vectors");
    assert_eq!(vectors.len(), 3);
    for vector in vectors {
        let seed = KemSeed::from_bytes(X_WING, &unhex(&vector["seed"])).expect("a 32-byte seed");
        assert_eq!(seed.expose(), unhex(&vector["sk"]).as_slice());
        let public = seed.public_key();
        assert_eq!(public.alg(), X_WING);
        assert_eq!(public.as_bytes(), unhex(&vector["pk"]).as_slice());

        // Encapsulation draws its 64 bytes from the caller's source.
        let public = KemPublicKey::new(X_WING, &unhex(&vector["pk"])).expect("a valid key");
        let encapsulated = public
            .encapsulate(&mut Fixed(unhex(&vector["eseed"])))
            .expect("the source holds 64 bytes");
        assert_eq!(encapsulated.ciphertext, unhex(&vector["ct"]));
        assert_eq!(
            encapsulated.shared_secret.expose(),
            unhex(&vector["ss"]).as_slice()
        );

        let shared = seed
            .decapsulate(&encapsulated.ciphertext)
            .expect("a ciphertext of the right length");
        assert_eq!(shared.expose(), unhex(&vector["ss"]).as_slice());
    }
}

#[test]
fn algorithm_01_is_x_wing_with_its_sizes() {
    assert_eq!(KemAlgorithm::from_tag(0x01), Ok(X_WING));
    assert_eq!(X_WING.tag(), 0x01);
    assert_eq!(X_WING.seed_len(), 32);
    assert_eq!(X_WING.public_key_len(), 1216);
    assert_eq!(X_WING.ciphertext_len(), 1120);
}

#[test]
fn an_unknown_algorithm_is_an_error_not_a_fallback() {
    for tag in [0x00, 0x02, 0xff] {
        assert_eq!(
            KemAlgorithm::from_tag(tag),
            Err(KemError::UnknownAlgorithm(tag))
        );
    }
}

#[test]
fn a_round_trip_gives_both_sides_the_same_secret() {
    let (seed, public) = key_pair();
    let encapsulated = public
        .encapsulate(&mut Counting(100))
        .expect("the source works");
    assert_eq!(encapsulated.ciphertext.len(), 1120);

    let shared = seed
        .decapsulate(&encapsulated.ciphertext)
        .expect("a ciphertext of the right length");

    assert_eq!(shared.expose(), encapsulated.shared_secret.expose());
}

#[test]
fn encapsulation_fails_when_the_source_fails() {
    let (_, public) = key_pair();

    assert!(matches!(
        public.encapsulate(&mut Failing),
        Err(EntropyError)
    ));
    // 63 bytes are not enough.
    assert!(matches!(
        public.encapsulate(&mut Fixed(vec![1; 63])),
        Err(EntropyError)
    ));
    assert!(matches!(
        KemSeed::generate(X_WING, &mut Failing),
        Err(EntropyError)
    ));
}

#[test]
fn a_public_key_of_the_wrong_length_is_refused() {
    let (_, public) = key_pair();
    let bytes = public.as_bytes();

    for length in [0, 32, 1184, 1215, 1217, 4096] {
        let mut wrong = bytes.to_vec();
        wrong.resize(length, 0);
        assert_eq!(
            KemPublicKey::new(X_WING, &wrong).err(),
            Some(KemError::PublicKeyLength),
            "length {length}"
        );
    }
}

/// Sets the first coefficient of the ML-KEM part's `t_hat` to `value`, which
/// ByteEncode₁₂ stores in the low 12 bits of the first three bytes.
fn with_first_coefficient(public: &KemPublicKey, value: u16) -> Vec<u8> {
    let mut bytes = public.as_bytes().to_vec();
    bytes[0] = (value & 0xff) as u8;
    bytes[1] = (bytes[1] & 0xf0) | (value >> 8) as u8;
    bytes
}

#[test]
fn a_public_key_that_fails_the_modulus_check_is_refused() {
    let (_, public) = key_pair();

    // q - 1 is in range; q and the largest 12-bit value are not.
    assert!(KemPublicKey::new(X_WING, &with_first_coefficient(&public, 3328)).is_ok());
    for value in [3329, 4095] {
        assert_eq!(
            KemPublicKey::new(X_WING, &with_first_coefficient(&public, value)).err(),
            Some(KemError::InvalidPublicKey),
            "coefficient {value}"
        );
    }

    // The second coefficient of a pair, in the high 12 bits, and the last
    // coefficient of the encoding.
    let mut high = public.as_bytes().to_vec();
    high[2] = 0xff;
    high[1] |= 0xf0;
    assert_eq!(
        KemPublicKey::new(X_WING, &high).err(),
        Some(KemError::InvalidPublicKey)
    );
    let mut last = public.as_bytes().to_vec();
    last[1150] |= 0xf0;
    last[1151] = 0xff;
    assert_eq!(
        KemPublicKey::new(X_WING, &last).err(),
        Some(KemError::InvalidPublicKey)
    );
}

#[test]
fn a_seed_of_the_wrong_length_is_refused() {
    for length in [0, 31, 33, 64] {
        assert_eq!(
            KemSeed::from_bytes(X_WING, &vec![1; length]).err(),
            Some(KemError::SeedLength)
        );
    }
}

#[test]
fn a_ciphertext_of_the_wrong_length_is_refused() {
    let (seed, public) = key_pair();
    let ciphertext = public
        .encapsulate(&mut Counting(1))
        .expect("the source works")
        .ciphertext;

    for length in [0, 32, 1088, 1119, 1121] {
        let mut wrong = ciphertext.clone();
        wrong.resize(length, 0);
        assert_eq!(
            seed.decapsulate(&wrong).err(),
            Some(KemError::CiphertextLength),
            "length {length}"
        );
    }
}

#[test]
fn a_tampered_ciphertext_gives_a_different_secret_not_an_error() {
    let (seed, public) = key_pair();
    let encapsulated = public
        .encapsulate(&mut Counting(1))
        .expect("the source works");

    // A bit of the ML-KEM part, then of the X25519 part.
    for at in [0, 1087, 1088, 1119] {
        let mut tampered = encapsulated.ciphertext.clone();
        tampered[at] ^= 0x01;
        let shared = seed
            .decapsulate(&tampered)
            .expect("implicit rejection yields a secret");
        assert_ne!(
            shared.expose(),
            encapsulated.shared_secret.expose(),
            "byte {at}"
        );
    }
}

#[test]
fn a_low_order_x25519_share_is_accepted_as_the_draft_permits() {
    let (seed, public) = key_pair();
    let encapsulated = public
        .encapsulate(&mut Counting(1))
        .expect("the source works");
    let mut low_order = encapsulated.ciphertext.clone();
    low_order[1088..].fill(0);

    let shared = seed
        .decapsulate(&low_order)
        .expect("the default key accepts a non-contributory share");

    assert_ne!(shared.expose(), encapsulated.shared_secret.expose());
}

#[test]
fn secrets_are_not_printed() {
    let (seed, public) = key_pair();
    let encapsulated = public
        .encapsulate(&mut Counting(1))
        .expect("the source works");

    assert_eq!(format!("{seed:?}"), "KemSeed(redacted)");
    assert_eq!(
        format!("{:?}", encapsulated.shared_secret),
        "KemSharedSecret(redacted)"
    );
}
