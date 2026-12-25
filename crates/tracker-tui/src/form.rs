//! The full add form (`A`) and the edit form (`e`): every field `tracker add`
//! and `tracker edit` take, parsed by the same `tracker-app` functions.

use std::collections::BTreeSet;

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use tracker_app::{
    dates::{format_date, parse_due},
    recurrence::{parse_recurrence, recurrence_input},
    tasks::{NewTask, TaskEdit},
};
use tracker_core::{AccountId, Priority, Task, TaskId, TaskPatch};

use crate::input::{Edit, Input};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Due,
    Priority,
    Labels,
    Recurrence,
    Deps,
    Notes,
    Assignee,
}

/// One choice of assignee: a person, or with no `id` nobody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonChoice {
    pub id: Option<AccountId>,
    pub label: String,
    /// What `assign_tasks` takes for this person; `None` unassigns. A
    /// current assignee no text names (an unknown person) has `None` and an
    /// `id`, and choosing them keeps the task as it is.
    pub value: Option<String>,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Due => "Due",
            Self::Priority => "Priority",
            Self::Labels => "Labels",
            Self::Recurrence => "Recurrence",
            Self::Deps => "Blocked by",
            Self::Notes => "Notes",
            Self::Assignee => "Assigned to",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Title => "",
            Self::Due => "3d, fri, or a date",
            Self::Priority => "low, medium, high",
            Self::Labels => "comma-separated",
            Self::Recurrence => "daily, weekly:mon,wed, monthly:31, every:3",
            Self::Deps => "task names, comma-separated",
            Self::Notes => "Enter opens $EDITOR",
            Self::Assignee => "←/→ or Space to choose",
        }
    }
}

/// Whether the form adds a task or edits one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Into this project, as typed (`None`: where `tracker add` puts it).
    Add {
        project: Option<String>,
    },
    Edit {
        task: TaskId,
        original: Box<Task>,
    },
}

#[derive(Debug, Clone)]
pub struct Form {
    pub mode: Mode,
    pub fields: Vec<(Field, Input)>,
    pub focus: usize,
    pub notes: Option<String>,
    /// Who the task can be assigned to, and which of them is chosen.
    pub people: Vec<PersonChoice>,
    pub assignee: usize,
    /// The last parse or store error, shown in the form.
    pub error: Option<String>,
}

/// `new` if it differs from `old`, as a field patch.
fn changed<T: PartialEq>(new: T, old: T) -> Option<T> {
    (new != old).then_some(new)
}

/// What a key did to the form.
pub enum Outcome {
    Open,
    Submit,
    Cancel,
    /// Open the editor on the notes.
    EditNotes,
}

impl Form {
    /// `people` ends with the choice of nobody, which is chosen. Without
    /// `assignee`, as in a project with only me, the form has no assignee
    /// field and adds the task unassigned.
    pub fn add(project: Option<String>, people: Vec<PersonChoice>, assignee: bool) -> Self {
        let fields = [
            Field::Title,
            Field::Due,
            Field::Priority,
            Field::Labels,
            Field::Recurrence,
            Field::Deps,
            Field::Notes,
            Field::Assignee,
        ]
        .into_iter()
        .filter(|field| assignee || *field != Field::Assignee)
        .map(|field| (field, Input::default()))
        .collect();
        Self {
            mode: Mode::Add { project },
            fields,
            focus: 0,
            notes: None,
            assignee: people.len().saturating_sub(1),
            people,
            error: None,
        }
    }

    /// `people` includes the task's assignee, who is chosen. Without
    /// `assignee` the form has no assignee field and leaves it as it is.
    pub fn edit(task: &Task, people: Vec<PersonChoice>, assignee: bool) -> Self {
        let mut fields = vec![
            (Field::Title, Input::new(task.title.clone())),
            (
                Field::Due,
                Input::new(task.due.map(format_date).unwrap_or_default()),
            ),
            (
                Field::Priority,
                Input::new(task.priority.map(Priority::as_str).unwrap_or_default()),
            ),
            (
                Field::Labels,
                Input::new(task.labels.iter().cloned().collect::<Vec<_>>().join(", ")),
            ),
            (
                Field::Recurrence,
                Input::new(
                    task.recurrence
                        .as_ref()
                        .map(recurrence_input)
                        .unwrap_or_default(),
                ),
            ),
            (Field::Notes, Input::default()),
        ];
        if assignee {
            fields.push((Field::Assignee, Input::default()));
        }
        Self {
            mode: Mode::Edit {
                task: task.id,
                original: Box::new(task.clone()),
            },
            fields,
            focus: 0,
            notes: task.notes.clone(),
            assignee: people
                .iter()
                .position(|person| person.id == task.assignee)
                .unwrap_or(0),
            people,
            error: None,
        }
    }

    pub fn title(&self) -> &'static str {
        match self.mode {
            Mode::Add { .. } => "Add a task",
            Mode::Edit { .. } => "Edit the task",
        }
    }

    fn focused(&self) -> Field {
        self.fields[self.focus].0
    }

    pub fn handle(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc => return Outcome::Cancel,
            KeyCode::Tab | KeyCode::Down => {
                self.focus = (self.focus + 1) % self.fields.len();
                return Outcome::Open;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = (self.focus + self.fields.len() - 1) % self.fields.len();
                return Outcome::Open;
            }
            KeyCode::Enter if self.focused() == Field::Notes => return Outcome::EditNotes,
            KeyCode::Enter => return Outcome::Submit,
            _ => {}
        }
        if self.focused() == Field::Assignee {
            let count = self.people.len().max(1);
            match key.code {
                KeyCode::Left => self.assignee = (self.assignee + count - 1) % count,
                KeyCode::Right | KeyCode::Char(' ') => self.assignee = (self.assignee + 1) % count,
                _ => {}
            }
            return Outcome::Open;
        }
        if self.focused() != Field::Notes
            && let Edit::Changed = self.fields[self.focus].1.handle(key)
        {
            self.error = None;
        }
        Outcome::Open
    }

    fn value(&self, field: Field) -> Option<String> {
        self.fields
            .iter()
            .find(|(f, _)| *f == field)
            .and_then(|(_, input)| input.value())
    }

    fn list(&self, field: Field) -> Vec<String> {
        self.value(field)
            .map(|text| {
                text.split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The task to add, parsed as `tracker add` parses its options.
    pub fn new_task(&self) -> anyhow::Result<NewTask> {
        let Mode::Add { project } = &self.mode else {
            anyhow::bail!("not an add form");
        };
        let title = self
            .value(Field::Title)
            .ok_or_else(|| anyhow::anyhow!("a task needs a title"))?;
        Ok(NewTask {
            project: project.clone(),
            title,
            notes: self.notes.clone().filter(|notes| !notes.trim().is_empty()),
            due: self
                .value(Field::Due)
                .as_deref()
                .map(parse_due)
                .transpose()?,
            priority: self
                .value(Field::Priority)
                .as_deref()
                .map(str::parse)
                .transpose()?,
            labels: self.list(Field::Labels),
            recurrence: self
                .value(Field::Recurrence)
                .as_deref()
                .map(parse_recurrence)
                .transpose()?,
            deps: self.list(Field::Deps),
            assignee: self.chosen().and_then(|person| person.value.clone()),
        })
    }

    /// Only the fields that changed, as `tracker edit` would set them.
    pub fn task_edit(&self) -> anyhow::Result<(TaskId, TaskEdit)> {
        let Mode::Edit { task, original } = &self.mode else {
            anyhow::bail!("not an edit form");
        };
        let title = self
            .value(Field::Title)
            .ok_or_else(|| anyhow::anyhow!("a task needs a title"))?;
        let due = self
            .value(Field::Due)
            .as_deref()
            .map(parse_due)
            .transpose()?;
        let priority = self
            .value(Field::Priority)
            .as_deref()
            .map(str::parse)
            .transpose()?;
        let recurrence = self
            .value(Field::Recurrence)
            .as_deref()
            .map(parse_recurrence)
            .transpose()?;
        let notes = self.notes.clone().filter(|notes| !notes.trim().is_empty());
        let labels: BTreeSet<String> = self.list(Field::Labels).into_iter().collect();
        let edit = TaskEdit {
            patch: TaskPatch {
                title: changed(title, original.title.clone()),
                notes: changed(notes, original.notes.clone()),
                due: changed(due, original.due),
                priority: changed(priority, original.priority),
                assignee: None,
                explicit_position: None,
                recurrence: changed(recurrence, original.recurrence.clone()),
            },
            add_labels: labels.difference(&original.labels).cloned().collect(),
            remove_labels: original.labels.difference(&labels).cloned().collect(),
        };
        Ok((*task, edit))
    }

    pub fn chosen(&self) -> Option<&PersonChoice> {
        self.people.get(self.assignee)
    }

    /// In the edit form, the new assignee as `assign_tasks` takes them
    /// (`None` to unassign), if the choice changed.
    pub fn assignment(&self) -> Option<Option<String>> {
        let Mode::Edit { original, .. } = &self.mode else {
            return None;
        };
        let chosen = self.chosen()?;
        (chosen.id != original.assignee).then(|| chosen.value.clone())
    }
}
