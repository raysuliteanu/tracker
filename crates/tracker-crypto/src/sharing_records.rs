//! Keyring record types 03 to 08 (docs/sync-encryption.md, "Keyring record
//! types for sharing").
//!
//! [`KeyringRecord`] still decodes these types as `Unknown`, as a 0.2 reader
//! does, so code that matches on it is unchanged; [`SharingRecord::decode`]
//! reads such a kept record. Rules that need the whole keyring (a `05` or `06`
//! without its `04`, a `07` without its `01`, a second `04` that differs, the
//! first `08` for an epoch deciding) are for its reader.

use std::fmt;

use zeroize::Zeroizing;

use crate::{
    EntropyError, KemAlgorithm, KemSeed, KeyEpoch, KeyringError, KeyringKey, ProjectKey,
    ProjectOpIdKey, SecureRandom,
};

const ENCRYPTION_SEED: u8 = 0x03;
const SHARED_PROJECT: u8 = 0x04;
const SHARED_PROJECT_KEY: u8 = 0x05;
const MEMBERSHIP: u8 = 0x06;
const ROSTER: u8 = 0x07;
const REMOVAL_BEGUN: u8 = 0x08;

/// A keyring record of a sharing type. IDs are raw bytes, as in
/// [`KeyringRecord`].
///
/// [`KeyringRecord`]: crate::KeyringRecord
pub enum SharingRecord {
    /// `03`: the seed of the account's encryption key for its algorithm.
    EncryptionSeed(KemSeed),
    /// `03` with an `alg` this version does not support. Keep it, skip it and
    /// report that an upgrade may be needed; it is not an error.
    UnsupportedEncryptionSeed { alg: u8, seed: Zeroizing<Vec<u8>> },
    /// `04`: a project shared with this account, with every content key
    /// known when the invitation was accepted.
    SharedProject {
        project_id: [u8; 16],
        project_stream: [u8; 32],
        owner_account: [u8; 32],
        owner_account_key: [u8; 32],
        op_id_key: ProjectOpIdKey,
        keys: EpochKeys,
    },
    /// `05`: a later content key of a shared project.
    SharedProjectKey {
        project_id: [u8; 16],
        epoch: KeyEpoch,
        key: ProjectKey,
    },
    /// `06`: the account left or rejoined a shared project.
    Membership {
        project_id: [u8; 16],
        state: MembershipState,
    },
    /// `07`: this account's own project has a roster.
    Roster { project_id: [u8; 16] },
    /// `08`: a removal the owner has begun in this account's own project:
    /// the content key of `new_epoch` is withheld from `account_id`.
    RemovalBegun {
        project_id: [u8; 16],
        new_epoch: KeyEpoch,
        account_id: [u8; 32],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MembershipState {
    /// `01`
    Left,
    /// `02`
    Rejoined,
    /// Another value. Keep the record, skip it and report that an upgrade may
    /// be needed, as for an unknown type.
    Unknown(u8),
}

impl MembershipState {
    fn from_byte(byte: u8) -> Self {
        match byte {
            0x01 => Self::Left,
            0x02 => Self::Rejoined,
            other => Self::Unknown(other),
        }
    }

    fn byte(self) -> u8 {
        match self {
            Self::Left => 0x01,
            Self::Rejoined => 0x02,
            Self::Unknown(other) => other,
        }
    }
}

impl SharingRecord {
    pub fn record_type(&self) -> u8 {
        match self {
            Self::EncryptionSeed(_) | Self::UnsupportedEncryptionSeed { .. } => ENCRYPTION_SEED,
            Self::SharedProject { .. } => SHARED_PROJECT,
            Self::SharedProjectKey { .. } => SHARED_PROJECT_KEY,
            Self::Membership { .. } => MEMBERSHIP,
            Self::Roster { .. } => ROSTER,
            Self::RemovalBegun { .. } => REMOVAL_BEGUN,
        }
    }

    /// The keyring plaintext, `record_type[1] || body`.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes = Zeroizing::new(vec![self.record_type()]);
        match self {
            Self::EncryptionSeed(seed) => {
                bytes.push(seed.alg().tag());
                bytes.extend_from_slice(seed.expose());
            }
            Self::UnsupportedEncryptionSeed { alg, seed } => {
                bytes.push(*alg);
                bytes.extend_from_slice(seed);
            }
            Self::SharedProject {
                project_id,
                project_stream,
                owner_account,
                owner_account_key,
                op_id_key,
                keys,
            } => {
                bytes.extend_from_slice(project_id);
                bytes.extend_from_slice(project_stream);
                bytes.extend_from_slice(owner_account);
                bytes.extend_from_slice(owner_account_key);
                bytes.extend_from_slice(op_id_key.expose());
                keys.encode_into(&mut bytes);
            }
            Self::SharedProjectKey {
                project_id,
                epoch,
                key,
            } => {
                bytes.extend_from_slice(project_id);
                bytes.extend_from_slice(&epoch.get().to_be_bytes());
                bytes.extend_from_slice(key.expose());
            }
            Self::Membership { project_id, state } => {
                bytes.extend_from_slice(project_id);
                bytes.push(state.byte());
            }
            Self::Roster { project_id } => bytes.extend_from_slice(project_id),
            Self::RemovalBegun {
                project_id,
                new_epoch,
                account_id,
            } => {
                bytes.extend_from_slice(project_id);
                bytes.extend_from_slice(&new_epoch.get().to_be_bytes());
                bytes.extend_from_slice(account_id);
            }
        }
        bytes
    }

    /// Reads the body of a keyring record, such as a kept
    /// `KeyringRecord::Unknown`. Returns `None` for a type that is not one of
    /// `03` to `08`; a known type with a malformed body is an error, which
    /// stops sync.
    pub fn decode(record_type: u8, body: &[u8]) -> Result<Option<Self>, KeyringError> {
        let mut reader = Reader(body);
        let record = match record_type {
            ENCRYPTION_SEED => {
                let [alg] = *reader.array::<1>()?;
                let seed = reader.rest();
                match KemAlgorithm::from_tag(alg) {
                    Ok(alg) => Self::EncryptionSeed(
                        KemSeed::from_bytes(alg, seed).map_err(|_| KeyringError::Malformed)?,
                    ),
                    Err(_) => Self::UnsupportedEncryptionSeed {
                        alg,
                        seed: Zeroizing::new(seed.to_vec()),
                    },
                }
            }
            SHARED_PROJECT => Self::SharedProject {
                project_id: *reader.array()?,
                project_stream: *reader.array()?,
                owner_account: *reader.array()?,
                owner_account_key: *reader.array()?,
                op_id_key: ProjectOpIdKey::from_bytes(*reader.array()?),
                keys: EpochKeys::decode(&mut reader)?,
            },
            SHARED_PROJECT_KEY => Self::SharedProjectKey {
                project_id: *reader.array()?,
                epoch: KeyEpoch::new(u32::from_be_bytes(*reader.array()?))
                    .ok_or(KeyringError::Malformed)?,
                key: ProjectKey::from_bytes(*reader.array()?),
            },
            MEMBERSHIP => Self::Membership {
                project_id: *reader.array()?,
                state: MembershipState::from_byte(reader.array::<1>()?[0]),
            },
            ROSTER => Self::Roster {
                project_id: *reader.array()?,
            },
            REMOVAL_BEGUN => Self::RemovalBegun {
                project_id: *reader.array()?,
                new_epoch: KeyEpoch::new(u32::from_be_bytes(*reader.array()?))
                    .ok_or(KeyringError::Malformed)?,
                account_id: *reader.array()?,
            },
            _ => return Ok(None),
        };
        reader.finish()?;
        Ok(Some(record))
    }

    /// Seals the record for a keyring envelope with the envelope's AAD frame.
    pub fn seal(
        &self,
        key: &KeyringKey,
        aad: &[u8],
        random: &mut impl SecureRandom,
    ) -> Result<Vec<u8>, EntropyError> {
        key.seal(aad, &self.encode(), random)
    }
}

impl fmt::Debug for SharingRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EncryptionSeed(seed) => {
                formatter.debug_tuple("EncryptionSeed").field(seed).finish()
            }
            Self::UnsupportedEncryptionSeed { alg, seed } => formatter
                .debug_struct("UnsupportedEncryptionSeed")
                .field("alg", alg)
                .field("seed_length", &seed.len())
                .finish(),
            Self::SharedProject { keys, .. } => formatter
                .debug_struct("SharedProject")
                .field("keys", keys)
                .finish_non_exhaustive(),
            Self::SharedProjectKey { epoch, .. } => formatter
                .debug_struct("SharedProjectKey")
                .field("epoch", &epoch.get())
                .finish_non_exhaustive(),
            Self::Membership { state, .. } => formatter
                .debug_struct("Membership")
                .field("state", state)
                .finish_non_exhaustive(),
            Self::Roster { .. } => formatter.write_str("Roster"),
            Self::RemovalBegun { new_epoch, .. } => formatter
                .debug_struct("RemovalBegun")
                .field("new_epoch", &new_epoch.get())
                .finish_non_exhaustive(),
        }
    }
}

/// The content keys of a shared project for every epoch from 1, in order:
/// at least one, and at most 65535, the most `epoch_count_be[2]` can hold.
pub struct EpochKeys(Vec<ProjectKey>);

impl EpochKeys {
    /// `keys[0]` is the key of epoch 1. `None` if there is no key or more
    /// than 65535.
    pub fn new(keys: Vec<ProjectKey>) -> Option<Self> {
        (!keys.is_empty() && u16::try_from(keys.len()).is_ok()).then_some(Self(keys))
    }

    pub fn latest(&self) -> KeyEpoch {
        self.iter()
            .last()
            .map_or(KeyEpoch::FIRST, |(epoch, _)| epoch)
    }

    pub fn get(&self, epoch: KeyEpoch) -> Option<&ProjectKey> {
        let index = usize::try_from(epoch.get()).ok()?.checked_sub(1)?;
        self.0.get(index)
    }

    pub fn iter(&self) -> impl Iterator<Item = (KeyEpoch, &ProjectKey)> {
        (1..).filter_map(KeyEpoch::new).zip(&self.0)
    }

    /// `epoch_count_be[2] || epoch_count * (epoch_be[4] || content_key[32])`
    #[expect(clippy::expect_used, reason = "`new` admits at most 65535 keys")]
    pub(crate) fn encode_into(&self, bytes: &mut Vec<u8>) {
        let count = u16::try_from(self.0.len()).expect("at most 65535 keys");
        bytes.extend_from_slice(&count.to_be_bytes());
        for (epoch, key) in self.iter() {
            bytes.extend_from_slice(&epoch.get().to_be_bytes());
            bytes.extend_from_slice(key.expose());
        }
    }

    /// Requires epochs exactly 1 to `epoch_count`, with `epoch_count >= 1`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, KeyringError> {
        let count = u16::from_be_bytes(*reader.array()?);
        let mut keys = Vec::with_capacity(usize::from(count));
        for expected in 1..=u32::from(count) {
            if u32::from_be_bytes(*reader.array()?) != expected {
                return Err(KeyringError::Malformed);
            }
            keys.push(ProjectKey::from_bytes(*reader.array()?));
        }
        Self::new(keys).ok_or(KeyringError::Malformed)
    }
}

impl fmt::Debug for EpochKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EpochKeys")
            .field("latest", &self.latest().get())
            .finish_non_exhaustive()
    }
}

/// Reads a body front to back; every shortfall is `Malformed`.
pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn array<const N: usize>(&mut self) -> Result<&'a [u8; N], KeyringError> {
        let (first, rest) = self
            .0
            .split_first_chunk::<N>()
            .ok_or(KeyringError::Malformed)?;
        self.0 = rest;
        Ok(first)
    }

    pub(crate) fn slice(&mut self, length: usize) -> Result<&'a [u8], KeyringError> {
        let (first, rest) = self
            .0
            .split_at_checked(length)
            .ok_or(KeyringError::Malformed)?;
        self.0 = rest;
        Ok(first)
    }

    pub(crate) fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }

    /// No trailing bytes.
    pub(crate) fn finish(&self) -> Result<(), KeyringError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(KeyringError::Malformed)
        }
    }
}
