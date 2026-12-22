//! Authorship in a shared project (docs/sync-encryption.md, "Authorship",
//! "Threat model additions" and "Kept envelopes and repair"; sharing design
//! §6.6): who may write what, decided alike on every honest device, against
//! a hostile member's client built from the crates' primitives and a hostile
//! relay view that injects envelopes, serves extra device certificates and
//! withholds roster entries.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use support::{InProcess, add_task, phrase, random, secrets, sharing::*};
use tracker_core::{
    AccountId, ActorId, Hlc, MemberSet, Op, OpId, OpKind, OpMeta, ProjectId, TaskId, TaskPatch,
    encode_body, invite_member, rename_project, set_task_fields,
};
use tracker_crypto::{AccountSecrets, DeviceSigningKey, KeyEpoch, KeyringRecord, ProjectKey};
use tracker_proto::{
    Certificate, Ciphertext, DeviceId, DeviceKey, Entry, Envelope, EnvelopeHeader,
    EnvelopeSignature, Pull, Push, RosterPull, Sequence, StreamId, SyncAccountId, WireOpId,
    device_certificate_frame, from_json,
};
use tracker_store::{Signer, Uploader};
use tracker_sync::{Method, Request, Response, SecretStore, Transport, TransportError};

/// Alice owns `PROJECT` with one task; Bob and then Carol accepted.
struct Party {
    relay: InProcess,
    alice: Device,
    bob: Device,
    carol: Device,
}

fn party() -> Party {
    party_at_epoch(1)
}

/// As `party`, with the project's latest key epoch `epoch` before it is
/// shared, so that the roster epoch and each member's first epoch are it.
fn party_at_epoch(epoch: u32) -> Party {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Write the script");
    alice.sync(&relay);
    for next in 2..=epoch {
        let stream = alice.stream(&relay);
        let record = KeyringRecord::ProjectKey {
            project_id: PROJECT,
            stream: *stream.as_bytes(),
            epoch: KeyEpoch::new(next).expect("epoch"),
            key: ProjectKey::generate(&mut random()).expect("key"),
        };
        append_keyring_record(&relay, &alice, &record.encode());
        alice.sync(&relay);
    }
    let mut bob = invitee(&relay, 2);
    let mut carol = invitee(&relay, 3);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    bob.accept_from(&relay, &alice.code()).expect("Bob accepts");
    alice.invite(&relay, &carol.code()).expect("invite Carol");
    carol
        .accept_from(&relay, &alice.code())
        .expect("Carol accepts");
    for device in [&mut alice, &mut bob, &mut carol] {
        device.sync(&relay);
    }
    Party {
        relay,
        alice,
        bob,
        carol,
    }
}

fn device_id(device: &Device) -> DeviceId {
    let (_, id) = device.store.local_identity().expect("read").expect("id");
    DeviceId::from_bytes(*id.as_bytes())
}

fn signing_key(device: &Device) -> DeviceSigningKey {
    secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .device
}

fn actor(device: &Device) -> ActorId {
    ActorId::from_bytes(*device.person().as_bytes())
}

fn new_id() -> [u8; 16] {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("random");
    bytes
}

fn meta(actor: ActorId, device: &Device) -> OpMeta {
    let (_, id) = device.store.local_identity().expect("read").expect("id");
    OpMeta {
        id: OpId::from_bytes(new_id()),
        device: id,
        actor,
        hlc: Hlc::new(now(), 0, id),
    }
}

fn the_task(device: &Device) -> TaskId {
    *device
        .store
        .load_summary()
        .expect("view")
        .tasks
        .iter()
        .find(|(_, task)| *task.project.as_bytes() == PROJECT)
        .expect("a task")
        .0
}

/// A `task.set` that renames the project's first task.
fn retitle(on: &Device, actor: ActorId, by: &Device, title: &str) -> Op {
    let view = on.store.load_summary().expect("view");
    set_task_fields(
        &view,
        the_task(on),
        TaskPatch {
            title: Some(title.to_owned()),
            ..TaskPatch::default()
        },
        meta(actor, by),
    )
    .expect("task.set")
}

fn member_set(person: AccountId, name: &str, actor: ActorId, by: &Device) -> Op {
    let meta = meta(actor, by);
    Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project: project(),
        kind: OpKind::MemberSet,
        kind_ver: 1,
        body: encode_body(&MemberSet {
            person,
            name: Some(name.to_owned()),
            left: None,
        })
        .expect("body"),
    }
}

fn unknown_kind(actor: ActorId, by: &Device) -> Op {
    let meta = meta(actor, by);
    Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project: project(),
        kind: OpKind::Unknown("task.react".to_owned()),
        kind_ver: 1,
        body: vec![0xa0],
    }
}

/// Seals and signs `op` for the project stream as a device with ID `device`
/// and key `signing` would: the hostile client's own sealing. The key of
/// `epoch` comes from the owner's keyring, or is a fresh one if no one
/// holds it; the op-ID key is the project's.
fn seal_as(
    party: &mut Party,
    op: &Op,
    epoch: u32,
    device: DeviceId,
    signing: &DeviceSigningKey,
) -> Envelope {
    let owner = party.alice.account();
    let stream = party.alice.stream(&party.relay);
    let op_id_key = secrets(party.alice.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .op_id_key
        .for_stream(stream.as_bytes());
    let op_id = WireOpId::from_bytes(op_id_key.wire_op_id(op.id.as_bytes()));
    let header = EnvelopeHeader {
        account: owner,
        stream,
        op_id,
        key_epoch: epoch,
        device,
    };
    let plaintext = op.to_cbor().expect("cbor");
    let fresh = ProjectKey::generate(&mut random()).expect("key");
    let engine = party.alice.engine(&party.relay);
    let key = engine
        .project_key(&PROJECT, KeyEpoch::new(epoch).expect("epoch"))
        .map_or(&fresh, |(_, key)| key);
    let ciphertext = Ciphertext::try_from(
        key.seal(&header.aad(), &plaintext, &mut random())
            .expect("seal"),
    )
    .expect("ciphertext");
    let sig = EnvelopeSignature::from_bytes(signing.sign(&header.signature_frame(&ciphertext)));
    Envelope {
        v: tracker_proto::VERSION,
        stream,
        op_id,
        key_epoch: epoch,
        device,
        ciphertext,
        sig,
    }
}

/// As `seal_as`, signed by `signer`'s own device.
fn seal(party: &mut Party, op: &Op, epoch: u32, signer: Who) -> Envelope {
    let device = party.get(signer);
    let (id, key) = (device_id(device), signing_key(device));
    seal_as(party, op, epoch, id, &key)
}

#[derive(Clone, Copy)]
enum Who {
    Alice,
    Bob,
    Carol,
}

impl Party {
    fn get(&self, who: Who) -> &Device {
        match who {
            Who::Alice => &self.alice,
            Who::Bob => &self.bob,
            Who::Carol => &self.carol,
        }
    }

    fn stream(&mut self) -> StreamId {
        self.alice.stream(&self.relay)
    }

    /// Pushes envelopes to the project stream as `who`'s device would,
    /// through the relay's own checks. Returns the HTTP status.
    fn push_as(&mut self, who: Who, envelopes: Vec<Envelope>) -> u16 {
        let owner = self.alice.account();
        let stream = self.stream();
        let token = sign_in(&self.relay, self.get(who));
        let path = match who {
            Who::Alice => format!("/v1/streams/{stream}/ops"),
            _ => format!("/v1/accounts/{owner}/streams/{stream}/ops"),
        };
        let response = self
            .relay
            .send(Request {
                method: Method::Post,
                path,
                body: Some(
                    serde_json::to_vec(&Push {
                        envelopes,
                        if_head: None,
                    })
                    .expect("JSON"),
                ),
                token: Some(&token),
            })
            .expect("send");
        response.status
    }

    /// A hostile relay view of this party's relay.
    fn hostile(&mut self) -> Hostile {
        let stream = self.stream();
        Hostile {
            inner: self.relay.clone(),
            stream,
            injected: Mutex::new(Vec::new()),
            devices: Mutex::new(HashMap::new()),
            roster_limit: Mutex::new(None),
            roster_pulls: AtomicUsize::new(0),
        }
    }
}

/// What the relay serves, as a hostile relay could change it: envelopes
/// inserted into the project stream after a position of the real one, device
/// records it answers for, and roster entries it withholds.
struct Hostile {
    inner: InProcess,
    stream: StreamId,
    /// Each after this many entries of the real stream.
    injected: Mutex<Vec<(usize, Envelope)>>,
    devices: Mutex<HashMap<(SyncAccountId, DeviceId), tracker_proto::Device>>,
    roster_limit: Mutex<Option<u64>>,
    roster_pulls: AtomicUsize,
}

impl Hostile {
    fn real_entries(&self, path: &str, token: Option<&tracker_proto::SessionToken>) -> Vec<Entry> {
        let mut entries = Vec::new();
        loop {
            let response = self
                .inner
                .send(Request {
                    method: Method::Get,
                    path: format!("{path}?after={}&limit=256", entries.len()),
                    body: None,
                    token,
                })
                .expect("send");
            if response.status != 200 {
                return entries;
            }
            let pull: Pull = from_json(&response.body).expect("pull");
            let done =
                pull.entries.is_empty() || pull.entries.last().map(|e| e.seq) == Some(pull.head);
            entries.extend(pull.entries);
            if done {
                return entries;
            }
        }
    }

    /// Inserts `envelope` after the entries the real stream holds now.
    fn inject(&self, party: &mut Party, envelope: Envelope) {
        let token = sign_in(&self.inner, &party.alice);
        let at = self
            .real_entries(&format!("/v1/streams/{}", self.stream), Some(&token))
            .len();
        self.injected.lock().expect("lock").push((at, envelope));
    }

    fn certify(&self, account: SyncAccountId, seed: u8, device: DeviceId, key: DeviceKey) {
        let secrets = AccountSecrets::from_phrase(&phrase(seed));
        let certificate = Certificate::from_bytes(
            secrets.sign_device_certificate(&device_certificate_frame(account, device, key)),
        );
        self.devices.lock().expect("lock").insert(
            (account, device),
            tracker_proto::Device {
                device_id: device,
                device_key: key,
                certificate,
            },
        );
    }
}

fn query(path: &str) -> Option<(&str, u64)> {
    let (base, query) = path.split_once('?')?;
    let after = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("after="))?
        .parse()
        .ok()?;
    Some((base, after))
}

impl Transport for Hostile {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let ok = |body: Vec<u8>| Response {
            status: 200,
            body,
            retry_after: None,
            request_id: None,
        };
        if request.method == Method::Get {
            if let Some((base, after)) = query(&request.path)
                && base.ends_with(&format!("streams/{}", self.stream))
            {
                let real = self.real_entries(base, request.token);
                let injected = self.injected.lock().expect("lock").clone();
                let mut all = Vec::new();
                for index in 0..=real.len() {
                    all.extend(
                        injected
                            .iter()
                            .filter(|(at, _)| *at == index || (index == real.len() && *at > index))
                            .map(|(_, envelope)| envelope.clone()),
                    );
                    if let Some(entry) = real.get(index) {
                        all.push(entry.envelope.clone());
                    }
                }
                let head = all.len() as u64;
                let entries = all
                    .into_iter()
                    .enumerate()
                    .map(|(index, envelope)| Entry {
                        seq: Sequence::new(index as u64 + 1).expect("seq"),
                        envelope,
                    })
                    .filter(|entry| entry.seq.get() > after)
                    .take(256)
                    .collect();
                let pull = Pull {
                    head: Sequence::new(head).expect("head"),
                    entries,
                };
                return Ok(ok(serde_json::to_vec(&pull).expect("JSON")));
            }
            if request.path.contains("/roster?") {
                self.roster_pulls.fetch_add(1, Ordering::SeqCst);
                let limit = *self.roster_limit.lock().expect("lock");
                let mut response = self.inner.send(request)?;
                if let Some(limit) = limit
                    && response.status == 200
                {
                    let mut pull: RosterPull = from_json(&response.body).expect("roster");
                    pull.entries.retain(|entry| entry.index.get() <= limit);
                    pull.head = pull.head.min(Sequence::new(limit).expect("limit"));
                    response.body = serde_json::to_vec(&pull).expect("JSON");
                }
                return Ok(response);
            }
            let devices = self.devices.lock().expect("lock");
            for ((account, device), record) in devices.iter() {
                if request.path == format!("/v1/accounts/{account}/devices/{device}") {
                    return Ok(ok(serde_json::to_vec(record).expect("JSON")));
                }
            }
        }
        self.inner.send(request)
    }
}

/// The project stream's rejected records on a device: sequence and reason.
fn rejected(device: &Device, stream: StreamId) -> Vec<(u64, String)> {
    device
        .store
        .rejected_records()
        .expect("rejected")
        .into_iter()
        .filter(|record| record.stream == *stream.as_bytes())
        .map(|record| (record.seq, record.reason))
        .collect()
}

fn has_op(device: &Device, op: &Op) -> bool {
    device
        .store
        .all_ops()
        .expect("ops")
        .iter()
        .any(|logged| logged.id == op.id)
}

fn cursor(device: &Device, stream: StreamId) -> u64 {
    device
        .store
        .stream_cursor(stream.as_bytes())
        .expect("cursor")
        .map_or(0, |cursor| cursor.seq)
}

fn task_title(device: &Device) -> String {
    let task = the_task(device);
    device.store.load_summary().expect("view").tasks[&task]
        .title
        .clone()
}

fn signer_of(device: &Device, op: &Op) -> Option<Signer> {
    device.store.op_signer(op.id).expect("signer")
}

fn signer(device: &Device) -> Signer {
    Signer {
        account: tracker_core::SyncAccountId::from_bytes(*device.account().as_bytes()),
        device: tracker_core::DeviceId::from_bytes(*device_id(device).as_bytes()),
    }
}

/// Pushes a hostile member's op through the relay and syncs the honest
/// devices; returns the stream.
fn forge_and_sync(party: &mut Party, envelope: Envelope) -> StreamId {
    assert_eq!(
        party.push_as(Who::Carol, vec![envelope]),
        200,
        "the relay cannot read ops"
    );
    let relay = party.relay.clone();
    party.alice.sync(&relay);
    party.bob.sync(&relay);
    party.stream()
}

fn assert_rejected_everywhere(party: &mut Party, op: &Op, reason: &str) {
    let stream = party.stream();
    for (who, device) in [("Alice", &party.alice), ("Bob", &party.bob)] {
        assert!(!has_op(device, op), "{who} did not apply it");
        let rejected = rejected(device, stream);
        assert_eq!(rejected.len(), 1, "{who}: {rejected:?}");
        assert!(
            rejected[0].1.contains(reason),
            "{who}: {:?} names {reason:?}",
            rejected[0].1
        );
        assert_eq!(
            cursor(device, stream),
            party
                .relay
                .entries(*party.alice.account().as_bytes(), *stream.as_bytes())
                .len() as u64,
            "{who}: the cursor advanced past it"
        );
    }
}

// Threat: a member writes an op in another person's name (rule 3).

#[test]
fn a_member_forging_another_members_actor_is_rejected_by_every_honest_device() {
    let mut party = party();
    let op = retitle(
        &party.alice,
        actor(&party.bob),
        &party.carol,
        "Forged by Carol as Bob",
    );
    let envelope = seal(&mut party, &op, 1, Who::Carol);
    forge_and_sync(&mut party, envelope);

    assert_rejected_everywhere(&mut party, &op, "actor");
    assert_eq!(task_title(&party.bob), "Write the script");

    // The stream goes on: Carol's honest op after it applies.
    add_task(&mut party.carol.store, PROJECT, "Honest work");
    let relay = party.relay.clone();
    party.carol.sync(&relay);
    party.bob.sync(&relay);
    assert!(
        party
            .bob
            .titles(PROJECT)
            .contains(&"Honest work".to_owned())
    );
}

#[test]
fn a_member_forging_the_owners_actor_is_rejected_by_every_honest_device() {
    let mut party = party();
    let op = retitle(
        &party.alice,
        actor(&party.alice),
        &party.carol,
        "Forged by Carol as Alice",
    );
    let envelope = seal(&mut party, &op, 1, Who::Carol);
    forge_and_sync(&mut party, envelope);

    assert_rejected_everywhere(&mut party, &op, "actor");
}

// Threat: a member changes project settings or membership (rule 4).

#[test]
fn a_member_writing_project_settings_is_rejected() {
    let mut party = party();
    let view = party.alice.store.load_summary().expect("view");
    let op = rename_project(
        &view,
        project(),
        "Hijacked".to_owned(),
        meta(actor(&party.carol), &party.carol),
    )
    .expect("project.set");
    let envelope = seal(&mut party, &op, 1, Who::Carol);
    forge_and_sync(&mut party, envelope);

    assert_rejected_everywhere(&mut party, &op, "project.set");
    assert_eq!(
        party.bob.store.load_summary().expect("view").projects[&project()].name,
        PROJECT_NAME
    );
}

#[test]
fn a_member_writing_member_invite_is_rejected() {
    let mut party = party();
    let view = party.alice.store.load_summary().expect("view");
    let op = invite_member(
        &view,
        project(),
        AccountId::from_bytes(new_id()),
        tracker_core::SyncAccountId::from_bytes([9; 32]),
        meta(actor(&party.carol), &party.carol),
    )
    .expect("member.invite");
    let envelope = seal(&mut party, &op, 1, Who::Carol);
    forge_and_sync(&mut party, envelope);

    assert_rejected_everywhere(&mut party, &op, "member.invite");
}

#[test]
fn a_members_member_set_for_another_person_is_rejected_and_its_own_applies() {
    let mut party = party();
    let others = member_set(
        party.bob.person(),
        "Mallory",
        actor(&party.carol),
        &party.carol,
    );
    let envelope = seal(&mut party, &others, 1, Who::Carol);
    forge_and_sync(&mut party, envelope);
    assert_rejected_everywhere(&mut party, &others, "member.set");

    let own = member_set(
        party.carol.person(),
        "Carol",
        actor(&party.carol),
        &party.carol,
    );
    let envelope = seal(&mut party, &own, 1, Who::Carol);
    forge_and_sync(&mut party, envelope);
    for device in [&party.alice, &party.bob] {
        assert!(has_op(device, &own));
        assert_eq!(signer_of(device, &own), Some(signer(&party.carol)));
        let view = device.store.load_summary().expect("view");
        assert_eq!(
            view.people[&(project(), party.carol.person())]
                .name
                .as_deref(),
            Some("Carol")
        );
    }
}

#[test]
fn an_owners_member_set_for_another_person_is_rejected() {
    let mut party = party();
    let op = member_set(
        party.bob.person(),
        "Not Bob",
        actor(&party.alice),
        &party.alice,
    );
    let envelope = seal(&mut party, &op, 1, Who::Alice);
    assert_eq!(party.push_as(Who::Alice, vec![envelope]), 200);
    let relay = party.relay.clone();
    party.bob.sync(&relay);
    party.carol.sync(&relay);
    let stream = party.stream();
    for device in [&party.bob, &party.carol] {
        assert!(!has_op(device, &op));
        assert_eq!(rejected(device, stream).len(), 1);
        assert!(rejected(device, stream)[0].1.contains("member.set"));
    }
}

// Threat: the owner uploads an op that names a member as actor.

#[test]
fn the_owners_op_with_a_members_actor_applies_and_is_shown_as_uploaded_by_the_owner() {
    let mut party = party();
    let relay = party.relay.clone();
    let op = retitle(
        &party.alice,
        actor(&party.bob),
        &party.alice,
        "Alice as Bob",
    );
    party.alice.store.commit_local(&op, now()).expect("local");
    let outcome = party.alice.sync(&relay);
    assert!(
        outcome.push.refused.is_empty(),
        "the owner may use any actor"
    );
    party.bob.sync(&relay);
    party.carol.sync(&relay);

    for device in [&party.bob, &party.carol] {
        assert!(has_op(device, &op));
        assert_eq!(task_title(device), "Alice as Bob");
        assert_eq!(signer_of(device, &op), Some(signer(&party.alice)));
        assert_eq!(
            device.store.op_uploader(op.id).expect("uploader"),
            Some(Uploader {
                signer: signer(&party.alice),
                person: Some(party.alice.person()),
                other_than_actor: true,
            }),
            "Bob, uploaded by Alice"
        );
    }
    // Bob's own op is his.
    add_task(&mut party.bob.store, PROJECT, "Bob's own");
    party.bob.sync(&relay);
    party.alice.sync(&relay);
    let own = party
        .alice
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .find(|logged| logged.actor == actor(&party.bob) && logged.kind == OpKind::TaskCreate)
        .expect("Bob's task");
    assert_eq!(
        party.alice.store.op_uploader(own.id).expect("uploader"),
        Some(Uploader {
            signer: signer(&party.bob),
            person: Some(party.bob.person()),
            other_than_actor: false,
        })
    );
}

// Rule 1: the signer.

#[test]
fn a_signer_not_on_the_roster_stops_the_stream_after_a_roster_refresh() {
    let mut party = party();
    let mut dave = invitee(&party.relay, 4);
    let op = retitle(&party.alice, actor(&dave), &dave, "Dave was here");
    let (id, key) = (device_id(&dave), signing_key(&dave));
    let envelope = seal_as(&mut party, &op, 1, id, &key);
    let stream = party.stream();
    let hostile = party.hostile();
    hostile.inject(&mut party, envelope);
    let before = cursor(&party.bob, stream);
    let pulls = hostile.roster_pulls.load(Ordering::SeqCst);

    let outcome = party.bob.sync(&hostile);

    assert_eq!(outcome.pull.faults.len(), 1, "{:?}", outcome.pull.faults);
    assert_eq!(outcome.pull.faults[0].0, stream);
    assert!(
        hostile.roster_pulls.load(Ordering::SeqCst) >= pulls + 2,
        "refreshed"
    );
    assert_eq!(cursor(&party.bob, stream), before, "the cursor is kept");
    assert!(
        rejected(&party.bob, stream).is_empty(),
        "not rejected: stopped"
    );
    assert!(!has_op(&party.bob, &op));
    let _ = dave.sync(&party.relay);
}

#[test]
fn an_invalid_device_certificate_of_a_roster_account_stops_the_stream() {
    let mut party = party();
    let relay = party.relay.clone();
    // A device of Carol's that Bob has not met.
    let mut carol_laptop = second_device(&relay, 3);
    add_task(&mut carol_laptop.store, PROJECT, "Carol's");
    carol_laptop.sync(&relay);
    let stream = party.stream();
    let hostile = party.hostile();
    // The relay answers for it with a certificate that another account
    // signed.
    hostile.certify(
        party.carol.account(),
        9,
        device_id(&carol_laptop),
        DeviceKey::from_bytes(carol_laptop.device_key()),
    );
    let before = cursor(&party.bob, stream);

    let outcome = party.bob.sync(&hostile);

    assert_eq!(outcome.pull.faults.len(), 1, "{:?}", outcome.pull.faults);
    assert_eq!(cursor(&party.bob, stream), before);
    assert!(!party.bob.titles(PROJECT).contains(&"Carol's".to_owned()));
}

#[test]
fn a_replayed_envelope_from_another_stream_stops_the_stream() {
    let mut party = party();
    let relay = party.relay.clone();
    let inbox = {
        let engine = party.alice.engine(&relay);
        let (stream, _) = engine.project_key(&INBOX, KeyEpoch::FIRST).expect("Inbox");
        stream
    };
    let other = relay.entries(*party.alice.account().as_bytes(), inbox);
    assert!(!other.is_empty());
    let stream = party.stream();
    let before = cursor(&party.bob, stream);
    let hostile = party.hostile();
    hostile.inject(&mut party, other[0].envelope.clone());
    // The same envelope with its stream changed no longer verifies.
    let mut moved = other[0].envelope.clone();
    moved.stream = stream;
    let second = party.hostile();
    second.inject(&mut party, moved);

    for transport in [&hostile, &second] {
        let outcome = party.bob.sync(transport);
        assert_eq!(outcome.pull.faults.len(), 1, "{:?}", outcome.pull.faults);
        assert_eq!(cursor(&party.bob, stream), before);
        assert!(rejected(&party.bob, stream).is_empty());
    }
}

#[test]
fn one_device_key_under_two_accounts_is_decided_by_the_actor() {
    let mut party = party();
    let stream = party.stream();
    let hostile = party.hostile();
    // Carol certifies Bob's device key and Alice's as her own.
    let (bob_id, bob_key) = (
        device_id(&party.bob),
        DeviceKey::from_bytes(party.bob.device_key()),
    );
    let (alice_id, alice_key) = (
        device_id(&party.alice),
        DeviceKey::from_bytes(party.alice.device_key()),
    );
    hostile.certify(party.carol.account(), 3, bob_id, bob_key);
    hostile.certify(party.carol.account(), 3, alice_id, alice_key);
    let bob_signing = signing_key(&party.bob);
    let alice_signing = signing_key(&party.alice);

    // Bob and Carol qualify: the member whose person is the actor is chosen.
    let as_bob = retitle(&party.alice, actor(&party.bob), &party.bob, "Bob's title");
    let as_carol = retitle(
        &party.alice,
        actor(&party.carol),
        &party.bob,
        "Carol's title",
    );
    // Neither is the actor, and the owner does not qualify: none is chosen.
    let as_alice = retitle(
        &party.alice,
        actor(&party.alice),
        &party.bob,
        "Nobody's title",
    );
    // Alice and Carol qualify, and no member is the actor: the owner is chosen.
    let old_actor = ActorId::from_bytes(new_id());
    let as_history = retitle(&party.alice, old_actor, &party.alice, "History");
    let envelopes = [
        seal_as(&mut party, &as_bob, 1, bob_id, &bob_signing),
        seal_as(&mut party, &as_carol, 1, bob_id, &bob_signing),
        seal_as(&mut party, &as_alice, 1, bob_id, &bob_signing),
        seal_as(&mut party, &as_history, 1, alice_id, &alice_signing),
    ];
    for envelope in envelopes {
        hostile.inject(&mut party, envelope);
    }

    party.bob.sync(&hostile);

    let bob = &party.bob;
    assert_eq!(signer_of(bob, &as_bob), Some(signer(&party.bob)));
    assert_eq!(
        signer_of(bob, &as_carol).map(|signer| signer.account),
        Some(tracker_core::SyncAccountId::from_bytes(
            *party.carol.account().as_bytes()
        ))
    );
    assert!(!has_op(bob, &as_alice));
    let rejected = rejected(bob, stream);
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert!(rejected[0].1.contains("none"), "{rejected:?}");
    assert_eq!(signer_of(bob, &as_history), Some(signer(&party.alice)));
}

#[test]
fn a_device_id_reused_with_another_key_is_only_that_keys_account() {
    let mut party = party();
    let stream = party.stream();
    let hostile = party.hostile();
    // Carol certifies her own key under Bob's device ID.
    let bob_id = device_id(&party.bob);
    let carol_key = DeviceKey::from_bytes(party.carol.device_key());
    hostile.certify(party.carol.account(), 3, bob_id, carol_key);
    let carol_signing = signing_key(&party.carol);
    let own = retitle(&party.alice, actor(&party.carol), &party.carol, "Carol's");
    let as_bob = retitle(&party.alice, actor(&party.bob), &party.carol, "Bob's?");
    for op in [&own, &as_bob] {
        let envelope = seal_as(&mut party, op, 1, bob_id, &carol_signing);
        hostile.inject(&mut party, envelope);
    }

    party.alice.sync(&hostile);

    assert_eq!(
        signer_of(&party.alice, &own).map(|signer| signer.account),
        Some(tracker_core::SyncAccountId::from_bytes(
            *party.carol.account().as_bytes()
        ))
    );
    assert!(!has_op(&party.alice, &as_bob));
    assert_eq!(rejected(&party.alice, stream).len(), 1);
}

// Rule 2: the epoch.

#[test]
fn a_member_writing_below_its_first_epoch_is_rejected() {
    let mut party = party_at_epoch(2);
    let roster = party
        .alice
        .engine(&party.relay.clone())
        .roster(project())
        .expect("roster")
        .expect("shared");
    assert_eq!(roster.roster_epoch, 2);
    assert_eq!(roster.people[1].from_epoch, 2);
    let early = retitle(&party.alice, actor(&party.carol), &party.carol, "Too early");
    let envelope = seal(&mut party, &early, 1, Who::Carol);
    assert_eq!(
        party.push_as(Who::Carol, vec![envelope.clone()]),
        403,
        "the relay refuses it too"
    );
    let stream = party.stream();
    let hostile = party.hostile();
    hostile.inject(&mut party, envelope);
    // At its first epoch it applies.
    let on_time = retitle(&party.alice, actor(&party.carol), &party.carol, "On time");
    let envelope = seal(&mut party, &on_time, 2, Who::Carol);
    hostile.inject(&mut party, envelope);

    party.bob.sync(&hostile);

    assert!(!has_op(&party.bob, &early));
    assert!(has_op(&party.bob, &on_time));
    let rejected = rejected(&party.bob, stream);
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].1.contains("epoch"), "{rejected:?}");
    // The owner's task, sealed at epoch 1, applied: the owner's membership
    // starts at epoch 1.
    assert_eq!(party.bob.titles(PROJECT), vec!["On time"]);
}

#[test]
fn an_epoch_above_the_roster_epoch_is_rejected_after_a_roster_refresh() {
    let mut party = party();
    let op = retitle(
        &party.alice,
        actor(&party.carol),
        &party.carol,
        "From the future",
    );
    let envelope = seal(&mut party, &op, 2, Who::Carol);
    assert_eq!(party.push_as(Who::Carol, vec![envelope.clone()]), 403);
    let stream = party.stream();
    let hostile = party.hostile();
    hostile.inject(&mut party, envelope);
    let pulls = hostile.roster_pulls.load(Ordering::SeqCst);

    let outcome = party.bob.sync(&hostile);

    assert!(
        outcome.pull.faults.is_empty(),
        "not a stall: {:?}",
        outcome.pull.faults
    );
    assert!(!has_op(&party.bob, &op));
    let rejected = rejected(&party.bob, stream);
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].1.contains("roster epoch"), "{rejected:?}");
    assert!(
        hostile.roster_pulls.load(Ordering::SeqCst) >= pulls + 2,
        "refreshed"
    );
}

// Ordering against the roster.

#[test]
fn an_envelope_before_its_roster_entry_stalls_then_applies_once_the_entry_is_verified() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Write the script");
    alice.sync(&relay);
    let mut bob = invitee(&relay, 2);
    let mut carol = invitee(&relay, 3);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    bob.accept_from(&relay, &alice.code()).expect("Bob accepts");
    bob.sync(&relay);
    alice.invite(&relay, &carol.code()).expect("invite Carol");
    carol
        .accept_from(&relay, &alice.code())
        .expect("Carol accepts");
    add_task(&mut carol.store, PROJECT, "Carol's");
    carol.sync(&relay);
    let mut party = Party {
        relay: relay.clone(),
        alice,
        bob,
        carol,
    };
    let stream = party.stream();
    let hostile = party.hostile();
    // The relay withholds Carol's roster entry from Bob for now.
    *hostile.roster_limit.lock().expect("lock") = Some(2);
    let before = cursor(&party.bob, stream);

    let outcome = party.bob.sync(&hostile);

    assert_eq!(
        outcome.pull.faults.len(),
        1,
        "it waits: {:?}",
        outcome.pull.faults
    );
    let stalled = cursor(&party.bob, stream);
    assert_eq!(stalled, before, "the cursor is kept");
    assert!(
        rejected(&party.bob, stream).is_empty(),
        "never rejected early"
    );
    assert!(!party.bob.titles(PROJECT).contains(&"Carol's".to_owned()));

    *hostile.roster_limit.lock().expect("lock") = None;
    let outcome = party.bob.sync(&hostile);

    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert!(cursor(&party.bob, stream) > stalled);
    assert!(rejected(&party.bob, stream).is_empty());
    assert!(party.bob.titles(PROJECT).contains(&"Carol's".to_owned()));
}

#[test]
fn a_roster_fault_stops_that_projects_stream_while_another_project_syncs() {
    let mut party = party();
    let relay = party.relay.clone();
    let stream = party.stream();
    add_task(&mut party.alice.store, PROJECT, "Alice's new");
    party.alice.sync(&relay);
    add_task(&mut party.bob.store, PROJECT, "Bob's shared");
    add_task(&mut party.bob.store, INBOX, "Bob's own");
    // The relay now says it has no roster for the project.
    let faulty = rewriting(&relay, |response| {
        response.status = 404;
        response.body = br#"{"code":"not_found"}"#.to_vec();
    });
    let inbox = {
        let engine = party.bob.engine(&relay);
        StreamId::from_bytes(
            engine
                .project_key(&INBOX, KeyEpoch::FIRST)
                .expect("Inbox")
                .0,
        )
    };
    let before = relay
        .entries(*party.bob.account().as_bytes(), *inbox.as_bytes())
        .len();

    let outcome = party.bob.sync(&faulty);

    assert_eq!(outcome.sharing.faults.len(), 1);
    assert_eq!(outcome.sharing.faults[0].0, project());
    assert_eq!(outcome.push.stopped, vec![stream]);
    assert_eq!(outcome.pull.faults.len(), 1);
    assert_eq!(outcome.pull.faults[0].0, stream);
    assert_eq!(
        relay
            .entries(*party.bob.account().as_bytes(), *inbox.as_bytes())
            .len(),
        before + 1,
        "the own project syncs"
    );
    let waiting: Vec<_> = party
        .bob
        .store
        .outbox()
        .expect("outbox")
        .into_iter()
        .filter(|entry| entry.op.project == project())
        .collect();
    assert_eq!(waiting.len(), 1, "the shared op waits");
    assert!(
        !party
            .bob
            .titles(PROJECT)
            .contains(&"Alice's new".to_owned())
    );

    let outcome = party.bob.sync(&relay);
    assert!(outcome.sharing.faults.is_empty());
    assert!(outcome.pull.faults.is_empty());
    assert!(
        party
            .bob
            .titles(PROJECT)
            .contains(&"Alice's new".to_owned())
    );
    party.alice.sync(&relay);
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"Bob's shared".to_owned())
    );
}

// Classification is the same on every device.

#[test]
fn honest_devices_given_the_same_hostile_stream_end_alike() {
    let mut party = party();
    let relay = party.relay.clone();
    let mut alice_laptop = second_device(&relay, 1);
    let stream = party.stream();
    let hostile = party.hostile();
    let forged_actor = retitle(&party.alice, actor(&party.bob), &party.carol, "Forged");
    let settings = {
        let view = party.alice.store.load_summary().expect("view");
        rename_project(
            &view,
            project(),
            "Hijacked".to_owned(),
            meta(actor(&party.carol), &party.carol),
        )
        .expect("project.set")
    };
    let future = retitle(
        &party.alice,
        actor(&party.carol),
        &party.carol,
        "Future epoch",
    );
    let unknown_own = unknown_kind(actor(&party.carol), &party.carol);
    let unknown_forged = unknown_kind(actor(&party.bob), &party.carol);
    let honest = retitle(
        &party.alice,
        actor(&party.carol),
        &party.carol,
        "Carol's honest title",
    );
    let mut envelopes = vec![
        seal(&mut party, &forged_actor, 1, Who::Carol),
        seal(&mut party, &settings, 1, Who::Carol),
        seal(&mut party, &future, 2, Who::Carol),
        seal(&mut party, &unknown_own, 1, Who::Carol),
        seal(&mut party, &unknown_forged, 1, Who::Carol),
        seal(&mut party, &honest, 1, Who::Carol),
    ];
    // An envelope that does not decrypt under its epoch's key.
    let mut broken = seal(&mut party, &honest, 1, Who::Carol);
    let mut bytes = broken.ciphertext.as_bytes().to_vec();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    broken.ciphertext = Ciphertext::try_from(bytes).expect("ciphertext");
    let carol_signing = signing_key(&party.carol);
    let header = broken.header(party.alice.account()).expect("header");
    broken.sig = EnvelopeSignature::from_bytes(
        carol_signing.sign(&header.signature_frame(&broken.ciphertext)),
    );
    envelopes.insert(2, broken);
    for envelope in envelopes {
        hostile.inject(&mut party, envelope);
    }

    for device in [&mut party.alice, &mut party.bob, &mut alice_laptop] {
        let outcome = device.sync(&hostile);
        assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    }

    let picture = |device: &Device| {
        let view = device.store.load_summary().expect("view");
        let tasks: Vec<_> = view
            .tasks
            .values()
            .filter(|task| task.project == project())
            .cloned()
            .collect();
        let people: Vec<_> = view
            .people
            .iter()
            .filter(|((project, _), _)| *project == tracker_core::ProjectId::from_bytes(PROJECT))
            .map(|(key, person)| (*key, person.clone()))
            .collect();
        let mut ops: Vec<_> = device
            .store
            .all_ops()
            .expect("ops")
            .into_iter()
            .filter(|op| op.project == project())
            .map(|op| (op.id, signer_of(device, &op)))
            .collect();
        ops.sort_by_key(|(id, _)| *id);
        (
            tasks,
            people,
            view.projects[&project()].clone(),
            rejected(device, stream),
            cursor(device, stream),
            ops,
        )
    };
    let alice = picture(&party.alice);
    assert_eq!(alice.3.len(), 5, "{:?}", alice.3);
    assert_eq!(alice, picture(&party.bob));
    assert_eq!(alice, picture(&alice_laptop));
    assert!(has_op(&party.bob, &unknown_own), "stored and skipped");
    assert_eq!(
        signer_of(&party.bob, &unknown_own),
        Some(signer(&party.carol))
    );
    assert!(
        !has_op(&party.bob, &unknown_forged),
        "rule 3 applies to it at once"
    );
    assert_eq!(task_title(&party.bob), "Carol's honest title");
}

#[test]
fn two_ops_with_one_clock_and_device_id_from_different_signers_fold_alike() {
    let mut party = party();
    let relay = party.relay.clone();
    // Carol copies the clock and device of Bob's op exactly.
    let bobs = retitle(&party.alice, actor(&party.bob), &party.bob, "Bob's title");
    let mut carols = retitle(
        &party.alice,
        actor(&party.carol),
        &party.bob,
        "Carol's title",
    );
    carols.hlc = bobs.hlc;
    carols.device = bobs.device;
    let bob_envelope = seal(&mut party, &bobs, 1, Who::Bob);
    let carol_envelope = seal(&mut party, &carols, 1, Who::Carol);
    assert_eq!(party.push_as(Who::Carol, vec![carol_envelope]), 200);
    assert_eq!(party.push_as(Who::Bob, vec![bob_envelope]), 200);
    let mut bob_laptop = second_device(&relay, 2);
    for device in [&mut party.alice, &mut party.bob, &mut party.carol] {
        device.sync(&relay);
    }

    let title = task_title(&party.alice);
    for device in [&party.bob, &party.carol, &bob_laptop] {
        assert_eq!(task_title(device), title);
    }
    assert_eq!(signer_of(&party.alice, &bobs), Some(signer(&party.bob)));
    assert_eq!(signer_of(&party.alice, &carols), Some(signer(&party.carol)));
    // The fold orders by clock, then op ID, whatever the arrival order.
    let ops = [bobs.clone(), carols.clone()];
    let base = party.alice.store.all_ops().expect("ops");
    let others: Vec<Op> = base
        .into_iter()
        .filter(|op| op.id != bobs.id && op.id != carols.id)
        .collect();
    let forward: Vec<Op> = others.iter().chain(&ops).cloned().collect();
    let backward: Vec<Op> = others.iter().chain(ops.iter().rev()).cloned().collect();
    let forward = tracker_core::fold(&forward).expect("fold");
    let backward = tracker_core::fold(&backward).expect("fold");
    assert_eq!(forward, backward);
    let _ = bob_laptop.sync(&relay);
}

// The member's and the owner's own devices.

#[test]
fn an_own_account_envelope_from_another_device_follows_the_same_rules() {
    let mut party = party();
    let relay = party.relay.clone();
    let mut bob_laptop = second_device(&relay, 2);
    add_task(&mut bob_laptop.store, PROJECT, "From the laptop");
    bob_laptop.sync(&relay);
    party.bob.sync(&relay);
    let laptop_op = party
        .bob
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .find(|op| op.kind == OpKind::TaskCreate && op.actor == actor(&party.bob))
        .expect("the laptop's task");
    assert_eq!(signer_of(&party.bob, &laptop_op), Some(signer(&bob_laptop)));

    // A modified client on Bob's laptop writes as Carol: Bob's phone rejects it.
    let forged = retitle(
        &party.alice,
        actor(&party.carol),
        &bob_laptop,
        "Laptop as Carol",
    );
    let (id, key) = (device_id(&bob_laptop), signing_key(&bob_laptop));
    let envelope = seal_as(&mut party, &forged, 1, id, &key);
    assert_eq!(party.push_as(Who::Bob, vec![envelope]), 200);
    party.bob.sync(&relay);
    assert!(!has_op(&party.bob, &forged));
    let stream = party.stream();
    assert_eq!(rejected(&party.bob, stream).len(), 1);

    // The owner's other device takes the owner's ops, any actor included.
    let mut alice_laptop = second_device(&relay, 1);
    alice_laptop.sync(&relay);
    let first = party
        .alice
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .find(|op| op.kind == OpKind::TaskCreate && op.actor == actor(&party.alice))
        .expect("Alice's task");
    assert_eq!(signer_of(&alice_laptop, &first), Some(signer(&party.alice)));
    assert_eq!(
        rejected(&alice_laptop, stream).len(),
        1,
        "the same forged op"
    );
}

// Outgoing: a device never uploads an op it may not write.

#[test]
fn a_member_device_refuses_to_upload_what_it_may_not_write() {
    let mut party = party();
    let relay = party.relay.clone();
    let view = party.bob.store.load_summary().expect("view");
    let bob = actor(&party.bob);
    let forbidden = vec![
        rename_project(
            &view,
            project(),
            "Hijacked".to_owned(),
            meta(bob, &party.bob),
        )
        .expect("project.set"),
        invite_member(
            &view,
            project(),
            AccountId::from_bytes(new_id()),
            tracker_core::SyncAccountId::from_bytes([9; 32]),
            meta(bob, &party.bob),
        )
        .expect("member.invite"),
        member_set(party.carol.person(), "Not Carol", bob, &party.bob),
        retitle(&party.bob, actor(&party.alice), &party.bob, "Bob as Alice"),
    ];
    for op in &forbidden {
        party.bob.store.commit_local(op, now()).expect("local");
    }
    let allowed = member_set(party.bob.person(), "Robert", bob, &party.bob);
    party
        .bob
        .store
        .commit_local(&allowed, now())
        .expect("local");
    let stream = party.stream();
    let before = relay
        .entries(*party.alice.account().as_bytes(), *stream.as_bytes())
        .len();

    let outcome = party.bob.sync(&relay);

    let mut refused = outcome.push.refused.clone();
    refused.sort();
    let mut expected: Vec<OpId> = forbidden.iter().map(|op| op.id).collect();
    expected.sort();
    assert_eq!(refused, expected);
    assert_eq!(
        relay
            .entries(*party.alice.account().as_bytes(), *stream.as_bytes())
            .len(),
        before + 1,
        "only its own member.set"
    );
    let waiting: Vec<OpId> = party
        .bob
        .store
        .outbox()
        .expect("outbox")
        .into_iter()
        .map(|entry| entry.op.id)
        .collect();
    for op in &forbidden {
        assert!(!waiting.contains(&op.id), "out of the outbox, never sent");
        assert!(has_op(&party.bob, op), "still in the log, as a conflict's");
    }
    assert!(
        party.bob.sync(&relay).push.refused.is_empty(),
        "refused once, reported once"
    );
    party.alice.sync(&relay);
    assert!(has_op(&party.alice, &allowed));
    assert!(rejected(&party.alice, stream).is_empty());
}

#[test]
fn an_owner_device_refuses_a_member_set_for_another_person() {
    let mut party = party();
    let relay = party.relay.clone();
    let op = member_set(
        party.bob.person(),
        "Not Bob",
        actor(&party.alice),
        &party.alice,
    );
    party.alice.store.commit_local(&op, now()).expect("local");

    let outcome = party.alice.sync(&relay);

    assert_eq!(outcome.push.refused, vec![op.id]);
    party.bob.sync(&relay);
    assert!(!has_op(&party.bob, &op));
}

// Kept envelopes.

#[test]
fn a_shared_projects_envelopes_are_kept_on_pull_and_push_and_a_personal_ones_are_not() {
    let mut party = party();
    let relay = party.relay.clone();
    add_task(&mut party.bob.store, PROJECT, "Bob's");
    add_task(&mut party.bob.store, INBOX, "Bob's own");
    party.bob.sync(&relay);
    let stream = party.stream();
    let relayed = relay.entries(*party.alice.account().as_bytes(), *stream.as_bytes());
    let kept = party
        .bob
        .store
        .kept_envelopes(stream.as_bytes())
        .expect("kept");
    assert_eq!(kept.len(), relayed.len(), "every op of the shared stream");
    for (_, json) in &kept {
        let envelope: Envelope = from_json(json.as_bytes()).expect("envelope");
        assert!(relayed.iter().any(|entry| entry.envelope == envelope));
    }
    let own = party
        .bob
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .filter(|op| *op.project.as_bytes() == INBOX)
        .collect::<Vec<_>>();
    assert!(!own.is_empty());
    for op in own {
        assert_eq!(party.bob.store.kept_envelope(op.id).expect("kept"), None);
    }
}

// Threat: a member reads another project of the owner.

#[test]
fn a_member_cannot_read_another_project_of_the_owner() {
    let mut party = party();
    let relay = party.relay.clone();
    let inbox = {
        let engine = party.alice.engine(&relay);
        StreamId::from_bytes(
            engine
                .project_key(&INBOX, KeyEpoch::FIRST)
                .expect("Inbox")
                .0,
        )
    };
    let token = sign_in(&relay, &party.bob);
    let status = relay
        .send(Request {
            method: Method::Get,
            path: format!(
                "/v1/accounts/{}/streams/{inbox}?after=0&limit=10",
                party.alice.account()
            ),
            body: None,
            token: Some(&token),
        })
        .expect("send")
        .status;
    assert!(status == 403 || status == 404, "{status}");
    let engine = party.bob.engine(&relay);
    let mapped = engine
        .project_key(&INBOX, KeyEpoch::FIRST)
        .map(|(stream, _)| stream);
    assert_ne!(mapped, Some(*inbox.as_bytes()), "Bob's own Inbox only");
    let _ = ProjectId::from_bytes(PROJECT);
}
