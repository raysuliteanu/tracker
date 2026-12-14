//! SQLite persistence for Tracker.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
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
