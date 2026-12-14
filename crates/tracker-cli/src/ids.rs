use std::collections::BTreeMap;

use tracker_core::{TaskId, View};

use crate::error::AppError;

pub(crate) struct DisplayIds {
    prefixes: BTreeMap<TaskId, String>,
}

impl DisplayIds {
    pub fn new(view: &View) -> Self {
        let ids: Vec<_> = view.tasks.keys().copied().collect();
        let mut prefixes = BTreeMap::new();
        for (index, id) in ids.iter().enumerate() {
            let full = id.to_simple_string();
            let shared = index
                .checked_sub(1)
                .map(|previous| common_prefix(&full, &ids[previous].to_simple_string()))
                .into_iter()
                .chain(
                    index
                        .checked_add(1)
                        .filter(|next| *next < ids.len())
                        .map(|next| common_prefix(&full, &ids[next].to_simple_string())),
                )
                .max()
                .unwrap_or(0);
            let length = 4.max(shared + 1).min(full.len());
            prefixes.insert(*id, full[..length].to_owned());
        }
        Self { prefixes }
    }

    pub fn get(&self, task: TaskId) -> &str {
        self.prefixes
            .get(&task)
            .map(String::as_str)
            .unwrap_or_default()
    }
}

fn common_prefix(left: &str, right: &str) -> usize {
    left.bytes()
        .zip(right.bytes())
        .take_while(|(left, right)| left == right)
        .count()
}

pub(crate) fn display_id(task: TaskId, view: &View) -> String {
    let full = task.to_simple_string();
    for length in 4..=full.len() {
        let prefix = &full[..length];
        if !view
            .tasks
            .keys()
            .any(|other| *other != task && other.to_simple_string().starts_with(prefix))
        {
            return prefix.to_owned();
        }
    }
    full
}

pub(crate) fn resolve_id(input: &str, view: &View) -> anyhow::Result<TaskId> {
    let normalized = input.replace('-', "");
    if normalized.is_empty()
        || normalized.len() > 32
        || !normalized.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(AppError::usage("task ID must be a hexadecimal UUID prefix").into());
    }
    let normalized = normalized.to_ascii_lowercase();
    let mut matches = view
        .tasks
        .keys()
        .filter(|id| id.to_simple_string().starts_with(&normalized))
        .copied();
    let Some(task) = matches.next() else {
        return Err(AppError::not_found(format!("task {input} was not found")).into());
    };
    if matches.next().is_some() {
        return Err(AppError::conflict(format!("task ID prefix {input:?} is ambiguous")).into());
    }
    Ok(task)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use tracker_core::Task;

    use super::*;

    fn task(id: TaskId) -> Task {
        Task {
            id,
            project: tracker_core::ProjectId::from_bytes([1; 16]),
            title: "Test".to_owned(),
            notes: None,
            status: tracker_core::TaskStatus::Pending,
            due: None,
            priority: None,
            labels: BTreeSet::new(),
            assignee: None,
            created: 1,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: None,
            occurrence_created: None,
        }
    }

    fn make_view(ids: &[TaskId]) -> View {
        View {
            tasks: BTreeMap::from_iter(ids.iter().map(|id| (*id, task(*id)))),
            ..View::default()
        }
    }

    #[test]
    fn prefix_grows_only_until_it_is_unique() {
        let first =
            TaskId::from_bytes([0xab, 0xcd, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let second =
            TaskId::from_bytes([0xab, 0xcd, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let view = make_view(&[first, second]);

        assert_eq!(display_id(first, &view), "abcd01");
        assert_eq!(display_id(second, &view), "abcd02");
        assert_eq!(display_id(first, &make_view(&[first])), "abcd");
    }

    #[test]
    fn any_unambiguous_prefix_is_accepted_but_ambiguity_is_an_error() {
        let first =
            TaskId::from_bytes([0xab, 0xcd, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let second =
            TaskId::from_bytes([0xab, 0xcd, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let view = make_view(&[first, second]);

        assert_eq!(resolve_id("abcd01", &view).expect("unique prefix"), first);
        assert!(
            resolve_id("a", &view)
                .expect_err("ambiguous prefix")
                .to_string()
                .contains("ambiguous")
        );
        assert!(resolve_id("ffff", &view).is_err());
    }
}
