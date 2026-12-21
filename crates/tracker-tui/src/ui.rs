//! Drawing the TUI from its state.

use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use tracker_app::{dates::format_date, ids::DisplayIds};
use tracker_core::TaskStatus;

use crate::{
    App, MIN_HEIGHT, MIN_WIDTH,
    app::{Focus, ListView, Message, Scope},
    form::{Field, Form},
    modal::Modal,
    theme::Theme,
};

pub fn render(frame: &mut Frame, app: &App) {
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
            let names = DisplayIds::new(&app.view);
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
                        if s.project.archived {
                            format!("{} [archived]", s.project.name)
                        } else {
                            s.project.name.clone()
                        }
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
    let names = DisplayIds::new(&app.view);
    let show_project = app.scope == Scope::AllProjects;
    let items: Vec<_> = app
        .rows
        .iter()
        .filter_map(|row| {
            let task = app.view.tasks.get(&row.task)?;
            let name = names.get(task.id);
            let mut spans = vec![Span::styled(
                format!("{name:<9}"),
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
                spans.push(Span::styled(format!("{project:<10.10} "), theme.dim()));
            }
            spans.push(Span::raw(task.title.clone()));
            Some(ListItem::new(Line::from(spans)))
        })
        .collect();
    let view = app.list_view.label();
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

fn render_detail(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let names = DisplayIds::new(&app.view);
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
        let value = if *field == Field::Notes {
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
}
