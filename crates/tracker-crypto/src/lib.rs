//! Keys, encryption and signatures for sync. This crate has no I/O and depends
//! on no other workspace crate; see `docs/sync-encryption.md`.

mod phrase;
mod random;

pub use phrase::{PhraseError, RecoveryPhrase};
pub use random::{EntropyError, SecureRandom, random_bytes};
