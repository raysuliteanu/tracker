//! Running each command: parse its arguments, call `tracker-app`, and print
//! the result as text or JSON. Rules live in `tracker-app` and `tracker-core`,
//! not here.

use std::io::Write as _;

use anyhow::Context as _;
use clap::CommandFactory as _;
use tracker_core::{
    ProjectId, RankFilter, RankingMode, TaskId, TaskNames, TaskPatch, TaskStatus,
    list_dependencies, moved_to, open_blockers, rank,
};

use crate::{
    cli::{
        ActivityArgs, AddArgs, AdminCommand, Cli, Command, ConfigCommand, DepCommand,
        DependencyArgs, EditArgs, ExportFormat, FindArgs, IdArgs, ListArgs, MoveArgs, NextArgs,
        ProjectArgs, ProjectCommand, RankingModeArg, UnassignArgs,
    },
    context::{Context, find_project},
    dates::{format_date, format_timestamp, parse_due},
    output::{
        BlockerJson, DependencyJson, JsonResult, MovedTaskJson, Names, PathsJson, ProjectJson,
        ProjectSharing, RankedTaskJson, ResultData, TaskDetailsJson, TaskJson,
    },
    people::{self, Me, ShareCodes, WithOthers},
    projects::{self, ProjectChange},
    recurrence::parse_recurrence,
    tasks::{self, project_filter},
};

/// Runs the terminal UI, as `tracker tui` and the `tracker-tui` binary do.
#[cfg(feature = "tui")]
pub fn run_tui() -> anyhow::Result<()> {
    #[cfg(feature = "sync")]
    tracker_app::set_after_write(crate::daemon::nudge);
    tracker_tui::run()
}

pub fn run(cli: Cli) -> anyhow::Result<()> {
    #[cfg(feature = "sync")]
    tracker_app::set_after_write(crate::daemon::nudge);
    // Result lists can be long; other output is short, or JSON for programs.
    let pageable = matches!(
        cli.command,
        Some(
            Command::List(_)
                | Command::Next(_)
                | Command::Find(_)
                | Command::Dep(DepCommand::List(_))
                | Command::Activity(_)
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
        Some(Command::Assign(args)) => assign(args.tasks, Some(args.person), json),
        Some(Command::Unassign(UnassignArgs { tasks })) => assign(tasks, None, json),
        Some(Command::Next(args)) => next(args, json),
        Some(Command::List(args)) => list(args, json),
        Some(Command::Find(args)) => find(args, json),
        Some(Command::Labels(args)) => labels(args, json),
        Some(Command::View(args)) => view_task(args, json),
        Some(Command::Activity(args)) => show_activity(args, json),
        Some(Command::Dep(command)) => dependency(command, json),
        // Read-only, unlike the other project commands.
        Some(Command::Project(ProjectArgs { command: None })) => current_project(json),
        Some(Command::Project(ProjectArgs {
            command: Some(ProjectCommand::List { all }),
        })) => list_projects(all, json),
        Some(Command::Project(ProjectArgs {
            command: Some(ProjectCommand::Key { id, key: None }),
        })) => project_key(id.as_deref(), json),
        Some(Command::Project(ProjectArgs {
            command: Some(command),
        })) => project(command, json),
        #[cfg(feature = "tui")]
        Some(Command::Tui) => run_tui(),
        Some(Command::Admin(AdminCommand::Rebuild)) => {
            let mut store = tracker_store::Store::open_default().context("open Tracker store")?;
            if let Some(warning) = tracker_app::import::skipped_warning(&store.all_ops()?) {
                errln!("warning: {warning}");
            }
            store.rebuild().context("rebuild Tracker view")?;
            if json {
                print_json(ResultData::Message {
                    message: format!("rebuilt {}", store.path().display()),
                    repair: None,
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
        #[cfg(feature = "sharing")]
        Some(Command::Share(command)) => crate::share::command(command, json),
        Some(Command::Doctor(args)) => crate::doctor::command(args, json),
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
        &context.aliases()?,
    )?;
    let notes = if args.edit_notes {
        Some(tracker_app::notes::edit_in_editor(
            args.notes.as_deref().unwrap_or_default(),
        )?)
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
    let tasks::Added {
        task,
        name,
        blockers,
    } = tasks::add_task(
        &mut context,
        tasks::NewTask {
            project: args.project,
            title: args.title,
            notes,
            due,
            priority,
            labels: args.labels,
            recurrence,
            deps: args.deps,
            assignee: args.for_person,
        },
    )?;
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
        let view = context.view()?;
        let added = view
            .tasks
            .get(&task)
            .context("task should exist after commit")?;
        if let Some(assignee) = added.assignee {
            details.push(format!(
                "assigned to {}",
                people::person_name(
                    &view,
                    &context.identity()?,
                    &context.share_codes()?,
                    added.project,
                    assignee
                )
            ));
        }
        if details.is_empty() {
            outln!("added {name}")?;
        } else {
            outln!("added {name} ({})", details.join("; "))?;
        }
        Ok(())
    }
}

fn assign(tasks: Vec<String>, person: Option<String>, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let assigned = tasks::assign_tasks(&mut context, &tasks, person.as_deref())?;
    let view = context.view()?;
    let me = context.identity()?;
    let codes = context.share_codes()?;
    if json {
        let names = json_names(&view, &context.aliases()?, &me, &codes);
        return print_json(ResultData::Tasks(
            assigned
                .iter()
                .map(|task| RankedTaskJson::plain(&view.tasks[task], &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
    for task in assigned {
        let task = &view.tasks[&task];
        match task.assignee {
            Some(assignee) => outln!(
                "assigned {} to {}",
                display_ids.get(task.id),
                people::person_name(&view, &me, &codes, task.project, assignee)
            )?,
            None => outln!("unassigned {}", display_ids.get(task.id))?,
        }
    }
    Ok(())
}

/// ` [assigned to Dana]` for an assigned task in a list where `others` says
/// to name the assignee, else nothing.
fn assigned_to(
    view: &tracker_core::View,
    me: &Me,
    codes: &ShareCodes,
    others: &WithOthers,
    task: &tracker_core::Task,
) -> String {
    match task.assignee {
        Some(assignee) if others.shows_assignee(me, task) => format!(
            " [assigned to {}]",
            people::person_name(view, me, codes, task.project, assignee)
        ),
        _ => String::new(),
    }
}

fn change(args: IdArgs, status: TaskStatus, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let tasks::Changed { task, warnings } = tasks::set_status(&mut context, &args.id, status)?;
    for warning in warnings {
        errln!("warning: {warning}");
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
        Some(Some(tracker_app::notes::edit_in_editor(
            args.notes.as_deref().unwrap_or_default(),
        )?))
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
    // Shown afterwards, so a relative date such as fri can be checked.
    let new_due = patch.due.flatten();
    tasks::edit_task(
        &mut context,
        task,
        tasks::TaskEdit {
            patch,
            add_labels: args.labels,
            remove_labels: args.unlabels,
        },
    )?;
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
    let result = tasks::move_tasks(
        &mut context,
        &args.project,
        args.id.as_deref(),
        args.all_from.as_deref(),
    )?;
    for warning in &result.warnings {
        errln!("warning: {warning}");
    }
    let view = context.view()?;
    let title = |task: &TaskId| view.tasks[task].title.as_str();
    if json {
        let me = context.identity()?;
        let codes = context.share_codes()?;
        let names = json_names(&view, &context.aliases()?, &me, &codes);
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
    let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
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
    let change = match command {
        ProjectCommand::List { .. } => {
            unreachable!("project list is dispatched to list_projects")
        }
        ProjectCommand::Add { name, key } => ProjectChange::Add { name, key },
        ProjectCommand::Key {
            id: Some(id),
            key: Some(key),
        } => ProjectChange::Key { project: id, key },
        ProjectCommand::Key { .. } => {
            unreachable!("project key without a new key is dispatched to project_key")
        }
        ProjectCommand::Rename { id, name } => ProjectChange::Rename { project: id, name },
        ProjectCommand::Archive { id } => ProjectChange::Archive { project: id },
        ProjectCommand::Ranking { id, mode } => ProjectChange::Ranking {
            project: id,
            mode: match mode {
                RankingModeArg::Computed => RankingMode::Computed,
                RankingModeArg::Explicit => RankingMode::Explicit,
            },
        },
    };
    let derives_key = matches!(&change, ProjectChange::Add { key: None, .. });
    let (project, action) = projects::change_project(&mut context, change)?;
    if derives_key {
        let view = context.view()?;
        let added = &view.projects[&project];
        if !tracker_core::name_gives_key(&added.name) {
            let key = added.key.as_deref().unwrap_or_default();
            errln!(
                "note: no key can be made from the name's ASCII letters and digits, so its key is {key}; \
                 to choose one, run: tracker project key {key} <key>"
            );
        }
    }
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
    let me = context.identity()?;
    let codes = context.share_codes()?;
    let assignees = people::assignees(
        &view,
        &me,
        &codes,
        project,
        args.for_person.as_deref(),
        args.everyone,
    )?;
    let mut ranked = rank(
        &view,
        jiff::ZonedDateTime::now().date(),
        &RankFilter {
            project,
            label: args.label,
            assignees,
        },
    );
    if project.is_none() {
        let left = projects::hidden_projects(&context)?;
        ranked.retain(|task| !left.contains(&task.task.project));
    }
    if json {
        let names = json_names(&view, &context.aliases()?, &me, &codes);
        return print_json(ResultData::Tasks(
            ranked
                .iter()
                .map(|task| RankedTaskJson::ranked(task, &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
    let others = context.with_others(&view, &me)?;
    for task in ranked {
        let id = display_ids.get(task.task.id);
        let blocked_by = if task.open_blockers.is_empty() {
            String::new()
        } else {
            format!(
                " [blocked by: {}]",
                task.open_blockers
                    .iter()
                    .map(|blocker| match blocker.assignee {
                        // A blocker names its assignee (sharing design §6.8).
                        Some(assignee) => format!(
                            "{} ({})",
                            blocker.title,
                            people::person_name(&view, &me, &codes, blocker.project, assignee)
                        ),
                        None => blocker.title.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let assigned = assigned_to(&view, &me, &codes, &others, task.task);
        if args.explain {
            outln!(
                "{id} {} score={}{assigned}{blocked_by}",
                task.task.title,
                task.score
            )?;
            // JSON keeps the raw values.
            for line in tasks::explanation(task.task, &task.factors)? {
                outln!("  {line}")?;
            }
        } else {
            outln!("{id} {}{assigned}{blocked_by}", task.task.title)?;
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
    let me = context.identity()?;
    let codes = context.share_codes()?;
    let assignees = people::assignees(
        &view,
        &me,
        &codes,
        filter.project,
        args.for_person.as_deref(),
        args.for_person.is_none(),
    )?;
    let mut tasks = tasks::list_tasks(&context, &filter, args.sort.into(), args.reverse)?;
    tasks.retain(|task| assignees.includes(task));
    if filter.project.is_none() {
        let left = projects::hidden_projects(&context)?;
        tasks.retain(|task| !left.contains(&task.project));
    }
    if json {
        let names = json_names(&view, &context.aliases()?, &me, &codes);
        return print_json(ResultData::Tasks(
            tasks
                .iter()
                .map(|task| RankedTaskJson::plain(task, &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
    let others = context.with_others(&view, &me)?;
    for task in tasks {
        let assigned = match task.assignee {
            Some(assignee) if others.shows_assignee(&me, &task) => format!(
                " assigned={}",
                people::person_name(&view, &me, &codes, task.project, assignee)
            ),
            _ => String::new(),
        };
        outln!(
            "{} {} [{}] due={} priority={} labels={}{assigned}",
            display_ids.get(task.id),
            task.title,
            task.status,
            task.due.map_or_else(|| "none".to_owned(), format_date),
            task.priority.map_or("none", tracker_core::Priority::as_str),
            task.labels.iter().cloned().collect::<Vec<_>>().join(",")
        )?;
    }
    Ok(())
}

/// Every label on the tasks, done ones included, with how many tasks have
/// it, in label order.
fn list_projects(all: bool, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let left = projects::left_projects(&context)?;
    let removed = projects::removed_projects(&context)?;
    let sharing = project_sharing(&context)?;
    let projects: Vec<_> = projects::project_summaries(&context, all)?
        .into_iter()
        .map(|summary| crate::output::ProjectSummaryJson {
            left: left.contains(&summary.project.id),
            removed: removed.contains(&summary.project.id),
            project: ProjectJson {
                owner_key: summary.owner_key.clone(),
                ..ProjectJson::new(
                    &summary.project,
                    sharing
                        .get(&summary.project.id)
                        .copied()
                        .unwrap_or(ProjectSharing::NOT_SHARED),
                )
            },
            default: summary.default,
            open_tasks: summary.open_tasks,
            tasks: summary.tasks,
        })
        .collect();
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
        if let Some(owner_key) = &project.project.owner_key {
            line.push_str(&format!(" (its owner's key is {owner_key})"));
        }
        if project.left {
            line.push_str(" [left]");
        }
        if project.removed {
            line.push_str(" [removed]");
        }
        outln!("{line}")?;
    }
    Ok(())
}

fn labels(args: crate::cli::LabelsArgs, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let project = project_filter(&context, args.project.as_deref(), args.all_projects)?;
    let counts = tasks::label_counts(&context, project)?;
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
    let tasks = tasks::find_tasks(
        &context,
        &args.text,
        project,
        args.label.as_deref(),
        args.sort.into(),
        args.reverse,
    )?;
    if json {
        let me = context.identity()?;
        let codes = context.share_codes()?;
        let names = json_names(&view, &context.aliases()?, &me, &codes);
        return print_json(ResultData::Tasks(
            tasks
                .iter()
                .map(|task| RankedTaskJson::plain(task, &names))
                .collect(),
        ));
    }
    let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
    for task in tasks {
        outln!("{} {}", display_ids.get(task.id), task.title)?;
    }
    Ok(())
}

/// How many characters of a value the text log shows; JSON has them all.
const ACTIVITY_VALUE_CHARS: usize = 80;

fn show_activity(args: ActivityArgs, json: bool) -> anyhow::Result<()> {
    use tracker_app::activity::{Describer, Scope};

    let context = Context::open()?;
    let scope = match &args.task {
        Some(task) => Scope::Task(context.task(task)?),
        None => Scope::Project(context.project(args.project.as_deref())?),
    };
    let (view, mut entries) = context.activity(scope)?;
    if let Some(limit) = args.limit {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        entries.drain(..entries.len().saturating_sub(limit));
    }
    let me = context.identity()?;
    let codes = context.share_codes()?;
    let aliases = context.aliases()?;
    let focus = match scope {
        Scope::Task(task) => Some(task),
        Scope::Project(_) => None,
    };
    if json {
        return print_json(ResultData::Activity(activity_json(
            &view, &me, &codes, &aliases, scope, &entries,
        )?));
    }
    // Values come from other people and devices: shortened, and escaped
    // so they cannot control the terminal.
    let describer = Describer::new(&view, &me, &codes, &aliases, Some(ACTIVITY_VALUE_CHARS));
    for entry in &entries {
        let line = format!(
            "{}  {}  {}",
            format_timestamp(entry.by.hlc.wall_ms())?,
            describer.actor(entry.project, &entry.by),
            describer.entry(entry, focus)?
        );
        outln!("{}", tracker_app::text::for_terminal(&line))?;
    }
    Ok(())
}

fn activity_json(
    view: &tracker_core::View,
    me: &Me,
    codes: &ShareCodes,
    aliases: &tracker_app::ids::Aliases,
    scope: tracker_app::activity::Scope,
    entries: &[tracker_app::activity::Entry],
) -> anyhow::Result<crate::output::ActivityJson> {
    use crate::output::{
        ActivityChangeJson, ActivityEntryJson, ActivityJson, ActivityOpJson, ActivitySignerJson,
    };
    use tracker_app::activity::{Describer, OpRef, Scope};

    let describer = Describer::new(view, me, codes, aliases, None);
    let names = TaskNames::new(view, aliases);
    let (project, task) = match scope {
        Scope::Project(project) => (project, None),
        Scope::Task(task) => (
            view.tasks.get(&task).context("task should exist")?.project,
            Some(task),
        ),
    };
    let op_json = |project: ProjectId, by: &OpRef| ActivityOpJson {
        op: by.op.to_string(),
        time: by.hlc.wall_ms(),
        counter: by.hlc.counter(),
        actor: by.actor.to_string(),
        actor_name: people::person_name(view, me, codes, project, by.actor),
        device: by.device.to_string(),
        signer: by.uploader.map(|uploader| ActivitySignerJson {
            person: uploader.person.to_string(),
            person_name: people::person_name(view, me, codes, project, uploader.person),
            account: hex(uploader.account.as_bytes()),
        }),
    };
    let entries = entries
        .iter()
        .map(|entry| {
            let changes = entry
                .changes
                .iter()
                .map(|change| {
                    Ok(ActivityChangeJson {
                        change: change_json(view, me, codes, entry.project, &names, &change.what),
                        task: change.task.map(|task| task.to_string()),
                        task_name: change.task.and_then(|task| names.name(task)),
                        description: describer.change(entry.project, change)?,
                        replaced_by: change
                            .replaced_by
                            .as_ref()
                            .map(|by| op_json(entry.project, by)),
                    })
                })
                .collect::<anyhow::Result<_>>()?;
            Ok(ActivityEntryJson {
                by: op_json(entry.project, &entry.by),
                op_kind: entry.kind.as_str().to_owned(),
                op_version: entry.kind_ver,
                project: entry.project.to_string(),
                description: describer.entry(entry, task)?,
                changes,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(ActivityJson {
        project: project.to_string(),
        project_name: view
            .projects
            .get(&project)
            .map(|project| project.name.clone())
            .unwrap_or_default(),
        task: task.map(|task| task.to_string()),
        task_name: task.and_then(|task| names.name(task)),
        entries,
    })
}

fn change_json(
    view: &tracker_core::View,
    me: &Me,
    codes: &ShareCodes,
    project: ProjectId,
    names: &TaskNames,
    what: &tracker_app::activity::What,
) -> crate::output::ChangeJson {
    use crate::output::ChangeJson;
    use tracker_app::activity::{What, person_field_name, project_field_name, task_field_name};

    match what {
        What::ProjectCreated { name, key } => ChangeJson::ProjectCreated {
            name: name.clone(),
            key: key.clone(),
        },
        What::Project { field, from, to } => ChangeJson::ProjectField {
            field: project_field_name(*field).to_owned(),
            from: from.as_ref().map(field_value_json),
            to: field_value_json(to),
        },
        What::TaskCreated { title, moved_from } => ChangeJson::TaskCreated {
            title: title.clone(),
            moved_from: moved_from.map(|task| task.to_string()),
        },
        What::Task { field, from, to } => ChangeJson::TaskField {
            field: task_field_name(*field).to_owned(),
            from: from.as_ref().map(field_value_json),
            to: field_value_json(to),
        },
        What::LabelAdded { label } => ChangeJson::LabelAdded {
            label: label.clone(),
        },
        What::LabelRemoved { label } => ChangeJson::LabelRemoved {
            label: label.clone(),
        },
        What::DependencyAdded { blocker, dropped } => ChangeJson::DependencyAdded {
            blocker: blocker.to_string(),
            blocker_name: names.name(*blocker),
            dropped: *dropped,
        },
        What::DependencyRemoved { blocker } => ChangeJson::DependencyRemoved {
            blocker: blocker.to_string(),
            blocker_name: names.name(*blocker),
        },
        What::MovedTo { copy, project } => ChangeJson::MovedTo {
            copy: copy.to_string(),
            copy_name: names.name(*copy),
            project: project.to_string(),
        },
        What::Person {
            person,
            field,
            from,
            to,
            joined,
            ..
        } => ChangeJson::PersonField {
            person: person.to_string(),
            person_name: people::person_name(view, me, codes, project, *person),
            field: person_field_name(*field).to_owned(),
            from: from.as_ref().map(field_value_json),
            to: field_value_json(to),
            joined: *joined,
        },
        What::PersonInvited { person, account } => ChangeJson::PersonInvited {
            person: person.to_string(),
            person_name: people::person_name(view, me, codes, project, *person),
            account: hex(account.as_bytes()),
        },
        What::PersonRemoved { person, account } => ChangeJson::PersonRemoved {
            person: person.to_string(),
            person_name: people::person_name(view, me, codes, project, *person),
            account: hex(account.as_bytes()),
        },
        What::Unknown => ChangeJson::Unknown,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A field's value as task JSON writes it: IDs and dates as strings,
/// times as Unix milliseconds, a cleared value as null.
fn field_value_json(value: &tracker_core::FieldValue) -> serde_json::Value {
    use serde_json::Value;
    use tracker_core::FieldValue;

    match value {
        FieldValue::Text(text) => Value::from(text.as_str()),
        FieldValue::Status(status) => Value::from(status.as_str()),
        FieldValue::Date(date) => Value::from(date.to_string()),
        FieldValue::Priority(priority) => Value::from(priority.as_str()),
        FieldValue::Account(person) => Value::from(person.to_string()),
        FieldValue::Timestamp(time) => Value::from(*time),
        FieldValue::Recurrence(rule) => {
            serde_json::to_value(crate::output::RecurrenceJson::from(rule)).unwrap_or(Value::Null)
        }
        FieldValue::TaskRef(task) => Value::from(task.to_string()),
        FieldValue::Ranking(mode) => Value::from(projects::mode_name(*mode)),
        FieldValue::Number(number) => Value::from(*number),
        FieldValue::Bool(flag) => Value::from(*flag),
        FieldValue::Null => Value::Null,
    }
}

fn view_task(args: IdArgs, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let task = context.task(&args.id)?;
    let view = context.view()?;
    if json {
        return print_json(task_details_data(
            &view,
            &context.aliases()?,
            &context.identity()?,
            &context.share_codes()?,
            task,
        )?);
    }

    let task = view.tasks.get(&task).context("task should exist")?;
    let project = view
        .projects
        .get(&task.project)
        .context("task project should exist")?;
    let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
    // Values line up after the longest label, "Occurrence created: ".
    const FIELD_WIDTH: usize = 20;
    outln!("{}", task.title)?;
    if let Some(name) = display_ids.names.name(task.id) {
        outln!("{:<FIELD_WIDTH$}{name}", "Name:")?;
    }
    outln!("{:<FIELD_WIDTH$}{}", "ID:", display_ids.prefix(task.id))?;
    outln!("{:<FIELD_WIDTH$}{}", "Project:", project.name)?;
    outln!("{:<FIELD_WIDTH$}{}", "Status:", task.status)?;
    for copy in moved_to(&view, task.id) {
        let project = view
            .projects
            .get(&copy.project)
            .context("copy's project should exist")?;
        outln!(
            "{:<FIELD_WIDTH$}{} ({})",
            "Moved to:",
            display_ids.get(copy.id),
            project.name
        )?;
    }
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Due:",
        task.due.map_or_else(|| "none".to_owned(), format_date)
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Priority:",
        task.priority.map_or("none", tracker_core::Priority::as_str)
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Labels:",
        if task.labels.is_empty() {
            "none".to_owned()
        } else {
            task.labels.iter().cloned().collect::<Vec<_>>().join(", ")
        }
    )?;
    let me = context.identity()?;
    let codes = context.share_codes()?;
    let others = context.with_others(&view, &me)?;
    if others.shows_creator(task)
        && let Some(creator) = view.creator(task.id)
    {
        outln!(
            "{:<FIELD_WIDTH$}{}",
            "Created by:",
            people::person_label(&view, &me, &codes, task.project, creator)
        )?;
    }
    if others.shows_assignee(&me, task) {
        outln!(
            "{:<FIELD_WIDTH$}{}",
            "Assigned to:",
            task.assignee.map_or_else(
                || "none".to_owned(),
                |id| people::person_label(&view, &me, &codes, task.project, id)
            )
        )?;
    }
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Position:",
        task.explicit_position.as_deref().unwrap_or("none")
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Recurrence:",
        task.recurrence
            .as_ref()
            .map_or_else(|| "none".to_owned(), tasks::describe_recurrence)
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Created:",
        format_timestamp(task.created)?
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Started:",
        task.started
            .map(format_timestamp)
            .transpose()?
            .unwrap_or_else(|| "none".to_owned())
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Completed:",
        task.completed
            .map(format_timestamp)
            .transpose()?
            .unwrap_or_else(|| "none".to_owned())
    )?;
    outln!(
        "{:<FIELD_WIDTH$}{}",
        "Occurrence created:",
        task.occurrence_created.map_or_else(
            || "none".to_owned(),
            |occurrence| display_ids.get(occurrence)
        )
    )?;
    let dependencies = list_dependencies(&view, task.id);
    if dependencies.is_empty() {
        outln!("{:<FIELD_WIDTH$}none", "Dependencies:")?;
    } else {
        outln!("Dependencies:")?;
        for dependency in dependencies {
            outln!("  {}", tasks::dependency_line(&display_ids, &dependency))?;
        }
    }
    let blockers = open_blockers(&view, task.id);
    if blockers.is_empty() {
        outln!("{:<FIELD_WIDTH$}none", "Blocked by:")?;
    } else {
        outln!("Blocked by:")?;
        for blocker in blockers {
            outln!("  {} {}", display_ids.get(blocker.id), blocker.title)?;
        }
    }
    if let Some(notes) = &task.notes {
        outln!("Notes:")?;
        for line in notes.lines() {
            outln!("  {line}")?;
        }
    } else {
        outln!("{:<FIELD_WIDTH$}none", "Notes:")?;
    }
    Ok(())
}

fn task_details_data(
    view: &tracker_core::View,
    aliases: &tracker_app::ids::Aliases,
    me: &Me,
    codes: &ShareCodes,
    task: TaskId,
) -> anyhow::Result<ResultData> {
    let current = view.tasks.get(&task).context("task should exist")?;
    let project = view
        .projects
        .get(&current.project)
        .context("task project should exist")?;
    let names = json_names(view, aliases, me, codes);
    Ok(ResultData::TaskDetails(Box::new(TaskDetailsJson {
        task: TaskJson::new(current, &names),
        project_name: project.name.clone(),
        dependencies: dependencies_json(view, aliases, task),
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

fn dependency(command: DepCommand, json: bool) -> anyhow::Result<()> {
    match command {
        DepCommand::Add(args) => change_dependency(args, true, json),
        DepCommand::Remove(args) => change_dependency(args, false, json),
        DepCommand::List(args) => {
            let context = Context::open()?;
            let task = context.task(&args.id)?;
            if json {
                print_json(dependency_data(&context.view()?, &context.aliases()?, task))
            } else {
                let view = context.view()?;
                let display_ids = crate::ids::DisplayIds::new(&view, &context.aliases()?);
                for dependency in list_dependencies(&view, task) {
                    outln!("{}", tasks::dependency_line(&display_ids, &dependency))?;
                }
                Ok(())
            }
        }
    }
}

fn change_dependency(args: DependencyArgs, add: bool, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let (task, blocker) = tasks::change_dependency(&mut context, &args.task, &args.blocker, add)?;
    if json {
        print_json(dependency_data(&context.view()?, &context.aliases()?, task))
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

fn dependency_data(
    view: &tracker_core::View,
    aliases: &tracker_app::ids::Aliases,
    task: TaskId,
) -> ResultData {
    ResultData::Dependencies {
        task: task.to_string(),
        dependencies: dependencies_json(view, aliases, task),
    }
}

fn dependencies_json(
    view: &tracker_core::View,
    aliases: &tracker_app::ids::Aliases,
    task: TaskId,
) -> Vec<DependencyJson> {
    let names = TaskNames::new(view, aliases);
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
    let document = tracker_app::import::read_export(path)?;
    let mut context = Context::open()?;
    let imported = tracker_app::import::import(&mut context, document)?;
    for warning in imported.warnings {
        errln!("warning: {warning}");
    }
    let message = format!("imported {} operations", imported.operations);
    if json {
        print_json(ResultData::Message {
            message,
            repair: None,
        })
    } else {
        outln!("{message}")?;
        Ok(())
    }
}

fn export(format: ExportFormat) -> anyhow::Result<()> {
    let store = tracker_store::Store::open_default().context("open Tracker store")?;
    let document = match format {
        ExportFormat::State => crate::export::ExportDocument::state(&store)?,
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
    std::io::stdout().write_all(&completion_script(shell))?;
    Ok(())
}

/// The completion script for `shell`, as `tracker completions` prints it.
pub(crate) fn completion_script(shell: clap_complete::Shell) -> Vec<u8> {
    // clap_complete panics if a write fails, so build the script in memory
    // and let a closed pipe come back as an error where it is written.
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), "tracker", &mut script);
    script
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
                "tui_theme" => {
                    let mode: tracker_app::theme::ThemeMode = value.parse()?;
                    config.tui_theme = Some(mode.name().to_owned());
                }
                "tui_colors" => {
                    let colors = tracker_app::theme::parse_colors(&value)?;
                    config.tui_colors =
                        (!colors.is_empty()).then(|| tracker_app::theme::format_colors(&colors));
                }
                "name" => {
                    let name = crate::config::Config::parse_name(&value)
                        .map_err(|error| crate::error::AppError::usage(error.to_string()))?;
                    config.name = Some(name.clone());
                    config.save(&paths)?;
                    // The people of shared projects see the new name.
                    people::say_name(&mut Context::open()?, &name, false)?;
                    // A running daemon says the name it read at its start.
                    #[cfg(feature = "sync")]
                    crate::daemon::restart_if_running(&paths)?;
                    return print_config_value(&config, &key, json);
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

fn print_task(context: &Context, task: TaskId) -> anyhow::Result<()> {
    let view = context.view()?;
    let task = view
        .tasks
        .get(&task)
        .context("task should exist after commit")?;
    let me = context.identity()?;
    let codes = context.share_codes()?;
    print_json(ResultData::Task(Box::new(TaskJson::new(
        task,
        &json_names(&view, &context.aliases()?, &me, &codes),
    ))))
}

/// Names tasks and people in task JSON.
fn json_names<'a>(
    view: &'a tracker_core::View,
    aliases: &tracker_app::ids::Aliases,
    me: &'a Me,
    codes: &'a ShareCodes,
) -> Names<'a> {
    Names {
        tasks: TaskNames::new(view, aliases),
        person: Box::new(move |project, id| {
            (
                people::person_name(view, me, codes, project, id),
                me.is_me(id),
            )
        }),
        creators: &view.creators,
    }
}

/// How each shared project is shared here, from the store: as this device
/// last synced. Projects not listed are not shared.
fn project_sharing(
    context: &Context,
) -> anyhow::Result<std::collections::BTreeMap<ProjectId, ProjectSharing>> {
    let people = context.store.shared_people()?;
    context
        .store
        .shared_projects()?
        .into_iter()
        .map(|shared| {
            let count = people
                .iter()
                .filter(|person| person.project == shared.project)
                .count();
            Ok((
                shared.project,
                ProjectSharing {
                    shared: true,
                    member: matches!(shared.role, tracker_store::SharedRole::Joined { .. }),
                    people: u64::try_from(count.max(1)).context("count the people")?,
                },
            ))
        })
        .collect()
}

/// The project `add` would use here: `.tracker.toml`, then `default_project`,
/// then the Inbox.
fn current_project(json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    // As add does, so a new store has its Inbox to report.
    context.ensure_inbox()?;
    let project = context.project(None)?;
    if json {
        return print_project(&context, project);
    }
    let view = context.view()?;
    let project = view
        .projects
        .get(&project)
        .context("the resolved project should exist")?;
    outln!("{}", project.name)?;
    Ok(())
}

/// The key of the named project, or of the one in effect here (TRK-180).
fn project_key(id: Option<&str>, json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let project = context.project(id)?;
    if json {
        return print_project(&context, project);
    }
    let view = context.view()?;
    let project = view
        .projects
        .get(&project)
        .context("the resolved project should exist")?;
    let aliases = context.aliases()?;
    let Some(key) = tracker_app::ids::shown_key(project, &aliases) else {
        return Err(crate::error::AppError::not_found(format!(
            "project {} has no key yet; set one with tracker project key {} <key>",
            project.name, project.name
        ))
        .into());
    };
    outln!("{key}")?;
    Ok(())
}

fn print_project(context: &Context, project: ProjectId) -> anyhow::Result<()> {
    let view = context.view()?;
    let project = view
        .projects
        .get(&project)
        .context("project should exist after commit")?;
    let sharing = project_sharing(context)?
        .remove(&project.id)
        .unwrap_or(ProjectSharing::NOT_SHARED);
    print_json(ResultData::Project(ProjectJson::here(
        project,
        &context.aliases()?,
        sharing,
    )))
}

pub(crate) fn print_json(data: ResultData) -> anyhow::Result<()> {
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    serde_json::to_writer_pretty(&mut writer, &JsonResult::new(data))?;
    writer.write_all(b"\n")?;
    Ok(())
}
