//! Known-answer tests for the signed and authenticated byte frames. The vectors
//! were generated from docs/sync-encryption.md and docs/sync-wire-protocol.md,
//! not by this crate.

#![allow(clippy::expect_used)]

use serde_json::Value;
use tracker_proto::{
    Action, AuthProof, Challenge, Ciphertext, DeviceId, DeviceKey, Envelope, EnvelopeHeader,
    EnvelopeSignature, Origin, StreamId, SyncAccountId, UnsupportedVersion, WireOpId,
    device_certificate_frame,
};

fn vectors() -> Value {
    serde_json::from_str(include_str!("../vectors/frames.json")).expect("vectors should be JSON")
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("vector should be hex"))
        .collect()
}

fn input<const N: usize>(name: &str) -> [u8; N] {
    unhex(vectors()["inputs"][name].as_str().expect("input"))
        .try_into()
        .expect("input should have the specified length")
}

fn frame(name: &str) -> Vec<u8> {
    unhex(vectors()["frames"][name].as_str().expect("frame"))
}

fn header() -> EnvelopeHeader {
    EnvelopeHeader {
        account: SyncAccountId::from_bytes(input("sync_account_id")),
        stream: StreamId::from_bytes(input("stream")),
        op_id: WireOpId::from_bytes(input("op_id")),
        key_epoch: 0x0102_0304,
        device: DeviceId::from_bytes(input("device_id")),
    }
}

fn ciphertext() -> Ciphertext {
    Ciphertext::try_from(input::<40>("ciphertext").to_vec()).expect("ciphertext should be valid")
}

fn envelope(v: u32) -> Envelope {
    let header = header();
    Envelope {
        v,
        stream: header.stream,
        op_id: header.op_id,
        key_epoch: header.key_epoch,
        device: header.device,
        ciphertext: ciphertext(),
        sig: EnvelopeSignature::from_bytes([6; 64]),
    }
}

#[test]
fn envelope_frames_match_the_vectors() {
    assert_eq!(header().aad(), frame("envelope_aad"));
    assert_eq!(
        header().signature_frame(&ciphertext()),
        frame("envelope_signature")
    );
}

#[test]
fn a_received_envelope_gives_the_header_that_was_signed() {
    let account = SyncAccountId::from_bytes(input("sync_account_id"));

    assert_eq!(envelope(1).header(account), Ok(header()));
}

#[test]
fn an_envelope_of_another_version_has_no_header() {
    let account = SyncAccountId::from_bytes(input("sync_account_id"));

    for v in [0, 2] {
        assert_eq!(envelope(v).header(account), Err(UnsupportedVersion(v)));
    }
}

#[test]
fn the_device_certificate_frame_matches_the_vector() {
    let frame_bytes = device_certificate_frame(
        SyncAccountId::from_bytes(input("sync_account_id")),
        DeviceId::from_bytes(input("device_id")),
        DeviceKey::from_bytes(input("device_key")),
    );

    assert_eq!(frame_bytes, frame("device_certificate"));
}

#[test]
fn the_auth_proof_frame_matches_the_vector_for_each_action() {
    let vectors = vectors();
    let origin: Origin = vectors["inputs"]["origin"]
        .as_str()
        .expect("origin")
        .parse()
        .expect("origin should be canonical");

    for (action, name) in [
        (Action::Create, "auth_proof_create"),
        (Action::Join, "auth_proof_join"),
        (Action::Session, "auth_proof_session"),
    ] {
        let proof = AuthProof {
            action,
            origin: &origin,
            account: SyncAccountId::from_bytes(input("sync_account_id")),
            device: DeviceId::from_bytes(input("device_id")),
            device_key: DeviceKey::from_bytes(input("device_key")),
            challenge: Challenge::from_bytes(input("challenge")),
        };
        assert_eq!(proof.frame(), frame(name), "{name}");
    }
}

#[test]
fn canonical_origins_are_accepted() {
    for text in [
        "https://relay.example",
        "https://relay.example:8443",
        "https://xn--bcher-kva.example",
        "https://192.0.2.1",
        "https://[2001:db8::1]:8443",
        "https://[::1]",
        "https://relay",
        "https://a-b.example:1",
        "https://relay.example:65535",
        "https://10.0.0.255:8443",
    ] {
        let origin: Origin = text.parse().unwrap_or_else(|_| panic!("{text}"));
        assert_eq!(origin.as_str(), text);
    }
}

#[test]
fn other_origins_are_rejected() {
    let long_host = format!("https://{}example", "a.".repeat(260));
    for text in [
        "",
        "relay.example",
        "http://relay.example",
        "HTTPS://relay.example",
        "https://Relay.example",
        "https://bücher.example",
        "https://relay.example:443",
        "https://relay.example/",
        "https://relay.example/path",
        "https://relay.example?q",
        "https://relay.example#f",
        "https://user@relay.example",
        "https://[2001:DB8::1]",
        " https://relay.example",
        "https://",
        "https://:8443",
        "https://relay.example:",
        "https://relay.example:0",
        "https://relay.example:08443",
        "https://relay.example:65536",
        "https://relay..example",
        "https://.relay.example",
        "https://relay.example.",
        "https://-relay.example",
        "https://relay-.example",
        "https://relay_1.example",
        "https://relay%41.example",
        "https://1",
        "https://1.2.3",
        "https://010.0.0.1",
        "https://256.0.0.1",
        "https://0x7f.0.0.1",
        "https://relay.123",
        "https://relay.0x1",
        "https://relay.1a",
        "https://[2001:db8:0:0:0:0:0:1]",
        "https://[::ffff:1.2.3.4]",
        "https://[::1",
        "https://[relay]",
        "https://relay.example\\x",
        &format!("https://{}.example", "a".repeat(64)),
        &long_host,
    ] {
        assert!(text.parse::<Origin>().is_err(), "{text:?}");
    }
}
