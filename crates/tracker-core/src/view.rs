//! The view the fold builds: projects, tasks, dependencies and people, with each
//! field's register so a later op can be compared against it.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{AccountId, Hlc, OpId, ProjectId, RecurrenceRule, SyncAccountId, TaskId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RankingMode {
    Computed,
    Explicit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    Medium,
    High,
}

impl Priority {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Active,
    Waiting,
    Done,
    Cancelled,
}

impl TaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn blocks_dependency(self) -> bool {
        matches!(self, Self::Pending | Self::Active | Self::Waiting)
    }
}

impl std::fmt::Display for TaskStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub owner: AccountId,
    pub ranking: RankingMode,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub project: ProjectId,
    pub title: String,
    pub notes: Option<String>,
    pub status: TaskStatus,
    pub due: Option<Date>,
    pub priority: Option<Priority>,
    pub labels: BTreeSet<String>,
    pub assignee: Option<AccountId>,
    pub created: u64,
    pub started: Option<u64>,
    pub completed: Option<u64>,
    pub explicit_position: Option<String>,
    pub recurrence: Option<RecurrenceRule>,
    pub occurrence_created: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
}

/// What a project's ops say about one person (sharing design §6.7). Who may
/// read or write the project is the roster's business, not this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub project: ProjectId,
    pub id: AccountId,
    pub name: Option<String>,
    pub left: bool,
    /// Whether the owner removed them, by a `member.remove` that no later
    /// `member.invite` follows.
    #[serde(default)]
    pub removed: bool,
    /// The earliest `member.invite` for this person.
    pub invited: Option<Invitation>,
    /// The earliest `member.set` for this person, which is when they accepted.
    pub accepted: Option<Stamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    pub account: SyncAccountId,
    pub stamp: Stamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Stamp {
    pub hlc: Hlc,
    pub op: OpId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldValue {
    Text(String),
    Status(TaskStatus),
    Date(Date),
    Priority(Priority),
    Account(AccountId),
    Timestamp(u64),
    Recurrence(RecurrenceRule),
    TaskRef(TaskId),
    Ranking(RankingMode),
    Number(u32),
    Bool(bool),
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionedValue {
    pub stamp: Stamp,
    pub value: FieldValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldMeta {
    pub winner: VersionedValue,
    pub superseded: Vec<VersionedValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectField {
    Name,
    Owner,
    Ranking,
    Archived,
    Key,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskField {
    Title,
    Notes,
    Status,
    Due,
    Priority,
    Assignee,
    Created,
    Started,
    Completed,
    ExplicitPosition,
    Recurrence,
    OccurrenceCreated,
    Number,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonField {
    Name,
    Left,
    Removed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRegister {
    pub adds: BTreeSet<Stamp>,
    pub legacy_removed: Option<Stamp>,
    pub removed_adds: BTreeSet<OpId>,
    /// Adds made by `task.create`. Every create of one task describes the same
    /// label, so removing any of them removes all of them.
    pub initial_adds: BTreeSet<OpId>,
}

impl LabelRegister {
    fn is_removed(&self, add: &Stamp) -> bool {
        self.removed_adds.contains(&add.op)
            || self
                .legacy_removed
                .is_some_and(|remove| add.hlc < remove.hlc)
    }

    fn live_adds(&self) -> impl Iterator<Item = &Stamp> {
        let initial_removed = self
            .adds
            .iter()
            .any(|add| self.initial_adds.contains(&add.op) && self.is_removed(add));
        self.adds.iter().filter(move |add| {
            !self.is_removed(add) && !(initial_removed && self.initial_adds.contains(&add.op))
        })
    }

    pub(crate) fn observed_adds(&self) -> impl Iterator<Item = OpId> {
        self.live_adds().map(|add| add.op)
    }

    pub fn is_present(&self) -> bool {
        self.live_adds().next().is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyRegister {
    pub membership: LabelRegister,
    pub dropped: BTreeSet<Stamp>,
}

impl DependencyRegister {
    pub fn is_present(&self) -> bool {
        self.membership
            .live_adds()
            .any(|add| !self.dropped.contains(add))
    }

    pub fn is_dropped(&self) -> bool {
        !self.is_present()
            && self
                .membership
                .live_adds()
                .any(|add| self.dropped.contains(add))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub projects: BTreeMap<ProjectId, Project>,
    pub tasks: BTreeMap<TaskId, Task>,
    pub project_meta: BTreeMap<(ProjectId, ProjectField), FieldMeta>,
    pub task_meta: BTreeMap<(TaskId, TaskField), FieldMeta>,
    pub labels: BTreeMap<(TaskId, String), LabelRegister>,
    pub dependencies: BTreeMap<(TaskId, TaskId), DependencyRegister>,
    /// Project keys and task numbers that were replaced but still find the task.
    pub former_keys: BTreeMap<ProjectId, BTreeSet<String>>,
    pub former_numbers: BTreeMap<TaskId, BTreeSet<u32>>,
    pub people: BTreeMap<(ProjectId, AccountId), Person>,
    pub person_meta: BTreeMap<(ProjectId, AccountId, PersonField), FieldMeta>,
    /// Who created each task: the actor of its first `task.create` in fold
    /// order. Derived, since no op names a creator, and kept beside the task
    /// rather than in it, so a task's state stays what its ops set and the
    /// state export does not change.
    pub creators: BTreeMap<TaskId, AccountId>,
}

impl View {
    /// Who created `task`; `None` only for a task the view does not hold.
    pub fn creator(&self, task: TaskId) -> Option<AccountId> {
        self.creators.get(&task).copied()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use jiff::civil::date;

    use crate::{AccountId, ProjectId, TaskId};

    use super::{Priority, Project, RankingMode, Task, TaskStatus, View};

    #[test]
    fn view_types_can_be_constructed() {
        let project_id = ProjectId::from_bytes([1; 16]);
        let task_id = TaskId::from_bytes([2; 16]);
        let project = Project {
            key: None,
            id: project_id,
            name: "Inbox".to_owned(),
            owner: AccountId::from_bytes([3; 16]),
            ranking: RankingMode::Computed,
            archived: false,
        };
        let task = Task {
            number: None,
            id: task_id,
            project: project_id,
            title: "Write tests".to_owned(),
            notes: None,
            status: TaskStatus::Pending,
            due: Some(date(2026, 12, 14)),
            priority: Some(Priority::High),
            labels: BTreeSet::from(["work".to_owned()]),
            assignee: None,
            created: 100,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: None,
            occurrence_created: None,
        };

        let view = View {
            projects: BTreeMap::from([(project_id, project)]),
            tasks: BTreeMap::from([(task_id, task)]),
            ..View::default()
        };

        assert_eq!(view.projects.len(), 1);
        assert_eq!(view.tasks.len(), 1);
    }
}
