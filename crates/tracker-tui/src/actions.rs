//! What the action keys do: each runs one `tracker-app` call, then reloads.
//! Errors and warnings go to the status bar, worded as the CLI words them;
//! a rejected action never ends the TUI.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use tracker_app::tasks::{self, NewTask};
use tracker_core::{TaskId, TaskStatus};

use crate::{
    App,
    app::{Message, Scope},
    form::{Form, Mode, Outcome},
    input::Edit,
    modal::{Confirmed, Modal, Purpose},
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
        let form = Form::add(self.target_project());
        self.modal = Some(Modal::Form(Box::new(form)));
    }

    pub(crate) fn edit_form(&mut self) {
        let Some(task) = self
            .selected_task()
            .and_then(|task| self.view.tasks.get(&task))
        else {
            return;
        };
        self.modal = Some(Modal::Form(Box::new(Form::edit(task))));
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
                if edit.is_empty() {
                    return Ok((Some(task), Message::Info("nothing changed".to_owned())));
                }
                tasks::edit_task(&mut self.context, task, edit)?;
                Ok((
                    Some(task),
                    Message::Info(format!("edited {}", self.context.display_task(task)?)),
                ))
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
        tracker_app::ids::DisplayIds::new(&self.view).get(task)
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
            Modal::Confirm { prompt, action } => match key.code {
                KeyCode::Char('y' | 'Y') => self.confirmed(action),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {}
                _ => self.modal = Some(Modal::Confirm { prompt, action }),
            },
        }
    }

    fn submit(&mut self, purpose: Purpose, value: Option<String>) {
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
        }
    }

    fn confirmed(&mut self, action: Confirmed) {
        match action {
            Confirmed::Cancel(task) => self.apply_status(task, TaskStatus::Cancelled),
            Confirmed::Archive(_) => {}
        }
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
