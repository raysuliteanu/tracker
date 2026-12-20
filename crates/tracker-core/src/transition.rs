//! Status transitions (PRD §6.2) as a pure function: the new state, with its
//! start and completion times, or a rejection naming the current status.

use crate::{Error, TaskStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskState {
    pub status: TaskStatus,
    pub started: Option<u64>,
    pub completed: Option<u64>,
}

pub fn transition(current: TaskState, target: TaskStatus, now_ms: u64) -> Result<TaskState, Error> {
    let valid = matches!(
        (current.status, target),
        (
            TaskStatus::Pending,
            TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Done | TaskStatus::Cancelled
        ) | (
            TaskStatus::Active,
            TaskStatus::Pending
                | TaskStatus::Active
                | TaskStatus::Waiting
                | TaskStatus::Done
                | TaskStatus::Cancelled
        ) | (
            TaskStatus::Waiting,
            TaskStatus::Pending | TaskStatus::Active | TaskStatus::Done | TaskStatus::Cancelled
        ) | (
            TaskStatus::Done | TaskStatus::Cancelled,
            TaskStatus::Pending
        )
    );
    if !valid {
        return Err(Error::InvalidTransition {
            current: current.status,
            target,
        });
    }
    if current.status == TaskStatus::Active && target == TaskStatus::Active {
        return Ok(current);
    }

    let mut next = current;
    next.status = target;
    match target {
        TaskStatus::Active => {
            next.started = Some(now_ms);
            next.completed = None;
        }
        TaskStatus::Pending => {
            next.started = None;
            next.completed = None;
        }
        TaskStatus::Waiting => next.completed = None,
        TaskStatus::Done | TaskStatus::Cancelled => next.completed = Some(now_ms),
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use crate::{Error, TaskStatus};

    use super::{TaskState, transition};

    const STATUSES: [TaskStatus; 5] = [
        TaskStatus::Pending,
        TaskStatus::Active,
        TaskStatus::Waiting,
        TaskStatus::Done,
        TaskStatus::Cancelled,
    ];

    fn is_valid(current: TaskStatus, target: TaskStatus) -> bool {
        matches!(
            (current, target),
            (
                TaskStatus::Pending,
                TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Done | TaskStatus::Cancelled
            ) | (
                TaskStatus::Active,
                TaskStatus::Pending
                    | TaskStatus::Active
                    | TaskStatus::Waiting
                    | TaskStatus::Done
                    | TaskStatus::Cancelled
            ) | (
                TaskStatus::Waiting,
                TaskStatus::Pending | TaskStatus::Active | TaskStatus::Done | TaskStatus::Cancelled
            ) | (
                TaskStatus::Done | TaskStatus::Cancelled,
                TaskStatus::Pending
            )
        )
    }

    #[test]
    fn every_transition_matches_the_status_table() {
        for current in STATUSES {
            for target in STATUSES {
                let state = TaskState {
                    status: current,
                    started: Some(10),
                    completed: None,
                };
                let result = transition(state, target, 20);
                if is_valid(current, target) {
                    assert_eq!(
                        result.expect("valid transition should succeed").status,
                        target
                    );
                } else {
                    assert!(matches!(
                        result,
                        Err(Error::InvalidTransition {
                            current: rejected,
                            target: rejected_target,
                        }) if rejected == current && rejected_target == target
                    ));
                }
            }
        }
    }

    #[test]
    fn active_records_the_callers_start_time() {
        let pending = TaskState {
            status: TaskStatus::Pending,
            started: None,
            completed: None,
        };

        let active = transition(pending, TaskStatus::Active, 100).expect("start should succeed");

        assert_eq!(active.started, Some(100));
        assert_eq!(active.completed, None);
    }

    #[test]
    fn starting_an_active_task_does_nothing() {
        let active = TaskState {
            status: TaskStatus::Active,
            started: Some(100),
            completed: None,
        };

        let unchanged =
            transition(active, TaskStatus::Active, 200).expect("start should be a no-op");

        assert_eq!(unchanged, active);
    }

    #[test]
    fn completion_and_reopen_update_timestamps() {
        let active = TaskState {
            status: TaskStatus::Active,
            started: Some(100),
            completed: None,
        };
        let done = transition(active, TaskStatus::Done, 200).expect("completion should succeed");
        assert_eq!(done.started, Some(100));
        assert_eq!(done.completed, Some(200));

        let reopened = transition(done, TaskStatus::Pending, 300).expect("reopen should succeed");
        assert_eq!(reopened.started, None);
        assert_eq!(reopened.completed, None);
    }

    #[test]
    fn rejection_names_the_current_status() {
        let done = TaskState {
            status: TaskStatus::Done,
            started: None,
            completed: Some(100),
        };

        let error = transition(done, TaskStatus::Active, 200).expect_err("done cannot start");

        assert_eq!(
            error.to_string(),
            "cannot change task status from done to active"
        );
    }
}
