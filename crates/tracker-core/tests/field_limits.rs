//! Size and shape limits on the text a command accepts (TRK-123). They apply to
//! commands only: ops already stored or received from other devices are
//! applied whatever they contain.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use tracker_core::{
    AccountId, ActorId, AddTask, DeviceId, Error, Hlc, LabelChange, Op, OpId, OpMeta, ProjectId,
    TaskId, TaskLabel, TaskPatch, View, add_project, add_project_with_key, add_task, encode_body,
    fold, rename_project, set_label, set_project_key, set_task_fields,
};

const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
const TASK: TaskId = TaskId::from_bytes([2; 16]);
const NOTES_MAX_BYTES: usize = 32 * 1024;

fn meta(id: u8) -> OpMeta {
    let device = DeviceId::from_bytes([3; 16]);
    OpMeta {
        id: OpId::from_bytes([id; 16]),
        device,
        actor: ActorId::from_bytes([4; 16]),
        hlc: Hlc::new(u64::from(id) * 10, 0, device),
    }
}

fn project_op() -> Op {
    add_project(
        &View::default(),
        PROJECT,
        "Work".to_owned(),
        AccountId::from_bytes([4; 16]),
        meta(1),
    )
    .expect("project")
}

fn new_task(notes: Option<String>, labels: BTreeSet<String>) -> AddTask {
    AddTask {
        project: PROJECT,
        task: TASK,
        title: "Task".to_owned(),
        notes,
        due: None,
        priority: None,
        labels,
        assignee: None,
        created: 1,
        recurrence: None,
    }
}

/// A view with the project and one task carrying `labels`.
fn with_task(labels: &[String]) -> View {
    let mut ops = vec![project_op()];
    let labels = labels.iter().cloned().collect();
    ops.push(add_task(&fold(&ops).expect("fold"), new_task(None, labels), meta(2)).expect("task"));
    fold(&ops).expect("fold")
}

fn add(notes: Option<String>, labels: &[&str]) -> Result<Op, Error> {
    let view = fold(&[project_op()]).expect("fold");
    let labels = labels.iter().map(|label| (*label).to_owned()).collect();
    add_task(&view, new_task(notes, labels), meta(2))
}

fn rejected(result: Result<Op, Error>, field: &str) {
    match result {
        Err(Error::InvalidField { field: actual, .. }) => assert_eq!(actual, field),
        other => panic!("expected an invalid {field}, got {other:?}"),
    }
}

#[test]
fn notes_may_be_up_to_32_kib_of_utf8() {
    // 4-byte characters: the limit counts bytes, not characters.
    let at_limit = "😀".repeat(NOTES_MAX_BYTES / 4);
    assert!(add(Some(at_limit.clone()), &[]).is_ok());
    rejected(add(Some(format!("{at_limit}x")), &[]), "notes");
    assert!(
        add(Some(String::new()), &[]).is_ok(),
        "empty notes are allowed"
    );

    let view = with_task(&[]);
    let edit = |notes: String| {
        set_task_fields(
            &view,
            TASK,
            TaskPatch {
                notes: Some(Some(notes)),
                ..TaskPatch::default()
            },
            meta(3),
        )
    };
    assert!(edit(at_limit.clone()).is_ok());
    rejected(edit(format!("{at_limit}x")), "notes");
}

#[test]
fn labels_are_one_line_of_1_to_50_characters_without_commas_or_outer_spaces() {
    let fifty = "é".repeat(50);
    assert!(add(None, &[&fifty, "two words", "a"]).is_ok());
    for bad in [
        String::new(),
        "é".repeat(51),
        "multi\nline".to_owned(),
        "carriage\rreturn".to_owned(),
        "a,b".to_owned(),
        " leading".to_owned(),
        "trailing ".to_owned(),
        "\ttab".to_owned(),
    ] {
        rejected(add(None, &[&bad]), "label");
        rejected(
            set_label(
                &with_task(&[]),
                TASK,
                bad.clone(),
                LabelChange::Add,
                meta(3),
            ),
            "label",
        );
    }
}

#[test]
fn a_task_has_at_most_20_labels() {
    let twenty: Vec<String> = (0..20).map(|n| format!("label{n}")).collect();
    let refs: Vec<&str> = twenty.iter().map(String::as_str).collect();
    assert!(add(None, &refs).is_ok());
    let mut twenty_one = refs.clone();
    twenty_one.push("one-more");
    rejected(add(None, &twenty_one), "labels");

    let full = with_task(&twenty);
    rejected(
        set_label(
            &full,
            TASK,
            "one-more".to_owned(),
            LabelChange::Add,
            meta(3),
        ),
        "labels",
    );
    assert!(
        set_label(&full, TASK, "label0".to_owned(), LabelChange::Add, meta(3)).is_ok(),
        "re-adding a label the task has does not add one"
    );
}

#[test]
fn any_label_can_still_be_removed() {
    // An empty label, as stored before the limits or sent by another device.
    let mut ops = vec![project_op()];
    ops.push(
        add_task(
            &fold(&ops).expect("fold"),
            new_task(None, BTreeSet::new()),
            meta(2),
        )
        .expect("task"),
    );
    let valid = set_label(
        &fold(&ops).expect("fold"),
        TASK,
        "x".to_owned(),
        LabelChange::Add,
        meta(3),
    )
    .expect("a valid label op");
    let body = encode_body(&TaskLabel {
        task: TASK,
        label: String::new(),
        change: LabelChange::Add,
    })
    .expect("encode");
    ops.push(Op { body, ..valid });
    let view = fold(&ops).expect("an empty label from elsewhere still folds");
    assert!(view.tasks[&TASK].labels.contains(""));
    assert!(set_label(&view, TASK, String::new(), LabelChange::Remove, meta(4)).is_ok());
}

#[test]
fn project_names_are_one_line_of_1_to_100_characters() {
    let create = |name: String| {
        add_project_with_key(
            &View::default(),
            PROJECT,
            name,
            None,
            AccountId::from_bytes([4; 16]),
            meta(1),
        )
    };
    assert!(create("é".repeat(100)).is_ok());
    for bad in [String::new(), "é".repeat(101), "two\nlines".to_owned()] {
        rejected(create(bad.clone()), "project name");
        rejected(
            rename_project(&fold(&[project_op()]).expect("fold"), PROJECT, bad, meta(2)),
            "project name",
        );
    }
}

#[test]
fn project_keys_have_2_to_10_characters() {
    let view = fold(&[project_op()]).expect("fold");
    assert!(set_project_key(&view, PROJECT, "AB", meta(2)).is_ok());
    assert!(set_project_key(&view, PROJECT, "ABCDEFGHIJ", meta(2)).is_ok());
    rejected(set_project_key(&view, PROJECT, "A", meta(2)), "project key");
    rejected(
        set_project_key(&view, PROJECT, "ABCDEFGHIJK", meta(2)),
        "project key",
    );
}
