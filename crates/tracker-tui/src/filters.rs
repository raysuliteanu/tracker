//! Find (`/`) and the filter menu (`f`): `tracker find` and the options of
//! `tracker list`, with the labels in use (`tracker labels`) to choose from.

use tracker_core::{Priority, TaskSort, TaskStatus};

use crate::{
    App,
    app::{Filters, Message, Scope},
    input::Input,
    modal::{Choice, FilterKind, Modal, Purpose},
};

const SORTS: [(TaskSort, &str); 5] = [
    (TaskSort::Name, "name"),
    (TaskSort::Created, "created"),
    (TaskSort::Due, "due"),
    (TaskSort::Priority, "priority"),
    (TaskSort::Title, "title"),
];

pub fn sort_name(sort: TaskSort) -> &'static str {
    SORTS
        .iter()
        .find(|(s, _)| *s == sort)
        .map_or("name", |(_, name)| name)
}

impl Filters {
    /// The filters in effect, for the list's title; empty when none.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(label) = &self.label {
            parts.push(format!("label={label}"));
        }
        if let Some(status) = self.status {
            parts.push(format!("status={status}"));
        }
        if let Some(due) = self.due {
            parts.push(format!("due={}", tracker_app::dates::format_date(due)));
        }
        if let Some(priority) = self.priority {
            parts.push(format!("priority={}", priority.as_str()));
        }
        if self.sort != TaskSort::Name || self.reverse {
            let reverse = if self.reverse { " reversed" } else { "" };
            parts.push(format!("sort={}{reverse}", sort_name(self.sort)));
        }
        parts.join(" ")
    }
}

impl App {
    pub(crate) fn find_prompt(&mut self) {
        self.modal = Some(Modal::Prompt {
            title: "Find in titles and notes".to_owned(),
            input: Input::new(self.search.clone().unwrap_or_default()),
            purpose: Purpose::Find,
        });
    }

    pub(crate) fn find(&mut self, text: Option<String>) {
        self.search = text;
        self.row = 0;
        self.act(|app| {
            Ok(Message::Info(match &app.search {
                Some(text) => format!("found {} for {text:?}; Esc to go back", app.rows.len()),
                None => String::new(),
            }))
        });
    }

    pub(crate) fn filter_menu(&mut self) {
        let current = |value: Option<String>| value.unwrap_or_else(|| "any".to_owned());
        let filters = self.filters.clone();
        let options = vec![
            (
                format!("Label: {}", current(filters.label)),
                FilterKind::Label,
            ),
            (
                format!("Status: {}", current(filters.status.map(|s| s.to_string()))),
                FilterKind::Status,
            ),
            (
                format!(
                    "Due on: {}",
                    current(filters.due.map(tracker_app::dates::format_date))
                ),
                FilterKind::Due,
            ),
            (
                format!(
                    "Priority: {}",
                    current(filters.priority.map(|p| p.as_str().to_owned()))
                ),
                FilterKind::Priority,
            ),
            (
                format!("Sort: {}", sort_name(filters.sort)),
                FilterKind::Sort,
            ),
            (
                format!("Reverse: {}", if filters.reverse { "on" } else { "off" }),
                FilterKind::Reverse,
            ),
            ("Clear filters".to_owned(), FilterKind::Clear),
        ];
        self.modal = Some(Modal::Pick {
            title: "Filters (Next uses only the label)".to_owned(),
            options: options
                .into_iter()
                .map(|(label, kind)| (label, Choice::Filter(kind)))
                .collect(),
            selected: 0,
        });
    }

    fn pick(&mut self, title: &str, options: Vec<(String, Choice)>) {
        self.modal = Some(Modal::Pick {
            title: title.to_owned(),
            options,
            selected: 0,
        });
    }

    /// A filter choice from the menu or one of its pickers.
    pub(crate) fn picked_filter(&mut self, choice: Choice) {
        match choice {
            Choice::Filter(FilterKind::Label) => {
                let project = match self.scope {
                    Scope::AllProjects => None,
                    Scope::Project(project) => Some(project),
                };
                let labels =
                    tracker_app::tasks::label_counts(&self.context, project).unwrap_or_default();
                let options = std::iter::once(("any".to_owned(), Choice::Label(None)))
                    .chain(labels.into_iter().map(|(label, tasks)| {
                        (format!("{label} ({tasks})"), Choice::Label(Some(label)))
                    }))
                    .collect();
                self.pick("Label", options);
            }
            Choice::Filter(FilterKind::Status) => {
                let options = std::iter::once(("any".to_owned(), Choice::Status(None)))
                    .chain(
                        [
                            TaskStatus::Pending,
                            TaskStatus::Active,
                            TaskStatus::Waiting,
                            TaskStatus::Done,
                            TaskStatus::Cancelled,
                        ]
                        .into_iter()
                        .map(|status| (status.to_string(), Choice::Status(Some(status)))),
                    )
                    .collect();
                self.pick("Status", options);
            }
            Choice::Filter(FilterKind::Priority) => {
                let options = std::iter::once(("any".to_owned(), Choice::Priority(None)))
                    .chain(
                        [Priority::High, Priority::Medium, Priority::Low]
                            .into_iter()
                            .map(|p| (p.as_str().to_owned(), Choice::Priority(Some(p)))),
                    )
                    .collect();
                self.pick("Priority", options);
            }
            Choice::Filter(FilterKind::Sort) => {
                let options = SORTS
                    .iter()
                    .map(|(sort, name)| ((*name).to_owned(), Choice::Sort(*sort)))
                    .collect();
                self.pick("Sort", options);
            }
            Choice::Filter(FilterKind::Due) => {
                self.modal = Some(Modal::prompt("Due on (empty for any)", Purpose::FilterDue));
            }
            Choice::Filter(FilterKind::Reverse) => {
                self.filters.reverse = !self.filters.reverse;
                self.apply_filters();
            }
            Choice::Filter(FilterKind::Clear) => {
                self.filters = Filters::default();
                self.apply_filters();
            }
            Choice::Label(label) => {
                self.filters.label = label;
                self.apply_filters();
            }
            Choice::Status(status) => {
                self.filters.status = status;
                self.apply_filters();
            }
            Choice::Priority(priority) => {
                self.filters.priority = priority;
                self.apply_filters();
            }
            Choice::Sort(sort) => {
                self.filters.sort = sort;
                self.apply_filters();
            }
            _ => {}
        }
    }

    pub(crate) fn filter_due(&mut self, value: Option<String>) {
        match value
            .as_deref()
            .map(tracker_app::dates::parse_due)
            .transpose()
        {
            Ok(due) => {
                self.filters.due = due;
                self.apply_filters();
            }
            Err(error) => self.message = Some(Message::Error(format!("{error:#}"))),
        }
    }

    fn apply_filters(&mut self) {
        self.row = 0;
        self.act(|app| {
            let summary = app.filters.summary();
            Ok(Message::Info(if summary.is_empty() {
                "no filters".to_owned()
            } else {
                format!("filters: {summary}")
            }))
        });
    }
}
