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
