//! Moving tasks between projects by copy and close (ADR 0006): each moved
//! task gets a new ID in the target project, and the original records where it
//! went.

use std::collections::BTreeMap;

use crate::commands::{get_project, get_task, named_operation, operation};
use crate::naming::next_number;
use crate::{
    Dependency, Error, Op, OpKind, OpMeta, ProjectId, Task, TaskCreate, TaskId, TaskStatus, View,
    change_status,
};

/// The operations that move tasks, and what the move could not keep.
#[derive(Debug, Default)]
pub struct MovedTasks {
    pub ops: Vec<Op>,
    /// Each original task and its copy in the target project.
    pub moved: Vec<(TaskId, TaskId)>,
    /// Dependencies on open tasks that stay behind, as `(task, blocker)`.
    pub lost_dependencies: Vec<(TaskId, TaskId)>,
}

/// Derives the ID of a task's copy, so the same move on two devices makes one task.
pub fn moved_task_id(task: TaskId, target: ProjectId) -> TaskId {
    TaskId::from(uuid::Uuid::new_v5(&task.into_uuid(), target.as_bytes()))
}

/// Finds the copies that a task was moved to.
pub fn moved_to(view: &View, task: TaskId) -> Vec<&Task> {
    view.projects
        .keys()
        .filter_map(|project| view.tasks.get(&moved_task_id(task, *project)))
        .collect()
}

/// Copies open tasks to another project and cancels the originals. A project is
/// its own op stream, so a task cannot change project in place.
pub fn move_tasks<E: From<Error>>(
    view: &View,
    tasks: &[TaskId],
    target: ProjectId,
    now_ms: u64,
    mut next_meta: impl FnMut() -> Result<OpMeta, E>,
) -> Result<MovedTasks, E> {
    if get_project(view, target)?.archived {
        return Err(Error::ProjectArchived(target).into());
    }
    let moved: BTreeMap<_, _> = tasks
        .iter()
        .map(|task| (*task, moved_task_id(*task, target)))
        .collect();
    let mut result = MovedTasks::default();
    let first_number = next_number(view, target);

    for ((&task, &copy), number) in moved.iter().zip(first_number..) {
        let current = get_task(view, task)?;
        if current.project == target {
            return Err(Error::InvalidField {
                field: "project",
                reason: format!("task {task} is already in that project"),
            }
            .into());
        }
        if !current.status.blocks_dependency() {
            return Err(Error::TaskNotOpen {
                task,
                status: current.status,
            }
            .into());
        }
        if view.tasks.contains_key(&copy) {
            return Err(Error::TaskAlreadyMoved { task, copy }.into());
        }
        // A reopened recurring task already has a successor that repeats.
        let has_successor = current
            .occurrence_created
            .is_some_and(|child| view.tasks.contains_key(&child));
        result.ops.push(named_operation(
            next_meta()?,
            target,
            OpKind::TaskCreate,
            &TaskCreate {
                number: Some(number),
                task: copy,
                title: current.title.clone(),
                notes: current.notes.clone(),
                status: current.status,
                due: current.due,
                priority: current.priority,
                labels: current.labels.clone(),
                assignee: current.assignee,
                created: current.created,
                started: current.started,
                completed: None,
                explicit_position: None,
                recurrence: current.recurrence.clone().filter(|_| !has_successor),
            },
        )?);
        result.moved.push((task, copy));
    }

    let is_open = |task| {
        view.tasks
            .get(task)
            .is_some_and(|task: &Task| task.status.blocks_dependency())
    };
    for ((task, blocker), register) in &view.dependencies {
        if !register.is_present() {
            continue;
        }
        match (moved.get(task), moved.get(blocker)) {
            (Some(&task), Some(&blocker)) => result.ops.push(operation(
                next_meta()?,
                target,
                OpKind::DepAdd,
                &Dependency { task, blocker },
            )?),
            (None, None) => {}
            _ if is_open(task) && is_open(blocker) => {
                result.lost_dependencies.push((*task, *blocker));
            }
            _ => {}
        }
    }

    for &task in moved.keys() {
        result.ops.extend(change_status(
            view,
            task,
            TaskStatus::Cancelled,
            now_ms,
            next_meta()?,
        )?);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use jiff::civil::date;

    use crate::{
        AccountId, ActorId, AddTask, DeviceId, Hlc, OpId, Priority, RecurrenceRule, TaskPatch,
        add_dependency, add_project, add_task, complete_task, fold, set_task_fields,
    };

    use super::*;

    const SOURCE: ProjectId = ProjectId::from_bytes([1; 16]);
    const TARGET: ProjectId = ProjectId::from_bytes([2; 16]);
    const TASK: TaskId = TaskId::from_bytes([3; 16]);
    const BLOCKER: TaskId = TaskId::from_bytes([4; 16]);
    const OUTSIDE: TaskId = TaskId::from_bytes([5; 16]);

    fn meta(device: u8, wall_ms: u64) -> OpMeta {
        let mut id = [device; 16];
        id[8..].copy_from_slice(&wall_ms.to_be_bytes());
        let device = DeviceId::from_bytes([device; 16]);
        OpMeta {
            id: OpId::from_bytes(id),
            device,
            actor: ActorId::from_bytes([9; 16]),
            hlc: Hlc::new(wall_ms, 0, device),
        }
    }

    fn fixture() -> Vec<Op> {
        let mut ops = Vec::new();
        for (wall_ms, project, name) in [(1, SOURCE, "Source"), (2, TARGET, "Target")] {
            ops.push(
                add_project(
                    &view(&ops),
                    project,
                    name.to_owned(),
                    AccountId::from_bytes([9; 16]),
                    meta(1, wall_ms),
                )
                .expect("project should be valid"),
            );
        }
        for (wall_ms, task, title) in [
            (3, TASK, "Task"),
            (4, BLOCKER, "Blocker"),
            (5, OUTSIDE, "Outside"),
        ] {
            ops.push(
                add_task(
                    &view(&ops),
                    AddTask {
                        project: SOURCE,
                        task,
                        title: title.to_owned(),
                        notes: Some("Notes".to_owned()),
                        due: Some(date(2026, 12, 20)),
                        priority: Some(Priority::High),
                        labels: BTreeSet::from(["work".to_owned()]),
                        assignee: None,
                        created: wall_ms,
                        recurrence: Some(RecurrenceRule::Daily),
                    },
                    meta(1, wall_ms),
                )
                .expect("task should be valid"),
            );
        }
        ops
    }

    fn view(ops: &[Op]) -> View {
        fold(ops).expect("ops should fold")
    }

    fn moved(ops: &[Op], tasks: &[TaskId], device: u8, wall_ms: u64) -> Result<MovedTasks, Error> {
        let mut next = wall_ms;
        move_tasks(&view(ops), tasks, TARGET, wall_ms, || {
            next += 1;
            Ok(meta(device, next))
        })
    }

    #[test]
    fn a_move_copies_the_task_and_cancels_the_original() {
        let mut ops = fixture();
        ops.push(
            set_task_fields(
                &view(&ops),
                TASK,
                TaskPatch {
                    explicit_position: Some(Some("a0".to_owned())),
                    ..TaskPatch::default()
                },
                meta(1, 10),
            )
            .expect("position should be valid"),
        );
        ops.extend(
            change_status(&view(&ops), TASK, TaskStatus::Active, 11, meta(1, 11))
                .expect("task should start"),
        );
        let original = view(&ops).tasks[&TASK].clone();

        let result = moved(&ops, &[TASK], 1, 20).expect("open task should move");
        ops.extend(result.ops);

        let after = view(&ops);
        let copy = moved_task_id(TASK, TARGET);
        assert_eq!(result.moved, [(TASK, copy)]);
        assert_eq!(after.tasks[&TASK].status, TaskStatus::Cancelled);
        assert_eq!(
            after.tasks[&copy],
            Task {
                id: copy,
                project: TARGET,
                explicit_position: None,
                number: Some(1),
                ..original
            }
        );
        let copies: Vec<_> = moved_to(&after, TASK).iter().map(|task| task.id).collect();
        assert_eq!(copies, [copy]);
        assert!(moved_to(&after, BLOCKER).is_empty());
    }

    #[test]
    fn the_same_move_on_two_devices_makes_one_task_and_keeps_edits() {
        let base = fixture();
        let copy = moved_task_id(TASK, TARGET);
        let mut ops = base.clone();
        ops.extend(moved(&base, &[TASK], 1, 20).expect("first move").ops);
        ops.push(
            set_task_fields(
                &view(&ops),
                copy,
                TaskPatch {
                    title: Some("Renamed".to_owned()),
                    ..TaskPatch::default()
                },
                meta(1, 30),
            )
            .expect("copy should be editable"),
        );
        ops.extend(moved(&base, &[TASK], 2, 40).expect("second move").ops);

        let merged = view(&ops);
        assert_eq!(merged.tasks.len(), 4);
        assert_eq!(merged.tasks[&copy].title, "Renamed");
        assert_eq!(merged.tasks[&copy].status, TaskStatus::Pending);
    }

    #[test]
    fn dependencies_follow_only_when_both_tasks_move() {
        let mut ops = fixture();
        for (wall_ms, task, blocker) in [(10, TASK, BLOCKER), (11, TASK, OUTSIDE)] {
            ops.push(
                add_dependency(&view(&ops), task, blocker, meta(1, wall_ms))
                    .expect("dependency should be valid"),
            );
        }

        let result = moved(&ops, &[TASK, BLOCKER], 1, 20).expect("tasks should move");
        assert_eq!(result.lost_dependencies, [(TASK, OUTSIDE)]);
        let mut after = ops.clone();
        after.extend(result.ops);
        let after = view(&after);
        let edge = (moved_task_id(TASK, TARGET), moved_task_id(BLOCKER, TARGET));
        assert!(after.dependencies[&edge].is_present());

        let result = moved(&ops, &[OUTSIDE], 1, 20).expect("blocker should move");
        assert_eq!(result.lost_dependencies, [(TASK, OUTSIDE)]);

        ops.extend(
            change_status(&view(&ops), OUTSIDE, TaskStatus::Cancelled, 12, meta(1, 12))
                .expect("blocker should cancel"),
        );
        let result = moved(&ops, &[TASK, BLOCKER], 1, 20).expect("tasks should move");
        assert!(
            result.lost_dependencies.is_empty(),
            "closed blockers do not matter"
        );
    }

    #[test]
    fn moving_a_reopened_recurring_task_does_not_start_a_second_chain() {
        let mut ops = fixture();
        ops.extend(
            complete_task(
                &view(&ops),
                TASK,
                10,
                date(2026, 12, 20),
                meta(1, 10),
                meta(1, 11),
            )
            .expect("task should complete"),
        );
        ops.extend(
            change_status(&view(&ops), TASK, TaskStatus::Pending, 12, meta(1, 12))
                .expect("task should reopen"),
        );

        ops.extend(moved(&ops, &[TASK], 1, 20).expect("task should move").ops);

        let after = view(&ops);
        assert_eq!(after.tasks[&moved_task_id(TASK, TARGET)].recurrence, None);
    }

    #[test]
    fn invalid_moves_are_rejected() {
        let mut ops = fixture();
        let result = move_tasks(&view(&ops), &[TASK], SOURCE, 20, || Ok(meta(1, 20)));
        assert!(matches!(
            result,
            Err(Error::InvalidField {
                field: "project",
                ..
            })
        ));

        ops.extend(moved(&ops, &[TASK], 1, 20).expect("first move").ops);
        assert!(matches!(
            moved(&ops, &[TASK], 1, 30),
            Err(Error::TaskNotOpen {
                task: TASK,
                status: TaskStatus::Cancelled
            })
        ));
        ops.extend(
            change_status(&view(&ops), TASK, TaskStatus::Pending, 40, meta(1, 40))
                .expect("original should reopen"),
        );
        assert!(matches!(
            moved(&ops, &[TASK], 1, 50),
            Err(Error::TaskAlreadyMoved { task: TASK, .. })
        ));

        ops.push(
            crate::archive_project(&view(&ops), TARGET, meta(1, 60)).expect("target archives"),
        );
        assert!(matches!(
            moved(&ops, &[BLOCKER], 1, 70),
            Err(Error::ProjectArchived(TARGET))
        ));
    }
}
