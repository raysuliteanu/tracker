//! The detail column: what `tracker view` shows, worded the same.

use ratatui::text::{Line, Span};
use tracker_app::{
    dates::format_timestamp,
    ids::DisplayIds,
    people::{person_label, person_name},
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
    if let Some(name) = names.names.name(task.id) {
        lines.push(field("Name", name));
    }
    lines.push(field("ID", names.prefix(task.id).to_owned()));
    lines.push(field("Project", app.project_label(task.project)));
    lines.push(Line::from(vec![
        Span::styled("Status: ", theme.dim()),
        Span::styled(task.status.to_string(), theme.status(task.status)),
    ]));
    for copy in tracker_core::moved_to(view, task.id) {
        let project = view
            .projects
            .get(&copy.project)
            .map_or_else(String::new, |p| p.name.clone());
        lines.push(field(
            "Moved to",
            format!("{} ({project})", names.get(copy.id)),
        ));
    }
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
    if app.others.shows_creator(task)
        && let Some(creator) = view.creator(task.id)
    {
        lines.push(field(
            "Created by",
            person_label(view, &app.me, &app.codes, task.project, creator),
        ));
    }
    if app.others.shows_assignee(&app.me, task) {
        lines.push(field(
            "Assigned to",
            task.assignee.map_or_else(none, |id| {
                person_label(view, &app.me, &app.codes, task.project, id)
            }),
        ));
    }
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
    if let Some(occurrence) = task.occurrence_created {
        lines.push(field("Occurrence created", names.get(occurrence)));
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
            // A blocker names its assignee (sharing design §6.8).
            let assignee = blocker.assignee.map_or_else(String::new, |id| {
                format!(
                    " ({})",
                    person_name(view, &app.me, &app.codes, blocker.project, id)
                )
            });
            lines.push(Line::raw(format!(
                "  {} {}{assignee}",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_shows_what_tracker_view_shows() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        let mut context = tracker_app::Context::with_store(store);
        context.ensure_inbox().expect("inbox");
        tracker_app::projects::change_project(
            &mut context,
            tracker_app::projects::ProjectChange::Add {
                name: "Work".to_owned(),
                key: Some("WK".to_owned()),
            },
        )
        .expect("project");
        tracker_app::tasks::add_task(
            &mut context,
            tracker_app::tasks::NewTask {
                project: Some("Inbox".to_owned()),
                title: "Travel".to_owned(),
                notes: Some("Book it".to_owned()),
                ..Default::default()
            },
        )
        .expect("add");
        let original = context.task("INBOX-1").expect("task");
        tracker_app::tasks::move_tasks(&mut context, "Work", Some("INBOX-1"), None).expect("move");
        let mut app = crate::App::new(context, None).expect("app");
        app.list_view = crate::app::ListView::All;
        app.reload().expect("reload");
        app.select_task(Some(original));
        let row = app.rows[app.row].clone();
        let names = DisplayIds::new(&app.view, &app.aliases);
        let text: Vec<String> = lines(&app, &row, &names, &Theme::default())
            .iter()
            .map(ToString::to_string)
            .collect();
        for expected in ["Name: INBOX-1", "Moved to: WK-1 (Work)", "  Book it"] {
            assert!(
                text.iter().any(|line| line == expected),
                "{expected}: {text:#?}"
            );
        }
        assert!(text.iter().any(|line| line.starts_with("ID: ")));
    }
}
