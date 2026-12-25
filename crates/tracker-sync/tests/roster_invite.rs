//! Rosters and the invite flow (docs/sync-encryption.md, "Roster",
//! "Invitation" and "Keyring record types for sharing"; sharing design §6.4,
//! §6.5 and §6.7), against the relay in process with several accounts.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use support::sharing::*;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use support::{Counting, InProcess, phrase, random, secrets, store};
use tracker_core::{AccountId, OpKind, ProjectId};
use tracker_crypto::{
    InvitationContent, KemAlgorithm, KemSeed, KeyEpoch, KeyringRecord, ProjectKey, SharingRecord,
};
use tracker_proto::{
    DeviceId, Invitation, RosterEntry, RosterRecord, RosterRecordBytes, RosterSignature, Sequence,
    StreamId, SyncAccountId, from_json,
};
use tracker_store::{InvitationStep, SharedRole, Store};
use tracker_sync::{
    InvalidRosterEntry, Method, Response, RosterFault, SecretStore, ShareCode, SharingError,
    SyncError, SyncOutcome, join_account,
};

#[test]
fn sharing_a_project_creates_the_roster_and_posts_the_invitation() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);

    let outcome = alice.invite(&relay, &bob.code()).expect("invite");

    assert!(outcome.added);
    assert_eq!(outcome.step, InvitationStep::Posted);
    assert_eq!(outcome.person, bob.person());
    // The roster: the owner at the project's epoch, then Bob.
    let enrollment = alice.store.enrollment().expect("read").expect("enrolled");
    let roster = relay_roster(&relay, &mut alice);
    assert_eq!(roster.head.get(), 2);
    assert_eq!(
        records(&roster),
        vec![
            RosterRecord::Owner {
                account_key: tracker_proto::AccountKey::from_bytes(enrollment.account_key),
                person_id: tracker_proto::PersonId::from_bytes(*alice.person().as_bytes()),
                epoch: 1,
            },
            member(&bob, 1),
        ]
    );
    // Stored verified, with the shared-project image.
    let stream = alice.stream(&relay);
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    assert_eq!(
        alice
            .store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .len(),
        2
    );
    assert!(
        alice
            .store
            .roster_proposal(owner, stream.as_bytes())
            .expect("proposal")
            .is_none()
    );
    let shared = alice.store.shared_projects().expect("shared");
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].role, SharedRole::Own);
    // Type 07 in the keyring, once.
    assert_eq!(
        alice
            .keyring_types()
            .iter()
            .filter(|kind| **kind == 7)
            .count(),
        1
    );
    // member.set and member.invite in the log, uploaded.
    assert_eq!(alice.count_ops(OpKind::MemberSet), 1);
    assert_eq!(alice.count_ops(OpKind::MemberInvite), 1);
    assert!(alice.store.outbox().expect("outbox").is_empty());
    let view = alice.store.load_summary().expect("view");
    let owner_said = &view.people[&(project(), alice.person())];
    assert_eq!(owner_said.name.as_deref(), Some("Ray"));
    let invited = view.people[&(project(), bob.person())]
        .invited
        .expect("invited");
    assert_eq!(invited.account.as_bytes(), bob.account().as_bytes());
    // The invitation is in Bob's mailbox and opens with Bob's seed.
    let invitations = mailbox(&relay, &bob);
    assert_eq!(invitations.len(), 1);
    let invitation = &invitations[0];
    assert_eq!(invitation.id.as_bytes(), &outcome.invite_id);
    assert_eq!(invitation.from, alice.account());
    assert_eq!(invitation.to, bob.account());
    assert_eq!(invitation.stream, stream);
    let content = open(invitation, &bob, alice.device_key(), 1);
    assert_eq!(content.project_id, PROJECT);
    assert_eq!(content.project_name, PROJECT_NAME);
    assert_eq!(content.owner_name, "Ray");
    let keys = secrets(alice.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    assert_eq!(
        content.op_id_key.expose(),
        keys.op_id_key.for_stream(stream.as_bytes()).expose()
    );
    let engine = alice.engine(&relay);
    let (_, key) = engine.project_key(&PROJECT, KeyEpoch::FIRST).expect("key");
    let sent: Vec<_> = content
        .keys
        .iter()
        .map(|(epoch, key)| (epoch.get(), *key.expose()))
        .collect();
    assert_eq!(sent, vec![(1, *key.expose())]);
    // The engine lists the roster with people, and the pending invitation.
    let listed = engine.roster(project()).expect("roster").expect("shared");
    assert_eq!(listed.roster_epoch, 1);
    let people: Vec<_> = listed
        .people
        .iter()
        .map(|person| (person.is_owner, person.name.clone(), person.accepted))
        .collect();
    assert_eq!(
        people,
        vec![(true, Some("Ray".to_owned()), true), (false, None, false)]
    );
    assert_eq!(listed.people[1].share_code, bob.code());
    let pending = engine.pending_invitations().expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].invite_id, outcome.invite_id);
    assert_eq!(pending[0].recipient_code, bob.code());
    assert_eq!(pending[0].step, InvitationStep::Posted);
    // A sync after it changes nothing.
    drop(engine);
    let synced = alice.sync(&relay);
    assert!(synced.sharing.faults.is_empty());
    assert_eq!(synced.sharing.rosters, 1);
    assert_eq!(relay_roster(&relay, &mut alice).head.get(), 2);
}

#[test]
fn no_content_key_or_op_id_key_is_stored_in_clear() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    let stream = alice.stream(&relay);
    let engine = alice.engine(&relay);
    let content_key = *engine
        .project_key(&PROJECT, KeyEpoch::FIRST)
        .expect("key")
        .1
        .expose();
    drop(engine);
    let op_id_key = *secrets(alice.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .op_id_key
        .for_stream(stream.as_bytes())
        .expose();

    let path = alice.home.path().join("tracker.sqlite3");
    let mut bytes = std::fs::read(&path).expect("database");
    if let Ok(wal) = std::fs::read(path.with_extension("sqlite3-wal")) {
        bytes.extend(wal);
    }
    for (what, secret) in [("content key", content_key), ("op-ID key", op_id_key)] {
        let base64 =
            serde_json::to_string(&tracker_proto::StreamId::from_bytes(secret)).expect("JSON");
        let base64 = base64.trim_matches('"').as_bytes().to_vec();
        for form in [secret.to_vec(), base64] {
            assert!(
                !bytes.windows(form.len()).any(|window| window == form),
                "the {what} is stored in clear"
            );
        }
    }
}

#[test]
fn the_invitation_carries_every_epoch_up_to_the_roster_epoch() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let stream = alice.stream(&relay);
    let second = ProjectKey::from_bytes([42; 32]);
    let record = KeyringRecord::ProjectKey {
        project_id: PROJECT,
        stream: *stream.as_bytes(),
        epoch: KeyEpoch::new(2).expect("epoch"),
        key: ProjectKey::from_bytes(*second.expose()),
    };
    append_keyring_record(&relay, &alice, &record.encode());
    alice.sync(&relay);

    alice.invite(&relay, &bob.code()).expect("invite");

    let roster = records(&relay_roster(&relay, &mut alice));
    assert!(matches!(roster[0], RosterRecord::Owner { epoch: 2, .. }));
    assert_eq!(roster[1], member(&bob, 2));
    let invitations = mailbox(&relay, &bob);
    let content = open(&invitations[0], &bob, alice.device_key(), 2);
    let engine = alice.engine(&relay);
    let first = *engine
        .project_key(&PROJECT, KeyEpoch::FIRST)
        .expect("key")
        .1
        .expose();
    let sent: Vec<_> = content
        .keys
        .iter()
        .map(|(epoch, key)| (epoch.get(), *key.expose()))
        .collect();
    assert_eq!(sent, vec![(1, first), (2, [42; 32])]);
}

#[test]
fn another_device_of_the_owner_learns_of_the_share_and_invites() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let carol = invitee(&relay, 3);
    alice.invite(&relay, &bob.code()).expect("invite Bob");

    let mut other = second_device(&relay, 1);

    let stream = other.stream(&relay);
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    assert_eq!(
        other
            .store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .len(),
        2,
        "the second device pulled and verified the roster"
    );
    assert_eq!(
        other.store.shared_projects().expect("shared")[0].role,
        SharedRole::Own
    );

    let outcome = other.invite(&relay, &carol.code()).expect("invite Carol");

    assert!(outcome.added);
    let roster = relay_roster(&relay, &mut alice);
    assert_eq!(roster.head.get(), 3);
    assert_eq!(
        roster.entries[2].device.as_bytes(),
        other.person_device().as_bytes()
    );
    assert_eq!(records(&roster)[2], member(&carol, 1));
    let invitations = mailbox(&relay, &carol);
    assert_eq!(invitations.len(), 1);
    open(&invitations[0], &carol, other.device_key(), 1);
    // The name was already said, so no second member.set.
    assert_eq!(other.count_ops(OpKind::MemberSet), 1);
    assert_eq!(other.count_ops(OpKind::MemberInvite), 2);
}

impl Device {
    fn person_device(&self) -> tracker_core::DeviceId {
        self.store
            .local_identity()
            .expect("read")
            .expect("identity")
            .1
    }
}

#[test]
fn two_owner_devices_racing_to_append_both_land() {
    let relay = Arc::new(sharing_relay());
    let mut alice = account(relay.as_ref(), 1);
    let other = Arc::new(Mutex::new(second_device(relay.as_ref(), 1)));
    let bob = invitee(relay.as_ref(), 2);
    let carol = invitee(relay.as_ref(), 3);
    let racing = BeforeRosterPost {
        inner: Arc::clone(&relay),
        hook: Mutex::new(Some(Box::new({
            let (relay, other, code) = (Arc::clone(&relay), Arc::clone(&other), carol.code());
            move || {
                other
                    .lock()
                    .expect("device")
                    .invite(relay.as_ref(), &code)
                    .expect("the other device wins the race");
            }
        }))),
    };

    let outcome = alice
        .invite(&racing, &bob.code())
        .expect("the loser proposes again");

    assert!(outcome.added);
    let roster = relay_roster(relay.as_ref(), &mut alice);
    assert_eq!(roster.head.get(), 3);
    let records = records(&roster);
    assert!(matches!(records[0], RosterRecord::Owner { .. }));
    assert_eq!(records[1], member(&carol, 1));
    assert_eq!(records[2], member(&bob, 1));
    assert_eq!(mailbox(relay.as_ref(), &bob).len(), 1);
    assert_eq!(mailbox(relay.as_ref(), &carol).len(), 1);
    let stream = alice.stream(relay.as_ref());
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    assert_eq!(
        alice
            .store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .len(),
        3
    );
}

/// Interrupts an invitation at one request, then lets a sync finish it, and
/// checks that nothing was done twice.
fn interrupted(
    method: Method,
    path: impl Fn(&mut Device) -> String,
    skip: usize,
    after_sending: bool,
) {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let path = path(&mut alice);
    let failing = fail_once(&relay, method, path.clone(), skip, after_sending);

    let error = alice
        .invite(&failing, &bob.code())
        .expect_err("the invitation is interrupted");
    assert!(
        matches!(error, SharingError::Sync(SyncError::Offline(_))),
        "{path}: {error}"
    );
    assert!(failing.failed.load(Ordering::SeqCst), "{path}: it failed");
    let before = alice.store.outgoing_invitations().expect("invitations");
    assert_eq!(before.len(), 1, "{path}: the intent is recorded");
    assert!(before[0].step < InvitationStep::Posted, "{path}");
    let pending = alice.engine(&relay).pending_invitations().expect("pending");
    assert_eq!(pending.len(), 1, "{path}");

    let synced = alice.sync(&relay);

    assert_eq!(synced.sharing.finished, 1, "{path}: {:?}", synced.sharing);
    let after = alice.store.outgoing_invitations().expect("invitations");
    assert_eq!(after.len(), 1, "{path}");
    assert_eq!(after[0].step, InvitationStep::Posted, "{path}");
    if let Some(sealed) = &before[0].invitation {
        assert_eq!(
            after[0].invitation.as_ref(),
            Some(sealed),
            "{path}: sealed once"
        );
    }
    let roster = relay_roster(&relay, &mut alice);
    assert_eq!(roster.head.get(), 2, "{path}: one entry for Bob");
    assert_eq!(records(&roster)[1], member(&bob, 1), "{path}");
    assert_eq!(alice.count_ops(OpKind::MemberInvite), 1, "{path}");
    assert_eq!(alice.count_ops(OpKind::MemberSet), 1, "{path}");
    assert_eq!(
        alice
            .keyring_types()
            .iter()
            .filter(|kind| **kind == 7)
            .count(),
        1,
        "{path}"
    );
    let invitations = mailbox(&relay, &bob);
    assert_eq!(invitations.len(), 1, "{path}");
    assert_eq!(invitations[0].id.as_bytes(), &after[0].invite_id, "{path}");
    let posted: Invitation =
        from_json(after[0].invitation.as_ref().expect("sealed").as_bytes()).expect("JSON");
    assert_eq!(invitations[0], posted, "{path}: the persisted bytes");
    open(&invitations[0], &bob, alice.device_key(), 1);
    // A later sync does nothing more.
    let again = alice.sync(&relay);
    assert_eq!(again.sharing.finished, 0, "{path}");
    assert_eq!(relay_roster(&relay, &mut alice).head.get(), 2, "{path}");
}

fn keyring_ops(device: &mut Device) -> String {
    let stream = device
        .store
        .enrollment()
        .expect("read")
        .expect("enrolled")
        .keyring_stream;
    format!("/v1/streams/{}/ops", StreamId::from_bytes(stream))
}

#[test]
fn an_invitation_interrupted_before_the_roster_record_is_finished_by_sync() {
    interrupted(Method::Post, keyring_ops, 0, false);
}

#[test]
fn an_invitation_interrupted_after_the_roster_record_is_finished_by_sync() {
    interrupted(Method::Post, keyring_ops, 0, true);
}

#[test]
fn an_invitation_interrupted_before_entry_1_is_finished_by_sync() {
    interrupted(Method::Post, |_| "/roster".to_owned(), 0, false);
}

#[test]
fn an_invitation_interrupted_after_entry_1_is_finished_by_sync() {
    interrupted(Method::Post, |_| "/roster".to_owned(), 0, true);
}

#[test]
fn an_invitation_interrupted_before_the_invitees_entry_is_finished_by_sync() {
    interrupted(Method::Post, |_| "/roster".to_owned(), 1, false);
}

#[test]
fn an_invitation_interrupted_after_the_invitees_entry_is_finished_by_sync() {
    interrupted(Method::Post, |_| "/roster".to_owned(), 1, true);
}

#[test]
fn an_invitation_interrupted_before_posting_is_posted_by_sync_without_sealing_again() {
    interrupted(Method::Post, |_| "/mailbox".to_owned(), 0, false);
}

#[test]
fn an_invitation_interrupted_after_posting_is_posted_again_unchanged() {
    interrupted(Method::Post, |_| "/mailbox".to_owned(), 0, true);
}

#[test]
fn a_roster_record_without_entries_is_not_shared_yet_and_not_a_fault() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let failing = fail_once(&relay, Method::Post, "/roster", 0, false);
    alice
        .invite(&failing, &bob.code())
        .expect_err("interrupted before entry 1");

    let mut other = second_device(&relay, 1);

    assert_eq!(
        other
            .keyring_types()
            .iter()
            .filter(|kind| **kind == 7)
            .count(),
        1
    );
    let synced = other.sync(&relay);
    assert!(synced.sharing.faults.is_empty());
    let roster = other
        .engine(&relay)
        .roster(project())
        .expect("roster")
        .expect("type 07 is there");
    assert!(roster.people.is_empty());
    assert_eq!(roster.roster_epoch, 0);
}

#[test]
fn inviting_someone_on_the_roster_again_seals_a_new_invitation_and_adds_no_entry() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let first = alice.invite(&relay, &bob.code()).expect("invite");

    let again = alice.invite(&relay, &bob.code()).expect("again");

    assert!(!again.added);
    assert_eq!(again.step, InvitationStep::Posted);
    assert_ne!(again.invite_id, first.invite_id);
    assert_eq!(relay_roster(&relay, &mut alice).head.get(), 2);
    assert_eq!(alice.count_ops(OpKind::MemberInvite), 1);
    assert_eq!(alice.count_ops(OpKind::MemberSet), 1);
    let invitations = mailbox(&relay, &bob);
    assert_eq!(invitations.len(), 1, "the new invitation replaces the old");
    assert_eq!(invitations[0].id.as_bytes(), &again.invite_id);
    open(&invitations[0], &bob, alice.device_key(), 1);
    assert_eq!(alice.store.outgoing_invitations().expect("sent").len(), 2);
}

#[test]
fn a_changed_display_name_is_said_again() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");

    alice
        .invite_named(&relay, &bob.code(), Some("Raymond"))
        .expect("again");

    assert_eq!(alice.count_ops(OpKind::MemberSet), 2);
    let content = open(&mailbox(&relay, &bob)[0], &bob, alice.device_key(), 1);
    assert_eq!(content.owner_name, "Raymond");
}

/// Nothing of an invitation was written: no intent, no roster, no ops.
fn nothing_written(device: &Device) {
    assert!(
        device
            .store
            .outgoing_invitations()
            .expect("sent")
            .is_empty()
    );
    assert!(!device.keyring_types().contains(&7));
    assert_eq!(device.count_ops(OpKind::MemberSet), 0);
    assert_eq!(device.count_ops(OpKind::MemberInvite), 0);
}

#[test]
fn the_own_share_code_and_an_unknown_one_are_refused() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let code = alice.code();

    assert!(matches!(
        alice.invite(&relay, &code),
        Err(SharingError::OwnShareCode)
    ));
    let unknown = ShareCode::from(SyncAccountId::from_bytes([7; 32]));
    assert!(matches!(
        alice.invite(&relay, &unknown),
        Err(SharingError::NoKeyBundle)
    ));
    nothing_written(&alice);
}

#[test]
fn a_display_name_is_required_before_any_request() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let counting = Counting {
        inner: relay.clone(),
        path: "/",
        count: AtomicUsize::new(0),
    };

    assert!(matches!(
        alice.invite_named(&counting, &bob.code(), None),
        Err(SharingError::NoDisplayName)
    ));
    assert!(matches!(
        alice.invite_named(&counting, &bob.code(), Some("Ray\u{7}")),
        Err(SharingError::InvalidDisplayName(_))
    ));
    assert_eq!(counting.count.load(Ordering::SeqCst), 0);
    nothing_written(&alice);
}

#[test]
fn a_relay_without_sharing_gets_no_sharing_request() {
    let relay = InProcess::new();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let counting = Counting {
        inner: relay.clone(),
        path: "/v1/accounts/",
        count: AtomicUsize::new(0),
    };

    assert!(matches!(
        alice.invite(&counting, &bob.code()),
        Err(SharingError::RelayWithoutSharing)
    ));
    assert_eq!(counting.count.load(Ordering::SeqCst), 0);
    nothing_written(&alice);
    // An ordinary sync sends none either.
    let counting = Counting {
        inner: relay.clone(),
        path: "/v1/accounts/",
        count: AtomicUsize::new(0),
    };
    let synced = alice.sync(&counting);
    assert!(!synced.sharing.relay_without_sharing, "nothing to do");
    assert_eq!(counting.count.load(Ordering::SeqCst), 0);
}

#[test]
fn a_person_who_is_already_an_actor_in_the_project_is_refused() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    add_task_by(&mut alice.store, bob.person());

    assert!(matches!(
        alice.invite(&relay, &bob.code()),
        Err(SharingError::PersonIsActor)
    ));
    nothing_written(&alice);
}

/// Adds a task to `PROJECT` whose op names `actor`, as imported history can.
fn add_task_by(store: &mut Store, actor: AccountId) {
    use tracker_core::{ActorId, AddTask, HlcClock, OpId, OpMeta, TaskId, add_task};
    let mut write = store.begin_write().expect("write");
    let (_, device) = write.local_identity().expect("read").expect("identity");
    let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
    let meta = OpMeta {
        id: OpId::from(uuid_v4()),
        device,
        actor: ActorId::from_bytes(*actor.as_bytes()),
        hlc: clock.tick(now()).expect("tick"),
    };
    let op = add_task(
        write.view(),
        AddTask {
            project: project(),
            task: TaskId::from_bytes([77; 16]),
            title: "Imported".to_owned(),
            notes: None,
            due: None,
            priority: None,
            labels: Default::default(),
            assignee: None,
            created: now(),
            recurrence: None,
        },
        meta,
    )
    .expect("task");
    write.append(&op, now()).expect("append");
    write.commit().expect("commit");
}

fn uuid_v4() -> uuid::Uuid {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("random");
    uuid::Uuid::from_bytes(bytes)
}

#[test]
fn a_person_on_the_roster_under_another_account_is_refused() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    // Bob again, with a new account that kept his person ID.
    let eve = account_as(&relay, 5, Some(bob.person()), false);
    assert_eq!(eve.person(), bob.person());

    assert!(matches!(
        alice.invite(&relay, &eve.code()),
        Err(SharingError::PersonOnRoster)
    ));
    assert_eq!(relay_roster(&relay, &mut alice).head.get(), 2);
    assert_eq!(alice.store.outgoing_invitations().expect("sent").len(), 1);
    assert!(mailbox(&relay, &eve).is_empty());
}

#[test]
fn only_an_own_project_in_the_store_can_be_shared() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    let carol = invitee(&relay, 3);

    let missing = alice
        .engine(&relay)
        .invite(
            ProjectId::from_bytes([9; 16]),
            &bob.code(),
            Some("Ray"),
            &mut random(),
            now(),
        )
        .expect_err("no such project");
    assert!(matches!(missing, SharingError::ProjectNotFound));

    // Bob holds Alice's project as a shared one (type 04), as accepting it
    // would write, and cannot invite to it.
    let (mut bob, _) = joined(&relay, &mut alice, bob);
    assert!(matches!(
        bob.invite(&relay, &carol.code()),
        Err(SharingError::NotOwnProject)
    ));
}

/// Alice invites Bob, and Bob accepts with her share code.
fn joined(relay: &InProcess, alice: &mut Device, mut bob: Device) -> (Device, ()) {
    alice.invite(relay, &bob.code()).expect("invite");
    bob.accept_from(relay, &alice.code()).expect("accept");
    (bob, ())
}

/// As `joined`, with a type `04` record written by hand, which accepting
/// would never write: it names `owner_key` as the owner's account key.
fn joined_with_key(
    relay: &InProcess,
    alice: &mut Device,
    mut bob: Device,
    owner_key: [u8; 32],
) -> (Device, Vec<u8>) {
    alice.invite(relay, &bob.code()).expect("invite");
    let invitation = mailbox(relay, &bob).remove(0);
    let content = open(&invitation, &bob, alice.device_key(), 1);
    let record = SharingRecord::SharedProject {
        project_id: content.project_id,
        project_stream: *invitation.stream.as_bytes(),
        owner_account: *alice.account().as_bytes(),
        owner_account_key: owner_key,
        op_id_key: content.op_id_key,
        keys: content.keys,
    }
    .encode()
    .to_vec();
    append_keyring_record(relay, &bob, &record);
    bob.sync(relay);
    (bob, record)
}

#[test]
fn a_member_pulls_and_verifies_the_roster_it_is_listed_on() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);

    let (mut bob, _) = joined(&relay, &mut alice, bob);

    let stream = alice.stream(&relay);
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    assert_eq!(
        bob.store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .len(),
        2
    );
    let shared = bob.store.shared_projects().expect("shared");
    assert_eq!(shared[0].role, SharedRole::Joined { left: false });
    let roster = bob
        .engine(&relay)
        .roster(project())
        .expect("roster")
        .expect("shared");
    assert_eq!(roster.people.len(), 2);
    assert!(roster.people[0].is_owner);
    assert_eq!(roster.people[1].person, bob.person());
}

#[test]
fn a_roster_whose_owner_key_is_not_the_shared_projects_is_a_fault() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);

    let (mut bob, _) = joined_with_key(&relay, &mut alice, bob, [9; 32]);

    let synced = bob.sync(&relay);
    assert_eq!(
        synced.sharing.faults,
        vec![(project(), RosterFault::OwnerKey)]
    );
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    let stream = alice.stream(&relay);
    assert!(
        bob.store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .is_empty()
    );
}

/// Alice shares with Bob, then a new device of hers syncs for the first
/// time through `rewrite`.
fn second_device_reading(rewrite: impl Fn(&mut Response) + 'static) -> (Device, SyncOutcome) {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(1);
    let file = secrets(home.path());
    join_account(&mut store, &relay, &mut random(), enroll(&phrase, &file)).expect("join");
    let mut device = Device { home, store };
    let outcome = device.sync(&rewriting(&relay, rewrite));
    (device, outcome)
}

fn json_body(response: &Response) -> serde_json::Value {
    serde_json::from_slice(&response.body).expect("JSON")
}

#[test]
fn a_tampered_roster_entry_is_a_relay_fault_and_is_not_stored() {
    let (device, outcome) = second_device_reading(|response| {
        let mut body = json_body(response);
        if let Some(entry) = body["entries"]
            .as_array_mut()
            .and_then(|entries| entries.get_mut(1))
        {
            let sig = entry["sig"].as_str().expect("sig").to_owned();
            let first = if sig.starts_with('A') { 'B' } else { 'A' };
            entry["sig"] = serde_json::Value::String(format!("{first}{}", &sig[1..]));
        }
        response.body = serde_json::to_vec(&body).expect("JSON");
    });

    assert_eq!(
        outcome.sharing.faults,
        vec![(
            project(),
            RosterFault::Invalid {
                index: 2,
                error: InvalidRosterEntry::Signature
            }
        )]
    );
    let owner = tracker_core::SyncAccountId::from_bytes(*device.account().as_bytes());
    let shared = device.store.shared_projects().expect("shared");
    let entries = device
        .store
        .roster_entries(owner, &shared[0].stream)
        .expect("entries");
    assert_eq!(entries.len(), 1, "only the verified entry is stored");
    assert!(
        device
            .store
            .sync_status()
            .expect("status")
            .last_error
            .is_some_and(|error| error.contains("roster")),
        "the fault is reported"
    );
}

#[test]
fn an_entry_of_an_unknown_type_needs_an_upgrade() {
    let (outcome, _) = serve_owner_signed_third_entry(|_| vec![9, 1, 2, 3]);

    assert_eq!(
        outcome.sharing.faults,
        vec![(project(), RosterFault::UpgradeNeeded { index: 3 })]
    );
}

/// A raise, roster record `06` of the second stage of device removal, stops
/// this version as any type it lacks does ("Older clients": a Stage 1
/// client stops at `06`).
#[test]
fn a_raise_of_the_epoch_needs_an_upgrade() {
    let (outcome, entries) = serve_owner_signed_third_entry(|member| match member.record() {
        Ok(tracker_proto::RosterRecord::Member {
            account_id, epoch, ..
        }) => [
            &[6][..],
            &(epoch + 1).to_be_bytes(),
            account_id.as_bytes(),
            &1_u32.to_be_bytes(),
        ]
        .concat(),
        other => panic!("entry 2 adds the member: {other:?}"),
    });

    assert_eq!(
        outcome.sharing.faults,
        vec![(project(), RosterFault::UpgradeNeeded { index: 3 })]
    );
    assert_eq!(entries, 2, "the raise is not stored");
}

/// A valid removal entry is verified and stored like any other.
#[test]
fn a_removal_entry_is_verified_and_stored() {
    let (outcome, entries) = serve_owner_signed_third_entry(|member| match member.record() {
        Ok(tracker_proto::RosterRecord::Member {
            account_id, epoch, ..
        }) => tracker_proto::RosterRecord::Remove {
            account_id,
            new_epoch: epoch + 1,
        }
        .encode()
        .into_bytes(),
        other => panic!("entry 2 adds the member: {other:?}"),
    });

    assert_eq!(outcome.sharing.faults, vec![]);
    assert_eq!(entries, 3);
}

/// Serves a third roster entry with the record that `record` makes from
/// entry 2, signed by the owner's device, to another device of the owner,
/// and syncs it. Returns the outcome and how many entries it then stores.
fn serve_owner_signed_third_entry(
    record: impl Fn(&RosterEntry) -> Vec<u8>,
) -> (tracker_sync::SyncOutcome, usize) {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    let roster = relay_roster(&relay, &mut alice);
    // An entry that Alice's device signed, of a type this version lacks.
    let keys = secrets(alice.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    let head = &roster.entries[1];
    let mut unknown = RosterEntry {
        v: tracker_proto::VERSION,
        owner: head.owner,
        stream: head.stream,
        index: Sequence::new(3).expect("index"),
        prev: head.chain_hash().expect("hash"),
        device: head.device,
        record: RosterRecordBytes::try_from(record(head)).expect("record"),
        sig: RosterSignature::from_bytes([0; 64]),
    };
    unknown.sig =
        RosterSignature::from_bytes(keys.device.sign(&unknown.signature_frame().expect("frame")));
    let extra = serde_json::to_value(&unknown).expect("JSON");
    let serving = rewriting(&relay, move |response| {
        let mut body = json_body(response);
        if let Some(entries) = body["entries"].as_array_mut() {
            entries.push(extra.clone());
            body["head"] = serde_json::json!("3");
        }
        response.body = serde_json::to_vec(&body).expect("JSON");
    });
    let mut other = second_device(&relay, 1);
    // Read from the start again through the rewrite.
    let stream = other.stream(&relay);
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    assert_eq!(
        other
            .store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .len(),
        2
    );

    let outcome = other.sync(&serving);

    let stored = other
        .store
        .roster_entries(owner, stream.as_bytes())
        .expect("entries")
        .len();
    (outcome, stored)
}

#[test]
fn a_truncated_roster_or_a_head_below_the_verified_one_is_a_fault() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");

    let truncated = rewriting(&relay, |response| {
        response.status = 200;
        response.body = br#"{"head":"1","entries":[]}"#.to_vec();
    });
    let outcome = alice.sync(&truncated);
    assert_eq!(
        outcome.sharing.faults,
        vec![(project(), RosterFault::Behind { verified: 2 })]
    );

    let behind = rewriting(&relay, |response| {
        response.status = 400;
        response.body = br#"{"code":"invalid_cursor"}"#.to_vec();
    });
    let outcome = alice.sync(&behind);
    assert_eq!(
        outcome.sharing.faults,
        vec![(project(), RosterFault::Behind { verified: 2 })]
    );

    let missing = rewriting(&relay, |response| {
        response.status = 404;
        response.body = br#"{"code":"not_found"}"#.to_vec();
    });
    let outcome = alice.sync(&missing);
    assert_eq!(
        outcome.sharing.faults,
        vec![(project(), RosterFault::Missing { verified: 2 })]
    );
    // An invitation is refused while the relay is at fault.
    let carol = invitee(&relay, 3);
    assert!(matches!(
        alice.invite(&missing, &carol.code()),
        Err(SharingError::Roster(RosterFault::Missing { verified: 2 }))
    ));
    // The verified entries stay.
    let stream = alice.stream(&relay);
    let owner = tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes());
    assert_eq!(
        alice
            .store
            .roster_entries(owner, stream.as_bytes())
            .expect("entries")
            .len(),
        2
    );
}

/// The two crates encode one invitation's frames alike: tracker-crypto seals
/// and signs, tracker-proto frames it for the relay.
#[test]
fn tracker_crypto_and_tracker_proto_frame_an_invitation_alike() {
    let seed = KemSeed::generate(KemAlgorithm::XWing, &mut random()).expect("seed");
    let header = tracker_crypto::InvitationHeader {
        sender_account: [1; 32],
        recipient_account: [2; 32],
        project_stream: [3; 32],
        invite_id: [4; 32],
        alg: KemAlgorithm::XWing.tag(),
        device: [5; 16],
    };
    let content = InvitationContent {
        project_id: [6; 16],
        op_id_key: tracker_crypto::ProjectOpIdKey::from_bytes([7; 32]),
        keys: tracker_crypto::EpochKeys::new(vec![ProjectKey::from_bytes([8; 32])]).expect("keys"),
        project_name: PROJECT_NAME.to_owned(),
        owner_name: "Ray".to_owned(),
    };
    let sealed = content
        .seal(&header, &seed.public_key(), &mut random())
        .expect("seal");
    let wire = tracker_proto::InvitationHeader {
        sender: SyncAccountId::from_bytes(header.sender_account),
        recipient: SyncAccountId::from_bytes(header.recipient_account),
        stream: StreamId::from_bytes(header.project_stream),
        id: tracker_proto::InvitationId::from_bytes(header.invite_id),
        alg: tracker_proto::KemAlg::new(header.alg).expect("alg"),
        device: DeviceId::from_bytes(header.device),
    };
    let kem_ct = tracker_proto::KemCiphertext::try_from(sealed.kem_ct().to_vec()).expect("kem_ct");
    let ciphertext =
        tracker_proto::Ciphertext::try_from(sealed.ciphertext().to_vec()).expect("ciphertext");

    assert_eq!(header.key_info(), wire.key_info());
    assert_eq!(header.aad(sealed.kem_ct()), wire.aad(&kem_ct));
    assert_eq!(
        sealed.signature_frame(),
        wire.signature_frame(&kem_ct, &ciphertext)
    );
}
