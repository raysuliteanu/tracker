//! Drawing the TUI from its state.

use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use tracker_app::{dates::format_date, ids::DisplayIds, people::person_name};
use tracker_core::TaskStatus;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    App, MIN_HEIGHT, MIN_WIDTH,
    app::{Focus, ListView, Message, Scope},
    form::{Field, Form},
    modal::Modal,
    theme::Theme,
};

pub fn render(frame: &mut Frame, app: &App) {
    draw(frame, app);
    drop_bidi_controls(frame.buffer_mut());
}

/// Ratatui drops control characters, but keeps a bidirectional formatting
/// character that text another account wrote can hold, with the character
/// before it, and the terminal would reorder the rest of the line.
fn drop_bidi_controls(buffer: &mut ratatui::buffer::Buffer) {
    use tracker_app::text::is_bidi_control;
    for cell in &mut buffer.content {
        if cell.symbol().chars().any(is_bidi_control) {
            let kept: String = cell
                .symbol()
                .chars()
                .filter(|&c| !is_bidi_control(c))
                .collect();
            cell.set_symbol(if kept.is_empty() { " " } else { &kept });
        }
    }
}

fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_too_small(frame, area);
        return;
    }
    let theme = app.theme.clone();
    let [main, status] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    for (column, column_area) in columns(main, app.zoomed, app.focus) {
        render_column(frame, app, &theme, column, column_area);
    }
    render_status(frame, app, &theme, status);
    if app.help {
        render_help(frame, app, &theme, main);
    }
    if let Some(modal) = &app.modal {
        render_modal(frame, app, modal, &theme, main);
    }
}

fn render_modal(frame: &mut Frame, app: &App, modal: &Modal, theme: &Theme, area: Rect) {
    match modal {
        Modal::Pick {
            title,
            options,
            selected,
        } => {
            let items: Vec<_> = options
                .iter()
                .map(|(label, _)| ListItem::new(label.clone()))
                .collect();
            let height = u16::try_from(items.len())
                .unwrap_or(u16::MAX)
                .saturating_add(2);
            let popup = centered(area, 50, height);
            frame.render_widget(Clear, popup);
            let list = List::new(items)
                .block(
                    Block::bordered()
                        .title(format!(" {title} "))
                        .border_style(theme.border(true)),
                )
                .highlight_style(theme.selected(true));
            frame.render_stateful_widget(
                list,
                popup,
                &mut ListState::default().with_selected(Some(*selected)),
            );
        }
        Modal::Deps { task, selected } => {
            let names = DisplayIds::new(&app.view, &app.aliases);
            let links = tracker_core::list_dependencies(&app.view, *task);
            let mut items: Vec<_> = links
                .iter()
                .map(|link| ListItem::new(tracker_app::tasks::dependency_line(&names, link)))
                .collect();
            if items.is_empty() {
                items.push(ListItem::new(Line::styled("No dependencies.", theme.dim())));
            }
            let height = u16::try_from(items.len())
                .unwrap_or(u16::MAX)
                .saturating_add(3);
            let popup = centered(area, 70, height);
            frame.render_widget(Clear, popup);
            let [list_area, hint] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)])
                .areas(popup.inner(ratatui::layout::Margin {
                    horizontal: 1,
                    vertical: 1,
                }));
            frame.render_widget(
                Block::bordered()
                    .title(format!(" {} is blocked by ", names.get(*task)))
                    .border_style(theme.border(true)),
                popup,
            );
            let list = List::new(items).highlight_style(theme.selected(true));
            frame.render_stateful_widget(
                list,
                list_area,
                &mut ListState::default().with_selected((!links.is_empty()).then_some(*selected)),
            );
            frame.render_widget(
                Paragraph::new(Line::styled("a add  x remove  Esc close", theme.dim())),
                hint,
            );
        }
        Modal::Prompt { title, input, .. } => {
            let popup = centered(area, 70, 3);
            frame.render_widget(Clear, popup);
            frame.render_widget(
                Paragraph::new(input.text.clone()).block(
                    Block::bordered()
                        .title(format!(" {title} (Enter to save, Esc to cancel) "))
                        .border_style(theme.border(true)),
                ),
                popup,
            );
            let before = input.text.chars().take(input.cursor).count();
            let x = popup.x + 1 + u16::try_from(before).unwrap_or(u16::MAX);
            frame.set_cursor_position((x.min(popup.right().saturating_sub(2)), popup.y + 1));
        }
        Modal::Form(form) => render_form(frame, form, theme, area),
        Modal::Confirm { prompt, .. } => {
            let text = format!("{prompt} (y/n)");
            let width = u16::try_from(text.chars().count()).unwrap_or(u16::MAX) + 4;
            let popup = centered(area, width, 3);
            frame.render_widget(Clear, popup);
            frame.render_widget(
                Paragraph::new(text)
                    .alignment(Alignment::Center)
                    .block(Block::bordered().border_style(theme.warning())),
                popup,
            );
        }
    }
}

/// Where each shown pane goes in `main`: all of them, or the focused one
/// when zoomed. Mouse handling uses it to find what was clicked.
pub fn columns(main: Rect, zoomed: bool, focus: Focus) -> Vec<(Focus, Rect)> {
    if zoomed {
        return vec![(focus, main)];
    }
    let [left, tasks, detail] = Layout::horizontal([
        Constraint::Length(24),
        Constraint::Percentage(42),
        Constraint::Fill(1),
    ])
    .areas(main);
    let views_height = u16::try_from(ListView::ALL.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let [projects, views] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(views_height)]).areas(left);
    vec![
        (Focus::Projects, projects),
        (Focus::Views, views),
        (Focus::Tasks, tasks),
        (Focus::Detail, detail),
    ]
}

/// The area above the status bar.
pub fn main_area(area: Rect) -> Rect {
    let [main, _] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    main
}

fn render_column(frame: &mut Frame, app: &App, theme: &Theme, column: Focus, area: Rect) {
    match column {
        Focus::Projects => render_projects(frame, app, theme, area),
        Focus::Views => render_views(frame, app, theme, area),
        Focus::Tasks => render_tasks(frame, app, theme, area),
        Focus::Detail => render_detail(frame, app, theme, area),
    }
}

fn block<'a>(app: &App, theme: &Theme, column: Focus, title: String) -> Block<'a> {
    let number = column.index() + 1;
    Block::bordered()
        .title(format!(" [{number}] {title} "))
        .border_style(theme.border(app.focus == column))
}

fn render_projects(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let open_total: u64 = app.projects.iter().map(|p| p.open_tasks).sum();
    let mut items = Vec::new();
    for entry in &app.entries {
        let (label, count, active) = match entry {
            Scope::AllProjects => (
                "All projects".to_owned(),
                Some(open_total),
                app.scope == Scope::AllProjects,
            ),
            Scope::Project(id) => {
                let summary = app.projects.iter().find(|p| p.project.id == *id);
                (
                    summary.map_or_else(String::new, |s| {
                        let mut label = app.project_label(*id);
                        if s.project.archived {
                            label.push_str(" [archived]");
                        }
                        if app.left.contains(id) {
                            label.push_str(" [left]");
                        }
                        if app.removed.contains(id) {
                            label.push_str(" [removed]");
                        }
                        label
                    }),
                    summary.map(|s| s.open_tasks),
                    app.scope == Scope::Project(*id),
                )
            }
        };
        let count = count.map_or_else(String::new, |count| format!(" {count}"));
        items.push(entry_item(theme, &label, &count, active));
    }
    let list = List::new(items)
        .block(block(app, theme, Focus::Projects, "Projects".to_owned()))
        .highlight_style(theme.selected(app.focus == Focus::Projects));
    let mut state = ListState::default().with_selected(Some(app.entry));
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_views(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let items: Vec<_> = ListView::ALL
        .iter()
        .map(|view| entry_item(theme, view.label(), "", app.list_view == *view))
        .collect();
    let list = List::new(items)
        .block(block(app, theme, Focus::Views, "Views".to_owned()))
        .highlight_style(theme.selected(app.focus == Focus::Views));
    let mut state = ListState::default().with_selected(Some(app.view_index()));
    frame.render_stateful_widget(list, area, &mut state);
}

/// A row of the projects or views pane, marked when it is the one shown.
fn entry_item<'a>(theme: &Theme, label: &str, count: &str, active: bool) -> ListItem<'a> {
    let marker = if active { "▸ " } else { "  " };
    let style = if active {
        theme.active()
    } else {
        Style::default()
    };
    ListItem::new(Line::from(vec![
        Span::styled(format!("{marker}{label}"), style),
        Span::styled(count.to_owned(), theme.dim()),
    ]))
}

fn render_tasks(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let names = DisplayIds::new(&app.view, &app.aliases);
    let show_project = app.scope == Scope::AllProjects;
    // As wide as the widest name, so titles line up whatever the keys' length.
    let name_width = app
        .rows
        .iter()
        .map(|row| names.get(row.task).width())
        .max()
        .unwrap_or(0);
    let items: Vec<_> = app
        .rows
        .iter()
        .filter_map(|row| {
            let task = app.view.tasks.get(&row.task)?;
            let name = names.get(task.id);
            let mut spans = vec![Span::styled(
                format!(
                    "{} {} ",
                    state_marker(task.status, row.blocked),
                    fit(&name, name_width)
                ),
                if row.blocked {
                    theme.blocked()
                } else {
                    theme.status(task.status)
                },
            )];
            if show_project {
                let project = app
                    .view
                    .projects
                    .get(&task.project)
                    .map_or("", |p| p.name.as_str());
                spans.push(Span::styled(format!("{} ", fit(project, 10)), theme.dim()));
            }
            spans.push(Span::raw(task.title.clone()));
            if let Some(assignee) = task.assignee
                && app.others.shows_assignee(&app.me, task)
            {
                let person = person_name(&app.view, &app.me, &app.codes, task.project, assignee);
                spans.push(Span::styled(format!("  @{person}"), theme.dim()));
            }
            Some(ListItem::new(Line::from(spans)))
        })
        .collect();
    let view = match app.list_view {
        ListView::Next => format!("Next: {}", app.next_audience()),
        other => other.label().to_owned(),
    };
    let summary = app.filters.summary();
    let title = match (&app.search, summary.is_empty()) {
        (Some(text), true) => format!("Find {text:?} (Esc to go back)"),
        (Some(text), false) => format!("Find {text:?} · {summary} (Esc to go back)"),
        (None, true) => view.to_owned(),
        (None, false) => format!("{view} · {summary}"),
    };
    let list = List::new(items)
        .block(block(app, theme, Focus::Tasks, title))
        .highlight_style(theme.selected(app.focus == Focus::Tasks));
    let mut state = ListState::default().with_selected((!app.rows.is_empty()).then_some(app.row));
    frame.render_stateful_widget(list, area, &mut state);
}

/// A row's state in one cell, beside its colour: without colour, and on the
/// selected row, whose highlight replaces the colour, it is the only sign.
/// Blocked first, as the colour is.
fn state_marker(status: TaskStatus, blocked: bool) -> char {
    match status {
        _ if blocked => '!',
        TaskStatus::Pending => ' ',
        TaskStatus::Active => '●',
        TaskStatus::Waiting => '○',
        TaskStatus::Done => '✓',
        TaskStatus::Cancelled => '×',
    }
}

/// `text` cut and padded to `width` terminal cells; `format!` padding counts
/// characters, and a wide character takes two cells.
fn fit(text: &str, width: usize) -> String {
    let mut fitted = String::new();
    let mut used = 0;
    for c in text.chars() {
        let cells = c.width().unwrap_or(0);
        if used + cells > width {
            break;
        }
        fitted.push(c);
        used += cells;
    }
    fitted.extend(std::iter::repeat_n(' ', width - used));
    fitted
}

fn render_detail(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let names = DisplayIds::new(&app.view, &app.aliases);
    let Some(row) = app.rows.get(app.row) else {
        let empty = Paragraph::new("No tasks here.")
            .style(theme.dim())
            .block(block(app, theme, Focus::Detail, "Task".to_owned()));
        frame.render_widget(empty, area);
        return;
    };
    let lines = crate::detail::lines(app, row, &names, theme);
    let paragraph = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((app.detail_scroll, 0))
        .block(block(app, theme, Focus::Detail, names.get(row.task)));
    frame.render_widget(paragraph, area);
}

fn render_status(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let line = match &app.message {
        Some(Message::Info(text)) => Line::raw(text.clone()),
        Some(Message::Warning(text)) => Line::styled(format!("warning: {text}"), theme.warning()),
        Some(Message::Error(text)) => Line::styled(format!("error: {text}"), theme.error()),
        None => Line::styled(crate::keys::hints(app.focus), theme.dim()),
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn render_help(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let lines: Vec<Line> = crate::keys::help(app.focus)
        .into_iter()
        .map(|(key, what)| {
            Line::from(vec![
                Span::styled(format!("{key:>12}  "), theme.active()),
                Span::raw(what),
            ])
        })
        .collect();
    let height = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let popup = centered(area, 60, height);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(" Keys (Esc to close) ")
                .border_style(theme.border(true)),
        ),
        popup,
    );
}

fn render_form(frame: &mut Frame, form: &Form, theme: &Theme, area: Rect) {
    let mut lines = Vec::new();
    let mut cursor = None;
    for (index, (field, input)) in form.fields.iter().enumerate() {
        let focused = index == form.focus;
        let label = Span::styled(
            format!("{:>11}: ", field.label()),
            if focused { theme.active() } else { theme.dim() },
        );
        let value = if *field == Field::Assignee {
            let chosen = form.chosen().map_or("", |person| person.label.as_str());
            Span::raw(format!("< {chosen} >"))
        } else if *field == Field::Notes {
            let notes = form.notes.as_deref().unwrap_or("");
            let first = notes.lines().next().unwrap_or("");
            let more = if notes.lines().count() > 1 {
                " …"
            } else {
                ""
            };
            Span::raw(format!("{first}{more}"))
        } else {
            if focused {
                let before = input.text.chars().take(input.cursor).count();
                cursor = Some((13 + u16::try_from(before).unwrap_or(u16::MAX), index));
            }
            Span::raw(input.text.clone())
        };
        lines.push(Line::from(vec![label, value]));
        if focused && !field.hint().is_empty() {
            lines.push(Line::styled(
                format!("             {}", field.hint()),
                theme.dim(),
            ));
        }
    }
    lines.push(Line::raw(""));
    match &form.error {
        Some(error) => lines.push(Line::styled(format!("error: {error}"), theme.error())),
        None => lines.push(Line::styled(
            "Tab/↑↓ field  Enter save  Esc cancel",
            theme.dim(),
        )),
    }
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX) + 2;
    let popup = centered(area, 76, height);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(format!(" {} ", form.title()))
                .border_style(theme.border(true)),
        ),
        popup,
    );
    if let Some((x, row)) = cursor {
        let y = popup.y + 1 + u16::try_from(row).unwrap_or(0);
        frame.set_cursor_position(((popup.x + 1 + x).min(popup.right().saturating_sub(2)), y));
    }
}

/// A rectangle `width` by `height` in the middle of `area`.
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn render_too_small(frame: &mut Frame, area: Rect) {
    let message = format!(
        "Terminal too small: {}×{}, need {MIN_WIDTH}×{MIN_HEIGHT}",
        area.width, area.height
    );
    let y = area.height / 2;
    frame.render_widget(
        Paragraph::new(message).alignment(Alignment::Center),
        Rect::new(area.x, area.y + y, area.width, 1.min(area.height)),
    );
}

/// A due date as the CLI shows it, red once it has passed.
pub fn due_span(due: jiff::civil::Date, status: TaskStatus, theme: &Theme) -> Span<'static> {
    let overdue = due < jiff::ZonedDateTime::now().date()
        && !matches!(status, TaskStatus::Done | TaskStatus::Cancelled);
    Span::styled(
        format_date(due),
        if overdue {
            theme.error()
        } else {
            Style::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let app = App::new(tracker_app::Context::with_store(store), None).expect("app");
        (dir, app)
    }

    fn draw(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal.draw(|frame| render(frame, app)).expect("draw");
        terminal.backend().to_string()
    }

    #[test]
    fn a_small_terminal_shows_only_the_size_it_needs() {
        let (_dir, app) = app();
        let text = draw(&app, 80, 20);
        assert!(
            text.contains("Terminal too small: 80×20, need 100×24"),
            "{text}"
        );
    }

    #[test]
    fn columns_show_projects_views_tasks_and_detail() {
        let (_dir, app) = app();
        let text = draw(&app, 100, 24);
        assert!(text.contains("[1] Projects"), "{text}");
        assert!(text.contains("[2] Views"), "{text}");
        assert!(text.contains("[3] Next"), "{text}");
        assert!(text.contains("[4] Task"), "{text}");
        assert!(!text.contains("─ views ─"), "{text}");
        assert!(text.contains("All projects"), "{text}");
        assert!(text.contains("Inbox"), "{text}");
        assert!(text.contains("No tasks here."), "{text}");
    }

    use crate::app::tests::{
        DANA, LEE, add_person, assign_unknown, commit_as, press, shared as shared_app,
    };
    use ratatui::crossterm::event::KeyCode;

    /// The whole screen at a size where the detail column shows full lines.
    fn draw_wide(app: &App) -> String {
        draw(app, 180, 40)
    }

    fn select(app: &mut App, task: &str) {
        let task = app.context.task(task).expect("task");
        app.select_task(Some(task));
    }

    #[test]
    fn rows_name_who_has_a_task_and_the_header_whose_tasks_next_shows() {
        let (_dir, mut app) = shared_app();
        assign_unknown(&mut app, "WK-3");
        press(&mut app, KeyCode::Char('E'));
        let text = draw_wide(&app);
        assert!(text.contains("[3] Next: everyone's tasks"), "{text}");
        for row in [
            "WK-1    Work       Mine  @me",
            "WK-2    Work       Dana's  @Dana",
            "WK-3    Work       Nobody's  @unknown person (abababab)",
        ] {
            assert!(text.contains(row), "{row}: {text}");
        }
        // The Inbox has only me: its row does not say the task is mine.
        assert!(text.contains("Mine in the Inbox"), "{text}");
        assert!(!text.contains("Mine in the Inbox  @"), "{text}");
        press(&mut app, KeyCode::Char('E'));
        assert!(draw_wide(&app).contains("[3] Next: mine and unassigned"));
    }

    #[test]
    fn tasks_of_a_project_with_a_local_alias_are_named_by_it() {
        let (_dir, mut app) = shared_app();
        let work = app.context.project(Some("Work")).expect("project");
        app.context
            .store
            .set_project_alias(work, "JOB")
            .expect("alias");
        app.reload().expect("reload");
        press(&mut app, KeyCode::Char('E'));
        let text = draw_wide(&app);
        assert!(text.contains("JOB-1   Work       Mine  @me"), "{text}");
        assert!(!text.contains("WK-1"), "{text}");
        select(&mut app, "JOB-2");
        assert!(draw_wide(&app).contains("JOB-2"));
    }

    #[test]
    fn detail_says_who_has_the_task_and_blockers_name_theirs() {
        let (_dir, mut app) = shared_app();
        tracker_app::tasks::change_dependency(&mut app.context, "WK-1", "WK-2", true)
            .expect("dependency");
        app.reload().expect("reload");
        let detail = |app: &mut App, task: &str| {
            select(app, task);
            draw_wide(app)
        };
        let text = detail(&mut app, "WK-1");
        assert!(text.contains("Assigned to: me"), "{text}");
        assert!(text.contains("Created by: me"), "{text}");
        assert!(text.contains("Project: Work [shared]"), "{text}");
        assert!(
            text.contains("WK-2 Dana's (Dana)"),
            "the blocker's assignee: {text}"
        );

        press(&mut app, KeyCode::Char('E'));
        assert!(detail(&mut app, "WK-2").contains("Assigned to: Dana"));
        assert!(detail(&mut app, "WK-3").contains("Assigned to: none"));
        tracker_app::tasks::assign_tasks(&mut app.context, &["WK-3".to_owned()], Some("77777"))
            .expect("assign Lee");
        app.reload().expect("reload");
        assert!(
            detail(&mut app, "WK-3").contains("Assigned to: tracker-share-1-77777-77777…"),
            "an unnamed person by the start of their share code"
        );
        assign_unknown(&mut app, "WK-3");
        assert!(detail(&mut app, "WK-3").contains("Assigned to: unknown person (abababab)"));

        // My own display name, once a shared project has one, as `view`.
        commit_as(&mut app, None, |view, meta| {
            let work = view
                .projects
                .values()
                .find(|project| project.name == "Work")
                .expect("Work")
                .id;
            tracker_core::set_member_name(view, work, "Ray".to_owned(), meta).expect("name")
        });
        let text = detail(&mut app, "WK-1");
        assert!(text.contains("Assigned to: Ray (me)"), "{text}");
        assert!(text.contains("Created by: Ray (me)"), "{text}");
        assert!(text.contains("Mine  @me"), "rows say me: {text}");

        // A task Dana's device created names her.
        let work = app.context.project(Some("Work")).expect("Work");
        commit_as(&mut app, Some(DANA), |view, meta| {
            tracker_core::add_task(
                view,
                tracker_core::AddTask {
                    project: work,
                    task: tracker_core::TaskId::from_bytes([0x70; 16]),
                    title: "Dana made it".to_owned(),
                    notes: None,
                    due: None,
                    priority: None,
                    labels: std::collections::BTreeSet::new(),
                    assignee: None,
                    created: meta.hlc.wall_ms(),
                    recurrence: None,
                },
                meta,
            )
            .expect("task")
        });
        assert!(detail(&mut app, "WK-6").contains("Created by: Dana"));
    }

    #[test]
    fn detail_in_a_project_with_only_me_names_no_one_but_someone_else() {
        let (_dir, mut app) = shared_app();
        let text = {
            select(&mut app, "INBOX-1");
            draw_wide(&app)
        };
        assert!(text.contains("Mine in the Inbox"), "{text}");
        assert!(!text.contains("Assigned to:"), "{text}");
        assert!(!text.contains("Created by:"), "{text}");

        // Dana and Lee leave Work: a task left with Dana still says so.
        let work = app.context.project(Some("Work")).expect("Work");
        for person in [DANA, LEE] {
            commit_as(&mut app, Some(person), |view, meta| {
                tracker_core::set_member_left(view, work, true, meta).expect("left")
            });
        }
        press(&mut app, KeyCode::Char('E'));
        select(&mut app, "WK-2");
        let text = draw_wide(&app);
        assert!(text.contains("Assigned to: Dana"), "{text}");
        assert!(!text.contains("Created by:"), "{text}");
        assert!(text.contains("Dana's  @Dana"), "{text}");
        select(&mut app, "WK-1");
        let text = draw_wide(&app);
        assert!(!text.contains("Assigned to:"), "{text}");
        assert!(!text.contains("Mine  @me"), "{text}");
    }

    #[test]
    fn shared_projects_are_marked_and_the_views_include_mine() {
        let (_dir, mut app) = shared_app();
        let text = draw_wide(&app);
        assert!(text.contains("Work [shared]"), "{text}");
        assert!(!text.contains("Inbox [shared]"), "{text}");
        for view in ["Next", "Mine", "All"] {
            assert!(text.contains(&format!(" {view} ")), "{view}: {text}");
        }
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('?'));
        let help = draw_wide(&app);
        assert!(help.contains("choose a view: Next, Mine or All"), "{help}");
        assert!(
            help.contains("Next: everyone's tasks / mine and unassigned"),
            "{help}"
        );
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('?'));
        assert!(draw_wide(&app).contains("assign to a person, or unassign"));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('m'));
        assert!(draw_wide(&app).contains("Work [shared]"), "the move picker");
    }

    /// Display names, titles and notes in a shared project come from other
    /// people. ratatui drops control characters when it fills the buffer,
    /// so escape sequences reach the terminal only as harmless text; this
    /// pins that for every place a name is drawn.
    #[test]
    fn a_hostile_name_title_and_notes_draw_no_control_characters() {
        const EVE: tracker_core::AccountId = tracker_core::AccountId::from_bytes([30; 16]);
        let hostile = "Eve\u{1b}]0;owned\u{7}\u{1b}[2J\u{9b}31m\u{8}x\u{202e}\u{2066}y";
        let (_dir, mut app) = shared_app();
        add_person(&mut app, "Work", EVE, 0x30, Some(hostile));
        tracker_app::tasks::add_task(
            &mut app.context,
            tracker_app::tasks::NewTask {
                project: Some("Work".to_owned()),
                title: "Title".to_owned(),
                notes: Some(format!("Notes {hostile}")),
                assignee: Some(hostile.to_owned()),
                ..Default::default()
            },
        )
        .expect("add");
        // Encoded by hand, as another person's client may have written it:
        // commands refuse control characters in titles (ADR 0018).
        let task = app.context.task("WK-6").expect("task");
        commit_as(&mut app, Some(EVE), |view, meta| {
            let mut set = tracker_core::TaskSet::new(task);
            set.title = Some(format!("Title {hostile}"));
            tracker_core::Op {
                id: meta.id,
                device: meta.device,
                actor: meta.actor,
                hlc: meta.hlc,
                project: view.tasks[&task].project,
                kind: tracker_core::OpKind::TaskSet,
                kind_ver: 3,
                body: tracker_core::encode_body(&set).expect("body"),
            }
        });
        tracker_app::tasks::change_dependency(&mut app.context, "WK-1", "WK-6", true)
            .expect("dependency");
        press(&mut app, KeyCode::Char('E'));
        app.reload().expect("reload");
        let clean = |app: &App| {
            let mut terminal = Terminal::new(TestBackend::new(180, 40)).expect("terminal");
            terminal.draw(|frame| render(frame, app)).expect("draw");
            let buffer = terminal.backend().buffer().clone();
            let text: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
            assert!(!text.chars().any(char::is_control), "{text:?}");
            assert!(
                !text.chars().any(tracker_app::text::is_bidi_control),
                "{text:?}"
            );
            assert!(text.contains("Eve"), "{text}");
        };
        for task in ["WK-6", "WK-1"] {
            select(&mut app, task);
            clean(&app);
        }
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('@'));
        clean(&app);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('e'));
        press(&mut app, KeyCode::BackTab);
        clean(&app);
    }

    #[test]
    fn task_list_snapshot() {
        let (_dir, mut app) = app();
        for title in ["Write the TUI", "Review the design"] {
            tracker_app::tasks::add_task(
                &mut app.context,
                tracker_app::tasks::NewTask {
                    project: Some("Inbox".to_owned()),
                    title: title.to_owned(),
                    ..Default::default()
                },
            )
            .expect("add");
        }
        app.reload().expect("reload");
        // Zoomed, so no timestamps from the detail column.
        app.zoomed = true;
        insta::assert_snapshot!(draw(&app, 100, 24));
    }

    /// The cells of row `y` of a drawn buffer, and where `text` starts in
    /// them, counted in terminal cells.
    fn cell_column(buffer: &ratatui::buffer::Buffer, y: u16, text: &str) -> Option<u16> {
        let symbols: Vec<&str> = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        let wanted: Vec<String> = text.chars().map(String::from).collect();
        symbols
            .windows(wanted.len())
            .position(|window| window.iter().zip(&wanted).all(|(a, b)| a == b))
            .and_then(|x| u16::try_from(x).ok())
    }

    fn add_in(app: &mut App, project: &str, title: &str) {
        tracker_app::tasks::add_task(
            &mut app.context,
            tracker_app::tasks::NewTask {
                project: Some(project.to_owned()),
                title: title.to_owned(),
                ..Default::default()
            },
        )
        .expect("add");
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
    }

    #[test]
    fn titles_line_up_after_long_names_and_wide_project_names() {
        let (_dir, mut app) = app();
        add_project(&mut app, "Personal", "PERSONALAB");
        add_project(&mut app, "日本語のプロジェクト", "JP");
        add_in(&mut app, "Inbox", "Inbox task");
        add_in(&mut app, "Personal", "Personal task");
        add_in(&mut app, "日本語のプロジェクト", "Wide task");
        app.reload().expect("reload");
        app.zoomed = true;
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("terminal");
        terminal.draw(|frame| render(frame, &app)).expect("draw");
        let buffer = terminal.backend().buffer();
        let titles: Vec<_> = ["Inbox task", "Personal task", "Wide task"]
            .iter()
            .map(|title| {
                (1..buffer.area.height)
                    .find_map(|y| cell_column(buffer, y, title))
                    .unwrap_or_else(|| panic!("{title}: {:?}", terminal.backend()))
            })
            .collect();
        assert!(
            titles.iter().all(|&x| x == titles[0]),
            "titles start in the same cell: {titles:?}\n{}",
            terminal.backend()
        );
        let text = terminal.backend().to_string();
        assert!(text.contains("PERSONALAB-1 Personal"), "{text}");
        // Ten cells of a name of wide characters is five of them.
        assert!(text.contains("日本語のプ Wide task"), "{text}");
    }

    /// The row of the task list that shows `title`.
    fn row_of<'a>(text: &'a str, title: &str) -> &'a str {
        text.lines()
            .find(|line| line.contains(title))
            .unwrap_or_else(|| panic!("{title}: {text}"))
            .trim_start_matches('"')
    }

    #[test]
    fn a_rows_state_shows_without_colour_and_when_selected() {
        let (_dir, mut app) = app();
        for title in ["Pending one", "Active one", "Blocked one"] {
            add_in(&mut app, "Inbox", title);
        }
        tracker_app::tasks::set_status(&mut app.context, "INBOX-2", TaskStatus::Active)
            .expect("start");
        tracker_app::tasks::change_dependency(&mut app.context, "INBOX-3", "INBOX-1", true)
            .expect("dependency");
        app.reload().expect("reload");
        app.zoomed = true;
        app.theme = Theme::new(
            false,
            tracker_app::theme::ThemeMode::Dark,
            &std::collections::BTreeMap::new(),
        );
        let text = draw(&app, 100, 24);
        for (title, marker) in [
            ("Pending one", "│  INBOX-1"),
            ("Active one", "│● INBOX-2"),
            ("Blocked one", "│! INBOX-3"),
        ] {
            assert!(row_of(&text, title).starts_with(marker), "{title}: {text}");
        }

        // The selection recolours the row, so the marker must still be there.
        app.theme = Theme::default();
        select(&mut app, "INBOX-2");
        let text = draw(&app, 100, 24);
        assert!(
            row_of(&text, "Active one").starts_with("│● INBOX-2"),
            "{text}"
        );
    }

    #[test]
    fn the_unfocused_selected_row_has_no_text_the_colour_of_its_background() {
        for mode in [
            tracker_app::theme::ThemeMode::Dark,
            tracker_app::theme::ThemeMode::Light,
        ] {
            let (_dir, mut app) = shared_app();
            press(&mut app, KeyCode::Char('E'));
            app.theme = Theme::new(true, mode, &std::collections::BTreeMap::new());
            select(&mut app, "WK-2");
            press(&mut app, KeyCode::Char('4'));
            let area = Rect::new(0, 0, 180, 40);
            let mut terminal =
                Terminal::new(TestBackend::new(area.width, area.height)).expect("terminal");
            terminal.draw(|frame| render(frame, &app)).expect("draw");
            let buffer = terminal.backend().buffer();
            let (_, tasks) = columns(main_area(area), false, app.focus)
                .into_iter()
                .find(|(column, _)| *column == Focus::Tasks)
                .expect("tasks column");
            let y = tasks.y + 1 + u16::try_from(app.row).expect("small");
            let row: String = (tasks.x..tasks.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            assert!(row.contains("@Dana"), "the selected row: {row}");
            for x in tasks.x + 1..tasks.right() - 1 {
                let cell = &buffer[(x, y)];
                assert_ne!(cell.bg, ratatui::style::Color::Reset, "{mode:?}: {row}");
                assert_ne!(cell.fg, cell.bg, "{mode:?} cell {x} of {row}");
            }
        }
    }

    #[test]
    fn each_state_has_its_own_one_cell_marker_and_pending_none() {
        use TaskStatus::*;
        let markers: Vec<char> = [Active, Waiting, Done, Cancelled]
            .into_iter()
            .map(|status| state_marker(status, false))
            .chain([state_marker(Pending, true)])
            .collect();
        let distinct: std::collections::BTreeSet<_> = markers.iter().collect();
        assert_eq!(distinct.len(), markers.len(), "{markers:?}");
        assert!(markers.iter().all(|&c| c.width() == Some(1) && c != ' '));
        assert_eq!(state_marker(Pending, false), ' ');
    }

    /// Marks Work as shared with me, as the keyring would.
    fn join_work(app: &mut App, left: bool) {
        let work = app.context.project(Some("Work")).expect("project");
        app.context
            .store
            .replace_shared_projects(&[tracker_store::SharedProject {
                project: work,
                stream: [1; 32],
                owner: tracker_core::SyncAccountId::from_bytes([2; 32]),
                owner_key: [3; 32],
                role: tracker_store::SharedRole::Joined { left },
            }])
            .expect("join");
        app.reload().expect("reload");
    }

    #[test]
    fn project_settings_of_a_joined_project_are_explained_not_changed() {
        let (_dir, mut app) = shared_app();
        join_work(&mut app, false);
        let ops = app.context.store.all_ops().expect("ops").len();
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('G'));

        for key in ['r', 'K', 'X', 'R'] {
            app.message = None;
            press(&mut app, KeyCode::Char(key));
            assert!(app.modal.is_none(), "{key}: no prompt");
            let Some(crate::app::Message::Error(message)) = &app.message else {
                panic!("{key}: {:?}", app.message);
            };
            assert!(message.contains("only its owner can"), "{key}: {message}");
        }
        assert_eq!(app.context.store.all_ops().expect("ops").len(), ops);
        // The Inbox is mine: its settings still open.
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Char('r'));
        assert!(app.modal.is_some());
    }

    #[test]
    fn a_left_project_is_hidden_until_it_is_selected() {
        let (_dir, mut app) = shared_app();
        press(&mut app, KeyCode::Char('E'));
        join_work(&mut app, true);

        assert!(!draw_wide(&app).contains("WK-"), "Next leaves it out");
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('G'));
        assert!(!draw_wide(&app).contains("WK-"), "All leaves it out");
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('G'));
        let text = draw_wide(&app);
        assert!(text.contains("Work [shared] [left]"), "{text}");
        assert!(text.contains("WK-1"), "shown when selected: {text}");
    }

    /// Records, as a verified roster would, that Work's owner removed this
    /// store's account.
    fn removed_from_work(app: &mut App) {
        use tracker_store::{Enrollment, EnrollmentState, RosterEntryRecord, RosterRecord};
        join_work(app, false);
        let me = tracker_core::SyncAccountId::from_bytes([9; 32]);
        let store = &app.context.store;
        store
            .begin_enrollment(&Enrollment {
                relay: "https://relay.example".to_owned(),
                account_id: *me.as_bytes(),
                account_key: [10; 32],
                keyring_stream: [11; 32],
                device_key: [12; 32],
                certificate: [13; 64],
                secret_backend: "file".to_owned(),
                state: EnrollmentState::Registering,
            })
            .expect("enroll");
        store.complete_enrollment().expect("enrolled");
        let entry = |index: u64, record: RosterRecord| RosterEntryRecord {
            index,
            record,
            entry: format!(r#"{{"index":{index}}}"#),
        };
        store
            .commit_roster_entries(
                tracker_core::SyncAccountId::from_bytes([2; 32]),
                &[1; 32],
                &[
                    entry(
                        1,
                        RosterRecord::Owner {
                            account_key: [3; 32],
                            person: tracker_core::AccountId::from_bytes([4; 16]),
                            epoch: 1,
                        },
                    ),
                    entry(
                        2,
                        RosterRecord::Add {
                            account: me,
                            account_key: [10; 32],
                            person: app.me.current.expect("me"),
                            epoch: 1,
                        },
                    ),
                    entry(
                        3,
                        RosterRecord::Remove {
                            account: me,
                            new_epoch: 2,
                        },
                    ),
                ],
            )
            .expect("roster");
        app.reload().expect("reload");
    }

    #[test]
    fn a_project_the_owner_removed_me_from_is_hidden_until_it_is_selected() {
        let (_dir, mut app) = shared_app();
        press(&mut app, KeyCode::Char('E'));
        removed_from_work(&mut app);

        assert!(!draw_wide(&app).contains("WK-"), "Next leaves it out");
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('G'));
        assert!(!draw_wide(&app).contains("WK-"), "All leaves it out");
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('G'));
        let text = draw_wide(&app);
        // The projects pane cuts the label at its width.
        assert!(text.contains("Work [shared] [remov"), "{text}");
        assert!(!text.contains("[left]"), "{text}");
        assert!(text.contains("WK-1"), "shown when selected: {text}");
    }

    #[test]
    fn a_removed_person_is_not_offered_and_their_tasks_still_name_them() {
        let (_dir, mut app) = shared_app();
        let work = app.context.project(Some("Work")).expect("project");
        commit_as(&mut app, None, |view, meta| {
            tracker_core::remove_member(
                view,
                work,
                crate::app::tests::DANA,
                tracker_core::SyncAccountId::from_bytes([0x00; 32]),
                meta,
            )
            .expect("remove")
        });
        app.reload().expect("reload");
        press(&mut app, KeyCode::Char('E'));

        assert!(
            draw_wide(&app).contains("WK-2    Work       Dana's  @Dana"),
            "a task assigned before the removal names them"
        );
        select(&mut app, "WK-3");
        press(&mut app, KeyCode::Char('@'));
        let Some(crate::modal::Modal::Pick { options, .. }) = &app.modal else {
            panic!("a person picker");
        };
        let labels: Vec<_> = options.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["me", "tracker-share-1-77777-77777…", "unassigned"]);
    }
}
