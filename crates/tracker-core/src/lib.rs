//! Pure domain types and rules for Tracker.

mod activity;
mod adoption;
mod clock;
mod commands;
mod dates;
mod dependency;
mod fold;
mod id;
mod inbox;
mod moving;
mod naming;
mod op;
mod payload;
mod ranking;
mod recurrence;
mod sorting;
mod transition;
mod validation;
mod view;

pub use activity::{OpBody, decode_op};
pub use adoption::{Adoption, adopt_account, reassign_tasks};
pub use clock::{Hlc, HlcClock};
pub use commands::{
    AddTask, OpMeta, TaskPatch, add_project, add_project_with_key, add_task, archive_project,
    change_status, complete_task, invite_member, remove_member, rename_project, set_label,
    set_member_left, set_member_name, set_ranking_mode, set_task_fields,
};
pub use dates::{DateFormat, parse_date_input, parse_due_date};
pub use dependency::{
    DependencyLink, add_dependency, list_dependencies, open_blockers, remove_dependency,
};
pub use fold::{Entity, affected_entities, apply, decode_body, fold, would_lose};
pub use id::{AccountId, ActorId, DeviceId, OpId, ProjectId, SyncAccountId, TaskId};
pub use inbox::{INBOX_NAME, default_project, ensure_inbox};
pub use moving::{MovedTasks, move_tasks, moved_task_id, moved_to};
pub use naming::{
    TaskNames, alias_is_free, assign_missing_names, derive_alias, name_gives_key, normalize_key,
    normalize_new_key, set_project_key,
};
pub use op::{Op, OpKind, encode_body, is_supported};
pub use payload::{
    Dependency, LabelChange, MemberInvite, MemberRemove, MemberSet, ProjectCreate, ProjectSet,
    RecurrenceChange, TaskCreate, TaskLabel, TaskSet,
};
pub use ranking::{Assignees, Factor, FactorName, RankFilter, RankedTask, rank};
pub use recurrence::{RecurrenceRule, Weekday, next_due_date, occurrence_id, validate_recurrence};
pub use sorting::{TaskSort, sort_tasks};
pub use transition::{TaskState, transition};
pub use validation::{
    LABELS_MAX_PER_TASK, fold_name, normalize_display_name, normalize_label,
    normalize_project_name, normalize_text, normalize_title, validate_label_count, validate_notes,
};
pub use view::{
    DependencyRegister, FieldMeta, FieldValue, Invitation, LabelRegister, Person, PersonField,
    Priority, Project, ProjectField, RankingMode, Stamp, Task, TaskField, TaskStatus,
    VersionedValue, View,
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("failed to decode operation CBOR: {0}")]
    CborDecode(#[from] ciborium::de::Error<std::io::Error>),
    #[error("failed to encode operation CBOR: {0}")]
    CborEncode(#[from] ciborium::ser::Error<std::io::Error>),
    #[error("received op is invalid: {0}")]
    InvalidReceivedOp(&'static str),
    #[error("logical clock counter overflow")]
    ClockOverflow,
    #[error("cannot change task status from {current} to {target}")]
    InvalidTransition {
        current: TaskStatus,
        target: TaskStatus,
    },
    #[error("project {0} was not found")]
    ProjectNotFound(ProjectId),
    #[error("project {0} is archived")]
    ProjectArchived(ProjectId),
    #[error("project {0} already exists")]
    ProjectAlreadyExists(ProjectId),
    #[error("project key {0} is or was used by another project")]
    ProjectKeyTaken(String),
    #[error("project name {name:?} is already used by project {}", .key.as_deref().map_or_else(|| .project.to_string(), str::to_owned))]
    ProjectNameTaken {
        name: String,
        /// The project that has the name, and its key.
        project: ProjectId,
        key: Option<String>,
    },
    #[error("task {0} was not found")]
    TaskNotFound(TaskId),
    #[error("task {task} is {status}; only open tasks can be moved")]
    TaskNotOpen { task: TaskId, status: TaskStatus },
    #[error("task {task} was already moved there as {copy}")]
    TaskAlreadyMoved { task: TaskId, copy: TaskId },
    #[error("task {0} already exists")]
    TaskAlreadyExists(TaskId),
    #[error("tasks {task} and {blocker} belong to different projects")]
    CrossProjectDependency { task: TaskId, blocker: TaskId },
    #[error("dependency would create a cycle: {}", format_task_cycle(.cycle))]
    DependencyCycle { cycle: Vec<TaskId> },
    #[error("invalid {field}: {reason}")]
    InvalidField { field: &'static str, reason: String },
}

fn format_task_cycle(cycle: &[TaskId]) -> String {
    cycle
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> ")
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
