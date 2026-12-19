//! SQLite persistence for Tracker.

mod activity;
mod identity;
mod log;
mod path;
mod query;
mod search;
mod store;
mod sync;
mod view;
mod write;

pub use activity::{ActivityChange, ActivityEntity, ActivityRecord};
pub use log::{Origin, StoredOp};
pub use path::StorePaths;
pub use query::ListFilter;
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
    #[error("this store is not enrolled in sync")]
    NotEnrolled,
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
