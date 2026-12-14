//! Pure domain types and rules for Tracker.

mod clock;
mod id;
mod op;
mod view;

pub use clock::{Hlc, HlcClock};
pub use id::{AccountId, ActorId, DeviceId, OpId, ProjectId, TaskId};
pub use op::{Op, OpKind};
pub use view::{Priority, Project, RankingMode, Task, TaskStatus, View};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("failed to decode operation CBOR: {0}")]
    CborDecode(#[from] ciborium::de::Error<std::io::Error>),
    #[error("failed to encode operation CBOR: {0}")]
    CborEncode(#[from] ciborium::ser::Error<std::io::Error>),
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
