//! Pure domain types and rules for Tracker.

mod clock;
mod id;

pub use clock::{Hlc, HlcClock};
pub use id::{AccountId, ActorId, DeviceId, OpId, ProjectId, TaskId};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("logical clock counter overflow")]
    ClockOverflow,
    #[error("invalid {field}: {reason}")]
    InvalidField { field: &'static str, reason: String },
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn error_message_is_readable() {
        let error = Error::InvalidField {
            field: "title",
            reason: "must not be empty".to_owned(),
        };

        assert_eq!(error.to_string(), "invalid title: must not be empty");
    }
}
