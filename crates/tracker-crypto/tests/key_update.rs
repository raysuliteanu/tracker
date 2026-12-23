//! Sealing and opening key updates (docs/sync-encryption.md, "Key updates"):
//! known-answer vectors, every bound field, and the plaintext rules.
//! `tests/vectors/key-update.json` says how its values were checked.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use serde_json::Value;
use sha2::{Digest, Sha256};
use tracker_crypto::{
    DeviceSigningKey, EntropyError, InvalidSignature, KemAlgorithm, KemPublicKey, KemSeed,
    KeyEpoch, KeyUpdateContent, KeyUpdateError, KeyUpdateHeader, ProjectKey, SealedKeyUpdate,
    SecureRandom, verify_signature,
};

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

fn unhex(value: &Value) -> Vec<u8> {
    let text = value.as_str().expect("a hex field");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

fn array<const N: usize>(value: &Value) -> [u8; N] {
    unhex(value).try_into().expect("a field of its length")
}

fn number(value: &Value) -> u64 {
    value.as_u64().expect("a number")
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors/key-update.json"))
        .expect("the vectors should be JSON")
}

const X_WING: KemAlgorithm = KemAlgorithm::XWing;
const PROJECT: [u8; 16] = [6; 16];

fn recipient() -> (KemSeed, KemPublicKey) {
    let seed = KemSeed::from_bytes(X_WING, &[0x11; 32]).expect("32 bytes");
    let public = seed.public_key();
    (seed, public)
}

fn other_recipient() -> (KemSeed, KemPublicKey) {
    let seed = KemSeed::from_bytes(X_WING, &[0x12; 32]).expect("32 bytes");
    let public = seed.public_key();
    (seed, public)
}

fn epoch(n: u32) -> KeyEpoch {
    KeyEpoch::new(n).expect("a positive epoch")
}

fn header() -> KeyUpdateHeader {
    KeyUpdateHeader {
        sender_account: [1; 32],
        recipient_account: [2; 32],
        project_stream: [3; 32],
        update_id: [4; 32],
        alg: 0x01,
        kem_key: recipient().1.hash(),
        device: [5; 16],
        epoch: epoch(3),
    }
}

/// Headers that differ from `header()` in exactly one field other than `alg`
/// and `kem_key`, which are checked before anything is decapsulated.
fn moved() -> Vec<(&'static str, KeyUpdateHeader)> {
    vec![
        (
            "sender",
            KeyUpdateHeader {
                sender_account: [9; 32],
                ..header()
            },
        ),
        (
            "recipient",
            KeyUpdateHeader {
                recipient_account: [9; 32],
                ..header()
            },
        ),
        (
            "stream",
            KeyUpdateHeader {
                project_stream: [9; 32],
                ..header()
            },
        ),
        (
            "update ID",
            KeyUpdateHeader {
                update_id: [9; 32],
                ..header()
            },
        ),
        (
            "device",
            KeyUpdateHeader {
                device: [9; 16],
                ..header()
            },
        ),
        (
            "epoch",
            KeyUpdateHeader {
                epoch: epoch(4),
                ..header()
            },
        ),
    ]
}

fn content() -> KeyUpdateContent {
    KeyUpdateContent {
        project_id: PROJECT,
        epoch: epoch(3),
        content_key: ProjectKey::from_bytes([7; 32]),
    }
}

fn sealed() -> SealedKeyUpdate {
    let (_, public) = recipient();
    content()
        .seal(&header(), &public, &mut Counting(0))
        .expect("seal")
}

fn rebuilt(
    header: KeyUpdateHeader,
    kem_ct: Vec<u8>,
    ciphertext: Vec<u8>,
) -> Result<SealedKeyUpdate, KeyUpdateError> {
    SealedKeyUpdate::new(header, kem_ct, ciphertext)
}

fn plaintext(version: u8, project_id: [u8; 16], epoch: u32) -> Vec<u8> {
    let mut bytes = vec![version];
    bytes.extend_from_slice(&project_id);
    bytes.extend_from_slice(&epoch.to_be_bytes());
    bytes.extend_from_slice(&[7; 32]);
    bytes
}

fn expect_content(opened: &KeyUpdateContent) {
    assert_eq!(opened.project_id, PROJECT);
    assert_eq!(opened.epoch, epoch(3));
    assert_eq!(opened.content_key.expose(), &[7; 32]);
}

#[test]
fn a_key_update_opens_with_the_recipients_seed() {
    let (seed, _) = recipient();
    let sealed = sealed();
    assert_eq!(sealed.kem_ct().len(), 1120);
    assert_eq!(sealed.alg(), X_WING);
    assert_eq!(sealed.header(), &header());

    let opened = sealed.open(&seed, &PROJECT).expect("open");

    expect_content(&opened);
}

#[test]
fn kem_key_is_the_sha256_of_the_public_key() {
    let (_, public) = recipient();

    let expected: [u8; 32] = Sha256::digest(public.as_bytes()).into();

    assert_eq!(public.hash(), expected);
}

#[test]
fn the_plaintext_has_the_specified_layout() {
    let encoded = content().encode();
    let expected = plaintext(1, PROJECT, 3);

    assert_eq!(encoded.as_slice(), expected);
    assert_eq!(expected.len(), 53);
    expect_content(&KeyUpdateContent::decode(&expected).expect("decode"));
}

#[test]
fn the_header_frames_have_the_specified_layout() {
    let header_bytes = [
        &[1; 32][..],
        &[2; 32],
        &[3; 32],
        &[4; 32],
        &[0x01],
        &header().kem_key,
        &[5; 16],
        &[0, 0, 0, 3],
    ]
    .concat();
    assert_eq!(KeyUpdateHeader::LEN, 181);
    assert_eq!(header().to_bytes().as_slice(), header_bytes);
    assert_eq!(
        header().key_info(),
        [b"tracker/v1/key-update-aead".as_slice(), &header_bytes].concat()
    );
    assert_eq!(
        header().aad(&[0xaa; 3]),
        [
            b"tracker/v1/key-update-aad".as_slice(),
            &header_bytes,
            &[0xaa; 3]
        ]
        .concat()
    );
}

/// `tracker-proto` encodes the same frames for the relay; both must give the
/// bytes of its vectors (`crates/tracker-proto/vectors/frames.json`).
#[test]
fn the_frames_equal_those_of_tracker_proto() {
    let vectors = vectors();
    let proto = &vectors["tracker_proto_frames"];
    let kem_public = unhex(&proto["kem_public"]);
    let kem_key: [u8; 32] = Sha256::digest(&kem_public).into();
    assert_eq!(kem_key, array::<32>(&proto["kem_key"]));
    let header = KeyUpdateHeader {
        sender_account: array(&proto["sender_account"]),
        recipient_account: array(&proto["recipient_account"]),
        project_stream: array(&proto["project_stream"]),
        update_id: array(&proto["update_id"]),
        alg: u8::try_from(number(&proto["alg"])).expect("a byte"),
        kem_key,
        device: array(&proto["device"]),
        epoch: epoch(u32::try_from(number(&proto["epoch"])).expect("an epoch")),
    };
    let kem_ct = unhex(&proto["kem_ct"]);
    let ciphertext = unhex(&proto["ciphertext"]);

    assert_eq!(header.key_info(), unhex(&proto["key_update_key_info"]));
    assert_eq!(header.aad(&kem_ct), unhex(&proto["key_update_aad"]));
    let sealed = rebuilt(header, kem_ct, ciphertext).expect("valid lengths");
    assert_eq!(
        sealed.signature_frame(),
        unhex(&proto["key_update_signature"])
    );
}

#[test]
fn the_key_update_matches_the_known_answer_vectors() {
    let vectors = vectors();
    let vectors = vectors["vectors"].as_array().expect("a list of vectors");
    assert!(!vectors.is_empty());
    for vector in vectors {
        let seed = KemSeed::from_bytes(X_WING, &unhex(&vector["kem_seed"])).expect("a seed");
        let public = seed.public_key();
        assert_eq!(public.as_bytes(), unhex(&vector["kem_public"]));
        assert_eq!(public.hash(), array::<32>(&vector["kem_key"]));
        let update_epoch = epoch(u32::try_from(number(&vector["epoch"])).expect("an epoch"));
        let header = KeyUpdateHeader {
            sender_account: array(&vector["sender_account"]),
            recipient_account: array(&vector["recipient_account"]),
            project_stream: array(&vector["project_stream"]),
            update_id: array(&vector["update_id"]),
            alg: u8::try_from(number(&vector["alg"])).expect("a byte"),
            kem_key: array(&vector["kem_key"]),
            device: array(&vector["device"]),
            epoch: update_epoch,
        };
        assert_eq!(header.to_bytes().as_slice(), unhex(&vector["header"]));
        let project_id = array(&vector["project_id"]);
        let content = KeyUpdateContent {
            project_id,
            epoch: update_epoch,
            content_key: ProjectKey::from_bytes(array(&vector["content_key"])),
        };
        assert_eq!(content.encode().as_slice(), unhex(&vector["plaintext"]));

        // The 64 bytes of encapsulation randomness are drawn before the nonce.
        let randomness = [unhex(&vector["eseed"]), unhex(&vector["nonce"])].concat();
        let sealed = content
            .seal(&header, &public, &mut Fixed(randomness))
            .expect("seal");
        assert_eq!(sealed.kem_ct(), unhex(&vector["kem_ct"]));
        assert_eq!(sealed.ciphertext(), unhex(&vector["ciphertext"]));
        assert_eq!(sealed.signature_frame(), unhex(&vector["signature_frame"]));

        let device = DeviceSigningKey::from_seed(array(&vector["device_seed"]));
        let signature = sealed.sign(&device);
        assert_eq!(signature.as_slice(), unhex(&vector["sig"]));
        assert_eq!(
            sealed.verify_signature(&device.public(), &signature),
            Ok(())
        );

        let opened = sealed.open(&seed, &project_id).expect("open");
        assert_eq!(opened.encode().as_slice(), unhex(&vector["plaintext"]));
    }
}

#[test]
fn sealing_needs_a_header_that_names_the_key_and_epoch_and_working_randomness() {
    let (_, public) = recipient();
    let (_, other_public) = other_recipient();
    let cases = [
        (
            KeyUpdateHeader {
                alg: 0x02,
                ..header()
            },
            KeyUpdateError::WrongAlgorithm,
        ),
        (
            KeyUpdateHeader {
                kem_key: other_public.hash(),
                ..header()
            },
            KeyUpdateError::WrongKemKey,
        ),
        (
            KeyUpdateHeader {
                epoch: epoch(4),
                ..header()
            },
            KeyUpdateError::WrongEpoch,
        ),
    ];
    for (header, error) in cases {
        assert_eq!(
            content().seal(&header, &public, &mut Counting(0)).err(),
            Some(error)
        );
    }
    // 64 bytes for the encapsulation, but none for the nonce.
    assert_eq!(
        content()
            .seal(&header(), &public, &mut Fixed(vec![1; 64]))
            .err(),
        Some(KeyUpdateError::Entropy(EntropyError))
    );
}

#[test]
fn each_header_field_is_bound() {
    let (seed, _) = recipient();
    let sealed = sealed();
    for (case, other) in moved() {
        let moved = rebuilt(
            other,
            sealed.kem_ct().to_vec(),
            sealed.ciphertext().to_vec(),
        )
        .expect("valid lengths");
        assert_eq!(
            moved.open(&seed, &PROJECT).err(),
            Some(KeyUpdateError::Open),
            "{case}"
        );
    }

    // No other algorithm exists yet, so an altered `alg` is refused before
    // anything is decapsulated.
    for alg in [0x00, 0x02, 0xff] {
        assert_eq!(
            rebuilt(
                KeyUpdateHeader { alg, ..header() },
                sealed.kem_ct().to_vec(),
                sealed.ciphertext().to_vec(),
            )
            .err(),
            Some(KeyUpdateError::UnknownAlgorithm(alg))
        );
    }
}

#[test]
fn a_kem_key_that_is_not_the_recipients_is_refused_before_decapsulating() {
    let (seed, _) = recipient();
    let sealed = sealed();
    let mut kem_key = header().kem_key;
    kem_key[31] ^= 1;
    let moved = rebuilt(
        KeyUpdateHeader {
            kem_key,
            ..header()
        },
        sealed.kem_ct().to_vec(),
        sealed.ciphertext().to_vec(),
    )
    .expect("valid lengths");

    assert_eq!(
        moved.open(&seed, &PROJECT).err(),
        Some(KeyUpdateError::WrongKemKey)
    );
}

#[test]
fn kem_key_is_bound_to_the_ciphertext() {
    // Sealed under another kem_key, then relabelled with the recipient's.
    let (seed, public) = recipient();
    let (_, other_public) = other_recipient();
    let sealed_header = KeyUpdateHeader {
        kem_key: other_public.hash(),
        ..header()
    };
    let by_hand = seal_by_hand(&sealed_header, &public, &plaintext(1, PROJECT, 3));
    let relabelled = rebuilt(
        header(),
        by_hand.kem_ct().to_vec(),
        by_hand.ciphertext().to_vec(),
    )
    .expect("valid lengths");

    assert_eq!(
        relabelled.open(&seed, &PROJECT).err(),
        Some(KeyUpdateError::Open)
    );
}

#[test]
fn an_altered_kem_ciphertext_nonce_ciphertext_or_tag_does_not_open() {
    let (seed, _) = recipient();
    let sealed = sealed();
    let last = sealed.ciphertext().len() - 1;
    let cases: [(&str, bool, usize); 6] = [
        ("kem_ct, ML-KEM part", true, 0),
        ("kem_ct, X25519 part", true, 1119),
        ("nonce", false, 0),
        ("nonce end", false, 23),
        ("ciphertext", false, 24),
        ("tag", false, last),
    ];
    for (case, in_kem_ct, at) in cases {
        let mut kem_ct = sealed.kem_ct().to_vec();
        let mut ciphertext = sealed.ciphertext().to_vec();
        if in_kem_ct {
            kem_ct[at] ^= 1;
        } else {
            ciphertext[at] ^= 1;
        }
        let altered = rebuilt(header(), kem_ct, ciphertext).expect("lengths");
        assert_eq!(
            altered.open(&seed, &PROJECT).err(),
            Some(KeyUpdateError::Open),
            "{case}"
        );
    }
}

#[test]
fn another_recipients_seed_does_not_open() {
    let (other, other_public) = other_recipient();
    let sealed = sealed();

    assert_eq!(
        sealed.open(&other, &PROJECT).err(),
        Some(KeyUpdateError::WrongKemKey)
    );

    // Even when the header is relabelled with the other key's hash.
    let relabelled = rebuilt(
        KeyUpdateHeader {
            kem_key: other_public.hash(),
            ..header()
        },
        sealed.kem_ct().to_vec(),
        sealed.ciphertext().to_vec(),
    )
    .expect("lengths");
    assert_eq!(
        relabelled.open(&other, &PROJECT).err(),
        Some(KeyUpdateError::Open)
    );
}

#[test]
fn wrong_lengths_are_refused_before_decapsulating() {
    let sealed = sealed();
    for length in [0, 1119, 1121] {
        let mut kem_ct = sealed.kem_ct().to_vec();
        kem_ct.resize(length, 0);
        assert_eq!(
            rebuilt(header(), kem_ct, sealed.ciphertext().to_vec()).err(),
            Some(KeyUpdateError::KemCiphertextLength),
            "length {length}"
        );
    }
    // A nonce and a tag are at least 40 bytes.
    for length in [0, 24, 39] {
        assert_eq!(
            rebuilt(
                header(),
                sealed.kem_ct().to_vec(),
                sealed.ciphertext()[..length].to_vec()
            )
            .err(),
            Some(KeyUpdateError::CiphertextLength),
            "length {length}"
        );
    }
}

#[test]
fn a_truncated_ciphertext_does_not_open() {
    let (seed, _) = recipient();
    let sealed = sealed();
    let ciphertext = sealed.ciphertext();
    for length in [40, ciphertext.len() - 1] {
        let truncated = rebuilt(
            header(),
            sealed.kem_ct().to_vec(),
            ciphertext[..length].to_vec(),
        )
        .expect("long enough");
        assert_eq!(
            truncated.open(&seed, &PROJECT).err(),
            Some(KeyUpdateError::Open),
            "length {length}"
        );
    }
}

#[test]
fn the_project_must_be_that_of_the_keyring_record() {
    let (seed, _) = recipient();

    assert_eq!(
        sealed().open(&seed, &[8; 16]).err(),
        Some(KeyUpdateError::WrongProject)
    );
}

#[test]
fn a_malformed_plaintext_is_refused() {
    let valid = plaintext(1, PROJECT, 3);
    assert!(KeyUpdateContent::decode(&valid).is_ok());

    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("version 00", plaintext(0, PROJECT, 3)),
        ("version 02", plaintext(2, PROJECT, 3)),
        ("epoch 0", plaintext(1, PROJECT, 0)),
        ("trailing byte", [valid.as_slice(), &[0]].concat()),
        ("truncated", valid[..valid.len() - 1].to_vec()),
        ("only the version", vec![1]),
        ("empty", vec![]),
    ];
    for (case, bytes) in cases {
        assert_eq!(
            KeyUpdateContent::decode(&bytes).err(),
            Some(KeyUpdateError::Malformed),
            "{case}"
        );
    }
}

#[test]
fn a_plaintext_that_breaks_the_rules_is_refused_after_opening() {
    // Sealed by hand with the specified derivation, as a faulty or hostile
    // sender could: authentic, but not what the header says.
    let (seed, public) = recipient();
    let good = seal_by_hand(&header(), &public, &plaintext(1, PROJECT, 3));
    expect_content(&good.open(&seed, &PROJECT).expect("open"));

    let cases = [
        (plaintext(2, PROJECT, 3), KeyUpdateError::Malformed),
        (plaintext(1, PROJECT, 0), KeyUpdateError::Malformed),
        (
            [plaintext(1, PROJECT, 3).as_slice(), &[0]].concat(),
            KeyUpdateError::Malformed,
        ),
        (
            plaintext(1, PROJECT, 3)[..52].to_vec(),
            KeyUpdateError::Malformed,
        ),
        // An invitation's plaintext is another type.
        (
            [
                &[1][..],
                &PROJECT,
                &[7; 32],
                &[0, 1],
                &[0, 0, 0, 1],
                &[7; 32],
            ]
            .concat(),
            KeyUpdateError::Malformed,
        ),
        (plaintext(1, PROJECT, 2), KeyUpdateError::WrongEpoch),
        (plaintext(1, PROJECT, 4), KeyUpdateError::WrongEpoch),
        (plaintext(1, [8; 16], 3), KeyUpdateError::WrongProject),
    ];
    for (bad, error) in cases {
        assert_eq!(
            seal_by_hand(&header(), &public, &bad)
                .open(&seed, &PROJECT)
                .err(),
            Some(error)
        );
    }
}

/// The specification's formula, written out with the underlying crates.
fn seal_by_hand(
    header: &KeyUpdateHeader,
    public: &KemPublicKey,
    plaintext: &[u8],
) -> SealedKeyUpdate {
    use chacha20poly1305::{
        KeyInit, XChaCha20Poly1305, XNonce,
        aead::{Aead, Payload},
    };

    let encapsulated = public.encapsulate(&mut Counting(0)).expect("encapsulate");
    let header_bytes = header.to_bytes();
    let hkdf = hkdf::Hkdf::<Sha256>::new(
        Some(b"tracker/v1/key-update"),
        encapsulated.shared_secret.expose(),
    );
    let mut key = [0; 32];
    hkdf.expand(
        &[b"tracker/v1/key-update-aead".as_slice(), &header_bytes].concat(),
        &mut key,
    )
    .expect("32 bytes");
    let aad = [
        b"tracker/v1/key-update-aad".as_slice(),
        &header_bytes,
        &encapsulated.ciphertext,
    ]
    .concat();
    let nonce = [0x33; 24];
    let sealed = XChaCha20Poly1305::new(&key.into())
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .expect("seal");
    rebuilt(
        *header,
        encapsulated.ciphertext,
        [nonce.as_slice(), &sealed].concat(),
    )
    .expect("lengths")
}

#[test]
fn the_signature_covers_exactly_the_frame() {
    let device = DeviceSigningKey::from_seed([8; 32]);
    let sealed = sealed();
    let signature = sealed.sign(&device);

    let mut expected = b"tracker/v1/key-update-sig".to_vec();
    expected.extend_from_slice(&header().to_bytes());
    expected.extend_from_slice(&1120u16.to_be_bytes());
    expected.extend_from_slice(sealed.kem_ct());
    expected.extend_from_slice(sealed.ciphertext());
    assert_eq!(sealed.signature_frame(), expected);
    assert_eq!(
        verify_signature(&device.public(), &expected, &signature),
        Ok(())
    );
    assert_eq!(
        sealed.verify_signature(&device.public(), &signature),
        Ok(())
    );

    // Any changed byte of the frame fails.
    for at in (0..expected.len()).step_by(7).chain([expected.len() - 1]) {
        let mut frame = expected.clone();
        frame[at] ^= 1;
        assert_eq!(
            verify_signature(&device.public(), &frame, &signature),
            Err(InvalidSignature),
            "frame byte {at}"
        );
    }

    // Through the API: each header field, kem_ct, the ciphertext, the device.
    let mut kem_key = header().kem_key;
    kem_key[0] ^= 1;
    let headers = moved().into_iter().chain([(
        "kem_key",
        KeyUpdateHeader {
            kem_key,
            ..header()
        },
    )]);
    for (case, other) in headers {
        let other = rebuilt(
            other,
            sealed.kem_ct().to_vec(),
            sealed.ciphertext().to_vec(),
        )
        .expect("lengths");
        assert_eq!(
            other.verify_signature(&device.public(), &signature),
            Err(InvalidSignature),
            "{case}"
        );
    }
    for at in [0, 1119] {
        let mut kem_ct = sealed.kem_ct().to_vec();
        kem_ct[at] ^= 1;
        let other = rebuilt(header(), kem_ct, sealed.ciphertext().to_vec()).expect("lengths");
        assert_eq!(
            other.verify_signature(&device.public(), &signature),
            Err(InvalidSignature),
            "kem_ct byte {at}"
        );
    }
    for at in [0, 24, sealed.ciphertext().len() - 1] {
        let mut ciphertext = sealed.ciphertext().to_vec();
        ciphertext[at] ^= 1;
        let other = rebuilt(header(), sealed.kem_ct().to_vec(), ciphertext).expect("lengths");
        assert_eq!(
            other.verify_signature(&device.public(), &signature),
            Err(InvalidSignature),
            "ciphertext byte {at}"
        );
    }
    let truncated = rebuilt(
        header(),
        sealed.kem_ct().to_vec(),
        sealed.ciphertext()[..sealed.ciphertext().len() - 1].to_vec(),
    )
    .expect("lengths");
    assert_eq!(
        truncated.verify_signature(&device.public(), &signature),
        Err(InvalidSignature)
    );
    let other_device = DeviceSigningKey::from_seed([9; 32]);
    assert_eq!(
        sealed.verify_signature(&other_device.public(), &signature),
        Err(InvalidSignature)
    );
}

#[test]
fn the_signature_is_checked_without_the_recipients_seed() {
    // The recipient checks the signature (step 3) before it decapsulates
    // (step 6): a received key update needs no secret to verify.
    let device = DeviceSigningKey::from_seed([8; 32]);
    let sealed = sealed();
    let signature = sealed.sign(&device);
    let received = rebuilt(
        *sealed.header(),
        sealed.kem_ct().to_vec(),
        sealed.ciphertext().to_vec(),
    )
    .expect("lengths");

    assert_eq!(
        received.verify_signature(&device.public(), &signature),
        Ok(())
    );
    assert_eq!(received, sealed);
}

#[test]
fn the_content_key_is_not_printed() {
    let printed = format!("{:?}", content());

    assert!(!printed.contains("7, 7"), "{printed}");
}
