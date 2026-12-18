//! The sync client. See docs/architecture.md §8 and the sync specifications.

mod engine;
mod enroll;
mod error;
mod keyring;
mod lock;
mod random;
mod relay;
mod secrets;
mod transport;

pub use engine::{PullReport, PushReport, SyncEngine};
pub use enroll::{Enroll, create_account, join_account};
pub use error::SyncError;
pub use keyring::KeyringConflict;
pub use random::OsRandom;
pub use secrets::{
    DeviceSecrets, FileSecretStore, OsSecretStore, SecretBackend, SecretStore, SecretStoreError,
    UnknownBackend,
};
pub use transport::{Method, Request, Response, Transport, TransportError};
