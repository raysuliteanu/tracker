use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Sync(String),
}

impl AppError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    pub fn exit_code(error: &anyhow::Error) -> i32 {
        match error.downcast_ref::<Self>() {
            Some(Self::Usage(_)) => 2,
            Some(Self::NotFound(_)) => 3,
            Some(Self::Conflict(_)) => 4,
            Some(Self::Sync(_)) => 5,
            None => match error.downcast_ref::<tracker_core::Error>() {
                Some(
                    tracker_core::Error::ProjectNotFound(_) | tracker_core::Error::TaskNotFound(_),
                ) => 3,
                Some(
                    tracker_core::Error::InvalidTransition { .. }
                    | tracker_core::Error::ProjectArchived(_)
                    | tracker_core::Error::ProjectAlreadyExists(_)
                    | tracker_core::Error::ProjectKeyTaken(_)
                    | tracker_core::Error::TaskAlreadyExists(_)
                    | tracker_core::Error::TaskNotOpen { .. }
                    | tracker_core::Error::TaskAlreadyMoved { .. }
                    | tracker_core::Error::CrossProjectDependency { .. }
                    | tracker_core::Error::DependencyCycle { .. },
                ) => 4,
                Some(tracker_core::Error::InvalidField { .. }) => 2,
                _ => 1,
            },
        }
    }
}
