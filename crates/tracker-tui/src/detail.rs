//! The detail column: what `tracker view` shows, worded the same.

use ratatui::text::{Line, Span};
use tracker_app::{
    dates::format_timestamp,
    ids::DisplayIds,
    tasks::{dependency_line, describe_recurrence},
};
use tracker_core::{list_dependencies, open_blockers};

use crate::{app::Row, theme::Theme, ui::due_span};

pub fn lines(app: &crate::App, row: &Row, names: &DisplayIds, theme: &Theme) -> Vec<Line<'static>> {
    let view = &app.view;
    let Some(task) = view.tasks.get(&row.task) else {
        return Vec::new();
    };
    let field = |label: &str, value: String| {
        Line::from(vec![
            Span::styled(format!("{label}: "), theme.dim()),
            Span::raw(value),
        ])
    };
    let none = || "none".to_owned();
    let mut lines = vec![Line::raw(task.title.clone()), Line::raw("")];
    let project = view
        .projects
        .get(&task.project)
        .map_or_else(String::new, |p| p.name.clone());
    lines.push(field("Project", project));
    lines.push(Line::from(vec![
        Span::styled("Status: ", theme.dim()),
        Span::styled(task.status.to_string(), theme.status(task.status)),
    ]));
    lines.push(match task.due {
        Some(due) => Line::from(vec![
            Span::styled("Due: ", theme.dim()),
            due_span(due, task.status, theme),
        ]),
        None => field("Due", none()),
    });
    lines.push(field(
        "Priority",
        task.priority
            .map_or("none", tracker_core::Priority::as_str)
            .to_owned(),
    ));
    lines.push(field(
        "Labels",
        if task.labels.is_empty() {
            none()
        } else {
            task.labels.iter().cloned().collect::<Vec<_>>().join(", ")
        },
    ));
    if let Some(position) = &task.explicit_position {
        lines.push(field("Position", position.clone()));
    }
    lines.push(field(
        "Recurrence",
        task.recurrence
            .as_ref()
            .map_or_else(none, describe_recurrence),
    ));
    let time = |value: Option<u64>| {
        value
            .and_then(|value| format_timestamp(value).ok())
            .unwrap_or_else(none)
    };
    lines.push(field("Created", time(Some(task.created))));
    if task.started.is_some() {
        lines.push(field("Started", time(task.started)));
    }
    if task.completed.is_some() {
        lines.push(field("Completed", time(task.completed)));
    }
    if !row.factors.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Why here", theme.dim()));
        for line in tracker_app::tasks::explanation(task, &row.factors).unwrap_or_default() {
            lines.push(Line::raw(format!("  {line}")));
        }
    }
    let blockers = open_blockers(view, task.id);
    if !blockers.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Blocked by", theme.blocked()));
        for blocker in blockers {
            lines.push(Line::raw(format!(
                "  {} {}",
                names.get(blocker.id),
                blocker.title
            )));
        }
    }
    let dependencies = list_dependencies(view, task.id);
    if !dependencies.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Dependencies", theme.dim()));
        for dependency in dependencies {
            lines.push(Line::raw(format!(
                "  {}",
                dependency_line(names, &dependency)
            )));
        }
    }
    let blocks: Vec<_> = view
        .tasks
        .values()
        .filter(|other| {
            open_blockers(view, other.id)
                .iter()
                .any(|b| b.id == task.id)
        })
        .collect();
    if !blocks.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Blocks", theme.dim()));
        for other in blocks {
            lines.push(Line::raw(format!(
                "  {} {}",
                names.get(other.id),
                other.title
            )));
        }
    }
    lines.push(Line::raw(""));
    match &task.notes {
        Some(notes) => {
            lines.push(Line::styled("Notes", theme.dim()));
            lines.extend(notes.lines().map(|line| Line::raw(format!("  {line}"))));
        }
        None => lines.push(field("Notes", none())),
    }
    lines
}
