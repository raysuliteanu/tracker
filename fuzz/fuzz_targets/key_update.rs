//! Key updates from a project's owner: the plaintext after decryption, whose
//! decoding must encode back to the same bytes, and a sealed update with any
//! KEM ciphertext and ciphertext, opened with a fixed seed.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_crypto::{KeyEpoch, KeyUpdateContent, SealedKeyUpdate};
use tracker_fuzz::{KEY_UPDATE_PROJECT, key_update_header, key_update_seed};

fuzz_target!(|data: &[u8]| {
    if let Ok(content) = KeyUpdateContent::decode(data) {
        assert_eq!(content.encode().as_slice(), data);
    }

    // `epoch[4] || kem_ct || ciphertext`, sealed to the fixed seed.
    let Some((epoch, rest)) = data.split_first_chunk::<4>() else {
        return;
    };
    let Some(epoch) = KeyEpoch::new(u32::from_be_bytes(*epoch)) else {
        return;
    };
    let seed = key_update_seed();
    let Some((kem_ct, ciphertext)) = rest.split_at_checked(seed.alg().ciphertext_len()) else {
        return;
    };
    let header = key_update_header(epoch);
    let Ok(sealed) = SealedKeyUpdate::new(header, kem_ct.to_vec(), ciphertext.to_vec()) else {
        return;
    };
    let _ = sealed.verify_signature(&[2; 32], &[0; 64]);
    if let Ok(content) = sealed.open(seed, &KEY_UPDATE_PROJECT) {
        assert_eq!(content.epoch, epoch);
    }
});
