//! The bodies of each op kind: what a project or task create, set, label,
//! dependency or member op carries.

use std::collections::BTreeSet;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    AccountId, OpId, Priority, RankingMode, RecurrenceRule, SyncAccountId, TaskId, TaskStatus,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCreate {
    pub name: String,
    pub owner: AccountId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSet {
    pub name: Option<String>,
    pub owner: Option<AccountId>,
    pub ranking: Option<RankingMode>,
    pub archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCreate {
    pub task: TaskId,
    pub title: String,
    pub notes: Option<String>,
    pub status: TaskStatus,
    pub due: Option<Date>,
    pub priority: Option<Priority>,
    #[serde(default)]
    pub labels: BTreeSet<String>,
    pub assignee: Option<AccountId>,
    pub created: u64,
    pub started: Option<u64>,
    pub completed: Option<u64>,
    pub explicit_position: Option<String>,
    #[serde(default)]
    pub recurrence: Option<RecurrenceRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurrenceChange {
    Set(RecurrenceRule),
    Clear,
}

/// Changes some of a task's fields. `None` leaves a field unchanged; for a
/// field that can be empty, `Some(None)` clears it.
///
/// Version 3 (ADR 0013) leaves unchanged fields out and writes null for a
/// clear. Versions 1 and 2 wrote every field, with null for one that does not
/// change, so a clear was lost; decode them with [`TaskSet::from_legacy`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSet {
    pub task: TaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub notes: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskStatus>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub due: Option<Option<Date>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub priority: Option<Option<Priority>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub assignee: Option<Option<AccountId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub started: Option<Option<u64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub completed: Option<Option<u64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nullable"
    )]
    pub explicit_position: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<RecurrenceChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence_created: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
}

/// A present field, null included, is a change; `default` covers an absent one.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

impl TaskSet {
    pub const fn new(task: TaskId) -> Self {
        Self {
            task,
            title: None,
            notes: None,
            status: None,
            due: None,
            priority: None,
            assignee: None,
            created: None,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: None,
            occurrence_created: None,
            number: None,
        }
    }

    /// Reads a version 1 or 2 body, decoded as version 3: there null meant
    /// unchanged. The clears that `transition()` makes with an open status
    /// were lost that way, so they are restored from the status (ADR 0013).
    pub fn from_legacy(mut self) -> Self {
        for field in [&mut self.started, &mut self.completed] {
            unset_null(field);
        }
        for field in [&mut self.notes, &mut self.explicit_position] {
            unset_null(field);
        }
        unset_null(&mut self.due);
        unset_null(&mut self.priority);
        unset_null(&mut self.assignee);
        if let Some(status) = self.status {
            if matches!(
                status,
                TaskStatus::Pending | TaskStatus::Active | TaskStatus::Waiting
            ) {
                self.completed.get_or_insert(None);
            }
            if status == TaskStatus::Pending {
                self.started.get_or_insert(None);
            }
        }
        self
    }
}

fn unset_null<T>(field: &mut Option<Option<T>>) {
    if matches!(field, Some(None)) {
        *field = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelChange {
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskLabel {
    pub task: TaskId,
    pub label: String,
    pub change: LabelChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    pub task: TaskId,
    pub blocker: TaskId,
}

/// Changes what a project says about one person (sharing design §6.7). An
/// absent field is unchanged; there is no clear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSet {
    pub person: AccountId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<bool>,
}

/// Records that a person was invited to the project as a sync account. It
/// grants nothing: access comes from the roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInvite {
    pub person: AccountId,
    pub account: SyncAccountId,
}

/// Records that the owner removed a person from the project, which the
/// roster did first. Like `member.invite`, it grants and takes away nothing:
/// it is for the activity log, and shows the person as removed until a later
/// `member.invite` adds them again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRemove {
    pub person: AccountId,
    pub account: SyncAccountId,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ObservedRemove<T> {
    pub target: T,
    pub observed_adds: BTreeSet<OpId>,
}
