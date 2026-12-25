//! What the action keys do: each runs one `tracker-app` call, then reloads.
//! Errors and warnings go to the status bar, worded as the CLI words them;
//! a rejected action never ends the TUI.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use tracker_app::{
    ids::DisplayIds,
    people,
    projects::{self, ProjectChange},
    tasks::{self, NewTask},
};
use tracker_core::{AccountId, ProjectId, RankingMode, TaskId, TaskStatus};

use crate::{
    App,
    app::{Focus, Message, Scope},
    form::{Form, Mode, Outcome, PersonChoice},
    input::Edit,
    modal::{Choice, Confirmed, Modal, Purpose},
};

impl App {
    /// Runs `action`; shows its message, or its error, in the status bar.
    pub(crate) fn act(&mut self, action: impl FnOnce(&mut Self) -> anyhow::Result<Message>) {
        let result = action(self).and_then(|message| self.reload().map(|()| message));
        self.message = Some(result.unwrap_or_else(|error| Message::Error(format!("{error:#}"))));
    }

    /// The project new tasks go to: the selected one, or under All projects
    /// wherever `tracker add` without `--project` puts them.
    fn target_project(&self) -> Option<String> {
        match self.scope {
            Scope::AllProjects => None,
            Scope::Project(project) => Some(project.to_string()),
        }
    }

    pub(crate) fn quick_add(&mut self) {
        self.modal = Some(Modal::prompt("Add a task", Purpose::QuickAdd));
    }

    pub(crate) fn add_form(&mut self) {
        let target = self.target_project();
        // The people of the project the task will go to.
        let (people, others) = match self.context.project(target.as_deref()) {
            Ok(project) => (
                self.person_choices(project, None),
                self.others.has_others(project),
            ),
            Err(error) => {
                self.message = Some(Message::Error(format!("{error:#}")));
                return;
            }
        };
        let form = Form::add(target, people, others);
        self.modal = Some(Modal::Form(Box::new(form)));
    }

    pub(crate) fn edit_form(&mut self) {
        let Some(task) = self
            .selected_task()
            .and_then(|task| self.view.tasks.get(&task))
        else {
            return;
        };
        let people = self.person_choices(task.project, task.assignee);
        let assignee = self.others.shows_assignee(&self.me, task);
        self.modal = Some(Modal::Form(Box::new(Form::edit(task, people, assignee))));
    }

    /// Who a task in `project` can be assigned to, me first, then nobody.
    /// A `current` assignee no one can name (an unknown person) is listed
    /// too, so that keeping them is a choice.
    pub(crate) fn person_choices(
        &self,
        project: ProjectId,
        current: Option<AccountId>,
    ) -> Vec<PersonChoice> {
        let mut choices: Vec<_> = people::assignable(&self.view, &self.me, &self.codes, project)
            .into_iter()
            .map(|person| PersonChoice {
                id: Some(person.id),
                label: person.label,
                value: Some(person.value),
            })
            .collect();
        if let Some(current) = current
            && !choices.iter().any(|choice| choice.id == Some(current))
        {
            choices.push(PersonChoice {
                id: Some(current),
                label: people::person_name(&self.view, &self.me, &self.codes, project, current),
                value: None,
            });
        }
        choices.push(PersonChoice {
            id: None,
            label: "unassigned".to_owned(),
            value: None,
        });
        choices
    }

    /// `@`: pick who the selected task is assigned to.
    pub(crate) fn assign_picker(&mut self) {
        let Some(task) = self.selected_task().and_then(|t| self.view.tasks.get(&t)) else {
            return;
        };
        let people = self.person_choices(task.project, task.assignee);
        let selected = people
            .iter()
            .position(|person| person.id == task.assignee)
            .unwrap_or(0);
        let options = people
            .into_iter()
            .map(|person| {
                let label = person.label.clone();
                (
                    label,
                    Choice::Assign {
                        task: task.id,
                        person,
                    },
                )
            })
            .collect();
        self.modal = Some(Modal::Pick {
            title: format!("Assign {} to", self.display(task.id)),
            options,
            selected,
        });
    }

    /// Assigns `task` as `tracker assign` or `tracker unassign` does.
    fn assign(&mut self, task: TaskId, person: Option<String>) {
        self.act(|app| {
            tasks::assign_tasks(&mut app.context, &[task.to_string()], person.as_deref())?;
            Ok(Message::Info(app.assigned_message(task)?))
        });
    }

    /// `assigned TRK-1 to Dana` or `unassigned TRK-1`, as the CLI says it.
    fn assigned_message(&self, task: TaskId) -> anyhow::Result<String> {
        let view = self.context.view()?;
        let me = self.context.identity()?;
        let name = DisplayIds::new(&view, &self.context.aliases()?).get(task);
        Ok(
            match view
                .tasks
                .get(&task)
                .and_then(|t| t.assignee.map(|a| (t, a)))
            {
                Some((task, assignee)) => format!(
                    "assigned {name} to {}",
                    people::person_name(
                        &view,
                        &me,
                        &self.context.share_codes()?,
                        task.project,
                        assignee
                    )
                ),
                None => format!("unassigned {name}"),
            },
        )
    }

    /// Whether the open form is waiting for the notes editor.
    pub fn wants_editor(&self) -> Option<String> {
        match &self.modal {
            Some(Modal::Form(form)) if self.editing_notes => {
                Some(form.notes.clone().unwrap_or_default())
            }
            _ => None,
        }
    }

    /// The editor closed with `result`; the form takes the notes.
    pub fn finish_editor(&mut self, result: anyhow::Result<String>) {
        self.editing_notes = false;
        if let Some(Modal::Form(form)) = &mut self.modal {
            match result {
                Ok(notes) => form.notes = Some(notes),
                Err(error) => form.error = Some(format!("{error:#}")),
            }
        }
    }

    fn submit_form(&mut self, mut form: Box<Form>) {
        let result = match &form.mode {
            Mode::Add { .. } => form.new_task().and_then(|new| {
                let added = tasks::add_task(&mut self.context, new)?;
                Ok((
                    Some(added.task),
                    Message::Info(format!("added {}", added.name)),
                ))
            }),
            Mode::Edit { .. } => form.task_edit().and_then(|(task, edit)| {
                let assignment = form.assignment();
                if edit.is_empty() && assignment.is_none() {
                    return Ok((Some(task), Message::Info("nothing changed".to_owned())));
                }
                let mut done = Vec::new();
                // Assigning first: it can refuse the person, and then
                // nothing has changed.
                if let Some(person) = assignment {
                    tasks::assign_tasks(&mut self.context, &[task.to_string()], person.as_deref())?;
                    done.push(self.assigned_message(task)?);
                }
                if !edit.is_empty() {
                    tasks::edit_task(&mut self.context, task, edit)?;
                    done.insert(0, format!("edited {}", self.context.display_task(task)?));
                }
                Ok((Some(task), Message::Info(done.join("; "))))
            }),
        };
        match result {
            Ok((task, message)) => {
                self.act(|_| Ok(message));
                self.select_task(task);
            }
            Err(error) => {
                // Kept open, so nothing typed is lost.
                form.error = Some(format!("{error:#}"));
                self.modal = Some(Modal::Form(form));
            }
        }
    }

    pub(crate) fn dependencies(&mut self) {
        if let Some(task) = self.selected_task() {
            self.modal = Some(Modal::Deps { task, selected: 0 });
        }
    }

    /// `m` on a task moves it; on a project in the projects column, moves
    /// every open task in it. Either way, pick the target project.
    pub(crate) fn move_picker(&mut self) {
        // What moves: every open task of a project, or one task.
        let (title, source, task) = match (self.focus, self.selected_entry_project()) {
            (Focus::Projects, Some(source)) => (
                format!("Move every open task in {} to", self.project_name(source)),
                source,
                None,
            ),
            (Focus::Projects, None) | (Focus::Views, _) => return,
            _ => {
                let Some(task) = self.selected_task().and_then(|t| self.view.tasks.get(&t)) else {
                    return;
                };
                (
                    format!("Move {} to", self.display(task.id)),
                    task.project,
                    Some(task.id),
                )
            }
        };
        let options: Vec<_> = self
            .projects
            .iter()
            .filter(|summary| summary.project.id != source)
            .map(|summary| {
                let target = summary.project.id;
                let choice = match task {
                    Some(task) => Choice::MoveTask { task, target },
                    None => Choice::MoveAll { source, target },
                };
                (self.project_label(target), choice)
            })
            .collect();
        if options.is_empty() {
            self.message = Some(Message::Info("no other project to move to".to_owned()));
            return;
        }
        self.modal = Some(Modal::Pick {
            title,
            options,
            selected: 0,
        });
    }

    /// A project command on the project selected in the projects column.
    pub(crate) fn project_key(&mut self, key: char) {
        if key == 'n' {
            self.modal = Some(Modal::prompt("New project name", Purpose::NewProject));
            return;
        }
        if key == '.' {
            self.show_archived = !self.show_archived;
            self.act(|app| {
                Ok(Message::Info(if app.show_archived {
                    "showing archived projects".to_owned()
                } else {
                    "hiding archived projects".to_owned()
                }))
            });
            return;
        }
        let Some(project) = self.selected_entry_project() else {
            return;
        };
        let setting = match key {
            'r' => projects::Setting::Name,
            'K' => projects::Setting::Key,
            'X' => projects::Setting::Archived,
            'R' => projects::Setting::Ranking,
            _ => return,
        };
        // Said before asking for a value that could not be used.
        if let Err(error) = projects::refuse_unless_owner(&self.context, project, setting) {
            self.message = Some(Message::Error(format!("{error:#}")));
            return;
        }
        let name = self.project_name(project);
        self.modal = Some(match key {
            'r' => Modal::Prompt {
                title: format!("Rename {name} to"),
                input: crate::input::Input::new(name),
                purpose: Purpose::RenameProject(project),
            },
            'K' => Modal::prompt(format!("New key for {name}"), Purpose::ProjectKey(project)),
            'X' => Modal::Confirm {
                prompt: format!("Archive {name}?"),
                action: Confirmed::Archive(project),
            },
            'R' => Modal::Pick {
                title: format!("Ranking for {name}"),
                options: [RankingMode::Computed, RankingMode::Explicit]
                    .into_iter()
                    .map(|mode| {
                        (
                            projects::mode_name(mode).to_owned(),
                            Choice::Ranking { project, mode },
                        )
                    })
                    .collect(),
                selected: usize::from(
                    self.view.projects.get(&project).map(|p| p.ranking)
                        == Some(RankingMode::Explicit),
                ),
            },
            _ => return,
        });
    }

    fn change_project(&mut self, change: ProjectChange) {
        self.act(|app| {
            let (project, action) = projects::change_project(&mut app.context, change)?;
            let view = app.context.view()?;
            let aliases = app.context.aliases()?;
            let project = &view.projects[&project];
            Ok(Message::Info(format!(
                "{action} {} {}",
                tracker_app::ids::shown_key(project, &aliases).unwrap_or_default(),
                project.name
            )))
        });
    }

    fn selected_entry_project(&self) -> Option<ProjectId> {
        match self.entries.get(self.entry) {
            Some(Scope::Project(project)) => Some(*project),
            _ => None,
        }
    }

    pub(crate) fn project_name(&self, project: ProjectId) -> String {
        self.view
            .projects
            .get(&project)
            .map_or_else(String::new, |p| p.name.clone())
    }

    /// The project's name, marked when it is shared, where projects are
    /// listed or shown.
    pub(crate) fn project_label(&self, project: ProjectId) -> String {
        let name = self.project_name(project);
        if crate::app::is_shared(&self.view, &self.me, project) {
            format!("{name} [shared]")
        } else {
            name
        }
    }

    /// `x`: every action available where the cursor is, then export.
    pub(crate) fn action_menu(&mut self) {
        let keys: &[(char, &str)] = match self.focus {
            Focus::Projects => &[
                ('n', "New project"),
                ('r', "Rename project"),
                ('K', "Change project key"),
                ('R', "Ranking mode"),
                ('X', "Archive project"),
                ('.', "Show or hide archived projects"),
                ('m', "Move every open task to another project"),
            ],
            Focus::Views => &[
                ('f', "Filters and sort"),
                ('E', "Next: everyone's tasks, or mine and unassigned"),
            ],
            Focus::Tasks | Focus::Detail => &[
                ('a', "Add a task (title only)"),
                ('A', "Add a task with every field"),
                ('e', "Edit the task"),
                ('s', "Start"),
                ('d', "Done"),
                ('w', "Wait"),
                ('c', "Cancel"),
                ('o', "Reopen"),
                ('D', "Dependencies"),
                ('@', "Assign or unassign"),
                ('m', "Move to another project"),
            ],
        };
        let mut options: Vec<_> = keys
            .iter()
            .map(|(key, label)| (format!("{key}  {label}"), Choice::Key(*key)))
            .collect();
        options.push((
            "Export state to a file".to_owned(),
            Choice::Export { log: false },
        ));
        options.push((
            "Export the full log to a file".to_owned(),
            Choice::Export { log: true },
        ));
        self.modal = Some(Modal::Pick {
            title: "Actions".to_owned(),
            options,
            selected: 0,
        });
    }

    fn picked(&mut self, choice: Choice) {
        let prompt = match choice {
            Choice::Filter(_)
            | Choice::Label(_)
            | Choice::Status(_)
            | Choice::Priority(_)
            | Choice::Sort(_) => {
                self.picked_filter(choice);
                return;
            }
            Choice::Assign { task, person } => {
                match person {
                    // An unknown current assignee: keeping them changes nothing.
                    PersonChoice {
                        id: Some(_),
                        value: None,
                        ..
                    } => self.message = Some(Message::Info("nothing changed".to_owned())),
                    PersonChoice { value, .. } => self.assign(task, value),
                }
                return;
            }
            Choice::Ranking { project, mode } => {
                self.change_project(ProjectChange::Ranking {
                    project: project.to_string(),
                    mode,
                });
                return;
            }
            Choice::Fresh => {
                self.act(|app| {
                    app.context.ensure_inbox()?;
                    Ok(Message::Info("ready: press a to add a task".to_owned()))
                });
                return;
            }
            Choice::ImportFile => {
                self.modal = Some(Modal::prompt("Import from file", Purpose::ImportPath));
                return;
            }
            Choice::Export { log } => {
                let title = if log {
                    "Export the log to"
                } else {
                    "Export state to"
                };
                self.modal = Some(Modal::prompt(title, Purpose::ExportPath { log }));
                return;
            }
            Choice::Key(key) => {
                let _ = self.handle(ratatui::crossterm::event::Event::Key(KeyEvent::from(
                    KeyCode::Char(key),
                )));
                return;
            }
            Choice::MoveTask { task, target } => format!(
                "Move {} to {}? It gets a new name.",
                self.display(task),
                self.project_name(target)
            ),
            Choice::MoveAll { source, target } => format!(
                "Move every open task in {} to {}?",
                self.project_name(source),
                self.project_name(target)
            ),
        };
        self.modal = Some(Modal::Confirm {
            prompt,
            action: Confirmed::Move(choice),
        });
    }

    fn apply_move(&mut self, choice: Choice) {
        let mut copy = None;
        self.act(|app| {
            let (target, task, all_from) = match choice {
                Choice::MoveTask { task, target } => (target, Some(task.to_string()), None),
                Choice::MoveAll { source, target } => (target, None, Some(source.to_string())),
                _ => anyhow::bail!("not a move"),
            };
            let moved = tasks::move_tasks(
                &mut app.context,
                &target.to_string(),
                task.as_deref(),
                all_from.as_deref(),
            )?;
            copy = moved.moved.first().map(|(_, copy)| *copy);
            let names =
                tracker_app::ids::DisplayIds::new(&app.context.view()?, &app.context.aliases()?);
            let text = match moved.moved.as_slice() {
                [] => "no open tasks to move".to_owned(),
                [(from, to)] => format!("moved {} to {}", names.get(*from), names.get(*to)),
                many => format!("moved {} tasks", many.len()),
            };
            Ok(with_warnings(text, moved.warnings))
        });
        // The copy has a new ID (ADR 0006); follow it where it is listed.
        self.select_task(copy);
    }

    fn handle_deps(&mut self, task: TaskId, selected: usize, key: KeyEvent) {
        let links = tracker_core::list_dependencies(&self.view, task);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Char('j') | KeyCode::Down => {
                let selected = (selected + 1).min(links.len().saturating_sub(1));
                self.modal = Some(Modal::Deps { task, selected });
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let selected = selected.saturating_sub(1);
                self.modal = Some(Modal::Deps { task, selected });
            }
            KeyCode::Char('a') => {
                self.modal = Some(Modal::prompt(
                    format!("{} is blocked by", self.display(task)),
                    Purpose::AddBlocker(task),
                ));
            }
            KeyCode::Char('x' | 'd') => {
                if let Some(link) = links.get(selected) {
                    let blocker = link.blocker.id;
                    self.change_dependency(task, blocker.to_string(), false);
                }
                let selected = selected.saturating_sub(1);
                self.modal = Some(Modal::Deps { task, selected });
            }
            _ => self.modal = Some(Modal::Deps { task, selected }),
        }
    }

    fn change_dependency(&mut self, task: TaskId, blocker: String, add: bool) {
        self.act(|app| {
            let (task, blocker) =
                tasks::change_dependency(&mut app.context, &task.to_string(), &blocker, add)?;
            let action = if add { "added" } else { "removed" };
            Ok(Message::Info(format!(
                "{action} {} blocked by {}",
                app.context.display_task(task)?,
                app.context.display_task(blocker)?
            )))
        });
    }

    /// `J`/`K`: move the task down or up in its project's explicit order.
    pub(crate) fn reorder(&mut self, up: bool) {
        let Some(task) = self.selected_task() else {
            return;
        };
        self.act(|app| {
            let moved = tasks::reorder(&mut app.context, task, up)?;
            let name = app.context.display_task(task)?;
            Ok(Message::Info(match (moved, up) {
                (true, true) => format!("moved {name} up"),
                (true, false) => format!("moved {name} down"),
                (false, true) => format!("{name} is already first"),
                (false, false) => format!("{name} is already last"),
            }))
        });
        self.select_task(Some(task));
    }

    pub(crate) fn set_status(&mut self, status: TaskStatus) {
        let Some(task) = self.selected_task() else {
            return;
        };
        if status == TaskStatus::Cancelled {
            let name = self.display(task);
            self.modal = Some(Modal::Confirm {
                prompt: format!("Cancel {name}?"),
                action: Confirmed::Cancel(task),
            });
            return;
        }
        self.apply_status(task, status);
    }

    fn apply_status(&mut self, task: TaskId, status: TaskStatus) {
        self.act(|app| {
            let changed = tasks::set_status(&mut app.context, &task.to_string(), status)?;
            let done = format!("{} {}", status.as_str(), app.context.display_task(task)?);
            Ok(with_warnings(done, changed.warnings))
        });
    }

    pub(crate) fn display(&self, task: TaskId) -> String {
        tracker_app::ids::DisplayIds::new(&self.view, &self.aliases).get(task)
    }

    pub(crate) fn handle_modal(&mut self, key: KeyEvent) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        match modal {
            Modal::Prompt {
                title,
                mut input,
                purpose,
            } => match input.handle(key) {
                Edit::Submit => self.submit(purpose, input.value()),
                Edit::Cancel => {}
                Edit::Changed | Edit::Ignored => {
                    self.modal = Some(Modal::Prompt {
                        title,
                        input,
                        purpose,
                    });
                }
            },
            Modal::Form(mut form) => match form.handle(key) {
                Outcome::Open => self.modal = Some(Modal::Form(form)),
                Outcome::Cancel => {}
                Outcome::Submit => self.submit_form(form),
                Outcome::EditNotes => {
                    self.editing_notes = true;
                    self.modal = Some(Modal::Form(form));
                }
            },
            Modal::Pick {
                title,
                options,
                selected,
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    // Leaving the first-run choice starts fresh.
                    if matches!(options.first(), Some((_, Choice::Fresh))) {
                        self.picked(Choice::Fresh);
                    }
                }
                KeyCode::Enter => {
                    if let Some((_, choice)) = options.get(selected) {
                        self.picked(choice.clone());
                    }
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    let selected = (selected + 1).min(options.len().saturating_sub(1));
                    self.modal = Some(Modal::Pick {
                        title,
                        options,
                        selected,
                    });
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    let selected = selected.saturating_sub(1);
                    self.modal = Some(Modal::Pick {
                        title,
                        options,
                        selected,
                    });
                }
                KeyCode::Char('g') | KeyCode::Home => {
                    self.modal = Some(Modal::Pick {
                        title,
                        options,
                        selected: 0,
                    });
                }
                KeyCode::Char('G') | KeyCode::End => {
                    let selected = options.len().saturating_sub(1);
                    self.modal = Some(Modal::Pick {
                        title,
                        options,
                        selected,
                    });
                }
                _ => {
                    self.modal = Some(Modal::Pick {
                        title,
                        options,
                        selected,
                    });
                }
            },
            Modal::Deps { task, selected } => self.handle_deps(task, selected, key),
            Modal::Confirm { prompt, action } => match key.code {
                KeyCode::Char('y' | 'Y') => self.confirmed(action),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {}
                _ => self.modal = Some(Modal::Confirm { prompt, action }),
            },
        }
    }

    fn submit(&mut self, purpose: Purpose, value: Option<String>) {
        // Empty clears these two; for the rest, empty means nothing to do.
        match purpose {
            Purpose::Find => return self.find(value),
            Purpose::FilterDue => return self.filter_due(value),
            _ => {}
        }
        let Some(value) = value else {
            return;
        };
        match purpose {
            Purpose::QuickAdd => {
                let project = self.target_project();
                let mut added = None;
                self.act(|app| {
                    let result = tasks::add_task(
                        &mut app.context,
                        NewTask {
                            project,
                            title: value,
                            ..NewTask::default()
                        },
                    )?;
                    added = Some(result.task);
                    Ok(Message::Info(format!("added {}", result.name)))
                });
                // Selected, so `d` finishes what was just captured.
                self.select_task(added);
            }
            Purpose::Find | Purpose::FilterDue => {}
            Purpose::ImportPath => {
                let path = expand_home(&value);
                self.act(|app| {
                    let document = tracker_app::import::read_export(&path)?;
                    let imported = tracker_app::import::import(&mut app.context, document)?;
                    app.context.ensure_inbox()?;
                    Ok(with_warnings(
                        format!("imported {} operations", imported.operations),
                        imported.warnings,
                    ))
                });
                // Still empty after a failed import: offer the choice again.
                if tracker_app::import::is_empty(&self.context).unwrap_or(false) {
                    self.modal = Some(Modal::first_run());
                }
            }
            Purpose::ExportPath { log } => {
                let path = expand_home(&value);
                self.act(|app| {
                    tracker_app::import::export_to_file(&app.context, log, &path)?;
                    let what = if log { "the log" } else { "state" };
                    Ok(Message::Info(format!(
                        "exported {what} to {}",
                        path.display()
                    )))
                });
            }
            Purpose::NewProject => self.change_project(ProjectChange::Add {
                name: value,
                key: None,
            }),
            Purpose::RenameProject(project) => self.change_project(ProjectChange::Rename {
                project: project.to_string(),
                name: value,
            }),
            Purpose::ProjectKey(project) => self.change_project(ProjectChange::Key {
                project: project.to_string(),
                key: value,
            }),
            Purpose::AddBlocker(task) => {
                self.change_dependency(task, value, true);
                let selected = 0;
                self.modal = Some(Modal::Deps { task, selected });
            }
        }
    }

    fn confirmed(&mut self, action: Confirmed) {
        match action {
            Confirmed::Cancel(task) => self.apply_status(task, TaskStatus::Cancelled),
            Confirmed::Archive(project) => self.change_project(ProjectChange::Archive {
                project: project.to_string(),
            }),
            Confirmed::Move(choice) => self.apply_move(choice),
        }
    }
}

/// A path a person typed, with a leading `~/` meaning their home directory.
fn expand_home(value: &str) -> std::path::PathBuf {
    match (value.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => std::path::PathBuf::from(home).join(rest),
        _ => std::path::PathBuf::from(value),
    }
}

/// The result, with any warnings after it.
pub(crate) fn with_warnings(text: String, warnings: Vec<String>) -> Message {
    if warnings.is_empty() {
        Message::Info(text)
    } else {
        Message::Warning(format!("{text}; {}", warnings.join("; ")))
    }
}
