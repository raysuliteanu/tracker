use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{AccountId, Hlc, OpId, ProjectId, RecurrenceRule, TaskId};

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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRegister {
    pub added: Option<Stamp>,
    pub removed: Option<Stamp>,
}

impl LabelRegister {
    pub fn is_present(&self) -> bool {
        match (self.added, self.removed) {
            (Some(added), Some(removed)) => added.hlc >= removed.hlc,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyRegister {
    pub added: Option<Stamp>,
    pub removed: Option<Stamp>,
    #[serde(default)]
    pub dropped: Option<Stamp>,
}

impl DependencyRegister {
    pub fn is_present(&self) -> bool {
        let added_wins = match (self.added, self.removed) {
            (Some(added), Some(removed)) => added.hlc >= removed.hlc,
            (Some(_), None) => true,
            (None, _) => false,
        };
        added_wins
            && self
                .dropped
                .is_none_or(|dropped| self.added.is_some_and(|added| added > dropped))
    }

    pub fn is_dropped(&self) -> bool {
        self.added.is_some() && self.added == self.dropped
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
            id: project_id,
            name: "Inbox".to_owned(),
            owner: AccountId::from_bytes([3; 16]),
            ranking: RankingMode::Computed,
            archived: false,
        };
        let task = Task {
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
