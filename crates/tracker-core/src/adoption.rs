//! Adopting an account's person ID and Inbox when a device joins it
//! (ADR 0022). The store replaces the actor of the ops it holds; what their
//! bodies say about people, and the Inbox, are changed by new ops.

use std::collections::BTreeSet;

use crate::{
    AccountId, Error, INBOX_NAME, Op, OpMeta, ProjectId, TaskPatch, View, apply, archive_project,
    commands::set_project_owner, naming::derive_key, rename_project, set_project_key,
    set_task_fields,
};

/// What adoption did to this device's own projects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adoption {
    /// Used Inboxes, kept as ordinary projects under a new name.
    pub renamed: Vec<(ProjectId, String)>,
    /// Inboxes that never held a task.
    pub archived: Vec<ProjectId>,
}

/// Returns the ops that make this device's projects belong to `person`, that
/// assign to `person` the tasks assigned to one of `former`, the IDs this
/// device wrote as before, and that leave `inbox` as the only Inbox. No task
/// moves. Each op is applied to a working view, so keys chosen for renamed
/// Inboxes stay distinct.
pub fn adopt_account<E: From<Error>>(
    view: &View,
    person: AccountId,
    former: &BTreeSet<AccountId>,
    inbox: ProjectId,
    mut next_meta: impl FnMut() -> Result<OpMeta, E>,
) -> Result<(Vec<Op>, Adoption), E> {
    let mut working = view.clone();
    let mut ops = Vec::new();
    let mut adoption = Adoption::default();
    let mut push = |working: &mut View, op: Op| -> Result<(), Error> {
        apply(working, &op)?;
        ops.push(op);
        Ok(())
    };
    for project in view.projects.values() {
        if project.owner != person {
            let op = set_project_owner(&working, project.id, person, next_meta()?)?;
            push(&mut working, op)?;
        }
        if project.id == inbox || project.archived || project.name != INBOX_NAME {
            continue;
        }
        if view.tasks.values().any(|task| task.project == project.id) {
            let name = format!("{INBOX_NAME} ({})", &project.id.to_simple_string()[..4]);
            let op = rename_project(&working, project.id, name.clone(), next_meta()?)?;
            push(&mut working, op)?;
            let key = derive_key(&working, project.id, &name);
            let op = set_project_key(&working, project.id, &key, next_meta()?)?;
            push(&mut working, op)?;
            adoption.renamed.push((project.id, name));
        } else {
            let op = archive_project(&working, project.id, next_meta()?)?;
            push(&mut working, op)?;
            adoption.archived.push(project.id);
        }
    }
    ops.extend(reassign_tasks(&working, person, former, next_meta)?);
    Ok((ops, adoption))
}

/// Ops that assign to `person` every task, in any status, assigned to one of
/// `former`. Other devices of the account never learn the former IDs, so
/// without them such a task would be nobody's they know. None once done.
pub fn reassign_tasks<E: From<Error>>(
    view: &View,
    person: AccountId,
    former: &BTreeSet<AccountId>,
    mut next_meta: impl FnMut() -> Result<OpMeta, E>,
) -> Result<Vec<Op>, E> {
    let mut ops = Vec::new();
    for task in view.tasks.values() {
        if task
            .assignee
            .is_some_and(|assignee| assignee != person && former.contains(&assignee))
        {
            let patch = TaskPatch {
                assignee: Some(Some(person)),
                ..TaskPatch::default()
            };
            ops.push(set_task_fields(view, task.id, patch, next_meta()?)?);
        }
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::{
        AccountId, ActorId, AddTask, DeviceId, Error, Hlc, OpId, OpKind, OpMeta, ProjectId, TaskId,
        TaskPatch, TaskStatus, add_project, add_task, change_status, fold, set_task_fields,
    };

    use super::{Adoption, adopt_account, reassign_tasks};

    const OLD: AccountId = AccountId::from_bytes([1; 16]);
    const PERSON: AccountId = AccountId::from_bytes([2; 16]);
    const ACCOUNT_INBOX: ProjectId = ProjectId::from_bytes([3; 16]);
    const OTHER: AccountId = AccountId::from_bytes([4; 16]);

    fn meter() -> impl FnMut() -> Result<OpMeta, Error> {
        let device = DeviceId::from_bytes([9; 16]);
        let mut next = 0u8;
        move || {
            next += 1;
            Ok(OpMeta {
                id: OpId::from_bytes([next; 16]),
                device,
                actor: ActorId::from_bytes(*PERSON.as_bytes()),
                hlc: Hlc::new(1_000 + u64::from(next), 0, device),
            })
        }
    }

    fn local(project_tasks: &[(u8, &str, usize)]) -> Vec<crate::Op> {
        let mut meta = meter();
        let mut ops = Vec::new();
        for &(id, name, tasks) in project_tasks {
            let view = fold(&ops).expect("fold");
            ops.push(
                add_project(
                    &view,
                    ProjectId::from_bytes([id; 16]),
                    name.to_owned(),
                    OLD,
                    meta().expect("meta"),
                )
                .expect("project"),
            );
            for task in 0..tasks {
                let view = fold(&ops).expect("fold");
                ops.push(
                    add_task(
                        &view,
                        AddTask {
                            project: ProjectId::from_bytes([id; 16]),
                            task: TaskId::from_bytes([id * 10 + task as u8; 16]),
                            title: format!("task {task}"),
                            notes: None,
                            due: None,
                            priority: None,
                            labels: BTreeSet::new(),
                            assignee: None,
                            created: 1,
                            recurrence: None,
                        },
                        meta().expect("meta"),
                    )
                    .expect("task"),
                );
            }
        }
        ops
    }

    fn adopter() -> impl FnMut() -> Result<OpMeta, Error> {
        let device = DeviceId::from_bytes([8; 16]);
        let mut counter = 0u8;
        move || {
            counter += 1;
            let mut id = [200; 16];
            id[0] = counter;
            Ok(OpMeta {
                id: OpId::from_bytes(id),
                device,
                actor: ActorId::from_bytes(*PERSON.as_bytes()),
                hlc: Hlc::new(5_000 + u64::from(counter), 0, device),
            })
        }
    }

    fn adopt(ops: &[crate::Op]) -> (crate::View, Adoption) {
        let (all, adoption) = adopt_ops(ops);
        (fold(&all).expect("fold"), adoption)
    }

    /// Every op, the adoption's last.
    fn adopt_ops(ops: &[crate::Op]) -> (Vec<crate::Op>, Adoption) {
        let view = fold(ops).expect("fold");
        let (new_ops, adoption) = adopt_account(
            &view,
            PERSON,
            &BTreeSet::from([OLD]),
            ACCOUNT_INBOX,
            adopter(),
        )
        .expect("adopt");
        (ops.iter().cloned().chain(new_ops).collect(), adoption)
    }

    /// Assigns the `index`th task of project 5 to `person`.
    fn assign(ops: &mut Vec<crate::Op>, index: u8, person: AccountId) {
        let view = fold(ops).expect("fold");
        let mut meta = meter();
        for _ in 0..ops.len() {
            meta().expect("meta");
        }
        let patch = TaskPatch {
            assignee: Some(Some(person)),
            ..TaskPatch::default()
        };
        ops.push(
            set_task_fields(
                &view,
                TaskId::from_bytes([50 + index; 16]),
                patch,
                meta().expect("meta"),
            )
            .expect("assign"),
        );
    }

    #[test]
    fn tasks_assigned_to_the_former_id_are_reassigned_to_the_person() {
        let mut ops = local(&[(5, "Work", 4)]);
        assign(&mut ops, 0, OLD);
        assign(&mut ops, 1, OLD);
        assign(&mut ops, 2, OTHER);
        let view = fold(&ops).expect("fold");
        let mut meta = meter();
        for _ in 0..ops.len() {
            meta().expect("meta");
        }
        let done = TaskId::from_bytes([51; 16]);
        ops.extend(
            change_status(&view, done, TaskStatus::Done, 1, meta().expect("meta")).expect("done"),
        );
        let before = ops.len();

        let (all, _) = adopt_ops(&ops);
        let view = fold(&all).expect("fold");
        let assignee = |index: u8| view.tasks[&TaskId::from_bytes([50 + index; 16])].assignee;
        assert_eq!(assignee(0), Some(PERSON));
        assert_eq!(assignee(1), Some(PERSON), "a done task too");
        assert_eq!(assignee(2), Some(OTHER), "another person's task is left");
        assert_eq!(assignee(3), None, "an unassigned task is left");
        let reassigned: Vec<_> = all[before..]
            .iter()
            .filter(|op| op.kind == OpKind::TaskSet)
            .collect();
        assert_eq!(reassigned.len(), 2, "ordinary task.set ops, one per task");
        assert!(
            reassigned
                .iter()
                .all(|op| op.actor.as_bytes() == PERSON.as_bytes()
                    && ops.iter().all(|earlier| earlier.hlc < op.hlc))
        );
        assert_eq!(
            reassign_tasks(&view, PERSON, &BTreeSet::from([OLD]), adopter()).expect("again"),
            Vec::new(),
            "nothing is left to reassign"
        );
    }

    #[test]
    fn a_used_inbox_is_renamed_and_keeps_its_tasks() {
        let ops = local(&[(5, "Inbox", 2), (6, "Work", 1)]);
        let (view, adoption) = adopt(&ops);

        let renamed = &view.projects[&ProjectId::from_bytes([5; 16])];
        assert_eq!(renamed.name, "Inbox (0505)");
        assert_eq!(
            crate::default_project(&view),
            None,
            "the account's Inbox arrives by pull"
        );
        assert!(!renamed.archived);
        assert_eq!(renamed.key.as_deref(), Some("I0"), "a new free key");
        assert_eq!(adoption.renamed, vec![(renamed.id, renamed.name.clone())]);
        assert_eq!(
            view.tasks
                .values()
                .filter(|task| task.project == renamed.id)
                .count(),
            2
        );
        assert!(
            view.projects
                .values()
                .all(|project| project.owner == PERSON)
        );
    }

    #[test]
    fn an_unused_inbox_is_archived() {
        let ops = local(&[(5, "Inbox", 0)]);
        let (view, adoption) = adopt(&ops);

        assert!(view.projects[&ProjectId::from_bytes([5; 16])].archived);
        assert_eq!(adoption.archived, vec![ProjectId::from_bytes([5; 16])]);
    }

    #[test]
    fn the_accounts_own_inbox_is_left_alone() {
        let ops = local(&[(3, "Inbox", 1)]);
        let (view, adoption) = adopt(&ops);

        let inbox = &view.projects[&ACCOUNT_INBOX];
        assert_eq!((inbox.name.as_str(), inbox.archived), ("Inbox", false));
        assert_eq!(adoption, Adoption::default());
    }
}
