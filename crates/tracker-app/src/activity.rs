//! The activity log (architecture §5.4): what each op of a project or task
//! changed, oldest first, with the values that later changes replaced, and
//! words for each change. Front ends format it; the query is shared.

use std::collections::{BTreeMap, HashMap};

use tracker_core::{
    AccountId, DeviceId, FieldMeta, FieldValue, Hlc, LabelChange, Op, OpBody, OpId, OpKind,
    PersonField, ProjectField, ProjectId, RecurrenceChange, Stamp, SyncAccountId, TaskField,
    TaskId, TaskStatus, View, decode_op, moved_task_id,
};

use crate::{
    context::Context,
    ids::DisplayIds,
    people::{Me, ShareCodes, person_name},
};

/// Whose history to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project(ProjectId),
    Task(TaskId),
}

/// One op as the log shows it: who made it, when, where, and what it changed
/// that is in scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub by: OpRef,
    pub kind: OpKind,
    pub kind_ver: u16,
    pub project: ProjectId,
    pub changes: Vec<Change>,
}

/// An op by its ID, clock, actor and device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpRef {
    pub op: OpId,
    pub hlc: Hlc,
    /// The person the op is attributed to (its actor).
    pub actor: AccountId,
    pub device: DeviceId,
    /// Who signed the op's envelope, when that is not the actor: "Dana,
    /// uploaded by Ray" (encryption specification, Authorship).
    pub uploader: Option<Uploader>,
}

/// The person on a shared project's roster whose device signed an op that
/// names another person as its actor, and their sync account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uploader {
    pub person: AccountId,
    pub account: SyncAccountId,
}

impl OpRef {
    fn of(op: &Op) -> Self {
        Self {
            op: op.id,
            hlc: op.hlc,
            actor: AccountId::from(op.actor.into_uuid()),
            device: op.device,
            uploader: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The task the change is about, if any.
    pub task: Option<TaskId>,
    pub what: What,
    /// For a field value that is no longer current: the change that replaced
    /// it, the next by clock. Whether the two were concurrent is not
    /// recorded; a change from another device may have lost a conflict.
    pub replaced_by: Option<OpRef>,
}

/// What one change did. `from` is the field's value before, by clock, when
/// an earlier change set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    ProjectCreated {
        name: String,
        key: Option<String>,
    },
    Project {
        field: ProjectField,
        from: Option<FieldValue>,
        to: FieldValue,
    },
    TaskCreated {
        title: String,
        /// The task this one is a copy of, made by moving it here.
        moved_from: Option<TaskId>,
    },
    Task {
        field: TaskField,
        from: Option<FieldValue>,
        to: FieldValue,
    },
    LabelAdded {
        label: String,
    },
    LabelRemoved {
        label: String,
    },
    DependencyAdded {
        blocker: TaskId,
        /// Deactivated by the fold to resolve a cycle (architecture §6.3).
        dropped: bool,
    },
    DependencyRemoved {
        blocker: TaskId,
    },
    /// The task was moved: its copy was created in another project.
    MovedTo {
        copy: TaskId,
        project: ProjectId,
    },
    Person {
        person: AccountId,
        field: PersonField,
        from: Option<FieldValue>,
        to: FieldValue,
        /// The person's first `member.set` in the project: an invitee
        /// accepting, or the owner sharing it (sharing design §6.7).
        joined: bool,
        /// Whether the person wrote it about themselves.
        by_self: bool,
    },
    PersonInvited {
        person: AccountId,
        account: SyncAccountId,
    },
    /// The owner removed the person from the project.
    PersonRemoved {
        person: AccountId,
        account: SyncAccountId,
    },
    /// An op of a kind or version this version does not read, or whose body
    /// does not decode. It is kept and shown, never dropped.
    Unknown,
}

impl Change {
    /// Whether the change is about `task`, or names it.
    pub fn involves(&self, task: TaskId) -> bool {
        self.task == Some(task)
            || matches!(
                self.what,
                What::DependencyAdded { blocker, .. } | What::DependencyRemoved { blocker }
                    if blocker == task
            )
            || matches!(
                self.what,
                What::Task {
                    field: TaskField::OccurrenceCreated,
                    to: FieldValue::TaskRef(next),
                    ..
                } if next == task
            )
    }
}

impl Context {
    /// The view, with field metadata, and the activity of `scope`.
    pub fn activity(&self, scope: Scope) -> anyhow::Result<(View, Vec<Entry>)> {
        use anyhow::Context as _;
        let view = self.store.load_view().context("load Tracker view")?;
        let ops = self.store.all_ops().context("read the op log")?;
        let mut entries = activity(&ops, &view, scope);
        for entry in &mut entries {
            let by = std::iter::once(&mut entry.by).chain(
                entry
                    .changes
                    .iter_mut()
                    .filter_map(|change| change.replaced_by.as_mut()),
            );
            for by in by {
                by.uploader = self.uploader(by.op)?;
            }
        }
        Ok((view, entries))
    }

    /// Who uploaded `op`, if its signer's person is not its actor. Ops with
    /// no stored signer, such as those this device pushed to its own
    /// streams, have none.
    fn uploader(&self, op: OpId) -> anyhow::Result<Option<Uploader>> {
        use anyhow::Context as _;
        let uploader = self
            .store
            .op_uploader(op)
            .context("read who uploaded an op")?;
        Ok(uploader
            .filter(|uploader| uploader.other_than_actor)
            .and_then(|uploader| {
                uploader.person.map(|person| Uploader {
                    person,
                    account: uploader.signer.account,
                })
            }))
    }
}

/// The activity of `scope`, oldest first by clock. `view` is the fold of
/// `ops` with its field metadata, which says which values were replaced.
pub fn activity(ops: &[Op], view: &View, scope: Scope) -> Vec<Entry> {
    let mut ordered: Vec<&Op> = ops.iter().collect();
    ordered.sort_by_key(|op| (op.hlc, op.id));
    ordered.dedup_by_key(|op| op.id);
    let by_id: HashMap<OpId, OpRef> = ordered.iter().map(|op| (op.id, OpRef::of(op))).collect();
    let copies = copies(view);
    let task_project = match scope {
        Scope::Task(task) => view.tasks.get(&task).map(|task| task.project),
        Scope::Project(_) => None,
    };

    let mut entries = Vec::new();
    for op in ordered {
        let body = decode_op(op);
        let moved = match &body {
            Some(OpBody::TaskCreate(create)) => copies.get(&create.task).map(|original| Change {
                task: Some(*original),
                what: What::MovedTo {
                    copy: create.task,
                    project: op.project,
                },
                replaced_by: None,
            }),
            _ => None,
        };
        let changes = match scope {
            Scope::Project(project) if op.project == project => {
                changes(op, body, view, &copies, &by_id)
            }
            Scope::Project(project) => moved
                .filter(|moved| {
                    moved
                        .task
                        .and_then(|task| view.tasks.get(&task))
                        .is_some_and(|task| task.project == project)
                })
                .into_iter()
                .collect(),
            Scope::Task(task) if Some(op.project) == task_project => {
                let mut changes = changes(op, body, view, &copies, &by_id);
                changes.retain(|change| change.involves(task));
                changes
            }
            Scope::Task(task) => moved
                .filter(|moved| moved.task == Some(task))
                .into_iter()
                .collect(),
        };
        if !changes.is_empty() {
            entries.push(Entry {
                by: OpRef::of(op),
                kind: op.kind.clone(),
                kind_ver: op.kind_ver,
                project: op.project,
                changes,
            });
        }
    }
    entries
}

/// Each moved task's copy, with the task it was copied from (ADR 0006).
fn copies(view: &View) -> BTreeMap<TaskId, TaskId> {
    let mut copies = BTreeMap::new();
    for task in view.tasks.values() {
        for project in view.projects.keys() {
            let copy = moved_task_id(task.id, *project);
            if *project != task.project && view.tasks.contains_key(&copy) {
                copies.insert(copy, task.id);
            }
        }
    }
    copies
}

fn changes(
    op: &Op,
    body: Option<OpBody>,
    view: &View,
    copies: &BTreeMap<TaskId, TaskId>,
    by_id: &HashMap<OpId, OpRef>,
) -> Vec<Change> {
    let stamp = Stamp {
        hlc: op.hlc,
        op: op.id,
    };
    let replaced = |meta: Option<&FieldMeta>| {
        meta.and_then(|meta| replaced_by(meta, stamp))
            .and_then(|op| by_id.get(&op).copied())
    };
    let previous = |meta: Option<&FieldMeta>| meta.and_then(|meta| previous(meta, stamp));
    let task_field = |task: TaskId, field: TaskField, to: FieldValue, initial: bool| {
        let meta = view.task_meta.get(&(task, field));
        Change {
            task: Some(task),
            what: What::Task {
                field,
                from: if initial { None } else { previous(meta) },
                to,
            },
            replaced_by: replaced(meta),
        }
    };
    let project_field = |field: ProjectField, to: FieldValue| {
        let meta = view.project_meta.get(&(op.project, field));
        Change {
            task: None,
            what: What::Project {
                field,
                from: previous(meta),
                to,
            },
            replaced_by: replaced(meta),
        }
    };

    let Some(body) = body else {
        return vec![Change {
            task: None,
            what: What::Unknown,
            replaced_by: None,
        }];
    };
    let mut changes = Vec::new();
    match body {
        OpBody::ProjectCreate(create) => changes.push(Change {
            task: None,
            what: What::ProjectCreated {
                name: create.name,
                key: create.key,
            },
            replaced_by: replaced(view.project_meta.get(&(op.project, ProjectField::Name))),
        }),
        OpBody::ProjectSet(set) => {
            let fields = [
                (ProjectField::Name, set.name.map(FieldValue::Text)),
                (ProjectField::Key, set.key.map(FieldValue::Text)),
                (ProjectField::Owner, set.owner.map(FieldValue::Account)),
                (ProjectField::Ranking, set.ranking.map(FieldValue::Ranking)),
                (ProjectField::Archived, set.archived.map(FieldValue::Bool)),
            ];
            for (field, value) in fields {
                if let Some(value) = value {
                    changes.push(project_field(field, value));
                }
            }
        }
        OpBody::TaskCreate(create) => {
            let task = create.task;
            changes.push(Change {
                task: Some(task),
                what: What::TaskCreated {
                    title: create.title,
                    moved_from: copies.get(&task).copied(),
                },
                replaced_by: replaced(view.task_meta.get(&(task, TaskField::Title))),
            });
            // Only what a person chose; times and the number follow from the create.
            let fields = [
                (
                    TaskField::Status,
                    (create.status != TaskStatus::Pending)
                        .then_some(FieldValue::Status(create.status)),
                ),
                (TaskField::Notes, create.notes.map(FieldValue::Text)),
                (TaskField::Due, create.due.map(FieldValue::Date)),
                (
                    TaskField::Priority,
                    create.priority.map(FieldValue::Priority),
                ),
                (
                    TaskField::Assignee,
                    create.assignee.map(FieldValue::Account),
                ),
                (
                    TaskField::ExplicitPosition,
                    create.explicit_position.map(FieldValue::Text),
                ),
                (
                    TaskField::Recurrence,
                    create.recurrence.map(FieldValue::Recurrence),
                ),
            ];
            for (field, value) in fields {
                if let Some(value) = value {
                    changes.push(task_field(task, field, value, true));
                }
            }
            for label in create.labels {
                changes.push(Change {
                    task: Some(task),
                    what: What::LabelAdded { label },
                    replaced_by: None,
                });
            }
        }
        OpBody::TaskSet(set) => {
            let task = set.task;
            let optional = |value: Option<FieldValue>| value.unwrap_or(FieldValue::Null);
            let fields = [
                (TaskField::Title, set.title.map(FieldValue::Text)),
                (TaskField::Status, set.status.map(FieldValue::Status)),
                (
                    TaskField::Notes,
                    set.notes.map(|notes| optional(notes.map(FieldValue::Text))),
                ),
                (
                    TaskField::Due,
                    set.due.map(|due| optional(due.map(FieldValue::Date))),
                ),
                (
                    TaskField::Priority,
                    set.priority
                        .map(|priority| optional(priority.map(FieldValue::Priority))),
                ),
                (
                    TaskField::Assignee,
                    set.assignee
                        .map(|assignee| optional(assignee.map(FieldValue::Account))),
                ),
                (TaskField::Created, set.created.map(FieldValue::Timestamp)),
                (
                    TaskField::Started,
                    set.started
                        .map(|time| optional(time.map(FieldValue::Timestamp))),
                ),
                (
                    TaskField::Completed,
                    set.completed
                        .map(|time| optional(time.map(FieldValue::Timestamp))),
                ),
                (
                    TaskField::ExplicitPosition,
                    set.explicit_position
                        .map(|position| optional(position.map(FieldValue::Text))),
                ),
                (
                    TaskField::Recurrence,
                    set.recurrence.map(|change| match change {
                        RecurrenceChange::Set(rule) => FieldValue::Recurrence(rule),
                        RecurrenceChange::Clear => FieldValue::Null,
                    }),
                ),
                (
                    TaskField::OccurrenceCreated,
                    set.occurrence_created.map(FieldValue::TaskRef),
                ),
                (TaskField::Number, set.number.map(FieldValue::Number)),
            ];
            for (field, value) in fields {
                if let Some(value) = value {
                    changes.push(task_field(task, field, value, false));
                }
            }
        }
        OpBody::TaskLabel(label) => changes.push(Change {
            task: Some(label.task),
            what: match label.change {
                LabelChange::Add => What::LabelAdded { label: label.label },
                LabelChange::Remove => What::LabelRemoved { label: label.label },
            },
            replaced_by: None,
        }),
        OpBody::DepAdd(dependency) => changes.push(Change {
            task: Some(dependency.task),
            what: What::DependencyAdded {
                blocker: dependency.blocker,
                dropped: view
                    .dependencies
                    .get(&(dependency.task, dependency.blocker))
                    .is_some_and(|register| register.dropped.contains(&stamp)),
            },
            replaced_by: None,
        }),
        OpBody::DepRemove(dependency) => changes.push(Change {
            task: Some(dependency.task),
            what: What::DependencyRemoved {
                blocker: dependency.blocker,
            },
            replaced_by: None,
        }),
        OpBody::MemberSet(member) => {
            let fields = [
                (PersonField::Name, member.name.map(FieldValue::Text)),
                (PersonField::Left, member.left.map(FieldValue::Bool)),
            ];
            for (field, value) in fields {
                if let Some(to) = value {
                    let meta = view.person_meta.get(&(op.project, member.person, field));
                    changes.push(Change {
                        task: None,
                        what: What::Person {
                            person: member.person,
                            field,
                            from: previous(meta),
                            to,
                            joined: view
                                .people
                                .get(&(op.project, member.person))
                                .and_then(|person| person.accepted)
                                == Some(stamp),
                            by_self: member.person.into_uuid() == op.actor.into_uuid(),
                        },
                        replaced_by: replaced(meta),
                    });
                }
            }
        }
        OpBody::MemberInvite(invite) => changes.push(Change {
            task: None,
            what: What::PersonInvited {
                person: invite.person,
                account: invite.account,
            },
            replaced_by: None,
        }),
        OpBody::MemberRemove(remove) => changes.push(Change {
            task: None,
            what: What::PersonRemoved {
                person: remove.person,
                account: remove.account,
            },
            replaced_by: None,
        }),
    }
    changes
}

/// The register's version after `stamp`, by clock. A version newer than the
/// winner, such as a second create of one recurring occurrence, never took
/// effect: the winner replaced it.
fn replaced_by(meta: &FieldMeta, stamp: Stamp) -> Option<OpId> {
    if meta.winner.stamp == stamp {
        return None;
    }
    std::iter::once(&meta.winner)
        .chain(&meta.superseded)
        .map(|version| version.stamp)
        .filter(|version| *version > stamp)
        .min()
        .or(Some(meta.winner.stamp))
        .map(|version| version.op)
}

/// The register's value before `stamp`, by clock.
fn previous(meta: &FieldMeta, stamp: Stamp) -> Option<FieldValue> {
    std::iter::once(&meta.winner)
        .chain(&meta.superseded)
        .filter(|version| version.stamp < stamp)
        .max_by_key(|version| version.stamp)
        .map(|version| version.value.clone())
}

/// Words for the log, as a person reads it. Text values are quoted, and
/// shortened to `max_chars` if given; front ends still escape the result
/// for their display.
pub struct Describer<'a> {
    view: &'a View,
    me: &'a Me,
    codes: &'a ShareCodes,
    aliases: &'a crate::ids::Aliases,
    ids: DisplayIds,
    max_chars: Option<usize>,
}

impl<'a> Describer<'a> {
    pub fn new(
        view: &'a View,
        me: &'a Me,
        codes: &'a ShareCodes,
        aliases: &'a crate::ids::Aliases,
        max_chars: Option<usize>,
    ) -> Self {
        Self {
            view,
            me,
            codes,
            aliases,
            ids: DisplayIds::new(view, aliases),
            max_chars,
        }
    }

    /// A person as lists show them: `me`, a display name, or a share code.
    pub fn person(&self, project: ProjectId, person: AccountId) -> String {
        self.clip(&person_name(
            self.view, self.me, self.codes, project, person,
        ))
    }

    /// A task by name, or ID prefix until it has one.
    pub fn task(&self, task: TaskId) -> String {
        self.ids.get(task)
    }

    /// A project by name, quoted.
    pub fn project(&self, project: ProjectId) -> String {
        self.view.projects.get(&project).map_or_else(
            || format!("project {}", &project.to_simple_string()[..8]),
            |project| self.quote(&project.name),
        )
    }

    /// The entry's changes joined with semicolons. Each is prefixed by its
    /// task's name unless it is about `focus`; a change that another
    /// device's change replaced says so, since it may have lost a conflict.
    /// Start and completion times that come with a status change are left
    /// out.
    pub fn entry(&self, entry: &Entry, focus: Option<TaskId>) -> anyhow::Result<String> {
        let status_changed = |task: Option<TaskId>| {
            entry.changes.iter().any(|change| {
                change.task == task
                    && matches!(
                        change.what,
                        What::Task {
                            field: TaskField::Status,
                            ..
                        }
                    )
            })
        };
        let mut parts: Vec<String> = Vec::new();
        let mut subject = focus;
        for change in &entry.changes {
            if matches!(
                change.what,
                What::Task {
                    field: TaskField::Started | TaskField::Completed,
                    ..
                }
            ) && status_changed(change.task)
            {
                continue;
            }
            let mut part = String::new();
            if change.task != subject
                && let Some(task) = change.task
            {
                part.push_str(&self.task(task));
                part.push_str(": ");
            }
            subject = change.task.or(subject);
            if change.what == What::Unknown {
                part.push_str(&format!(
                    "made a change this version of Tracker cannot read ({} version {})",
                    self.clip(entry.kind.as_str()),
                    entry.kind_ver
                ));
            } else {
                part.push_str(&self.change(entry.project, change)?);
            }
            if let Some(replacement) = change
                .replaced_by
                .filter(|replacement| replacement.device != entry.by.device)
            {
                part.push_str(&format!(
                    " ({})",
                    self.overridden(entry.project, &replacement)?
                ));
            }
            parts.push(part);
        }
        Ok(parts.join("; "))
    }

    /// Who made an op: its actor, and who uploaded it when that is someone
    /// else, as `Dana, uploaded by Ray`.
    pub fn actor(&self, project: ProjectId, by: &OpRef) -> String {
        let actor = self.person(project, by.actor);
        match by.uploader {
            Some(uploader) => format!(
                "{actor}, uploaded by {}",
                self.person(project, uploader.person)
            ),
            None => actor,
        }
    }

    /// `overridden by Dana on device 1a2b3c4d at <time>`.
    pub fn overridden(&self, project: ProjectId, by: &OpRef) -> anyhow::Result<String> {
        Ok(format!(
            "overridden by {} on device {} at {}",
            self.actor(project, by),
            &by.device.to_simple_string()[..8],
            crate::dates::format_timestamp(by.hlc.wall_ms())?
        ))
    }

    /// One change in words, such as `changed status from pending to active`.
    pub fn change(&self, project: ProjectId, change: &Change) -> anyhow::Result<String> {
        Ok(match &change.what {
            What::ProjectCreated { name, key } => match key {
                Some(key) => format!(
                    "created the project {} with key {}",
                    self.quote(name),
                    self.clip(key)
                ),
                None => format!("created the project {}", self.quote(name)),
            },
            What::Project { field, from, to } => self.project_field(project, *field, from, to)?,
            What::TaskCreated { title, moved_from } => match moved_from {
                Some(original) => format!(
                    "created the task {} by moving {} from {}",
                    self.quote(title),
                    self.task(*original),
                    self.view.tasks.get(original).map_or_else(
                        || "another project".to_owned(),
                        |task| self.project(task.project)
                    )
                ),
                None => format!("created the task {}", self.quote(title)),
            },
            What::Task { field, from, to } => self.task_field(project, *field, from, to)?,
            What::LabelAdded { label } => format!("added label {}", self.quote(label)),
            What::LabelRemoved { label } => format!("removed label {}", self.quote(label)),
            What::DependencyAdded { blocker, dropped } => {
                let dropped = if *dropped {
                    ", dropped to resolve a cycle"
                } else {
                    ""
                };
                format!("added a dependency on {}{dropped}", self.task(*blocker))
            }
            What::DependencyRemoved { blocker } => {
                format!("removed the dependency on {}", self.task(*blocker))
            }
            What::MovedTo { copy, project } => format!(
                "moved it to {} as {}",
                self.project(*project),
                self.task(*copy)
            ),
            What::Person {
                person,
                field,
                from,
                to,
                joined,
                by_self,
            } => {
                let who = self.person(project, *person);
                let invited = self
                    .view
                    .people
                    .get(&(project, *person))
                    .is_some_and(|person| person.invited.is_some());
                match (field, to) {
                    (PersonField::Name, FieldValue::Text(name)) if *by_self && *joined => {
                        let event = if invited {
                            "accepted the invitation"
                        } else {
                            "shared the project"
                        };
                        format!("{event}, with the display name {}", self.quote(name))
                    }
                    (PersonField::Name, FieldValue::Text(name)) if *by_self => match from {
                        Some(FieldValue::Text(old)) => format!(
                            "changed the display name from {} to {}",
                            self.quote(old),
                            self.quote(name)
                        ),
                        _ => format!("set the display name to {}", self.quote(name)),
                    },
                    (PersonField::Name, FieldValue::Text(name)) => {
                        format!("set the display name of {who} to {}", self.quote(name))
                    }
                    (PersonField::Left, FieldValue::Bool(true)) if *by_self => {
                        "left the project".to_owned()
                    }
                    (PersonField::Left, FieldValue::Bool(false)) if *by_self => {
                        "rejoined the project".to_owned()
                    }
                    (PersonField::Left, FieldValue::Bool(true)) => {
                        format!("recorded that {who} left the project")
                    }
                    (PersonField::Left, FieldValue::Bool(false)) => {
                        format!("recorded that {who} rejoined the project")
                    }
                    (field, value) => format!(
                        "set {who}'s {} to {}",
                        person_field_name(*field),
                        self.value(project, value)?
                    ),
                }
            }
            What::PersonInvited { person, .. } => {
                format!("invited {} to the project", self.person(project, *person))
            }
            What::PersonRemoved { person, .. } => {
                format!("removed {} from the project", self.person(project, *person))
            }
            What::Unknown => "made a change this version of Tracker cannot read".to_owned(),
        })
    }

    fn project_field(
        &self,
        project: ProjectId,
        field: ProjectField,
        from: &Option<FieldValue>,
        to: &FieldValue,
    ) -> anyhow::Result<String> {
        Ok(match (field, to) {
            (ProjectField::Name, FieldValue::Text(name)) => match from {
                Some(FieldValue::Text(old)) => {
                    format!(
                        "renamed the project from {} to {}",
                        self.quote(old),
                        self.quote(name)
                    )
                }
                _ => format!("named the project {}", self.quote(name)),
            },
            (ProjectField::Key, FieldValue::Text(key)) => match from {
                Some(FieldValue::Text(old)) => {
                    format!(
                        "changed the key from {} to {}",
                        self.clip(old),
                        self.clip(key)
                    )
                }
                _ => format!("set the key to {}", self.clip(key)),
            },
            (ProjectField::Owner, FieldValue::Account(owner)) => {
                format!("made {} the owner", self.person(project, *owner))
            }
            (ProjectField::Archived, FieldValue::Bool(true)) => "archived the project".to_owned(),
            (ProjectField::Archived, FieldValue::Bool(false)) => {
                "unarchived the project".to_owned()
            }
            (ProjectField::Ranking, value) => {
                format!("set ranking to {}", self.value(project, value)?)
            }
            (field, value) => format!(
                "set the project's {} to {}",
                project_field_name(field),
                self.value(project, value)?
            ),
        })
    }

    fn task_field(
        &self,
        project: ProjectId,
        field: TaskField,
        from: &Option<FieldValue>,
        to: &FieldValue,
    ) -> anyhow::Result<String> {
        let from = from.as_ref().filter(|value| **value != FieldValue::Null);
        let changed = |name: &str| -> anyhow::Result<String> {
            Ok(match from {
                Some(from) => format!(
                    "changed the {name} from {} to {}",
                    self.value(project, from)?,
                    self.value(project, to)?
                ),
                None => format!("set the {name} to {}", self.value(project, to)?),
            })
        };
        Ok(match (field, to) {
            (TaskField::Title, _) => changed("title")?,
            (TaskField::Status, _) => match from {
                Some(from) => format!(
                    "changed status from {} to {}",
                    self.value(project, from)?,
                    self.value(project, to)?
                ),
                None => format!("set status to {}", self.value(project, to)?),
            },
            (TaskField::Notes, FieldValue::Null) => "cleared the notes".to_owned(),
            (TaskField::Notes, notes) => {
                format!("set the notes to {}", self.value(project, notes)?)
            }
            (TaskField::Due, FieldValue::Null) => "cleared the due date".to_owned(),
            (TaskField::Due, _) => changed("due date")?,
            (TaskField::Priority, FieldValue::Null) => "cleared the priority".to_owned(),
            (TaskField::Priority, _) => changed("priority")?,
            (TaskField::Assignee, FieldValue::Null) => "unassigned it".to_owned(),
            (TaskField::Assignee, assignee) => {
                format!("assigned it to {}", self.value(project, assignee)?)
            }
            (TaskField::Created, created) => {
                format!("set the creation time to {}", self.value(project, created)?)
            }
            (TaskField::Started, FieldValue::Null) => "cleared the start time".to_owned(),
            (TaskField::Started, _) => changed("start time")?,
            (TaskField::Completed, FieldValue::Null) => "cleared the completion time".to_owned(),
            (TaskField::Completed, _) => changed("completion time")?,
            (TaskField::ExplicitPosition, FieldValue::Null) => "cleared its position".to_owned(),
            (TaskField::ExplicitPosition, _) => "changed its position".to_owned(),
            (TaskField::Recurrence, FieldValue::Null) => "removed the recurrence".to_owned(),
            (TaskField::Recurrence, rule) => {
                format!("set it to repeat {}", self.value(project, rule)?)
            }
            (TaskField::OccurrenceCreated, next) => {
                format!(
                    "created the next occurrence, {}",
                    self.value(project, next)?
                )
            }
            (TaskField::Number, FieldValue::Number(number)) => {
                let key = self
                    .view
                    .projects
                    .get(&project)
                    .and_then(|project| crate::ids::shown_key(project, self.aliases));
                match key {
                    Some(key) => format!("named it {}-{number}", self.clip(key)),
                    None => format!("numbered it {number}"),
                }
            }
            (TaskField::Number, number) => format!("numbered it {}", self.value(project, number)?),
        })
    }

    /// A field value in words: text quoted, a person or task by name, a time
    /// in local time.
    pub fn value(&self, project: ProjectId, value: &FieldValue) -> anyhow::Result<String> {
        Ok(match value {
            FieldValue::Text(text) => self.quote(text),
            FieldValue::Status(status) => status.as_str().to_owned(),
            FieldValue::Date(date) => crate::dates::format_date(*date),
            FieldValue::Priority(priority) => priority.as_str().to_owned(),
            FieldValue::Account(person) => self.person(project, *person),
            FieldValue::Timestamp(time) => crate::dates::format_timestamp(*time)?,
            FieldValue::Recurrence(rule) => crate::tasks::describe_recurrence(rule),
            FieldValue::TaskRef(task) => self.task(*task),
            FieldValue::Ranking(mode) => crate::projects::mode_name(*mode).to_owned(),
            FieldValue::Number(number) => number.to_string(),
            FieldValue::Bool(true) => "yes".to_owned(),
            FieldValue::Bool(false) => "no".to_owned(),
            FieldValue::Null => "none".to_owned(),
        })
    }

    /// Text in quotes, escaped as Rust writes a string, and shortened.
    fn quote(&self, text: &str) -> String {
        match self.max_chars.map(|max| crate::text::clip(text, max)) {
            Some((start, Some(total))) => format!("{start:?}… ({total} characters)"),
            _ => format!("{text:?}"),
        }
    }

    /// Unquoted text, such as a name, shortened.
    fn clip(&self, text: &str) -> String {
        match self.max_chars.map(|max| crate::text::clip(text, max)) {
            Some((start, Some(_))) => format!("{start}…"),
            _ => text.to_owned(),
        }
    }
}

/// A field's name as JSON writes it, such as `explicit_position`.
pub fn task_field_name(field: TaskField) -> &'static str {
    match field {
        TaskField::Title => "title",
        TaskField::Notes => "notes",
        TaskField::Status => "status",
        TaskField::Due => "due",
        TaskField::Priority => "priority",
        TaskField::Assignee => "assignee",
        TaskField::Created => "created",
        TaskField::Started => "started",
        TaskField::Completed => "completed",
        TaskField::ExplicitPosition => "explicit_position",
        TaskField::Recurrence => "recurrence",
        TaskField::OccurrenceCreated => "occurrence_created",
        TaskField::Number => "number",
    }
}

pub fn project_field_name(field: ProjectField) -> &'static str {
    match field {
        ProjectField::Name => "name",
        ProjectField::Owner => "owner",
        ProjectField::Ranking => "ranking",
        ProjectField::Archived => "archived",
        ProjectField::Key => "key",
    }
}

pub fn person_field_name(field: PersonField) -> &'static str {
    match field {
        PersonField::Name => "name",
        PersonField::Left => "left",
        PersonField::Removed => "removed",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tracker_core::{
        AccountId, ActorId, AddTask, DeviceId, Hlc, LabelChange, Op, OpId, OpKind, OpMeta,
        ProjectId, RecurrenceRule, SyncAccountId, TaskId, TaskPatch, TaskStatus, View,
        add_dependency, add_project_with_key, add_task, archive_project, change_status, fold,
        invite_member, move_tasks, remove_dependency, rename_project, set_label, set_member_left,
        set_member_name, set_task_fields,
    };

    use super::{Describer, Entry, Scope, What, activity};
    use crate::people::{Me, ShareCodes};

    const ME: AccountId = AccountId::from_bytes([1; 16]);
    const DANA: AccountId = AccountId::from_bytes([2; 16]);
    const LAPTOP: DeviceId = DeviceId::from_bytes([3; 16]);
    const DESKTOP: DeviceId = DeviceId::from_bytes([4; 16]);
    const WORK: ProjectId = ProjectId::from_bytes([5; 16]);
    const HOME: ProjectId = ProjectId::from_bytes([6; 16]);
    const TASK: TaskId = TaskId::from_bytes([7; 16]);
    const BLOCKER: TaskId = TaskId::from_bytes([8; 16]);

    /// A log built one command at a time, each op a millisecond after the last.
    struct Log {
        ops: Vec<Op>,
        wall_ms: u64,
    }

    impl Log {
        fn new() -> Self {
            Self {
                ops: Vec::new(),
                wall_ms: 1_000,
            }
        }

        fn view(&self) -> View {
            fold(&self.ops).expect("the test log should fold")
        }

        fn meta(&mut self, actor: AccountId, device: DeviceId) -> OpMeta {
            self.wall_ms += 1;
            let mut id = [0; 16];
            id[8..].copy_from_slice(&self.wall_ms.to_be_bytes());
            OpMeta {
                id: OpId::from_bytes(id),
                device,
                actor: ActorId::from(actor.into_uuid()),
                hlc: Hlc::new(self.wall_ms, 0, device),
            }
        }

        fn mine(&mut self) -> OpMeta {
            self.meta(ME, LAPTOP)
        }

        fn push(&mut self, op: Result<Op, tracker_core::Error>) {
            self.ops.push(op.expect("the test command should be valid"));
        }

        fn project(&mut self, project: ProjectId, name: &str, key: &str) {
            let meta = self.mine();
            let op =
                add_project_with_key(&self.view(), project, name.to_owned(), Some(key), ME, meta);
            self.push(op);
        }

        fn task(&mut self, project: ProjectId, task: TaskId, title: &str) {
            let meta = self.mine();
            let op = add_task(
                &self.view(),
                AddTask {
                    project,
                    task,
                    title: title.to_owned(),
                    notes: None,
                    due: None,
                    priority: Some(tracker_core::Priority::High),
                    labels: BTreeSet::from(["work".to_owned()]),
                    assignee: None,
                    created: self.wall_ms,
                    recurrence: None,
                },
                meta,
            );
            self.push(op);
        }

        fn edit(&mut self, task: TaskId, patch: TaskPatch, actor: AccountId, device: DeviceId) {
            let meta = self.meta(actor, device);
            let op = set_task_fields(&self.view(), task, patch, meta);
            self.push(op);
        }

        fn status(&mut self, task: TaskId, status: TaskStatus) {
            let meta = self.mine();
            let ops = change_status(&self.view(), task, status, self.wall_ms, meta)
                .expect("the status change should be valid");
            self.ops.extend(ops);
        }

        fn lines(&self, scope: Scope, max_chars: Option<usize>) -> Vec<String> {
            let view = self.view();
            let me = Me::new(ME);
            let aliases = crate::ids::Aliases::new();
            let codes = ShareCodes::default();
            let describer = Describer::new(&view, &me, &codes, &aliases, max_chars);
            let focus = match scope {
                Scope::Task(task) => Some(task),
                Scope::Project(_) => None,
            };
            activity(&self.ops, &view, scope)
                .iter()
                .map(|entry| {
                    describer
                        .entry(entry, focus)
                        .expect("entry should describe")
                })
                .collect()
        }
    }

    fn patch() -> TaskPatch {
        TaskPatch {
            title: None,
            notes: None,
            due: None,
            priority: None,
            assignee: None,
            explicit_position: None,
            recurrence: None,
        }
    }

    #[test]
    fn a_task_s_whole_life_reads_in_order() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        log.task(WORK, TASK, "Write docs");
        log.edit(
            TASK,
            TaskPatch {
                title: Some("Write the docs".to_owned()),
                due: Some(Some(jiff::civil::date(2026, 12, 30))),
                ..patch()
            },
            ME,
            LAPTOP,
        );
        log.edit(
            TASK,
            TaskPatch {
                notes: Some(Some("first\nsecond".to_owned())),
                priority: Some(None),
                recurrence: Some(Some(RecurrenceRule::Daily)),
                assignee: Some(Some(DANA)),
                ..patch()
            },
            ME,
            LAPTOP,
        );
        let meta = log.mine();
        let op = set_label(
            &log.view(),
            TASK,
            "work".to_owned(),
            LabelChange::Remove,
            meta,
        );
        log.push(op);
        log.status(TASK, TaskStatus::Active);
        log.status(TASK, TaskStatus::Done);

        assert_eq!(
            log.lines(Scope::Task(TASK), None),
            [
                r#"created the task "Write docs"; set the priority to high; added label "work""#,
                r#"changed the title from "Write docs" to "Write the docs"; set the due date to 2026-12-30"#,
                r#"set the notes to "first\nsecond"; cleared the priority; assigned it to unknown person (02020202); set it to repeat daily"#,
                r#"removed label "work""#,
                "changed status from pending to active",
                "changed status from active to done",
            ]
        );
    }

    #[test]
    fn a_project_log_names_tasks_and_shows_project_and_member_changes() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        log.task(WORK, TASK, "Write docs");
        log.task(WORK, BLOCKER, "Review");
        let meta = log.mine();
        let op = add_dependency(&log.view(), TASK, BLOCKER, meta);
        log.push(op);
        let meta = log.mine();
        let op = remove_dependency(&log.view(), TASK, BLOCKER, meta);
        log.push(op);
        let meta = log.mine();
        let op = rename_project(&log.view(), WORK, "Job".to_owned(), meta);
        log.push(op);
        let meta = log.mine();
        let op = invite_member(
            &log.view(),
            WORK,
            DANA,
            SyncAccountId::from_bytes([9; 32]),
            meta,
        );
        log.push(op);
        let meta = log.meta(DANA, DESKTOP);
        let op = set_member_name(&log.view(), WORK, "Dana".to_owned(), meta);
        log.push(op);
        let meta = log.meta(DANA, DESKTOP);
        let op = set_member_left(&log.view(), WORK, true, meta);
        log.push(op);
        let mut unknown = log.ops.last().expect("an op").clone();
        unknown.id = OpId::from_bytes([0xee; 16]);
        log.wall_ms += 1;
        unknown.hlc = Hlc::new(log.wall_ms, 0, DESKTOP);
        unknown.kind = OpKind::Unknown("task.comment".to_owned());
        log.ops.push(unknown);
        let meta = log.mine();
        let op = archive_project(&log.view(), WORK, meta);
        log.push(op);

        assert_eq!(
            log.lines(Scope::Project(WORK), None),
            [
                r#"created the project "Work" with key WRK"#,
                r#"WRK-1: created the task "Write docs"; set the priority to high; added label "work""#,
                r#"WRK-2: created the task "Review"; set the priority to high; added label "work""#,
                "WRK-1: added a dependency on WRK-2",
                "WRK-1: removed the dependency on WRK-2",
                r#"renamed the project from "Work" to "Job""#,
                "invited Dana to the project",
                r#"accepted the invitation, with the display name "Dana""#,
                "left the project",
                "made a change this version of Tracker cannot read (task.comment version 1)",
                "archived the project",
            ]
        );
        // A blocker's log shows the dependency, named by its task.
        assert_eq!(
            log.lines(Scope::Task(BLOCKER), None)[1..],
            [
                "WRK-1: added a dependency on WRK-2",
                "WRK-1: removed the dependency on WRK-2",
            ]
        );
    }

    #[test]
    fn sharing_events_read_as_what_each_person_did() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        let name = |log: &mut Log, person: AccountId, name: &str| {
            let meta = log.meta(person, if person == ME { LAPTOP } else { DESKTOP });
            let op = set_member_name(&log.view(), WORK, name.to_owned(), meta);
            log.push(op);
        };
        let left = |log: &mut Log, left: bool| {
            let meta = log.meta(DANA, DESKTOP);
            let op = set_member_left(&log.view(), WORK, left, meta);
            log.push(op);
        };
        name(&mut log, ME, "Ray");
        let meta = log.mine();
        let op = invite_member(
            &log.view(),
            WORK,
            DANA,
            SyncAccountId::from_bytes([9; 32]),
            meta,
        );
        log.push(op);
        name(&mut log, DANA, "Dana");
        name(&mut log, DANA, "Dana B");
        left(&mut log, true);
        left(&mut log, false);
        // Dana's rejoining again, in my name: someone else's record of it.
        let mut recorded = log.ops.last().expect("an op").clone();
        recorded.id = OpId::from_bytes([0xdd; 16]);
        log.wall_ms += 1;
        recorded.hlc = Hlc::new(log.wall_ms, 0, DESKTOP);
        recorded.actor = ActorId::from(ME.into_uuid());
        log.ops.push(recorded);

        assert_eq!(
            log.lines(Scope::Project(WORK), None)[1..],
            [
                r#"shared the project, with the display name "Ray""#,
                "invited Dana B to the project",
                r#"accepted the invitation, with the display name "Dana""#,
                r#"changed the display name from "Dana" to "Dana B""#,
                "left the project",
                "rejoined the project",
                "recorded that Dana B rejoined the project",
            ]
        );
    }

    #[test]
    fn an_op_uploaded_by_someone_else_names_both() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        let meta = log.meta(DANA, DESKTOP);
        let op = set_member_name(&log.view(), WORK, "Dana".to_owned(), meta);
        log.push(op);
        let view = log.view();
        let me = Me::new(ME);
        let aliases = crate::ids::Aliases::new();
        let codes = ShareCodes::default();
        let describer = Describer::new(&view, &me, &codes, &aliases, None);
        let mut entry = activity(&log.ops, &view, Scope::Project(WORK))
            .pop()
            .expect("an entry");
        assert_eq!(describer.actor(WORK, &entry.by), "Dana");

        entry.by.uploader = Some(super::Uploader {
            person: ME,
            account: SyncAccountId::from_bytes([7; 32]),
        });
        assert_eq!(describer.actor(WORK, &entry.by), "Dana, uploaded by me");
    }

    #[test]
    fn a_value_that_lost_to_another_device_is_kept_and_says_what_replaced_it() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        log.task(WORK, TASK, "Write docs");
        let title = |title: &str| TaskPatch {
            title: Some(title.to_owned()),
            ..patch()
        };
        // Both edits start from the same view, as offline devices do.
        let view = log.view();
        let laptop = log.meta(ME, LAPTOP);
        let desktop = log.meta(ME, DESKTOP);
        log.push(set_task_fields(&view, TASK, title("loses: laptop"), laptop));
        log.push(set_task_fields(
            &view,
            TASK,
            title("wins: desktop"),
            desktop,
        ));

        let entries: Vec<Entry> = activity(&log.ops, &log.view(), Scope::Task(TASK));
        let loser = &entries[1].changes[0];
        let winner = &entries[2].changes[0];
        assert!(matches!(
            &loser.what,
            What::Task { to: tracker_core::FieldValue::Text(title), .. } if title == "loses: laptop"
        ));
        assert_eq!(loser.replaced_by.map(|by| by.op), Some(desktop.id));
        assert_eq!(winner.replaced_by, None);
        // The create's title was replaced on its own device: no note.
        assert_eq!(
            entries[0].changes[0].replaced_by.map(|by| by.op),
            Some(laptop.id)
        );

        let lines = log.lines(Scope::Task(TASK), None);
        assert!(
            lines[1].starts_with(
                r#"changed the title from "Write docs" to "loses: laptop" (overridden by me on device 04040404 at "#
            ),
            "{}",
            lines[1]
        );
        assert_eq!(
            lines[2],
            r#"changed the title from "loses: laptop" to "wins: desktop""#
        );
        assert!(!lines[0].contains("overridden"));
    }

    #[test]
    fn a_move_shows_in_both_tasks_and_both_projects() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        log.project(HOME, "Home", "HOM");
        log.task(WORK, TASK, "Write docs");
        let view = log.view();
        let mut metas = (0..3).map(|_| log.mine()).collect::<Vec<_>>().into_iter();
        let moved = move_tasks::<tracker_core::Error>(&view, &[TASK], HOME, log.wall_ms, || {
            Ok(metas.next().expect("enough metas"))
        })
        .expect("the move should be valid");
        let copy = moved.moved[0].1;
        log.ops.extend(moved.ops);

        assert_eq!(
            log.lines(Scope::Task(TASK), None)[1..],
            [
                r#"moved it to "Home" as HOM-1"#,
                "changed status from pending to cancelled",
            ]
        );
        assert_eq!(
            log.lines(Scope::Task(copy), None),
            [
                r#"created the task "Write docs" by moving WRK-1 from "Work"; set the priority to high; added label "work""#
            ]
        );
        assert_eq!(
            log.lines(Scope::Project(WORK), None)[2..],
            [
                r#"WRK-1: moved it to "Home" as HOM-1"#,
                "WRK-1: changed status from pending to cancelled",
            ]
        );
    }

    #[test]
    fn long_text_is_shortened_only_when_asked() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        log.task(WORK, TASK, &"x".repeat(30));
        assert_eq!(
            log.lines(Scope::Task(TASK), Some(10))[0],
            r#"created the task "xxxxxxxxxx"… (30 characters); set the priority to high; added label "work""#
        );
        assert!(log.lines(Scope::Task(TASK), None)[0].contains(&"x".repeat(30)));
    }

    #[test]
    fn an_unknown_task_or_project_has_no_entries() {
        let mut log = Log::new();
        log.project(WORK, "Work", "WRK");
        assert!(activity(&log.ops, &log.view(), Scope::Task(TASK)).is_empty());
        assert!(activity(&log.ops, &log.view(), Scope::Project(HOME)).is_empty());
    }
}
