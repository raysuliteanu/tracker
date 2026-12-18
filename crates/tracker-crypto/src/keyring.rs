//! Keyring records (docs/sync-encryption.md, "Envelope and record types"). The
//! plaintext of a keyring envelope is `record_type[1] || body`.

use std::fmt;

use thiserror::Error;
use zeroize::Zeroizing;

use crate::{EntropyError, KeyEpoch, KeyringKey, ProjectKey, SecureRandom};

const PROJECT_KEY: u8 = 0x01;
const ACCOUNT_IDENTITY: u8 = 0x02;
const PROJECT_KEY_BODY: usize = 16 + 32 + 4 + 32;
const ACCOUNT_IDENTITY_BODY: usize = 16 + 16;

/// One record of the keyring stream. IDs are raw bytes, because this crate
/// does not depend on `tracker-core`.
pub enum KeyringRecord {
    /// The content key of one project at one epoch. A project has one stream
    /// and one key per epoch; keys are never replaced.
    ProjectKey {
        project_id: [u8; 16],
        stream: [u8; 32],
        epoch: KeyEpoch,
        key: ProjectKey,
    },
    /// The account's person ID and Inbox (ADR 0005).
    AccountIdentity {
        person_id: [u8; 16],
        inbox_project_id: [u8; 16],
    },
    /// A type this version does not know. Keep it and skip it; a later version
    /// may understand it.
    Unknown {
        record_type: u8,
        body: Zeroizing<Vec<u8>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum KeyringError {
    /// Not authentic under the keyring key. Stop the stream; never try
    /// another key.
    #[error("the keyring record cannot be opened with the keyring key")]
    Open,
    /// Authentic, but a known type is malformed. This stops sync.
    #[error("the keyring record is malformed")]
    Malformed,
}

impl KeyringRecord {
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes = Zeroizing::new(Vec::new());
        match self {
            Self::ProjectKey {
                project_id,
                stream,
                epoch,
                key,
            } => {
                bytes.push(PROJECT_KEY);
                bytes.extend_from_slice(project_id);
                bytes.extend_from_slice(stream);
                bytes.extend_from_slice(&epoch.get().to_be_bytes());
                bytes.extend_from_slice(key.expose());
            }
            Self::AccountIdentity {
                person_id,
                inbox_project_id,
            } => {
                bytes.push(ACCOUNT_IDENTITY);
                bytes.extend_from_slice(person_id);
                bytes.extend_from_slice(inbox_project_id);
            }
            Self::Unknown { record_type, body } => {
                bytes.push(*record_type);
                bytes.extend_from_slice(body);
            }
        }
        bytes
    }

    pub fn decode(plaintext: &[u8]) -> Result<Self, KeyringError> {
        let (&record_type, body) = plaintext.split_first().ok_or(KeyringError::Malformed)?;
        match record_type {
            PROJECT_KEY => {
                let body: &[u8; PROJECT_KEY_BODY] =
                    body.try_into().map_err(|_| KeyringError::Malformed)?;
                let (project_id, rest) = body
                    .split_first_chunk::<16>()
                    .ok_or(KeyringError::Malformed)?;
                let (stream, rest) = rest
                    .split_first_chunk::<32>()
                    .ok_or(KeyringError::Malformed)?;
                let (epoch, key) = rest
                    .split_first_chunk::<4>()
                    .ok_or(KeyringError::Malformed)?;
                let key: &[u8; 32] = key.try_into().map_err(|_| KeyringError::Malformed)?;
                Ok(Self::ProjectKey {
                    project_id: *project_id,
                    stream: *stream,
                    epoch: KeyEpoch::new(u32::from_be_bytes(*epoch))
                        .ok_or(KeyringError::Malformed)?,
                    key: ProjectKey::from_bytes(*key),
                })
            }
            ACCOUNT_IDENTITY => {
                let body: &[u8; ACCOUNT_IDENTITY_BODY] =
                    body.try_into().map_err(|_| KeyringError::Malformed)?;
                let (person_id, inbox_project_id) = body
                    .split_first_chunk::<16>()
                    .ok_or(KeyringError::Malformed)?;
                Ok(Self::AccountIdentity {
                    person_id: *person_id,
                    inbox_project_id: inbox_project_id
                        .try_into()
                        .map_err(|_| KeyringError::Malformed)?,
                })
            }
            record_type => Ok(Self::Unknown {
                record_type,
                body: Zeroizing::new(body.to_vec()),
            }),
        }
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

    pub fn open(key: &KeyringKey, aad: &[u8], sealed: &[u8]) -> Result<Self, KeyringError> {
        let plaintext = key.open(aad, sealed).map_err(|_| KeyringError::Open)?;
        Self::decode(&plaintext)
    }
}

impl fmt::Debug for KeyringRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProjectKey { epoch, .. } => formatter
                .debug_struct("ProjectKey")
                .field("epoch", &epoch.get())
                .finish_non_exhaustive(),
            Self::AccountIdentity { .. } => formatter.write_str("AccountIdentity"),
            Self::Unknown { record_type, body } => formatter
                .debug_struct("Unknown")
                .field("record_type", record_type)
                .field("body_length", &body.len())
                .finish(),
        }
    }
}
