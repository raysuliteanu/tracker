#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use proptest::prelude::*;
use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom};
use tracker_core::{
    AccountId, ActorId, Dependency, DeviceId, Hlc, LabelChange, MemberInvite, MemberRemove,
    MemberSet, Op, OpId, OpKind, Priority, ProjectCreate, ProjectId, ProjectSet, RecurrenceChange,
    RecurrenceRule, SyncAccountId, TaskCreate, TaskId, TaskLabel, TaskSet, TaskStatus, Weekday,
    encode_body, fold,
};

use tracker_core::{OpMeta, add_dependency, remove_dependency, set_label};

const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
const TASK: TaskId = TaskId::from_bytes([2; 16]);
const OTHER_TASK: TaskId = TaskId::from_bytes([3; 16]);

#[derive(Debug, Clone)]
enum ChangeKind {
    Title(String),
    Notes(Option<String>),
    Priority(Option<Priority>),
    Status(TaskStatus),
    ExplicitPosition(Option<String>),
    Label(String, LabelChange),
    Dependency {
        reverse: bool,
        add: bool,
    },
    Recurrence(Option<RecurrenceRule>),
    OccurrenceCreated(bool),
    MemberSet {
        other: bool,
        name: Option<String>,
        left: Option<bool>,
    },
    MemberInvite {
        other: bool,
        account: u8,
    },
    MemberRemove {
        other: bool,
    },
}

#[derive(Debug, Clone)]
struct Change {
    wall_ms: u64,
    counter: u32,
    device: bool,
    kind: ChangeKind,
}

fn recurrence_strategy() -> impl Strategy<Value = RecurrenceRule> {
    prop_oneof![
        Just(RecurrenceRule::Daily),
        prop::collection::btree_set(
            prop_oneof![
                Just(Weekday::Monday),
                Just(Weekday::Tuesday),
                Just(Weekday::Wednesday),
                Just(Weekday::Thursday),
                Just(Weekday::Friday),
                Just(Weekday::Saturday),
                Just(Weekday::Sunday),
            ],
            1..=3
        )
        .prop_map(|weekdays| RecurrenceRule::Weekly { weekdays }),
        (1u8..=31).prop_map(|day| RecurrenceRule::Monthly { day }),
        (1u32..=30).prop_map(|days| RecurrenceRule::EveryNDays { days }),
    ]
}

fn change_strategy() -> impl Strategy<Value = Change> {
    let kind = prop_oneof![
        "[a-z ]{0,24}".prop_map(ChangeKind::Title),
        prop::option::of("[a-z ]{0,24}").prop_map(ChangeKind::Notes),
        prop::option::of(prop_oneof![
            Just(Priority::Low),
            Just(Priority::Medium),
            Just(Priority::High),
        ])
        .prop_map(ChangeKind::Priority),
        prop_oneof![
            Just(TaskStatus::Pending),
            Just(TaskStatus::Active),
            Just(TaskStatus::Waiting),
            Just(TaskStatus::Done),
            Just(TaskStatus::Cancelled),
        ]
        .prop_map(ChangeKind::Status),
        prop::option::of("[a-z]{0,8}").prop_map(ChangeKind::ExplicitPosition),
        ("[a-z]{1,8}", any::<bool>()).prop_map(|(label, add)| {
            ChangeKind::Label(
                label,
                if add {
                    LabelChange::Add
                } else {
                    LabelChange::Remove
                },
            )
        }),
        (any::<bool>(), any::<bool>())
            .prop_map(|(reverse, add)| { ChangeKind::Dependency { reverse, add } }),
        prop::option::of(recurrence_strategy()).prop_map(ChangeKind::Recurrence),
        any::<bool>().prop_map(ChangeKind::OccurrenceCreated),
        (
            any::<bool>(),
            prop::option::of("[A-Za-z]{1,8}"),
            prop::option::of(any::<bool>())
        )
            .prop_map(|(other, name, left)| ChangeKind::MemberSet { other, name, left }),
        (any::<bool>(), any::<u8>())
            .prop_map(|(other, account)| ChangeKind::MemberInvite { other, account }),
        any::<bool>().prop_map(|other| ChangeKind::MemberRemove { other }),
    ];

    (2u64..1_000, 0u32..4, any::<bool>(), kind).prop_map(|(wall_ms, counter, device, kind)| {
        Change {
            wall_ms,
            counter,
            device,
            kind,
        }
    })
}

fn id(index: usize) -> OpId {
    let mut bytes = [0; 16];
    bytes[8..].copy_from_slice(&(index as u64).to_be_bytes());
    OpId::from_bytes(bytes)
}

fn make_op(
    index: usize,
    wall_ms: u64,
    counter: u32,
    device: bool,
    kind: OpKind,
    body: Vec<u8>,
) -> Op {
    let device = if device {
        DeviceId::from_bytes([2; 16])
    } else {
        DeviceId::from_bytes([1; 16])
    };
    Op {
        id: id(index),
        device,
        actor: ActorId::from_bytes([3; 16]),
        hlc: Hlc::new(wall_ms, counter, device),
        project: PROJECT,
        kind,
        kind_ver: 1,
        body,
    }
}

fn base_ops() -> Vec<Op> {
    let project = ProjectCreate {
        key: None,
        name: "Inbox".to_owned(),
        owner: AccountId::from_bytes([3; 16]),
    };
    let task = TaskCreate {
        number: None,
        task: TASK,
        title: "Initial".to_owned(),
        notes: None,
        status: TaskStatus::Pending,
        due: None,
        priority: None,
        labels: BTreeSet::from(["seed".to_owned()]),
        assignee: None,
        created: 1,
        started: None,
        completed: None,
        explicit_position: None,
        recurrence: Some(RecurrenceRule::Daily),
    };
    vec![
        make_op(
            0,
            0,
            0,
            false,
            OpKind::ProjectCreate,
            encode_body(&project).unwrap_or_else(|error| panic!("project should encode: {error}")),
        ),
        make_op(
            1,
            1,
            0,
            false,
            OpKind::TaskCreate,
            encode_body(&task).unwrap_or_else(|error| panic!("task should encode: {error}")),
        ),
    ]
}

fn meta(index: usize, wall_ms: u64, remote: bool) -> OpMeta {
    let op = make_op(index, wall_ms, 0, remote, OpKind::TaskSet, Vec::new());
    OpMeta {
        id: op.id,
        actor: op.actor,
        device: op.device,
        hlc: op.hlc,
    }
}

fn observed_remove_race(remove_time: u64) -> Vec<Op> {
    let mut ops = base_ops();
    let mut task: TaskCreate =
        ciborium::de::from_reader(ops[1].body.as_slice()).expect("fixture task should decode");
    task.task = OTHER_TASK;
    ops.push(make_op(
        2,
        1,
        1,
        false,
        OpKind::TaskCreate,
        encode_body(&task).expect("task body"),
    ));
    let view = fold(&ops).expect("base ops should fold");
    ops.push(add_dependency(&view, TASK, OTHER_TASK, meta(3, 2, false)).expect("shared edge"));
    let shared = fold(&ops).expect("shared edges and labels");
    ops.extend([
        set_label(
            &shared,
            TASK,
            "seed".to_owned(),
            LabelChange::Add,
            meta(4, 20, true),
        )
        .expect("new label tag"),
        add_dependency(&shared, TASK, OTHER_TASK, meta(5, 20, true)).expect("new edge tag"),
        set_label(
            &shared,
            TASK,
            "seed".to_owned(),
            LabelChange::Remove,
            meta(6, remove_time, false),
        )
        .expect("remove known label tags"),
        remove_dependency(&shared, TASK, OTHER_TASK, meta(7, remove_time, false))
            .expect("remove known edge tags"),
    ]);
    ops
}

#[test]
fn concurrent_label_and_dependency_adds_survive_a_later_unobserving_remove() {
    let ops = observed_remove_race(30);
    let view = fold(&ops).expect("merged ops");
    assert!(view.tasks[&TASK].labels.contains("seed"));
    assert!(view.dependencies[&(TASK, OTHER_TASK)].is_present());
}

#[test]
fn architecture_merge_rules_cover_registers_ties_and_status_conflicts() {
    let mut ops = observed_remove_race(30);
    let shared = fold(&ops[..3]).expect("seed ops");
    let low_device = DeviceId::from_bytes([1; 16]);
    let high_device = DeviceId::from_bytes([2; 16]);
    let mut title_a = TaskSet::new(TASK);
    title_a.title = Some("Device A".to_owned());
    let mut title_b = TaskSet::new(TASK);
    title_b.title = Some("Device B".to_owned());
    let mut notes_a = TaskSet::new(TASK);
    notes_a.notes = Some(Some("Offline notes".to_owned()));
    let mut start = TaskSet::new(TASK);
    start.status = Some(TaskStatus::Active);
    start.started = Some(Some(50));
    let mut cancel = TaskSet::new(TASK);
    cancel.status = Some(TaskStatus::Cancelled);
    cancel.completed = Some(Some(60));
    let mut pos_a = TaskSet::new(TASK);
    pos_a.explicit_position = Some(Some("a0".to_owned()));
    let mut pos_b = TaskSet::new(OTHER_TASK);
    pos_b.explicit_position = Some(Some("a0".to_owned()));
    let archive = ProjectSet {
        archived: Some(true),
        ..Default::default()
    };

    ops.extend([
        make_op(
            20,
            40,
            0,
            false,
            OpKind::TaskSet,
            encode_body(&title_a).expect("title"),
        ),
        make_op(
            21,
            40,
            0,
            true,
            OpKind::TaskSet,
            encode_body(&title_b).expect("title"),
        ),
        make_op(
            22,
            45,
            0,
            false,
            OpKind::TaskSet,
            encode_body(&notes_a).expect("notes"),
        ),
        make_op(
            23,
            50,
            0,
            false,
            OpKind::TaskSet,
            encode_body(&start).expect("start"),
        ),
        make_op(
            24,
            60,
            0,
            true,
            OpKind::TaskSet,
            encode_body(&cancel).expect("cancel"),
        ),
        make_op(
            25,
            70,
            0,
            false,
            OpKind::TaskSet,
            encode_body(&pos_a).expect("pos"),
        ),
        make_op(
            26,
            70,
            0,
            true,
            OpKind::TaskSet,
            encode_body(&pos_b).expect("pos"),
        ),
        make_op(
            27,
            80,
            0,
            false,
            OpKind::ProjectSet,
            encode_body(&archive).expect("archive"),
        ),
        set_label(
            &shared,
            TASK,
            "seed".to_owned(),
            LabelChange::Remove,
            meta(28, 10, false),
        )
        .expect("remove initial seed"),
    ]);
    let mid = fold(&ops).expect("mid view");
    ops.push(
        set_label(
            &mid,
            TASK,
            "ephemeral".to_owned(),
            LabelChange::Add,
            meta(29, 90, false),
        )
        .expect("add"),
    );
    let with_ephemeral = fold(&ops).expect("ephemeral view");
    ops.push(
        set_label(
            &with_ephemeral,
            TASK,
            "ephemeral".to_owned(),
            LabelChange::Remove,
            meta(30, 91, true),
        )
        .expect("observed remove"),
    );

    let merged = fold(&ops).expect("merged view");
    assert!(low_device < high_device);
    assert_eq!(merged.tasks[&TASK].title, "Device B");
    assert_eq!(merged.tasks[&TASK].notes.as_deref(), Some("Offline notes"));
    assert_eq!(merged.tasks[&TASK].status, TaskStatus::Cancelled);
    assert_eq!(merged.tasks[&TASK].started, Some(50));
    assert_eq!(merged.tasks[&TASK].completed, Some(60));
    assert!(merged.projects[&PROJECT].archived);
    assert!(!merged.tasks[&TASK].labels.contains("ephemeral"));
    let title_meta = &merged.task_meta[&(TASK, tracker_core::TaskField::Title)];
    assert!(
        title_meta
            .superseded
            .iter()
            .any(|v| v.value == tracker_core::FieldValue::Text("Device A".to_owned()))
    );
    assert!(
        tracker_core::rank(
            &merged,
            jiff::civil::date(2026, 12, 14),
            &tracker_core::RankFilter::default(),
        )
        .is_empty()
    );
    let mut explicit_view = merged;
    explicit_view
        .projects
        .get_mut(&PROJECT)
        .expect("project")
        .archived = false;
    explicit_view
        .projects
        .get_mut(&PROJECT)
        .expect("project")
        .ranking = tracker_core::RankingMode::Explicit;
    explicit_view.tasks.get_mut(&TASK).expect("task").status = TaskStatus::Pending;
    explicit_view
        .tasks
        .get_mut(&OTHER_TASK)
        .expect("other task")
        .status = TaskStatus::Pending;
    // Clear dependencies here so equal explicit_position tie-breaking by TaskId is tested cleanly.
    explicit_view.dependencies.clear();
    let explicit_ranked = tracker_core::rank(
        &explicit_view,
        jiff::civil::date(2026, 12, 14),
        &tracker_core::RankFilter::default(),
    );
    assert_eq!(
        explicit_ranked
            .iter()
            .map(|r| r.task.id)
            .collect::<Vec<_>>(),
        vec![TASK, OTHER_TASK]
    );
    let expected = fold(&ops).expect("rules case should fold");
    ops.extend_from_within(..);
    ops.reverse();
    assert_eq!(
        fold(&ops).expect("reordered rules case should fold"),
        expected
    );
}

fn apply_for_ops(ops: &[Op], change: &Change, index: usize) -> Op {
    let view = fold(ops).unwrap_or_default();
    let m = meta(index, change.wall_ms, change.device);
    match &change.kind {
        ChangeKind::Label(label, LabelChange::Remove) => {
            return set_label(&view, TASK, label.clone(), LabelChange::Remove, m)
                .expect("label remove");
        }
        ChangeKind::Dependency {
            reverse,
            add: false,
        } => {
            let (task, blocker) = if *reverse {
                (OTHER_TASK, TASK)
            } else {
                (TASK, OTHER_TASK)
            };
            return remove_dependency(&view, task, blocker, m).expect("dep remove");
        }
        _ => {}
    }
    change_op(index, change)
}

fn person(other: bool) -> AccountId {
    AccountId::from_bytes(if other { [21; 16] } else { [20; 16] })
}

fn change_op(index: usize, change: &Change) -> Op {
    let kind = match change.kind {
        ChangeKind::MemberSet { .. } => OpKind::MemberSet,
        ChangeKind::MemberInvite { .. } => OpKind::MemberInvite,
        ChangeKind::MemberRemove { .. } => OpKind::MemberRemove,
        ChangeKind::Label(_, _) => OpKind::TaskLabel,
        ChangeKind::Dependency { add, .. } => {
            if add {
                OpKind::DepAdd
            } else {
                OpKind::DepRemove
            }
        }
        _ => OpKind::TaskSet,
    };
    let body = match &change.kind {
        ChangeKind::Label(label, action) => encode_body(&TaskLabel {
            task: TASK,
            label: label.clone(),
            change: *action,
        }),
        ChangeKind::Dependency { reverse, .. } => encode_body(&Dependency {
            task: if *reverse { OTHER_TASK } else { TASK },
            blocker: if *reverse { TASK } else { OTHER_TASK },
        }),
        ChangeKind::MemberSet { other, name, left } => encode_body(&MemberSet {
            person: person(*other),
            name: name.clone(),
            left: *left,
        }),
        ChangeKind::MemberInvite { other, account } => encode_body(&MemberInvite {
            person: person(*other),
            account: SyncAccountId::from_bytes([*account; 32]),
        }),
        ChangeKind::MemberRemove { other } => encode_body(&MemberRemove {
            person: person(*other),
            account: SyncAccountId::from_bytes([9; 32]),
        }),
        change => {
            let mut set = TaskSet::new(TASK);
            match change {
                ChangeKind::Title(title) => set.title = Some(title.clone()),
                ChangeKind::Notes(notes) => set.notes = Some(notes.clone()),
                ChangeKind::Priority(priority) => set.priority = Some(*priority),
                ChangeKind::Status(status) => set.status = Some(*status),
                ChangeKind::ExplicitPosition(position) => {
                    set.explicit_position = Some(position.clone());
                }
                ChangeKind::Recurrence(rule) => {
                    set.recurrence = Some(match rule {
                        Some(rule) => RecurrenceChange::Set(rule.clone()),
                        None => RecurrenceChange::Clear,
                    });
                }
                ChangeKind::OccurrenceCreated(present) => {
                    if *present {
                        set.occurrence_created = Some(OTHER_TASK);
                    }
                }
                ChangeKind::Label(_, _)
                | ChangeKind::Dependency { .. }
                | ChangeKind::MemberSet { .. }
                | ChangeKind::MemberInvite { .. }
                | ChangeKind::MemberRemove { .. } => {
                    unreachable!("labels, dependencies and members have separate payloads")
                }
            }
            encode_body(&set)
        }
    }
    .unwrap_or_else(|error| panic!("change should encode: {error}"));
    make_op(
        index,
        change.wall_ms,
        change.counter,
        change.device,
        kind,
        body,
    )
}

proptest! {
    #[test]
    fn shuffled_and_duplicated_ops_converge(
        changes in prop::collection::vec(change_strategy(), 0..40),
        seed in any::<u64>(),
        duplicate_count in 0usize..20,
    ) {
        let mut ops = base_ops();
        let other_task = TaskCreate {
number: None,
            task: OTHER_TASK,
            title: "Other".to_owned(),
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
            recurrence: Some(RecurrenceRule::EveryNDays { days: 7 }),
        };
        ops.push(make_op(
            2,
            1,
            1,
            false,
            OpKind::TaskCreate,
            encode_body(&other_task).expect("other task should encode"),
        ));
        for (index, change) in changes.iter().enumerate() {
            let next = apply_for_ops(&ops, change, index + 3);
            ops.push(next);
        }
        ops.extend(
            observed_remove_race(30)
                .into_iter()
                .skip(3)
                .enumerate()
                .map(|(i, mut op)| {
                    op.id = id(10_000 + i);
                    op
                }),
        );
        let expected = fold(&ops).expect("original operation set should fold");

        let mut shuffled: Vec<_> = ops.iter().cloned().chain(ops.clone()).collect();
        let mut rng = StdRng::seed_from_u64(seed);
        shuffled.shuffle(&mut rng);
        for _ in 0..duplicate_count {
            let index = rng.random_range(0..shuffled.len());
            let duplicate = shuffled[index].clone();
            shuffled.push(duplicate);
        }
        shuffled.shuffle(&mut rng);

        let actual = fold(&shuffled).expect("shuffled operation set should fold");
        prop_assert_eq!(actual, expected);
    }
}

proptest! {
    #[test]
    fn concurrent_dependency_cycles_converge_and_drop_the_highest_hlc_edge(
        first_wall_ms in 2u64..1_000,
        hlc_delta in 1u64..1_000,
        seed in any::<u64>(),
        duplicate_count in 0usize..20,
    ) {
        let mut ops = base_ops();
        let other_task = TaskCreate {
number: None,
            task: OTHER_TASK,
            title: "Other".to_owned(),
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
        };
        ops.push(make_op(
            100,
            1,
            1,
            false,
            OpKind::TaskCreate,
            encode_body(&other_task).expect("other task should encode"),
        ));
        ops.push(make_op(
            101,
            first_wall_ms,
            0,
            false,
            OpKind::DepAdd,
            encode_body(&Dependency {
                task: TASK,
                blocker: OTHER_TASK,
            })
            .expect("first dependency should encode"),
        ));
        ops.push(make_op(
            102,
            first_wall_ms + hlc_delta,
            0,
            true,
            OpKind::DepAdd,
            encode_body(&Dependency {
                task: OTHER_TASK,
                blocker: TASK,
            })
            .expect("highest dependency should encode"),
        ));

        let expected = fold(&ops).expect("concurrent cycle should fold");
        prop_assert!(expected.dependencies[&(TASK, OTHER_TASK)].is_present());
        let dropped = &expected.dependencies[&(OTHER_TASK, TASK)];
        prop_assert!(!dropped.is_present());
        prop_assert!(dropped.is_dropped());
        prop_assert_eq!(dropped.dropped.first().expect("dropped stamp").hlc, ops[4].hlc);

        let mut rng = StdRng::seed_from_u64(seed);
        ops.shuffle(&mut rng);
        for _ in 0..duplicate_count {
            let index = rng.random_range(0..ops.len());
            let duplicate = ops[index].clone();
            ops.push(duplicate);
        }
        ops.shuffle(&mut rng);

        let actual = fold(&ops).expect("shuffled concurrent cycle should fold");
        prop_assert_eq!(actual, expected);
    }
}
