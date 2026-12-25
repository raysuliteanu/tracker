//! The sync client. See docs/architecture.md §8 and the sync specifications.

mod check;
mod daemon;
mod engine;
mod enroll;
mod error;
mod http;
mod ipc;
mod keyring;
mod lock;
mod random;
mod relay;
mod secrets;
mod transport;

pub use check::{PROTOCOL_VERSION, RelayInfo, check_sign_in, relay_info};
pub use daemon::{
    DaemonSettings, SyncOutcome, run_daemon, run_daemon_with_wake, stream_fault_message, sync_once,
};
#[cfg(feature = "sharing")]
pub use engine::{
    AcceptError, Accepted, AccountListOutcome, AccountListRepair, BundleError, DeviceCutRef,
    DisplacedOp, InvitationOutcome, InvitationRef, InvitationSummary, KeyUpdateFault, Left,
    PendingInvitation, ProjectRoster, PublishedBundle, ReceivedInvitation, RegisteredDevice,
    RemovalOutcome, RepairReport, RosterFault, RosterPerson, SenderCheck, SharedRepair,
    SharedRepairOutcome, SharingError, SharingReport, UnrecoverableOp, VerifiedBundle,
    WaitingAccount,
};
pub use engine::{
    DeviceChanges, DeviceListRepair, DeviceRemoval, PullReport, PushReport, Retirement, SyncEngine,
    TooLarge,
};
pub use enroll::{Enroll, create_account, join_account};
pub use error::{DeviceListRepairStop, SyncError};
pub use http::HttpTransport;
pub use ipc::{IpcServer, Wake, ask_daemon_to_stop, daemon_version, wake_daemon};
#[cfg(feature = "sharing")]
pub use keyring::SkippedRecord;
pub use lock::{DaemonLock, daemon_pid, signal_daemon_stop};
// Types the CLI needs, which may depend only on core, store and sync.
pub use keyring::KeyringConflict;
pub use random::OsRandom;
pub use secrets::{
    DeviceSecrets, FileSecretStore, OsSecretStore, SecretBackend, SecretStore, SecretStoreError,
    UnknownBackend,
};
pub use tracker_crypto::RecoveryPhrase;
#[cfg(feature = "sharing")]
pub use tracker_proto::{InvalidRosterEntry, InvalidShareCode, ShareCode};
pub use tracker_proto::{InviteCode, Origin};
#[cfg(feature = "sharing")]
pub use tracker_store::{IncomingState, InvitationStep, RemovalStep, RemovedProject};
pub use transport::{Method, Request, Response, Transport, TransportError};

/// The share code of an account as the store records it, for commands that
/// read a roster from the store.
#[cfg(feature = "sharing")]
pub fn share_code(account: tracker_core::SyncAccountId) -> ShareCode {
    ShareCode::from(tracker_proto::SyncAccountId::from_bytes(
        *account.as_bytes(),
    ))
}
