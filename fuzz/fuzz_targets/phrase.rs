//! Recovery phrase input, typed or piped by the user.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_crypto::RecoveryPhrase;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(phrase) = RecoveryPhrase::parse(text)
    {
        // A phrase that parses has one canonical spelling, which parses again.
        let canonical = phrase.reveal();
        assert!(RecoveryPhrase::parse(&canonical).is_ok());
    }
});
