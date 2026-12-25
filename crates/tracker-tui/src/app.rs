//! The TUI's state and how input changes it, kept apart from drawing so it
//! can be tested without a terminal.

use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use tracker_app::{
    Context,
    people::{Me, ShareCodes, WithOthers},
    projects::ProjectSummary,
};
use tracker_core::{
    Assignees, Factor, ProjectId, RankFilter, TaskId, TaskStatus, View, open_blockers, rank,
};

use crate::modal::Modal;

/// The panes, in the order `Tab` visits them: projects with views below
/// them, then the task list and the detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Projects,
    Views,
    Tasks,
    Detail,
}

impl Focus {
    const COUNT: usize = 4;

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Projects => 0,
            Self::Views => 1,
            Self::Tasks => 2,
            Self::Detail => 3,
        }
    }

    fn from_index(index: usize) -> Self {
        match index % Self::COUNT {
            0 => Self::Projects,
            1 => Self::Views,
            2 => Self::Tasks,
            _ => Self::Detail,
        }
    }

    /// Whether task keys (start, edit, ...) act on the selected task here.
    pub(crate) fn on_tasks(self) -> bool {
        matches!(self, Self::Tasks | Self::Detail)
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
    /// Open tasks assigned to me, waiting ones too, as `tracker list --for
    /// me` orders them (sharing design §6.8).
    Mine,
    /// Tasks with filters and a sort, as `tracker list`.
    All,
}

impl ListView {
    /// The rows of the views pane, top to bottom.
    pub const ALL: [Self; 3] = [Self::Next, Self::Mine, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Next => "Next",
            Self::Mine => "Mine",
            Self::All => "All",
        }
    }
}

/// Whether `project` is shared: for now, whether its ops name anyone but
/// me. The one place to switch to the verified roster once it exists.
pub fn is_shared(view: &View, me: &Me, project: ProjectId) -> bool {
    view.people
        .values()
        .any(|person| person.project == project && !me.is_me(person.id))
}

/// A row of the task list.
#[derive(Debug, Clone)]
pub struct Row {
    pub task: TaskId,
    /// The ranking explanation, in the Next view.
    pub factors: Vec<Factor>,
    pub blocked: bool,
}

/// The filters and sort of `tracker list` and `tracker find`. Next uses only
/// the label, as `tracker next --label` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filters {
    pub label: Option<String>,
    pub status: Option<TaskStatus>,
    pub due: Option<jiff::civil::Date>,
    pub priority: Option<tracker_core::Priority>,
    pub sort: tracker_core::TaskSort,
    pub reverse: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            label: None,
            status: None,
            due: None,
            priority: None,
            sort: tracker_core::TaskSort::Name,
            reverse: false,
        }
    }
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
    /// The store's local project aliases, read with the view.
    pub aliases: tracker_app::ids::Aliases,
    /// Who "me" is, read with the view.
    pub me: Me,
    /// The share codes of the people of shared projects, read with the view.
    pub codes: ShareCodes,
    /// The projects that have other people, read with the view: where the
    /// detail and rows name who created and who has a task.
    pub others: WithOthers,
    /// Next shows every task, whoever has it, as `tracker next --everyone`.
    pub everyone: bool,
    pub projects: Vec<ProjectSummary>,
    /// Shared projects this account left: All projects leaves their tasks
    /// out, as `tracker next` and `list` do; selecting one shows them.
    pub left: std::collections::BTreeSet<ProjectId>,
    /// Shared projects whose owner removed this account, shown as left ones
    /// are.
    pub removed: std::collections::BTreeSet<ProjectId>,
    /// The rows of the projects pane.
    pub entries: Vec<Scope>,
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
    pub modal: Option<Modal>,
    /// The form asked for `$EDITOR`; the event loop runs it.
    pub(crate) editing_notes: bool,
    /// The terminal's size at the last draw, for finding what a click hit.
    pub area: ratatui::layout::Rect,
    /// Whether the projects column lists archived projects too.
    pub show_archived: bool,
    /// While set, the list shows what `tracker find` finds for it.
    pub search: Option<String>,
    pub filters: Filters,
    /// Colours from `config.toml`, read once at start.
    pub theme: crate::theme::Theme,
    /// The store's `data_version` when last read; another process's write
    /// changes it.
    data_version: i64,
    /// When the store is next checked for outside changes; input does not
    /// postpone it.
    next_check: std::time::Instant,
    quit: bool,
}

impl App {
    /// Opens the store the CLI would use, on the project the CLI would use
    /// here (`.tracker.toml`, then `default_project`), else on All projects,
    /// as `tracker next` covers every project then.
    /// A store with nothing in it opens on the first-run choice instead.
    pub fn open() -> anyhow::Result<Self> {
        let mut context = Context::open()?;
        // Before anything creates the Inbox, since import needs an empty store.
        let mut app = if tracker_app::import::is_empty(&context)? {
            Self::first_run(context)?
        } else {
            context.ensure_inbox()?;
            let project = tracker_app::tasks::project_filter(&context, None, false)?;
            Self::new(context, project)?
        };
        app.theme = crate::theme::Theme::load();
        Ok(app)
    }

    pub fn new(mut context: Context, project: Option<ProjectId>) -> anyhow::Result<Self> {
        let view = context.ensure_inbox()?;
        Self::build(context, view, project)
    }

    /// An empty store: offer to start fresh or import an export.
    pub fn first_run(context: Context) -> anyhow::Result<Self> {
        let view = context.view()?;
        let mut app = Self::build(context, view, None)?;
        app.modal = Some(Modal::first_run());
        Ok(app)
    }

    fn build(context: Context, view: View, project: Option<ProjectId>) -> anyhow::Result<Self> {
        let mut app = Self {
            context,
            view,
            aliases: tracker_app::ids::Aliases::new(),
            me: Me::default(),
            codes: ShareCodes::default(),
            others: WithOthers::default(),
            everyone: false,
            projects: Vec::new(),
            left: std::collections::BTreeSet::new(),
            removed: std::collections::BTreeSet::new(),
            entries: Vec::new(),
            entry: 0,
            scope: project.map_or(Scope::AllProjects, Scope::Project),
            list_view: ListView::Next,
            rows: Vec::new(),
            row: 0,
            detail_scroll: 0,
            focus: Focus::Tasks,
            zoomed: false,
            help: false,
            message: None,
            modal: None,
            editing_notes: false,
            area: ratatui::layout::Rect::default(),
            show_archived: false,
            search: None,
            filters: Filters::default(),
            theme: crate::theme::Theme::default(),
            data_version: 0,
            next_check: std::time::Instant::now() + crate::REFRESH_INTERVAL,
            quit: false,
        };
        app.reload()?;
        app.entry = app
            .entries
            .iter()
            .position(|entry| *entry == app.scope)
            .unwrap_or(0);
        Ok(app)
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    /// Reads the store again, keeping the selected task and project where
    /// they still exist.
    pub fn reload(&mut self) -> anyhow::Result<()> {
        self.data_version = self.context.store.data_version()?;
        let selected = self.selected_task();
        self.view = self.context.view()?;
        self.aliases = self.context.aliases()?;
        self.me = self.context.identity()?;
        self.codes = self.context.share_codes()?;
        self.others = self.context.with_others(&self.view, &self.me)?;
        self.projects =
            tracker_app::projects::project_summaries(&self.context, self.show_archived)?;
        self.left = tracker_app::projects::left_projects(&self.context)?;
        self.removed = tracker_app::projects::removed_projects(&self.context)?;
        if let Scope::Project(project) = self.scope
            && !self.projects.iter().any(|p| p.project.id == project)
        {
            self.scope = Scope::AllProjects;
        }
        self.entries = std::iter::once(Scope::AllProjects)
            .chain(
                self.projects
                    .iter()
                    .map(|summary| Scope::Project(summary.project.id)),
            )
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
        let filters = &self.filters;
        let plain = |tasks: Vec<tracker_core::Task>, view: &View| -> Vec<Row> {
            tasks
                .into_iter()
                .map(|task| Row {
                    task: task.id,
                    factors: Vec::new(),
                    blocked: !open_blockers(view, task.id).is_empty(),
                })
                .collect()
        };
        self.rows = if let Some(text) = &self.search {
            let tasks = tracker_app::tasks::find_tasks(
                &self.context,
                text,
                project,
                filters.label.as_deref(),
                filters.sort,
                filters.reverse,
            )?;
            plain(tasks, &self.view)
        } else {
            match self.list_view {
                ListView::Next => rank(
                    &self.view,
                    jiff::ZonedDateTime::now().date(),
                    &RankFilter {
                        project,
                        label: filters.label.clone(),
                        assignees: if self.everyone {
                            Assignees::Everyone
                        } else {
                            Assignees::Me(self.me.ids.clone())
                        },
                    },
                )
                .into_iter()
                .map(|ranked| Row {
                    task: ranked.task.id,
                    factors: ranked.factors,
                    blocked: !ranked.open_blockers.is_empty(),
                })
                .collect(),
                ListView::Mine => {
                    let filter = tracker_store::ListFilter {
                        project,
                        label: filters.label.clone(),
                        ..Default::default()
                    };
                    let mine = Assignees::Person(self.me.ids.clone());
                    let mut tasks = tracker_app::tasks::list_tasks(
                        &self.context,
                        &filter,
                        tracker_core::TaskSort::Name,
                        false,
                    )?;
                    tasks.retain(|task| {
                        mine.includes(task)
                            && matches!(
                                task.status,
                                TaskStatus::Pending | TaskStatus::Active | TaskStatus::Waiting
                            )
                    });
                    plain(tasks, &self.view)
                }
                ListView::All => {
                    let filter = tracker_store::ListFilter {
                        project,
                        label: filters.label.clone(),
                        status: filters.status,
                        due: filters.due,
                        priority: filters.priority,
                    };
                    let tasks = tracker_app::tasks::list_tasks(
                        &self.context,
                        &filter,
                        filters.sort,
                        filters.reverse,
                    )?;
                    plain(tasks, &self.view)
                }
            }
        };
        if project.is_none() {
            let (left, removed) = (&self.left, &self.removed);
            let view = &self.view;
            self.rows.retain(|row| {
                view.tasks.get(&row.task).is_none_or(|task| {
                    !left.contains(&task.project) && !removed.contains(&task.project)
                })
            });
        }
        Ok(())
    }

    /// Reloads if another process (the CLI, sync) changed the store since
    /// the last read. Returns whether it did.
    pub fn refresh_if_changed(&mut self) -> anyhow::Result<bool> {
        if self.context.store.data_version()? == self.data_version {
            return Ok(false);
        }
        self.reload()?;
        Ok(true)
    }

    /// How long the event loop may wait for input before the next check.
    pub fn until_check(&self, now: std::time::Instant) -> std::time::Duration {
        self.next_check.saturating_duration_since(now)
    }

    /// Checks for outside changes if the interval has passed since the last
    /// check. Returns whether the screen needs drawing. An error is shown
    /// rather than returned, so a busy store does not end the TUI.
    pub fn check_if_due(&mut self, now: std::time::Instant) -> bool {
        if now < self.next_check {
            return false;
        }
        self.next_check = now + crate::REFRESH_INTERVAL;
        self.refresh_if_changed().unwrap_or_else(|error| {
            self.message = Some(Message::Error(format!("{error:#}")));
            true
        })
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

    /// Applies `event`. Returns whether the screen may have changed, so that
    /// events it ignores, such as each movement of the pointer, draw nothing.
    pub fn handle(&mut self, event: Event) -> anyhow::Result<bool> {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => self.handle_key(key)?,
            Event::Mouse(mouse)
                if self.modal.is_none()
                    && !self.help
                    && matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::ScrollDown
                            | MouseEventKind::ScrollUp
                    ) =>
            {
                self.handle_mouse(mouse)?;
            }
            Event::Resize(..) => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn handle_key(&mut self, key: KeyEvent) -> anyhow::Result<()> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return Ok(());
        }
        if self.modal.is_some() {
            self.handle_modal(key);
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
            KeyCode::Char('a') => self.quick_add(),
            KeyCode::Char('A') => self.add_form(),
            KeyCode::Char('e') if self.focus.on_tasks() => self.edit_form(),
            KeyCode::Char('D') if self.focus.on_tasks() => self.dependencies(),
            KeyCode::Char('m') => self.move_picker(),
            KeyCode::Char('@') if self.focus.on_tasks() => self.assign_picker(),
            KeyCode::Char('E') => self.toggle_everyone()?,
            KeyCode::Char('x') => self.action_menu(),
            KeyCode::Char('J') if self.focus.on_tasks() => self.reorder(false),
            KeyCode::Char('K') if self.focus.on_tasks() => self.reorder(true),
            KeyCode::Char(key @ ('n' | 'r' | 'K' | 'X' | 'R' | '.'))
                if self.focus == Focus::Projects =>
            {
                self.project_key(key);
            }
            KeyCode::Char('s') if self.focus.on_tasks() => {
                self.set_status(TaskStatus::Active);
            }
            KeyCode::Char('d') if self.focus.on_tasks() => {
                self.set_status(TaskStatus::Done);
            }
            KeyCode::Char('w') if self.focus.on_tasks() => {
                self.set_status(TaskStatus::Waiting);
            }
            KeyCode::Char('c') if self.focus.on_tasks() => {
                self.set_status(TaskStatus::Cancelled);
            }
            KeyCode::Char('o') if self.focus.on_tasks() => {
                self.set_status(TaskStatus::Pending);
            }
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('+') => self.zoomed = !self.zoomed,
            KeyCode::Char('l') | KeyCode::Tab | KeyCode::Right => {
                self.focus = Focus::from_index(self.focus.index() + 1);
            }
            KeyCode::Char('h') | KeyCode::BackTab | KeyCode::Left => {
                self.focus = Focus::from_index(self.focus.index() + Focus::COUNT - 1);
            }
            KeyCode::Char('1') => self.focus = Focus::Projects,
            KeyCode::Char('2') => self.focus = Focus::Views,
            KeyCode::Char('3') => self.focus = Focus::Tasks,
            KeyCode::Char('4') => self.focus = Focus::Detail,
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1)?,
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1)?,
            KeyCode::Char('g') | KeyCode::Home => self.move_to(0)?,
            KeyCode::Char('G') | KeyCode::End => self.move_to(usize::MAX)?,
            KeyCode::Enter => match self.focus {
                Focus::Projects | Focus::Views => self.focus = Focus::Tasks,
                Focus::Tasks => self.focus = Focus::Detail,
                Focus::Detail => {}
            },
            KeyCode::Char('/') => self.find_prompt(),
            KeyCode::Char('f') => self.filter_menu(),
            KeyCode::Esc => {
                if self.search.is_some() && self.focus.on_tasks() {
                    self.search = None;
                    self.row = 0;
                    self.load_rows()?;
                } else if self.zoomed {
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

    /// A click focuses the column and selects the row under it; the wheel
    /// scrolls the column under the pointer.
    fn handle_mouse(&mut self, mouse: MouseEvent) -> anyhow::Result<()> {
        let main = crate::ui::main_area(self.area);
        let Some((column, rect)) = crate::ui::columns(main, self.zoomed, self.focus)
            .into_iter()
            .find(|(_, rect)| rect.contains((mouse.column, mouse.row).into()))
        else {
            return Ok(());
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.message = None;
                self.focus = column;
                // Inside the border; lists scroll so the selection shows.
                let height = usize::from(rect.height.saturating_sub(2));
                let Some(line) = usize::from(mouse.row)
                    .checked_sub(usize::from(rect.y) + 1)
                    .filter(|line| *line < height)
                else {
                    return Ok(());
                };
                match column {
                    Focus::Projects => {
                        let offset = self.entry.saturating_sub(height - 1);
                        if offset + line < self.entries.len() {
                            self.move_to(offset + line)?;
                        }
                    }
                    Focus::Views => {
                        if line < ListView::ALL.len() {
                            self.move_to(line)?;
                        }
                    }
                    Focus::Tasks => {
                        let offset = self.row.saturating_sub(height - 1);
                        if offset + line < self.rows.len() {
                            self.move_to(offset + line)?;
                        }
                    }
                    Focus::Detail => {}
                }
            }
            MouseEventKind::ScrollDown => {
                self.focus = column;
                self.move_by(1)?;
            }
            MouseEventKind::ScrollUp => {
                self.focus = column;
                self.move_by(-1)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn move_by(&mut self, delta: isize) -> anyhow::Result<()> {
        let current = match self.focus {
            Focus::Projects => self.entry,
            Focus::Views => self.view_index(),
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
            Focus::Views => {
                let view = ListView::ALL[index.min(ListView::ALL.len() - 1)];
                if view != self.list_view {
                    self.list_view = view;
                    self.row = 0;
                    self.detail_scroll = 0;
                    self.load_rows()?;
                }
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

    /// The views pane's selected row: the view the list shows.
    pub(crate) fn view_index(&self) -> usize {
        ListView::ALL
            .iter()
            .position(|view| *view == self.list_view)
            .unwrap_or(0)
    }

    /// `E`: Next shows everyone's tasks, or again mine and unassigned ones.
    fn toggle_everyone(&mut self) -> anyhow::Result<()> {
        self.everyone = !self.everyone;
        if self.list_view == ListView::Next {
            self.row = 0;
            self.detail_scroll = 0;
            self.load_rows()?;
        }
        self.message = Some(Message::Info(format!(
            "Next shows {}",
            self.next_audience()
        )));
        Ok(())
    }

    /// Whose tasks Next shows, for its header and the status bar.
    pub(crate) fn next_audience(&self) -> &'static str {
        if self.everyone {
            "everyone's tasks"
        } else {
            "mine and unassigned"
        }
    }

    /// Moving onto a project shows its tasks.
    fn activate_entry(&mut self) -> anyhow::Result<()> {
        match self.entries.get(self.entry) {
            Some(scope) if *scope != self.scope => self.scope = *scope,
            _ => return Ok(()),
        }
        self.row = 0;
        self.detail_scroll = 0;
        self.load_rows()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ratatui::crossterm::event::KeyEvent;

    use super::*;

    pub fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let app = App::new(Context::with_store(store), None).expect("app");
        (dir, app)
    }

    fn add(app: &mut App, project: &str, title: &str) {
        tracker_app::tasks::add_task(
            &mut app.context,
            tracker_app::tasks::NewTask {
                project: Some(project.to_owned()),
                title: title.to_owned(),
                ..Default::default()
            },
        )
        .expect("add task");
        app.reload().expect("reload");
    }

    #[test]
    fn it_opens_on_the_configured_project_with_its_entry_selected() {
        let (dir, app) = app();
        let inbox = app.projects[0].project.id;
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let app = App::new(Context::with_store(store), Some(inbox)).expect("app");
        assert_eq!(app.scope, Scope::Project(inbox));
        assert_eq!(app.entries[app.entry], Scope::Project(inbox));
    }

    #[test]
    fn next_lists_open_tasks_and_all_lists_done_ones_too() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "First");
        add(&mut app, "Inbox", "Second");
        let first = app.rows[0].task;
        tracker_app::tasks::set_status(&mut app.context, "INBOX-1", tracker_core::TaskStatus::Done)
            .expect("done");
        app.reload().expect("reload");
        assert_eq!(app.rows.len(), 1, "Next leaves out done tasks");
        assert!(!app.rows[0].factors.is_empty(), "Next explains its order");

        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(app.list_view, ListView::All);
        assert_eq!(app.rows.len(), 2);
        assert!(app.rows.iter().any(|row| row.task == first));
    }

    #[test]
    fn a_write_from_another_process_appears_on_the_next_poll() {
        let (dir, mut app) = app();
        assert!(
            !app.refresh_if_changed().expect("poll"),
            "nothing changed yet"
        );
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let mut other = Context::with_store(store);
        tracker_app::tasks::add_task(
            &mut other,
            tracker_app::tasks::NewTask {
                project: Some("Inbox".to_owned()),
                title: "From the CLI".to_owned(),
                ..Default::default()
            },
        )
        .expect("add task");
        assert!(app.refresh_if_changed().expect("poll"));
        assert_eq!(app.rows.len(), 1);
    }

    #[test]
    fn steady_input_does_not_postpone_the_check_for_outside_changes() {
        let (dir, mut app) = app();
        let start = std::time::Instant::now();
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let mut other = Context::with_store(store);
        tracker_app::tasks::add_task(
            &mut other,
            tracker_app::tasks::NewTask {
                project: Some("Inbox".to_owned()),
                title: "From the CLI".to_owned(),
                ..Default::default()
            },
        )
        .expect("add task");
        // A key every 100 ms, faster than the interval, as a held key sends.
        let step = std::time::Duration::from_millis(100);
        let mut now = start;
        assert!(!app.check_if_due(now), "not due yet");
        while now < start + crate::REFRESH_INTERVAL {
            assert!(app.until_check(now) <= crate::REFRESH_INTERVAL);
            app.handle(Event::Key(KeyEvent::from(KeyCode::Char('j'))))
                .expect("key");
            now += step;
            app.check_if_due(now);
        }
        assert_eq!(app.rows.len(), 1, "the outside change shows");
        assert_eq!(app.until_check(now), crate::REFRESH_INTERVAL);
    }

    #[test]
    fn only_events_that_may_change_the_screen_ask_for_a_draw() {
        let (_dir, mut app) = app();
        app.area = ratatui::layout::Rect::new(0, 0, 100, 24);
        let mut mouse = |kind| {
            app.handle(Event::Mouse(MouseEvent {
                kind,
                column: 40,
                row: 10,
                modifiers: KeyModifiers::NONE,
            }))
            .expect("mouse")
        };
        assert!(!mouse(MouseEventKind::Moved), "pointer movement");
        assert!(!mouse(MouseEventKind::Drag(MouseButton::Left)));
        assert!(mouse(MouseEventKind::Down(MouseButton::Left)), "a click");
        assert!(mouse(MouseEventKind::ScrollDown), "the wheel");
        assert!(mouse(MouseEventKind::ScrollUp), "the wheel");
        let mut release = KeyEvent::from(KeyCode::Char('j'));
        release.kind = KeyEventKind::Release;
        assert!(!app.handle(Event::Key(release)).expect("release"));
        assert!(!app.handle(Event::FocusGained).expect("focus"));
        assert!(
            app.handle(Event::Key(KeyEvent::from(KeyCode::Char('j'))))
                .expect("key")
        );
        assert!(app.handle(Event::Resize(120, 40)).expect("resize"));
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    /// PRD §13: keystrokes to capture and finish, from the Next view.
    #[test]
    fn capture_and_finish_takes_three_keystrokes_plus_the_title() {
        let (_dir, mut app) = app();
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('3'));
        assert!(matches!(app.scope, Scope::Project(_)));

        let title = "Buy milk";
        press(&mut app, KeyCode::Char('a'));
        type_text(&mut app, title);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('d'));

        let view = app.context.view().expect("view");
        let task = view
            .tasks
            .values()
            .find(|task| task.title == title)
            .expect("captured");
        assert_eq!(task.status, TaskStatus::Done);
        assert_eq!(app.message, Some(Message::Info("done INBOX-1".to_owned())));
    }

    #[test]
    fn quick_add_under_all_projects_goes_to_the_inbox() {
        let (_dir, mut app) = app();
        assert_eq!(app.scope, Scope::AllProjects);
        press(&mut app, KeyCode::Char('a'));
        type_text(&mut app, "Somewhere");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.message, Some(Message::Info("added INBOX-1".to_owned())));
    }

    #[test]
    fn cancel_asks_first_and_errors_show_in_the_status_bar() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Task");
        press(&mut app, KeyCode::Char('c'));
        assert!(app.modal.is_some());
        press(&mut app, KeyCode::Char('n'));
        assert!(app.modal.is_none());
        assert_eq!(
            app.view.tasks.values().next().expect("task").status,
            TaskStatus::Pending
        );

        press(&mut app, KeyCode::Char('c'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            app.message,
            Some(Message::Info("cancelled INBOX-1".to_owned()))
        );

        // Next leaves out cancelled tasks; All shows it, and it cannot start.
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('s'));
        assert!(
            matches!(app.message, Some(Message::Error(_))),
            "{:?}",
            app.message
        );
        assert!(!app.should_quit());
    }

    #[test]
    fn finishing_a_blocked_task_warns() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Blocker");
        tracker_app::tasks::add_task(
            &mut app.context,
            tracker_app::tasks::NewTask {
                project: Some("Inbox".to_owned()),
                title: "Blocked".to_owned(),
                deps: vec!["INBOX-1".to_owned()],
                ..Default::default()
            },
        )
        .expect("add");
        app.reload().expect("reload");
        let blocked = app.context.task("INBOX-2").expect("task");
        app.select_task(Some(blocked));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(
            app.message,
            Some(Message::Warning(
                "done INBOX-2; completed blocked task; open blockers: Blocker".to_owned()
            ))
        );
    }

    #[test]
    fn the_full_form_adds_every_field_and_keeps_bad_input_open() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Blocker");
        press(&mut app, KeyCode::Char('A'));
        type_text(&mut app, "Full");
        press(&mut app, KeyCode::Tab);
        type_text(&mut app, "someday");
        press(&mut app, KeyCode::Enter);
        let Some(Modal::Form(form)) = &app.modal else {
            panic!("a bad date keeps the form open");
        };
        assert!(form.error.is_some());
        press(&mut app, KeyCode::Char('u'));
        press(&mut app, KeyCode::Home);
        for _ in 0.."someday".len() + 1 {
            press(&mut app, KeyCode::Delete);
        }
        type_text(&mut app, "2030-01-02");
        press(&mut app, KeyCode::Tab);
        type_text(&mut app, "high");
        press(&mut app, KeyCode::Tab);
        type_text(&mut app, "tui, m3");
        press(&mut app, KeyCode::Tab);
        type_text(&mut app, "daily");
        press(&mut app, KeyCode::Tab);
        type_text(&mut app, "INBOX-1");
        press(&mut app, KeyCode::Tab);
        assert!(app.wants_editor().is_none());
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.wants_editor(), Some(String::new()));
        app.finish_editor(Ok("Some notes\n".to_owned()));
        press(&mut app, KeyCode::BackTab);
        press(&mut app, KeyCode::Enter);
        assert!(app.modal.is_none(), "{:?}", app.message);

        let task = app.context.task("INBOX-2").expect("added");
        let view = app.context.view().expect("view");
        let task = &view.tasks[&task];
        assert_eq!(task.title, "Full");
        assert_eq!(
            task.due.map(|due| due.to_string()),
            Some("2030-01-02".to_owned())
        );
        assert_eq!(task.priority, Some(tracker_core::Priority::High));
        assert_eq!(task.labels.len(), 2);
        assert!(task.recurrence.is_some());
        assert_eq!(task.notes.as_deref(), Some("Some notes\n"));
        assert_eq!(tracker_core::open_blockers(&view, task.id).len(), 1);
    }

    #[test]
    fn the_edit_form_changes_only_what_changed() {
        let (_dir, mut app) = app();
        tracker_app::tasks::add_task(
            &mut app.context,
            tracker_app::tasks::NewTask {
                project: Some("Inbox".to_owned()),
                title: "Old".to_owned(),
                labels: vec!["keep".to_owned(), "drop".to_owned()],
                ..Default::default()
            },
        )
        .expect("add");
        app.reload().expect("reload");
        press(&mut app, KeyCode::Char('e'));
        press(&mut app, KeyCode::Char('u'));
        press(&mut app, KeyCode::Char('u'));
        // Ctrl-U clears; type the new title.
        if let Some(Modal::Form(form)) = &mut app.modal {
            form.fields[0].1 = crate::input::Input::new("New");
            form.fields[3].1 = crate::input::Input::new("keep");
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("edited INBOX-1".to_owned()))
        );
        let task = app.view.tasks.values().next().expect("task");
        assert_eq!(task.title, "New");
        assert_eq!(task.labels.iter().collect::<Vec<_>>(), ["keep"]);

        press(&mut app, KeyCode::Char('e'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("nothing changed".to_owned()))
        );
    }

    fn add_project(app: &mut App, name: &str, key: &str) {
        tracker_app::projects::change_project(
            &mut app.context,
            tracker_app::projects::ProjectChange::Add {
                name: name.to_owned(),
                key: Some(key.to_owned()),
            },
        )
        .expect("add project");
        app.reload().expect("reload");
    }

    #[test]
    fn dependencies_are_added_and_removed_from_their_pop_up() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Blocker");
        add(&mut app, "Inbox", "Blocked");
        let blocked = app.context.task("INBOX-2").expect("task");
        app.select_task(Some(blocked));
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char('a'));
        type_text(&mut app, "INBOX-1");
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("added INBOX-2 blocked by INBOX-1".to_owned()))
        );
        assert!(matches!(app.modal, Some(Modal::Deps { .. })), "stays open");
        assert_eq!(tracker_core::open_blockers(&app.view, blocked).len(), 1);

        press(&mut app, KeyCode::Char('x'));
        assert_eq!(tracker_core::open_blockers(&app.view, blocked).len(), 0);
        press(&mut app, KeyCode::Esc);
        assert!(app.modal.is_none());
    }

    #[test]
    fn a_moved_task_stays_selected_under_its_new_name() {
        let (_dir, mut app) = app();
        add_project(&mut app, "Work", "WK");
        add(&mut app, "Inbox", "Travel");
        press(&mut app, KeyCode::Char('m'));
        let Some(Modal::Pick { options, .. }) = &app.modal else {
            panic!("a project picker");
        };
        assert_eq!(options.len(), 1, "every project but the task's own");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            app.message,
            Some(Message::Info("moved INBOX-1 to WK-1".to_owned()))
        );
        assert_eq!(
            app.selected_task().map(|task| app.display(task)),
            Some("WK-1".to_owned())
        );
    }

    #[test]
    fn m_on_a_project_moves_all_its_open_tasks() {
        let (_dir, mut app) = app();
        add_project(&mut app, "Work", "WK");
        add(&mut app, "Inbox", "One");
        add(&mut app, "Inbox", "Two");
        press(&mut app, KeyCode::Char('1'));
        // All projects, Inbox, Work: the Inbox comes first by key.
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.message, Some(Message::Info("moved 2 tasks".to_owned())));
    }

    #[test]
    fn projects_are_added_renamed_rekeyed_ranked_and_archived() {
        let (_dir, mut app) = app();
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('n'));
        type_text(&mut app, "Work");
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("added WOR Work".to_owned()))
        );

        // All projects, Inbox, Work.
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('r'));
        press(&mut app, KeyCode::Char('u'));
        if let Some(Modal::Prompt { input, .. }) = &mut app.modal {
            *input = crate::input::Input::new("Job");
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("renamed WOR Job".to_owned()))
        );

        press(&mut app, KeyCode::Char('K'));
        type_text(&mut app, "JB");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.message, Some(Message::Info("key JB Job".to_owned())));

        press(&mut app, KeyCode::Char('R'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("ranking explicit JB Job".to_owned()))
        );

        press(&mut app, KeyCode::Char('X'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            app.message,
            Some(Message::Info("archived JB Job".to_owned()))
        );
        assert_eq!(app.projects.len(), 1, "archived projects are hidden");
        press(&mut app, KeyCode::Char('.'));
        assert_eq!(app.projects.len(), 2);
    }

    fn empty() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let app = App::first_run(Context::with_store(store)).expect("app");
        (dir, app)
    }

    #[test]
    fn an_empty_store_offers_import_and_export_round_trips() {
        let (dir, mut app) = app();
        add(&mut app, "Inbox", "Carried over");
        let path = dir.path().join("state.json");
        press(&mut app, KeyCode::Char('x'));
        let Some(Modal::Pick { options, .. }) = &app.modal else {
            panic!("the action menu");
        };
        let export = options
            .iter()
            .position(|(label, _)| label.starts_with("Export state"))
            .expect("export entry");
        for _ in 0..export {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        type_text(&mut app, &path.display().to_string());
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info(format!(
                "exported state to {}",
                path.display()
            )))
        );

        let (_empty_dir, mut fresh) = empty();
        assert!(matches!(fresh.modal, Some(Modal::Pick { .. })));
        assert!(
            fresh.projects.is_empty(),
            "nothing created before the choice"
        );
        press(&mut fresh, KeyCode::Char('j'));
        press(&mut fresh, KeyCode::Enter);
        type_text(&mut fresh, "/no/such/file.json");
        press(&mut fresh, KeyCode::Enter);
        assert!(matches!(fresh.message, Some(Message::Error(_))));
        assert!(
            matches!(fresh.modal, Some(Modal::Pick { .. })),
            "offered again"
        );

        press(&mut fresh, KeyCode::Char('j'));
        press(&mut fresh, KeyCode::Enter);
        type_text(&mut fresh, &path.display().to_string());
        press(&mut fresh, KeyCode::Enter);
        assert!(
            matches!(&fresh.message, Some(Message::Info(text)) if text.starts_with("imported ")),
            "{:?}",
            fresh.message
        );
        assert!(fresh.modal.is_none());
        assert_eq!(fresh.rows.len(), 1);
    }

    #[test]
    fn leaving_the_first_run_choice_starts_fresh() {
        let (_dir, mut app) = empty();
        press(&mut app, KeyCode::Esc);
        assert!(app.modal.is_none());
        assert_eq!(app.projects.len(), 1, "the Inbox");
    }

    fn mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
        app.handle(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }))
        .expect("mouse");
    }

    #[test]
    fn clicks_focus_and_select_and_the_wheel_scrolls() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "First");
        add(&mut app, "Inbox", "Second");
        app.area = ratatui::layout::Rect::new(0, 0, 100, 24);
        let click = MouseEventKind::Down(MouseButton::Left);

        // Projects: border, All projects, Inbox, then empty lines.
        mouse(&mut app, click, 5, 2);
        assert_eq!(app.focus, Focus::Projects);
        assert!(matches!(app.scope, Scope::Project(_)));
        mouse(&mut app, click, 5, 3);
        assert!(
            matches!(app.scope, Scope::Project(_)),
            "an empty line does nothing"
        );
        // Views, at the bottom of the left column: border, Next, All, border.
        mouse(&mut app, click, 5, 21);
        assert_eq!(app.focus, Focus::Views);
        assert_eq!(app.list_view, ListView::All);
        assert!(matches!(app.scope, Scope::Project(_)), "the scope stays");

        mouse(&mut app, click, 40, 2);
        assert_eq!(app.focus, Focus::Tasks);
        assert_eq!(app.row, 1);
        mouse(&mut app, MouseEventKind::ScrollUp, 40, 10);
        assert_eq!(app.row, 0);
        mouse(&mut app, MouseEventKind::ScrollDown, 80, 10);
        assert_eq!(app.focus, Focus::Detail);
        assert_eq!(app.detail_scroll, 1);
    }

    #[test]
    fn j_and_k_reorder_tasks_in_explicit_ranking() {
        let (_dir, mut app) = app();
        for title in ["One", "Two", "Three"] {
            add(&mut app, "Inbox", title);
        }
        press(&mut app, KeyCode::Char('K'));
        assert!(
            matches!(app.message, Some(Message::Error(_))),
            "computed ranking"
        );

        tracker_app::projects::change_project(
            &mut app.context,
            tracker_app::projects::ProjectChange::Ranking {
                project: "Inbox".to_owned(),
                mode: tracker_core::RankingMode::Explicit,
            },
        )
        .expect("explicit");
        app.reload().expect("reload");
        let titles = |app: &App| -> Vec<String> {
            app.rows
                .iter()
                .map(|row| app.view.tasks[&row.task].title.clone())
                .collect()
        };
        // The selection followed its task to wherever explicit order put it.
        press(&mut app, KeyCode::Char('g'));
        let first = titles(&app);
        press(&mut app, KeyCode::Char('K'));
        assert!(
            matches!(&app.message, Some(Message::Info(text)) if text.ends_with("already first"))
        );
        press(&mut app, KeyCode::Char('J'));
        let moved = titles(&app);
        assert_eq!(
            moved,
            [first[1].clone(), first[0].clone(), first[2].clone()]
        );
        assert_eq!(app.row, 1, "the moved task stays selected");
        press(&mut app, KeyCode::Char('J'));
        press(&mut app, KeyCode::Char('K'));
        assert_eq!(titles(&app), moved);
    }

    #[test]
    fn find_shows_matches_until_esc() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Write the report");
        add(&mut app, "Inbox", "Call the bank");
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "report");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.rows.len(), 1);
        assert_eq!(app.view.tasks[&app.rows[0].task].title, "Write the report");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.search, None);
        assert_eq!(app.rows.len(), 2);
    }

    #[test]
    fn filters_narrow_and_sort_the_all_view() {
        let (_dir, mut app) = app();
        tracker_app::tasks::add_task(
            &mut app.context,
            tracker_app::tasks::NewTask {
                project: Some("Inbox".to_owned()),
                title: "Labelled".to_owned(),
                labels: vec!["work".to_owned()],
                ..Default::default()
            },
        )
        .expect("add");
        add(&mut app, "Inbox", "Plain");
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('3'));
        assert_eq!(app.rows.len(), 2);

        // Label: any, then the labels in use with their counts.
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Enter);
        let Some(Modal::Pick { options, .. }) = &app.modal else {
            panic!("label picker");
        };
        assert_eq!(options[1].0, "work (1)");
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.rows.len(), 1);
        assert_eq!(
            app.message,
            Some(Message::Info("filters: label=work".to_owned()))
        );

        // Clear, then sort by title, reversed.
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.rows.len(), 2);
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..4 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..5 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        let titles: Vec<_> = app
            .rows
            .iter()
            .map(|row| app.view.tasks[&row.task].title.as_str())
            .collect();
        assert_eq!(titles, ["Plain", "Labelled"]);
        assert_eq!(app.filters.summary(), "sort=title reversed");
    }

    #[test]
    fn reload_keeps_the_selected_task() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "First");
        add(&mut app, "Inbox", "Second");
        press(&mut app, KeyCode::Char('j'));
        let selected = app.selected_task();
        add(&mut app, "Inbox", "Third");
        assert_eq!(app.selected_task(), selected);
    }

    pub const DANA: tracker_core::AccountId = tracker_core::AccountId::from_bytes([20; 16]);
    pub const LEE: tracker_core::AccountId = tracker_core::AccountId::from_bytes([22; 16]);
    pub const STRANGER: tracker_core::AccountId = tracker_core::AccountId::from_bytes([0xab; 16]);

    /// Commits the op `build` makes as `actor` (me when `None`) from another
    /// device, as sync would: what this store's own commands cannot write.
    pub fn commit_as(
        app: &mut App,
        actor: Option<tracker_core::AccountId>,
        build: impl FnOnce(&View, tracker_core::OpMeta) -> tracker_core::Op,
    ) {
        use tracker_core::{ActorId, DeviceId, Hlc, OpId, OpMeta};
        let store = &mut app.context.store;
        let device = DeviceId::from_bytes([201; 16]);
        let actor = actor.unwrap_or_else(|| {
            store
                .local_identity()
                .expect("identity")
                .expect("the store has written")
                .0
        });
        let wall_ms = store
            .all_ops()
            .expect("ops")
            .iter()
            .map(|op| op.hlc.wall_ms())
            .max()
            .expect("ops exist")
            + 1;
        let mut id = [0; 16];
        id[..8].copy_from_slice(&wall_ms.to_be_bytes());
        id[8..].copy_from_slice(&actor.as_bytes()[..8]);
        let meta = OpMeta {
            id: OpId::from_bytes(id),
            device,
            actor: ActorId::from_bytes(*actor.as_bytes()),
            hlc: Hlc::new(wall_ms, 0, device),
        };
        let op = build(&store.load_view().expect("view"), meta);
        store.commit_local(&op, wall_ms).expect("commit");
        app.reload().expect("reload");
    }

    /// Puts a person into `project` as an invitation and, when named, their
    /// acceptance would: `member.invite` by me, `member.set` by them.
    /// Sharing is not built yet, so the ops go into the store directly.
    pub fn add_person(
        app: &mut App,
        project: &str,
        person: tracker_core::AccountId,
        code: u8,
        name: Option<&str>,
    ) {
        let project = app.context.project(Some(project)).expect("project");
        commit_as(app, None, |view, meta| {
            let account = tracker_core::SyncAccountId::from_bytes([code; 32]);
            tracker_core::invite_member(view, project, person, account, meta).expect("invite")
        });
        // Encoded by hand, as another person's client may have written it:
        // `set_member_name` refuses the control characters some tests use.
        if let Some(name) = name {
            commit_as(app, Some(person), |_, meta| tracker_core::Op {
                id: meta.id,
                device: meta.device,
                actor: meta.actor,
                hlc: meta.hlc,
                project,
                kind: tracker_core::OpKind::MemberSet,
                kind_ver: 1,
                body: tracker_core::encode_body(&tracker_core::MemberSet {
                    person,
                    name: Some(name.to_owned()),
                    left: None,
                })
                .expect("body"),
            });
        }
    }

    /// Shares `project` as mine, with `people` on its roster as a verified
    /// roster would list them, so the project has other people.
    pub fn put_on_roster(app: &mut App, project: &str, people: &[(tracker_core::AccountId, u8)]) {
        use tracker_store::{RosterEntryRecord, RosterRecord, SharedProject, SharedRole};
        let project = app.context.project(Some(project)).expect("project");
        let owner = tracker_core::SyncAccountId::from_bytes([0x60; 32]);
        let stream = [0x61; 32];
        let entry = |index: u64, record: RosterRecord| RosterEntryRecord {
            index,
            record,
            entry: format!(r#"{{"index":{index}}}"#),
        };
        let mut entries = vec![entry(
            1,
            RosterRecord::Owner {
                account_key: [0x62; 32],
                person: app.me.current.expect("the store has written"),
                epoch: 1,
            },
        )];
        for &(person, code) in people {
            entries.push(entry(
                entries.len() as u64 + 1,
                RosterRecord::Add {
                    account: tracker_core::SyncAccountId::from_bytes([code; 32]),
                    account_key: [code; 32],
                    person,
                    epoch: 1,
                },
            ));
        }
        let store = &app.context.store;
        store
            .commit_roster_entries(owner, &stream, &entries)
            .expect("roster");
        store
            .replace_shared_projects(&[SharedProject {
                project,
                stream,
                owner,
                owner_key: [0x62; 32],
                role: SharedRole::Own,
            }])
            .expect("shared");
        app.reload().expect("reload");
    }

    fn assign(app: &mut App, tasks: &[&str], person: Option<&str>) {
        let tasks: Vec<String> = tasks.iter().map(|task| (*task).to_owned()).collect();
        tracker_app::tasks::assign_tasks(&mut app.context, &tasks, person).expect("assign");
        app.reload().expect("reload");
    }

    /// Assigns a task to someone no project knows, as a stale value would.
    pub fn assign_unknown(app: &mut App, task: &str) {
        let task = app.context.task(task).expect("task");
        commit_as(app, None, |view, meta| {
            let patch = tracker_core::TaskPatch {
                assignee: Some(Some(STRANGER)),
                ..Default::default()
            };
            tracker_core::set_task_fields(view, task, patch, meta).expect("assign")
        });
    }

    /// A shared project, Work, with Dana and Lee (invited, no name yet), and
    /// its tasks: WK-1 mine, WK-2 Dana's, WK-3 nobody's, WK-4 mine and
    /// waiting, WK-5 mine and done. INBOX-1 is mine too.
    pub fn shared() -> (tempfile::TempDir, App) {
        let (dir, mut app) = app();
        add_project(&mut app, "Work", "WK");
        add_person(&mut app, "Work", DANA, 0x00, Some("Dana"));
        add_person(&mut app, "Work", LEE, 0xff, None);
        put_on_roster(&mut app, "Work", &[(DANA, 0x00), (LEE, 0xff)]);
        for title in ["Mine", "Dana's", "Nobody's", "Waiting mine", "Done mine"] {
            add(&mut app, "Work", title);
        }
        add(&mut app, "Inbox", "Mine in the Inbox");
        assign(&mut app, &["WK-1", "WK-4", "WK-5", "INBOX-1"], Some("me"));
        assign(&mut app, &["WK-2"], Some("dana"));
        tracker_app::tasks::set_status(&mut app.context, "WK-4", TaskStatus::Waiting)
            .expect("wait");
        tracker_app::tasks::set_status(&mut app.context, "WK-5", TaskStatus::Done).expect("done");
        app.reload().expect("reload");
        (dir, app)
    }

    pub fn names(app: &App) -> Vec<String> {
        app.rows.iter().map(|row| app.display(row.task)).collect()
    }

    fn assignee(app: &App, task: &str) -> Option<tracker_core::AccountId> {
        let task = app.context.task(task).expect("task");
        app.view.tasks[&task].assignee
    }

    fn select(app: &mut App, task: &str) {
        let task = app.context.task(task).expect("task");
        app.select_task(Some(task));
        assert_eq!(app.selected_task(), Some(task), "listed");
    }

    #[test]
    fn mine_lists_my_open_tasks_waiting_ones_too_in_name_order() {
        let (_dir, mut app) = shared();
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.list_view, ListView::Mine);
        assert_eq!(names(&app), ["INBOX-1", "WK-1", "WK-4"]);

        // Within the session's project, as the other views.
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(names(&app), ["WK-1", "WK-4"]);
    }

    #[test]
    fn mine_is_empty_until_something_is_assigned_to_me() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Nobody's");
        app.list_view = ListView::Mine;
        app.reload().expect("reload");
        assert!(app.rows.is_empty());
        assign(&mut app, &["INBOX-1"], Some("me"));
        assert_eq!(names(&app), ["INBOX-1"]);
    }

    #[test]
    fn next_shows_mine_and_unassigned_and_e_shows_everyone() {
        let (_dir, mut app) = shared();
        let mut next = names(&app);
        next.sort();
        assert_eq!(next, ["INBOX-1", "WK-1", "WK-3"], "not Dana's, not waiting");
        assert!(!app.everyone);

        press(&mut app, KeyCode::Char('E'));
        assert!(app.everyone);
        assert!(names(&app).contains(&"WK-2".to_owned()));
        assert_eq!(
            app.message,
            Some(Message::Info("Next shows everyone's tasks".to_owned()))
        );
        press(&mut app, KeyCode::Char('E'));
        assert!(!names(&app).contains(&"WK-2".to_owned()));
        assert_eq!(
            app.message,
            Some(Message::Info("Next shows mine and unassigned".to_owned()))
        );
    }

    #[test]
    fn at_assigns_reassigns_and_unassigns_from_a_picker_of_the_projects_people() {
        let (_dir, mut app) = shared();
        select(&mut app, "WK-3");
        press(&mut app, KeyCode::Char('@'));
        let Some(Modal::Pick {
            title,
            options,
            selected,
        }) = &app.modal
        else {
            panic!("a person picker");
        };
        assert_eq!(title, "Assign WK-3 to");
        let labels: Vec<_> = options.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            ["me", "Dana", "tracker-share-1-77777-77777…", "unassigned"],
            "me first, then the others, then nobody"
        );
        assert_eq!(*selected, 3, "the current assignee: nobody");

        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("assigned WK-3 to Dana".to_owned()))
        );
        assert_eq!(assignee(&app, "WK-3"), Some(DANA));

        // Out of my Next list now; find it in All to reassign it.
        assert!(!names(&app).contains(&"WK-3".to_owned()));
        app.list_view = ListView::All;
        app.reload().expect("reload");
        select(&mut app, "WK-3");
        press(&mut app, KeyCode::Char('@'));
        let Some(Modal::Pick { selected, .. }) = &app.modal else {
            panic!("a person picker");
        };
        assert_eq!(*selected, 1, "Dana, the current assignee");
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(assignee(&app, "WK-3"), Some(LEE), "by share code");

        press(&mut app, KeyCode::Char('@'));
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("unassigned WK-3".to_owned()))
        );
        assert_eq!(assignee(&app, "WK-3"), None);
    }

    #[test]
    fn a_project_with_one_person_offers_me_and_nobody() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "Alone");
        press(&mut app, KeyCode::Char('@'));
        let Some(Modal::Pick { options, .. }) = &app.modal else {
            panic!("a person picker");
        };
        let labels: Vec<_> = options.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["me", "unassigned"]);
        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("assigned INBOX-1 to me".to_owned()))
        );
        assert_eq!(assignee(&app, "INBOX-1"), app.me.current);
    }

    #[test]
    fn keeping_an_unknown_assignee_changes_nothing() {
        let (_dir, mut app) = shared();
        assign_unknown(&mut app, "WK-3");
        app.list_view = ListView::All;
        app.reload().expect("reload");
        select(&mut app, "WK-3");
        press(&mut app, KeyCode::Char('@'));
        let Some(Modal::Pick {
            options, selected, ..
        }) = &app.modal
        else {
            panic!("a person picker");
        };
        assert_eq!(options[*selected].0, "unknown person (abababab)");
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("nothing changed".to_owned()))
        );
        assert_eq!(assignee(&app, "WK-3"), Some(STRANGER));
    }

    #[test]
    fn the_forms_choose_an_assignee() {
        let (_dir, mut app) = shared();
        // Add, in Work: the assignee field is last, on nobody.
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('A'));
        type_text(&mut app, "For Dana");
        press(&mut app, KeyCode::BackTab);
        let Some(Modal::Form(form)) = &app.modal else {
            panic!("the add form");
        };
        assert_eq!(form.chosen().map(|p| p.label.as_str()), Some("unassigned"));
        // Typing letters does not change the choice; arrows and space do.
        press(&mut app, KeyCode::Char('x'));
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Char(' '));
        let Some(Modal::Form(form)) = &app.modal else {
            panic!("the add form");
        };
        assert_eq!(form.chosen().map(|p| p.label.as_str()), Some("Dana"));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.message, Some(Message::Info("added WK-6".to_owned())));
        assert_eq!(assignee(&app, "WK-6"), Some(DANA));

        // Edit WK-1 (mine): reassign to nobody, and change the title.
        select(&mut app, "WK-1");
        press(&mut app, KeyCode::Char('e'));
        if let Some(Modal::Form(form)) = &mut app.modal {
            assert_eq!(form.chosen().map(|p| p.label.as_str()), Some("me"));
            form.fields[0].1 = crate::input::Input::new("Mine, renamed");
        }
        press(&mut app, KeyCode::BackTab);
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("edited WK-1; unassigned WK-1".to_owned()))
        );
        assert_eq!(assignee(&app, "WK-1"), None);

        // Only the assignee: back to me.
        select(&mut app, "WK-1");
        press(&mut app, KeyCode::Char('e'));
        press(&mut app, KeyCode::BackTab);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message,
            Some(Message::Info("assigned WK-1 to me".to_owned()))
        );
        let me = app.me.current;
        assert_eq!(assignee(&app, "WK-1"), me);
    }

    fn form_has_assignee(app: &App) -> bool {
        let Some(Modal::Form(form)) = &app.modal else {
            panic!("a form");
        };
        form.fields
            .iter()
            .any(|(field, _)| *field == crate::form::Field::Assignee)
    }

    #[test]
    fn the_forms_offer_an_assignee_only_where_it_says_something() {
        let (_dir, mut app) = shared();
        // The Inbox has only me.
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(
            app.scope,
            Scope::Project(app.context.project(Some("Inbox")).expect("Inbox"))
        );
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('A'));
        assert!(!form_has_assignee(&app), "adding to the Inbox");
        press(&mut app, KeyCode::Esc);
        select(&mut app, "INBOX-1");
        press(&mut app, KeyCode::Char('e'));
        assert!(!form_has_assignee(&app), "editing my Inbox task");
        press(&mut app, KeyCode::Esc);

        // Dana and Lee leave Work: only a task left with Dana offers it.
        let work = app.context.project(Some("Work")).expect("Work");
        for person in [DANA, LEE] {
            commit_as(&mut app, Some(person), |view, meta| {
                tracker_core::set_member_left(view, work, true, meta).expect("left")
            });
        }
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('E'));
        select(&mut app, "WK-2");
        press(&mut app, KeyCode::Char('e'));
        assert!(form_has_assignee(&app), "Dana still has WK-2");
        press(&mut app, KeyCode::Esc);
        select(&mut app, "WK-1");
        press(&mut app, KeyCode::Char('e'));
        assert!(!form_has_assignee(&app), "WK-1 is mine");
    }

    #[test]
    fn another_connection_assigning_a_task_shows_on_the_next_poll() {
        let (dir, mut app) = shared();
        app.list_view = ListView::Mine;
        app.reload().expect("reload");
        assert!(!names(&app).contains(&"WK-3".to_owned()));
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let mut other = Context::with_store(store);
        tracker_app::tasks::assign_tasks(&mut other, &["WK-3".to_owned()], Some("me"))
            .expect("assign");
        assert!(app.refresh_if_changed().expect("poll"));
        assert!(names(&app).contains(&"WK-3".to_owned()));
    }

    #[test]
    fn is_shared_means_someone_besides_me() {
        let (_dir, app) = shared();
        let project = |name: &str| app.context.project(Some(name)).expect("project");
        assert!(is_shared(&app.view, &app.me, project("Work")));
        assert!(!is_shared(&app.view, &app.me, project("Inbox")));
        assert_eq!(app.project_label(project("Work")), "Work [shared]");
        assert_eq!(app.project_label(project("Inbox")), "Inbox");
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
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.focus, Focus::Views);
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.focus, Focus::Projects);
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.focus, Focus::Detail);
        for (key, focus) in [
            ('1', Focus::Projects),
            ('2', Focus::Views),
            ('3', Focus::Tasks),
            ('4', Focus::Detail),
        ] {
            press(&mut app, KeyCode::Char(key));
            assert_eq!(app.focus, focus, "{key}");
        }
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, Focus::Tasks);
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, Focus::Tasks);
    }

    #[test]
    fn moving_in_projects_changes_scope_and_in_views_the_view() {
        let (_dir, mut app) = app();
        add(&mut app, "Inbox", "First");
        press(&mut app, KeyCode::Char('1'));
        // All projects, Inbox.
        assert_eq!(app.entries.len(), 2);
        press(&mut app, KeyCode::Char('G'));
        assert!(matches!(app.scope, Scope::Project(_)));
        assert_eq!(app.list_view, ListView::Next, "projects hold no views");
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(app.scope, Scope::AllProjects);

        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.list_view, ListView::Mine);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.list_view, ListView::All);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.list_view, ListView::All, "All is the last view");
        assert_eq!(app.scope, Scope::AllProjects, "the scope stays");
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.list_view, ListView::Next);

        press(&mut app, KeyCode::Char('s'));
        assert_eq!(
            app.view.tasks.values().next().map(|t| t.status),
            Some(TaskStatus::Pending),
            "task keys do nothing in Views"
        );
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
