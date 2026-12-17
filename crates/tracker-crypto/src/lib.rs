//! Keys, encryption and signatures for sync. This crate has no I/O and depends
//! on no other workspace crate; see `docs/sync-encryption.md`.

mod random;

pub use random::{EntropyError, SecureRandom, random_bytes};
