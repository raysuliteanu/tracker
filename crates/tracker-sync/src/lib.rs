//! The sync client. See docs/architecture.md §8 and the sync specifications.

mod secrets;

pub use secrets::{
    DeviceSecrets, FileSecretStore, OsSecretStore, SecretBackend, SecretStore, SecretStoreError,
    UnknownBackend,
};
