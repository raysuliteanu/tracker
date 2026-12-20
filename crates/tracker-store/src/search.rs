//! Full-text search over task titles and notes, for `tracker find`.

use std::collections::BTreeMap;

use tracker_core::{ProjectId, Task, TaskId};
use uuid::Uuid;

use crate::{Error, Store};

impl Store {
    pub fn find(&self, text: &str, project: Option<ProjectId>) -> Result<Vec<Task>, Error> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let phrase = format!("\"{}\"", text.replace('"', "\"\""));
        let mut statement = self
            .connection()
            .prepare("SELECT id FROM task_fts WHERE task_fts MATCH ?1 ORDER BY rank")?;
        let rows = statement.query_map([phrase], |row| row.get::<_, String>(0))?;
        let ids = rows
            .map(|id| {
                id.map_err(Error::from)
                    .and_then(|id| Uuid::parse_str(&id).map(TaskId::from).map_err(Error::from))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let view = self.load_summary()?;
        let tasks: BTreeMap<_, _> = view.tasks.into_iter().collect();
        Ok(ids
            .into_iter()
            .filter_map(|id| tasks.get(&id).cloned())
            .filter(|task| project.is_none_or(|project| project == task.project))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tracker_core::{
        AccountId, ActorId, DeviceId, Hlc, OpId, OpMeta, ProjectId, TaskId, TaskPatch, add_project,
        add_task, set_task_fields,
    };

    use crate::Store;

    #[test]
    fn search_finds_titles_and_notes_and_rebuilds() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        let project = ProjectId::from_bytes([1; 16]);
        let first = TaskId::from_bytes([2; 16]);
        let second = TaskId::from_bytes([3; 16]);
        let meta = |id: u8| {
            let device = DeviceId::from_bytes([4; 16]);
            OpMeta {
                id: OpId::from_bytes([id; 16]),
                device,
                actor: ActorId::from_bytes([5; 16]),
                hlc: Hlc::new(u64::from(id), 0, device),
            }
        };
        let create = add_project(
            &store.load_view().expect("empty view"),
            project,
            "Inbox".to_owned(),
            AccountId::from_bytes([5; 16]),
            meta(1),
        )
        .expect("project command");
        store
            .commit_local(&create, 1)
            .expect("project should commit");
        for (index, task, title, notes) in [
            (2, first, "Needle title", None),
            (3, second, "Other title", Some("a needle in notes")),
        ] {
            let op = add_task(
                &store.load_view().expect("view should load"),
                tracker_core::AddTask {
                    project,
                    task,
                    title: title.to_owned(),
                    notes: notes.map(str::to_owned),
                    due: None,
                    priority: None,
                    labels: BTreeSet::new(),
                    assignee: None,
                    created: u64::from(index),
                    recurrence: None,
                },
                meta(index),
            )
            .expect("task command");
            store.commit_local(&op, 1).expect("task should commit");
        }
        assert_eq!(
            store
                .find("needle", None)
                .expect("search should succeed")
                .len(),
            2
        );
        assert!(
            store
                .find("absent", None)
                .expect("search should succeed")
                .is_empty()
        );

        let patch = set_task_fields(
            &store.load_view().expect("view should load"),
            first,
            TaskPatch {
                title: Some("Changed".to_owned()),
                ..TaskPatch::default()
            },
            meta(4),
        )
        .expect("patch command");
        store.commit_local(&patch, 1).expect("patch should commit");
        assert_eq!(
            store
                .find("needle", None)
                .expect("updated search should succeed")
                .len(),
            1
        );

        store.rebuild().expect("rebuild should succeed");
        assert_eq!(
            store
                .find("needle", None)
                .expect("rebuilt search should succeed")
                .len(),
            1
        );
        let mut create_stmt = store
            .connection()
            .prepare("SELECT COUNT(*) FROM ops")
            .expect("ops query");
        let count: i64 = create_stmt
            .query_row([], |row| row.get(0))
            .expect("ops should remain");
        assert_eq!(count, 4);
    }
}
