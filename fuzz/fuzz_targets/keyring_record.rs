//! Keyring plaintext after decryption. A record that decodes must encode back
//! to the same bytes, or a device could change a record by re-uploading it.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_crypto::{DeviceNameRecord, KeyringKey, KeyringRecord, SharingRecord};

fuzz_target!(|data: &[u8]| {
    if let Ok(record) = KeyringRecord::decode(data) {
        assert_eq!(record.encode().as_slice(), data);
    }
    if let Some((&record_type, body)) = data.split_first()
        && let Ok(Some(record)) = SharingRecord::decode(record_type, body)
    {
        assert_eq!(record.encode().as_slice(), data);
    }
    if let Some((&record_type, body)) = data.split_first()
        && let Ok(Some(record)) = DeviceNameRecord::decode(record_type, body)
    {
        assert_eq!(record.encode().as_slice(), data);
    }
    let _ = KeyringRecord::open(&KeyringKey::from_bytes([3; 32]), b"aad", data);
});
