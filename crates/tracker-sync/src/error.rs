//! Sync errors: an unreachable or misbehaving relay, a rejected request,
//! enrollment and secret problems, a relay behind this device (fixed by
//! `tracker sync repair`), and failures of the local store or lock.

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
    #[error(
        "the relay refused the request with status {status}: {code:?}{}",
        request_id.as_deref().map(|id| format!(" (relay request {id})")).unwrap_or_default()
    )]
    Rejected {
        status: u16,
        code: ErrorCode,
        index: Option<u64>,
        retry_after: Option<u64>,
        /// The relay's ID for the request, which its operator can find in
        /// the relay's log.
        request_id: Option<String>,
    },
    /// The relay refused a session proof from this enrolled device. It
    /// answers alike for an unknown device or account and a bad proof, so
    /// the device infers the likely cause: the relay lost it, as after a
    /// restore. A relay configured for another origin than the one the
    /// device signs for is refused the same way, and repair cannot fix it.
    #[error(
        "the relay refused this device's sign-in, most likely because it lost this device or its account, as after a restore from an older backup; run tracker sync repair. If repair is refused too, the relay may be set up for another origin than {origin}{}",
        request_id.as_deref().map(|id| format!(" (relay request {id})")).unwrap_or_default()
    )]
    SignInRefused {
        origin: String,
        request_id: Option<String>,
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
