//! The operating system's random number generator, for `tracker-crypto`,
//! which takes its randomness from the caller.

use tracker_crypto::{EntropyError, SecureRandom};

/// The operating system's random source. Use it for every key, nonce and ID.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsRandom;

impl SecureRandom for OsRandom {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        getrandom::fill(destination).map_err(|_| EntropyError)
    }
}
