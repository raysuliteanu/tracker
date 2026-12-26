//! One op from another device or project member, after decryption: the
//! strict decoding, the body check for its kind, and the fold of that op
//! alone. A member chooses these bytes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_core::{Op, View, affected_entities, decode_op, fold, would_lose};

fuzz_target!(|data: &[u8]| {
    let Ok(op) = Op::from_received_cbor(data) else {
        return;
    };
    // CBOR has several spellings of one value, so the input need not be the
    // encoding; the encoding of what decodes is a fixed point.
    let encoded = op.to_cbor().expect("a decoded op encodes");
    let again = Op::from_received_cbor(&encoded).expect("an encoded op decodes");
    assert_eq!(again, op);
    assert_eq!(again.to_cbor().expect("a decoded op encodes"), encoded);

    let _ = op.has_valid_body();
    let _ = decode_op(&op);
    let _ = affected_entities(&op);
    fold(std::slice::from_ref(&op)).expect("the fold skips what it cannot apply");
    would_lose(&View::default(), &op).expect("the fold skips what it cannot apply");
});
