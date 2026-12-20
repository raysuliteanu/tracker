use std::{collections::BTreeSet, io::Write as _};

use anyhow::Context as _;
use clap::CommandFactory as _;
use tracker_core::{
    AddTask, LabelChange, ProjectId, RankFilter, RankingMode, RecurrenceRule, TaskId, TaskNames,
    TaskPatch, TaskSort, TaskStatus, Weekday, add_dependency, add_project_with_key, add_task,
    archive_project, change_status, complete_task, list_dependencies, move_tasks, moved_to,
    open_blockers, parse_due_date, rank, remove_dependency, rename_project, set_label,
    set_project_key, set_ranking_mode, set_task_fields, sort_tasks, validate_recurrence,
};

use crate::{
    cli::{
        AddArgs, AdminCommand, Cli, Command, ConfigCommand, DepCommand, DependencyArgs, EditArgs,
        ExportFormat, FindArgs, IdArgs, ListArgs, MoveArgs, NextArgs, ProjectCommand,
        RankingModeArg, SortArg,
    },
    context::{Context, Writer, find_project, now_ms},
    output::{
        BlockerJson, DependencyJson, JsonResult, MovedTaskJson, PathsJson, ProjectJson,
        RankedTaskJson, ResultData, TaskDetailsJson, TaskJson,
    },
};

pub fn run(cli: Cli) -> anyhow::Result<()> {
    // Result lists can be long; other output is short, or JSON for programs.
    let pageable = matches!(
        cli.command,
        Some(
            Command::List(_)
                | Command::Next(_)
                | Command::Find(_)
                | Command::Dep(DepCommand::List(_))
        )
    );
    let pager = (pageable && !cli.json && !cli.no_pager)
        .then(crate::pager::Pager::start)
        .flatten();
    let paged = pager.is_some();
    let result = run_command(cli);
    if let Some(pager) = pager {
        pager.finish();
    }
    match result {
        // The reader quit the pager before the end, which is not an error.
        Err(error) if paged && is_broken_pipe(&error) => Ok(()),
        result => result,
    }
}

fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe)
    })
}

fn run_command(cli: Cli) -> anyhow::Result<()> {
    let json = cli.json;
    match cli.command {
        None => {
            Cli::command().print_help()?;
            Ok(())
        }
        Some(Command::Add(args)) => add(args, json),
        Some(Command::Done(args)) => change(args, TaskStatus::Done, json),
        Some(Command::Start(args)) => change(args, TaskStatus::Active, json),
        Some(Command::Wait(args)) => change(args, TaskStatus::Waiting, json),
        Some(Command::Cancel(args)) => change(args, TaskStatus::Cancelled, json),
        Some(Command::Reopen(args)) => change(args, TaskStatus::Pending, json),
        Some(Command::Edit(args)) => edit(args, json),
        Some(Command::Move(args)) => move_to_project(args, json),
        Some(Command::Next(args)) => next(args, json),
        Some(Command::List(args)) => list(args, json),
        Some(Command::Find(args)) => find(args, json),
        Some(Command::Labels(args)) => labels(args, json),
        Some(Command::View(args)) => view_task(args, json),
        Some(Command::Dep(command)) => dependency(command, json),
        // Read-only, unlike the other project commands.
        Some(Command::Project(ProjectCommand::List { all })) => list_projects(all, json),
        Some(Command::Project(command)) => project(command, json),
        Some(Command::Admin(AdminCommand::Rebuild)) => {
            let mut store = tracker_store::Store::open_default().context("open Tracker store")?;
            warn_skipped(&store.all_ops()?);
            store.rebuild().context("rebuild Tracker view")?;
            if json {
                print_json(ResultData::Message {
                    message: format!("rebuilt {}", store.path().display()),
                })
            } else {
                outln!("rebuilt {}", store.path().display())?;
                Ok(())
            }
        }
        Some(Command::Config(command)) => config(command, json),
        #[cfg(feature = "sync")]
        Some(Command::Sync(command)) => crate::sync::command(command, json),
        #[cfg(feature = "sync")]
        Some(Command::Daemon(command)) => crate::daemon::command(command, json),
        Some(Command::Version) => {
            let version = env!("CARGO_PKG_VERSION");
            let sha = env!("GIT_SHA");
            if sha == "unknown" {
                outln!("tracker {version}")?;
            } else {
                outln!("tracker {version} ({sha})")?;
            }
            Ok(())
        }
        Some(Command::Completions { shell }) => completions(shell),
        Some(Command::Export { format }) => export(format),
        Some(Command::Import { path }) => import(&path, json),
    }
}

fn add(args: AddArgs, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    // Reject a bad project before opening an editor, and never hold the write
    // lock while one is open.
    let view = context.ensure_inbox()?;
    find_project(
        &view,
        args.project.as_deref(),
        context.store.account_inbox()?,
    )?;
    let notes = if args.edit_notes {
        Some(edit_notes(args.notes.as_deref().unwrap_or_default())?)
    } else {
        args.notes
    };
    let due = args.due.as_deref().map(parse_due).transpose()?;
    let priority = args
        .priority
        .as_deref()
        .map(str::parse)
        .transpose()
        .context("parse priority")?;
    let recurrence = args.recur.as_deref().map(parse_recurrence).transpose()?;
    let task = TaskId::from(uuid::Uuid::new_v4());
    let name = context.write(|writer| {
        let meta = writer.next_meta()?;
        let op = add_task(
            writer.view(),
            AddTask {
                project: writer.project(args.project.as_deref())?,
                task,
                title: args.title,
                notes,
                due,
                priority,
                labels: BTreeSet::from_iter(args.labels),
                assignee: None,
                created: now_ms()?,
                recurrence,
            },
            meta,
        )?;
        writer.append(&op)?;
        // In the same transaction, so a rejected blocker stores nothing.
        let mut blockers = Vec::new();
        for value in &args.deps {
            let blocker = writer.task(value)?;
            let meta = writer.next_meta()?;
            let op = add_dependency(writer.view(), task, blocker, meta)?;
            writer.append(&op)?;
            blockers.push(blocker);
        }
        let names = crate::ids::DisplayIds::new(writer.view());
        Ok((
            names.get(task),
            blockers
                .into_iter()
                .map(|blocker| names.get(blocker))
                .collect::<Vec<_>>(),
        ))
    })?;
    let (name, blockers) = name;
    if json {
        print_task(&context, task)
    } else {
        // The resolved date, so a relative one such as 3d can be checked.
        // In parentheses, so the name stays the second word for scripts.
        let mut details = Vec::new();
        if let Some(due) = due {
            details.push(format!("due {}", format_date(due)));
        }
        if !blockers.is_empty() {
            details.push(format!("blocked by {}", blockers.join(", ")));
        }
        if details.is_empty() {
            outln!("added {name}")?;
        } else {
            outln!("added {name} ({})", details.join("; "))?;
        }
        Ok(())
    }
}

fn change(args: IdArgs, status: TaskStatus, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let mut already_active = None;
    let (task, blockers) = context.write(|writer| {
        let task = writer.task(&args.id)?;
        // Starting an active task changes nothing (PRD §6.2), but another
        // agent may be working on it, so say so.
        if status == TaskStatus::Active
            && let Some(current) = writer.view().tasks.get(&task)
            && current.status == TaskStatus::Active
        {
            already_active = Some(current.started);
            return Ok((task, Vec::new()));
        }
        let meta = writer.next_meta()?;
        let mut blockers = Vec::new();
        let ops = if status == TaskStatus::Done {
            let occurrence_meta = writer.next_meta()?;
            blockers.extend(
                open_blockers(writer.view(), task)
                    .iter()
                    .map(|blocker| blocker.title.clone()),
            );
            complete_task(
                writer.view(),
                task,
                now_ms()?,
                jiff::ZonedDateTime::now().date(),
                meta,
                occurrence_meta,
            )?
        } else {
            change_status(writer.view(), task, status, now_ms()?, meta)?
        };
        for op in &ops {
            writer.append(op)?;
        }
        Ok((task, blockers))
    })?;
    if !blockers.is_empty() {
        eprintln!(
            "warning: completed blocked task; open blockers: {}",
            blockers.join(", ")
        );
    }
    if let Some(started) = already_active {
        let since = started
            .map(format_timestamp)
            .transpose()?
            .unwrap_or_else(|| "an unknown time".to_owned());
        eprintln!(
            "warning: {} is already active, since {since}; someone else may be working on it",
            context.display_task(task)?
        );
    }
    if json {
        print_task(&context, task)
    } else {
        outln!("{} {}", status.as_str(), context.display_task(task)?)?;
        Ok(())
    }
}

fn edit(args: EditArgs, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let task = context.task(&args.id)?;
    let notes = if args.edit_notes {
        Some(Some(edit_notes(args.notes.as_deref().unwrap_or_default())?))
    } else {
        args.notes.map(Some)
    };
    let patch = TaskPatch {
        title: args.title,
        notes,
        due: args
            .due
            .as_deref()
            .map(parse_due)
            .transpose()?
            .map(Some)
            .or_else(|| args.clear_due.then_some(None)),
        priority: args
            .priority
            .as_deref()
            .map(str::parse)
            .transpose()?
            .map(Some)
            .or_else(|| args.clear_priority.then_some(None)),
        assignee: None,
        explicit_position: args.position.map(Some),
        recurrence: args
            .recur
            .as_deref()
            .map(parse_recurrence)
            .transpose()?
            .map(Some)
            .or_else(|| args.clear_recur.then_some(None)),
    };
    let has_patch = patch.title.is_some()
        || patch.notes.is_some()
        || patch.due.is_some()
        || patch.priority.is_some()
        || patch.explicit_position.is_some()
        || patch.recurrence.is_some();
    // Shown afterwards, so a relative date such as fri can be checked.
    let new_due = patch.due.flatten();
    let has_labels = !args.labels.is_empty() || !args.unlabels.is_empty();
    if !has_patch && !has_labels {
        return Err(crate::error::AppError::usage("no fields were named for editing").into());
    }
    context.write(|writer| {
        if has_patch {
            let meta = writer.next_meta()?;
            let op = set_task_fields(writer.view(), task, patch, meta)?;
            writer.append(&op)?;
        }
        for (label, change) in args
            .labels
            .into_iter()
            .map(|label| (label, LabelChange::Add))
            .chain(
                args.unlabels
                    .into_iter()
                    .map(|label| (label, LabelChange::Remove)),
            )
        {
            let meta = writer.next_meta()?;
            let op = set_label(writer.view(), task, label, change, meta)?;
            writer.append(&op)?;
        }
        Ok(())
    })?;
    if json {
        print_task(&context, task)
    } else {
        let due = match new_due {
            Some(due) => format!(" (due {})", format_date(due)),
            None => String::new(),
        };
        outln!("edited {}{due}", context.display_task(task)?)?;
        Ok(())
    }
}

fn move_to_project(args: MoveArgs, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let result = context.write(|writer| {
        let view = writer.view().clone();
        let target = writer.project(Some(&args.project))?;
        let tasks = match (&args.id, &args.all_from) {
            (Some(id), _) => vec![writer.task(id)?],
            (None, Some(source)) => {
                let source = writer.project(Some(source))?;
                view.tasks
                    .values()
                    .filter(|task| task.project == source && task.status.blocks_dependency())
                    .map(|task| task.id)
                    .collect()
            }
            (None, None) => {
                return Err(crate::error::AppError::usage("name a task or --all-from").into());
            }
        };
        let result = move_tasks(&view, &tasks, target, now_ms()?, || writer.next_meta())?;
        for op in &result.ops {
            writer.append(op)?;
        }
        Ok(result)
    })?;

    let view = context.view()?;
    let title = |task: &TaskId| view.tasks[task].title.as_str();
    for (task, blocker) in &result.lost_dependencies {
        eprintln!(
            "warning: {:?} no longer depends on {:?}",
            title(task),
            title(blocker)
        );
    }
    let names = TaskNames::new(&view);
    if json {
        return print_json(ResultData::Moved(
            result
                .moved
                .iter()
                .map(|(from, copy)| MovedTaskJson {
                    from: from.to_string(),
                    task: TaskJson::new(&view.tasks[copy], &names),
                })
                .collect(),
        ));
    }
    if result.moved.is_empty() {
        outln!("no open tasks to move")?;
    }
    let display_ids = crate::ids::DisplayIds::new(&view);
    for (from, copy) in &result.moved {
        outln!(
            "moved {} to {} {}",
            display_ids.get(*from),
            display_ids.get(*copy),
            title(copy)
        )?;
    }
    Ok(())
}

fn project(command: ProjectCommand, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let (project, action) = context.write_without_naming(|writer| {
        if !matches!(command, ProjectCommand::Key { .. }) {
            writer.assign_missing_names()?;
        }
        Ok(match command {
            ProjectCommand::List { .. } => {
                unreachable!("project list is dispatched to list_projects")
            }
            ProjectCommand::Add { name, key } => {
                writer.ensure_inbox()?;
                let project = ProjectId::from(uuid::Uuid::new_v4());
                let meta = writer.next_meta()?;
                let op = add_project_with_key(
                    writer.view(),
                    project,
                    name,
                    key.as_deref(),
                    writer.owner(),
                    meta,
                )?;
                writer.append(&op)?;
                (project, "added".to_owned())
            }
            ProjectCommand::Key { id, key } => {
                let project = writer.project(Some(&id))?;
                let meta = writer.next_meta()?;
                let op = set_project_key(writer.view(), project, &key, meta)?;
                writer.append(&op)?;
                // Afterwards, so an unnamed project never gets a derived key first.
                writer.assign_missing_names()?;
                (project, "key".to_owned())
            }
            ProjectCommand::Rename { id, name } => {
                let project = writer.project(Some(&id))?;
                let meta = writer.next_meta()?;
                let op = rename_project(writer.view(), project, name, meta)?;
                writer.append(&op)?;
                (project, "renamed".to_owned())
            }
            ProjectCommand::Archive { id } => {
                let project = writer.project(Some(&id))?;
                if writer.account_inbox()? == Some(project) {
                    return Err(crate::error::AppError::conflict(
                        "the Inbox cannot be archived while sync is enabled",
                    )
                    .into());
                }
                let meta = writer.next_meta()?;
                let op = archive_project(writer.view(), project, meta)?;
                writer.append(&op)?;
                (project, "archived".to_owned())
            }
            ProjectCommand::Ranking { id, mode } => {
                let project = writer.project(Some(&id))?;
                let mode = match mode {
                    RankingModeArg::Computed => RankingMode::Computed,
                    RankingModeArg::Explicit => RankingMode::Explicit,
                };
                let meta = writer.next_meta()?;
                let op = set_ranking_mode(writer.view(), project, mode, meta)?;
                writer.append(&op)?;
                (project, format!("ranking {}", mode_name(mode)))
            }
        })
    })?;
    if json {
        print_project(&context, project)
    } else {
        let view = context.view()?;
        let project = &view.projects[&project];
        outln!(
            "{action} {} {}",
            project.key.as_deref().unwrap_or_default(),
            project.name
        )?;
        Ok(())
    }
}

fn next(args: NextArgs, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let project = project_filter(&context, args.project.as_deref(), args.all_projects)?;
    let view = context.view()?;
    let ranked = rank(
        &view,
        jiff::ZonedDateTime::now().date(),
        &RankFilter {
            project,
            label: args.label,
        },
    );
    if json {
        let names = TaskNames::new(&view);
        return print_json(ResultData::Tasks(
            ranked
                .iter()
                .map(|task| RankedTaskJson::ranked(task, &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view);
    for task in ranked {
        let id = display_ids.get(task.task.id);
        let blocked_by = if task.open_blockers.is_empty() {
            String::new()
        } else {
            format!(
                " [blocked by: {}]",
                task.open_blockers
                    .iter()
                    .map(|blocker| blocker.title.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        if args.explain {
            outln!("{id} {} score={}{blocked_by}", task.task.title, task.score)?;
            for factor in task.factors {
                if factor.name == tracker_core::FactorName::Age {
                    // Creation time only breaks ties; JSON keeps the raw value.
                    outln!(
                        "  Created: {} (tie-break)",
                        format_timestamp(task.task.created)?
                    )?;
                    continue;
                }
                let value = match factor.name {
                    tracker_core::FactorName::Due => parse_due_date(&factor.value)
                        .map_or_else(|_| factor.value.clone(), format_date),
                    _ => factor.value.clone(),
                };
                outln!("  {:?}: {value} ({})", factor.name, factor.contribution)?;
            }
        } else {
            outln!("{id} {}{blocked_by}", task.task.title)?;
        }
    }
    Ok(())
}

fn list(args: ListArgs, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let filter = tracker_store::ListFilter {
        project: project_filter(&context, args.project.as_deref(), args.all_projects)?,
        label: args.label,
        status: args.status.as_deref().map(str::parse).transpose()?,
        due: args.due.as_deref().map(parse_due).transpose()?,
        priority: args.priority.as_deref().map(str::parse).transpose()?,
    };
    let view = context.view()?;
    let mut tasks = context.store.list(&filter)?;
    let sort = match args.sort {
        SortArg::Created => TaskSort::Created,
        SortArg::Due => TaskSort::Due,
        SortArg::Priority => TaskSort::Priority,
        SortArg::Title => TaskSort::Title,
    };
    sort_tasks(&mut tasks, sort, args.reverse);
    if json {
        let names = TaskNames::new(&view);
        return print_json(ResultData::Tasks(
            tasks
                .iter()
                .map(|task| RankedTaskJson::plain(task, &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view);
    for task in tasks {
        outln!(
            "{} {} [{}] due={} priority={} labels={}",
            display_ids.get(task.id),
            task.title,
            task.status,
            task.due.map_or_else(|| "none".to_owned(), format_date),
            task.priority.map_or("none", tracker_core::Priority::as_str),
            task.labels.into_iter().collect::<Vec<_>>().join(",")
        )?;
    }
    Ok(())
}

/// Every label on the tasks, done ones included, with how many tasks have
/// it, in label order.
fn list_projects(all: bool, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let view = context.view()?;
    // A configured default that no longer exists marks no project.
    let default = context.project(None).ok();
    let mut projects: Vec<_> = view
        .projects
        .values()
        .filter(|project| all || !project.archived)
        .map(|project| {
            let tasks = view
                .tasks
                .values()
                .filter(|task| task.project == project.id);
            let (open, total) = tasks.fold((0_u64, 0_u64), |(open, total), task| {
                (
                    open + u64::from(!matches!(
                        task.status,
                        TaskStatus::Done | TaskStatus::Cancelled
                    )),
                    total + 1,
                )
            });
            crate::output::ProjectSummaryJson {
                project: ProjectJson::from(project),
                default: default == Some(project.id),
                open_tasks: open,
                tasks: total,
            }
        })
        .collect();
    // Unnamed projects, from before keys existed, come last.
    projects.sort_by(|a, b| {
        (a.project.key.is_none(), &a.project.key, &a.project.name).cmp(&(
            b.project.key.is_none(),
            &b.project.key,
            &b.project.name,
        ))
    });
    if json {
        return print_json(ResultData::Projects(projects));
    }
    let key = |project: &crate::output::ProjectSummaryJson| {
        project
            .project
            .key
            .clone()
            .unwrap_or_else(|| "-".to_owned())
    };
    let key_width = projects
        .iter()
        .map(|p| key(p).chars().count())
        .max()
        .unwrap_or(0);
    let name_width = projects
        .iter()
        .map(|p| p.project.name.chars().count())
        .max()
        .unwrap_or(0);
    for project in &projects {
        let mut line = format!(
            "{:key_width$} {:name_width$} {} open",
            key(project),
            project.project.name,
            project.open_tasks
        );
        if project.default {
            line.push_str(" (default)");
        }
        if project.project.archived {
            line.push_str(" [archived]");
        }
        outln!("{line}")?;
    }
    Ok(())
}

/// The project a read command shows: `--project`, else the configured
/// `default_project` unless `--all-projects`, else every project (`None`).
/// Unlike `add`, there is no Inbox fallback.
fn project_filter(
    context: &Context,
    project: Option<&str>,
    all_projects: bool,
) -> anyhow::Result<Option<ProjectId>> {
    if all_projects {
        return Ok(None);
    }
    if project.is_none() {
        let paths = tracker_store::StorePaths::discover()?;
        if crate::config::DefaultProject::find(&paths)?.is_none() {
            return Ok(None);
        }
    }
    // With no value, project() resolves the configured default.
    context.project(project).map(Some)
}

fn labels(args: crate::cli::LabelsArgs, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let project = project_filter(&context, args.project.as_deref(), args.all_projects)?;
    let mut counts: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for task in context.view()?.tasks.values() {
        if project.is_none_or(|project| task.project == project) {
            for label in &task.labels {
                *counts.entry(label.clone()).or_default() += 1;
            }
        }
    }
    if json {
        return print_json(ResultData::Labels(
            counts
                .into_iter()
                .map(|(label, tasks)| crate::output::LabelJson { label, tasks })
                .collect(),
        ));
    }
    for (label, tasks) in counts {
        outln!("{label} {tasks}")?;
    }
    Ok(())
}

fn find(args: FindArgs, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let project = project_filter(&context, args.project.as_deref(), args.all_projects)?;
    let view = context.view()?;
    let mut tasks = context.store.find(&args.text, project)?;
    if let Some(label) = &args.label {
        tasks.retain(|task| task.labels.contains(label));
    }
    if json {
        let names = TaskNames::new(&view);
        return print_json(ResultData::Tasks(
            tasks
                .iter()
                .map(|task| RankedTaskJson::plain(task, &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view);
    for task in tasks {
        outln!("{} {}", display_ids.get(task.id), task.title)?;
    }
    Ok(())
}

fn view_task(args: IdArgs, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let task = context.task(&args.id)?;
    let view = context.view()?;
    if json {
        return print_json(task_details_data(&view, task)?);
    }

    let task = view.tasks.get(&task).context("task should exist")?;
    let project = view
        .projects
        .get(&task.project)
        .context("task project should exist")?;
    let display_ids = crate::ids::DisplayIds::new(&view);
    outln!("{}", task.title)?;
    if let Some(name) = display_ids.names.name(task.id) {
        outln!("Name: {name}")?;
    }
    outln!("ID: {}", display_ids.prefix(task.id))?;
    outln!("Project: {}", project.name)?;
    outln!("Status: {}", task.status)?;
    for copy in moved_to(&view, task.id) {
        let project = view
            .projects
            .get(&copy.project)
            .context("copy's project should exist")?;
        outln!("Moved to: {} ({})", display_ids.get(copy.id), project.name)?;
    }
    outln!(
        "Due: {}",
        task.due.map_or_else(|| "none".to_owned(), format_date)
    )?;
    outln!(
        "Priority: {}",
        task.priority.map_or("none", tracker_core::Priority::as_str)
    )?;
    outln!(
        "Labels: {}",
        if task.labels.is_empty() {
            "none".to_owned()
        } else {
            task.labels.iter().cloned().collect::<Vec<_>>().join(", ")
        }
    )?;
    outln!(
        "Assignee: {}",
        task.assignee
            .map_or_else(|| "none".to_owned(), |id| id.to_string())
    )?;
    outln!(
        "Position: {}",
        task.explicit_position.as_deref().unwrap_or("none")
    )?;
    outln!(
        "Recurrence: {}",
        task.recurrence.as_ref().map_or_else(
            || "none".to_owned(),
            |rule| match rule {
                RecurrenceRule::Daily => "daily".to_owned(),
                RecurrenceRule::Weekly { weekdays } => format!(
                    "weekly ({})",
                    weekdays
                        .iter()
                        .map(|weekday| format!("{weekday:?}").to_lowercase())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                RecurrenceRule::Monthly { day } => format!("monthly (day {day})"),
                RecurrenceRule::EveryNDays { days } => format!("every {days} days"),
            }
        )
    )?;
    outln!("Created: {}", format_timestamp(task.created)?)?;
    outln!(
        "Started: {}",
        task.started
            .map(format_timestamp)
            .transpose()?
            .unwrap_or_else(|| "none".to_owned())
    )?;
    outln!(
        "Completed: {}",
        task.completed
            .map(format_timestamp)
            .transpose()?
            .unwrap_or_else(|| "none".to_owned())
    )?;
    outln!(
        "Occurrence created: {}",
        task.occurrence_created.map_or_else(
            || "none".to_owned(),
            |occurrence| display_ids.get(occurrence)
        )
    )?;
    if let Some(notes) = &task.notes {
        outln!("Notes:")?;
        for line in notes.lines() {
            outln!("  {line}")?;
        }
    } else {
        outln!("Notes: none")?;
    }

    let dependencies = list_dependencies(&view, task.id);
    if dependencies.is_empty() {
        outln!("Dependencies: none")?;
    } else {
        outln!("Dependencies:")?;
        for dependency in dependencies {
            outln!("  {}", dependency_line(&display_ids, &dependency))?;
        }
    }
    let blockers = open_blockers(&view, task.id);
    if blockers.is_empty() {
        outln!("Blocked by: none")?;
    } else {
        outln!("Blocked by:")?;
        for blocker in blockers {
            outln!("  {} {}", display_ids.get(blocker.id), blocker.title)?;
        }
    }
    Ok(())
}

fn task_details_data(view: &tracker_core::View, task: TaskId) -> anyhow::Result<ResultData> {
    let current = view.tasks.get(&task).context("task should exist")?;
    let project = view
        .projects
        .get(&current.project)
        .context("task project should exist")?;
    let names = TaskNames::new(view);
    Ok(ResultData::TaskDetails(Box::new(TaskDetailsJson {
        task: TaskJson::new(current, &names),
        project_name: project.name.clone(),
        dependencies: dependencies_json(view, task),
        blocked_by: open_blockers(view, task)
            .into_iter()
            .map(|blocker| BlockerJson::new(blocker, &names))
            .collect(),
        moved_to: moved_to(view, task)
            .into_iter()
            .map(|copy| copy.id.to_string())
            .collect(),
    })))
}

/// A blocker by name and title with its status, such as
/// `INBOX-1 Write the report [pending]`. A dependency dropped to resolve a
/// cycle says so; otherwise the link itself is not mentioned, since its
/// state read like a second status (TRK-129).
fn dependency_line(
    display_ids: &crate::ids::DisplayIds,
    dependency: &tracker_core::DependencyLink,
) -> String {
    let dropped = if dependency.dropped {
        ", dropped to resolve a cycle"
    } else {
        ""
    };
    format!(
        "{} {} [{}{dropped}]",
        display_ids.get(dependency.blocker.id),
        dependency.blocker.title,
        dependency.blocker.status
    )
}

/// A stored UTC time in Unix milliseconds, for people: in the local time
/// zone, with its offset so the conversion is unambiguous. JSON output keeps
/// the stored UTC value.
pub(crate) fn format_timestamp(value: u64) -> anyhow::Result<String> {
    let milliseconds =
        i64::try_from(value).context("task timestamp exceeds the supported range")?;
    let local = jiff::Timestamp::from_millisecond(milliseconds)
        .context("task timestamp is outside the supported range")?
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    Ok(format!(
        "{} {}",
        format_date(local.date()),
        local.strftime("%H:%M:%S %:z")
    ))
}

/// The `date_format` setting, read once per command.
fn date_format() -> tracker_core::DateFormat {
    static FORMAT: std::sync::OnceLock<tracker_core::DateFormat> = std::sync::OnceLock::new();
    *FORMAT.get_or_init(|| {
        tracker_store::StorePaths::discover()
            .ok()
            .and_then(|paths| crate::config::Config::load(&paths).ok())
            .map(|config| config.date_format())
            .unwrap_or_default()
    })
}

/// A date for people, in the `date_format` setting. JSON stays ISO.
pub(crate) fn format_date(date: jiff::civil::Date) -> String {
    date_format().format(date)
}

/// A date a person typed: relative, in the `date_format` setting, or ISO,
/// resolved against today in the local time zone.
fn parse_due(value: &str) -> anyhow::Result<jiff::civil::Date> {
    let today = jiff::ZonedDateTime::now().date();
    Ok(tracker_core::parse_date_input(value, today, date_format())?)
}

fn dependency(command: DepCommand, json: bool) -> anyhow::Result<()> {
    match command {
        DepCommand::Add(args) => change_dependency(args, true, json),
        DepCommand::Remove(args) => change_dependency(args, false, json),
        DepCommand::List(args) => {
            let context = Context::open()?;
            let task = context.task(&args.id)?;
            if json {
                print_json(dependency_data(&context.view()?, task))
            } else {
                let view = context.view()?;
                let display_ids = crate::ids::DisplayIds::new(&view);
                for dependency in list_dependencies(&view, task) {
                    outln!("{}", dependency_line(&display_ids, &dependency))?;
                }
                Ok(())
            }
        }
    }
}

fn change_dependency(args: DependencyArgs, add: bool, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let (task, blocker) = context.write(|writer| {
        let task = writer.task(&args.task)?;
        let blocker = writer.task(&args.blocker)?;
        let meta = writer.next_meta()?;
        let op = if add {
            add_dependency(writer.view(), task, blocker, meta)?
        } else {
            remove_dependency(writer.view(), task, blocker, meta)?
        };
        writer.append(&op)?;
        Ok((task, blocker))
    })?;
    if json {
        print_json(dependency_data(&context.view()?, task))
    } else {
        let action = if add { "added" } else { "removed" };
        let blocker_title = context.view()?.tasks[&blocker].title.clone();
        outln!(
            "{action} {} blocked by {} {blocker_title}",
            context.display_task(task)?,
            context.display_task(blocker)?
        )?;
        Ok(())
    }
}

fn dependency_data(view: &tracker_core::View, task: TaskId) -> ResultData {
    ResultData::Dependencies {
        task: task.to_string(),
        dependencies: dependencies_json(view, task),
    }
}

fn dependencies_json(view: &tracker_core::View, task: TaskId) -> Vec<DependencyJson> {
    let names = TaskNames::new(view);
    list_dependencies(view, task)
        .into_iter()
        .map(|dependency| DependencyJson {
            id: dependency.blocker.id.to_string(),
            name: names.name(dependency.blocker.id),
            title: dependency.blocker.title.clone(),
            status: dependency.blocker.status.as_str().to_owned(),
            state: if dependency.dropped {
                "dropped to resolve a cycle".to_owned()
            } else {
                "active".to_owned()
            },
        })
        .collect()
}

fn import(path: &std::path::Path, json: bool) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path).context("read export file")?;
    let document: crate::export::ExportDocument = serde_json::from_str(&text)
        .context("parse export document")
        .map_err(|error| crate::error::AppError::usage(error.to_string()))?;
    document
        .validate()
        .map_err(|error| crate::error::AppError::usage(error.to_string()))?;
    let imported = match document {
        crate::export::ExportDocument::Log { ops, .. } => import_log(ops)?,
        crate::export::ExportDocument::State {
            projects,
            tasks,
            dependencies,
            ..
        } => import_state(projects, tasks, dependencies)?,
    };
    let message = format!("imported {imported} operations");
    if json {
        print_json(ResultData::Message { message })
    } else {
        outln!("{message}")?;
        Ok(())
    }
}

fn import_log(ops: Vec<crate::export::LogOp>) -> anyhow::Result<usize> {
    let mut store = tracker_store::Store::open_default()?;
    let existing = store.all_stored_ops()?;
    let ops = ops
        .into_iter()
        .map(|op| {
            Ok(tracker_store::StoredOp {
                op: op.op,
                received_at: op.received_at,
                origin: tracker_store::Origin::parse(&op.origin)
                    .map_err(|error| crate::error::AppError::usage(error.to_string()))?,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if !existing.is_empty() {
        if ops.iter().all(|op| existing.contains(op)) {
            return Ok(0);
        }
        return Err(crate::error::AppError::conflict(
            "cannot import a log into a different nonempty store",
        )
        .into());
    }
    let count = ops.len();
    store.import_log(&ops)?;
    warn_skipped(ops.iter().map(|stored| &stored.op));
    Ok(count)
}

fn warn_skipped<'a>(ops: impl IntoIterator<Item = &'a tracker_core::Op>) {
    let skipped = ops.into_iter().filter(|op| !op.has_valid_body()).count();
    if skipped > 0 {
        eprintln!(
            "warning: skipped {skipped} operation(s) with an unknown kind or version, or an invalid body"
        );
    }
}

fn import_state(
    projects: Vec<tracker_core::Project>,
    tasks: Vec<tracker_core::Task>,
    dependencies: Vec<crate::export::StateDependency>,
) -> anyhow::Result<usize> {
    Context::open()?
        .write_without_naming(|writer| import_state_to(writer, projects, tasks, dependencies))
}

fn import_state_to(
    writer: &mut Writer<'_>,
    projects: Vec<tracker_core::Project>,
    tasks: Vec<tracker_core::Task>,
    dependencies: Vec<crate::export::StateDependency>,
) -> anyhow::Result<usize> {
    let current = writer.view();
    let expected_projects = projects
        .iter()
        .map(|project| (project.id, project.clone()))
        .collect();
    let expected_tasks = tasks.iter().map(|task| (task.id, task.clone())).collect();
    let expected_dependencies: BTreeSet<_> = dependencies.iter().cloned().collect();
    if current.projects == expected_projects
        && current.tasks == expected_tasks
        && dependency_states(current) == expected_dependencies
    {
        return Ok(0);
    }
    if !writer.is_empty()? {
        return Err(crate::error::AppError::conflict(
            "cannot import state into a different nonempty store",
        )
        .into());
    }

    let occurrence_links: Vec<_> = tasks
        .iter()
        .filter_map(|task| {
            task.occurrence_created
                .map(|occurrence| (task.project, task.id, occurrence))
        })
        .collect();
    let task_projects: std::collections::BTreeMap<_, _> =
        tasks.iter().map(|task| (task.id, task.project)).collect();
    let mut count = 0;
    for project in projects {
        let meta = writer.next_meta()?;
        let create = tracker_core::Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: project.id,
            kind: tracker_core::OpKind::ProjectCreate,
            kind_ver: if project.key.is_some() { 2 } else { 1 },
            body: tracker_core::encode_body(&tracker_core::ProjectCreate {
                key: project.key,
                name: project.name,
                owner: project.owner,
            })?,
        };
        writer.append(&create)?;
        count += 1;
        if project.ranking != tracker_core::RankingMode::Computed || project.archived {
            let meta = writer.next_meta()?;
            let set = tracker_core::Op {
                id: meta.id,
                device: meta.device,
                actor: meta.actor,
                hlc: meta.hlc,
                project: project.id,
                kind: tracker_core::OpKind::ProjectSet,
                kind_ver: 1,
                body: tracker_core::encode_body(&tracker_core::ProjectSet {
                    name: None,
                    owner: None,
                    ranking: Some(project.ranking),
                    archived: Some(project.archived),
                    key: None,
                })?,
            };
            writer.append(&set)?;
            count += 1;
        }
    }
    for task in tasks {
        let meta = writer.next_meta()?;
        let op = tracker_core::Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: task.project,
            kind: tracker_core::OpKind::TaskCreate,
            kind_ver: if task.number.is_some() { 2 } else { 1 },
            body: tracker_core::encode_body(&tracker_core::TaskCreate {
                number: task.number,
                task: task.id,
                title: task.title,
                notes: task.notes,
                status: task.status,
                due: task.due,
                priority: task.priority,
                labels: task.labels,
                assignee: task.assignee,
                created: task.created,
                started: task.started,
                completed: task.completed,
                explicit_position: task.explicit_position,
                recurrence: task.recurrence,
            })?,
        };
        writer.append(&op)?;
        count += 1;
    }
    for (project, parent, occurrence) in occurrence_links {
        let meta = writer.next_meta()?;
        let mut set = tracker_core::TaskSet::new(parent);
        set.occurrence_created = Some(occurrence);
        let op = tracker_core::Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project,
            kind: tracker_core::OpKind::TaskSet,
            kind_ver: 1,
            body: tracker_core::encode_body(&set)?,
        };
        writer.append(&op)?;
        count += 1;
    }
    for dependency in dependencies
        .iter()
        .filter(|dependency| !dependency.dropped)
        .chain(dependencies.iter().filter(|dependency| dependency.dropped))
    {
        let meta = writer.next_meta()?;
        let op = tracker_core::Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: task_projects[&dependency.task],
            kind: tracker_core::OpKind::DepAdd,
            kind_ver: 1,
            body: tracker_core::encode_body(&tracker_core::Dependency {
                task: dependency.task,
                blocker: dependency.blocker,
            })?,
        };
        writer.append(&op)?;
        count += 1;
    }
    Ok(count)
}

fn dependency_states(view: &tracker_core::View) -> BTreeSet<crate::export::StateDependency> {
    view.dependencies
        .iter()
        .filter(|(_, register)| register.is_present() || register.is_dropped())
        .map(
            |((task, blocker), register)| crate::export::StateDependency {
                task: *task,
                blocker: *blocker,
                dropped: register.is_dropped(),
            },
        )
        .collect()
}

fn export(format: ExportFormat) -> anyhow::Result<()> {
    let store = tracker_store::Store::open_default().context("open Tracker store")?;
    let document = match format {
        ExportFormat::State => crate::export::ExportDocument::state(&store.load_summary()?),
        ExportFormat::Log => crate::export::ExportDocument::log(&store.all_stored_ops()?),
    };
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    serde_json::to_writer_pretty(&mut writer, &document)?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn completions(shell: Option<crate::cli::CompletionShell>) -> anyhow::Result<()> {
    let Some(shell) = shell else {
        let mut command = Cli::command();
        if let Some(completions) = command.find_subcommand_mut("completions") {
            completions.print_help()?;
            outln!()?;
        }
        return Ok(());
    };
    let shell = match shell {
        crate::cli::CompletionShell::Bash => clap_complete::Shell::Bash,
        crate::cli::CompletionShell::Zsh => clap_complete::Shell::Zsh,
        crate::cli::CompletionShell::Fish => clap_complete::Shell::Fish,
    };
    // clap_complete panics if a write fails, so build the script first and
    // let a closed pipe come back as an error.
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), "tracker", &mut script);
    std::io::stdout().write_all(&script)?;
    Ok(())
}

fn config(command: ConfigCommand, json: bool) -> anyhow::Result<()> {
    let paths = tracker_store::StorePaths::discover().context("discover Tracker paths")?;
    match command {
        ConfigCommand::Path => {
            let file = crate::config::ProjectFile::find()?;
            if json {
                print_json(ResultData::Paths(PathsJson {
                    config: paths.config().display().to_string(),
                    database: paths.database().display().to_string(),
                    project_file: file.as_ref().map(|file| file.path.display().to_string()),
                    project: file.map(|file| file.project),
                }))
            } else {
                outln!("config: {}", paths.config().display())?;
                outln!("database: {}", paths.database().display())?;
                if let Some(file) = file {
                    outln!(
                        "project file: {} (project {})",
                        file.path.display(),
                        file.project
                    )?;
                }
                Ok(())
            }
        }
        ConfigCommand::Show => {
            let config = load_config(&paths)?;
            if json {
                print_json(ResultData::Config {
                    values: config.values(),
                })
            } else {
                for (key, value) in config.values() {
                    outln!("{key} = {value}")?;
                }
                Ok(())
            }
        }
        ConfigCommand::Get { key } => {
            let config = load_config(&paths)?;
            print_config_value(&config, &key, json)
        }
        ConfigCommand::Set { key, value } => {
            let mut config = load_config(&paths)?;
            match key.as_str() {
                "schema_version" => {
                    if value != "1" {
                        return Err(crate::error::AppError::usage(
                            "schema_version must be 1 in config format v1",
                        )
                        .into());
                    }
                    config.schema_version = 1;
                }
                "default_project" => {
                    let mut context = Context::open()?;
                    // As other commands do, so the Inbox can be chosen on a
                    // new store.
                    context.ensure_inbox()?;
                    let project = context.project(Some(&value))?;
                    let name = context
                        .view()?
                        .projects
                        .get(&project)
                        .map(|project| project.name.clone())
                        .context("default project should exist")?;
                    config.default_project = Some(name);
                }
                "sync_poll" => {
                    let duration = crate::config::Config::parse_sync_poll(&value)
                        .map_err(|error| crate::error::AppError::usage(error.to_string()))?;
                    config.sync_poll = Some(duration);
                }
                "sync_poll_seconds" => {
                    return Err(crate::error::AppError::usage(
                        "sync_poll_seconds is now sync_poll, a duration such as 5m",
                    )
                    .into());
                }
                "date_format" => {
                    let format: tracker_core::DateFormat =
                        value.parse().map_err(|error: tracker_core::Error| {
                            crate::error::AppError::usage(error.to_string())
                        })?;
                    config.date_format = Some(format.name().to_owned());
                }
                "data_dir" => {
                    return Err(crate::error::AppError::usage(
                        "data_dir is set by editing config.toml, after moving the data; see the user guide, USER_GUIDE.md",
                    )
                    .into());
                }
                _ => {
                    return Err(crate::error::AppError::usage(format!(
                        "unknown config key {key:?}"
                    ))
                    .into());
                }
            }
            config.save(&paths)?;
            print_config_value(&config, &key, json)
        }
        ConfigCommand::Edit => {
            let config = load_config(&paths)?;
            let original = std::fs::read_to_string(paths.config()).ok();
            config.save(&paths)?;
            let editor =
                std::env::var_os("EDITOR").context("EDITOR must be set for config edit")?;
            let status = std::process::Command::new(editor)
                .arg(paths.config())
                .status()
                .context("launch EDITOR")?;
            if !status.success() {
                anyhow::bail!("EDITOR exited with {status}");
            }
            match crate::config::Config::load(&paths) {
                Ok(config) => {
                    if json {
                        print_json(ResultData::Config {
                            values: config.values(),
                        })
                    } else {
                        outln!("edited {}", paths.config().display())?;
                        Ok(())
                    }
                }
                Err(error) => {
                    if let Some(original) = original {
                        std::fs::write(paths.config(), original)?;
                    } else if paths.config().exists() {
                        std::fs::remove_file(paths.config())?;
                    }
                    Err(crate::error::AppError::usage(format!(
                        "invalid configuration after editing: {error}"
                    ))
                    .into())
                }
            }
        }
    }
}

fn load_config(paths: &tracker_store::StorePaths) -> anyhow::Result<crate::config::Config> {
    let mut config = crate::config::Config::load(paths)
        .map_err(|error| crate::error::AppError::usage(error.to_string()))?;
    let Some(value) = config.default_project.clone() else {
        return Ok(config);
    };
    let context = Context::open()?;
    // A project that no longer exists stays as written, so the setting can
    // still be shown and changed; commands that use it report it then.
    let Ok(project) = context.project(Some(&value)) else {
        return Ok(config);
    };
    let name = context
        .view()?
        .projects
        .get(&project)
        .map(|project| project.name.clone())
        .context("default project should exist")?;
    if name != value {
        config.default_project = Some(name);
        config.save(paths)?;
    }
    Ok(config)
}

fn print_config_value(config: &crate::config::Config, key: &str, json: bool) -> anyhow::Result<()> {
    let Some(value) = config.values().get(key).cloned() else {
        return Err(crate::error::AppError::usage(format!("unknown config key {key:?}")).into());
    };
    if json {
        print_json(ResultData::ConfigValue {
            key: key.to_owned(),
            value,
        })
    } else {
        outln!("{value}")?;
        Ok(())
    }
}

fn parse_recurrence(value: &str) -> anyhow::Result<RecurrenceRule> {
    let rule = match value {
        "daily" => RecurrenceRule::Daily,
        _ if value.starts_with("weekly:") => RecurrenceRule::Weekly {
            weekdays: value["weekly:".len()..]
                .split(',')
                .map(|weekday| match weekday {
                    "mon" => Ok(Weekday::Monday),
                    "tue" => Ok(Weekday::Tuesday),
                    "wed" => Ok(Weekday::Wednesday),
                    "thu" => Ok(Weekday::Thursday),
                    "fri" => Ok(Weekday::Friday),
                    "sat" => Ok(Weekday::Saturday),
                    "sun" => Ok(Weekday::Sunday),
                    _ => Err(crate::error::AppError::usage(format!(
                        "unknown weekday {weekday:?}; expected mon, tue, wed, thu, fri, sat, or sun"
                    ))),
                })
                .collect::<Result<BTreeSet<_>, _>>()?,
        },
        _ if value.starts_with("monthly:") => RecurrenceRule::Monthly {
            day: value["monthly:".len()..].parse().map_err(|_| {
                crate::error::AppError::usage("monthly recurrence day must be an integer")
            })?,
        },
        _ if value.starts_with("every:") => RecurrenceRule::EveryNDays {
            days: value["every:".len()..].parse().map_err(|_| {
                crate::error::AppError::usage("recurrence interval must be an integer")
            })?,
        },
        _ => {
            return Err(crate::error::AppError::usage(
                "expected daily, weekly:<weekdays>, monthly:<day>, or every:<days>",
            )
            .into());
        }
    };
    validate_recurrence(&rule)?;
    Ok(rule)
}

fn print_task(context: &Context, task: TaskId) -> anyhow::Result<()> {
    let view = context.view()?;
    let task = view
        .tasks
        .get(&task)
        .context("task should exist after commit")?;
    print_json(ResultData::Task(Box::new(TaskJson::new(
        task,
        &TaskNames::new(&view),
    ))))
}

fn print_project(context: &Context, project: ProjectId) -> anyhow::Result<()> {
    let view = context.view()?;
    let project = view
        .projects
        .get(&project)
        .context("project should exist after commit")?;
    print_json(ResultData::Project(ProjectJson::from(project)))
}

pub(crate) fn print_json(data: ResultData) -> anyhow::Result<()> {
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    serde_json::to_writer_pretty(&mut writer, &JsonResult::new(data))?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn mode_name(mode: RankingMode) -> &'static str {
    match mode {
        RankingMode::Computed => "computed",
        RankingMode::Explicit => "explicit",
    }
}

fn edit_notes(initial: &str) -> anyhow::Result<String> {
    let editor = std::env::var_os("EDITOR").context("EDITOR must be set when editing notes")?;
    let mut file = tempfile::NamedTempFile::new().context("create temporary notes file")?;
    file.write_all(initial.as_bytes())?;
    let status = std::process::Command::new(editor)
        .arg(file.path())
        .status()
        .context("launch EDITOR")?;
    if !status.success() {
        anyhow::bail!("EDITOR exited with {status}");
    }
    std::fs::read_to_string(file.path()).context("read edited notes")
}
