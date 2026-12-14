use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{AccountId, ProjectId, TaskId};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Active,
    Waiting,
    Done,
    Cancelled,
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub projects: BTreeMap<ProjectId, Project>,
    pub tasks: BTreeMap<TaskId, Task>,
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
        };

        let view = View {
            projects: BTreeMap::from([(project_id, project)]),
            tasks: BTreeMap::from([(task_id, task)]),
        };

        assert_eq!(view.projects.len(), 1);
        assert_eq!(view.tasks.len(), 1);
    }
}
