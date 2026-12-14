use std::{collections::BTreeSet, io::Write as _};

use anyhow::Context as _;
use tracker_core::{
    AddTask, LabelChange, ProjectId, RankFilter, RankingMode, TaskId, TaskPatch, TaskStatus,
    add_project, add_task, archive_project, change_status, parse_due_date, rank, rename_project,
    set_label, set_ranking_mode, set_task_fields,
};

use crate::{
    cli::{
        AddArgs, AdminCommand, Cli, Command, ConfigCommand, EditArgs, IdArgs, ListArgs, NextArgs,
        ProjectCommand, RankingModeArg,
    },
    context::Context,
};

pub fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        None => Ok(()),
        Some(Command::Add(args)) => add(args),
        Some(Command::Done(args)) => change(args, TaskStatus::Done),
        Some(Command::Start(args)) => change(args, TaskStatus::Active),
        Some(Command::Wait(args)) => change(args, TaskStatus::Waiting),
        Some(Command::Cancel(args)) => change(args, TaskStatus::Cancelled),
        Some(Command::Reopen(args)) => change(args, TaskStatus::Pending),
        Some(Command::Edit(args)) => edit(args),
        Some(Command::Next(args)) => next(args),
        Some(Command::List(args)) => list(args),
        Some(Command::Find { text }) => find(&text),
        Some(Command::Project(command)) => project(command),
        Some(Command::Admin(AdminCommand::Rebuild)) => {
            let mut store = tracker_store::Store::open_default().context("open Tracker store")?;
            store.rebuild().context("rebuild Tracker view")?;
            println!("rebuilt {}", store.path().display());
            Ok(())
        }
        Some(Command::Config(ConfigCommand::Path)) => {
            let paths = tracker_store::StorePaths::discover().context("discover Tracker paths")?;
            println!("config: {}", paths.config().display());
            println!("database: {}", paths.database().display());
            Ok(())
        }
        Some(_) => anyhow::bail!("command is not implemented yet"),
    }
}

fn add(args: AddArgs) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let inbox = context.ensure_inbox()?;
    let project = match args.project.as_deref() {
        Some(value) => context.project(Some(value))?,
        None => inbox,
    };
    let meta = context.next_meta()?;
    let notes = if args.edit_notes {
        Some(edit_notes(args.notes.as_deref().unwrap_or_default())?)
    } else {
        args.notes
    };
    let op = add_task(
        &context.view()?,
        AddTask {
            project,
            task: TaskId::from(uuid::Uuid::new_v4()),
            title: args.title,
            notes,
            due: args
                .due
                .as_deref()
                .map(parse_due_date)
                .transpose()
                .context("parse due date")?,
            priority: args
                .priority
                .as_deref()
                .map(str::parse)
                .transpose()
                .context("parse priority")?,
            labels: BTreeSet::from_iter(args.labels),
            assignee: None,
            created: meta.hlc.wall_ms(),
        },
        meta,
    )?;
    context.commit(&op)?;
    let created: tracker_core::TaskCreate = decode_body(&op)?;
    println!("added {}", context.display_task(created.task)?);
    Ok(())
}

fn change(args: IdArgs, status: TaskStatus) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let task = context.task(&args.id)?;
    let meta = context.next_meta()?;
    let ops = change_status(&context.view()?, task, status, meta.hlc.wall_ms(), meta)?;
    for op in &ops {
        context.commit(op)?;
    }
    println!("{} {}", status.as_str(), context.display_task(task)?);
    Ok(())
}

fn edit(args: EditArgs) -> anyhow::Result<()> {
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
            .map(parse_due_date)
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
    };
    let has_patch = patch.title.is_some()
        || patch.notes.is_some()
        || patch.due.is_some()
        || patch.priority.is_some()
        || patch.explicit_position.is_some();
    let has_labels = !args.labels.is_empty() || !args.unlabels.is_empty();
    if !has_patch && !has_labels {
        anyhow::bail!("no fields were named for editing");
    }
    if has_patch {
        let op = set_task_fields(&context.view()?, task, patch, context.next_meta()?)?;
        context.commit(&op)?;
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
        let op = set_label(&context.view()?, task, label, change, context.next_meta()?)?;
        context.commit(&op)?;
    }
    println!("edited {}", context.display_task(task)?);
    Ok(())
}

fn project(command: ProjectCommand) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    match command {
        ProjectCommand::Add { name } => {
            context.ensure_inbox()?;
            let project = ProjectId::from(uuid::Uuid::new_v4());
            let op = add_project(
                &context.view()?,
                project,
                name,
                context.owner(),
                context.next_meta()?,
            )?;
            context.commit(&op)?;
            println!("added {project}");
        }
        ProjectCommand::Rename { id, name } => {
            let project = context.project(Some(&id))?;
            let op = rename_project(&context.view()?, project, name, context.next_meta()?)?;
            context.commit(&op)?;
            println!("renamed {project}");
        }
        ProjectCommand::Archive { id } => {
            let project = context.project(Some(&id))?;
            let op = archive_project(&context.view()?, project, context.next_meta()?)?;
            context.commit(&op)?;
            println!("archived {project}");
        }
        ProjectCommand::Ranking { id, mode } => {
            let project = context.project(Some(&id))?;
            let mode = match mode {
                RankingModeArg::Computed => RankingMode::Computed,
                RankingModeArg::Explicit => RankingMode::Explicit,
            };
            let op = set_ranking_mode(&context.view()?, project, mode, context.next_meta()?)?;
            context.commit(&op)?;
            println!("ranking {} {}", mode_name(mode), project);
        }
    }
    Ok(())
}

fn next(args: NextArgs) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let project = args
        .project
        .as_deref()
        .map(|value| context.project(Some(value)))
        .transpose()?;
    let view = context.view()?;
    let ranked = rank(
        &view,
        jiff::ZonedDateTime::now().date(),
        &RankFilter {
            project,
            label: args.label,
        },
    );
    for task in ranked {
        let id = crate::ids::display_id(task.task.id, &view);
        if args.explain {
            println!("{id} {} score={}", task.task.title, task.score);
            for factor in task.factors {
                println!(
                    "  {:?}: {} ({})",
                    factor.name, factor.value, factor.contribution
                );
            }
        } else {
            println!("{id} {}", task.task.title);
        }
    }
    Ok(())
}

fn list(args: ListArgs) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let filter = tracker_store::ListFilter {
        project: args
            .project
            .as_deref()
            .map(|value| context.project(Some(value)))
            .transpose()?,
        label: args.label,
        status: args.status.as_deref().map(str::parse).transpose()?,
        due: args.due.as_deref().map(parse_due_date).transpose()?,
        priority: args.priority.as_deref().map(str::parse).transpose()?,
    };
    let view = context.view()?;
    for task in context.store.list(&filter)? {
        println!(
            "{} {} [{}] due={} priority={} labels={}",
            crate::ids::display_id(task.id, &view),
            task.title,
            task.status,
            task.due
                .map_or_else(|| "none".to_owned(), |date| date.to_string()),
            task.priority.map_or("none", tracker_core::Priority::as_str),
            task.labels.into_iter().collect::<Vec<_>>().join(",")
        );
    }
    Ok(())
}

fn find(text: &str) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    context.ensure_inbox()?;
    let view = context.view()?;
    for task in context.store.find(text)? {
        println!("{} {}", crate::ids::display_id(task.id, &view), task.title);
    }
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

fn decode_body<T: serde::de::DeserializeOwned>(op: &tracker_core::Op) -> anyhow::Result<T> {
    ciborium::de::from_reader(op.body.as_slice()).context("decode operation body")
}
