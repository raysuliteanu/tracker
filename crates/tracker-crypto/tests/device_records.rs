//! Keyring record type 09, the person's name for a device
//! (docs/sync-encryption.md, "Device names"). `KeyringRecord` keeps decoding
//! it as unknown, as an earlier reader does; `DeviceNameRecord` reads it.

#![allow(clippy::expect_used)]

use tracker_crypto::{DeviceNameRecord, KeyringError, KeyringRecord};

fn decode(plaintext: &[u8]) -> Result<Option<DeviceNameRecord>, KeyringError> {
    let (&record_type, body) = plaintext.split_first().expect("a type byte");
    DeviceNameRecord::decode(record_type, body)
}

fn named(name: &[u8]) -> Vec<u8> {
    [
        &[0x09][..],
        &[0x51; 16],
        &[u8::try_from(name.len()).expect("short")],
        name,
    ]
    .concat()
}

#[test]
fn a_device_name_round_trips() {
    let record = DeviceNameRecord::new([0x51; 16], "kidoni".to_owned()).expect("valid");
    let encoded = record.encode();
    assert_eq!(encoded.as_slice(), named(b"kidoni"));

    let decoded = decode(&encoded).expect("decodes").expect("a device name");
    assert_eq!(decoded, record);
    assert_eq!(decoded.device_id(), [0x51; 16]);
    assert_eq!(decoded.name(), "kidoni");
}

#[test]
fn the_keyring_keeps_a_device_name_as_unknown() {
    let record = DeviceNameRecord::new([0x51; 16], "mini".to_owned()).expect("valid");
    let KeyringRecord::Unknown { record_type, body } =
        KeyringRecord::decode(&record.encode()).expect("decodes")
    else {
        panic!("the keyring keeps type 09 as unknown");
    };
    assert_eq!(
        DeviceNameRecord::decode(record_type, &body).expect("decodes"),
        Some(record)
    );
}

#[test]
fn other_types_are_not_device_names() {
    for record_type in [0x00, 0x01, 0x02, 0x08, 0x0a, 0xff] {
        assert_eq!(
            DeviceNameRecord::decode(record_type, &[1, 2, 3]),
            Ok(None),
            "type {record_type}"
        );
    }
}

#[test]
fn names_of_1_to_64_bytes_of_utf8_without_control_characters_are_valid() {
    for name in ["a", "Ray's MacBook", "ünïcödé", &"x".repeat(64), "日本"] {
        assert!(
            DeviceNameRecord::new([1; 16], name.to_owned()).is_some(),
            "{name:?}"
        );
        assert!(decode(&named(name.as_bytes())).is_ok(), "{name:?}");
    }
    for name in [
        "",
        &"x".repeat(65),
        "tab\there",
        "new\nline",
        "esc\u{1b}[31m",
        "del\u{7f}",
        "c1\u{85}",
    ] {
        assert!(
            DeviceNameRecord::new([1; 16], name.to_owned()).is_none(),
            "{name:?}"
        );
    }
}

#[test]
fn a_malformed_body_is_an_error() {
    let valid = named(b"kidoni");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![0x09]),
        ("no length", valid[..17].to_vec()),
        (
            "name too short for its length",
            valid[..valid.len() - 1].to_vec(),
        ),
        ("trailing byte", [valid.as_slice(), b"x"].concat()),
        ("empty name", named(b"")),
        ("name too long", named(&[b'x'; 65])),
        ("not UTF-8", named(&[0xff, 0xfe])),
        ("a control character", named(b"a\x07b")),
    ];
    for (case, plaintext) in cases {
        assert_eq!(
            decode(&plaintext).err(),
            Some(KeyringError::Malformed),
            "{case}"
        );
    }
}
