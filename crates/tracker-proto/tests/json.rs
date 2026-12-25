#![allow(clippy::expect_used)]

use std::fmt::Debug;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tracker_proto::{
    Account, BundleKey, ChallengeRequest, ChallengeResponse, Ciphertext, CreateAccount,
    CutManifest, CutPage, Device, DeviceCutManifest, DeviceList, DeviceListEntry, DeviceListPull,
    DeviceListPush, DeviceManifest, DeviceRecord, DigestPage, Entry, Envelope, Error, ErrorCode,
    Info, Invitation, JoinDevice, KeyBundle, KeyUpdate, KeyUpdates, Mailbox, Proof, Pull, Push,
    PushResult, RosterEntry, RosterPull, RosterPush, Sequence, Session, SessionRequest,
    SessionToken, Stream, StreamId, StreamList, from_json,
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
        "device_removed",
        "device_not_listed",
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

#[test]
fn info_without_sharing_means_no_sharing() {
    let info = json!({
        "versions": [1], "invite_required": false, "max_ciphertext_bytes": 65536,
        "max_batch_envelopes": 256, "max_batch_bytes": 1048576,
    });
    let decoded: Info = decode(&info).expect("info");
    assert!(!decoded.sharing);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), info);
    let explicit: Info = decode(&with_field(&info, "sharing", json!(false))).expect("info");
    assert_eq!(explicit, decoded);

    let sharing = with_field(&info, "sharing", json!(true));
    let decoded: Info = decode(&sharing).expect("info");
    assert!(decoded.sharing);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), sharing);

    assert!(decode::<Info>(&with_field(&info, "sharing", Value::Null)).is_err());
    for name in info.as_object().expect("object").keys() {
        let mut partial = sharing.as_object().expect("object").clone();
        partial.remove(name);
        assert!(
            decode::<Info>(&partial.into()).is_err(),
            "accepted without {name}"
        );
    }
    assert!(decode::<Info>(&with_field(&info, "sharing", json!(1))).is_err());
}

/// Base64url of `length` zero bytes.
fn zeros(length: usize) -> String {
    "A".repeat((4 * length).div_ceil(3))
}

fn device() -> Value {
    json!({"device_id": B16, "device_key": B32, "certificate": B64})
}

fn bundle_key() -> Value {
    json!({"alg": 1, "kem_public": zeros(1216)})
}

fn key_bundle() -> Value {
    json!({
        "account_id": B32, "account_key": B32, "person_id": B16,
        "keys": [bundle_key(), {"alg": 66, "kem_public": zeros(5)}],
        "device": device(), "sig": B64,
    })
}

fn roster_entry() -> Value {
    json!({
        "v": 1, "owner": B32, "stream": B32, "index": "1", "prev": zeros(32),
        "device": B16, "record": zeros(53), "sig": B64,
    })
}

fn invitation() -> Value {
    json!({
        "v": 1, "id": B32, "from": B32, "to": B32, "stream": B32, "alg": 1,
        "device": B16, "kem_ct": zeros(1120), "ciphertext": zeros(40), "sig": B64,
    })
}

#[test]
fn sharing_objects_round_trip() {
    assert_object::<BundleKey>(&bundle_key());
    assert_object::<KeyBundle>(&key_bundle());
    assert_object::<RosterEntry>(&roster_entry());
    assert_object::<RosterPush>(&json!({"entry": roster_entry(), "if_head": "0"}));
    assert_object::<RosterPull>(&json!({"head": "1", "entries": [roster_entry()]}));
    assert_object::<RosterPull>(&json!({"head": "0", "entries": []}));
    assert_object::<Invitation>(&invitation());
    assert_object::<Mailbox>(&json!({"invitations": [invitation()], "next_after": B32}));
    assert_object::<Mailbox>(&json!({"invitations": [], "next_after": null}));
    assert_object::<DeviceRecord>(&json!({"device": device()}));
}

#[test]
fn sharing_objects_and_requests_reject_unknown_fields() {
    let extra = |value: &Value| with_field(value, "extra", json!(1));

    assert!(decode::<BundleKey>(&extra(&bundle_key())).is_err());
    assert!(decode::<KeyBundle>(&extra(&key_bundle())).is_err());
    assert!(decode::<RosterEntry>(&extra(&roster_entry())).is_err());
    assert!(decode::<Invitation>(&extra(&invitation())).is_err());
    assert!(
        decode::<RosterPush>(&extra(&json!({"entry": roster_entry(), "if_head": "0"}))).is_err()
    );
    assert!(decode::<DeviceRecord>(&extra(&json!({"device": device()}))).is_err());

    // Nested objects are as strict as the object that holds them.
    let keys = json!([extra(&bundle_key())]);
    assert!(decode::<KeyBundle>(&with_field(&key_bundle(), "keys", keys)).is_err());
    assert!(decode::<KeyBundle>(&with_field(&key_bundle(), "device", extra(&device()))).is_err());
    assert!(decode::<DeviceRecord>(&json!({"device": extra(&device())})).is_err());
    let push = json!({"entry": extra(&roster_entry()), "if_head": "0"});
    assert!(decode::<RosterPush>(&push).is_err());
    let pull = json!({"head": "1", "entries": [extra(&roster_entry())]});
    assert!(decode::<RosterPull>(&pull).is_err());
    let mailbox = json!({"invitations": [extra(&invitation())], "next_after": null});
    assert!(decode::<Mailbox>(&mailbox).is_err());
}

#[test]
fn a_roster_push_is_returned_only_when_it_says_so() {
    let push = json!({"entry": roster_entry(), "if_head": "0"});
    let plain: RosterPush = decode(&push).expect("decode");
    assert!(!plain.returned, "absent means false");

    let returned = with_field(&push, "returned", json!(true));
    let decoded: RosterPush = decode(&returned).expect("decode");
    assert!(decoded.returned);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), returned);

    let not_returned: RosterPush =
        decode(&with_field(&push, "returned", json!(false))).expect("decode");
    assert_eq!(
        serde_json::to_value(&not_returned).expect("encode"),
        push,
        "false is left out, so frames without the field do not change"
    );
    assert!(decode::<RosterPush>(&with_field(&push, "returned", json!(1))).is_err());
}

#[test]
fn sharing_responses_ignore_unknown_fields() {
    let pull = json!({"head": "1", "entries": [roster_entry()], "new": 1});
    assert_eq!(decode::<RosterPull>(&pull).expect("pull").entries.len(), 1);
    let mailbox = json!({"invitations": [], "next_after": null, "new": 1});
    assert!(decode::<Mailbox>(&mailbox).is_ok());
}

#[test]
fn bundle_keys_have_their_form() {
    let with_keys = |keys: Value| with_field(&key_bundle(), "keys", keys);
    let other = |alg: u64, length: usize| json!({"alg": alg, "kem_public": zeros(length)});

    assert!(decode::<KeyBundle>(&with_keys(json!([]))).is_err());
    let nine: Vec<Value> = (1..=9)
        .map(|alg| {
            if alg == 1 {
                bundle_key()
            } else {
                other(alg, 4)
            }
        })
        .collect();
    assert!(decode::<KeyBundle>(&with_keys(nine.into())).is_err());
    assert!(decode::<KeyBundle>(&with_keys(json!([other(2, 4), bundle_key()]))).is_err());
    assert!(decode::<KeyBundle>(&with_keys(json!([bundle_key(), bundle_key()]))).is_err());

    assert!(decode::<BundleKey>(&other(1, 1215)).is_err());
    assert!(decode::<BundleKey>(&other(1, 1217)).is_err());
    assert!(decode::<BundleKey>(&other(66, 4096)).is_ok());
    assert!(decode::<BundleKey>(&other(66, 4097)).is_err());
    assert!(decode::<BundleKey>(&json!({"alg": 66, "kem_public": ""})).is_err());
    assert!(decode::<BundleKey>(&other(0, 4)).is_err());
    assert!(decode::<BundleKey>(&other(256, 4)).is_err());
    assert!(decode::<BundleKey>(&json!({"alg": "1", "kem_public": zeros(1216)})).is_err());
}

#[test]
fn roster_entries_have_their_form() {
    let entry = roster_entry();
    assert!(decode::<RosterEntry>(&with_field(&entry, "index", json!("0"))).is_err());
    assert!(decode::<RosterEntry>(&with_field(&entry, "index", json!(1))).is_err());
    assert!(decode::<RosterEntry>(&with_field(&entry, "record", json!(""))).is_err());
    assert!(decode::<RosterEntry>(&with_field(&entry, "record", json!(zeros(256)))).is_ok());
    assert!(decode::<RosterEntry>(&with_field(&entry, "record", json!(zeros(257)))).is_err());
    assert!(decode::<RosterEntry>(&with_field(&entry, "prev", json!(B16))).is_err());
    // An unknown record type decodes, so that each side can report it as the
    // specification says.
    let unknown = json!(base64_of(&[3, 1, 2, 3]));
    assert!(decode::<RosterEntry>(&with_field(&entry, "record", unknown)).is_ok());
}

fn base64_of(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut word = [0; 3];
        word[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes([0, word[0], word[1], word[2]]);
        for at in 0..=chunk.len() {
            text.push(char::from(ALPHABET[(bits >> (18 - 6 * at) & 63) as usize]));
        }
    }
    text
}

#[test]
fn invitations_have_their_form() {
    let invitation = invitation();
    let with = |name: &str, value: Value| with_field(&invitation, name, value);

    assert!(decode::<Invitation>(&with("kem_ct", json!(zeros(1119)))).is_err());
    assert!(decode::<Invitation>(&with("kem_ct", json!(zeros(1121)))).is_err());
    assert!(decode::<Invitation>(&with("ciphertext", json!(zeros(39)))).is_err());
    assert!(decode::<Invitation>(&with("alg", json!(0))).is_err());
    assert!(decode::<Invitation>(&with("alg", json!(256))).is_err());
    assert!(decode::<Invitation>(&with("id", json!(B16))).is_err());
    assert!(decode::<Invitation>(&with("to", json!(B64))).is_err());

    let unknown_alg = with("alg", json!(66));
    assert!(decode::<Invitation>(&with_field(&unknown_alg, "kem_ct", json!(zeros(5)))).is_ok());
    assert!(decode::<Invitation>(&with_field(&unknown_alg, "kem_ct", json!(zeros(4097)))).is_err());
    assert!(decode::<Invitation>(&with_field(&unknown_alg, "kem_ct", json!(""))).is_err());
}

#[test]
fn info_without_removal_means_no_removal() {
    let info = json!({
        "versions": [1], "invite_required": false, "max_ciphertext_bytes": 65536,
        "max_batch_envelopes": 256, "max_batch_bytes": 1048576, "sharing": true,
    });
    let decoded: Info = decode(&info).expect("info");
    assert!(!decoded.removal);
    assert_eq!(decoded.max_cut_digests, None);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), info);

    let removal = with_field(
        &with_field(&info, "removal", json!(true)),
        "max_cut_digests",
        json!(100000),
    );
    let decoded: Info = decode(&removal).expect("info");
    assert!(decoded.removal);
    assert_eq!(decoded.max_cut_digests, Some(100000));
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), removal);

    assert!(decode::<Info>(&with_field(&info, "removal", Value::Null)).is_err());
    assert!(decode::<Info>(&with_field(&info, "max_cut_digests", Value::Null)).is_err());
    assert!(decode::<Info>(&with_field(&info, "max_cut_digests", json!(-1))).is_err());
}

fn key_update() -> Value {
    json!({
        "v": 1, "id": B32, "from": B32, "to": B32, "stream": B32, "epoch": 2, "alg": 1,
        "kem_key": B32, "device": B16, "kem_ct": zeros(1120), "ciphertext": zeros(40),
        "sig": B64,
    })
}

/// Base64url of a 32-byte digest whose bytes are all `byte`.
fn digest(byte: u8) -> String {
    base64_of(&[byte; 32])
}

fn cut_manifest() -> Value {
    json!({
        "v": 1, "owner": B32, "stream": B32, "epoch": 1,
        "digests": [digest(1), digest(2)],
    })
}

fn cut_page() -> Value {
    json!({"epoch": 1, "count": 2, "digests": [digest(1)], "next_after": 1})
}

#[test]
fn removal_objects_round_trip() {
    assert_object::<KeyUpdate>(&key_update());
    assert_object::<KeyUpdates>(&json!({"updates": [key_update()], "next_after": B32}));
    assert_object::<KeyUpdates>(&json!({"updates": [], "next_after": null}));
    assert_object::<CutManifest>(&cut_manifest());
    assert_object::<CutManifest>(&with_field(&cut_manifest(), "digests", json!([])));
    assert_object::<CutPage>(&cut_page());
    assert_object::<CutPage>(&with_field(&cut_page(), "next_after", Value::Null));
}

#[test]
fn removal_requests_reject_and_responses_ignore_unknown_fields() {
    let extra = |value: &Value| with_field(value, "extra", json!(1));
    assert!(decode::<KeyUpdate>(&extra(&key_update())).is_err());
    assert!(decode::<CutManifest>(&extra(&cut_manifest())).is_err());
    let updates = json!({"updates": [extra(&key_update())], "next_after": null});
    assert!(decode::<KeyUpdates>(&updates).is_err());

    assert!(decode::<KeyUpdates>(&json!({"updates": [], "next_after": null, "new": 1})).is_ok());
    assert!(decode::<CutPage>(&extra(&cut_page())).is_ok());
}

#[test]
fn key_updates_have_their_form() {
    let update = key_update();
    let with = |name: &str, value: Value| with_field(&update, name, value);

    assert!(decode::<KeyUpdate>(&with("epoch", json!(0))).is_err());
    assert!(decode::<KeyUpdate>(&with("epoch", json!(4294967296_u64))).is_err());
    assert!(decode::<KeyUpdate>(&with("kem_ct", json!(zeros(1119)))).is_err());
    assert!(decode::<KeyUpdate>(&with("kem_ct", json!(zeros(1121)))).is_err());
    assert!(decode::<KeyUpdate>(&with("ciphertext", json!(zeros(39)))).is_err());
    assert!(decode::<KeyUpdate>(&with("alg", json!(0))).is_err());
    assert!(decode::<KeyUpdate>(&with("kem_key", json!(B16))).is_err());
    assert!(decode::<KeyUpdate>(&with("id", json!(B16))).is_err());

    let unknown_alg = with("alg", json!(66));
    assert!(decode::<KeyUpdate>(&with_field(&unknown_alg, "kem_ct", json!(zeros(5)))).is_ok());
}

#[test]
fn cut_manifests_have_their_form() {
    let manifest = cut_manifest();
    let with = |name: &str, value: Value| with_field(&manifest, name, value);

    assert!(decode::<CutManifest>(&with("epoch", json!(0))).is_err());
    assert!(decode::<CutManifest>(&with("digests", json!([digest(2), digest(1)]))).is_err());
    assert!(decode::<CutManifest>(&with("digests", json!([digest(1), digest(1)]))).is_err());
    assert!(decode::<CutManifest>(&with("digests", json!([B16]))).is_err());
}

#[test]
fn info_without_device_list_means_no_device_list() {
    let info = json!({
        "versions": [1], "invite_required": false, "max_ciphertext_bytes": 65536,
        "max_batch_envelopes": 256, "max_batch_bytes": 1048576, "sharing": true,
        "removal": true, "max_cut_digests": 100000,
    });
    let decoded: Info = decode(&info).expect("info");
    assert!(!decoded.device_list);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), info);
    let explicit: Info = decode(&with_field(&info, "device_list", json!(false))).expect("info");
    assert_eq!(explicit, decoded);

    let device_list = with_field(&info, "device_list", json!(true));
    let decoded: Info = decode(&device_list).expect("info");
    assert!(decoded.device_list);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), device_list);

    assert!(decode::<Info>(&with_field(&info, "device_list", Value::Null)).is_err());
    assert!(decode::<Info>(&with_field(&info, "device_list", json!(1))).is_err());
}

fn device_list_entry() -> Value {
    json!({
        "v": 1, "account": B32, "index": "1", "prev": zeros(32), "record": zeros(57),
        "sig": B64,
    })
}

fn device_manifest() -> Value {
    json!({"v": 1, "account": B32, "device": B16, "digests": [digest(1), digest(2)]})
}

fn device_cut_manifest() -> Value {
    json!({
        "v": 1, "owner": B32, "stream": B32, "account": B32, "device": B16,
        "digests": [digest(1), digest(2)],
    })
}

fn digest_page() -> Value {
    json!({"count": 2, "digests": [digest(1)], "next_after": 1})
}

#[test]
fn device_removal_objects_round_trip() {
    let entry = device_list_entry();
    assert_object::<DeviceListEntry>(&entry);
    assert_object::<DeviceListPush>(&json!({"entry": entry, "if_head": "0"}));
    assert_object::<DeviceListPull>(&json!({"head": "1", "entries": [entry]}));
    assert_object::<DeviceListPull>(&json!({"head": "0", "entries": []}));
    assert_object::<DeviceManifest>(&device_manifest());
    assert_object::<DeviceManifest>(&with_field(&device_manifest(), "digests", json!([])));
    assert_object::<DeviceCutManifest>(&device_cut_manifest());
    assert_object::<DeviceCutManifest>(&with_field(&device_cut_manifest(), "digests", json!([])));
    assert_object::<DigestPage>(&digest_page());
    assert_object::<DigestPage>(&with_field(&digest_page(), "next_after", Value::Null));
}

#[test]
fn a_device_list_push_is_returned_only_when_it_says_so() {
    let push = json!({"entry": device_list_entry(), "if_head": "0"});
    let plain: DeviceListPush = decode(&push).expect("decode");
    assert!(!plain.returned, "absent means false");

    let returned = with_field(&push, "returned", json!(true));
    let decoded: DeviceListPush = decode(&returned).expect("decode");
    assert!(decoded.returned);
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), returned);

    let not_returned: DeviceListPush =
        decode(&with_field(&push, "returned", json!(false))).expect("decode");
    assert_eq!(
        serde_json::to_value(&not_returned).expect("encode"),
        push,
        "false is left out, so frames without the field do not change"
    );
    assert!(decode::<DeviceListPush>(&with_field(&push, "returned", json!(1))).is_err());
}

#[test]
fn device_removal_requests_reject_and_responses_ignore_unknown_fields() {
    let extra = |value: &Value| with_field(value, "extra", json!(1));
    let entry = device_list_entry();
    assert!(decode::<DeviceListEntry>(&extra(&entry)).is_err());
    assert!(decode::<DeviceListPush>(&extra(&json!({"entry": entry, "if_head": "0"}))).is_err());
    assert!(decode::<DeviceListPush>(&json!({"entry": extra(&entry), "if_head": "0"})).is_err());
    assert!(decode::<DeviceManifest>(&extra(&device_manifest())).is_err());
    assert!(decode::<DeviceCutManifest>(&extra(&device_cut_manifest())).is_err());
    // The entries of a pull still reject unknown fields, as both sides do.
    assert!(decode::<DeviceListPull>(&json!({"head": "1", "entries": [extra(&entry)]})).is_err());

    assert!(decode::<DeviceListPull>(&json!({"head": "0", "entries": [], "new": 1})).is_ok());
    assert!(decode::<DigestPage>(&extra(&digest_page())).is_ok());
}

#[test]
fn device_list_entries_have_their_form() {
    let entry = device_list_entry();
    let with = |name: &str, value: Value| with_field(&entry, name, value);
    assert!(decode::<DeviceListEntry>(&with("index", json!("0"))).is_err());
    assert!(decode::<DeviceListEntry>(&with("index", json!(1))).is_err());
    assert!(decode::<DeviceListEntry>(&with("record", json!(""))).is_err());
    assert!(decode::<DeviceListEntry>(&with("record", json!(zeros(256)))).is_ok());
    assert!(decode::<DeviceListEntry>(&with("record", json!(zeros(257)))).is_err());
    assert!(decode::<DeviceListEntry>(&with("prev", json!(B16))).is_err());
    assert!(decode::<DeviceListEntry>(&with("account", json!(B16))).is_err());
    assert!(decode::<DeviceListEntry>(&with("sig", json!(B32))).is_err());
    // An unknown record type decodes, so that each side can report it as the
    // specification says.
    let unknown = json!(base64_of(&[5, 1, 2, 3]));
    assert!(decode::<DeviceListEntry>(&with("record", unknown)).is_ok());
}

#[test]
fn device_manifests_have_their_form() {
    let manifest = device_manifest();
    let with = |name: &str, value: Value| with_field(&manifest, name, value);
    assert!(decode::<DeviceManifest>(&with("digests", json!([digest(2), digest(1)]))).is_err());
    assert!(decode::<DeviceManifest>(&with("digests", json!([digest(1), digest(1)]))).is_err());
    assert!(decode::<DeviceManifest>(&with("digests", json!([B16]))).is_err());
    assert!(decode::<DeviceManifest>(&with("device", json!(B32))).is_err());

    let manifest = device_cut_manifest();
    let with = |name: &str, value: Value| with_field(&manifest, name, value);
    assert!(decode::<DeviceCutManifest>(&with("digests", json!([digest(2), digest(1)]))).is_err());
    assert!(decode::<DeviceCutManifest>(&with("digests", json!([digest(1), digest(1)]))).is_err());
    assert!(decode::<DeviceCutManifest>(&with("digests", json!([B16]))).is_err());
    assert!(decode::<DeviceCutManifest>(&with("device", json!(B32))).is_err());
}
