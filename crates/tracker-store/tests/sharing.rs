//! What the store keeps for sharing: rosters, shared projects, kept envelopes,
//! signers, key bundles, devices, invitations, aliases and the people view.

#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use tracker_core::{
    AccountId, ActorId, DeviceId, Hlc, MemberInvite, MemberSet, Op, OpId, OpKind, ProjectCreate,
    ProjectId, SyncAccountId, TaskCreate, TaskId, TaskStatus, encode_body, fold,
};
use tracker_store::{
    DeviceRecord, Enrollment, EnrollmentState, Error, IncomingInvitation, IncomingState,
    InvitationStep, KeyBundleRecord, OutgoingInvitation, Pulled, PulledRecord, RosterEntryRecord,
    RosterMember, RosterRecord, SharedPerson, SharedProject, SharedRole, Signer, Store,
    StreamCursor, StreamKind,
};

const OWNER: SyncAccountId = SyncAccountId::from_bytes([40; 32]);
const DANA_ACCOUNT: SyncAccountId = SyncAccountId::from_bytes([31; 32]);
const RAY: AccountId = AccountId::from_bytes([3; 16]);
const DANA: AccountId = AccountId::from_bytes([30; 16]);
const PROJECT: ProjectId = ProjectId::from_bytes([7; 16]);
const STREAM: [u8; 32] = [60; 32];

fn store() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    (home, store)
}

fn op(index: u8, kind: OpKind, body: Vec<u8>) -> Op {
    let device = DeviceId::from_bytes([1; 16]);
    Op {
        id: OpId::from_bytes([index; 16]),
        device,
        actor: ActorId::from_bytes([3; 16]),
        hlc: Hlc::new(1_000 + u64::from(index), 0, device),
        project: PROJECT,
        kind,
        kind_ver: 1,
        body,
    }
}

fn project_create() -> Op {
    op(
        1,
        OpKind::ProjectCreate,
        encode_body(&ProjectCreate {
            name: "YouTube channel".to_owned(),
            owner: RAY,
            key: Some("YT".to_owned()),
        })
        .expect("project"),
    )
}

fn task_create(index: u8) -> Op {
    op(
        index,
        OpKind::TaskCreate,
        encode_body(&TaskCreate {
            number: Some(u32::from(index)),
            task: TaskId::from_bytes([index; 16]),
            title: "Cut the trailer".to_owned(),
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
        })
        .expect("task"),
    )
}

fn member_invite(index: u8) -> Op {
    op(
        index,
        OpKind::MemberInvite,
        encode_body(&MemberInvite {
            person: DANA,
            account: DANA_ACCOUNT,
        })
        .expect("invite"),
    )
}

fn member_set(index: u8, name: &str, left: Option<bool>) -> Op {
    let mut op = op(
        index,
        OpKind::MemberSet,
        encode_body(&MemberSet {
            person: DANA,
            name: Some(name.to_owned()),
            left,
        })
        .expect("member.set"),
    );
    op.actor = ActorId::from_bytes([30; 16]);
    op
}

fn owner_entry() -> RosterEntryRecord {
    RosterEntryRecord {
        index: 1,
        record: RosterRecord::Owner {
            account_key: [41; 32],
            person: RAY,
            epoch: 2,
        },
        entry: r#"{"index":1}"#.to_owned(),
    }
}

fn add_entry(index: u64, account: u8, person: AccountId) -> RosterEntryRecord {
    RosterEntryRecord {
        index,
        record: RosterRecord::Add {
            account: SyncAccountId::from_bytes([account; 32]),
            account_key: [account + 1; 32],
            person,
            epoch: 2,
        },
        entry: format!(r#"{{"index":{index}}}"#),
    }
}

fn shared(role: SharedRole) -> SharedProject {
    SharedProject {
        project: PROJECT,
        stream: STREAM,
        owner: OWNER,
        owner_key: [41; 32],
        role,
    }
}

fn enroll(store: &Store) {
    store
        .begin_enrollment(&Enrollment {
            relay: "https://relay.example".to_owned(),
            account_id: *OWNER.as_bytes(),
            account_key: [41; 32],
            keyring_stream: [42; 32],
            device_key: [43; 32],
            certificate: [44; 64],
            secret_backend: "file".to_owned(),
            state: EnrollmentState::Registering,
        })
        .expect("enroll");
    store.complete_enrollment().expect("complete");
}

fn cursor(seq: u64) -> StreamCursor {
    StreamCursor {
        stream: STREAM,
        kind: StreamKind::Project,
        seq,
        op: Some([61; 32]),
    }
}

fn pulled(seq: u64, op: Op, signer: Option<Signer>) -> PulledRecord {
    PulledRecord {
        seq,
        envelope: format!(r#"{{"seq":{seq}}}"#),
        content: Pulled::Op(op),
        signer,
        digest: None,
    }
}

fn raw(store: &Store, sql: &str) -> rusqlite::Result<usize> {
    store.connection().execute(sql, [])
}

#[test]
fn a_store_written_by_version_20_migrates_with_its_data() {
    let home = tempfile::tempdir().expect("temp directory");
    let path = home.path().join("tracker.sqlite3");
    std::fs::write(&path, include_bytes!("fixtures/v20.sqlite3")).expect("fixture");

    let store = Store::open(&path).expect("a version 20 store should open");

    let version: u32 = store
        .connection()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("version");
    assert_eq!(version, Store::SCHEMA_VERSION);
    let ops = store.all_ops().expect("ops");
    assert_eq!(ops.len(), 6, "the log is unchanged");
    let view = store.load_view().expect("view");
    assert_eq!(view, fold(&ops).expect("fold"));
    let dana = &view.people[&(PROJECT, DANA)];
    assert_eq!(dana.name.as_deref(), Some("Dana"));
    assert_eq!(
        dana.invited.map(|invited| invited.account),
        Some(DANA_ACCOUNT)
    );
    assert!(dana.accepted.is_some());
    assert_eq!(view.tasks.len(), 2);
    assert_eq!(store.outbox().expect("outbox").len(), 4);
    assert_eq!(store.keyring_entries().expect("keyring").len(), 2);
    assert_eq!(store.quarantined().expect("quarantine").len(), 1);
    assert_eq!(store.rejected_records().expect("rejected").len(), 1);
    assert_eq!(store.account_inbox().expect("inbox"), Some(PROJECT));
    assert_eq!(
        store.sync_status().expect("status").last_success,
        Some(4_000)
    );
    assert_eq!(store.op_signer(ops[0].id).expect("signer"), None);
    assert!(store.shared_projects().expect("shared").is_empty());
}

#[test]
fn a_rebuild_reproduces_the_people_view_from_the_log() {
    let (_home, mut store) = store();
    let ops = [
        project_create(),
        member_invite(2),
        member_set(3, "Dana", None),
        member_set(4, "Dana B", Some(true)),
    ];
    for op in &ops {
        store.commit_local(op, 1).expect("commit");
    }
    let expected = fold(&ops).expect("fold");
    assert_eq!(store.load_view().expect("view"), expected);
    assert_eq!(
        expected.people[&(PROJECT, DANA)].name.as_deref(),
        Some("Dana B")
    );

    raw(&store, "DELETE FROM people").expect("damage people");
    raw(&store, "DELETE FROM person_meta").expect("damage person meta");
    store.rebuild().expect("rebuild");

    assert_eq!(store.load_view().expect("rebuilt view"), expected);
    let people: i64 = store
        .connection()
        .query_row("SELECT COUNT(*) FROM people", [], |row| row.get(0))
        .expect("count");
    assert_eq!(people, 1);
}

#[test]
fn a_member_op_that_arrives_late_refolds_only_its_project() {
    let (_home, mut store) = store();
    let ops = [
        project_create(),
        task_create(2),
        member_set(3, "Dana", None),
    ];
    store.commit_local(&ops[0], 1).expect("project");
    store.commit_local(&ops[1], 1).expect("task");
    let page = store
        .apply_pulled(&[pulled(1, ops[2].clone(), None)], 1, &cursor(1))
        .expect("pull");
    assert_eq!(page.appended, 1);
    assert_eq!(store.load_view().expect("view"), fold(&ops).expect("fold"));
}

#[test]
fn roster_entries_round_trip_with_their_members() {
    let (_home, store) = store();
    assert_eq!(store.roster_head(OWNER, &STREAM).expect("head"), 0);
    assert_eq!(store.roster_epoch(OWNER, &STREAM).expect("epoch"), None);

    let entries = [owner_entry(), add_entry(2, 31, DANA)];
    store
        .commit_roster_entries(OWNER, &STREAM, &entries)
        .expect("commit");

    assert_eq!(
        store.roster_entries(OWNER, &STREAM).expect("entries"),
        entries
    );
    assert_eq!(store.roster_head(OWNER, &STREAM).expect("head"), 2);
    assert_eq!(store.roster_epoch(OWNER, &STREAM).expect("epoch"), Some(2));
    assert_eq!(
        store.roster_members(OWNER, &STREAM).expect("members"),
        [
            RosterMember {
                account: OWNER,
                account_key: [41; 32],
                person: RAY,
                from_epoch: 1,
                index: 1,
            },
            RosterMember {
                account: DANA_ACCOUNT,
                account_key: [32; 32],
                person: DANA,
                from_epoch: 2,
                index: 2,
            },
        ]
    );
    assert!(
        store
            .roster_entries(OWNER, &[61; 32])
            .expect("other roster")
            .is_empty()
    );
}

#[test]
fn the_people_of_shared_projects_come_from_their_stored_rosters() {
    let (_home, store) = store();
    store
        .commit_roster_entries(OWNER, &STREAM, &[owner_entry(), add_entry(2, 31, DANA)])
        .expect("commit");
    // A roster whose project the keyring does not map is not shared here.
    store
        .commit_roster_entries(OWNER, &[61; 32], &[owner_entry()])
        .expect("other roster");
    assert!(store.shared_people().expect("none").is_empty());

    store
        .replace_shared_projects(&[shared(SharedRole::Joined { left: false })])
        .expect("replace");

    assert_eq!(
        store.shared_people().expect("people"),
        [
            SharedPerson {
                project: PROJECT,
                account: OWNER,
                person: RAY,
                is_owner: true,
            },
            SharedPerson {
                project: PROJECT,
                account: DANA_ACCOUNT,
                person: DANA,
                is_owner: false,
            },
        ]
    );
}

#[test]
fn a_roster_grows_only_by_the_next_entry() {
    let (_home, store) = store();
    store
        .commit_roster_entries(OWNER, &STREAM, &[owner_entry()])
        .expect("first");

    // The same entry again is harmless.
    store
        .commit_roster_entries(OWNER, &STREAM, &[owner_entry(), add_entry(2, 31, DANA)])
        .expect("replay and extend");
    // A different entry at a verified index is refused.
    let mut forged = add_entry(2, 50, AccountId::from_bytes([50; 16]));
    forged.entry = "{}".to_owned();
    assert!(matches!(
        store.commit_roster_entries(OWNER, &STREAM, &[forged]),
        Err(Error::RosterConflict(2))
    ));
    // A gap is refused.
    assert!(matches!(
        store.commit_roster_entries(
            OWNER,
            &STREAM,
            &[add_entry(4, 50, AccountId::from_bytes([50; 16]))]
        ),
        Err(Error::RosterGap {
            expected: 3,
            found: 4
        })
    ));
    assert_eq!(store.roster_head(OWNER, &STREAM).expect("head"), 2);
}

#[test]
fn a_roster_holds_each_account_and_person_once_and_the_owner_only_first() {
    let (_home, store) = store();
    store
        .commit_roster_entries(OWNER, &STREAM, &[owner_entry(), add_entry(2, 31, DANA)])
        .expect("roster");

    let same_person = add_entry(3, 50, DANA);
    assert!(
        store
            .commit_roster_entries(OWNER, &STREAM, &[same_person])
            .is_err()
    );
    let same_account = add_entry(3, 31, AccountId::from_bytes([50; 16]));
    assert!(
        store
            .commit_roster_entries(OWNER, &STREAM, &[same_account])
            .is_err()
    );
    let owner_person = add_entry(3, 50, RAY);
    assert!(
        store
            .commit_roster_entries(OWNER, &STREAM, &[owner_person])
            .is_err()
    );
    let mut second_owner = owner_entry();
    second_owner.index = 3;
    assert!(
        store
            .commit_roster_entries(OWNER, &STREAM, &[second_owner])
            .is_err()
    );
    // A failed commit leaves nothing behind.
    assert_eq!(store.roster_head(OWNER, &STREAM).expect("head"), 2);

    let (_other_home, other) = self::store();
    assert!(
        other
            .commit_roster_entries(OWNER, &STREAM, &[add_entry(1, 31, DANA)])
            .is_err(),
        "entry 1 names the owner"
    );
}

#[test]
fn a_roster_proposal_waits_until_an_entry_takes_its_index() {
    let (_home, store) = store();
    store
        .propose_roster_entry(OWNER, &STREAM, 1, r#"{"proposed":1}"#)
        .expect("propose");
    assert_eq!(
        store.roster_proposal(OWNER, &STREAM).expect("proposal"),
        Some((1, r#"{"proposed":1}"#.to_owned()))
    );
    assert_eq!(
        store.roster_head(OWNER, &STREAM).expect("head"),
        0,
        "a proposal is not verified"
    );
    store
        .commit_roster_entries(OWNER, &STREAM, &[owner_entry()])
        .expect("commit");
    assert_eq!(
        store.roster_proposal(OWNER, &STREAM).expect("proposal"),
        None
    );
}

#[test]
fn shared_projects_are_replaced_from_the_keyring() {
    let (_home, store) = store();
    let joined = shared(SharedRole::Joined { left: true });
    let own = SharedProject {
        project: ProjectId::from_bytes([8; 16]),
        stream: [62; 32],
        role: SharedRole::Own,
        ..shared(SharedRole::Own)
    };
    store
        .replace_shared_projects(&[joined, own])
        .expect("replace");
    assert_eq!(
        store.shared_projects().expect("shared"),
        [joined, own],
        "in project order"
    );
    store.replace_shared_projects(&[own]).expect("replace");
    assert_eq!(store.shared_projects().expect("shared"), [own]);

    assert!(
        raw(
            &store,
            "UPDATE sync_shared_projects SET has_left = 1 WHERE role = 'own'"
        )
        .is_err(),
        "only a joined project can be left"
    );
    assert!(
        store
            .replace_shared_projects(&[
                own,
                SharedProject {
                    project: PROJECT,
                    ..own
                }
            ])
            .is_err(),
        "one stream per project"
    );
    assert_eq!(store.shared_projects().expect("shared"), [own]);
}

#[test]
fn pulled_ops_keep_their_signer_and_in_a_shared_project_their_envelope() {
    let (_home, mut store) = store();
    let signer = Signer {
        account: DANA_ACCOUNT,
        device: DeviceId::from_bytes([2; 16]),
    };
    let personal = StreamCursor {
        stream: [63; 32],
        ..cursor(1)
    };
    store
        .apply_pulled(&[pulled(1, project_create(), Some(signer))], 1, &personal)
        .expect("personal pull");
    assert_eq!(
        store.op_signer(project_create().id).expect("signer"),
        Some(signer)
    );
    assert_eq!(
        store.kept_envelope(project_create().id).expect("kept"),
        None,
        "a personal project keeps no envelope"
    );

    store
        .replace_shared_projects(&[shared(SharedRole::Joined { left: false })])
        .expect("shared");
    let mut future = task_create(3);
    future.hlc = Hlc::new(u64::MAX >> 2, 0, future.device);
    let page = store
        .apply_pulled(
            &[
                pulled(1, project_create(), Some(signer)),
                pulled(2, task_create(2), Some(signer)),
                PulledRecord {
                    seq: 3,
                    envelope: r#"{"seq":3}"#.to_owned(),
                    content: Pulled::Future(future.clone()),
                    signer: Some(signer),
                    digest: None,
                },
                PulledRecord {
                    seq: 4,
                    envelope: r#"{"seq":4}"#.to_owned(),
                    content: Pulled::Rejected("not applicable".to_owned()),
                    signer: Some(signer),
                    digest: None,
                },
            ],
            1,
            &cursor(4),
        )
        .expect("shared pull");
    assert_eq!((page.appended, page.quarantined, page.rejected), (1, 1, 1));
    assert_eq!(
        store.kept_envelopes(&STREAM).expect("kept"),
        [
            (project_create().id, r#"{"seq":1}"#.to_owned()),
            (task_create(2).id, r#"{"seq":2}"#.to_owned()),
            (future.id, r#"{"seq":3}"#.to_owned()),
        ]
    );
    assert_eq!(
        store.op_signer(task_create(2).id).expect("signer"),
        Some(signer)
    );
    assert_eq!(store.op_signer(future.id).expect("signer"), Some(signer));
}

#[test]
fn a_pulled_op_without_a_signer_cannot_reach_a_shared_stream() {
    let (_home, mut store) = store();
    store
        .replace_shared_projects(&[shared(SharedRole::Joined { left: false })])
        .expect("shared");
    let mut future = task_create(3);
    future.hlc = Hlc::new(u64::MAX >> 2, 0, future.device);
    for content in [Pulled::Op(project_create()), Pulled::Future(future)] {
        let record = PulledRecord {
            seq: 1,
            envelope: r#"{"seq":1}"#.to_owned(),
            content,
            signer: None,
            digest: None,
        };
        let error = store
            .apply_pulled(&[record], 1, &cursor(1))
            .expect_err("refused");
        assert!(matches!(error, Error::UnsignedSharedOp), "{error}");
    }
    assert!(store.all_ops().expect("ops").is_empty());
    assert!(store.quarantined().expect("held").is_empty());
    assert_eq!(store.stream_cursor(&STREAM).expect("cursor"), None);

    // A rejected record has no op to attribute, and a personal stream
    // needs no signer from the store.
    let rejected = PulledRecord {
        seq: 1,
        envelope: r#"{"seq":1}"#.to_owned(),
        content: Pulled::Rejected("not applicable".to_owned()),
        signer: None,
        digest: None,
    };
    store
        .apply_pulled(&[rejected], 1, &cursor(1))
        .expect("rejected");
    let personal = StreamCursor {
        stream: [63; 32],
        ..cursor(1)
    };
    store
        .apply_pulled(&[pulled(1, project_create(), None)], 1, &personal)
        .expect("personal");
}

#[test]
fn pushed_ops_of_a_shared_project_keep_their_envelope_and_this_device_as_signer() {
    let (_home, mut store) = store();
    let write = store.begin_write().expect("write");
    let (_, device) = write
        .ensure_identity(RAY, DeviceId::from_bytes([1; 16]))
        .expect("identity");
    write.commit().expect("commit");
    let ops = [project_create(), task_create(2)];
    for op in &ops {
        store.commit_local(op, 1).expect("commit");
    }
    enroll(&store);
    store
        .replace_shared_projects(&[shared(SharedRole::Own)])
        .expect("shared");
    store
        .set_outbox_envelope(ops[0].id, "sealed")
        .expect("envelope");

    store
        .acknowledge(&[ops[0].id, ops[1].id])
        .expect("acknowledge");

    assert!(store.outbox().expect("outbox").is_empty());
    assert_eq!(
        store.kept_envelopes(&STREAM).expect("kept"),
        [(ops[0].id, "sealed".to_owned())],
        "an op acknowledged without an envelope keeps none"
    );
    assert_eq!(
        store.op_signer(ops[0].id).expect("signer"),
        Some(Signer {
            account: OWNER,
            device
        })
    );
    assert_eq!(store.op_signer(ops[1].id).expect("signer"), None);

    // The relay's copy, pulled later, replaces the pushed one.
    store
        .apply_pulled(
            &[pulled(
                1,
                ops[0].clone(),
                Some(Signer {
                    account: OWNER,
                    device,
                }),
            )],
            1,
            &cursor(1),
        )
        .expect("pull");
    assert_eq!(
        store.kept_envelope(ops[0].id).expect("kept").as_deref(),
        Some(r#"{"seq":1}"#)
    );
}

const OTHER_STREAM: [u8; 32] = [62; 32];
const DANA_DEVICE: Signer = Signer {
    account: DANA_ACCOUNT,
    device: DeviceId::from_bytes([2; 16]),
};
const OWNER_DEVICE: Signer = Signer {
    account: OWNER,
    device: DeviceId::from_bytes([9; 16]),
};

/// Two shared projects, one per stream, as a member of both holds them.
fn two_shared_projects(store: &Store) {
    store
        .replace_shared_projects(&[
            shared(SharedRole::Joined { left: false }),
            SharedProject {
                project: ProjectId::from_bytes([8; 16]),
                stream: OTHER_STREAM,
                ..shared(SharedRole::Joined { left: false })
            },
        ])
        .expect("shared");
}

fn cursor_on(stream: [u8; 32], seq: u64) -> StreamCursor {
    StreamCursor {
        stream,
        ..cursor(seq)
    }
}

fn record(seq: u64, envelope: &str, content: Pulled, signer: Signer) -> PulledRecord {
    PulledRecord {
        seq,
        envelope: envelope.to_owned(),
        content,
        signer: Some(signer),
        digest: None,
    }
}

/// Another op under the ID of `task_create(2)`, with a clock far ahead.
fn forged_future() -> Op {
    let mut forged = task_create(2);
    forged.body = task_create(3).body;
    forged.hlc = Hlc::new(u64::MAX >> 2, 0, forged.device);
    forged
}

fn future(mut op: Op) -> Op {
    op.hlc = Hlc::new(u64::MAX >> 2, 0, op.device);
    op
}

/// What a pulled op's kept envelope and signer are, and where.
fn kept(store: &Store, op: OpId) -> (Option<Signer>, Option<String>, Vec<(OpId, String)>) {
    (
        store.op_signer(op).expect("signer"),
        store.kept_envelope(op).expect("kept"),
        store.kept_envelopes(&OTHER_STREAM).expect("other stream"),
    )
}

#[test]
fn a_held_op_under_the_id_of_a_logged_op_is_a_conflict_and_keeps_nothing() {
    let (_home, mut store) = store();
    two_shared_projects(&store);
    let x = task_create(2);
    store
        .apply_pulled(
            &[record(1, "x on S1", Pulled::Op(x.clone()), DANA_DEVICE)],
            1,
            &cursor(1),
        )
        .expect("pull S1");

    let page = store
        .apply_pulled(
            &[record(
                1,
                "forged on S2",
                Pulled::Future(forged_future()),
                OWNER_DEVICE,
            )],
            1,
            &cursor_on(OTHER_STREAM, 1),
        )
        .expect("pull S2");

    assert_eq!(
        (page.appended, page.quarantined, page.rejected),
        (0, 0, 1),
        "handled as a conflicting op ID"
    );
    assert_eq!(page.conflicts, [x.id]);
    assert_eq!(
        kept(&store, x.id),
        (Some(DANA_DEVICE), Some("x on S1".to_owned()), Vec::new())
    );
    assert_eq!(
        store.kept_envelopes(&STREAM).expect("kept"),
        [(x.id, "x on S1".to_owned())]
    );
    assert!(store.quarantined().expect("quarantine").is_empty());
    let rejected = store.rejected_records().expect("rejected");
    assert_eq!(
        rejected
            .iter()
            .map(|r| (r.stream, r.seq))
            .collect::<Vec<_>>(),
        [(OTHER_STREAM, 1)]
    );
    assert_eq!(store.all_ops().expect("ops"), [x]);
}

#[test]
fn an_op_under_the_id_of_a_held_op_is_a_conflict_and_keeps_nothing() {
    let (_home, mut store) = store();
    two_shared_projects(&store);
    let held = future(task_create(2));
    store
        .apply_pulled(
            &[record(
                1,
                "held on S1",
                Pulled::Future(held.clone()),
                DANA_DEVICE,
            )],
            1,
            &cursor(1),
        )
        .expect("pull S1");

    let mut different = task_create(2);
    different.body = task_create(3).body;
    let page = store
        .apply_pulled(
            &[
                record(
                    1,
                    "forged held on S2",
                    Pulled::Future(forged_future()),
                    OWNER_DEVICE,
                ),
                record(2, "forged on S2", Pulled::Op(different), OWNER_DEVICE),
            ],
            1,
            &cursor_on(OTHER_STREAM, 2),
        )
        .expect("pull S2");

    assert_eq!((page.appended, page.quarantined, page.rejected), (0, 0, 2));
    assert_eq!(page.conflicts, [held.id, held.id]);
    assert_eq!(
        kept(&store, held.id),
        (Some(DANA_DEVICE), Some("held on S1".to_owned()), Vec::new())
    );
    assert_eq!(store.quarantined().expect("quarantine"), [held]);
    assert!(store.all_ops().expect("ops").is_empty());
}

#[test]
fn a_held_op_that_arrives_again_unchanged_is_harmless() {
    let (_home, mut store) = store();
    two_shared_projects(&store);
    let held = future(task_create(2));
    for seq in 1..=2 {
        let page = store
            .apply_pulled(
                &[record(
                    seq,
                    &format!("held {seq}"),
                    Pulled::Future(held.clone()),
                    DANA_DEVICE,
                )],
                1,
                &cursor(seq),
            )
            .expect("pull");
        assert_eq!((page.rejected, page.conflicts.len()), (0, 0));
    }
    assert_eq!(
        kept(&store, held.id),
        (Some(DANA_DEVICE), Some("held 2".to_owned()), Vec::new()),
        "the relay's copy on the op's own stream replaces the kept one"
    );

    store.accept_quarantined().expect("accept");
    assert_eq!(store.all_ops().expect("ops"), std::slice::from_ref(&held));
    assert!(store.quarantined().expect("quarantine").is_empty());
    assert_eq!(store.op_signer(held.id).expect("signer"), Some(DANA_DEVICE));
}

#[test]
fn releasing_a_held_op_whose_id_the_log_holds_changes_neither_signer_nor_envelope() {
    let (_home, mut store) = store();
    two_shared_projects(&store);
    let x = task_create(2);
    store
        .apply_pulled(
            &[record(1, "x on S1", Pulled::Op(x.clone()), DANA_DEVICE)],
            1,
            &cursor(1),
        )
        .expect("pull S1");
    // Only a store written before the hold compared IDs can hold this.
    store
        .connection()
        .execute(
            "INSERT INTO sync_quarantine (stream, seq, op_id, wall_ms, op)
             VALUES (?1, 1, ?2, 1, ?3)",
            rusqlite::params![
                OTHER_STREAM,
                x.id.to_string(),
                forged_future().to_cbor().expect("cbor")
            ],
        )
        .expect("held");

    assert_eq!(store.accept_quarantined().expect("accept"), 1);

    assert_eq!(store.all_ops().expect("ops"), std::slice::from_ref(&x));
    assert!(store.quarantined().expect("quarantine").is_empty());
    assert_eq!(
        kept(&store, x.id),
        (Some(DANA_DEVICE), Some("x on S1".to_owned()), Vec::new())
    );
}

#[test]
fn the_same_op_again_on_its_stream_replaces_the_signer_only_within_its_account() {
    let (_home, mut store) = store();
    two_shared_projects(&store);
    let x = task_create(2);
    let other_device = Signer {
        device: DeviceId::from_bytes([5; 16]),
        ..DANA_DEVICE
    };
    store
        .apply_pulled(
            &[record(1, "x 1", Pulled::Op(x.clone()), DANA_DEVICE)],
            1,
            &cursor(1),
        )
        .expect("first");

    // After the relay lost data, another device of the account uploaded it.
    let page = store
        .apply_pulled(
            &[record(2, "x 2", Pulled::Op(x.clone()), other_device)],
            1,
            &cursor(2),
        )
        .expect("second");
    assert_eq!((page.rejected, page.conflicts.len()), (0, 0));
    assert_eq!(
        kept(&store, x.id),
        (Some(other_device), Some("x 2".to_owned()), Vec::new()),
        "the kept envelope and its signer stay together"
    );

    // Another account's envelope displaces nothing.
    let page = store
        .apply_pulled(
            &[record(3, "x 3", Pulled::Op(x.clone()), OWNER_DEVICE)],
            1,
            &cursor(3),
        )
        .expect("third");
    assert_eq!((page.appended, page.rejected), (0, 1));
    assert_eq!(page.conflicts, [x.id]);
    assert_eq!(
        kept(&store, x.id),
        (Some(other_device), Some("x 2".to_owned()), Vec::new())
    );
}

#[test]
fn the_same_op_on_another_stream_does_not_move_its_kept_envelope() {
    let (_home, mut store) = store();
    two_shared_projects(&store);
    let x = task_create(2);
    store
        .apply_pulled(
            &[record(1, "x on S1", Pulled::Op(x.clone()), DANA_DEVICE)],
            1,
            &cursor(1),
        )
        .expect("pull S1");

    let page = store
        .apply_pulled(
            &[
                record(1, "x on S2", Pulled::Op(x.clone()), DANA_DEVICE),
                record(
                    2,
                    "x on S2 by another device",
                    Pulled::Op(x.clone()),
                    Signer {
                        device: DeviceId::from_bytes([5; 16]),
                        ..DANA_DEVICE
                    },
                ),
            ],
            1,
            &cursor_on(OTHER_STREAM, 2),
        )
        .expect("pull S2");

    assert_eq!(page.appended, 0);
    assert_eq!(
        kept(&store, x.id),
        (Some(DANA_DEVICE), Some("x on S1".to_owned()), Vec::new())
    );
    assert_eq!(store.all_ops().expect("ops"), [x]);
}

#[test]
fn a_key_bundle_only_grows() {
    let (_home, store) = store();
    let bundle = KeyBundleRecord {
        account: DANA_ACCOUNT,
        account_key: [32; 32],
        person: DANA,
        keys: BTreeMap::from([(1, vec![9; 1216])]),
    };
    assert_eq!(store.key_bundle(DANA_ACCOUNT).expect("bundle"), None);
    store.store_key_bundle(&bundle).expect("first");
    store.store_key_bundle(&bundle).expect("same again");
    let mut grown = bundle.clone();
    grown.keys.insert(7, vec![8; 100]);
    store.store_key_bundle(&grown).expect("grown");
    assert_eq!(
        store.key_bundle(DANA_ACCOUNT).expect("bundle"),
        Some(grown.clone())
    );

    for shrunk in [
        bundle.clone(),
        KeyBundleRecord {
            keys: BTreeMap::from([(1, vec![7; 1216]), (7, vec![8; 100])]),
            ..grown.clone()
        },
        KeyBundleRecord {
            person: RAY,
            ..grown.clone()
        },
    ] {
        assert!(matches!(
            store.store_key_bundle(&shrunk),
            Err(Error::KeyBundleNotExtended)
        ));
    }
    assert_eq!(store.key_bundle(DANA_ACCOUNT).expect("bundle"), Some(grown));

    let (_other_home, other) = self::store();
    let wrong_length = KeyBundleRecord {
        keys: BTreeMap::from([(1, vec![9; 32])]),
        ..bundle.clone()
    };
    assert!(
        other.store_key_bundle(&wrong_length).is_err(),
        "alg 1 is 1216 bytes"
    );
    let empty = KeyBundleRecord {
        keys: BTreeMap::new(),
        ..bundle
    };
    assert!(other.store_key_bundle(&empty).is_err());
    assert_eq!(other.key_bundle(DANA_ACCOUNT).expect("bundle"), None);
}

#[test]
fn devices_are_kept_by_account_and_device_id() {
    let (_home, store) = store();
    let device = DeviceRecord {
        account: DANA_ACCOUNT,
        device: DeviceId::from_bytes([2; 16]),
        device_key: [5; 32],
        certificate: [6; 64],
    };
    store.store_device(&device).expect("store");
    store.store_device(&device).expect("again");
    let same_id_elsewhere = DeviceRecord {
        account: OWNER,
        device_key: [7; 32],
        ..device
    };
    store
        .store_device(&same_id_elsewhere)
        .expect("another account may use the ID");
    assert!(matches!(
        store.store_device(&DeviceRecord {
            device_key: [8; 32],
            ..device
        }),
        Err(Error::DeviceConflict)
    ));
    assert_eq!(
        store
            .device_record(DANA_ACCOUNT, device.device)
            .expect("device"),
        Some(device)
    );
    assert_eq!(
        store.device_record(OWNER, device.device).expect("device"),
        Some(same_id_elsewhere)
    );
}

#[test]
fn an_outgoing_invitation_moves_forward_one_persisted_step_at_a_time() {
    let (_home, mut store) = store();
    store.commit_local(&project_create(), 1).expect("project");
    let intent = OutgoingInvitation {
        invite_id: [70; 32],
        project: PROJECT,
        owner: OWNER,
        stream: STREAM,
        recipient: DANA_ACCOUNT,
        person: DANA,
        step: InvitationStep::Intended,
        invite_op: None,
        invitation: None,
    };
    store.record_invitation_intent(&intent).expect("intent");
    store
        .mark_invitation_entry_appended(&intent.invite_id)
        .expect("entry");

    let invite = member_invite(2);
    let mut write = store.begin_write().expect("write");
    write.append(&invite, 1).expect("append");
    write
        .mark_invitation_emitted(&intent.invite_id, invite.id)
        .expect("emitted");
    write.commit().expect("commit");

    assert!(matches!(
        store.mark_invitation_entry_appended(&intent.invite_id),
        Err(Error::InvitationStep)
    ));
    store
        .record_sealed_invitation(&intent.invite_id, r#"{"sealed":true}"#)
        .expect("sealed");
    store
        .mark_invitation_posted(&intent.invite_id)
        .expect("posted");
    store
        .mark_invitation_posted(&intent.invite_id)
        .expect("posting again is harmless");

    assert_eq!(
        store.outgoing_invitations().expect("invitations"),
        [OutgoingInvitation {
            step: InvitationStep::Posted,
            invite_op: Some(invite.id),
            invitation: Some(r#"{"sealed":true}"#.to_owned()),
            ..intent.clone()
        }]
    );
    store
        .forget_outgoing_invitation(&intent.invite_id)
        .expect("forget");
    assert!(
        store
            .outgoing_invitations()
            .expect("invitations")
            .is_empty()
    );
    assert!(matches!(
        store.mark_invitation_posted(&intent.invite_id),
        Err(Error::InvitationNotFound)
    ));
}

#[test]
fn an_invitation_to_someone_on_the_roster_skips_to_sealing() {
    let (_home, store) = store();
    let intent = OutgoingInvitation {
        invite_id: [71; 32],
        project: PROJECT,
        owner: OWNER,
        stream: STREAM,
        recipient: DANA_ACCOUNT,
        person: DANA,
        step: InvitationStep::Intended,
        invite_op: None,
        invitation: None,
    };
    store.record_invitation_intent(&intent).expect("intent");
    store
        .record_sealed_invitation(&intent.invite_id, "{}")
        .expect("sealed");
    assert_eq!(
        store.outgoing_invitations().expect("invitations")[0].step,
        InvitationStep::Sealed
    );

    assert!(
        raw(
            &store,
            "UPDATE sync_outgoing_invitations SET invitation = NULL"
        )
        .is_err(),
        "a sealed invitation keeps its bytes"
    );
    assert!(
        raw(
            &store,
            "UPDATE sync_outgoing_invitations SET step = 'invite_emitted'"
        )
        .is_err(),
        "an emitted step names its op"
    );
    assert!(
        store
            .record_invitation_intent(&OutgoingInvitation {
                invite_id: [72; 32],
                recipient: OWNER,
                ..intent.clone()
            })
            .is_err(),
        "the owner does not invite itself"
    );
}

#[test]
fn incoming_invitations_are_seen_then_accepted_or_declined() {
    let (_home, store) = store();
    let first = IncomingInvitation {
        sender: OWNER,
        stream: STREAM,
        invite_id: [80; 32],
        invitation: r#"{"id":1}"#.to_owned(),
        state: IncomingState::Seen,
        seen_at: 5,
    };
    let second = IncomingInvitation {
        invite_id: [81; 32],
        invitation: r#"{"id":2}"#.to_owned(),
        seen_at: 4,
        ..first.clone()
    };
    store.record_incoming_invitation(&first).expect("first");
    store.record_incoming_invitation(&second).expect("second");
    store
        .record_incoming_invitation(&IncomingInvitation {
            seen_at: 9,
            ..first.clone()
        })
        .expect("seen again");
    assert_eq!(
        store.incoming_invitations().expect("incoming"),
        [second.clone(), first.clone()],
        "in the order first seen"
    );

    store
        .set_incoming_invitation_state(OWNER, &STREAM, &first.invite_id, IncomingState::Accepted)
        .expect("accept");
    store
        .set_incoming_invitation_state(OWNER, &STREAM, &first.invite_id, IncomingState::Accepted)
        .expect("accept again");
    assert!(matches!(
        store.set_incoming_invitation_state(
            OWNER,
            &STREAM,
            &first.invite_id,
            IncomingState::Declined
        ),
        Err(Error::InvitationStep)
    ));
    store
        .set_incoming_invitation_state(OWNER, &STREAM, &second.invite_id, IncomingState::Declined)
        .expect("decline");
    store
        .forget_incoming_invitation(OWNER, &STREAM, &second.invite_id)
        .expect("forget");
    assert_eq!(
        store.incoming_invitations().expect("incoming"),
        [IncomingInvitation {
            state: IncomingState::Accepted,
            ..first
        }]
    );
}

#[test]
fn a_project_alias_is_a_unique_project_key() {
    let (_home, store) = store();
    store.set_project_alias(PROJECT, "yt2").expect("alias");
    assert_eq!(
        store.project_aliases().expect("aliases"),
        BTreeMap::from([(PROJECT, "YT2".to_owned())])
    );
    store.set_project_alias(PROJECT, "TUBE").expect("change");
    let other = ProjectId::from_bytes([8; 16]);
    assert!(
        store.set_project_alias(other, "tube").is_err(),
        "taken by another project"
    );
    assert!(store.set_project_alias(other, "2YT").is_err());
    assert!(store.set_project_alias(other, "Y").is_err(), "too short");
    assert!(
        raw(
            &store,
            "INSERT INTO project_aliases (project, alias)
             VALUES ('08080808-0808-0808-0808-080808080808', 'yt')"
        )
        .is_err(),
        "upper case only"
    );
    store.remove_project_alias(PROJECT).expect("remove");
    assert!(store.project_aliases().expect("aliases").is_empty());
}

#[test]
fn a_joined_project_whose_key_is_shown_here_gets_an_alias_once() {
    let (_home, mut store) = store();
    let mine = ProjectId::from_bytes([8; 16]);
    let mut own = op(
        2,
        OpKind::ProjectCreate,
        encode_body(&ProjectCreate {
            name: "Yard".to_owned(),
            owner: DANA,
            key: Some("YT".to_owned()),
        })
        .expect("project"),
    );
    own.project = mine;
    store.commit_local(&own, 1).expect("mine");
    store.commit_local(&project_create(), 1).expect("shared");
    assert!(
        store
            .alias_joined_projects()
            .expect("none shared")
            .is_empty()
    );

    store
        .replace_shared_projects(&[shared(SharedRole::Joined { left: false })])
        .expect("joined");
    assert_eq!(
        store.alias_joined_projects().expect("alias"),
        [(PROJECT, "YC".to_owned())]
    );
    assert!(store.alias_joined_projects().expect("again").is_empty());
    store.set_project_alias(PROJECT, "TUBE").expect("changed");
    assert!(store.alias_joined_projects().expect("kept").is_empty());

    store.rebuild().expect("rebuild");
    assert_eq!(
        store.project_aliases().expect("aliases"),
        BTreeMap::from([(PROJECT, "TUBE".to_owned())])
    );
    assert_eq!(
        store.load_view().expect("view"),
        fold(&[own, project_create()]).expect("fold"),
        "the alias is not part of the view"
    );
}

#[test]
fn identifiers_and_keys_have_their_lengths() {
    let (_home, store) = store();
    for sql in [
        "INSERT INTO sync_signers (op_id, account, device)
         VALUES ('short', zeroblob(32), zeroblob(16))",
        "INSERT INTO sync_signers (op_id, account, device)
         VALUES ('01010101-0101-0101-0101-010101010101', zeroblob(31), zeroblob(16))",
        "INSERT INTO sync_signers (op_id, account, device)
         VALUES ('01010101-0101-0101-0101-010101010101', zeroblob(32), zeroblob(15))",
        "INSERT INTO sync_devices (account, device, device_key, certificate)
         VALUES (zeroblob(32), zeroblob(16), zeroblob(32), zeroblob(63))",
        "INSERT INTO sync_kept_envelopes (op_id, stream, envelope)
         VALUES ('01010101-0101-0101-0101-010101010101', zeroblob(33), '{}')",
        "INSERT INTO sync_roster_entries (owner, stream, idx, epoch, entry)
         VALUES (zeroblob(32), zeroblob(32), 0, 1, '{}')",
        "INSERT INTO sync_roster_entries (owner, stream, idx, epoch, entry)
         VALUES (zeroblob(32), zeroblob(32), 1, 0, '{}')",
        "INSERT INTO sync_incoming_invitations
            (sender, stream, invite_id, invitation, state, seen_at)
         VALUES (zeroblob(32), zeroblob(32), zeroblob(32), '{}', 'opened', 1)",
        "INSERT INTO sync_shared_projects (project, stream, owner, owner_key, role, has_left)
         VALUES ('07070707-0707-0707-0707-070707070707', zeroblob(32), zeroblob(32),
                 zeroblob(32), 'member', 0)",
    ] {
        assert!(raw(&store, sql).is_err(), "{sql}");
    }
}

#[test]
fn the_actors_of_a_projects_ops_are_found_by_project() {
    let (_home, mut store) = store();
    let mut write = store.begin_write().expect("write");
    write.append(&project_create(), 1).expect("project");
    write
        .append(&member_set(2, "Dana", None), 1)
        .expect("member.set");
    write.commit().expect("commit");

    assert!(store.project_has_actor(PROJECT, RAY).expect("read"));
    assert!(store.project_has_actor(PROJECT, DANA).expect("read"));
    assert!(
        !store
            .project_has_actor(ProjectId::from_bytes([8; 16]), DANA)
            .expect("read"),
        "another project"
    );
    assert!(
        !store
            .project_has_actor(PROJECT, AccountId::from_bytes([9; 16]))
            .expect("read"),
        "another person"
    );
}

#[test]
fn repair_requeues_unshared_ops_alone_and_chosen_ops_and_drops_others() {
    let (_home, mut store) = store();
    let personal = ProjectId::from_bytes([8; 16]);
    let mut personal_op = op(9, OpKind::ProjectCreate, Vec::new());
    personal_op.project = personal;
    personal_op.body = encode_body(&ProjectCreate {
        name: "Inbox".to_owned(),
        owner: RAY,
        key: Some("IN".to_owned()),
    })
    .expect("project");
    let ops = [project_create(), task_create(2), personal_op];
    for op in &ops {
        store.commit_local(op, 1).expect("commit");
    }
    store
        .acknowledge(&ops.iter().map(|op| op.id).collect::<Vec<_>>())
        .expect("acknowledge");
    store
        .replace_shared_projects(&[shared(SharedRole::Own)])
        .expect("shared");
    let queued = |store: &Store| {
        store
            .outbox()
            .expect("outbox")
            .into_iter()
            .map(|entry| entry.op.id)
            .collect::<Vec<_>>()
    };

    store.requeue_unshared_log().expect("requeue");
    assert_eq!(queued(&store), [ops[2].id], "only the personal project's");

    store.requeue_ops(&[ops[1].id]).expect("requeue");
    store.requeue_ops(&[ops[1].id]).expect("again is harmless");
    assert_eq!(queued(&store), [ops[1].id, ops[2].id]);

    store.drop_from_outbox(&[ops[1].id]).expect("drop");
    assert_eq!(queued(&store), [ops[2].id]);
    assert_eq!(store.kept_envelopes(&STREAM).expect("kept"), []);
    assert_eq!(store.op_signer(ops[1].id).expect("signer"), None);
}
