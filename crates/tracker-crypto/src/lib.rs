//! Keys, encryption and signatures for sync. This crate has no I/O and depends
//! on no other workspace crate; see `docs/sync-encryption.md`.

mod aead;
mod device_records;
#[cfg(feature = "sharing")]
mod invitation;
#[cfg(feature = "sharing")]
mod kem;
#[cfg(feature = "sharing")]
mod key_update;
mod keyring;
mod keys;
mod phrase;
mod random;
#[cfg(feature = "sharing")]
mod sharing_records;

pub use aead::OpenError;
pub use device_records::DeviceNameRecord;
#[cfg(feature = "sharing")]
pub use invitation::{InvitationContent, InvitationError, InvitationHeader, SealedInvitation};
#[cfg(feature = "sharing")]
pub use kem::{Encapsulated, KemAlgorithm, KemError, KemPublicKey, KemSeed, KemSharedSecret};
#[cfg(feature = "sharing")]
pub use key_update::{KeyUpdateContent, KeyUpdateError, KeyUpdateHeader, SealedKeyUpdate};
pub use keyring::{KeyringError, KeyringRecord};
pub use keys::{
    AccountSecrets, DeviceSigningKey, EpochOverflow, InvalidSignature, KeyEpoch, KeyringKey,
    OpIdKey, ProjectKey, ProjectOpIdKey, StoredKeys, keyring_stream, sync_account_id,
    verify_signature,
};
pub use phrase::{PhraseError, RecoveryPhrase};
pub use random::{EntropyError, SecureRandom, random_bytes};
#[cfg(feature = "sharing")]
pub use sharing_records::{EpochKeys, MembershipState, SharingRecord};
