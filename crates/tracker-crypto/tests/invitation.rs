//! Sealing and opening invitations (docs/sync-encryption.md, "Invitation"):
//! known-answer vectors, every bound field, and the plaintext rules.
//! `tests/vectors/invitation.json` says how its values were checked.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use serde_json::Value;
use tracker_crypto::{
    DeviceSigningKey, EntropyError, EpochKeys, InvalidSignature, InvitationContent,
    InvitationError, InvitationHeader, KemAlgorithm, KemPublicKey, KemSeed, KeyEpoch, ProjectKey,
    ProjectOpIdKey, SealedInvitation, SecureRandom, verify_signature,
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

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors/invitation.json"))
        .expect("the vectors should be JSON")
}

const X_WING: KemAlgorithm = KemAlgorithm::XWing;

fn recipient() -> (KemSeed, KemPublicKey) {
    let seed = KemSeed::from_bytes(X_WING, &[0x11; 32]).expect("32 bytes");
    let public = seed.public_key();
    (seed, public)
}

fn header() -> InvitationHeader {
    InvitationHeader {
        sender_account: [1; 32],
        recipient_account: [2; 32],
        project_stream: [3; 32],
        invite_id: [4; 32],
        alg: 0x01,
        device: [5; 16],
    }
}

/// Headers that differ from `header()` in exactly one field other than `alg`.
fn moved() -> Vec<(&'static str, InvitationHeader)> {
    vec![
        (
            "sender",
            InvitationHeader {
                sender_account: [9; 32],
                ..header()
            },
        ),
        (
            "recipient",
            InvitationHeader {
                recipient_account: [9; 32],
                ..header()
            },
        ),
        (
            "stream",
            InvitationHeader {
                project_stream: [9; 32],
                ..header()
            },
        ),
        (
            "invite ID",
            InvitationHeader {
                invite_id: [9; 32],
                ..header()
            },
        ),
        (
            "device",
            InvitationHeader {
                device: [9; 16],
                ..header()
            },
        ),
    ]
}

fn keys(count: u8) -> EpochKeys {
    EpochKeys::new(
        (1..=count)
            .map(|n| ProjectKey::from_bytes([n; 32]))
            .collect(),
    )
    .expect("at least one key")
}

fn content(epochs: u8) -> InvitationContent {
    InvitationContent {
        project_id: [6; 16],
        op_id_key: ProjectOpIdKey::from_bytes([7; 32]),
        keys: keys(epochs),
        project_name: "Garden".to_owned(),
        owner_name: "Ray".to_owned(),
    }
}

fn epoch(n: u32) -> KeyEpoch {
    KeyEpoch::new(n).expect("a positive epoch")
}

fn sealed() -> SealedInvitation {
    let (_, public) = recipient();
    content(2)
        .seal(&header(), &public, &mut Counting(0))
        .expect("seal")
}

/// The same bytes under another header, kem_ct or ciphertext.
fn rebuilt(
    header: InvitationHeader,
    kem_ct: Vec<u8>,
    ciphertext: Vec<u8>,
) -> Result<SealedInvitation, InvitationError> {
    SealedInvitation::new(header, kem_ct, ciphertext)
}

fn plaintext(version: u8, epochs: &[u32], project_name: &[u8], owner_name: &[u8]) -> Vec<u8> {
    let mut bytes = vec![version];
    bytes.extend_from_slice(&[6; 16]);
    bytes.extend_from_slice(&[7; 32]);
    bytes.extend_from_slice(&u16::try_from(epochs.len()).expect("few").to_be_bytes());
    for &epoch in epochs {
        bytes.extend_from_slice(&epoch.to_be_bytes());
        bytes.extend_from_slice(&[0x20; 32]);
    }
    for name in [project_name, owner_name] {
        bytes.extend_from_slice(&u16::try_from(name.len()).expect("short").to_be_bytes());
        bytes.extend_from_slice(name);
    }
    bytes
}

fn expect_content(opened: &InvitationContent, epochs: u8) {
    assert_eq!(opened.project_id, [6; 16]);
    assert_eq!(opened.op_id_key.expose(), &[7; 32]);
    assert_eq!(opened.keys.latest(), epoch(u32::from(epochs)));
    let mut count = 0;
    for (at, (epoch, key)) in opened.keys.iter().enumerate() {
        let n = u8::try_from(at + 1).expect("few");
        assert_eq!(epoch.get(), u32::from(n));
        assert_eq!(key.expose(), &[n; 32]);
        count += 1;
    }
    assert_eq!(count, epochs);
    assert_eq!(opened.project_name, "Garden");
    assert_eq!(opened.owner_name, "Ray");
}

#[test]
fn an_invitation_opens_with_the_recipients_seed() {
    let (seed, _) = recipient();
    let sealed = sealed();
    assert_eq!(sealed.kem_ct().len(), 1120);
    assert_eq!(sealed.alg(), X_WING);
    assert_eq!(sealed.header(), &header());

    let opened = sealed.open(&seed, epoch(2)).expect("open");

    expect_content(&opened, 2);
}

#[test]
fn an_invitation_can_be_shown_before_its_roster_is_read() {
    let (seed, _) = recipient();
    let sealed = sealed();

    let shown = sealed.open_unchecked_epochs(&seed).expect("open");

    expect_content(&shown, 2);
    assert_eq!(
        sealed.open(&seed, epoch(1)).err(),
        Some(InvitationError::RosterEpoch),
        "accepting still checks the roster epoch"
    );
    let other = KemSeed::from_bytes(X_WING, &[0x12; 32]).expect("32 bytes");
    assert_eq!(
        sealed.open_unchecked_epochs(&other).err(),
        Some(InvitationError::Open)
    );
}

#[test]
fn the_plaintext_has_the_specified_layout() {
    let encoded = content(2).encode().expect("valid names");
    let mut expected = vec![0x01];
    expected.extend_from_slice(&[6; 16]);
    expected.extend_from_slice(&[7; 32]);
    expected.extend_from_slice(&[0, 2]);
    expected.extend_from_slice(&[0, 0, 0, 1]);
    expected.extend_from_slice(&[1; 32]);
    expected.extend_from_slice(&[0, 0, 0, 2]);
    expected.extend_from_slice(&[2; 32]);
    expected.extend_from_slice(&[0, 6]);
    expected.extend_from_slice(b"Garden");
    expected.extend_from_slice(&[0, 3]);
    expected.extend_from_slice(b"Ray");

    assert_eq!(encoded.as_slice(), expected);
    expect_content(&InvitationContent::decode(&expected).expect("decode"), 2);
}

#[test]
fn the_header_frames_have_the_specified_layout() {
    let header_bytes = [
        &[1; 32][..],
        &[2; 32],
        &[3; 32],
        &[4; 32],
        &[0x01],
        &[5; 16],
    ]
    .concat();
    assert_eq!(InvitationHeader::LEN, 145);
    assert_eq!(header().to_bytes().as_slice(), header_bytes);
    assert_eq!(
        header().key_info(),
        [b"tracker/v1/invite-aead".as_slice(), &header_bytes].concat()
    );
    assert_eq!(
        header().aad(&[0xaa; 3]),
        [
            b"tracker/v1/invite-aad".as_slice(),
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
    let header = InvitationHeader {
        sender_account: array(&proto["sender_account"]),
        recipient_account: array(&proto["recipient_account"]),
        project_stream: array(&proto["project_stream"]),
        invite_id: array(&proto["invite_id"]),
        alg: u8::try_from(proto["alg"].as_u64().expect("alg")).expect("a byte"),
        device: array(&proto["device"]),
    };
    let kem_ct = unhex(&proto["kem_ct"]);
    let ciphertext = unhex(&proto["ciphertext"]);

    assert_eq!(header.key_info(), unhex(&proto["invitation_key_info"]));
    assert_eq!(header.aad(&kem_ct), unhex(&proto["invitation_aad"]));
    let sealed = rebuilt(header, kem_ct, ciphertext).expect("valid lengths");
    assert_eq!(
        sealed.signature_frame(),
        unhex(&proto["invitation_signature"])
    );
}

#[test]
fn the_invitation_matches_the_known_answer_vectors() {
    let vectors = vectors();
    let vectors = vectors["vectors"].as_array().expect("a list of vectors");
    assert!(!vectors.is_empty());
    for vector in vectors {
        let seed = KemSeed::from_bytes(X_WING, &unhex(&vector["kem_seed"])).expect("a seed");
        let public = seed.public_key();
        assert_eq!(public.as_bytes(), unhex(&vector["kem_public"]));
        let header = InvitationHeader {
            sender_account: array(&vector["sender_account"]),
            recipient_account: array(&vector["recipient_account"]),
            project_stream: array(&vector["project_stream"]),
            invite_id: array(&vector["invite_id"]),
            alg: u8::try_from(vector["alg"].as_u64().expect("alg")).expect("a byte"),
            device: array(&vector["device"]),
        };
        assert_eq!(header.to_bytes().as_slice(), unhex(&vector["header"]));
        let content_keys = vector["content_keys"].as_array().expect("keys");
        let content = InvitationContent {
            project_id: array(&vector["project_id"]),
            op_id_key: ProjectOpIdKey::from_bytes(array(&vector["project_op_id_key"])),
            keys: EpochKeys::new(
                content_keys
                    .iter()
                    .map(|key| ProjectKey::from_bytes(array(key)))
                    .collect(),
            )
            .expect("keys"),
            project_name: vector["project_name"].as_str().expect("name").to_owned(),
            owner_name: vector["owner_name"].as_str().expect("name").to_owned(),
        };
        assert_eq!(
            content.encode().expect("valid").as_slice(),
            unhex(&vector["plaintext"])
        );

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

        let roster_epoch = epoch(u32::try_from(content_keys.len()).expect("few"));
        let opened = sealed.open(&seed, roster_epoch).expect("open");
        assert_eq!(
            opened.encode().expect("valid").as_slice(),
            unhex(&vector["plaintext"])
        );
    }
}

#[test]
fn sealing_needs_the_header_alg_of_the_public_key_and_working_randomness() {
    let (_, public) = recipient();
    let other_alg = InvitationHeader {
        alg: 0x02,
        ..header()
    };

    assert_eq!(
        content(1).seal(&other_alg, &public, &mut Counting(0)).err(),
        Some(InvitationError::WrongAlgorithm)
    );
    // 64 bytes for the encapsulation, but none for the nonce.
    assert_eq!(
        content(1)
            .seal(&header(), &public, &mut Fixed(vec![1; 64]))
            .err(),
        Some(InvitationError::Entropy(EntropyError))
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
            moved.open(&seed, epoch(2)).err(),
            Some(InvitationError::Open),
            "{case}"
        );
    }

    // No other algorithm exists yet, so an altered `alg` is refused before
    // anything is decapsulated.
    for alg in [0x00, 0x02, 0xff] {
        assert_eq!(
            rebuilt(
                InvitationHeader { alg, ..header() },
                sealed.kem_ct().to_vec(),
                sealed.ciphertext().to_vec(),
            )
            .err(),
            Some(InvitationError::UnknownAlgorithm(alg))
        );
    }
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
            altered.open(&seed, epoch(2)).err(),
            Some(InvitationError::Open),
            "{case}"
        );
    }
}

#[test]
fn another_recipients_seed_does_not_open() {
    let other = KemSeed::from_bytes(X_WING, &[0x12; 32]).expect("32 bytes");

    assert_eq!(
        sealed().open(&other, epoch(2)).err(),
        Some(InvitationError::Open)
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
            Some(InvitationError::KemCiphertextLength),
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
            Some(InvitationError::CiphertextLength),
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
            truncated.open(&seed, epoch(2)).err(),
            Some(InvitationError::Open),
            "length {length}"
        );
    }
}

#[test]
fn the_epochs_must_be_exactly_those_up_to_the_roster_epoch() {
    let (seed, public) = recipient();
    let sealed = sealed();
    for roster_epoch in [1, 3] {
        assert_eq!(
            sealed.open(&seed, epoch(roster_epoch)).err(),
            Some(InvitationError::RosterEpoch),
            "roster epoch {roster_epoch}"
        );
    }

    let three = content(3)
        .seal(&header(), &public, &mut Counting(0))
        .expect("seal");
    assert_eq!(
        three.open(&seed, epoch(2)).err(),
        Some(InvitationError::RosterEpoch)
    );
}

#[test]
fn a_malformed_plaintext_is_refused() {
    let valid = plaintext(1, &[1, 2], b"Garden", b"Ray");
    assert!(InvitationContent::decode(&valid).is_ok());

    let long_project = "p".repeat(201);
    let long_owner = "o".repeat(51);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("version 00", plaintext(0, &[1], b"Garden", b"Ray")),
        ("version 02", plaintext(2, &[1], b"Garden", b"Ray")),
        ("zero epochs", plaintext(1, &[], b"Garden", b"Ray")),
        ("starts at 0", plaintext(1, &[0, 1], b"Garden", b"Ray")),
        ("starts at 2", plaintext(1, &[2, 3], b"Garden", b"Ray")),
        ("a gap", plaintext(1, &[1, 3], b"Garden", b"Ray")),
        ("a repeat", plaintext(1, &[1, 1], b"Garden", b"Ray")),
        ("wrong order", plaintext(1, &[2, 1], b"Garden", b"Ray")),
        (
            "project name too long",
            plaintext(1, &[1], long_project.as_bytes(), b"Ray"),
        ),
        (
            "owner name too long",
            plaintext(1, &[1], b"Garden", long_owner.as_bytes()),
        ),
        (
            "control character in project name",
            plaintext(1, &[1], b"Gar\nden", b"Ray"),
        ),
        (
            "control character in owner name",
            plaintext(1, &[1], b"Garden", "R\u{7f}ay".as_bytes()),
        ),
        (
            "C1 control character",
            plaintext(1, &[1], "Gar\u{85}den".as_bytes(), b"Ray"),
        ),
        ("invalid UTF-8", plaintext(1, &[1], b"Gar\xffden", b"Ray")),
        (
            "an encoded surrogate",
            plaintext(1, &[1], b"\xed\xa0\x80", b"Ray"),
        ),
        ("trailing byte", [valid.as_slice(), &[0]].concat()),
        ("truncated", valid[..valid.len() - 1].to_vec()),
        ("only the version", vec![1]),
        ("empty", vec![]),
    ];
    for (case, bytes) in cases {
        assert_eq!(
            InvitationContent::decode(&bytes).err(),
            Some(InvitationError::Malformed),
            "{case}"
        );
    }
}

#[test]
fn a_malformed_plaintext_is_refused_after_opening() {
    // Sealed by hand with the specified derivation, as a faulty or hostile
    // sender could: authentic, but with a gap in its epochs.
    let (seed, public) = recipient();
    let good = seal_by_hand(&public, &plaintext(1, &[1, 2], b"Garden", b"Ray"));
    assert!(good.open(&seed, epoch(2)).is_ok());

    for bad in [
        plaintext(1, &[1, 3], b"Garden", b"Ray"),
        plaintext(1, &[], b"Garden", b"Ray"),
        plaintext(1, &[1, 2], b"Gar\x1bden", b"Ray"),
        [plaintext(1, &[1, 2], b"Garden", b"Ray").as_slice(), &[0]].concat(),
    ] {
        assert_eq!(
            seal_by_hand(&public, &bad).open(&seed, epoch(2)).err(),
            Some(InvitationError::Malformed)
        );
    }
}

/// The specification's formula, written out with the underlying crates.
fn seal_by_hand(public: &KemPublicKey, plaintext: &[u8]) -> SealedInvitation {
    use chacha20poly1305::{
        KeyInit, XChaCha20Poly1305, XNonce,
        aead::{Aead, Payload},
    };

    let encapsulated = public.encapsulate(&mut Counting(0)).expect("encapsulate");
    let header_bytes = header().to_bytes();
    let hkdf = hkdf::Hkdf::<sha2::Sha256>::new(
        Some(b"tracker/v1/invite"),
        encapsulated.shared_secret.expose(),
    );
    let mut key = [0; 32];
    hkdf.expand(
        &[b"tracker/v1/invite-aead".as_slice(), &header_bytes].concat(),
        &mut key,
    )
    .expect("32 bytes");
    let aad = [
        b"tracker/v1/invite-aad".as_slice(),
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
        header(),
        encapsulated.ciphertext,
        [nonce.as_slice(), &sealed].concat(),
    )
    .expect("lengths")
}

#[test]
fn name_limits_count_unicode_scalar_values_not_bytes() {
    let project = "é".repeat(200);
    let owner = "名".repeat(50);

    let opened =
        InvitationContent::decode(&plaintext(1, &[1], project.as_bytes(), owner.as_bytes()))
            .expect("at the limits");

    assert_eq!(opened.project_name, project);
    assert_eq!(opened.owner_name, owner);
}

#[test]
fn a_plaintext_that_breaks_the_rules_is_never_sealed() {
    let (_, public) = recipient();
    for (project_name, owner_name) in [
        ("p".repeat(201), "Ray".to_owned()),
        ("Garden".to_owned(), "o".repeat(51)),
        ("Gar\tden".to_owned(), "Ray".to_owned()),
        ("Garden".to_owned(), "R\u{0}ay".to_owned()),
    ] {
        let content = InvitationContent {
            project_name,
            owner_name,
            ..content(1)
        };
        assert_eq!(content.encode().err(), Some(InvitationError::Malformed));
        assert_eq!(
            content.seal(&header(), &public, &mut Counting(0)).err(),
            Some(InvitationError::Malformed)
        );
    }
}

#[test]
fn the_signature_covers_exactly_the_frame() {
    let device = DeviceSigningKey::from_seed([8; 32]);
    let sealed = sealed();
    let signature = sealed.sign(&device);

    let label = b"tracker/v1/invite-sig";
    let mut expected = label.to_vec();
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
    for (case, other) in moved() {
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
    // The invitee checks the signature (step 4) before it decapsulates
    // (step 5): a received invitation needs no secret to verify.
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
fn epoch_keys_hold_epochs_from_one() {
    assert!(EpochKeys::new(Vec::new()).is_none());
    let keys = keys(3);

    assert_eq!(keys.latest(), epoch(3));
    assert_eq!(keys.get(epoch(2)).map(ProjectKey::expose), Some(&[2; 32]));
    assert!(keys.get(epoch(4)).is_none());
}

#[test]
fn secrets_and_names_are_not_printed() {
    let printed = format!("{:?} {:?}", content(2), keys(2));

    for secret in ["Garden", "Ray", "7, 7", "2, 2"] {
        assert!(!printed.contains(secret), "{printed}");
    }
    assert_eq!(format!("{:?}", keys(2)), "EpochKeys { latest: 2, .. }");
}
