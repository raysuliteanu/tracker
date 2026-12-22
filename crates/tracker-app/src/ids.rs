//! How tasks are shown and found: by name such as `TRK-12`, or by the
//! shortest unambiguous ID prefix until they have one.

use std::collections::BTreeMap;

use tracker_core::{Project, ProjectId, TaskId, TaskNames, View};

use crate::error::AppError;

/// The store's local project aliases (sharing design §6.9), which the view
/// leaves out since no op carries them.
pub type Aliases = BTreeMap<ProjectId, String>;

/// The key a project is shown and found by here: its alias, else its key.
pub fn shown_key<'a>(project: &'a Project, aliases: &'a Aliases) -> Option<&'a str> {
    aliases
        .get(&project.id)
        .or(project.key.as_ref())
        .map(String::as_str)
}

/// How tasks are shown: by name, or by ID prefix until they have a name.
pub struct DisplayIds {
    pub names: TaskNames,
    prefixes: BTreeMap<TaskId, String>,
}

impl DisplayIds {
    pub fn new(view: &View, aliases: &Aliases) -> Self {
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
        Self {
            names: TaskNames::new(view, aliases),
            prefixes,
        }
    }

    pub fn get(&self, task: TaskId) -> String {
        self.names
            .name(task)
            .unwrap_or_else(|| self.prefix(task).to_owned())
    }

    pub fn prefix(&self, task: TaskId) -> &str {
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

pub fn resolve_id(input: &str, view: &View, aliases: &Aliases) -> anyhow::Result<TaskId> {
    let names = TaskNames::new(view, aliases);
    if let Some(tasks) = names.resolve(input) {
        return match tasks.as_slice() {
            [] => Err(AppError::not_found(format!("task {input} was not found")).into()),
            [task] => Ok(*task),
            _ => {
                let choices: Vec<_> = tasks
                    .iter()
                    .map(|task| {
                        let name = names.name(*task).unwrap_or_else(|| task.to_string());
                        format!("{name} {}", view.tasks[task].title)
                    })
                    .collect();
                Err(AppError::conflict(format!(
                    "task name {input} is ambiguous; use one of: {}",
                    choices.join(", ")
                ))
                .into())
            }
        };
    }
    let normalized = input.replace('-', "");
    if normalized.is_empty()
        || normalized.len() > 32
        || !normalized.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(AppError::usage(
            "expected a task name such as TRK-12 or a hexadecimal ID prefix",
        )
        .into());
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
            number: None,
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

        assert_eq!(DisplayIds::new(&view, &Aliases::new()).get(first), "abcd01");
        assert_eq!(
            DisplayIds::new(&view, &Aliases::new()).get(second),
            "abcd02"
        );
        assert_eq!(
            DisplayIds::new(&make_view(&[first]), &Aliases::new()).get(first),
            "abcd"
        );
    }

    #[test]
    fn any_unambiguous_prefix_is_accepted_but_ambiguity_is_an_error() {
        let first =
            TaskId::from_bytes([0xab, 0xcd, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let second =
            TaskId::from_bytes([0xab, 0xcd, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let view = make_view(&[first, second]);

        assert_eq!(
            resolve_id("abcd01", &view, &Aliases::new()).expect("unique prefix"),
            first
        );
        assert!(
            resolve_id("a", &view, &Aliases::new())
                .expect_err("ambiguous prefix")
                .to_string()
                .contains("ambiguous")
        );
        assert!(resolve_id("ffff", &view, &Aliases::new()).is_err());
    }
}
