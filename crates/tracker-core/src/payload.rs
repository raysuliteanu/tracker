//! The bodies of each op kind: what a project or task create, set, label or
//! dependency op carries.

use std::collections::BTreeSet;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{AccountId, OpId, Priority, RankingMode, RecurrenceRule, TaskId, TaskStatus};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSet {
    pub task: TaskId,
    pub title: Option<String>,
    pub notes: Option<Option<String>>,
    pub status: Option<TaskStatus>,
    pub due: Option<Option<Date>>,
    pub priority: Option<Option<Priority>>,
    pub assignee: Option<Option<AccountId>>,
    pub created: Option<u64>,
    pub started: Option<Option<u64>>,
    pub completed: Option<Option<u64>>,
    pub explicit_position: Option<Option<String>>,
    #[serde(default)]
    pub recurrence: Option<RecurrenceChange>,
    #[serde(default)]
    pub occurrence_created: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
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

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ObservedRemove<T> {
    pub target: T,
    pub observed_adds: BTreeSet<OpId>,
}
