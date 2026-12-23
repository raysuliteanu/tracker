//! Filtered task queries for `tracker list`, and whether a task is blocked.

use jiff::civil::Date;
use tracker_core::{Priority, ProjectId, Task, TaskId, TaskStatus};

use crate::{Error, Store};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListFilter {
    pub project: Option<ProjectId>,
    pub label: Option<String>,
    pub status: Option<TaskStatus>,
    pub due: Option<Date>,
    pub priority: Option<Priority>,
}

impl Store {
    pub fn is_blocked(&self, task: TaskId) -> Result<bool, Error> {
        let mut statement = self.connection().prepare(
            "SELECT tasks.status
             FROM task_deps
             JOIN tasks ON tasks.id = task_deps.blocker_id
             WHERE task_deps.task_id = ?1 AND task_deps.present = 1",
        )?;
        let statuses = statement.query_map([task.to_string()], |row| row.get::<_, String>(0))?;
        for status in statuses {
            if status?.parse::<TaskStatus>()?.blocks_dependency() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Task>, Error> {
        let view = self.load_summary()?;
        let label = filter.label.as_deref().map(tracker_core::normalize_text);
        Ok(view
            .tasks
            .values()
            .filter(|task| {
                view.projects
                    .get(&task.project)
                    .is_some_and(|project| !project.archived)
            })
            .filter(|task| filter.project.is_none_or(|project| project == task.project))
            .filter(|task| {
                label
                    .as_ref()
                    .is_none_or(|label| task.labels.contains(label))
            })
            .filter(|task| filter.status.is_none_or(|status| status == task.status))
            .filter(|task| filter.due.is_none_or(|due| Some(due) == task.due))
            .filter(|task| {
                filter
                    .priority
                    .is_none_or(|priority| Some(priority) == task.priority)
            })
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use tracker_core::{
        AccountId, ActorId, DeviceId, Hlc, Op, OpId, OpKind, OpMeta, Priority, ProjectCreate,
        ProjectId, TaskCreate, TaskId, TaskStatus, add_dependency, encode_body, parse_due_date,
        remove_dependency,
    };

    use crate::{ListFilter, Store};

    fn store() -> (Store, ProjectId, ProjectId) {
        let temp = tempfile::tempdir().expect("temp directory");
        let path = temp.keep();
        let mut store = Store::open(path.join("tracker.sqlite3")).expect("store should open");
        let inbox = ProjectId::from_bytes([1; 16]);
        let work = ProjectId::from_bytes([2; 16]);
        let archived = ProjectId::from_bytes([3; 16]);
        let device = DeviceId::from_bytes([4; 16]);
        let make_op = |index: u8, project, kind, body: Vec<u8>| Op {
            id: OpId::from_bytes([index; 16]),
            device,
            actor: ActorId::from_bytes([5; 16]),
            hlc: Hlc::new(u64::from(index), 0, device),
            project,
            kind,
            kind_ver: 1,
            body,
        };
        for (index, project, name) in [(1, inbox, "Inbox"), (2, work, "Work"), (3, archived, "Old")]
        {
            let op = make_op(
                index,
                project,
                OpKind::ProjectCreate,
                encode_body(&ProjectCreate {
                    key: None,
                    name: name.to_owned(),
                    owner: AccountId::from_bytes([5; 16]),
                })
                .expect("project should encode"),
            );
            store.commit_local(&op, 1).expect("project should commit");
        }
        let archive = tracker_core::archive_project(
            &store.load_view().expect("projects should load"),
            archived,
            tracker_core::OpMeta {
                id: OpId::from_bytes([4; 16]),
                device,
                actor: ActorId::from_bytes([5; 16]),
                hlc: Hlc::new(4, 0, device),
            },
        )
        .expect("archive command");
        store
            .commit_local(&archive, 1)
            .expect("archive should commit");

        let tasks = [
            (
                10,
                inbox,
                "Alpha",
                TaskStatus::Pending,
                Some("2026-12-14"),
                Some(Priority::High),
                vec!["work", "urgent"],
            ),
            (
                11,
                inbox,
                "Beta",
                TaskStatus::Active,
                Some("2026-12-14"),
                Some(Priority::Medium),
                vec!["home"],
            ),
            (
                12,
                work,
                "Gamma",
                TaskStatus::Done,
                Some("2026-12-15"),
                Some(Priority::High),
                vec!["work"],
            ),
            (13, work, "Delta", TaskStatus::Pending, None, None, vec![]),
            (
                14,
                archived,
                "Hidden",
                TaskStatus::Pending,
                Some("2026-12-14"),
                Some(Priority::High),
                vec!["work"],
            ),
        ];
        for (index, project, title, status, due, priority, labels) in tasks {
            let op = make_op(
                index,
                project,
                OpKind::TaskCreate,
                encode_body(&TaskCreate {
                    number: None,
                    task: TaskId::from_bytes([index; 16]),
                    title: title.to_owned(),
                    notes: None,
                    status,
                    due: due.map(|date| parse_due_date(date).expect("valid fixture date")),
                    priority,
                    labels: labels.into_iter().map(str::to_owned).collect(),
                    assignee: None,
                    created: u64::from(index),
                    started: None,
                    completed: None,
                    explicit_position: None,
                    recurrence: None,
                })
                .expect("task should encode"),
            );
            store.commit_local(&op, 1).expect("task should commit");
        }
        (store, inbox, work)
    }

    fn render(tasks: &[tracker_core::Task]) -> String {
        tasks
            .iter()
            .map(|task| {
                format!(
                    "{:02x} | {} | {:02x} | {} | {} | {} | {}",
                    task.id.as_bytes()[0],
                    task.title,
                    task.project.as_bytes()[0],
                    task.status,
                    task.due.map_or("none".to_owned(), |date| date.to_string()),
                    task.priority.map_or("none", Priority::as_str),
                    task.labels.iter().cloned().collect::<Vec<_>>().join(","),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn blocked_derivation_checks_each_blocker_status_on_demand() {
        let (mut store, _, _) = store();
        let task = TaskId::from_bytes([13; 16]);
        let blocker = TaskId::from_bytes([12; 16]);
        let device = DeviceId::from_bytes([4; 16]);
        let meta = |id| OpMeta {
            id: OpId::from_bytes([id; 16]),
            device,
            actor: ActorId::from_bytes([5; 16]),
            hlc: Hlc::new(u64::from(id), 0, device),
        };
        let dependency = add_dependency(
            &store.load_view().expect("tasks should load"),
            task,
            blocker,
            meta(20),
        )
        .expect("dependency should be valid");
        store
            .commit_local(&dependency, 1)
            .expect("dependency should commit");

        for (status, expected) in [
            (TaskStatus::Pending, true),
            (TaskStatus::Active, true),
            (TaskStatus::Waiting, true),
            (TaskStatus::Done, false),
            (TaskStatus::Cancelled, false),
        ] {
            store
                .connection()
                .execute(
                    "UPDATE tasks SET status = ?1 WHERE id = ?2",
                    rusqlite::params![status.as_str(), blocker.to_string()],
                )
                .expect("blocker status should update");
            assert_eq!(
                store
                    .is_blocked(task)
                    .expect("blocked query should succeed"),
                expected,
                "blocker status {status}"
            );
        }

        let index: String = store
            .connection()
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'task_deps_task'",
                [],
                |row| row.get(0),
            )
            .expect("dependency lookup index should exist");
        assert_eq!(index, "task_deps_task");

        let removal = remove_dependency(
            &store.load_view().expect("tasks should reload"),
            task,
            blocker,
            meta(21),
        )
        .expect("removal should be valid");
        store
            .commit_local(&removal, 1)
            .expect("removal should commit");
        store
            .connection()
            .execute(
                "UPDATE tasks SET status = 'pending' WHERE id = ?1",
                [blocker.to_string()],
            )
            .expect("blocker should be open");
        assert!(
            !store
                .is_blocked(task)
                .expect("removed edge should not block")
        );
    }

    #[test]
    fn list_filter_snapshots() {
        let (store, inbox, work) = store();
        let due = parse_due_date("2026-12-14").expect("valid filter date");
        let cases = [
            (
                "project",
                ListFilter {
                    project: Some(inbox),
                    ..ListFilter::default()
                },
            ),
            (
                "label",
                ListFilter {
                    label: Some("work".to_owned()),
                    ..ListFilter::default()
                },
            ),
            (
                "status",
                ListFilter {
                    status: Some(TaskStatus::Pending),
                    ..ListFilter::default()
                },
            ),
            (
                "due",
                ListFilter {
                    due: Some(due),
                    ..ListFilter::default()
                },
            ),
            (
                "priority",
                ListFilter {
                    priority: Some(Priority::High),
                    ..ListFilter::default()
                },
            ),
            (
                "combined",
                ListFilter {
                    project: Some(work),
                    label: Some("work".to_owned()),
                    status: Some(TaskStatus::Done),
                    due: Some(parse_due_date("2026-12-15").expect("valid combined date")),
                    priority: Some(Priority::High),
                },
            ),
        ];
        for (name, filter) in cases {
            let tasks = store.list(&filter).expect("list query should succeed");
            insta::assert_snapshot!(name, render(&tasks));
        }
    }
}
