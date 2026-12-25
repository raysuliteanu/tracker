//! What the store keeps for removing a member: removals, members added again
//! and cuts on the roster, verified cut manifests, the removed state, the
//! owner's removal intent and saved key updates, and ops that a cut rejected
//! after they were applied.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use tracker_core::{
    AccountId, ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectCreate, ProjectId, SyncAccountId,
    TaskCreate, TaskId, TaskStatus, encode_body, fold,
};
use tracker_store::{
    DeviceListEntryRecord, DeviceListRecord, Enrollment, EnrollmentState, Error, MembershipRange,
    OutgoingKeyUpdate, OutgoingRemoval, Pulled, PulledRecord, RemovalStep, RemovedProject,
    RosterEntryRecord, RosterRecord, SharedProject, SharedRole, Signer, Store, StreamCursor,
    StreamKind,
};

const OWNER: SyncAccountId = SyncAccountId::from_bytes([40; 32]);
const DANA_ACCOUNT: SyncAccountId = SyncAccountId::from_bytes([31; 32]);
const LEE_ACCOUNT: SyncAccountId = SyncAccountId::from_bytes([33; 32]);
const RAY: AccountId = AccountId::from_bytes([3; 16]);
const DANA: AccountId = AccountId::from_bytes([30; 16]);
const LEE: AccountId = AccountId::from_bytes([32; 16]);
const PROJECT: ProjectId = ProjectId::from_bytes([7; 16]);
const STREAM: [u8; 32] = [60; 32];

fn store() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    (home, store)
}

fn reopen(home: &tempfile::TempDir) -> Store {
    Store::open(home.path().join("tracker.sqlite3")).expect("reopen")
}

fn entry(index: u64, record: RosterRecord) -> RosterEntryRecord {
    RosterEntryRecord {
        index,
        record,
        entry: format!(r#"{{"index":{index}}}"#),
    }
}

fn owner_record() -> RosterRecord {
    RosterRecord::Owner {
        account_key: [41; 32],
        person: RAY,
        epoch: 2,
    }
}

fn add(account: SyncAccountId, person: AccountId, epoch: u32) -> RosterRecord {
    RosterRecord::Add {
        account,
        account_key: [account.as_bytes()[0] + 1; 32],
        person,
        epoch,
    }
}

fn remove(account: SyncAccountId, new_epoch: u32) -> RosterRecord {
    RosterRecord::Remove { account, new_epoch }
}

fn cut(epoch: u32, count: u64) -> RosterRecord {
    RosterRecord::Cut {
        epoch,
        count,
        manifest_hash: [70; 32],
    }
}

/// The owner, Dana and Lee at epoch 2; Dana removed at 3 and the cut of 2;
/// Dana added again at 3.
fn history() -> Vec<RosterEntryRecord> {
    vec![
        entry(1, owner_record()),
        entry(2, add(DANA_ACCOUNT, DANA, 2)),
        entry(3, add(LEE_ACCOUNT, LEE, 2)),
        entry(4, remove(DANA_ACCOUNT, 3)),
        entry(5, cut(2, 2)),
        entry(6, add(DANA_ACCOUNT, DANA, 3)),
    ]
}

fn range(first: u32, last: Option<u32>) -> MembershipRange {
    MembershipRange { first, last }
}

#[test]
fn a_roster_with_removals_cuts_and_an_account_added_again_round_trips() {
    let (_home, store) = store();
    let entries = history();
    store
        .commit_roster_entries(OWNER, &STREAM, &entries)
        .expect("commit");

    assert_eq!(
        store.roster_entries(OWNER, &STREAM).expect("entries"),
        entries,
        "every record comes back as committed, for resuming the chain"
    );
    assert_eq!(store.roster_head(OWNER, &STREAM).expect("head"), 6);
    assert_eq!(
        store.roster_epoch(OWNER, &STREAM).expect("epoch"),
        Some(3),
        "a cut names a closed epoch, not the roster epoch"
    );
    assert_eq!(
        store
            .membership(OWNER, &STREAM, DANA_ACCOUNT)
            .expect("Dana"),
        [range(2, Some(2)), range(3, None)]
    );
    assert_eq!(
        store.membership(OWNER, &STREAM, LEE_ACCOUNT).expect("Lee"),
        [range(2, None)]
    );
    assert_eq!(
        store.membership(OWNER, &STREAM, OWNER).expect("owner"),
        [range(1, None)]
    );
    assert!(
        store
            .membership(OWNER, &STREAM, SyncAccountId::from_bytes([50; 32]))
            .expect("stranger")
            .is_empty()
    );
    // Each account once, as first added: a removed account stays listed.
    let members = store.roster_members(OWNER, &STREAM).expect("members");
    assert_eq!(
        members
            .iter()
            .map(|member| (member.account, member.index))
            .collect::<Vec<_>>(),
        [(OWNER, 1), (DANA_ACCOUNT, 2), (LEE_ACCOUNT, 3)]
    );

    // Replaying the whole roster is harmless.
    store
        .commit_roster_entries(OWNER, &STREAM, &entries)
        .expect("replay");
    let mut forged = entry(4, remove(LEE_ACCOUNT, 3));
    forged.entry = r#"{"index":4}"#.to_owned();
    assert!(matches!(
        store.commit_roster_entries(OWNER, &STREAM, &[forged]),
        Err(Error::RosterConflict(4))
    ));
}

#[test]
fn a_removal_waits_for_its_cut_until_the_roster_holds_it() {
    let (_home, store) = store();
    store.replace_shared_projects(&[joined()]).expect("shared");
    let entries = history();
    store
        .commit_roster_entries(OWNER, &STREAM, &entries[..3])
        .expect("members");
    assert!(store.removals_without_cut().expect("none").is_empty());

    store
        .commit_roster_entries(OWNER, &STREAM, &entries[3..4])
        .expect("removal");
    assert_eq!(store.removals_without_cut().expect("waiting"), [PROJECT]);

    store
        .commit_roster_entries(OWNER, &STREAM, &entries[4..5])
        .expect("cut");
    assert!(store.removals_without_cut().expect("cut").is_empty());
}

#[test]
fn removals_and_additions_that_the_roster_cannot_hold_are_refused() {
    let (_home, store) = store();
    store
        .commit_roster_entries(
            OWNER,
            &STREAM,
            &[
                entry(1, owner_record()),
                entry(2, add(DANA_ACCOUNT, DANA, 2)),
                entry(3, remove(DANA_ACCOUNT, 3)),
            ],
        )
        .expect("roster");

    let refused = [
        remove(OWNER, 4),
        remove(DANA_ACCOUNT, 4),
        remove(LEE_ACCOUNT, 4),
        RosterRecord::Add {
            account: DANA_ACCOUNT,
            account_key: [99; 32],
            person: DANA,
            epoch: 3,
        },
        add(DANA_ACCOUNT, LEE, 3),
        add(LEE_ACCOUNT, DANA, 3),
    ];
    for record in refused {
        assert!(
            store
                .commit_roster_entries(OWNER, &STREAM, &[entry(4, record)])
                .is_err(),
            "{record:?}"
        );
    }
    store
        .commit_roster_entries(OWNER, &STREAM, &[entry(4, cut(2, 0))])
        .expect("cut");
    assert!(
        store
            .commit_roster_entries(OWNER, &STREAM, &[entry(5, cut(2, 0))])
            .is_err(),
        "one cut per epoch"
    );
    store
        .commit_roster_entries(OWNER, &STREAM, &[entry(5, add(DANA_ACCOUNT, DANA, 3))])
        .expect("added again");
    assert!(
        store
            .commit_roster_entries(OWNER, &STREAM, &[entry(6, add(DANA_ACCOUNT, DANA, 3))])
            .is_err(),
        "a current member is not added again"
    );
    assert_eq!(store.roster_head(OWNER, &STREAM).expect("head"), 5);
}

#[test]
fn a_verified_cut_manifest_is_stored_with_the_roster() {
    let (home, store) = store();
    let digests = [[1; 32], [5; 32]];
    store
        .commit_roster_entries(OWNER, &STREAM, &history()[..4])
        .expect("removal");
    assert!(matches!(
        store.store_cut_manifest(OWNER, &STREAM, 2, &digests),
        Err(Error::NoCut(2))
    ));
    store
        .commit_roster_entries(OWNER, &STREAM, &history()[4..5])
        .expect("cut");
    assert_eq!(
        store.cut_manifest(OWNER, &STREAM, 2).expect("none yet"),
        None
    );
    assert_eq!(
        store
            .manifest_lists(OWNER, &STREAM, 2, &[1; 32])
            .expect("none yet"),
        None,
        "without a verified manifest the envelope waits"
    );

    for wrong in [&[[1; 32]][..], &[[5; 32], [1; 32]], &[[1; 32], [1; 32]]] {
        assert!(matches!(
            store.store_cut_manifest(OWNER, &STREAM, 2, wrong),
            Err(Error::CutManifest(2))
        ));
    }
    store
        .store_cut_manifest(OWNER, &STREAM, 2, &digests)
        .expect("manifest");
    store
        .store_cut_manifest(OWNER, &STREAM, 2, &digests)
        .expect("again");
    assert!(matches!(
        store.store_cut_manifest(OWNER, &STREAM, 2, &[[1; 32], [6; 32]]),
        Err(Error::CutManifest(2))
    ));

    let store = {
        drop(store);
        reopen(&home)
    };
    assert_eq!(
        store.cut_manifest(OWNER, &STREAM, 2).expect("manifest"),
        Some(digests.to_vec())
    );
    assert_eq!(
        store
            .manifest_lists(OWNER, &STREAM, 2, &[5; 32])
            .expect("listed"),
        Some(true)
    );
    assert_eq!(
        store
            .manifest_lists(OWNER, &STREAM, 2, &[6; 32])
            .expect("not listed"),
        Some(false)
    );
    assert_eq!(
        store
            .manifest_lists(OWNER, &[61; 32], 2, &[5; 32])
            .expect("other roster"),
        None
    );
}

#[test]
fn an_empty_manifest_is_still_a_verified_one() {
    let (_home, store) = store();
    store
        .commit_roster_entries(
            OWNER,
            &STREAM,
            &[
                entry(1, owner_record()),
                entry(2, add(DANA_ACCOUNT, DANA, 2)),
                entry(3, remove(DANA_ACCOUNT, 3)),
                entry(4, cut(2, 0)),
            ],
        )
        .expect("roster");
    store
        .store_cut_manifest(OWNER, &STREAM, 2, &[])
        .expect("empty");
    assert_eq!(
        store.cut_manifest(OWNER, &STREAM, 2).expect("manifest"),
        Some(Vec::new())
    );
    assert_eq!(
        store
            .manifest_lists(OWNER, &STREAM, 2, &[1; 32])
            .expect("not listed"),
        Some(false)
    );
}

fn enroll_as(store: &Store, account: SyncAccountId) {
    store
        .begin_enrollment(&Enrollment {
            relay: "https://relay.example".to_owned(),
            account_id: *account.as_bytes(),
            account_key: [32; 32],
            keyring_stream: [42; 32],
            device_key: [43; 32],
            certificate: [44; 64],
            secret_backend: "file".to_owned(),
            state: EnrollmentState::Registering,
        })
        .expect("enroll");
    store.complete_enrollment().expect("complete");
}

fn joined() -> SharedProject {
    SharedProject {
        project: PROJECT,
        stream: STREAM,
        owner: OWNER,
        owner_key: [41; 32],
        role: SharedRole::Joined { left: false },
    }
}

#[test]
fn a_device_whose_account_is_removed_holds_the_project_as_removed_until_added_again() {
    let (_home, store) = store();
    enroll_as(&store, DANA_ACCOUNT);
    store.replace_shared_projects(&[joined()]).expect("shared");
    let entries = history();
    store
        .commit_roster_entries(OWNER, &STREAM, &entries[..3])
        .expect("members");
    assert!(store.removed_projects().expect("none").is_empty());

    store
        .commit_roster_entries(OWNER, &STREAM, &entries[3..4])
        .expect("removal");
    let removed = RemovedProject {
        project: PROJECT,
        owner: OWNER,
        stream: STREAM,
        index: 4,
        reported: false,
    };
    assert_eq!(store.removed_projects().expect("removed"), [removed]);
    store
        .mark_removal_reported(OWNER, &STREAM, 4)
        .expect("reported");
    store
        .mark_removal_reported(OWNER, &STREAM, 4)
        .expect("reported again");
    assert_eq!(
        store.removed_projects().expect("removed"),
        [RemovedProject {
            reported: true,
            ..removed
        }]
    );

    store
        .commit_roster_entries(OWNER, &STREAM, &entries[4..])
        .expect("cut and added again");
    assert!(
        store.removed_projects().expect("added again").is_empty(),
        "a new add ends the removed state"
    );
    store
        .commit_roster_entries(OWNER, &STREAM, &[entry(7, remove(DANA_ACCOUNT, 4))])
        .expect("removed again");
    assert_eq!(
        store.removed_projects().expect("removed again"),
        [RemovedProject {
            index: 7,
            ..removed
        }],
        "a later removal is reported again"
    );
}

#[test]
fn a_removal_intent_survives_a_restart_and_moves_only_forward() {
    let (home, mut store) = store();
    let removal = OutgoingRemoval {
        project: PROJECT,
        owner: OWNER,
        stream: STREAM,
        account: DANA_ACCOUNT,
        person: DANA,
        new_epoch: 3,
        step: RemovalStep::Intended,
    };
    store.record_removal_intent(&removal).expect("intent");
    assert!(matches!(
        store.record_removal_intent(&OutgoingRemoval {
            account: LEE_ACCOUNT,
            person: LEE,
            ..removal
        }),
        Err(Error::RemovalInProgress)
    ));
    assert!(matches!(
        store.record_removal_intent(&OutgoingRemoval {
            step: RemovalStep::CutAppended,
            project: ProjectId::from_bytes([8; 16]),
            ..removal
        }),
        Err(Error::RemovalStep)
    ));

    store = {
        drop(store);
        reopen(&home)
    };
    assert_eq!(store.outgoing_removals().expect("removals"), [removal]);
    store
        .advance_removal(PROJECT, RemovalStep::KeyUpdatesPosted)
        .expect("key updates");
    store
        .advance_removal(PROJECT, RemovalStep::RemovalAppended)
        .expect("removal record");
    store
        .advance_removal(PROJECT, RemovalStep::RemovalAppended)
        .expect("the same step again");
    assert!(matches!(
        store.advance_removal(PROJECT, RemovalStep::Intended),
        Err(Error::RemovalStep)
    ));
    assert!(matches!(
        store.advance_removal(ProjectId::from_bytes([8; 16]), RemovalStep::Intended),
        Err(Error::RemovalNotFound)
    ));
    {
        let write = store.begin_write().expect("write");
        assert!(
            matches!(write.complete_removal(PROJECT), Err(Error::RemovalStep)),
            "not before the cut"
        );
    }

    store = {
        drop(store);
        reopen(&home)
    };
    assert_eq!(
        store.outgoing_removals().expect("removals")[0].step,
        RemovalStep::RemovalAppended
    );
    store
        .advance_removal(PROJECT, RemovalStep::CutAppended)
        .expect("cut");

    // An interrupted last step leaves the intent, with no op.
    let op = project_create();
    {
        let mut write = store.begin_write().expect("write");
        write.append(&op, 1).expect("op");
        write.complete_removal(PROJECT).expect("complete");
    }
    assert_eq!(store.outgoing_removals().expect("removals").len(), 1);
    assert!(store.all_ops().expect("ops").is_empty());

    let mut write = store.begin_write().expect("write");
    write.append(&op, 1).expect("op");
    write.complete_removal(PROJECT).expect("complete");
    write.commit().expect("commit");
    assert!(store.outgoing_removals().expect("removals").is_empty());
    assert_eq!(store.all_ops().expect("ops"), [op]);
}

#[test]
fn a_saved_key_update_is_posted_again_until_forgotten() {
    let (home, store) = store();
    let update = |recipient, epoch, json: &str| OutgoingKeyUpdate {
        stream: STREAM,
        recipient,
        epoch,
        key_update: json.to_owned(),
    };
    store
        .record_key_update(&update(LEE_ACCOUNT, 3, r#"{"epoch":3}"#))
        .expect("save");
    store
        .record_key_update(&update(LEE_ACCOUNT, 3, r#"{"epoch":3}"#))
        .expect("the same again");
    assert!(matches!(
        store.record_key_update(&update(LEE_ACCOUNT, 3, r#"{"other":3}"#)),
        Err(Error::KeyUpdateConflict)
    ));
    store
        .record_key_update(&update(LEE_ACCOUNT, 4, r#"{"epoch":4}"#))
        .expect("next epoch");
    store
        .record_key_update(&update(DANA_ACCOUNT, 3, r#"{"dana":3}"#))
        .expect("another member");

    let store = {
        drop(store);
        reopen(&home)
    };
    assert_eq!(
        store.outgoing_key_updates().expect("updates"),
        [
            update(DANA_ACCOUNT, 3, r#"{"dana":3}"#),
            update(LEE_ACCOUNT, 3, r#"{"epoch":3}"#),
            update(LEE_ACCOUNT, 4, r#"{"epoch":4}"#),
        ]
    );
    store
        .forget_key_updates(&STREAM, LEE_ACCOUNT, 3)
        .expect("Lee wrote at epoch 3");
    assert_eq!(
        store.outgoing_key_updates().expect("updates"),
        [
            update(DANA_ACCOUNT, 3, r#"{"dana":3}"#),
            update(LEE_ACCOUNT, 4, r#"{"epoch":4}"#),
        ]
    );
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
            title: format!("Task {index}"),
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

fn pulled(seq: u64, op: Op, key_epoch: u32) -> PulledRecord {
    PulledRecord {
        seq,
        envelope: format!(r#"{{"v":1,"key_epoch":{key_epoch},"seq":{seq}}}"#),
        content: Pulled::Op(op),
        signer: Some(Signer {
            account: DANA_ACCOUNT,
            device: DeviceId::from_bytes([2; 16]),
        }),
        digest: None,
    }
}

#[test]
fn an_applied_op_that_a_cut_rejects_leaves_the_view() {
    let (home, mut store) = store();
    enroll_as(&store, OWNER);
    store.replace_shared_projects(&[joined()]).expect("shared");
    let ops = [project_create(), task_create(2), task_create(3)];
    store
        .apply_pulled(
            &[
                pulled(1, ops[0].clone(), 2),
                pulled(2, ops[1].clone(), 2),
                pulled(3, ops[2].clone(), 3),
            ],
            1,
            &StreamCursor {
                stream: STREAM,
                kind: StreamKind::Project,
                seq: 3,
                op: Some([61; 32]),
            },
        )
        .expect("pull");
    assert_eq!(store.load_view().expect("view").tasks.len(), 2);
    assert_eq!(
        store
            .kept_envelopes_at_epoch(&STREAM, 2)
            .expect("epoch 2")
            .into_iter()
            .map(|(op, _)| op)
            .collect::<Vec<_>>(),
        [ops[0].id, ops[1].id]
    );
    assert_eq!(
        store.kept_envelopes_at_epoch(&STREAM, 3).expect("epoch 3"),
        [(ops[2].id, r#"{"v":1,"key_epoch":3,"seq":3}"#.to_owned())]
    );

    let rejected = store
        .reject_cut_envelopes(
            &STREAM,
            &[ops[1].id, OpId::from_bytes([9; 16])],
            "the cut of epoch 2 does not list it",
        )
        .expect("reject");
    assert_eq!(rejected, 1, "an op with no kept envelope is skipped");

    let expected = fold(&[ops[0].clone(), ops[2].clone()]).expect("fold");
    assert_eq!(store.load_view().expect("view"), expected);
    assert_eq!(
        store.all_ops().expect("ops"),
        [ops[0].clone(), ops[2].clone()]
    );
    assert_eq!(store.kept_envelope(ops[1].id).expect("kept"), None);
    assert_eq!(store.sync_counts().expect("counts").2, 1, "reported");
    assert_eq!(
        store
            .reject_cut_envelopes(&STREAM, &[ops[1].id], "again")
            .expect("again"),
        0
    );
    store.requeue_log().expect("requeue");
    assert!(
        store
            .outbox()
            .expect("outbox")
            .iter()
            .all(|entry| entry.op.id != ops[1].id),
        "a rejected op is never uploaded"
    );

    store.rebuild().expect("rebuild");
    assert_eq!(store.load_view().expect("rebuilt"), expected);
    let store = {
        drop(store);
        reopen(&home)
    };
    assert_eq!(store.load_view().expect("reopened"), expected);
}

/// An op of an own stream that is not shared, as the engine pulls it, with
/// its envelope's signing device and digest.
fn own_pulled(seq: u64, op: Op, device: DeviceId, digest: u8) -> PulledRecord {
    PulledRecord {
        seq,
        envelope: format!(r#"{{"v":1,"seq":{seq},"digest":{digest}}}"#),
        content: Pulled::Op(op),
        signer: Some(Signer {
            account: OWNER,
            device,
        }),
        digest: Some([digest; 32]),
    }
}

fn apply_own(store: &mut Store, records: &[PulledRecord]) {
    let last = records.last().expect("a record");
    store
        .apply_pulled(
            records,
            1,
            &StreamCursor {
                stream: STREAM,
                kind: StreamKind::Project,
                seq: last.seq,
                op: Some([last.seq as u8; 32]),
            },
        )
        .expect("pull");
}

#[test]
fn an_own_op_whose_every_envelope_a_device_manifest_lacks_is_rejected_once() {
    let laptop = DeviceId::from_bytes([1; 16]);
    let phone = DeviceId::from_bytes([2; 16]);
    let tablet = DeviceId::from_bytes([3; 16]);
    let (home, mut store) = store();
    let ops = [
        project_create(),
        task_create(2),
        task_create(3),
        task_create(4),
        task_create(5),
    ];
    apply_own(
        &mut store,
        &[
            own_pulled(1, ops[0].clone(), laptop, 10),
            own_pulled(2, ops[1].clone(), phone, 1),
            own_pulled(3, ops[2].clone(), phone, 2),
            own_pulled(4, ops[3].clone(), phone, 3),
            own_pulled(5, ops[4].clone(), tablet, 4),
        ],
    );
    // Task 4 is also in the stream in an envelope that a live device signed.
    apply_own(&mut store, &[own_pulled(6, ops[3].clone(), laptop, 11)]);
    let rejected = store
        .reject_unlisted_own_ops(OWNER, "not in the manifest")
        .expect("judge");
    assert_eq!(rejected, 0, "an account with no list rejects nothing");

    let device_entry = |index: u64, record: DeviceListRecord| DeviceListEntryRecord {
        index,
        record,
        entry: format!(r#"{{"index":{index}}}"#),
    };
    let add = |device: DeviceId| DeviceListRecord::Add {
        device,
        device_key: [device.as_bytes()[0] + 10; 32],
        time: 1,
    };
    let remove = |device: DeviceId, count: u64| DeviceListRecord::Remove {
        device,
        time: 2,
        count,
        manifest_hash: [70; 32],
    };
    store
        .commit_device_list_entries(
            OWNER,
            &[41; 32],
            &[
                device_entry(1, add(laptop)),
                device_entry(2, add(phone)),
                device_entry(3, add(tablet)),
                device_entry(4, remove(phone, 1)),
                device_entry(5, remove(tablet, 0)),
            ],
        )
        .expect("list");
    assert_eq!(
        store
            .reject_unlisted_own_ops(OWNER, "not in the manifest")
            .expect("judge"),
        0,
        "without a verified manifest, the verdict waits"
    );

    store
        .store_device_manifest(OWNER, phone, &[[1; 32]])
        .expect("manifest");
    let rejected = store
        .reject_unlisted_own_ops(OWNER, "not in the manifest")
        .expect("judge");
    assert_eq!(rejected, 1, "task 3 only; the tablet's manifest waits");
    let expected = fold(&[
        ops[0].clone(),
        ops[1].clone(),
        ops[3].clone(),
        ops[4].clone(),
    ])
    .expect("fold");
    assert_eq!(store.load_view().expect("view"), expected);
    assert_eq!(store.sync_counts().expect("counts").2, 1, "reported");

    store
        .store_device_manifest(OWNER, tablet, &[])
        .expect("manifest");
    assert_eq!(
        store
            .reject_unlisted_own_ops(OWNER, "not in the manifest")
            .expect("judge"),
        1,
        "task 5, once the tablet's manifest is verified"
    );
    assert_eq!(
        store
            .reject_unlisted_own_ops(OWNER, "not in the manifest")
            .expect("again"),
        0,
        "judged once"
    );
    let expected = fold(&[ops[0].clone(), ops[1].clone(), ops[3].clone()]).expect("fold");
    let store = {
        drop(store);
        reopen(&home)
    };
    assert_eq!(store.load_view().expect("reopened"), expected);
    assert_eq!(store.sync_counts().expect("counts").2, 2);
}

#[test]
fn an_op_of_a_shared_stream_keeps_no_own_envelope() {
    let phone = DeviceId::from_bytes([2; 16]);
    let (_home, mut store) = store();
    enroll_as(&store, OWNER);
    store.replace_shared_projects(&[joined()]).expect("shared");
    let ops = [project_create(), task_create(2)];
    apply_own(
        &mut store,
        &[
            own_pulled(1, ops[0].clone(), phone, 1),
            own_pulled(2, ops[1].clone(), phone, 2),
        ],
    );
    store
        .commit_device_list_entries(
            OWNER,
            &[41; 32],
            &[
                DeviceListEntryRecord {
                    index: 1,
                    record: DeviceListRecord::Add {
                        device: phone,
                        device_key: [12; 32],
                        time: 1,
                    },
                    entry: "{}".to_owned(),
                },
                DeviceListEntryRecord {
                    index: 2,
                    record: DeviceListRecord::Remove {
                        device: phone,
                        time: 2,
                        count: 0,
                        manifest_hash: [70; 32],
                    },
                    entry: "{}".to_owned(),
                },
            ],
        )
        .expect("list");
    store
        .store_device_manifest(OWNER, phone, &[])
        .expect("manifest");

    assert_eq!(
        store
            .reject_unlisted_own_ops(OWNER, "not in the manifest")
            .expect("judge"),
        0,
        "a shared project is judged by its roster"
    );
    assert_eq!(store.load_view().expect("view").tasks.len(), 1);
}

/// The envelope as the sync engine keeps it: `tracker_proto::Envelope`
/// serialized, not a hand-written stand-in.
fn wire_envelope(key_epoch: u32, byte: u8) -> String {
    serde_json::to_string(&tracker_proto::Envelope {
        v: tracker_proto::VERSION,
        stream: tracker_proto::StreamId::from_bytes(STREAM),
        op_id: tracker_proto::WireOpId::from_bytes([byte; 32]),
        key_epoch,
        device: tracker_proto::DeviceId::from_bytes([2; 16]),
        ciphertext: tracker_proto::Ciphertext::try_from(vec![byte; 48]).expect("long enough"),
        sig: tracker_proto::EnvelopeSignature::from_bytes([byte; 64]),
    })
    .expect("JSON")
}

#[test]
fn the_kept_envelopes_of_an_epoch_are_found_in_a_serialized_envelope() {
    let (_home, mut store) = store();
    enroll_as(&store, OWNER);
    store.replace_shared_projects(&[joined()]).expect("shared");
    let ops = [project_create(), task_create(2), task_create(3)];
    let records: Vec<PulledRecord> = ops
        .iter()
        .zip([(1, 1), (2, 2), (3, 12)])
        .map(|(op, (seq, epoch))| PulledRecord {
            envelope: wire_envelope(epoch, u8::try_from(seq).expect("small")),
            ..pulled(seq, op.clone(), epoch)
        })
        .collect();
    store
        .apply_pulled(
            &records,
            1,
            &StreamCursor {
                stream: STREAM,
                kind: StreamKind::Project,
                seq: 3,
                op: Some([3; 32]),
            },
        )
        .expect("pull");

    for (epoch, expected) in [(1, vec![0]), (2, vec![1]), (12, vec![2]), (3, vec![])] {
        let kept = store.kept_envelopes_at_epoch(&STREAM, epoch).expect("kept");
        let expected: Vec<(OpId, String)> = expected
            .into_iter()
            .map(|index: usize| (ops[index].id, records[index].envelope.clone()))
            .collect();
        assert_eq!(kept, expected, "epoch {epoch}");
    }
}
