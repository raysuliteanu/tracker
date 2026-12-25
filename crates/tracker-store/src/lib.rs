//! SQLite persistence for Tracker.

mod activity;
mod devices;
mod envelope_digests;
mod identity;
mod log;
mod path;
mod query;
mod search;
mod sharing;
mod store;
mod sync;
mod view;
mod write;

pub use activity::{ActivityChange, ActivityEntity, ActivityRecord};
pub use devices::{
    DeviceChange, DeviceChangeIntent, DeviceListEntryRecord, DeviceListRecord, OwnDeviceState,
};
pub use envelope_digests::{DigestRead, EnvelopeSigner, OwnEnvelope};
pub use log::{Origin, StoredOp};
pub use path::StorePaths;
pub use query::ListFilter;
pub use sharing::{
    DeviceRecord, IncomingInvitation, IncomingState, InvitationStep, KeyBundleRecord,
    MembershipRange, OutgoingInvitation, OutgoingKeyUpdate, OutgoingRemoval, Reapplied, RejectedAs,
    Rejudged, RemovalStep, RemovedProject, RosterEntryRecord, RosterMember, RosterRecord,
    SharedPerson, SharedProject, SharedRole, Signer, Uploader,
};
pub use store::Store;
pub use sync::{
    Enrollment, EnrollmentState, KeyringEntry, OutboxEntry, Pulled, PulledPage, PulledRecord,
    RejectedRecord, StreamCursor, StreamKind, SyncStatus,
};
pub use write::WriteTransaction;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("could not determine the user's data directory")]
    HomeNotFound,
    #[error("{0}")]
    Config(String),
    #[error("domain operation failed: {0}")]
    Core(#[from] tracker_core::Error),
    #[error("invalid stored ID: {0}")]
    InvalidId(#[from] uuid::Error),
    #[error("invalid stored JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("database operation failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0} is outside SQLite's integer range")]
    ValueOutOfRange(&'static str),
    #[error("invalid stored view value for {0}")]
    InvalidViewValue(&'static str),
    #[error("this store is already enrolled in a different sync account")]
    EnrollmentConflict,
    #[error("op {0} is already in the log with other contents")]
    OpConflict(tracker_core::OpId),
    #[error(
        "op {0} may have been sent to the relay under this store's former person ID, so joining cannot replace that ID as its actor"
    )]
    ActorAlreadySent(tracker_core::OpId),
    #[error("this store is not enrolled in sync")]
    NotEnrolled,
    #[error("roster entry {0} differs from the verified entry at that index")]
    RosterConflict(u64),
    #[error("roster entry {0} does not fit the verified roster")]
    RosterRecord(u64),
    #[error("roster entry {found} does not follow the verified head; expected {expected}")]
    RosterGap { expected: u64, found: u64 },
    #[error("the key bundle does not extend the one this store verified")]
    KeyBundleNotExtended,
    #[error("the device is already stored with another key")]
    DeviceConflict,
    #[error("a pulled op of a shared project has no signer")]
    UnsignedSharedOp,
    #[error("no such outgoing invitation")]
    InvitationNotFound,
    #[error("an invitation cannot go back to an earlier step")]
    InvitationStep,
    #[error("the verified roster holds no cut of epoch {0}")]
    NoCut(u32),
    #[error("the manifest does not match the verified cut of epoch {0}")]
    CutManifest(u32),
    #[error("another removal from this project is not finished")]
    RemovalInProgress,
    #[error("no such removal")]
    RemovalNotFound,
    #[error("a removal cannot go back to an earlier step")]
    RemovalStep,
    #[error("another key update is saved for this member and epoch")]
    KeyUpdateConflict,
    #[error("device list entry {0} differs from the verified entry at that index")]
    DeviceListConflict(u64),
    #[error("device list entry {0} does not fit the verified device list")]
    DeviceListRecord(u64),
    #[error("device list entry {found} does not follow the verified head; expected {expected}")]
    DeviceListGap { expected: u64, found: u64 },
    #[error("the device list is stored under another account key")]
    DeviceListKey,
    #[error("the verified device list has not removed this device")]
    NoDeviceRemoval,
    #[error("the verified device list has neither removed nor retired this device")]
    DeviceStillListed,
    #[error("the manifest does not match the device list's removal of the device")]
    DeviceManifest,
    #[error("the verified roster holds no device cut for this account and device")]
    NoDeviceCut,
    #[error("the manifest does not match the roster's device cut")]
    DeviceCutManifest,
    #[error(
        "a device retires only itself and is removed only by another, and one change at a time"
    )]
    DeviceChange,
    #[error("unsupported schema version {found}; latest supported version is {supported}")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn error_message_is_readable() {
        let error = Error::UnsupportedSchemaVersion {
            found: 2,
            supported: 1,
        };

        assert_eq!(
            error.to_string(),
            "unsupported schema version 2; latest supported version is 1"
        );
    }
}
