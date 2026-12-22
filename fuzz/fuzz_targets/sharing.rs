//! Sharing objects from the relay: strict JSON decoding, the frames a client
//! checks, and the decoders whose output must encode back to the same bytes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_proto::{BundleKeys, KeyBundle, Mailbox, RosterPull, ShareCode, from_json};

fuzz_target!(|data: &[u8]| {
    if let Ok(keys) = BundleKeys::decode(data) {
        assert_eq!(keys.encode(), data);
    }
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(code) = text.parse::<ShareCode>()
    {
        assert_eq!(code.to_string().parse(), Ok(code));
    }
    if let Ok(bundle) = from_json::<KeyBundle>(data) {
        let _ = bundle.signature_frame();
        assert!(bundle.is_same_bundle(&bundle));
    }
    if let Ok(pull) = from_json::<RosterPull>(data) {
        for entry in pull.entries {
            let _ = entry.chain_hash();
            if let Ok(record) = entry.record() {
                assert_eq!(record.encode(), entry.record);
            }
        }
    }
    if let Ok(mailbox) = from_json::<Mailbox>(data) {
        for invitation in mailbox.invitations {
            if let Ok(header) = invitation.header() {
                let _ = header.aad(&invitation.kem_ct);
                let _ = header.signature_frame(&invitation.kem_ct, &invitation.ciphertext);
            }
        }
    }
});
