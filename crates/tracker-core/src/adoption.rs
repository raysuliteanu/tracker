//! Adopting an account's person ID and Inbox when a device joins it
//! (ADR 0005). Existing ops are never rewritten; the changes are new ops.

use crate::{
    AccountId, Error, INBOX_NAME, Op, OpMeta, ProjectId, View, apply, archive_project,
    commands::set_project_owner, naming::derive_key, rename_project, set_project_key,
};

/// What adoption did to this device's own projects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adoption {
    /// Used Inboxes, kept as ordinary projects under a new name.
    pub renamed: Vec<(ProjectId, String)>,
    /// Inboxes that never held a task.
    pub archived: Vec<ProjectId>,
}

/// Returns the ops that make this device's projects belong to `person`, and
/// that leave `inbox` as the only Inbox. No task moves. Each op is applied to
/// a working view, so keys chosen for renamed Inboxes stay distinct.
pub fn adopt_account<E: From<Error>>(
    view: &View,
    person: AccountId,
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
    Ok((ops, adoption))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::{
        AccountId, ActorId, AddTask, DeviceId, Error, Hlc, OpId, OpMeta, ProjectId, TaskId,
        add_project, add_task, fold,
    };

    use super::{Adoption, adopt_account};

    const OLD: AccountId = AccountId::from_bytes([1; 16]);
    const PERSON: AccountId = AccountId::from_bytes([2; 16]);
    const ACCOUNT_INBOX: ProjectId = ProjectId::from_bytes([3; 16]);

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

    fn adopt(ops: &[crate::Op]) -> (crate::View, Adoption) {
        let view = fold(ops).expect("fold");
        let device = DeviceId::from_bytes([8; 16]);
        let mut counter = 0u8;
        let next = || -> Result<OpMeta, Error> {
            counter += 1;
            let mut id = [200; 16];
            id[0] = counter;
            Ok(OpMeta {
                id: OpId::from_bytes(id),
                device,
                actor: ActorId::from_bytes(*PERSON.as_bytes()),
                hlc: Hlc::new(5_000 + u64::from(counter), 0, device),
            })
        };
        let (new_ops, adoption) = adopt_account(&view, PERSON, ACCOUNT_INBOX, next).expect("adopt");
        let all: Vec<_> = ops.iter().cloned().chain(new_ops).collect();
        (fold(&all).expect("fold"), adoption)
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
