use std::collections::BTreeSet;

use proptest::prelude::*;
use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom};
use tracker_core::{
    AccountId, ActorId, Dependency, DeviceId, Hlc, LabelChange, Op, OpId, OpKind, Priority,
    ProjectCreate, ProjectId, RecurrenceChange, RecurrenceRule, TaskCreate, TaskId, TaskLabel,
    TaskSet, TaskStatus, Weekday, encode_body, fold,
};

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
    Dependency { reverse: bool, add: bool },
    Recurrence(Option<RecurrenceRule>),
    OccurrenceCreated(bool),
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
        name: "Inbox".to_owned(),
        owner: AccountId::from_bytes([3; 16]),
    };
    let task = TaskCreate {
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

fn change_op(index: usize, change: &Change) -> Op {
    let kind = match change.kind {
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
                ChangeKind::Label(_, _) | ChangeKind::Dependency { .. } => {
                    unreachable!("labels and dependencies have separate payloads")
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
        ops.extend(changes.iter().enumerate().map(|(index, change)| change_op(index + 3, change)));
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
        prop_assert_eq!(dropped.dropped.expect("dropped stamp").hlc, ops[4].hlc);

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
