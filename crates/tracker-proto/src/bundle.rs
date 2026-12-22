//! Key bundles: an account's public encryption keys, one for each algorithm,
//! signed as a whole by one of its devices. See "Account encryption key and key
//! bundle" in `docs/sync-encryption.md`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    AccountKey, BundleSignature, Device, KemPublicKey, PersonId, SyncAccountId,
    message::{json_objects, strict_device},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("alg must be from 1 to 255")]
pub struct InvalidAlg;

/// The key encapsulation algorithm of a bundle key or an invitation. Values are
/// assigned in order of preference, a higher value being preferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct KemAlg(u8);

impl KemAlg {
    /// X-Wing exactly as revision 06 of draft-connolly-cfrg-xwing-kem specifies.
    pub const X_WING: Self = Self(1);

    pub const fn new(value: u8) -> Option<Self> {
        if value == 0 {
            return None;
        }
        Some(Self(value))
    }

    pub const fn get(self) -> u8 {
        self.0
    }

    /// The exact public key length of an algorithm that this version knows.
    pub const fn public_key_length(self) -> Option<usize> {
        match self.0 {
            1 => Some(1216),
            _ => None,
        }
    }

    /// The exact key encapsulation length of an algorithm that this version knows.
    pub const fn ciphertext_length(self) -> Option<usize> {
        match self.0 {
            1 => Some(1120),
            _ => None,
        }
    }
}

impl TryFrom<u8> for KemAlg {
    type Error = InvalidAlg;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(InvalidAlg)
    }
}

impl From<KemAlg> for u8 {
    fn from(alg: KemAlg) -> Self {
        alg.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidKeyBundle {
    #[error("a key bundle holds 1 to 8 keys")]
    KeyCount,
    #[error("a key bundle's keys are in ascending order of alg, each alg once")]
    KeyOrder,
    #[error("a key's alg must be from 1 to 255")]
    Alg,
    #[error("a key has the wrong length for its alg")]
    KeyLength,
    #[error("the key list ends early")]
    Truncated,
    #[error("the key list is followed by other bytes")]
    TrailingBytes,
}

/// One public encryption key of an account. A key of an `alg` that this
/// version does not know is kept and never used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct BundleKey {
    pub alg: KemAlg,
    pub kem_public: KemPublicKey,
}

fn check_bundle_key(key: &BundleKey) -> Result<(), InvalidKeyBundle> {
    if key
        .alg
        .public_key_length()
        .is_some_and(|length| length != key.kem_public.as_bytes().len())
    {
        return Err(InvalidKeyBundle::KeyLength);
    }
    Ok(())
}

/// The keys of a bundle: 1 to 8, in ascending order of `alg`, each `alg` once,
/// each of the length its `alg` requires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<BundleKey>", into = "Vec<BundleKey>")]
pub struct BundleKeys(Vec<BundleKey>);

impl BundleKeys {
    const MAX_COUNT: usize = 8;

    pub fn new(keys: Vec<BundleKey>) -> Result<Self, InvalidKeyBundle> {
        if !(1..=Self::MAX_COUNT).contains(&keys.len()) {
            return Err(InvalidKeyBundle::KeyCount);
        }
        keys.iter().try_for_each(check_bundle_key)?;
        if !keys.windows(2).all(|pair| pair[0].alg < pair[1].alg) {
            return Err(InvalidKeyBundle::KeyOrder);
        }
        Ok(Self(keys))
    }

    pub fn as_slice(&self) -> &[BundleKey] {
        &self.0
    }

    /// The key for `alg`, if the bundle holds one.
    pub fn get(&self, alg: KemAlg) -> Option<&BundleKey> {
        self.0
            .binary_search_by_key(&alg, |key| key.alg)
            .ok()
            .map(|at| &self.0[at])
    }

    /// `key_count[1] || key_count * (alg[1] || kem_public_len_be[2] || kem_public)`,
    /// as in the key bundle frame.
    pub fn encode(&self) -> Vec<u8> {
        // At most 8 keys of at most 4096 bytes, so both lengths fit.
        let mut bytes = vec![self.0.len() as u8];
        for key in &self.0 {
            let public = key.kem_public.as_bytes();
            bytes.push(key.alg.get());
            bytes.extend((public.len() as u16).to_be_bytes());
            bytes.extend(public);
        }
        bytes
    }

    /// Decodes exactly the bytes that [`BundleKeys::encode`] writes, with no
    /// other bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, InvalidKeyBundle> {
        let (&count, mut rest) = bytes.split_first().ok_or(InvalidKeyBundle::Truncated)?;
        let count = usize::from(count);
        if !(1..=Self::MAX_COUNT).contains(&count) {
            return Err(InvalidKeyBundle::KeyCount);
        }
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let (&[alg, high, low], after) = rest
                .split_first_chunk::<3>()
                .ok_or(InvalidKeyBundle::Truncated)?;
            let alg = KemAlg::new(alg).ok_or(InvalidKeyBundle::Alg)?;
            let length = usize::from(u16::from_be_bytes([high, low]));
            if !(1..=KemPublicKey::MAX_LENGTH).contains(&length) {
                return Err(InvalidKeyBundle::KeyLength);
            }
            let (public, after) = after
                .split_at_checked(length)
                .ok_or(InvalidKeyBundle::Truncated)?;
            let kem_public =
                KemPublicKey::try_from(public.to_vec()).map_err(|_| InvalidKeyBundle::KeyLength)?;
            keys.push(BundleKey { alg, kem_public });
            rest = after;
        }
        if !rest.is_empty() {
            return Err(InvalidKeyBundle::TrailingBytes);
        }
        Self::new(keys)
    }
}

impl TryFrom<Vec<BundleKey>> for BundleKeys {
    type Error = InvalidKeyBundle;

    fn try_from(keys: Vec<BundleKey>) -> Result<Self, Self::Error> {
        Self::new(keys)
    }
}

impl From<BundleKeys> for Vec<BundleKey> {
    fn from(keys: BundleKeys) -> Self {
        keys.0
    }
}

/// An account's key bundle, with the account key and device record that it
/// chains to. Get the signed bytes from [`KeyBundle::signature_frame`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct KeyBundle {
    pub account_id: SyncAccountId,
    pub account_key: AccountKey,
    pub person_id: PersonId,
    pub keys: BundleKeys,
    #[serde(with = "strict_device")]
    pub device: Device,
    pub sig: BundleSignature,
}

json_objects! {
    BundleKey(check_bundle_key),
    KeyBundle,
}

impl KeyBundle {
    /// The bytes that `device` signs.
    pub fn signature_frame(&self) -> Vec<u8> {
        [
            b"tracker/v1/key-bundle".as_slice(),
            self.account_id.as_bytes(),
            self.person_id.as_bytes(),
            &self.keys.encode(),
            self.device.device_id.as_bytes(),
        ]
        .concat()
    }

    /// Whether this bundle is of the same account and person as `other` and
    /// holds every key of it, with the same `alg` and the same bytes. A bundle
    /// extends itself.
    pub fn extends(&self, other: &Self) -> bool {
        self.account_id == other.account_id
            && self.account_key == other.account_key
            && self.person_id == other.person_id
            && other
                .keys
                .as_slice()
                .iter()
                .all(|key| self.keys.get(key.alg) == Some(key))
    }

    /// Whether both bundles hold the same keys for the same account and person,
    /// whichever device published and signed each.
    pub fn is_same_bundle(&self, other: &Self) -> bool {
        self.extends(other) && other.extends(self)
    }
}
