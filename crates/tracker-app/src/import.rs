//! Importing an export document into an empty store (`tracker import`), and
//! writing an export to a file for front ends that cannot use stdout.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context as _;
use tracker_core::{AccountId, OpKind, ProjectId};

use crate::{
    context::{Context, Writer},
    error::AppError,
    export::{ExportDocument, Exporter, LogOp, StateExport, state_dependencies},
};

#[derive(Debug, Clone)]
pub struct Imported {
    pub operations: usize,
    pub warnings: Vec<String>,
}

/// Reads and checks an export file; a malformed one is a usage error.
pub fn read_export(path: &std::path::Path) -> anyhow::Result<ExportDocument> {
    let text = std::fs::read_to_string(path).context("read export file")?;
    let document: ExportDocument = serde_json::from_str(&text)
        .context("parse export document")
        .map_err(|error| AppError::usage(error.to_string()))?;
    document
        .validate()
        .map_err(|error| AppError::usage(error.to_string()))?;
    Ok(document)
}

/// Imports into an empty store. Importing what the store already holds
/// imports nothing; anything else into a store with data is a conflict.
pub fn import(context: &mut Context, document: ExportDocument) -> anyhow::Result<Imported> {
    let mut warnings = Vec::new();
    let operations = match document {
        ExportDocument::Log { ops, .. } => {
            let operations = import_log(&mut context.store, ops, &mut warnings)?;
            if operations > 0 {
                continue_as_owner(&mut context.store)?;
            }
            operations
        }
        ExportDocument::State(state) => {
            let exporter = state.exported_by.clone().or_else(|| {
                sole_owner(state.projects.iter().map(|project| project.owner)).map(|person| {
                    Exporter {
                        person,
                        former_ids: BTreeSet::new(),
                    }
                })
            });
            // A store with no person yet continues as the exporting person
            // (TRK-187), so the import's ops name them, not a new ID.
            let person = exporter
                .as_ref()
                .map_or_else(|| AccountId::from(uuid::Uuid::new_v4()), |e| e.person);
            context.write_as(person, |writer| {
                import_state_to(writer, state, exporter.as_ref(), &mut warnings)
            })?
        }
    };
    Ok(Imported {
        operations,
        warnings,
    })
}

/// The one person who owns every project, if there is one.
fn sole_owner(mut owners: impl Iterator<Item = AccountId>) -> Option<AccountId> {
    let owner = owners.next()?;
    owners.all(|other| other == owner).then_some(owner)
}

/// Makes the person who owns every project of an imported log this store's
/// local account, so later changes, and the person ID of an account enabled
/// from this store, are theirs (TRK-187). Projects with several owners leave
/// the local account alone: adopting an account settles them (ADR 0005).
fn continue_as_owner(store: &mut tracker_store::Store) -> anyhow::Result<()> {
    let view = store.load_summary().context("load imported view")?;
    let Some(owner) = sole_owner(view.projects.values().map(|project| project.owner)) else {
        return Ok(());
    };
    let write = store.begin_write().context("lock Tracker store")?;
    let (account, _) = write
        .ensure_identity(owner, tracker_core::DeviceId::from(uuid::Uuid::new_v4()))
        .context("load local identity")?;
    if account != owner {
        write
            .adopt_account(owner)
            .context("adopt the projects' owner")?;
    }
    write.commit().context("commit local identity")?;
    Ok(())
}

/// Writes the state, or with `log` the full operation log, to a new file at
/// `path`, in the format `tracker export` prints. An existing file is left
/// alone.
pub fn export_to_file(context: &Context, log: bool, path: &std::path::Path) -> anyhow::Result<()> {
    use std::io::Write as _;

    let document = if log {
        ExportDocument::log(&context.store.all_stored_ops()?)
    } else {
        ExportDocument::state(&context.store)?
    };
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(AppError::conflict(format!(
                "{} already exists; choose another path",
                path.display()
            ))
            .into());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("create {}", path.display()));
        }
    };
    serde_json::to_writer_pretty(&mut file, &document)?;
    file.write_all(b"\n")?;
    Ok(())
}

/// Whether the store has nothing in it yet, so an import is possible.
pub fn is_empty(context: &Context) -> anyhow::Result<bool> {
    Ok(context.store.all_stored_ops()?.is_empty())
}

fn import_log(
    store: &mut tracker_store::Store,
    ops: Vec<LogOp>,
    warnings: &mut Vec<String>,
) -> anyhow::Result<usize> {
    let existing = store.all_stored_ops()?;
    let ops = ops
        .into_iter()
        .map(|op| {
            Ok(tracker_store::StoredOp {
                op: op.op,
                received_at: op.received_at,
                origin: tracker_store::Origin::parse(&op.origin)
                    .map_err(|error| AppError::usage(error.to_string()))?,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if !existing.is_empty() {
        if ops.iter().all(|op| existing.contains(op)) {
            return Ok(0);
        }
        return Err(
            AppError::conflict("cannot import a log into a different nonempty store").into(),
        );
    }
    let count = ops.len();
    store.import_log(&ops)?;
    warnings.extend(skipped_warning(ops.iter().map(|stored| &stored.op)));
    Ok(count)
}

/// The warning for operations a store keeps but cannot apply, if any.
pub fn skipped_warning<'a>(ops: impl IntoIterator<Item = &'a tracker_core::Op>) -> Option<String> {
    let skipped = ops.into_iter().filter(|op| !op.has_valid_body()).count();
    (skipped > 0).then(|| {
        format!(
            "skipped {skipped} operation(s) with an unknown kind or version, or an invalid body"
        )
    })
}

/// Normalizes and checks the project names, titles and labels of a state
/// document as commands do (ADR 0018), before it is compared or stored.
fn normalize_state(
    projects: &mut [tracker_core::Project],
    tasks: &mut [tracker_core::Task],
) -> anyhow::Result<()> {
    for project in projects {
        project.name = tracker_core::normalize_project_name(&project.name)
            .with_context(|| format!("import project {}", project.id))?;
    }
    for task in tasks {
        let context = || format!("import task {}", task.id);
        task.title = tracker_core::normalize_title(&task.title).with_context(context)?;
        task.labels = task
            .labels
            .iter()
            .map(|label| tracker_core::normalize_label(label))
            .collect::<Result<_, _>>()
            .with_context(context)?;
    }
    Ok(())
}

/// Writes new ops that give the state's projects and tasks their IDs, names,
/// times and order as exported: an empty store has no names to collide
/// with. The ops are the importing person's; who made each change before is
/// not kept.
fn import_state_to(
    writer: &mut Writer<'_>,
    mut state: StateExport,
    exporter: Option<&Exporter>,
    warnings: &mut Vec<String>,
) -> anyhow::Result<usize> {
    normalize_state(&mut state.projects, &mut state.tasks)?;
    let people = as_importer(&mut state, exporter, writer.owner());
    let current = writer.view();
    let expected_projects: BTreeMap<_, _> = state
        .projects
        .iter()
        .map(|project| (project.id, project.clone()))
        .collect();
    let expected_tasks: BTreeMap<_, _> = state
        .tasks
        .iter()
        .map(|task| (task.id, task.clone()))
        .collect();
    let expected_dependencies: BTreeSet<_> = state.dependencies.iter().cloned().collect();
    if current.projects == expected_projects
        && current.tasks == expected_tasks
        && state_dependencies(current) == expected_dependencies
        && current.former_keys == state.former_keys
        && current.former_numbers == state.former_numbers
    {
        return Ok(0);
    }
    if !writer.is_empty()? {
        return Err(
            AppError::conflict("cannot import state into a different nonempty store").into(),
        );
    }
    warnings.extend(people);

    let mut count = 0;
    for project in &state.projects {
        // Each key that the next one replaces becomes a former key, as when
        // the key was changed, so names with it still work.
        let mut keys = state
            .former_keys
            .get(&project.id)
            .into_iter()
            .flatten()
            .chain(&project.key)
            .cloned();
        let key = keys.next();
        count += append(
            writer,
            project.id,
            OpKind::ProjectCreate,
            if key.is_some() { 2 } else { 1 },
            &tracker_core::ProjectCreate {
                key,
                name: project.name.clone(),
                owner: project.owner,
            },
        )?;
        for key in keys {
            let set = tracker_core::ProjectSet {
                key: Some(key),
                ..tracker_core::ProjectSet::default()
            };
            count += append(writer, project.id, OpKind::ProjectSet, 2, &set)?;
        }
        if project.ranking != tracker_core::RankingMode::Computed || project.archived {
            let set = tracker_core::ProjectSet {
                ranking: Some(project.ranking),
                archived: Some(project.archived),
                ..tracker_core::ProjectSet::default()
            };
            count += append(writer, project.id, OpKind::ProjectSet, 1, &set)?;
        }
    }
    for task in &state.tasks {
        // As with keys: former numbers still find the task, and the next
        // task in the project gets a number above them.
        let mut numbers = state
            .former_numbers
            .get(&task.id)
            .into_iter()
            .flatten()
            .copied()
            .chain(task.number);
        let number = numbers.next();
        count += append(
            writer,
            task.project,
            OpKind::TaskCreate,
            if number.is_some() { 2 } else { 1 },
            &tracker_core::TaskCreate {
                number,
                task: task.id,
                title: task.title.clone(),
                notes: task.notes.clone(),
                status: task.status,
                due: task.due,
                priority: task.priority,
                labels: task.labels.clone(),
                assignee: task.assignee,
                created: task.created,
                started: task.started,
                completed: task.completed,
                explicit_position: task.explicit_position.clone(),
                recurrence: task.recurrence.clone(),
            },
        )?;
        for number in numbers {
            let mut set = tracker_core::TaskSet::new(task.id);
            set.number = Some(number);
            count += append(writer, task.project, OpKind::TaskSet, 2, &set)?;
        }
    }
    for task in &state.tasks {
        if let Some(occurrence) = task.occurrence_created {
            let mut set = tracker_core::TaskSet::new(task.id);
            set.occurrence_created = Some(occurrence);
            count += append(writer, task.project, OpKind::TaskSet, 1, &set)?;
        }
    }
    let task_projects: BTreeMap<_, _> = state
        .tasks
        .iter()
        .map(|task| (task.id, task.project))
        .collect();
    // Dropped ones last, so that each closes a cycle and is dropped again.
    for dependency in state
        .dependencies
        .iter()
        .filter(|dependency| !dependency.dropped)
        .chain(
            state
                .dependencies
                .iter()
                .filter(|dependency| dependency.dropped),
        )
    {
        count += append(
            writer,
            task_projects[&dependency.task],
            OpKind::DepAdd,
            1,
            &tracker_core::Dependency {
                task: dependency.task,
                blocker: dependency.blocker,
            },
        )?;
    }
    warnings.extend(inbox_warning(writer, &state)?);
    Ok(count)
}

/// Appends one new op and counts it.
fn append(
    writer: &mut Writer<'_>,
    project: ProjectId,
    kind: OpKind,
    kind_ver: u16,
    body: &impl serde::Serialize,
) -> anyhow::Result<usize> {
    let meta = writer.next_meta()?;
    writer.append(&tracker_core::Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project,
        kind,
        kind_ver,
        body: tracker_core::encode_body(body)?,
    })?;
    Ok(1)
}

/// Makes owners and assignees that were the exporting person this store's
/// person, so "assigned to me" survives a new person ID. A state export has
/// no rosters, so anyone else is a person this store cannot know: they are
/// kept, with a warning.
fn as_importer(state: &mut StateExport, exporter: Option<&Exporter>, me: AccountId) -> Vec<String> {
    let theirs: BTreeSet<AccountId> = exporter.into_iter().flat_map(Exporter::ids).collect();
    let mine = |person: &mut AccountId| {
        if theirs.contains(person) {
            *person = me;
        }
        *person == me
    };
    let mut warnings = Vec::new();
    for project in &mut state.projects {
        if !mine(&mut project.owner) {
            warnings.push(format!(
                "the project \"{}\" is owned by a person this store does not know, and keeps that owner",
                project.name
            ));
        }
    }
    let mut strangers = 0;
    for assignee in state
        .tasks
        .iter_mut()
        .filter_map(|task| task.assignee.as_mut())
    {
        if !mine(assignee) {
            strangers += 1;
        }
    }
    match strangers {
        0 => {}
        1 => warnings.push(
            "1 task is assigned to a person this store does not know; it keeps that assignee, and next shows it only with --everyone".to_owned(),
        ),
        _ => warnings.push(format!(
            "{strangers} tasks are assigned to people this store does not know; they keep those assignees, and next shows them only with --everyone"
        )),
    }
    warnings
}

/// A store without sync finds its Inbox by name; say so if that is not the
/// project the exporting store used, as when its account's Inbox was renamed.
fn inbox_warning(writer: &Writer<'_>, state: &StateExport) -> anyhow::Result<Option<String>> {
    let Some(inbox) = state.inbox else {
        return Ok(None);
    };
    let found = writer
        .account_inbox()?
        .or_else(|| tracker_core::default_project(writer.view()));
    if found == Some(inbox) {
        return Ok(None);
    }
    let name = writer
        .view()
        .projects
        .get(&inbox)
        .map_or_else(|| inbox.to_string(), |project| project.name.clone());
    Ok(Some(format!(
        "\"{name}\" was the exporting store's Inbox; this store's Inbox is the project named {} that is not archived, made when first needed",
        tracker_core::INBOX_NAME
    )))
}
