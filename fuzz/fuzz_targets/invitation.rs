//! Invitation plaintext after decryption, chosen by a possibly hostile
//! sender. Content that decodes must encode back to the same bytes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_crypto::InvitationContent;

fuzz_target!(|data: &[u8]| {
    if let Ok(content) = InvitationContent::decode(data) {
        let encoded = content.encode().expect("decoded names follow the rules");
        assert_eq!(encoded.as_slice(), data);
    }
});
