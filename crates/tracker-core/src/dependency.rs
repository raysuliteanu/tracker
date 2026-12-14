use crate::{Dependency, Error, Op, OpKind, OpMeta, TaskId, View, encode_body};

pub fn add_dependency(
    view: &View,
    task: TaskId,
    blocker: TaskId,
    meta: OpMeta,
) -> Result<Op, Error> {
    dependency_op(view, task, blocker, true, meta)
}

pub fn remove_dependency(
    view: &View,
    task: TaskId,
    blocker: TaskId,
    meta: OpMeta,
) -> Result<Op, Error> {
    dependency_op(view, task, blocker, false, meta)
}

fn dependency_op(
    view: &View,
    task: TaskId,
    blocker: TaskId,
    add: bool,
    meta: OpMeta,
) -> Result<Op, Error> {
    let current = view.tasks.get(&task).ok_or(Error::TaskNotFound(task))?;
    let blocker_task = view
        .tasks
        .get(&blocker)
        .ok_or(Error::TaskNotFound(blocker))?;
    if current.project != blocker_task.project {
        return Err(Error::CrossProjectDependency { task, blocker });
    }
    Ok(Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project: current.project,
        kind: if add {
            OpKind::DepAdd
        } else {
            OpKind::DepRemove
        },
        kind_ver: 1,
        body: encode_body(&Dependency { task, blocker })?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::{
        AccountId, ActorId, DeviceId, Hlc, OpId, Project, ProjectId, RankingMode, Task, TaskStatus,
    };

    use super::*;

    #[test]
    fn add_and_remove_build_dependency_ops() {
        let project = ProjectId::from_bytes([1; 16]);
        let task = TaskId::from_bytes([3; 16]);
        let blocker = TaskId::from_bytes([4; 16]);
        let view = view_with_projects(project, project, task, blocker);
        let device = DeviceId::from_bytes([5; 16]);
        let meta = OpMeta {
            id: OpId::from_bytes([6; 16]),
            device,
            actor: ActorId::from_bytes([7; 16]),
            hlc: Hlc::new(1, 0, device),
        };

        let add = add_dependency(&view, task, blocker, meta).expect("add op");
        assert_eq!(add.kind, OpKind::DepAdd);
        assert_eq!(add.project, project);
        let remove = remove_dependency(&view, task, blocker, meta).expect("remove op");
        assert_eq!(remove.kind, OpKind::DepRemove);
    }

    #[test]
    fn cross_project_dependency_is_rejected() {
        let first = ProjectId::from_bytes([1; 16]);
        let second = ProjectId::from_bytes([2; 16]);
        let task = TaskId::from_bytes([3; 16]);
        let blocker = TaskId::from_bytes([4; 16]);
        let view = view_with_projects(first, second, task, blocker);
        let device = DeviceId::from_bytes([5; 16]);
        let meta = OpMeta {
            id: OpId::from_bytes([6; 16]),
            device,
            actor: ActorId::from_bytes([7; 16]),
            hlc: Hlc::new(1, 0, device),
        };

        let error = add_dependency(&view, task, blocker, meta).expect_err("cross-project edge");

        assert!(matches!(error, Error::CrossProjectDependency { .. }));
        assert!(error.to_string().contains("different projects"));
    }

    fn view_with_projects(
        first: ProjectId,
        second: ProjectId,
        task: TaskId,
        blocker: TaskId,
    ) -> View {
        let project = |id, name: &str| {
            (
                id,
                Project {
                    id,
                    name: name.to_owned(),
                    owner: AccountId::from_bytes([8; 16]),
                    ranking: RankingMode::Computed,
                    archived: false,
                },
            )
        };
        let make_task = |id, project| {
            (
                id,
                Task {
                    id,
                    project,
                    title: "Task".to_owned(),
                    notes: None,
                    status: TaskStatus::Pending,
                    due: None,
                    priority: None,
                    labels: BTreeSet::new(),
                    assignee: None,
                    created: 1,
                    started: None,
                    completed: None,
                    explicit_position: None,
                },
            )
        };
        View {
            projects: BTreeMap::from([project(first, "First"), project(second, "Second")]),
            tasks: BTreeMap::from([make_task(task, first), make_task(blocker, second)]),
            ..View::default()
        }
    }
}
