//! Project commands and the project list.

use tracker_core::{
    Project, ProjectId, RankingMode, TaskStatus, add_project_with_key, archive_project,
    rename_project, set_project_key, set_ranking_mode,
};

use crate::{context::Context, error::AppError};

/// A change to one project. Projects are named as a person typed them.
#[derive(Debug, Clone)]
pub enum ProjectChange {
    Add { name: String, key: Option<String> },
    Key { project: String, key: String },
    Rename { project: String, name: String },
    Archive { project: String },
    Ranking { project: String, mode: RankingMode },
}

/// Shared projects this account left. Their tasks stay in the store, and
/// `next` and `list` leave them out unless the project is named (sharing
/// design §6.2).
pub fn left_projects(context: &Context) -> anyhow::Result<std::collections::BTreeSet<ProjectId>> {
    Ok(context
        .store
        .shared_projects()?
        .into_iter()
        .filter(|shared| shared.role == tracker_store::SharedRole::Joined { left: true })
        .map(|shared| shared.project)
        .collect())
}

/// Shared projects whose owner removed this account. Like left ones, their
/// tasks stay in the store and `next` and `list` leave them out unless the
/// project is named (sharing phase 2 design §5.6).
pub fn removed_projects(
    context: &Context,
) -> anyhow::Result<std::collections::BTreeSet<ProjectId>> {
    Ok(context
        .store
        .removed_projects()?
        .into_iter()
        .map(|removed| removed.project)
        .collect())
}

/// The shared projects that `next` and `list` leave out unless named: those
/// this account left and those it was removed from.
pub fn hidden_projects(context: &Context) -> anyhow::Result<std::collections::BTreeSet<ProjectId>> {
    let mut hidden = left_projects(context)?;
    hidden.extend(removed_projects(context)?);
    Ok(hidden)
}

/// A project setting that only the project's owner may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Name,
    Key,
    Archived,
    Ranking,
}

/// What only the owner can do, to end "only its owner can". A member is
/// pointed to the alias, which changes the key on this device only.
fn owner_only(
    view: &tracker_core::View,
    aliases: &crate::ids::Aliases,
    project: ProjectId,
    setting: Setting,
) -> String {
    match setting {
        Setting::Name => "rename it".to_owned(),
        Setting::Archived => "archive it".to_owned(),
        Setting::Ranking => "change its ranking mode".to_owned(),
        Setting::Key => format!(
            "change its key; to name its tasks by another key on this device only, use tracker share alias {} <key>",
            view.projects
                .get(&project)
                .and_then(|found| crate::ids::shown_key(found, aliases))
                .unwrap_or("<project>")
        ),
    }
}

/// Refuses a change of `setting` that `change_project` would refuse, so a
/// front end can say so before asking for a new value.
pub fn refuse_unless_owner(
    context: &Context,
    project: ProjectId,
    setting: Setting,
) -> anyhow::Result<()> {
    let joined = context.store.shared_projects()?.iter().any(|shared| {
        shared.project == project && matches!(shared.role, tracker_store::SharedRole::Joined { .. })
    });
    if !joined {
        return Ok(());
    }
    let view = context.view()?;
    let change = owner_only(&view, &context.aliases()?, project, setting);
    Err(AppError::conflict(crate::context::not_owner(
        &view,
        &context.identity()?,
        &context.share_codes()?,
        project,
        &format!("only its owner can {change}"),
    ))
    .into())
}

pub fn mode_name(mode: RankingMode) -> &'static str {
    match mode {
        RankingMode::Computed => "computed",
        RankingMode::Explicit => "explicit",
    }
}

/// Applies the change and returns the project and what was done, such as
/// `added` or `ranking explicit`.
pub fn change_project(
    context: &mut Context,
    change: ProjectChange,
) -> anyhow::Result<(ProjectId, String)> {
    context.write_without_naming(|writer| {
        if !matches!(change, ProjectChange::Key { .. }) {
            writer.assign_missing_names()?;
        }
        Ok(match change {
            ProjectChange::Add { name, key } => {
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
            ProjectChange::Key { project, key } => {
                let project = writer.project(Some(&project))?;
                let change = owner_only(writer.view(), &writer.aliases()?, project, Setting::Key);
                writer.refuse_unless_owner(project, &change)?;
                let meta = writer.next_meta()?;
                let op = set_project_key(writer.view(), project, &key, meta)?;
                writer.append(&op)?;
                // Afterwards, so an unnamed project never gets a derived key first.
                writer.assign_missing_names()?;
                (project, "key".to_owned())
            }
            ProjectChange::Rename { project, name } => {
                let project = writer.project(Some(&project))?;
                let change = owner_only(writer.view(), &writer.aliases()?, project, Setting::Name);
                writer.refuse_unless_owner(project, &change)?;
                let meta = writer.next_meta()?;
                let op = rename_project(writer.view(), project, name, meta)?;
                writer.append(&op)?;
                (project, "renamed".to_owned())
            }
            ProjectChange::Archive { project } => {
                let project = writer.project(Some(&project))?;
                let change = owner_only(
                    writer.view(),
                    &writer.aliases()?,
                    project,
                    Setting::Archived,
                );
                writer.refuse_unless_owner(project, &change)?;
                if writer.account_inbox()? == Some(project) {
                    return Err(AppError::conflict(
                        "the Inbox cannot be archived while sync is enabled",
                    )
                    .into());
                }
                let meta = writer.next_meta()?;
                let op = archive_project(writer.view(), project, meta)?;
                writer.append(&op)?;
                (project, "archived".to_owned())
            }
            ProjectChange::Ranking { project, mode } => {
                let project = writer.project(Some(&project))?;
                let change =
                    owner_only(writer.view(), &writer.aliases()?, project, Setting::Ranking);
                writer.refuse_unless_owner(project, &change)?;
                let meta = writer.next_meta()?;
                let op = set_ranking_mode(writer.view(), project, mode, meta)?;
                writer.append(&op)?;
                (project, format!("ranking {}", mode_name(mode)))
            }
        })
    })
}

#[derive(Debug, Clone)]
pub struct ProjectSummary {
    /// The project as shown here: its `key` is a shared project's local
    /// alias, if it has one, in place of its owner's key.
    pub project: Project,
    /// The owner's key of a project shown by a local alias.
    pub owner_key: Option<String>,
    /// Whether it is the project commands use when none is named.
    pub default: bool,
    pub open_tasks: u64,
    pub tasks: u64,
}

/// Open projects, or all with `all`, by key; unnamed projects, from before
/// keys existed, come last.
pub fn project_summaries(context: &Context, all: bool) -> anyhow::Result<Vec<ProjectSummary>> {
    let view = context.view()?;
    let aliases = context.aliases()?;
    // A configured default that no longer exists marks no project.
    let default = context.project(None).ok();
    let mut projects: Vec<_> = view
        .projects
        .values()
        .filter(|project| all || !project.archived)
        .map(|project| {
            let (open, total) = view
                .tasks
                .values()
                .filter(|task| task.project == project.id)
                .fold((0_u64, 0_u64), |(open, total), task| {
                    (
                        open + u64::from(!matches!(
                            task.status,
                            TaskStatus::Done | TaskStatus::Cancelled
                        )),
                        total + 1,
                    )
                });
            let mut shown = project.clone();
            let owner_key = match aliases.get(&project.id) {
                Some(alias) => shown.key.replace(alias.clone()),
                None => None,
            };
            ProjectSummary {
                project: shown,
                owner_key,
                default: default == Some(project.id),
                open_tasks: open,
                tasks: total,
            }
        })
        .collect();
    projects.sort_by(|a, b| {
        (a.project.key.is_none(), &a.project.key, &a.project.name).cmp(&(
            b.project.key.is_none(),
            &b.project.key,
            &b.project.name,
        ))
    });
    Ok(projects)
}
