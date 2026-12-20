//! Pop-ups over the columns: prompts, confirmations and pickers. Each one
//! collects input first; the store is written only once the user confirms,
//! so no write lock is held while they type.

use tracker_core::{ProjectId, TaskId};

use crate::{form::Form, input::Input};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Move a task to the project; asks first.
    MoveTask { task: TaskId, target: ProjectId },
    /// Move every open task of `source` to the project; asks first.
    MoveAll {
        source: ProjectId,
        target: ProjectId,
    },
    Ranking {
        project: ProjectId,
        mode: tracker_core::RankingMode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    QuickAdd,
    /// Make the task depend on the task named in the prompt.
    AddBlocker(TaskId),
    NewProject,
    RenameProject(ProjectId),
    ProjectKey(ProjectId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmed {
    Cancel(TaskId),
    Archive(ProjectId),
    Move(Choice),
}

impl Modal {
    pub fn prompt(title: impl Into<String>, purpose: Purpose) -> Self {
        Self::Prompt {
            title: title.into(),
            input: Input::default(),
            purpose,
        }
    }
}
