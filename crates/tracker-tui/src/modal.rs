//! Pop-ups over the columns: prompts, confirmations and pickers. Each one
//! collects input first; the store is written only once the user confirms,
//! so no write lock is held while they type.

use tracker_core::{ProjectId, TaskId};

use crate::{
    form::{Form, PersonChoice},
    input::Input,
};

pub enum Modal {
    /// One line of text; `purpose` says what Enter does with it.
    Prompt {
        title: String,
        input: Input,
        purpose: Purpose,
    },
    /// A `y`/`n` question before something hard to undo.
    Confirm { prompt: String, action: Confirmed },
    /// The full add form or the edit form.
    Form(Box<Form>),
    /// Choose one of several options with `j`/`k` and Enter.
    Pick {
        title: String,
        options: Vec<(String, Choice)>,
        selected: usize,
    },
    /// A task's dependencies: `a` adds a blocker, `x` removes the selected one.
    Deps { task: TaskId, selected: usize },
}

/// What picking an option does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Move a task to the project; asks first.
    MoveTask {
        task: TaskId,
        target: ProjectId,
    },
    /// Move every open task of `source` to the project; asks first.
    MoveAll {
        source: ProjectId,
        target: ProjectId,
    },
    /// Assign the task to the person, or unassign it.
    Assign {
        task: TaskId,
        person: PersonChoice,
    },
    Ranking {
        project: ProjectId,
        mode: tracker_core::RankingMode,
    },
    /// First run: create the Inbox and begin.
    Fresh,
    /// First run: import an export file.
    ImportFile,
    /// Export the state, or with `log` the full log, to a file.
    Export {
        log: bool,
    },
    /// What the key does where the menu was opened.
    Key(char),
    /// Open the picker or prompt for one filter.
    Filter(FilterKind),
    Label(Option<String>),
    Status(Option<tracker_core::TaskStatus>),
    Priority(Option<tracker_core::Priority>),
    Sort(tracker_core::TaskSort),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterKind {
    Label,
    Status,
    Due,
    Priority,
    Sort,
    Reverse,
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    QuickAdd,
    /// Make the task depend on the task named in the prompt.
    AddBlocker(TaskId),
    NewProject,
    RenameProject(ProjectId),
    ProjectKey(ProjectId),
    ImportPath,
    Find,
    FilterDue,
    ExportPath {
        log: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirmed {
    Cancel(TaskId),
    Archive(ProjectId),
    Move(Choice),
}

impl Modal {
    pub fn first_run() -> Self {
        Self::Pick {
            title: "Welcome to Tracker: this store is empty".to_owned(),
            options: vec![
                ("Start fresh".to_owned(), Choice::Fresh),
                (
                    "Import a state or log export".to_owned(),
                    Choice::ImportFile,
                ),
            ],
            selected: 0,
        }
    }

    pub fn prompt(title: impl Into<String>, purpose: Purpose) -> Self {
        Self::Prompt {
            title: title.into(),
            input: Input::default(),
            purpose,
        }
    }
}
