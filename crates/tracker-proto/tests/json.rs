#![allow(clippy::expect_used)]

use std::fmt::Debug;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tracker_proto::{
    Account, ChallengeRequest, ChallengeResponse, Ciphertext, CreateAccount, Device, DeviceList,
    Entry, Envelope, Error, ErrorCode, Info, JoinDevice, Proof, Pull, Push, PushResult, Sequence,
    Session, SessionRequest, SessionToken, Stream, StreamId, StreamList, from_json,
};

const B16: &str = "AwMDAwMDAwMDAwMDAwMDAw";
const B32: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE";
const B64: &str =
    "BgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBg";

fn envelope() -> Value {
    json!({
        "v": 1, "stream": B32, "op_id": B32, "key_epoch": 1, "device": B16,
        "ciphertext": "A".repeat(54), "sig": B64,
    })
}

fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, tracker_proto::JsonError> {
    from_json(value.to_string().as_bytes())
}

/// Checks the exact wire form, that it round-trips, and that no field is optional.
#[track_caller]
fn assert_object<T>(value: &Value)
where
    T: Debug + PartialEq + Serialize + DeserializeOwned,
{
    let decoded: T = decode(value).expect("value should decode");
    assert_eq!(&serde_json::to_value(&decoded).expect("encode"), value);

    let fields = value.as_object().expect("object");
    for name in fields.keys() {
        let mut partial = fields.clone();
        partial.remove(name);
        assert!(
            decode::<T>(&partial.into()).is_err(),
            "accepted without {name}"
        );
    }
    let positional = Value::Array(fields.values().cloned().collect());
    assert!(decode::<T>(&positional).is_err(), "accepted an array");
}

fn with_field(value: &Value, name: &str, field: Value) -> Value {
    let mut changed = value.clone();
    changed[name] = field;
    changed
}

fn requests() -> [Value; 5] {
    [
        json!({"action": "create", "account_id": B32, "device_id": B16, "device_key": B32}),
        json!({"challenge": B32, "proof": B64, "account_key": B32, "certificate": B64}),
        json!({"challenge": B32, "proof": B64, "certificate": B64}),
        json!({"challenge": B32, "proof": B64}),
        json!({"envelopes": [envelope()]}),
    ]
}

#[test]
fn requests_round_trip() {
    let [challenge, create, join, session, push] = requests();
    assert_object::<ChallengeRequest>(&challenge);
    assert_object::<ChallengeRequest>(&with_field(&challenge, "action", json!("join")));
    assert_object::<ChallengeRequest>(&with_field(&challenge, "action", json!("session")));
    assert_object::<CreateAccount>(&create);
    assert_object::<JoinDevice>(&join);
    assert_object::<SessionRequest>(&session);
    assert_object::<Push>(&push);
}

#[test]
fn responses_round_trip() {
    let device = json!({"device_id": B16, "device_key": B32, "certificate": B64});
    let stream = json!({"id": B32, "head": "7", "head_op": B32, "kind": "project"});
    let empty = json!({"id": B32, "head": "0", "head_op": null, "kind": "keyring"});
    let entry = json!({"seq": "7", "envelope": envelope()});

    assert_object::<ChallengeResponse>(&json!({"challenge": B32, "expires_in": 60}));
    assert_object::<Account>(&json!({"account_id": B32, "keyring_stream": B32}));
    assert_object::<Session>(&json!({"token": B32, "expires_in": 900}));
    assert_object::<Info>(&json!({
        "versions": [1], "invite_required": false, "max_ciphertext_bytes": 65536,
        "max_batch_envelopes": 256, "max_batch_bytes": 1048576,
    }));
    assert_object::<Device>(&device);
    assert_object::<DeviceList>(&json!({"devices": [device], "next_after": B16}));
    assert_object::<DeviceList>(&json!({"devices": [], "next_after": null}));
    assert_object::<Stream>(&stream);
    assert_object::<Stream>(&empty);
    assert_object::<StreamList>(&json!({"streams": [stream, empty], "next_after": B32}));
    assert_object::<StreamList>(&json!({"streams": [], "next_after": null}));
    assert_object::<Entry>(&entry);
    assert_object::<PushResult>(&json!({"entries": [entry]}));
    assert_object::<Pull>(&json!({"head": "7", "entries": [entry]}));
    assert_object::<Pull>(&json!({"head": "0", "entries": []}));
    assert_object::<Envelope>(&envelope());
}

#[test]
fn error_codes_round_trip() {
    for code in [
        "invalid_request",
        "unsupported_version",
        "invalid_proof",
        "invalid_token",
        "invalid_invite",
        "invalid_envelope",
        "quota_exceeded",
        "not_found",
        "identity_conflict",
        "head_changed",
        "invalid_cursor",
        "sequence_exhausted",
        "too_large",
        "rate_limited",
        "unavailable",
    ] {
        assert_object::<Error>(&json!({ "code": code }));
    }
}

#[test]
fn optional_fields_may_be_absent_but_not_null() {
    let error: Error = decode(&json!({"code": "invalid_envelope", "index": 3})).expect("error");
    assert_eq!(
        (error.code, error.index),
        (ErrorCode::InvalidEnvelope, Some(3))
    );
    assert!(decode::<Error>(&json!({"code": "not_found", "index": null})).is_err());

    let [_, create, _, _, push] = requests();
    let invited = with_field(&create, "invite_code", json!(B32));
    let decoded: CreateAccount = decode(&invited).expect("invite");
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), invited);
    assert!(decode::<CreateAccount>(&with_field(&create, "invite_code", Value::Null)).is_err());

    let keyring = with_field(&push, "if_head", json!("0"));
    let decoded: Push = decode(&keyring).expect("keyring push");
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), keyring);
    assert!(decode::<Push>(&with_field(&push, "if_head", Value::Null)).is_err());
}

#[test]
fn requests_and_envelopes_reject_unknown_fields() {
    let [challenge, create, join, session, push] =
        requests().map(|request| with_field(&request, "extra", json!(1)));
    assert!(decode::<ChallengeRequest>(&challenge).is_err());
    assert!(decode::<CreateAccount>(&create).is_err());
    assert!(decode::<JoinDevice>(&join).is_err());
    assert!(decode::<SessionRequest>(&session).is_err());
    assert!(decode::<Push>(&push).is_err());

    let extended = with_field(&envelope(), "extra", json!(1));
    assert!(
        decode::<Pull>(&json!({"head": "1", "entries": [{"seq": "1", "envelope": extended}]}))
            .is_err()
    );
}

#[test]
fn responses_ignore_unknown_fields() {
    let pull = json!({
        "head": "1", "new": {"a": [1]},
        "entries": [{"seq": "1", "envelope": envelope(), "new": true}],
    });
    assert_eq!(decode::<Pull>(&pull).expect("pull").entries.len(), 1);
    assert!(decode::<Error>(&json!({"code": "not_found", "detail": "x"})).is_ok());
}

#[test]
fn duplicate_keys_are_rejected_even_in_unknown_fields() {
    for text in [
        r#"{"code":"not_found","code":"not_found"}"#,
        r#"{"code":"not_found","new":1,"new":1}"#,
        r#"{"code":"not_found","new":[{"a":1,"a":2}]}"#,
    ] {
        assert!(from_json::<Error>(text.as_bytes()).is_err(), "{text}");
    }
}

#[test]
fn trailing_input_and_invalid_utf8_are_rejected() {
    assert!(from_json::<Error>(b"{\"code\":\"not_found\"} \n").is_ok());
    assert!(from_json::<Error>(b"{\"code\":\"not_found\"} {}").is_err());
    assert!(from_json::<Error>(b"{\"code\":\"not_found\",\"new\":\"\xff\"}").is_err());
}

#[test]
fn byte_strings_have_one_encoding() {
    assert_eq!(B32.parse(), Ok(StreamId::from_bytes([1; 32])));
    assert_eq!(StreamId::from_bytes([1; 32]).to_string(), B32);
    // The alphabet is the URL-safe one.
    assert!(
        StreamId::from_bytes([0xff; 32])
            .to_string()
            .starts_with("____")
    );

    let mut nonzero_pad_bits = B32.to_owned();
    nonzero_pad_bits.replace_range(42.., "F");
    for text in [
        &format!("{B32}="),
        &format!(" {B32}"),
        &nonzero_pad_bits,
        &"/".repeat(43),
        B16,
        B64,
        "",
    ] {
        assert!(text.parse::<StreamId>().is_err(), "{text:?}");
    }
}

#[test]
fn ciphertext_holds_at_least_a_nonce_and_a_tag() {
    assert!(Ciphertext::try_from(vec![0; 39]).is_err());
    assert!(Ciphertext::try_from(vec![0; 40]).is_ok());
    let short = with_field(&envelope(), "ciphertext", json!("A".repeat(52)));
    assert!(decode::<Envelope>(&short).is_err());
}

#[test]
fn sequences_are_canonical_decimal_strings() {
    for text in ["0", "1", "10", "9223372036854775807"] {
        let sequence: Sequence = text.parse().unwrap_or_else(|_| panic!("{text}"));
        assert_eq!(sequence.to_string(), text);
    }
    for text in [
        "",
        "00",
        "01",
        "+1",
        "-1",
        " 1",
        "1.0",
        "1e3",
        "9223372036854775808",
    ] {
        assert!(text.parse::<Sequence>().is_err(), "{text:?}");
    }
    assert!(decode::<Pull>(&json!({"head": 1, "entries": []})).is_err());
}

#[test]
fn sequences_stop_at_the_maximum() {
    assert_eq!(Sequence::ZERO.next().map(Sequence::get), Some(1));
    let last: Sequence = "9223372036854775807".parse().expect("maximum");
    assert_eq!(last.next(), None);
    assert_eq!(Sequence::new(last.get() + 1), None);
}

#[test]
fn an_entry_has_a_positive_sequence() {
    assert!(decode::<Entry>(&json!({"seq": "0", "envelope": envelope()})).is_err());
}

#[test]
fn a_stream_has_a_head_op_exactly_when_it_has_entries() {
    let stream = json!({"id": B32, "head": "0", "head_op": null, "kind": "project"});
    assert!(decode::<Stream>(&with_field(&stream, "head", json!("1"))).is_err());
    assert!(decode::<Stream>(&with_field(&stream, "head_op", json!(B32))).is_err());
}

#[test]
fn a_push_is_not_empty() {
    assert!(decode::<Push>(&json!({"envelopes": []})).is_err());
}

#[test]
fn credentials_are_not_printed() {
    let token = SessionToken::from_bytes([1; 32]);
    let proof = Proof::from_bytes([6; 64]);
    let printed = format!("{token:?} {proof:?}");
    assert!(
        !printed.contains(B32) && !printed.contains(B64),
        "{printed}"
    );
    assert_eq!(token.to_base64url(), B32);
}
