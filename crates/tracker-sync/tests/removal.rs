//! Removing a member (docs/sync-encryption.md, "Removing a member"; ADR
//! 0019): the owner's procedure, run on the in-process relay, interrupted
//! after each request and finished by any device of the owner; unassigning;
//! sealing unsent changes again; and what every device does with it: the
//! verdicts for envelopes of closed epochs, waiting for a cut, checking
//! applied envelopes again when one arrives, key updates and each of the
//! recipient's checks, invitations that hold fewer epochs, a removed member
//! invited again, and the removed member's own device. Last, a property
//! test: over random adds, removals, adds again and writes, with a removed
//! member who keeps writing with a relay's help and a relay that delivers
//! late, every honest device ends with the same project and verdicts.
//!
//! What a correct relay never serves comes from `RemovalRelay`
//! (tests/support/removal.rs), a wrong manifest or a key update that the
//! relay's own checks refuse, or from editing the relay's database, for an
//! envelope that it lost.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use proptest::prelude::*;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use support::{
    BeforeFirstPush, InProcess, add_task, random, removal::RemovalRelay, secrets, sharing::*,
};
use tracker_core::{
    AccountId, ActorId, Hlc, HlcClock, Op, OpId, OpKind, OpMeta, TaskId, TaskPatch, TaskStatus,
    change_status, set_task_fields,
};
use tracker_crypto::{
    KeyEpoch, KeyUpdateContent, KeyUpdateHeader, ProjectKey, SealedKeyUpdate, SharingRecord,
};
use tracker_proto::{
    Ciphertext, DeviceId, Entry, Envelope, EnvelopeDigest, EnvelopeHeader, EnvelopeSignature,
    InvalidManifest, KemAlg, KemCiphertext, KemKeyHash, KeyUpdate, KeyUpdateId, KeyUpdateSignature,
    KeyUpdates, Pull, RosterRecord, Sequence, StreamId, SyncAccountId, VERSION, WireOpId,
    from_json,
};
use tracker_sync::{
    DeviceSecrets, KeyUpdateFault, Method, RemovalOutcome, RemovalStep, Request, Response,
    RosterFault, SecretStore, SenderCheck, SharingError, SyncError, Transport, TransportError,
};

fn keys(device: &Device) -> DeviceSecrets {
    secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets")
}

fn device_id(device: &Device) -> DeviceId {
    let (_, id) = device.store.local_identity().expect("read").expect("id");
    DeviceId::from_bytes(*id.as_bytes())
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("random");
    bytes
}

fn core(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

/// A relay with removal, on a database file a test can edit.
fn relay_file() -> (tempfile::TempDir, PathBuf, InProcess) {
    let dir = tempfile::tempdir().expect("relay dir");
    let database = dir.path().join("relay.sqlite3");
    let relay = InProcess::at(&database).with_removal();
    (dir, database, relay)
}

/// Alice owns `PROJECT` with one task; Bob and Carol accepted, and Dave too
/// if asked for. The roster epoch is `epoch`.
struct Party {
    _dir: tempfile::TempDir,
    database: PathBuf,
    relay: InProcess,
    stream: StreamId,
    epoch: u32,
    alice: Device,
    bob: Device,
    carol: Device,
    dave: Option<Device>,
}

fn party() -> Party {
    party_with(false, 1)
}

/// As `party`, with Dave if `dave`, and with the project's key epoch
/// `first` before it is shared, so that roster entry 1 names it.
fn party_with(dave: bool, first: u32) -> Party {
    let (dir, database, relay) = relay_file();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Write the script");
    alice.sync(&relay);
    let stream = alice.stream(&relay);
    for epoch in 2..=first {
        append_owner_key(&relay, &alice, stream, epoch);
        alice.sync(&relay);
    }
    let mut members = Vec::new();
    for seed in [2, 3].into_iter().chain(dave.then_some(4)) {
        let mut member = invitee(&relay, seed);
        alice.invite(&relay, &member.code()).expect("invite");
        member.accept_from(&relay, &alice.code()).expect("accepts");
        members.push(member);
    }
    alice.sync(&relay);
    for member in &mut members {
        member.sync(&relay);
    }
    let mut members = members.into_iter();
    Party {
        _dir: dir,
        database,
        relay,
        stream,
        epoch: first,
        alice,
        bob: members.next().expect("Bob"),
        carol: members.next().expect("Carol"),
        dave: members.next(),
    }
}

/// Appends a key for `epoch` to the owner's keyring, as a removal's step 2
/// does, but with a key of the test's own.
fn append_owner_key(relay: &impl Transport, owner: &Device, stream: StreamId, epoch: u32) {
    let record = tracker_crypto::KeyringRecord::ProjectKey {
        project_id: PROJECT,
        stream: *stream.as_bytes(),
        epoch: KeyEpoch::new(epoch).expect("epoch"),
        key: ProjectKey::from_bytes([0x40 + u8::try_from(epoch).expect("small"); 32]),
    };
    append_keyring_record(relay, owner, &record.encode());
}

impl Party {
    fn owner(&self) -> SyncAccountId {
        self.alice.account()
    }

    /// Alice removes `account` through `relay`.
    fn remove_via(
        &mut self,
        relay: &impl Transport,
        account: SyncAccountId,
    ) -> Result<RemovalOutcome, SharingError> {
        self.alice
            .engine(relay)
            .remove_member(project(), core(account), &mut random(), now())
    }

    /// Alice removes `account`, completely.
    fn remove(&mut self, account: SyncAccountId) -> RemovalOutcome {
        let relay = self.relay.clone();
        let outcome = self.remove_via(&relay, account).expect("removed");
        assert_eq!(outcome.waiting, None, "complete");
        self.epoch += 1;
        outcome
    }

    fn remove_carol(&mut self) -> RemovalOutcome {
        let carol = self.carol.account();
        self.remove(carol)
    }

    /// The content key Alice holds for `epoch`.
    fn key(&mut self, epoch: u32) -> [u8; 32] {
        let relay = self.relay.clone();
        held_key(&mut self.alice, &relay, epoch).expect("Alice holds the key")
    }

    /// The envelopes of `epoch` that the relay's stream holds.
    fn relay_envelopes(&self, epoch: u32) -> Vec<Envelope> {
        self.relay
            .entries(*self.owner().as_bytes(), *self.stream.as_bytes())
            .into_iter()
            .map(|entry| entry.envelope)
            .filter(|envelope| envelope.key_epoch == epoch)
            .collect()
    }

    /// The records of the relay's roster.
    fn roster(&mut self) -> Vec<RosterRecord> {
        let relay = self.relay.clone();
        records(&relay_roster(&relay, &mut self.alice))
    }

    /// Edits the relay's database directly, as a relay that loses data.
    fn edit_relay(&self, sql: &str, params: impl rusqlite::Params) {
        let connection = rusqlite::Connection::open(&self.database).expect("open");
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .expect("timeout");
        connection.execute(sql, params).expect("edit");
    }

    /// Puts `envelope` in place of the one with wire op ID `replaced` in the
    /// relay's database, as a relay that shows the owner another envelope
    /// than it showed a member.
    fn replace_envelope(&self, replaced: WireOpId, envelope: &Envelope) {
        self.edit_relay(
            "UPDATE entries SET op_id = ?4, key_epoch = ?5, device = ?6, ciphertext = ?7, sig = ?8
             WHERE account_id = ?1 AND stream_id = ?2 AND op_id = ?3",
            rusqlite::params![
                self.owner().as_bytes(),
                self.stream.as_bytes(),
                replaced.as_bytes(),
                envelope.op_id.as_bytes(),
                envelope.key_epoch,
                envelope.device.as_bytes(),
                envelope.ciphertext.as_bytes(),
                envelope.sig.as_bytes(),
            ],
        );
    }

    /// A key update from Alice's device to `to` for `epoch`, carrying `key`,
    /// after `alter` changed its header or content before sealing.
    fn key_update_with(
        &self,
        key: [u8; 32],
        to: &Device,
        epoch: u32,
        alter: impl FnOnce(&mut KeyUpdateHeader, &mut KeyUpdateContent),
    ) -> KeyUpdate {
        let public = to.seed().public_key();
        let mut header = KeyUpdateHeader {
            sender_account: *self.owner().as_bytes(),
            recipient_account: *to.account().as_bytes(),
            project_stream: *self.stream.as_bytes(),
            update_id: random_bytes(),
            alg: public.alg().tag(),
            kem_key: public.hash(),
            device: *device_id(&self.alice).as_bytes(),
            epoch: KeyEpoch::new(epoch).expect("epoch"),
        };
        let mut content = KeyUpdateContent {
            project_id: PROJECT,
            epoch: KeyEpoch::new(epoch).expect("epoch"),
            content_key: ProjectKey::from_bytes(key),
        };
        alter(&mut header, &mut content);
        // Seal with the header's key fields as they must be for sealing, then
        // put the altered ones back.
        let sealing = KeyUpdateHeader {
            alg: public.alg().tag(),
            kem_key: public.hash(),
            epoch: content.epoch,
            ..header
        };
        let sealed = content
            .seal(&sealing, &public, &mut random())
            .expect("seal");
        let sealed = SealedKeyUpdate::new(
            header,
            sealed.kem_ct().to_vec(),
            sealed.ciphertext().to_vec(),
        )
        .expect("lengths");
        wire(&sealed, sealed.sign(&keys(&self.alice).device))
    }

    fn key_update(&self, key: [u8; 32], to: &Device, epoch: u32) -> KeyUpdate {
        self.key_update_with(key, to, epoch, |_, _| {})
    }

    /// Posts a key update into `to`'s key updates, as Alice.
    fn post(&self, relay: &impl Transport, to: &Device, update: &KeyUpdate) {
        let token = sign_in(relay, &self.alice);
        let _: KeyUpdate = call(
            relay,
            Method::Post,
            &format!("/v1/accounts/{}/key-updates", to.account()),
            Some(serde_json::to_vec(update)),
            Some(&token),
        )
        .expect("posted");
    }
}

fn wire(sealed: &SealedKeyUpdate, sig: [u8; 64]) -> KeyUpdate {
    let header = sealed.header();
    KeyUpdate {
        v: VERSION,
        id: KeyUpdateId::from_bytes(header.update_id),
        from: SyncAccountId::from_bytes(header.sender_account),
        to: SyncAccountId::from_bytes(header.recipient_account),
        stream: StreamId::from_bytes(header.project_stream),
        epoch: header.epoch.get(),
        alg: KemAlg::new(header.alg).expect("alg"),
        kem_key: KemKeyHash::from_bytes(header.kem_key),
        device: DeviceId::from_bytes(header.device),
        kem_ct: KemCiphertext::try_from(sealed.kem_ct().to_vec()).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(sealed.ciphertext().to_vec()).expect("ciphertext"),
        sig: KeyUpdateSignature::from_bytes(sig),
    }
}

/// The key updates the relay holds for `device`'s account.
fn pending_updates(relay: &impl Transport, device: &Device) -> Vec<KeyUpdate> {
    let token = sign_in(relay, device);
    let page: KeyUpdates = call(
        relay,
        Method::Get,
        "/v1/key-updates?limit=256",
        None,
        Some(&token),
    )
    .expect("key updates");
    page.updates
}

/// Deletes one of `device`'s key updates, as `device`.
fn delete_update(relay: &impl Transport, device: &Device, id: KeyUpdateId) {
    let token = sign_in(relay, device);
    let _: serde_json::Value = call(
        relay,
        Method::Delete,
        &format!("/v1/key-updates/{id}"),
        None,
        Some(&token),
    )
    .expect("deleted");
}

/// The key a device holds for the project at `epoch`, if any.
fn held_key(device: &mut Device, relay: &impl Transport, epoch: u32) -> Option<[u8; 32]> {
    let engine = device.engine(relay);
    engine
        .project_key(&PROJECT, KeyEpoch::new(epoch).expect("epoch"))
        .map(|(_, key)| *key.expose())
}

fn count_type(device: &Device, record_type: u8) -> usize {
    device
        .keyring_types()
        .into_iter()
        .filter(|kind| *kind == record_type)
        .count()
}

/// The key epoch of the envelope the relay holds last.
fn last_relay_epoch(party: &Party) -> u32 {
    last_entry(party).envelope.key_epoch
}

fn last_entry(party: &Party) -> Entry {
    party
        .relay
        .entries(*party.owner().as_bytes(), *party.stream.as_bytes())
        .pop()
        .expect("an entry")
}

fn fault_reasons(outcome: &tracker_sync::SyncOutcome) -> Vec<String> {
    outcome
        .pull
        .faults
        .iter()
        .map(|(_, error)| error.to_string())
        .collect()
}

/// Whether `device`'s view shows `person` removed from the project.
fn shown_removed(device: &Device, person: AccountId) -> bool {
    device
        .store
        .load_summary()
        .expect("view")
        .people
        .get(&(project(), person))
        .is_some_and(|said| said.removed)
}

fn count_kind(device: &Device, kind: OpKind) -> usize {
    device.count_ops(kind)
}

// The owner's procedure.

#[test]
fn a_removal_is_seen_by_the_owners_other_device_the_remaining_member_and_the_removed_one() {
    let mut party = party();
    let mut laptop = second_device(&party.relay, 1);
    let carol_person = party.carol.person();

    let outcome = party.remove_carol();

    assert_eq!(outcome.account, core(party.carol.account()));
    assert_eq!(outcome.person, carol_person);
    assert_eq!(outcome.new_epoch, 2);
    assert_eq!(outcome.key_updates, 1, "Bob's");
    assert_eq!(outcome.unassigned, 0);
    assert!(matches!(
        party.roster()[..],
        [
            ..,
            RosterRecord::Remove { new_epoch: 2, .. },
            RosterRecord::Cut { epoch: 1, .. }
        ]
    ));
    assert!(
        party
            .alice
            .store
            .outgoing_removals()
            .expect("intents")
            .is_empty()
    );
    assert_eq!(count_kind(&party.alice, OpKind::MemberRemove), 1);
    assert!(shown_removed(&party.alice, carol_person));

    let outcome = laptop.sync(&party.relay);
    assert_eq!(outcome.sharing.removals_completed, 0, "done already");
    assert!(shown_removed(&laptop, carol_person));
    assert_eq!(
        count_kind(&laptop, OpKind::MemberRemove),
        1,
        "no second one"
    );

    let outcome = party.bob.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
    let key = party.key(2);
    assert_eq!(held_key(&mut party.bob, &party.relay, 2), Some(key));
    assert!(shown_removed(&party.bob, carol_person));
    add_task(&mut party.bob.store, PROJECT, "After the removal");
    party.bob.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 2);
    laptop.sync(&party.relay);
    assert!(
        laptop
            .titles(PROJECT)
            .contains(&"After the removal".to_owned())
    );

    let outcome = party.carol.sync(&party.relay);
    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert_eq!(outcome.sharing.removed_from.len(), 1);
    assert_eq!(held_key(&mut party.carol, &party.relay, 2), None);
    assert!(
        !party
            .carol
            .titles(PROJECT)
            .contains(&"After the removal".to_owned())
    );
}

/// Where a removal is interrupted: the request, and whether the relay
/// committed it before the connection dropped.
struct Interruption {
    what: &'static str,
    method: Method,
    path: &'static str,
    after_sending: bool,
    /// The intent's step after it.
    step: RemovalStep,
}

fn interruptions() -> [Interruption; 5] {
    [
        Interruption {
            what: "the key update, lost",
            method: Method::Post,
            path: "/key-updates",
            after_sending: false,
            step: RemovalStep::Intended,
        },
        Interruption {
            what: "the key update, stored",
            method: Method::Post,
            path: "/key-updates",
            after_sending: true,
            step: RemovalStep::Intended,
        },
        Interruption {
            what: "the removal record",
            method: Method::Post,
            path: "/roster",
            after_sending: true,
            step: RemovalStep::KeyUpdatesPosted,
        },
        Interruption {
            what: "the manifest",
            method: Method::Put,
            path: "/cuts/",
            after_sending: true,
            step: RemovalStep::RemovalAppended,
        },
        Interruption {
            what: "the cut",
            method: Method::Post,
            path: "/roster",
            after_sending: true,
            step: RemovalStep::RemovalAppended,
        },
    ]
}

/// Which device of the owner finishes an interrupted removal.
#[derive(Debug, Clone, Copy)]
enum Finisher {
    Same,
    Other,
    Fresh,
}

#[test]
fn an_interrupted_removal_is_finished_by_any_device_of_the_owner() {
    for interruption in interruptions() {
        // Before the removal record, the keyring's type `08` says whom to
        // remove.
        for finisher in &[Finisher::Same, Finisher::Other, Finisher::Fresh] {
            let what = format!("{} by {finisher:?}", interruption.what);
            let mut party = party();
            let mut laptop =
                matches!(finisher, Finisher::Other).then(|| second_device(&party.relay, 1));
            let carol = party.carol.account();
            let carol_person = party.carol.person();
            // The cut is the second roster post.
            let skip = usize::from(interruption.what == "the cut");
            let failing = fail_once(
                &party.relay,
                interruption.method,
                interruption.path,
                skip,
                interruption.after_sending,
            );

            let outcome = party.remove_via(&failing, carol).expect(&what);

            assert_eq!(outcome.waiting, Some(interruption.step), "{what}");
            let intents = party.alice.store.outgoing_removals().expect("intents");
            assert_eq!(intents.len(), 1, "{what}");
            assert_eq!(intents[0].step, interruption.step, "{what}");
            assert_eq!(intents[0].new_epoch, 2, "{what}");

            let relay = party.relay.clone();
            let finished_by = match finisher {
                Finisher::Same => {
                    party.alice.sync(&relay);
                    &party.alice
                }
                Finisher::Other => {
                    let laptop = laptop.as_mut().expect("laptop");
                    let outcome = laptop.sync(&relay);
                    assert_eq!(outcome.sharing.removals_completed, 1, "{what}");
                    laptop
                }
                Finisher::Fresh => {
                    laptop = Some(second_device(&relay, 1));
                    laptop.as_ref().expect("laptop")
                }
            };
            assert!(shown_removed(finished_by, carol_person), "{what}");
            assert!(
                matches!(
                    party.roster()[..],
                    [
                        ..,
                        RosterRecord::Remove { new_epoch: 2, .. },
                        RosterRecord::Cut { epoch: 1, .. }
                    ]
                ),
                "{what}"
            );
            // The device that was interrupted forgets its intent, and writes
            // no second `member.remove`.
            party.alice.sync(&relay);
            assert!(
                party
                    .alice
                    .store
                    .outgoing_removals()
                    .expect("intents")
                    .is_empty(),
                "{what}"
            );
            assert_eq!(count_kind(&party.alice, OpKind::MemberRemove), 1, "{what}");
            let outcome = party.bob.sync(&relay);
            assert_eq!(outcome.sharing.key_updates_applied, 1, "{what}");
            add_task(&mut party.bob.store, PROJECT, "At epoch 2");
            party.bob.sync(&relay);
            assert_eq!(last_relay_epoch(&party), 2, "{what}");
        }
    }
}

/// Before Alice's removal record, Bob pushes a change; Alice's device reads
/// the stream from a lagging copy that lacks it, so the relay refuses her
/// first cut, and she builds the manifest again.
struct Lagging {
    inner: InProcess,
    stream: StreamId,
    bob: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    lagged: AtomicBool,
}

impl Transport for Lagging {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post && request.path.ends_with("/roster") {
            let hook = self.bob.lock().expect("hook").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let read_from_start = request.method == Method::Get
            && request
                .path
                .contains(&format!("streams/{}?after=0", self.stream));
        if read_from_start
            && self.bob.lock().expect("hook").is_none()
            && !self.lagged.swap(true, Ordering::SeqCst)
        {
            let mut response = self.inner.send(request)?;
            let mut pull: Pull = from_json(&response.body).expect("pull");
            pull.entries.pop();
            pull.head = pull
                .entries
                .last()
                .map_or(Sequence::ZERO, |entry| entry.seq);
            response.body = serde_json::to_vec(&pull).expect("JSON");
            return Ok(response);
        }
        self.inner.send(request)
    }
}

#[test]
fn a_member_pushing_during_a_removal_is_in_the_cut_after_the_owner_rebuilds_it() {
    let Party {
        relay,
        stream,
        mut alice,
        bob,
        carol,
        ..
    } = party();
    let lagging = Lagging {
        inner: relay.clone(),
        stream,
        bob: Mutex::new(Some(Box::new({
            let relay = relay.clone();
            let mut bob = bob;
            move || {
                add_task(&mut bob.store, PROJECT, "Just in time");
                bob.sync(&relay);
            }
        }))),
        lagged: AtomicBool::new(false),
    };

    let outcome = alice
        .engine(&lagging)
        .remove_member(project(), core(carol.account()), &mut random(), now())
        .expect("removed");

    assert!(lagging.lagged.load(Ordering::SeqCst), "a stale read");
    assert_eq!(outcome.waiting, None);
    let listed = relay
        .entries(*alice.account().as_bytes(), *stream.as_bytes())
        .iter()
        .filter(|entry| entry.envelope.key_epoch == 1)
        .count() as u64;
    let roster = records(&relay_roster(&relay, &mut alice));
    assert!(
        roster.iter().any(
            |record| matches!(record, RosterRecord::Cut { epoch: 1, count, .. } if *count == listed)
        ),
        "{roster:?}"
    );
    let mut laptop = second_device(&relay, 1);
    let outcome = laptop.sync(&relay);
    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert!(laptop.titles(PROJECT).contains(&"Just in time".to_owned()));
}

/// Adds a task as `owner` and gives it to `person` with `status`.
fn add_assigned(owner: &mut Device, title: &str, person: AccountId, status: TaskStatus) -> TaskId {
    add_task(&mut owner.store, PROJECT, title);
    let mut write = owner.store.begin_write().expect("write");
    let (actor, device) = support::store_identity(&write);
    let task = write
        .view()
        .tasks
        .values()
        .find(|task| task.title == title)
        .expect("the task")
        .id;
    let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
    let mut meta = || OpMeta {
        id: OpId::from_bytes(random_bytes()),
        device,
        actor: ActorId::from_bytes(*actor.as_bytes()),
        hlc: clock.tick(now()).expect("tick"),
    };
    let patch = TaskPatch {
        assignee: Some(Some(person)),
        ..TaskPatch::default()
    };
    let op = set_task_fields(write.view(), task, patch, meta()).expect("assign");
    write.append(&op, now()).expect("append");
    if status != TaskStatus::Pending {
        for op in change_status(write.view(), task, status, now(), meta()).expect("status") {
            write.append(&op, now()).expect("append");
        }
    }
    write.commit().expect("commit");
    task
}

fn assignee(device: &Device, task: TaskId) -> Option<AccountId> {
    device.store.load_summary().expect("view").tasks[&task].assignee
}

#[test]
fn a_removal_unassigns_the_persons_open_tasks_and_keeps_finished_ones() {
    let mut party = party();
    let carol = party.carol.person();
    let tasks: Vec<(TaskStatus, TaskId)> = [
        TaskStatus::Pending,
        TaskStatus::Active,
        TaskStatus::Waiting,
        TaskStatus::Done,
        TaskStatus::Cancelled,
    ]
    .into_iter()
    .map(|status| {
        let title = format!("{status:?} for Carol");
        (
            status,
            add_assigned(&mut party.alice, &title, carol, status),
        )
    })
    .collect();
    party.alice.sync(&party.relay);

    let outcome = party.remove_carol();

    assert_eq!(outcome.unassigned, 3);
    for (status, task) in &tasks {
        let kept = matches!(status, TaskStatus::Done | TaskStatus::Cancelled);
        assert_eq!(
            assignee(&party.alice, *task),
            kept.then_some(carol),
            "{status:?}"
        );
    }
    party.bob.sync(&party.relay);
    for (status, task) in &tasks {
        let kept = matches!(status, TaskStatus::Done | TaskStatus::Cancelled);
        assert_eq!(
            assignee(&party.bob, *task),
            kept.then_some(carol),
            "{status:?}"
        );
    }

    // A later assignment, as from a device that had not seen the removal, is
    // not cleared again.
    let late = add_assigned(&mut party.bob, "Late for Carol", carol, TaskStatus::Pending);
    party.bob.sync(&party.relay);
    let outcome = party.alice.sync(&party.relay);
    assert_eq!(outcome.sharing.removals_completed, 0);
    assert_eq!(assignee(&party.alice, late), Some(carol));
    party.alice.sync(&party.relay);
    assert_eq!(assignee(&party.alice, late), Some(carol));
}

#[test]
fn an_unsent_change_sealed_at_the_closed_epoch_is_sealed_again_at_the_new_one() {
    let mut party = party();
    add_task(&mut party.bob.store, PROJECT, "Sealed too early");
    // Bob's device seals it at epoch 1, and loses the connection.
    let dropping = fail_once(&party.relay, Method::Post, "/ops", 0, false);
    let _ = tracker_sync::sync_once(
        &mut party.bob.store,
        &dropping,
        &secrets(party.bob.home.path()),
        &mut random(),
        now(),
        None,
    )
    .expect_err("the push is lost");
    let sealed = party.bob.store.outbox().expect("outbox");
    let sealed: Vec<Envelope> = sealed
        .iter()
        .filter_map(|entry| entry.envelope.as_deref())
        .map(|json| from_json(json.as_bytes()).expect("envelope"))
        .collect();
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].key_epoch, 1);

    party.remove_carol();
    let outcome = party.bob.sync(&party.relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert_eq!(outcome.push.pushed, 1);
    let last = last_entry(&party);
    assert_eq!(last.envelope.op_id, sealed[0].op_id, "the same wire op ID");
    assert_eq!(last.envelope.key_epoch, 2);
    assert!(party.bob.store.outbox().expect("outbox").is_empty());
    party.alice.sync(&party.relay);
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"Sealed too early".to_owned())
    );
}

#[test]
fn withdrawing_an_invitation_is_a_removal() {
    let mut party = party();
    let mut eve = invitee(&party.relay, 5);
    party
        .alice
        .invite(&party.relay, &eve.code())
        .expect("invite Eve");
    assert_eq!(mailbox(&party.relay, &eve).len(), 1);
    let eve_person = eve.person();

    let outcome = party.remove(eve.account());

    assert_eq!(outcome.person, eve_person);
    assert_eq!(outcome.key_updates, 2, "Bob and Carol");
    assert!(
        mailbox(&party.relay, &eve).is_empty(),
        "the invitation is gone"
    );
    assert!(shown_removed(&party.alice, eve_person));
    eve.sync(&party.relay);
    assert!(eve.seen_invitations(&party.relay).is_empty());
    let outcome = party.carol.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
}

#[test]
fn a_removed_member_invited_again_rejoins_as_the_same_person() {
    let mut party = party();
    let carol_person = party.carol.person();
    party.remove_carol();
    party.bob.sync(&party.relay);
    add_task(&mut party.bob.store, PROJECT, "While Carol was away");
    party.bob.sync(&party.relay);
    party.carol.sync(&party.relay);
    assert_eq!(count_type(&party.carol, 4), 1);

    let invited = party
        .alice
        .invite(&party.relay, &party.carol.code())
        .expect("invited again");

    assert!(invited.added, "a new roster entry");
    assert_eq!(invited.person, carol_person);
    assert!(matches!(
        party.roster().last(),
        Some(RosterRecord::Member { epoch: 2, .. })
    ));
    assert!(!shown_removed(&party.alice, carol_person));
    assert_eq!(count_kind(&party.alice, OpKind::MemberInvite), 3);

    party.carol.sync(&party.relay);
    let id = party.carol.invitation(&party.relay);
    let accepted = party
        .carol
        .accept(&party.relay, &id, SenderCheck::KnownOwner)
        .expect("accepted again");

    assert!(accepted.already_joined);
    assert_eq!(count_type(&party.carol, 4), 1, "no second type 04");
    assert_eq!(count_type(&party.carol, 5), 1, "epoch 2 as type 05");
    assert!(
        party
            .carol
            .store
            .removed_projects()
            .expect("removed")
            .is_empty()
    );
    let titles = party.carol.titles(PROJECT);
    assert!(
        titles.contains(&"While Carol was away".to_owned()),
        "{titles:?}"
    );
    add_task(&mut party.carol.store, PROJECT, "Carol is back");
    party.carol.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 2);
    party.bob.sync(&party.relay);
    assert!(
        party
            .bob
            .titles(PROJECT)
            .contains(&"Carol is back".to_owned())
    );
}

// What is refused before anything changes.

#[test]
fn a_removal_is_refused_before_anything_changes() {
    // A relay that does not enforce removal.
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    bob.accept_from(&relay, &alice.code()).expect("accepts");
    let before = relay_roster(&relay, &mut alice).entries.len();
    let error = alice
        .engine(&relay)
        .remove_member(project(), core(bob.account()), &mut random(), now())
        .expect_err("refused");
    assert!(
        matches!(error, SharingError::RelayWithoutRemoval),
        "{error}"
    );
    assert_eq!(relay_roster(&relay, &mut alice).entries.len(), before);
    assert!(alice.store.outgoing_removals().expect("intents").is_empty());

    let mut party = party_with(true, 1);
    let before = party.roster().len();
    let relay = party.relay.clone();
    let stranger = invitee(&relay, 7);
    type Case = (&'static str, SyncAccountId, fn(&SharingError) -> bool);
    let cases: [Case; 2] = [
        ("the owner", party.owner(), |error| {
            matches!(error, SharingError::RemoveOwner)
        }),
        ("not on the roster", stranger.account(), |error| {
            matches!(error, SharingError::NotAMember)
        }),
    ];
    for (what, account, expected) in cases {
        let error = party.remove_via(&relay, account).expect_err(what);
        assert!(expected(&error), "{what}: {error}");
        assert_eq!(party.roster().len(), before, "{what}");
        assert!(
            party
                .alice
                .store
                .outgoing_removals()
                .expect("intents")
                .is_empty()
        );
    }
    // A member removes no one.
    let error = party
        .bob
        .engine(&relay)
        .remove_member(project(), core(party.carol.account()), &mut random(), now())
        .expect_err("a member");
    assert!(matches!(error, SharingError::RemoveNotOwner), "{error}");
    // Removed already.
    party.remove_carol();
    let before = party.roster().len();
    let carol = party.carol.account();
    let error = party
        .remove_via(&relay, carol)
        .expect_err("removed already");
    assert!(matches!(error, SharingError::AlreadyRemoved), "{error}");
    assert_eq!(party.roster().len(), before);
    // A removal this device has not finished.
    let dave = party.dave.as_ref().expect("Dave").account();
    let failing = fail_once(&relay, Method::Put, "/cuts/", 0, false);
    let outcome = party.remove_via(&failing, dave).expect("interrupted");
    assert_eq!(outcome.waiting, Some(RemovalStep::RemovalAppended));
    let bob = party.bob.account();
    let before = party.roster().len();
    let error = party.remove_via(&relay, bob).expect_err("in progress");
    assert!(matches!(error, SharingError::RemovalInProgress), "{error}");
    assert_eq!(party.roster().len(), before);
}

/// Opens a key update to `to` with their seed: the content key it carries.
fn carried_key(update: &KeyUpdate, to: &Device) -> [u8; 32] {
    let header = KeyUpdateHeader {
        sender_account: *update.from.as_bytes(),
        recipient_account: *update.to.as_bytes(),
        project_stream: *update.stream.as_bytes(),
        update_id: *update.id.as_bytes(),
        alg: update.alg.get(),
        kem_key: *update.kem_key.as_bytes(),
        device: *update.device.as_bytes(),
        epoch: KeyEpoch::new(update.epoch).expect("epoch"),
    };
    let sealed = SealedKeyUpdate::new(
        header,
        update.kem_ct.as_bytes().to_vec(),
        update.ciphertext.as_bytes().to_vec(),
    )
    .expect("lengths");
    *sealed
        .open(&to.seed(), &PROJECT)
        .expect("opens")
        .content_key
        .expose()
}

/// The keys the relay holds in key updates to `to`, by epoch.
fn carried_keys(relay: &impl Transport, to: &Device) -> Vec<(u32, [u8; 32])> {
    pending_updates(relay, to)
        .iter()
        .map(|update| (update.epoch, carried_key(update, to)))
        .collect()
}

#[test]
fn a_removal_begun_for_one_member_is_finished_before_another_member_is_removed() {
    let mut party = party();
    let mut laptop = second_device(&party.relay, 1);
    let relay = party.relay.clone();
    let (bob, carol) = (party.bob.account(), party.carol.account());
    // The phone begins removing Carol and stops before the removal record:
    // Bob already holds a key update for epoch 2.
    let failing = fail_once(&relay, Method::Post, "/roster", 0, false);
    let outcome = party.remove_via(&failing, carol).expect("interrupted");
    assert_eq!(outcome.waiting, Some(RemovalStep::KeyUpdatesPosted));
    let sent_to_bob = carried_keys(&relay, &party.bob);
    assert_eq!(sent_to_bob.len(), 1);
    assert_eq!(sent_to_bob[0].0, 2);

    // The laptop, which holds no intent, is asked to remove Bob.
    let result = laptop
        .engine(&relay)
        .remove_member(project(), core(bob), &mut random(), now());

    if result.is_ok() {
        let key = held_key(&mut laptop, &relay, 2).expect("the laptop holds epoch 2");
        assert_ne!(
            sent_to_bob[0].1, key,
            "Bob holds the key of the epoch that follows his own removal"
        );
    }
    let error = result.expect_err("refused until Carol's removal is finished");
    // Every invitee here accepts with the name Dana.
    assert!(
        matches!(&error, SharingError::RemovalBegun { account, name: Some(name) }
            if *account == core(carol) && name == "Dana"),
        "{error}"
    );
    assert!(
        !party
            .roster()
            .iter()
            .any(|record| matches!(record, RosterRecord::Remove { .. })),
        "nothing changed"
    );
    assert!(
        laptop
            .store
            .outgoing_removals()
            .expect("intents")
            .is_empty()
    );

    // The laptop's next sync finishes Carol's removal; then Bob is removed.
    let outcome = laptop.sync(&relay);
    assert_eq!(outcome.sharing.removals_completed, 1);
    assert!(shown_removed(&laptop, party.carol.person()));
    let outcome = laptop
        .engine(&relay)
        .remove_member(project(), core(bob), &mut random(), now())
        .expect("Bob removed");
    assert_eq!(outcome.new_epoch, 3);
    assert_eq!(outcome.waiting, None);

    assert_eq!(count_type(&laptop, 8), 2, "a removal begun for each epoch");
    let last = held_key(&mut laptop, &relay, 3).expect("the laptop holds epoch 3");
    assert!(
        carried_keys(&relay, &party.bob)
            .iter()
            .all(|(_, key)| *key != last),
        "Bob was never sent the key of epoch 3"
    );
    party.bob.sync(&relay);
    assert_eq!(held_key(&mut party.bob, &relay, 3), None);
    // The phone forgets its intent: Carol's removal is done.
    party.alice.sync(&relay);
    assert!(
        party
            .alice
            .store
            .outgoing_removals()
            .expect("intents")
            .is_empty()
    );
}

#[test]
fn removing_a_member_whose_removal_another_device_began_finishes_it_and_says_so() {
    let mut party = party();
    let mut laptop = second_device(&party.relay, 1);
    let relay = party.relay.clone();
    let carol = party.carol.account();
    // The phone begins removing Carol and stops before the removal record.
    let failing = fail_once(&relay, Method::Post, "/roster", 0, false);
    let outcome = party.remove_via(&failing, carol).expect("interrupted");
    assert_eq!(outcome.waiting, Some(RemovalStep::KeyUpdatesPosted));

    // The laptop, which holds no intent, is asked to remove Carol too: its
    // first sync finishes the phone's removal.
    let result = laptop
        .engine(&relay)
        .remove_member(project(), core(carol), &mut random(), now());

    assert!(
        matches!(result, Err(SharingError::AlreadyRemoved)),
        "{result:?}"
    );
    assert!(has_removal(&mut party, carol, 2));
    assert!(shown_removed(&laptop, party.carol.person()));
    assert_eq!(count_kind(&laptop, OpKind::MemberRemove), 1);
    // Never a member is still not a member.
    let stranger = invitee(&relay, 9).account();
    let result =
        laptop
            .engine(&relay)
            .remove_member(project(), core(stranger), &mut random(), now());
    assert!(
        matches!(result, Err(SharingError::NotAMember)),
        "{result:?}"
    );
}

/// Runs `hook` once, just before the first keyring record is posted, as
/// another device of the account that appends first.
struct BeforeKeyringPost {
    inner: InProcess,
    keyring: StreamId,
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl BeforeKeyringPost {
    fn new(inner: &InProcess, owner: &Device, hook: impl FnOnce() + Send + 'static) -> Self {
        let enrollment = owner.store.enrollment().expect("read").expect("enrolled");
        Self {
            inner: inner.clone(),
            keyring: StreamId::from_bytes(enrollment.keyring_stream),
            hook: Mutex::new(Some(Box::new(hook))),
        }
    }
}

impl Transport for BeforeKeyringPost {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post
            && request
                .path
                .ends_with(&format!("streams/{}/ops", self.keyring))
        {
            let hook = self.hook.lock().expect("hook").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        self.inner.send(request)
    }
}

/// Keyring type `08`: the key of `epoch` withheld from `account`.
fn begun_record(account: SyncAccountId, epoch: u32) -> Vec<u8> {
    SharingRecord::RemovalBegun {
        project_id: PROJECT,
        new_epoch: KeyEpoch::new(epoch).expect("epoch"),
        account_id: *account.as_bytes(),
    }
    .encode()
    .to_vec()
}

fn has_removal(party: &mut Party, account: SyncAccountId, epoch: u32) -> bool {
    party.roster().iter().any(|record| {
        matches!(record, RosterRecord::Remove { account_id, new_epoch }
            if *account_id == account && *new_epoch == epoch)
    })
}

#[test]
fn of_two_devices_beginning_removals_of_two_members_at_once_the_first_in_the_keyring_wins() {
    let mut party = party();
    let relay = party.relay.clone();
    let (bob, carol) = (party.bob.account(), party.carol.account());
    // The laptop appends its `08` for Bob just before the phone's for Carol.
    let laptop = second_device(&relay, 1);
    let racing = BeforeKeyringPost::new(&relay, &party.alice, {
        let relay = relay.clone();
        move || append_keyring_record(&relay, &laptop, &begun_record(bob, 2))
    });

    let error = party.remove_via(&racing, carol).expect_err("lost the race");

    assert!(matches!(error, SharingError::RemovalSuperseded), "{error}");
    assert!(
        party
            .alice
            .store
            .outgoing_removals()
            .expect("intents")
            .is_empty(),
        "the intent is superseded"
    );
    assert_eq!(count_type(&party.alice, 8), 1, "the laptop's alone");
    assert_eq!(held_key(&mut party.alice, &relay, 2), None, "no key made");
    assert!(pending_updates(&relay, &party.bob).is_empty());
    assert!(pending_updates(&relay, &party.carol).is_empty());
    assert!(!has_removal(&mut party, carol, 2));

    // The phone's next sync continues the removal the keyring shows begun.
    let outcome = party.alice.sync(&relay);
    assert!(outcome.sharing.unfinished_removals.is_empty());
    assert!(has_removal(&mut party, bob, 2));
    assert!(!has_removal(&mut party, carol, 2));
    let key = party.key(2);
    party.carol.sync(&relay);
    assert_eq!(held_key(&mut party.carol, &relay, 2), Some(key));
    party.bob.sync(&relay);
    assert_eq!(held_key(&mut party.bob, &relay, 2), None);
}

#[test]
fn two_devices_removing_one_member_at_once_both_proceed_and_nothing_is_doubled() {
    let mut party = party();
    let relay = party.relay.clone();
    let carol = party.carol.account();
    // The laptop begins removing Carol just before the phone does, and
    // finishes it at its sync.
    let mut laptop = second_device(&relay, 1);
    let racing = BeforeKeyringPost::new(&relay, &party.alice, {
        let relay = relay.clone();
        move || {
            append_keyring_record(&relay, &laptop, &begun_record(carol, 2));
            let outcome = laptop.sync(&relay);
            assert_eq!(outcome.sharing.removals_completed, 1);
        }
    });

    let outcome = party.remove_via(&racing, carol).expect("removed");

    assert_eq!((outcome.new_epoch, outcome.waiting), (2, None));
    assert_eq!(outcome.key_updates, 1, "Bob's, posted again");
    let roster = party.roster();
    let removals = roster
        .iter()
        .filter(|record| matches!(record, RosterRecord::Remove { .. }))
        .count();
    let cuts = roster
        .iter()
        .filter(|record| matches!(record, RosterRecord::Cut { .. }))
        .count();
    assert_eq!((removals, cuts), (1, 1));
    assert_eq!(count_type(&party.alice, 8), 1);
    party.alice.sync(&relay);
    assert_eq!(count_kind(&party.alice, OpKind::MemberRemove), 1);
    assert!(
        party
            .alice
            .store
            .outgoing_removals()
            .expect("intents")
            .is_empty()
    );
    let key = party.key(2);
    let sent = carried_keys(&relay, &party.bob);
    assert_eq!(sent, vec![(2, key)], "one key update, replaced");
    party.bob.sync(&relay);
    assert_eq!(held_key(&mut party.bob, &relay, 2), Some(key));
}

#[test]
fn a_key_for_the_next_epoch_that_no_removal_begun_withholds_is_never_used() {
    let mut party = party();
    let relay = party.relay.clone();
    let stream = party.stream;
    // A key for epoch 2 whose recipients are unknown.
    append_owner_key(&relay, &party.alice, stream, 2);
    let carol = party.carol.account();

    let error = party.remove_via(&relay, carol).expect_err("refused");

    assert!(
        matches!(&error, SharingError::Sync(SyncError::Keyring(_))),
        "{error}"
    );
    assert!(
        party
            .alice
            .store
            .outgoing_removals()
            .expect("intents")
            .is_empty()
    );
    assert_eq!(count_type(&party.alice, 8), 0);
    assert!(pending_updates(&relay, &party.bob).is_empty());
    assert!(!has_removal(&mut party, carol, 2));
}

#[test]
fn a_removal_whose_manifest_would_exceed_the_relays_limit_is_refused() {
    let dir = tempfile::tempdir().expect("relay dir");
    let relay = InProcess::at(&dir.path().join("relay.sqlite3"))
        .with_removal()
        .with_max_cut_digests(3);
    let mut alice = account(&relay, 1);
    for title in ["One", "Two", "Three"] {
        add_task(&mut alice.store, PROJECT, title);
    }
    let mut bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    bob.accept_from(&relay, &alice.code()).expect("accepts");
    let before = relay_roster(&relay, &mut alice).entries.len();

    let error = alice
        .engine(&relay)
        .remove_member(project(), core(bob.account()), &mut random(), now())
        .expect_err("refused");

    assert!(
        matches!(error, SharingError::ManifestTooLarge { limit: 3, .. }),
        "{error}"
    );
    assert_eq!(relay_roster(&relay, &mut alice).entries.len(), before);
    assert!(alice.store.outgoing_removals().expect("intents").is_empty());
}

// What devices accept: each row of the table.

#[test]
fn an_envelope_at_the_roster_epoch_applies_only_within_its_signers_membership() {
    let mut party = party();
    party.remove_carol();
    let key = party.key(2);
    let relay = party.relay.clone();
    party.bob.sync(&relay);
    assert_eq!(held_key(&mut party.bob, &relay, 2), Some(key));

    add_task(&mut party.bob.store, PROJECT, "After the removal");
    party.bob.sync(&relay);
    assert_eq!(last_relay_epoch(&party), 2, "sealed at the roster epoch");
    party.alice.sync(&relay);
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"After the removal".to_owned())
    );

    // Carol, removed, still holds a certified device; with the new key and
    // a relay's help she writes at the roster epoch.
    let op = retitle(&party.alice, &party.carol, "Carol was here");
    let forged = seal(&party, &op, 2, &party.carol, key);
    let hostile = Injecting::new(&relay, party.stream, forged);
    let outcome = party.alice.sync(&hostile);

    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert_eq!(outcome.pull.rejected, 1);
    assert!(
        !party
            .alice
            .titles(PROJECT)
            .contains(&"Carol was here".to_owned())
    );
    let rejected = party.alice.store.rejected_records().expect("rejected");
    assert!(
        rejected
            .iter()
            .any(|record| record.reason.contains("not in its signer's membership")),
        "{rejected:?}"
    );
}

#[test]
fn an_envelope_of_a_closed_epoch_applies_only_if_its_cut_lists_it() {
    let mut party = party();
    let first = party.key(1);
    add_task(&mut party.bob.store, PROJECT, "Listed");
    party.bob.sync(&party.relay);
    party.remove_carol();
    // After the cut, a relay serves Bob's envelope of epoch 1 that the cut
    // lacks, as one he wrote and the relay held back.
    let op = retitle(&party.alice, &party.bob, "Omitted");
    let omitted = seal(&party, &op, 1, &party.bob, first);
    let relay = party.relay.clone();
    let hostile = Injecting::new(&relay, party.stream, omitted);

    let outcome = party.alice.sync(&hostile);

    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    let titles = party.alice.titles(PROJECT);
    assert!(titles.contains(&"Listed".to_owned()), "{titles:?}");
    assert!(!titles.contains(&"Omitted".to_owned()), "{titles:?}");
    let rejected = party.alice.store.rejected_records().expect("rejected");
    assert!(
        rejected
            .iter()
            .any(|record| record.reason.contains("does not list it")),
        "{rejected:?}"
    );
}

#[test]
fn an_envelope_of_a_closed_epoch_waits_for_its_cut_then_applies() {
    let mut party = party_with(true, 1);
    add_task(&mut party.bob.store, PROJECT, "Before the cut");
    party.bob.sync(&party.relay);
    // Alice's removal of Dave stops after its removal record.
    let dave = party.dave.as_ref().expect("Dave").account();
    let failing = fail_once(&party.relay, Method::Put, "/cuts/", 0, false);
    let outcome = party.remove_via(&failing, dave).expect("interrupted");
    assert_eq!(outcome.waiting, Some(RemovalStep::RemovalAppended));
    let cursor = |device: &Device, stream: StreamId| {
        device
            .store
            .stream_cursor(stream.as_bytes())
            .expect("cursor")
            .map_or(0, |cursor| cursor.seq)
    };
    let before = cursor(&party.carol, party.stream);

    let outcome = party.carol.sync(&party.relay);

    assert!(
        matches!(
            outcome.pull.faults.as_slice(),
            [(_, SyncError::RemovalInProgress)]
        ),
        "{:?}",
        outcome.pull.faults
    );
    assert_eq!(cursor(&party.carol, party.stream), before, "it waits there");
    assert!(
        !party
            .carol
            .titles(PROJECT)
            .contains(&"Before the cut".to_owned())
    );
    let status = party.carol.store.sync_status().expect("status");
    assert_eq!(status.last_error, None, "a wait is not a failure");
    assert!(
        status
            .waiting
            .is_some_and(|waiting| waiting.contains("removal")),
        "reported as a removal in progress"
    );

    // Alice's next sync makes the cut.
    party.alice.sync(&party.relay);
    let outcome = party.carol.sync(&party.relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert!(
        party
            .carol
            .titles(PROJECT)
            .contains(&"Before the cut".to_owned())
    );
}

#[test]
fn an_epoch_below_the_first_roster_entry_needs_no_cut() {
    // Shared at epoch 2, with history at epoch 1 from before.
    let mut party = party_with(false, 2);
    assert_eq!(party.relay_envelopes(1).len(), 2, "project and task");
    let outcome = party.remove_carol();
    assert_eq!(outcome.new_epoch, 3);

    let mut laptop = second_device(&party.relay, 2);
    let outcome = laptop.sync(&party.relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert!(
        laptop
            .titles(PROJECT)
            .contains(&"Write the script".to_owned())
    );
    assert!(
        laptop
            .store
            .rejected_records()
            .expect("rejected")
            .is_empty()
    );
}

// An epoch above the roster epoch after one refresh is rejected as before:
// authorship.rs, `an_epoch_above_the_roster_epoch_is_rejected_after_a_roster_refresh`.

#[test]
fn a_cut_rejects_an_applied_envelope_it_does_not_list_and_the_view_is_rebuilt() {
    let mut party = party();
    add_task(&mut party.bob.store, PROJECT, "Late");
    party.bob.sync(&party.relay);
    let late = last_entry(&party).envelope.op_id;
    add_task(&mut party.bob.store, PROJECT, "Later");
    party.bob.sync(&party.relay);
    party.carol.sync(&party.relay);
    assert!(party.carol.titles(PROJECT).contains(&"Late".to_owned()));
    let stream = party.stream;
    assert_eq!(
        party
            .carol
            .store
            .kept_envelopes_at_epoch(stream.as_bytes(), 1)
            .expect("kept")
            .len(),
        party.relay_envelopes(1).len(),
        "the kept envelopes of epoch 1, as really serialized"
    );
    // The relay shows Alice's device another envelope of Bob's in its place,
    // so her cut lacks it; then Bob is removed.
    let first = party.key(1);
    let op = retitle(&party.carol, &party.bob, "Shown to Alice");
    let other = seal(&party, &op, 1, &party.bob, first);
    party.replace_envelope(late, &other);
    let bob = party.bob.account();
    party.remove(bob);

    let outcome = party.carol.sync(&party.relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert_eq!(outcome.pull.rejected, 1);
    let titles = party.carol.titles(PROJECT);
    assert!(!titles.contains(&"Late".to_owned()), "{titles:?}");
    assert!(titles.contains(&"Write the script".to_owned()));
    assert!(titles.contains(&"Later".to_owned()));
    // Checked once: the next sync finds nothing more.
    assert_eq!(party.carol.sync(&party.relay).pull.rejected, 0);
}

// The manifest.

type Corruption = (&'static str, InvalidManifest, fn(&mut Vec<EnvelopeDigest>));

#[test]
fn a_manifest_that_fails_its_checks_is_a_relay_fault() {
    let corruptions: [Corruption; 4] = [
        ("a digest too many", InvalidManifest::Count, |digests| {
            digests.push(EnvelopeDigest::from_bytes([0xff; 32]));
        }),
        ("out of order", InvalidManifest::Order, |digests| {
            digests.reverse();
        }),
        ("a repeat", InvalidManifest::Repeat, |digests| {
            digests[1] = digests[0];
        }),
        ("a wrong digest", InvalidManifest::Hash, |digests| {
            let last = digests.len() - 1;
            digests[last] = EnvelopeDigest::from_bytes([0xff; 32]);
        }),
    ];
    for (what, error, corrupt) in corruptions {
        let mut party = party();
        party.remove_carol();
        let mut digests = party
            .relay_envelopes(1)
            .iter()
            .map(|envelope| envelope.digest(party.owner()).expect("digest"))
            .collect::<Vec<_>>();
        digests.sort();
        assert!(digests.len() >= 2, "{what}");
        corrupt(&mut digests);
        let hostile = RemovalRelay::new(party.relay.clone());
        hostile.set_manifest(party.owner(), party.stream, 1, digests);

        let outcome = party.bob.sync(&hostile);

        assert_eq!(
            outcome.sharing.faults,
            vec![(project(), RosterFault::Manifest { epoch: 1, error })],
            "{what}"
        );
        assert!(
            party
                .bob
                .store
                .cut_manifest(core(party.owner()), party.stream.as_bytes(), 1)
                .expect("read")
                .is_none(),
            "{what}: not stored"
        );
    }
}

#[test]
fn several_removals_while_a_member_is_offline_apply_in_order() {
    let mut party = party_with(true, 1);
    let dave = party.dave.take().expect("Dave");
    party.remove_carol();
    party.remove(dave.account());
    // The relay loses Bob's key update of epoch 2.
    party.edit_relay(
        "DELETE FROM key_updates WHERE recipient_id = ?1 AND epoch = 2",
        [party.bob.account().as_bytes()],
    );

    let outcome = party.bob.sync(&party.relay);
    assert_eq!(
        outcome.sharing.key_updates_applied, 0,
        "epoch 3 waits for 2"
    );
    assert!(outcome.sharing.key_update_faults.is_empty());
    assert_eq!(outcome.sharing.waiting_for_keys, vec![project()]);
    assert_eq!(
        pending_updates(&party.relay, &party.bob).len(),
        1,
        "it stays"
    );

    // Alice's device posts it again, as it has seen nothing of Bob's at
    // epoch 2.
    party.alice.sync(&party.relay);
    let outcome = party.bob.sync(&party.relay);

    assert_eq!(outcome.sharing.key_updates_applied, 2);
    assert!(outcome.sharing.waiting_for_keys.is_empty());
    assert!(
        pending_updates(&party.relay, &party.bob).is_empty(),
        "deleted"
    );
    let key = party.key(3);
    assert_eq!(held_key(&mut party.bob, &party.relay, 3), Some(key));
    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    add_task(&mut party.bob.store, PROJECT, "At epoch 3");
    party.bob.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 3);
    // Once Alice's device verifies Bob's envelope at epoch 3, it forgets the
    // key updates it saved for him.
    party.alice.sync(&party.relay);
    assert!(
        party
            .alice
            .store
            .outgoing_key_updates()
            .expect("saved")
            .is_empty()
    );
}

// Key updates: the recipient's checks.

#[test]
fn a_key_update_is_applied_as_a_type_05_record_and_deleted() {
    let mut party = party();
    party.remove_carol();

    let outcome = party.bob.sync(&party.relay);

    assert_eq!(outcome.sharing.key_updates_applied, 1);
    assert_eq!(count_type(&party.bob, 5), 1);
    assert!(pending_updates(&party.relay, &party.bob).is_empty());
    // Another device of Bob's reads it from the keyring.
    let mut laptop = second_device(&party.relay, 2);
    let key = party.key(2);
    assert_eq!(held_key(&mut laptop, &party.relay, 2), Some(key));
}

#[test]
fn a_key_update_waits_for_its_removal_record() {
    let mut party = party();
    let carol = party.carol.account();
    // Alice's removal stops after the key updates, before the removal record.
    let failing = fail_once(&party.relay, Method::Post, "/roster", 0, false);
    let outcome = party.remove_via(&failing, carol).expect("interrupted");
    assert_eq!(outcome.waiting, Some(RemovalStep::KeyUpdatesPosted));
    assert_eq!(pending_updates(&party.relay, &party.bob).len(), 1);

    let outcome = party.bob.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 0);
    assert!(outcome.sharing.key_update_faults.is_empty(), "not reported");
    assert_eq!(pending_updates(&party.relay, &party.bob).len(), 1);

    party.alice.sync(&party.relay);
    let outcome = party.bob.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
}

/// A field, how it is altered, and the fault reported, if any.
type Alteration = (
    &'static str,
    Box<dyn Fn(&mut KeyUpdate)>,
    Option<&'static str>,
);

/// Bob's device after Carol's removal, reading key updates only from a relay
/// that serves what the test posts to it: the real one is deleted.
fn bob_behind_a_hostile_relay(party: &mut Party) -> RemovalRelay {
    party.remove_carol();
    for update in pending_updates(&party.relay, &party.bob) {
        delete_update(&party.relay, &party.bob, update.id);
    }
    RemovalRelay::new(party.relay.clone())
}

#[test]
fn an_altered_key_update_is_refused_or_waits() {
    let mut party = party();
    let hostile = bob_behind_a_hostile_relay(&mut party);
    // Each altered copy of a real update is posted alone, and cleared after.
    let key = party.key(2);
    let real = party.key_update(key, &party.bob, 2);
    let alterations: Vec<Alteration> = vec![
        (
            "id",
            Box::new(|u| u.id = KeyUpdateId::from_bytes(random_bytes())),
            Some("signature"),
        ),
        ("epoch", Box::new(|u| u.epoch = 3), Some("signature")),
        (
            "device",
            Box::new(|u| u.device = DeviceId::from_bytes([7; 16])),
            Some("not certified"),
        ),
        (
            "kem_ct",
            Box::new(|u| {
                let mut bytes = u.kem_ct.as_bytes().to_vec();
                bytes[0] ^= 1;
                u.kem_ct = KemCiphertext::try_from(bytes).expect("kem_ct");
            }),
            Some("signature"),
        ),
        (
            "ciphertext",
            Box::new(|u| {
                let mut bytes = u.ciphertext.as_bytes().to_vec();
                bytes[30] ^= 1;
                u.ciphertext = Ciphertext::try_from(bytes).expect("ciphertext");
            }),
            Some("signature"),
        ),
        (
            "sig",
            Box::new(|u| u.sig = KeyUpdateSignature::from_bytes([1; 64])),
            Some("signature"),
        ),
        (
            "kem_key",
            Box::new(|u| u.kem_key = KemKeyHash::from_bytes([1; 32])),
            Some("another encryption key"),
        ),
        (
            "alg",
            Box::new(|u| u.alg = KemAlg::new(9).expect("alg")),
            Some("algorithm 9"),
        ),
        // No type `04` names this stream, or this owner: it waits, unreported.
        (
            "stream",
            Box::new(|u| u.stream = StreamId::from_bytes([7; 32])),
            None,
        ),
        (
            "from",
            Box::new(|u| u.from = SyncAccountId::from_bytes([7; 32])),
            None,
        ),
    ];
    for (field, alter, expected) in alterations {
        let mut update = real.clone();
        alter(&mut update);
        party.post(&hostile, &party.bob, &update);

        let outcome = party.bob.sync(&hostile);

        assert_eq!(outcome.sharing.key_updates_applied, 0, "{field}");
        let faults: Vec<String> = outcome
            .sharing
            .key_update_faults
            .iter()
            .map(|(_, fault)| fault.to_string())
            .collect();
        match expected {
            Some(reason) => {
                assert_eq!(faults.len(), 1, "{field}: {faults:?}");
                assert!(faults[0].contains(reason), "{field}: {faults:?}");
            }
            None => assert!(faults.is_empty(), "{field}: {faults:?}"),
        }
        assert!(
            hostile
                .key_updates()
                .iter()
                .any(|held| held.id == update.id),
            "{field}: it stays"
        );
        assert_eq!(held_key(&mut party.bob, &hostile, 2), None, "{field}");
        delete_update(&hostile, &party.bob, update.id);
    }
}

#[test]
fn a_key_update_to_another_recipient_or_from_a_device_the_owner_did_not_certify_is_refused() {
    let mut party = party();
    let hostile = bob_behind_a_hostile_relay(&mut party);
    let key = party.key(2);
    // Sealed to Bob's key, but addressed to Carol.
    let carol_account = *party.carol.account().as_bytes();
    let wrong_recipient = party.key_update_with(key, &party.bob, 2, |header, _| {
        header.recipient_account = carol_account;
    });
    // Signed by Bob's own device in Alice's name.
    let bob_device = *device_id(&party.bob).as_bytes();
    let mut uncertified = party.key_update_with(key, &party.bob, 2, |header, _| {
        header.device = bob_device;
    });
    let sealed = SealedKeyUpdate::new(
        KeyUpdateHeader {
            sender_account: *uncertified.from.as_bytes(),
            recipient_account: *uncertified.to.as_bytes(),
            project_stream: *uncertified.stream.as_bytes(),
            update_id: *uncertified.id.as_bytes(),
            alg: uncertified.alg.get(),
            kem_key: *uncertified.kem_key.as_bytes(),
            device: bob_device,
            epoch: KeyEpoch::new(2).expect("epoch"),
        },
        uncertified.kem_ct.as_bytes().to_vec(),
        uncertified.ciphertext.as_bytes().to_vec(),
    )
    .expect("lengths");
    uncertified.sig = KeyUpdateSignature::from_bytes(sealed.sign(&keys(&party.bob).device));

    for (update, reason) in [
        (wrong_recipient, "another account"),
        (uncertified, "not certified"),
    ] {
        party.post(&hostile, &party.bob, &update);
        let outcome = party.bob.sync(&hostile);
        let faults: Vec<String> = outcome
            .sharing
            .key_update_faults
            .iter()
            .map(|(_, fault)| fault.to_string())
            .collect();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains(reason), "{faults:?}");
        assert_eq!(held_key(&mut party.bob, &hostile, 2), None);
        delete_update(&hostile, &party.bob, update.id);
    }
}

#[test]
fn a_key_update_from_a_member_rather_than_the_owner_waits_unreported() {
    let mut party = party();
    party.remove_carol();
    party.bob.sync(&party.relay);
    // Carol, now removed, seals a key update for Bob in her own name.
    let public = party.bob.seed().public_key();
    let header = KeyUpdateHeader {
        sender_account: *party.carol.account().as_bytes(),
        recipient_account: *party.bob.account().as_bytes(),
        project_stream: *party.stream.as_bytes(),
        update_id: random_bytes(),
        alg: public.alg().tag(),
        kem_key: public.hash(),
        device: *device_id(&party.carol).as_bytes(),
        epoch: KeyEpoch::new(3).expect("epoch"),
    };
    let sealed = KeyUpdateContent {
        project_id: PROJECT,
        epoch: KeyEpoch::new(3).expect("epoch"),
        content_key: ProjectKey::from_bytes([9; 32]),
    }
    .seal(&header, &public, &mut random())
    .expect("seal");
    let hostile = RemovalRelay::new(party.relay.clone());
    party.post(
        &hostile,
        &party.bob,
        &wire(&sealed, sealed.sign(&keys(&party.carol).device)),
    );

    let outcome = party.bob.sync(&hostile);

    assert!(outcome.sharing.key_update_faults.is_empty());
    assert_eq!(held_key(&mut party.bob, &hostile, 3), None);
}

#[test]
fn a_key_update_for_a_held_epoch_is_deleted_if_the_same_and_reported_if_not() {
    let mut party = party();
    party.remove_carol();
    party.bob.sync(&party.relay);
    let key = party.key(2);

    let same = party.key_update(key, &party.bob, 2);
    party.post(&party.relay, &party.bob, &same);
    let outcome = party.bob.sync(&party.relay);
    assert!(outcome.sharing.key_update_faults.is_empty());
    assert!(
        pending_updates(&party.relay, &party.bob).is_empty(),
        "the same key: deleted"
    );

    let other = party.key_update_with(key, &party.bob, 2, |_, content| {
        content.content_key = ProjectKey::from_bytes([9; 32]);
    });
    party.post(&party.relay, &party.bob, &other);
    let outcome = party.bob.sync(&party.relay);
    let faults: Vec<&KeyUpdateFault> = outcome
        .sharing
        .key_update_faults
        .iter()
        .map(|(_, fault)| fault)
        .collect();
    assert!(
        matches!(faults.as_slice(), [KeyUpdateFault::Sender(_)]),
        "{faults:?}"
    );
    assert_eq!(held_key(&mut party.bob, &party.relay, 2), Some(key));
}

#[test]
fn two_devices_of_a_member_applying_one_key_update_at_once_write_one_record() {
    let mut party = party();
    let mut laptop = second_device(&party.relay, 2);
    party.remove_carol();
    let key = party.key(2);
    let Party { relay, bob, .. } = party;
    let relay = Arc::new(relay);
    // Bob's phone applies the update while his laptop is about to append
    // the same key.
    let racing = BeforeFirstPush {
        inner: Arc::clone(&relay),
        hook: Mutex::new(Some(Box::new({
            let relay = Arc::clone(&relay);
            let mut bob = bob;
            move || {
                let outcome = bob.sync(relay.as_ref());
                assert_eq!(outcome.sharing.key_updates_applied, 1, "the phone wins");
            }
        }))),
    };

    let outcome = laptop.sync(&racing);

    assert!(racing.hook.lock().expect("lock").is_none(), "they raced");
    assert_eq!(outcome.sharing.key_updates_applied, 1);
    assert!(outcome.sharing.key_update_faults.is_empty());
    assert_eq!(count_type(&laptop, 5), 1, "one record");
    assert_eq!(held_key(&mut laptop, relay.as_ref(), 2), Some(key));
    assert!(pending_updates(relay.as_ref(), &laptop).is_empty());
}

// Invitations.

#[test]
fn an_invitation_holding_fewer_epochs_than_the_roster_is_accepted_and_a_key_update_follows() {
    let mut party = party();
    let mut eve = invitee(&party.relay, 5);
    party
        .alice
        .invite(&party.relay, &eve.code())
        .expect("invite Eve");
    // Carol is removed before Eve accepts; Eve is a current member, so she
    // gets a key update too.
    let outcome = party.remove_carol();
    assert_eq!(outcome.key_updates, 2, "Bob and Eve");

    let outcome = eve.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 0, "no type 04 yet");
    assert!(outcome.sharing.key_update_faults.is_empty());

    let id = eve.invitation(&party.relay);
    let accepted = eve
        .accept(
            &party.relay,
            &id,
            SenderCheck::ShareCode(&party.alice.code()),
        )
        .expect("accepted with epoch 1 of 2");
    assert!(!accepted.already_joined);
    let outcome = eve.sync(&party.relay);

    assert_eq!(outcome.sharing.key_updates_applied, 1);
    let key = party.key(2);
    assert_eq!(held_key(&mut eve, &party.relay, 2), Some(key));
    assert!(eve.titles(PROJECT).contains(&"Write the script".to_owned()));
    add_task(&mut eve.store, PROJECT, "From Eve");
    eve.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 2);
    party.bob.sync(&party.relay);
    assert!(party.bob.titles(PROJECT).contains(&"From Eve".to_owned()));
}

#[test]
fn an_invitation_after_the_owners_key_moved_ahead_names_the_roster_epoch() {
    let (_dir, _database, relay) = relay_file();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Write the script");
    alice.sync(&relay);
    let mut bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    bob.accept_from(&relay, &alice.code()).expect("Bob accepts");
    // A key for epoch 2 is in the keyring, as a removal stopped after its
    // step 2 leaves it; the roster epoch is still 1.
    let stream = alice.stream(&relay);
    append_owner_key(&relay, &alice, stream, 2);
    let mut carol = invitee(&relay, 3);

    alice.invite(&relay, &carol.code()).expect("invite Carol");

    let roster = relay_roster(&relay, &mut alice);
    assert!(matches!(
        records(&roster).last(),
        Some(RosterRecord::Member { epoch: 1, .. })
    ));
    // The invitation holds no key above the roster epoch.
    let invitations = mailbox(&relay, &carol);
    assert_eq!(invitations.len(), 1);
    let content = open(&invitations[0], &carol, alice.device_key(), 1);
    assert_eq!(content.keys.latest().get(), 1);
    carol
        .accept_from(&relay, &alice.code())
        .expect("Carol accepts");
    assert_eq!(held_key(&mut carol, &relay, 2), None);
    add_task(&mut alice.store, PROJECT, "Still at epoch 1");
    alice.sync(&relay);
    let entries = relay.entries(*alice.account().as_bytes(), *stream.as_bytes());
    assert_eq!(
        entries.last().expect("an entry").envelope.key_epoch,
        1,
        "sealed at the roster epoch, not the keyring's latest"
    );
    bob.sync(&relay);
    assert!(bob.titles(PROJECT).contains(&"Still at epoch 1".to_owned()));
}

// The removed member's device.

#[test]
fn a_removed_device_stops_syncing_the_project_reports_it_once_and_keeps_its_data() {
    let mut party = party();
    party.remove_carol();
    add_task(&mut party.carol.store, PROJECT, "Never sent");
    let before = party.relay_envelopes(1).len() + party.relay_envelopes(2).len();

    let outcome = party.carol.sync(&party.relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert!(outcome.sharing.faults.is_empty());
    assert!(outcome.sharing.waiting_for_keys.is_empty());
    let [(removed, unsent)] = outcome.sharing.removed_from.as_slice() else {
        panic!("one removal: {:?}", outcome.sharing.removed_from);
    };
    assert_eq!(removed.project, project());
    assert_eq!(*unsent, 1, "the change that stays");
    assert_eq!(
        party.relay_envelopes(1).len() + party.relay_envelopes(2).len(),
        before,
        "nothing pushed"
    );
    assert!(
        party
            .carol
            .store
            .outbox()
            .expect("outbox")
            .iter()
            .any(|entry| *entry.op.project.as_bytes() == PROJECT),
        "the change stays local"
    );
    let titles = party.carol.titles(PROJECT);
    assert!(titles.contains(&"Write the script".to_owned()));
    assert!(titles.contains(&"Never sent".to_owned()));
    // Reported once: the caller marks it.
    party
        .carol
        .store
        .mark_removal_reported(removed.owner, &removed.stream, removed.index)
        .expect("mark");
    let outcome = party.carol.sync(&party.relay);
    assert!(outcome.sharing.removed_from.is_empty());
    assert_eq!(
        party.carol.store.removed_projects().expect("removed").len(),
        1
    );
}

// A hostile client's envelope, and a relay view that serves it.

/// A `task.set` by `by`'s person that retitles the project's first task as
/// `on` sees it.
fn retitle(on: &Device, by: &Device, title: &str) -> Op {
    let view = on.store.load_summary().expect("view");
    let task = *view
        .tasks
        .iter()
        .find(|(_, task)| *task.project.as_bytes() == PROJECT && task.title == "Write the script")
        .expect("a task")
        .0;
    let (_, device) = by.store.local_identity().expect("read").expect("id");
    set_task_fields(
        &view,
        task,
        TaskPatch {
            title: Some(title.to_owned()),
            ..TaskPatch::default()
        },
        OpMeta {
            id: OpId::from_bytes(random_bytes()),
            device,
            actor: ActorId::from_bytes(*by.person().as_bytes()),
            hlc: Hlc::new(now(), 0, device),
        },
    )
    .expect("task.set")
}

/// Seals `op` for the project stream at `epoch` under `key`, signed by
/// `by`'s device.
fn seal(party: &Party, op: &Op, epoch: u32, by: &Device, key: [u8; 32]) -> Envelope {
    let op_id_key = keys(&party.alice)
        .op_id_key
        .for_stream(party.stream.as_bytes());
    let op_id = WireOpId::from_bytes(op_id_key.wire_op_id(op.id.as_bytes()));
    let header = EnvelopeHeader {
        account: party.owner(),
        stream: party.stream,
        op_id,
        key_epoch: epoch,
        device: device_id(by),
    };
    let ciphertext = Ciphertext::try_from(
        ProjectKey::from_bytes(key)
            .seal(&header.aad(), &op.to_cbor().expect("cbor"), &mut random())
            .expect("seal"),
    )
    .expect("ciphertext");
    let sig =
        EnvelopeSignature::from_bytes(keys(by).device.sign(&header.signature_frame(&ciphertext)));
    Envelope {
        v: VERSION,
        stream: party.stream,
        op_id,
        key_epoch: epoch,
        device: header.device,
        ciphertext,
        sig,
    }
}

/// Serves the project stream with `extra` after its real entries.
struct Injecting<'a> {
    inner: &'a InProcess,
    stream: StreamId,
    extra: Envelope,
}

impl<'a> Injecting<'a> {
    fn new(inner: &'a InProcess, stream: StreamId, extra: Envelope) -> Self {
        Self {
            inner,
            stream,
            extra,
        }
    }
}

impl Transport for Injecting<'_> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let stream_pull = request.method == Method::Get
            && request
                .path
                .split_once('?')
                .is_some_and(|(base, _)| base.ends_with(&format!("streams/{}", self.stream)));
        if !stream_pull {
            return self.inner.send(request);
        }
        let (base, query) = request.path.split_once('?').expect("a query");
        let after: u64 = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("after="))
            .expect("after")
            .parse()
            .expect("a number");
        let response = self.inner.send(Request {
            method: Method::Get,
            path: format!("{base}?after=0&limit=256"),
            body: None,
            token: request.token,
        })?;
        let real: Pull = from_json(&response.body).expect("pull");
        let mut envelopes: Vec<Envelope> = real
            .entries
            .into_iter()
            .map(|entry| entry.envelope)
            .collect();
        envelopes.push(self.extra.clone());
        let head = envelopes.len() as u64;
        let pull = Pull {
            head: Sequence::new(head).expect("head"),
            entries: envelopes
                .into_iter()
                .enumerate()
                .map(|(at, envelope)| Entry {
                    seq: Sequence::new(at as u64 + 1).expect("seq"),
                    envelope,
                })
                .filter(|entry| entry.seq.get() > after)
                .collect(),
        };
        Ok(Response {
            status: 200,
            body: serde_json::to_vec(&pull).expect("JSON"),
            retry_after: None,
            request_id: None,
        })
    }
}

/// Answers `404 not_found` to every key update posted to `to`, as a relay
/// that lost that account while the verified roster lists it.
struct LostRecipient {
    inner: InProcess,
    to: SyncAccountId,
}

impl Transport for LostRecipient {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post
            && request.path == format!("/v1/accounts/{}/key-updates", self.to)
        {
            return Ok(Response {
                status: 404,
                body: br#"{"code":"not_found"}"#.to_vec(),
                retry_after: None,
                request_id: None,
            });
        }
        self.inner.send(request)
    }
}

#[test]
fn a_relays_404_keeps_the_saved_key_update_of_a_member_the_roster_lists() {
    let mut party = party_with(true, 1);
    let bob = party.bob.account();
    let lost = LostRecipient {
        inner: party.relay.clone(),
        to: bob,
    };
    let carol = party.carol.account();

    let outcome = party.remove_via(&lost, carol).expect("removed");

    assert_eq!(outcome.key_updates, 1, "Dave's");
    let saved: Vec<_> = party
        .alice
        .store
        .outgoing_key_updates()
        .expect("saved")
        .into_iter()
        .map(|update| update.recipient)
        .collect();
    assert!(saved.contains(&core(bob)), "kept for Bob's return");
    // Once the relay knows Bob again, the next sync sends it.
    let relay = party.relay.clone();
    party.alice.sync(&relay);
    party.bob.sync(&relay);
    let key = party.key(2);
    assert_eq!(held_key(&mut party.bob, &relay, 2), Some(key));
}

// Honest devices end alike: a property test over adding, removing, adding
// again and writing by every party, with a hostile removed member and a relay
// that delivers to each device in its own order and late.

/// Serves the project stream without its last `lag` entries, and no key
/// updates if `hide_updates`: a relay that delivers to one device later than
/// to another.
struct Delaying<'a> {
    inner: &'a InProcess,
    stream: StreamId,
    lag: usize,
    hide_updates: bool,
}

impl Transport for Delaying<'_> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if self.hide_updates
            && request.method == Method::Get
            && request.path.starts_with("/v1/key-updates")
        {
            let page = KeyUpdates {
                updates: Vec::new(),
                next_after: None,
            };
            return Ok(Response {
                status: 200,
                body: serde_json::to_vec(&page).expect("JSON"),
                retry_after: None,
                request_id: None,
            });
        }
        let stream_pull = request.method == Method::Get
            && request
                .path
                .split_once('?')
                .is_some_and(|(base, _)| base.ends_with(&format!("streams/{}", self.stream)));
        if !stream_pull || self.lag == 0 {
            return self.inner.send(request);
        }
        let after: u64 = request
            .path
            .split_once('?')
            .and_then(|(_, query)| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("after="))
            })
            .expect("after")
            .parse()
            .expect("a number");
        let mut response = self.inner.send(request)?;
        if response.status != 200 {
            return Ok(response);
        }
        let mut pull: Pull = from_json(&response.body).expect("pull");
        let kept = pull.entries.len().saturating_sub(self.lag);
        pull.entries.truncate(kept);
        pull.head = pull
            .entries
            .last()
            .map_or(Sequence::new(after).expect("a cursor"), |entry| entry.seq);
        response.body = serde_json::to_vec(&pull).expect("JSON");
        Ok(response)
    }
}

/// Appends `envelope` to the project stream in the relay's database, past
/// the relay's own checks: a relay that helps a removed member.
fn append_to_relay(party: &Party, envelope: &Envelope) {
    let mut connection = rusqlite::Connection::open(&party.database).expect("open");
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .expect("timeout");
    let transaction = connection.transaction().expect("transaction");
    let owner = party.owner();
    let head: i64 = transaction
        .query_row(
            "SELECT head FROM streams WHERE account_id = ?1 AND stream_id = ?2",
            rusqlite::params![owner.as_bytes(), party.stream.as_bytes()],
            |row| row.get(0),
        )
        .expect("head");
    transaction
        .execute(
            "INSERT INTO entries
                (account_id, stream_id, seq, op_id, v, key_epoch, device, ciphertext, sig)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                party.owner().as_bytes(),
                party.stream.as_bytes(),
                head + 1,
                envelope.op_id.as_bytes(),
                envelope.v,
                envelope.key_epoch,
                envelope.device.as_bytes(),
                envelope.ciphertext.as_bytes(),
                envelope.sig.as_bytes(),
            ],
        )
        .expect("insert");
    transaction
        .execute(
            "UPDATE streams SET head = ?3, head_op = ?4 WHERE account_id = ?1 AND stream_id = ?2",
            rusqlite::params![
                party.owner().as_bytes(),
                party.stream.as_bytes(),
                head + 1,
                envelope.op_id.as_bytes(),
            ],
        )
        .expect("head");
    transaction.commit().expect("commit");
}

/// One step of a scenario. Devices are numbered: 0 and 1 are Alice's, 2 is
/// Bob's and 3 Carol's.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The device adds a task; Carol's, while she is removed, injects instead.
    Write(usize),
    /// The device syncs through a relay that holds back the last `lag`
    /// entries of the stream, and the key updates if `hide_updates`.
    Sync {
        device: usize,
        lag: usize,
        hide_updates: bool,
    },
    /// Alice's device `by` removes member 0 (Bob) or 1 (Carol), or invites
    /// them again if removed, and they accept.
    Toggle { member: usize, by: usize },
    /// Carol, removed, writes at the epoch of the last key she held, and
    /// the relay appends her envelope; while a member she adds a task.
    Inject,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..4usize).prop_map(Step::Write),
        4 => (0..4usize, 0..3usize, any::<bool>()).prop_map(|(device, lag, hide_updates)| {
            Step::Sync {
                device,
                lag,
                hide_updates,
            }
        }),
        2 => (0..2usize, 0..2usize).prop_map(|(member, by)| Step::Toggle { member, by }),
        1 => Just(Step::Inject),
    ]
}

/// A task an honest device added: its title, its writer and whether its
/// writer was removed before the relay took it, so that it may stay local.
struct Written {
    title: String,
    device: usize,
    wire: WireOpId,
    may_stay_local: bool,
}

/// Each task's title and status, and the stream entries rejected.
type ProjectState = (Vec<String>, Vec<u64>);

struct World {
    party: Party,
    laptop: Device,
    /// Whether Bob and Carol are members now.
    members: [bool; 2],
    written: Vec<Written>,
    injected: usize,
}

impl World {
    fn device(&mut self, index: usize) -> &mut Device {
        match index {
            0 => &mut self.party.alice,
            1 => &mut self.laptop,
            2 => &mut self.party.bob,
            _ => &mut self.party.carol,
        }
    }

    fn is_member(&self, device: usize) -> bool {
        device < 2 || self.members[device - 2]
    }

    fn accepted(&self, wire: WireOpId) -> bool {
        self.party
            .relay
            .entries(
                *self.party.owner().as_bytes(),
                *self.party.stream.as_bytes(),
            )
            .iter()
            .any(|entry| entry.envelope.op_id == wire)
    }

    fn write(&mut self, device: usize) {
        let title = format!("Task {} by device {device}", self.written.len());
        let store = &mut self.device(device).store;
        let before: Vec<OpId> = store
            .outbox()
            .expect("outbox")
            .iter()
            .map(|entry| entry.op.id)
            .collect();
        add_task(store, PROJECT, &title);
        let op = store
            .outbox()
            .expect("outbox")
            .into_iter()
            .map(|entry| entry.op)
            .find(|op| !before.contains(&op.id))
            .expect("the new op");
        let wire = WireOpId::from_bytes(
            keys(&self.party.alice)
                .op_id_key
                .for_stream(self.party.stream.as_bytes())
                .wire_op_id(op.id.as_bytes()),
        );
        let may_stay_local = !self.is_member(device);
        self.written.push(Written {
            title,
            device,
            wire,
            may_stay_local,
        });
    }

    fn sync(&mut self, device: usize, lag: usize, hide_updates: bool) {
        let relay = self.party.relay.clone();
        let delaying = Delaying {
            inner: &relay,
            stream: self.party.stream,
            lag,
            hide_updates,
        };
        self.device(device).sync(&delaying);
    }

    fn toggle(&mut self, member: usize, by: usize) {
        let relay = self.party.relay.clone();
        let account = [&self.party.bob, &self.party.carol][member].account();
        if self.members[member] {
            let outcome = self
                .device(by)
                .engine(&relay)
                .remove_member(project(), core(account), &mut random(), now())
                .expect("removed");
            assert_eq!(outcome.waiting, None, "complete");
            self.party.epoch += 1;
            self.members[member] = false;
            // What the relay has not taken by now stays on the device.
            for index in 0..self.written.len() {
                let written = &self.written[index];
                if written.device == member + 2 && !self.accepted(written.wire) {
                    self.written[index].may_stay_local = true;
                }
            }
        } else {
            let code = [&self.party.bob, &self.party.carol][member].code();
            self.device(by)
                .invite(&relay, &code)
                .expect("invited again");
            let device = self.device(member + 2);
            device.sync(&relay);
            let id = device.invitation(&relay);
            device
                .accept(&relay, &id, SenderCheck::KnownOwner)
                .expect("accepted again");
            self.members[member] = true;
        }
    }

    fn inject(&mut self) {
        if self.members[1] {
            self.write(3);
            return;
        }
        let relay = self.party.relay.clone();
        let Some((epoch, key)) = (1..self.party.epoch).rev().find_map(|epoch| {
            held_key(&mut self.party.carol, &relay, epoch).map(|key| (epoch, key))
        }) else {
            return;
        };
        let op = retitle(
            &self.party.carol,
            &self.party.carol,
            &format!("Hostile {}", self.injected),
        );
        self.injected += 1;
        let envelope = seal(&self.party, &op, epoch, &self.party.carol, key);
        append_to_relay(&self.party, &envelope);
    }

    /// The project as `device` holds it: each task's title and status, and
    /// the stream entries it rejected.
    fn project_state(&mut self, device: usize) -> ProjectState {
        let stream = *self.party.stream.as_bytes();
        let device = self.device(device);
        let view = device.store.load_summary().expect("view");
        let mut tasks: Vec<String> = view
            .tasks
            .values()
            .filter(|task| *task.project.as_bytes() == PROJECT)
            .map(|task| format!("{} [{:?}]", task.title, task.status))
            .collect();
        tasks.sort();
        let mut rejected: Vec<u64> = device
            .store
            .rejected_records()
            .expect("rejected")
            .into_iter()
            .filter(|record| record.stream == stream)
            .map(|record| record.seq)
            .collect();
        rejected.sort_unstable();
        rejected.dedup();
        (tasks, rejected)
    }
}

fn honest_devices_end_alike(steps: &[Step]) {
    let party = party();
    let laptop = second_device(&party.relay, 1);
    let mut world = World {
        party,
        laptop,
        members: [true, true],
        written: Vec::new(),
        injected: 0,
    };
    for step in steps {
        match *step {
            Step::Write(device) if device == 3 && !world.members[1] => world.inject(),
            Step::Write(device) => world.write(device),
            Step::Sync {
                device,
                lag,
                hide_updates,
            } => world.sync(device, lag, hide_updates),
            Step::Toggle { member, by } => world.toggle(member, by),
            Step::Inject => world.inject(),
        }
    }

    // Every device syncs with the relay as it is, until nothing changes.
    let relay = world.party.relay.clone();
    let mut last = Vec::new();
    for _ in 0..4 {
        last.clear();
        for device in 0..4 {
            let outcome = world.device(device).sync(&relay);
            last.push(outcome);
        }
    }
    let honest: Vec<usize> = (0..4).filter(|device| world.is_member(*device)).collect();
    for &device in &honest {
        let outcome = &last[device];
        assert!(
            outcome.pull.faults.is_empty(),
            "device {device}: {:?}",
            fault_reasons(outcome)
        );
        assert!(
            outcome.sharing.faults.is_empty(),
            "device {device}: {:?}",
            outcome.sharing.faults
        );
        assert!(
            outcome.sharing.waiting_for_keys.is_empty(),
            "device {device} waits for keys"
        );
    }

    let states: Vec<(usize, ProjectState)> = honest
        .iter()
        .map(|&device| (device, world.project_state(device)))
        .collect();
    let (_, first) = &states[0];
    for (device, state) in &states[1..] {
        assert_eq!(
            state.0, first.0,
            "device {device}'s tasks differ from Alice's"
        );
        assert_eq!(
            state.1, first.1,
            "device {device}'s verdicts differ from Alice's"
        );
    }
    let titles = &first.0;
    assert!(
        titles
            .iter()
            .any(|title| title.starts_with("Write the script ")),
        "{titles:?}"
    );
    for written in &world.written {
        let accepted = world.accepted(written.wire);
        let shown = titles
            .iter()
            .any(|title| title.starts_with(&format!("{} [", written.title)));
        if accepted {
            assert!(shown, "{} was taken by the relay and lost", written.title);
        } else {
            assert!(
                written.may_stay_local,
                "{}, by a member, never reached the relay",
                written.title
            );
            assert!(
                !shown,
                "{} applied without reaching the relay",
                written.title
            );
        }
    }
    for device in 0..4 {
        let (tasks, _) = world.project_state(device);
        assert!(
            !tasks.iter().any(|title| title.starts_with("Hostile")),
            "device {device} applied a removed member's write: {tasks:?}"
        );
    }
}

proptest! {
    // Each case enrolls four devices and runs removals on them: a few cases
    // keep `just ci` quick, as the in-process tests above cover each step.
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn honest_devices_end_alike_after_removals_adds_and_a_hostile_member(
        steps in proptest::collection::vec(step(), 4..20),
    ) {
        honest_devices_end_alike(&steps);
    }
}
