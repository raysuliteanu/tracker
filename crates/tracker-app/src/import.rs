//! Importing an export document into an empty store (`tracker import`), and
//! writing an export to a file for front ends that cannot use stdout.

use std::collections::BTreeSet;

use anyhow::Context as _;

use crate::{
    context::{Context, Writer},
    error::AppError,
    export::{ExportDocument, LogOp, StateDependency},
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
        ExportDocument::Log { ops, .. } => import_log(&mut context.store, ops, &mut warnings)?,
        ExportDocument::State {
            projects,
            tasks,
            dependencies,
            ..
        } => context.write_without_naming(|writer| {
            import_state_to(writer, projects, tasks, dependencies)
        })?,
    };
    if operations > 0 {
        continue_as_owner(&mut context.store)?;
    }
    Ok(Imported {
        operations,
        warnings,
    })
}

/// Makes the person who owns every imported project this store's local
/// account, so later changes, and the person ID of an account enabled from
/// this store, are theirs (TRK-187). Projects with several owners leave the
/// local account alone: adopting an account settles them (ADR 0005).
fn continue_as_owner(store: &mut tracker_store::Store) -> anyhow::Result<()> {
    let view = store.load_summary().context("load imported view")?;
    let mut owners = view.projects.values().map(|project| project.owner);
    let Some(owner) = owners.next() else {
        return Ok(());
    };
    if owners.any(|other| other != owner) {
        return Ok(());
    }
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
        ExportDocument::state(&context.store.load_summary()?)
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

fn import_state_to(
    writer: &mut Writer<'_>,
    mut projects: Vec<tracker_core::Project>,
    mut tasks: Vec<tracker_core::Task>,
    dependencies: Vec<StateDependency>,
) -> anyhow::Result<usize> {
    normalize_state(&mut projects, &mut tasks)?;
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
        return Err(
            AppError::conflict("cannot import state into a different nonempty store").into(),
        );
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

fn dependency_states(view: &tracker_core::View) -> BTreeSet<StateDependency> {
    view.dependencies
        .iter()
        .filter(|(_, register)| register.is_present() || register.is_dropped())
        .map(|((task, blocker), register)| StateDependency {
            task: *task,
            blocker: *blocker,
            dropped: register.is_dropped(),
        })
        .collect()
}
