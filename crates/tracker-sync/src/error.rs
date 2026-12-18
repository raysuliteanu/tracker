use thiserror::Error;
use tracker_crypto::EntropyError;
use tracker_proto::ErrorCode;

use crate::{SecretStoreError, TransportError};

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("the relay cannot be reached: {0}")]
    Offline(String),
    #[error("the connection to the relay failed: {0}")]
    Connection(String),
    /// The relay answered with a protocol error.
    #[error("the relay refused the request: {code:?}")]
    Rejected {
        status: u16,
        code: ErrorCode,
        index: Option<u64>,
        retry_after: Option<u64>,
    },
    #[error("the relay's response breaks the protocol: {0}")]
    InvalidResponse(String),
    /// The relay returned account or keyring IDs other than the phrase's.
    #[error("the relay reported another account than the recovery phrase's")]
    IdentityMismatch,
    #[error("this store is already enrolled in another sync account or relay")]
    AlreadyEnrolled,
    #[error("sync is not enabled for this store")]
    NotEnrolled,
    #[error("the device keys for this store are missing or belong to another account")]
    SecretsMissing,
    /// A record that is not authentic: bad signature or certificate, wrong
    /// stream, or a sequence gap. The stream stops and keeps its cursor.
    #[error("the relay returned a record that is not authentic: {0}")]
    RelayFault(String),
    /// The relay holds less than this store already pulled, as after a
    /// restore from a backup. `tracker sync repair` fixes it.
    #[error("the relay has lost records that this device already has; run tracker sync repair")]
    RelayBehind,
    /// The keyring breaks its rules. Sync stops, because continuing could
    /// encrypt under the wrong key.
    #[error("the keyring is inconsistent: {0}")]
    Keyring(String),
    /// An authentic record that this device cannot apply, such as one that
    /// does not decrypt under its epoch's key or claims another project.
    #[error("a record cannot be applied: {0}")]
    Unapplicable(String),
    #[error("another sync is running for this store")]
    Busy,
    #[error(transparent)]
    Store(#[from] tracker_store::Error),
    #[error(transparent)]
    Secrets(#[from] SecretStoreError),
    #[error(transparent)]
    Entropy(#[from] EntropyError),
    #[error("could not use the sync lock: {0}")]
    Lock(#[from] std::io::Error),
}

impl From<TransportError> for SyncError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::Offline(detail) => Self::Offline(detail),
            TransportError::Connection(detail) => Self::Connection(detail),
        }
    }
}
