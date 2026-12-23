//! Task commands: capture, status, edits, dependencies, moves and the
//! queries behind lists. Each change runs in one write transaction; anything
//! the CLI reports as a warning comes back in `warnings`, worded for people.

use std::collections::{BTreeMap, BTreeSet};

use tracker_core::{
    AddTask, DependencyLink, LabelChange, Priority, ProjectId, RecurrenceRule, Task, TaskId,
    TaskPatch, TaskSort, TaskStatus, add_dependency, change_status, complete_task, open_blockers,
    remove_dependency, set_label, set_task_fields, sort_tasks,
};

use crate::{
    context::{Context, now_ms},
    dates::format_timestamp,
    error::AppError,
    ids::DisplayIds,
};

/// A task to capture. `project` and `deps` are as a person typed them.
#[derive(Debug, Clone, Default)]
pub struct NewTask {
    pub project: Option<String>,
    pub title: String,
    pub notes: Option<String>,
    pub due: Option<jiff::civil::Date>,
    pub priority: Option<Priority>,
    pub labels: Vec<String>,
    pub recurrence: Option<RecurrenceRule>,
    pub deps: Vec<String>,
    /// The person to assign it to, as `--for` names them.
    pub assignee: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Added {
    pub task: TaskId,
    pub name: String,
    /// The blockers' display names, in the order given.
    pub blockers: Vec<String>,
}

/// Adds a task and its blockers in one transaction, so a rejected blocker
/// stores nothing.
pub fn add_task(context: &mut Context, new: NewTask) -> anyhow::Result<Added> {
    let task = TaskId::from(uuid::Uuid::new_v4());
    let (name, blockers) = context.write(|writer| {
        let project = writer.project(new.project.as_deref())?;
        let assignee = new
            .assignee
            .as_deref()
            .map(|person| writer.person(project, person))
            .transpose()?;
        let meta = writer.next_meta()?;
        let op = tracker_core::add_task(
            writer.view(),
            AddTask {
                project,
                task,
                title: new.title,
                notes: new.notes,
                due: new.due,
                priority: new.priority,
                labels: BTreeSet::from_iter(new.labels),
                assignee,
                created: now_ms()?,
                recurrence: new.recurrence,
            },
            meta,
        )?;
        writer.append(&op)?;
        let mut blockers = Vec::new();
        for value in &new.deps {
            let blocker = writer.task(value)?;
            let meta = writer.next_meta()?;
            let op = add_dependency(writer.view(), task, blocker, meta)?;
            writer.append(&op)?;
            blockers.push(blocker);
        }
        let names = DisplayIds::new(writer.view(), &writer.aliases()?);
        Ok((
            names.get(task),
            blockers
                .into_iter()
                .map(|blocker| names.get(blocker))
                .collect::<Vec<_>>(),
        ))
    })?;
    Ok(Added {
        task,
        name,
        blockers,
    })
}

/// Assigns each task to `person`, or with `None` unassigns it, in one
/// transaction: if any task or person is not found, nothing changes. The
/// person is looked up among the people of each task's project.
pub fn assign_tasks(
    context: &mut Context,
    tasks: &[String],
    person: Option<&str>,
) -> anyhow::Result<Vec<TaskId>> {
    context.write(|writer| {
        let mut assigned = Vec::new();
        for value in tasks {
            let task = writer.task(value)?;
            if assigned.contains(&task) {
                continue;
            }
            assigned.push(task);
            let current = &writer.view().tasks[&task];
            let assignee = person
                .map(|person| writer.person(current.project, person))
                .transpose()?;
            if current.assignee == assignee {
                continue;
            }
            let meta = writer.next_meta()?;
            let patch = TaskPatch {
                assignee: Some(assignee),
                ..TaskPatch::default()
            };
            let op = set_task_fields(writer.view(), task, patch, meta)?;
            writer.append(&op)?;
        }
        Ok(assigned)
    })
}

#[derive(Debug, Clone)]
pub struct Changed {
    pub task: TaskId,
    pub warnings: Vec<String>,
}

/// Starts, finishes, holds, cancels or reopens a task. Starting an active
/// task changes nothing (PRD §6.2) but warns, since someone else may be
/// working on it; finishing a blocked task warns too.
pub fn set_status(context: &mut Context, id: &str, status: TaskStatus) -> anyhow::Result<Changed> {
    let mut already_active = None;
    let (task, blockers) = context.write(|writer| {
        let task = writer.task(id)?;
        if status == TaskStatus::Active
            && let Some(current) = writer.view().tasks.get(&task)
            && current.status == TaskStatus::Active
        {
            already_active = Some(current.started);
            return Ok((task, Vec::new()));
        }
        let meta = writer.next_meta()?;
        let mut blockers = Vec::new();
        let ops = if status == TaskStatus::Done {
            let occurrence_meta = writer.next_meta()?;
            blockers.extend(
                open_blockers(writer.view(), task)
                    .iter()
                    .map(|blocker| blocker.title.clone()),
            );
            complete_task(
                writer.view(),
                task,
                now_ms()?,
                jiff::ZonedDateTime::now().date(),
                meta,
                occurrence_meta,
            )?
        } else {
            change_status(writer.view(), task, status, now_ms()?, meta)?
        };
        for op in &ops {
            writer.append(op)?;
        }
        Ok((task, blockers))
    })?;
    let mut warnings = Vec::new();
    if !blockers.is_empty() {
        warnings.push(format!(
            "completed blocked task; open blockers: {}",
            blockers.join(", ")
        ));
    }
    if let Some(started) = already_active {
        let since = started
            .map(format_timestamp)
            .transpose()?
            .unwrap_or_else(|| "an unknown time".to_owned());
        warnings.push(format!(
            "{} is already active, since {since}; someone else may be working on it",
            context.display_task(task)?
        ));
    }
    Ok(Changed { task, warnings })
}

/// Field changes and label changes for one task.
#[derive(Debug, Clone, Default)]
pub struct TaskEdit {
    pub patch: TaskPatch,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
}

impl TaskEdit {
    fn has_patch(&self) -> bool {
        let patch = &self.patch;
        patch.title.is_some()
            || patch.notes.is_some()
            || patch.due.is_some()
            || patch.priority.is_some()
            || patch.explicit_position.is_some()
            || patch.recurrence.is_some()
    }

    pub fn is_empty(&self) -> bool {
        !self.has_patch() && self.add_labels.is_empty() && self.remove_labels.is_empty()
    }
}

pub fn edit_task(context: &mut Context, task: TaskId, edit: TaskEdit) -> anyhow::Result<()> {
    if edit.is_empty() {
        return Err(AppError::usage("no fields were named for editing").into());
    }
    let has_patch = edit.has_patch();
    context.write(|writer| {
        if has_patch {
            let meta = writer.next_meta()?;
            let op = set_task_fields(writer.view(), task, edit.patch, meta)?;
            writer.append(&op)?;
        }
        for (label, change) in edit
            .add_labels
            .into_iter()
            .map(|label| (label, LabelChange::Add))
            .chain(
                edit.remove_labels
                    .into_iter()
                    .map(|label| (label, LabelChange::Remove)),
            )
        {
            let meta = writer.next_meta()?;
            let op = set_label(writer.view(), task, label, change, meta)?;
            writer.append(&op)?;
        }
        Ok(())
    })
}

#[derive(Debug, Clone)]
pub struct Moved {
    /// Each moved task and its copy in the target project (ADR 0006).
    pub moved: Vec<(TaskId, TaskId)>,
    pub warnings: Vec<String>,
}

/// Moves one task, or every open task of `all_from`, to `target`.
pub fn move_tasks(
    context: &mut Context,
    target: &str,
    task: Option<&str>,
    all_from: Option<&str>,
) -> anyhow::Result<Moved> {
    let result = context.write(|writer| {
        let view = writer.view().clone();
        let target = writer.project(Some(target))?;
        let tasks = match (task, all_from) {
            (Some(id), _) => vec![writer.task(id)?],
            (None, Some(source)) => {
                let source = writer.project(Some(source))?;
                view.tasks
                    .values()
                    .filter(|task| task.project == source && task.status.blocks_dependency())
                    .map(|task| task.id)
                    .collect()
            }
            (None, None) => {
                return Err(AppError::usage("name a task or --all-from").into());
            }
        };
        let result =
            tracker_core::move_tasks(&view, &tasks, target, now_ms()?, || writer.next_meta())?;
        for op in &result.ops {
            writer.append(op)?;
        }
        Ok(result)
    })?;
    let view = context.view()?;
    let title = |task: &TaskId| view.tasks[task].title.as_str();
    let warnings = result
        .lost_dependencies
        .iter()
        .map(|(task, blocker)| {
            format!(
                "{:?} no longer depends on {:?}",
                title(task),
                title(blocker)
            )
        })
        .collect();
    Ok(Moved {
        moved: result.moved,
        warnings,
    })
}

/// Adds or removes the dependency of `task` on `blocker`.
pub fn change_dependency(
    context: &mut Context,
    task: &str,
    blocker: &str,
    add: bool,
) -> anyhow::Result<(TaskId, TaskId)> {
    context.write(|writer| {
        let task = writer.task(task)?;
        let blocker = writer.task(blocker)?;
        let meta = writer.next_meta()?;
        let op = if add {
            add_dependency(writer.view(), task, blocker, meta)?
        } else {
            remove_dependency(writer.view(), task, blocker, meta)?
        };
        writer.append(&op)?;
        Ok((task, blocker))
    })
}

/// The project a read command shows: the given one, else the configured
/// default project unless `all_projects`, else every project (`None`).
/// Unlike adding, there is no Inbox fallback.
pub fn project_filter(
    context: &Context,
    project: Option<&str>,
    all_projects: bool,
) -> anyhow::Result<Option<ProjectId>> {
    if all_projects {
        return Ok(None);
    }
    if project.is_none() {
        let paths = tracker_store::StorePaths::discover()?;
        if crate::config::DefaultProject::find(&paths)?.is_none() {
            return Ok(None);
        }
    }
    // With no value, project() resolves the configured default.
    context.project(project).map(Some)
}

pub fn list_tasks(
    context: &Context,
    filter: &tracker_store::ListFilter,
    sort: TaskSort,
    reverse: bool,
) -> anyhow::Result<Vec<Task>> {
    let view = context.view()?;
    let mut tasks = context.store.list(filter)?;
    sort_tasks(&mut tasks, &view, sort, reverse);
    Ok(tasks)
}

/// Tasks whose title or notes match `text`, as `tracker find` matches.
pub fn find_tasks(
    context: &Context,
    text: &str,
    project: Option<ProjectId>,
    label: Option<&str>,
    sort: TaskSort,
    reverse: bool,
) -> anyhow::Result<Vec<Task>> {
    let view = context.view()?;
    let mut tasks = context.store.find(text, project)?;
    if let Some(label) = label.map(tracker_core::normalize_text) {
        tasks.retain(|task| task.labels.contains(&label));
    }
    sort_tasks(&mut tasks, &view, sort, reverse);
    Ok(tasks)
}

/// Every label on the tasks, done ones included, with how many tasks have
/// it, in label order.
pub fn label_counts(
    context: &Context,
    project: Option<ProjectId>,
) -> anyhow::Result<BTreeMap<String, u64>> {
    let mut counts = BTreeMap::new();
    for task in context.view()?.tasks.values() {
        if project.is_none_or(|project| task.project == project) {
            for label in &task.labels {
                *counts.entry(label.clone()).or_default() += 1;
            }
        }
    }
    Ok(counts)
}

/// Why a task ranks where it does, one factor per line, as
/// `tracker next --explain` shows it: `Due: 2026-12-20 (40)`. Creation time
/// only breaks ties, so it shows as a time.
pub fn explanation(task: &Task, factors: &[tracker_core::Factor]) -> anyhow::Result<Vec<String>> {
    factors
        .iter()
        .map(|factor| {
            if factor.name == tracker_core::FactorName::Age {
                return Ok(format!(
                    "Created: {} (tie-break)",
                    format_timestamp(task.created)?
                ));
            }
            let value = match factor.name {
                tracker_core::FactorName::Due => tracker_core::parse_due_date(&factor.value)
                    .map_or_else(|_| factor.value.clone(), crate::dates::format_date),
                _ => factor.value.clone(),
            };
            Ok(format!(
                "{:?}: {value} ({})",
                factor.name, factor.contribution
            ))
        })
        .collect()
}

/// A recurrence rule for people, such as `weekly (monday, friday)`.
pub fn describe_recurrence(rule: &RecurrenceRule) -> String {
    match rule {
        RecurrenceRule::Daily => "daily".to_owned(),
        RecurrenceRule::Weekly { weekdays } => format!(
            "weekly ({})",
            weekdays
                .iter()
                .map(|weekday| format!("{weekday:?}").to_lowercase())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        RecurrenceRule::Monthly { day } => format!("monthly (day {day})"),
        RecurrenceRule::EveryNDays { days } => format!("every {days} days"),
    }
}

/// A blocker by name and title with its status, such as
/// `INBOX-1 Write the report [pending]`. A dependency dropped to resolve a
/// cycle says so; otherwise the link itself is not mentioned, since its
/// state read like a second status (TRK-129).
pub fn dependency_line(display_ids: &DisplayIds, dependency: &DependencyLink) -> String {
    let dropped = if dependency.dropped {
        ", dropped to resolve a cycle"
    } else {
        ""
    };
    format!(
        "{} {} [{}{dropped}]",
        display_ids.get(dependency.blocker.id),
        dependency.blocker.title,
        dependency.blocker.status
    )
}

/// Moves `task` one place up or down in its project's explicit order, as
/// `tracker edit --position` would, in one transaction. Only the moved task's
/// position changes, unless some tasks have none yet: then every open task
/// in the project is numbered in its current order first. Returns whether the
/// task moved (it may already be first or last).
pub fn reorder(context: &mut Context, task: TaskId, up: bool) -> anyhow::Result<bool> {
    context.write(|writer| {
        let view = writer.view();
        let current = view
            .tasks
            .get(&task)
            .ok_or_else(|| AppError::not_found("task was not found"))?;
        let project = view
            .projects
            .get(&current.project)
            .ok_or_else(|| AppError::not_found("project was not found"))?;
        if project.ranking != tracker_core::RankingMode::Explicit {
            return Err(AppError::conflict(format!(
                "{} uses computed ranking; set it to explicit to order tasks by hand",
                project.name
            ))
            .into());
        }
        let mut order = explicit_order(view, current.project);
        let Some(index) = order.iter().position(|(id, _)| *id == task) else {
            return Err(AppError::conflict("only open tasks have a place in the order").into());
        };
        let target = if up {
            index.checked_sub(1)
        } else {
            Some(index + 1).filter(|next| *next < order.len())
        };
        let Some(target) = target else {
            return Ok(false);
        };
        let moved = order.remove(index);
        order.insert(target, moved);
        let before = target.checked_sub(1).map(|i| order[i].1.clone());
        let after = order.get(target + 1).map(|(_, position)| position.clone());
        // Unpositioned tasks sort last, so if both neighbours have positions,
        // so does every task before them.
        let positioned = [&before, &after]
            .iter()
            .all(|neighbour| neighbour.as_ref().is_none_or(Option::is_some));
        let changes = positioned
            .then(|| position_between(before.flatten().as_deref(), after.flatten().as_deref()))
            .flatten()
            .map_or_else(|| renumber(&order), |position| vec![(task, position)]);
        for (id, position) in changes {
            let meta = writer.next_meta()?;
            let patch = TaskPatch {
                explicit_position: Some(Some(position)),
                ..TaskPatch::default()
            };
            let op = set_task_fields(writer.view(), id, patch, meta)?;
            writer.append(&op)?;
        }
        Ok(true)
    })
}

/// A project's open tasks in explicit order, as ranking sorts them.
fn explicit_order(view: &tracker_core::View, project: ProjectId) -> Vec<(TaskId, Option<String>)> {
    let mut tasks: Vec<_> = view
        .tasks
        .values()
        .filter(|task| {
            task.project == project
                && matches!(task.status, TaskStatus::Pending | TaskStatus::Active)
        })
        .collect();
    tasks.sort_by(|left, right| {
        match (&left.explicit_position, &right.explicit_position) {
            (Some(left), Some(right)) => left.cmp(right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| left.id.cmp(&right.id))
    });
    tasks
        .into_iter()
        .map(|task| (task.id, task.explicit_position.clone()))
        .collect()
}

/// Fresh positions for every task, in order.
fn renumber(order: &[(TaskId, Option<String>)]) -> Vec<(TaskId, String)> {
    order
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (*id, format!("{:04}", index + 1)))
        .collect()
}

const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// A position that sorts as text strictly between `lo` and `hi` (either end
/// open), from digits and lowercase letters; `None` if the neighbours use
/// other characters or leave no room.
fn position_between(lo: Option<&str>, hi: Option<&str>) -> Option<String> {
    let digits = |text: &str| -> Option<Vec<u32>> {
        text.bytes()
            .map(|byte| DIGITS.iter().position(|d| *d == byte).map(|i| i as u32))
            .collect()
    };
    let lo_digits = lo.map_or(Some(Vec::new()), digits)?;
    let hi_digits = match hi {
        Some(hi) => digits(hi)?,
        None => vec![36],
    };
    let width = lo_digits.len().max(hi_digits.len()) + 1;
    let pad = |mut value: Vec<u32>| {
        value.resize(width, 0);
        value
    };
    let (lo_digits, hi_digits) = (pad(lo_digits), pad(hi_digits));
    // (lo + hi) / 2 in base 36, most significant digit first.
    let mut sum = vec![0_u32; width];
    let mut carry = 0;
    for i in (0..width).rev() {
        let total = lo_digits[i] + hi_digits[i] + carry;
        sum[i] = total % 36;
        carry = total / 36;
    }
    let mut remainder = carry;
    let mut middle = String::with_capacity(width);
    for digit in sum {
        let value = remainder * 36 + digit;
        middle.push(char::from(DIGITS[(value / 2) as usize]));
        remainder = value % 2;
    }
    let middle = middle.trim_end_matches('0').to_owned();
    let above = lo.is_none_or(|lo| middle.as_str() > lo);
    let below = hi.is_none_or(|hi| middle.as_str() < hi);
    (!middle.is_empty() && above && below).then_some(middle)
}

#[cfg(test)]
mod tests {
    use super::position_between;

    #[test]
    fn positions_fall_strictly_between_their_neighbours() {
        for (lo, hi) in [
            (None, None),
            (Some("a"), Some("b")),
            (Some("a"), Some("a1")),
            (Some("m"), None),
            (None, Some("1")),
            (Some("0001"), Some("0002")),
        ] {
            let middle = position_between(lo, hi).expect("room");
            assert!(lo.is_none_or(|lo| middle.as_str() > lo), "{lo:?} {middle}");
            assert!(hi.is_none_or(|hi| middle.as_str() < hi), "{hi:?} {middle}");
        }
        assert_eq!(position_between(Some("A"), None), None, "not our digits");
    }
}
