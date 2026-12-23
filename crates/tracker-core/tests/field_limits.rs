//! Size and shape limits on the text a command accepts (TRK-123). They apply to
//! commands only: ops already stored or received from other devices are
//! applied whatever they contain.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use tracker_core::{
    AccountId, ActorId, AddTask, DeviceId, Error, Hlc, LabelChange, Op, OpId, OpMeta,
    ProjectCreate, ProjectId, ProjectSet, TaskCreate, TaskId, TaskLabel, TaskPatch, TaskSet, View,
    add_project, add_project_with_key, add_task, encode_body, fold, rename_project, set_label,
    set_project_key, set_task_fields,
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
fn labels_are_one_line_of_1_to_50_characters_without_commas() {
    let fifty = "é".repeat(50);
    assert!(add(None, &[&fifty, "two words", "a"]).is_ok());
    for bad in [
        String::new(),
        " ".to_owned(),
        "é".repeat(51),
        "multi\nline".to_owned(),
        "carriage\rreturn".to_owned(),
        "a,b".to_owned(),
        "a\tb".to_owned(),
        "zero\u{200b}width".to_owned(),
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

fn task_create(op: &Op) -> TaskCreate {
    ciborium::from_reader(op.body.as_slice()).expect("task.create body")
}

fn task_label(op: &Op) -> TaskLabel {
    ciborium::from_reader(op.body.as_slice()).expect("task.label body")
}

#[test]
fn labels_and_titles_are_stored_normalized() {
    let view = fold(&[project_op()]).expect("fold");
    let mut task = new_task(
        None,
        [" bug ", "bug", "Cafe\u{301}"].map(str::to_owned).into(),
    );
    task.title = "  Buy milk  ".to_owned();
    let create = task_create(&add_task(&view, task, meta(2)).expect("task"));
    assert_eq!(create.title, "Buy milk");
    assert_eq!(
        create.labels,
        BTreeSet::from(["bug".to_owned(), "Caf\u{e9}".to_owned()]),
        "labels that become one after normalizing are one label"
    );

    let label = set_label(
        &with_task(&[]),
        TASK,
        " Cafe\u{301} ".to_owned(),
        LabelChange::Add,
        meta(3),
    )
    .expect("label");
    assert_eq!(task_label(&label).label, "Caf\u{e9}");

    let edit = set_task_fields(
        &with_task(&[]),
        TASK,
        TaskPatch {
            title: Some(" New\u{a0}".to_owned()),
            ..TaskPatch::default()
        },
        meta(3),
    )
    .expect("edit");
    let set: TaskSet = ciborium::from_reader(edit.body.as_slice()).expect("task.set body");
    assert_eq!(set.title.as_deref(), Some("New"));
}

#[test]
fn removing_a_label_finds_it_by_its_normalized_value() {
    let view = with_task(&["Caf\u{e9}".to_owned()]);
    let remove = set_label(
        &view,
        TASK,
        " Cafe\u{301}".to_owned(),
        LabelChange::Remove,
        meta(3),
    )
    .expect("remove");
    let mut ops = vec![project_op()];
    ops.push(
        add_task(
            &fold(&ops).expect("fold"),
            new_task(None, BTreeSet::from(["Caf\u{e9}".to_owned()])),
            meta(2),
        )
        .expect("task"),
    );
    ops.push(remove);
    assert!(fold(&ops).expect("fold").tasks[&TASK].labels.is_empty());
}

#[test]
fn the_fold_applies_values_that_commands_refuse() {
    let mut ops = vec![project_op()];
    let valid = add_task(
        &fold(&ops).expect("fold"),
        new_task(None, BTreeSet::new()),
        meta(2),
    )
    .expect("a valid task op");
    let mut create = task_create(&valid);
    create.title = " zero\u{200b}width\ttitle ".to_owned();
    create.labels = BTreeSet::from(["a,b".to_owned(), " x ".to_owned()]);
    ops.push(Op {
        body: encode_body(&create).expect("encode"),
        ..valid
    });
    let body = encode_body(&ProjectSet {
        name: Some("bad\u{202e}name, too".to_owned()),
        ..ProjectSet::default()
    })
    .expect("encode");
    ops.push(Op {
        id: OpId::from_bytes([9; 16]),
        kind: tracker_core::OpKind::ProjectSet,
        kind_ver: 1,
        hlc: Hlc::new(90, 0, DeviceId::from_bytes([3; 16])),
        body,
        ..project_op()
    });
    let view = fold(&ops).expect("refused values still fold");
    assert_eq!(view.tasks[&TASK].title, " zero\u{200b}width\ttitle ");
    assert!(view.tasks[&TASK].labels.contains("a,b"));
    assert_eq!(view.projects[&PROJECT].name, "bad\u{202e}name, too");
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
    assert!(create(format!(" {} ", "e\u{301}".repeat(100))).is_ok());
    for bad in [
        String::new(),
        "é".repeat(101),
        "two\nlines".to_owned(),
        "a,b".to_owned(),
        "esc\u{1b}ape".to_owned(),
    ] {
        rejected(create(bad.clone()), "project name");
        rejected(
            rename_project(&fold(&[project_op()]).expect("fold"), PROJECT, bad, meta(2)),
            "project name",
        );
    }
}

fn project_create(op: &Op) -> ProjectCreate {
    ciborium::from_reader(op.body.as_slice()).expect("project.create body")
}

const OTHER: ProjectId = ProjectId::from_bytes([7; 16]);

fn add_other(view: &View, name: &str) -> Result<Op, Error> {
    add_project_with_key(
        view,
        OTHER,
        name.to_owned(),
        None,
        AccountId::from_bytes([4; 16]),
        meta(5),
    )
}

#[test]
fn project_names_are_stored_normalized() {
    let op = add_other(&View::default(), "  Cafe\u{301} ").expect("project");
    assert_eq!(project_create(&op).name, "Caf\u{e9}");
    let renamed = rename_project(
        &fold(&[project_op()]).expect("fold"),
        PROJECT,
        " Home ".to_owned(),
        meta(2),
    )
    .expect("rename");
    let set: ProjectSet = ciborium::from_reader(renamed.body.as_slice()).expect("body");
    assert_eq!(set.name.as_deref(), Some("Home"));
}

fn name_taken(result: Result<Op, Error>, key: &str) {
    match result {
        Err(error @ Error::ProjectNameTaken { .. }) => {
            assert!(
                error.to_string().contains(key),
                "{error} should name the key {key}"
            );
        }
        other => panic!("expected a taken project name, got {other:?}"),
    }
}

#[test]
fn a_project_name_is_unique_whatever_its_case_or_spelling() {
    // The project from project_op() is "Work", key WO.
    let view = fold(&[project_op()]).expect("fold");
    let key = view.projects[&PROJECT].key.clone().expect("a key");
    for clash in ["Work", "work", "WORK", " work "] {
        name_taken(add_other(&view, clash), &key);
    }
    let cafe = fold(&[project_op(), add_other(&view, "Café").expect("café")]).expect("fold");
    let cafe_key = cafe.projects[&OTHER].key.clone().expect("a key");
    name_taken(
        rename_project(&cafe, PROJECT, "CAFE\u{301}".to_owned(), meta(6)),
        &cafe_key,
    );
    assert!(
        rename_project(&cafe, OTHER, "CAFÉ".to_owned(), meta(6)).is_ok(),
        "a project can change the case of its own name"
    );
    assert!(rename_project(&cafe, PROJECT, "Cafés".to_owned(), meta(6)).is_ok());
}

#[test]
fn an_archived_project_keeps_its_name() {
    let ops = [project_op()];
    let archived = tracker_core::archive_project(&fold(&ops).expect("fold"), PROJECT, meta(2))
        .expect("archive");
    let view = fold(&[project_op(), archived]).expect("fold");
    assert!(matches!(
        add_other(&view, "work"),
        Err(Error::ProjectNameTaken { .. })
    ));
}

#[test]
fn a_name_with_no_ascii_letter_gets_the_fallback_key() {
    assert!(!tracker_core::name_gives_key("東京"));
    assert!(!tracker_core::name_gives_key("עבודה"));
    assert!(tracker_core::name_gives_key("Work"));
    assert!(tracker_core::name_gives_key("Inbox"));
    let op = add_other(&View::default(), "東京").expect("project");
    assert_eq!(project_create(&op).key.as_deref(), Some("PRJ"));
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
