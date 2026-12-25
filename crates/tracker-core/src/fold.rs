//! The fold (§5.2, §6): applies ops in clock order to build the view, with
//! per-field last-writer-wins registers and add-wins sets. Every view, local or
//! synced, comes from this one function, so all devices converge.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use serde::de::DeserializeOwned;

use crate::{
    AccountId, Dependency, Error, FieldMeta, FieldValue, Invitation, LabelChange, LabelRegister,
    MemberInvite, MemberRemove, MemberSet, Op, OpId, OpKind, Person, PersonField, Project,
    ProjectCreate, ProjectField, ProjectId, ProjectSet, RankingMode, Stamp, Task, TaskCreate,
    TaskField, TaskId, TaskLabel, TaskSet, TaskStatus, VersionedValue, View,
};
use crate::{dependency::dependency_cycle, payload::ObservedRemove};

pub fn fold(ops: &[Op]) -> Result<View, Error> {
    let mut ordered: Vec<&Op> = ops.iter().collect();
    ordered.sort_by_key(|op| (op.hlc, op.id));

    let mut view = View::default();
    let mut seen = BTreeSet::new();
    for op in ordered {
        if !seen.insert(op.id) {
            continue;
        }

        apply(&mut view, op)?;
    }
    cancel_superseded_occurrences(&mut view);
    Ok(view)
}

/// Applies one op that is newer than everything already in the view. Use [`fold`]
/// for ops that can arrive in any order.
pub fn apply(view: &mut View, op: &Op) -> Result<(), Error> {
    if !op.is_supported() {
        return Ok(());
    }
    let applied = match op.kind {
        OpKind::ProjectCreate => apply_project_create(view, op),
        OpKind::ProjectSet => apply_project_set(view, op),
        OpKind::TaskCreate => apply_task_create(view, op),
        OpKind::TaskSet => apply_task_set(view, op),
        OpKind::TaskLabel => apply_task_label(view, op),
        OpKind::DepAdd => apply_dependency(view, op, true),
        OpKind::DepRemove => apply_dependency(view, op, false),
        OpKind::MemberSet => apply_member_set(view, op),
        OpKind::MemberInvite => apply_member_invite(view, op),
        OpKind::MemberRemove => apply_member_remove(view, op),
        OpKind::Unknown(_) => Ok(()),
    };
    match applied {
        // The log is append-only, so one bad body must not make it unusable.
        // Each apply function decodes before it changes the view.
        Err(Error::CborDecode(_)) => Ok(()),
        other => other,
    }
}

fn cancel_superseded_occurrences(view: &mut View) {
    for (&(parent, field), links) in &view.task_meta {
        if field != TaskField::OccurrenceCreated || links.superseded.is_empty() {
            continue;
        }
        let FieldValue::TaskRef(winner) = links.winner.value else {
            continue;
        };
        let project = view.tasks[&parent].project;
        if winner == parent
            || !view
                .tasks
                .get(&winner)
                .is_some_and(|task| task.project == project)
        {
            continue;
        }
        for link in &links.superseded {
            let FieldValue::TaskRef(child) = link.value else {
                continue;
            };
            // The losing device may have completed its child and moved on, so
            // the open task can be further down its chain.
            let mut seen = BTreeSet::from([parent, winner]);
            let mut next = Some(child);
            while let Some(id) = next.filter(|id| seen.insert(*id)) {
                let Some(task) = view
                    .tasks
                    .get_mut(&id)
                    .filter(|task| task.project == project)
                else {
                    break;
                };
                if task.status.blocks_dependency() {
                    // Project the conflict into status without overwriting the child's logged edits.
                    task.status = TaskStatus::Cancelled;
                }
                next = task.occurrence_created;
            }
        }
    }
}

/// A project or task whose folded state an op can affect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Entity {
    Project(ProjectId),
    Task(TaskId),
}

/// Returns every entity that [`fold`] reads or changes because of this op. An op
/// that the fold skips has none.
///
/// Entities that share an op are linked. Folding all the ops of a linked group
/// gives those entities the same state as folding the whole log, so a new rule
/// that makes one entity depend on another must also link them here.
/// Whether the fold would discard any field value `op` writes, because the
/// field already holds a newer one. Local ops normally never lose; one can
/// only after this device accepted an op from a clock that is ahead.
pub fn would_lose(view: &View, op: &Op) -> Result<bool, Error> {
    let mut after = view.clone();
    apply(&mut after, op)?;
    let lost = |meta: &crate::FieldMeta| {
        meta.winner.stamp.op != op.id && meta.superseded.iter().any(|value| value.stamp.op == op.id)
    };
    Ok(after.task_meta.values().any(lost)
        || after.project_meta.values().any(lost)
        || after.person_meta.values().any(lost))
}

pub fn affected_entities(op: &Op) -> BTreeSet<Entity> {
    if !op.is_supported() {
        return BTreeSet::new();
    }
    let entities = match op.kind {
        // People are part of their project's state: the fold needs the project.
        OpKind::ProjectCreate
        | OpKind::ProjectSet
        | OpKind::MemberSet
        | OpKind::MemberInvite
        | OpKind::MemberRemove => Ok(vec![Entity::Project(op.project)]),
        OpKind::TaskCreate => {
            decode_body::<TaskCreate>(op).map(|body| vec![Entity::Task(body.task)])
        }
        OpKind::TaskSet => decode_task_set(op).map(|body| {
            [Some(body.task), body.occurrence_created]
                .into_iter()
                .flatten()
                .map(Entity::Task)
                .collect()
        }),
        OpKind::TaskLabel if op.kind_ver == 2 => decode_body::<ObservedRemove<TaskLabel>>(op)
            .map(|body| vec![Entity::Task(body.target.task)]),
        OpKind::TaskLabel => decode_body::<TaskLabel>(op).map(|body| vec![Entity::Task(body.task)]),
        OpKind::DepAdd | OpKind::DepRemove => if op.kind_ver == 2 {
            decode_body::<ObservedRemove<Dependency>>(op).map(|body| body.target)
        } else {
            decode_body::<Dependency>(op)
        }
        .map(|body| vec![Entity::Task(body.task), Entity::Task(body.blocker)]),
        OpKind::Unknown(_) => Ok(Vec::new()),
    };
    // The fold skips a body that does not decode.
    entities.unwrap_or_default().into_iter().collect()
}

pub fn decode_body<T: DeserializeOwned>(op: &Op) -> Result<T, Error> {
    Ok(ciborium::de::from_reader(op.body.as_slice())?)
}

/// Before version 3, null meant an unchanged field (ADR 0013).
pub(crate) fn decode_task_set(op: &Op) -> Result<TaskSet, Error> {
    let body: TaskSet = decode_body(op)?;
    Ok(if op.kind_ver < 3 {
        body.from_legacy()
    } else {
        body
    })
}

/// Projects are separate sharing boundaries, so an op may only touch tasks of
/// its own project.
fn owns_task(view: &View, op: &Op, task: crate::TaskId) -> bool {
    view.tasks
        .get(&task)
        .is_some_and(|task| task.project == op.project)
}

fn stamp(op: &Op) -> Stamp {
    Stamp {
        hlc: op.hlc,
        op: op.id,
    }
}

fn apply_project_create(view: &mut View, op: &Op) -> Result<(), Error> {
    let body: ProjectCreate = decode_body(op)?;
    view.projects.entry(op.project).or_insert_with(|| Project {
        key: None,
        id: op.project,
        name: String::new(),
        owner: body.owner,
        ranking: RankingMode::Computed,
        archived: false,
    });
    update_project_field(
        view,
        op.project,
        ProjectField::Name,
        stamp(op),
        FieldValue::Text(body.name),
    );
    update_project_field(
        view,
        op.project,
        ProjectField::Owner,
        stamp(op),
        FieldValue::Account(body.owner),
    );
    update_project_field(
        view,
        op.project,
        ProjectField::Ranking,
        stamp(op),
        FieldValue::Ranking(RankingMode::Computed),
    );
    update_project_field(
        view,
        op.project,
        ProjectField::Archived,
        stamp(op),
        FieldValue::Bool(false),
    );
    if let Some(key) = body.key {
        update_project_field(
            view,
            op.project,
            ProjectField::Key,
            stamp(op),
            FieldValue::Text(key),
        );
    }
    Ok(())
}

fn apply_project_set(view: &mut View, op: &Op) -> Result<(), Error> {
    if !view.projects.contains_key(&op.project) {
        return Ok(());
    }
    let body: ProjectSet = decode_body(op)?;
    if let Some(name) = body.name {
        update_project_field(
            view,
            op.project,
            ProjectField::Name,
            stamp(op),
            FieldValue::Text(name),
        );
    }
    if let Some(owner) = body.owner {
        update_project_field(
            view,
            op.project,
            ProjectField::Owner,
            stamp(op),
            FieldValue::Account(owner),
        );
    }
    if let Some(ranking) = body.ranking {
        update_project_field(
            view,
            op.project,
            ProjectField::Ranking,
            stamp(op),
            FieldValue::Ranking(ranking),
        );
    }
    if let Some(archived) = body.archived {
        update_project_field(
            view,
            op.project,
            ProjectField::Archived,
            stamp(op),
            FieldValue::Bool(archived),
        );
    }
    if let Some(key) = body.key {
        update_project_field(
            view,
            op.project,
            ProjectField::Key,
            stamp(op),
            FieldValue::Text(key),
        );
    }
    Ok(())
}

fn update_project_field(
    view: &mut View,
    project: crate::ProjectId,
    field: ProjectField,
    stamp: Stamp,
    value: FieldValue,
) {
    if update_register(
        &mut view.project_meta,
        (project, field),
        stamp,
        value.clone(),
    ) && let Some(project) = view.projects.get_mut(&project)
    {
        match (field, value) {
            (ProjectField::Name, FieldValue::Text(name)) => project.name = name,
            (ProjectField::Owner, FieldValue::Account(owner)) => project.owner = owner,
            (ProjectField::Ranking, FieldValue::Ranking(ranking)) => project.ranking = ranking,
            (ProjectField::Archived, FieldValue::Bool(archived)) => project.archived = archived,
            (ProjectField::Key, FieldValue::Text(key)) => {
                if let Some(former) = project.key.replace(key) {
                    view.former_keys
                        .entry(project.id)
                        .or_default()
                        .insert(former);
                }
            }
            _ => {}
        }
    }
}

fn apply_task_create(view: &mut View, op: &Op) -> Result<(), Error> {
    let body: TaskCreate = decode_body(op)?;
    if view.tasks.contains_key(&body.task) && !owns_task(view, op, body.task) {
        return Ok(());
    }
    view.tasks.entry(body.task).or_insert_with(|| Task {
        number: None,
        id: body.task,
        project: op.project,
        title: String::new(),
        notes: None,
        status: TaskStatus::Pending,
        due: None,
        priority: None,
        labels: BTreeSet::new(),
        assignee: None,
        created: 0,
        started: None,
        completed: None,
        explicit_position: None,
        recurrence: None,
        occurrence_created: None,
    });
    // Ops apply in (HLC, op ID) order, so the first create is the creator's.
    view.creators
        .entry(body.task)
        .or_insert_with(|| AccountId::from(op.actor.into_uuid()));

    let id = body.task;
    let stamp = stamp(op);
    init_task_field(
        view,
        id,
        TaskField::Title,
        stamp,
        FieldValue::Text(body.title),
    );
    init_task_field(
        view,
        id,
        TaskField::Notes,
        stamp,
        optional(body.notes, FieldValue::Text),
    );
    init_task_field(
        view,
        id,
        TaskField::Status,
        stamp,
        FieldValue::Status(body.status),
    );
    init_task_field(
        view,
        id,
        TaskField::Due,
        stamp,
        optional(body.due, FieldValue::Date),
    );
    init_task_field(
        view,
        id,
        TaskField::Priority,
        stamp,
        optional(body.priority, FieldValue::Priority),
    );
    init_task_field(
        view,
        id,
        TaskField::Assignee,
        stamp,
        optional(body.assignee, FieldValue::Account),
    );
    init_task_field(
        view,
        id,
        TaskField::Created,
        stamp,
        FieldValue::Timestamp(body.created),
    );
    init_task_field(
        view,
        id,
        TaskField::Started,
        stamp,
        optional(body.started, FieldValue::Timestamp),
    );
    init_task_field(
        view,
        id,
        TaskField::Completed,
        stamp,
        optional(body.completed, FieldValue::Timestamp),
    );
    init_task_field(
        view,
        id,
        TaskField::ExplicitPosition,
        stamp,
        optional(body.explicit_position, FieldValue::Text),
    );
    init_task_field(
        view,
        id,
        TaskField::Recurrence,
        stamp,
        optional(body.recurrence, FieldValue::Recurrence),
    );
    if let Some(number) = body.number {
        init_task_field(
            view,
            id,
            TaskField::Number,
            stamp,
            FieldValue::Number(number),
        );
    }
    for label in body.labels {
        apply_label(view, id, label, MembershipChange::InitialAdd(stamp));
    }
    Ok(())
}

fn apply_task_set(view: &mut View, op: &Op) -> Result<(), Error> {
    let body = decode_task_set(op)?;
    if !owns_task(view, op, body.task) {
        return Ok(());
    }
    let id = body.task;
    let stamp = stamp(op);
    if let Some(title) = body.title {
        update_task_field(view, id, TaskField::Title, stamp, FieldValue::Text(title));
    }
    if let Some(notes) = body.notes {
        update_task_field(
            view,
            id,
            TaskField::Notes,
            stamp,
            optional(notes, FieldValue::Text),
        );
    }
    if let Some(status) = body.status {
        update_task_field(
            view,
            id,
            TaskField::Status,
            stamp,
            FieldValue::Status(status),
        );
    }
    if let Some(due) = body.due {
        update_task_field(
            view,
            id,
            TaskField::Due,
            stamp,
            optional(due, FieldValue::Date),
        );
    }
    if let Some(priority) = body.priority {
        update_task_field(
            view,
            id,
            TaskField::Priority,
            stamp,
            optional(priority, FieldValue::Priority),
        );
    }
    if let Some(assignee) = body.assignee {
        update_task_field(
            view,
            id,
            TaskField::Assignee,
            stamp,
            optional(assignee, FieldValue::Account),
        );
    }
    if let Some(created) = body.created {
        update_task_field(
            view,
            id,
            TaskField::Created,
            stamp,
            FieldValue::Timestamp(created),
        );
    }
    if let Some(started) = body.started {
        update_task_field(
            view,
            id,
            TaskField::Started,
            stamp,
            optional(started, FieldValue::Timestamp),
        );
    }
    if let Some(completed) = body.completed {
        update_task_field(
            view,
            id,
            TaskField::Completed,
            stamp,
            optional(completed, FieldValue::Timestamp),
        );
    }
    if let Some(position) = body.explicit_position {
        update_task_field(
            view,
            id,
            TaskField::ExplicitPosition,
            stamp,
            optional(position, FieldValue::Text),
        );
    }
    if let Some(change) = body.recurrence {
        let rule = match change {
            crate::RecurrenceChange::Set(rule) => Some(rule),
            crate::RecurrenceChange::Clear => None,
        };
        update_task_field(
            view,
            id,
            TaskField::Recurrence,
            stamp,
            optional(rule, FieldValue::Recurrence),
        );
    }
    if let Some(occurrence) = body.occurrence_created {
        update_task_field(
            view,
            id,
            TaskField::OccurrenceCreated,
            stamp,
            FieldValue::TaskRef(occurrence),
        );
    }
    if let Some(number) = body.number {
        update_task_field(
            view,
            id,
            TaskField::Number,
            stamp,
            FieldValue::Number(number),
        );
    }
    Ok(())
}

/// Who may write a member op is the sync engine's rule (sharing design §6.6),
/// so the fold applies any it is given.
fn apply_member_set(view: &mut View, op: &Op) -> Result<(), Error> {
    let body: MemberSet = decode_body(op)?;
    let Some(person) = person_mut(view, op.project, body.person) else {
        return Ok(());
    };
    let stamp = stamp(op);
    person.accepted = Some(
        person
            .accepted
            .map_or(stamp, |accepted| accepted.min(stamp)),
    );
    if let Some(name) = body.name {
        update_person_field(
            view,
            op.project,
            body.person,
            PersonField::Name,
            stamp,
            FieldValue::Text(name),
        );
    }
    if let Some(left) = body.left {
        update_person_field(
            view,
            op.project,
            body.person,
            PersonField::Left,
            stamp,
            FieldValue::Bool(left),
        );
    }
    Ok(())
}

fn apply_member_invite(view: &mut View, op: &Op) -> Result<(), Error> {
    let body: MemberInvite = decode_body(op)?;
    let Some(person) = person_mut(view, op.project, body.person) else {
        return Ok(());
    };
    let invitation = Invitation {
        account: body.account,
        stamp: stamp(op),
    };
    // The first invitation is the one recorded; repeating one changes nothing.
    if person
        .invited
        .is_none_or(|invited| invitation.stamp < invited.stamp)
    {
        person.invited = Some(invitation);
    }
    // An invitation after a removal adds the person again.
    update_person_field(
        view,
        op.project,
        body.person,
        PersonField::Removed,
        invitation.stamp,
        FieldValue::Bool(false),
    );
    Ok(())
}

/// The person is shown as removed until a later `member.invite`.
fn apply_member_remove(view: &mut View, op: &Op) -> Result<(), Error> {
    let body: MemberRemove = decode_body(op)?;
    if person_mut(view, op.project, body.person).is_none() {
        return Ok(());
    }
    update_person_field(
        view,
        op.project,
        body.person,
        PersonField::Removed,
        stamp(op),
        FieldValue::Bool(true),
    );
    Ok(())
}

/// Like `project.set`, a member op needs its project.
fn person_mut(view: &mut View, project: ProjectId, id: AccountId) -> Option<&mut Person> {
    if !view.projects.contains_key(&project) {
        return None;
    }
    Some(view.people.entry((project, id)).or_insert(Person {
        project,
        id,
        name: None,
        left: false,
        removed: false,
        invited: None,
        accepted: None,
    }))
}

fn update_person_field(
    view: &mut View,
    project: ProjectId,
    id: AccountId,
    field: PersonField,
    stamp: Stamp,
    value: FieldValue,
) {
    if update_register(
        &mut view.person_meta,
        (project, id, field),
        stamp,
        value.clone(),
    ) && let Some(person) = view.people.get_mut(&(project, id))
    {
        match (field, value) {
            (PersonField::Name, FieldValue::Text(name)) => person.name = Some(name),
            (PersonField::Left, FieldValue::Bool(left)) => person.left = left,
            (PersonField::Removed, FieldValue::Bool(removed)) => person.removed = removed,
            _ => {}
        }
    }
}

enum MembershipChange {
    Add(Stamp),
    InitialAdd(Stamp),
    LegacyRemove(Stamp),
    ObservedRemove(BTreeSet<OpId>),
}

impl MembershipChange {
    fn apply(self, register: &mut LabelRegister) {
        match self {
            Self::Add(stamp) => {
                register.adds.insert(stamp);
            }
            Self::InitialAdd(stamp) => {
                register.adds.insert(stamp);
                register.initial_adds.insert(stamp.op);
            }
            Self::LegacyRemove(stamp) => {
                register.legacy_removed = register.legacy_removed.max(Some(stamp));
            }
            Self::ObservedRemove(adds) => register.removed_adds.extend(adds),
        }
    }
}

fn apply_task_label(view: &mut View, op: &Op) -> Result<(), Error> {
    let (body, change) = if op.kind_ver == 2 {
        let body: ObservedRemove<TaskLabel> = decode_body(op)?;
        (
            body.target,
            MembershipChange::ObservedRemove(body.observed_adds),
        )
    } else {
        let body: TaskLabel = decode_body(op)?;
        let change = match body.change {
            LabelChange::Add => MembershipChange::Add(stamp(op)),
            LabelChange::Remove => MembershipChange::LegacyRemove(stamp(op)),
        };
        (body, change)
    };
    if owns_task(view, op, body.task) {
        apply_label(view, body.task, body.label, change);
    }
    Ok(())
}

fn apply_dependency(view: &mut View, op: &Op, add: bool) -> Result<(), Error> {
    let (body, change) = if op.kind_ver == 2 {
        let body: ObservedRemove<Dependency> = decode_body(op)?;
        (
            body.target,
            MembershipChange::ObservedRemove(body.observed_adds),
        )
    } else {
        let change = if add {
            MembershipChange::Add(stamp(op))
        } else {
            MembershipChange::LegacyRemove(stamp(op))
        };
        (decode_body::<Dependency>(op)?, change)
    };
    if !owns_task(view, op, body.task) || !owns_task(view, op, body.blocker) {
        return Ok(());
    }

    let creates_cycle = add && dependency_cycle(view, body.task, body.blocker).is_some();
    let stamp = stamp(op);
    let register = view
        .dependencies
        .entry((body.task, body.blocker))
        .or_default();
    change.apply(&mut register.membership);
    if creates_cycle {
        register.dropped.insert(stamp);
    }
    Ok(())
}

fn apply_label(view: &mut View, task: crate::TaskId, label: String, change: MembershipChange) {
    let register = view.labels.entry((task, label.clone())).or_default();
    change.apply(register);
    let present = register.is_present();
    if let Some(task) = view.tasks.get_mut(&task) {
        if present {
            task.labels.insert(label);
        } else {
            task.labels.remove(&label);
        }
    }
}

fn optional<T>(value: Option<T>, present: impl FnOnce(T) -> FieldValue) -> FieldValue {
    value.map_or(FieldValue::Null, present)
}

/// Two devices can create the same recurring occurrence. Only the first create
/// sets a field; later ones are recorded but never undo an explicit change.
fn init_task_field(
    view: &mut View,
    task: crate::TaskId,
    field: TaskField,
    stamp: Stamp,
    value: FieldValue,
) {
    if let Some(meta) = view.task_meta.get_mut(&(task, field)) {
        if let FieldValue::Number(number) = value {
            view.former_numbers.entry(task).or_default().insert(number);
        }
        meta.superseded.push(VersionedValue { stamp, value });
        meta.superseded.sort_by_key(|value| value.stamp);
    } else {
        update_task_field(view, task, field, stamp, value);
    }
}

fn update_task_field(
    view: &mut View,
    task: crate::TaskId,
    field: TaskField,
    stamp: Stamp,
    value: FieldValue,
) {
    if update_register(&mut view.task_meta, (task, field), stamp, value.clone())
        && let Some(task) = view.tasks.get_mut(&task)
    {
        match (field, value) {
            (TaskField::Title, FieldValue::Text(title)) => task.title = title,
            (TaskField::Notes, value) => task.notes = optional_string(value),
            (TaskField::Status, FieldValue::Status(status)) => task.status = status,
            (TaskField::Due, FieldValue::Date(date)) => task.due = Some(date),
            (TaskField::Due, FieldValue::Null) => task.due = None,
            (TaskField::Priority, FieldValue::Priority(priority)) => {
                task.priority = Some(priority);
            }
            (TaskField::Priority, FieldValue::Null) => task.priority = None,
            (TaskField::Assignee, FieldValue::Account(assignee)) => {
                task.assignee = Some(assignee);
            }
            (TaskField::Assignee, FieldValue::Null) => task.assignee = None,
            (TaskField::Created, FieldValue::Timestamp(created)) => task.created = created,
            (TaskField::Started, value) => task.started = optional_timestamp(value),
            (TaskField::Completed, value) => task.completed = optional_timestamp(value),
            (TaskField::ExplicitPosition, value) => {
                task.explicit_position = optional_string(value);
            }
            (TaskField::Recurrence, FieldValue::Recurrence(rule)) => {
                task.recurrence = Some(rule);
            }
            (TaskField::Recurrence, FieldValue::Null) => task.recurrence = None,
            (TaskField::OccurrenceCreated, FieldValue::TaskRef(occurrence)) => {
                task.occurrence_created = Some(occurrence);
            }
            (TaskField::Number, FieldValue::Number(number)) => {
                if let Some(former) = task.number.replace(number) {
                    view.former_numbers
                        .entry(task.id)
                        .or_default()
                        .insert(former);
                }
            }
            _ => {}
        }
    }
}

fn optional_string(value: FieldValue) -> Option<String> {
    match value {
        FieldValue::Text(value) => Some(value),
        _ => None,
    }
}

fn optional_timestamp(value: FieldValue) -> Option<u64> {
    match value {
        FieldValue::Timestamp(value) => Some(value),
        _ => None,
    }
}

fn update_register<K: Ord>(
    registers: &mut BTreeMap<K, FieldMeta>,
    key: K,
    stamp: Stamp,
    value: FieldValue,
) -> bool {
    let version = VersionedValue { stamp, value };
    match registers.entry(key) {
        Entry::Vacant(entry) => {
            entry.insert(FieldMeta {
                winner: version,
                superseded: Vec::new(),
            });
            true
        }
        Entry::Occupied(mut entry) => {
            let meta = entry.get_mut();
            if stamp > meta.winner.stamp {
                let previous = std::mem::replace(&mut meta.winner, version);
                meta.superseded.push(previous);
                meta.superseded.sort_by_key(|value| value.stamp);
                true
            } else if stamp < meta.winner.stamp {
                if !meta.superseded.contains(&version) {
                    meta.superseded.push(version);
                    meta.superseded.sort_by_key(|value| value.stamp);
                }
                false
            } else {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::{
        AccountId, ActorId, Dependency, DeviceId, FieldValue, Hlc, Invitation, LabelChange,
        MemberInvite, MemberRemove, MemberSet, Op, OpId, OpKind, PersonField, Priority,
        ProjectCreate, ProjectId, ProjectSet, RankingMode, Stamp, SyncAccountId, TaskCreate,
        TaskField, TaskId, TaskLabel, TaskSet, TaskStatus, encode_body,
    };

    use super::fold;

    const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
    const TASK: TaskId = TaskId::from_bytes([2; 16]);
    const OTHER_TASK: TaskId = TaskId::from_bytes([9; 16]);
    const OTHER_PROJECT: ProjectId = ProjectId::from_bytes([8; 16]);
    const CROSS_TASK: TaskId = TaskId::from_bytes([10; 16]);

    fn op<T: serde::Serialize>(id: u8, wall_ms: u64, kind: OpKind, body: &T) -> Op {
        let device = DeviceId::from_bytes([0x90; 16]);
        Op {
            id: OpId::from_bytes([id; 16]),
            device,
            actor: ActorId::from_bytes([3; 16]),
            hlc: Hlc::new(wall_ms, 0, device),
            project: PROJECT,
            kind,
            kind_ver: 1,
            body: encode_body(body).expect("test body should encode"),
        }
    }

    fn base_ops() -> Vec<Op> {
        vec![
            op(
                10,
                1,
                OpKind::ProjectCreate,
                &ProjectCreate {
                    key: None,
                    name: "Inbox".to_owned(),
                    owner: AccountId::from_bytes([3; 16]),
                },
            ),
            op(
                11,
                2,
                OpKind::TaskCreate,
                &TaskCreate {
                    number: None,
                    task: TASK,
                    title: "Initial".to_owned(),
                    notes: None,
                    status: TaskStatus::Pending,
                    due: None,
                    priority: None,
                    labels: BTreeSet::new(),
                    assignee: None,
                    created: 2,
                    started: None,
                    completed: None,
                    explicit_position: None,
                    recurrence: None,
                },
            ),
        ]
    }

    /// A `task.set` body as clients before version 3 wrote it: every field
    /// present, with null for one that does not change.
    fn legacy_task_set(fields: &[(&str, ciborium::Value)]) -> Vec<u8> {
        let names = [
            "task",
            "title",
            "notes",
            "status",
            "due",
            "priority",
            "assignee",
            "created",
            "started",
            "completed",
            "explicit_position",
            "recurrence",
            "occurrence_created",
        ];
        let map = names
            .iter()
            .map(|name| {
                let value = if *name == "task" {
                    ciborium::Value::serialized(&TASK).expect("task ID should encode")
                } else {
                    fields
                        .iter()
                        .find(|(field, _)| field == name)
                        .map_or(ciborium::Value::Null, |(_, value)| value.clone())
                };
                (ciborium::Value::Text((*name).to_owned()), value)
            })
            .collect();
        encode_body(&ciborium::Value::Map(map)).expect("legacy body should encode")
    }

    fn value<T: serde::Serialize>(value: &T) -> ciborium::Value {
        ciborium::Value::serialized(value).expect("value should encode")
    }

    /// A second `task.create` of `TASK` by `actor`, as a move done on two
    /// devices or an import writes.
    fn create_by(id: u8, wall_ms: u64, actor: u8) -> Op {
        let mut create = base_ops().remove(1);
        create.id = OpId::from_bytes([id; 16]);
        create.hlc = Hlc::new(wall_ms, 0, create.device);
        create.actor = ActorId::from_bytes([actor; 16]);
        create
    }

    #[test]
    fn a_task_s_creator_is_the_actor_of_its_create() {
        let creator = Some(AccountId::from_bytes([3; 16]));
        let view = fold(&base_ops()).expect("fold should succeed");
        assert_eq!(view.creator(TASK), creator);

        // A later edit by someone else does not change it.
        let mut ops = base_ops();
        let mut set = TaskSet::new(TASK);
        set.title = Some("Changed".to_owned());
        let mut edit = op(12, 3, OpKind::TaskSet, &set);
        edit.actor = ActorId::from_bytes([4; 16]);
        ops.push(edit);
        let view = fold(&ops).expect("fold should succeed");
        assert_eq!(view.creator(TASK), creator);
        assert_eq!(view.creators.len(), 1, "only tasks have creators");
    }

    /// A later create of the task in another project's op is ignored, so
    /// it names no creator either.
    #[test]
    fn a_create_from_another_project_does_not_change_the_creator() {
        let mut ops = base_ops();
        let mut foreign = create_by(12, 9, 5);
        foreign.project = OTHER_PROJECT;
        ops.push(foreign);
        assert_eq!(
            fold(&ops).expect("fold").creator(TASK),
            Some(AccountId::from_bytes([3; 16]))
        );
    }

    /// Ops apply in (HLC, op ID) order, so the earliest create decides,
    /// whatever order the log holds them in.
    #[test]
    fn the_first_create_in_fold_order_decides_the_creator() {
        let mut ops = base_ops();
        ops.push(create_by(12, 1, 5));
        ops.push(create_by(13, 9, 6));
        let earliest = Some(AccountId::from_bytes([5; 16]));
        assert_eq!(fold(&ops).expect("fold").creator(TASK), earliest);
        ops.reverse();
        assert_eq!(fold(&ops).expect("fold").creator(TASK), earliest);

        // At the same HLC, the lower op ID comes first.
        let mut tie = base_ops();
        tie.push(create_by(5, 2, 7));
        assert_eq!(
            fold(&tie).expect("fold").creator(TASK),
            Some(AccountId::from_bytes([7; 16]))
        );
    }

    // TRK-185: before version 3 a clear was written as null, like an unchanged
    // field. An open status still implies the clears that transition() made.
    #[test]
    fn legacy_task_set_reads_null_as_unchanged_except_what_an_open_status_clears() {
        let mut ops = base_ops();
        let legacy = |id, wall_ms, fields: &[(&str, ciborium::Value)]| Op {
            body: legacy_task_set(fields),
            ..op(id, wall_ms, OpKind::TaskSet, &TaskSet::new(TASK))
        };
        ops.push(legacy(
            12,
            3,
            &[
                ("status", value(&TaskStatus::Active)),
                ("started", value(&3_u64)),
                ("due", value(&jiff::civil::date(2026, 12, 30))),
            ],
        ));
        ops.push(legacy(
            13,
            4,
            &[
                ("status", value(&TaskStatus::Done)),
                ("completed", value(&4_u64)),
            ],
        ));
        let done = fold(&ops).expect("fold should succeed");
        assert_eq!(
            done.tasks[&TASK].started,
            Some(3),
            "null leaves a field unchanged"
        );

        ops.push(legacy(14, 5, &[("status", value(&TaskStatus::Pending))]));
        let task = &fold(&ops).expect("fold should succeed").tasks[&TASK];
        assert_eq!(
            (task.status, task.started, task.completed),
            (TaskStatus::Pending, None, None)
        );
        assert_eq!(task.due, Some(jiff::civil::date(2026, 12, 30)));
    }

    #[test]
    fn task_set_version_3_tells_a_clear_from_an_unchanged_field() {
        let mut ops = base_ops();
        let v3 = |id, wall_ms, set: &TaskSet| Op {
            kind_ver: 3,
            ..op(id, wall_ms, OpKind::TaskSet, set)
        };
        ops.push(v3(
            12,
            3,
            &TaskSet {
                due: Some(Some(jiff::civil::date(2026, 12, 30))),
                priority: Some(Some(Priority::High)),
                ..TaskSet::new(TASK)
            },
        ));
        ops.push(v3(
            13,
            4,
            &TaskSet {
                due: Some(None),
                ..TaskSet::new(TASK)
            },
        ));

        assert!(ops.iter().all(Op::has_valid_body));
        let task = &fold(&ops).expect("fold should succeed").tasks[&TASK];
        assert_eq!(task.due, None);
        assert_eq!(task.priority, Some(Priority::High));
    }

    #[test]
    fn project_fields_use_last_writer_wins() {
        let mut ops = base_ops();
        ops.push(op(
            12,
            3,
            OpKind::ProjectSet,
            &ProjectSet {
                name: Some("Personal".to_owned()),
                ranking: Some(RankingMode::Explicit),
                archived: Some(true),
                ..ProjectSet::default()
            },
        ));

        let view = fold(&ops).expect("fold should succeed");
        let project = &view.projects[&PROJECT];
        assert_eq!(project.name, "Personal");
        assert_eq!(project.ranking, RankingMode::Explicit);
        assert!(project.archived);
    }

    #[test]
    fn task_fields_merge_independently_and_keep_superseded_values() {
        let mut ops = base_ops();
        ops.push(op(
            12,
            3,
            OpKind::TaskSet,
            &TaskSet {
                title: Some("Older".to_owned()),
                priority: Some(Some(Priority::High)),
                ..TaskSet::new(TASK)
            },
        ));
        ops.push(op(
            13,
            4,
            OpKind::TaskSet,
            &TaskSet {
                notes: Some(Some("Notes".to_owned())),
                ..TaskSet::new(TASK)
            },
        ));
        ops.push(op(
            14,
            5,
            OpKind::TaskSet,
            &TaskSet {
                title: Some("Newest".to_owned()),
                ..TaskSet::new(TASK)
            },
        ));

        let view = fold(&ops).expect("fold should succeed");
        let task = &view.tasks[&TASK];
        assert_eq!(task.title, "Newest");
        assert_eq!(task.notes.as_deref(), Some("Notes"));
        assert_eq!(task.priority, Some(Priority::High));

        let titles = &view.task_meta[&(TASK, TaskField::Title)];
        assert_eq!(titles.winner.value, FieldValue::Text("Newest".to_owned()));
        assert!(
            titles
                .superseded
                .iter()
                .any(|version| { version.value == FieldValue::Text("Initial".to_owned()) })
        );
        assert!(
            titles
                .superseded
                .iter()
                .any(|version| { version.value == FieldValue::Text("Older".to_owned()) })
        );
    }

    #[test]
    fn labels_are_add_wins() {
        let mut ops = base_ops();
        for (id, wall, change) in [
            (12, 3, LabelChange::Add),
            (13, 3, LabelChange::Remove),
            (14, 4, LabelChange::Remove),
            (15, 5, LabelChange::Add),
        ] {
            ops.push(op(
                id,
                wall,
                OpKind::TaskLabel,
                &TaskLabel {
                    task: TASK,
                    label: "work".to_owned(),
                    change,
                },
            ));
            if wall == 3 {
                let view = fold(&ops).expect("fold should succeed");
                assert!(view.tasks[&TASK].labels.contains("work"));
            }
            if wall == 4 {
                let view = fold(&ops).expect("fold should succeed");
                assert!(!view.tasks[&TASK].labels.contains("work"));
            }
        }

        let view = fold(&ops).expect("fold should succeed");
        assert!(view.tasks[&TASK].labels.contains("work"));
    }

    #[test]
    fn dependency_edges_are_add_wins_and_project_scoped() {
        let mut ops = base_ops();
        ops.push(op(
            12,
            3,
            OpKind::TaskCreate,
            &TaskCreate {
                number: None,
                task: OTHER_TASK,
                title: "Blocker".to_owned(),
                notes: None,
                status: TaskStatus::Pending,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 3,
                started: None,
                completed: None,
                explicit_position: None,
                recurrence: None,
            },
        ));
        for (id, wall, kind, expected) in [
            (13, 4, OpKind::DepAdd, true),
            (14, 4, OpKind::DepRemove, true),
            (15, 5, OpKind::DepRemove, false),
            (16, 6, OpKind::DepAdd, true),
        ] {
            ops.push(op(
                id,
                wall,
                kind,
                &Dependency {
                    task: TASK,
                    blocker: OTHER_TASK,
                },
            ));
            let view = fold(&ops).expect("fold should succeed");
            assert_eq!(
                view.dependencies[&(TASK, OTHER_TASK)].is_present(),
                expected
            );
        }

        let mut other_project = op(
            17,
            7,
            OpKind::ProjectCreate,
            &ProjectCreate {
                key: None,
                name: "Other".to_owned(),
                owner: AccountId::from_bytes([3; 16]),
            },
        );
        other_project.project = OTHER_PROJECT;
        ops.push(other_project);
        let mut other_task = op(
            18,
            8,
            OpKind::TaskCreate,
            &TaskCreate {
                number: None,
                task: CROSS_TASK,
                title: "Other project task".to_owned(),
                notes: None,
                status: TaskStatus::Pending,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 8,
                started: None,
                completed: None,
                explicit_position: None,
                recurrence: None,
            },
        );
        other_task.project = OTHER_PROJECT;
        ops.push(other_task);
        ops.push(op(
            19,
            9,
            OpKind::DepAdd,
            &Dependency {
                task: TASK,
                blocker: CROSS_TASK,
            },
        ));

        let view = fold(&ops).expect("fold should succeed");
        assert!(!view.dependencies.contains_key(&(TASK, CROSS_TASK)));
    }

    #[test]
    fn concurrent_dependency_cycle_drops_highest_hlc_edge() {
        let mut ops = base_ops();
        ops.push(op(
            12,
            3,
            OpKind::TaskCreate,
            &TaskCreate {
                number: None,
                task: OTHER_TASK,
                title: "Blocker".to_owned(),
                notes: None,
                status: TaskStatus::Pending,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 3,
                started: None,
                completed: None,
                explicit_position: None,
                recurrence: None,
            },
        ));
        ops.push(op(
            13,
            4,
            OpKind::DepAdd,
            &Dependency {
                task: TASK,
                blocker: OTHER_TASK,
            },
        ));
        let remote = DeviceId::from_bytes([0x91; 16]);
        let mut highest = op(
            14,
            4,
            OpKind::DepAdd,
            &Dependency {
                task: OTHER_TASK,
                blocker: TASK,
            },
        );
        highest.device = remote;
        highest.hlc = Hlc::new(4, 0, remote);
        let dropped_stamp = Stamp {
            hlc: highest.hlc,
            op: highest.id,
        };
        ops.push(highest);

        let view = fold(&ops).expect("concurrent cycle should fold");
        assert!(view.dependencies[&(TASK, OTHER_TASK)].is_present());
        let dropped = &view.dependencies[&(OTHER_TASK, TASK)];
        assert!(!dropped.is_present());
        assert!(dropped.is_dropped());
        assert_eq!(dropped.dropped, BTreeSet::from([dropped_stamp]));

        let remove = crate::remove_dependency(
            &view,
            TASK,
            OTHER_TASK,
            crate::OpMeta {
                id: OpId::from_bytes([15; 16]),
                device: remote,
                actor: ActorId::from_bytes([3; 16]),
                hlc: Hlc::new(5, 0, remote),
            },
        )
        .expect("observed remove should build");
        ops.push(remove);
        ops.push(op(
            16,
            6,
            OpKind::DepAdd,
            &Dependency {
                task: OTHER_TASK,
                blocker: TASK,
            },
        ));
        let view = fold(&ops).expect("valid re-add should fold");
        let readded = &view.dependencies[&(OTHER_TASK, TASK)];
        assert!(readded.is_present());
        assert!(!readded.is_dropped());
    }

    #[test]
    fn ops_from_another_project_do_not_change_a_task() {
        let mut ops = base_ops();
        let mut other_project = op(
            12,
            3,
            OpKind::ProjectCreate,
            &ProjectCreate {
                key: None,
                name: "Other".to_owned(),
                owner: AccountId::from_bytes([3; 16]),
            },
        );
        other_project.project = OTHER_PROJECT;
        ops.push(other_project);
        let expected = fold(&ops).expect("base fold should succeed");

        let set = op(
            13,
            4,
            OpKind::TaskSet,
            &TaskSet {
                title: Some("Foreign".to_owned()),
                ..TaskSet::new(TASK)
            },
        );
        let label = op(
            14,
            5,
            OpKind::TaskLabel,
            &TaskLabel {
                task: TASK,
                label: "foreign".to_owned(),
                change: LabelChange::Add,
            },
        );
        let mut create = ops[1].clone();
        create.id = OpId::from_bytes([15; 16]);
        create.hlc = Hlc::new(6, 0, create.device);
        for mut foreign in [set, label, create] {
            foreign.project = OTHER_PROJECT;
            let mut ops = ops.clone();
            let kind = foreign.kind.clone();
            ops.push(foreign);
            assert_eq!(
                fold(&ops).expect("foreign op should fold"),
                expected,
                "{kind:?} from another project was applied"
            );
        }
    }

    #[test]
    fn undecodable_bodies_are_skipped_without_losing_other_ops() {
        for kind in [
            OpKind::ProjectCreate,
            OpKind::ProjectSet,
            OpKind::TaskCreate,
            OpKind::TaskSet,
            OpKind::TaskLabel,
            OpKind::DepAdd,
            OpKind::DepRemove,
            OpKind::MemberSet,
            OpKind::MemberInvite,
            OpKind::MemberRemove,
        ] {
            let mut ops = base_ops();
            let mut bad = op(12, 3, kind.clone(), &());
            bad.body = vec![0xff];
            assert!(!bad.has_valid_body(), "{kind:?}");
            ops.push(bad);
            let edit = op(
                13,
                4,
                OpKind::TaskSet,
                &TaskSet {
                    title: Some("Edited".to_owned()),
                    ..TaskSet::new(TASK)
                },
            );
            assert!(edit.has_valid_body());
            ops.push(edit);

            let view = fold(&ops).expect("a bad body must not fail the fold");
            assert_eq!(view.tasks[&TASK].title, "Edited", "{kind:?}");
        }
    }

    #[test]
    fn unknown_kinds_and_versions_are_skipped() {
        let mut ops = base_ops();
        let expected = fold(&ops).expect("base fold should succeed");
        ops.push(Op {
            kind: OpKind::Unknown("future.kind".to_owned()),
            body: vec![0xff],
            ..op(12, 3, OpKind::TaskSet, &TaskSet::new(TASK))
        });
        ops.push(Op {
            kind_ver: 2,
            body: vec![0xff],
            ..op(13, 4, OpKind::TaskSet, &TaskSet::new(TASK))
        });
        ops.push(Op {
            kind_ver: 2,
            ..member_set(14, 5, Some("Future"), None)
        });

        assert_eq!(fold(&ops).expect("fold should succeed"), expected);
    }

    #[test]
    fn out_of_order_register_update_keeps_newer_winner_and_records_superseded() {
        let mut ops = base_ops();
        ops.push(op(
            13,
            10,
            OpKind::TaskSet,
            &TaskSet {
                title: Some("Newer".to_owned()),
                ..TaskSet::new(TASK)
            },
        ));
        ops.push(op(
            12,
            5,
            OpKind::TaskSet,
            &TaskSet {
                title: Some("Older".to_owned()),
                ..TaskSet::new(TASK)
            },
        ));

        let view = fold(&ops).expect("out-of-order fold should succeed");
        assert_eq!(view.tasks[&TASK].title, "Newer");
        let meta = &view.task_meta[&(TASK, TaskField::Title)];
        assert_eq!(meta.winner.value, FieldValue::Text("Newer".to_owned()));
        assert!(
            meta.superseded
                .iter()
                .any(|version| version.value == FieldValue::Text("Older".to_owned()))
        );
    }

    #[test]
    fn project_owner_and_task_due_assignee_created_fields_merge() {
        let new_owner = AccountId::from_bytes([7; 16]);
        let due = crate::parse_due_date("2027-01-15").expect("valid due date");
        let mut ops = base_ops();
        ops.push(op(
            12,
            3,
            OpKind::ProjectSet,
            &ProjectSet {
                owner: Some(new_owner),
                ..ProjectSet::default()
            },
        ));
        ops.push(op(
            13,
            4,
            OpKind::TaskSet,
            &TaskSet {
                due: Some(Some(due)),
                assignee: Some(Some(new_owner)),
                created: Some(99),
                ..TaskSet::new(TASK)
            },
        ));

        let view = fold(&ops).expect("fold should succeed");
        assert_eq!(view.projects[&PROJECT].owner, new_owner);
        let task = &view.tasks[&TASK];
        assert_eq!(task.due, Some(due));
        assert_eq!(task.assignee, Some(new_owner));
        assert_eq!(task.created, 99);
    }

    const DANA: AccountId = AccountId::from_bytes([20; 16]);
    const DANA_ACCOUNT: SyncAccountId = SyncAccountId::from_bytes([21; 32]);

    fn member_set(id: u8, wall_ms: u64, name: Option<&str>, left: Option<bool>) -> Op {
        op(
            id,
            wall_ms,
            OpKind::MemberSet,
            &MemberSet {
                person: DANA,
                name: name.map(str::to_owned),
                left,
            },
        )
    }

    fn member_invite(id: u8, wall_ms: u64, account: SyncAccountId) -> Op {
        op(
            id,
            wall_ms,
            OpKind::MemberInvite,
            &MemberInvite {
                person: DANA,
                account,
            },
        )
    }

    #[test]
    fn member_bodies_round_trip_and_leave_absent_fields_out() {
        let set = MemberSet {
            person: DANA,
            name: Some("Dana".to_owned()),
            left: None,
        };
        let encoded = encode_body(&set).expect("member.set should encode");
        let map: ciborium::Value =
            ciborium::de::from_reader(encoded.as_slice()).expect("body is CBOR");
        let keys: Vec<_> = map
            .as_map()
            .expect("body is a map")
            .iter()
            .filter_map(|(key, _)| key.as_text())
            .collect();
        assert_eq!(keys, ["person", "name"]);
        let decoded: MemberSet =
            ciborium::de::from_reader(encoded.as_slice()).expect("member.set should decode");
        assert_eq!(decoded, set);

        let invite = MemberInvite {
            person: DANA,
            account: DANA_ACCOUNT,
        };
        let encoded = encode_body(&invite).expect("member.invite should encode");
        let map: ciborium::Value =
            ciborium::de::from_reader(encoded.as_slice()).expect("body is CBOR");
        let account = map
            .as_map()
            .expect("body is a map")
            .iter()
            .find(|(key, _)| key.as_text() == Some("account"))
            .map(|(_, value)| value.clone());
        assert_eq!(
            account,
            Some(ciborium::Value::Bytes(vec![21; 32])),
            "the account is a CBOR byte string"
        );
        let decoded: MemberInvite =
            ciborium::de::from_reader(encoded.as_slice()).expect("member.invite should decode");
        assert_eq!(decoded, invite);
    }

    #[test]
    fn member_kinds_are_known_at_version_1_only() {
        for (kind, text) in [
            (OpKind::MemberSet, "member.set"),
            (OpKind::MemberInvite, "member.invite"),
            (OpKind::MemberRemove, "member.remove"),
        ] {
            assert_eq!(kind.as_str(), text);
            assert_eq!(OpKind::from(text.to_owned()), kind);
            assert!(crate::is_supported(&kind, 1));
            assert!(!crate::is_supported(&kind, 2), "{kind:?}");
            assert!(!crate::is_supported(&kind, 3), "{kind:?}");
        }
        assert!(member_set(12, 3, Some("Dana"), None).has_valid_body());
        assert!(member_invite(13, 3, DANA_ACCOUNT).has_valid_body());
        assert!(member_remove(14, 3).has_valid_body());
    }

    fn member_remove(id: u8, wall_ms: u64) -> Op {
        op(
            id,
            wall_ms,
            OpKind::MemberRemove,
            &MemberRemove {
                person: DANA,
                account: DANA_ACCOUNT,
            },
        )
    }

    #[test]
    fn a_removed_person_shows_removed_until_invited_again() {
        let mut ops = base_ops();
        ops.push(member_invite(12, 3, DANA_ACCOUNT));
        ops.push(member_set(13, 4, Some("Dana"), None));
        ops.push(member_remove(14, 5));
        let view = fold(&ops).expect("fold should succeed");
        let person = &view.people[&(PROJECT, DANA)];
        assert!(person.removed);
        assert!(!person.left, "a different state from having left");
        assert_eq!(person.name.as_deref(), Some("Dana"), "the name stays");

        // An invitation clocked before the removal does not undo it.
        let mut early = ops.clone();
        early.push(member_invite(15, 4, DANA_ACCOUNT));
        assert!(fold(&early).expect("fold").people[&(PROJECT, DANA)].removed);

        ops.push(member_invite(16, 6, DANA_ACCOUNT));
        let view = fold(&ops).expect("fold should succeed");
        assert!(!view.people[&(PROJECT, DANA)].removed, "added again");
        assert_eq!(
            view.people[&(PROJECT, DANA)]
                .invited
                .map(|invite| invite.stamp),
            Some(stamp_of(&ops[2])),
            "the first invitation is still the one recorded"
        );
    }

    #[test]
    fn people_record_invitation_acceptance_name_and_left() {
        let mut ops = base_ops();
        ops.push(member_invite(12, 3, DANA_ACCOUNT));
        let invited = fold(&ops).expect("fold should succeed");
        let person = &invited.people[&(PROJECT, DANA)];
        assert_eq!(person.name, None);
        assert!(!person.left);
        assert_eq!(person.accepted, None);
        assert_eq!(
            person.invited,
            Some(Invitation {
                account: DANA_ACCOUNT,
                stamp: stamp_of(&ops[2]),
            })
        );

        ops.push(member_set(13, 4, Some("Dana"), None));
        ops.push(member_invite(14, 5, SyncAccountId::from_bytes([22; 32])));
        ops.push(member_set(15, 6, None, Some(true)));
        let view = fold(&ops).expect("fold should succeed");
        let person = &view.people[&(PROJECT, DANA)];
        assert_eq!(person.name.as_deref(), Some("Dana"), "absent name is kept");
        assert!(person.left);
        assert_eq!(person.accepted, Some(stamp_of(&ops[3])));
        assert_eq!(
            person.invited.as_ref().map(|invite| invite.account),
            Some(DANA_ACCOUNT),
            "a later invitation does not replace the first"
        );

        ops.push(member_set(16, 7, None, Some(false)));
        let view = fold(&ops).expect("fold should succeed");
        assert!(!view.people[&(PROJECT, DANA)].left);
    }

    fn stamp_of(op: &Op) -> Stamp {
        Stamp {
            hlc: op.hlc,
            op: op.id,
        }
    }

    #[test]
    fn concurrent_names_resolve_by_clock_and_keep_the_loser_as_superseded() {
        let mut ops = base_ops();
        let remote = DeviceId::from_bytes([0x91; 16]);
        let mut later = member_set(12, 5, Some("Dana B"), None);
        later.device = remote;
        later.hlc = Hlc::new(5, 0, remote);
        ops.push(later);
        ops.push(member_set(13, 5, Some("Dana A"), None));

        let view = fold(&ops).expect("fold should succeed");
        assert_eq!(
            view.people[&(PROJECT, DANA)].name.as_deref(),
            Some("Dana B"),
            "the higher device wins a tie on wall time"
        );
        let meta = &view.person_meta[&(PROJECT, DANA, PersonField::Name)];
        assert_eq!(meta.winner.value, FieldValue::Text("Dana B".to_owned()));
        assert_eq!(
            meta.superseded
                .iter()
                .map(|version| &version.value)
                .collect::<Vec<_>>(),
            [&FieldValue::Text("Dana A".to_owned())]
        );
        assert_eq!(
            view.people[&(PROJECT, DANA)].accepted,
            Some(stamp_of(&ops[3])),
            "acceptance is the earliest member.set"
        );

        ops.reverse();
        assert_eq!(fold(&ops).expect("fold should succeed"), view);
    }

    #[test]
    fn people_are_per_project_and_need_the_project() {
        let mut ops = base_ops();
        let mut foreign = member_set(12, 3, Some("Elsewhere"), None);
        foreign.project = OTHER_PROJECT;
        ops.push(foreign);
        let mut early = member_invite(13, 0, DANA_ACCOUNT);
        early.hlc = Hlc::new(0, 0, early.device);
        ops.push(early);
        let view = fold(&ops).expect("fold should succeed");
        assert!(
            view.people.is_empty(),
            "no project, or not yet created: {:?}",
            view.people
        );
    }

    #[test]
    fn member_ops_link_to_their_project() {
        let set = member_set(12, 3, Some("Dana"), None);
        assert_eq!(
            super::affected_entities(&set),
            BTreeSet::from([super::Entity::Project(PROJECT)])
        );
        let mut view = fold(&base_ops()).expect("fold should succeed");
        super::apply(&mut view, &member_set(13, 5, Some("New"), None)).expect("apply");
        assert!(
            super::would_lose(&view, &member_set(12, 3, Some("Old"), None))
                .expect("would_lose should succeed")
        );
    }
}
