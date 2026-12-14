//! SQLite persistence for Tracker.

mod log;
mod path;
mod store;

pub use log::Origin;
pub use path::StorePaths;
pub use store::Store;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("could not determine the user's data directory")]
    HomeNotFound,
    #[error("database operation failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0} is outside SQLite's integer range")]
    ValueOutOfRange(&'static str),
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
