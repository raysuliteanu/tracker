//! Commands that build ops: each checks the current view and returns the op
//! or ops to append, or a typed rejection. Nothing here writes; the caller
//! appends the ops in one transaction.

use std::collections::BTreeSet;

use jiff::civil::Date;
use serde::Serialize;

use crate::naming::{claim_key, derive_key, next_number};
use crate::payload::ObservedRemove;
use crate::{
    AccountId, ActorId, DeviceId, Error, Hlc, LabelChange, MemberInvite, MemberRemove, MemberSet,
    Op, OpId, OpKind, Priority, ProjectCreate, ProjectId, ProjectSet, RankingMode,
    RecurrenceChange, RecurrenceRule, SyncAccountId, TaskCreate, TaskId, TaskLabel, TaskSet,
    TaskState, TaskStatus, View, encode_body, fold_name, next_due_date, normalize_display_name,
    normalize_label, normalize_project_name, normalize_text, normalize_title, occurrence_id,
    transition, validate_label_count, validate_notes,
};

#[derive(Debug, Clone, Copy)]
pub struct OpMeta {
    pub id: OpId,
    pub device: DeviceId,
    pub actor: ActorId,
    pub hlc: Hlc,
}

#[derive(Debug, Clone)]
pub struct AddTask {
    pub project: ProjectId,
    pub task: TaskId,
    pub title: String,
    pub notes: Option<String>,
    pub due: Option<Date>,
    pub priority: Option<Priority>,
    pub labels: BTreeSet<String>,
    pub assignee: Option<AccountId>,
    pub created: u64,
    pub recurrence: Option<RecurrenceRule>,
}

#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub title: Option<String>,
    pub notes: Option<Option<String>>,
    pub due: Option<Option<Date>>,
    pub priority: Option<Option<Priority>>,
    pub assignee: Option<Option<AccountId>>,
    pub explicit_position: Option<Option<String>>,
    pub recurrence: Option<Option<RecurrenceRule>>,
}

pub fn add_project(
    view: &View,
    project: ProjectId,
    name: String,
    owner: AccountId,
    meta: OpMeta,
) -> Result<Op, Error> {
    add_project_with_key(view, project, name, None, owner, meta)
}

/// Adds a project. Without a key, derives a free one from the name.
pub fn add_project_with_key(
    view: &View,
    project: ProjectId,
    name: String,
    key: Option<&str>,
    owner: AccountId,
    meta: OpMeta,
) -> Result<Op, Error> {
    if view.projects.contains_key(&project) {
        return Err(Error::ProjectAlreadyExists(project));
    }
    let name = free_project_name(view, project, &name)?;
    let key = match key {
        Some(key) => claim_key(view, project, key)?,
        None => derive_key(view, project, &name),
    };
    named_operation(
        meta,
        project,
        OpKind::ProjectCreate,
        &ProjectCreate {
            name,
            owner,
            key: Some(key),
        },
    )
}

pub fn rename_project(
    view: &View,
    project: ProjectId,
    name: String,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    let name = free_project_name(view, project, &name)?;
    operation(
        meta,
        project,
        OpKind::ProjectSet,
        &ProjectSet {
            name: Some(name),
            ..ProjectSet::default()
        },
    )
}

/// Normalizes and checks a name for `project`, which no other project in the
/// store, archived or shared with me, may have (ADR 0018). The fold still
/// applies a name another project has, as when a shared project arrives.
fn free_project_name(view: &View, project: ProjectId, name: &str) -> Result<String, Error> {
    let name = normalize_project_name(name)?;
    let fold = fold_name(&name);
    if let Some(other) = view
        .projects
        .values()
        .find(|other| other.id != project && fold_name(&other.name) == fold)
    {
        return Err(Error::ProjectNameTaken {
            name,
            project: other.id,
            key: other.key.clone(),
        });
    }
    Ok(name)
}

/// Gives a project to another person ID, as when a device adopts an account.
pub(crate) fn set_project_owner(
    view: &View,
    project: ProjectId,
    owner: AccountId,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    operation(
        meta,
        project,
        OpKind::ProjectSet,
        &ProjectSet {
            owner: Some(owner),
            ..ProjectSet::default()
        },
    )
}

pub fn archive_project(view: &View, project: ProjectId, meta: OpMeta) -> Result<Op, Error> {
    get_project(view, project)?;
    operation(
        meta,
        project,
        OpKind::ProjectSet,
        &ProjectSet {
            archived: Some(true),
            ..ProjectSet::default()
        },
    )
}

pub fn set_ranking_mode(
    view: &View,
    project: ProjectId,
    ranking: RankingMode,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    operation(
        meta,
        project,
        OpKind::ProjectSet,
        &ProjectSet {
            ranking: Some(ranking),
            ..ProjectSet::default()
        },
    )
}

pub fn add_task(view: &View, command: AddTask, meta: OpMeta) -> Result<Op, Error> {
    let project = get_project(view, command.project)?;
    if project.archived {
        return Err(Error::ProjectArchived(command.project));
    }
    if view.tasks.contains_key(&command.task) {
        return Err(Error::TaskAlreadyExists(command.task));
    }
    let title = normalize_title(&command.title)?;
    if let Some(notes) = &command.notes {
        validate_notes(notes)?;
    }
    let labels = command
        .labels
        .iter()
        .map(|label| normalize_label(label))
        .collect::<Result<BTreeSet<_>, _>>()?;
    validate_label_count(labels.len())?;

    named_operation(
        meta,
        command.project,
        OpKind::TaskCreate,
        &TaskCreate {
            number: Some(next_number(view, command.project)),
            task: command.task,
            title,
            notes: command.notes,
            status: TaskStatus::Pending,
            due: command.due,
            priority: command.priority,
            labels,
            assignee: command.assignee,
            created: command.created,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: command.recurrence,
        },
    )
}

pub fn set_task_fields(
    view: &View,
    task: TaskId,
    patch: TaskPatch,
    meta: OpMeta,
) -> Result<Op, Error> {
    let current = get_task(view, task)?;
    let title = patch.title.as_deref().map(normalize_title).transpose()?;
    if let Some(Some(notes)) = &patch.notes {
        validate_notes(notes)?;
    }
    let set = TaskSet {
        task: current.id,
        title,
        notes: patch.notes,
        status: None,
        due: patch.due,
        priority: patch.priority,
        assignee: patch.assignee,
        created: None,
        started: None,
        completed: None,
        explicit_position: patch.explicit_position,
        recurrence: patch.recurrence.map(|rule| match rule {
            Some(rule) => RecurrenceChange::Set(rule),
            None => RecurrenceChange::Clear,
        }),
        occurrence_created: None,
        number: None,
    };
    task_set_operation(meta, current.project, &set)
}

pub fn change_status(
    view: &View,
    task: TaskId,
    target: TaskStatus,
    now_ms: u64,
    meta: OpMeta,
) -> Result<Vec<Op>, Error> {
    change_status_inner(view, task, target, now_ms, None, meta)
}

fn change_status_inner(
    view: &View,
    task: TaskId,
    target: TaskStatus,
    now_ms: u64,
    occurrence_created: Option<TaskId>,
    meta: OpMeta,
) -> Result<Vec<Op>, Error> {
    let current = get_task(view, task)?;
    let next = transition(
        TaskState {
            status: current.status,
            started: current.started,
            completed: current.completed,
        },
        target,
        now_ms,
    )?;
    if next.status == current.status && target == TaskStatus::Active {
        return Ok(Vec::new());
    }

    // Each status change writes all three fields, so under concurrent changes
    // the times come from the op whose status wins (ADR 0013).
    let mut set = TaskSet::new(current.id);
    set.status = Some(next.status);
    set.started = Some(next.started);
    set.completed = Some(next.completed);
    set.occurrence_created = occurrence_created;
    Ok(vec![task_set_operation(meta, current.project, &set)?])
}

pub fn complete_task(
    view: &View,
    task: TaskId,
    now_ms: u64,
    completion_date: Date,
    meta: OpMeta,
    occurrence_meta: OpMeta,
) -> Result<Vec<Op>, Error> {
    let current = get_task(view, task)?;
    let Some(rule) = current.recurrence.clone() else {
        return change_status(view, task, TaskStatus::Done, now_ms, meta);
    };
    if current
        .occurrence_created
        .is_some_and(|child| view.tasks.contains_key(&child))
    {
        // Completing again must not give an existing branch a newer merge stamp.
        return change_status(view, task, TaskStatus::Done, now_ms, meta);
    }
    // Completing early must not schedule the same date again.
    let from = current
        .due
        .map_or(completion_date, |due| due.max(completion_date));
    let due = next_due_date(&rule, from)?;
    let occurrence = current
        .occurrence_created
        .unwrap_or_else(|| occurrence_id(task, due));
    let mut ops =
        change_status_inner(view, task, TaskStatus::Done, now_ms, Some(occurrence), meta)?;
    if view.tasks.contains_key(&occurrence) {
        return Ok(ops);
    }
    ops.push(named_operation(
        occurrence_meta,
        current.project,
        OpKind::TaskCreate,
        &TaskCreate {
            number: Some(next_number(view, current.project)),
            task: occurrence,
            title: current.title.clone(),
            notes: current.notes.clone(),
            status: TaskStatus::Pending,
            due: Some(due),
            priority: current.priority,
            labels: current.labels.clone(),
            assignee: None,
            created: now_ms,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: Some(rule),
        },
    )?);
    Ok(ops)
}

pub fn set_label(
    view: &View,
    task: TaskId,
    label: String,
    change: LabelChange,
    meta: OpMeta,
) -> Result<Op, Error> {
    let current = get_task(view, task)?;
    // Removing is always allowed, so labels stored before the limits, or
    // added on another device, can be taken off by the value they have.
    let label = if current.labels.contains(&label) {
        label
    } else if change == LabelChange::Add {
        let label = normalize_label(&label)?;
        if !current.labels.contains(&label) {
            validate_label_count(current.labels.len() + 1)?;
        }
        label
    } else {
        normalize_text(&label)
    };
    let target = TaskLabel {
        task: current.id,
        label,
        change,
    };
    if change == LabelChange::Add {
        return operation(meta, current.project, OpKind::TaskLabel, &target);
    }
    let observed_adds = view
        .labels
        .get(&(task, target.label.clone()))
        .into_iter()
        .flat_map(|register| register.observed_adds())
        .collect();
    let mut op = operation(
        meta,
        current.project,
        OpKind::TaskLabel,
        &ObservedRemove {
            target,
            observed_adds,
        },
    )?;
    op.kind_ver = 2;
    Ok(op)
}

/// Sets the actor's display name in a project. A device writes only its own
/// person's name, since the actor is the person ID (ADR 0005).
pub fn set_member_name(
    view: &View,
    project: ProjectId,
    name: String,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    let name = normalize_display_name(&name)?;
    operation(
        meta,
        project,
        OpKind::MemberSet,
        &MemberSet {
            person: actor_person(meta),
            name: Some(name),
            left: None,
        },
    )
}

/// Marks that the actor left a project, or clears that when they rejoin. It
/// informs the other members and grants or removes no access.
pub fn set_member_left(
    view: &View,
    project: ProjectId,
    left: bool,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    operation(
        meta,
        project,
        OpKind::MemberSet,
        &MemberSet {
            person: actor_person(meta),
            name: None,
            left: Some(left),
        },
    )
}

/// Records that a person was invited as a sync account, for the activity
/// log. The roster, not this op, gives them access.
pub fn invite_member(
    view: &View,
    project: ProjectId,
    person: AccountId,
    account: SyncAccountId,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    operation(
        meta,
        project,
        OpKind::MemberInvite,
        &MemberInvite { person, account },
    )
}

/// Records that the owner removed a person from the project, for the
/// activity log. The roster, not this op, removes their access.
pub fn remove_member(
    view: &View,
    project: ProjectId,
    person: AccountId,
    account: SyncAccountId,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    operation(
        meta,
        project,
        OpKind::MemberRemove,
        &MemberRemove { person, account },
    )
}

fn actor_person(meta: OpMeta) -> AccountId {
    AccountId::from(meta.actor.into_uuid())
}

pub(crate) fn get_project(view: &View, project: ProjectId) -> Result<&crate::Project, Error> {
    view.projects
        .get(&project)
        .ok_or(Error::ProjectNotFound(project))
}

pub(crate) fn get_task(view: &View, task: TaskId) -> Result<&crate::Task, Error> {
    view.tasks.get(&task).ok_or(Error::TaskNotFound(task))
}

/// Builds a `task.set` that can clear a field, which needs version 3 (ADR 0013).
fn task_set_operation(meta: OpMeta, project: ProjectId, set: &TaskSet) -> Result<Op, Error> {
    let mut op = operation(meta, project, OpKind::TaskSet, set)?;
    op.kind_ver = 3;
    Ok(op)
}

/// Builds an op that carries a project key or task number, which needs version 2.
pub(crate) fn named_operation<T: Serialize>(
    meta: OpMeta,
    project: ProjectId,
    kind: OpKind,
    body: &T,
) -> Result<Op, Error> {
    let mut op = operation(meta, project, kind, body)?;
    op.kind_ver = 2;
    Ok(op)
}

pub(crate) fn operation<T: Serialize>(
    meta: OpMeta,
    project: ProjectId,
    kind: OpKind,
    body: &T,
) -> Result<Op, Error> {
    Ok(Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project,
        kind,
        kind_ver: 1,
        body: encode_body(body)?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use jiff::civil::date;
    use serde::de::DeserializeOwned;

    use crate::{
        AccountId, ActorId, DeviceId, Error, Hlc, LabelChange, MemberInvite, MemberSet, OpId,
        OpKind, Priority, Project, ProjectCreate, ProjectId, ProjectSet, RankingMode,
        RecurrenceRule, SyncAccountId, Task, TaskCreate, TaskId, TaskLabel, TaskSet, TaskStatus,
        View, fold, occurrence_id,
    };

    use super::{
        AddTask, OpMeta, TaskPatch, add_project, add_task, archive_project, change_status,
        complete_task, invite_member, rename_project, set_label, set_member_left, set_member_name,
        set_ranking_mode, set_task_fields,
    };

    const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
    const TASK: TaskId = TaskId::from_bytes([2; 16]);

    fn meta() -> OpMeta {
        let device = DeviceId::from_bytes([4; 16]);
        OpMeta {
            id: OpId::from_bytes([5; 16]),
            device,
            actor: ActorId::from_bytes([3; 16]),
            hlc: Hlc::new(100, 0, device),
        }
    }

    fn view() -> View {
        let owner = AccountId::from_bytes([3; 16]);
        View {
            projects: BTreeMap::from([(
                PROJECT,
                Project {
                    key: None,
                    id: PROJECT,
                    name: "Inbox".to_owned(),
                    owner,
                    ranking: RankingMode::Computed,
                    archived: false,
                },
            )]),
            tasks: BTreeMap::from([(
                TASK,
                Task {
                    number: None,
                    id: TASK,
                    project: PROJECT,
                    title: "Initial".to_owned(),
                    notes: Some("Keep".to_owned()),
                    status: TaskStatus::Pending,
                    due: None,
                    priority: None,
                    labels: BTreeSet::new(),
                    assignee: None,
                    created: 1,
                    started: None,
                    completed: None,
                    explicit_position: None,
                    recurrence: None,
                    occurrence_created: None,
                },
            )]),
            ..View::default()
        }
    }

    fn body<T: DeserializeOwned>(op: &crate::Op) -> T {
        ciborium::de::from_reader(op.body.as_slice()).expect("command body should decode")
    }

    fn op_meta(id: u8, device: u8, wall_ms: u64) -> OpMeta {
        let device = DeviceId::from_bytes([device; 16]);
        OpMeta {
            id: OpId::from_bytes([id; 16]),
            device,
            actor: ActorId::from_bytes([3; 16]),
            hlc: Hlc::new(wall_ms, 0, device),
        }
    }

    fn recurring_ops() -> Vec<crate::Op> {
        let project = add_project(
            &View::default(),
            PROJECT,
            "Inbox".to_owned(),
            AccountId::from_bytes([3; 16]),
            op_meta(5, 4, 100),
        )
        .expect("project should be valid");
        let view = fold(std::slice::from_ref(&project)).expect("project should fold");
        let task = add_task(
            &view,
            AddTask {
                project: PROJECT,
                task: TASK,
                title: "Initial".to_owned(),
                notes: Some("Keep".to_owned()),
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 100,
                recurrence: Some(RecurrenceRule::Daily),
            },
            op_meta(6, 4, 100),
        )
        .expect("recurring task should be valid");
        vec![project, task]
    }

    fn apply(ops: &mut Vec<crate::Op>, change: impl FnOnce(&View) -> Vec<crate::Op>) {
        let view = fold(ops).expect("ops should fold");
        ops.extend(change(&view));
    }

    // TRK-185: a clear used to encode like an unchanged field and was lost.
    #[test]
    fn reopening_clears_start_and_completion() {
        let mut ops = recurring_ops();
        for (id, wall_ms, target) in [
            (7, 200, TaskStatus::Active),
            (8, 300, TaskStatus::Done),
            (9, 400, TaskStatus::Pending),
        ] {
            apply(&mut ops, |view| {
                change_status(view, TASK, target, wall_ms, op_meta(id, 4, wall_ms))
                    .expect("transition should be valid")
            });
        }

        let task = &fold(&ops).expect("ops should fold").tasks[&TASK];
        assert_eq!(
            (task.status, task.started, task.completed),
            (TaskStatus::Pending, None, None)
        );
    }

    #[test]
    fn concurrent_status_changes_keep_start_and_completion_with_the_winning_status() {
        let mut ops = recurring_ops();
        let pending = fold(&ops).expect("ops should fold");
        // One device completes the task; another, not having seen that, starts it later.
        ops.extend(
            change_status(&pending, TASK, TaskStatus::Done, 200, op_meta(7, 4, 200))
                .expect("completion should be valid"),
        );
        ops.extend(
            change_status(&pending, TASK, TaskStatus::Active, 300, op_meta(8, 5, 300))
                .expect("start should be valid"),
        );

        let task = &fold(&ops).expect("ops should fold").tasks[&TASK];
        assert_eq!(
            (task.status, task.started, task.completed),
            (TaskStatus::Active, Some(300), None)
        );
    }

    #[test]
    fn editing_clears_a_field() {
        let mut ops = recurring_ops();
        apply(&mut ops, |view| {
            vec![
                set_task_fields(
                    view,
                    TASK,
                    TaskPatch {
                        due: Some(Some(date(2026, 12, 30))),
                        priority: Some(Some(Priority::High)),
                        ..TaskPatch::default()
                    },
                    op_meta(7, 4, 200),
                )
                .expect("edit should be valid"),
            ]
        });
        apply(&mut ops, |view| {
            vec![
                set_task_fields(
                    view,
                    TASK,
                    TaskPatch {
                        due: Some(None),
                        ..TaskPatch::default()
                    },
                    op_meta(8, 4, 300),
                )
                .expect("edit should be valid"),
            ]
        });

        let task = &fold(&ops).expect("ops should fold").tasks[&TASK];
        assert_eq!(task.due, None);
        assert_eq!(
            task.priority,
            Some(Priority::High),
            "an unset field is unchanged"
        );
    }

    #[test]
    fn add_task_builds_a_pending_create() {
        let op = add_task(
            &view(),
            AddTask {
                project: PROJECT,
                task: TaskId::from_bytes([6; 16]),
                title: "New task".to_owned(),
                notes: None,
                due: Some(date(2026, 12, 15)),
                priority: Some(Priority::High),
                labels: BTreeSet::from(["work".to_owned()]),
                assignee: None,
                created: 100,
                recurrence: None,
            },
            meta(),
        )
        .expect("task should be valid");

        assert_eq!(op.kind, OpKind::TaskCreate);
        let create: TaskCreate = body(&op);
        assert_eq!(create.title, "New task");
        assert_eq!(create.status, TaskStatus::Pending);
        assert_eq!(create.priority, Some(Priority::High));
        assert!(create.labels.contains("work"));
    }

    #[test]
    fn add_task_rejects_an_archived_project() {
        let mut view = view();
        view.projects
            .get_mut(&PROJECT)
            .expect("project exists")
            .archived = true;
        let result = add_task(
            &view,
            AddTask {
                project: PROJECT,
                task: TaskId::from_bytes([6; 16]),
                title: "New task".to_owned(),
                notes: None,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 100,
                recurrence: None,
            },
            meta(),
        );
        assert!(matches!(result, Err(Error::ProjectArchived(PROJECT))));
    }

    #[test]
    fn set_fields_only_includes_named_fields() {
        let op = set_task_fields(
            &view(),
            TASK,
            TaskPatch {
                title: Some("Changed".to_owned()),
                priority: Some(Some(Priority::Low)),
                ..TaskPatch::default()
            },
            meta(),
        )
        .expect("patch should be valid");
        let set: TaskSet = body(&op);
        assert_eq!(set.title.as_deref(), Some("Changed"));
        assert_eq!(set.priority, Some(Some(Priority::Low)));
        assert_eq!(set.notes, None);
        assert_eq!(set.status, None);
    }

    #[test]
    fn set_fields_validates_the_title() {
        let result = set_task_fields(
            &view(),
            TASK,
            TaskPatch {
                title: Some(String::new()),
                ..TaskPatch::default()
            },
            meta(),
        );
        assert!(matches!(
            result,
            Err(Error::InvalidField { field: "title", .. })
        ));
    }

    #[test]
    fn change_status_builds_status_and_timestamp_fields() {
        let ops = change_status(&view(), TASK, TaskStatus::Active, 100, meta())
            .expect("pending task can start");
        assert_eq!(ops.len(), 1);
        let set: TaskSet = body(&ops[0]);
        assert_eq!(set.status, Some(TaskStatus::Active));
        assert_eq!(set.started, Some(Some(100)));
        assert_eq!(set.completed, Some(None));
        assert_eq!(ops[0].kind_ver, 3);
    }

    #[test]
    fn change_status_rejection_names_the_current_status() {
        let mut view = view();
        view.tasks.get_mut(&TASK).expect("task exists").status = TaskStatus::Done;
        let error = change_status(&view, TASK, TaskStatus::Active, 100, meta())
            .expect_err("done task cannot start");
        assert_eq!(
            error.to_string(),
            "cannot change task status from done to active"
        );
    }

    #[test]
    fn completing_recurring_task_creates_exactly_one_successor() {
        let mut view = view();
        let current = view.tasks.get_mut(&TASK).expect("task exists");
        current.recurrence = Some(RecurrenceRule::Daily);
        current.priority = Some(Priority::High);
        current.labels = BTreeSet::from(["work".to_owned()]);
        current.assignee = Some(AccountId::from_bytes([9; 16]));
        current.explicit_position = Some("a0".to_owned());
        let occurrence = occurrence_id(TASK, date(2026, 12, 14));
        let mut occurrence_meta = meta();
        occurrence_meta.id = OpId::from_bytes([7; 16]);
        occurrence_meta.hlc = Hlc::new(101, 0, occurrence_meta.device);

        let ops = complete_task(
            &view,
            TASK,
            100,
            date(2026, 12, 13),
            meta(),
            occurrence_meta,
        )
        .expect("recurring task should complete");

        assert_eq!(ops.len(), 2);
        assert_eq!(
            ops.iter()
                .filter(|op| op.kind == OpKind::TaskCreate)
                .count(),
            1
        );
        let parent: TaskSet = body(&ops[0]);
        assert_eq!(parent.status, Some(TaskStatus::Done));
        assert_eq!(parent.occurrence_created, Some(occurrence));
        let child: TaskCreate = body(&ops[1]);
        assert_eq!(child.task, occurrence);
        assert_eq!(child.title, "Initial");
        assert_eq!(child.notes.as_deref(), Some("Keep"));
        assert_eq!(child.status, TaskStatus::Pending);
        assert_eq!(child.due, Some(date(2026, 12, 14)));
        assert_eq!(child.priority, Some(Priority::High));
        assert_eq!(child.labels, BTreeSet::from(["work".to_owned()]));
        assert_eq!(child.recurrence, Some(RecurrenceRule::Daily));
        assert_eq!(child.assignee, None);
        assert_eq!(child.explicit_position, None);
        assert_eq!(child.created, 100);
        assert_eq!(child.started, None);
        assert_eq!(child.completed, None);
    }

    #[test]
    fn next_occurrence_is_after_both_the_due_date_and_the_completion_date() {
        let friday = RecurrenceRule::Weekly {
            weekdays: BTreeSet::from([crate::Weekday::Friday]),
        };
        let every_ten = RecurrenceRule::EveryNDays { days: 10 };
        for (rule, due, completed, expected) in [
            // Early: Friday's task done on Tuesday moves to the following Friday.
            (
                &friday,
                date(2026, 12, 18),
                date(2026, 12, 15),
                date(2026, 12, 25),
            ),
            (
                &every_ten,
                date(2026, 12, 18),
                date(2026, 12, 15),
                date(2026, 12, 28),
            ),
            // Late: missed occurrences are not created.
            (
                &friday,
                date(2026, 12, 4),
                date(2026, 12, 15),
                date(2026, 12, 18),
            ),
            (
                &every_ten,
                date(2026, 12, 4),
                date(2026, 12, 15),
                date(2026, 12, 25),
            ),
        ] {
            let mut view = view();
            let task = view.tasks.get_mut(&TASK).expect("task exists");
            task.recurrence = Some(rule.clone());
            task.due = Some(due);

            let ops = complete_task(&view, TASK, 100, completed, meta(), meta())
                .expect("recurring task should complete");

            let child: TaskCreate = body(&ops[1]);
            assert_eq!(
                child.due,
                Some(expected),
                "{rule:?} due {due} done {completed}"
            );
        }
    }

    #[test]
    fn completing_non_recurring_task_does_not_create_a_successor() {
        let mut occurrence_meta = meta();
        occurrence_meta.id = OpId::from_bytes([7; 16]);
        let ops = complete_task(
            &view(),
            TASK,
            100,
            date(2026, 12, 13),
            meta(),
            occurrence_meta,
        )
        .expect("ordinary task should complete");

        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, OpKind::TaskSet);
    }

    #[test]
    fn concurrent_completions_create_one_deterministic_occurrence() {
        let mut ops = recurring_ops();
        let view = fold(&ops).expect("recurring task should fold");
        let first = complete_task(
            &view,
            TASK,
            100,
            date(2026, 12, 13),
            op_meta(10, 10, 101),
            op_meta(11, 10, 102),
        )
        .expect("first device should complete");
        let second = complete_task(
            &view,
            TASK,
            100,
            date(2026, 12, 13),
            op_meta(12, 11, 101),
            op_meta(13, 11, 102),
        )
        .expect("second device should complete");
        let occurrence = occurrence_id(TASK, date(2026, 12, 14));
        assert_eq!(body::<TaskCreate>(&first[1]).task, occurrence);
        assert_eq!(body::<TaskCreate>(&second[1]).task, occurrence);

        ops.extend(first);
        ops.extend(second);
        let merged = fold(&ops).expect("concurrent completions should fold");

        assert_eq!(merged.tasks.len(), 2);
        assert_eq!(merged.tasks[&occurrence].status, TaskStatus::Pending);
        assert_eq!(merged.tasks[&occurrence].due, Some(date(2026, 12, 14)));
    }

    fn different_date_completions() -> Vec<crate::Op> {
        let mut ops = recurring_ops();
        let view = fold(&ops).expect("recurring task should fold");
        let earlier_date = date(2026, 12, 13);
        let later_date = date(2026, 12, 14);
        let earlier_child = occurrence_id(TASK, date(2026, 12, 14));

        let mut earlier = ops.clone();
        earlier.extend(
            complete_task(
                &view,
                TASK,
                101,
                earlier_date,
                op_meta(10, 10, 101),
                op_meta(11, 10, 102),
            )
            .expect("first device should complete"),
        );
        let edited = set_task_fields(
            &fold(&earlier).expect("local completion should fold"),
            earlier_child,
            TaskPatch {
                notes: Some(Some("Notes from the first device".to_owned())),
                ..TaskPatch::default()
            },
            op_meta(12, 10, 105),
        )
        .expect("first device should be able to edit its child");
        ops.extend(earlier.into_iter().skip(ops.len()));
        ops.push(edited);
        ops.extend(
            complete_task(
                &view,
                TASK,
                103,
                later_date,
                op_meta(13, 11, 103),
                op_meta(14, 11, 104),
            )
            .expect("second device should complete"),
        );

        ops
    }

    #[test]
    fn concurrent_completions_on_different_dates_leave_one_open_successor() {
        let earlier_child = occurrence_id(TASK, date(2026, 12, 14));
        let later_child = occurrence_id(TASK, date(2026, 12, 15));
        let merged =
            fold(&different_date_completions()).expect("concurrent completions should fold");
        assert_eq!(merged.tasks[&TASK].occurrence_created, Some(later_child));
        assert_eq!(merged.tasks[&later_child].status, TaskStatus::Pending);
        assert_eq!(merged.tasks[&earlier_child].status, TaskStatus::Cancelled);
        assert_eq!(
            merged.tasks[&earlier_child].notes.as_deref(),
            Some("Notes from the first device"),
        );
        assert!(
            merged
                .task_meta
                .contains_key(&(earlier_child, crate::TaskField::Notes))
        );
    }

    #[test]
    fn missing_winning_child_does_not_cancel_the_only_available_successor() {
        let mut ops = different_date_completions();
        ops.retain(|op| op.id != op_meta(14, 11, 104).id);
        let partial = fold(&ops).expect("partial log should fold");
        let earlier_child = occurrence_id(TASK, date(2026, 12, 14));
        assert_eq!(partial.tasks[&earlier_child].status, TaskStatus::Pending);
    }

    proptest::proptest! {
        #[test]
        fn different_date_completions_converge_when_shuffled_and_duplicated(seed in proptest::prelude::any::<u64>()) {
            use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom as _};

            let mut ops = different_date_completions();
            let expected = fold(&ops).expect("concurrent completions should fold");
            ops.extend_from_within(..);
            ops.shuffle(&mut StdRng::seed_from_u64(seed));
            proptest::prop_assert_eq!(fold(&ops).expect("reordered ops should fold"), expected);
        }
    }

    /// One device completes a daily task and its successor; another, offline,
    /// completes the original a day later. `ahead_wall` orders the two devices.
    fn forked_daily_chain(ahead_wall: u64, behind_wall: u64) -> Vec<crate::Op> {
        let base = recurring_ops();
        let complete = |ops: &[crate::Op], task, first_id, device, wall_ms, day| {
            complete_task(
                &fold(ops).expect("ops should fold"),
                task,
                wall_ms,
                day,
                op_meta(first_id, device, wall_ms),
                op_meta(first_id + 1, device, wall_ms + 1),
            )
            .expect("recurring task should complete")
        };
        let mut ops = base.clone();
        let tuesday = occurrence_id(TASK, date(2026, 12, 15));
        ops.extend(complete(&ops, TASK, 10, 10, ahead_wall, date(2026, 12, 14)));
        ops.extend(complete(
            &ops,
            tuesday,
            20,
            10,
            ahead_wall + 10,
            date(2026, 12, 15),
        ));
        ops.extend(complete(
            &base,
            TASK,
            30,
            11,
            behind_wall,
            date(2026, 12, 16),
        ));
        ops
    }

    #[test]
    fn forked_recurring_chain_leaves_one_open_successor() {
        for (ahead, behind) in [(200, 300), (300, 200)] {
            let merged = fold(&forked_daily_chain(ahead, behind)).expect("fork should fold");
            let open: Vec<_> = merged
                .tasks
                .values()
                .filter(|task| task.status.blocks_dependency())
                .map(|task| task.due)
                .collect();
            let expected = if ahead > behind {
                date(2026, 12, 16)
            } else {
                date(2026, 12, 17)
            };
            assert_eq!(open, [Some(expected)], "ahead={ahead} behind={behind}");
            let tuesday = occurrence_id(TASK, date(2026, 12, 15));
            assert_eq!(merged.tasks[&tuesday].status, TaskStatus::Done);
        }
    }

    /// Completes the fixture task as `device`, whose operations start at `first_id`.
    fn complete_on(ops: &[crate::Op], device: u8, first_id: u8, wall_ms: u64) -> Vec<crate::Op> {
        complete_task(
            &fold(ops).expect("ops should fold"),
            TASK,
            wall_ms,
            date(2026, 12, 13),
            op_meta(first_id, device, wall_ms),
            op_meta(first_id + 1, device, wall_ms + 1),
        )
        .expect("recurring task should complete")
    }

    #[test]
    fn later_create_of_the_same_occurrence_keeps_explicit_changes() {
        let base = recurring_ops();
        let child = occurrence_id(TASK, date(2026, 12, 14));
        let mut ops = base.clone();
        ops.extend(complete_on(&base, 10, 10, 200));
        ops.push(
            set_task_fields(
                &fold(&ops).expect("first completion should fold"),
                child,
                TaskPatch {
                    title: Some("Renamed".to_owned()),
                    ..TaskPatch::default()
                },
                op_meta(12, 10, 210),
            )
            .expect("child should be editable"),
        );
        ops.extend(
            change_status(
                &fold(&ops).expect("edit should fold"),
                child,
                TaskStatus::Done,
                220,
                op_meta(13, 10, 220),
            )
            .expect("child should complete"),
        );
        ops.extend(complete_on(&base, 11, 20, 300));

        let merged = fold(&ops).expect("concurrent completions should fold");

        assert_eq!(merged.tasks[&child].title, "Renamed");
        assert_eq!(merged.tasks[&child].status, TaskStatus::Done);
        assert_eq!(merged.tasks[&child].completed, Some(220));
        let titles = &merged.task_meta[&(child, crate::TaskField::Title)];
        assert!(
            titles
                .superseded
                .iter()
                .any(|version| version.stamp.op == op_meta(21, 11, 301).id),
            "the losing create stays visible in the activity log"
        );
    }

    #[test]
    fn removing_an_initial_label_on_either_device_removes_it_from_both_creates() {
        let mut base = recurring_ops();
        base.push(
            set_label(
                &fold(&base).expect("base should fold"),
                TASK,
                "work".to_owned(),
                LabelChange::Add,
                op_meta(7, 4, 110),
            )
            .expect("label should be valid"),
        );
        let child = occurrence_id(TASK, date(2026, 12, 14));
        let first = complete_on(&base, 10, 10, 200);
        let second = complete_on(&base, 11, 20, 300);

        for (own, device) in [(&first, 10), (&second, 11)] {
            let mut ops = base.clone();
            ops.extend(own.iter().cloned());
            let remove = set_label(
                &fold(&ops).expect("local completion should fold"),
                child,
                "work".to_owned(),
                LabelChange::Remove,
                op_meta(30, device, 400),
            )
            .expect("label should be removable");

            let mut ops = base.clone();
            ops.extend(first.iter().chain(&second).cloned());
            assert!(
                fold(&ops).expect("creates should fold").tasks[&child]
                    .labels
                    .contains("work")
            );
            ops.push(remove);
            assert!(
                !fold(&ops).expect("remove should fold").tasks[&child]
                    .labels
                    .contains("work"),
                "label removed on device {device} came back"
            );
        }
    }

    #[test]
    fn reopen_and_complete_again_does_not_create_another_occurrence() {
        let mut ops = recurring_ops();
        let view = fold(&ops).expect("recurring task should fold");
        ops.extend(
            complete_task(
                &view,
                TASK,
                100,
                date(2026, 12, 13),
                op_meta(10, 10, 101),
                op_meta(11, 10, 102),
            )
            .expect("first completion should succeed"),
        );
        let view = fold(&ops).expect("first completion should fold");
        ops.extend(
            change_status(&view, TASK, TaskStatus::Pending, 200, op_meta(12, 10, 103))
                .expect("parent should reopen"),
        );
        let view = fold(&ops).expect("reopen should fold");

        let second = complete_task(
            &view,
            TASK,
            200,
            date(2026, 12, 14),
            op_meta(13, 10, 104),
            op_meta(14, 10, 105),
        )
        .expect("second completion should succeed");

        assert_eq!(second.len(), 1);
        assert_eq!(second[0].kind, OpKind::TaskSet);
        assert_eq!(body::<TaskSet>(&second[0]).occurrence_created, None);
        ops.extend(second);
        assert_eq!(
            fold(&ops)
                .expect("second completion should fold")
                .tasks
                .len(),
            2
        );
    }

    #[test]
    fn project_commands_build_the_expected_set_operations() {
        let new_project = ProjectId::from_bytes([7; 16]);
        let create = add_project(
            &view(),
            new_project,
            "Work".to_owned(),
            AccountId::from_bytes([3; 16]),
            meta(),
        )
        .expect("new project should be valid");
        assert_eq!(body::<ProjectCreate>(&create).name, "Work");

        let rename = rename_project(&view(), PROJECT, "Personal".to_owned(), meta())
            .expect("rename should be valid");
        assert_eq!(
            body::<ProjectSet>(&rename).name.as_deref(),
            Some("Personal")
        );

        let archive = archive_project(&view(), PROJECT, meta()).expect("archive should be valid");
        assert_eq!(body::<ProjectSet>(&archive).archived, Some(true));

        let ranking = set_ranking_mode(&view(), PROJECT, RankingMode::Explicit, meta())
            .expect("ranking change should be valid");
        assert_eq!(
            body::<ProjectSet>(&ranking).ranking,
            Some(RankingMode::Explicit)
        );
    }

    #[test]
    fn label_command_builds_an_add_or_remove() {
        let op = set_label(
            &view(),
            TASK,
            "two words".to_owned(),
            LabelChange::Add,
            meta(),
        )
        .expect("free-form label should be valid");
        let label: TaskLabel = body(&op);
        assert_eq!(label.task, TASK);
        assert_eq!(label.label, "two words");
        assert_eq!(label.change, LabelChange::Add);
    }

    #[test]
    fn member_commands_write_my_person_and_validate_the_name() {
        let me = AccountId::from_bytes([3; 16]);
        let name = set_member_name(&view(), PROJECT, "Dana".to_owned(), meta())
            .expect("name should be valid");
        assert_eq!((name.kind.clone(), name.kind_ver), (OpKind::MemberSet, 1));
        assert_eq!(name.project, PROJECT);
        assert_eq!(
            body::<MemberSet>(&name),
            MemberSet {
                person: me,
                name: Some("Dana".to_owned()),
                left: None,
            }
        );

        for invalid in ["", " ", "two\nlines", "Da\u{200b}na"] {
            assert!(matches!(
                set_member_name(&view(), PROJECT, invalid.to_owned(), meta()),
                Err(Error::InvalidField { .. })
            ));
        }
        let trimmed = set_member_name(&view(), PROJECT, " Dana ".to_owned(), meta())
            .expect("spaces at the ends are removed");
        assert_eq!(body::<MemberSet>(&trimmed).name.as_deref(), Some("Dana"));
        assert!(matches!(
            set_member_name(
                &view(),
                ProjectId::from_bytes([9; 16]),
                "Dana".to_owned(),
                meta()
            ),
            Err(Error::ProjectNotFound(_))
        ));

        for left in [true, false] {
            let op = set_member_left(&view(), PROJECT, left, meta()).expect("left is valid");
            assert_eq!(
                body::<MemberSet>(&op),
                MemberSet {
                    person: me,
                    name: None,
                    left: Some(left),
                }
            );
        }
    }

    #[test]
    fn invite_command_records_the_person_and_account() {
        let dana = AccountId::from_bytes([20; 16]);
        let account = SyncAccountId::from_bytes([21; 32]);
        let op = invite_member(&view(), PROJECT, dana, account, meta())
            .expect("invitation should be valid");
        assert_eq!((op.kind.clone(), op.kind_ver), (OpKind::MemberInvite, 1));
        assert_eq!(
            body::<MemberInvite>(&op),
            MemberInvite {
                person: dana,
                account,
            }
        );
        let view = fold(&[
            crate::Op {
                kind: OpKind::ProjectCreate,
                body: crate::encode_body(&ProjectCreate {
                    name: "Inbox".to_owned(),
                    owner: AccountId::from_bytes([3; 16]),
                    key: None,
                })
                .expect("project should encode"),
                hlc: Hlc::new(1, 0, op.device),
                id: OpId::from_bytes([1; 16]),
                ..op.clone()
            },
            op,
        ])
        .expect("ops should fold");
        assert_eq!(
            view.people[&(PROJECT, dana)]
                .invited
                .as_ref()
                .map(|invite| invite.account),
            Some(account)
        );
    }
}
