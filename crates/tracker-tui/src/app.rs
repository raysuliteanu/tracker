//! The TUI's state and how input changes it, kept apart from drawing so it
//! can be tested without a terminal.

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tracker_app::{Context, projects::ProjectSummary};
use tracker_core::{Factor, ProjectId, RankFilter, TaskId, View, open_blockers, rank};

/// The three columns, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Projects,
    Tasks,
    Detail,
}

impl Focus {
    fn index(self) -> usize {
        match self {
            Self::Projects => 0,
            Self::Tasks => 1,
            Self::Detail => 2,
        }
    }

    fn from_index(index: usize) -> Self {
        match index % 3 {
            0 => Self::Projects,
            1 => Self::Tasks,
            _ => Self::Detail,
        }
    }
}

/// Which tasks the list shows: every project, or one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    AllProjects,
    Project(ProjectId),
}

/// How the list shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListView {
    /// Actionable tasks in rank order, as `tracker next`.
    Next,
    /// Tasks with filters and a sort, as `tracker list`.
    All,
}

/// A row of the projects column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Scope(Scope),
    View(ListView),
}

/// A row of the task list.
#[derive(Debug, Clone)]
pub struct Row {
    pub task: TaskId,
    /// The ranking explanation, in the Next view.
    pub factors: Vec<Factor>,
    pub blocked: bool,
}

/// A transient line in the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Info(String),
    Warning(String),
    Error(String),
}

pub struct App {
    pub context: Context,
    pub view: View,
    pub projects: Vec<ProjectSummary>,
    pub entries: Vec<Entry>,
    pub entry: usize,
    pub scope: Scope,
    pub list_view: ListView,
    pub rows: Vec<Row>,
    pub row: usize,
    /// How far the detail column is scrolled.
    pub detail_scroll: u16,
    pub focus: Focus,
    pub zoomed: bool,
    pub help: bool,
    pub message: Option<Message>,
    quit: bool,
}

impl App {
    /// Opens the store the CLI would use.
    pub fn open() -> anyhow::Result<Self> {
        Self::new(Context::open()?)
    }

    pub fn new(mut context: Context) -> anyhow::Result<Self> {
        let view = context.ensure_inbox()?;
        let mut app = Self {
            context,
            view,
            projects: Vec::new(),
            entries: Vec::new(),
            entry: 0,
            scope: Scope::AllProjects,
            list_view: ListView::Next,
            rows: Vec::new(),
            row: 0,
            detail_scroll: 0,
            focus: Focus::Tasks,
            zoomed: false,
            help: false,
            message: None,
            quit: false,
        };
        app.reload()?;
        Ok(app)
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    /// Reads the store again, keeping the selected task and project where
    /// they still exist.
    pub fn reload(&mut self) -> anyhow::Result<()> {
        let selected = self.selected_task();
        self.view = self.context.view()?;
        self.projects = tracker_app::projects::project_summaries(&self.context, false)?;
        if let Scope::Project(project) = self.scope
            && !self.projects.iter().any(|p| p.project.id == project)
        {
            self.scope = Scope::AllProjects;
        }
        self.entries = std::iter::once(Entry::Scope(Scope::AllProjects))
            .chain(
                self.projects
                    .iter()
                    .map(|summary| Entry::Scope(Scope::Project(summary.project.id))),
            )
            .chain([Entry::View(ListView::Next), Entry::View(ListView::All)])
            .collect();
        self.entry = self.entry.min(self.entries.len().saturating_sub(1));
        self.load_rows()?;
        self.select_task(selected);
        Ok(())
    }

    fn load_rows(&mut self) -> anyhow::Result<()> {
        let project = match self.scope {
            Scope::AllProjects => None,
            Scope::Project(project) => Some(project),
        };
        self.rows = match self.list_view {
            ListView::Next => rank(
                &self.view,
                jiff::ZonedDateTime::now().date(),
                &RankFilter {
                    project,
                    label: None,
                },
            )
            .into_iter()
            .map(|ranked| Row {
                task: ranked.task.id,
                factors: ranked.factors,
                blocked: !ranked.open_blockers.is_empty(),
            })
            .collect(),
            ListView::All => {
                let filter = tracker_store::ListFilter {
                    project,
                    ..tracker_store::ListFilter::default()
                };
                tracker_app::tasks::list_tasks(
                    &self.context,
                    &filter,
                    tracker_core::TaskSort::Name,
                    false,
                )?
                .into_iter()
                .map(|task| Row {
                    task: task.id,
                    factors: Vec::new(),
                    blocked: !open_blockers(&self.view, task.id).is_empty(),
                })
                .collect()
            }
        };
        Ok(())
    }

    pub fn selected_task(&self) -> Option<TaskId> {
        self.rows.get(self.row).map(|row| row.task)
    }

    /// Selects `task` if it is listed, else keeps the row within the list.
    pub fn select_task(&mut self, task: Option<TaskId>) {
        if let Some(index) = task.and_then(|task| self.rows.iter().position(|r| r.task == task)) {
            self.row = index;
        }
        self.row = self.row.min(self.rows.len().saturating_sub(1));
    }

    pub fn handle(&mut self, event: Event) -> anyhow::Result<()> {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => self.handle_key(key),
            _ => Ok(()),
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> anyhow::Result<()> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return Ok(());
        }
        if self.help {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?' | 'q')) {
                self.help = false;
            }
            return Ok(());
        }
        self.message = None;
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('+') => self.zoomed = !self.zoomed,
            KeyCode::Char('l') | KeyCode::Tab | KeyCode::Right => {
                self.focus = Focus::from_index(self.focus.index() + 1);
            }
            KeyCode::Char('h') | KeyCode::BackTab | KeyCode::Left => {
                self.focus = Focus::from_index(self.focus.index() + 2);
            }
            KeyCode::Char('1') => self.focus = Focus::Projects,
            KeyCode::Char('2') => self.focus = Focus::Tasks,
            KeyCode::Char('3') => self.focus = Focus::Detail,
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1)?,
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1)?,
            KeyCode::Char('g') | KeyCode::Home => self.move_to(0)?,
            KeyCode::Char('G') | KeyCode::End => self.move_to(usize::MAX)?,
            KeyCode::Enter => match self.focus {
                Focus::Projects => self.focus = Focus::Tasks,
                Focus::Tasks => self.focus = Focus::Detail,
                Focus::Detail => {}
            },
            KeyCode::Esc => {
                if self.zoomed {
                    self.zoomed = false;
                } else {
                    self.focus = match self.focus {
                        Focus::Detail => Focus::Tasks,
                        _ => Focus::Projects,
                    };
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn move_by(&mut self, delta: isize) -> anyhow::Result<()> {
        let current = match self.focus {
            Focus::Projects => self.entry,
            Focus::Tasks => self.row,
            Focus::Detail => usize::from(self.detail_scroll),
        };
        self.move_to(current.saturating_add_signed(delta))
    }

    fn move_to(&mut self, index: usize) -> anyhow::Result<()> {
        match self.focus {
            Focus::Projects => {
                self.entry = index.min(self.entries.len().saturating_sub(1));
                self.activate_entry()?;
            }
            Focus::Tasks => {
                self.row = index.min(self.rows.len().saturating_sub(1));
                self.detail_scroll = 0;
            }
            Focus::Detail => {
                self.detail_scroll = u16::try_from(index).unwrap_or(u16::MAX).min(500);
            }
        }
        Ok(())
    }

    /// Moving onto a project shows its tasks; onto a view, that view.
    fn activate_entry(&mut self) -> anyhow::Result<()> {
        match self.entries.get(self.entry) {
            Some(Entry::Scope(scope)) if *scope != self.scope => self.scope = *scope,
            Some(Entry::View(view)) if *view != self.list_view => self.list_view = *view,
            _ => return Ok(()),
        }
        self.row = 0;
        self.detail_scroll = 0;
        self.load_rows()
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyEvent;

    use super::*;

    pub fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let app = App::new(Context::with_store(store)).expect("app");
        (dir, app)
    }

    pub fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::from(code))).expect("key");
    }

    #[test]
    fn columns_cycle_and_jump() {
        let (_dir, mut app) = app();
        assert_eq!(app.focus, Focus::Tasks);
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.focus, Focus::Detail);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.focus, Focus::Projects);
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.focus, Focus::Detail);
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(app.focus, Focus::Projects);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, Focus::Tasks);
    }

    #[test]
    fn moving_in_the_projects_column_changes_scope_and_view() {
        let (_dir, mut app) = app();
        press(&mut app, KeyCode::Char('1'));
        // All projects, Inbox, Next, All.
        assert_eq!(app.entries.len(), 4);
        press(&mut app, KeyCode::Char('j'));
        assert!(matches!(app.scope, Scope::Project(_)));
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(app.list_view, ListView::All);
        assert!(matches!(app.scope, Scope::Project(_)), "the scope stays");
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(app.scope, Scope::AllProjects);
    }

    #[test]
    fn help_and_zoom_toggle_and_q_quits() {
        let (_dir, mut app) = app();
        press(&mut app, KeyCode::Char('?'));
        assert!(app.help);
        press(&mut app, KeyCode::Char('q'));
        assert!(!app.help && !app.should_quit(), "q closes help first");
        press(&mut app, KeyCode::Char('+'));
        assert!(app.zoomed);
        press(&mut app, KeyCode::Esc);
        assert!(!app.zoomed);
        press(&mut app, KeyCode::Char('q'));
        assert!(app.should_quit());
    }
}
