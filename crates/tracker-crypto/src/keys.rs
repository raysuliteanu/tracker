//! The key hierarchy in docs/sync-encryption.md. Labels are versioned, so a
//! key for one purpose is never valid for another.

use std::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::{EntropyError, RecoveryPhrase, SecureRandom, random_bytes};

/// A 32-byte secret that is wiped when dropped and not printed by `Debug`.
macro_rules! secret_key {
    ($($(#[$meta:meta])* $name:ident;)*) => {$(
        $(#[$meta])*
        pub struct $name(Zeroizing<[u8; 32]>);

        impl $name {
            /// For keys read back from credential storage.
            pub fn from_bytes(bytes: [u8; 32]) -> Self {
                Self(Zeroizing::new(bytes))
            }

            /// The raw key, only for credential storage and this crate.
            pub fn expose(&self) -> &[u8; 32] {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "(redacted)"))
            }
        }
    )*};
}

secret_key! {
    /// Encrypts the account's keyring records.
    KeyringKey;
    /// Derives the op-ID key of each project stream. It never leaves the owner's
    /// devices.
    OpIdKey;
    /// Turns local op IDs of one project stream into the opaque IDs the relay sees.
    ProjectOpIdKey;
    /// Encrypts one project's ops at one key epoch. It is random, not derived.
    ProjectKey;
}

/// The account's secrets, derived from the recovery phrase. Sign device
/// certificates with it, then keep only [`StoredKeys`]: the account signing key
/// is wiped when this is dropped.
pub struct AccountSecrets {
    signing: SigningKey,
    keyring_key: KeyringKey,
    op_id_key: OpIdKey,
}

/// The account secrets that a device keeps.
#[derive(Debug)]
pub struct StoredKeys {
    pub keyring_key: KeyringKey,
    pub op_id_key: OpIdKey,
}

impl AccountSecrets {
    pub fn from_phrase(phrase: &RecoveryPhrase) -> Self {
        let (mut root, hkdf) =
            Hkdf::<Sha256>::extract(Some(b"tracker/v1/account-root"), phrase.entropy());
        // `Hkdf` keeps its own copy of the root, which is not wiped.
        root.zeroize();
        let account_seed = expand(&hkdf, b"tracker/v1/account-signing");
        Self {
            signing: SigningKey::from_bytes(&account_seed),
            keyring_key: KeyringKey(expand(&hkdf, b"tracker/v1/keyring-aead")),
            op_id_key: OpIdKey(expand(&hkdf, b"tracker/v1/op-id-hmac")),
        }
    }

    pub fn account_public(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn sync_account_id(&self) -> [u8; 32] {
        sync_account_id(&self.account_public())
    }

    pub fn keyring_stream(&self) -> [u8; 32] {
        keyring_stream(&self.sync_account_id())
    }

    /// Signs a device certificate frame, which `tracker-proto` encodes.
    pub fn sign_device_certificate(&self, frame: &[u8]) -> [u8; 64] {
        self.signing.sign(frame).to_bytes()
    }

    pub fn into_stored_keys(self) -> StoredKeys {
        StoredKeys {
            keyring_key: self.keyring_key,
            op_id_key: self.op_id_key,
        }
    }
}

impl fmt::Debug for AccountSecrets {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccountSecrets(redacted)")
    }
}

/// The relay's ID for the account: the SHA-256 digest of its public key.
pub fn sync_account_id(account_public: &[u8; 32]) -> [u8; 32] {
    Sha256::digest(account_public).into()
}

/// The ID of the account's keyring stream.
pub fn keyring_stream(sync_account_id: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"tracker/v1/keyring-stream")
        .chain_update(sync_account_id)
        .finalize()
        .into()
}

impl OpIdKey {
    #[expect(
        clippy::expect_used,
        reason = "a 32-byte key is a valid HKDF-SHA-256 PRK"
    )]
    pub fn for_stream(&self, stream: &[u8; 32]) -> ProjectOpIdKey {
        let hkdf = Hkdf::<Sha256>::from_prk(self.expose().as_slice())
            .expect("a 32-byte key is a valid PRK");
        let info = [b"tracker/v1/project-op-id".as_slice(), stream].concat();
        ProjectOpIdKey(expand(&hkdf, &info))
    }
}

impl ProjectOpIdKey {
    /// The opaque ID of an op on the wire. It is the same on every device and at
    /// every epoch, and does not reveal the time in a UUIDv7.
    #[expect(clippy::expect_used, reason = "HMAC accepts a key of any length")]
    pub fn wire_op_id(&self, op_id: &[u8; 16]) -> [u8; 32] {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(self.expose())
            .expect("HMAC accepts any key length");
        mac.update(op_id);
        mac.finalize().into_bytes().into()
    }
}

impl ProjectKey {
    pub fn generate(random: &mut impl SecureRandom) -> Result<Self, EntropyError> {
        Ok(Self(Zeroizing::new(random_bytes(random)?)))
    }
}

/// A device's own Ed25519 key, generated for each enrollment.
pub struct DeviceSigningKey(SigningKey);

impl DeviceSigningKey {
    pub fn generate(random: &mut impl SecureRandom) -> Result<Self, EntropyError> {
        let seed = Zeroizing::new(random_bytes(random)?);
        Ok(Self::from_seed(*seed))
    }

    /// For a seed read back from credential storage.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let seed = Zeroizing::new(seed);
        Self(SigningKey::from_bytes(&seed))
    }

    /// The RFC 8032 seed, only for credential storage.
    pub fn seed(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    /// Signs a frame that `tracker-proto` encodes, such as an envelope
    /// signature frame or an authentication proof.
    pub fn sign(&self, frame: &[u8]) -> [u8; 64] {
        self.0.sign(frame).to_bytes()
    }
}

impl fmt::Debug for DeviceSigningKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DeviceSigningKey(redacted)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the signature is not valid")]
pub struct InvalidSignature;

/// Verifies an Ed25519 signature strictly: weak public keys and noncanonical
/// encodings are rejected.
pub fn verify_signature(
    public: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<(), InvalidSignature> {
    let key = VerifyingKey::from_bytes(public).map_err(|_| InvalidSignature)?;
    key.verify_strict(message, &Signature::from_bytes(signature))
        .map_err(|_| InvalidSignature)
}

/// The key epoch of a project. Epochs start at 1 and only grow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyEpoch(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the project has used every key epoch")]
pub struct EpochOverflow;

impl KeyEpoch {
    pub const FIRST: Self = Self(1);

    /// Returns `None` for 0, the keyring's epoch, which no project key uses.
    pub const fn new(epoch: u32) -> Option<Self> {
        if epoch == 0 {
            return None;
        }
        Some(Self(epoch))
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub fn next(self) -> Result<Self, EpochOverflow> {
        self.0.checked_add(1).map(Self).ok_or(EpochOverflow)
    }
}

#[expect(clippy::expect_used, reason = "HKDF-SHA-256 can expand to 32 bytes")]
pub(crate) fn expand(hkdf: &Hkdf<Sha256>, info: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0; 32]);
    hkdf.expand(info, key.as_mut_slice())
        .expect("32 bytes is within the HKDF limit");
    key
}
