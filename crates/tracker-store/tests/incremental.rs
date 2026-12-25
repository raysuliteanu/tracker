//! View tables are updated from the ops that a change affects. The result must
//! be what a rebuild from the whole log gives, whatever order ops arrive in.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use proptest::prelude::*;
use rusqlite::types::Value;
use serde::Serialize;
use tracker_core::{
    AccountId, ActorId, Dependency, DeviceId, Hlc, LabelChange, Op, OpId, OpKind, ProjectCreate,
    ProjectId, ProjectSet, TaskCreate, TaskId, TaskLabel, TaskSet, TaskStatus, encode_body, fold,
};
use tracker_store::{Origin, Store};

/// The wire form of a version 2 label or dependency removal.
#[derive(Serialize)]
struct ObservedRemove<T> {
    target: T,
    observed_adds: BTreeSet<OpId>,
}

fn op_id(index: usize) -> OpId {
    OpId::from_bytes((index as u128 + 1).to_be_bytes())
}

fn task_id(task: u8) -> TaskId {
    TaskId::from_bytes([task + 10; 16])
}

fn op(index: usize, wall_ms: u64, project: u8, kind: OpKind, body: Vec<u8>) -> Op {
    let device = DeviceId::from_bytes([1; 16]);
    Op {
        id: op_id(index),
        device,
        actor: ActorId::from_bytes([3; 16]),
        hlc: Hlc::new(wall_ms, 0, device),
        project: ProjectId::from_bytes([project + 1; 16]),
        kind,
        kind_ver: 1,
        body,
    }
}

fn task_create(task: u8, title: &str) -> Vec<u8> {
    encode_body(&TaskCreate {
        number: Some(u32::from(task) + 1),
        task: task_id(task),
        title: title.to_owned(),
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
        recurrence: None,
    })
    .expect("task should encode")
}

fn project_create(name: &str) -> Vec<u8> {
    encode_body(&ProjectCreate {
        name: name.to_owned(),
        owner: AccountId::from_bytes([3; 16]),
        key: Some(name.to_uppercase()),
    })
    .expect("project should encode")
}

#[derive(Debug, Clone)]
enum Change {
    ProjectCreate(String),
    ProjectSet(String),
    Create(u8, String),
    Title(u8, String),
    Status(u8, TaskStatus),
    Number(u8, u32),
    Occurrence(u8, u8),
    Label(u8, bool),
    ObservedLabelRemove(u8, BTreeSet<usize>),
    Dependency(u8, u8, bool),
    ObservedDependencyRemove(u8, u8, BTreeSet<usize>),
    BrokenBody,
    NewerVersion(u8),
}

fn change() -> impl Strategy<Value = Change> {
    let task = || 0u8..6;
    let name = || "[a-c]{1,3}";
    let observed = || prop::collection::btree_set(0usize..40, 0..6);
    prop_oneof![
        1 => name().prop_map(Change::ProjectCreate),
        1 => name().prop_map(Change::ProjectSet),
        6 => (task(), name()).prop_map(|(task, title)| Change::Create(task, title)),
        2 => (task(), name()).prop_map(|(task, title)| Change::Title(task, title)),
        3 => (task(), prop_oneof![
            Just(TaskStatus::Pending),
            Just(TaskStatus::Active),
            Just(TaskStatus::Done),
        ]).prop_map(|(task, status)| Change::Status(task, status)),
        1 => (task(), 1u32..9).prop_map(|(task, number)| Change::Number(task, number)),
        4 => (task(), task()).prop_map(|(task, next)| Change::Occurrence(task, next)),
        2 => (task(), any::<bool>()).prop_map(|(task, add)| Change::Label(task, add)),
        1 => (task(), observed()).prop_map(|(task, ops)| Change::ObservedLabelRemove(task, ops)),
        5 => (task(), task(), prop::bool::weighted(0.8))
            .prop_map(|(task, blocker, add)| Change::Dependency(task, blocker, add)),
        1 => (task(), task(), observed())
            .prop_map(|(task, blocker, ops)| Change::ObservedDependencyRemove(task, blocker, ops)),
        1 => Just(Change::BrokenBody),
        1 => task().prop_map(Change::NewerVersion),
    ]
}

fn encode<T: Serialize>(body: &T) -> Vec<u8> {
    encode_body(body).expect("body should encode")
}

fn change_op(index: usize, wall_ms: u64, project: u8, change: Change) -> Op {
    let set = |task, edit: &dyn Fn(&mut TaskSet)| {
        let mut body = TaskSet::new(task_id(task));
        edit(&mut body);
        (OpKind::TaskSet, 1, encode(&body))
    };
    let label = |task, change| TaskLabel {
        task: task_id(task),
        label: "seed".to_owned(),
        change,
    };
    let dependency = |task, blocker| Dependency {
        task: task_id(task),
        blocker: task_id(blocker),
    };
    let observe = |ops: BTreeSet<usize>| ops.into_iter().map(op_id).collect();
    let (kind, kind_ver, body) = match change {
        Change::ProjectCreate(name) => (OpKind::ProjectCreate, 1, project_create(&name)),
        Change::ProjectSet(name) => {
            let body = ProjectSet {
                key: Some(name.to_uppercase()),
                name: Some(name),
                ..ProjectSet::default()
            };
            (OpKind::ProjectSet, 1, encode(&body))
        }
        Change::Create(task, title) => (OpKind::TaskCreate, 1, task_create(task, &title)),
        Change::Title(task, title) => set(task, &|body| body.title = Some(title.clone())),
        Change::Status(task, status) => set(task, &|body| body.status = Some(status)),
        Change::Number(task, number) => set(task, &|body| body.number = Some(number)),
        Change::Occurrence(task, next) => {
            set(task, &|body| body.occurrence_created = Some(task_id(next)))
        }
        Change::Label(task, true) => (OpKind::TaskLabel, 1, encode(&label(task, LabelChange::Add))),
        Change::Label(task, false) => (
            OpKind::TaskLabel,
            1,
            encode(&label(task, LabelChange::Remove)),
        ),
        Change::ObservedLabelRemove(task, ops) => (
            OpKind::TaskLabel,
            2,
            encode(&ObservedRemove {
                target: label(task, LabelChange::Remove),
                observed_adds: observe(ops),
            }),
        ),
        Change::Dependency(task, blocker, true) => {
            (OpKind::DepAdd, 1, encode(&dependency(task, blocker)))
        }
        Change::Dependency(task, blocker, false) => {
            (OpKind::DepRemove, 1, encode(&dependency(task, blocker)))
        }
        Change::ObservedDependencyRemove(task, blocker, ops) => (
            OpKind::DepRemove,
            2,
            encode(&ObservedRemove {
                target: dependency(task, blocker),
                observed_adds: observe(ops),
            }),
        ),
        Change::BrokenBody => (OpKind::TaskSet, 1, vec![0xff]),
        Change::NewerVersion(task) => (OpKind::TaskCreate, 9, task_create(task, "newer")),
    };
    Op {
        kind_ver,
        ..op(index, wall_ms, project, kind, body)
    }
}

fn arriving_ops() -> impl Strategy<Value = Vec<Op>> {
    // Few distinct times, so ops often arrive late and often tie.
    prop::collection::vec((1u64..30, prop::bool::weighted(0.15), change()), 1..40).prop_map(
        |changes| {
            changes
                .into_iter()
                .enumerate()
                .map(|(index, (wall_ms, other_project, change))| {
                    change_op(index, wall_ms, u8::from(other_project), change)
                })
                .collect()
        },
    )
}

/// Every row of every derived table, in a stable order.
fn derived_rows(store: &Store) -> Vec<(String, Vec<Vec<Value>>)> {
    [
        "projects",
        "tasks",
        "task_labels",
        "task_deps",
        "field_meta",
        "former_names",
        "task_fts",
        "op_entities",
        "people",
        "person_meta",
    ]
    .into_iter()
    .map(|table| {
        let mut statement = store
            .connection()
            .prepare(&format!("SELECT * FROM {table}"))
            .expect("table should exist");
        let width = statement.column_count();
        let mut rows = statement
            .query_map([], |row| (0..width).map(|at| row.get(at)).collect())
            .expect("table should be readable")
            .collect::<Result<Vec<Vec<Value>>, _>>()
            .expect("rows should be readable");
        rows.sort_by_key(|row| format!("{row:?}"));
        (table.to_owned(), rows)
    })
    .collect()
}

fn receive(store: &mut Store, op: &Op) {
    store
        .append_op(op, Origin::Remote, 1)
        .expect("op should append");
    store.apply_op(op).expect("op should apply");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn ops_in_any_arrival_order_give_the_same_view_as_a_rebuild(ops in arriving_ops()) {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        for (index, op) in ops.iter().enumerate() {
            receive(&mut store, op);
            prop_assert_eq!(
                store.load_view().expect("view should load"),
                fold(&ops[..=index]).expect("ops should fold")
            );
        }

        let incremental = derived_rows(&store);
        store.rebuild().expect("view should rebuild");
        prop_assert_eq!(incremental, derived_rows(&store));
    }
}

#[test]
fn a_change_writes_only_the_rows_that_it_affects() {
    let temp = tempfile::tempdir().expect("temp directory");
    let mut store = Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
    let mut ops = vec![op(0, 1, 0, OpKind::ProjectCreate, project_create("home"))];
    ops.extend((0..100).map(|task| {
        op(
            usize::from(task) + 1,
            u64::from(task) + 2,
            0,
            OpKind::TaskCreate,
            task_create(task, "task"),
        )
    }));
    for op in &ops {
        store.commit_local(op, 1).expect("op should commit");
    }

    let before = store.connection().total_changes();
    let late = change_op(200, 50, 0, Change::Title(7, "late".to_owned()));
    receive(&mut store, &late);
    let written = store.connection().total_changes() - before;

    assert_eq!(
        store.load_view().expect("view").tasks[&task_id(7)].title,
        "late"
    );
    assert!(written < 100, "one edit wrote {written} rows");
}

#[test]
fn a_store_from_before_the_entity_index_is_indexed_when_it_opens() {
    let temp = tempfile::tempdir().expect("temp directory");
    let path = temp.path().join("tracker.sqlite3");
    let mut store = Store::open(&path).expect("store should open");
    let mut ops = vec![
        op(0, 1, 0, OpKind::ProjectCreate, project_create("home")),
        op(1, 2, 0, OpKind::TaskCreate, task_create(0, "task")),
    ];
    for op in &ops {
        store.commit_local(op, 1).expect("op should commit");
    }
    store
        .connection()
        .execute_batch(
            "DROP TABLE op_entities;
             DROP TABLE sync_enrollment;
             DROP TABLE sync_streams;
             DROP TABLE sync_keyring;
             DROP TABLE sync_rejected;
             DROP TABLE sync_quarantine;
             DROP TABLE accepted_future;
             DROP TABLE sync_status;
             DROP TABLE people;
             DROP TABLE person_meta;
             DROP TABLE sync_shared_projects;
             DROP TABLE sync_roster_members;
             DROP TABLE sync_roster_entries;
             DROP TABLE sync_roster_proposals;
             DROP TABLE sync_kept_envelopes;
             DROP TABLE sync_signers;
             DROP TABLE sync_key_bundle_keys;
             DROP TABLE sync_key_bundles;
             DROP TABLE sync_devices;
             DROP TABLE sync_outgoing_invitations;
             DROP TABLE sync_incoming_invitations;
             DROP TABLE project_aliases;
             DROP TABLE sync_roster_added_again;
             DROP TABLE sync_roster_removals;
             DROP TABLE sync_roster_cuts;
             DROP TABLE sync_cut_digests;
             DROP TABLE sync_removal_reports;
             DROP TABLE sync_outgoing_removals;
             DROP TABLE sync_outgoing_key_updates;
             DROP TABLE sync_cut_rejected;
             DROP TABLE sync_device_cut_digests;
             DROP TABLE sync_roster_device_cuts;
             DROP TABLE sync_device_names;
             DROP TABLE sync_device_change_intents;
             DROP TABLE sync_device_removal_reports;
             DROP TABLE sync_device_manifest_digests;
             DROP TABLE sync_device_list_proposals;
             DROP TABLE sync_device_list_entries;
             DROP TABLE sync_device_lists;
             DROP TABLE sync_envelope_digests;
             DROP TABLE sync_envelope_digest_reads;
             DROP TABLE sync_own_envelopes;
             ALTER TABLE tasks DROP COLUMN creator;
             CREATE TABLE sync_state (stream TEXT PRIMARY KEY);
             CREATE TABLE outbox_old AS SELECT op_id, created_at FROM outbox;
             DROP TABLE outbox;
             ALTER TABLE outbox_old RENAME TO outbox;
             PRAGMA user_version = 11;",
        )
        .expect("store should look like version 11");
    drop(store);

    let mut store = Store::open(&path).expect("older store should open");
    ops.push(change_op(2, 3, 0, Change::Title(0, "new".to_owned())));
    receive(&mut store, &ops[2]);

    assert_eq!(
        store.load_view().expect("view should load"),
        fold(&ops).expect("ops should fold")
    );
}
