//! Sort orders for task lists (`--sort`): by name, creation, due date,
//! priority or title.

use std::cmp::Ordering;

use crate::{Task, View};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSort {
    /// By name: project key alphabetically, then number, so TRK-9 comes
    /// before TRK-10. Tasks not yet named come last.
    Name,
    /// Oldest first.
    Created,
    /// Soonest first.
    Due,
    /// Highest first.
    Priority,
    /// Alphabetical, ignoring case.
    Title,
}

/// Sorts tasks; `view` gives project keys for `Name`. Tasks that lack the
/// field come last in both directions, and ties are ordered oldest first.
pub fn sort_tasks(tasks: &mut [Task], view: &View, sort: TaskSort, reverse: bool) {
    let name = |task: &Task| {
        let key = view.projects.get(&task.project)?.key.clone()?;
        Some((key, task.number?))
    };
    let directed = |ordering: Ordering| {
        if reverse {
            ordering.reverse()
        } else {
            ordering
        }
    };
    tasks.sort_by(|left, right| {
        match sort {
            TaskSort::Name => missing_last(name(left), name(right), |a, b| directed(a.cmp(&b))),
            TaskSort::Created => directed(left.created.cmp(&right.created)),
            TaskSort::Due => missing_last(left.due, right.due, |a, b| directed(a.cmp(&b))),
            TaskSort::Priority => {
                missing_last(left.priority, right.priority, |a, b| directed(b.cmp(&a)))
            }
            TaskSort::Title => directed(left.title.to_lowercase().cmp(&right.title.to_lowercase())),
        }
        .then_with(|| left.created.cmp(&right.created))
        .then_with(|| left.id.cmp(&right.id))
    });
}

fn missing_last<T>(
    left: Option<T>,
    right: Option<T>,
    compare: impl FnOnce(T, T) -> Ordering,
) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => compare(left, right),
        (left, right) => right.is_some().cmp(&left.is_some()),
    }
}
