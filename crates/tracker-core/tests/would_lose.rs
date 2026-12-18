#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use tracker_core::{
    AccountId, ActorId, AddTask, DeviceId, Hlc, OpId, OpMeta, Priority, ProjectId, TaskId,
    TaskPatch, add_project, add_task, apply, fold, set_task_fields, would_lose,
};

const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
const TASK: TaskId = TaskId::from_bytes([2; 16]);

fn meta(id: u8, wall_ms: u64) -> OpMeta {
    let device = DeviceId::from_bytes([3; 16]);
    OpMeta {
        id: OpId::from_bytes([id; 16]),
        device,
        actor: ActorId::from_bytes([4; 16]),
        hlc: Hlc::new(wall_ms, 0, device),
    }
}

/// A task whose title was set by an op at `future`.
fn view_with_future_title(future: u64) -> tracker_core::View {
    let mut ops = vec![
        add_project(
            &tracker_core::View::default(),
            PROJECT,
            "P".to_owned(),
            AccountId::from_bytes([4; 16]),
            meta(1, 10),
        )
        .expect("project"),
    ];
    ops.push(
        add_task(
            &fold(&ops).expect("fold"),
            AddTask {
                project: PROJECT,
                task: TASK,
                title: "t".to_owned(),
                notes: None,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 1,
                recurrence: None,
            },
            meta(2, 20),
        )
        .expect("task"),
    );
    let mut view = fold(&ops).expect("fold");
    let future_op = set_task_fields(
        &view,
        TASK,
        TaskPatch {
            title: Some("future".to_owned()),
            ..TaskPatch::default()
        },
        meta(3, future),
    )
    .expect("op");
    apply(&mut view, &future_op).expect("apply");
    view
}

#[test]
fn an_edit_older_than_a_fields_value_would_lose() {
    let view = view_with_future_title(1_000);
    let title = set_task_fields(
        &view,
        TASK,
        TaskPatch {
            title: Some("mine".to_owned()),
            ..TaskPatch::default()
        },
        meta(4, 500),
    )
    .expect("op");
    let priority = set_task_fields(
        &view,
        TASK,
        TaskPatch {
            priority: Some(Some(Priority::High)),
            ..TaskPatch::default()
        },
        meta(5, 500),
    )
    .expect("op");
    let newer = set_task_fields(
        &view,
        TASK,
        TaskPatch {
            title: Some("later".to_owned()),
            ..TaskPatch::default()
        },
        meta(6, 2_000),
    )
    .expect("op");

    assert!(
        would_lose(&view, &title).expect("check"),
        "the title holds a newer value"
    );
    assert!(
        !would_lose(&view, &priority).expect("check"),
        "another field is free"
    );
    assert!(!would_lose(&view, &newer).expect("check"));
}
