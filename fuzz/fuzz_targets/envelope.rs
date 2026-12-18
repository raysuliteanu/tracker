//! Relay responses carrying envelopes: strict JSON decoding, then the header
//! and signature frame that a client checks for each entry.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_crypto::verify_signature;
use tracker_proto::{Pull, PushResult, SyncAccountId, from_json};

fuzz_target!(|data: &[u8]| {
    let entries = match (from_json::<Pull>(data), from_json::<PushResult>(data)) {
        (Ok(pull), _) => pull.entries,
        (_, Ok(push)) => push.entries,
        _ => return,
    };
    for entry in entries {
        let Ok(header) = entry.envelope.header(SyncAccountId::from_bytes([1; 32])) else {
            continue;
        };
        let _ = header.aad();
        let frame = header.signature_frame(&entry.envelope.ciphertext);
        let _ = verify_signature(&[2; 32], &frame, entry.envelope.sig.as_bytes());
    }
});
