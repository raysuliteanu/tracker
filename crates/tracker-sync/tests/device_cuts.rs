//! Device cuts in shared projects (docs/sync-encryption.md, "Device cuts in
//! shared projects"): the owner's device writing record `05` for a removed
//! device of the owner or of a member, finishing one that another device of
//! the owner began, and building it again when the stream grows; rule 1 as
//! that section rewrites it, judged alike whichever a device learns first;
//! a member's devices waiting for the `05`; a retired device, which needs
//! none; and a relay that serves no manifest, a wrong one, or a device key
//! on two lists.
//!
//! The relay in process has device lists turned on. Devices are removed and
//! retired by appending list records through its routes, as the removal
//! commands will; what an honest relay never serves comes from `Hostile`.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use support::{InProcess, add_task, phrase, random, secrets, sharing::*};
use tracker_core::{ActorId, Hlc, Op, OpId, OpMeta, TaskId, TaskPatch, set_task_fields};
use tracker_crypto::{AccountSecrets, DeviceSigningKey, KeyEpoch, ProjectKey, verify_signature};
use tracker_proto::{
    AccountKey, Ciphertext, DeviceId, DeviceKey, DeviceListChain, DeviceListEntry, DeviceListKey,
    DeviceListPull, DeviceListPush, DeviceListRecord, DeviceListSignature, DeviceListSigners,
    DeviceManifest, DigestPage, Entry, Envelope, EnvelopeDigest, EnvelopeHeader, EnvelopeSignature,
    Pull, Push, RosterRecord, Sequence, StreamId, SyncAccountId, WireOpId, device_manifest_hash,
    from_json,
};
use tracker_sync::{
    Method, Request, Response, SecretStore as _, SyncError, Transport, TransportError,
};

struct Ed25519;

impl DeviceListSigners for Ed25519 {
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool {
        verify_signature(key.as_bytes(), message, sig.as_bytes()).is_ok()
    }
}

/// Alice owns `PROJECT` with one task, and has a second device; Bob, with
/// two devices, and Carol accepted.
struct Party {
    relay: InProcess,
    stream: StreamId,
    alice: Device,
    alice2: Device,
    bob: Device,
    bob2: Device,
    carol: Device,
}

fn party() -> Party {
    let relay = InProcess::new().with_device_list();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Write the script");
    alice.sync(&relay);
    let mut alice2 = second_device(&relay, 1);
    let mut bob = invitee(&relay, 2);
    let mut bob2 = second_device(&relay, 2);
    let mut carol = invitee(&relay, 3);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    bob.accept_from(&relay, &alice.code()).expect("Bob accepts");
    alice.invite(&relay, &carol.code()).expect("invite Carol");
    carol
        .accept_from(&relay, &alice.code())
        .expect("Carol accepts");
    for device in [&mut alice, &mut alice2, &mut bob, &mut bob2, &mut carol] {
        device.sync(&relay);
    }
    alice.sync(&relay);
    let stream = alice.stream(&relay);
    Party {
        relay,
        stream,
        alice,
        alice2,
        bob,
        bob2,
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

/// The device ID and signing key of `device`, to sign as it.
fn as_device(device: &Device) -> (DeviceId, DeviceSigningKey) {
    (device_id(device), signing_key(device))
}

fn core(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

fn new_id() -> [u8; 16] {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("random");
    bytes
}

fn the_task(device: &Device) -> TaskId {
    *device
        .store
        .load_summary()
        .expect("view")
        .tasks
        .iter()
        .find(|(_, task)| *task.project.as_bytes() == PROJECT)
        .expect("the task")
        .0
}

fn title(device: &Device) -> String {
    let id = the_task(device);
    device.store.load_summary().expect("view").tasks[&id]
        .title
        .clone()
}

/// A `task.set` that renames the project's first task, as `by`'s device.
fn retitle(on: &Device, by: &Device, title: &str) -> Op {
    let view = on.store.load_summary().expect("view");
    let (_, id) = by.store.local_identity().expect("read").expect("id");
    set_task_fields(
        &view,
        the_task(on),
        TaskPatch {
            title: Some(title.to_owned()),
            ..TaskPatch::default()
        },
        OpMeta {
            id: OpId::from_bytes(new_id()),
            device: id,
            actor: ActorId::from_bytes(*by.person().as_bytes()),
            hlc: Hlc::new(now(), 0, id),
        },
    )
    .expect("task.set")
}

impl Party {
    fn owner(&self) -> SyncAccountId {
        self.alice.account()
    }

    fn stream(&self) -> StreamId {
        self.stream
    }

    /// Seals and signs `op` for the project stream as `by`'s device would.
    fn seal(&mut self, op: &Op, (device, signing): (DeviceId, DeviceSigningKey)) -> Envelope {
        let owner = self.owner();
        let stream = self.stream();
        let op_id_key = secrets(self.alice.home.path())
            .load()
            .expect("load")
            .expect("secrets")
            .op_id_key
            .for_stream(stream.as_bytes());
        let header = EnvelopeHeader {
            account: owner,
            stream,
            op_id: WireOpId::from_bytes(op_id_key.wire_op_id(op.id.as_bytes())),
            key_epoch: 1,
            device,
        };
        let fresh = ProjectKey::generate(&mut random()).expect("key");
        let engine = self.alice.engine(&self.relay);
        let key = engine
            .project_key(&PROJECT, KeyEpoch::FIRST)
            .map_or(&fresh, |(_, key)| key);
        let ciphertext = Ciphertext::try_from(
            key.seal(&header.aad(), &op.to_cbor().expect("cbor"), &mut random())
                .expect("seal"),
        )
        .expect("ciphertext");
        let sig = EnvelopeSignature::from_bytes(signing.sign(&header.signature_frame(&ciphertext)));
        Envelope {
            v: tracker_proto::VERSION,
            stream,
            op_id: header.op_id,
            key_epoch: 1,
            device: header.device,
            ciphertext,
            sig,
        }
    }

    /// Pushes `envelopes` to the project stream with `pusher`'s session,
    /// through the relay's own checks. Returns the HTTP status.
    fn push_with(&self, pusher: &Device, envelopes: Vec<Envelope>) -> u16 {
        let owner = self.owner();
        let stream = self.stream();
        let path = if pusher.account() == owner {
            format!("/v1/streams/{stream}/ops")
        } else {
            format!("/v1/accounts/{owner}/streams/{stream}/ops")
        };
        push_to(&self.relay, pusher, path, envelopes)
    }

    /// The device cuts that the relay's roster holds, as (account, device,
    /// count).
    fn device_cuts(&mut self) -> Vec<(SyncAccountId, DeviceId, u64)> {
        let relay = self.relay.clone();
        records(&relay_roster(&relay, &mut self.alice))
            .into_iter()
            .filter_map(|record| match record {
                RosterRecord::DeviceCut {
                    account_id,
                    device_id,
                    count,
                    ..
                } => Some((account_id, device_id, count)),
                _ => None,
            })
            .collect()
    }

    fn hostile(&mut self) -> Hostile {
        let stream = self.stream();
        Hostile {
            inner: self.relay.clone(),
            owner: self.owner(),
            stream,
            injected: Mutex::new(Vec::new()),
            hide_manifests: AtomicBool::new(false),
            drop_digest: AtomicBool::new(false),
            extra_list_entries: Mutex::new(Vec::new()),
        }
    }
}

fn push_to(relay: &InProcess, pusher: &Device, path: String, envelopes: Vec<Envelope>) -> u16 {
    let token = sign_in(relay, pusher);
    relay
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
        .expect("send")
        .status
}

/// The list of `device`'s account, as the relay serves it and verified.
fn relay_list(relay: &InProcess, device: &Device, seed: u8) -> DeviceListChain {
    let token = sign_in(relay, device);
    let pull: DeviceListPull = call(
        relay,
        Method::Get,
        "/v1/device-list?after=0&limit=256",
        None,
        Some(&token),
    )
    .expect("list");
    let key = AccountKey::from_bytes(AccountSecrets::from_phrase(&phrase(seed)).account_public());
    let mut chain = DeviceListChain::new(key);
    for entry in &pull.entries {
        chain.append(entry, &Ed25519).expect("verifies");
    }
    chain
}

/// An entry that follows `chain` holding `record`, signed by `sign`.
fn list_entry(
    chain: &DeviceListChain,
    record: DeviceListRecord,
    sign: impl Fn(&[u8]) -> [u8; 64],
) -> DeviceListEntry {
    let mut entry = DeviceListEntry {
        v: tracker_proto::VERSION,
        account: chain.account(),
        index: chain.head().next().expect("index"),
        prev: chain.head_hash(),
        record: record.encode(),
        sig: DeviceListSignature::from_bytes([0; 64]),
    };
    entry.sig = DeviceListSignature::from_bytes(sign(&entry.signature_frame().expect("frame")));
    entry
}

fn append_list(relay: &InProcess, live: &Device, chain: &DeviceListChain, entry: DeviceListEntry) {
    let token = sign_in(relay, live);
    let push = DeviceListPush {
        entry,
        if_head: chain.head(),
    };
    let _: serde_json::Value = call(
        relay,
        Method::Post,
        "/v1/device-list",
        Some(serde_json::to_vec(&push)),
        Some(&token),
    )
    .expect("the relay takes the entry");
}

/// The streams of the account of `live`: its keyring, its Inbox, and the
/// project if it owns it.
fn own_streams(relay: &InProcess, live: &mut Device) -> Vec<StreamId> {
    let enrollment = live.store.enrollment().expect("read").expect("enrolled");
    let mut streams = vec![StreamId::from_bytes(enrollment.keyring_stream)];
    let engine = live.engine(relay);
    for project in [INBOX, PROJECT] {
        if let Some((stream, _)) = engine.project_key(&project, KeyEpoch::FIRST)
            && (project == INBOX || engine.latest_epoch(&project).is_some())
        {
            streams.push(StreamId::from_bytes(stream));
        }
    }
    drop(engine);
    streams
}

/// Removes `removed` from the account of `seed` through `live`, with a
/// device manifest of every envelope it signed in the account's own
/// streams but `omit`.
fn remove_device(
    relay: &InProcess,
    seed: u8,
    live: &mut Device,
    removed: &Device,
    omit: &[EnvelopeDigest],
) {
    let account = live.account();
    let device = device_id(removed);
    let mut digests: Vec<EnvelopeDigest> = own_streams(relay, live)
        .into_iter()
        .flat_map(|stream| relay.entries(*account.as_bytes(), *stream.as_bytes()))
        .map(|entry| entry.envelope)
        .filter(|envelope| envelope.device == device)
        .map(|envelope| envelope.digest(account).expect("digest"))
        .filter(|digest| !omit.contains(digest))
        .collect();
    digests.sort();
    digests.dedup();
    let token = sign_in(relay, live);
    let manifest = DeviceManifest {
        v: tracker_proto::VERSION,
        account,
        device,
        digests: digests.clone(),
    };
    let _: serde_json::Value = call(
        relay,
        Method::Put,
        &format!("/v1/device-list/manifests/{device}"),
        Some(serde_json::to_vec(&manifest)),
        Some(&token),
    )
    .expect("the relay takes the manifest");
    let chain = relay_list(relay, live, seed);
    let secrets = AccountSecrets::from_phrase(&phrase(seed));
    let record = DeviceListRecord::Remove {
        device_id: device,
        time: 1_800_000_000,
        count: digests.len() as u64,
        manifest_hash: device_manifest_hash(account, device, &digests),
    };
    let entry = list_entry(&chain, record, |frame| {
        secrets.sign_device_certificate(frame)
    });
    append_list(relay, live, &chain, entry);
}

/// Retires `retired` from the account of `seed`, signed by its own key.
fn retire_device(relay: &InProcess, seed: u8, live: &Device, retired: &Device) {
    let chain = relay_list(relay, live, seed);
    let key = signing_key(retired);
    let record = DeviceListRecord::Retire {
        device_id: device_id(retired),
        time: 1_800_000_000,
    };
    let entry = list_entry(&chain, record, |frame| key.sign(frame));
    append_list(relay, live, &chain, entry);
}

fn stored_cut(
    device: &Device,
    owner: SyncAccountId,
    stream: StreamId,
    account: SyncAccountId,
    removed: DeviceId,
) -> Option<Vec<[u8; 32]>> {
    device
        .store
        .device_cut_manifest(
            core(owner),
            stream.as_bytes(),
            core(account),
            tracker_core::DeviceId::from_bytes(*removed.as_bytes()),
        )
        .expect("read")
}

fn rejected(device: &Device, stream: StreamId) -> Vec<String> {
    device
        .store
        .rejected_envelopes(stream.as_bytes())
        .expect("read")
        .into_iter()
        .map(|(_, json)| json)
        .collect()
}

/// What the relay serves, as a dishonest relay could change it: envelopes
/// inserted at the end of the project stream, no device cut manifest or one
/// that lacks a digest, and entries added to another account's list.
struct Hostile {
    inner: InProcess,
    owner: SyncAccountId,
    stream: StreamId,
    injected: Mutex<Vec<Envelope>>,
    hide_manifests: AtomicBool,
    drop_digest: AtomicBool,
    extra_list_entries: Mutex<Vec<(SyncAccountId, DeviceListEntry)>>,
}

fn ok(value: &impl serde::Serialize) -> Response {
    Response {
        status: 200,
        body: serde_json::to_vec(value).expect("JSON"),
        retry_after: None,
        request_id: None,
    }
}

fn after(path: &str) -> Option<(&str, u64)> {
    let (base, query) = path.split_once('?')?;
    let after = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("after="))?
        .parse()
        .ok()?;
    Some((base, after))
}

impl Hostile {
    fn real_entries(&self, base: &str, token: Option<&tracker_proto::SessionToken>) -> Vec<Entry> {
        let mut entries = Vec::new();
        loop {
            let response = self
                .inner
                .send(Request {
                    method: Method::Get,
                    path: format!("{base}?after={}&limit=256", entries.len()),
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

    fn inject(&self, envelope: Envelope) {
        self.injected.lock().expect("lock").push(envelope);
    }
}

impl Transport for Hostile {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method != Method::Get {
            return self.inner.send(request);
        }
        let path = request.path.clone();
        if let Some((base, from)) = after(&path) {
            if base.ends_with(&format!("streams/{}", self.stream)) {
                let mut all: Vec<Envelope> = self
                    .real_entries(base, request.token)
                    .into_iter()
                    .map(|entry| entry.envelope)
                    .collect();
                all.extend(self.injected.lock().expect("lock").iter().cloned());
                let head = all.len() as u64;
                let entries = all
                    .into_iter()
                    .enumerate()
                    .map(|(index, envelope)| Entry {
                        seq: Sequence::new(index as u64 + 1).expect("seq"),
                        envelope,
                    })
                    .filter(|entry| entry.seq.get() > from)
                    .take(256)
                    .collect();
                return Ok(ok(&Pull {
                    head: Sequence::new(head).expect("head"),
                    entries,
                }));
            }
            if base.contains(&format!(
                "/v1/accounts/{}/streams/{}/device-cuts/",
                self.owner, self.stream
            )) {
                if self.hide_manifests.load(Ordering::SeqCst) {
                    return Ok(Response {
                        status: 404,
                        body: br#"{"code":"not_found"}"#.to_vec(),
                        retry_after: None,
                        request_id: None,
                    });
                }
                let mut response = self.inner.send(request)?;
                if self.drop_digest.load(Ordering::SeqCst) && response.status == 200 {
                    let mut page: DigestPage = from_json(&response.body).expect("page");
                    if !page.digests.is_empty() {
                        page.digests.pop();
                        page.count -= 1;
                    }
                    response = ok(&page);
                }
                return Ok(response);
            }
            let extra = self.extra_list_entries.lock().expect("lock").clone();
            if let Some(account) = base
                .strip_prefix("/v1/accounts/")
                .and_then(|rest| rest.strip_suffix("/device-list"))
                && extra
                    .iter()
                    .any(|(listed, _)| listed.to_string() == account)
            {
                let response = self.inner.send(request)?;
                let mut pull: DeviceListPull = from_json(&response.body).expect("list");
                for (listed, entry) in &extra {
                    if listed.to_string() == account && entry.index.get() > from {
                        pull.entries.push(entry.clone());
                        pull.head = entry.index;
                    }
                }
                pull.entries.retain(|entry| entry.index.get() > from);
                return Ok(ok(&pull));
            }
        }
        self.inner.send(request)
    }
}

/// A connection that drops every roster append before the relay gets it.
struct DropRosterPosts(InProcess);

impl Transport for DropRosterPosts {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post && request.path.ends_with("/roster") {
            return Err(TransportError::Offline("connection dropped".to_owned()));
        }
        self.0.send(request)
    }
}

/// Bob's second device renames the task, and everyone syncs: an envelope of
/// that device that every device applied before it was removed.
fn renamed_by_bob2(party: &mut Party) {
    let relay = party.relay.clone();
    let op = retitle(&party.bob2, &party.bob2, "Bob's second device's title");
    let envelope = party.seal(&op, as_device(&party.bob2));
    assert_eq!(party.push_with(&party.bob2, vec![envelope]), 200);
    for device in [&mut party.alice, &mut party.bob, &mut party.carol] {
        device.sync(&relay);
    }
    assert_eq!(title(&party.carol), "Bob's second device's title");
}

#[test]
fn the_owner_writes_a_device_cut_for_a_members_removed_device() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    let (bob, bob2) = (party.bob.account(), device_id(&party.bob2));
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);

    let outcome = party.alice.sync(&relay);
    assert_eq!(
        outcome.sharing.device_cuts_written, 1,
        "{:?}",
        outcome.sharing.unfinished_device_cuts
    );
    let cuts = party.device_cuts();
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    assert_eq!((cuts[0].0, cuts[0].1), (bob, bob2));
    assert!(cuts[0].2 >= 1, "the cut lists the rename");

    // Every device stores the manifest and keeps what it lists.
    let (owner, stream) = (party.owner(), party.stream());
    for device in [&mut party.alice, &mut party.bob, &mut party.carol] {
        device.sync(&relay);
        assert!(stored_cut(device, owner, stream, bob, bob2).is_some());
        assert_eq!(title(device), "Bob's second device's title");
    }
    // A second sync writes no other.
    assert_eq!(party.alice.sync(&relay).sharing.device_cuts_written, 0);
    assert_eq!(party.device_cuts().len(), 1);

    // The relay now refuses the removed device's envelopes, even from a
    // current member.
    let late = retitle(&party.bob, &party.bob2, "Too late");
    let envelope = party.seal(&late, as_device(&party.bob2));
    assert_ne!(party.push_with(&party.bob, vec![envelope]), 200);
}

#[test]
fn a_removal_with_no_device_cut_yet_changes_no_verdict_and_the_member_waits() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);

    // Until the owner's device writes the `05`, a current member can still
    // push the removed device's envelope, and it counts.
    let op = retitle(&party.carol, &party.bob2, "Before the cut");
    let envelope = party.seal(&op, as_device(&party.bob2));
    assert_eq!(party.push_with(&party.bob, vec![envelope]), 200);
    let outcome = party.bob.sync(&relay);
    assert_eq!(outcome.sharing.waiting_for_device_cuts, vec![project()]);
    party.carol.sync(&relay);
    assert_eq!(title(&party.carol), "Before the cut");

    // The owner's cut lists both, so nothing changes once it is written.
    party.alice.sync(&relay);
    for device in [&mut party.bob, &mut party.carol] {
        let outcome = device.sync(&relay);
        assert!(outcome.sharing.waiting_for_device_cuts.is_empty());
        assert_eq!(title(device), "Before the cut");
    }
}

#[test]
fn an_envelope_the_device_cut_lacks_is_rejected_whichever_is_learnt_first() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);
    let hostile = party.hostile();
    let op = retitle(&party.carol, &party.bob2, "Served by the relay alone");
    let envelope = party.seal(&op, as_device(&party.bob2));
    hostile.inject(envelope);

    // Carol applies it before the `05`: Bob's account still qualifies.
    party.carol.sync(&hostile);
    assert_eq!(title(&party.carol), "Served by the relay alone");

    // The owner's device writes the `05` from the real stream, which lacks
    // it; Carol judges again, Bob learns the `05` first.
    assert_eq!(party.alice.sync(&relay).sharing.device_cuts_written, 1);
    let outcome = party.carol.sync(&hostile);
    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    party.bob.sync(&hostile);
    for device in [&party.carol, &party.bob] {
        assert_eq!(title(device), "Bob's second device's title");
    }
    let stream = party.stream();
    assert!(
        rejected(&party.bob, stream).len() == 1,
        "Bob rejects it as he pulls it"
    );
    // Carol keeps it as rejected after the cut, not in the stream's
    // rejected records.
    let carol_cut = party
        .carol
        .store
        .cut_rejected_envelopes(stream.as_bytes())
        .expect("read");
    assert_eq!(carol_cut.len(), 1, "{carol_cut:?}");
}

#[test]
fn a_device_cut_whose_manifest_is_not_served_makes_its_envelopes_wait() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);
    party.alice.sync(&relay);
    let hostile = party.hostile();
    hostile.hide_manifests.store(true, Ordering::SeqCst);
    let mut dave = invitee(&relay, 4);
    party
        .alice
        .invite(&relay, &dave.code())
        .expect("invite Dave");
    dave.accept_from(&hostile, &party.alice.code())
        .expect("accepts");

    let outcome = dave.sync(&hostile);
    assert!(
        outcome
            .pull
            .faults
            .iter()
            .any(|(_, error)| matches!(error, SyncError::DeviceCutUnreadable)),
        "{:?}",
        outcome.pull.faults
    );
    assert!(
        !dave
            .titles(PROJECT)
            .contains(&"Bob's second device's title".to_owned())
    );

    let outcome = dave.sync(&relay);
    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert_eq!(title(&dave), "Bob's second device's title");
}

#[test]
fn a_device_cut_manifest_that_does_not_match_is_a_relay_fault() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);
    party.alice.sync(&relay);
    let hostile = party.hostile();
    hostile.drop_digest.store(true, Ordering::SeqCst);

    let outcome = party.carol.sync(&hostile);
    assert!(
        outcome
            .sharing
            .faults
            .iter()
            .any(|(_, fault)| matches!(fault, tracker_sync::RosterFault::DeviceCutManifest { .. })),
        "{:?}",
        outcome.sharing.faults
    );
    let (owner, stream, bob, bob2) = (
        party.owner(),
        party.stream(),
        party.bob.account(),
        device_id(&party.bob2),
    );
    assert!(stored_cut(&party.carol, owner, stream, bob, bob2).is_none());
    party.carol.sync(&relay);
    assert!(stored_cut(&party.carol, owner, stream, bob, bob2).is_some());
    assert_eq!(title(&party.carol), "Bob's second device's title");
}

#[test]
fn a_device_cut_interrupted_on_one_owner_device_is_finished_by_another() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);

    // Alice's device uploads the manifest and persists the `05`, and the
    // connection drops before the relay gets it.
    let dropped = DropRosterPosts(relay.clone());
    let _ = tracker_sync::sync_once(
        &mut party.alice.store,
        &dropped,
        &secrets(party.alice.home.path()),
        &mut random(),
        now(),
        None,
    );
    assert!(party.device_cuts().is_empty());

    assert_eq!(party.alice2.sync(&relay).sharing.device_cuts_written, 1);
    assert_eq!(party.alice.sync(&relay).sharing.device_cuts_written, 0);
    assert_eq!(party.device_cuts().len(), 1);
}

#[test]
fn an_envelope_pushed_during_the_device_cut_is_listed_by_building_it_again() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);
    let op = retitle(&party.carol, &party.bob2, "Pushed during the cut");
    let envelope = party.seal(&op, as_device(&party.bob2));
    let (owner, stream) = (party.owner(), party.stream());
    let path = format!("/v1/accounts/{owner}/streams/{stream}/ops");
    // A current member pushes it just before the owner's device appends the
    // `05`, whose manifest then lacks it.
    let bob = Arc::new(Mutex::new(Some((relay.clone(), path, envelope))));
    let token = sign_in(&relay, &party.bob);
    let racing = BeforeRosterPost {
        inner: Arc::new(relay.clone()),
        hook: Mutex::new(Some(Box::new(move || {
            let (relay, path, envelope) = bob.lock().expect("lock").take().expect("once");
            let status = relay
                .send(Request {
                    method: Method::Post,
                    path,
                    body: Some(
                        serde_json::to_vec(&Push {
                            envelopes: vec![envelope],
                            if_head: None,
                        })
                        .expect("JSON"),
                    ),
                    token: Some(&token),
                })
                .expect("send")
                .status;
            assert_eq!(status, 200);
        }))),
    };

    assert_eq!(party.alice.sync(&racing).sharing.device_cuts_written, 1);
    let cuts = party.device_cuts();
    assert_eq!(cuts.len(), 1);
    let listed = stored_cut(
        &party.alice,
        owner,
        stream,
        party.bob.account(),
        device_id(&party.bob2),
    )
    .expect("stored");
    assert_eq!(listed.len() as u64, cuts[0].2);
    party.carol.sync(&relay);
    assert_eq!(title(&party.carol), "Pushed during the cut");
}

#[test]
fn the_owners_removed_device_is_cut_by_its_device_manifest() {
    let mut party = party();
    let relay = party.relay.clone();
    let op = retitle(
        &party.alice2,
        &party.alice2,
        "Alice's second device's title",
    );
    let envelope = party.seal(&op, as_device(&party.alice2));
    assert_eq!(party.push_with(&party.alice2, vec![envelope]), 200);
    for device in [&mut party.alice, &mut party.carol] {
        device.sync(&relay);
    }
    let (alice, alice2) = (party.alice.account(), device_id(&party.alice2));
    remove_device(&relay, 1, &mut party.alice, &party.alice2, &[]);

    assert_eq!(party.alice.sync(&relay).sharing.device_cuts_written, 1);
    let cuts = party.device_cuts();
    assert_eq!((cuts[0].0, cuts[0].1), (alice, alice2));
    for device in [&mut party.alice, &mut party.bob, &mut party.carol] {
        device.sync(&relay);
        assert_eq!(title(device), "Alice's second device's title");
    }
}

/// Syncs a removed device, which finds its removal, then joins it again.
fn join_again(relay: &InProcess, device: &mut Device, seed: u8) {
    let refused = tracker_sync::sync_once(
        &mut device.store,
        relay,
        &secrets(device.home.path()),
        &mut random(),
        now(),
        None,
    );
    assert!(
        matches!(refused, Err(SyncError::DeviceRemoved { .. })),
        "{refused:?}"
    );
    let file = secrets(device.home.path());
    tracker_sync::join_account(
        &mut device.store,
        relay,
        &mut random(),
        enroll(&phrase(seed), &file),
    )
    .expect("joined again");
    device.sync(relay);
}

/// A device that joins again queues its whole log, and the relay answers
/// each op it holds already with its own envelope. The envelope this device
/// sealed for such an op was never stored, so it is no proof of who wrote
/// the op: kept, it made the device reject the project's first ops once
/// this new identity was removed in turn.
#[test]
fn a_device_that_joins_again_keeps_only_envelopes_the_relay_holds() {
    let mut party = party();
    let relay = party.relay.clone();
    let (owner, stream) = (party.owner(), party.stream());
    for _ in 0..2 {
        let removed = device_id(&party.alice2);
        party
            .alice
            .engine(&relay)
            .remove_device(
                tracker_core::DeviceId::from_bytes(*removed.as_bytes()),
                &phrase(1),
                &mut random(),
                now(),
            )
            .expect("removed");
        join_again(&relay, &mut party.alice2, 1);

        let held = relay.entries(*owner.as_bytes(), *stream.as_bytes());
        for (_, json) in party
            .alice2
            .store
            .kept_envelopes(stream.as_bytes())
            .expect("kept")
        {
            let kept: Envelope = from_json(json.as_bytes()).expect("envelope");
            assert!(
                held.iter().any(|entry| entry.envelope == kept),
                "kept an envelope the relay never stored, signed by {}",
                kept.device
            );
        }
    }

    party.alice.sync(&relay);
    party.alice2.sync(&relay);
    assert_eq!(party.alice2.titles(PROJECT), vec!["Write the script"]);
}

#[test]
fn a_retired_device_needs_no_device_cut_and_still_signs() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    retire_device(&relay, 2, &party.bob, &party.bob2);

    assert_eq!(party.alice.sync(&relay).sharing.device_cuts_written, 0);
    assert!(party.device_cuts().is_empty());
    let mut dave = invitee(&relay, 4);
    party
        .alice
        .invite(&relay, &dave.code())
        .expect("invite Dave");
    dave.accept_from(&relay, &party.alice.code())
        .expect("accepts");
    dave.sync(&relay);
    assert_eq!(title(&dave), "Bob's second device's title");
}

#[test]
fn a_device_key_on_two_lists_signs_for_neither_and_is_judged_again() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    // A relay that serves Carol's list with Bob's second device's key added,
    // signed by Carol's account key: two people acting together.
    let hostile = party.hostile();
    let chain = relay_list(&relay, &party.carol, 3);
    let carol = AccountSecrets::from_phrase(&phrase(3));
    let record = DeviceListRecord::Add {
        device_id: device_id(&party.bob2),
        device_key: DeviceKey::from_bytes(party.bob2.device_key()),
        time: 1_800_000_000,
    };
    let entry = list_entry(&chain, record, |frame| carol.sign_device_certificate(frame));
    hostile
        .extra_list_entries
        .lock()
        .expect("lock")
        .push((party.carol.account(), entry));

    let outcome = party.alice.sync(&hostile);
    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert_eq!(title(&party.alice), "Write the script");
}

#[test]
fn a_member_learning_the_device_cut_before_the_removal_judges_alike() {
    // Dave joins after the `05`: he pulls the stream with the cut in hand,
    // where Carol applied before it. Both end alike.
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);
    party.alice.sync(&relay);
    let mut dave = invitee(&relay, 4);
    party
        .alice
        .invite(&relay, &dave.code())
        .expect("invite Dave");
    dave.accept_from(&relay, &party.alice.code())
        .expect("accepts");
    dave.sync(&relay);
    party.carol.sync(&relay);
    assert_eq!(title(&dave), title(&party.carol));
}
