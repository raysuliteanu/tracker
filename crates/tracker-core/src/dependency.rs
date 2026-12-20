//! Dependencies between tasks: which tasks block one, and the ops that add or
//! remove a blocker, refusing cycles and links across projects (§6.3).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::payload::ObservedRemove;
use crate::{Dependency, Error, Op, OpKind, OpMeta, Task, TaskId, View, encode_body};

pub struct DependencyLink<'a> {
    pub blocker: &'a Task,
    pub dropped: bool,
}

pub fn list_dependencies(view: &View, task: TaskId) -> Vec<DependencyLink<'_>> {
    view.dependencies
        .iter()
        .filter(|((dependent, _), register)| {
            *dependent == task && (register.is_present() || register.is_dropped())
        })
        .filter_map(|((_, blocker), register)| {
            view.tasks.get(blocker).map(|blocker| DependencyLink {
                blocker,
                dropped: register.is_dropped(),
            })
        })
        .collect()
}

pub fn open_blockers(view: &View, task: TaskId) -> Vec<&Task> {
    view.dependencies
        .iter()
        .filter(|((dependent, _), register)| *dependent == task && register.is_present())
        .filter_map(|((_, blocker), _)| view.tasks.get(blocker))
        .filter(|blocker| blocker.status.blocks_dependency())
        .collect()
}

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
    if add && let Some(cycle) = dependency_cycle(view, task, blocker) {
        return Err(Error::DependencyCycle { cycle });
    }
    let target = Dependency { task, blocker };
    let (kind, kind_ver, body) = if add {
        (OpKind::DepAdd, 1, encode_body(&target)?)
    } else {
        let observed_adds = view
            .dependencies
            .get(&(task, blocker))
            .into_iter()
            .flat_map(|register| register.membership.observed_adds())
            .collect();
        (
            OpKind::DepRemove,
            2,
            encode_body(&ObservedRemove {
                target,
                observed_adds,
            })?,
        )
    };
    Ok(Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project: current.project,
        kind,
        kind_ver,
        body,
    })
}

pub(crate) fn dependency_cycle(view: &View, task: TaskId, blocker: TaskId) -> Option<Vec<TaskId>> {
    if task == blocker {
        return Some(vec![task, task]);
    }

    let mut pending = VecDeque::from([blocker]);
    let mut visited = BTreeSet::from([blocker]);
    let mut parents = BTreeMap::new();
    while let Some(current) = pending.pop_front() {
        for (&(dependent, dependency), register) in &view.dependencies {
            if dependent != current || !register.is_present() || !visited.insert(dependency) {
                continue;
            }
            parents.insert(dependency, current);
            if dependency == task {
                let mut cycle = vec![task];
                let mut step = task;
                while step != blocker {
                    step = parents[&step];
                    cycle.push(step);
                }
                cycle.push(task);
                return Some(cycle);
            }
            pending.push_back(dependency);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::{
        AccountId, ActorId, DependencyRegister, DeviceId, Hlc, OpId, Project, ProjectId,
        RankingMode, Stamp, Task, TaskStatus,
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

    #[test]
    fn dependency_cycle_is_rejected_and_named() {
        let project = ProjectId::from_bytes([1; 16]);
        let task = TaskId::from_bytes([3; 16]);
        let blocker = TaskId::from_bytes([4; 16]);
        let third = TaskId::from_bytes([9; 16]);
        let mut view = view_with_projects(project, project, task, blocker);
        let mut third_task = view.tasks[&task].clone();
        third_task.id = third;
        view.tasks.insert(third, third_task);
        let device = DeviceId::from_bytes([5; 16]);
        let meta = OpMeta {
            id: OpId::from_bytes([6; 16]),
            device,
            actor: ActorId::from_bytes([7; 16]),
            hlc: Hlc::new(1, 0, device),
        };
        let present = DependencyRegister {
            membership: crate::LabelRegister {
                adds: BTreeSet::from([Stamp {
                    hlc: meta.hlc,
                    op: meta.id,
                }]),
                ..Default::default()
            },
            ..DependencyRegister::default()
        };
        view.dependencies.insert((task, blocker), present.clone());
        view.dependencies.insert((third, task), present);

        let error = add_dependency(&view, blocker, third, meta).expect_err("cycle should fail");
        let expected = vec![blocker, task, third, blocker];

        match &error {
            Error::DependencyCycle { cycle } => assert_eq!(cycle, &expected),
            other => panic!("expected dependency cycle, got {other}"),
        }
        let named_cycle = expected
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" -> ");
        assert_eq!(
            error.to_string(),
            format!("dependency would create a cycle: {named_cycle}")
        );
    }

    #[test]
    fn self_dependency_is_rejected() {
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

        let error = add_dependency(&view, task, task, meta).expect_err("self-cycle should fail");

        assert!(matches!(
            error,
            Error::DependencyCycle { cycle } if cycle == vec![task, task]
        ));
    }

    #[test]
    fn removed_dependency_does_not_create_a_cycle() {
        let project = ProjectId::from_bytes([1; 16]);
        let task = TaskId::from_bytes([3; 16]);
        let blocker = TaskId::from_bytes([4; 16]);
        let mut view = view_with_projects(project, project, task, blocker);
        let device = DeviceId::from_bytes([5; 16]);
        let meta = OpMeta {
            id: OpId::from_bytes([6; 16]),
            device,
            actor: ActorId::from_bytes([7; 16]),
            hlc: Hlc::new(1, 0, device),
        };
        view.dependencies.insert(
            (task, blocker),
            DependencyRegister {
                membership: crate::LabelRegister {
                    adds: BTreeSet::from([Stamp {
                        hlc: Hlc::new(1, 0, device),
                        op: meta.id,
                    }]),
                    legacy_removed: Some(Stamp {
                        hlc: Hlc::new(2, 0, device),
                        op: meta.id,
                    }),
                    ..Default::default()
                },
                ..DependencyRegister::default()
            },
        );

        add_dependency(&view, blocker, task, meta).expect("removed edge cannot form a cycle");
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
                    key: None,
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
                    number: None,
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
                    recurrence: None,
                    occurrence_created: None,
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
