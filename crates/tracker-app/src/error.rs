//! Errors about what the user asked for (usage, not found, conflict, sync),
//! their CLI exit codes, and rewriting core errors to name tasks and projects
//! instead of IDs.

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
                    | tracker_core::Error::ProjectNameTaken { .. }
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

/// Rewrites a core error that names tasks or projects by ID, using their
/// names and titles instead (TRK-130). The exit code stays the same.
pub fn with_names(
    error: anyhow::Error,
    view: &tracker_core::View,
    aliases: &crate::ids::Aliases,
) -> anyhow::Error {
    use tracker_core::Error as Core;
    let Some(core) = error.downcast_ref::<Core>() else {
        return error;
    };
    let names = crate::ids::DisplayIds::new(view, aliases);
    let task = |id: &tracker_core::TaskId| match view.tasks.get(id) {
        Some(task) => format!("{} {}", names.get(*id), task.title),
        None => id.to_string(),
    };
    let project = |id: &tracker_core::ProjectId| match view.projects.get(id) {
        Some(project) => match crate::ids::shown_key(project, aliases) {
            Some(key) => format!("{key} {}", project.name),
            None => project.name.clone(),
        },
        None => id.to_string(),
    };
    let message = match core {
        Core::ProjectArchived(id) => format!("project {} is archived", project(id)),
        Core::ProjectNameTaken {
            name, project: id, ..
        } => {
            format!(
                "project name {name:?} is already used by project {}",
                project(id)
            )
        }
        Core::TaskNotOpen { task: id, status } => {
            format!("{} is {status}; only open tasks can be moved", task(id))
        }
        Core::TaskAlreadyMoved { task: id, copy } => {
            format!("{} was already moved there as {}", task(id), task(copy))
        }
        Core::CrossProjectDependency { task: id, blocker } => format!(
            "{} and {} belong to different projects",
            task(id),
            task(blocker)
        ),
        Core::DependencyCycle { cycle } => format!(
            "dependency would create a cycle: {}",
            cycle
                .iter()
                .map(|id| names.get(*id))
                .collect::<Vec<_>>()
                .join(" -> ")
        ),
        _ => return error,
    };
    // Every rewritten error is a conflict (exit code 4), as before.
    AppError::conflict(message).into()
}
